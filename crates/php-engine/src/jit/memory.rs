//! Executable JIT code memory arena for AArch64 (macOS `MAP_JIT` & Linux).
//!
//! All executable code pages are allocated via raw `mmap`, completely outside
//! PHP's `RequestHeap` / `Counting` allocator so `memory_get_usage()` and
//! `memory_limit` remain byte-for-byte identical to the interpreter.

use std::cell::RefCell;
use std::ptr;

const CHUNK_SIZE: usize = 2 * 1024 * 1024; // 2 MiB per executable slab

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn pthread_jit_write_protect_np(enabled: libc::c_int);
    fn sys_icache_invalidate(start: *mut libc::c_void, len: usize);
}

#[cfg(not(target_os = "macos"))]
unsafe extern "C" {
    fn __clear_cache(start: *mut libc::c_void, end: *mut libc::c_void);
}

struct CodeSlab {
    base: *mut u8,
    len: usize,
    used: usize,
}

impl CodeSlab {
    fn allocate(size: usize) -> Option<Self> {
        let len = size.max(CHUNK_SIZE).next_multiple_of(16384);
        #[cfg(target_os = "macos")]
        let (prot, flags) = (
            libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
            libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_JIT,
        );
        #[cfg(not(target_os = "macos"))]
        let (prot, flags) = (
            libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
            libc::MAP_PRIVATE | libc::MAP_ANON,
        );
        let ptr = unsafe { libc::mmap(ptr::null_mut(), len, prot, flags, -1, 0) };
        if ptr == libc::MAP_FAILED || ptr.is_null() {
            return None;
        }
        Some(Self {
            base: ptr.cast::<u8>(),
            len,
            used: 0,
        })
    }
}

/// Process-local bump arena for executable machine code.
/// Slabs live for the process lifetime (bounded by a hard cap) so JIT function
/// pointers stored in request-local `OpArray` caches never dangle during
/// active execution or unwinding.
struct CodeArena {
    slabs: Vec<CodeSlab>,
    total_bytes: usize,
}

const MAX_ARENA_BYTES: usize = 64 * 1024 * 1024; // 64 MiB cap

impl CodeArena {
    const fn new() -> Self {
        Self {
            slabs: Vec::new(),
            total_bytes: 0,
        }
    }

    fn emit(&mut self, words: &[u32]) -> Option<*const u8> {
        let byte_len = words.len() * 4;
        if byte_len == 0 {
            return None;
        }
        // Align every entry point to 16 bytes for optimal AArch64 fetch alignment.
        let aligned_len = byte_len.next_multiple_of(16);
        let need_new = self
            .slabs
            .last()
            .is_none_or(|slab| slab.len - slab.used < aligned_len);
        if need_new {
            if self.total_bytes + aligned_len.max(CHUNK_SIZE) > MAX_ARENA_BYTES {
                return None;
            }
            let slab = CodeSlab::allocate(aligned_len)?;
            self.total_bytes += slab.len;
            self.slabs.push(slab);
        }
        let slab = self.slabs.last_mut()?;
        let dst = unsafe { slab.base.add(slab.used) };
        slab.used += aligned_len;

        unsafe {
            #[cfg(target_os = "macos")]
            pthread_jit_write_protect_np(0);

            ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), dst, byte_len);

            #[cfg(target_os = "macos")]
            {
                pthread_jit_write_protect_np(1);
                sys_icache_invalidate(dst.cast::<libc::c_void>(), byte_len);
            }
            #[cfg(not(target_os = "macos"))]
            {
                __clear_cache(
                    dst.cast::<libc::c_void>(),
                    dst.add(byte_len).cast::<libc::c_void>(),
                );
            }
        }
        Some(dst as *const u8)
    }
}

thread_local! {
    static ARENA: RefCell<CodeArena> = const { RefCell::new(CodeArena::new()) };
}

/// Copy assembled AArch64 instruction words into executable memory, flush the
/// instruction cache, and return the 16-byte-aligned entry pointer.
pub(crate) fn emit_code(words: &[u32]) -> Option<*const u8> {
    ARENA.with(|arena| arena.borrow_mut().emit(words))
}
