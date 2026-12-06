//! Best-effort type information.
//!
//! Resolution here is what turns a receiver expression into a class name for
//! completion and navigation, and what `diagnostics.typeErrors` compares at
//! call sites. Anything it cannot prove is [`TypeRef::Unknown`], which callers
//! never report.

use std::{
    borrow::Cow,
    cell::Cell,
    collections::{HashSet, VecDeque},
    sync::Arc,
};

use php_ast::{Span, Type};

use super::resolve::{NsContext, is_builtin_type, name_text};
use super::{
    Decl, DeclKind, FileAnalysis, builtins, docblock,
    index::{DeclLocation, FileIndex, WorkspaceIndex},
    metadata,
};

/// A declared or inferred type, precise enough for compatibility checks.
use super::index::disk_cache::shared_arc;

type ScalarName = &'static str;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub enum TypeRef {
    /// nothing is known; never reported
    #[default]
    Unknown,
    /// a class FQN, case preserved (`Foo`, `\A\B`)
    Class(String),
    ClassString(String),
    Generic(Box<TypeRef>, Vec<TypeRef>),
    /// a builtin type: `int`, `float`, `string`, `bool`, `array`, `iterable`,
    /// `object`, `callable`, `mixed`, `null`, `true`, `false`, `void`, `never`
    Scalar(#[serde(deserialize_with = "deserialize_scalar")] ScalarName),
    /// Exact values used for PHPDoc conditions and array offsets.
    IntegerArgument(i64),
    StringLiteral(#[serde(with = "shared_arc")] Arc<str>),
    Constant(#[serde(with = "shared_arc")] Arc<ConstantReference>),
    /// A named call whose declaration is resolved against the live index.
    FunctionReturn(#[serde(with = "shared_arc")] Arc<FunctionResult>),
    CallableReturn(#[serde(with = "shared_arc")] Arc<CallableCall>),
    /// Known fields and whether additional keys are permitted.
    ArrayShape(Vec<ArrayShapeField>, bool),
    ArrayElement(Box<Self>, ArrayKey<Self>),
    KeyOf(Box<Self>),
    OffsetType(Box<Self>, Box<Self>),
    Iteration(Box<Self>, bool),
    MethodReturn(#[serde(with = "shared_arc")] Arc<MethodResult>),
    CallbackParameter(#[serde(with = "shared_arc")] Arc<CallbackParameter>),
    /// An argument after a call, optionally on a known boolean outcome.
    CallOutput(
        #[serde(with = "shared_arc")] Arc<CallOutput>,
        usize,
        Option<bool>,
    ),
    AssertedMember(#[serde(with = "shared_arc")] Arc<AssertedMemberValue>),
    DynamicClass(#[serde(with = "shared_arc")] Arc<TypeRef>),
    PropertyRead(#[serde(with = "shared_arc")] Arc<PropertyResult>),
    NullsafeChain(#[serde(with = "shared_arc")] Arc<NullsafeChain>),
    Narrowed(#[serde(with = "shared_arc")] Arc<TypeNarrowing>),
    Union(Vec<TypeRef>),
    Intersection(Vec<TypeRef>),
    LocalDocAlias(#[serde(with = "shared_arc")] Arc<LocalDocAlias>),
    ValueOf(Box<Self>),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ArrayShapeField {
    pub(crate) key: String,
    pub(crate) ty: TypeRef,
    pub(crate) optional: bool,
}

impl ArrayShapeField {
    pub(crate) fn required(key: String, ty: TypeRef) -> Self {
        Self {
            key,
            ty,
            optional: false,
        }
    }

    fn with_type(&self, ty: TypeRef) -> Self {
        Self {
            key: self.key.clone(),
            ty,
            optional: self.optional,
        }
    }
}

/// Resolve body annotations against the current workspace, including imports
/// whose provider was edited after this file was analyzed.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LocalDocAlias {
    #[serde(with = "shared_arc")]
    pub(super) owner: Arc<str>,
    pub(super) text: String,
    pub(super) source: LocalDocSource,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(super) enum LocalDocSource {
    Parameter { native: TypeRef, variadic: bool },
    Assignment(TypeRef),
    Return { templates: Vec<String> },
}

impl LocalDocAlias {
    fn callable_annotation<'a>(
        &'a self,
        index: &'a WorkspaceIndex,
    ) -> Option<CallableAnnotation<'a>> {
        if let LocalDocSource::Parameter { native, variadic } = &self.source
            && (*variadic
                || !native.alternatives().iter().any(|ty| {
                    matches!(
                        ty,
                        TypeRef::Unknown | TypeRef::Scalar("mixed" | "object" | "callable")
                    ) || is_closure(ty)
                }))
        {
            return None;
        }
        let aliases = ClassTypeAliases::new(index, &self.owner)?;
        CallableAnnotation::new(&self.text, Some(aliases))
    }

    pub(crate) fn callable_parameters(
        &self,
        index: &WorkspaceIndex,
    ) -> Option<Vec<CallableDocParam>> {
        let annotation = self.callable_annotation(index)?;
        let scope = annotation.aliases?;
        let signature = callable_parts(&annotation.text)?;
        Some(
            signature
                .parameters
                .iter()
                .map(|param| CallableDocParam {
                    name: param.name.unwrap_or_default().to_owned(),
                    slot: CallableSlot::plain(annotation.parameter_type(
                        index,
                        param.text,
                        scope.ctx,
                        None,
                        &[],
                        Some(&self.owner),
                    )),
                    by_ref: param.by_ref,
                    variadic: param.variadic,
                    optional: param.optional,
                })
                .collect(),
        )
    }

    pub(crate) fn callable_contract(&self, index: &WorkspaceIndex) -> Option<CallableContract> {
        self.callable_annotation(index)?;
        let aliases = ClassTypeAliases::new(index, &self.owner)?;
        documented_callable_contract(
            index,
            &self.text,
            Some(aliases),
            aliases.ctx,
            None,
            &[],
            Some(&self.owner),
        )
    }

    pub(crate) fn callable_return(&self, index: &WorkspaceIndex) -> TypeRef {
        let Some(annotation) = self.callable_annotation(index) else {
            return TypeRef::Unknown;
        };
        let Some(scope) = annotation.aliases else {
            return TypeRef::Unknown;
        };
        callable_parts(&annotation.text)
            .and_then(|signature| signature.output)
            .map_or(TypeRef::Unknown, |text| {
                annotation.parameter_type(index, text, scope.ctx, None, &[], Some(&self.owner))
            })
    }

    fn resolve(&self, index: &WorkspaceIndex) -> TypeRef {
        let bindings: Vec<_> = match &self.source {
            LocalDocSource::Return { templates } => templates
                .iter()
                .map(|name| (name.clone(), TypeRef::Unknown))
                .collect(),
            _ => Vec::new(),
        };
        let annotated = ClassTypeAliases::new(index, &self.owner)
            .and_then(|aliases| {
                aliases.substitute(&self.text, aliases.ctx, aliases.owner, &bindings)
            })
            .filter(|ty| !matches!(ty, TypeRef::Unknown | TypeRef::Scalar("void" | "never")));
        match &self.source {
            LocalDocSource::Parameter { native, variadic } => {
                let ty = annotated
                    .filter(|doc| *native == TypeRef::Unknown || within_bound(index, doc, native))
                    .unwrap_or_else(|| native.clone());
                if *variadic { variadic_array(ty) } else { ty }
            }
            LocalDocSource::Assignment(fallback) => {
                annotated.unwrap_or_else(|| resolve_value(index, fallback))
            }
            LocalDocSource::Return { .. } => annotated.unwrap_or_default(),
        }
    }
}

/// A PHP array offset. Keep value-dependent keys until the workspace (or
/// a higher-order call's callback inputs) can resolve them.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ArrayKey<T> {
    Unknown,
    Literal(String),
    Value(Box<T>),
    Choices(Box<[Self]>),
}

impl<T> ArrayKey<T> {
    fn map_values<U>(&self, map: &mut impl FnMut(&T) -> ArrayKey<U>) -> ArrayKey<U> {
        match self {
            Self::Unknown => ArrayKey::Unknown,
            Self::Literal(key) => ArrayKey::Literal(key.clone()),
            Self::Value(value) => map(value),
            Self::Choices(keys) => {
                ArrayKey::Choices(keys.iter().map(|key| key.map_values(map)).collect())
            }
        }
    }

    fn has_value(&self) -> bool {
        match self {
            Self::Value(_) => true,
            Self::Choices(keys) => keys.iter().any(Self::has_value),
            _ => false,
        }
    }
}

impl TypeRef {
    pub(crate) fn literal_scalar(&self) -> Option<&'static str> {
        match self {
            Self::IntegerArgument(_) => Some("int"),
            Self::StringLiteral(_) => Some("string"),
            _ => None,
        }
    }

    pub(crate) fn alternatives(&self) -> &[Self] {
        match self {
            Self::Union(parts) => parts,
            _ => std::slice::from_ref(self),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConstantLiteral {
    Integer(i64),
    String(#[serde(with = "shared_arc")] Arc<str>),
    True,
    False,
    Null,
}

impl ConstantLiteral {
    pub(super) fn map_key(&self) -> Cow<'_, str> {
        match self {
            Self::Integer(value) => Cow::Owned(value.to_string()),
            Self::String(value) => Cow::Borrowed(value),
            Self::True => Cow::Borrowed("1"),
            Self::False => Cow::Borrowed("0"),
            Self::Null => Cow::Borrowed(""),
        }
    }

    pub(super) fn into_type(self) -> TypeRef {
        match self {
            Self::Integer(value) => TypeRef::IntegerArgument(value),
            Self::String(value) => TypeRef::StringLiteral(value),
            Self::True => TypeRef::Scalar("true"),
            Self::False => TypeRef::Scalar("false"),
            Self::Null => TypeRef::Scalar("null"),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConstantReference {
    Global(Vec<String>),
    Class {
        class: String,
        name: String,
        scope: Option<String>,
    },
}

impl ConstantReference {
    pub(super) fn literal(&self, index: &WorkspaceIndex) -> Option<ConstantLiteral> {
        super::constant_values::literal(super::constant_values::resolve(index, self)?)
    }
}

fn class_constant(
    index: &WorkspaceIndex,
    class: &str,
    name: &str,
    scope: Option<&str>,
) -> Option<ConstantLiteral> {
    ConstantReference::Class {
        class: class.to_owned(),
        name: name.to_owned(),
        scope: scope.map(str::to_owned),
    }
    .literal(index)
}

pub(super) fn class_constant_location(
    index: &WorkspaceIndex,
    class: &str,
    name: &str,
    scope: Option<&str>,
) -> Option<DeclLocation> {
    let mut selected: Option<(String, super::index::DeclLocation)> = None;
    for owner in index.declared_member_hierarchy(class) {
        let locations = index.member_decls(&owner, super::MemberKind::ClassConst, name);
        let [location] = locations.as_slice() else {
            if !locations.is_empty() {
                return None;
            }
            continue;
        };
        let declaration = index.decl(location)?;
        if declaration.kind == DeclKind::EnumCase {
            return None;
        }
        let visibility = declaration
            .detail
            .split_whitespace()
            .take_while(|word| *word != "const");
        let mut inherited_private = false;
        for modifier in visibility {
            match modifier {
                "private" if !owner.eq_ignore_ascii_case(class) => {
                    inherited_private = true;
                }
                "private" if !scope.is_some_and(|scope| owner.eq_ignore_ascii_case(scope)) => {
                    return None;
                }
                "protected"
                    if !scope.is_some_and(|scope| {
                        class_is_a(index, scope, &owner) || class_is_a(index, &owner, scope)
                    }) =>
                {
                    return None;
                }
                _ => {}
            }
        }
        if inherited_private {
            continue;
        }
        if owner.eq_ignore_ascii_case(class) {
            return Some(location.clone());
        }
        if let Some((current, _)) = &selected {
            if class_is_a(index, current, &owner) {
                continue;
            }
            if !class_is_a(index, &owner, current) {
                return None;
            }
        }
        selected = Some((owner, location.clone()));
    }
    Some(selected?.1)
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct FunctionResult {
    pub(super) candidates: Vec<String>,
    #[serde(with = "shared_arc")]
    pub(super) args: Arc<CallArguments>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MethodResult {
    pub(super) receiver: TypeRef,
    pub(super) name: String,
    #[serde(with = "shared_arc")]
    pub(super) args: Arc<CallArguments>,
}

fn is_closure(value: &TypeRef) -> bool {
    matches!(value, TypeRef::Class(name) if name.eq_ignore_ascii_case("Closure"))
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CallbackParameter {
    #[serde(with = "shared_arc")]
    pub(super) call: Arc<CallbackCall>,
    pub(super) argument: usize,
    pub(super) parameter: usize,
    pub(super) variadic: bool,
    pub span: php_ast::Span,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(super) struct CallbackCall {
    pub callee: CallbackCallee,
    #[serde(with = "shared_arc")]
    pub args: Arc<CallArguments>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CallOutput {
    callee: CallbackCallee,
    args: OutputArguments,
    method_static: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
enum OutputArguments {
    /// The original value of one positional variable, with no callbacks.
    Single(TypeRef),
    Multiple(Box<CallArguments>),
}

impl CallOutput {
    pub(super) fn new(callee: CallbackCallee, call: &super::CallSite) -> Self {
        let method_static = matches!(
            call.target,
            super::CallTarget::Method {
                is_static: true,
                ..
            }
        );
        let args = match call.args.as_slice() {
            [argument] if argument.name.is_none() && call.callback_returns.is_empty() => {
                OutputArguments::Single(argument.ty.clone())
            }
            _ => OutputArguments::Multiple(Box::new(call.return_arguments())),
        };
        Self {
            callee,
            args,
            method_static,
        }
    }

    fn previous(&self, argument: usize) -> Option<&TypeRef> {
        match &self.args {
            OutputArguments::Single(ty) => (argument == 0).then_some(ty),
            OutputArguments::Multiple(args) => args.values.get(argument).map(|(_, ty)| ty),
        }
    }

    fn argument_name(&self, argument: usize) -> Option<&str> {
        match &self.args {
            OutputArguments::Single(_) => None,
            OutputArguments::Multiple(args) => args.values[argument].0.as_deref(),
        }
    }

    fn arguments(&self) -> std::borrow::Cow<'_, CallArguments> {
        use std::borrow::Cow;
        match &self.args {
            OutputArguments::Single(ty) => Cow::Owned(CallArguments {
                values: vec![(None, ty.clone())],
                method_static: self.method_static,
                ..CallArguments::default()
            }),
            OutputArguments::Multiple(args) => Cow::Borrowed(args),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(super) enum CallbackCallee {
    Function {
        #[serde(with = "shared_arc")]
        candidates: Arc<[String]>,
    },
    Method {
        receiver: TypeRef,
        name: String,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(super) struct MemberAssertionCall {
    pub receiver: TypeRef,
    pub name: String,
    pub args: CallArguments,
    pub outcome: Option<bool>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AssertedMemberValue {
    pub(super) original: TypeRef,
    #[serde(with = "shared_arc")]
    pub(super) call: Arc<MemberAssertionCall>,
    pub(super) member: docblock::AssertedMember,
    pub(super) intervening_getters: smallvec::SmallVec<[String; 2]>,
}

pub(crate) fn selected_function(
    index: &WorkspaceIndex,
    candidates: &[impl AsRef<str>],
) -> Option<super::index::DeclLocation> {
    for candidate in candidates {
        let candidate = candidate.as_ref();
        let declarations = index.function_decls(candidate);
        if let [location] = declarations.as_slice() {
            return Some(location.clone());
        }
        if !declarations.is_empty() || index.builtins.function(candidate).is_some() {
            break;
        }
    }
    None
}

pub(crate) fn selected_builtin_function(
    index: &WorkspaceIndex,
    candidates: &[String],
) -> Option<&'static builtins::BuiltinFunction> {
    candidates
        .iter()
        .take_while(|candidate| index.function_decls(candidate).is_empty())
        .find_map(|candidate| index.builtins.function(candidate))
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PropertyResult {
    pub(super) receiver: TypeRef,
    pub(super) name: String,
    pub(super) access: PropertyAccess,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct NullsafeChain {
    pub(super) receiver: TypeRef,
    pub(super) continues: bool,
    pub(super) operation: ChainOperation,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(super) enum ChainOperation {
    Method(
        String,
        #[serde(with = "shared_arc")] Arc<CallArguments>,
        bool,
    ),
    Property(String, PropertyAccess),
    Element(ArrayKey<TypeRef>),
}

// Keep null from a skipped dereference separate from null returned by code
// that ran. Only the skipped branch bypasses subsequent operations.
struct ChainValue {
    value: Option<TypeRef>,
    skipped: bool,
}

impl ChainValue {
    fn ordinary(ty: TypeRef) -> Self {
        Self {
            value: Some(ty),
            skipped: false,
        }
    }

    fn step(mut self, nullsafe: bool, apply: impl FnOnce(TypeRef) -> TypeRef) -> Self {
        let null = TypeRef::Scalar("null");
        if nullsafe {
            match self.value.take() {
                Some(ty) if ty == null => self.skipped = true,
                Some(TypeRef::Union(mut parts)) if parts.contains(&null) => {
                    self.skipped = true;
                    parts.retain(|ty| ty != &null);
                    self.value = parts.into_iter().reduce(super::symbols::union);
                }
                other => self.value = other,
            }
        }
        self.value = self.value.map(apply);
        self
    }

    fn finish(self) -> TypeRef {
        let null = TypeRef::Scalar("null");
        match (self.value, self.skipped) {
            (Some(ty), true) => super::symbols::union(ty, null),
            (Some(ty), false) => ty,
            (None, true) => null,
            (None, false) => TypeRef::Unknown,
        }
    }
}

fn chain_value(index: &WorkspaceIndex, receiver: &TypeRef, continues: bool) -> ChainValue {
    if continues && let TypeRef::NullsafeChain(chain) = receiver {
        return resolve_chain(index, chain);
    }
    ChainValue::ordinary(resolve_value(index, receiver))
}

fn resolve_chain(index: &WorkspaceIndex, chain: &NullsafeChain) -> ChainValue {
    let value = chain_value(index, &chain.receiver, chain.continues);
    match &chain.operation {
        ChainOperation::Method(name, args, nullsafe) => {
            value.step(*nullsafe, |ty| method_return(index, &ty, name, args))
        }
        ChainOperation::Property(name, access) => value
            .step(*access == PropertyAccess::Nullsafe, |ty| {
                property_type(index, &ty, name, *access)
            }),
        ChainOperation::Element(key) => {
            value.step(false, |ty| resolve_array_offset(index, ty, key))
        }
    }
}

pub(crate) fn chained_method_return(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    name: &str,
    args: &CallArguments,
    nullsafe: bool,
    continues: bool,
) -> TypeRef {
    if continues {
        chain_value(index, receiver, true)
            .step(nullsafe, |ty| method_return(index, &ty, name, args))
            .finish()
    } else {
        let mode = if nullsafe {
            MethodReturnMode::Nullsafe
        } else {
            MethodReturnMode::Value
        };
        method_call_return(index, receiver, name, args, mode)
    }
}

pub(crate) fn chained_property_type(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    name: &str,
    access: PropertyAccess,
) -> TypeRef {
    chain_value(index, receiver, true)
        .step(access == PropertyAccess::Nullsafe, |ty| {
            property_type(index, &ty, name, access)
        })
        .finish()
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyAccess {
    Instance,
    Nullsafe,
    Static,
}

impl PropertyAccess {
    pub(super) fn matches(self, decl: &Decl) -> bool {
        let is_static = decl
            .detail
            .split('$')
            .next()
            .is_some_and(|prefix| prefix.split_whitespace().any(|word| word == "static"));
        is_static == (self == Self::Static)
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct CallArguments {
    pub method_static: bool,
    pub values: Vec<(Option<String>, TypeRef)>,
    pub callbacks: Vec<CallbackReturn>,
    #[serde(with = "shared_arc::optional")]
    pub(crate) strings: metadata::ArgumentStrings,
    pub has_unpack: bool,
}

impl CallArguments {
    pub(super) fn for_closure(
        args: impl IntoIterator<Item = (Option<String>, TypeRef, bool, bool)>,
    ) -> Self {
        let mut result = Self::default();
        let mut written_named = false;
        let mut unpacked = false;
        for (name, ty, unpack, literal_unpack) in args {
            if unpack {
                unpacked = true;
                if !written_named
                    && literal_unpack
                    && let TypeRef::ArrayShape(fields, false) = ty
                    && fields.iter().all(|field| !field.optional)
                {
                    result.values.extend(fields.into_iter().map(|field| {
                        let name =
                            (!matches!(shape_key_type(&field.key), TypeRef::IntegerArgument(_)))
                                .then_some(field.key);
                        (name, field.ty)
                    }));
                    continue;
                }
            } else if !unpacked || name.is_some() {
                written_named |= name.is_some();
                result.values.push((name, ty));
                continue;
            }
            result.has_unpack = true;
            break;
        }
        result
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CallbackReturn {
    pub position: usize,
    #[serde(with = "shared_arc")]
    pub result: Arc<CallbackResult>,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(crate) struct CallableBodyReturn {
    pub start: u32,
    #[serde(with = "shared_arc")]
    pub target: Arc<CallbackResult>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct FactoryInvocation {
    #[serde(with = "shared_arc")]
    pub(crate) target: Arc<CallbackResult>,
    #[serde(with = "shared_arc::optional")]
    pub(crate) arguments: Option<Arc<[FactoryArgument]>>,
    /// The scope executing the call can differ from the target's capture scope.
    #[serde(with = "shared_arc::optional")]
    pub(crate) invocation_scope: Option<Arc<str>>,
    pub(crate) exact_receiver: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) enum FactoryArgument {
    Value {
        name: Option<String>,
        #[serde(with = "shared_arc::optional")]
        callable: Option<Arc<CallbackResult>>,
    },
    Unpack(#[serde(with = "shared_arc")] Arc<super::constant_values::Value>),
}

impl FactoryInvocation {
    pub(super) fn has_closure_conversion_target(&self) -> bool {
        matches!(self.target.as_ref(),
            CallbackResult::MethodCallable { name, method_static: true, .. }
                if name.eq_ignore_ascii_case("fromCallable"))
    }

    pub(super) fn resolved_arguments<'a>(
        &'a self,
        index: &WorkspaceIndex,
        verify_disk: bool,
    ) -> Option<Cow<'a, [FactoryArgument]>> {
        use super::constant_values::{
            ResolvedValue, resolve_current_expression, resolve_expression, unpack_argument_name,
        };

        let arguments = self.arguments.as_deref().unwrap_or_default();
        if !arguments
            .iter()
            .any(|arg| matches!(arg, FactoryArgument::Unpack(_)))
        {
            return Some(Cow::Borrowed(arguments));
        }
        let mut expanded = Vec::new();
        let mut budget = 128usize;
        let target = index.builtins.version().minor();
        let resolve = if verify_disk {
            resolve_current_expression
        } else {
            resolve_expression
        };
        for argument in arguments {
            match argument {
                FactoryArgument::Value { .. } => expanded.push(argument.clone()),
                FactoryArgument::Unpack(expression) => {
                    let ResolvedValue::Array(fields) = resolve(index, expression)? else {
                        return None;
                    };
                    budget = budget.checked_sub(fields.len())?;
                    for (key, value) in fields {
                        expanded.push(FactoryArgument::Value {
                            name: unpack_argument_name(key, target)?,
                            callable: indexed_constant_callable(index, value).map(Arc::new),
                        });
                    }
                }
            }
        }
        Some(Cow::Owned(expanded))
    }
}

fn indexed_constant_callable(
    index: &WorkspaceIndex,
    value: super::constant_values::ResolvedValue,
) -> Option<CallbackResult> {
    use super::{constant_values::ResolvedValue, methods, symbols};

    let result = match value {
        ResolvedValue::Callable(value) => {
            let mut expression = value.expression.as_ref().clone();
            if let CallbackResult::ClosureCallable { signature, .. } = &mut expression {
                Arc::make_mut(signature).source = Some(Arc::clone(&value.source));
            }
            return Some(expression);
        }
        ResolvedValue::Known(TypeRef::StringLiteral(text)) => {
            symbols::literal_named_callable(&text)?
        }
        ResolvedValue::Array(fields) => {
            let [left, right] = fields.as_slice() else {
                return None;
            };
            let (first, second) = match (left.0.as_str(), right.0.as_str()) {
                ("0", "1") => (left, right),
                ("1", "0") => (right, left),
                _ => return None,
            };
            let class = match &first.1 {
                ResolvedValue::Known(TypeRef::ClassString(class)) => class.as_str(),
                ResolvedValue::Known(TypeRef::StringLiteral(class)) => class,
                _ => return None,
            };
            let ResolvedValue::Known(TypeRef::StringLiteral(method)) = &second.1 else {
                return None;
            };
            symbols::literal_static_callable(class, method)?
        }
        _ => return None,
    };
    // The use of the resulting callback can occur outside the constant's
    // declaration and the factory's lexical scope.
    if let CallbackResult::MethodCallable {
        receiver: TypeRef::Class(class),
        name,
        ..
    } = &result
        && !methods::static_callable(index, class, name, None)
    {
        return None;
    }
    Some(result)
}

/// A callable read whose value is resolved against the current workspace.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConstantCallback(
    #[serde(with = "shared_arc")] pub(super) Arc<super::constant_values::Value>,
);

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum CallbackResult {
    Type(TypeRef),
    Parameter(usize, Option<Box<TypeRef>>),
    Rest(usize),
    Captured(#[serde(with = "shared_arc")] Arc<Self>),
    ChainBoundary(Box<Self>),
    Bound {
        #[serde(with = "shared_arc")]
        result: Arc<Self>,
        #[serde(with = "shared_arc")]
        outer: Arc<CallbackInputs>,
        budget: usize,
    },
    Function(Vec<String>, CallbackArguments),
    Method(Box<Self>, String, CallbackArguments),
    NullsafeMethod(Box<Self>, String, CallbackArguments),
    Instantiate(Box<Self>),
    Property(Box<Self>, String, PropertyAccess),
    Coalesce(Box<Self>, Box<Self>),
    FunctionCallable {
        candidates: Vec<String>,
        first_class: bool,
    },
    MethodCallable {
        receiver: TypeRef,
        name: String,
        method_static: bool,
        first_class: bool,
        #[serde(with = "shared_arc::optional")]
        method_scope: Option<Arc<str>>,
        late_static: bool,
    },
    CapturedMethodCallable {
        receiver: Box<Self>,
        name: String,
    },
    ClosureCallable {
        #[serde(with = "shared_arc")]
        signature: Arc<ClosureSignature>,
        #[serde(with = "shared_arc::optional")]
        result: Option<Arc<Self>>,
    },
    Element(#[serde(with = "shared_arc")] Arc<Self>, ArrayKey<Self>),
    Iteration(#[serde(with = "shared_arc")] Arc<Self>, bool),
    Array(Vec<(String, Self)>),
    Branches(#[serde(with = "shared_arc")] Arc<[Self]>),
    DocumentedCallable(#[serde(with = "shared_arc")] Arc<LocalDocAlias>),
    FactoryCall(FactoryInvocation),
    FactoryParameter {
        body: u32,
        position: usize,
    },
    ConstantCallable(ConstantCallback),
    /// An array whose second entry names a known closure's `__invoke`.
    ClosureInvokePair(#[serde(with = "shared_arc")] Arc<Self>),
    /// First-class capture of a callable expression such as `$object(...)`.
    CallableCapture {
        #[serde(with = "shared_arc")]
        target: Arc<Self>,
        #[serde(with = "shared_arc::optional")]
        scope: Option<Arc<str>>,
    },
    /// A typed receiver whose variable may have been passed by reference.
    InvokableAfterCall(#[serde(with = "shared_arc")] Arc<TypeRef>),
    /// A PHPDoc contract resolved at request time in the factory's context.
    #[serde(skip)]
    ResolvedCallable(Arc<CallableContract>),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ClosureSignature {
    pub(crate) start: u32,
    pub(crate) params: Vec<super::ParamInfo>,
    pub(crate) ctx: u32,
    pub(crate) class: Option<String>,
    pub(crate) doc: Option<String>,
    pub(crate) return_type: Option<String>,
    pub(crate) arrow: bool,
    pub(crate) defaults: Box<[(usize, TypeRef)]>,
    #[serde(with = "shared_arc::optional")]
    pub(crate) source: Option<Arc<std::path::PathBuf>>,
}

impl ClosureSignature {
    pub(crate) fn source_path<'a>(&'a self, origin: &'a std::path::Path) -> &'a std::path::Path {
        self.source
            .as_deref()
            .map_or(origin, std::path::PathBuf::as_path)
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CallableCall {
    #[serde(with = "shared_arc")]
    pub(crate) target: Arc<CallbackResult>,
    #[serde(with = "shared_arc")]
    pub(crate) arguments: Arc<CallArguments>,
    #[serde(with = "shared_arc::optional")]
    pub(crate) closure_arguments: Option<Arc<CallArguments>>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CallbackInputs {
    params: Vec<TypeRef>,
    #[serde(with = "shared_arc::optional")]
    outer: Option<Arc<Self>>,
    rest: Option<TypeRef>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CallbackArguments {
    pub method_static: bool,
    #[serde(with = "shared_arc")]
    pub values: Arc<[(Option<String>, CallbackResult)]>,
    #[serde(with = "shared_arc")]
    pub callbacks: Arc<[CallbackReturn]>,
    #[serde(with = "shared_arc::optional")]
    pub(crate) strings: metadata::ArgumentStrings,
    pub has_unpack: bool,
}

impl CallbackArguments {
    fn resolve(
        &self,
        index: &WorkspaceIndex,
        inputs: &CallbackInputs,
        remaining: &mut usize,
    ) -> CallArguments {
        let values = self
            .values
            .iter()
            .map(|(name, value)| {
                (
                    name.clone(),
                    match value {
                        CallbackResult::Type(ty @ TypeRef::Constant(_)) => ty.clone(),
                        value => value.resolve_with_budget(index, inputs, remaining),
                    },
                )
            })
            .collect();
        let callbacks = if self.callbacks.is_empty() {
            Vec::new()
        } else {
            let outer = Arc::new(inputs.clone());
            self.callbacks
                .iter()
                .map(|callback| CallbackReturn {
                    position: callback.position,
                    result: Arc::new(CallbackResult::Bound {
                        result: Arc::clone(&callback.result),
                        outer: Arc::clone(&outer),
                        budget: *remaining,
                    }),
                })
                .collect()
        };
        CallArguments {
            values,
            callbacks,
            strings: self.strings.clone(),
            has_unpack: self.has_unpack,
            method_static: self.method_static,
        }
    }
}

impl CallbackResult {
    pub(crate) fn is_call_target(&self) -> bool {
        match self {
            Self::FunctionCallable { .. }
            | Self::MethodCallable { .. }
            | Self::ClosureCallable { .. }
            | Self::ClosureInvokePair(_)
            | Self::CallableCapture { .. }
            | Self::InvokableAfterCall(_)
            | Self::ConstantCallable(_)
            | Self::DocumentedCallable(..)
            | Self::ResolvedCallable(_) => true,
            Self::Branches(branches) => {
                !branches.is_empty() && branches.iter().all(Self::is_call_target)
            }
            _ => false,
        }
    }

    pub(crate) fn has_closure_target(&self) -> bool {
        match self {
            Self::ClosureCallable { .. }
            | Self::ClosureInvokePair(_)
            | Self::CallableCapture { .. }
            | Self::ConstantCallable(_)
            | Self::FactoryCall(_) => true,
            Self::Branches(branches) => branches.iter().any(Self::has_closure_target),
            _ => false,
        }
    }

    pub(crate) fn is_callable_value(&self) -> bool {
        match self {
            Self::FactoryCall(_) | Self::FactoryParameter { .. } => true,
            Self::Branches(branches) => {
                !branches.is_empty() && branches.iter().all(Self::is_callable_value)
            }
            other => other.is_call_target(),
        }
    }

    pub(crate) fn combine_callable_values(
        targets: impl IntoIterator<Item = Option<Arc<Self>>>,
    ) -> Option<Arc<Self>> {
        // Flatten and deduplicate aliases before storing them. Repeated joins
        // must not double the number of retained call targets.
        const MAX_TARGETS: usize = 64;
        let mut targets = targets.into_iter();
        let first = targets.next()??;
        let second = targets.next();
        if second.is_none() && !matches!(first.as_ref(), Self::Branches(_)) {
            return first.is_callable_value().then_some(first);
        }
        let targets = std::iter::once(Some(first)).chain(second).chain(targets);
        let mut branches = Vec::new();
        for target in targets {
            target
                .filter(|target| target.is_callable_value())?
                .visit_call_targets(&mut |target| {
                    if branches.len() <= MAX_TARGETS && !branches.contains(target) {
                        branches.push(target.clone());
                    }
                });
            if branches.len() > MAX_TARGETS {
                return None;
            }
        }
        match branches.len() {
            0 => None,
            1 => branches.pop().map(Arc::new),
            _ => Some(Arc::new(Self::Branches(branches.into()))),
        }
    }

    pub(crate) fn visit_call_targets(&self, visit: &mut impl FnMut(&Self)) {
        if let Self::Branches(branches) = self {
            for branch in branches.iter() {
                branch.visit_call_targets(visit);
            }
        } else {
            visit(self);
        }
    }

    pub(super) fn contains_constant_callable(&self) -> bool {
        match self {
            Self::ConstantCallable(_) => true,
            Self::Branches(branches) => branches.iter().any(Self::contains_constant_callable),
            _ => false,
        }
    }

    pub(super) fn may_be_callable_array(&self) -> bool {
        match self {
            Self::ClosureInvokePair(_) | Self::ConstantCallable(_) | Self::FactoryCall(_) => true,
            Self::Branches(branches) => branches.iter().any(Self::may_be_callable_array),
            _ => false,
        }
    }

    pub(super) fn contains_deferred_result(&self) -> bool {
        match self {
            Self::FactoryCall(_)
            | Self::ClosureInvokePair(_)
            | Self::CallableCapture { .. }
            | Self::InvokableAfterCall(_) => true,
            Self::Branches(branches) => branches.iter().any(Self::contains_deferred_result),
            _ => false,
        }
    }

    pub(super) fn needs_call_resolution(&self) -> bool {
        match self {
            Self::ConstantCallable(_)
            | Self::FactoryCall(_)
            | Self::ClosureInvokePair(_)
            | Self::CallableCapture { .. }
            | Self::InvokableAfterCall(_) => true,
            Self::Branches(branches) => branches.iter().any(Self::needs_call_resolution),
            _ => false,
        }
    }

    pub(crate) fn has_literal_callable_name(&self) -> bool {
        matches!(
            self,
            Self::FunctionCallable {
                first_class: false,
                ..
            } | Self::MethodCallable {
                first_class: false,
                ..
            }
        )
    }

    /// A branch that cannot be resolved makes the merged target unknown.
    pub(crate) fn resolve_call_target(&self, index: &WorkspaceIndex) -> Option<Cow<'_, Self>> {
        if self.contains_deferred_result() {
            return super::callables::resolve_factory_result(index, self, false).map(Cow::Owned);
        }
        self.resolve_constant_target(index)
    }

    pub(super) fn resolve_constant_target(&self, index: &WorkspaceIndex) -> Option<Cow<'_, Self>> {
        self.resolve_constant_target_with_disk_check(index, false)
    }

    pub(crate) fn resolve_current_call_target(
        &self,
        index: &WorkspaceIndex,
    ) -> Option<Cow<'_, Self>> {
        if self.contains_deferred_result() {
            return super::callables::resolve_factory_result(index, self, true).map(Cow::Owned);
        }
        self.resolve_constant_target_with_disk_check(index, true)
    }

    pub(super) fn resolve_constant_target_with_disk_check(
        &self,
        index: &WorkspaceIndex,
        verify_disk: bool,
    ) -> Option<Cow<'_, Self>> {
        match self {
            Self::ConstantCallable(ConstantCallback(expression)) => {
                let resolve = if verify_disk {
                    super::constant_values::resolve_current_expression
                } else {
                    super::constant_values::resolve_expression
                };
                let value = resolve(index, expression)?;
                indexed_constant_callable(index, value).map(Cow::Owned)
            }
            Self::Branches(branches) if self.contains_constant_callable() => {
                let resolved = branches
                    .iter()
                    .map(|branch| {
                        branch
                            .resolve_constant_target_with_disk_check(index, verify_disk)
                            .map(Cow::into_owned)
                    })
                    .collect::<Option<Arc<[_]>>>()?;
                Some(Cow::Owned(Self::Branches(resolved)))
            }
            _ => Some(Cow::Borrowed(self)),
        }
    }

    pub(super) fn is_first_class_callable(&self) -> bool {
        match self {
            Self::FunctionCallable { first_class, .. }
            | Self::MethodCallable { first_class, .. } => *first_class,
            Self::CapturedMethodCallable { .. } | Self::CallableCapture { .. } => true,
            Self::Bound { result, .. } => result.is_first_class_callable(),
            _ => false,
        }
    }

    fn resolve(&self, index: &WorkspaceIndex, params: Vec<TypeRef>) -> TypeRef {
        match self {
            Self::Bound {
                result,
                outer,
                budget,
            } => {
                let mut remaining = *budget;
                let inputs = CallbackInputs {
                    params,
                    outer: Some(Arc::clone(outer)),
                    rest: None,
                };
                result.resolve_with_budget(index, &inputs, &mut remaining)
            }
            result => {
                let inputs = CallbackInputs {
                    params,
                    outer: None,
                    rest: None,
                };
                result.resolve_with_budget(index, &inputs, &mut 1024)
            }
        }
    }

    pub(super) fn materialize_chain(self) -> Self {
        if self.is_chain_step() {
            Self::ChainBoundary(Box::new(self))
        } else {
            self
        }
    }

    fn is_chain_step(&self) -> bool {
        matches!(
            self,
            Self::Method(..) | Self::NullsafeMethod(..) | Self::Property(..) | Self::Element(..)
        )
    }

    fn receiver_chain(
        &self,
        index: &WorkspaceIndex,
        inputs: &CallbackInputs,
        remaining: &mut usize,
    ) -> ChainValue {
        if !self.is_chain_step() {
            return ChainValue::ordinary(self.resolve_with_budget(index, inputs, remaining));
        }
        let Some(next) = remaining.checked_sub(1) else {
            return ChainValue::ordinary(TypeRef::Unknown);
        };
        *remaining = next;
        self.chain_step(index, inputs, remaining)
    }

    fn chain_step(
        &self,
        index: &WorkspaceIndex,
        inputs: &CallbackInputs,
        remaining: &mut usize,
    ) -> ChainValue {
        match self {
            Self::Method(receiver, name, args) | Self::NullsafeMethod(receiver, name, args) => {
                let value = receiver.receiver_chain(index, inputs, remaining);
                value.step(matches!(self, Self::NullsafeMethod(..)), |ty| {
                    method_return(index, &ty, name, &args.resolve(index, inputs, remaining))
                })
            }
            Self::Property(receiver, name, access) => receiver
                .receiver_chain(index, inputs, remaining)
                .step(*access == PropertyAccess::Nullsafe, |ty| {
                    property_type(index, &ty, name, *access)
                }),
            Self::Element(base, key) => {
                let receiver = base.receiver_chain(index, inputs, remaining);
                receiver.step(false, |ty| {
                    if matches!(ty, TypeRef::Generic(..)) {
                        return array_offset(ty, ArrayKey::Unknown);
                    }
                    let key = key.map_values(&mut |expr| {
                        if let Self::Type(value) = expr {
                            resolve_array_key(index, value)
                        } else {
                            resolve_array_key(
                                index,
                                &expr.resolve_with_budget(index, inputs, remaining),
                            )
                        }
                    });
                    array_offset(ty, key)
                })
            }
            _ => unreachable!("callback chain access"),
        }
    }

    fn resolve_with_budget(
        &self,
        index: &WorkspaceIndex,
        inputs: &CallbackInputs,
        remaining: &mut usize,
    ) -> TypeRef {
        let Some(next) = remaining.checked_sub(1) else {
            return TypeRef::Unknown;
        };
        *remaining = next;
        match self {
            Self::Type(ty) => resolve_literal_value(index, ty),
            Self::Parameter(pos, native) => {
                let actual = inputs.params.get(*pos);
                match native {
                    Some(native) => actual
                        .filter(|actual| within_bound(index, actual, native))
                        .unwrap_or(native)
                        .clone(),
                    None => actual.cloned().unwrap_or_default(),
                }
            }
            Self::Rest(pos) => inputs.rest.clone().unwrap_or_else(|| {
                callback_rest_type(
                    inputs
                        .params
                        .get(*pos..)
                        .unwrap_or_default()
                        .iter()
                        .cloned(),
                )
            }),
            Self::Captured(expr) => inputs.outer.as_deref().map_or(TypeRef::Unknown, |outer| {
                expr.resolve_with_budget(index, outer, remaining)
            }),
            Self::Bound { .. } => unreachable!("bound callbacks enter through resolve"),
            Self::Function(candidates, args) => {
                function_return(index, candidates, &args.resolve(index, inputs, remaining))
            }
            Self::Method(..)
            | Self::NullsafeMethod(..)
            | Self::Property(..)
            | Self::Element(..) => self.chain_step(index, inputs, remaining).finish(),
            Self::ChainBoundary(inner) => inner.resolve_with_budget(index, inputs, remaining),
            Self::Instantiate(class) => {
                fn instance(class: TypeRef) -> TypeRef {
                    match class {
                        TypeRef::ClassString(class) => TypeRef::Class(class),
                        TypeRef::Generic(base, args)
                            if *base == TypeRef::Class("class-string".into()) =>
                        {
                            match args.as_slice() {
                                [class] if class_of(class).is_some() => class.clone(),
                                _ => TypeRef::Unknown,
                            }
                        }
                        TypeRef::Union(parts) => parts
                            .into_iter()
                            .map(instance)
                            .reduce(super::symbols::union)
                            .unwrap_or_default(),
                        _ => TypeRef::Unknown,
                    }
                }
                instance(class.resolve_with_budget(index, inputs, remaining))
            }
            Self::Coalesce(left, right) => {
                let null = TypeRef::Scalar("null");
                match left.resolve_with_budget(index, inputs, remaining) {
                    ty if ty == null => right.resolve_with_budget(index, inputs, remaining),
                    TypeRef::Union(mut parts) if parts.contains(&null) => {
                        parts.retain(|part| part != &null);
                        let fallback = right.resolve_with_budget(index, inputs, remaining);
                        if fallback == TypeRef::Scalar("never") {
                            parts
                                .into_iter()
                                .reduce(super::symbols::union)
                                .unwrap_or(fallback)
                        } else {
                            parts
                                .into_iter()
                                .chain([fallback])
                                .reduce(super::symbols::union)
                                .unwrap_or_default()
                        }
                    }
                    TypeRef::Scalar("mixed") => TypeRef::Scalar("mixed"),
                    ty => ty,
                }
            }
            Self::FunctionCallable { candidates, .. } => {
                function_return(index, candidates, &callback_arguments(&inputs.params))
            }
            Self::MethodCallable {
                receiver,
                name,
                method_static,
                ..
            } => method_return(
                index,
                &resolve_value(index, receiver),
                name,
                &CallArguments {
                    method_static: *method_static,
                    ..callback_arguments(&inputs.params)
                },
            ),
            Self::CapturedMethodCallable { receiver, name } => {
                let Some(outer) = &inputs.outer else {
                    return TypeRef::Unknown;
                };
                let receiver = receiver.resolve_with_budget(index, outer, remaining);
                method_return(index, &receiver, name, &callback_arguments(&inputs.params))
            }
            Self::ClosureCallable { result, .. } => {
                result.as_ref().map_or(TypeRef::Unknown, |result| {
                    result.resolve_with_budget(index, inputs, remaining)
                })
            }
            Self::DocumentedCallable(alias) => returned_value(alias.callable_return(index)),
            Self::Iteration(iterable, key) => resolve_iteration(
                index,
                iterable.resolve_with_budget(index, inputs, remaining),
                *key,
                16,
            ),
            Self::Array(fields) => TypeRef::ArrayShape(
                fields
                    .iter()
                    .map(|(key, value)| {
                        ArrayShapeField::required(
                            key.clone(),
                            value.resolve_with_budget(index, inputs, remaining),
                        )
                    })
                    .collect(),
                false,
            ),
            Self::Branches(branches) => branches
                .iter()
                .map(|branch| branch.resolve_with_budget(index, inputs, remaining))
                .filter(|ty| *ty != TypeRef::Scalar("never"))
                .reduce(super::symbols::union)
                .unwrap_or(TypeRef::Scalar("never")),
            Self::FactoryParameter { .. } | Self::ClosureInvokePair(_) => TypeRef::Unknown,
            Self::ResolvedCallable(contract) => returned_value(contract.output.ty.clone()),
            Self::ConstantCallable(_)
            | Self::FactoryCall(_)
            | Self::CallableCapture { .. }
            | Self::InvokableAfterCall(_) => self
                .resolve_call_target(index)
                .map_or(TypeRef::Unknown, |target| {
                    callable_return(index, &target, &callback_arguments(&inputs.params), None)
                }),
        }
    }
}

thread_local! {
    static CLOSURE_RETURN_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct ClosureReturnFrame;

impl Drop for ClosureReturnFrame {
    fn drop(&mut self) {
        CLOSURE_RETURN_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

pub(crate) fn callable_return(
    index: &WorkspaceIndex,
    target: &CallbackResult,
    arguments: &CallArguments,
    closure_arguments: Option<&CallArguments>,
) -> TypeRef {
    callable_return_with_flow(index, target, arguments, closure_arguments, false)
}

fn callable_return_with_flow(
    index: &WorkspaceIndex,
    target: &CallbackResult,
    arguments: &CallArguments,
    closure_arguments: Option<&CallArguments>,
    preserve_never: bool,
) -> TypeRef {
    match target {
        CallbackResult::ConstantCallable(_)
        | CallbackResult::FactoryCall(_)
        | CallbackResult::ClosureInvokePair(_)
        | CallbackResult::CallableCapture { .. }
        | CallbackResult::InvokableAfterCall(_) => {
            target
                .resolve_call_target(index)
                .map_or(TypeRef::Unknown, |target| {
                    callable_return_with_flow(
                        index,
                        &target,
                        arguments,
                        closure_arguments,
                        preserve_never,
                    )
                })
        }
        CallbackResult::FunctionCallable { candidates, .. } => {
            function_call_return(index, candidates, arguments, preserve_never)
        }
        CallbackResult::MethodCallable {
            receiver,
            name,
            method_static,
            ..
        } => {
            let mode = if preserve_never {
                MethodReturnMode::CallableBranch
            } else {
                MethodReturnMode::Value
            };
            if arguments.method_static == *method_static {
                return method_call_return(index, receiver, name, arguments, mode);
            }
            let arguments = CallArguments {
                method_static: *method_static,
                ..arguments.clone()
            };
            method_call_return(index, receiver, name, &arguments, mode)
        }
        CallbackResult::ClosureCallable { signature, .. }
            if preserve_never && declares_never(signature.return_type.as_deref()) =>
        {
            TypeRef::Scalar("never")
        }
        CallbackResult::ClosureCallable { .. } => {
            closure_return(index, target, closure_arguments.unwrap_or(arguments))
        }
        CallbackResult::DocumentedCallable(alias) => {
            let ty = alias.callable_return(index);
            if preserve_never && ty == TypeRef::Scalar("never") {
                ty
            } else {
                returned_value(ty)
            }
        }
        CallbackResult::ResolvedCallable(contract) => {
            let ty = contract.output.ty.clone();
            if preserve_never && ty == TypeRef::Scalar("never") {
                ty
            } else {
                returned_value(ty)
            }
        }
        CallbackResult::Branches(branches) => {
            let mut values = None;
            for branch in branches.iter() {
                match callable_return_with_flow(index, branch, arguments, closure_arguments, true) {
                    TypeRef::Unknown => return TypeRef::Unknown,
                    TypeRef::Scalar("never") => {}
                    value => {
                        values = Some(match values {
                            Some(previous) => super::symbols::union(previous, value),
                            None => value,
                        });
                    }
                }
            }
            values.unwrap_or(TypeRef::Scalar("never"))
        }
        _ => TypeRef::Unknown,
    }
}

fn closure_return(
    index: &WorkspaceIndex,
    target: &CallbackResult,
    arguments: &CallArguments,
) -> TypeRef {
    let CallbackResult::ClosureCallable {
        signature,
        result: Some(result),
    } = target
    else {
        return TypeRef::Unknown;
    };
    if let CallbackResult::Type(ty) = result.as_ref() {
        return resolve_value(index, ty);
    }
    if arguments.has_unpack {
        return TypeRef::Unknown;
    }
    let Some(_frame) = CLOSURE_RETURN_DEPTH.with(|depth| {
        let current = depth.get();
        (current < 32).then(|| {
            depth.set(current + 1);
            ClosureReturnFrame
        })
    }) else {
        return TypeRef::Unknown;
    };
    let Some((params, rest)) = bind_closure_arguments(index, signature, arguments) else {
        return TypeRef::Unknown;
    };
    let inputs = CallbackInputs {
        params,
        outer: None,
        rest,
    };
    result.resolve_with_budget(index, &inputs, &mut 1024)
}

fn bind_closure_arguments(
    index: &WorkspaceIndex,
    signature: &ClosureSignature,
    arguments: &CallArguments,
) -> Option<(Vec<TypeRef>, Option<TypeRef>)> {
    let variadic = signature.params.last().is_some_and(|param| param.variadic);
    let fixed = &signature.params[..signature.params.len() - usize::from(variadic)];
    let mut supplied = vec![None; fixed.len()];
    let mut rest = Vec::new();
    let mut named = false;
    let mut positional = 0;
    let mut variadic_position = 0;
    for (name, argument) in &arguments.values {
        let (slot, rest_key) = if let Some(name) = name {
            named = true;
            (
                fixed.iter().position(|param| param.name == *name),
                Some(name.clone()),
            )
        } else {
            if named {
                return None;
            }
            let slot = (positional < fixed.len()).then_some(positional);
            positional += 1;
            (slot, None)
        };
        if let Some(slot) = slot {
            if supplied[slot].is_some() {
                return None;
            }
            supplied[slot] = Some(resolve_literal_value(index, argument));
        } else if variadic {
            let key = rest_key.unwrap_or_else(|| {
                let key = variadic_position.to_string();
                variadic_position += 1;
                key
            });
            if rest.iter().any(|field: &ArrayShapeField| field.key == key) {
                return None;
            }
            rest.push(ArrayShapeField::required(
                key,
                resolve_literal_value(index, argument),
            ));
        } else if named {
            return None;
        }
    }
    let required = fixed.iter().rposition(|param| param.default.is_none());
    let params = supplied
        .into_iter()
        .enumerate()
        .map(|(slot, ty)| {
            ty.or_else(|| {
                if required.is_some_and(|last| slot <= last) {
                    return None;
                }
                let (_, default) = signature
                    .defaults
                    .iter()
                    .find(|(index, _)| *index == slot)?;
                Some(resolve_literal_value(index, default))
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some((params, variadic.then(|| TypeRef::ArrayShape(rest, false))))
}

fn callback_arguments(inputs: &[TypeRef]) -> CallArguments {
    CallArguments {
        values: inputs.iter().cloned().map(|ty| (None, ty)).collect(),
        // A PHPDoc callable signature describes types, not the precise set
        // of arguments passed when the higher-order function invokes it.
        has_unpack: true,
        ..CallArguments::default()
    }
}

/// Renders a type for a diagnostic message, using PHP's `?T` shorthand for a
/// nullable and parentheses around an intersection inside a union.
pub fn describe(ty: &TypeRef) -> String {
    match ty {
        TypeRef::Unknown
        | TypeRef::Constant(..)
        | TypeRef::FunctionReturn(..)
        | TypeRef::MethodReturn(..)
        | TypeRef::CallableReturn(..)
        | TypeRef::NullsafeChain(..)
        | TypeRef::Narrowed(..)
        | TypeRef::PropertyRead(..)
        | TypeRef::ArrayElement(..)
        | TypeRef::KeyOf(..)
        | TypeRef::ValueOf(..)
        | TypeRef::OffsetType(..)
        | TypeRef::CallbackParameter(..)
        | TypeRef::LocalDocAlias(..)
        | TypeRef::CallOutput(..)
        | TypeRef::AssertedMember(..)
        | TypeRef::DynamicClass(..)
        | TypeRef::Iteration(..) => "mixed".to_owned(),
        TypeRef::Class(class) => super::display_type_name(class).to_owned(),
        TypeRef::ClassString(class) => format!("class-string<{}>", super::display_type_name(class)),
        TypeRef::ArrayShape(fields, open) => {
            let mut fields = fields
                .iter()
                .map(|field| {
                    let marker = if field.optional { "?" } else { "" };
                    let key = if !field.key.is_empty()
                        && field
                            .key
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                        || matches!(shape_key_type(&field.key), TypeRef::IntegerArgument(_))
                    {
                        Cow::Borrowed(field.key.as_str())
                    } else {
                        Cow::Owned(format!(
                            "'{}'",
                            field.key.replace('\\', "\\\\").replace('\'', "\\'")
                        ))
                    };
                    format!("{key}{marker}: {}", describe(&field.ty))
                })
                .collect::<Vec<_>>();
            if *open {
                fields.push("...".into());
            }
            format!("array{{{}}}", fields.join(", "))
        }
        TypeRef::Generic(base, args) => format!(
            "{}<{}>",
            describe(base),
            args.iter().map(describe).collect::<Vec<_>>().join(", ")
        ),
        TypeRef::Scalar(name) => (*name).to_owned(),
        TypeRef::IntegerArgument(_) => "int".to_owned(),
        TypeRef::StringLiteral(_) => "string".to_owned(),
        TypeRef::Union(parts) if parts.len() == 2 => {
            let null = TypeRef::Scalar("null");
            let other = if parts[1] == null {
                Some(&parts[0])
            } else if parts[0] == null {
                Some(&parts[1])
            } else {
                None
            };
            // `?(A&B)` is not valid syntax, so an intersection stays a union.
            match other {
                Some(other) if !matches!(other, TypeRef::Intersection(_)) => {
                    return format!("?{}", describe(other));
                }
                _ => {}
            }
            join_union(parts)
        }
        TypeRef::Union(parts) => join_union(parts),
        TypeRef::Intersection(parts) => parts.iter().map(describe).collect::<Vec<_>>().join("&"),
    }
}

fn join_union(parts: &[TypeRef]) -> String {
    let mut rendered = Vec::with_capacity(parts.len());
    for part in parts {
        let text = match part {
            TypeRef::Intersection(_) => format!("({})", describe(part)),
            _ => describe(part),
        };
        if !rendered.contains(&text) {
            rendered.push(text);
        }
    }
    rendered.join("|")
}

fn scalar_name(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "int" | "integer" => "int",
        "float" | "double" => "float",
        "string" => "string",
        "bool" | "boolean" => "bool",
        "array" => "array",
        "object" => "object",
        "callable" => "callable",
        "iterable" => "iterable",
        "mixed" => "mixed",
        "void" => "void",
        "never" => "never",
        "null" => "null",
        "true" => "true",
        "false" => "false",
        _ => return None,
    })
}

fn deserialize_scalar<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<&'static str, D::Error> {
    let name = <&str as serde::Deserialize>::deserialize(deserializer)?;
    match name {
        "resource" => Ok("resource"),
        "class-string" => Ok("class-string"),
        _ => scalar_name(name).ok_or_else(|| serde::de::Error::custom("unknown scalar type")),
    }
}

/// A declaration's own type, resolved in the namespace it was written in.
pub fn type_ref_from_ast(
    ty: &Type,
    ctx: &NsContext,
    class: Option<&str>,
    parent: Option<&str>,
) -> TypeRef {
    match ty {
        Type::Named(name) => {
            let text = name_text(name);
            if let Some(scalar) = scalar_name(&text.to_ascii_lowercase()) {
                return TypeRef::Scalar(scalar);
            }
            match text.to_ascii_lowercase().as_str() {
                "self" | "static" => {
                    return class
                        .map(|class| TypeRef::Class(class.to_owned()))
                        .unwrap_or(TypeRef::Unknown);
                }
                "parent" => {
                    return parent
                        .map(|parent| TypeRef::Class(parent.to_owned()))
                        .unwrap_or(TypeRef::Unknown);
                }
                _ => {}
            }
            TypeRef::Class(ctx.class_name(name))
        }
        Type::Nullable(inner) => TypeRef::Union(vec![
            type_ref_from_ast(inner, ctx, class, parent),
            TypeRef::Scalar("null"),
        ]),
        Type::Union(types) => TypeRef::Union(
            types
                .iter()
                .map(|ty| type_ref_from_ast(ty, ctx, class, parent))
                .collect(),
        ),
        Type::Intersection(types) => TypeRef::Intersection(
            types
                .iter()
                .map(|ty| type_ref_from_ast(ty, ctx, class, parent))
                .collect(),
        ),
    }
}

/// Parses a rendered type (`?Foo`, `\Foo`, `A|B`, `(A&B)|C`) with the same
/// namespace rules PHP uses at the declaration site.
pub fn parse_type_text(
    text: &str,
    ctx: &NsContext,
    class: Option<&str>,
    parent: Option<&str>,
) -> TypeRef {
    TypeText {
        ctx,
        class,
        parent,
        resolve: NO_TYPE_ALIAS,
    }
    .union(text)
}

struct TypeText<'a, F> {
    ctx: &'a NsContext,
    class: Option<&'a str>,
    parent: Option<&'a str>,
    resolve: F,
}

const NO_TYPE_ALIAS: fn(&str) -> Option<TypeRef> = |_| None;

impl<F: FnMut(&str) -> Option<TypeRef>> TypeText<'_, F> {
    fn union(&mut self, text: &str) -> TypeRef {
        match split_top(text, '|') {
            Some(parts) => TypeRef::Union(
                parts
                    .into_iter()
                    .map(|part| self.intersection(part))
                    .collect(),
            ),
            None => self.intersection(text),
        }
    }

    fn intersection(&mut self, text: &str) -> TypeRef {
        match split_top(text, '&') {
            Some(parts) => {
                TypeRef::Intersection(parts.into_iter().map(|part| self.atom(part)).collect())
            }
            None => self.atom(text),
        }
    }

    fn atom(&mut self, text: &str) -> TypeRef {
        let text = text.trim();
        if let Ok(value) = text.parse::<i64>() {
            return TypeRef::IntegerArgument(value);
        }
        if let Some(value) = quoted_doc_string(text) {
            return TypeRef::StringLiteral(value.into());
        }
        if text == "resource" {
            return TypeRef::Scalar("resource");
        }
        if let Some(inner) = text.strip_prefix('?') {
            return TypeRef::Union(vec![self.atom(inner), TypeRef::Scalar("null")]);
        }
        if let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
            return self.union(inner);
        }
        if let Some(fields) = text
            .strip_prefix("array{")
            .and_then(|text| text.strip_suffix('}'))
        {
            let mut shape = Vec::new();
            let mut open = false;
            let mut next = 0i64;
            for field in split_top(fields, ',').unwrap_or_else(|| vec![fields]) {
                let field = field.trim();
                if field.is_empty() {
                    continue;
                }
                if field.starts_with("...") {
                    open = true;
                    break;
                }
                let (key, field, optional) = match split_top(field, ':').as_deref() {
                    Some([key, ty]) => {
                        let key = key.trim();
                        let optional = key.ends_with('?');
                        let key = key.strip_suffix('?').map_or(key, str::trim_end);
                        let key = quoted_doc_string(key).map_or(Cow::Borrowed(key), Cow::Owned);
                        if let Ok(number) = key.parse::<i64>()
                            && number.to_string() == key.as_ref()
                        {
                            next = next.max(number.saturating_add(1));
                        }
                        (key.into_owned(), *ty, optional)
                    }
                    Some(_) => return TypeRef::Unknown,
                    None => {
                        let key = next.to_string();
                        next = next.saturating_add(1);
                        (key, field, false)
                    }
                };
                shape.push(ArrayShapeField {
                    key,
                    ty: self.union(field),
                    optional,
                });
            }
            return TypeRef::ArrayShape(shape, open);
        }
        if let Some(element) = text.strip_suffix("[]") {
            return TypeRef::Generic(Box::new(TypeRef::Scalar("array")), vec![self.atom(element)]);
        }
        if text.ends_with(']')
            && let Some((start, _)) = docblock::top_level(text)
                .filter(|(_, byte)| *byte == b'[')
                .last()
            && start != 0
        {
            return TypeRef::OffsetType(
                Box::new(self.union(&text[..start])),
                Box::new(self.union(&text[start + 1..text.len() - 1])),
            );
        }
        if let Some(source) = text
            .strip_prefix("key-of<")
            .and_then(|text| text.strip_suffix('>'))
        {
            return TypeRef::KeyOf(Box::new(self.union(source)));
        }
        if let Some(source) = text
            .strip_prefix("value-of<")
            .and_then(|text| text.strip_suffix('>'))
        {
            let source = source.trim();
            let operand = if let Some((class, name)) = source.split_once("::")
                && !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80)
                && let TypeRef::Class(class) = self.atom(class)
            {
                TypeRef::Constant(Arc::new(ConstantReference::Class {
                    class,
                    name: name.to_owned(),
                    scope: self.class.map(str::to_owned),
                }))
            } else {
                self.union(source)
            };
            return TypeRef::ValueOf(Box::new(operand));
        }
        if let Some((base, args)) = generic_parts(text) {
            return generic_type(base, self.ctx, self.class, self.parent, || {
                split_top(args, ',')
                    .unwrap_or_else(|| vec![args])
                    .into_iter()
                    .map(|arg| self.union(arg))
                    .collect()
            });
        }
        let lower = text.to_ascii_lowercase();
        if lower == "array-key" {
            return array_key_type();
        }
        if let Some(scalar) = scalar_name(&lower) {
            return TypeRef::Scalar(scalar);
        }
        if let Some(ty) = (self.resolve)(text) {
            return ty;
        }
        match lower.as_str() {
            "self" | "static" => self
                .class
                .map(|class| TypeRef::Class(class.to_owned()))
                .unwrap_or(TypeRef::Unknown),
            "parent" => self
                .parent
                .map(|parent| TypeRef::Class(parent.to_owned()))
                .unwrap_or(TypeRef::Unknown),
            _ => class_from_type_text(text, self.ctx)
                .map(TypeRef::Class)
                .unwrap_or(TypeRef::Unknown),
        }
    }
}

pub(super) fn generic_parts(text: &str) -> Option<(&str, &str)> {
    text.strip_suffix('>')?.split_once('<')
}

fn quoted_doc_string(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let (&quote @ (b'\'' | b'"'), tail) = bytes.split_first()? else {
        return None;
    };
    let (&end, content) = tail.split_last()?;
    if end != quote {
        return None;
    }
    let mut escaped = false;
    for &byte in content {
        if escaped {
            escaped = false;
        } else if byte == quote {
            return None;
        } else {
            escaped = byte == b'\\';
        }
    }
    if escaped {
        return None;
    }
    let decoded = if quote == b'\'' {
        php_parser::lit::unescape_single(content)
    } else {
        php_parser::lit::unescape_double(content, quote)
    };
    String::from_utf8(decoded).ok()
}

fn generic_type(
    name: &str,
    ctx: &NsContext,
    class: Option<&str>,
    parent: Option<&str>,
    arguments: impl FnOnce() -> Vec<TypeRef>,
) -> TypeRef {
    let base = if ["list", "non-empty-list", "non-empty-array"]
        .iter()
        .any(|array| name.eq_ignore_ascii_case(array))
    {
        TypeRef::Scalar("array")
    } else {
        TypeText {
            ctx,
            class,
            parent,
            resolve: NO_TYPE_ALIAS,
        }
        .atom(name)
    };
    if matches!(
        base,
        TypeRef::Class(_) | TypeRef::Scalar("array" | "iterable")
    ) {
        TypeRef::Generic(Box::new(base), arguments())
    } else {
        TypeRef::Unknown
    }
}

/// Splits on `sep` outside nested type delimiters; `None` when there is no separator.
pub(crate) fn split_top(text: &str, sep: char) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut quote = None;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if let Some(delimiter) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == delimiter {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' | '<' | '[' | '{' => depth += 1,
            ')' | '>' | ']' | '}' => depth = depth.saturating_sub(1),
            _ if ch == sep && depth == 0 => {
                parts.push(&text[start..index]);
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        return None;
    }
    parts.push(&text[start..]);
    Some(parts)
}

/// Resolves a written type (`Foo`, `?Foo`, `\Foo`, `namespace\Foo`) to a class
/// FQN. Union, intersection, generic and array types give no single class.
pub fn class_from_type_text(text: &str, ctx: &NsContext) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix('?').unwrap_or(text);
    if text == "class-string" {
        return Some(text.to_owned());
    }
    if text.is_empty()
        || text.contains('|')
        || text.contains('&')
        || text.contains('<')
        || text.ends_with("[]")
        || is_builtin_type(text)
    {
        return None;
    }
    let text = text.trim_end_matches('\\');
    let (kind, text) = if let Some(rest) = text.strip_prefix("namespace\\") {
        (php_ast::NameKind::Relative, rest)
    } else if let Some(rest) = text.strip_prefix('\\') {
        (php_ast::NameKind::FullyQualified, rest)
    } else {
        (php_ast::NameKind::Unqualified, text)
    };
    if text.is_empty()
        || !text
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
    {
        return None;
    }
    let name = php_ast::Name {
        kind,
        text: text.as_bytes().to_vec(),
        span: Span::default(),
    };
    Some(ctx.class_name(&name))
}

/// A function's native return type takes precedence over its PHPDoc.
pub fn declared_function_return(decl: &Decl, ctx: &NsContext) -> TypeRef {
    let native = decl
        .return_type
        .as_deref()
        .map(|text| parse_type_text(text, ctx, None, None));
    let documented = decl
        .doc
        .as_deref()
        .and_then(|doc| docblock::parse(doc).return_type)
        .map(|text| {
            if has_doc_projection(&text) {
                substitute(&text, ctx, None, &[])
            } else {
                parse_type_text(&text, ctx, None, None)
            }
        });
    let ty = refine_with_generic(native, documented);
    returned_value(ty)
}

pub fn refine_with_generic(native: Option<TypeRef>, documented: Option<TypeRef>) -> TypeRef {
    let Some(native) = native else {
        return documented.unwrap_or_default();
    };
    if let Some(documented) = &documented
        && documented
            .literal_scalar()
            .is_some_and(|scalar| native == TypeRef::Scalar(scalar))
    {
        return documented.clone();
    }
    if let Some(ref generic @ TypeRef::Generic(..)) = documented
        && let TypeRef::Generic(base, _) = &generic
        && (**base == native
            || matches!((base.as_ref(), &native),
            (TypeRef::Class(doc), TypeRef::Class(native)) if doc.eq_ignore_ascii_case(native)))
    {
        return generic.clone();
    }
    if let Some(TypeRef::Union(parts)) = &documented
        && parts.iter().any(|part| {
            part.literal_scalar().is_some()
                || matches!(part, TypeRef::Generic(..) | TypeRef::ArrayShape(..))
        })
    {
        let native_parts = match &native {
            TypeRef::Union(parts) => parts.as_slice(),
            single => std::slice::from_ref(single),
        };
        // Refine matching native alternatives without dropping a native type.
        let same_base = |part: &TypeRef, native: &TypeRef| {
            if let Some(scalar) = part.literal_scalar() {
                return *native == TypeRef::Scalar(scalar);
            }
            let base = match part {
                TypeRef::Generic(base, _) => base.as_ref(),
                TypeRef::ArrayShape(..) => &TypeRef::Scalar("array"),
                plain => plain,
            };
            base == native
                || matches!((base, native), (TypeRef::Class(doc), TypeRef::Class(native))
                    if doc.eq_ignore_ascii_case(native))
        };
        if parts
            .iter()
            .all(|part| native_parts.iter().any(|native| same_base(part, native)))
            && native_parts
                .iter()
                .all(|native| parts.iter().any(|part| same_base(part, native)))
        {
            return TypeRef::Union(parts.clone());
        }
    }
    if native == TypeRef::Scalar("array")
        && let Some(shape @ TypeRef::ArrayShape(..)) = documented
    {
        return shape;
    }
    native
}

pub(super) fn declares_never(return_type: Option<&str>) -> bool {
    return_type.is_some_and(|ty| ty.eq_ignore_ascii_case("never"))
}

fn returned_value(ty: TypeRef) -> TypeRef {
    match ty {
        TypeRef::Scalar("void" | "never") => TypeRef::Unknown,
        ty => ty,
    }
}

thread_local! {
    static BODY_RETURN_STACK: std::cell::RefCell<Vec<(usize, usize)>> = const {
        std::cell::RefCell::new(Vec::new())
    };
}

struct BodyReturnFrame;

impl Drop for BodyReturnFrame {
    fn drop(&mut self) {
        BODY_RETURN_STACK.with(|stack| stack.borrow_mut().pop());
    }
}

fn body_return(index: &WorkspaceIndex, file: &FileIndex, decl: usize) -> TypeRef {
    let Ok(position) = file
        .body_returns
        .binary_search_by_key(&decl, |(decl, _)| *decl)
    else {
        return TypeRef::Unknown;
    };
    // The workspace is borrowed throughout this resolution, so the file's
    // address stays stable across nested calls.
    let key = (std::ptr::from_ref(file) as usize, decl);
    let Some(_frame) = BODY_RETURN_STACK.with(|stack| {
        let mut stack = stack.borrow_mut();
        if stack.len() >= 32 || stack.contains(&key) {
            return None;
        }
        stack.push(key);
        Some(BodyReturnFrame)
    }) else {
        return TypeRef::Unknown;
    };
    returned_value(resolve_value(index, &file.body_returns[position].1))
}

fn metadata_result(
    index: &WorkspaceIndex,
    rule: &metadata::ReturnOverride,
    args: &CallArguments,
    parameter: &str,
    native: impl FnOnce() -> Option<TypeRef>,
) -> Option<TypeRef> {
    use metadata::ReturnRule;
    let (position, (_, value)) = args
        .values
        .iter()
        .enumerate()
        .find(|(position, (name, _))| {
            name.as_deref()
                .map_or(*position == rule.position, |name| name == parameter)
        })?;
    let result = match &rule.rule {
        ReturnRule::Type => resolve_value(index, value),
        ReturnRule::ElementType => match resolve_value(index, value) {
            TypeRef::ArrayShape(mut fields, _) => {
                let element = fields.pop()?.ty;
                fields
                    .iter()
                    .all(|field| field.ty == element)
                    .then_some(element)?
            }
            array => array_element(array, None),
        },
        ReturnRule::Map(map) => {
            let constant = match value {
                TypeRef::Constant(reference) => reference.literal(index),
                _ => None,
            };
            let literal = args
                .strings
                .as_ref()
                .and_then(|strings| strings.at(position))
                .map(|value| Cow::Borrowed(value.as_ref()))
                .or_else(|| match value {
                    TypeRef::IntegerArgument(n) => Some(Cow::Owned(n.to_string())),
                    TypeRef::Constant(_) => constant.as_ref().map(ConstantLiteral::map_key),
                    other => match resolve_value(index, other) {
                        TypeRef::ClassString(class) => Some(Cow::Owned(class)),
                        _ => None,
                    },
                });
            let pattern = map.pattern(index, literal.as_deref())?;
            let ty = if pattern.contains('@') {
                let literal = literal.as_deref()?;
                if pattern.len() + pattern.matches('@').count() * literal.len() > 4096 {
                    return None;
                }
                Cow::Owned(pattern.replace('@', literal))
            } else {
                Cow::Borrowed(pattern)
            };
            parse_type_text(&ty, &NsContext::new(String::new()), None, None)
        }
    };
    let result = returned_value(result);
    (result != TypeRef::Unknown
        && native()
            .as_ref()
            .is_none_or(|ty| within_bound(index, &result, ty)))
    .then_some(result)
}

pub fn function_return(
    index: &WorkspaceIndex,
    candidates: &[String],
    args: &CallArguments,
) -> TypeRef {
    function_call_return(index, candidates, args, false)
}

fn function_call_return(
    index: &WorkspaceIndex,
    candidates: &[String],
    args: &CallArguments,
    preserve_never: bool,
) -> TypeRef {
    function_return_with_arguments(index, candidates, Some(args), preserve_never)
        .unwrap_or_default()
}

pub(crate) fn function_return_without_arguments(
    index: &WorkspaceIndex,
    candidates: &[String],
) -> Option<TypeRef> {
    function_return_with_arguments(index, candidates, None, false)
}

/// Missing call facts differ from an empty argument list. Only evaluate
/// contracts that do not inspect those facts in the missing case.
fn function_return_with_arguments(
    index: &WorkspaceIndex,
    candidates: &[String],
    args: Option<&CallArguments>,
    preserve_never: bool,
) -> Option<TypeRef> {
    for candidate in candidates {
        let locations = index.function_decls(candidate);
        if let [location] = locations.as_slice()
            && let Some(file) = index.file_for(location)
            && let Some(decl) = file.decls.get(location.index)
            && let Some(ctx) = file.contexts.get(decl.ctx as usize)
        {
            if preserve_never && declares_never(decl.return_type.as_deref()) {
                return Some(TypeRef::Scalar("never"));
            }
            if args.is_none_or(|args| !args.values.is_empty())
                && let Some(rule) = index.return_override(None, candidate)
                && let Some(param) = decl.params.get(rule.position)
                && let Some(result) = metadata_result(index, rule, args?, &param.name, || {
                    decl.return_type
                        .as_deref()
                        .map(|ty| parse_type_text(ty, ctx, None, None))
                })
            {
                return Some(result);
            }
            if decl
                .doc
                .as_deref()
                .is_some_and(docblock::return_depends_on_call)
            {
                return Some(function_return_with_args(index, decl, ctx, args?));
            }
            let declared = declared_function_return(decl, ctx);
            return Some(if declared == TypeRef::Unknown {
                body_return(index, file, location.index)
            } else {
                declared
            });
        }
        if !locations.is_empty() {
            return Some(TypeRef::Unknown);
        }
        if let Some(function) = index.builtins.function(candidate) {
            if preserve_never && declares_never(function.return_type) {
                return Some(TypeRef::Scalar("never"));
            }
            let native = || {
                function
                    .return_type
                    .map(|text| parse_type_text(text, &NsContext::new(String::new()), None, None))
            };
            if args.is_none_or(|args| !args.values.is_empty())
                && let Some(rule) = index.return_override(None, candidate)
                && let Some(param) = function.params.get(rule.position)
                && let Some(result) = metadata_result(index, rule, args?, param.name, native)
            {
                return Some(result);
            }
            return Some(native().map_or(TypeRef::Unknown, returned_value));
        }
    }
    Some(TypeRef::Unknown)
}

fn function_return_with_args(
    index: &WorkspaceIndex,
    decl: &Decl,
    ctx: &NsContext,
    args: &CallArguments,
) -> TypeRef {
    if let Some(raw) = &decl.doc {
        let doc = docblock::parse(raw);
        let mut bindings = Vec::new();
        let valid = bind_callable_templates(index, decl, ctx, None, &doc, args, &mut bindings);
        let native = decl
            .return_type
            .as_deref()
            .map(|ty| parse_type_text(ty, ctx, None, None));
        let call = DocumentedCall {
            index,
            decl,
            ctx,
            doc: &doc,
            args,
            first_string: None,
        };
        for (specific, ret) in doc.return_annotations() {
            let conditional = ret.contains(" is ");
            let dependent = has_doc_projection(ret);
            if !valid && (dependent || !conditional) {
                continue;
            }
            let result = call.return_type(ret, &bindings, &|ty, bindings| {
                ty.substitute(index, ctx, None, bindings)
            });
            if result == TypeRef::Unknown {
                continue;
            }
            if (conditional || specific || dependent)
                && native
                    .as_ref()
                    .is_none_or(|native| within_bound(index, &result, native))
            {
                return returned_value(result);
            }
            if conditional || specific || dependent || doc.templates.is_empty() {
                continue;
            }
            if native.is_none()
                || match (&native, &result) {
                    (Some(TypeRef::Scalar("mixed")), _) => result != TypeRef::Unknown,
                    (Some(TypeRef::Class(expected)), TypeRef::Class(actual)) => {
                        class_is_a(index, actual, expected)
                    }
                    (Some(TypeRef::Scalar("object")), TypeRef::Class(_) | TypeRef::Generic(..)) => {
                        class_of(&result).is_some()
                    }
                    (Some(native), result) => {
                        native == result
                            || refine_with_generic(Some(native.clone()), Some(result.clone()))
                                == *result
                    }
                    _ => false,
                }
            {
                return returned_value(result);
            }
        }
    }
    if decl
        .doc
        .as_deref()
        .is_some_and(|doc| doc.contains("@template"))
    {
        declared_function_return_without_templates(decl, ctx)
    } else {
        declared_function_return(decl, ctx)
    }
}

/// PHPDoc conditionals specialize returns using the written call arguments.
struct DocumentedCall<'a> {
    index: &'a WorkspaceIndex,
    decl: &'a Decl,
    ctx: &'a NsContext,
    doc: &'a docblock::DocBlock,
    args: &'a CallArguments,
    first_string: Option<&'a str>,
}

#[derive(Clone, Copy)]
struct ReturnAnnotation<'a> {
    text: &'a str,
    arguments: Option<&'a [TypeRef]>,
}

impl<'a> ReturnAnnotation<'a> {
    fn substitute(
        self,
        index: &WorkspaceIndex,
        ctx: &NsContext,
        class: Option<&str>,
        bindings: &[(String, TypeRef)],
    ) -> TypeRef {
        let Some(arguments) = self.arguments else {
            return substitute_parsed(
                parse_type_text(self.text, ctx, class, None),
                ctx,
                bindings,
                Some(index),
            );
        };
        generic_type(self.text, ctx, class, None, || arguments.to_vec())
    }

    fn generic_base(self) -> Option<&'a str> {
        if self.arguments.is_some() {
            Some(self.text)
        } else {
            generic_parts(self.text).map(|(base, _)| base)
        }
    }
}

pub(crate) fn conditional_parts(text: &str) -> Option<(&str, &str, bool, &str, &str)> {
    if !text.contains(" is ") {
        return None;
    }
    let text = text.trim();
    let text = text
        .strip_prefix('(')
        .and_then(|text| text.strip_suffix(')'))
        .unwrap_or(text);
    let pieces = split_top(text, '?')?;
    let condition = pieces.first()?;
    let (subject, pattern) = condition.split_once(" is ")?;
    let (negated, pattern) = pattern
        .trim()
        .strip_prefix("not ")
        .map_or((false, pattern.trim()), |pattern| (true, pattern));
    let branches = split_top(&text[condition.len() + 1..], ':')?;
    let [yes, no] = branches.as_slice() else {
        return None;
    };
    Some((
        subject.trim(),
        pattern.trim(),
        negated,
        yes.trim(),
        no.trim(),
    ))
}

impl DocumentedCall<'_> {
    fn return_type(
        &self,
        text: &str,
        bindings: &[(String, TypeRef)],
        specialize: &impl Fn(ReturnAnnotation<'_>, &[(String, TypeRef)]) -> TypeRef,
    ) -> TypeRef {
        let text = text.trim();
        let Some((subject, pattern, negated, yes, no)) = conditional_parts(text) else {
            if text.contains(" is ") {
                let resolve = |part: &str| self.return_type(part, bindings, specialize);
                if let Some(result) = return_branches(text, resolve) {
                    return result;
                }
                if let Some((base, args)) = generic_parts(text) {
                    // Resolve with the original call's bindings before
                    // projecting an inherited generic onto its receiver.
                    let arguments: Vec<_> = split_top(args, ',')
                        .unwrap_or_else(|| vec![args])
                        .into_iter()
                        .map(resolve)
                        .collect();
                    return specialize(
                        ReturnAnnotation {
                            text: base.trim(),
                            arguments: Some(&arguments),
                        },
                        bindings,
                    );
                }
            }
            return specialize(
                ReturnAnnotation {
                    text,
                    arguments: None,
                },
                bindings,
            );
        };
        let mut matched = bindings.to_vec();
        let decision = self.first_string_matches(subject, pattern).or_else(|| {
            let actual = self.subject_type(subject, bindings);
            self.matches(&actual, pattern, &mut matched)
        });
        let (matching, different) = if negated { (no, yes) } else { (yes, no) };
        match decision {
            Some(true) => self.return_type(matching, &matched, specialize),
            Some(false) => self.return_type(different, bindings, specialize),
            None => {
                let matching = self.return_type(matching, &matched, specialize);
                let different = self.return_type(different, bindings, specialize);
                if matching == TypeRef::Scalar("mixed") || different == TypeRef::Scalar("mixed") {
                    TypeRef::Scalar("mixed")
                } else {
                    super::symbols::union(matching, different)
                }
            }
        }
    }

    fn first_string_matches(&self, subject: &str, pattern: &str) -> Option<bool> {
        let value = self.first_string?;
        if subject.strip_prefix('$')? != self.decl.params.first()?.name {
            return None;
        }
        let alternatives = split_top(pattern, '|').unwrap_or_else(|| vec![pattern]);
        let mut matched = false;
        for part in alternatives {
            let part = part.trim();
            let literal = part
                .strip_prefix('\'')
                .and_then(|part| part.strip_suffix('\''))
                .or_else(|| {
                    part.strip_prefix('"')
                        .and_then(|part| part.strip_suffix('"'))
                })?;
            if literal.contains('\\') {
                return None;
            }
            matched |= literal == value;
        }
        Some(matched)
    }

    fn subject_type(&self, subject: &str, bindings: &[(String, TypeRef)]) -> TypeRef {
        let name = subject.strip_prefix('$').or_else(|| {
            self.doc
                .params
                .iter()
                .find(|param| param.type_text == subject)
                .map(|param| param.name.as_str())
        });
        if let Some(name) = name
            && let Some(position) = self.decl.params.iter().position(|param| param.name == name)
        {
            if let Some((argument, (_, value))) =
                self.args
                    .values
                    .iter()
                    .enumerate()
                    .find(|(index, (named, _))| {
                        named
                            .as_deref()
                            .map_or(*index == position, |named| named == name)
                    })
            {
                let actual = match value {
                    TypeRef::IntegerArgument(_) => value.clone(),
                    TypeRef::Constant(reference) => reference
                        .literal(self.index)
                        .map_or(TypeRef::Unknown, ConstantLiteral::into_type),
                    value => resolve_value(self.index, value),
                };
                // This type is used only to select the PHPDoc branch. A
                // first-class callable's result still depends on its target.
                if actual == TypeRef::Unknown
                    && self.args.callbacks.iter().any(|callback| {
                        callback.position == argument && callback.result.is_first_class_callable()
                    })
                {
                    return TypeRef::Class("Closure".to_owned());
                }
                return actual;
            }
            if !self.args.has_unpack
                && let Some(default) = self.decl.params[position].default.as_deref()
            {
                return default_argument(self.index, self.decl, self.ctx, default);
            }
        }
        bindings
            .iter()
            .find(|(name, _)| name == subject)
            .map(|(_, ty)| ty.clone())
            .unwrap_or_default()
    }

    fn matches(
        &self,
        actual: &TypeRef,
        pattern: &str,
        bindings: &mut [(String, TypeRef)],
    ) -> Option<bool> {
        if matches!(
            actual,
            TypeRef::Unknown | TypeRef::Scalar("mixed") | TypeRef::Union(_)
        ) {
            return None;
        }
        let numeric = pattern
            .split('|')
            .map(|part| part.trim().parse::<i64>())
            .collect::<Result<Vec<_>, _>>();
        if let Ok(values) = numeric {
            return match actual {
                TypeRef::IntegerArgument(value) => Some(values.contains(value)),
                TypeRef::Scalar("int") => None,
                _ => Some(false),
            };
        }
        if let Some(target) = pattern
            .strip_prefix("class-string<")
            .and_then(|ty| ty.strip_suffix('>'))
        {
            let target = target.trim();
            let class = match actual {
                TypeRef::ClassString(class) => TypeRef::Class(class.clone()),
                TypeRef::Generic(base, args)
                    if class_from_type_text("class-string", self.ctx)
                        .is_some_and(|name| **base == TypeRef::Class(name)) =>
                {
                    let [class] = args.as_slice() else {
                        return None;
                    };
                    class.clone()
                }
                TypeRef::Scalar("string") => return None,
                _ => return Some(false),
            };
            if let Some((_, bound)) = bindings.iter_mut().find(|(name, _)| name == target)
                && *bound == TypeRef::Unknown
            {
                if let Some((_, limit)) = self
                    .doc
                    .template_bounds
                    .iter()
                    .find(|(name, _)| name == target)
                {
                    let limit = parse_type_text(limit, self.ctx, None, None);
                    if !within_bound(self.index, &class, &limit) {
                        return None;
                    }
                }
                // The class-string test itself provides the class template.
                *bound = class;
                return Some(true);
            }
            let required = substitute(target, self.ctx, None, bindings);
            return (required != TypeRef::Unknown)
                .then(|| within_bound(self.index, &class, &required));
        }
        let expected = substitute(pattern, self.ctx, None, bindings);
        if expected == TypeRef::Unknown
            || matches!(
                (actual, &expected),
                (TypeRef::Scalar("bool"), TypeRef::Scalar("true" | "false"))
            )
        {
            return None;
        }
        let actual = resolve_value(self.index, actual);
        if within_bound(self.index, &actual, &expected) {
            Some(true)
        } else if conditional_domains_disjoint(self.index, &actual, &expected) {
            Some(false)
        } else {
            None
        }
    }
}

fn conditional_domains_disjoint(
    index: &WorkspaceIndex,
    actual: &TypeRef,
    expected: &TypeRef,
) -> bool {
    match (actual, expected) {
        (TypeRef::Generic(base, _), _) => conditional_domains_disjoint(index, base, expected),
        (_, TypeRef::Generic(base, _)) => conditional_domains_disjoint(index, actual, base),
        (TypeRef::ArrayShape(..), _) => {
            conditional_domains_disjoint(index, &TypeRef::Scalar("array"), expected)
        }
        (_, TypeRef::ArrayShape(..)) => {
            conditional_domains_disjoint(index, actual, &TypeRef::Scalar("array"))
        }
        (_, TypeRef::Union(parts)) => {
            !parts.is_empty()
                && parts
                    .iter()
                    .all(|part| conditional_domains_disjoint(index, actual, part))
        }
        (TypeRef::Scalar("iterable"), _) => [
            TypeRef::Scalar("array"),
            TypeRef::Class("Traversable".into()),
        ]
        .iter()
        .all(|part| conditional_domains_disjoint(index, part, expected)),
        (_, TypeRef::Scalar("iterable")) => [
            TypeRef::Scalar("array"),
            TypeRef::Class("Traversable".into()),
        ]
        .iter()
        .all(|part| conditional_domains_disjoint(index, actual, part)),
        _ => contract_slot_mismatch(index, actual, expected, 0),
    }
}

fn default_argument(
    index: &WorkspaceIndex,
    decl: &Decl,
    ctx: &NsContext,
    default: &str,
) -> TypeRef {
    let default = default.trim();
    if let Ok(value) = default.parse() {
        return TypeRef::IntegerArgument(value);
    }
    if let Some(value) = quoted_doc_string(default) {
        return TypeRef::StringLiteral(value.into());
    }
    if let Some((class, name)) = default.split_once("::") {
        let scope = decl.container.as_deref();
        let class = match class.trim().to_ascii_lowercase().as_str() {
            "self" => scope.map(str::to_owned),
            "parent" => scope.and_then(|scope| {
                let parents = index.parents(scope);
                let [parent] = parents.as_slice() else {
                    return None;
                };
                Some(parent.clone())
            }),
            "static" => None,
            _ => class_from_type_text(class.trim(), ctx),
        };
        return class
            .and_then(|class| class_constant(index, &class, name.trim(), scope))
            .map_or(TypeRef::Unknown, ConstantLiteral::into_type);
    }
    match default.to_ascii_lowercase().as_str() {
        "true" => TypeRef::Scalar("true"),
        "false" => TypeRef::Scalar("false"),
        "null" => TypeRef::Scalar("null"),
        _ => TypeRef::Unknown,
    }
}

/// Report only a demonstrable bound violation. Unknown symbols may still
/// arrive from the background index or an external autoloader.
pub fn argument_bound_violation(
    index: &WorkspaceIndex,
    doc: &docblock::DocBlock,
    ctx: &NsContext,
    name: &str,
    argument: &TypeRef,
) -> Option<(String, TypeRef, TypeRef)> {
    let param = doc.params.iter().find(|param| param.name == name)?;
    let mut bindings: Vec<_> = doc
        .templates
        .iter()
        .cloned()
        .map(|name| (name, TypeRef::Unknown))
        .collect();
    let pattern = parse_type_text(&param.type_text, ctx, None, None);
    if !bind_argument(&pattern, argument, ctx, &mut bindings) {
        return None;
    }
    for (template, bound) in &doc.template_bounds {
        let (_, actual) = bindings.iter().find(|(name, _)| name == template)?;
        let expected = resolve_doc_type(index, substitute(bound, ctx, None, &bindings));
        if known(index, actual)
            && known(index, &expected)
            && !within_bound(index, actual, &expected)
        {
            return Some((template.clone(), expected, actual.clone()));
        }
    }
    None
}

pub(crate) fn known(index: &WorkspaceIndex, ty: &TypeRef) -> bool {
    match ty {
        TypeRef::Class(name) => {
            index.builtins.class(name).is_some() || !index.class_decls(name).is_empty()
        }
        TypeRef::Scalar(name) => *name != "mixed",
        TypeRef::Union(parts) | TypeRef::Intersection(parts) => {
            parts.iter().all(|ty| known(index, ty))
        }
        TypeRef::Generic(base, args) => {
            known(index, base) && args.iter().all(|ty| known(index, ty))
        }
        TypeRef::ArrayShape(fields, _) => fields.iter().all(|field| known(index, &field.ty)),
        TypeRef::ClassString(_) | TypeRef::StringLiteral(_) | TypeRef::IntegerArgument(_) => true,
        _ => false,
    }
}
/// Check known array and iterable slots, or project the actual class onto
/// the expected class through explicit PHPDoc inheritance mappings.
pub(crate) fn generic_argument_violation(
    index: &WorkspaceIndex,
    doc: &docblock::DocBlock,
    ctx: &NsContext,
    aliases: Option<&ClassTypeAliases<'_>>,
    name: &str,
    actual: &TypeRef,
) -> Option<TypeRef> {
    let param = doc.params.iter().find(|param| param.name == name)?;
    let alias = aliases.and_then(|aliases| {
        let unbound: Vec<_> = doc
            .templates
            .iter()
            .map(|name| (name.clone(), TypeRef::Unknown))
            .collect();
        aliases.substitute(&param.type_text, ctx, aliases.owner, &unbound)
    });
    let expected =
        alias.unwrap_or_else(|| parse_generic_contract(&param.type_text, doc, ctx, None, None));
    generic_mismatch(index, actual, &expected, 0).then_some(expected)
}

fn parse_generic_contract(
    text: &str,
    doc: &docblock::DocBlock,
    ctx: &NsContext,
    class: Option<&str>,
    parent: Option<&str>,
) -> TypeRef {
    let ty = parse_type_text(text, ctx, class, parent);
    if doc.templates.is_empty() && !has_doc_projection(text) {
        ty
    } else {
        let unbound: Vec<_> = doc
            .templates
            .iter()
            .map(|name| (name.clone(), TypeRef::Unknown))
            .collect();
        substitute_parsed(ty, ctx, &unbound, None)
    }
}

pub(super) fn documented_generic_return(
    text: &str,
    doc: &docblock::DocBlock,
    ctx: &NsContext,
    class: Option<&str>,
    parent: Option<&str>,
) -> Option<TypeRef> {
    let expected = parse_generic_contract(text, doc, ctx, class, parent);
    fn has_generic(ty: &TypeRef) -> bool {
        match ty {
            TypeRef::Generic(..) => true,
            TypeRef::Union(parts) => parts.iter().any(has_generic),
            _ => false,
        }
    }
    (has_generic(&expected) || text.contains("value-of<")).then_some(expected)
}

pub(crate) fn resolved_return_value(index: &WorkspaceIndex, value: &super::ReturnValue) -> TypeRef {
    match value {
        super::ReturnValue::Inferred(ty) => resolve_literal_value(index, ty),
        super::ReturnValue::LiteralArray(fields) => TypeRef::ArrayShape(
            fields
                .iter()
                .map(|(key, value)| {
                    ArrayShapeField::required(key.clone(), resolved_return_value(index, value))
                })
                .collect(),
            false,
        ),
    }
}

pub(crate) fn documented_return_mismatch(
    index: &WorkspaceIndex,
    value: &super::ReturnValue,
    given: &TypeRef,
    expected: &TypeRef,
    native: Option<&TypeRef>,
) -> bool {
    // An inconsistent annotation belongs to declaration diagnostics.
    native.is_none_or(|native| within_bound(index, expected, native))
        && return_value_mismatch(index, value, given, expected, 0)
}

fn return_value_mismatch(
    index: &WorkspaceIndex,
    value: &super::ReturnValue,
    given: &TypeRef,
    expected: &TypeRef,
    depth: usize,
) -> bool {
    if depth >= 32 {
        return false;
    }
    if let TypeRef::Union(parts) = expected {
        return !parts.is_empty()
            && parts
                .iter()
                .all(|part| return_value_mismatch(index, value, given, part, depth + 1));
    }
    if let (super::ReturnValue::LiteralArray(literal), TypeRef::ArrayShape(fields, false)) =
        (value, given)
    {
        let mut entries = literal.iter().zip(fields);
        if let Some((_, key, expected_value)) = container_slots(expected) {
            return entries.any(|((name, value), given)| {
                key.is_some_and(|key| {
                    contract_slot_mismatch(index, &shape_key_type(name), key, depth + 1)
                }) || return_value_mismatch(index, value, &given.ty, expected_value, depth + 1)
            });
        }
        if let TypeRef::ArrayShape(expected_fields, _) = expected {
            return entries.any(|((name, value), given)| {
                expected_fields
                    .iter()
                    .find(|field| &field.key == name)
                    .is_some_and(|expected| {
                        return_value_mismatch(index, value, &given.ty, &expected.ty, depth + 1)
                    })
            });
        }
    }
    contract_slot_mismatch(index, given, expected, depth)
}

fn generic_mismatch(
    index: &WorkspaceIndex,
    actual: &TypeRef,
    expected: &TypeRef,
    depth: usize,
) -> bool {
    if depth >= 32 {
        return false;
    }
    if let TypeRef::Union(parts) = actual {
        return !parts.is_empty()
            && parts
                .iter()
                .all(|part| generic_mismatch(index, part, expected, depth + 1));
    }
    if let TypeRef::Union(parts) = expected
        && parts.iter().any(|part| container_slots(part).is_some())
    {
        return parts
            .iter()
            .all(|part| contract_slot_mismatch(index, actual, part, depth + 1));
    }
    let TypeRef::Generic(base, expected_args) = expected else {
        return false;
    };
    if let Some((base, key, value)) = container_slots(expected) {
        return container_mismatch(index, actual, base, key, value, |actual, expected| {
            contract_slot_mismatch(index, actual, expected, depth + 1)
        });
    }
    let TypeRef::Class(expected_class) = base.as_ref() else {
        return false;
    };
    if !matches!(actual, TypeRef::Class(_) | TypeRef::Generic(..)) {
        return false;
    }
    let incompatible = |actual: &TypeRef, expected: &TypeRef| {
        if container_slots(expected).is_some() {
            return generic_mismatch(index, actual, expected, depth + 1);
        }
        if !known(index, actual) || !known(index, expected) {
            return false;
        }
        match (actual, expected) {
            (_, TypeRef::Generic(base, _)) if matches!(base.as_ref(), TypeRef::Class(_)) => {
                let (Some(actual_class), Some(expected_class)) = (class_of(actual), class_of(base))
                else {
                    return false;
                };
                !class_is_a(index, &actual_class, &expected_class)
                    || generic_mismatch(index, actual, expected, depth + 1)
            }
            (
                TypeRef::ArrayShape(..) | TypeRef::Generic(..),
                TypeRef::ArrayShape(..) | TypeRef::Generic(..),
            ) => false,
            _ => !within_bound(index, actual, expected),
        }
    };
    class_template_mismatch(index, actual, expected_class, expected_args, incompatible)
}

fn class_template_mismatch(
    index: &WorkspaceIndex,
    actual: &TypeRef,
    expected_class: &str,
    expected_args: &[TypeRef],
    mut incompatible: impl FnMut(&TypeRef, &TypeRef) -> bool,
) -> bool {
    let locations = index.class_decls(expected_class);
    let [location] = locations.as_slice() else {
        return false;
    };
    let Some(doc) = index.decl(location).and_then(|decl| decl.doc.as_deref()) else {
        return false;
    };
    let declaration = docblock::parse(doc);
    let actual_args = template_bindings(index, actual, expected_class);
    if declaration.template_variance.len() != actual_args.len()
        || actual_args.len() != expected_args.len()
    {
        return false;
    }
    actual_args
        .iter()
        .zip(expected_args)
        .zip(declaration.template_variance)
        .any(|(((_, actual), expected), variance)| match variance {
            docblock::Variance::Invariant => {
                incompatible(actual, expected) || incompatible(expected, actual)
            }
            docblock::Variance::Covariant => incompatible(actual, expected),
            docblock::Variance::Contravariant => incompatible(expected, actual),
        })
}

fn container_slots(ty: &TypeRef) -> Option<(&'static str, Option<&TypeRef>, &TypeRef)> {
    let TypeRef::Generic(base, args) = ty else {
        return None;
    };
    let TypeRef::Scalar(base @ ("array" | "iterable")) = **base else {
        return None;
    };
    match args.as_slice() {
        [value] => Some((base, None, value)),
        [key, value] => Some((base, Some(key), value)),
        _ => None,
    }
}

fn container_mismatch(
    index: &WorkspaceIndex,
    actual: &TypeRef,
    base: &str,
    expected_key: Option<&TypeRef>,
    expected_value: &TypeRef,
    mut compare: impl FnMut(&TypeRef, &TypeRef) -> bool,
) -> bool {
    if let Some((actual_base, actual_key, actual_value)) = container_slots(actual) {
        return (actual_base == base || base == "iterable")
            && (compare(actual_value, expected_value)
                || actual_key
                    .zip(expected_key)
                    .is_some_and(|(actual, expected)| compare(actual, expected)));
    }
    if base == "iterable"
        && class_of(actual).is_some_and(|class| class_is_a(index, &class, "Traversable"))
    {
        return compare(
            &resolve_iteration(index, actual.clone(), false, 12),
            expected_value,
        ) || expected_key
            .is_some_and(|key| compare(&resolve_iteration(index, actual.clone(), true, 12), key));
    }
    false
}

fn contract_slot_mismatch(
    index: &WorkspaceIndex,
    actual: &TypeRef,
    expected: &TypeRef,
    depth: usize,
) -> bool {
    if depth >= 32 {
        return false;
    }
    match (actual, expected) {
        (TypeRef::Union(parts), _) => {
            !parts.is_empty()
                && parts
                    .iter()
                    .all(|part| contract_slot_mismatch(index, part, expected, depth + 1))
        }
        (_, TypeRef::Union(parts)) => {
            !parts.is_empty()
                && parts
                    .iter()
                    .all(|part| contract_slot_mismatch(index, actual, part, depth + 1))
        }
        (TypeRef::Scalar("never" | "mixed" | "callable") | TypeRef::Intersection(_), _)
        | (_, TypeRef::Scalar("callable") | TypeRef::ArrayShape(..) | TypeRef::Intersection(_)) => {
            false
        }
        (_, TypeRef::Generic(base, _)) => {
            generic_mismatch(index, actual, expected, depth)
                || contract_slot_mismatch(index, actual, base, depth + 1)
        }
        (TypeRef::Generic(base, _), _) => contract_slot_mismatch(index, base, expected, depth + 1),
        (TypeRef::Class(actual), TypeRef::Class(expected))
        | (TypeRef::ClassString(actual), TypeRef::ClassString(expected)) => {
            nominal_domains_disjoint(index, actual, expected)
        }
        (TypeRef::Class(_), TypeRef::Scalar("iterable"))
        | (TypeRef::ClassString(_), TypeRef::StringLiteral(_))
        | (TypeRef::StringLiteral(_), TypeRef::ClassString(_)) => false,
        _ => {
            known(index, actual)
                && known(index, expected)
                && !within_bound(index, actual, expected)
                && !within_bound(index, expected, actual)
        }
    }
}

pub(crate) fn documented_callable_argument_mismatch(
    index: &WorkspaceIndex,
    given: &TypeRef,
    expected: &TypeRef,
) -> bool {
    contract_slot_mismatch(index, &resolve_literal_value(index, given), expected, 0)
}

/// A statically promised type can admit values outside a receiver's domain
/// even when the two domains overlap. Ordinary argument checks use the
/// disjointness predicate separately.
pub(crate) fn callable_type_coverage_gap(
    index: &WorkspaceIndex,
    given: &TypeRef,
    expected: &TypeRef,
) -> bool {
    callable_coverage_gap(index, given, expected, 0)
}

pub(crate) fn callable_contract_type_mismatch(
    index: &WorkspaceIndex,
    given: &TypeRef,
    expected: &TypeRef,
) -> bool {
    given.alternatives().iter().any(|given| {
        resolve_literal_value(index, given)
            .alternatives()
            .iter()
            .any(|given| {
                contract_slot_mismatch(index, given, expected, 0)
                    || callable_type_coverage_gap(index, given, expected)
            })
    })
}

fn callable_coverage_gap(
    index: &WorkspaceIndex,
    given: &TypeRef,
    expected: &TypeRef,
    depth: usize,
) -> bool {
    use TypeRef::{ArrayShape, Class, ClassString, Generic, Intersection, Scalar, Union};
    if depth >= 24 || given == expected {
        return false;
    }
    let mismatch = |given: &TypeRef, expected: &TypeRef| {
        contract_slot_mismatch(index, given, expected, depth + 1)
            || callable_coverage_gap(index, given, expected, depth + 1)
    };
    match (given, expected) {
        (Union(parts), _) => return parts.iter().any(|part| mismatch(part, expected)),
        (Scalar("bool"), _) => {
            return [Scalar("true"), Scalar("false")]
                .iter()
                .any(|part| mismatch(part, expected));
        }
        (Scalar("iterable"), _) => {
            return [Scalar("array"), Class("Traversable".into())]
                .iter()
                .any(|part| mismatch(part, expected));
        }
        (Intersection(_), _) | (_, Intersection(_)) if within_bound(index, given, expected) => {
            return false;
        }
        (Class(_) | Intersection(_), Union(parts))
            if parts.iter().any(|part| matches!(part, Intersection(_))) =>
        {
            return nominal_intersection_gap(index, given, expected);
        }
        (Intersection(_), _) => return nominal_intersection_gap(index, given, expected),
        (_, Intersection(parts)) => {
            return parts.iter().any(|part| mismatch(given, part))
                || nominal_intersection_gap(index, given, expected);
        }
        (Scalar("array"), Union(parts))
            if parts.iter().any(|part| matches!(part, ArrayShape(..))) =>
        {
            return mismatch(&ArrayShape(Vec::new(), false), expected);
        }
        (ArrayShape(given, _), Union(parts)) => {
            // Omitting every optional field gives one array to check against
            // all of the alternatives.
            return !parts.is_empty()
                && parts.iter().all(|part| match part {
                    ArrayShape(fields, _) => fields.iter().any(|field| {
                        !field.optional
                            && !given
                                .iter()
                                .any(|given| !given.optional && given.key == field.key)
                    }),
                    _ => contract_slot_mismatch(index, &Scalar("array"), part, depth + 1),
                });
        }
        // A finite list of narrower nominal types or literals cannot exhaust
        // these domains. Ignore generic constraints while choosing a witness
        // outside all the listed alternatives.
        (Class(_) | ClassString(_) | Scalar("object" | "string" | "int"), Union(parts)) => {
            return !parts.is_empty()
                && parts.iter().all(|part| {
                    let base = match part {
                        Generic(base, _) => base.as_ref(),
                        _ => part,
                    };
                    mismatch(given, base)
                });
        }
        (_, Union(_)) => return false,
        _ => {}
    }
    if let ArrayShape(fields, _) = expected {
        return match given {
            ArrayShape(given, _) => fields.iter().any(|expected| {
                given.iter().find(|given| given.key == expected.key).map_or(
                    !expected.optional,
                    |given| {
                        (!expected.optional && given.optional) || mismatch(&given.ty, &expected.ty)
                    },
                )
            }),
            Scalar("array") => fields.iter().any(|field| !field.optional),
            // list<T> and non-empty-list<T> currently share the array<T>
            // representation. A single element at index zero fits all of them.
            Generic(base, args) if **base == Scalar("array") && args.len() == 1 => fields
                .iter()
                .any(|field| !field.optional && field.key != "0"),
            Generic(base, args) if **base == Scalar("array") => {
                matches!(args.as_slice(), [key, _] if fields.iter().any(|field| {
                    !field.optional && contract_slot_mismatch(
                        index, key, &shape_key_type(&field.key), depth + 1,
                    )
                }))
            }
            _ => contract_slot_mismatch(index, given, &Scalar("array"), depth + 1),
        };
    }
    if let Some((base, key, value)) = container_slots(expected) {
        if let Some((given_base, given_key, _)) = container_slots(given) {
            if given_base == "iterable" && base == "array" {
                return true;
            }
            if given_base == "array"
                && given_key.is_none()
                && key.is_some_and(|expected| mismatch(&array_key_type(), expected))
            {
                return true;
            }
        }
        return match given {
            Scalar("array") => {
                key.is_some_and(|expected| mismatch(&array_key_type(), expected))
                    || ["null", "int", "string", "false", "array", "object"]
                        .into_iter()
                        .any(|candidate| mismatch(&Scalar(candidate), value))
            }
            ArrayShape(fields, _) => fields.iter().any(|field| {
                mismatch(&field.ty, value)
                    || key.is_some_and(|expected| mismatch(&shape_key_type(&field.key), expected))
            }),
            _ => container_mismatch(index, given, base, key, value, mismatch),
        };
    }
    match (given, expected) {
        (Generic(base, _), Scalar("array")) => **base == Scalar("iterable"),
        (Class(given), Class(expected)) | (ClassString(given), ClassString(expected)) => {
            strict_nominal_subtype(index, expected, given)
        }
        (Generic(base, _), Class(expected)) => {
            matches!(&**base, Class(given) if strict_nominal_subtype(index, expected, given))
        }
        (Class(actual), Generic(base, args)) => {
            matches!(&**base, Class(expected) if
                strict_nominal_subtype(index, expected, actual)
                || class_is_a(index, actual, expected)
                    && class_template_mismatch(index, given, expected, args, mismatch))
        }
        (Generic(given_base, _), Generic(expected_base, args)) => {
            matches!((&**given_base, &**expected_base), (Class(actual), Class(expected)) if
                strict_nominal_subtype(index, expected, actual)
                || class_is_a(index, actual, expected)
                    && class_template_mismatch(index, given, expected, args, mismatch))
        }
        (Scalar("object"), Class(class)) => unique_nominal(index, class),
        (Scalar("string"), ClassString(_)) => true,
        (Scalar(scalar), literal) => literal.literal_scalar() == Some(*scalar),
        _ => false,
    }
}

/// Look for one concrete class admitted by the given contract that fails
/// every alternative in the expected contract.
fn nominal_intersection_gap(index: &WorkspaceIndex, given: &TypeRef, expected: &TypeRef) -> bool {
    let bounds = match given {
        TypeRef::Class(_) => std::slice::from_ref(given),
        TypeRef::Intersection(parts) => parts.as_slice(),
        _ => return false,
    };
    let Some(bounds): Option<Vec<_>> = bounds
        .iter()
        .map(|bound| match bound {
            TypeRef::Class(name) if unique_nominal(index, name) => {
                Some(index.canonical_class(name).to_lowercase())
            }
            _ => None,
        })
        .collect()
    else {
        return false;
    };
    let Some(root) = bounds.first() else {
        return false;
    };
    const SEARCH_LIMIT: usize = 64;
    let mut pending = VecDeque::from([root.clone()]);
    let mut seen = HashSet::from([root.clone()]);
    while let Some(candidate) = pending.pop_front() {
        let mut entries = index.class_entries(&candidate);
        if let Some((file, ordinal)) = entries.next()
            && entries.next().is_none()
        {
            let decl = &file.decls[ordinal];
            if decl.kind == DeclKind::Class
                && !decl
                    .detail
                    .split_whitespace()
                    .take_while(|word| *word != "class")
                    .any(|word| word == "abstract")
            {
                let ancestors = index.ancestors(&candidate);
                let accepts = |bound: &str| {
                    candidate.eq_ignore_ascii_case(bound)
                        || ancestors
                            .iter()
                            .any(|name| name.eq_ignore_ascii_case(bound))
                };
                if bounds.iter().all(|bound| accepts(bound))
                    && ancestors.iter().all(|name| unique_nominal(index, name))
                    && nominal_witness_excluded(index, &candidate, &accepts, expected)
                {
                    return true;
                }
            }
        }
        if seen.len() < SEARCH_LIMIT {
            for child in index
                .subclass_locations(&candidate)
                .iter()
                .filter_map(|location| index.heritage_at(location))
                .filter(|edge| {
                    matches!(
                        edge.kind,
                        super::HeritageKind::Extends | super::HeritageKind::Implements
                    )
                })
            {
                if seen.insert(child.child.clone()) {
                    pending.push_back(child.child.clone());
                    if seen.len() == SEARCH_LIMIT {
                        break;
                    }
                }
            }
        }
    }
    false
}

fn nominal_witness_excluded(
    index: &WorkspaceIndex,
    candidate: &str,
    accepts: &impl Fn(&str) -> bool,
    expected: &TypeRef,
) -> bool {
    match expected {
        TypeRef::Class(name) => {
            let name = index.canonical_class(name);
            // PHP can implement Stringable implicitly via __toString().
            !name.eq_ignore_ascii_case("Stringable")
                && unique_nominal(index, name)
                && !accepts(name)
        }
        TypeRef::Generic(base, _) => nominal_witness_excluded(index, candidate, accepts, base),
        TypeRef::Union(parts) => {
            !parts.is_empty()
                && parts
                    .iter()
                    .all(|part| nominal_witness_excluded(index, candidate, accepts, part))
        }
        TypeRef::Intersection(parts) => parts
            .iter()
            .any(|part| nominal_witness_excluded(index, candidate, accepts, part)),
        TypeRef::Scalar("iterable") => !accepts("Traversable"),
        TypeRef::ArrayShape(..) => true,
        _ => contract_slot_mismatch(index, &TypeRef::Class(candidate.into()), expected, 0),
    }
}

fn unique_nominal(index: &WorkspaceIndex, name: &str) -> bool {
    // Both endpoints must resolve. A missing class, a duplicate declaration
    // or a class alias alone supplies no evidence of a proper specialization.
    let name = index.canonical_class(name);
    match index.class_decls(name).as_slice() {
        [location] => index.decl(location).is_some_and(|decl| {
            matches!(
                decl.kind,
                DeclKind::Class | DeclKind::Interface | DeclKind::Enum
            )
        }),
        [] => index
            .builtins
            .class(name)
            .is_some_and(|class| class.kind != "trait"),
        _ => false,
    }
}

fn strict_nominal_subtype(index: &WorkspaceIndex, narrower: &str, broader: &str) -> bool {
    unique_nominal(index, narrower)
        && unique_nominal(index, broader)
        && class_is_a(index, narrower, broader)
        && !class_is_a(index, broader, narrower)
}

fn nominal_domains_disjoint(index: &WorkspaceIndex, first: &str, second: &str) -> bool {
    let concrete = |name: &str| {
        let locations = index.class_decls(name);
        if let [location] = locations.as_slice() {
            return index
                .decl(location)
                .is_some_and(|decl| matches!(decl.kind, DeclKind::Class | DeclKind::Enum));
        }
        locations.is_empty()
            && index
                .builtins
                .class(name)
                .is_some_and(|class| matches!(class.kind, "class" | "enum"))
    };
    concrete(first)
        && concrete(second)
        && !class_is_a(index, first, second)
        && !class_is_a(index, second, first)
}

pub(crate) fn class_is_a(index: &WorkspaceIndex, actual: &str, expected: &str) -> bool {
    let actual = index.canonical_class(actual);
    let expected = index.canonical_class(expected);
    actual.eq_ignore_ascii_case(expected)
        || index
            .ancestors(&actual.to_lowercase())
            .iter()
            .any(|parent| parent.eq_ignore_ascii_case(expected))
}

fn within_bound(index: &WorkspaceIndex, actual: &TypeRef, expected: &TypeRef) -> bool {
    match (actual, expected) {
        (_, TypeRef::Scalar("mixed")) => true,
        (TypeRef::Union(parts), expected) => {
            parts.iter().all(|part| within_bound(index, part, expected))
        }
        (actual, TypeRef::Union(parts)) => {
            parts.iter().any(|part| within_bound(index, actual, part))
        }
        (actual, TypeRef::Intersection(parts)) => {
            parts.iter().all(|part| within_bound(index, actual, part))
        }
        (TypeRef::Intersection(parts), expected) => {
            parts.iter().any(|part| within_bound(index, part, expected))
        }
        (TypeRef::Generic(base, _), TypeRef::Scalar(_) | TypeRef::Class(_)) => {
            within_bound(index, base, expected)
        }
        (TypeRef::Class(actual), TypeRef::Class(expected)) => class_is_a(index, actual, expected),
        (TypeRef::Class(_), TypeRef::Scalar("object")) => true,
        (actual, TypeRef::Scalar("callable")) if is_closure(actual) => true,
        (TypeRef::ClassString(_), TypeRef::Scalar("string")) => true,
        (literal, TypeRef::Scalar(scalar)) if literal.literal_scalar() == Some(*scalar) => true,
        (TypeRef::Scalar("true" | "false"), TypeRef::Scalar("bool")) => true,
        (TypeRef::ArrayShape(..), TypeRef::Scalar("array" | "iterable")) => true,
        (TypeRef::ArrayShape(fields, open), TypeRef::Generic(base, params))
            if matches!(**base, TypeRef::Scalar("array" | "iterable")) =>
        {
            let [key, value] = params.as_slice() else {
                return false;
            };
            (!open
                || (*value == TypeRef::Scalar("mixed")
                    && within_bound(index, &array_key_type(), key)))
                && fields.iter().all(|field| {
                    within_bound(index, &shape_key_type(&field.key), key)
                        && within_bound(index, &field.ty, value)
                })
        }
        (TypeRef::Scalar("array"), TypeRef::Scalar("iterable")) => true,
        (TypeRef::Unknown, _) | (_, TypeRef::Unknown) => false,
        _ => actual == expected,
    }
}

fn declared_function_return_without_templates(decl: &Decl, ctx: &NsContext) -> TypeRef {
    decl.return_type
        .as_deref()
        .map_or(TypeRef::Unknown, |text| {
            returned_value(parse_type_text(text, ctx, None, None))
        })
}

fn bind_supplied_arguments(
    index: &WorkspaceIndex,
    decl: &Decl,
    doc: &docblock::DocBlock,
    ctx: &NsContext,
    class: Option<&str>,
    args: &[(Option<String>, TypeRef)],
    bindings: &mut [(String, TypeRef)],
) -> bool {
    let dependent = doc
        .template_bounds
        .iter()
        .any(|(_, bound)| has_doc_projection(bound))
        || doc
            .params
            .iter()
            .any(|param| has_doc_projection(&param.type_text))
        || doc
            .return_annotations()
            .any(|(_, text)| has_doc_projection(text));
    for (position, (name, actual)) in args.iter().enumerate() {
        let name = name
            .as_deref()
            .or_else(|| decl.params.get(position).map(|param| param.name.as_str()));
        let Some(param) = doc
            .params
            .iter()
            .find(|param| Some(param.name.as_str()) == name)
        else {
            continue;
        };
        let actual = if dependent || has_doc_projection(&param.type_text) {
            resolve_literal_value(index, actual)
        } else {
            resolve_value(index, actual)
        };
        if is_closure(&actual)
            && callable_parts(&param.type_text)
                .and_then(|signature| signature.output)
                .is_some()
        {
            // Bind templates from the signature's output below, rather than
            // treating the Closure itself as the value in a union such as
            // T|(Closure(): T).
            continue;
        }
        let pattern = parse_type_text(&param.type_text, ctx, class, None);
        if !bind_argument(&pattern, &actual, ctx, bindings) {
            return false;
        }
    }
    true
}

fn bind_default_arguments(
    index: &WorkspaceIndex,
    decl: &Decl,
    doc: &docblock::DocBlock,
    ctx: &NsContext,
    class: Option<&str>,
    args: &CallArguments,
    inferred: &mut Vec<(String, TypeRef)>,
) {
    if args.has_unpack {
        return;
    }
    for (position, param) in decl.params.iter().enumerate() {
        let Some(default) = param.default.as_deref() else {
            continue;
        };
        if args.values.iter().enumerate().any(|(index, (name, _))| {
            name.as_deref()
                .map_or(index == position, |name| name == param.name)
        }) {
            continue;
        }
        let Some(annotation) = doc.params.iter().find(|doc| doc.name == param.name) else {
            continue;
        };
        let ty = default_argument(index, decl, ctx, default);
        if ty == TypeRef::Unknown {
            continue;
        }
        let pattern = parse_type_text(&annotation.type_text, ctx, class, None);
        let mut projected = inferred.clone();
        if bind_pattern(&pattern, &ty, ctx, &mut projected) {
            *inferred = projected;
        }
    }
}

/// Resolve projected parameter contracts using the same argument and
/// receiver bindings as return inference. Keep an out-of-bound key in the
/// bindings long enough to report the written argument.
pub(crate) fn dependent_argument_types(
    index: &WorkspaceIndex,
    decl: &Decl,
    doc: &docblock::DocBlock,
    ctx: &NsContext,
    receiver: Option<&TypeRef>,
    args: &CallArguments,
) -> Vec<(usize, TypeRef, TypeRef)> {
    let class = receiver.and_then(class_of);
    let class = class.as_deref();
    let mut inferred: Vec<_> = doc
        .templates
        .iter()
        .map(|name| (name.clone(), TypeRef::Unknown))
        .collect();
    if !bind_supplied_arguments(index, decl, doc, ctx, class, &args.values, &mut inferred) {
        return Vec::new();
    }
    bind_default_arguments(index, decl, doc, ctx, class, args, &mut inferred);
    let mut bindings = match (receiver, decl.container.as_deref()) {
        (Some(receiver), Some(owner)) => template_bindings(index, receiver, owner),
        _ => Vec::new(),
    };
    bindings.retain(|(name, _)| !doc.templates.contains(name));
    bindings.extend(inferred);
    args.values
        .iter()
        .enumerate()
        .filter_map(|(position, (name, value))| {
            let name = name
                .as_deref()
                .or_else(|| Some(decl.params.get(position)?.name.as_str()))?;
            let annotation = doc.params.iter().find(|param| param.name == name)?;
            let written = annotation.type_text.as_str();
            let contract = if has_doc_projection(written) {
                written
            } else {
                doc.template_bounds.iter().find_map(|(name, bound)| {
                    (name == written && has_doc_projection(bound)).then_some(bound.as_str())
                })?
            };
            let expected = substitute_parsed(
                parse_type_text(contract, ctx, class, None),
                ctx,
                &bindings,
                Some(index),
            );
            let actual = resolve_literal_value(index, value);
            (expected != TypeRef::Unknown && actual != TypeRef::Unknown)
                .then_some((position, expected, actual))
        })
        .collect()
}

fn bind_argument(
    pattern: &TypeRef,
    actual: &TypeRef,
    ctx: &NsContext,
    bindings: &mut [(String, TypeRef)],
) -> bool {
    match (pattern, actual) {
        (_, TypeRef::Unknown) => true,
        (TypeRef::Class(class), actual) => {
            let Some((_, bound)) = bindings
                .iter_mut()
                .find(|(name, _)| class_from_type_text(name, ctx).as_ref() == Some(class))
            else {
                return true;
            };
            if *bound == TypeRef::Unknown {
                *bound = actual.clone();
            }
            *bound == *actual
        }
        (TypeRef::Generic(base, parts), TypeRef::ClassString(class))
            if class_from_type_text("class-string", ctx)
                .as_ref()
                .is_some_and(|name| **base == TypeRef::Class(name.clone())) =>
        {
            match parts.as_slice() {
                [part] => bind_argument(part, &TypeRef::Class(class.clone()), ctx, bindings),
                _ => true,
            }
        }
        (TypeRef::Generic(base, parts), TypeRef::Generic(actual_base, actual_parts))
            if base == actual_base && parts.len() == actual_parts.len() =>
        {
            parts
                .iter()
                .zip(actual_parts)
                .all(|(pattern, actual)| bind_argument(pattern, actual, ctx, bindings))
        }
        (TypeRef::Generic(..), TypeRef::ArrayShape(..) | TypeRef::Generic(..))
        | (TypeRef::Union(_), _) => {
            let mut projected = bindings.to_vec();
            if bind_pattern(pattern, actual, ctx, &mut projected) {
                bindings.clone_from_slice(&projected);
            }
            true
        }
        (TypeRef::ArrayShape(fields, _), TypeRef::ArrayShape(actual, _)) => {
            fields.iter().all(|field| {
                actual
                    .iter()
                    .find(|actual| actual.key == field.key)
                    .is_none_or(|actual| bind_argument(&field.ty, &actual.ty, ctx, bindings))
            })
        }
        _ => true,
    }
}

/// Matches a documented type against the actual value before committing template bindings.
fn bind_pattern(
    pattern: &TypeRef,
    actual: &TypeRef,
    ctx: &NsContext,
    bindings: &mut [(String, TypeRef)],
) -> bool {
    match (pattern, actual) {
        (_, TypeRef::Unknown) => true,
        (TypeRef::Class(name), actual)
            if bindings.iter().any(|(template, _)| {
                class_from_type_text(template, ctx).as_ref() == Some(name)
            }) =>
        {
            bind_argument(pattern, actual, ctx, bindings)
        }
        (_, TypeRef::Union(parts)) => {
            let mut merged: Option<Vec<(String, TypeRef)>> = None;
            for part in parts {
                let mut branch = bindings.to_vec();
                if !bind_pattern(pattern, part, ctx, &mut branch) {
                    return false;
                }
                if let Some(merged) = &mut merged {
                    for ((_, previous), (_, current)) in merged.iter_mut().zip(branch) {
                        *previous = super::symbols::union(previous.clone(), current);
                    }
                } else {
                    merged = Some(branch);
                }
            }
            if let Some(merged) = merged {
                bindings.clone_from_slice(&merged);
            }
            true
        }
        (TypeRef::Union(parts), actual) => {
            let mut matched = None;
            for part in parts {
                let mut branch = bindings.to_vec();
                if bind_pattern(part, actual, ctx, &mut branch) {
                    if matched.as_ref().is_some_and(|previous| previous != &branch) {
                        return false;
                    }
                    matched = Some(branch);
                }
            }
            if let Some(matched) = matched {
                bindings.clone_from_slice(&matched);
                true
            } else {
                false
            }
        }
        (TypeRef::Generic(base, args), TypeRef::ArrayShape(fields, _))
            if matches!(**base, TypeRef::Scalar("array" | "iterable")) =>
        {
            if fields.is_empty() {
                return true;
            }
            let keys = fields
                .iter()
                .map(|field| {
                    shape_key_type(&field.key)
                        .literal_scalar()
                        .map_or(TypeRef::Unknown, TypeRef::Scalar)
                })
                .reduce(super::symbols::union)
                .unwrap_or_default();
            let values = fields
                .iter()
                .map(|field| field.ty.clone())
                .reduce(super::symbols::union)
                .unwrap_or_default();
            match args.as_slice() {
                [key, value] => {
                    bind_pattern(key, &keys, ctx, bindings)
                        && bind_pattern(value, &values, ctx, bindings)
                }
                [value] => bind_pattern(value, &values, ctx, bindings),
                _ => false,
            }
        }
        (TypeRef::Generic(base, args), TypeRef::Generic(actual_base, actual_args))
            if (base == actual_base
                || matches!(
                    (base.as_ref(), actual_base.as_ref()),
                    (TypeRef::Scalar("iterable"), TypeRef::Scalar("array"))
                ))
                && args.len() == actual_args.len() =>
        {
            args.iter()
                .zip(actual_args)
                .all(|(arg, actual_arg)| bind_pattern(arg, actual_arg, ctx, bindings))
        }
        (TypeRef::Class(expected), TypeRef::Class(actual)) => expected.eq_ignore_ascii_case(actual),
        (TypeRef::Scalar(expected), actual) if actual.literal_scalar() == Some(*expected) => true,
        _ => pattern == actual,
    }
}

pub fn array_element(base: TypeRef, key: Option<String>) -> TypeRef {
    array_offset(base, key.map_or(ArrayKey::Unknown, ArrayKey::Literal))
}

pub(super) fn array_offset(base: TypeRef, key: ArrayKey<TypeRef>) -> TypeRef {
    match base {
        TypeRef::ArrayShape(fields, _) if !key.has_value() => shape_offset(&fields, &key),
        TypeRef::ArrayShape(..)
        | TypeRef::Constant(..)
        | TypeRef::FunctionReturn(..)
        | TypeRef::MethodReturn(..)
        | TypeRef::CallableReturn(..)
        | TypeRef::NullsafeChain(..)
        | TypeRef::Narrowed(..)
        | TypeRef::PropertyRead(..)
        | TypeRef::ArrayElement(..)
        | TypeRef::CallbackParameter(..)
        | TypeRef::LocalDocAlias(..)
        | TypeRef::CallOutput(..)
        | TypeRef::AssertedMember(..)
        | TypeRef::DynamicClass(..)
        | TypeRef::Iteration(..) => TypeRef::ArrayElement(Box::new(base), key),
        TypeRef::Generic(base, mut args)
            if *base == TypeRef::Scalar("array") && (1..=2).contains(&args.len()) =>
        {
            args.pop().unwrap_or_default()
        }
        TypeRef::Union(parts) => {
            let parts: Vec<_> = parts
                .into_iter()
                .map(|part| array_offset(part, key.clone()))
                .collect();
            if parts.contains(&TypeRef::Unknown) {
                TypeRef::Unknown
            } else {
                TypeRef::Union(parts)
            }
        }
        _ => TypeRef::Unknown,
    }
}

fn shape_offset(fields: &[ArrayShapeField], key: &ArrayKey<TypeRef>) -> TypeRef {
    match key {
        ArrayKey::Literal(key) => fields
            .iter()
            .find(|field| field.key == *key)
            .map(|field| field.ty.clone())
            .unwrap_or_default(),
        ArrayKey::Choices(keys) => keys
            .iter()
            .map(|key| shape_offset(fields, key))
            .reduce(super::symbols::union)
            .unwrap_or_default(),
        _ => TypeRef::Unknown,
    }
}

fn array_key_from_type(ty: TypeRef) -> ArrayKey<TypeRef> {
    match ty {
        TypeRef::IntegerArgument(value) => ArrayKey::Literal(value.to_string()),
        TypeRef::StringLiteral(value) => ArrayKey::Literal(value.as_ref().to_owned()),
        TypeRef::ClassString(value) => ArrayKey::Literal(value),
        TypeRef::Scalar("true") => ArrayKey::Literal("1".into()),
        TypeRef::Scalar("false") => ArrayKey::Literal("0".into()),
        TypeRef::Scalar("null") => ArrayKey::Literal(String::new()),
        TypeRef::Scalar("bool") => {
            ArrayKey::Choices([ArrayKey::Literal("0".into()), ArrayKey::Literal("1".into())].into())
        }
        TypeRef::Union(parts) => {
            ArrayKey::Choices(parts.into_iter().map(array_key_from_type).collect())
        }
        _ => ArrayKey::Unknown,
    }
}

fn resolve_array_key(index: &WorkspaceIndex, ty: &TypeRef) -> ArrayKey<TypeRef> {
    array_key_from_type(resolve_literal_value(index, ty))
}

fn resolve_literal_value(index: &WorkspaceIndex, ty: &TypeRef) -> TypeRef {
    match ty {
        TypeRef::Constant(reference) => {
            super::constant_values::resolve(index, reference).unwrap_or_default()
        }
        ty if ty.literal_scalar().is_some() => ty.clone(),
        TypeRef::ArrayShape(fields, open) => TypeRef::ArrayShape(
            fields
                .iter()
                .map(|field| field.with_type(resolve_literal_value(index, &field.ty)))
                .collect(),
            *open,
        ),
        TypeRef::Union(parts) => parts
            .iter()
            .map(|part| resolve_literal_value(index, part))
            .filter(|ty| *ty != TypeRef::Scalar("never"))
            .reduce(super::symbols::union)
            .unwrap_or(TypeRef::Scalar("never")),
        TypeRef::Narrowed(narrowing) if narrowing.guard == TypeGuard::Null => refine_asserted_type(
            index,
            resolve_literal_value(index, &narrowing.original),
            &TypeRef::Scalar("null"),
            narrowing.positive,
        ),
        ty => resolve_value(index, ty),
    }
}

fn resolve_array_offset(index: &WorkspaceIndex, base: TypeRef, key: &ArrayKey<TypeRef>) -> TypeRef {
    if matches!(base, TypeRef::Generic(..)) {
        return array_offset(base, ArrayKey::Unknown);
    }
    array_offset(base, key.map_values(&mut |ty| resolve_array_key(index, ty)))
}

fn array_key_type() -> TypeRef {
    TypeRef::Union(vec![TypeRef::Scalar("int"), TypeRef::Scalar("string")])
}

pub(super) fn variadic_array(element: TypeRef) -> TypeRef {
    TypeRef::Generic(
        Box::new(TypeRef::Scalar("array")),
        vec![array_key_type(), element],
    )
}

fn shape_key_type(field: &str) -> TypeRef {
    match field.parse::<i64>() {
        Ok(value) if value.to_string() == field => TypeRef::IntegerArgument(value),
        _ => TypeRef::StringLiteral(Arc::from(field)),
    }
}

fn keys_of(source: &TypeRef) -> TypeRef {
    match source {
        TypeRef::ArrayShape(fields, false) => fields
            .iter()
            .map(|field| shape_key_type(&field.key))
            .reduce(super::symbols::union)
            .unwrap_or(TypeRef::Scalar("never")),
        TypeRef::ArrayShape(_, true) | TypeRef::Scalar("array") => array_key_type(),
        TypeRef::Generic(base, params) if **base == TypeRef::Scalar("array") => {
            match params.as_slice() {
                [key, _] => key.clone(),
                [_] => array_key_type(),
                _ => TypeRef::Unknown,
            }
        }
        TypeRef::Union(parts) => parts
            .iter()
            .map(keys_of)
            .filter(|ty| *ty != TypeRef::Scalar("never"))
            .reduce(super::symbols::union)
            .unwrap_or(TypeRef::Scalar("never")),
        _ => TypeRef::Unknown,
    }
}

fn values_of(source: TypeRef, index: Option<&WorkspaceIndex>) -> TypeRef {
    match source {
        TypeRef::ArrayShape(fields, false) => fields
            .into_iter()
            .map(|field| field.ty)
            .filter(|ty| *ty != TypeRef::Scalar("never"))
            .reduce(super::symbols::union)
            .unwrap_or(TypeRef::Scalar("never")),
        TypeRef::Generic(base, args) if matches!(*base, TypeRef::Scalar("array" | "iterable")) => {
            match args.as_slice() {
                [value] | [_, value] => value.clone(),
                _ => TypeRef::Unknown,
            }
        }
        TypeRef::Union(parts) => parts
            .into_iter()
            .map(|part| values_of(part, index))
            .filter(|ty| *ty != TypeRef::Scalar("never"))
            .reduce(super::symbols::union)
            .unwrap_or(TypeRef::Scalar("never")),
        TypeRef::Class(ref class) => index.map_or_else(
            || TypeRef::ValueOf(Box::new(source.clone())),
            |index| {
                backed_enum_values(index, class)
                    .unwrap_or_else(|| resolve_iteration(index, source.clone(), false, 16))
            },
        ),
        TypeRef::Generic(..) | TypeRef::ValueOf(..) if index.is_none() => {
            TypeRef::ValueOf(Box::new(source))
        }
        TypeRef::Generic(..) => {
            resolve_iteration(index.expect("live projection"), source, false, 16)
        }
        TypeRef::Constant(reference) => {
            let Some(index) = index else {
                return TypeRef::ValueOf(Box::new(TypeRef::Constant(reference)));
            };
            let value = super::constant_values::resolve(index, &reference).unwrap_or_default();
            values_of(value, Some(index))
        }
        _ => TypeRef::Unknown,
    }
}

fn backed_enum_values(index: &WorkspaceIndex, class: &str) -> Option<TypeRef> {
    let mut entries = index.class_entries(class);
    let (Some((file, ordinal)), None) = (entries.next(), entries.next()) else {
        return None;
    };
    let decl = &file.decls[ordinal];
    if decl.kind != DeclKind::Enum {
        return None;
    }
    let backing = decl.type_text.as_deref().and_then(scalar_name);
    let Some(backing @ ("int" | "string")) = backing else {
        return Some(TypeRef::Unknown);
    };
    let mut values = TypeRef::Scalar("never");
    for (ordinal, _) in file.decls.iter().enumerate().filter(|(_, case)| {
        case.kind == DeclKind::EnumCase
            && case
                .container
                .as_deref()
                .is_some_and(|owner| owner.eq_ignore_ascii_case(&decl.fqn))
    }) {
        let Ok(position) = file
            .literal_constants
            .binary_search_by_key(&ordinal, |(decl, _)| *decl)
        else {
            return Some(TypeRef::Scalar(backing));
        };
        let value = file.literal_constants[position].1.clone().into_type();
        if value.literal_scalar() != Some(backing) {
            return Some(TypeRef::Scalar(backing));
        }
        values = if values == TypeRef::Scalar("never") {
            value
        } else {
            super::symbols::union(values, value)
        };
    }
    Some(values)
}

fn doc_offset(source: TypeRef, key: TypeRef) -> TypeRef {
    if !doc_key_within(&key, &array_key_type()) {
        return TypeRef::Unknown;
    }
    if let TypeRef::Union(parts) = source {
        return parts
            .into_iter()
            .map(|source| doc_offset(source, key.clone()))
            .reduce(super::symbols::union)
            .unwrap_or_default();
    }
    if matches!(source, TypeRef::Generic(..)) && !doc_key_within(&key, &keys_of(&source)) {
        return TypeRef::Unknown;
    }
    array_offset(source, array_key_from_type(key))
}

fn doc_key_within(key: &TypeRef, domain: &TypeRef) -> bool {
    match (key, domain) {
        (TypeRef::Union(keys), domain) => keys.iter().all(|key| doc_key_within(key, domain)),
        (key, TypeRef::Union(types)) => types.iter().any(|domain| doc_key_within(key, domain)),
        (key, TypeRef::Scalar(domain)) if key.literal_scalar() == Some(*domain) => true,
        (TypeRef::ClassString(_), TypeRef::Scalar("string")) => true,
        _ => key == domain,
    }
}

pub(crate) fn has_doc_projection(text: &str) -> bool {
    text.contains("key-of<")
        || text.contains("value-of<")
        || text
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0] == b'[' && pair[1] != b']')
}

/// Type assigned to a foreach key or value. Retain unresolved calls until
/// the declaration supplying their return type enters the workspace index.
pub fn iteration_type(base: TypeRef, key: bool) -> TypeRef {
    match base {
        TypeRef::Generic(base, args) if matches!(*base, TypeRef::Scalar("array" | "iterable")) => {
            match args.as_slice() {
                [index, value] => if key { index } else { value }.clone(),
                [value] if !key => value.clone(),
                _ => TypeRef::Unknown,
            }
        }
        TypeRef::ArrayShape(fields, _) => fields
            .into_iter()
            .map(|field| {
                if !key {
                    return field.ty;
                }
                shape_key_type(&field.key)
                    .literal_scalar()
                    .map_or(TypeRef::Unknown, TypeRef::Scalar)
            })
            .reduce(super::symbols::union)
            .unwrap_or_default(),
        TypeRef::Union(parts) => parts
            .into_iter()
            .map(|part| iteration_type(part, key))
            .reduce(super::symbols::union)
            .unwrap_or_default(),
        TypeRef::Class(_)
        | TypeRef::Generic(..)
        | TypeRef::FunctionReturn(..)
        | TypeRef::MethodReturn(..)
        | TypeRef::CallableReturn(..)
        | TypeRef::NullsafeChain(..)
        | TypeRef::Narrowed(..)
        | TypeRef::PropertyRead(..)
        | TypeRef::ArrayElement(..)
        | TypeRef::CallbackParameter(..)
        | TypeRef::LocalDocAlias(..)
        | TypeRef::CallOutput(..)
        | TypeRef::AssertedMember(..)
        | TypeRef::DynamicClass(..)
        | TypeRef::Iteration(..) => TypeRef::Iteration(Box::new(base), key),
        _ => TypeRef::Unknown,
    }
}

/// Slot names for standard iterator contracts, whose bundled PHP stubs are
/// native signatures and have no PHPDoc template declarations.
fn iterator_templates(ty: &TypeRef, class: &str) -> Vec<(String, TypeRef)> {
    let width = match class.to_ascii_lowercase().as_str() {
        "generator" => 4,
        "traversable"
        | "iterator"
        | "iteratoraggregate"
        | "arrayiterator"
        | "arrayobject"
        | "recursivearrayiterator" => 2,
        _ => return Vec::new(),
    };
    let TypeRef::Generic(_, args) = ty else {
        return Vec::new();
    };
    let slots = ["TKey", "TValue", "TSend", "TReturn"];
    match args.as_slice() {
        [value] => vec![(slots[1].to_owned(), value.clone())],
        args if (2..=width).contains(&args.len()) => slots
            .into_iter()
            .zip(args)
            .map(|(slot, arg)| (slot.to_owned(), arg.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

fn resolve_iteration(
    index: &WorkspaceIndex,
    base: TypeRef,
    key: bool,
    remaining: usize,
) -> TypeRef {
    if remaining == 0 {
        return TypeRef::Unknown;
    }
    if let TypeRef::Union(parts) = base {
        return parts
            .into_iter()
            .map(|part| resolve_iteration(index, part, key, remaining - 1))
            .reduce(super::symbols::union)
            .unwrap_or_default();
    }
    let Some(class) = class_of(&base) else {
        return iteration_type(base, key);
    };
    let hierarchy = index.ancestors(&class.to_ascii_lowercase());
    let has = |target: &str| {
        class.eq_ignore_ascii_case(target)
            || hierarchy
                .iter()
                .any(|name| name.eq_ignore_ascii_case(target))
    };
    if !has("Traversable") {
        return TypeRef::Unknown;
    }
    let slot = if key { "TKey" } else { "TValue" };
    let explicit = iterator_templates(&base, &class)
        .into_iter()
        .chain(
            ["iterator", "iteratoraggregate", "traversable"]
                .into_iter()
                .filter(|owner| has(owner) && !class.eq_ignore_ascii_case(owner))
                .flat_map(|owner| template_bindings(index, &base, owner)),
        )
        .filter_map(|(name, ty)| (name == slot && ty != TypeRef::Unknown).then_some(ty))
        .reduce(|first, other| {
            if first == other {
                first
            } else {
                TypeRef::Unknown
            }
        });
    if let Some(ty) = explicit {
        return ty;
    }

    let args = CallArguments::default();
    if has("IteratorAggregate") {
        let iterator = method_return(index, &base, "getIterator", &args);
        if iterator != base
            && iterator
                .alternatives()
                .iter()
                .all(|part| class_of(part).is_some())
        {
            return resolve_iteration(index, iterator, key, remaining - 1);
        }
    } else if has("Iterator") {
        let method = if key { "key" } else { "current" };
        return method_return(index, &base, method, &args);
    }
    TypeRef::Unknown
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) enum TypeGuard {
    Instanceof(String),
    Null,
    Builtin(#[serde(with = "shared_arc")] Arc<BuiltinGuard>),
    IssetAccess(#[serde(with = "shared_arc")] Arc<IssetAccess>),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum AccessStep {
    Offset(String),
    VariableOffset(String),
    Property(String),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct IssetAccess {
    pub(super) receiver: TypeRef,
    pub(super) scope: Option<String>,
    pub(super) step: AccessStep,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct BuiltinGuard {
    pub shadow: Option<String>,
    pub predicate: BuiltinPredicate,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) enum BuiltinPredicate {
    Scalar(#[serde(deserialize_with = "deserialize_scalar")] ScalarName),
    ScalarValue,
    Numeric,
    Callable,
    Iterable,
    Countable,
    Class {
        target: String,
        allow_string: Option<bool>,
        subclass_only: bool,
        exact_target: bool,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TypeNarrowing {
    original: TypeRef,
    guard: TypeGuard,
    positive: bool,
}

pub(crate) fn narrow(original: TypeRef, guard: TypeGuard, positive: bool) -> TypeRef {
    if let TypeRef::Narrowed(previous) = &original
        && previous.guard == guard
        && previous.positive == positive
    {
        return original;
    }
    TypeRef::Narrowed(Arc::new(TypeNarrowing {
        original,
        guard,
        positive,
    }))
}

pub(crate) fn join_expression_types(left: TypeRef, right: TypeRef) -> TypeRef {
    if left == TypeRef::Scalar("never") {
        right
    } else if right == TypeRef::Scalar("never") {
        left
    } else {
        join_flow_types(left, right)
    }
}

pub(crate) fn join_flow_types(left: TypeRef, right: TypeRef) -> TypeRef {
    if left == right {
        return left;
    }
    if let (TypeRef::Narrowed(first), TypeRef::Narrowed(second)) = (&left, &right)
        && first.guard == second.guard
        && first.positive != second.positive
        && first.original == second.original
    {
        return first.original.clone();
    }
    if let (TypeRef::CallOutput(first, a, Some(yes)), TypeRef::CallOutput(second, b, Some(no))) =
        (&left, &right)
        && yes != no
        && a == b
        && Arc::ptr_eq(first, second)
    {
        return TypeRef::CallOutput(Arc::clone(first), *a, None);
    }
    super::symbols::union(left, right)
}

fn resolve_narrowing(index: &WorkspaceIndex, narrowing: &TypeNarrowing) -> TypeRef {
    match &narrowing.guard {
        TypeGuard::Null => refine_asserted_type(
            index,
            resolve_value(index, &narrowing.original),
            &TypeRef::Scalar("null"),
            narrowing.positive,
        ),
        TypeGuard::Instanceof(class) => {
            let original = resolve_value(index, &narrowing.original);
            narrow_instanceof(index, &original, class, narrowing.positive)
        }
        TypeGuard::Builtin(guard) => {
            let original = resolve_value(index, &narrowing.original);
            if guard.shadow.as_ref().is_some_and(|candidate| {
                index.has_named_declaration(super::RefKind::Function, candidate)
            }) {
                return original;
            }
            narrow_builtin(index, &original, &guard.predicate, narrowing.positive)
        }
        TypeGuard::IssetAccess(access) => resolve_isset_access(index, access)
            .unwrap_or_else(|| resolve_value(index, &narrowing.original)),
    }
}

fn resolve_isset_access(index: &WorkspaceIndex, access: &IssetAccess) -> Option<TypeRef> {
    let receiver = if let TypeRef::Narrowed(prior) = &access.receiver
        && let TypeGuard::IssetAccess(parent) = &prior.guard
    {
        // An unstable prefix also invalidates any deeper proof.
        resolve_isset_access(index, parent)?
    } else {
        resolve_value(index, &access.receiver)
    };
    let mut result = None;
    for part in receiver.alternatives() {
        if *part == TypeRef::Scalar("never") {
            continue;
        }
        let read = match (&access.step, part) {
            (AccessStep::Offset(key), TypeRef::ArrayShape(fields, _)) => {
                let Some(field) = fields.iter().find(|field| field.key == *key) else {
                    continue;
                };
                field.ty.clone()
            }
            (AccessStep::VariableOffset(_), TypeRef::ArrayShape(fields, _)) => fields
                .iter()
                .map(|field| field.ty.clone())
                .reduce(super::symbols::union)
                .unwrap_or(TypeRef::Scalar("never")),
            (AccessStep::Offset(_) | AccessStep::VariableOffset(_), TypeRef::Generic(base, _))
                if **base == TypeRef::Scalar("array") =>
            {
                array_element(part.clone(), None)
            }
            (AccessStep::Offset(key), TypeRef::Scalar("string")) if key.parse::<i64>().is_ok() => {
                TypeRef::Scalar("string")
            }
            (AccessStep::Property(name), _)
                if has_accessible_property(index, part, access.scope.as_deref(), name) =>
            {
                property_type(index, part, name, PropertyAccess::Instance)
            }
            // ArrayAccess and inaccessible or magic properties can report
            // presence independently of the value returned on a later read.
            _ => return None,
        };
        let read = refine_asserted_type(
            index,
            resolve_value(index, &read),
            &TypeRef::Scalar("null"),
            false,
        );
        if read != TypeRef::Scalar("never") {
            result = Some(match result {
                Some(prior) => super::symbols::union(prior, read),
                None => read,
            });
        }
    }
    Some(result.unwrap_or(TypeRef::Scalar("never")))
}

fn has_accessible_property(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    scope: Option<&str>,
    name: &str,
) -> bool {
    let Some(class) = class_of(receiver) else {
        return false;
    };
    for owner in index.declared_member_hierarchy(&class) {
        let locations = index.member_decls(&owner, super::MemberKind::Property, name);
        let [location] = locations.as_slice() else {
            if locations.is_empty() {
                continue;
            }
            return false;
        };
        let Some(file) = index.file_for(location) else {
            return false;
        };
        let decl = &file.decls[location.index];
        if file
            .hooked_properties
            .binary_search(&location.index)
            .is_ok()
            || !PropertyAccess::Instance.matches(decl)
        {
            return false;
        }
        let mut modifiers = decl
            .detail
            .split_whitespace()
            .take_while(|word| !word.starts_with('$'));
        return match modifiers.find(|word| matches!(*word, "private" | "protected")) {
            Some("private") => scope.is_some_and(|scope| scope.eq_ignore_ascii_case(&owner)),
            Some("protected") => scope.is_some_and(|scope| {
                class_is_a(index, scope, &owner) || class_is_a(index, &owner, scope)
            }),
            _ => true,
        };
    }
    false
}

fn narrow_instanceof(
    index: &WorkspaceIndex,
    original: &TypeRef,
    class: &str,
    positive: bool,
) -> TypeRef {
    let expected = TypeRef::Class(class.to_owned());
    if !positive {
        return original
            .alternatives()
            .iter()
            .filter(|part| !within_bound(index, part, &expected))
            .cloned()
            .reduce(super::symbols::union)
            .unwrap_or(TypeRef::Scalar("never"));
    }

    let concrete = |name: &str| {
        let locations = index.class_decls(name);
        match locations.as_slice() {
            [location] => index
                .decl(location)
                .is_some_and(|decl| decl.kind == super::DeclKind::Class),
            [] => index
                .builtins
                .class(name)
                .is_some_and(|class| class.kind == "class"),
            _ => false,
        }
    };
    let expected_is_class = concrete(class);
    original
        .alternatives()
        .iter()
        .filter_map(|part| {
            if within_bound(index, part, &expected) {
                return Some(part.clone());
            }
            if let Some(actual) = class_of(part) {
                if expected_is_class && concrete(&actual) && !class_is_a(index, class, &actual) {
                    return None;
                }
                Some(expected.clone())
            } else if matches!(part, TypeRef::Unknown | TypeRef::Scalar("object" | "mixed")) {
                Some(expected.clone())
            } else {
                None
            }
        })
        .reduce(super::symbols::union)
        .unwrap_or(TypeRef::Scalar("never"))
}

fn narrow_builtin(
    index: &WorkspaceIndex,
    original: &TypeRef,
    predicate: &BuiltinPredicate,
    positive: bool,
) -> TypeRef {
    if let BuiltinPredicate::Class {
        target,
        allow_string,
        subclass_only,
        exact_target,
    } = predicate
    {
        return original
            .alternatives()
            .iter()
            .filter_map(|part| {
                let bound = class_string_value(part);
                let string = string_type(part);
                let broad = matches!(part, TypeRef::Unknown | TypeRef::Scalar("mixed"));
                if !positive {
                    let actual = if string {
                        bound
                            .as_ref()
                            .filter(|_| *allow_string == Some(true))
                            .and_then(class_of)
                    } else {
                        class_of(part)
                    };
                    let excludes = *exact_target
                        && actual.as_deref().is_some_and(|actual| {
                            (!*subclass_only || !actual.eq_ignore_ascii_case(target))
                                && class_is_a(index, actual, target)
                        });
                    return (!excludes).then(|| part.clone());
                }
                let object = (!string)
                    .then(|| {
                        if matches!(part, TypeRef::Scalar("callable" | "iterable")) {
                            TypeRef::Class(target.clone())
                        } else {
                            narrow_instanceof(index, part, target, true)
                        }
                    })
                    .filter(|ty| *ty != TypeRef::Scalar("never"));
                let class_string = (*allow_string != Some(false)
                    && (string || broad || *part == TypeRef::Scalar("callable")))
                .then(|| match bound {
                    Some(bound) => {
                        let narrowed = narrow_instanceof(index, &bound, target, true);
                        if narrowed == bound {
                            Some(part.clone())
                        } else {
                            class_of(&narrowed).map(TypeRef::ClassString)
                        }
                    }
                    None => Some(TypeRef::ClassString(target.clone())),
                })
                .flatten();
                object
                    .into_iter()
                    .chain(class_string)
                    .reduce(super::symbols::union)
            })
            .reduce(super::symbols::union)
            .unwrap_or(TypeRef::Scalar("never"));
    }
    let expected = match predicate {
        BuiltinPredicate::Scalar(name) => TypeRef::Scalar(name),
        BuiltinPredicate::ScalarValue => TypeRef::Union(
            ["bool", "int", "float", "string"]
                .map(TypeRef::Scalar)
                .into(),
        ),
        BuiltinPredicate::Numeric => {
            TypeRef::Union(["int", "float", "string"].map(TypeRef::Scalar).into())
        }
        BuiltinPredicate::Callable => TypeRef::Scalar("callable"),
        BuiltinPredicate::Iterable => TypeRef::Scalar("iterable"),
        BuiltinPredicate::Countable => TypeRef::Union(vec![
            TypeRef::Scalar("array"),
            TypeRef::Class("Countable".into()),
        ]),
        BuiltinPredicate::Class { .. } => unreachable!(),
    };
    original
        .alternatives()
        .iter()
        .filter_map(|part| {
            if *part == TypeRef::Scalar("never") {
                return None;
            }
            let (matches, certain) = builtin_match(index, part, predicate, &expected);
            if positive {
                matches
            } else {
                (!certain).then(|| part.clone())
            }
        })
        .reduce(super::symbols::union)
        .unwrap_or(TypeRef::Scalar("never"))
}

fn builtin_match(
    index: &WorkspaceIndex,
    part: &TypeRef,
    predicate: &BuiltinPredicate,
    expected: &TypeRef,
) -> (Option<TypeRef>, bool) {
    let broad = matches!(part, TypeRef::Unknown | TypeRef::Scalar("mixed"));
    let string = string_type(part);
    let class = (!string).then(|| class_of(part)).flatten();
    if broad {
        return (Some(expected.clone()), false);
    }
    let array = within_bound(index, part, &TypeRef::Scalar("array"));
    let matches = match predicate {
        BuiltinPredicate::Callable if class.is_some() => {
            return (
                Some(part.clone()),
                class.is_some_and(|class| class_is_a(index, &class, "Closure")),
            );
        }
        BuiltinPredicate::Callable if string || array => return (Some(part.clone()), false),
        BuiltinPredicate::Callable if matches!(part, TypeRef::Scalar("object" | "iterable")) => {
            return (Some(part.clone()), false);
        }
        BuiltinPredicate::Numeric if string => return (Some(part.clone()), false),
        BuiltinPredicate::Scalar("string") | BuiltinPredicate::ScalarValue if string => true,
        BuiltinPredicate::ScalarValue if *part == TypeRef::Scalar("callable") => {
            return (Some(TypeRef::Scalar("string")), false);
        }
        BuiltinPredicate::Scalar("object") if class.is_some() => true,
        BuiltinPredicate::Scalar("object") if *part == TypeRef::Scalar("iterable") => {
            return (Some(TypeRef::Class("Traversable".into())), false);
        }
        BuiltinPredicate::Scalar("array") if *part == TypeRef::Scalar("iterable") => {
            return (Some(expected.clone()), false);
        }
        BuiltinPredicate::Scalar("string" | "array" | "object")
            if *part == TypeRef::Scalar("callable") =>
        {
            return (Some(expected.clone()), false);
        }
        BuiltinPredicate::Countable if *part == TypeRef::Scalar("iterable") => {
            return (Some(part.clone()), false);
        }
        BuiltinPredicate::Iterable | BuiltinPredicate::Countable if !array => {
            let interface = if matches!(predicate, BuiltinPredicate::Iterable) {
                "Traversable"
            } else {
                "Countable"
            };
            if let Some(class) = class {
                let matches = class_is_a(index, &class, interface);
                return (Some(part.clone()), matches);
            }
            if *part == TypeRef::Scalar("object") {
                return (Some(TypeRef::Class(interface.into())), false);
            }
            within_bound(index, part, expected)
        }
        _ => within_bound(index, part, expected),
    };
    (matches.then(|| part.clone()), matches)
}

pub(super) fn string_type(ty: &TypeRef) -> bool {
    match ty {
        TypeRef::Scalar("string") | TypeRef::ClassString(_) | TypeRef::StringLiteral(_) => true,
        TypeRef::Class(name) => name == "class-string",
        TypeRef::Generic(base, _) => string_type(base),
        _ => false,
    }
}

fn class_string_value(ty: &TypeRef) -> Option<TypeRef> {
    match ty {
        TypeRef::ClassString(class) => Some(TypeRef::Class(class.clone())),
        TypeRef::Generic(base, args)
            if string_type(base)
                && let [bound] = args.as_slice()
                && class_of(bound).is_some() =>
        {
            Some(bound.clone())
        }
        _ => None,
    }
}

pub(crate) fn dynamic_class(ty: TypeRef) -> TypeRef {
    if let Some(class) = class_string_value(&ty) {
        return class;
    }
    match ty {
        TypeRef::Union(parts) => parts
            .into_iter()
            .map(dynamic_class)
            .reduce(super::symbols::union)
            .unwrap_or_default(),
        TypeRef::FunctionReturn(..)
        | TypeRef::MethodReturn(..)
        | TypeRef::CallableReturn(..)
        | TypeRef::NullsafeChain(..)
        | TypeRef::Narrowed(..)
        | TypeRef::PropertyRead(..)
        | TypeRef::ArrayElement(..)
        | TypeRef::CallbackParameter(..)
        | TypeRef::LocalDocAlias(..)
        | TypeRef::CallOutput(..)
        | TypeRef::AssertedMember(..)
        | TypeRef::Constant(..)
        | TypeRef::Iteration(..) => TypeRef::DynamicClass(Arc::new(ty)),
        TypeRef::DynamicClass(..) => ty,
        _ if !string_type(&ty) && class_of(&ty).is_some() => ty,
        _ => TypeRef::Unknown,
    }
}

pub fn resolve_value(index: &WorkspaceIndex, ty: &TypeRef) -> TypeRef {
    match ty {
        ty if let Some(scalar) = ty.literal_scalar() => TypeRef::Scalar(scalar),
        TypeRef::Constant(reference) => {
            let value = super::constant_values::resolve(index, reference).unwrap_or_default();
            value.literal_scalar().map_or(value, TypeRef::Scalar)
        }
        TypeRef::FunctionReturn(call) => function_return(index, &call.candidates, &call.args),
        TypeRef::NullsafeChain(chain) => resolve_chain(index, chain).finish(),
        TypeRef::Narrowed(narrowing) => resolve_narrowing(index, narrowing),
        TypeRef::ArrayElement(base, key) => {
            resolve_array_offset(index, resolve_value(index, base), key)
        }
        TypeRef::KeyOf(source) => keys_of(&resolve_value(index, source)),
        TypeRef::ValueOf(source) => resolve_doc_type(index, TypeRef::ValueOf(source.clone())),
        TypeRef::OffsetType(source, key) => doc_offset(
            resolve_value(index, source),
            resolve_literal_value(index, key),
        ),
        TypeRef::Iteration(base, key) => {
            resolve_iteration(index, resolve_value(index, base), *key, 16)
        }
        TypeRef::MethodReturn(call) => method_return(index, &call.receiver, &call.name, &call.args),
        TypeRef::CallableReturn(call) => callable_return(
            index,
            &call.target,
            &call.arguments,
            call.closure_arguments.as_deref(),
        ),
        TypeRef::CallbackParameter(parameter) => {
            resolve_callback_parameter(index, parameter).unwrap_or_default()
        }
        TypeRef::LocalDocAlias(annotated) => annotated.resolve(index),
        TypeRef::CallOutput(..) => resolve_call_output(index, ty),
        TypeRef::AssertedMember(member) => resolve_asserted_member(index, member),
        TypeRef::DynamicClass(input) => dynamic_class(resolve_value(index, input)),
        TypeRef::PropertyRead(property) => property_type(
            index,
            &resolve_value(index, &property.receiver),
            &property.name,
            property.access,
        ),
        TypeRef::ArrayShape(fields, open) => TypeRef::ArrayShape(
            fields
                .iter()
                .map(|field| field.with_type(resolve_value(index, &field.ty)))
                .collect(),
            *open,
        ),
        TypeRef::Union(parts) => parts
            .iter()
            .map(|part| resolve_value(index, part))
            .filter(|ty| *ty != TypeRef::Scalar("never"))
            .reduce(super::symbols::union)
            .unwrap_or(TypeRef::Scalar("never")),
        ty => ty.clone(),
    }
}

/// Reads the explicit generic parent mapping in the child's declaration context.
pub fn template_bindings(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    owner: &str,
) -> Vec<(String, TypeRef)> {
    if let TypeRef::Union(parts) = receiver {
        let mut bindings = parts
            .iter()
            .filter_map(|part| class_of(part).map(|_| template_bindings(index, part, owner)));
        let mut common = bindings.next().unwrap_or_default();
        for other in bindings {
            common.retain(|binding| other.contains(binding));
        }
        return common;
    }
    use super::HeritageKind;
    let mut pending = std::collections::VecDeque::from([(receiver.clone(), Vec::<String>::new())]);
    let mut seen = Vec::new();
    let mut result = None;
    while let Some((ty, mut path)) = pending.pop_front() {
        let Some(class) = class_of(&ty) else {
            continue;
        };
        let class = index.canonical_class(&class);
        let key = class.to_lowercase();
        if path.contains(&key)
            || seen
                .iter()
                .any(|(owner, previous)| owner == &key && previous == &ty)
        {
            continue;
        }
        seen.push((key.clone(), ty.clone()));
        // Bound the work on malformed hierarchies with many distinct paths.
        if seen.len() > 128 {
            return Vec::new();
        }
        path.push(key);
        let mut declarations = index.class_entries(class);
        let first = declarations.next();
        let (Some((file, decl_index)), None) = (first, declarations.next()) else {
            if first.is_none() && class.eq_ignore_ascii_case(owner) {
                let bindings = iterator_templates(&ty, class);
                if !bindings.is_empty() {
                    if result
                        .as_ref()
                        .is_some_and(|existing| existing != &bindings)
                    {
                        return Vec::new();
                    }
                    result = Some(bindings);
                }
            }
            continue;
        };
        let decl = &file.decls[decl_index];
        let Some(ctx) = file.contexts.get(decl.ctx as usize) else {
            continue;
        };
        let doc = decl.doc.as_deref().map(docblock::parse).unwrap_or_default();
        let bindings: Vec<_> = match ty {
            TypeRef::Generic(_, args) if args.len() == doc.templates.len() => {
                doc.templates.iter().cloned().zip(args).collect()
            }
            _ => doc
                .templates
                .iter()
                .map(|name| (name.clone(), TypeRef::Unknown))
                .collect(),
        };
        if class.eq_ignore_ascii_case(owner) {
            if !bindings.is_empty() {
                if result
                    .as_ref()
                    .is_some_and(|existing| existing != &bindings)
                {
                    return Vec::new();
                }
                result = Some(bindings);
            }
            continue;
        }
        for edge in file
            .heritage
            .iter()
            .filter(|edge| edge.child.eq_ignore_ascii_case(class))
        {
            let annotations = match edge.kind {
                HeritageKind::Extends => doc.extends.as_slice(),
                HeritageKind::Implements => doc.implements.as_slice(),
                HeritageKind::UsesTrait => edge.type_text.as_slice(),
            };
            let mut annotated = false;
            for text in annotations {
                let parent = substitute(text, ctx, Some(&decl.fqn), &bindings);
                // A bare parent repeats the native edge. Only a parameterized
                // annotation can supply a more precise mapping for that edge.
                if matches!(parent, TypeRef::Generic(..))
                    && class_of(&parent).is_some_and(|name| name.eq_ignore_ascii_case(&edge.parent))
                {
                    annotated = true;
                    pending.push_back((parent, path.clone()));
                }
            }
            if !annotated {
                pending.push_back((TypeRef::Class(edge.parent.clone()), path.clone()));
            }
        }
    }
    result.unwrap_or_default()
}

/// Member owners in lookup order, with the receiver projected at each mixin edge.
pub(crate) fn member_sources(index: &WorkspaceIndex, receiver: &TypeRef) -> Vec<(String, TypeRef)> {
    let mut pending = std::collections::VecDeque::from([receiver.clone()]);
    let mut seen = std::collections::HashSet::new();
    let mut sources = Vec::new();
    while let Some(mut receiver) = pending.pop_front() {
        let Some(class) = class_of(&receiver) else {
            continue;
        };
        let canonical = index.canonical_class(&class);
        if canonical != class {
            match &mut receiver {
                TypeRef::Class(name) => *name = canonical.to_owned(),
                TypeRef::Generic(base, _) => **base = TypeRef::Class(canonical.to_owned()),
                _ => {}
            }
        }
        let class = canonical.to_lowercase();
        if seen.contains(&class) {
            continue;
        }
        for owner in index.declared_member_hierarchy(&class) {
            if !seen.insert(owner.clone()) {
                continue;
            }
            for (file, decl_index) in index.class_entries(&owner) {
                let decl = &file.decls[decl_index];
                let Some(doc) = decl.doc.as_deref().filter(|doc| doc.contains("@mixin")) else {
                    continue;
                };
                let ctx = &file.contexts[decl.ctx as usize];
                let bindings = template_bindings(index, &receiver, &owner);
                for mixin in docblock::parse(doc).mixins {
                    pending.push_back(substitute(&mixin, ctx, Some(&decl.fqn), &bindings));
                }
            }
            sources.push((owner, receiver.clone()));
        }
    }
    sources
}

/// Resolve each concrete receiver before consulting its PHPDoc mixins.
pub(crate) fn method_from_sources<'a, 's>(
    index: &'a WorkspaceIndex,
    sources: &'s [(String, TypeRef)],
    name: &str,
) -> (super::methods::MethodLookup<'a>, Option<&'s TypeRef>) {
    use super::methods::{self, MethodLookup};
    let mut previous = None;
    for (class, receiver) in sources {
        if previous.replace(receiver) == Some(receiver) {
            continue;
        }
        let target = methods::lookup(index, class, name);
        if !matches!(target, MethodLookup::Missing) {
            return (target, Some(receiver));
        }
    }
    (MethodLookup::Missing, None)
}

pub(crate) fn substitute(
    text: &str,
    ctx: &NsContext,
    class: Option<&str>,
    bindings: &[(String, TypeRef)],
) -> TypeRef {
    substitute_parsed(parse_type_text(text, ctx, class, None), ctx, bindings, None)
}

fn substitute_parsed(
    ty: TypeRef,
    ctx: &NsContext,
    bindings: &[(String, TypeRef)],
    index: Option<&WorkspaceIndex>,
) -> TypeRef {
    let names: Vec<_> = bindings
        .iter()
        .filter_map(|(name, ty)| class_from_type_text(name, ctx).map(|name| (name, ty.clone())))
        .collect();
    substitute_type_names(ty, &names, index)
}

pub(crate) fn resolve_doc_type(index: &WorkspaceIndex, ty: TypeRef) -> TypeRef {
    substitute_type_names(ty, &[], Some(index))
}

fn substitute_type_names(
    ty: TypeRef,
    names: &[(String, TypeRef)],
    index: Option<&WorkspaceIndex>,
) -> TypeRef {
    match ty {
        TypeRef::Class(ref name) => names
            .iter()
            .find(|(key, _)| key == name)
            .map_or(ty.clone(), |(_, value)| value.clone()),
        TypeRef::ValueOf(source) => values_of(substitute_type_names(*source, names, index), index),
        TypeRef::KeyOf(source) => keys_of(&substitute_type_names(*source, names, index)),
        TypeRef::OffsetType(source, key) => doc_offset(
            substitute_type_names(*source, names, index),
            substitute_type_names(*key, names, index),
        ),
        TypeRef::ArrayShape(fields, open) => TypeRef::ArrayShape(
            fields
                .into_iter()
                .map(|mut field| {
                    field.ty = substitute_type_names(field.ty, names, index);
                    field
                })
                .collect(),
            open,
        ),
        TypeRef::Generic(base, args) => TypeRef::Generic(
            base,
            args.into_iter()
                .map(|arg| substitute_type_names(arg, names, index))
                .collect(),
        ),
        TypeRef::Union(parts) => TypeRef::Union(
            parts
                .into_iter()
                .map(|part| substitute_type_names(part, names, index))
                .collect(),
        ),
        TypeRef::Intersection(parts) => TypeRef::Intersection(
            parts
                .into_iter()
                .map(|part| substitute_type_names(part, names, index))
                .collect(),
        ),
        ty => ty,
    }
}

/// Class-scoped aliases stay in the indexed declaration's docblock. Imports
/// query the live index so an edit to the provider updates existing callers.
#[derive(Clone, Copy)]
pub(crate) struct ClassTypeAliases<'a> {
    index: &'a WorkspaceIndex,
    doc: &'a str,
    ctx: &'a NsContext,
    owner: &'a str,
}

impl<'a> ClassTypeAliases<'a> {
    pub(crate) fn new(index: &'a WorkspaceIndex, owner: &str) -> Option<Self> {
        let mut classes = index.class_entries(owner);
        let (file, ordinal) = classes.next()?;
        if classes.next().is_some() {
            return None;
        }
        let decl = &file.decls[ordinal];
        let doc = decl
            .doc
            .as_deref()
            .filter(|doc| docblock::has_type_aliases(doc))?;
        Some(Self {
            index,
            doc,
            ctx: file.contexts.get(decl.ctx as usize)?,
            owner: &decl.fqn,
        })
    }

    fn substitute(
        &self,
        text: &str,
        ctx: &NsContext,
        class: &str,
        bindings: &[(String, TypeRef)],
    ) -> Option<TypeRef> {
        let mut path = Vec::new();
        let mut remaining = 64;
        let ty = TypeText {
            ctx,
            class: Some(class),
            parent: None,
            resolve: |name: &str| {
                if let Some((_, ty)) = bindings.iter().find(|(key, _)| key == name) {
                    return Some(ty.clone());
                }
                self.resolve(name, &mut path, &mut remaining)
            },
        }
        .union(text);
        (remaining < 64).then(|| resolve_doc_type(self.index, ty))
    }

    fn resolve(
        &self,
        name: &str,
        path: &mut Vec<(String, String)>,
        remaining: &mut usize,
    ) -> Option<TypeRef> {
        let alias = docblock::type_alias(self.doc, name)?;
        let key = (self.owner.to_ascii_lowercase(), name.to_owned());
        if *remaining == 0 || path.contains(&key) || path.len() == 16 {
            return Some(TypeRef::Unknown);
        }
        *remaining -= 1;
        path.push(key);
        let ty = match alias {
            Some(docblock::TypeAlias::Local(text)) => {
                let parent = self.index.parents(self.owner).into_iter().next();
                let ty = TypeText {
                    ctx: self.ctx,
                    class: Some(self.owner),
                    parent: parent.as_deref(),
                    resolve: |name: &str| self.resolve(name, path, remaining),
                }
                .union(&text);
                resolve_doc_type(self.index, ty)
            }
            Some(docblock::TypeAlias::Imported { name, class }) => {
                class_from_type_text(class, self.ctx)
                    .and_then(|class| Self::new(self.index, &class))
                    .and_then(|source| source.resolve(name, path, remaining))
                    .unwrap_or_default()
            }
            None => TypeRef::Unknown,
        };
        path.pop();
        Some(ty)
    }

    fn callable_alias(self, name: &str) -> Option<CallableAnnotation<'a>> {
        let mut scope = self;
        let mut text: Cow<'_, str> = Cow::Borrowed(name);
        let mut seen = Vec::new();
        loop {
            let key = (scope.owner, text.to_string());
            if seen.len() == 16 || seen.contains(&key) {
                return None;
            }
            seen.push(key);
            match docblock::type_alias(scope.doc, &text)?? {
                docblock::TypeAlias::Local(body) => {
                    if callable_parts(&body).is_some() {
                        return Some(CallableAnnotation {
                            text: body,
                            aliases: Some(scope),
                            aliased: true,
                        });
                    }
                    text = body;
                }
                docblock::TypeAlias::Imported { name, class } => {
                    let class = class_from_type_text(class, scope.ctx)?;
                    scope = Self::new(scope.index, &class)?;
                    text = Cow::Borrowed(name);
                }
            }
        }
    }
}

struct CallableAnnotation<'a> {
    text: Cow<'a, str>,
    aliases: Option<ClassTypeAliases<'a>>,
    aliased: bool,
}

impl<'a> CallableAnnotation<'a> {
    fn new(text: &'a str, aliases: Option<ClassTypeAliases<'a>>) -> Option<Self> {
        let direct = |text| Self {
            text: Cow::Borrowed(text),
            aliases,
            aliased: false,
        };
        let Some(scope) = aliases else {
            return Some(direct(text));
        };
        let text = text.trim();
        if callable_signature(text).is_some() {
            return Some(direct(text));
        }
        let alternatives = split_top(text, '|').unwrap_or_else(|| vec![text]);
        let mut candidates = alternatives.into_iter().filter_map(|part| {
            let part = part.trim();
            let part = part
                .strip_prefix('(')
                .and_then(|inner| inner.strip_suffix(')'))
                .unwrap_or(part);
            if callable_signature(part).is_some() {
                Some(direct(part))
            } else {
                scope.callable_alias(part.strip_prefix('?').unwrap_or(part))
            }
        });
        let first = candidates.next()?;
        candidates.next().is_none().then_some(first)
    }

    fn parameter_type(
        &self,
        index: &WorkspaceIndex,
        text: &str,
        ctx: &NsContext,
        receiver: Option<&TypeRef>,
        bindings: &[(String, TypeRef)],
        owner: Option<&str>,
    ) -> TypeRef {
        if let Some(scope) = self.aliases {
            if text == "$this" {
                return receiver.cloned().unwrap_or_default();
            }
            let class = receiver.and_then(class_of);
            let (ctx, class, bindings) = if self.aliased {
                let bindings = if owner.is_some_and(|owner| owner.eq_ignore_ascii_case(scope.owner))
                {
                    bindings
                } else {
                    &[]
                };
                (scope.ctx, scope.owner, bindings)
            } else {
                (ctx, class.as_deref().unwrap_or(scope.owner), bindings)
            };
            let ty = scope
                .substitute(text, ctx, class, bindings)
                .unwrap_or_else(|| substitute(text, ctx, Some(class), bindings));
            return resolve_literal_value(index, &ty);
        }
        callback_parameter_type(index, text, ctx, receiver, bindings)
    }

    fn output_pattern(
        &self,
        text: &str,
        ctx: &NsContext,
        class: Option<&str>,
        owner: Option<&str>,
    ) -> Option<TypeRef> {
        if let Some(scope) = self.aliases {
            // Templates in an imported signature belong to the provider.
            if self.aliased && !owner.is_some_and(|owner| owner.eq_ignore_ascii_case(scope.owner)) {
                return None;
            }
            let (ctx, class) = if self.aliased {
                (scope.ctx, scope.owner)
            } else {
                (ctx, class.unwrap_or(scope.owner))
            };
            return Some(
                scope
                    .substitute(text, ctx, class, &[])
                    .unwrap_or_else(|| parse_type_text(text, ctx, Some(class), None)),
            );
        }
        Some(parse_type_text(text, ctx, class, None))
    }
}

/// Specializes a callable's templates from supplied arguments and callback
/// outputs. Callback inputs use the same bindings as the enclosing return.
pub(crate) fn bind_callable_templates(
    index: &WorkspaceIndex,
    decl: &Decl,
    ctx: &NsContext,
    receiver: Option<&TypeRef>,
    doc: &docblock::DocBlock,
    args: &CallArguments,
    bindings: &mut Vec<(String, TypeRef)>,
) -> bool {
    if doc.templates.is_empty() {
        return true;
    }
    let class = receiver.and_then(class_of);
    let class = class.as_deref();
    bindings.retain(|(name, _)| !doc.templates.contains(name));
    let mut inferred: Vec<_> = doc
        .templates
        .iter()
        .map(|name| (name.clone(), TypeRef::Unknown))
        .collect();
    let mut valid =
        bind_supplied_arguments(index, decl, doc, ctx, class, &args.values, &mut inferred);
    if !valid {
        inferred
            .iter_mut()
            .for_each(|(_, ty)| *ty = TypeRef::Unknown);
    }
    bind_default_arguments(index, decl, doc, ctx, class, args, &mut inferred);
    let supplied = inferred.clone();
    let method_start = bindings.len();
    bindings.extend_from_slice(&inferred);
    let owner = decl.container.as_deref();
    let aliases = owner.and_then(|owner| ClassTypeAliases::new(index, owner));
    let mut callbacks: Vec<_> = args
        .values
        .iter()
        .enumerate()
        .filter_map(|(position, (name, value))| {
            let parameter = match name {
                Some(name) => decl
                    .params
                    .iter()
                    .position(|parameter| parameter.name == *name)?,
                None => position,
            };
            let name = &decl.params.get(parameter)?.name;
            let annotation = doc.params.iter().find(|param| &param.name == name)?;
            let annotation = CallableAnnotation::new(&annotation.type_text, aliases)?;
            // Plain parameter types have no callback output to specialize.
            if !annotation.text.contains('(') {
                return None;
            }
            Some((parameter, position, value, annotation))
        })
        .collect();
    // A callback can supply the input of a following callback, even when
    // the caller writes named arguments in a different order.
    callbacks.sort_by_key(|(parameter, ..)| *parameter);
    for (_, position, value, annotation) in callbacks {
        let Some(signature) = callable_parts(&annotation.text) else {
            continue;
        };
        let Some(output) = signature
            .output
            .and_then(|output| annotation.output_pattern(output, ctx, class, owner))
        else {
            continue;
        };
        let value = resolve_value(index, value);
        if signature.closure_only && value != TypeRef::Unknown && !is_closure(&value) {
            continue;
        }
        let inputs = signature.parameters;
        let inputs: Vec<_> = inputs
            .iter()
            .map(|param| {
                annotation.parameter_type(index, param.text, ctx, receiver, bindings, owner)
            })
            .collect();
        let result = match args
            .callbacks
            .iter()
            .find(|callback| callback.position == position)
        {
            Some(callback) => callback.result.resolve(index, inputs),
            None => method_return(index, &value, "__invoke", &callback_arguments(&inputs)),
        };
        let ty = returned_value(result);
        let mut projected = supplied.clone();
        if bind_pattern(&output, &ty, ctx, &mut projected) {
            for ((_, combined), (_, output)) in inferred.iter_mut().zip(projected) {
                if output == TypeRef::Unknown || *combined == output {
                    continue;
                }
                *combined = if *combined == TypeRef::Unknown {
                    output
                } else {
                    super::symbols::union(combined.clone(), output)
                };
            }
            bindings[method_start..].clone_from_slice(&inferred);
        }
    }
    for (name, bound) in &doc.template_bounds {
        let expected = resolve_doc_type(index, substitute(bound, ctx, class, bindings));
        if let Some((_, actual)) = bindings.iter_mut().find(|(template, _)| template == name)
            && !within_bound(index, actual, &expected)
        {
            *actual = TypeRef::Unknown;
            valid = false;
        }
    }
    valid
}

pub(crate) fn property_type(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    name: &str,
    access: PropertyAccess,
) -> TypeRef {
    match receiver {
        TypeRef::Scalar("null") if access == PropertyAccess::Nullsafe => return receiver.clone(),
        TypeRef::Union(parts) => {
            return parts
                .iter()
                .map(|part| property_type(index, part, name, access))
                .reduce(super::symbols::union)
                .unwrap_or_default();
        }
        _ => {}
    }
    let hierarchy = member_sources(index, receiver);
    for (owner, receiver) in &hierarchy {
        let locations = index.member_decls(owner, super::MemberKind::Property, name);
        let [location] = locations.as_slice() else {
            if !locations.is_empty() {
                return TypeRef::Unknown;
            }
            continue;
        };
        let Some(file) = index.file_for(location) else {
            return TypeRef::Unknown;
        };
        let decl = &file.decls[location.index];
        if !access.matches(decl) {
            return TypeRef::Unknown;
        }
        let ctx = &file.contexts[decl.ctx as usize];
        let declaring_class = index
            .class_display_name(owner)
            .unwrap_or_else(|| owner.clone());
        let native = decl.type_text.as_deref().map(|text| {
            parse_type_text(
                text,
                ctx,
                Some(&declaring_class),
                index.parents(owner).first().map(String::as_str),
            )
        });
        if let Some(text) = decl.doc.as_deref().and_then(|doc| docblock::parse(doc).var) {
            let bindings = template_bindings(index, receiver, owner);
            let alias = ClassTypeAliases::new(index, owner)
                .and_then(|aliases| aliases.substitute(&text, ctx, &declaring_class, &bindings));
            let documented =
                alias.unwrap_or_else(|| substitute(&text, ctx, Some(&declaring_class), &bindings));
            if documented != TypeRef::Unknown
                && native
                    .as_ref()
                    .is_none_or(|native| within_bound(index, &documented, native))
            {
                return documented;
            }
        }
        return native.unwrap_or_default();
    }
    if access != PropertyAccess::Static {
        for (owner, receiver) in &hierarchy {
            let Some((_, decl, ctx, properties)) = index.documented_properties(owner) else {
                continue;
            };
            let mut found = properties
                .iter()
                .map(|property| &property.param)
                .filter(|property| property.name == name);
            if let Some(property) = found.next() {
                if found.any(|other| other.type_text != property.type_text) {
                    return TypeRef::Unknown;
                }
                let bindings = template_bindings(index, receiver, owner);
                return ClassTypeAliases::new(index, owner)
                    .and_then(|aliases| {
                        aliases.substitute(&property.type_text, ctx, &decl.fqn, &bindings)
                    })
                    .unwrap_or_else(|| {
                        substitute(&property.type_text, ctx, Some(&decl.fqn), &bindings)
                    });
            }
        }
        return magic_member_return(index, receiver, name, None);
    }
    TypeRef::Unknown
}

/// A generic `static` annotation describes the declaring class's template
/// slots. Translate those slots back to the subclass through its PHPDoc
/// hierarchy, which can reorder parameters or fix some to concrete types.
fn inherited_static_return(
    index: &WorkspaceIndex,
    annotation: ReturnAnnotation<'_>,
    receiver: &TypeRef,
    owner: &str,
    resolve: impl Fn(&str) -> TypeRef,
) -> TypeRef {
    let class = class_of(receiver).expect("member sources have a class receiver");
    if !annotation
        .generic_base()
        .is_some_and(|base| base.trim().eq_ignore_ascii_case("static"))
        || class.eq_ignore_ascii_case(owner)
    {
        return resolve(&class);
    }
    let locations = index.class_decls(owner);
    let [location] = locations.as_slice() else {
        return resolve(&class);
    };
    let Some(decl) = index.decl(location) else {
        return resolve(&class);
    };
    // Traits commonly use explicit static arguments to describe the consuming
    // class directly. They cannot themselves be the base of a return value.
    if decl.kind == super::DeclKind::Trait {
        return resolve(&class);
    }
    let result = resolve(&decl.fqn);
    let TypeRef::Generic(_, result_args) = &result else {
        return result;
    };
    let owner_doc = decl.doc.as_deref().map(docblock::parse).unwrap_or_default();
    if owner_doc.templates.len() != result_args.len() {
        return resolve(&class);
    }
    let locations = index.class_decls(&class);
    let [location] = locations.as_slice() else {
        return result;
    };
    let Some(file) = index.file_for(location) else {
        return result;
    };
    let decl = &file.decls[location.index];
    let receiver_ctx = &file.contexts[decl.ctx as usize];
    let doc = decl.doc.as_deref().map(docblock::parse).unwrap_or_default();
    let mut projected: Vec<_> = doc
        .templates
        .iter()
        .map(|name| (name.clone(), TypeRef::Unknown))
        .collect();
    let instantiate = |args: Vec<TypeRef>| {
        if args.is_empty() {
            TypeRef::Class(class.clone())
        } else {
            TypeRef::Generic(Box::new(TypeRef::Class(class.clone())), args)
        }
    };
    let pattern = instantiate(
        doc.templates
            .iter()
            .map(|name| parse_type_text(name, receiver_ctx, None, None))
            .collect(),
    );
    let parent = template_bindings(index, &pattern, owner);
    if parent.len() != result_args.len() {
        return result;
    }
    for ((_, pattern), value) in parent.iter().zip(result_args) {
        if !bind_pattern(pattern, value, receiver_ctx, &mut projected) {
            return result;
        }
    }
    let original = template_bindings(index, receiver, &class);
    for ((_, value), (_, original)) in projected.iter_mut().zip(original) {
        if *value == TypeRef::Unknown {
            *value = original;
        }
    }
    for (name, bound) in &doc.template_bounds {
        let expected = substitute(bound, receiver_ctx, Some(&class), &projected);
        if projected.iter().any(|(parameter, value)| {
            parameter == name
                && *value != TypeRef::Unknown
                && !within_bound(index, value, &expected)
        }) {
            return result;
        }
    }
    let candidate = instantiate(projected.into_iter().map(|(_, value)| value).collect());
    let check = template_bindings(index, &candidate, owner);
    if check.len() == result_args.len()
        && check
            .iter()
            .zip(result_args)
            .all(|((_, actual), expected)| actual == expected)
    {
        candidate
    } else {
        // A fixed subclass binding may make the mapped type unrepresentable.
        // Keep the mapped value type on the declaring base in that case.
        result
    }
}

pub(crate) struct DocumentedMethodTarget<'a> {
    pub path: &'a std::path::Path,
    pub class: &'a Decl,
    pub method: &'a super::DocumentedMethod,
    context: &'a NsContext,
    receiver: TypeRef,
}

impl DocumentedMethodTarget<'_> {
    pub(crate) fn signature(&self, index: &WorkspaceIndex) -> Cow<'_, docblock::DocMethod> {
        let bindings = template_bindings(index, &self.receiver, &self.class.fqn);
        render_documented_method(&self.method.method, &bindings)
    }

    fn return_type(&self, index: &WorkspaceIndex) -> TypeRef {
        let text = &self.method.method.return_type;
        let bindings = template_bindings(index, &self.receiver, &self.class.fqn);
        if text.eq_ignore_ascii_case("static") {
            return self.receiver.clone();
        }
        let ty = substitute(text, self.context, Some(&self.class.fqn), &bindings);
        returned_value(ty)
    }
}

pub(crate) fn render_documented_method<'a>(
    method: &'a docblock::DocMethod,
    bindings: &[(String, TypeRef)],
) -> Cow<'a, docblock::DocMethod> {
    if !bindings.iter().any(|(_, ty)| *ty != TypeRef::Unknown) {
        return Cow::Borrowed(method);
    }
    let specialize = |text| {
        docblock::replace_type_names(text, |name| {
            let (_, ty) = bindings
                .iter()
                .find(|(template, ty)| template == name && *ty != TypeRef::Unknown)?;
            Some((
                describe(ty),
                matches!(ty, TypeRef::Union(_) | TypeRef::Intersection(_)),
            ))
        })
    };
    let mut result = Cow::Borrowed(method);
    if let Some(return_type) = specialize(&method.return_type) {
        result.to_mut().return_type = return_type;
    }
    for (index, param) in method.params.iter().enumerate() {
        if let Some(ty) = param.type_text.as_deref().and_then(specialize) {
            result.to_mut().params[index].type_text = Some(ty);
        }
    }
    if let Cow::Owned(method) = &mut result {
        method.detail = method.render_detail();
    }
    result
}

/// Concrete project and builtin methods take precedence over PHPDoc methods.
pub(crate) fn documented_method<'a>(
    index: &'a WorkspaceIndex,
    sources: &[(String, TypeRef)],
    name: &str,
    is_static: bool,
) -> Option<DocumentedMethodTarget<'a>> {
    use super::MemberKind;
    let documented = sources.iter().find_map(|(owner, receiver)| {
        let (file, class, context, declarations) = index.documented_methods(owner)?;
        let method = declarations.iter().find(|entry| {
            entry.method.is_static == is_static && entry.method.name.eq_ignore_ascii_case(name)
        })?;
        Some((file, class, context, method, receiver))
    })?;
    if sources.iter().any(|(owner, _)| {
        !index
            .member_decls(owner, MemberKind::Method, name)
            .is_empty()
            || index
                .builtins
                .class(owner)
                .and_then(|class| builtins::member(class, builtins::MemberKind::Method, name))
                .is_some()
    }) {
        return None;
    }
    let (file, class, context, method, receiver) = documented;
    Some(DocumentedMethodTarget {
        path: &file.path,
        class,
        method,
        context,
        receiver: receiver.clone(),
    })
}

pub fn method_return(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    name: &str,
    args: &CallArguments,
) -> TypeRef {
    method_call_return(index, receiver, name, args, MethodReturnMode::Value)
}

fn method_return_override<'a>(
    index: &'a WorkspaceIndex,
    receiver: &TypeRef,
    called: &str,
    owner: &str,
    declared: &str,
) -> Option<&'a metadata::ReturnOverride> {
    if !index.has_return_overrides() {
        return None;
    }
    let class = class_of(receiver)?;
    if class.eq_ignore_ascii_case(owner) && called.eq_ignore_ascii_case(declared) {
        return index.return_override(Some(owner), declared);
    }
    index
        .return_override(Some(&class), called)
        .or_else(|| index.return_override(Some(owner), declared))
}

pub(crate) fn method_return_without_arguments(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    name: &str,
    method_static: bool,
) -> Option<TypeRef> {
    use super::methods::{MethodDeclaration, MethodLookup};
    let receiver = resolve_value(index, receiver);
    if !matches!(receiver, TypeRef::Class(_) | TypeRef::Generic(..)) {
        return None;
    }
    let sources = member_sources(index, &receiver);
    let (method, projected) = method_from_sources(index, &sources, name);
    let MethodLookup::Found(owner, method, _) = method else {
        return None;
    };
    let view = projected.unwrap_or(&receiver);
    if method_return_override(index, view, name, &owner, method.name()).is_some() {
        return None;
    }
    if let MethodDeclaration::Project(file, ordinal) = method {
        let doc = file.decls[ordinal].doc.as_deref().unwrap_or("");
        if docblock::return_depends_on_call(doc) {
            return None;
        }
        if docblock::parse(doc).return_annotations().next().is_none() {
            let class = class_of(view)?.to_lowercase();
            // Inherited contracts also remap supplied arguments by slot.
            if index
                .ancestors(&class)
                .iter()
                .filter(|parent| **parent != owner)
                .any(|parent| {
                    index
                        .member_entries(parent, super::MemberKind::Method, name)
                        .any(|(file, index)| {
                            file.decls[index]
                                .doc
                                .as_deref()
                                .is_some_and(|doc| doc.contains('@'))
                        })
                })
            {
                return None;
            }
        }
    }
    Some(method_return(
        index,
        &receiver,
        name,
        &CallArguments {
            method_static,
            ..Default::default()
        },
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MethodReturnMode {
    Value,
    Nullsafe,
    CallableBranch,
}

/// Resolves a written method call, keeping the short-circuit result of ?->.
fn method_call_return(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    name: &str,
    args: &CallArguments,
    mode: MethodReturnMode,
) -> TypeRef {
    if mode == MethodReturnMode::Nullsafe && *receiver == TypeRef::Scalar("null") {
        return receiver.clone();
    }
    if matches!(
        receiver,
        TypeRef::FunctionReturn(..)
            | TypeRef::MethodReturn(..)
            | TypeRef::CallableReturn(..)
            | TypeRef::NullsafeChain(..)
            | TypeRef::Narrowed(..)
            | TypeRef::PropertyRead(..)
            | TypeRef::ArrayElement(..)
            | TypeRef::CallbackParameter(..)
            | TypeRef::LocalDocAlias(..)
            | TypeRef::CallOutput(..)
            | TypeRef::AssertedMember(..)
            | TypeRef::DynamicClass(..)
            | TypeRef::Iteration(..)
    ) {
        let resolved = resolve_value(index, receiver);
        return if &resolved == receiver {
            TypeRef::Unknown
        } else {
            method_call_return(index, &resolved, name, args, mode)
        };
    }
    if let TypeRef::Union(parts) = receiver {
        return parts
            .iter()
            .map(|part| method_call_return(index, part, name, args, mode))
            .filter(|ty| {
                mode != MethodReturnMode::CallableBranch || *ty != TypeRef::Scalar("never")
            })
            .reduce(super::symbols::union)
            .unwrap_or(match mode {
                MethodReturnMode::CallableBranch => TypeRef::Scalar("never"),
                _ => TypeRef::Unknown,
            });
    }
    let sources = member_sources(index, receiver);
    use super::methods::{MethodDeclaration, MethodLookup};
    let (target, projected) = method_from_sources(index, &sources, name);
    // A mixin or magic proxy can publish a signature without inheriting its
    // runtime return contract. Only a concrete public method proves never.
    if mode == MethodReturnMode::CallableBranch
        && projected == Some(receiver)
        && let MethodLookup::Found(_, method, _) = &target
        && method.visibility() == super::MemberVisibility::Public
        && (!args.method_static || method.is_static())
        && declares_never(method.native_return_type())
    {
        return TypeRef::Scalar("never");
    }
    let receiver = projected.unwrap_or(receiver);
    let (owner, file, decl_index) = match target {
        MethodLookup::Found(owner, MethodDeclaration::Project(file, index), _) => {
            (owner, file, index)
        }
        MethodLookup::Found(owner, MethodDeclaration::Builtin(member), _) => {
            let native = || {
                member.return_type.map(|text| {
                    let class = class_of(receiver);
                    let parent = index.parents(&owner).into_iter().next();
                    parse_type_text(
                        text,
                        &NsContext::new(String::new()),
                        class.as_deref(),
                        parent.as_deref(),
                    )
                })
            };
            if !args.values.is_empty()
                && let Some(rule) =
                    method_return_override(index, receiver, name, &owner, member.name)
                && let Some(param) = member.params.get(rule.position)
                && let Some(result) = metadata_result(index, rule, args, param.name, native)
            {
                return result;
            }
            return native().map_or(TypeRef::Unknown, returned_value);
        }
        MethodLookup::Conflict => return TypeRef::Unknown,
        MethodLookup::Missing => {
            return documented_method(index, &sources, name, args.method_static).map_or_else(
                || magic_member_return(index, receiver, name, Some(args)),
                |target| target.return_type(index),
            );
        }
    };
    let decl = &file.decls[decl_index];
    let ctx = &file.contexts[decl.ctx as usize];
    let class = class_of(receiver).expect("member sources have a class receiver");
    let doc = decl.doc.as_deref().map(docblock::parse).unwrap_or_default();
    let native = || {
        decl.return_type.as_deref().map(|text| {
            parse_type_text(
                text,
                ctx,
                Some(&class),
                index.parents(&class).first().map(String::as_str),
            )
        })
    };
    if !args.values.is_empty()
        && let Some(rule) = method_return_override(index, receiver, name, &owner, &decl.name)
        && let Some(param) = decl.params.get(rule.position)
        && let Some(result) = metadata_result(index, rule, args, &param.name, native)
    {
        return result;
    }
    let call = DocumentedCall {
        index,
        decl,
        ctx,
        doc: &doc,
        args,
        first_string: None,
    };
    if let Some(ty) = documented_member_return(&call, receiver, &owner, false, &native) {
        return ty;
    }
    let native = native();
    if doc.return_annotations().next().is_none()
        && let Some(ty) = inherited_member_return(&call, receiver, &owner, name, native.as_ref())
    {
        return ty;
    }
    native.map_or_else(|| body_return(index, file, decl_index), returned_value)
}

/// Evaluate the actual magic method contract for a missing member. A PHPDoc
/// mixin does not install a runtime handler, so look up the receiver itself.
fn magic_member_return(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    name: &str,
    method: Option<&CallArguments>,
) -> TypeRef {
    use super::methods::{self, MethodDeclaration, MethodLookup};

    if name.is_empty() {
        return TypeRef::Unknown;
    }
    let Some(class) = class_of(receiver) else {
        return TypeRef::Unknown;
    };
    let is_static = method.is_some_and(|args| args.method_static);
    let handler = match (method.is_some(), is_static) {
        (false, _) => "__get",
        (true, false) => "__call",
        (true, true) => "__callstatic",
    };
    let MethodLookup::Found(owner, MethodDeclaration::Project(file, ordinal), _) =
        methods::lookup(index, &class, handler)
    else {
        return TypeRef::Unknown;
    };
    let decl = &file.decls[ordinal];
    let modifiers = || {
        decl.detail
            .split_whitespace()
            .take_while(|word| *word != "function")
    };
    if decl.params.len() != 1 + usize::from(method.is_some())
        || modifiers().any(|word| matches!(word, "private" | "protected"))
        || modifiers().any(|word| word == "static") != is_static
    {
        return TypeRef::Unknown;
    }
    let ctx = &file.contexts[decl.ctx as usize];
    let native = decl.return_type.as_deref().map(|text| {
        parse_type_text(
            text,
            ctx,
            Some(&class),
            index.parents(&owner).first().map(String::as_str),
        )
    });
    let doc = decl.doc.as_deref().map(docblock::parse).unwrap_or_default();
    let rule = method_return_override(index, receiver, handler, &owner, &decl.name);
    let has_documented_return = doc.return_annotations().next().is_some();
    if rule.is_none() && !has_documented_return {
        return native.map(returned_value).unwrap_or_default();
    }
    let mut args = CallArguments {
        values: vec![(None, TypeRef::Scalar("string"))],
        method_static: is_static,
        ..CallArguments::default()
    };
    if let Some(method) = method {
        let values = if method.has_unpack {
            TypeRef::Scalar("array")
        } else {
            TypeRef::ArrayShape(
                method
                    .values
                    .iter()
                    .enumerate()
                    .map(|(i, (name, value))| {
                        ArrayShapeField::required(
                            name.clone().unwrap_or_else(|| i.to_string()),
                            resolve_value(index, value),
                        )
                    })
                    .collect(),
                false,
            )
        };
        args.values.push((None, values));
    }
    if let Some(rule) = rule
        && let Some(param) = decl.params.get(rule.position)
    {
        args.strings = metadata::argument_strings(std::iter::once((0, Arc::from(name))));
        if let Some(result) = metadata_result(index, rule, &args, &param.name, || native.clone()) {
            return result;
        }
    }
    if !has_documented_return {
        return native.map(returned_value).unwrap_or_default();
    }
    let call = DocumentedCall {
        index,
        decl,
        ctx,
        doc: &doc,
        args: &args,
        first_string: Some(name),
    };
    documented_member_return(&call, receiver, &owner, true, &|| native.clone())
        .or_else(|| native.map(returned_value))
        .unwrap_or_default()
}

fn return_branches(text: &str, resolve: impl Fn(&str) -> TypeRef) -> Option<TypeRef> {
    if let Some(parts) = split_top(text, '|') {
        let mut types = Vec::with_capacity(parts.len());
        let mut push = |ty| {
            if !types.contains(&ty) {
                types.push(ty);
            }
        };
        for part in parts {
            match resolve(part) {
                TypeRef::Union(parts) => parts.into_iter().for_each(&mut push),
                ty => push(ty),
            }
        }
        return Some(if types.len() == 1 {
            types.pop().expect("one return type")
        } else {
            TypeRef::Union(types)
        });
    }
    if let Some(inner) = text.strip_prefix('?') {
        return Some(super::symbols::union(
            resolve(inner),
            TypeRef::Scalar("null"),
        ));
    }
    if let Some(inner) = text
        .strip_prefix('(')
        .and_then(|text| text.strip_suffix(')'))
        && docblock::top_level(text).nth(1) == Some((text.len() - 1, b')'))
    {
        return Some(resolve(inner));
    }
    None
}

fn specialize_member_return(text: &str, specialize: &impl Fn(&str) -> TypeRef) -> TypeRef {
    let text = text.trim();
    return_branches(text, |part| specialize_member_return(part, specialize))
        .unwrap_or_else(|| specialize(text))
}

fn documented_member_return(
    call: &DocumentedCall<'_>,
    receiver: &TypeRef,
    owner: &str,
    strict: bool,
    native: &impl Fn() -> Option<TypeRef>,
) -> Option<TypeRef> {
    let DocumentedCall {
        index,
        decl,
        ctx,
        doc,
        args,
        ..
    } = *call;
    let mut annotations = doc.return_annotations().peekable();
    annotations.peek()?;
    let class = class_of(receiver)?;
    let aliases = ClassTypeAliases::new(index, owner);
    for (specific, text) in annotations {
        if !strict
            && text.eq_ignore_ascii_case("static")
            && matches!(receiver, TypeRef::Generic(..))
        {
            return Some(receiver.clone());
        }
        let mut bindings = template_bindings(index, receiver, owner);
        let valid =
            bind_callable_templates(index, decl, ctx, Some(receiver), doc, args, &mut bindings);
        let dependent = has_doc_projection(text);
        if dependent && !valid {
            continue;
        }
        let used_alias = Cell::new(false);
        let specialize = |annotation: ReturnAnnotation<'_>, bindings: &[(String, TypeRef)]| {
            let resolve = |class: &str| {
                if annotation.arguments.is_none()
                    && let Some(ty) = aliases.as_ref().and_then(|aliases| {
                        aliases.substitute(annotation.text, ctx, class, bindings)
                    })
                {
                    used_alias.set(true);
                    ty
                } else {
                    annotation.substitute(index, ctx, Some(class), bindings)
                }
            };
            if annotation.arguments.is_none()
                && (annotation.text == "$this"
                    || (strict && annotation.text.eq_ignore_ascii_case("static")))
            {
                receiver.clone()
            } else if class.eq_ignore_ascii_case(owner) {
                resolve(&class)
            } else {
                inherited_static_return(index, annotation, receiver, owner, resolve)
            }
        };
        let documented = call.return_type(text, &bindings, &|annotation, bindings| {
            if annotation.arguments.is_some() {
                specialize(annotation, bindings)
            } else {
                specialize_member_return(annotation.text, &|part| {
                    specialize(
                        ReturnAnnotation {
                            text: part,
                            arguments: None,
                        },
                        bindings,
                    )
                })
            }
        });
        let documented = returned_value(resolve_doc_type(index, documented));
        if strict || specific || dependent || text.contains(" is ") || used_alias.get() {
            if documented != TypeRef::Unknown
                && native()
                    .as_ref()
                    .is_none_or(|native| within_bound(index, &documented, native))
            {
                return Some(documented);
            }
            continue;
        }
        let generic_result = |ty: &TypeRef| matches!(ty, TypeRef::Generic(..));
        let refined_scalar_or_shape = documented
            .alternatives()
            .iter()
            .any(|ty| ty.literal_scalar().is_some() || matches!(ty, TypeRef::ArrayShape(..)));
        if documented != TypeRef::Unknown
            && (decl.return_type.is_none()
                || generic_result(&documented)
                || matches!(&documented, TypeRef::Union(parts) if parts.iter().any(generic_result))
                || (refined_scalar_or_shape
                    && refine_with_generic(native(), Some(documented.clone())) == documented)
                || bindings.iter().any(|(name, _)| name == text))
        {
            return Some(documented);
        }
    }
    None
}

fn inherited_member_return(
    implementation: &DocumentedCall<'_>,
    receiver: &TypeRef,
    owner: &str,
    name: &str,
    native: Option<&TypeRef>,
) -> Option<TypeRef> {
    if matches!(native, Some(TypeRef::Scalar("void" | "never"))) {
        return None;
    }
    inherited_method_type(
        implementation,
        receiver,
        owner,
        name,
        |doc| doc.contains('@'),
        |call, parent| documented_member_return(call, receiver, parent, true, &|| native.cloned()),
    )
}

fn inherited_method_type(
    implementation: &DocumentedCall<'_>,
    receiver: &TypeRef,
    owner: &str,
    name: &str,
    has_contract: impl Fn(&str) -> bool,
    evaluate: impl Fn(&DocumentedCall<'_>, &str) -> Option<TypeRef>,
) -> Option<TypeRef> {
    if private_method(implementation.decl) {
        return None;
    }
    let class = class_of(receiver)?.to_lowercase();
    let index = implementation.index;
    let mut interface_types = Vec::new();
    for parent in index.ancestors(&class) {
        if parent == owner {
            continue;
        }
        let mut declarations = index.member_entries(&parent, super::MemberKind::Method, name);
        let first = declarations.next();
        let (Some((file, decl_index)), None) = (first, declarations.next()) else {
            if first.is_some() {
                return None;
            }
            continue;
        };
        let decl = &file.decls[decl_index];
        if private_method(decl) {
            continue;
        }
        let Some(raw) = decl.doc.as_deref().filter(|doc| has_contract(doc)) else {
            continue;
        };
        let doc = docblock::parse(raw);
        let Some(args) = inherited_call_arguments(implementation, decl) else {
            continue;
        };
        let ctx = file.contexts.get(decl.ctx as usize)?;
        let call = DocumentedCall {
            index,
            decl,
            ctx,
            doc: &doc,
            args: &args,
            first_string: None,
        };
        let Some(ty) = evaluate(&call, &parent) else {
            continue;
        };
        let mut parents = index.class_entries(&parent);
        let (Some((file, decl_index)), None) = (parents.next(), parents.next()) else {
            return None;
        };
        let parent_decl = &file.decls[decl_index];
        if parent_decl.kind != super::DeclKind::Interface {
            return Some(ty);
        }
        interface_types.push((parent, ty));
    }
    let mut closest = interface_types.iter().filter_map(|(parent, ty)| {
        (!interface_types
            .iter()
            .any(|(other, _)| other != parent && class_is_a(index, other, parent)))
        .then_some(ty)
    });
    let first = closest.next()?;
    closest.all(|ty| ty == first).then(|| first.clone())
}

fn private_method(decl: &Decl) -> bool {
    decl.detail
        .split_whitespace()
        .take_while(|word| *word != "function")
        .any(|word| word == "private")
}

fn inherited_call_arguments(
    implementation: &DocumentedCall<'_>,
    contract: &Decl,
) -> Option<CallArguments> {
    let mut supplied = vec![false; contract.params.len()];
    let mut args = implementation.args.clone();
    for (position, (name, _)) in args.values.iter_mut().enumerate() {
        let slot = match name {
            Some(name) => implementation
                .decl
                .params
                .iter()
                .position(|param| param.name == *name)?,
            None => position,
        };
        let contract_param = contract.params.get(slot)?;
        supplied[slot] = true;
        if name.is_some() {
            *name = Some(contract_param.name.clone());
        }
    }
    if !args.has_unpack {
        for (slot, param) in contract.params.iter().enumerate() {
            if supplied[slot] {
                continue;
            }
            // Defaults belong to the implementation, even when the
            // inherited annotation uses a different parameter name.
            let ty = implementation
                .decl
                .params
                .get(slot)
                .and_then(|param| param.default.as_deref())
                .map_or(TypeRef::Unknown, |default| {
                    default_argument(
                        implementation.index,
                        implementation.decl,
                        implementation.ctx,
                        default,
                    )
                });
            args.values.push((Some(param.name.clone()), ty));
        }
    }
    Some(args)
}

fn selected_method(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    name: &str,
) -> Option<(DeclLocation, TypeRef)> {
    use super::methods::{MethodDeclaration, MethodLookup};
    let sources = member_sources(index, receiver);
    let (target, projected) = method_from_sources(index, &sources, name);
    let MethodLookup::Found(_, MethodDeclaration::Project(file, index), _) = target else {
        return None;
    };
    Some((
        DeclLocation {
            path: file.path.clone(),
            index,
        },
        projected?.clone(),
    ))
}

thread_local! {
    static CALL_OUTPUT_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct CallOutputDepth;

impl Drop for CallOutputDepth {
    fn drop(&mut self) {
        CALL_OUTPUT_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

fn resolve_call_output(index: &WorkspaceIndex, mut ty: &TypeRef) -> TypeRef {
    // Resolving template inputs and receivers can recursively enter another
    // call, even though the unannotated-call fallback below is iterative.
    let Some(_depth) = CALL_OUTPUT_DEPTH.with(|depth| {
        let current = depth.get();
        (current < 32).then(|| {
            depth.set(current + 1);
            CallOutputDepth
        })
    }) else {
        return TypeRef::Unknown;
    };
    let mut last_function_without_output = None;
    while let TypeRef::CallOutput(output, argument, outcome) = ty {
        if let Some(out) = documented_call_output(
            index,
            output,
            *argument,
            *outcome,
            &mut last_function_without_output,
        ) {
            return out;
        }
        let Some(prior) = output.previous(*argument) else {
            return TypeRef::Unknown;
        };
        ty = prior;
    }
    resolve_value(index, ty)
}

fn call_parameter<'a>(
    decl: &'a Decl,
    name: Option<&str>,
    argument: usize,
) -> Option<&'a super::ParamInfo> {
    match name {
        Some(name) => decl.params.iter().find(|param| param.name == name),
        None => decl
            .params
            .get(argument)
            .or_else(|| decl.params.last().filter(|param| param.variadic)),
    }
}

pub(super) fn has_object_before_call(ty: &TypeRef) -> bool {
    if !matches!(ty, TypeRef::CallOutput(..)) {
        return false;
    }
    let mut previous = ty;
    while let TypeRef::CallOutput(output, position, _) = previous {
        let Some(prior) = output.previous(*position) else {
            return false;
        };
        previous = prior;
    }
    previous
        .alternatives()
        .iter()
        .any(|receiver| class_of(receiver).is_some())
}

/// Type inference can keep the previous type when a call has no output
/// annotation. Retaining a callable identity requires proof of pass-by-value.
pub(super) fn receiver_after_calls(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    verify_disk: bool,
) -> Option<TypeRef> {
    Some(resolve_value(
        index,
        value_before_calls(index, receiver, verify_disk)?,
    ))
}

/// Evidence recorded before evaluating the arguments of a dynamic call.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) enum IndirectCallee {
    NativeStringParameter(TypeRef),
    DirectFunction(Box<[String]>),
    InferredValue(TypeRef),
}

impl IndirectCallee {
    pub(crate) fn is_string(&self, index: &WorkspaceIndex) -> bool {
        match self {
            Self::NativeStringParameter(value) => matches!(
                value_before_calls(index, value, true),
                Some(TypeRef::Scalar("string"))
            ),
            Self::DirectFunction(candidates) => native_string_return(index, candidates),
            Self::InferredValue(value) => matches!(
                value_before_calls(index, value, true),
                Some(TypeRef::FunctionReturn(result))
                    if native_string_return(index, &result.candidates)
            ),
        }
    }
}

fn native_string_return(index: &WorkspaceIndex, candidates: &[String]) -> bool {
    if let Some(location) = selected_function(index, candidates) {
        return index.file_for(&location).is_some_and(|file| {
            file.is_current()
                && file.decls[location.index]
                    .return_type
                    .as_deref()
                    .is_some_and(|ty| ty.eq_ignore_ascii_case("string"))
        });
    }
    selected_builtin_function(index, candidates)
        .is_some_and(|builtin| builtin.return_type == Some("string"))
}

fn value_before_calls<'a>(
    index: &WorkspaceIndex,
    mut receiver: &'a TypeRef,
    verify_disk: bool,
) -> Option<&'a TypeRef> {
    use super::methods::{MethodDeclaration, MethodLookup};

    let current_parameter = |location: &DeclLocation, name, position| {
        let file = index.file_for(location)?;
        if verify_disk && !file.is_current() {
            return None;
        }
        let decl = file.decls.get(location.index)?;
        call_parameter(decl, name, position).map(|param| param.by_ref)
    };
    while let TypeRef::CallOutput(output, position, _) = receiver {
        if matches!(&output.args, OutputArguments::Multiple(args) if args.has_unpack) {
            return None;
        }
        let name = output.argument_name(*position);
        let builtin_by_value = |params: &[builtins::BuiltinParam]| {
            let param = match name {
                Some(name) => params.iter().find(|param| param.name == name),
                None => params
                    .get(*position)
                    .or_else(|| params.last().filter(|param| param.variadic)),
            };
            param.is_some_and(|param| !param.by_ref)
        };
        let by_value = match &output.callee {
            CallbackCallee::Function { candidates } => {
                if let Some(location) = selected_function(index, candidates.as_ref()) {
                    current_parameter(&location, name, *position) == Some(false)
                } else {
                    let function = selected_builtin_function(index, candidates)?;
                    // These can populate the local symbol table independently
                    // of the argument's pass mode.
                    !matches!(function.name, "extract" | "parse_str")
                        && builtin_by_value(function.params)
                }
            }
            CallbackCallee::Method {
                receiver,
                name: method,
            } => {
                let receiver = resolve_value(index, receiver);
                receiver.alternatives().iter().all(|candidate| {
                    let sources = member_sources(index, candidate);
                    match method_from_sources(index, &sources, method).0 {
                        MethodLookup::Found(_, MethodDeclaration::Builtin(member), _) => {
                            builtin_by_value(member.params)
                        }
                        MethodLookup::Found(_, MethodDeclaration::Project(file, ordinal), _)
                            if name.is_none() =>
                        {
                            current_parameter(
                                &DeclLocation {
                                    path: file.path.clone(),
                                    index: ordinal,
                                },
                                None,
                                *position,
                            ) == Some(false)
                        }
                        _ => false,
                    }
                })
            }
        };
        if !by_value {
            return None;
        }
        receiver = output.previous(*position)?;
    }
    Some(receiver)
}

fn documented_call_output<'a>(
    index: &WorkspaceIndex,
    output: &'a CallOutput,
    argument: usize,
    outcome: Option<bool>,
    last_function_without_output: &mut Option<&'a [String]>,
) -> Option<TypeRef> {
    match &output.callee {
        CallbackCallee::Function { candidates, .. } => {
            let candidates = candidates.as_ref();
            if *last_function_without_output == Some(candidates) {
                return None;
            }
            let location = selected_function(index, candidates).filter(|location| {
                index
                    .decl(location)
                    .and_then(|decl| decl.doc.as_deref())
                    .is_some_and(docblock::has_call_effects)
            });
            let Some(location) = location else {
                *last_function_without_output = Some(candidates);
                return None;
            };
            declared_call_output(index, &location, None, output, argument, outcome)
        }
        CallbackCallee::Method { receiver, name } => {
            let receiver = resolve_value(index, receiver);
            let branch = |receiver| {
                let (location, receiver) = selected_method(index, receiver, name)?;
                declared_call_output(index, &location, Some(&receiver), output, argument, outcome)
            };
            if let TypeRef::Union(parts) = &receiver {
                // A partially documented receiver can write a value that
                // neither the previous type nor the known outputs describe.
                let mut unresolved = false;
                let mut result = None;
                for part in parts {
                    if let Some(ty) = branch(part) {
                        result = Some(match result {
                            Some(prior) => super::symbols::union(prior, ty),
                            None => ty,
                        });
                    } else {
                        unresolved = true;
                    }
                }
                result.map(|ty| if unresolved { TypeRef::Unknown } else { ty })
            } else {
                branch(&receiver)
            }
        }
    }
}

fn assertions_for_outcome<'a>(
    assertions: impl Iterator<Item = &'a docblock::DocAssertion> + Clone,
    outcome: Option<bool>,
) -> impl Iterator<Item = &'a docblock::DocAssertion> {
    // The complement of several assertions is a disjunction. An explicit
    // tag for this outcome takes precedence over any complement.
    let complement = outcome.is_some()
        && !assertions.clone().any(|tag| tag.outcome == outcome)
        && assertions
            .clone()
            .filter(|tag| tag.outcome.is_some())
            .count()
            == 1;
    assertions.filter(move |tag| {
        tag.outcome.is_none() || tag.outcome == outcome || complement && !tag.one_sided
    })
}

fn declared_call_output(
    index: &WorkspaceIndex,
    location: &DeclLocation,
    receiver: Option<&TypeRef>,
    output: &CallOutput,
    argument: usize,
    outcome: Option<bool>,
) -> Option<TypeRef> {
    let file = index.file_for(location)?;
    let decl = file.decls.get(location.index)?;
    call_parameter(decl, output.argument_name(argument), argument)?;
    let ctx = file.contexts.get(decl.ctx as usize)?;
    let doc = decl
        .doc
        .as_deref()
        .filter(|raw| docblock::has_call_effects(raw))
        .map(docblock::parse)
        .unwrap_or_default();
    let args = output.arguments();
    let call = DocumentedCall {
        index,
        decl,
        ctx,
        doc: &doc,
        args: &args,
        first_string: None,
    };
    let annotation = |call: &DocumentedCall<'_>, owner: Option<&str>| {
        let (name, _) = call.args.values.get(argument)?;
        let param = call_parameter(call.decl, name.as_deref(), argument)?;
        let written = call.doc.output_param(&param.name).filter(|_| param.by_ref);
        let assertions = call
            .doc
            .assertions
            .iter()
            .filter(|assertion| assertion.param.name == param.name && !param.variadic);
        let mut assertions = assertions_for_outcome(assertions, outcome).peekable();
        if written.is_none() && assertions.peek().is_none() {
            return None;
        }
        let mut bindings = match (receiver, owner) {
            (Some(receiver), Some(owner)) => template_bindings(index, receiver, owner),
            _ => Vec::new(),
        };
        bind_callable_templates(
            index,
            call.decl,
            call.ctx,
            receiver,
            call.doc,
            call.args,
            &mut bindings,
        );
        let parse = |text: &str| {
            call.return_type(text, &bindings, &|annotation, bindings| {
                annotation.substitute(call.index, call.ctx, owner, bindings)
            })
        };
        let mut result = written.map(|param| parse(&param.type_text));
        for assertion in assertions {
            let expected = parse(&assertion.param.type_text);
            if expected == TypeRef::Unknown {
                continue;
            }
            let original = result
                .take()
                .unwrap_or_else(|| resolve_value(index, &call.args.values[argument].1));
            let positive =
                !assertion.negated ^ (assertion.outcome.is_some() && assertion.outcome != outcome);
            result = Some(refine_asserted_type(index, original, &expected, positive));
        }
        result.filter(|ty| *ty != TypeRef::Unknown)
    };
    annotation(&call, decl.container.as_deref()).or_else(|| {
        let receiver = receiver?;
        let owner = decl.container.as_deref()?;
        inherited_method_type(
            &call,
            receiver,
            &owner.to_lowercase(),
            &decl.name,
            docblock::has_call_effects,
            |contract, owner| annotation(contract, Some(owner)),
        )
    })
}

fn refine_asserted_type(
    index: &WorkspaceIndex,
    original: TypeRef,
    expected: &TypeRef,
    positive: bool,
) -> TypeRef {
    if !positive {
        return original
            .alternatives()
            .iter()
            .filter(|part| !within_bound(index, part, expected))
            .cloned()
            .reduce(super::symbols::union)
            .unwrap_or(TypeRef::Scalar("never"));
    }

    original
        .alternatives()
        .iter()
        .flat_map(|actual| {
            expected
                .alternatives()
                .iter()
                .filter_map(move |constraint| {
                    if within_bound(index, actual, constraint) {
                        Some(actual.clone())
                    } else if let TypeRef::Class(class) = constraint {
                        let narrowed = resolve_narrowing(
                            index,
                            &TypeNarrowing {
                                original: actual.clone(),
                                guard: TypeGuard::Instanceof(class.clone()),
                                positive: true,
                            },
                        );
                        (narrowed != TypeRef::Scalar("never")).then_some(narrowed)
                    } else if *actual == TypeRef::Unknown || within_bound(index, constraint, actual)
                    {
                        Some(constraint.clone())
                    } else {
                        None
                    }
                })
        })
        .reduce(super::symbols::union)
        .unwrap_or(TypeRef::Scalar("never"))
}

fn resolve_asserted_member(index: &WorkspaceIndex, member: &AssertedMemberValue) -> TypeRef {
    let original = resolve_value(index, &member.original);
    let receiver = resolve_value(index, &member.call.receiver);
    receiver
        .alternatives()
        .iter()
        .map(|branch| {
            member_assertion_on_branch(index, member, branch, &original)
                .unwrap_or_else(|| original.clone())
        })
        .filter(|ty| *ty != TypeRef::Scalar("never"))
        .reduce(super::symbols::union)
        .unwrap_or(TypeRef::Scalar("never"))
}

fn member_assertion_on_branch(
    index: &WorkspaceIndex,
    member: &AssertedMemberValue,
    receiver: &TypeRef,
    original: &TypeRef,
) -> Option<TypeRef> {
    let (location, receiver) = selected_method(index, receiver, &member.call.name)?;
    let file = index.file_for(&location)?;
    let decl = file.decls.get(location.index)?;
    let ctx = file.contexts.get(decl.ctx as usize)?;
    let doc = decl
        .doc
        .as_deref()
        .filter(|doc| docblock::has_receiver_assertions(doc))
        .map(docblock::parse)
        .unwrap_or_default();
    let call = DocumentedCall {
        index,
        decl,
        ctx,
        doc: &doc,
        args: &member.call.args,
        first_string: None,
    };
    let evaluate = |call: &DocumentedCall<'_>, owner: &str| {
        // A zero-argument call may preserve the fact if the same contract
        // identifies it as a getter and it is not documented as impure.
        let stable_getter = |name: &str| {
            selected_method(index, &receiver, name)
                .and_then(|(location, _)| index.decl(&location))
                .is_some_and(|decl| {
                    !decl.doc.as_deref().is_some_and(|doc| {
                        doc.contains("@phpstan-impure") || doc.contains("@impure")
                    })
                })
        };
        if member.intervening_getters.iter().any(|name| {
            !call.doc.assertions.iter().any(|tag| {
                matches!(tag.member(), Some(docblock::AssertedMember::Getter(getter)) if getter.eq_ignore_ascii_case(name))
            }) || !stable_getter(name)
        }) || matches!(&member.member, docblock::AssertedMember::Getter(name) if !stable_getter(name))
        {
            return None;
        }
        let relevant = call
            .doc
            .assertions
            .iter()
            .filter(|tag| tag.member().as_ref() == Some(&member.member));
        let mut tags = assertions_for_outcome(relevant, member.call.outcome).peekable();
        tags.peek()?;
        let mut bindings = template_bindings(index, &receiver, owner);
        bind_callable_templates(
            index,
            call.decl,
            call.ctx,
            Some(&receiver),
            call.doc,
            call.args,
            &mut bindings,
        );
        let mut result = original.clone();
        for tag in tags {
            let expected = substitute(&tag.param.type_text, call.ctx, Some(owner), &bindings);
            if expected != TypeRef::Unknown {
                let positive =
                    !tag.negated ^ (tag.outcome.is_some() && tag.outcome != member.call.outcome);
                result = refine_asserted_type(index, result, &expected, positive);
            }
        }
        Some(result)
    };
    let owner = decl.container.as_deref()?;
    evaluate(&call, owner).or_else(|| {
        inherited_method_type(
            &call,
            &receiver,
            &owner.to_lowercase(),
            &decl.name,
            docblock::has_receiver_assertions,
            evaluate,
        )
    })
}

fn resolve_callback_parameter(
    index: &WorkspaceIndex,
    parameter: &CallbackParameter,
) -> Option<TypeRef> {
    match &parameter.call.callee {
        CallbackCallee::Function { candidates, .. } => {
            let location = selected_function(index, candidates)?;
            callback_parameter_at(index, parameter, &location, None)
        }
        CallbackCallee::Method { receiver, name } => {
            let receiver = resolve_value(index, receiver);
            let branch = |receiver| {
                let (location, projected) = selected_method(index, receiver, name)?;
                callback_parameter_at(index, parameter, &location, Some(&projected))
            };
            if let TypeRef::Union(parts) = &receiver {
                // Each alternative inherits its own template arguments.
                // A missing contract leaves the callback input unknown.
                let mut parts = parts.iter().map(branch);
                let first = parts.next()??;
                parts.try_fold(first, |prior, ty| Some(super::symbols::union(prior, ty?)))
            } else {
                branch(&receiver)
            }
        }
    }
}

fn callback_parameter_at(
    index: &WorkspaceIndex,
    parameter: &CallbackParameter,
    location: &DeclLocation,
    receiver: Option<&TypeRef>,
) -> Option<TypeRef> {
    let file = index.file_for(location)?;
    let decl = file.decls.get(location.index)?;
    let ctx = file.contexts.get(decl.ctx as usize)?;
    let doc = decl.doc.as_deref().map(docblock::parse).unwrap_or_default();
    let args = &parameter.call.args;
    let call = DocumentedCall {
        index,
        decl,
        ctx,
        doc: &doc,
        args,
        first_string: None,
    };
    if let Some(ty) = documented_callback_parameter(&call, receiver, parameter) {
        return Some(ty);
    }
    let receiver = receiver?;
    let owner = decl.container.as_deref()?;
    inherited_method_type(
        &call,
        receiver,
        owner,
        &decl.name,
        |doc| doc.contains('@'),
        |contract, _| documented_callback_parameter(contract, Some(receiver), parameter),
    )
}

fn documented_callback_parameter(
    call: &DocumentedCall<'_>,
    receiver: Option<&TypeRef>,
    parameter: &CallbackParameter,
) -> Option<TypeRef> {
    let DocumentedCall {
        index,
        decl,
        ctx,
        doc,
        args,
        ..
    } = *call;
    let (name, _) = args.values.get(parameter.argument)?;
    let name = name.as_deref().or_else(|| {
        decl.params
            .get(parameter.argument)
            .map(|param| param.name.as_str())
    })?;
    let annotation = doc.params.iter().find(|param| param.name == name)?;
    let owner = decl.container.as_deref();
    let aliases = owner.and_then(|owner| ClassTypeAliases::new(index, owner));
    let annotation = CallableAnnotation::new(&annotation.type_text, aliases)?;
    let parameters = callable_parts(&annotation.text)?.parameters;
    let Some(tail) = parameters
        .get(parameter.parameter..)
        .filter(|tail| !tail.is_empty())
        .or_else(|| {
            parameters
                .last()
                .filter(|param| param.variadic)
                .map(std::slice::from_ref)
        })
    else {
        return Some(TypeRef::Unknown);
    };
    let mut bindings = match (receiver, &decl.container) {
        (Some(receiver), Some(owner)) => template_bindings(index, receiver, owner),
        _ => Vec::new(),
    };
    bind_callable_templates(index, decl, ctx, receiver, doc, args, &mut bindings);
    let resolve = |param: &CallableParameter<'_>| {
        annotation.parameter_type(index, param.text, ctx, receiver, &bindings, owner)
    };
    Some(if parameter.variadic {
        callback_rest_type(tail.iter().map(resolve))
    } else {
        resolve(tail.first()?)
    })
}

pub(crate) fn callback_parameter_type(
    index: &WorkspaceIndex,
    text: &str,
    ctx: &NsContext,
    receiver: Option<&TypeRef>,
    bindings: &[(String, TypeRef)],
) -> TypeRef {
    if text == "$this" {
        return receiver.cloned().unwrap_or_default();
    }
    let class = receiver.and_then(class_of);
    resolve_literal_value(index, &substitute(text, ctx, class.as_deref(), bindings))
}

pub(crate) fn callback_rest_type(items: impl Iterator<Item = TypeRef>) -> TypeRef {
    let item = items.reduce(super::symbols::union).unwrap_or_default();
    TypeRef::Generic(
        Box::new(TypeRef::Scalar("array")),
        vec![TypeRef::Scalar("int"), item],
    )
}

struct CallableParameter<'a> {
    pub text: &'a str,
    pub variadic: bool,
    name: Option<&'a str>,
    by_ref: bool,
    optional: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CallableDocParam {
    pub name: String,
    pub slot: CallableSlot,
    pub by_ref: bool,
    pub variadic: bool,
    pub optional: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallableContract {
    pub(crate) params: Vec<CallableDocParam>,
    pub(crate) output: CallableSlot,
    pub(crate) closure_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CallableSlot {
    pub ty: TypeRef,
    shape: CallableShape,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CallableShape {
    Unspecified,
    Signature(Box<CallableContract>),
    Union(Vec<CallableSlot>),
}

impl CallableSlot {
    pub(super) fn closure_contract(mut contract: CallableContract) -> Self {
        contract.closure_only = true;
        Self {
            ty: TypeRef::Class("Closure".into()),
            shape: CallableShape::Signature(Box::new(contract)),
        }
    }

    pub(super) fn into_contract(self) -> Option<CallableContract> {
        match self.shape {
            CallableShape::Signature(contract) => Some(*contract),
            _ => None,
        }
    }

    fn plain(ty: TypeRef) -> Self {
        Self {
            ty,
            shape: CallableShape::Unspecified,
        }
    }

    pub(crate) fn has_signature(&self) -> bool {
        !matches!(self.shape, CallableShape::Unspecified)
    }

    pub(crate) fn refines_native(&self, index: &WorkspaceIndex, native: Option<&TypeRef>) -> bool {
        self.ty != TypeRef::Unknown
            && native.is_none_or(|native| {
                self.ty.alternatives().iter().all(|part| {
                    within_bound(index, part, native)
                        || (*native == TypeRef::Scalar("iterable")
                            && class_of(part)
                                .is_some_and(|class| class_is_a(index, &class, "Traversable")))
                })
            })
    }

    pub(crate) fn with_native_closure(mut self, native: Option<&TypeRef>) -> Self {
        if native.is_some_and(|ty| {
            let parts = ty.alternatives();
            parts.iter().any(is_closure)
                && parts
                    .iter()
                    .all(|part| is_closure(part) || *part == TypeRef::Scalar("null"))
        }) {
            self.restrict_to_closure();
        }
        self
    }

    fn restrict_to_closure(&mut self) {
        match &mut self.shape {
            CallableShape::Signature(contract) => {
                contract.closure_only = true;
                self.ty = TypeRef::Class("Closure".into());
            }
            CallableShape::Union(parts) => {
                for part in parts.iter_mut() {
                    part.restrict_to_closure();
                }
                self.ty = parts
                    .iter()
                    .map(|part| part.ty.clone())
                    .reduce(super::symbols::union)
                    .unwrap_or_default();
            }
            CallableShape::Unspecified => {}
        }
    }

    pub(crate) fn rejects_callable(
        &self,
        index: &WorkspaceIndex,
        ty: &TypeRef,
        compare: &mut impl FnMut(&CallableContract) -> bool,
    ) -> bool {
        match &self.shape {
            CallableShape::Unspecified => contract_slot_mismatch(index, ty, &self.ty, 0),
            CallableShape::Signature(contract) => compare(contract),
            CallableShape::Union(parts) => parts
                .iter()
                .all(|part| part.rejects_callable(index, ty, compare)),
        }
    }

    pub(crate) fn can_refine(ty: &TypeRef) -> bool {
        ty.alternatives().iter().any(|part| {
            matches!(
                part,
                TypeRef::Unknown | TypeRef::Scalar("callable" | "mixed" | "object")
            ) || is_closure(part)
        })
    }

    pub(crate) fn describe(&self) -> String {
        match &self.shape {
            CallableShape::Unspecified => describe(&self.ty),
            CallableShape::Signature(contract) => {
                let params = contract
                    .params
                    .iter()
                    .map(|param| {
                        let reference = if param.by_ref { "&" } else { "" };
                        let rest = if param.variadic { "..." } else { "" };
                        let optional = if param.optional { "=" } else { "" };
                        format!("{reference}{rest}{}{optional}", param.slot.describe())
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let kind = if contract.closure_only {
                    "Closure"
                } else {
                    "callable"
                };
                format!("{kind}({params}): {}", contract.output.describe())
            }
            CallableShape::Union(parts) => parts
                .iter()
                .map(|part| {
                    let label = part.describe();
                    if matches!(part.shape, CallableShape::Signature(_)) {
                        format!("({label})")
                    } else {
                        label
                    }
                })
                .collect::<Vec<_>>()
                .join("|"),
        }
    }
}

impl CallableContract {
    pub(crate) fn required(&self) -> usize {
        self.params
            .iter()
            .rposition(|param| !param.optional && !param.variadic)
            .map_or(0, |position| position + 1)
    }

    pub(crate) fn parameter(&self, position: usize) -> Option<&CallableDocParam> {
        self.params
            .get(position)
            .or_else(|| self.params.last().filter(|param| param.variadic))
    }
}

/// Check the promised capabilities of a statically known callable type. Each
/// supplied alternative needs an accepting branch; a parameter reverses that
/// direction because its caller supplies the arguments.
pub(crate) fn nested_callable_mismatch(
    index: &WorkspaceIndex,
    given: &CallableSlot,
    expected: &CallableSlot,
) -> bool {
    if !given.has_signature() || !expected.has_signature() {
        return false;
    }
    let mut remaining = 512;
    callable_slot_mismatch(index, given, expected, &mut remaining)
}

fn callable_slot_mismatch(
    index: &WorkspaceIndex,
    given: &CallableSlot,
    expected: &CallableSlot,
    remaining: &mut usize,
) -> bool {
    let Some(next) = remaining.checked_sub(1) else {
        return false;
    };
    *remaining = next;
    match (&given.shape, &expected.shape) {
        (CallableShape::Union(parts), _) => parts
            .iter()
            .any(|part| callable_slot_mismatch(index, part, expected, remaining)),
        (_, CallableShape::Union(parts)) => parts
            .iter()
            .all(|part| callable_slot_mismatch(index, given, part, remaining)),
        (CallableShape::Signature(given), CallableShape::Signature(expected)) => {
            (expected.closure_only && !given.closure_only)
                || given.required() > expected.required()
                || (0..given.params.len().max(expected.params.len())).any(|position| {
                    given
                        .parameter(position)
                        .zip(expected.parameter(position))
                        .is_some_and(|(param, input)| {
                            (param.by_ref && !input.by_ref)
                                || callable_slot_mismatch(
                                    index,
                                    &input.slot,
                                    &param.slot,
                                    remaining,
                                )
                        })
                })
                || (!matches!(expected.output.ty, TypeRef::Scalar("void"))
                    && callable_slot_mismatch(index, &given.output, &expected.output, remaining))
        }
        _ => given.ty.alternatives().iter().any(|part| {
            contract_slot_mismatch(index, part, &expected.ty, 0)
                || callable_type_coverage_gap(index, part, &expected.ty)
        }),
    }
}

struct CallableContractScope<'a> {
    index: &'a WorkspaceIndex,
    ctx: &'a NsContext,
    receiver: Option<&'a TypeRef>,
    bindings: &'a [(String, TypeRef)],
    owner: Option<&'a str>,
}

fn normalize_callable_class_strings(ty: &mut TypeRef) {
    match ty {
        TypeRef::Generic(base, args) => {
            // The general PHPDoc parser retains generic class-string
            // arguments for template binding. A concrete signature compares
            // them as constrained strings, not as generic object types.
            if matches!(base.as_ref(), TypeRef::Class(name) if name == "class-string")
                && let [TypeRef::Class(class)] = args.as_slice()
            {
                *ty = TypeRef::ClassString(class.clone());
            } else {
                for arg in args {
                    normalize_callable_class_strings(arg);
                }
            }
        }
        TypeRef::Union(parts) | TypeRef::Intersection(parts) => {
            for part in parts {
                normalize_callable_class_strings(part);
            }
        }
        TypeRef::ArrayShape(fields, _) => {
            for field in fields {
                normalize_callable_class_strings(&mut field.ty);
            }
        }
        _ => {}
    }
}

impl CallableContractScope<'_> {
    fn contract(
        &self,
        annotation: &CallableAnnotation<'_>,
        signature: CallableSignature<'_>,
        remaining: &mut usize,
    ) -> CallableContract {
        CallableContract {
            params: signature
                .parameters
                .iter()
                .map(|param| CallableDocParam {
                    name: param.name.unwrap_or_default().to_owned(),
                    slot: self.slot(annotation, param.text, remaining),
                    by_ref: param.by_ref,
                    variadic: param.variadic,
                    optional: param.optional,
                })
                .collect(),
            output: signature.output.map_or_else(
                || CallableSlot::plain(TypeRef::Unknown),
                |text| self.slot(annotation, text, remaining),
            ),
            closure_only: signature.closure_only,
        }
    }

    fn slot(
        &self,
        annotation: &CallableAnnotation<'_>,
        text: &str,
        remaining: &mut usize,
    ) -> CallableSlot {
        let text = text.trim();
        let plain = || {
            let mut ty = annotation.parameter_type(
                self.index,
                text,
                self.ctx,
                self.receiver,
                self.bindings,
                self.owner,
            );
            normalize_callable_class_strings(&mut ty);
            ty
        };
        let Some(next) = remaining.checked_sub(1) else {
            return CallableSlot::plain(plain());
        };
        *remaining = next;
        if let Some(signature) = callable_signature(text) {
            return self.signature_slot(annotation, signature, remaining);
        }
        if text.starts_with('(')
            && docblock::top_level(text)
                .find(|&(_, byte)| byte == b')')
                .is_some_and(|(offset, _)| offset + 1 == text.len())
        {
            return self.slot(annotation, &text[1..text.len() - 1], remaining);
        }
        if let Some(alias) = annotation
            .aliases
            .and_then(|aliases| aliases.callable_alias(text))
            && let Some(signature) = callable_signature(&alias.text)
        {
            return self.signature_slot(&alias, signature, remaining);
        }
        let parts = if let Some(inner) = text.strip_prefix('?') {
            Some(vec![inner, "null"])
        } else {
            split_top(text, '|')
        };
        if let Some(parts) = parts {
            let slots: Vec<_> = parts
                .into_iter()
                .map(|part| self.slot(annotation, part, remaining))
                .collect();
            if slots.iter().any(CallableSlot::has_signature) {
                return CallableSlot {
                    ty: plain(),
                    shape: CallableShape::Union(slots),
                };
            }
        }
        CallableSlot::plain(plain())
    }

    fn signature_slot(
        &self,
        annotation: &CallableAnnotation<'_>,
        signature: CallableSignature<'_>,
        remaining: &mut usize,
    ) -> CallableSlot {
        let ty = if signature.closure_only {
            TypeRef::Class("Closure".into())
        } else {
            TypeRef::Scalar("callable")
        };
        CallableSlot {
            ty,
            shape: CallableShape::Signature(Box::new(
                self.contract(annotation, signature, remaining),
            )),
        }
    }
}

pub(crate) fn documented_callable_slot<'a>(
    index: &'a WorkspaceIndex,
    text: &'a str,
    aliases: Option<ClassTypeAliases<'a>>,
    ctx: &NsContext,
    receiver: Option<&TypeRef>,
    bindings: &[(String, TypeRef)],
    owner: Option<&str>,
) -> Option<CallableSlot> {
    let slot = callable_doc_slot(index, text, aliases, ctx, receiver, bindings, owner);
    slot.has_signature().then_some(slot)
}

pub(crate) fn callable_doc_slot<'a>(
    index: &'a WorkspaceIndex,
    text: &'a str,
    aliases: Option<ClassTypeAliases<'a>>,
    ctx: &NsContext,
    receiver: Option<&TypeRef>,
    bindings: &[(String, TypeRef)],
    owner: Option<&str>,
) -> CallableSlot {
    let annotation = CallableAnnotation {
        text: Cow::Borrowed(text),
        aliases,
        aliased: false,
    };
    let scope = CallableContractScope {
        index,
        ctx,
        receiver,
        bindings,
        owner,
    };
    scope.slot(&annotation, text, &mut 64)
}

pub(crate) fn documented_callable_contract<'a>(
    index: &'a WorkspaceIndex,
    text: &'a str,
    aliases: Option<ClassTypeAliases<'a>>,
    ctx: &NsContext,
    receiver: Option<&TypeRef>,
    bindings: &[(String, TypeRef)],
    owner: Option<&str>,
) -> Option<CallableContract> {
    if callable_signature(text).is_none()
        && let Some(alternatives) = split_top(text, '|')
        && alternatives
            .iter()
            .filter(|part| part.trim() != "null")
            .count()
            > 1
    {
        // Another annotation branch could accept the same value.
        return None;
    }
    let annotation = CallableAnnotation::new(text, aliases)?;
    let signature = callable_parts(&annotation.text)?;
    let scope = CallableContractScope {
        index,
        ctx,
        receiver,
        bindings,
        owner,
    };
    Some(scope.contract(&annotation, signature, &mut 64))
}

fn callable_parameter(text: &str) -> CallableParameter<'_> {
    let text = text.trim();
    let optional = text.ends_with('=');
    let text = text.strip_suffix('=').unwrap_or(text).trim_end();
    let mut variadic = false;
    let mut ty = text;
    let mut name = None;
    let mut by_ref = false;
    // Strip a top-level variable name and its reference marker. Nested
    // callable signatures and array shape fields can contain whitespace.
    if let Some(parts) = split_top(text, ' ')
        && let Some(token) = parts.last()
        && token
            .trim_start_matches('&')
            .trim_start_matches("...")
            .starts_with('$')
    {
        let prefix = text[..text.len() - token.len()].trim_end();
        variadic = token.contains("...") || prefix.ends_with("...");
        name = token.split_once('$').map(|(_, name)| name);
        by_ref = token.starts_with('&') || prefix.trim_end_matches("...").trim_end().ends_with('&');
        ty = prefix
            .trim_end_matches("...")
            .trim_end()
            .trim_end_matches('&')
            .trim_end();
    }
    if let Some(rest) = ty.strip_prefix("...").or_else(|| ty.strip_suffix("...")) {
        variadic = true;
        ty = rest.trim();
    }
    CallableParameter {
        text: ty,
        variadic,
        name,
        by_ref,
        optional,
    }
}

struct CallableSignature<'a> {
    parameters: Vec<CallableParameter<'a>>,
    output: Option<&'a str>,
    closure_only: bool,
}

fn callable_parts(text: &str) -> Option<CallableSignature<'_>> {
    let text = text.trim();
    if let Some(signature) = callable_signature(text) {
        return Some(signature);
    }
    // Parentheses separate a callable alternative from its own return union.
    let mut signatures = split_top(text, '|')
        .unwrap_or_else(|| vec![text])
        .into_iter()
        .filter_map(|part| {
            let part = part.trim();
            let signature = part
                .strip_prefix('(')
                .and_then(|inner| inner.strip_suffix(')'));
            callable_signature(signature.unwrap_or(part))
        });
    let signature = signatures.next()?;
    signatures.next().is_none().then_some(signature)
}

fn callable_signature(text: &str) -> Option<CallableSignature<'_>> {
    let text = text.trim();
    let open = text.find('(')?;
    let kind = &text[..open];
    if !matches!(kind, "callable" | "\\Closure" | "Closure") {
        return None;
    }
    let (close, _) = docblock::top_level(text).find(|(_, byte)| *byte == b')')?;
    let tail = text[close + 1..].trim();
    let output = if tail.is_empty() {
        None
    } else {
        Some(tail.strip_prefix(':')?.trim())
    };
    let params = text[open + 1..close].trim();
    Some(CallableSignature {
        parameters: if params.is_empty() {
            Vec::new()
        } else {
            split_top(params, ',')
                .unwrap_or_else(|| vec![params])
                .into_iter()
                .map(callable_parameter)
                .collect()
        },
        output,
        closure_only: kind != "callable",
    })
}

/// The class a type denotes for member lookup: the class itself, or the first
/// class in a nullable/union type.
pub fn class_of(ty: &TypeRef) -> Option<String> {
    match ty {
        TypeRef::Class(class) => Some(class.clone()),
        TypeRef::Generic(base, _) => class_of(base),
        TypeRef::Union(parts) | TypeRef::Intersection(parts) => parts.iter().find_map(class_of),
        TypeRef::Unknown
        | TypeRef::Constant(..)
        | TypeRef::FunctionReturn(..)
        | TypeRef::MethodReturn(..)
        | TypeRef::CallableReturn(..)
        | TypeRef::NullsafeChain(..)
        | TypeRef::Narrowed(..)
        | TypeRef::PropertyRead(..)
        | TypeRef::ArrayElement(..)
        | TypeRef::CallbackParameter(..)
        | TypeRef::LocalDocAlias(..)
        | TypeRef::CallOutput(..)
        | TypeRef::AssertedMember(..)
        | TypeRef::DynamicClass(..)
        | TypeRef::Iteration(..)
        | TypeRef::ArrayShape(..)
        | TypeRef::KeyOf(..)
        | TypeRef::ValueOf(..)
        | TypeRef::OffsetType(..)
        | TypeRef::ClassString(_)
        | TypeRef::Scalar(_)
        | TypeRef::IntegerArgument(_)
        | TypeRef::StringLiteral(_) => None,
    }
}

/// The class of `$var` as visible at `at`: the last assignment written before
/// it, else the declared parameter type. `u32::MAX` asks for "any position".
pub fn infer_var_class_at(
    index: Option<&WorkspaceIndex>,
    analysis: &FileAnalysis,
    function: Option<usize>,
    var: &str,
    at: u32,
) -> Option<String> {
    class_of(&infer_var_type_at(index, analysis, function, var, at)?)
}

pub(crate) fn infer_var_type_at(
    index: Option<&WorkspaceIndex>,
    analysis: &FileAnalysis,
    function: Option<usize>,
    var: &str,
    at: u32,
) -> Option<TypeRef> {
    let last = analysis
        .assignments
        .iter()
        .rfind(|assign| assign.function == function && assign.var == var && assign.at <= at);
    if let Some(assign) = last {
        return match index {
            Some(index) => Some(resolve_value(index, &assign.ty)),
            None => Some(assign.ty.clone()),
        };
    }
    parameter_class(&analysis.decls, &analysis.contexts, function, var).map(TypeRef::Class)
}

fn parameter_class(
    decls: &[Decl],
    contexts: &[NsContext],
    function: Option<usize>,
    var: &str,
) -> Option<String> {
    let decl = function.and_then(|index| decls.get(index))?;
    let ctx = contexts.get(decl.ctx as usize)?;
    let param = decl.params.iter().find(|param| param.name == var)?;
    param
        .type_text
        .as_deref()
        .and_then(|text| class_from_type_text(text, ctx))
}

/// The class of `$var`, flow-insensitively: the last assignment in the file.
pub fn infer_var_class(
    analysis: &FileAnalysis,
    function: Option<usize>,
    var: &str,
) -> Option<String> {
    infer_var_class_at(None, analysis, function, var, u32::MAX)
}

/// The class denoted by a documented type, e.g. a docblock `@var`.
pub fn doc_class(
    analysis: &FileAnalysis,
    doc: &crate::analysis::docblock::DocBlock,
    var: &str,
) -> Option<String> {
    let ctx = analysis.contexts.first()?;
    let from_param = doc
        .params
        .iter()
        .find(|param| param.name == var)
        .and_then(|param| class_from_type_text(&param.type_text, ctx));
    from_param.or_else(|| {
        doc.var
            .as_deref()
            .and_then(|text| class_from_type_text(text, ctx))
    })
}

/// Resolves `self`, `static`, `parent` and `$this` through the enclosing class.
pub fn receiver_class(
    analysis: &FileAnalysis,
    receiver: &super::Receiver,
    enclosing_class: Option<&str>,
) -> Option<String> {
    match receiver {
        super::Receiver::This | super::Receiver::SelfType => enclosing_class.map(str::to_owned),
        super::Receiver::Parent => {
            let child = enclosing_class?.to_lowercase();
            analysis
                .heritage
                .iter()
                .find(|edge| edge.child == child && edge.kind == super::HeritageKind::Extends)
                .map(|edge| edge.parent.clone())
        }
        super::Receiver::Class(class) | super::Receiver::New(class) => Some(class.to_string()),
        super::Receiver::Value(ty) => class_of(&ty.as_type()),
        super::Receiver::Unknown => None,
    }
}

/// Trait/interface/class names for `Foo` written at `ctx`.
pub fn class_text(analysis: &FileAnalysis, name: &php_ast::Name, ctx: u32) -> String {
    analysis
        .contexts
        .get(ctx as usize)
        .map(|context| context.class_name(name))
        .unwrap_or_else(|| name_text(name).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    #[test]
    fn conditional_domains_distinguish_disjoint_types_from_overlapping_types() {
        let index = WorkspaceIndex::new();
        let ctx = NsContext::new(String::new());
        let disjoint = |actual, expected| {
            let actual = parse_type_text(actual, &ctx, None, None);
            let expected = parse_type_text(expected, &ctx, None, None);
            conditional_domains_disjoint(&index, &actual, &expected)
        };
        assert!(disjoint("\\Closure", "(array|string)"));
        assert!(disjoint("int", "\\UnitEnum"));
        assert!(disjoint("array{label: int}", "object"));
        assert!(!disjoint("iterable", "\\Traversable"));
        assert!(!disjoint("array<int>", "array<string>"));
    }

    #[test]
    fn type_text_shapes() {
        let ctx = NsContext::new("App".into());
        assert_eq!(
            class_from_type_text("Foo", &ctx).as_deref(),
            Some("App\\Foo")
        );
        assert_eq!(class_from_type_text("?\\Foo", &ctx).as_deref(), Some("Foo"));
        assert_eq!(class_from_type_text("int", &ctx), None);
        assert_eq!(class_from_type_text("Foo|Bar", &ctx), None);
        assert_eq!(class_from_type_text("array<Foo>", &ctx), None);
        assert_eq!(class_from_type_text("Foo[]", &ctx), None);
    }

    #[test]
    fn type_text_parses_unions_intersections_and_self() {
        let ctx = NsContext::new("App".into());
        let null = TypeRef::Scalar("null");
        assert_eq!(
            parse_type_text("?\\Foo", &ctx, None, None),
            TypeRef::Union(vec![TypeRef::Class("Foo".into()), null.clone()])
        );
        assert_eq!(
            parse_type_text("(A&B)|null", &ctx, None, None),
            TypeRef::Union(vec![
                TypeRef::Intersection(vec![
                    TypeRef::Class("App\\A".into()),
                    TypeRef::Class("App\\B".into()),
                ]),
                null,
            ])
        );
        assert_eq!(
            parse_type_text("self", &ctx, Some("App\\Service"), None),
            TypeRef::Class("App\\Service".into())
        );
        assert_eq!(
            parse_type_text("parent", &ctx, Some("App\\Service"), Some("App\\Base")),
            TypeRef::Class("App\\Base".into())
        );
        assert_eq!(
            describe(&parse_type_text("?\\Foo", &ctx, None, None)),
            "?Foo"
        );
        assert_eq!(
            describe(&parse_type_text("(A&B)|null", &ctx, None, None)),
            "(App\\A&App\\B)|null"
        );
    }

    #[test]
    fn qualified_declarations_keep_their_kind() {
        let ctx = NsContext::new("App".into());
        let ast = php_ast::Type::Named(php_ast::Name {
            kind: php_ast::NameKind::FullyQualified,
            text: b"JsonSerializable".to_vec(),
            span: Span::default(),
        });
        assert_eq!(
            type_ref_from_ast(&ast, &ctx, None, None),
            TypeRef::Class("JsonSerializable".into())
        );
        let text = crate::analysis::symbols::render_type(&ast);
        assert_eq!(text, "\\JsonSerializable");
        assert_eq!(
            parse_type_text(&text, &ctx, None, None),
            TypeRef::Class("JsonSerializable".into())
        );
    }

    #[test]
    fn parameters_and_assignments() {
        let analysis = analyze(
            br#"<?php
namespace App;
class Service {}
function make(Service $a, $b) {
    $b = new Service();
    $a->run();
    $b->run();
}
"#,
            true,
        );
        let function = analysis
            .decls
            .iter()
            .position(|decl| decl.name == "make")
            .unwrap();
        assert_eq!(
            infer_var_class(&analysis, Some(function), "a").as_deref(),
            Some("App\\Service")
        );
        assert_eq!(
            infer_var_class(&analysis, Some(function), "b").as_deref(),
            Some("App\\Service")
        );
        assert_eq!(infer_var_class(&analysis, Some(function), "c"), None);
    }
}
