use crate::{Attribute, Bytes, Name, Param, Span, Stmt, Type};

#[derive(Clone, PartialEq, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub line: u32,
    pub span: Span,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Concat,
    Sl,
    Sr,
    BitAnd,
    BitOr,
    BitXor,
    BoolXor,
    Identical,
    NotIdentical,
    Equal,
    NotEqual,
    Smaller,
    SmallerOrEqual,
    Greater,
    GreaterOrEqual,
    Spaceship,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnaryOp {
    Plus,
    Minus,
    BoolNot,
    BitNot,
}

/// the cast a non-canonical spelling resolves to
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CanonCast {
    Int,
    Float,
    String,
    Bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CastKind {
    Int,
    Float,
    String,
    Array,
    Object,
    Bool,
    Null,
    /// the canonical cast a deprecated spelling maps to: `(integer)`,
    /// `(boolean)`, `(double)` or `(binary)` (zend_compile_cast)
    NonCanonical(CanonCast),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MagicConst {
    Line,
    File,
    Dir,
    Class,
    Trait,
    Method,
    Function,
    Property,
    Namespace,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IncludeKind {
    Include,
    IncludeOnce,
    Require,
    RequireOnce,
    Eval,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ArraySyntax {
    Long,
    Short,
    List,
}

/// A member/property/method name: `$a->name`, `$a->{expr}`, `$a->$var`.
#[derive(Clone, PartialEq, Debug)]
pub enum MemberName {
    Ident(Bytes),
    Expr(Box<Expr>),
}

/// One piece of an interpolated string.
#[derive(Clone, PartialEq, Debug)]
pub enum EncapsPart {
    /// Literal text with escape sequences already decoded.
    Lit(Bytes),
    Expr(Expr),
    /// `${name}` / `${name[idx]}` / `${expr}`: the kind is `Var`, `Dim` or
    /// `VarVar` and the flag marks the variable-variable form.
    DollarCurly(Expr, bool),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Arg {
    pub name: Option<Bytes>,
    pub unpack: bool,
    pub value: Expr,
    /// the whole argument range (`name: expr`, `...expr` or `expr`)
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ArrayItem {
    pub key: Option<Expr>,
    pub value: Expr,
    pub by_ref: bool,
    pub unpack: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct MatchArm {
    /// `None` is the `default` arm.
    pub conds: Option<Vec<Expr>>,
    pub body: Expr,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ClosureUse {
    pub name: Bytes,
    pub by_ref: bool,
    /// the `$name` token
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Closure {
    pub is_static: bool,
    pub by_ref: bool,
    pub params: Vec<Param>,
    pub uses: Vec<ClosureUse>,
    pub return_type: Option<Type>,
    pub body: Vec<Stmt>,
    pub attrs: Vec<Attribute>,
    /// `decl->doc_comment` (`backup_doc_comment` after the `function` keyword)
    pub doc: Option<Bytes>,
    pub doc_span: Option<Span>,
    /// line of the `function` keyword (`decl->start_lineno`)
    pub kw_line: u32,
    /// line of the closing brace (`decl->end_lineno`)
    pub end_line: u32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ArrowFn {
    pub is_static: bool,
    pub by_ref: bool,
    pub params: Vec<Param>,
    pub return_type: Option<Type>,
    pub body: Box<Expr>,
    pub attrs: Vec<Attribute>,
    /// `decl->doc_comment` (`backup_doc_comment` after the `fn` keyword)
    pub doc: Option<Bytes>,
    pub doc_span: Option<Span>,
    /// line of the `fn` keyword (`decl->start_lineno`)
    pub kw_line: u32,
}

#[derive(Clone, PartialEq, Debug)]
pub enum ExprKind {
    // literals
    Int(i64),
    Float(f64),
    /// Single-quoted / double-quoted-without-interpolation string, already decoded.
    Str(Bytes),
    Encaps(Vec<EncapsPart>),
    ShellExec(Vec<EncapsPart>),
    Array(ArraySyntax, Vec<Option<ArrayItem>>),
    Const(Name),
    Magic(MagicConst),

    // variables and access
    Var(Bytes),
    VarVar(Box<Expr>),
    Dim(Box<Expr>, Option<Box<Expr>>),
    Prop(Box<Expr>, MemberName),
    NullsafeProp(Box<Expr>, MemberName),
    StaticProp(Box<Expr>, Box<Expr>),
    ClassConst(Box<Expr>, MemberName),

    // calls (`args == None` is the first-class-callable `f(...)`)
    Call(Box<Expr>, Option<Vec<Arg>>),
    MethodCall(Box<Expr>, MemberName, Option<Vec<Arg>>),
    NullsafeMethodCall(Box<Expr>, MemberName, Option<Vec<Arg>>),
    StaticCall(Box<Expr>, MemberName, Option<Vec<Arg>>),
    New(Box<Expr>, Option<Vec<Arg>>),
    NewAnon(Box<crate::ClassDecl>, Option<Vec<Arg>>),
    /// A bare class name used as an expression operand (`new Foo`, `Foo::x`, `instanceof Foo`).
    Name(Name),

    // operators
    Assign(Box<Expr>, Box<Expr>),
    AssignRef(Box<Expr>, Box<Expr>),
    AssignOp(BinOp, Box<Expr>, Box<Expr>),
    AssignCoalesce(Box<Expr>, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Coalesce(Box<Expr>, Box<Expr>),
    Conditional(Box<Expr>, Option<Box<Expr>>, Box<Expr>),
    Pipe(Box<Expr>, Box<Expr>),
    PreInc(Box<Expr>),
    PreDec(Box<Expr>),
    PostInc(Box<Expr>),
    PostDec(Box<Expr>),
    Cast(CastKind, Box<Expr>),
    VoidCast(Box<Expr>),
    Silence(Box<Expr>),
    Instanceof(Box<Expr>, Box<Expr>),
    Clone(Box<Expr>),
    /// `clone($obj, [...])` (8.5 `clone with`): object plus property overrides.
    CloneWith(Vec<Arg>),
    Print(Box<Expr>),
    Exit(Option<Box<Expr>>),
    Throw(Box<Expr>),
    Isset(Vec<Expr>),
    Empty(Box<Expr>),
    Include(IncludeKind, Box<Expr>),
    Yield(Option<Box<Expr>>, Option<Box<Expr>>),
    YieldFrom(Box<Expr>),
    Match(Box<Expr>, Vec<MatchArm>),
    Closure(Box<Closure>),
    ArrowFn(Box<ArrowFn>),
    /// `list(...) = ` / `[...] =` destructuring assignment target pairs are an `Array(List|Short, ..)` on the left of `Assign`.
    Parenthesized(Box<Expr>),
}
