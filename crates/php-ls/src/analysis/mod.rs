//! Per-file analysis: declarations, name references, member references, call
//! sites and heritage edges extracted from the parsed AST.

pub mod builtins;
pub(crate) mod composer;
pub(crate) mod deprecation;
pub mod docblock;
pub mod index;
pub(crate) mod metadata;
pub(crate) mod methods;
pub(crate) mod positions;
pub(crate) mod reachability;
pub mod resolve;
pub mod symbols;
pub mod types;

use std::borrow::Cow;
use std::sync::Arc;

use php_ast::Span;
use php_lexer::{Token, TokenKind as K};
use php_parser::FormattingSyntax;
use resolve::NsContext;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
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

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum RefKind {
    Class,
    Function,
    Const,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum MemberKind {
    Method,
    Property,
    ClassConst,
}

/// A statically known receiver of a member access.
#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq, Debug)]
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
    /// Type at the member access, with deferred calls resolved against the live index.
    Value(#[serde(with = "index::disk_cache::shared_arc")] Arc<types::TypeRef>),
    Unknown,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ParamInfo {
    pub(crate) name_range: Option<lsp_types::Range>,
    pub name: String,
    pub type_text: Option<String>,
    pub default: Option<String>,
    pub by_ref: bool,
    pub variadic: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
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

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct NameRef {
    pub kind: RefKind,
    pub(crate) is_import: bool,
    pub(crate) call_form: CallForm,
    pub name: php_ast::Name,
    pub ctx: u32,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallForm {
    Other,
    Empty,
    Arguments,
}

/// Records which member references are real calls and need argument facts.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum MemberCallForm {
    No = 0,
    Ordinary = 1,
    Nullsafe = 2,
    Arguments = 3,
}

/// Keep the call form and chain flag in one byte in every indexed reference.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default)]
pub(crate) struct MemberCallSyntax(u8);

impl MemberCallSyntax {
    const CONTINUES: u8 = 1 << 2;
    const LATE_STATIC: u8 = 1 << 3;

    pub(crate) fn new(form: MemberCallForm, continues_nullsafe: bool) -> Self {
        Self(
            form as u8
                | if continues_nullsafe {
                    Self::CONTINUES
                } else {
                    0
                },
        )
    }

    pub(crate) fn form(self) -> MemberCallForm {
        match self.0 & !(Self::CONTINUES | Self::LATE_STATIC) {
            1 => MemberCallForm::Ordinary,
            2 => MemberCallForm::Nullsafe,
            3 => MemberCallForm::Arguments,
            _ => MemberCallForm::No,
        }
    }

    pub(crate) fn continues_nullsafe(self) -> bool {
        self.0 & Self::CONTINUES != 0
    }

    pub(crate) fn with_late_static(mut self, late_static: bool) -> Self {
        if late_static {
            self.0 |= Self::LATE_STATIC;
        }
        self
    }

    pub(crate) fn late_static(self) -> bool {
        self.0 & Self::LATE_STATIC != 0
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct MemberRef {
    pub(crate) call_syntax: MemberCallSyntax,
    pub kind: MemberKind,
    pub is_static: bool,
    pub(crate) object_binding: ObjectBinding,
    pub name: String,
    pub span: Span,
    pub receiver: Receiver,
    #[serde(with = "index::disk_cache::shared_arc::optional")]
    pub enclosing_class: Option<Arc<str>>,
    pub ctx: u32,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub enum CallTarget {
    /// written function name
    Function(php_ast::Name),
    /// Invocation through an expression whose callable target is known.
    Callable(#[serde(with = "index::disk_cache::shared_arc")] Arc<types::CallbackResult>),
    Method {
        receiver: Receiver,
        name: String,
        is_static: bool,
    },
    Constructor {
        class: String,
    },
    AnonymousConstructor {
        target: AnonymousConstructor,
        new_at: u32,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub enum AnonymousConstructor {
    Declared(usize),
    Composed(String),
    Inherited {
        parent: Option<String>,
        traits: Vec<String>,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub(crate) enum TraitMethodRule {
    Precedence {
        source: String,
        method: String,
        excluded: Vec<String>,
    },
    Alias(TraitAlias),
    Visibility {
        source: Option<String>,
        method: String,
        method_span: Span,
        visibility: MemberVisibility,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub(crate) struct TraitAlias {
    pub(crate) owner: String,
    pub(crate) source: Option<String>,
    pub(crate) method: String,
    pub(crate) method_span: Span,
    pub(crate) name: String,
    pub(crate) span: Span,
    pub(crate) visibility: Option<MemberVisibility>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MemberVisibility {
    #[default]
    Public,
    Protected,
    Private,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScopeKind {
    File,
    Function,
    Method,
    PropertyHook,
    Closure,
    ArrowFn,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ObjectBinding {
    #[default]
    Unbound,
    Bound,
    Rebindable {
        inherits_object: bool,
    },
}

impl ObjectBinding {
    pub(crate) fn has_this(self) -> bool {
        matches!(
            self,
            Self::Bound
                | Self::Rebindable {
                    inherits_object: true
                }
        )
    }

    fn for_closure(self, is_static: bool) -> Self {
        if is_static {
            Self::Unbound
        } else {
            Self::Rebindable {
                inherits_object: self.has_this(),
            }
        }
    }
}

/// One function-like body. Scope 0 is the file scope.
#[derive(Clone, Debug)]
pub struct Scope {
    pub parent: Option<usize>,
    pub kind: ScopeKind,
    pub span: Span,
    /// names captured with `use (...)`
    pub captures: Vec<String>,
    /// arrow functions inherit the enclosing scope implicitly
    pub implicit_parent: bool,
    /// The callable starts with PHP's implicit object binding.
    pub(crate) object_binding: ObjectBinding,
    /// Code in this scope can introduce a local with an unknown name.
    pub(crate) dynamic_locals: bool,
    /// Variables proven to exist at an arrow's creation point by a guard.
    pub(crate) guarded_captures: Box<[String]>,
    /// parameters and names assigned in this scope
    pub declared: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VariableOrigin {
    Ordinary,
    /// The closure-local write reads the outer value at creation.
    ValueCapture,
    /// Parameters and global imports can be named outside this scope.
    ExternalName,
}

/// One `$name` occurrence inside a scope.
#[derive(Clone, Debug)]
pub struct VarOccurrence {
    pub name: String,
    pub span: Span,
    pub scope: usize,
    pub write: bool,
    pub(crate) origin: VariableOrigin,
    /// read under `isset`/`empty`/`??`/`??=`/`@`/`unset`, where an undefined
    /// name is legal
    pub guarded: bool,
    pub(crate) unbound_this: bool,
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
    /// A condition fact, restore, or join rather than a write by PHP code.
    pub(crate) flow_only: bool,
    pub function: Option<usize>,
    pub scope: usize,
    /// position after the assigned expression
    pub at: u32,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct CallArg {
    /// position among the written arguments
    pub index: u32,
    /// named-argument name as written
    pub name: Option<String>,
    /// the whole argument range
    pub span: Span,
    /// `...$args`
    pub unpack: bool,
    pub(crate) literal_unpack: bool,
    /// the argument name when it is a plain `$variable`
    pub var: Option<String>,
    /// inferred type of the argument expression
    pub ty: types::TypeRef,
    /// a string literal PHP accepts as a number in coercive mode
    pub numeric_string: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct CallSite {
    /// The matching name or member reference for a direct function or method call.
    pub(crate) reference: Option<std::num::NonZeroU32>,
    pub(crate) continues_nullsafe: bool,
    pub target: CallTarget,
    /// the callee name token
    pub span: Span,
    /// index into `decls` of the enclosing function-like, if any
    pub enclosing: Option<usize>,
    /// the scope the call is written in
    pub scope: usize,
    pub args: Vec<CallArg>,
    #[serde(with = "index::disk_cache::shared_arc::optional")]
    pub(crate) argument_strings: metadata::ArgumentStrings,
    pub receiver_type: types::TypeRef,
    pub(crate) is_nullsafe: bool,
    pub callback_returns: Vec<types::CallbackReturn>,
    /// enclosing class, for resolving `self` in the callee's signature
    #[serde(with = "index::disk_cache::shared_arc::optional")]
    pub enclosing_class: Option<Arc<str>>,
    pub ctx: u32,
}

impl CallSite {
    pub(crate) fn closure_return_arguments(&self) -> types::CallArguments {
        types::CallArguments::for_closure(self.args.iter().map(|arg| {
            (
                arg.name.clone(),
                arg.ty.clone(),
                arg.unpack,
                arg.literal_unpack,
            )
        }))
    }

    pub(crate) fn return_arguments(&self) -> types::CallArguments {
        if matches!(&self.target, CallTarget::Callable(target)
            if matches!(target.as_ref(), types::CallbackResult::ClosureCallable { .. }))
        {
            return self.closure_return_arguments();
        }
        types::CallArguments {
            values: self
                .args
                .iter()
                .take_while(|arg| !arg.unpack)
                .map(|arg| (arg.name.clone(), arg.ty.clone()))
                .collect(),
            strings: self.argument_strings.clone(),
            callbacks: self.callback_returns.clone(),
            has_unpack: self.args.iter().any(|arg| arg.unpack),
            method_static: matches!(
                &self.target,
                CallTarget::Method {
                    is_static: true,
                    ..
                }
            ) || matches!(&self.target, CallTarget::Callable(target)
                if matches!(target.as_ref(), types::CallbackResult::MethodCallable { method_static: true, .. })),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeritageKind {
    Extends,
    Implements,
    UsesTrait,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Heritage {
    /// lowercase child FQN
    pub child: String,
    /// lowercase parent FQN
    pub parent: String,
    pub kind: HeritageKind,
    pub type_text: Option<String>,
}

#[derive(Clone)]
pub(crate) struct ReturnCheck {
    pub span: Span,
    pub contract: Arc<ReturnContract>,
    pub kind: ReturnCheckKind,
}

pub(crate) struct ReturnContract {
    pub native: Option<types::TypeRef>,
    pub documented: Option<types::TypeRef>,
}

/// Literal fields are present in the returned array, unlike optional
/// fields in a PHPDoc shape or fields inferred through another call.
#[derive(Clone)]
pub(crate) enum ReturnValue {
    Inferred(types::TypeRef),
    LiteralArray(Box<[(String, ReturnValue)]>),
}

#[derive(Clone)]
pub(crate) enum ReturnCheckKind {
    Explicit {
        value: Option<ReturnValue>,
        numeric_string: Option<bool>,
        arrow: bool,
    },
    Implicit {
        stop: Option<reachability::ExitCheck>,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub(crate) struct TryHandler {
    pub function: usize,
    pub span: Span,
    pub catches: Box<[String]>,
    pub suppresses: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub(crate) struct ThrowSite {
    pub function: usize,
    pub offset: u32,
    pub ty: types::TypeRef,
}

#[derive(Clone)]
pub struct FileAnalysis {
    pub(crate) records: Arc<IndexedRecords>,
    pub(crate) short_tags: bool,
    pub tokens: Vec<Token>,
    pub(crate) positions: positions::SourcePositions,
    pub(crate) formatting_syntax: Option<Arc<FormattingSyntax>>,
    pub(crate) repaired_tail: bool,
    pub parse_error: Option<SyntaxError>,
    pub calls: Vec<CallSite>,
    pub(crate) exit_regions: Vec<reachability::ExitRegion>,
    pub(crate) return_checks: Vec<ReturnCheck>,
    pub(crate) asserted_reads: Box<[(u32, types::TypeRef)]>,
    pub assignments: Vec<ValueAssign>,
    pub scopes: Vec<Scope>,
    pub vars: Vec<VarOccurrence>,
    /// the file's `declare(strict_types=1)`; PHP applies it at each call site
    pub strict_types: bool,
    pub(crate) doc_returns: Vec<(usize, types::TypeRef)>,
    /// Function and method name spans paired with the parser-attached PHPDoc span.
    pub(crate) parameter_doc_spans: Vec<(Span, Span)>,
    pub(crate) closure_renames: Vec<ClosureRename>,
}

#[derive(Clone)]
pub(crate) struct ClosureRename {
    pub(crate) scope: usize,
    pub(crate) params: Vec<(Span, bool)>,
    pub(crate) doc_span: Option<Span>,
    pub(crate) escapes: bool,
}

/// Immutable records used by both the open document and its workspace entry.
#[derive(serde::Serialize, serde::Deserialize, Default)]
pub struct IndexedRecords {
    pub contexts: Box<[NsContext]>,
    pub decls: Box<[Decl]>,
    pub name_refs: Box<[NameRef]>,
    pub member_refs: Box<[MemberRef]>,
    pub heritage: Box<[Heritage]>,
    pub(crate) class_aliases: Box<[ClassAlias]>,
    pub(crate) metadata: Option<Box<metadata::Metadata>>,
    /// lowercase FQNs of classes marked `#[AllowDynamicProperties]`
    pub dynamic_classes: Box<[String]>,
    pub(crate) hooked_properties: Box<[usize]>,
    pub(crate) documented_members: Box<[(usize, DocumentedMembers)]>,
    pub(crate) trait_method_rules: std::collections::HashMap<String, Vec<TraitMethodRule>>,
    pub(crate) literal_constants: Box<[(usize, types::ConstantLiteral)]>,
    pub(crate) literal_arrays: Box<[(usize, types::TypeRef)]>,
    pub(crate) defined_constants: Box<[DefinedConstant]>,
    pub(crate) body_returns: Box<[(usize, types::TypeRef)]>,
    pub(crate) throw_sites: Box<[ThrowSite]>,
    pub(crate) try_handlers: Box<[TryHandler]>,
    pub(crate) deprecations: Box<[(usize, deprecation::Deprecation)]>,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(crate) struct DefinedConstant {
    pub name: String,
    pub shadow: Option<String>,
    pub value: Option<types::ConstantLiteral>,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(crate) struct ClassAlias {
    pub name: String,
    pub target: String,
    /// An unqualified call may resolve to a namespaced function first.
    pub shadow: Option<String>,
}

impl std::ops::Deref for FileAnalysis {
    type Target = IndexedRecords;

    fn deref(&self) -> &Self::Target {
        &self.records
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub(crate) struct DocumentedMembers {
    properties: Vec<DocumentedProperty>,
    methods: Vec<DocumentedMethod>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub(crate) struct DocumentedMethod {
    pub method: docblock::DocMethod,
    pub range: lsp_types::Range,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub(crate) struct DocumentedProperty {
    pub param: docblock::DocParam,
    pub range: lsp_types::Range,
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
    analyze_file(src, short_tags, AnalysisMode::Index, None)
}

#[cfg(test)]
pub(crate) fn analyze_open(src: &[u8], short_tags: bool) -> FileAnalysis {
    analyze_file(src, short_tags, AnalysisMode::Open, None)
}

pub(crate) fn analyze_at(path: &std::path::Path, src: &[u8], short_tags: bool) -> FileAnalysis {
    analyze_file(src, short_tags, AnalysisMode::Index, Some(path))
}

pub(crate) fn analyze_diagnostics_at(
    path: &std::path::Path,
    src: &[u8],
    short_tags: bool,
) -> FileAnalysis {
    analyze_file(src, short_tags, AnalysisMode::Diagnostics, Some(path))
}

pub(crate) fn analyze_navigation_at(
    path: &std::path::Path,
    src: &[u8],
    short_tags: bool,
) -> FileAnalysis {
    analyze_file(src, short_tags, AnalysisMode::Navigation, Some(path))
}

pub(crate) fn analyze_open_at(
    path: &std::path::Path,
    src: &[u8],
    short_tags: bool,
) -> FileAnalysis {
    analyze_file(src, short_tags, AnalysisMode::Open, Some(path))
}

const ANONYMOUS_CLASS_PREFIX: &str = "\0anonymous:";

pub(crate) fn is_anonymous_class(class: &str) -> bool {
    class.starts_with(ANONYMOUS_CLASS_PREFIX)
}

pub(crate) fn display_type_name(class: &str) -> &str {
    if is_anonymous_class(class) {
        "anonymous class"
    } else {
        class
    }
}

enum AnalysisMode {
    Index,
    Navigation,
    Diagnostics,
    Open,
}

fn analyze_file(
    src: &[u8],
    short_tags: bool,
    mode: AnalysisMode,
    path: Option<&std::path::Path>,
) -> FileAnalysis {
    let collect_formatting_syntax = matches!(mode, AnalysisMode::Open);
    let (tokens, lex_errors) = php_lexer::tokenize_and_errors(src, short_tags);
    let mut analysis = FileAnalysis {
        records: Arc::new(IndexedRecords {
            contexts: Box::new([NsContext::new(String::new())]),
            ..IndexedRecords::default()
        }),
        short_tags,
        tokens,
        positions: positions::SourcePositions::default(),
        formatting_syntax: None,
        repaired_tail: false,
        parse_error: None,
        calls: Vec::new(),
        exit_regions: Vec::new(),
        return_checks: Vec::new(),
        asserted_reads: Box::default(),
        assignments: Vec::new(),
        scopes: vec![Scope {
            parent: None,
            kind: ScopeKind::File,
            span: Span::default(),
            captures: Vec::new(),
            implicit_parent: false,
            object_binding: ObjectBinding::Unbound,
            dynamic_locals: false,
            guarded_captures: Box::default(),
            declared: Vec::new(),
        }],
        vars: Vec::new(),
        strict_types: false,
        doc_returns: Vec::new(),
        parameter_doc_spans: Vec::new(),
        closure_renames: Vec::new(),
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

    let parsed = if collect_formatting_syntax {
        php_parser::parse_tokens_for_formatting(src, &analysis.tokens, lex_errors).map(
            |(program, syntax)| {
                analysis.formatting_syntax = Some(Arc::new(syntax));
                program
            },
        )
    } else {
        php_parser::parse_tokens(src, &analysis.tokens, lex_errors)
    };
    let mut symbol_text = Cow::Borrowed(text);
    let program = match parsed {
        Ok(program) => Some(program),
        Err(err) => {
            // The parser can report the start of the final token for EOF.
            let unexpected_eof = err
                .message
                .starts_with("syntax error, unexpected end of file");
            let recovery_offset = if unexpected_eof {
                src.len()
            } else {
                err.offset
            };
            let repaired = collect_formatting_syntax
                .then(|| repair_open_buffer(text, short_tags, &analysis.tokens, &err))
                .flatten();
            analysis.parse_error = Some(SyntaxError {
                line: err.line,
                offset: err.offset as u32,
                message: err.message,
            });
            if let Some((program, repaired, repaired_tail)) = repaired {
                analysis.repaired_tail = repaired_tail;
                symbol_text = Cow::Owned(repaired);
                Some(program)
            } else if err.scanner && err.offset < src.len() {
                None
            } else {
                recover_program(src, short_tags, &analysis.tokens, recovery_offset)
            }
        }
    };
    if path.is_some_and(metadata::is_metadata_file) {
        if analysis.parse_error.is_none()
            && let Some(program) = program
        {
            Arc::get_mut(&mut analysis.records)
                .expect("analysis under construction")
                .metadata = Some(Box::new(metadata::collect(&program)));
        }
        return analysis;
    }
    if let Some(program) = program {
        let symbols = symbols::build(
            &symbol_text,
            &program,
            &analysis.tokens,
            path,
            matches!(mode, AnalysisMode::Open | AnalysisMode::Diagnostics),
            matches!(mode, AnalysisMode::Open | AnalysisMode::Navigation),
        );
        *Arc::get_mut(&mut analysis.records).expect("analysis under construction") =
            IndexedRecords {
                contexts: symbols.contexts.into_boxed_slice(),
                decls: symbols.decls.into_boxed_slice(),
                literal_constants: symbols.literal_constants.into_boxed_slice(),
                literal_arrays: symbols.literal_arrays.into_boxed_slice(),
                defined_constants: symbols.defined_constants.into_boxed_slice(),
                body_returns: symbols.body_returns,
                throw_sites: symbols.throw_sites.into_boxed_slice(),
                try_handlers: symbols.try_handlers.into_boxed_slice(),
                deprecations: symbols.deprecations.into_boxed_slice(),
                name_refs: symbols.name_refs.into_boxed_slice(),
                member_refs: symbols.member_refs.into_boxed_slice(),
                hooked_properties: symbols.hooked_properties,
                heritage: symbols.heritage.into_boxed_slice(),
                class_aliases: symbols.class_aliases.into_boxed_slice(),
                metadata: None,
                dynamic_classes: symbols.dynamic_classes.into_boxed_slice(),
                documented_members: symbols.documented_members.into_boxed_slice(),
                trait_method_rules: symbols.trait_method_rules,
            };
        analysis.calls = symbols.calls;
        analysis.exit_regions = symbols.exit_regions;
        analysis.return_checks = symbols.return_checks;
        analysis.asserted_reads = symbols.asserted_reads;
        analysis.assignments = symbols.assignments;
        analysis.scopes = symbols.scopes;
        analysis.vars = symbols.vars;
        analysis.strict_types = symbols.strict_types;
        analysis.doc_returns = symbols.doc_returns;
        analysis.parameter_doc_spans = symbols.parameter_doc_spans;
        analysis.closure_renames = symbols.closure_renames;
        if collect_formatting_syntax {
            analysis.positions = positions::SourcePositions::new(&analysis);
        }
    }
    analysis
}

fn repair_open_buffer(
    text: &str,
    short_tags: bool,
    tokens: &[Token],
    original: &php_parser::ParseError,
) -> Option<(php_ast::Program, String, bool)> {
    let mut source = Cow::Borrowed(text);
    let mut tokens = Cow::Borrowed(tokens);
    let mut error = Cow::Borrowed(original);
    for _ in 0..4 {
        if error
            .message
            .starts_with("syntax error, unexpected end of file")
            || (error.scanner
                && error.offset == source.len()
                && error.message.starts_with("Unclosed '"))
        {
            return repair_incomplete_tail(&source, short_tags, &tokens)
                .map(|(program, repaired)| (program, repaired, true));
        }

        let mut next = None;
        for patch in statement_repairs(&source, &tokens, &error)
            .into_iter()
            .flatten()
        {
            let candidate = patch.apply(&source)?;
            match php_parser::parse_with(candidate.as_bytes(), short_tags) {
                Ok(program) => return Some((program, candidate, false)),
                Err(later) if later.offset > error.offset => {
                    next = Some((candidate, later));
                    break;
                }
                Err(_) => {}
            }
        }
        let (candidate, later) = next?;
        tokens = Cow::Owned(php_lexer::tokenize_with(candidate.as_bytes(), short_tags));
        source = Cow::Owned(candidate);
        error = Cow::Owned(later);
    }
    None
}

enum StatementRepair {
    Semicolon(usize),
    Mask(usize, usize),
}

impl StatementRepair {
    fn apply(self, text: &str) -> Option<String> {
        let mut text = text.to_owned();
        match self {
            Self::Semicolon(offset) => text.replace_range(offset..offset + 1, ";"),
            Self::Mask(start, end) => {
                let region = text.get(start..end)?;
                let masked: String = region
                    .bytes()
                    .map(|byte| {
                        if matches!(byte, b'\r' | b'\n') {
                            char::from(byte)
                        } else {
                            ' '
                        }
                    })
                    .collect();
                text.replace_range(start..end, &masked);
            }
        }
        Some(text)
    }
}

fn statement_repairs(
    text: &str,
    tokens: &[Token],
    error: &php_parser::ParseError,
) -> [Option<StatementRepair>; 2] {
    let at = tokens.partition_point(|token| token.end <= error.offset);
    let Some(token) = tokens.get(at) else {
        return [None, None];
    };
    if error.scanner {
        return [
            match token.kind {
                K::BadCharacter => Some(StatementRepair::Mask(token.start, token.end)),
                K::Char(b'}') if error.message.starts_with("Unclosed '") => {
                    broken_statement(text, tokens, at)
                }
                _ => None,
            },
            None,
        ];
    }

    let before = &tokens[..at];
    let previous = before.iter().rposition(|token| !token.is_trivia());
    let dangling = previous.and_then(|index| {
        let operator = tokens[index];
        (matches!(operator.kind, K::ObjectOperator | K::NullsafeObjectOperator)
            && matches!(token.kind, K::Char(b';' | b'}')))
        .then_some(StatementRepair::Mask(operator.start, operator.end))
    });
    let semicolon = previous.and_then(|index| {
        // Use a spare horizontal whitespace byte, leaving every line and
        // written token at its original offset.
        let gap = text.get(tokens[index].end..token.start)?;
        let next_statement = starts_expression_statement(token.kind)
            && matches!(
                tokens[index].kind,
                K::Variable
                    | K::String
                    | K::NameFullyQualified
                    | K::NameRelative
                    | K::NameQualified
                    | K::LNumber
                    | K::DNumber
                    | K::ConstantEncapsedString
                    | K::Char(b')' | b']')
            );
        if !(next_statement || error.message.contains("expecting \";\""))
            || !gap.contains(['\n', '\r'])
        {
            return None;
        }
        tokens[index + 1..at]
            .iter()
            .rev()
            .filter(|token| token.kind == K::Whitespace)
            .find_map(|token| {
                text.as_bytes()[token.start..token.end]
                    .iter()
                    .rposition(|byte| matches!(byte, b' ' | b'\t'))
                    .map(|offset| StatementRepair::Semicolon(token.start + offset))
            })
    });
    [dangling.or(semicolon), broken_statement(text, tokens, at)]
}

fn starts_expression_statement(kind: K) -> bool {
    matches!(
        kind,
        K::Variable
            | K::String
            | K::NameFullyQualified
            | K::NameRelative
            | K::NameQualified
            | K::Return
            | K::Echo
            | K::Throw
            | K::Print
            | K::New
    )
}

/// Mask a single expression statement. Recognize the next statement or
/// declaration boundary when the parser reports a missing delimiter there.
fn broken_statement(text: &str, tokens: &[Token], at: usize) -> Option<StatementRepair> {
    const WINDOW: usize = 256;
    let mut depth = 0usize;
    let boundary = tokens[..at]
        .iter()
        .enumerate()
        .rev()
        .take(WINDOW)
        .find_map(|(index, token)| {
            match token.kind {
                K::Char(b')' | b']') => depth += 1,
                K::Char(b'(' | b'[') | K::Attribute => depth = depth.saturating_sub(1),
                K::Char(b';' | b'{' | b'}') | K::OpenTag if depth == 0 => return Some(index),
                _ => {}
            }
            None
        })?;
    let start = tokens[boundary + 1..=at]
        .iter()
        .position(|token| !token.is_trivia())?
        + boundary
        + 1;
    if !starts_expression_statement(tokens[start].kind) {
        return None;
    }
    let mut nesting = Vec::new();
    let mut enclosed_error = false;
    let start_offset = tokens[start].start;
    for (index, token) in tokens.iter().enumerate().skip(start).take(WINDOW) {
        if token.start - start_offset > 8192 {
            return None;
        }
        if index > start {
            let interrupted = index == at
                && (token.kind == K::Char(b'}')
                    || token.kind == K::Char(b';') && !nesting.is_empty());
            if interrupted {
                return Some(StatementRepair::Mask(start_offset, token.start));
            }
            if index <= at && recovery_declaration_start(tokens, index, at) {
                // Leave leading comments and PHPDoc attached to the declaration.
                let previous = tokens[start..index]
                    .iter()
                    .rfind(|token| !token.is_trivia())?;
                if text.get(previous.end..token.start)?.contains(['\r', '\n']) {
                    return Some(StatementRepair::Mask(start_offset, previous.end));
                }
            }
        }
        if index == at {
            enclosed_error = !nesting.is_empty();
            if !enclosed_error
                && index != start
                && matches!(token.kind, K::Return | K::Echo | K::Throw | K::Print)
            {
                return None;
            }
        }
        match token.kind {
            K::Char(b'(') => nesting.push(b')'),
            K::Char(b'[') | K::Attribute => nesting.push(b']'),
            K::Char(close @ (b')' | b']')) => {
                if nesting.pop() != Some(close) {
                    return None;
                }
            }
            K::Char(b';') if nesting.is_empty() => {
                if index >= at && (enclosed_error || token.line == tokens[at].line) {
                    return Some(StatementRepair::Mask(start_offset, token.start));
                }
                return None;
            }
            K::Char(b'{' | b'}')
            | K::OpenTag
            | K::CloseTag
            | K::InlineHtml
            | K::Namespace
            | K::Class
            | K::Interface
            | K::Trait
            | K::Enum
            | K::Function => return None,
            _ => {}
        }
    }
    None
}

fn recovery_declaration_start(tokens: &[Token], index: usize, error: usize) -> bool {
    let token = tokens[index];
    let mut following = tokens[index + 1..]
        .iter()
        .take(32)
        .filter(|token| !token.is_trivia());
    match token.kind {
        K::Function => {
            // A named declaration can first be parsed as a closure. In
            // that case the unexpected token is its identifier.
            let mut name = following.next();
            if name.is_some_and(|token| {
                matches!(
                    token.kind,
                    K::AmpersandNotFollowedByVarOrVararg | K::AmpersandFollowedByVarOrVararg
                )
            }) {
                name = following.next();
            }
            name.is_some_and(|name| {
                name.kind == K::String && (index == error || name.start == tokens[error].start)
            })
        }
        K::Class | K::Interface | K::Trait | K::Enum => {
            index == error
                && following
                    .next()
                    .is_some_and(|token| token.kind == K::String)
        }
        // The parser may accept the attribute group as the beginning of a
        // closure expression and only fail at the declaration after it.
        K::Attribute => true,
        K::Namespace
        | K::Abstract
        | K::Final
        | K::Readonly
        | K::Public
        | K::Protected
        | K::Private => index == error,
        _ => false,
    }
}

/// Finish an open buffer's incomplete PHP tail without moving any written
/// tokens. Formatting and the syntax diagnostic keep using the original text.
fn repair_incomplete_tail(
    text: &str,
    short_tags: bool,
    tokens: &[Token],
) -> Option<(php_ast::Program, String)> {
    let tail = tokens.iter().rfind(|token| !token.is_trivia())?;
    if matches!(tail.kind, K::InlineHtml | K::CloseTag) {
        return None;
    }
    let mut closers = Vec::new();
    for token in tokens {
        match token.kind {
            K::Char(b'(') => closers.push(')'),
            K::Char(b'[') | K::Attribute => closers.push(']'),
            K::Char(b'{') | K::CurlyOpen | K::DollarOpenCurlyBraces => closers.push('}'),
            K::Char(close @ (b')' | b']' | b'}')) => {
                if closers.pop() != Some(char::from(close)) {
                    return None;
                }
            }
            _ => {}
        }
    }
    if closers.len() > 64 {
        return None;
    }
    let dangling_operator = matches!(
        tail.kind,
        K::ObjectOperator | K::NullsafeObjectOperator | K::PaamayimNekudotayim
    );
    // The common case is a trailing statement interrupted inside a block.
    // Already terminated statements and match arms can use plain closers.
    let has_block = closers.contains(&'}');
    let starts_with_terminator = has_block && !matches!(tail.kind, K::Char(b';' | b'}'));
    for terminate_blocks in [starts_with_terminator, !starts_with_terminator] {
        if terminate_blocks && !has_block {
            continue;
        }
        let mut repaired = text.to_owned();
        if dangling_operator {
            repaired.replace_range(
                tail.start..tail.end,
                if tail.end - tail.start == 3 {
                    "   "
                } else {
                    "  "
                },
            );
        }
        // Continue on a new line in case the buffer ends with a line comment.
        repaired.push('\n');
        let mut previous = None;
        for &close in closers.iter().rev() {
            if terminate_blocks && close == '}' && previous != Some('}') {
                repaired.push(';');
            }
            repaired.push(close);
            previous = Some(close);
        }
        repaired.push(';');
        if let Ok(program) = php_parser::parse_with(repaired.as_bytes(), short_tags) {
            return Some((program, repaired));
        }
    }
    None
}

/// Repair a dangling member operator without shifting any source positions,
/// or parse the complete prefix when the parser stopped at end of input.
fn recover_program(
    src: &[u8],
    short_tags: bool,
    tokens: &[Token],
    error: usize,
) -> Option<php_ast::Program> {
    let mut before = tokens
        .iter()
        .filter(|token| !token.is_trivia() && token.end <= error);
    if let Some(operator) = before.next_back()
        && matches!(operator.kind, K::ObjectOperator | K::NullsafeObjectOperator)
        && (error >= src.len() || matches!(src[error], b';' | b'}'))
    {
        let mut repaired = src.to_vec();
        repaired[operator.start..operator.end].fill(b' ');
        if error >= src.len() || src[error] == b'}' {
            repaired[operator.start] = b';';
        }
        return php_parser::parse_with(&repaired, short_tags).ok();
    }
    if error < src.len() {
        return None;
    }
    let boundary = tokens
        .iter()
        .rfind(|token| matches!(token.kind, K::Char(b';' | b'}') | K::CloseTag))?;
    php_parser::parse_with(&src[..boundary.end], short_tags).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_deferred_prefixes_between_chained_references() {
        let source = b"<?php function probe(Builder $b) { $b->first()->second()->third(); }";
        let analysis = analyze(source, true);
        let receiver = |name| {
            let reference = analysis
                .member_refs
                .iter()
                .find(|reference| reference.name == name)
                .unwrap();
            let Receiver::Value(ty) = &reference.receiver else {
                panic!("expected deferred receiver for {name}")
            };
            ty.as_ref()
        };
        let types::TypeRef::MethodReturn(first) = receiver("second") else {
            panic!("expected first call result");
        };
        let types::TypeRef::MethodReturn(second) = receiver("third") else {
            panic!("expected second call result");
        };
        let types::TypeRef::MethodReturn(prefix) = &second.receiver else {
            panic!("expected shared first call result");
        };
        assert!(Arc::ptr_eq(first, prefix));
        assert!(Arc::ptr_eq(&first.args, &second.args));
    }

    #[test]
    fn analyzes_long_unresolved_member_chains() {
        let source = format!("<?php $unknown{}->last();", "->step()->field".repeat(48));
        let analysis = analyze(source.as_bytes(), true);
        assert!(analysis.parse_error.is_none());
        assert_eq!(analysis.member_refs.len(), 97);
        assert!(matches!(
            analysis.member_refs.last().unwrap().receiver,
            Receiver::Unknown
        ));
    }

    #[test]
    fn dangling_member_preserves_declaration_positions_and_original_error() {
        let source = "<?php\nnamespace App;\nclass Before {}\n$x->;\n/** @return Before */\nfunction after() {}\n";
        let original = php_parser::parse_with(source.as_bytes(), true).unwrap_err();
        let analysis = analyze(source.as_bytes(), true);
        let diagnostic = analysis.parse_error.as_ref().unwrap();
        assert_eq!(diagnostic.offset as usize, original.offset);
        assert_eq!(diagnostic.message, original.message);
        let decl = analysis
            .decls
            .iter()
            .find(|decl| decl.name == "after")
            .unwrap();
        assert_eq!(decl.fqn, "App\\after");
        assert_eq!(decl.name_span.start as usize, source.find("after").unwrap());
        assert!(decl.doc.as_deref().unwrap().contains("@return Before"));
    }

    #[test]
    fn incomplete_call_at_eof_preserves_complete_prefix() {
        let analysis = analyze(b"<?php class Before {}\nwork(", true);
        assert!(analysis.parse_error.is_some());
        assert!(analysis.decls.iter().any(|decl| decl.name == "Before"));
    }

    #[test]
    fn unfinished_open_call_preserves_namespace_method_scope_and_diagnostic() {
        let source = "<?php\nnamespace Demo;\nclass Controller { function show(Service $service) {\n $service->run(['done' => '✓', // typing";
        let original = php_parser::parse_with(source.as_bytes(), true).unwrap_err();
        let analysis = analyze_open(source.as_bytes(), true);
        let error = analysis.parse_error.as_ref().unwrap();
        assert_eq!(error.offset as usize, original.offset);
        assert_eq!(error.message, original.message);
        assert!(analysis.formatting_syntax.is_none());
        let call = analysis
            .member_refs
            .iter()
            .find(|reference| reference.name == "run")
            .unwrap();
        assert_eq!(call.kind, MemberKind::Method);
        assert_eq!(call.span.start as usize, source.find("run").unwrap());
        assert_eq!(call.enclosing_class.as_deref(), Some(r"Demo\Controller"));
        assert!(analysis.decls.iter().any(|decl| decl.name == "show"));
    }

    #[test]
    fn repairs_incomplete_statements_without_moving_later_namespaces() {
        let source = r"<?php
namespace First {
    use Library\Service as Endpoint;
    function show(Endpoint $value) {
        $copy = $value
        $copy->start();
        $bad = ;
        echo broken(,
            1
        );
        $copy->finish();
    }
}
namespace Second {
    function after() {}
}";
        let original = php_parser::parse_with(source.as_bytes(), true).unwrap_err();
        let analysis = analyze_open(source.as_bytes(), true);
        let error = analysis.parse_error.as_ref().unwrap();
        assert_eq!(error.offset as usize, original.offset);
        assert_eq!(error.message, original.message);
        assert!(analysis.formatting_syntax.is_none());
        for name in ["start", "finish"] {
            let member = analysis
                .member_refs
                .iter()
                .find(|member| member.name == name)
                .unwrap();
            assert_eq!(member.span.start as usize, source.find(name).unwrap());
            assert!(
                matches!(&member.receiver, Receiver::Class(class) if class == r"Library\Service")
            );
        }
        assert!(
            analysis
                .decls
                .iter()
                .any(|decl| decl.fqn == r"Second\after")
        );
        assert!(!analysis.vars.iter().any(|var| var.name == "bad"));
    }

    #[test]
    fn recovers_declarations_after_unfinished_expressions() {
        for (source, names) in [
            (
                r#"<?php
class Before {}
$broken = lookup("🧪", [
    1
/** Documentation belongs to later. */
function &later() {}
class After {}
"#,
                &["Before", "later", "After"][..],
            ),
            (
                r"<?php
$broken =
function after_assignment() {}
function edit() {
    return broken(1
}
#[Example]
final class After {}
",
                &["after_assignment", "edit", "After"],
            ),
            (
                r"<?php
$broken = missing(1;
function after_semicolon() {}
$unfinished = missing(
#[Example]
final class After {}
",
                &["after_semicolon", "After"],
            ),
        ] {
            let original = php_parser::parse_with(source.as_bytes(), true).unwrap_err();
            let analysis = analyze_open(source.as_bytes(), true);
            let error = analysis.parse_error.as_ref().unwrap();
            assert_eq!(error.offset as usize, original.offset);
            assert_eq!(error.message, original.message);
            assert!(analysis.formatting_syntax.is_none());
            for &name in names {
                let declaration = analysis.decls.iter().find(|decl| decl.name == name);
                let declaration = declaration
                    .unwrap_or_else(|| panic!("missing {name} after {original:?}: {source}"));
                let span = declaration.name_span;
                assert_eq!(&source[span.start as usize..span.end as usize], name);
                if name == "After" && source.contains("#[Example]") {
                    assert!(source[declaration.span.start as usize..].starts_with("#[Example]"));
                }
                if name == "later" {
                    assert_eq!(
                        declaration.doc.as_deref(),
                        Some("Documentation belongs to later.")
                    );
                }
            }
            assert!(!analysis.vars.iter().any(|var| var.name == "broken"));
        }
    }

    #[test]
    fn recovers_a_stray_byte_but_preserves_mismatched_delimiter_errors() {
        let source = b"<?php function edit(Service $value) { \x01; $value->run(); }";
        let original = php_parser::parse_with(source, true).unwrap_err();
        assert!(original.scanner);
        let analysis = analyze_open(source, true);
        let error = analysis.parse_error.as_ref().unwrap();
        assert_eq!(error.offset as usize, original.offset);
        assert_eq!(error.message, original.message);
        assert!(
            analysis
                .member_refs
                .iter()
                .any(|member| member.name == "run")
        );

        let source = b"<?php function edit(Service $value) { broken([); $value->run(); }";
        let analysis = analyze_open(source, true);
        assert!(analysis.parse_error.is_some());
        assert!(analysis.member_refs.is_empty());
    }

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
        assert_eq!(run.receiver, Receiver::Class("App\\Service".into()));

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
