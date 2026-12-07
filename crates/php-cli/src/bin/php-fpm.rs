//! `php-fpm`: the FastCGI process manager front end. Same crates as `php-rs`,
//! different SAPI (`fpm-fcgi`) and a master/worker-thread shape.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ptr::{self, null_mut};
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

const SLAB_SIZE: usize = 64 * 1024;
const SLAB_MASK: usize = SLAB_SIZE - 1;
const HEADER_SIZE: usize = 64;
const NUM_CLASSES: usize = 12;
const CLASS_SIZES: [usize; NUM_CLASSES] = [16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024];

#[repr(C)]
struct FreeNode {
    next: *mut FreeNode,
}

#[repr(C, align(64))]
struct SlabHeader {
    owner_tid: u64,
    class_idx: usize,
    remote_free: AtomicPtr<FreeNode>,
    next_slab: *mut SlabHeader,
}

struct ThreadCache {
    tid: u64,
    free: [*mut FreeNode; NUM_CLASSES],
    slabs: [*mut SlabHeader; NUM_CLASSES],
    scan: [*mut SlabHeader; NUM_CLASSES],
}

static NEXT_TID: AtomicU64 = AtomicU64::new(1);

// Plain `Cell<*mut ThreadCache>` with no Drop glue so TLS access never
// re-enters the global allocator during thread startup or teardown.
thread_local! {
    static LOCAL_CACHE: Cell<*mut ThreadCache> = const { Cell::new(null_mut()) };
}

#[inline(always)]
fn class_for(size: usize) -> usize {
    if size <= 64 {
        (size.saturating_sub(1)) >> 4
    } else if size <= 128 {
        4 + ((size - 65) >> 5)
    } else if size <= 256 {
        6 + ((size - 129) >> 6)
    } else if size <= 512 {
        8 + ((size - 257) >> 7)
    } else {
        10 + ((size - 513) >> 8)
    }
}

#[inline(always)]
unsafe fn get_or_init_cache() -> *mut ThreadCache {
    let ptr = LOCAL_CACHE.with(Cell::get);
    if !ptr.is_null() {
        return ptr;
    }
    unsafe { init_cache() }
}

#[cold]
unsafe fn init_cache() -> *mut ThreadCache {
    let layout = Layout::new::<ThreadCache>();
    let raw = unsafe { System.alloc(layout) } as *mut ThreadCache;
    if raw.is_null() {
        return null_mut();
    }
    let tid = NEXT_TID.fetch_add(1, Ordering::Relaxed);
    unsafe {
        ptr::write(
            raw,
            ThreadCache {
                tid,
                free: [null_mut(); NUM_CLASSES],
                slabs: [null_mut(); NUM_CLASSES],
                scan: [null_mut(); NUM_CLASSES],
            },
        );
    }
    LOCAL_CACHE.with(|c| c.set(raw));
    raw
}

#[cold]
unsafe fn refill_class(cache: &mut ThreadCache, cls: usize) -> *mut u8 {
    // Bounded O(1) probe of existing slabs for cross-thread remote frees.
    let mut slab = cache.scan[cls];
    if slab.is_null() {
        slab = cache.slabs[cls];
    }
    for _ in 0..8 {
        if slab.is_null() {
            break;
        }
        if !unsafe { (*slab).remote_free.load(Ordering::Relaxed) }.is_null() {
            let remote = unsafe { (*slab).remote_free.swap(null_mut(), Ordering::Acquire) };
            if !remote.is_null() {
                cache.scan[cls] = unsafe { (*slab).next_slab };
                let next = unsafe { (*remote).next };
                cache.free[cls] = next;
                return remote as *mut u8;
            }
        }
        slab = unsafe { (*slab).next_slab };
    }
    cache.scan[cls] = slab;

    // Allocate a new 64 KiB aligned slab directly from the system allocator.
    let layout = unsafe { Layout::from_size_align_unchecked(SLAB_SIZE, SLAB_SIZE) };
    let base = unsafe { System.alloc(layout) };
    if base.is_null() {
        return null_mut();
    }
    let header = base as *mut SlabHeader;
    unsafe {
        ptr::write(
            header,
            SlabHeader {
                owner_tid: cache.tid,
                class_idx: cls,
                remote_free: AtomicPtr::new(null_mut()),
                next_slab: cache.slabs[cls],
            },
        );
    }
    cache.slabs[cls] = header;

    let slot_size = CLASS_SIZES[cls];
    let first = unsafe { base.add(HEADER_SIZE) };
    let mut cur = unsafe { first.add(slot_size) };
    let end = unsafe { base.add(SLAB_SIZE - slot_size) };
    let mut head: *mut FreeNode = null_mut();
    while cur <= end {
        let node = cur as *mut FreeNode;
        unsafe { (*node).next = head };
        head = node;
        cur = unsafe { cur.add(slot_size) };
    }
    cache.free[cls] = head;
    first
}

struct FpmSlabAlloc;

unsafe impl GlobalAlloc for FpmSlabAlloc {
    #[inline(always)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = layout.size();
        if size == 0 || size > 1024 || layout.align() > 16 {
            return unsafe { System.alloc(layout) };
        }
        let cache_ptr = unsafe { get_or_init_cache() };
        if cache_ptr.is_null() {
            return unsafe { System.alloc(layout) };
        }
        let cache = unsafe { &mut *cache_ptr };
        let cls = class_for(size);
        let head = cache.free[cls];
        if !head.is_null() {
            cache.free[cls] = unsafe { (*head).next };
            return head as *mut u8;
        }
        unsafe { refill_class(cache, cls) }
    }

    #[inline(always)]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let size = layout.size();
        if size == 0 || size > 1024 || layout.align() > 16 {
            unsafe { System.dealloc(ptr, layout) };
            return;
        }
        let slab = ((ptr as usize) & !SLAB_MASK) as *mut SlabHeader;
        let cache_ptr = LOCAL_CACHE.with(Cell::get);
        let node = ptr as *mut FreeNode;
        if !cache_ptr.is_null() {
            let cache = unsafe { &mut *cache_ptr };
            if unsafe { (*slab).owner_tid } == cache.tid {
                let cls = unsafe { (*slab).class_idx };
                unsafe { (*node).next = cache.free[cls] };
                cache.free[cls] = node;
                return;
            }
        }
        // Rare cross-thread free: lock-free Treiber push to owner slab.
        let remote = unsafe { &(*slab).remote_free };
        let mut old = remote.load(Ordering::Relaxed);
        loop {
            unsafe { (*node).next = old };
            match remote.compare_exchange_weak(old, node, Ordering::Release, Ordering::Relaxed) {
                Ok(_) => return,
                Err(cur) => old = cur,
            }
        }
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let old_size = layout.size();
        if old_size > 0
            && old_size <= 1024
            && new_size > 0
            && new_size <= 1024
            && layout.align() <= 16
            && class_for(old_size) == class_for(new_size)
        {
            return ptr;
        }
        let new_layout = match Layout::from_size_align(new_size, layout.align()) {
            Ok(l) => l,
            Err(_) => return null_mut(),
        };
        let new_ptr = unsafe { self.alloc(new_layout) };
        if !new_ptr.is_null() {
            unsafe {
                ptr::copy_nonoverlapping(ptr, new_ptr, old_size.min(new_size));
                self.dealloc(ptr, layout);
            }
        }
        new_ptr
    }
}

#[global_allocator]
static ALLOC: FpmSlabAlloc = FpmSlabAlloc;

fn main() -> std::process::ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::ExitCode::from(php_cli::fpm::main(&argv) as u8)
}
