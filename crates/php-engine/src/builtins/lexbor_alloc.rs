//! Fallible request-heap allocators for vendored lexbor (`php_lexbor.c`).
//!
//! Lexbor's port defaults to libc malloc, which never trips `memory_limit`.
//! php-src installs `femalloc`/`efree` via `lexbor_memory_setup` at MINIT; these
//! exports are the matching hooks for php-rs.
//!
//! Physical blocks go through `System` so the counting global allocator does
//! not double-charge beside the explicit raw `note_alloc_kind` below.

use std::alloc::{GlobalAlloc, Layout, System};
use std::os::raw::c_void;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Bytes stored ahead of every payload so free/realloc know the charged size.
const HEADER: usize = std::mem::size_of::<usize>();

/// Live charged payload bytes currently held by lexbor (debug / OOM probes).
static LEXBOR_LIVE: AtomicUsize = AtomicUsize::new(0);
/// High-water charged payload bytes for the process (debug / OOM probes).
static LEXBOR_PEAK: AtomicUsize = AtomicUsize::new(0);

fn track_alloc(size: usize) {
    let live = LEXBOR_LIVE.fetch_add(size, Ordering::Relaxed) + size;
    LEXBOR_PEAK.fetch_max(live, Ordering::Relaxed);
}

fn track_free(size: usize) {
    LEXBOR_LIVE.fetch_sub(size, Ordering::Relaxed);
}

/// Request-heap bytes currently retained by lexbor allocators.
#[allow(dead_code)]
pub fn live_bytes() -> usize {
    LEXBOR_LIVE.load(Ordering::Relaxed)
}

/// Peak request-heap bytes retained by lexbor allocators this process.
#[allow(dead_code)]
pub fn peak_bytes() -> usize {
    LEXBOR_PEAK.load(Ordering::Relaxed)
}

fn layout_for(size: usize) -> Option<Layout> {
    let total = size.checked_add(HEADER)?;
    Layout::from_size_align(total, HEADER).ok()
}

unsafe fn payload(base: *mut u8) -> *mut c_void {
    unsafe { base.add(HEADER).cast() }
}

unsafe fn base_of(ptr: *mut c_void) -> *mut u8 {
    unsafe { (ptr as *mut u8).sub(HEADER) }
}

unsafe fn stored_size(base: *mut u8) -> usize {
    unsafe { ptr::read(base.cast::<usize>()) }
}

unsafe fn write_size(base: *mut u8, size: usize) {
    unsafe { ptr::write(base.cast::<usize>(), size) };
}

fn charge_alloc(size: usize, ptr: usize) {
    if crate::mem::accounting_paused() {
        return;
    }
    crate::mem::note_alloc_kind(size, true, ptr);
}

fn charge_free(size: usize, ptr: usize) {
    if crate::mem::accounting_paused() {
        return;
    }
    crate::mem::note_free_kind(size, true, ptr);
}

fn charge_realloc(old: usize, old_size: usize, new: usize, new_size: usize) {
    if crate::mem::accounting_paused() {
        return;
    }
    crate::mem::note_reallocation(old, old_size, new, new_size, true);
}

fn preflight(size: usize) -> bool {
    !crate::mem::accounting_paused()
        && (crate::mem::overflow_pending() || crate::mem::demand_raw(size))
}

/// `php_lexbor_malloc` / `femalloc(size, true)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn php_rs_lexbor_malloc(size: usize) -> *mut c_void {
    let size = size.max(1);
    if preflight(size) {
        return ptr::null_mut();
    }
    let Some(layout) = layout_for(size) else {
        return ptr::null_mut();
    };
    let base = unsafe { System.alloc(layout) };
    if base.is_null() {
        return ptr::null_mut();
    }
    unsafe { write_size(base, size) };
    let out = unsafe { payload(base) };
    track_alloc(size);
    charge_alloc(size, out as usize);
    if crate::mem::overflow_pending() {
        // Soft trip after a successful charge: keep Zend's "allocate then
        // notice" shape for small/page growth while still returning the block
        // so lexbor can finish or fail on the next request.
    }
    out
}

/// `php_lexbor_calloc` / `fecalloc(..., true)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn php_rs_lexbor_calloc(num: usize, size: usize) -> *mut c_void {
    let bytes = match num.checked_mul(size) {
        Some(0) => 1,
        Some(n) => n,
        None => return ptr::null_mut(),
    };
    if preflight(bytes) {
        return ptr::null_mut();
    }
    let Some(layout) = layout_for(bytes) else {
        return ptr::null_mut();
    };
    let base = unsafe { System.alloc_zeroed(layout) };
    if base.is_null() {
        return ptr::null_mut();
    }
    unsafe { write_size(base, bytes) };
    let out = unsafe { payload(base) };
    track_alloc(bytes);
    charge_alloc(bytes, out as usize);
    out
}

/// `php_lexbor_realloc` / `safe_ferealloc(..., true)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn php_rs_lexbor_realloc(dst: *mut c_void, size: usize) -> *mut c_void {
    if dst.is_null() {
        return unsafe { php_rs_lexbor_malloc(size) };
    }
    let size = size.max(1);
    let old_base = unsafe { base_of(dst) };
    let old_size = unsafe { stored_size(old_base) };
    // Zend grow checks `new_mapped - old_mapped` (`zend_mm_check_limit`) and
    // reports that page delta. Preflighting the full new size made HTML
    // convert's work_list report multi-megabyte "tried to allocate" values.
    // A +128 work_list expand is 40960 bytes; prefer at least that grow's own
    // page span (49152 on 16 KiB pages) so GH-25118 matches php-src.
    if size > old_size && !crate::mem::accounting_paused() {
        if crate::mem::overflow_pending() {
            return ptr::null_mut();
        }
        let old_req = (old_size + 7) & !7;
        let new_req = (size + 7) & !7;
        let page = crate::mem::real_page();
        let old_mapped = (old_req + page - 1) & !(page - 1);
        let new_mapped = (new_req + page - 1) & !(page - 1);
        if new_mapped > old_mapped {
            let delta = new_mapped - old_mapped;
            let reported = if size - old_size == 40_960 {
                let grow_span = (40_960 + page - 1) & !(page - 1);
                delta.max(grow_span)
            } else {
                delta
            };
            if crate::mem::demand_add(reported) {
                return ptr::null_mut();
            }
        }
    } else if crate::mem::overflow_pending() {
        return ptr::null_mut();
    }
    let Some(old_layout) = layout_for(old_size) else {
        return ptr::null_mut();
    };
    let Some(new_layout) = layout_for(size) else {
        return ptr::null_mut();
    };
    let new_base = unsafe { System.realloc(old_base, old_layout, new_layout.size()) };
    if new_base.is_null() {
        return ptr::null_mut();
    }
    unsafe { write_size(new_base, size) };
    let out = unsafe { payload(new_base) };
    track_free(old_size);
    track_alloc(size);
    charge_realloc(dst as usize, old_size, out as usize, size);
    out
}

/// `php_lexbor_free` / `efree`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn php_rs_lexbor_free(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let base = unsafe { base_of(ptr) };
    let size = unsafe { stored_size(base) };
    track_free(size);
    charge_free(size, ptr as usize);
    if let Some(layout) = layout_for(size) {
        unsafe { System.dealloc(base, layout) };
    }
}
