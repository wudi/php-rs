//! `textDocument/references` and `textDocument/documentHighlight`.
//!
//! Both features share one symbol identity: the cursor's declaration or
//! reference resolves to an FQN or declaration location. Candidates retrieved
//! from the index or open documents are checked against that identity.
//! Closed files only expose the data kept in [`FileIndex`]; open documents use
//! the full analysis, which adds local variables and assignment-based receiver
//! inference.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    DocumentHighlight, DocumentHighlightKind, DocumentHighlightParams, Location, Position, Range,
    ReferenceParams, request as r,
};
use php_ast::Span;

use crate::analysis::index::{
    CallReceiver, DeclLocation, FileIndex, IndexedCall, IndexedCallId, ReferenceKind,
    ReferenceRanges,
};
use crate::analysis::resolve::{self, NsContext};
use crate::analysis::types;
use crate::analysis::{
    DeclKind, FileAnalysis, MemberKind, MemberRef, NameRef, Receiver, RefKind, TraitAlias,
    TraitMethodRule, VarOccurrence,
};
use crate::features::{cancelled, null, ok, params, util};
use crate::server::Server;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::References::METHOD => {
            let Some(params) = params::<ReferenceParams>(request) else {
                return Some(null(request));
            };
            let position = &params.text_document_position;
            let Some(path) = server.path_for(&position.text_document.uri) else {
                return Some(null(request));
            };
            let target = if let Some(document) = server.documents.get(&path) {
                reference_target_at(server, &path, document.offset(position.position))
            } else {
                indexed_target_at(server, &path, position.position).map(|(target, _)| target)
            };
            let Some(target) = target else {
                return Some(null(request));
            };
            let hits = find(server, &target, params.context.include_declaration, false);
            if server.is_cancelled() {
                return Some(cancelled(request));
            }
            Some(ok(request, Some(locations(server, &hits))))
        }
        r::DocumentHighlightRequest::METHOD => {
            let Some(params) = params::<DocumentHighlightParams>(request) else {
                return Some(null(request));
            };
            let Some((path, offset)) = cursor(server, &params.text_document_position_params) else {
                return Some(null(request));
            };
            let Some(target) = reference_target_at(server, &path, offset) else {
                return Some(null(request));
            };
            let marks = highlights(server, &path, &target);
            if server.is_cancelled() {
                return Some(cancelled(request));
            }
            Some(ok(request, Some(marks)))
        }
        _ => None,
    }
}

/// The path and byte offset a position request points at.
pub(crate) fn cursor(
    server: &Server,
    position: &lsp_types::TextDocumentPositionParams,
) -> Option<(PathBuf, usize)> {
    let path = server.path_for(&position.text_document.uri)?;
    let document = server.documents.get(&path)?;
    Some((path, document.offset(position.position)))
}

/// A symbol resolved to a stable identity across files.
#[derive(Clone, Debug)]
pub(crate) enum Target {
    /// class / interface / trait / enum FQN
    Class(String),
    /// function FQN
    Function(String),
    /// constant FQN (case sensitive)
    Const(String),
    /// a declaration found in a project file
    Member {
        location: DeclLocation,
        kind: MemberKind,
    },
    TraitAlias(TraitAliasTarget),
    /// a member declared by an internal class
    BuiltinMember {
        class: String,
        kind: MemberKind,
        name: String,
    },
    /// a local variable binding (scope index) in one open file
    Variable {
        path: PathBuf,
        binding: usize,
        name: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TraitAliasTarget {
    pub path: PathBuf,
    pub owner: String,
    pub name: String,
    pub span: Span,
}

/// One matched occurrence.
pub(crate) struct Hit {
    pub path: PathBuf,
    pub span: Span,
    pub range: Option<Range>,
    pub write: bool,
    pub declaration: bool,
}

fn declaration_target(path: &Path, index: usize, decl: &crate::analysis::Decl) -> Option<Target> {
    Some(match decl.kind {
        DeclKind::Class | DeclKind::Interface | DeclKind::Trait | DeclKind::Enum => {
            Target::Class(decl.fqn.clone())
        }
        DeclKind::Function => Target::Function(decl.fqn.clone()),
        DeclKind::Constant => Target::Const(decl.fqn.clone()),
        kind => Target::Member {
            location: DeclLocation {
                path: path.to_owned(),
                index,
            },
            kind: member_kind(kind)?,
        },
    })
}

pub(crate) enum IndexedSymbol<'a> {
    Alias(&'a TraitAlias),
    Member(&'a MemberRef),
    Declaration(usize, &'a crate::analysis::Decl),
    Name(&'a NameRef),
}

impl IndexedSymbol<'_> {
    fn span(&self) -> Span {
        match self {
            Self::Alias(alias) => alias.span,
            Self::Member(reference) => reference.span,
            Self::Declaration(_, decl) => decl.name_span,
            Self::Name(reference) => reference.name.span,
        }
    }

    pub(super) fn target(
        &self,
        server: &Server,
        file: &FileIndex,
        aliases: bool,
    ) -> Option<Target> {
        match self {
            Self::Alias(alias) if aliases => Some(trait_alias_target(&file.path, alias)),
            Self::Alias(alias) => method_target(
                server,
                crate::analysis::methods::lookup(&server.index, &alias.owner, &alias.name),
                false,
            ),
            Self::Member(reference) if aliases => {
                reference_member_identity(server, &file.path, reference)
            }
            Self::Member(reference) => {
                if let Some(resolved) = adaptation_source(server, &file.path, reference) {
                    method_target(server, resolved, false)
                } else {
                    resolve_member(server, reference)
                }
            }
            Self::Declaration(index, decl) => declaration_target(&file.path, *index, decl),
            Self::Name(reference) => name_ref_target(server, &file.contexts, reference),
        }
    }
}

pub(crate) fn indexed_symbol_at(
    file: &FileIndex,
    position: Position,
    references_first: bool,
) -> Option<IndexedSymbol<'_>> {
    let contains = |range: Range| range.start <= position && position < range.end;
    if let Some(&(span, _)) = file.alias_ranges.iter().find(|(_, range)| contains(*range)) {
        let alias = file
            .trait_method_rules
            .values()
            .flatten()
            .find_map(|rule| match rule {
                TraitMethodRule::Alias(alias) if alias.span == span => Some(alias),
                _ => None,
            })?;
        return Some(IndexedSymbol::Alias(alias));
    }
    let declaration = || {
        let index = file.declaration_at(position)?;
        Some(IndexedSymbol::Declaration(index, file.decls.get(index)?))
    };
    let member = || {
        file.member_refs
            .get(file.reference_at(position, true)?)
            .map(IndexedSymbol::Member)
    };
    let symbol = if references_first {
        member().or_else(declaration)
    } else {
        declaration().or_else(member)
    };
    symbol.or_else(|| {
        file.name_refs
            .get(file.reference_at(position, false)?)
            .map(IndexedSymbol::Name)
    })
}

/// Looks up a saved origin using only the ranges and symbols published by
/// the background index. Local variables require an open document.
pub(crate) fn indexed_target_at(
    server: &Server,
    path: &Path,
    position: Position,
) -> Option<(Target, Span)> {
    let file = server.index.file(path)?;
    if !file.matches_disk() {
        return None;
    }
    let symbol = indexed_symbol_at(file, position, true)?;
    Some((symbol.target(server, file, true)?, symbol.span()))
}

/// Resolves the symbol under the cursor, in PHP's order: a declaration name,
/// then a member access, then a named reference, then a local variable.
pub(crate) fn target_at(server: &Server, path: &Path, offset: usize) -> Option<Target> {
    let analysis = server.analyses.get(path)?;
    if let Some(index) = util::decl_at(analysis, offset) {
        return declaration_target(path, index, analysis.decls.get(index)?);
    }
    if let Some(reference) = util::member_ref_at(analysis, offset) {
        if let Some(resolved) = adaptation_source(server, path, reference) {
            return method_target(server, resolved, false);
        }
        return resolve_member(server, reference);
    }
    if let Some(reference) = util::name_ref_at(analysis, offset) {
        return name_ref_target(server, &analysis.contexts, reference);
    }
    if let Some(var) = util::var_at(analysis, offset) {
        return variable_target(path, analysis, var);
    }
    None
}

pub(crate) fn reference_target_at(server: &Server, path: &Path, offset: usize) -> Option<Target> {
    let analysis = server.analyses.get(path)?;
    if let Some(alias) =
        analysis
            .trait_method_rules
            .values()
            .flatten()
            .find_map(|rule| match rule {
                TraitMethodRule::Alias(alias) if util::contains(alias.span, offset) => Some(alias),
                _ => None,
            })
    {
        return Some(trait_alias_target(path, alias));
    }
    if let Some(reference) = util::member_ref_at(analysis, offset) {
        return reference_member_identity(server, path, reference);
    }
    target_at(server, path, offset)
}

fn trait_alias_target(path: &Path, alias: &TraitAlias) -> Target {
    Target::TraitAlias(TraitAliasTarget {
        path: path.to_owned(),
        owner: alias.owner.clone(),
        name: alias.name.clone(),
        span: alias.span,
    })
}

fn adaptation_source<'a>(
    server: &'a Server,
    path: &Path,
    reference: &MemberRef,
) -> Option<crate::analysis::methods::MethodLookup<'a>> {
    if reference.kind != MemberKind::Method || !matches!(reference.receiver, Receiver::Class(_)) {
        return None;
    }
    let rules = &server.index.file(path)?.trait_method_rules;
    if rules.is_empty() {
        return None;
    }
    let owner = reference.enclosing_class.as_deref()?.to_lowercase();
    let (source, method) = rules.get(&owner)?.iter().find_map(|rule| match rule {
        TraitMethodRule::Alias(alias) if alias.method_span == reference.span => {
            Some((alias.source.as_deref(), alias.method.as_str()))
        }
        TraitMethodRule::Visibility {
            source,
            method,
            method_span,
            ..
        } if *method_span == reference.span => Some((source.as_deref(), method.as_str())),
        _ => None,
    })?;
    Some(crate::analysis::methods::lookup_trait_source(
        &server.index,
        &owner,
        source,
        method,
    ))
}

fn reference_member_identity(
    server: &Server,
    path: &Path,
    reference: &MemberRef,
) -> Option<Target> {
    if let Some(resolved) = adaptation_source(server, path, reference) {
        return method_target(server, resolved, true);
    }
    let receiver = method_receiver_for_ref(server, reference)?;
    member_on_receiver_with_aliases(server, &receiver, reference.kind, &reference.name, true)
}

fn member_kind(kind: DeclKind) -> Option<MemberKind> {
    match kind {
        DeclKind::Method => Some(MemberKind::Method),
        DeclKind::Property => Some(MemberKind::Property),
        DeclKind::ClassConst | DeclKind::EnumCase => Some(MemberKind::ClassConst),
        _ => None,
    }
}

fn name_ref_target(server: &Server, contexts: &[NsContext], reference: &NameRef) -> Option<Target> {
    let context = contexts.get(reference.ctx as usize)?;
    match reference.kind {
        RefKind::Class => {
            let fqn = context.class_name(&reference.name);
            if server.index.canonical_class(&fqn) != fqn {
                // Keep alias spelling as the reference identity. Definition
                // still follows the alias through the class index.
                return Some(Target::Class(fqn));
            }
            let resolved = declared_fqn(server, &server.index.class_decls(&fqn)).unwrap_or(fqn);
            Some(Target::Class(resolved))
        }
        RefKind::Function => {
            let name = selected_name(server, context, reference)?;
            let fqn = declared_fqn(server, &server.index.function_decls(&name)).unwrap_or(name);
            Some(Target::Function(fqn))
        }
        RefKind::Const => {
            let name = selected_name(server, context, reference)?;
            let fqn = declared_fqn(server, &server.index.constant_decls(&name)).unwrap_or(name);
            Some(Target::Const(fqn))
        }
    }
}

fn declared_fqn(server: &Server, locations: &[DeclLocation]) -> Option<String> {
    locations
        .first()
        .and_then(|location| server.index.decl(location))
        .map(|decl| decl.fqn.clone())
}

fn variable_target(path: &Path, analysis: &FileAnalysis, var: &VarOccurrence) -> Option<Target> {
    if !renameable_var(&var.name) {
        return None;
    }
    let binding = resolve::binding_scope(&analysis.scopes, var.scope, &var.name);
    Some(Target::Variable {
        path: path.to_path_buf(),
        binding,
        name: var.name.clone(),
    })
}

pub(super) struct LocalBinding<'a> {
    pub(super) analysis: &'a FileAnalysis,
    pub(super) origin: &'a VarOccurrence,
    pub(super) scope: usize,
}

impl<'a> LocalBinding<'a> {
    pub(super) fn at(analysis: &'a FileAnalysis, offset: usize) -> Option<Self> {
        let origin = util::var_at(analysis, offset)?;
        if !renameable_var(&origin.name) {
            return None;
        }
        let scope = resolve::binding_scope(&analysis.scopes, origin.scope, &origin.name);
        Some(Self {
            analysis,
            origin,
            scope,
        })
    }

    fn declaration_index(&self) -> Option<usize> {
        var_declaration(self.analysis, self.scope, &self.origin.name)
    }

    pub(super) fn occurrences(&self) -> impl Iterator<Item = (usize, &VarOccurrence)> {
        binding_occurrences(self.analysis, self.scope, &self.origin.name)
    }
}

fn binding_occurrences<'a>(
    analysis: &'a FileAnalysis,
    binding: usize,
    name: &'a str,
) -> impl Iterator<Item = (usize, &'a VarOccurrence)> {
    analysis.vars.iter().enumerate().filter(move |(_, var)| {
        var.name == name && resolve::binding_scope(&analysis.scopes, var.scope, name) == binding
    })
}

pub(crate) fn closed_local_response(
    server: &Server,
    request: &Request,
    snapshot: &crate::server::closed_navigation::Snapshot,
    path: &Path,
    offset: usize,
) -> Option<Response> {
    let local = LocalBinding::at(&snapshot.analysis, offset)?;
    let uri = server.uri_for(path)?;
    match request.method.as_str() {
        r::References::METHOD => {
            let include_declaration = params::<ReferenceParams>(request)?
                .context
                .include_declaration;
            let hits = local_references(server, path, &local, include_declaration, |span| {
                snapshot.range(span)
            });
            Some(ok(request, locations(server, &hits)))
        }
        r::GotoDefinition::METHOD | r::GotoDeclaration::METHOD => {
            let var = local.analysis.vars.get(local.declaration_index()?)?;
            Some(ok(request, Location::new(uri, snapshot.range(var.span))))
        }
        r::PrepareRenameRequest::METHOD | r::Rename::METHOD => {
            super::rename::closed_local_response(server, request, snapshot, path, uri, local)
        }
        _ => None,
    }
}

pub(super) fn local_references(
    server: &Server,
    path: &Path,
    local: &LocalBinding<'_>,
    include_declaration: bool,
    range: impl Fn(Span) -> Range,
) -> Vec<Hit> {
    let declaration = local.declaration_index();
    let mut hits: Vec<_> = local
        .occurrences()
        .filter(|(index, _)| include_declaration || Some(*index) != declaration)
        .map(|(index, var)| Hit {
            path: path.to_owned(),
            span: var.span,
            range: Some(range(var.span)),
            write: var.write,
            declaration: Some(index) == declaration,
        })
        .collect();
    hits.extend(super::rename::parameter_call_references(
        server, path, local, false, range,
    ));
    hits
}

/// `$this` and superglobals are not renameable and have no declaration.
pub(crate) fn renameable_var(name: &str) -> bool {
    name != "this" && !is_superglobal(name)
}

fn is_superglobal(name: &str) -> bool {
    matches!(
        name,
        "GLOBALS"
            | "_SERVER"
            | "_GET"
            | "_POST"
            | "_FILES"
            | "_COOKIE"
            | "_SESSION"
            | "_REQUEST"
            | "_ENV"
            | "argv"
            | "argc"
            | "http_response_header"
            | "php_errormsg"
    )
}

/// The data both open analyses and indexed files can provide.
struct FileData<'a> {
    path: &'a Path,
    contexts: &'a [NsContext],
    name_refs: &'a [NameRef],
    member_refs: &'a [MemberRef],
    reference_ranges: Option<&'a ReferenceRanges>,
}

impl<'a> FileData<'a> {
    fn from_analysis(path: &'a Path, analysis: &'a FileAnalysis) -> Self {
        Self {
            path,
            contexts: &analysis.contexts,
            name_refs: &analysis.name_refs,
            member_refs: &analysis.member_refs,
            reference_ranges: None,
        }
    }

    fn from_index(file: &'a FileIndex) -> Self {
        Self {
            path: &file.path,
            contexts: &file.contexts,
            name_refs: &file.name_refs,
            member_refs: &file.member_refs,
            reference_ranges: Some(&file.reference_ranges),
        }
    }

    fn reference_hit(&self, span: Span, index: usize) -> Hit {
        Hit {
            path: self.path.to_path_buf(),
            span,
            range: self.reference_ranges.and_then(|ranges| ranges.get(index)),
            write: false,
            declaration: false,
        }
    }

    fn context(&self, ctx: u32) -> Option<&NsContext> {
        self.contexts.get(ctx as usize)
    }
}

/// Resolves a member access to the declaration it refers to, walking parents
/// and traits nearest-first.
pub(crate) fn resolve_member(server: &Server, reference: &MemberRef) -> Option<Target> {
    let receiver = method_receiver_for_ref(server, reference)?;
    member_on_receiver(server, &receiver, reference.kind, &reference.name)
}

pub(super) fn member_on_receiver(
    server: &Server,
    receiver: &types::TypeRef,
    kind: MemberKind,
    name: &str,
) -> Option<Target> {
    member_on_receiver_with_aliases(server, receiver, kind, name, false)
}

fn member_on_receiver_with_aliases(
    server: &Server,
    receiver: &types::TypeRef,
    kind: MemberKind,
    name: &str,
    aliases: bool,
) -> Option<Target> {
    if let types::TypeRef::Union(parts) = receiver {
        // A nullable branch has no method. All possible object branches must
        // agree before references and rename use one declaration identity.
        let mut candidates = parts
            .iter()
            .filter(|part| **part != types::TypeRef::Scalar("null"));
        let first =
            member_on_receiver_with_aliases(server, candidates.next()?, kind, name, aliases)?;
        return candidates
            .all(|part| {
                member_on_receiver_with_aliases(server, part, kind, name, aliases)
                    .is_some_and(|target| same_member(&first, &target))
            })
            .then_some(first);
    }
    let target = |class, member| match member {
        util::MemberTarget::Project(location) => Target::Member { location, kind },
        util::MemberTarget::Builtin(member) => Target::BuiltinMember {
            class,
            kind,
            name: member.name.to_owned(),
        },
    };
    if kind == MemberKind::Method {
        let sources = types::member_sources(&server.index, receiver);
        let (method, _) = types::method_from_sources(&server.index, &sources, name);
        return method_target(server, method, aliases);
    }
    let class = types::class_of(receiver)?.to_lowercase();
    // The receiver's own concrete declaration precedes ancestors and mixins.
    // Interface declarations are ordered after concrete owners and traits.
    if let Some(member) = util::member_target_in(server, &class, kind, name)
        && !server
            .index
            .class_entries(&class)
            .any(|(file, index)| file.decls[index].kind == DeclKind::Interface)
    {
        return Some(target(class, member));
    }
    types::member_sources(&server.index, receiver)
        .into_iter()
        .find_map(|(class, _)| {
            let member = util::member_target_in(server, &class, kind, name)?;
            Some(target(class, member))
        })
}

fn method_target(
    server: &Server,
    target: crate::analysis::methods::MethodLookup<'_>,
    aliases: bool,
) -> Option<Target> {
    use crate::analysis::methods::MethodLookup;
    let MethodLookup::Found(owner, method, binding) = target else {
        return None;
    };
    if aliases && let Some(alias) = binding.alias {
        let (file, _) = server.index.class_entries(&alias.owner).next()?;
        return Some(trait_alias_target(&file.path, alias));
    }
    Some(match util::method_member_target(method) {
        util::MemberTarget::Project(location) => Target::Member {
            location,
            kind: MemberKind::Method,
        },
        util::MemberTarget::Builtin(member) => Target::BuiltinMember {
            class: owner,
            kind: MemberKind::Method,
            name: member.name.to_owned(),
        },
    })
}

pub(super) fn method_receiver_for_ref(
    server: &Server,
    reference: &MemberRef,
) -> Option<types::TypeRef> {
    receiver_type(
        server,
        &reference.receiver,
        reference.enclosing_class.as_deref(),
    )
}

pub(super) fn receiver_type(
    server: &Server,
    receiver: &Receiver,
    enclosing_class: Option<&str>,
) -> Option<types::TypeRef> {
    use types::TypeRef;
    let class = match receiver {
        Receiver::This | Receiver::SelfType => enclosing_class.map(str::to_owned),
        Receiver::Parent => server.index.class_parent(enclosing_class?),
        Receiver::Class(class) | Receiver::New(class) => Some(class.to_string()),
        Receiver::Value(ty) => return Some(types::resolve_value(&server.index, &ty.as_type())),
        Receiver::Unknown => None,
    }?;
    Some(TypeRef::Class(class))
}

/// All occurrences of `target` in the workspace.
pub(crate) fn find(
    server: &Server,
    target: &Target,
    include_declaration: bool,
    include_vendor: bool,
) -> Vec<Hit> {
    let mut hits = find_occurrences(
        server,
        target,
        &HashSet::new(),
        include_declaration,
        include_vendor,
    );
    if let Target::Variable {
        path,
        binding,
        name,
    } = target
        && let Some(analysis) = server.analyses.get(path)
        && let Some((_, origin)) = binding_occurrences(analysis, *binding, name).next()
    {
        hits.extend(super::rename::parameter_call_references(
            server,
            path,
            &LocalBinding {
                analysis,
                origin,
                scope: *binding,
            },
            include_vendor,
            |span| server.range(path, span.start, span.end),
        ));
    }
    let location = match target {
        Target::Function(name) => types::selected_function(&server.index, &[name]),
        Target::Member {
            location,
            kind: MemberKind::Method,
        } => Some(location.clone()),
        _ => None,
    };
    if let Some(location) = location {
        for (file, call) in deferred_calls_to(server, &location) {
            if !include_vendor && file.vendor {
                continue;
            }
            hits.push(Hit {
                path: file.path.clone(),
                span: call.span,
                range: call.range,
                write: false,
                declaration: false,
            });
        }
    }
    hits
}

pub(crate) struct DeferredCallIndex {
    epoch: u64,
    callers: HashMap<DeclLocation, Vec<IndexedCallId>>,
}

pub(super) fn deferred_calls_to<'a>(
    server: &'a Server,
    location: &DeclLocation,
) -> Vec<(&'a FileIndex, IndexedCall<'a>)> {
    let epoch = server.index.epoch();
    if server
        .deferred_call_index
        .borrow()
        .as_ref()
        .is_none_or(|index| index.epoch != epoch)
    {
        let mut callers: HashMap<_, Vec<_>> = HashMap::new();
        for (ordinal, id) in server.index.deferred_call_ids().enumerate() {
            if ordinal % 64 == 0 {
                server.check_cancelled();
                if server.is_cancelled() {
                    return Vec::new();
                }
            }
            if let Some((_, call)) = server.index.call_by_id(id)
                && let CallReceiver::DeferredCallable(target) = call.receiver
            {
                for destination in indexed_callable_declarations(server, target, false) {
                    callers.entry(destination).or_default().push(id);
                }
            }
        }
        server
            .deferred_call_index
            .replace(Some(DeferredCallIndex { epoch, callers }));
    }
    let index = server.deferred_call_index.borrow();
    let mut calls = Vec::new();
    // The reverse index is derived from the snapshot. Only its candidates
    // need to recheck disk files, including the dependencies of the factory.
    for (ordinal, &id) in index
        .as_ref()
        .and_then(|index| index.callers.get(location))
        .into_iter()
        .flatten()
        .enumerate()
    {
        if ordinal % 64 == 0 {
            server.check_cancelled();
            if server.is_cancelled() {
                break;
            }
        }
        if let Some((file, call)) = server.index.call_by_id(id)
            && file.is_current()
            && let CallReceiver::DeferredCallable(target) = call.receiver
            && callable_declarations(server, target).contains(location)
        {
            calls.push((file, call));
        }
    }
    calls
}

/// Project declarations selected by an indirect call in the current index.
pub(super) fn callable_declarations(
    server: &Server,
    target: &types::CallbackResult,
) -> Vec<DeclLocation> {
    indexed_callable_declarations(server, target, true)
}

fn indexed_callable_declarations(
    server: &Server,
    target: &types::CallbackResult,
    verify_disk: bool,
) -> Vec<DeclLocation> {
    let mut locations = Vec::new();
    let resolved = if verify_disk {
        target.resolve_current_call_target(&server.index)
    } else {
        target.resolve_call_target(&server.index)
    };
    let Some(resolved) = resolved else {
        return locations;
    };
    resolved.visit_call_targets(&mut |target| {
        let location = match target {
            types::CallbackResult::FunctionCallable { candidates, .. } => {
                types::selected_function(&server.index, candidates)
            }
            types::CallbackResult::MethodCallable { receiver, name, .. } => {
                let receiver = types::resolve_value(&server.index, receiver);
                match member_on_receiver(server, &receiver, MemberKind::Method, name) {
                    Some(Target::Member { location, .. }) => Some(location),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(location) = location
            && (!verify_disk
                || server
                    .index
                    .file_for(&location)
                    .is_some_and(FileIndex::is_current))
            && !locations.contains(&location)
        {
            locations.push(location);
        }
    });
    locations
}

/// Collect references to a method and its same-name overrides in one pass.
pub(super) fn find_for_rename(
    server: &Server,
    target: &Target,
    overrides: &[DeclLocation],
) -> Vec<Hit> {
    let overrides = overrides.iter().collect();
    find_occurrences(server, target, &overrides, true, true)
}

fn find_occurrences(
    server: &Server,
    target: &Target,
    overrides: &HashSet<&DeclLocation>,
    include_declaration: bool,
    include_vendor: bool,
) -> Vec<Hit> {
    let mut hits = Vec::new();
    if let Target::Variable {
        path,
        binding,
        name,
    } = target
    {
        if let Some(analysis) = server.analyses.get(path) {
            let declaration = var_declaration(analysis, *binding, name);
            for (index, var) in binding_occurrences(analysis, *binding, name) {
                let is_declaration = declaration == Some(index);
                if is_declaration && !include_declaration {
                    continue;
                }
                hits.push(Hit {
                    path: path.clone(),
                    span: var.span,
                    range: None,
                    write: var.write,
                    declaration: is_declaration,
                });
            }
        }
        return hits;
    }

    if include_declaration {
        hits.extend(declaration_hits(server, target));
        for &location in overrides {
            if matches!(target, Target::Member { location: original, .. } if original == location) {
                continue;
            }
            hits.extend(decl_hits(server, std::slice::from_ref(location)));
        }
    }
    let member = match target {
        Target::Member { location, kind } => server
            .index
            .decl(location)
            .map(|decl| (*kind, decl.name.as_str())),
        Target::BuiltinMember { kind, name, .. } => Some((*kind, name.as_str())),
        Target::TraitAlias(alias) => Some((MemberKind::Method, alias.name.as_str())),
        _ => None,
    };
    let mut class_matches = HashMap::new();
    let mut scan = |file: &FileData| {
        if let Some((kind, name)) = member {
            for (index, reference) in
                file.member_refs
                    .iter()
                    .enumerate()
                    .filter(|(_, reference)| {
                        reference.kind == kind && member_name_eq(kind, &reference.name, name)
                    })
            {
                if member_matches(
                    server,
                    file.path,
                    reference,
                    target,
                    overrides,
                    &mut class_matches,
                ) {
                    hits.push(file.reference_hit(reference.span, file.name_refs.len() + index));
                }
            }
        } else {
            for (index, reference) in file.name_refs.iter().enumerate() {
                if name_matches(server, file, reference, target) {
                    hits.push(file.reference_hit(reference.name.span, index));
                }
            }
        }
    };
    for (path, analysis) in &server.analyses {
        server.check_cancelled();
        if server.is_cancelled() {
            return hits;
        }
        scan(&FileData::from_analysis(path, analysis));
    }
    if include_vendor {
        for file in server.index.files().filter(|file| file.vendor) {
            server.check_cancelled();
            if server.is_cancelled() {
                return hits;
            }
            if !server.analyses.contains_key(&file.path) {
                scan(&FileData::from_index(file));
            }
        }
    }
    let (kind, name) = match (target, member) {
        (_, Some((kind, name))) => (ReferenceKind::Member(kind), name),
        (Target::Class(fqn), _) => (ReferenceKind::Named(RefKind::Class), fqn.as_str()),
        (Target::Function(fqn), _) => (ReferenceKind::Named(RefKind::Function), fqn.as_str()),
        (Target::Const(fqn), _) => (ReferenceKind::Named(RefKind::Const), fqn.as_str()),
        _ => return hits,
    };
    for (offset, (indexed, index)) in server.index.reference_entries(kind, name).enumerate() {
        if offset % 64 == 0 {
            server.check_cancelled();
            if server.is_cancelled() {
                break;
            }
        }
        if server.analyses.contains_key(&indexed.path) {
            continue;
        }
        let file = FileData::from_index(indexed);
        if member.is_some() {
            let reference = &file.member_refs[index];
            if member_matches(
                server,
                file.path,
                reference,
                target,
                overrides,
                &mut class_matches,
            ) {
                hits.push(file.reference_hit(reference.span, file.name_refs.len() + index));
            }
        } else {
            let reference = &file.name_refs[index];
            if reference.kind == RefKind::Class || name_matches(server, &file, reference, target) {
                hits.push(file.reference_hit(reference.name.span, index));
            }
        }
    }
    hits
}

/// The declaration(s) denoted by `target`; builtins have none.
pub(crate) fn declaration_hits(server: &Server, target: &Target) -> Vec<Hit> {
    if let Some(locations) = indexed_declarations(server, target) {
        return decl_hits(server, &locations);
    }
    match target {
        Target::TraitAlias(alias) => vec![Hit {
            path: alias.path.clone(),
            span: alias.span,
            range: server.index.file(&alias.path).and_then(|file| {
                file.alias_ranges
                    .iter()
                    .find_map(|(span, range)| (*span == alias.span).then_some(*range))
            }),
            write: false,
            declaration: true,
        }],
        Target::Variable {
            path,
            binding,
            name,
        } => {
            let Some(analysis) = server.analyses.get(path) else {
                return Vec::new();
            };
            let Some(index) = var_declaration(analysis, *binding, name) else {
                return Vec::new();
            };
            let var = &analysis.vars[index];
            vec![Hit {
                path: path.clone(),
                span: var.span,
                range: None,
                write: var.write,
                declaration: true,
            }]
        }
        _ => Vec::new(),
    }
}

/// Indexed declarations have precomputed ranges for files parsed from disk.
pub(super) fn indexed_declarations(server: &Server, target: &Target) -> Option<Vec<DeclLocation>> {
    Some(match target {
        Target::Class(fqn) => server.index.class_decls(fqn),
        Target::Function(fqn) => server.index.function_decls(fqn),
        Target::Const(fqn) => server.index.constant_decls(fqn),
        Target::Member { location, .. } => vec![location.clone()],
        Target::Variable { .. } | Target::BuiltinMember { .. } | Target::TraitAlias(_) => {
            return None;
        }
    })
}

fn decl_hits(server: &Server, locations: &[DeclLocation]) -> Vec<Hit> {
    locations
        .iter()
        .filter_map(|location| {
            let decl = server.index.decl(location)?;
            Some(Hit {
                path: location.path.clone(),
                span: decl.name_span,
                range: server.index.file_for(location)?.decl_range(location.index),
                write: false,
                declaration: true,
            })
        })
        .collect()
}

fn var_declaration(analysis: &FileAnalysis, binding: usize, name: &str) -> Option<usize> {
    let matches = |var: &VarOccurrence| {
        var.name == name && resolve::binding_scope(&analysis.scopes, var.scope, name) == binding
    };
    analysis
        .vars
        .iter()
        .position(|var| matches(var) && var.write)
        .or_else(|| analysis.vars.iter().position(matches))
}

/// Resolve namespace fallback against the current index. Posting lists keep
/// all syntactic candidates so a declaration added later can shadow a fallback.
fn selected_name(server: &Server, context: &NsContext, reference: &NameRef) -> Option<String> {
    let kind = reference.kind;
    let names = match kind {
        RefKind::Function => context.function_candidates(&reference.name),
        RefKind::Const => context.const_candidates(&reference.name),
        RefKind::Class => return Some(context.class_name(&reference.name)),
    };
    let mut names = names.into_iter();
    let first = names.next()?;
    let mut candidates = names.peekable();
    let known = |name: &str| {
        server.index.has_named_declaration(kind, name)
            || match kind {
                RefKind::Function => server.index.builtins.function(name).is_some(),
                RefKind::Const => server.index.builtins.constant(name).is_some(),
                RefKind::Class => false,
            }
    };
    if candidates.peek().is_none() || known(&first) {
        Some(first)
    } else {
        Some(
            candidates
                .find(|candidate| known(candidate))
                .unwrap_or(first),
        )
    }
}

fn name_matches(server: &Server, file: &FileData, reference: &NameRef, target: &Target) -> bool {
    let Some(context) = file.context(reference.ctx) else {
        return false;
    };
    match (target, reference.kind) {
        (Target::Class(fqn), RefKind::Class) => context
            .class_name(&reference.name)
            .eq_ignore_ascii_case(fqn),
        (Target::Function(fqn), RefKind::Function) => selected_name(server, context, reference)
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(fqn)),
        (Target::Const(fqn), RefKind::Const) => selected_name(server, context, reference)
            .is_some_and(|candidate| {
                resolve::constant_key(&candidate) == resolve::constant_key(fqn)
            }),
        _ => false,
    }
}

fn member_matches(
    server: &Server,
    path: &Path,
    reference: &MemberRef,
    target: &Target,
    overrides: &HashSet<&DeclLocation>,
    class_matches: &mut HashMap<String, bool>,
) -> bool {
    let matches_target = |resolved: &Target| {
        same_member(target, resolved)
            || matches!(resolved, Target::Member { location, .. } if overrides.contains(location))
    };
    if let Some(resolved) = adaptation_source(server, path, reference) {
        return method_target(server, resolved, true)
            .as_ref()
            .is_some_and(matches_target);
    }
    let Some(receiver) = method_receiver_for_ref(server, reference) else {
        return false;
    };
    let matches = |receiver| {
        member_on_receiver_with_aliases(server, receiver, reference.kind, &reference.name, true)
            .as_ref()
            .is_some_and(matches_target)
    };
    // Each search has one member name and one index snapshot. A generic
    // receiver may project a different mixin for each set of type arguments.
    if let types::TypeRef::Class(class) = &receiver {
        if let Some(&matched) = class_matches.get(class) {
            return matched;
        }
        let matched = matches(&receiver);
        class_matches.insert(class.clone(), matched);
        return matched;
    }
    matches(&receiver)
}

fn same_member(target: &Target, resolved: &Target) -> bool {
    match (target, resolved) {
        (Target::TraitAlias(a), Target::TraitAlias(b)) => a == b,
        (
            Target::Member { location, .. },
            Target::Member {
                location: other, ..
            },
        ) => location == other,
        (
            Target::BuiltinMember { class, kind, name },
            Target::BuiltinMember {
                class: other_class,
                kind: other_kind,
                name: other_name,
            },
        ) => class == other_class && kind == other_kind && member_name_eq(*kind, name, other_name),
        _ => false,
    }
}

fn member_name_eq(kind: MemberKind, left: &str, right: &str) -> bool {
    if kind == MemberKind::Method {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

fn highlights(server: &Server, path: &Path, target: &Target) -> Vec<DocumentHighlight> {
    let mut entries: Vec<(Range, DocumentHighlightKind)> = find(server, target, true, false)
        .into_iter()
        .filter(|hit| hit.path.as_path() == path)
        .map(|hit| {
            let kind = if hit.write || hit.declaration {
                DocumentHighlightKind::WRITE
            } else {
                DocumentHighlightKind::READ
            };
            (server.range(path, hit.span.start, hit.span.end), kind)
        })
        .collect();
    entries.sort_by_key(|a| range_key(&a.0));
    entries.dedup_by(|a, b| a.0 == b.0);
    entries
        .into_iter()
        .map(|(range, kind)| DocumentHighlight {
            range,
            kind: Some(kind),
        })
        .collect()
}

/// Sorted, de-duplicated LSP locations for a set of hits.
pub(crate) fn locations(server: &Server, hits: &[Hit]) -> Vec<Location> {
    let mut hits: Vec<_> = hits.iter().collect();
    hits.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let mut locations = Vec::new();
    for group in hits.chunk_by(|a, b| a.path == b.path) {
        let path = &group[0].path;
        let Some(uri) = server.uri_for(path) else {
            continue;
        };
        let mut source = None;
        let mut ranges: Vec<_> = group
            .iter()
            .map(|hit| {
                hit.range.unwrap_or_else(|| {
                    source
                        .get_or_insert_with(|| server.line_index(path))
                        .as_ref()
                        .map_or_else(Range::default, |(text, lines)| {
                            Range::new(
                                lines.position(text, hit.span.start as usize),
                                lines.position(text, hit.span.end as usize),
                            )
                        })
                })
            })
            .collect();
        ranges.sort_unstable_by_key(range_key);
        ranges.dedup();
        locations.extend(
            ranges
                .into_iter()
                .map(|range| Location::new(uri.clone(), range)),
        );
    }
    locations
}

pub(crate) fn range_key(range: &Range) -> (u32, u32, u32, u32) {
    (
        range.start.line,
        range.start.character,
        range.end.line,
        range.end.character,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn test_server(files: &[(&str, &str)]) -> Server {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Config::default());
        for (name, source) in files {
            server.open_document(PathBuf::from(name), 1, (*source).to_owned());
        }
        server
    }

    fn offset_of(source: &str, needle: &str, nth: usize) -> usize {
        source
            .match_indices(needle)
            .nth(nth)
            .unwrap_or_else(|| panic!("missing {needle} #{}", nth + 1))
            .0
    }

    #[test]
    fn class_references_match_across_namespaces_and_imports() {
        let a = "<?php\nnamespace App;\nclass Service {}\n";
        let b = "<?php\nnamespace App;\nfunction use_it(Service $s) {}\n";
        let c = "<?php\nnamespace Other;\nuse App\\Service;\nfunction f(Service $s) {}\n";
        let server = test_server(&[("/a.php", a), ("/b.php", b), ("/c.php", c)]);
        let offset = offset_of(a, "Service", 0);
        let target = target_at(&server, Path::new("/a.php"), offset).expect("target");
        let hits = find(&server, &target, true, false);
        // Declaration + one use in b + the import and one use in c.
        assert_eq!(hits.len(), 4);
        assert!(hits.iter().any(|hit| hit.path.ends_with("/c.php")));
    }

    #[test]
    fn indexed_named_references_keep_import_aliases_and_skip_shadowed_buffers() {
        let project = crate::fixtures::project();
        let root = project.path().canonicalize().unwrap();
        let declaration = "<?php namespace Demo; class Service {}";
        let path = root.join("index.php");
        let source = "<?php namespace Other; use Demo\\Service as Alias; new Alias();";
        let mut server = test_server(&[("/service.php", declaration)]);
        server.index.index_file(
            path.clone(),
            false,
            source.len() as u64,
            None,
            crate::analysis::analyze(source.as_bytes(), false),
        );
        let target = Target::Class("Demo\\Service".into());
        let hits = find(&server, &target, false, false);
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|hit| hit.path == path));
        server.open_document(path.clone(), 2, "<?php new \\Demo\\Service();".into());
        assert_eq!(find(&server, &target, false, false).len(), 1);
        server.open_document(path, 3, "<?php new \\Other\\Service();".into());
        assert!(find(&server, &target, false, false).is_empty());
    }

    #[test]
    fn global_function_and_constant_references_respect_live_namespace_shadowing() {
        let global = "<?php function probe() {} const LIMIT = 10;";
        let local = "<?php namespace App; function probe() {} const LIMIT = 20;";
        let caller = r"<?php namespace App; probe(); \probe(); echo LIMIT; echo \LIMIT;";
        let path = Path::new("/caller.php");
        let mut server = test_server(&[("/global.php", global)]);
        server.index.index_file(
            path.into(),
            false,
            caller.len() as u64,
            None,
            crate::analysis::analyze(caller.as_bytes(), false),
        );
        let targets = [
            (Target::Function("probe".into()), r"\probe"),
            (Target::Const("LIMIT".into()), r"\LIMIT"),
        ];
        for (target, _) in &targets {
            assert_eq!(find(&server, target, false, false).len(), 2);
        }
        server.open_document("/local.php".into(), 1, local.into());
        for (target, explicit) in &targets {
            let hits = find(&server, target, false, false);
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].span.start as usize, caller.find(explicit).unwrap());
        }
        server.open_document(path.into(), 1, caller.into());
        for (target, _) in &targets {
            assert_eq!(find(&server, target, false, false).len(), 1);
        }
        server.open_document("/local.php".into(), 2, "<?php namespace App;".into());
        for (target, _) in &targets {
            assert_eq!(find(&server, target, false, false).len(), 2);
        }
    }

    #[test]
    fn member_reference_search_keeps_generic_receivers_distinct() {
        let source = r"<?php
class User { function detail() {} }
class Guest { function detail() {} }
/**
 * @template T
 * @mixin T
 */
class Proxy {}
/**
 * @param Proxy<User> $user
 * @param Proxy<Guest> $guest
 */
function inspect(Proxy $user, Proxy $guest) {
    $user->detail();
    $guest->detail();
    $user->DETAIL();
}
";
        let path = Path::new("/proxy.php");
        let server = test_server(&[("/proxy.php", source)]);
        let target = target_at(&server, path, source.find("detail").unwrap()).unwrap();
        let hits = locations(&server, &find(&server, &target, false, false));
        assert_eq!(
            hits.iter()
                .map(|hit| hit.range.start.line)
                .collect::<Vec<_>>(),
            [13, 15]
        );
    }

    #[test]
    fn member_references_resolve_this_and_typed_parameters() {
        let source = "<?php\nclass Service {\n    public function run(): void {}\n    public function go() { $this->run(); }\n}\nfunction call(Service $s) { $s->run(); }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "run", 0);
        let target = target_at(&server, Path::new("/a.php"), offset).expect("target");
        let hits = find(&server, &target, true, false);
        assert_eq!(hits.len(), 3, "declaration, $this->run and $s->run");
    }

    #[test]
    fn closed_file_member_references_keep_utf16_ranges_and_symbol_identity() {
        let declaration =
            "<?php class Service { function run() {} } class Other { function run() {} }";
        let server_source = "<?php function run(Service $service, Other $other) { '😀'; $service->run(); $service->RUN(); $other->run(); }";
        let directory =
            std::env::temp_dir().join(format!("php-analyzer-member-refs-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("calls.php");
        std::fs::write(&path, server_source).unwrap();

        let mut server = test_server(&[("/declaration.php", declaration)]);
        server.index_from_disk(&path);
        let target = target_at(
            &server,
            Path::new("/declaration.php"),
            declaration.find("run").unwrap(),
        )
        .unwrap();
        let hits = find(&server, &target, false, false);
        // Index ranges refer to the same snapshot as the reference spans.
        server.config.max_file_size = 0;
        assert!(server.text(&path).is_none());
        let ranges: Vec<_> = locations(&server, &hits)
            .into_iter()
            .map(|location| location.range)
            .collect();
        let expected = ["->run", "->RUN"].map(|name| {
            let start = server_source.find(name).unwrap() + 2;
            let column = server_source[..start].encode_utf16().count() as u32;
            Range::new(
                lsp_types::Position::new(0, column),
                lsp_types::Position::new(0, column + 3),
            )
        });
        assert_eq!(ranges, expected);
        let named = locations(
            &server,
            &find(&server, &Target::Class("Service".into()), false, false),
        );
        let start = server_source.find("Service").unwrap() as u32;
        assert_eq!(
            named[0].range,
            Range::new(
                lsp_types::Position::new(0, start),
                lsp_types::Position::new(0, start + "Service".len() as u32),
            )
        );
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn variable_references_stay_within_one_binding() {
        let source = "<?php\nfunction a($p) { return $p; }\nfunction b($p) { return $p; }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "$p", 0) + 1;
        let target = target_at(&server, Path::new("/a.php"), offset).expect("target");
        let all = find(&server, &target, true, false);
        assert_eq!(all.len(), 2, "parameter and use in function a only");
        let uses = find(&server, &target, false, false);
        assert_eq!(uses.len(), 1, "no declaration when requested");
    }

    #[test]
    fn handle_serializes_reference_locations() {
        use lsp_server::RequestId;

        let source = "<?php\nfunction f($p) { return $p; }\n";
        let mut server = test_server(&[("/a.php", source)]);
        let uri = server.uri_for(Path::new("/a.php")).unwrap();
        let request = Request {
            id: RequestId::from(7),
            method: r::References::METHOD.to_owned(),
            params: serde_json::json!({
                "textDocument": {"uri": uri.as_str()},
                "position": {"line": 1, "character": 12},
                "context": {"includeDeclaration": true}
            }),
        };
        let response = handle(&mut server, &request).expect("references handled");
        let locations = response
            .response_result
            .expect("result")
            .as_array()
            .cloned()
            .expect("array of locations");
        assert_eq!(locations.len(), 2);
    }

    #[test]
    fn highlights_classify_writes() {
        let source = "<?php\nfunction a($p) { $p = 1; return $p; }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "$p", 0) + 1;
        let target = target_at(&server, Path::new("/a.php"), offset).expect("target");
        let marks = highlights(&server, Path::new("/a.php"), &target);
        assert_eq!(marks.len(), 3);
        let writes = marks
            .iter()
            .filter(|mark| mark.kind == Some(DocumentHighlightKind::WRITE))
            .count();
        assert_eq!(writes, 2, "parameter declaration and assignment");
    }
}
