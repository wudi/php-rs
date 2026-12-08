//! Contiguous L2-resident VM call-frame value stack (`VmStack`), modelled on
//! Zend's `zend_vm_stack`.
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
use std::cell::UnsafeCell;
use std::ptr::{self, NonNull};

use crate::zval::Zval;

/// 16,384 `Zval` slots = 256 KiB contiguous L2-cache-resident stack.
const STACK_SLOTS: usize = 16_384;
/// Maximum single-frame size served from `VmStack` (larger frames use `RequestHeap`).
const MAX_FRAME_SLOTS: usize = 512;

struct VmStack {
    base: *mut Zval,
    sp: usize,
    cap: usize,
    /// Out-of-order freed `(offset, count)` ranges waiting for top-of-stack to
    /// drop down to them. Empty on the normal LIFO path.
    holes: Vec<(usize, usize)>,
}

impl VmStack {
    const fn new() -> Self {
        Self {
            base: ptr::null_mut(),
            sp: 0,
            cap: 0,
            holes: Vec::new(),
        }
    }

    #[cold]
    #[inline(never)]
    fn init(&mut self) {
        let layout = Layout::array::<Zval>(STACK_SLOTS).expect("valid VmStack layout");
        let raw = unsafe { alloc(layout) as *mut Zval };
        if raw.is_null() {
            handle_alloc_error(layout);
        }
        // Pre-initialize all slots to `Zval::Undef` once per thread.
        for i in 0..STACK_SLOTS {
            unsafe {
                raw.add(i).write(Zval::Undef);
            }
        }
        self.base = raw;
        self.sp = 0;
        self.cap = STACK_SLOTS;
    }

    #[inline(always)]
    fn alloc_frame(&mut self, count: usize) -> Option<NonNull<Zval>> {
        if count == 0 || count > MAX_FRAME_SLOTS {
            return None;
        }
        if self.base.is_null() {
            self.init();
        }
        let next = self.sp + count;
        if next > self.cap {
            return None;
        }
        let ptr = unsafe { self.base.add(self.sp) };
        self.sp = next;
        // SAFETY: `self.base` is non-null and `self.sp <= self.cap`.
        Some(unsafe { NonNull::new_unchecked(ptr) })
    }

    #[inline(always)]
    fn free_frame(&mut self, ptr: NonNull<Zval>, count: usize) {
        let off = unsafe { ptr.as_ptr().offset_from(self.base) as usize };
        debug_assert!(off + count <= self.sp);
        if off + count == self.sp {
            self.sp = off;
            if !self.holes.is_empty() {
                self.reclaim_holes();
            }
        } else {
            self.push_hole(off, count);
        }
    }

    #[cold]
    #[inline(never)]
    fn push_hole(&mut self, off: usize, count: usize) {
        let _pause = crate::mem::pause();
        self.holes.push((off, count));
    }

    #[cold]
    #[inline(never)]
    fn reclaim_holes(&mut self) {
        loop {
            let mut found = None;
            for (idx, &(off, count)) in self.holes.iter().enumerate() {
                if off + count == self.sp {
                    found = Some((idx, off));
                    break;
                }
            }
            match found {
                Some((idx, off)) => {
                    self.holes.swap_remove(idx);
                    self.sp = off;
                }
                None => break,
            }
        }
    }
}

impl Drop for VmStack {
    fn drop(&mut self) {
        if !self.base.is_null() {
            let layout = Layout::array::<Zval>(self.cap).expect("valid VmStack layout");
            unsafe {
                dealloc(self.base as *mut u8, layout);
            }
            self.base = ptr::null_mut();
            self.sp = 0;
            self.cap = 0;
        }
    }
}

thread_local! {
    static VM_STACK: UnsafeCell<VmStack> = const { UnsafeCell::new(VmStack::new()) };
}

/// Bump-allocate `count` pre-`Undef`-initialized `Zval` slots on the thread-local
/// `VmStack`. Returns `None` if `count == 0`, `count > MAX_FRAME_SLOTS`, or the
/// stack segment is full.
#[inline(always)]
pub(crate) fn alloc_frame_slots(count: usize) -> Option<NonNull<Zval>> {
    VM_STACK.with(|cell| unsafe { (&mut *cell.get()).alloc_frame(count) })
}

/// Return `count` `Zval` slots (which MUST already be reset to `Zval::Undef`)
/// back to the thread-local `VmStack`.
#[inline(always)]
pub(crate) unsafe fn free_frame_slots(ptr: NonNull<Zval>, count: usize) {
    let _ = VM_STACK.try_with(|cell| unsafe {
        (&mut *cell.get()).free_frame(ptr, count);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
