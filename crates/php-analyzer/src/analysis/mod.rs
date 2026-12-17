//! Per-file analysis: declarations, name references, member references, call
//! sites and heritage edges extracted from the parsed AST.

pub mod builtins;
pub(crate) mod callables;
pub(crate) mod composer;
mod constant_values;
pub(crate) mod deprecation;
pub mod docblock;
pub mod index;
pub(crate) mod index_strings;
pub(crate) mod metadata;
pub(crate) mod methods;
pub(crate) mod positions;
pub(crate) mod reachability;
pub mod resolve;
pub mod symbols;
pub mod types;

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use php_ast::Span;
use php_lexer::{Token, TokenKind as K};
use php_parser::{FormattingSyntax, SyntaxChange, VersionedSyntax};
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
    Class(#[serde(with = "index::disk_cache::shared_arc::string")] Arc<str>),
    /// `new X`
    New(#[serde(with = "index::disk_cache::shared_arc::string")] Arc<str>),
    /// Type at the member access, with deferred calls resolved against the live index.
    Value(ReceiverValue),
    Unknown,
}

/// A call or property result already has a shared payload. Keep that payload
/// directly instead of putting its type tag in a second heap allocation.
#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq, Debug)]
pub enum ReceiverValue {
    Method(#[serde(with = "index::disk_cache::shared_arc")] Arc<types::MethodResult>),
    Function(#[serde(with = "index::disk_cache::shared_arc")] Arc<types::FunctionResult>),
    Callable(#[serde(with = "index::disk_cache::shared_arc")] Arc<types::CallableCall>),
    Property(#[serde(with = "index::disk_cache::shared_arc")] Arc<types::PropertyResult>),
    Other(#[serde(with = "index::disk_cache::shared_arc")] Arc<types::TypeRef>),
}

impl ReceiverValue {
    pub(crate) fn as_type(&self) -> Cow<'_, types::TypeRef> {
        use types::TypeRef;

        Cow::Owned(match self {
            Self::Method(value) => TypeRef::MethodReturn(value.clone()),
            Self::Function(value) => TypeRef::FunctionReturn(value.clone()),
            Self::Callable(value) => TypeRef::CallableReturn(value.clone()),
            Self::Property(value) => TypeRef::PropertyRead(value.clone()),
            Self::Other(ty) => return Cow::Borrowed(ty),
        })
    }
}

impl Receiver {
    pub(super) fn value(ty: types::TypeRef) -> Self {
        use types::TypeRef;

        Self::Value(match ty {
            TypeRef::MethodReturn(value) => ReceiverValue::Method(value),
            TypeRef::FunctionReturn(value) => ReceiverValue::Function(value),
            TypeRef::CallableReturn(value) => ReceiverValue::Callable(value),
            TypeRef::PropertyRead(value) => ReceiverValue::Property(value),
            other => ReceiverValue::Other(Arc::new(other)),
        })
    }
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
    #[serde(with = "index::disk_cache::shared_arc::optional")]
    pub container: Option<Arc<str>>,
    pub name_span: Span,
    pub span: Span,
    pub line: u32,
    /// rendered declaration line for hover/completion
    pub detail: Box<str>,
    pub doc: Option<Box<str>>,
    pub params: Box<[ParamInfo]>,
    pub return_type: Option<Box<str>>,
    pub type_text: Option<Box<str>>,
    /// namespace context the declaration was written in
    pub ctx: u32,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct NameRef {
    pub kind: RefKind,
    pub(crate) is_import: bool,
    pub(crate) call_form: CallForm,
    pub name: php_ast::Name<ReferenceText>,
    pub ctx: u32,
}

/// The written bytes of a reference, shared by open and indexed files.
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceText(Arc<[u8]>);

impl ReferenceText {
    pub(super) fn new(bytes: &[u8], intern: impl FnOnce(&str) -> Arc<str>) -> Self {
        Self(match std::str::from_utf8(bytes) {
            Ok(text) => intern(text).into(),
            Err(_) => bytes.into(),
        })
    }
}

impl AsRef<[u8]> for ReferenceText {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl std::ops::Deref for ReferenceText {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_ref()
    }
}

impl serde::Serialize for ReferenceText {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.as_ref())
    }
}

impl<'de> serde::Deserialize<'de> for ReferenceText {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        struct Bytes<'a>(#[serde(borrow)] Cow<'a, [u8]>);

        Bytes::deserialize(deserializer).map(|bytes| Self::new(&bytes.0, index_strings::intern))
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallForm {
    Other,
    Empty,
    Arguments,
    ClassString,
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
    #[serde(with = "index::disk_cache::shared_arc::string")]
    pub name: Arc<str>,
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
    /// Possible named arguments contributed by this unpack. Positional
    /// arguments and proven positional-only unpacks have no entry here.
    pub(crate) named_unpack: Option<NamedUnpack>,
    /// the argument name when it is a plain `$variable`
    pub var: Option<String>,
    /// inferred type of the argument expression
    pub ty: types::TypeRef,
    /// a string literal PHP accepts as a number in coercive mode
    pub numeric_string: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) enum NamedUnpack {
    Unknown,
    WrapperParameter(u32),
    Keys(Box<[String]>),
    Literal(Box<[index::NamedLabel]>),
    Constant(#[serde(with = "index::disk_cache::shared_arc")] Arc<constant_values::Value>),
}

impl NamedUnpack {
    pub(crate) fn may_supply(
        &self,
        index: &index::WorkspaceIndex,
        mut relevant: impl FnMut(&str) -> bool,
    ) -> bool {
        match self {
            Self::Unknown | Self::WrapperParameter(_) => true,
            Self::Keys(keys) => keys.iter().any(|key| relevant(key)),
            Self::Literal(labels) => labels.iter().any(|label| relevant(&label.name)),
            Self::Constant(expression) => {
                let Some(constant_values::ResolvedValue::Array(fields)) =
                    constant_values::resolve_current_expression(index, expression)
                else {
                    return true;
                };
                fields
                    .iter()
                    .any(|(key, _)| constant_values::integer_key(key).is_none() && relevant(key))
            }
        }
    }
}

impl CallArg {
    pub(crate) fn unpacked_labels(&self) -> &[index::NamedLabel] {
        match &self.named_unpack {
            Some(NamedUnpack::Literal(labels)) => labels,
            _ => &[],
        }
    }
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
    /// Value of a dynamic callee before evaluation of its arguments.
    pub(crate) indirect_callee: Option<Box<types::IndirectCallee>>,
    pub(crate) forwarded: Box<[index::NamedCall]>,
    pub(crate) is_nullsafe: bool,
    pub callback_returns: Vec<types::CallbackReturn>,
    /// enclosing class, for resolving `self` in the callee's signature
    #[serde(with = "index::disk_cache::shared_arc::optional")]
    pub enclosing_class: Option<Arc<str>>,
    pub ctx: u32,
}

impl CallSite {
    pub(crate) fn named_labels(&self) -> impl Iterator<Item = (&str, Span, &str, bool)> {
        self.args.iter().flat_map(|arg| {
            let written = arg.name.as_deref().and_then(|name| {
                let end = arg.span.start.checked_add(name.len().try_into().ok()?)?;
                Some((
                    name,
                    Span {
                        start: arg.span.start,
                        end,
                    },
                    name,
                    false,
                ))
            });
            written
                .into_iter()
                .chain(arg.unpacked_labels().iter().map(|label| {
                    (
                        label.name.as_str(),
                        label.span,
                        label.written(),
                        label.repeated,
                    )
                }))
        })
    }

    pub(crate) fn has_uneditable_named_unpack(&self) -> bool {
        self.args.iter().any(|arg| {
            arg.named_unpack
                .as_ref()
                .is_some_and(|unpack| !matches!(unpack, NamedUnpack::Literal(_)))
        })
    }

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
        let unpack = self.args.iter().position(|arg| arg.unpack);
        types::CallArguments {
            values: self.args[..unpack.unwrap_or(self.args.len())]
                .iter()
                .map(|arg| (arg.name.clone(), arg.ty.clone()))
                .collect(),
            strings: self.argument_strings.clone(),
            callbacks: self.callback_returns.clone(),
            has_unpack: unpack.is_some(),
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
    pub(crate) options: AnalysisOptions,
    pub tokens: Vec<Token>,
    pub(crate) positions: positions::SourcePositions,
    pub(crate) formatting_syntax: Option<Arc<FormattingSyntax>>,
    pub(crate) template_selectors: OnceLock<Arc<TemplateSelectors>>,
    pub(crate) repaired_tail: bool,
    pub parse_error: Option<SyntaxError>,
    additional_parse_errors: Vec<SyntaxError>,
    pub(crate) versioned_syntax: Vec<VersionedSyntax>,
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

#[derive(Default)]
pub(crate) struct TemplateSelectors {
    pub(crate) ids: Vec<(String, Span)>,
    pub(crate) classes: Vec<(String, Span)>,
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
    pub(crate) constant_values: Box<[(usize, constant_values::Value)]>,
    pub(crate) defined_constants: Box<[DefinedConstant]>,
    pub(crate) body_returns: Box<[(usize, types::TypeRef)]>,
    pub(crate) callable_body_returns: Box<[types::CallableBodyReturn]>,
    pub(crate) array_wrappers: Box<[(u32, index::ArrayWrapper)]>,
    pub(crate) array_call_inputs: Box<[(u32, index::ArrayCallInput)]>,
    pub(crate) callable_string_hashes: Box<[u64]>,
    pub(crate) opaque_array_invocation: bool,
    pub(crate) factories: index::FactoryRecords,
    pub(crate) throw_sites: Box<[ThrowSite]>,
    pub(crate) try_handlers: Box<[TryHandler]>,
    pub(crate) deprecations: Box<[(usize, deprecation::Deprecation)]>,
}

impl IndexedRecords {
    pub(crate) fn array_wrapper(&self, ordinal: u32) -> Option<&index::ArrayWrapper> {
        let slot = self
            .array_wrappers
            .binary_search_by_key(&ordinal, |(id, _)| *id)
            .ok()?;
        Some(&self.array_wrappers[slot].1)
    }

    pub(crate) fn array_call_input(&self, reference: u32) -> Option<&index::ArrayCallInput> {
        let slot = self
            .array_call_inputs
            .binary_search_by_key(&reference, |(id, _)| *id)
            .ok()?;
        Some(&self.array_call_inputs[slot].1)
    }

    pub(crate) fn returned_callable(&self, start: u32) -> Option<&types::CallbackResult> {
        let index = self
            .callable_body_returns
            .binary_search_by_key(&start, |body| body.start)
            .ok()?;
        Some(&self.callable_body_returns[index].target)
    }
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

impl SyntaxError {
    pub(crate) fn span(&self, text: &str) -> Span {
        let width = text
            .get(self.offset as usize..)
            .and_then(|tail| tail.chars().next())
            .map_or(0, |character| character.len_utf8() as u32);
        Span {
            start: self.offset,
            end: self.offset.saturating_add(width),
        }
    }
}

impl From<php_parser::ParseError> for SyntaxError {
    fn from(error: php_parser::ParseError) -> Self {
        Self {
            line: error.line,
            offset: error.offset as u32,
            message: error.message,
        }
    }
}

impl FileAnalysis {
    pub(crate) fn syntax_errors(&self) -> impl Iterator<Item = &SyntaxError> {
        self.parse_error.iter().chain(&self.additional_parse_errors)
    }

    pub(crate) fn version_diagnostic(
        &self,
        range: lsp_types::Range,
        syntax: &VersionedSyntax,
    ) -> VersionDiagnostic {
        let (major, minor) = syntax.version;
        let (target_major, target_minor) = self.options.builtins.version().minor();
        let change = match syntax.change {
            SyntaxChange::Requires => "requires",
            SyntaxChange::Deprecated => "deprecated in",
            SyntaxChange::Removed => "removed in",
        };
        let mut message = format!(
            "{} ({change} PHP {major}.{minor}, target PHP {target_major}.{target_minor})",
            syntax.feature,
        );
        if let Some(replacement) = syntax.replacement {
            message.push_str(". Use ");
            message.push_str(replacement);
            message.push_str(" instead");
        }
        VersionDiagnostic {
            range,
            message,
            deprecated: syntax.change == SyntaxChange::Deprecated,
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct VersionDiagnostic {
    pub(crate) range: lsp_types::Range,
    pub(crate) message: String,
    pub(crate) deprecated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AnalysisOptions {
    pub short_tags: bool,
    pub builtins: builtins::Catalog,
}

impl From<&crate::config::Config> for AnalysisOptions {
    fn from(config: &crate::config::Config) -> Self {
        Self {
            short_tags: config.short_open_tag,
            builtins: builtins::Catalog::new(config.php_version),
        }
    }
}

impl AnalysisOptions {
    pub(crate) fn grammar_target(self) -> Option<crate::php_version::Minor> {
        let target = self.builtins.version();
        (target != crate::php_version::PhpVersion::default()).then(|| target.minor())
    }

    pub(crate) fn default_version(short_tags: bool) -> Self {
        Self {
            short_tags,
            builtins: builtins::Catalog::default(),
        }
    }
}

/// Tokenizes and analyses one file. `src` must be the exact bytes the
/// client's text represents.
pub fn analyze(src: &[u8], short_tags: bool) -> FileAnalysis {
    analyze_file(
        src,
        AnalysisOptions::default_version(short_tags),
        AnalysisMode::Index,
        None,
    )
}

#[cfg(test)]
pub(crate) fn analyze_open(src: &[u8], short_tags: bool) -> FileAnalysis {
    analyze_file(
        src,
        AnalysisOptions::default_version(short_tags),
        AnalysisMode::Open,
        None,
    )
}

pub(crate) fn analyze_at(
    path: &std::path::Path,
    src: &[u8],
    options: AnalysisOptions,
) -> FileAnalysis {
    analyze_file(src, options, AnalysisMode::Index, Some(path))
}

pub(crate) fn analyze_diagnostics_at(
    path: &std::path::Path,
    src: &[u8],
    options: AnalysisOptions,
) -> FileAnalysis {
    analyze_file(src, options, AnalysisMode::Diagnostics, Some(path))
}

pub(crate) fn analyze_navigation_at(
    path: &std::path::Path,
    src: &[u8],
    options: AnalysisOptions,
) -> FileAnalysis {
    analyze_file(src, options, AnalysisMode::Navigation, Some(path))
}

pub(crate) fn analyze_open_at(
    path: &std::path::Path,
    src: &[u8],
    options: AnalysisOptions,
) -> FileAnalysis {
    analyze_file(src, options, AnalysisMode::Open, Some(path))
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

#[derive(Clone, Copy)]
enum AnalysisMode {
    Index,
    Navigation,
    Diagnostics,
    Open,
}

fn analyze_file(
    src: &[u8],
    options: AnalysisOptions,
    mode: AnalysisMode,
    path: Option<&std::path::Path>,
) -> FileAnalysis {
    let short_tags = options.short_tags;
    let collect_formatting_syntax = matches!(mode, AnalysisMode::Open);
    let version_check = options.grammar_target();
    let (tokens, lex_errors) = php_parser::tokenize_for_editor(src, short_tags, version_check);
    let mut analysis = FileAnalysis {
        records: Arc::new(IndexedRecords {
            contexts: Box::new([NsContext::new(String::new())]),
            ..IndexedRecords::default()
        }),
        options,
        tokens,
        positions: positions::SourcePositions::default(),
        formatting_syntax: None,
        template_selectors: OnceLock::new(),
        repaired_tail: false,
        parse_error: None,
        additional_parse_errors: Vec::new(),
        versioned_syntax: Vec::new(),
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

    let parsed = php_parser::parse_tokens_for_editor(
        src,
        &analysis.tokens,
        lex_errors,
        collect_formatting_syntax,
        version_check,
    );
    let mut symbol_text = Cow::Borrowed(text);
    let program = match parsed {
        Ok(parsed) => {
            analysis.formatting_syntax = parsed.formatting.map(Arc::new);
            analysis.versioned_syntax = parsed.versioned_syntax;
            Some(parsed.program)
        }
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
            let repaired = repair_buffer(
                text,
                short_tags,
                &analysis.tokens,
                &err,
                collect_formatting_syntax,
                version_check,
                &mut analysis.additional_parse_errors,
            );
            let scanner_failed = err.scanner && err.offset < src.len();
            analysis.parse_error = Some(err.into());
            let repaired = repaired.map(|(parsed, source, repaired_tail)| {
                analysis.versioned_syntax = parsed.versioned_syntax;
                analysis
                    .versioned_syntax
                    .retain(|syntax| syntax.span.end as usize <= src.len());
                (parsed.program, source, repaired_tail)
            });
            if let Some((program, repaired, repaired_tail)) = repaired
                && collect_formatting_syntax
            {
                analysis.repaired_tail = repaired_tail;
                symbol_text = Cow::Owned(repaired);
                Some(program)
            } else if scanner_failed {
                None
            } else {
                recover_program(
                    src,
                    short_tags,
                    &analysis.tokens,
                    recovery_offset,
                    version_check,
                )
                .map(|parsed| {
                    if analysis.versioned_syntax.is_empty() {
                        analysis.versioned_syntax = parsed.versioned_syntax;
                    }
                    parsed.program
                })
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
            options.builtins,
            matches!(mode, AnalysisMode::Open | AnalysisMode::Diagnostics),
            matches!(mode, AnalysisMode::Open | AnalysisMode::Navigation),
        );
        drop(program);
        *Arc::get_mut(&mut analysis.records).expect("analysis under construction") =
            IndexedRecords {
                contexts: symbols.contexts.into_boxed_slice(),
                decls: freeze_records(symbols.decls, mode),
                literal_constants: symbols.literal_constants.into_boxed_slice(),
                constant_values: symbols.constant_values.into_boxed_slice(),
                defined_constants: symbols.defined_constants.into_boxed_slice(),
                body_returns: symbols.body_returns,
                callable_body_returns: symbols.callable_body_returns,
                array_wrappers: symbols.array_wrappers,
                array_call_inputs: symbols.array_call_inputs,
                callable_string_hashes: symbols.callable_string_hashes,
                opaque_array_invocation: symbols.opaque_array_invocation,
                factories: symbols.factories,
                throw_sites: symbols.throw_sites.into_boxed_slice(),
                try_handlers: symbols.try_handlers.into_boxed_slice(),
                deprecations: symbols.deprecations.into_boxed_slice(),
                name_refs: freeze_records(symbols.name_refs, mode),
                member_refs: freeze_records(symbols.member_refs, mode),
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

fn freeze_records<T>(mut records: Vec<T>, mode: AnalysisMode) -> Box<[T]> {
    // The allocator can keep the original size class when shrinking a Vec.
    // Move substantially oversized buffers before retaining them in the index.
    let excess = records.capacity() - records.len();
    if matches!(mode, AnalysisMode::Index)
        && excess >= records.len() / 8
        && excess.saturating_mul(size_of::<T>()) >= 512
    {
        let mut packed = Vec::with_capacity(records.len());
        packed.append(&mut records);
        return packed.into_boxed_slice();
    }
    records.into_boxed_slice()
}

/// Discover subsequent syntax errors by repairing one statement at a time.
/// Open documents also use the repaired AST for editor features.
fn repair_buffer(
    text: &str,
    short_tags: bool,
    tokens: &[Token],
    original: &php_parser::ParseError,
    open: bool,
    target: Option<crate::php_version::Minor>,
    errors: &mut Vec<SyntaxError>,
) -> Option<(php_parser::EditorParse, String, bool)> {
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
            return open
                .then(|| repair_incomplete_tail(&source, short_tags, &tokens, target))
                .flatten()
                .map(|(program, repaired)| (program, repaired, true));
        }

        let mut next = None;
        for patch in statement_repairs(&source, &tokens, &error)
            .into_iter()
            .flatten()
        {
            let end = patch.end();
            let candidate = patch.apply(&source)?;
            match parse_repaired(candidate.as_bytes(), short_tags, target) {
                Ok(program) => return Some((program, candidate, false)),
                Err(later) if later.offset > error.offset && later.offset >= end => {
                    next = Some((candidate, later));
                    break;
                }
                Err(_) => {}
            }
        }
        let (candidate, later) = next?;
        errors.push(later.clone().into());
        tokens =
            Cow::Owned(php_parser::tokenize_for_editor(candidate.as_bytes(), short_tags, target).0);
        source = Cow::Owned(candidate);
        error = Cow::Owned(later);
    }
    None
}

fn parse_repaired(
    source: &[u8],
    short_tags: bool,
    target: Option<crate::php_version::Minor>,
) -> Result<php_parser::EditorParse, php_parser::ParseError> {
    let (tokens, errors) = php_parser::tokenize_for_editor(source, short_tags, target);
    php_parser::parse_tokens_for_editor(source, &tokens, errors, false, target)
}

enum StatementRepair {
    Semicolon(usize),
    Mask(usize, usize),
}

impl StatementRepair {
    fn end(&self) -> usize {
        match *self {
            Self::Semicolon(offset) => offset + 1,
            Self::Mask(_, end) => end,
        }
    }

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
    if token.kind == K::BadCharacter {
        return [Some(StatementRepair::Mask(token.start, token.end)), None];
    }
    if error.scanner {
        return [
            match token.kind {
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
    target: Option<crate::php_version::Minor>,
) -> Option<(php_parser::EditorParse, String)> {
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
            K::Char(close @ (b')' | b']' | b'}')) if closers.pop() != Some(char::from(close)) => {
                return None;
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
        if let Ok(program) = parse_repaired(repaired.as_bytes(), short_tags, target) {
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
    target: Option<crate::php_version::Minor>,
) -> Option<php_parser::EditorParse> {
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
        return parse_repaired(&repaired, short_tags, target).ok();
    }
    if error < src.len() {
        return None;
    }
    let boundary = tokens
        .iter()
        .rfind(|token| matches!(token.kind, K::Char(b';' | b'}') | K::CloseTag))?;
    parse_repaired(&src[..boundary.end], short_tags, target).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_text_reuses_scanned_names_and_preserves_raw_bytes_in_snapshots() {
        let strings = Arc::new(index_strings::ScanStrings::default());
        let _active = strings.install();
        let analysis = analyze(b"<?php scan_name(); scan_name();", true);
        let mut names = analysis.name_refs.to_vec();
        assert_eq!(names.len(), 2);
        assert!(Arc::ptr_eq(&names[0].name.text.0, &names[1].name.text.0));
        let mut raw = names[0].clone();
        raw.name.text = ReferenceText::new(b"raw_\xff", index_strings::intern);
        names.push(raw);

        let config = bincode::config::standard();
        let bytes = bincode::serde::encode_to_vec(&names, config).unwrap();
        let (restored, consumed): (Box<[NameRef]>, _) =
            bincode::serde::borrow_decode_from_slice(&bytes, config).unwrap();
        assert_eq!(consumed, bytes.len());
        assert_eq!(restored[2].name.text.as_ref(), b"raw_\xff");
        assert!(Arc::ptr_eq(&names[0].name.text.0, &restored[0].name.text.0));
    }

    #[test]
    fn shares_deferred_prefixes_between_chained_references() {
        let source = b"<?php function probe(Builder $b) { $b->first()->second()->third(); }";
        let analysis = analyze(source, true);
        let receiver = |name: &str| {
            let reference = analysis
                .member_refs
                .iter()
                .find(|reference| reference.name.as_ref() == name)
                .unwrap();
            let Receiver::Value(ty) = &reference.receiver else {
                panic!("expected deferred receiver for {name}")
            };
            ty.as_type().into_owned()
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
        assert!(Arc::ptr_eq(&first, prefix));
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
            .find(|reference| reference.name.as_ref() == "run")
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
                .find(|member| member.name.as_ref() == name)
                .unwrap();
            assert_eq!(member.span.start as usize, source.find(name).unwrap());
            assert!(
                matches!(&member.receiver, Receiver::Class(class) if class.as_ref() == r"Library\Service")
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
    fn bad_character_recovery_masks_only_the_invalid_byte() {
        let source = "<?php function f\x7f() {}";
        let analysis = analyze_open(source.as_bytes(), true);
        let error = analysis.parse_error.as_ref().unwrap();
        assert_eq!(error.offset as usize, source.find('\x7f').unwrap());
        assert!(analysis.decls.iter().any(|decl| decl.name == "f"));
    }

    #[test]
    fn syntax_diagnostics_stop_at_the_repair_budget() {
        let source = format!("<?php\n{}", "$bad = ;\n".repeat(8));
        for analysis in [
            analyze(source.as_bytes(), true),
            analyze_open(source.as_bytes(), true),
        ] {
            let lines: Vec<_> = analysis.syntax_errors().map(|error| error.line).collect();
            assert_eq!(lines, [2, 3, 4, 5, 6]);
        }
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
        assert!(!original.scanner);
        assert_eq!(
            original.offset,
            source.iter().position(|&b| b == 1).unwrap()
        );
        let analysis = analyze_open(source, true);
        let error = analysis.parse_error.as_ref().unwrap();
        assert_eq!(error.offset as usize, original.offset);
        assert_eq!(error.message, original.message);
        assert!(
            analysis
                .member_refs
                .iter()
                .any(|member| member.name.as_ref() == "run")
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
            decl(&analysis, "helper").detail.as_ref(),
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
        assert!(Arc::ptr_eq(
            decl(&analysis, "run").container.as_ref().unwrap(),
            decl(&analysis, "count").container.as_ref().unwrap(),
        ));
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
            .find(|member| member.name.as_ref() == "count")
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
            .find(|member| member.name.as_ref() == "run")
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
