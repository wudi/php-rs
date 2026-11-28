//! PHP 8.5 AST. Shapes follow `Zend/zend_ast.h`, but use typed enums instead of
//! one generic node so later stages get exhaustive matching.

#![forbid(unsafe_code)]

mod expr;
pub mod retained;
mod stmt;

pub use expr::*;
pub use retained::retained_program_bytes;
pub use stmt::*;

/// A byte range in the source. `Span::default()` (0, 0) means "synthetic":
/// every consumer skips it.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

/// A parsed file.
pub type Program = Vec<Stmt>;
