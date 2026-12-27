//! Contiguous L2-resident VM call-frame value stack (`VmStack`), modelled on the PHP VM stack.
//!
//! Active user frames bump-allocate their `Zval` slots directly on `VmStack` in
//! ~1 ns (3 instructions, zero heap/slab lookup, zero `resize_undef` because
//! all slots above `sp` are pre-initialized to `Zval::Undef`).
//!
//! When a frame is popped in LIFO order (99.99% of calls), its non-scalar slots
//! are dropped inline, non-`Undef` slots are reset to `Zval::Undef`, and `sp`
//! is decremented by `cap`. Out-of-order drops (if any occur during unwinding
//! or generator/fiber transitions) are tracked safely in a small hole list and
//! reclaimed as soon as the top-of-stack drops past them.

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::{Cell, UnsafeCell};
use std::collections::BinaryHeap;
use std::ptr::{self, NonNull};

use crate::zval::Zval;

/// 256 KiB aligned segment: header at offset 0, followed by 16,380 `Zval` slots.
/// Aligning the segment to `SEGMENT_SIZE` allows `free_frame_slots(ptr, count)`
/// to locate the header via a single bitmask (`ptr & !(SEGMENT_SIZE - 1)`) with
/// zero TLS lookups (`_tlv_get_addr`).
const SEGMENT_SIZE: usize = 256 * 1024;
const HEADER_BYTES: usize = 64;
const STACK_SLOTS: usize = (SEGMENT_SIZE - HEADER_BYTES) / size_of::<Zval>();
/// Maximum single-frame size served from `VmStack` (larger frames use `RequestHeap`).
const MAX_FRAME_SLOTS: usize = 512;

#[repr(C, align(64))]
struct VmStackHeader {
    sp: usize,
    cap: usize,
    has_holes: bool,
    stack: *mut VmStack,
    frameless_top: usize,
    active_closure: usize,
    frameless_depth: u32,
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) const VM_STACK_SLOTS_OFFSET: u32 = HEADER_BYTES as u32;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) const VM_STACK_HAS_HOLES_OFFSET: u32 = 16;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) const VM_STACK_FRAMELESS_TOP_OFFSET: u32 = 32;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) const VM_STACK_ACTIVE_CLOSURE_OFFSET: u32 = 40;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) const VM_STACK_FRAMELESS_DEPTH_OFFSET: u32 = 48;

const _: () = {
    assert!(size_of::<VmStackHeader>() <= HEADER_BYTES);
    assert!(SEGMENT_SIZE.is_power_of_two());
    assert!(HEADER_BYTES.is_multiple_of(align_of::<Zval>()));
};

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
const _: () = {
    assert!(std::mem::offset_of!(VmStackHeader, sp) == 0);
    assert!(std::mem::offset_of!(VmStackHeader, cap) == 8);
    assert!(std::mem::offset_of!(VmStackHeader, has_holes) == VM_STACK_HAS_HOLES_OFFSET as usize);
    assert!(
        std::mem::offset_of!(VmStackHeader, frameless_top)
            == VM_STACK_FRAMELESS_TOP_OFFSET as usize
    );
    assert!(
        std::mem::offset_of!(VmStackHeader, active_closure)
            == VM_STACK_ACTIVE_CLOSURE_OFFSET as usize
    );
    assert!(
        std::mem::offset_of!(VmStackHeader, frameless_depth)
            == VM_STACK_FRAMELESS_DEPTH_OFFSET as usize
    );
};

impl VmStackHeader {
    unsafe fn release(this: *mut Self) {
        let layout = Layout::from_size_align(SEGMENT_SIZE, SEGMENT_SIZE).expect("valid VmStack");
        unsafe { dealloc(this.cast(), layout) };
    }

    #[inline(always)]
    unsafe fn slots_base(this: *mut Self) -> *mut Zval {
        unsafe { (this as *mut u8).add(HEADER_BYTES) as *mut Zval }
    }

    #[inline(always)]
    unsafe fn alloc_frame(this: *mut Self, count: usize) -> Option<NonNull<Zval>> {
        let header = unsafe { &mut *this };
        let next = header.sp + count;
        if next > header.cap {
            return None;
        }
        let ptr = unsafe { Self::slots_base(this).add(header.sp) };
        header.sp = next;
        // SAFETY: `this` is non-null and `header.sp <= header.cap`.
        Some(unsafe { NonNull::new_unchecked(ptr) })
    }

    #[inline(always)]
    unsafe fn free_frame(this: *mut Self, ptr: NonNull<Zval>, count: usize) {
        let header = unsafe { &mut *this };
        let off = unsafe { ptr.as_ptr().offset_from(Self::slots_base(this)) as usize };
        debug_assert!(header.stack.is_null() || off + count <= header.sp);
        if off + count == header.sp && !header.has_holes {
            header.sp = off;
        } else {
            unsafe { Self::free_frame_slow(this, off, count) };
        }
    }

    #[cold]
    #[inline(never)]
    unsafe fn free_frame_slow(this: *mut Self, off: usize, count: usize) {
        let header = unsafe { &mut *this };
        if header.stack.is_null() {
            // TLS teardown retired this segment. Its sp now counts live
            // slots, regardless of the order the remaining frames drop in.
            header.sp -= count;
            if header.sp == 0 {
                unsafe { Self::release(this) };
            }
            return;
        }
        let stack = unsafe { &mut *header.stack };
        if off + count == header.sp {
            header.sp = off;
            stack.reclaim_holes(header);
        } else {
            stack.push_hole(header, off, count);
        }
    }
}

struct VmStack {
    header: *mut VmStackHeader,
    /// Freed reservations are disjoint. Only the highest offset can touch
    /// the stack top, even when many frames return above a suspended one.
    holes: BinaryHeap<(usize, usize)>,
}

impl VmStack {
    const fn new() -> Self {
        Self {
            header: ptr::null_mut(),
            holes: BinaryHeap::new(),
        }
    }

    #[cold]
    #[inline(never)]
    fn init(&mut self) -> *mut VmStackHeader {
        let layout = Layout::from_size_align(SEGMENT_SIZE, SEGMENT_SIZE).expect("valid VmStack");
        // Frame reservations share this thread-local segment.
        let _metadata = crate::mem::pause();
        let raw = unsafe { alloc(layout) };
        if raw.is_null() {
            handle_alloc_error(layout);
        }
        let header = raw as *mut VmStackHeader;
        unsafe {
            header.write(VmStackHeader {
                sp: 0,
                cap: STACK_SLOTS,
                has_holes: false,
                stack: self as *mut VmStack,
                frameless_top: 0,
                active_closure: 0,
                frameless_depth: 0,
            });
            let slots = VmStackHeader::slots_base(header);
            // Pre-initialize all slots to `Zval::Undef` once per thread.
            for i in 0..STACK_SLOTS {
                slots.add(i).write(Zval::Undef);
            }
        }
        self.header = header;
        VM_STACK_HDR.set(header);
        header
    }

    #[cold]
    #[inline(never)]
    fn push_hole(&mut self, header: &mut VmStackHeader, off: usize, count: usize) {
        // Reordering existing entries allocates no request memory.
        let _pause = (self.holes.len() == self.holes.capacity()).then(crate::mem::pause);
        self.holes.push((off, count));
        header.has_holes = true;
    }

    #[inline]
    fn reclaim_holes(&mut self, header: &mut VmStackHeader) {
        while let Some(&(off, count)) = self.holes.peek() {
            if off + count != header.sp {
                return;
            }
            self.holes.pop();
            header.sp = off;
        }
        header.has_holes = false;
    }
}

impl Drop for VmStack {
    fn drop(&mut self) {
        VM_STACK_HDR.set(ptr::null_mut());
        if !self.header.is_null() {
            // Other TLS destructors can still own frames. Detach the
            // segment from TLS until all remaining slots are returned.
            let header = unsafe { &mut *self.header };
            header.sp -= self.holes.iter().map(|&(_, count)| count).sum::<usize>();
            header.stack = ptr::null_mut();
            header.has_holes = true;
            if header.sp == 0 {
                unsafe { VmStackHeader::release(self.header) };
            }
            self.header = ptr::null_mut();
        }
    }
}

thread_local! {
    static VM_STACK_HDR: Cell<*mut VmStackHeader> = const { Cell::new(ptr::null_mut()) };
    static VM_STACK: UnsafeCell<VmStack> = const { UnsafeCell::new(VmStack::new()) };
}

#[cold]
#[inline(never)]
fn init_vm_stack() -> *mut VmStackHeader {
    VM_STACK
        .try_with(|cell| unsafe { (&mut *cell.get()).init() })
        .unwrap_or(ptr::null_mut())
}

/// Whether a call with no intervening VM activity can use the existing
/// segment. This check neither owns slots nor authorizes access to them.
/// An uninitialized or detached segment requires ordinary frame entry.
#[inline]
pub(crate) fn frame_slots_available(count: usize) -> bool {
    if count == 0 || count > MAX_FRAME_SLOTS {
        return false;
    }
    let hdr = VM_STACK_HDR.get();
    // SAFETY: Only this thread operates on the segment. TLS publishes the
    // header after initialization and clears it before detaching the stack.
    // No call or stack mutation occurs while reading its bounds.
    unsafe { !hdr.is_null() && (*hdr).sp + count <= (*hdr).cap }
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
/// Return the thread-local `VmStackHeader` pointer, initializing the segment if needed.
/// Layout: `sp: usize` at +0, `cap: usize` at +8, `has_holes: bool` at +16, slots at +64.
#[inline(always)]
pub(crate) fn ensure_vm_stack_hdr() -> *mut u8 {
    let mut hdr = VM_STACK_HDR.get();
    if hdr.is_null() {
        hdr = init_vm_stack();
    }
    hdr.cast::<u8>()
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
/// Mirror the active frameless closure pointer into `VmStackHeader` so
/// Frameless JIT prologues can read it without a C call or TLS lookup.
#[inline(always)]
pub(crate) fn set_active_closure(ptr: usize) {
    let hdr = VM_STACK_HDR.get();
    if !hdr.is_null() {
        unsafe { (*hdr).active_closure = ptr };
    }
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
/// Atomically drain `VmStackHeader::frameless_top` and reset `frameless_depth`.
#[inline(always)]
pub(crate) fn take_frameless_top() -> usize {
    let hdr = VM_STACK_HDR.get();
    if hdr.is_null() {
        return 0;
    }
    unsafe {
        let top = (*hdr).frameless_top;
        (*hdr).frameless_top = 0;
        (*hdr).frameless_depth = 0;
        top
    }
}

/// Bump-allocate `count` pre-`Undef`-initialized `Zval` slots on the thread-local
/// `VmStack`. Returns `None` if `count == 0`, `count > MAX_FRAME_SLOTS`, or the
/// stack segment is full.
#[inline(always)]
pub(crate) fn alloc_frame_slots(count: usize) -> Option<NonNull<Zval>> {
    if count == 0 || count > MAX_FRAME_SLOTS {
        return None;
    }
    let mut hdr = VM_STACK_HDR.get();
    if hdr.is_null() {
        hdr = init_vm_stack();
        if hdr.is_null() {
            return None;
        }
    }
    unsafe { VmStackHeader::alloc_frame(hdr, count) }
}

/// Return `count` `Zval` slots (which MUST already be reset to `Zval::Undef`)
/// back to `VmStack` via aligned-segment masking (zero TLS lookups).
#[inline(always)]
pub(crate) unsafe fn free_frame_slots(ptr: NonNull<Zval>, count: usize) {
    let hdr = ptr.as_ptr().map_addr(|a| a & !(SEGMENT_SIZE - 1)) as *mut VmStackHeader;
    unsafe { VmStackHeader::free_frame(hdr, ptr, count) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outstanding_slots_survive_stack_teardown() {
        let mut stack = VmStack::new();
        let hdr = stack.init();
        unsafe {
            let a = VmStackHeader::alloc_frame(hdr, 3).unwrap();
            let b = VmStackHeader::alloc_frame(hdr, 8).unwrap();
            let c = VmStackHeader::alloc_frame(hdr, 5).unwrap();
            free_frame_slots(b, 8);
            drop(stack);
            assert_eq!((*hdr).sp, 8);
            free_frame_slots(a, 3);
            assert_eq!((*hdr).sp, 5);
            assert!(matches!(c.as_ref(), Zval::Undef));
            free_frame_slots(c, 5);
        }
    }

    #[test]
    fn leaf_capacity_tracks_the_contiguous_tail() {
        use crate::args::ArgumentValues;

        assert!(!frame_slots_available(0));
        assert!(!frame_slots_available(MAX_FRAME_SLOTS + 1));
        let mut owners = Vec::new();
        let mut remaining = STACK_SLOTS;
        while remaining > MAX_FRAME_SLOTS {
            owners.push(ArgumentValues::try_stack_capacity(MAX_FRAME_SLOTS).unwrap());
            remaining -= MAX_FRAME_SLOTS;
        }
        assert!(frame_slots_available(remaining));
        assert!(!frame_slots_available(remaining + 1));
        let last = ArgumentValues::try_stack_capacity(remaining).unwrap();
        assert!(!frame_slots_available(1));
        // A hole below the live top cannot serve an incoming frame.
        drop(owners.pop());
        assert!(!frame_slots_available(1));
        assert!(ArgumentValues::try_stack_capacity(1).is_none());
        drop(last);
        assert!(frame_slots_available(MAX_FRAME_SLOTS));
        while owners.pop().is_some() {}
    }

    #[test]
    fn reclaim_only_adjacent_holes_in_descending_stack_order() {
        let mut stack = VmStack::new();
        let hdr = stack.init();
        // SAFETY: each reservation is still Undef and released exactly once.
        unsafe {
            let frames = [2, 3, 4, 5, 6, 7, 8].map(|n| VmStackHeader::alloc_frame(hdr, n).unwrap());
            for (i, n) in [(4, 6), (0, 2), (5, 7), (1, 3)] {
                free_frame_slots(frames[i], n);
            }
            let extra = VmStackHeader::alloc_frame(hdr, 9).unwrap();
            free_frame_slots(extra, 9);
            assert_eq!((*hdr).sp, 35);
            free_frame_slots(frames[6], 8);
            assert_eq!((*hdr).sp, 14);
            assert!((*hdr).has_holes);
            free_frame_slots(frames[3], 5);
            assert_eq!((*hdr).sp, 9);
            free_frame_slots(frames[2], 4);
            assert_eq!((*hdr).sp, 0);
            assert!(!(*hdr).has_holes);
        }
    }

    #[test]
    fn lifo_and_out_of_order_frame_reclaim() {
        let p1 = alloc_frame_slots(8).unwrap();
        let p2 = alloc_frame_slots(16).unwrap();
        let p3 = alloc_frame_slots(4).unwrap();
        unsafe {
            // Drop middle out of order, then top, then bottom: all reclaim cleanly.
            free_frame_slots(p2, 16);
            free_frame_slots(p3, 4);
            free_frame_slots(p1, 8);
        }
        let p4 = alloc_frame_slots(8).unwrap();
        assert_eq!(
            p1, p4,
            "VmStack should reclaim back to base after LIFO unwind"
        );
        unsafe {
            free_frame_slots(p4, 8);
        }
    }
}
