//! Audited low-level VM kernel (`RequestHeap`, compact `#[repr(C)]` objects,
//! and contiguous VM stack).
//!
//! All `unsafe` memory management for request-scoped PHP values is isolated
//! inside this module behind safe, invariant-checked Rust interfaces.

pub(crate) mod boxed;
pub(crate) mod heap;
pub(crate) mod rc;
pub(crate) mod stack;
pub(crate) mod string;
pub(crate) mod vec;
