//! Constant expressions (`zend_ast` kept for lazy evaluation by
//! `zend_ast_evaluate`): class constant values, property and parameter
//! defaults, static initializers, attribute arguments. Names are resolved
//! at compile time; evaluation happens in `vm::consteval`.

#![forbid(unsafe_code)]

use std::rc::Rc;

use php_ast::{BinOp, CastKind};

use crate::zval::{ZStr, Zval};

#[derive(Clone, Debug)]
pub enum CClass {
    Named { name: ZStr, attr: NameAttr },
    SelfRef,
    Parent,
    Static,
}

/// `zend_ast` name attribute (`ZEND_NAME_*`) kept for `zend_ast_export`.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum NameAttr {
    NotFq,
    Fq,
    Relative,
}

#[derive(Clone, Debug)]
pub struct CArrayItem {
    pub key: Option<CExpr>,
    pub val: CExpr,
    pub unpack: bool,
}

#[derive(Clone, Debug)]
pub enum CExpr {
    Lit(Zval),
    /// constant lookup; `fallback` is the global name for unqualified
    /// names inside a namespace
    Const {
        name: ZStr,
        fallback: Option<ZStr>,
        /// the AST's line, which is what a const-expr exception reports
        line: u32,
    },
    ClassConst {
        class: CClass,
        /// the class name as written: a const-expr exception reports this text
        /// (`self::NOPE`), not the resolved class (zend_constants.c:344)
        src: ZStr,
        /// the AST's line, which is what a const-expr exception reports
        line: u32,
        name: Box<CExpr>,
    },
    ClassName(CClass),
    Binary(BinOp, Box<CExpr>, Box<CExpr>, u32),
    And(Box<CExpr>, Box<CExpr>),
    Or(Box<CExpr>, Box<CExpr>),
    Not(Box<CExpr>),
    BitNot(Box<CExpr>),
    Neg(Box<CExpr>),
    Plus(Box<CExpr>),
    Ternary(Box<CExpr>, Option<Box<CExpr>>, Box<CExpr>),
    Coalesce(Box<CExpr>, Box<CExpr>),
    /// items, and the AST line a failure inside the literal reports
    Array(Vec<CArrayItem>, u32),
    /// the AST line, which is what a const-expr exception reports
    Dim(Box<CExpr>, Box<CExpr>, u32),
    New {
        class: CClass,
        args: Vec<(Option<ZStr>, CExpr)>,
    },
    Prop {
        obj: Box<CExpr>,
        name: Box<CExpr>,
        nullsafe: bool,
        /// the AST line, which is what a const-expr exception reports
        line: u32,
    },
    Cast(CastKind, Box<CExpr>),
    /// a static closure (`static fn() => ...` in a constant expression)
    Closure(Rc<crate::func::Func>),
    /// `strlen(...)` / `A::m(...)` first-class callable
    FuncRef {
        name: ZStr,
        /// `zend_ast` name attribute: an `FQ` name prints with a leading `\`
        attr: NameAttr,
        /// the AST's line, which is what a const-expr exception reports
        line: u32,
        /// `zend_ast_fcc.fptr`: Zend resolves the function once per AST node
        /// and keeps it, so a name that falls back to global today stays
        /// global after the namespace gains its own function
        cache: Rc<std::cell::RefCell<Option<Rc<crate::func::Func>>>>,
    },
    StaticMethodRef {
        class: CClass,
        method: ZStr,
        /// the AST's line, which is what a const-expr exception reports
        line: u32,
    },
    /// `__CLASS__` inside a trait: the using class, resolved at runtime
    TraitClass,
    /// compile-time error to raise on evaluation (lazy)
    Error(String),
}

impl CExpr {
    pub fn is_lit(&self) -> bool {
        matches!(self, CExpr::Lit(_))
    }

    /// The AST line the node reports through `EG(lineno_override)`.
    pub fn line(&self) -> u32 {
        match self {
            CExpr::Const { line, .. }
            | CExpr::ClassConst { line, .. }
            | CExpr::Binary(_, _, _, line)
            | CExpr::FuncRef { line, .. }
            | CExpr::StaticMethodRef { line, .. }
            | CExpr::Array(_, line)
            | CExpr::Dim(_, _, line)
            | CExpr::Prop { line, .. } => *line,
            _ => 0,
        }
    }
}
