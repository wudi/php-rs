//! PHP 8.5 AST. Shapes follow `Zend/zend_ast.h`, but use typed enums instead of
//! one generic node so later stages get exhaustive matching.

mod expr;
mod stmt;

pub use expr::*;
pub use stmt::*;

/// A parsed file.
pub type Program = Vec<Stmt>;
