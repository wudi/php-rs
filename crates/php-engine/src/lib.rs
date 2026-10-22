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
pub mod resource;
pub mod types;
pub mod vm;
pub mod zval;

pub use vm::Vm;
