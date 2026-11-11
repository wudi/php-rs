//! php-engine: a PHP 8.5 compiler and virtual machine modelled on Zend.
//!
//! Pipeline: php-parser AST → `compile` (op arrays) → `vm` (executor).
//! Builtin functions/classes live in `builtins`, with signatures taken from
//! php-src stub files.

pub mod array;
pub mod builtins;
pub mod class;
pub mod compile;
pub mod constexpr;
pub mod func;
pub mod mem;
pub mod net;
pub mod object;
pub mod opcode;
pub mod ps_title;
pub mod resource;
pub mod timer;
pub mod types;
pub mod vm;
pub mod zval;

pub use vm::{ServerRequest, Vm};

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
    builtins::pdo::close_request_connections();
    object::reset_store();
    resource::reset_stream_dtors();
    class::reset_classes();
    vm::gc::reset();
    builtins::pcre::reset();
    builtins::fs::reset_dirs();
    compile::reset_rtd_key();
    Vm::reset_stderr();
}
