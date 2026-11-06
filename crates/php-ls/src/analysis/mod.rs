//! Per-file analysis: declarations, name references, member references, call
//! sites and heritage edges extracted from the parsed AST.

pub mod builtins;
pub mod docblock;
pub mod index;
pub mod resolve;
pub mod symbols;
pub mod types;

use php_ast::Span;
use php_lexer::Token;
use resolve::NsContext;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeclKind {
    Function,
    Class,
    Interface,
    Trait,
    Enum,
    Method,
    Property,
    ClassConst,
    Constant,
    EnumCase,
}

impl DeclKind {
    pub fn is_class_like(self) -> bool {
        matches!(
            self,
            Self::Class | Self::Interface | Self::Trait | Self::Enum
        )
    }

    pub fn is_member(self) -> bool {
        matches!(
            self,
            Self::Method | Self::Property | Self::ClassConst | Self::EnumCase
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RefKind {
    Class,
    Function,
    Const,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MemberKind {
    Method,
    Property,
    ClassConst,
}

/// A statically known receiver of a member access.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Receiver {
    /// `$this`
    This,
    /// `self` / `static`
    SelfType,
    /// `parent`
    Parent,
    /// a written class name, resolved against the reference's context
    Class(String),
    /// `new X`
    New(String),
    /// a local variable; the class is inferred when the query runs
    Var(String),
    Unknown,
}

#[derive(Clone, Debug)]
pub struct ParamInfo {
    pub name: String,
    pub type_text: Option<String>,
    pub default: Option<String>,
    pub by_ref: bool,
    pub variadic: bool,
}

#[derive(Clone, Debug)]
pub struct Decl {
    pub kind: DeclKind,
    /// display name (`foo`, `Bar`, `$prop` without `$`)
    pub name: String,
    /// fully qualified for classes/functions/constants; `class::member` for members
    pub fqn: String,
    /// lowercase class FQN for members
    pub container: Option<String>,
    pub name_span: Span,
    pub span: Span,
    pub line: u32,
    /// rendered declaration line for hover/completion
    pub detail: String,
    pub doc: Option<String>,
    pub params: Vec<ParamInfo>,
    pub return_type: Option<String>,
    pub type_text: Option<String>,
    /// namespace context the declaration was written in
    pub ctx: u32,
}

#[derive(Clone, Debug)]
pub struct NameRef {
    pub kind: RefKind,
    pub name: php_ast::Name,
    pub ctx: u32,
}

#[derive(Clone, Debug)]
pub struct MemberRef {
    pub kind: MemberKind,
    pub name: String,
    pub span: Span,
    pub receiver: Receiver,
    pub enclosing_class: Option<String>,
    /// index into `decls` of the enclosing function-like, if any
    pub enclosing: Option<usize>,
    pub ctx: u32,
}

#[derive(Clone, Debug)]
pub enum CallTarget {
    /// written function name
    Function(php_ast::Name),
    Method {
        receiver: Receiver,
        name: String,
    },
    Constructor {
        class: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScopeKind {
    File,
    Function,
    Method,
    Closure,
    ArrowFn,
}

/// One function-like body. Scope 0 is the file scope.
#[derive(Clone, Debug)]
pub struct Scope {
    pub parent: Option<usize>,
    pub kind: ScopeKind,
    /// names captured with `use (...)`
    pub captures: Vec<String>,
    /// arrow functions inherit the enclosing scope implicitly
    pub implicit_parent: bool,
    /// parameters and names assigned in this scope
    pub declared: Vec<String>,
}

/// One `$name` occurrence inside a scope.
#[derive(Clone, Debug)]
pub struct VarOccurrence {
    pub name: String,
    pub span: Span,
    pub scope: usize,
    pub write: bool,
    /// read under `isset`/`empty`/`??`/`??=`/`@`/`unset`, where an undefined
    /// name is legal
    pub guarded: bool,
    /// source position at which the occurrence takes effect: the variable
    /// token for a read, the end of the written expression for a write
    pub at: u32,
}

/// A value assigned to a variable, kept in source order so a later read sees
/// only the assignments written before it.
#[derive(Clone, Debug)]
pub struct ValueAssign {
    pub var: String,
    pub ty: types::TypeRef,
    pub function: Option<usize>,
    pub scope: usize,
    /// position after the assigned expression
    pub at: u32,
}

#[derive(Clone, Debug)]
pub struct CallArg {
    /// position among the written arguments
    pub index: u32,
    /// named-argument name as written
    pub name: Option<String>,
    /// the whole argument range
    pub span: Span,
    /// `...$args`
    pub unpack: bool,
    /// the argument name when it is a plain `$variable`
    pub var: Option<String>,
    /// inferred type of the argument expression
    pub ty: types::TypeRef,
    /// a string literal PHP accepts as a number in coercive mode
    pub numeric_string: bool,
}

#[derive(Clone, Debug)]
pub struct CallSite {
    pub target: CallTarget,
    /// the callee name token
    pub span: Span,
    /// index into `decls` of the enclosing function-like, if any
    pub enclosing: Option<usize>,
    /// the scope the call is written in
    pub scope: usize,
    pub args: Vec<CallArg>,
    /// enclosing class, for resolving `self` in the callee's signature
    pub enclosing_class: Option<String>,
    pub ctx: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeritageKind {
    Extends,
    Implements,
    UsesTrait,
}

#[derive(Clone, Debug)]
pub struct Heritage {
    /// lowercase child FQN
    pub child: String,
    /// lowercase parent FQN
    pub parent: String,
    pub kind: HeritageKind,
}

#[derive(Clone)]
pub struct FileAnalysis {
    pub tokens: Vec<Token>,
    pub parse_error: Option<SyntaxError>,
    pub contexts: Vec<NsContext>,
    pub decls: Vec<Decl>,
    pub name_refs: Vec<NameRef>,
    pub member_refs: Vec<MemberRef>,
    pub calls: Vec<CallSite>,
    pub heritage: Vec<Heritage>,
    pub assignments: Vec<ValueAssign>,
    pub scopes: Vec<Scope>,
    pub vars: Vec<VarOccurrence>,
    /// lowercase FQNs of classes marked `#[AllowDynamicProperties]`
    pub dynamic_classes: Vec<String>,
    /// the file's `declare(strict_types=1)`; PHP applies it at each call site
    pub strict_types: bool,
    /// declared return types of closures/arrow functions bound to variables
    pub callable_returns: Vec<ValueAssign>,
}

#[derive(Clone, Debug)]
pub struct SyntaxError {
    pub line: u32,
    pub offset: u32,
    pub message: String,
}

/// Tokenizes and analyses one file. `src` must be the exact bytes the
/// client's text represents.
pub fn analyze(src: &[u8], short_tags: bool) -> FileAnalysis {
    let tokens = php_lexer::tokenize_with(src, short_tags);
    let mut analysis = FileAnalysis {
        tokens,
        parse_error: None,
        contexts: vec![NsContext::new(String::new())],
        decls: Vec::new(),
        name_refs: Vec::new(),
        member_refs: Vec::new(),
        calls: Vec::new(),
        heritage: Vec::new(),
        assignments: Vec::new(),
        scopes: vec![Scope {
            parent: None,
            kind: ScopeKind::File,
            captures: Vec::new(),
            implicit_parent: false,
            declared: Vec::new(),
        }],
        vars: Vec::new(),
        dynamic_classes: Vec::new(),
        strict_types: false,
        callable_returns: Vec::new(),
    };

    let text = match std::str::from_utf8(src) {
        Ok(text) => text,
        Err(err) => {
            analysis.parse_error = Some(SyntaxError {
                line: 1,
                offset: err.valid_up_to() as u32,
                message: "file is not valid UTF-8".to_owned(),
            });
            return analysis;
        }
    };

    match php_parser::parse_with(src, short_tags) {
        Ok(program) => {
            let symbols = symbols::build(text, &program, &analysis.tokens);
            analysis.contexts = symbols.contexts;
            analysis.decls = symbols.decls;
            analysis.name_refs = symbols.name_refs;
            analysis.member_refs = symbols.member_refs;
            analysis.calls = symbols.calls;
            analysis.heritage = symbols.heritage;
            analysis.assignments = symbols.assignments;
            analysis.scopes = symbols.scopes;
            analysis.vars = symbols.vars;
            analysis.dynamic_classes = symbols.dynamic_classes;
            analysis.strict_types = symbols.strict_types;
            analysis.callable_returns = symbols.callable_returns;
        }
        Err(err) => {
            analysis.parse_error = Some(SyntaxError {
                line: err.line,
                offset: err.offset as u32,
                message: err.message.clone(),
            });
        }
    }
    analysis
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"<?php
namespace App;

use Vendor\Lib\Base;

function helper(int $a): string { return "x"; }

class Service extends Base {
    const KIND = 1;
    public readonly int $count = 0;

    public function run(string $name): int {
        $this->count = strlen($name);
        return helper(1);
    }
}

$s = new Service();
$s->run("a");
"#;

    fn fixture() -> FileAnalysis {
        analyze(FIXTURE.as_bytes(), true)
    }

    fn decl<'a>(analysis: &'a FileAnalysis, name: &str) -> &'a Decl {
        analysis
            .decls
            .iter()
            .find(|decl| decl.name == name)
            .unwrap_or_else(|| panic!("no declaration named {name}"))
    }

    #[test]
    fn declarations_are_fully_qualified() {
        let analysis = fixture();
        assert!(analysis.parse_error.is_none());
        assert_eq!(analysis.contexts[1].namespace, "App");

        assert_eq!(decl(&analysis, "helper").fqn, "App\\helper");
        assert_eq!(decl(&analysis, "helper").kind, DeclKind::Function);
        assert_eq!(
            decl(&analysis, "helper").detail,
            "function helper(int $a): string"
        );

        assert_eq!(decl(&analysis, "Service").fqn, "App\\Service");
        assert_eq!(decl(&analysis, "Service").kind, DeclKind::Class);
        assert_eq!(decl(&analysis, "run").fqn, "app\\service::run");
        assert_eq!(
            decl(&analysis, "run").container.as_deref(),
            Some("app\\service")
        );
        assert_eq!(decl(&analysis, "count").kind, DeclKind::Property);
        assert_eq!(decl(&analysis, "KIND").kind, DeclKind::ClassConst);
        assert_eq!(decl(&analysis, "run").return_type.as_deref(), Some("int"));
    }

    #[test]
    fn name_references_carry_their_context() {
        let analysis = fixture();
        let base = analysis
            .name_refs
            .iter()
            .find(|reference| resolve::name_text(&reference.name).ends_with("Base"))
            .expect("extends Base should be a class reference");
        assert_eq!(base.kind, RefKind::Class);
        let ctx = &analysis.contexts[base.ctx as usize];
        assert_eq!(ctx.class_name(&base.name), "Vendor\\Lib\\Base");
    }

    #[test]
    fn members_and_calls_are_recorded() {
        let analysis = fixture();
        let count = analysis
            .member_refs
            .iter()
            .find(|member| member.name == "count")
            .expect("$this->count");
        assert_eq!(count.kind, MemberKind::Property);
        assert_eq!(count.receiver, Receiver::This);
        assert_ne!(count.span, Span::default());
        assert_eq!(
            &FIXTURE[count.span.start as usize..count.span.end as usize],
            "count"
        );

        let run = analysis
            .member_refs
            .iter()
            .find(|member| member.name == "run")
            .expect("$s->run");
        assert_eq!(run.kind, MemberKind::Method);
        // Receiver classes come from inference, not the syntactic walk.
        assert_eq!(run.receiver, Receiver::Var("s".into()));

        assert!(analysis.calls.iter().any(|call| matches!(
            &call.target,
            CallTarget::Function(name) if resolve::name_text(name) == "helper"
        )));
        assert!(analysis.calls.iter().any(|call| matches!(
            &call.target,
            CallTarget::Function(name) if resolve::name_text(name) == "strlen"
        )));
        assert!(analysis.calls.iter().any(|call| matches!(
            &call.target,
            CallTarget::Constructor { class } if class == "App\\Service"
        )));
    }

    #[test]
    fn heritage_edges_are_lowercase_fqns() {
        let analysis = fixture();
        assert!(analysis.heritage.iter().any(|edge| {
            edge.child == "app\\service"
                && edge.parent == "vendor\\lib\\base"
                && edge.kind == HeritageKind::Extends
        }));
    }

    #[test]
    fn closure_captures_and_arrow_scopes() {
        let analysis = analyze(
            br#"<?php
function f($p) {
    $x = 1;
    $fn = function () use ($x) { return $x + $y; };
    $arrow = fn() => $x + $z;
}
"#,
            true,
        );
        let function = analysis
            .decls
            .iter()
            .position(|decl| decl.name == "f")
            .unwrap();
        let function_scope = analysis
            .scopes
            .iter()
            .position(|scope| scope.kind == ScopeKind::Function)
            .unwrap();
        assert_eq!(
            analysis
                .vars
                .iter()
                .find(|var| var.name == "p")
                .unwrap()
                .scope,
            function_scope
        );
        assert!(
            analysis
                .vars
                .iter()
                .find(|var| var.name == "p")
                .unwrap()
                .write
        );

        let x_in_closure = analysis
            .vars
            .iter()
            .filter(|var| var.name == "x")
            .map(|var| var.scope)
            .max()
            .unwrap();
        assert_eq!(
            resolve::binding_scope(&analysis.scopes, x_in_closure, "x"),
            function_scope
        );
        let y = analysis.vars.iter().find(|var| var.name == "y").unwrap();
        assert_eq!(
            resolve::binding_scope(&analysis.scopes, y.scope, "y"),
            y.scope
        );
        assert!(analysis.vars.iter().any(|var| var.name == "x" && var.write));
        let _ = function;
    }

    #[test]
    fn parse_errors_are_reported() {
        let analysis = analyze(b"<?php function (", true);
        assert!(analysis.parse_error.is_some());
        assert!(analysis.decls.is_empty());
    }

    #[test]
    fn braced_namespaces_keep_imports_local() {
        let src = br#"<?php
namespace A {
    use Vendor\Thing as T;
    class One extends T {}
}
namespace B {
    class Two extends T {}
}
"#;
        let analysis = analyze(src, true);
        let one = analysis
            .name_refs
            .iter()
            .find(|r| resolve::name_text(&r.name) == "T")
            .unwrap();
        assert_eq!(
            analysis.contexts[one.ctx as usize].class_name(&one.name),
            "Vendor\\Thing"
        );
        let two = analysis
            .name_refs
            .iter()
            .filter(|r| resolve::name_text(&r.name) == "T")
            .count();
        assert_eq!(two, 2);
        let last = analysis.name_refs.last().unwrap();
        assert_eq!(analysis.contexts[last.ctx as usize].namespace, "B");
    }
}
