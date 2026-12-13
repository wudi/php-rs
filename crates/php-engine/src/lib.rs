//! php-engine: a PHP 8.5 compiler and virtual machine modelled on Zend.
//!
//! Pipeline: php-parser AST → `compile` (op arrays) → `vm` (executor).
//! Builtin implementations and their Rust declarations live in `builtins`.

pub mod args;
pub mod array;
mod array_storage;
pub mod builtins;
pub mod bundle;
pub mod byte_buffer;
pub mod class;
pub mod compile;
mod compiled_cache;
pub mod constexpr;
pub mod extension;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub(crate) mod fast_jit;
pub mod func;
mod glob;
mod heap_allocation;
#[cfg(not(target_os = "wasi"))]
pub mod http_pool;
mod identity_set;
mod include_stat;
#[cfg(feature = "jit")]
pub mod jit;
#[cfg(all(feature = "jit", target_arch = "aarch64", target_os = "macos"))]
pub(crate) mod jit_cranelift;
#[cfg(all(
    feature = "jit",
    any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    )
))]
mod jit_native;
pub(crate) mod kernel;
pub mod mem;
#[cfg(not(target_os = "wasi"))]
pub mod net;
pub mod object;
pub mod opcode;
mod owned_vec;
pub mod pdo_pool;
mod platform;
pub mod preload;
pub mod ps_title;
mod read_pin;
mod reference_identity;
pub mod resource;
pub mod safepoint;
pub mod sandbox;
pub mod shared_store;
mod slot;
mod source_cache;
pub mod symbol_index;
#[cfg(not(target_os = "wasi"))]
pub mod task_queue;
pub mod timer;
pub mod types;
pub mod value_buffer;
pub mod vm;
#[cfg(feature = "vm-profile")]
mod vm_profile;
pub mod zval;

pub use vm::{ServerRequest, Vm};

/// Invalidate process-wide AST and compiled bytecode caches.
///
/// Called on hot reload (`SIGHUP`) so newly deployed PHP files and preload
/// scripts are parsed and compiled cleanly without restarting the process.
pub fn code_cache_epoch() -> u64 {
    compiled_cache::worker_epoch()
}

pub fn clear_code_caches() {
    source_cache::clear();
    compiled_cache::clear();
    builtins::fs::clear_fast_realpath_cache();
}

/// Scope a request on a reusable thread. Declare this before the request's Vm
/// so Rust drops the executor before dismantling its remaining reference cycles.
/// Cleanup happens even on an early return or unwind, and before an idle worker
/// waits for another request. The guard cannot move to another thread.
pub struct RequestGuard(std::marker::PhantomData<std::rc::Rc<()>>);

impl RequestGuard {
    pub fn begin() -> Self {
        reset_thread_state();
        Self(std::marker::PhantomData)
    }
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        reset_thread_state();
    }
}

/// Request teardown for a thread that reuses its thread-local engine state
/// for the next request (the worker pool). Call *after* dropping the previous
/// `Vm`, before building the next one: object handles, the class id table,
/// the cycle collector and pointer-keyed caches all restart per request, as
/// they do in a fresh php process.
///
/// What is deliberately *not* reset: the thread-local allocator counters
/// (`mem::reset_request()` handles those at the request boundary) and the
/// tokio runtime.
pub fn reset_thread_state() {
    compiled_cache::reset_worker_request();
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    fast_jit::reset_worker_code();
    object::reset_store();
    builtins::pdo::close_request_connections();
    resource::reset_stream_dtors();
    class::reset_classes();
    vm::gc::reset();
    builtins::pcre::reset();
    builtins::fs::reset_dirs();
    compile::reset_rtd_key();
    Vm::reset_stderr();
}
