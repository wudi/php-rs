//! Executable JIT code memory arena for AArch64 & x86_64 (macOS & Linux).
//!
//! All executable code pages are allocated via raw `mmap`, completely outside
//! PHP's `RequestHeap` / `Counting` allocator so `memory_get_usage()` and
//! `memory_limit` remain byte-for-byte identical to the interpreter.

use std::cell::RefCell;
use std::ptr;
use std::rc::Rc;

#[cfg(target_arch = "aarch64")]
pub(super) use super::asm_arm64::Code;
#[cfg(target_arch = "x86_64")]
pub(super) type Code = Vec<u8>;

const CHUNK_SIZE: usize = 2 * 1024 * 1024; // 2 MiB per executable slab

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
unsafe extern "C" {
    fn pthread_jit_write_protect_np(enabled: libc::c_int);
    fn sys_icache_invalidate(start: *mut libc::c_void, len: usize);
}

#[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
unsafe extern "C" {
    fn __clear_cache(start: *mut libc::c_void, end: *mut libc::c_void);
}

struct CodeSlab {
    base: *mut u8,
    len: usize,
    used: usize,
}

impl CodeSlab {
    fn allocate(len: usize) -> Option<Self> {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let (prot, flags) = (
            libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
            libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_JIT,
        );
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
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

impl Drop for CodeSlab {
    fn drop(&mut self) {
        // The mapping belongs exclusively to this slab. Its arena outlives
        // every cache that can call into it, including retired versions.
        unsafe { libc::munmap(self.base.cast(), self.len) };
    }
}

/// Native calls can link directly across op arrays. Keep the entire thread's
/// arena pinned while any VM might still execute a cached entry.
type CodeLease = Rc<RefCell<CodeArena>>;

struct CodeArena {
    slabs: Vec<CodeSlab>,
    current: usize,
    total_bytes: usize,
}

const MAX_ARENA_BYTES: usize = 64 * 1024 * 1024; // 64 MiB cap

impl CodeArena {
    const fn new() -> Self {
        Self {
            slabs: Vec::new(),
            current: 0,
            total_bytes: 0,
        }
    }

    fn emit(&mut self, code: Code) -> Option<(*const u8, usize)> {
        #[cfg(target_arch = "aarch64")]
        let max_len = code.max_len();
        #[cfg(target_arch = "x86_64")]
        let max_len = code.len();
        if max_len == 0 {
            return None;
        }
        // Align every entry point to 16 bytes for optimal instruction fetch alignment.
        let aligned_len = max_len.next_multiple_of(16);
        while let Some(slab) = self.slabs.get(self.current) {
            if slab.len - slab.used >= aligned_len {
                break;
            }
            self.current += 1;
        }
        if self.current == self.slabs.len() {
            let len = aligned_len.max(CHUNK_SIZE).next_multiple_of(16384);
            if len > MAX_ARENA_BYTES - self.total_bytes {
                return None;
            }
            let slab = CodeSlab::allocate(len)?;
            self.total_bytes += len;
            self.slabs.push(slab);
        }
        let slab = &mut self.slabs[self.current];
        let dst = unsafe { slab.base.add(slab.used) };
        // Complete relocations in ordinary memory before enabling writes
        // to executable pages. Charge only the bytes actually published.
        #[cfg(target_arch = "aarch64")]
        let bytes = code.link(dst.addr())?;
        #[cfg(target_arch = "x86_64")]
        let bytes = code;
        let byte_len = bytes.len();
        assert!(byte_len <= max_len);
        slab.used += byte_len.next_multiple_of(16);

        unsafe {
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            pthread_jit_write_protect_np(0);

            ptr::copy_nonoverlapping(bytes.as_ptr(), dst, byte_len);

            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            {
                pthread_jit_write_protect_np(1);
                sys_icache_invalidate(dst.cast::<libc::c_void>(), byte_len);
            }
            #[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
            {
                __clear_cache(
                    dst.cast::<libc::c_void>(),
                    dst.add(byte_len).cast::<libc::c_void>(),
                );
            }
        }
        Some((dst as *const u8, byte_len))
    }
}

thread_local! {
    static ARENA: CodeLease = Rc::new(RefCell::new(CodeArena::new()));
}

/// The first VM after all previous VMs have been dropped can reuse
/// the mappings. A nested VM or suspended caller keeps its own lease.
fn acquire() -> CodeLease {
    ARENA.with(|arena| {
        if Rc::strong_count(arena) == 1 {
            let mut state = arena.borrow_mut();
            state.current = 0;
            for slab in &mut state.slabs {
                slab.used = 0;
            }
        }
        Rc::clone(arena)
    })
}

/// Keep one lease per VM, including while that VM is suspended. Weak handles
/// let short-lived functions release their bytecode and request charges early.
pub(crate) struct RequestCode {
    _lease: CodeLease,
    #[cfg(target_arch = "aarch64")]
    pub(super) method_stubs: [std::cell::OnceCell<super::method_jit::MethodStubs>; 2],
    #[cfg(target_arch = "aarch64")]
    pub(super) leaf_context: std::cell::OnceCell<usize>,
    owners: RefCell<Vec<crate::opcode::WeakOpArray>>,
}

impl RequestCode {
    pub(crate) fn new() -> Self {
        Self {
            _lease: acquire(),
            #[cfg(target_arch = "aarch64")]
            method_stubs: Default::default(),
            #[cfg(target_arch = "aarch64")]
            leaf_context: Default::default(),
            owners: RefCell::new(Vec::new()),
        }
    }

    pub(super) fn register(&self, oa: &crate::opcode::OpArrayRef) {
        self.owners.borrow_mut().push(oa.downgrade());
    }

    pub(crate) fn clear(&mut self) {
        for owner in self.owners.get_mut().drain(..) {
            owner.clear_jit();
        }
    }
}

/// Copy assembled machine code bytes into executable memory, flush the
/// instruction cache where required, and return the 16-byte-aligned entry pointer and published size.
pub(crate) fn emit_code(code: Code) -> Option<(*const u8, usize)> {
    ARENA.with(|arena| arena.borrow_mut().emit(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emit_stub() -> *const u8 {
        let mut a = super::super::arch::Assembler::new();
        a.ret();
        emit_code(a.finish().unwrap()).unwrap().0
    }

    #[test]
    fn recycle_only_after_last_code_owner() {
        let outer = acquire();
        let first = emit_stub();
        let inner = acquire();
        let second = emit_stub();
        assert_ne!(first, second);
        drop(inner);
        let overlapping = acquire();
        assert_ne!(first, emit_stub());
        drop(overlapping);
        drop(outer);
        let _next = acquire();
        assert_eq!(first, emit_stub());
    }
}
