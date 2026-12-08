//! Single-object box allocated on [`crate::kernel::heap`] slabs.
//!
//! For `size_of::<T>() <= 3072` and `align_of::<T>() <= 8` (such as parked
//! generator `Frame`s), allocation and deallocation hit the O(1) thread-local
//! slab free list (~1.5 ns) with zero OS `malloc`/`free` and zero TLS accounting.

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::ops::{Deref, DerefMut};
use std::ptr::{self, NonNull};

use super::heap::{BIN_SIZES, LARGE_BIN, alloc_bytes_deferred, free_bytes};

pub(crate) struct KernelBox<T> {
    ptr: NonNull<T>,
    bin: u8,
}

impl<T> KernelBox<T> {
    #[inline]
    pub(crate) fn new(value: T) -> Self {
        assert!(size_of::<T>() > 0, "KernelBox does not support ZSTs");
        let bytes = size_of::<T>();
        if align_of::<T>() <= 8 {
            let (raw, bin, _cap, charge) = unsafe { alloc_bytes_deferred(bytes) };
            let ptr = raw.cast::<T>();
            unsafe {
                ptr.as_ptr().write(value);
            }
            if charge != 0 && !crate::mem::accounting_paused() {
                crate::mem::note_alloc(charge);
            }
            Self { ptr, bin }
        } else {
            let layout = Layout::new::<T>();
            let raw = unsafe { alloc(layout) };
            let Some(ptr) = NonNull::new(raw) else {
                handle_alloc_error(layout);
            };
            let ptr = ptr.cast::<T>();
            unsafe {
                ptr.as_ptr().write(value);
            }
            Self {
                ptr,
                bin: LARGE_BIN,
            }
        }
    }

    #[inline(always)]
    pub(crate) fn into_inner(self) -> T {
        let ptr = self.ptr;
        let bin = self.bin;
        std::mem::forget(self);
        let value = unsafe { ptr.as_ptr().read() };
        unsafe {
            free_box_backing::<T>(ptr, bin);
        }
        value
    }
}

#[inline]
unsafe fn free_box_backing<T>(ptr: NonNull<T>, bin: u8) {
    if align_of::<T>() <= 8 {
        let actual = if bin == LARGE_BIN {
            size_of::<T>().next_multiple_of(8)
        } else {
            BIN_SIZES[bin as usize]
        };
        unsafe {
            free_bytes(ptr.cast::<u8>(), bin, actual);
        }
    } else {
        unsafe {
            dealloc(ptr.as_ptr().cast::<u8>(), Layout::new::<T>());
        }
    }
}

impl<T> Deref for KernelBox<T> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        unsafe { self.ptr.as_ref() }
    }
}

impl<T> DerefMut for KernelBox<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut T {
        unsafe { self.ptr.as_mut() }
    }
}

impl<T> Drop for KernelBox<T> {
    #[inline]
    fn drop(&mut self) {
        struct Guard<T> {
            ptr: NonNull<T>,
            bin: u8,
        }
        impl<T> Drop for Guard<T> {
            fn drop(&mut self) {
                unsafe {
                    free_box_backing(self.ptr, self.bin);
                }
            }
        }
        let _guard = Guard {
            ptr: self.ptr,
            bin: self.bin,
        };
        unsafe {
            ptr::drop_in_place(self.ptr.as_ptr());
        }
    }
}
