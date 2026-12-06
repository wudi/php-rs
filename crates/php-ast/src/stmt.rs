use crate::{Arg, Expr, Span};

pub type Bytes = Vec<u8>;

#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NameKind {
    /// `Foo\Bar`
    Unqualified,
    /// `\Foo\Bar`
    FullyQualified,
    /// `namespace\Foo`
    Relative,
}

/// A possibly-qualified name; `parts` holds the text without a leading `\` or `namespace\`.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, PartialEq, Debug)]
pub struct Name<Text = Bytes> {
    pub kind: NameKind,
    pub text: Text,
    /// the name token as written (leading `\` / `namespace\` included)
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Type {
    /// A class name, or a builtin such as `int`, `static`, `array`, `callable`.
    Named(Name),
    Nullable(Box<Type>),
    Union(Vec<Type>),
    Intersection(Vec<Type>),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Attribute {
    pub name: Name,
    pub args: Vec<Arg>,
    /// `#[Foo(...)]`: the first-class-callable argument list.
    pub fcc: bool,
    /// source line of the attribute's name (`zend_attribute.lineno`)
    pub line: u32,
    /// the `Name(...)` declaration, without the group's `#[`/`]`
    pub span: Span,
}

/// A `zend_modifier_list_to_flags` / `zend_add_class_modifier` error. Zend
/// throws these as `CompileError` while the member is parsed; the parser has
/// no way to report that, so it is recorded for the compiler to raise.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModifierError {
    /// `Cannot use the <modifier> modifier on a <member>`
    WrongTarget(&'static str, &'static str),
    /// `Multiple <modifier> modifiers are not allowed`
    Duplicate(&'static str),
    /// `Multiple access type modifiers are not allowed`
    Access,
    /// `Cannot use the final modifier on an abstract <member>`
    FinalAbstract(&'static str),
    /// `Cannot use the final modifier on an abstract class`
    FinalAbstractClass,
    /// `Cannot use the <modifier> modifier on an anonymous class`
    AnonClass(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Modifiers {
    pub public: bool,
    pub protected: bool,
    pub private: bool,
    pub public_set: bool,
    pub protected_set: bool,
    pub private_set: bool,
    pub is_static: bool,
    pub is_abstract: bool,
    pub is_final: bool,
    pub readonly: bool,
    pub err: Option<ModifierError>,
    /// line the error is reported on (see `ModifierError`)
    pub err_line: u32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Param {
    pub attrs: Vec<Attribute>,
    /// Constructor-promotion modifiers.
    pub modifiers: Modifiers,
    pub ty: Option<Type>,
    pub by_ref: bool,
    pub variadic: bool,
    pub name: Bytes,
    pub default: Option<Expr>,
    pub hooks: Option<Vec<PropertyHook>>,
    /// `backup_doc_comment` after `T_VARIABLE`: the promoted property's doc
    pub doc: Option<Bytes>,
    /// line the parameter is declared on (compile-time diagnostics)
    pub line: u32,
    /// the `$name` token
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub enum HookBody {
    /// `;` (abstract / interface hook)
    None,
    Block(Vec<Stmt>),
    /// `=> expr;`
    Short(Expr),
}

#[derive(Clone, PartialEq, Debug)]
pub struct PropertyHook {
    pub attrs: Vec<Attribute>,
    pub modifiers: Modifiers,
    pub by_ref: bool,
    pub name: Bytes,
    pub params: Option<Vec<Param>>,
    pub body: HookBody,
    /// first line of the hook (`zend_ast_decl.start_lineno`)
    pub line: u32,
    /// line of the closing brace or semicolon (`zend_ast_decl.end_lineno`)
    pub end_line: u32,
    /// the hook's name token
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub line: u32,
    pub span: Span,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UseKind {
    Class,
    Function,
    Const,
}

#[derive(Clone, PartialEq, Debug)]
pub struct UseItem {
    pub kind: UseKind,
    pub name: Name,
    pub alias: Option<Bytes>,
    /// the name as written (for a group use, only the item text)
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ConstItem {
    pub name: Bytes,
    pub value: Expr,
    /// `#[...]` on a top-level `const` statement (Zend attaches one list to
    /// the whole declaration)
    pub attrs: Vec<Attribute>,
    /// the constant name token
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub struct IfBranch {
    pub cond: Expr,
    pub body: Vec<Stmt>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct SwitchCase {
    /// `None` is `default`.
    pub cond: Option<Expr>,
    pub body: Vec<Stmt>,
    /// the case label ended with `;` (`ZEND_ALT_CASE_SYNTAX`): deprecated
    pub semicolon: bool,
    /// line of the `case`/`default` keyword
    pub line: u32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct CatchClause {
    pub types: Vec<Name>,
    pub var: Option<Bytes>,
    pub body: Vec<Stmt>,
    /// `catch_ast->lineno`: the CATCH op's line (the `catch (...)` line)
    pub line: u32,
    /// the caught variable token (`Span::default()` for `catch (E)`)
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub struct StaticVar {
    pub name: Bytes,
    pub init: Option<Expr>,
    /// the `$name` token
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub struct FuncDecl {
    pub attrs: Vec<Attribute>,
    /// Preceding doc comment, including its delimiters.
    pub doc: Option<Bytes>,
    pub doc_span: Option<Span>,
    pub by_ref: bool,
    pub name: Bytes,
    pub params: Vec<Param>,
    pub return_type: Option<Type>,
    pub body: Vec<Stmt>,
    /// last line of the declaration (its closing `}`)
    pub end_line: u32,
    /// the function name token
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ClassKind {
    Class,
    Interface,
    Trait,
    Enum,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ClassDecl {
    pub attrs: Vec<Attribute>,
    pub doc: Option<Bytes>,
    pub kind: ClassKind,
    /// `None` for anonymous classes.
    pub name: Option<Bytes>,
    pub is_abstract: bool,
    pub is_final: bool,
    pub readonly: bool,
    pub extends: Vec<Name>,
    pub implements: Vec<Name>,
    pub backing_type: Option<Type>,
    pub members: Vec<Member>,
    pub line: u32,
    /// line of the class-kind keyword (`decl->start_lineno`; `line` is the
    /// first token, which may be a modifier)
    pub kw_line: u32,
    /// last line of the declaration (its closing `}`)
    pub end_line: u32,
    /// `zend_add_class_modifier` / `zend_add_anonymous_class_modifier` error
    pub mod_err: Option<ModifierError>,
    /// line `mod_err` is reported on
    pub mod_err_line: u32,
    /// the class name token (`Span::default()` for an anonymous class)
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub struct PropDecl {
    pub name: Bytes,
    pub doc: Option<Bytes>,
    pub default: Option<Expr>,
    pub hooks: Option<Vec<PropertyHook>>,
    /// line of the `$name` (`zend_compile_prop_decl` diagnostics)
    pub line: u32,
    /// the `$name` token
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ClassConstDecl {
    pub name: Bytes,
    pub doc: Option<Bytes>,
    pub value: Expr,
    /// the constant name token
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub enum TraitAdaptation {
    Precedence {
        trait_name: Name,
        method: Bytes,
        instead_of: Vec<Name>,
        /// the adapted method name token
        name_span: Span,
        span: Span,
    },
    Alias {
        trait_name: Option<Name>,
        method: Bytes,
        modifiers: Modifiers,
        alias: Option<Bytes>,
        /// the new alias token, when a name is supplied
        alias_span: Option<Span>,
        /// the adapted method name token
        name_span: Span,
        span: Span,
    },
}

#[derive(Clone, PartialEq, Debug)]
pub struct Method {
    pub attrs: Vec<Attribute>,
    pub doc: Option<Bytes>,
    pub doc_span: Option<Span>,
    pub modifiers: Modifiers,
    pub by_ref: bool,
    pub name: Bytes,
    pub params: Vec<Param>,
    pub return_type: Option<Type>,
    /// `None` for abstract/interface methods.
    pub body: Option<Vec<Stmt>>,
    pub line: u32,
    /// last line of the declaration (its closing `}`)
    pub end_line: u32,
    /// the method name token
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Member {
    Properties {
        attrs: Vec<Attribute>,
        modifiers: Modifiers,
        ty: Option<Type>,
        props: Vec<PropDecl>,
    },
    Consts {
        attrs: Vec<Attribute>,
        modifiers: Modifiers,
        ty: Option<Type>,
        consts: Vec<ClassConstDecl>,
    },
    Method(Method),
    UseTrait {
        traits: Vec<Name>,
        adaptations: Vec<TraitAdaptation>,
        /// line of the `use` keyword (the compiler's current line there)
        line: u32,
    },
    EnumCase {
        attrs: Vec<Attribute>,
        doc: Option<Bytes>,
        name: Bytes,
        value: Option<Expr>,
        /// line of the case name
        line: u32,
        /// the case name token
        name_span: Span,
        span: Span,
    },
}

#[derive(Clone, PartialEq, Debug)]
pub enum StmtKind {
    Expr(Expr),
    Echo(Vec<Expr>),
    InlineHtml(Bytes),
    Block(Vec<Stmt>),
    If {
        branches: Vec<IfBranch>,
        else_body: Option<Vec<Stmt>>,
    },
    While(Expr, Vec<Stmt>),
    DoWhile(Vec<Stmt>, Expr),
    For {
        init: Vec<Expr>,
        cond: Vec<Expr>,
        step: Vec<Expr>,
        body: Vec<Stmt>,
    },
    Foreach {
        subject: Expr,
        key: Option<Expr>,
        /// `foreach ($a as &$k => ...)`: a compile error (zend_compile.c:6118)
        key_by_ref: bool,
        value: Expr,
        by_ref: bool,
        body: Vec<Stmt>,
    },
    Switch(Expr, Vec<SwitchCase>),
    Break(Option<Expr>),
    Continue(Option<Expr>),
    Return(Option<Expr>),
    /// `global $a, $$b;` — variables (usually simple).
    Global(Vec<Expr>),
    Static(Vec<StaticVar>),
    Unset(Vec<Expr>),
    Try {
        body: Vec<Stmt>,
        catches: Vec<CatchClause>,
        finally: Option<Vec<Stmt>>,
    },
    Declare(Vec<ConstItem>, Option<Vec<Stmt>>),
    Goto(Bytes),
    Label(Bytes),
    Function(FuncDecl),
    Class(ClassDecl),
    Const(Vec<ConstItem>),
    Namespace {
        name: Option<Name>,
        body: Option<Vec<Stmt>>,
    },
    Use(Vec<UseItem>),
    HaltCompiler(usize),
    Nop,
}
