//! `textDocument/prepareRename` and `textDocument/rename`.
//!
//! Both requests resolve the cursor with the same identity used by
//! `references`, then rewrite the declaration and every matching occurrence.
//! Qualified written names keep their qualification style; alias identifiers
//! are left alone because changing them would change the import's meaning.

// lsp-types hashes and compares URI text. The underlying URI's interior
// mutability does not participate in either operation.
#![allow(clippy::mutable_key_type)]

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lsp_server::{ErrorCode, Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    PrepareRenameResponse, Range, ReferenceParams, RenameParams, TextDocumentPositionParams,
    TextEdit, Uri, WorkspaceEdit, request as r,
};
use php_ast::Span;

use crate::analysis::index::{
    ArrayArgument, ArrayCallInput, ArrayWrapper, ArrayWrapperTarget, CallReceiver, DeclLocation,
    FileIndex, ForwarderResolution, ForwardingBuiltin, NamedCallTarget, ReferenceKind,
    WorkspaceIndex, named_call_targets, resolve_forwarder,
};
use crate::analysis::resolve;
use crate::analysis::types::{self, TypeRef, selected_function};
use crate::analysis::{
    AnonymousConstructor, CallForm, DeclKind, FileAnalysis, HeritageKind, MemberKind, MemberRef,
    NamedUnpack, Receiver, RefKind,
};
use crate::document::LineIndex;
use crate::features::definition::{self, MethodDeclaration};
use crate::features::references::{self, Target};
use crate::features::{cancelled, null, ok, params, util};
use crate::server::Server;

mod factory;
mod namespace;

pub(crate) fn is_rename(request: &Request) -> bool {
    matches!(
        request.method.as_str(),
        r::PrepareRenameRequest::METHOD | r::Rename::METHOD
    )
}

pub(crate) struct ArgumentParameter {
    target: ParameterTarget,
    parameter: lsp_types::Range,
    name: String,
    caller: PathBuf,
    occurrence: Span,
    selection: lsp_types::Range,
}

enum ParameterTarget {
    Declaration(DeclLocation),
    Closure { path: PathBuf, start: u32 },
}

impl ArgumentParameter {
    pub(crate) fn path(&self) -> &Path {
        match &self.target {
            ParameterTarget::Declaration(location) => &location.path,
            ParameterTarget::Closure { path, .. } => path,
        }
    }

    pub(crate) fn resolve(
        server: &Server,
        request: &Request,
        path: &Path,
        analysis: &FileAnalysis,
        offset: usize,
        range: impl FnOnce(Span) -> lsp_types::Range,
    ) -> Option<Self> {
        if analysis.parse_error.is_some() || server.index.file(path)?.vendor {
            return None;
        }
        let find_references = request.method == r::References::METHOD;
        if let Some((source, start, parameter, name, label)) =
            forwarded_closure_argument(server, path, analysis, offset, false)
            && (find_references || factory::contains(&server.index, &source, start))
        {
            return Some(Self {
                target: ParameterTarget::Closure {
                    path: source,
                    start,
                },
                parameter,
                name: name.to_owned(),
                caller: path.to_owned(),
                occurrence: label,
                selection: range(label),
            });
        }
        if let Some((target, parameter, name, label)) =
            forwarded_argument_parameter(server, path, analysis, offset, find_references)
        {
            return Some(Self {
                target: ParameterTarget::Declaration(target),
                parameter,
                name: name.to_owned(),
                caller: path.to_owned(),
                occurrence: label,
                selection: range(label),
            });
        }
        let Some((call, name, label)) = util::named_argument_at(analysis, offset) else {
            if find_references {
                return None;
            }
            let (property, span) = if let Some(index) = util::decl_at(analysis, offset) {
                let property = analysis.decls.get(index)?;
                if property.kind != DeclKind::Property {
                    return None;
                }
                (
                    Target::Member {
                        location: DeclLocation {
                            path: path.to_owned(),
                            index,
                        },
                        kind: MemberKind::Property,
                    },
                    util::var_span(property.name_span),
                )
            } else {
                let reference = util::member_ref_at(analysis, offset)?;
                (
                    references::resolve_member(server, reference)?,
                    reference.span,
                )
            };
            let (target, parameter) = promoted_property_parameter(server, &property)?;
            let Target::Member { location, .. } = property else {
                return None;
            };
            return Some(Self {
                target: ParameterTarget::Declaration(target),
                parameter,
                name: server.index.decl(&location)?.name.clone(),
                caller: path.to_owned(),
                occurrence: span,
                selection: range(span),
            });
        };
        if matches!(call.target, crate::analysis::CallTarget::Callable(_))
            && let Some((source, start, parameter)) = closure_parameter_from_targets(
                &server.index,
                path,
                &named_call_targets(&analysis.contexts, call),
                name,
                false,
            )
            && (find_references || factory::contains(&server.index, &source, start))
        {
            return Some(Self {
                target: ParameterTarget::Closure {
                    path: source,
                    start,
                },
                parameter,
                name: name.to_owned(),
                caller: path.to_owned(),
                occurrence: label,
                selection: range(label),
            });
        }
        if let crate::analysis::CallTarget::Callable(callable) = &call.target {
            let mut selected = None;
            let mut unique = true;
            callable.visit_call_targets(&mut |branch| {
                let target = match branch {
                    types::CallbackResult::ClosureCallable { signature, .. }
                        if signature.source_path(path) == path =>
                    {
                        signature
                            .params
                            .iter()
                            .find(|param| param.name == name && !param.variadic)
                            .and_then(|param| Some((signature.start, param.name_range?)))
                    }
                    _ => None,
                };
                unique &=
                    target.is_some() && selected.is_none_or(|selected| target == Some(selected));
                if selected.is_none() {
                    selected = target;
                }
            });
            if unique && let Some((start, parameter)) = selected {
                return Some(Self {
                    target: ParameterTarget::Closure {
                        path: path.to_owned(),
                        start,
                    },
                    parameter,
                    name: name.to_owned(),
                    caller: path.to_owned(),
                    occurrence: label,
                    selection: range(label),
                });
            }
        }
        let (target, parameter) = argument_parameter_from_targets(
            server,
            path,
            analysis,
            &named_call_targets(&analysis.contexts, call),
            name,
            find_references,
        )?;
        Some(Self {
            target: ParameterTarget::Declaration(target),
            parameter,
            name: name.to_owned(),
            caller: path.to_owned(),
            occurrence: label,
            selection: range(label),
        })
    }

    pub(crate) fn respond(
        &self,
        server: &Server,
        request: &Request,
        analysis: &FileAnalysis,
        source: (&str, &LineIndex),
    ) -> Response {
        let (text, lines) = source;
        let path = self.path();
        let required_call = Some((self.caller.as_path(), self.occurrence));
        let result: Result<Response, String> = (|| {
            let offset = lines.offset(text, self.parameter.start);
            if text.as_bytes().get(offset) != Some(&b'$') {
                return Err("the named argument's parameter changed".into());
            }
            let local = references::LocalBinding::at(analysis, offset + 1)
                .filter(|local| local.origin.name == self.name)
                .ok_or("the named argument's parameter is unavailable")?;
            let external =
                external_binding(&local).ok_or("the parameter declaration is unavailable")?;
            let span = lsp_types::Range::new(
                lines.position(text, external.start as usize),
                lines.position(text, external.end as usize),
            );
            if span != self.parameter {
                return Err("the named argument's parameter changed".into());
            }
            let decl = match &self.target {
                ParameterTarget::Closure { start, .. } => {
                    if local.analysis.scopes[local.scope].span.start != *start {
                        return Err("the named argument's closure changed".into());
                    }
                    None
                }
                ParameterTarget::Declaration(target) => {
                    let decl = declared_parameter(&local, span)?;
                    if !server
                        .index
                        .decl(target)
                        .is_some_and(|target| target.name_span == decl.name_span)
                    {
                        return Err("the named argument's callable declaration changed".into());
                    }
                    Some(decl)
                }
            };
            if request.method == r::References::METHOD {
                let include_declaration = params::<ReferenceParams>(request)
                    .ok_or("invalid reference parameters")?
                    .context
                    .include_declaration;
                let hits = references::local_references(
                    server,
                    path,
                    &local,
                    include_declaration,
                    |span| {
                        Range::new(
                            lines.position(text, span.start as usize),
                            lines.position(text, span.end as usize),
                        )
                    },
                );
                // A closed forwarding provider may have changed while the
                // declaration's snapshot was being read.
                if !hits
                    .iter()
                    .any(|hit| hit.path == self.caller && hit.span == self.occurrence)
                {
                    return Err(
                        "the named argument is absent from the parameter's references".into(),
                    );
                }
                return Ok(ok(request, references::locations(server, &hits)));
            }
            let Some(decl) = decl else {
                return closure_parameter_response(
                    server,
                    request,
                    path,
                    &local,
                    external,
                    source,
                    (self.selection, required_call),
                );
            };
            if request.method == r::PrepareRenameRequest::METHOD {
                check_local_rename(&local, text, None, Some(external))?;
                named_parameter_uses(server, path, decl, &self.name, None, required_call)?;
                return Ok(ok(
                    request,
                    PrepareRenameResponse::RangeWithPlaceholder {
                        range: self.selection,
                        placeholder: self.name.clone(),
                    },
                ));
            }
            let rename = params::<RenameParams>(request).ok_or("invalid rename parameters")?;
            check_local_rename(&local, text, Some(&rename.new_name), Some(external))?;
            let edit = rename_parameter(
                server,
                path,
                &local,
                decl,
                source,
                &rename.new_name,
                required_call,
            )?;
            Ok(ok(request, edit))
        })();
        match result {
            Ok(response) => response,
            Err(message) => argument_parameter_failure(request, message),
        }
    }
}

fn unique_closure_target(
    index: &WorkspaceIndex,
    origin: &Path,
    targets: &[NamedCallTarget],
) -> Option<Arc<types::ClosureSignature>> {
    let mut selected: Option<Arc<types::ClosureSignature>> = None;
    let mut consider = |target: &NamedCallTarget| {
        let NamedCallTarget::Closure(signature) = target else {
            return None;
        };
        if let Some(previous) = &selected {
            if previous.start != signature.start
                || previous.source_path(origin) != signature.source_path(origin)
            {
                return None;
            }
        } else {
            selected = Some(Arc::clone(signature));
        }
        Some(())
    };
    for target in targets {
        if let NamedCallTarget::DeferredCallable { target, scope, .. } = target {
            let resolved =
                NamedCallTarget::resolve_deferred_callable(index, target, scope.as_ref());
            for candidate in &resolved {
                consider(candidate)?;
            }
        } else {
            consider(target)?;
        }
    }
    selected
}

fn closure_parameter_from_targets(
    index: &WorkspaceIndex,
    origin: &Path,
    targets: &[NamedCallTarget],
    name: &str,
    include_vendor: bool,
) -> Option<(PathBuf, u32, Range)> {
    let signature = unique_closure_target(index, origin, targets)?;
    let file = index.file(signature.source_path(origin))?;
    if (!include_vendor && file.vendor) || !file.is_current() {
        return None;
    }
    let parameter = signature
        .params
        .iter()
        .find(|parameter| parameter.name == name && !parameter.variadic)?;
    Some((file.path.clone(), signature.start, parameter.name_range?))
}

pub(super) fn forwarded_closure_argument<'a>(
    server: &Server,
    path: &Path,
    analysis: &'a FileAnalysis,
    offset: usize,
    include_vendor: bool,
) -> Option<(PathBuf, u32, Range, &'a str, Span)> {
    let (call, label) = util::forwarded_argument_at(server, analysis, offset)?;
    let (source, start, range) = closure_parameter_from_targets(
        &server.index,
        path,
        &call.targets,
        &label.name,
        include_vendor,
    )?;
    Some((source, start, range, &label.name, label.span))
}

pub(super) fn forwarded_argument_parameter<'a>(
    server: &Server,
    path: &Path,
    analysis: &'a FileAnalysis,
    offset: usize,
    require_same_target: bool,
) -> Option<(DeclLocation, Range, &'a str, Span)> {
    if let Some((call, label)) = util::forwarded_argument_at(server, analysis, offset) {
        let (target, parameter) = argument_parameter_from_targets(
            server,
            path,
            analysis,
            &call.targets,
            &label.name,
            label.shared || require_same_target,
        )?;
        return Some((target, parameter, &label.name, label.span));
    }

    let cursor = analysis.tokens.partition_point(|token| token.end <= offset);
    if !analysis.tokens.get(cursor).is_some_and(|token| {
        token.start <= offset && token.kind == php_lexer::TokenKind::ConstantEncapsedString
    }) {
        return None;
    }
    let (reference, argument, label) =
        analysis
            .array_call_inputs
            .iter()
            .find_map(|(ordinal, input)| {
                let ArrayCallInput::Literal(argument) = input else {
                    return None;
                };
                let label = argument.labels().iter().find(|label| {
                    label.span.start as usize <= offset && offset <= label.span.end as usize
                })?;
                Some((analysis.name_refs.get(*ordinal as usize)?, argument, label))
            })?;
    let candidates = analysis
        .contexts
        .get(reference.ctx as usize)?
        .function_candidates(&reference.name);
    let target =
        selected_array_wrapper_destination(&server.index, &candidates, argument.name.as_deref())?;
    let file = server.index.file_for(&target)?;
    if file.vendor || !file.is_current() {
        return None;
    }
    let (target, parameter) = argument_parameter(
        server,
        target.clone(),
        file.decls.get(target.index)?,
        &label.name,
    )?;
    Some((target, parameter, &label.name, label.span))
}

fn current_array_wrapper<'a>(
    index: &'a WorkspaceIndex,
    location: &DeclLocation,
) -> Option<&'a ArrayWrapper> {
    let file = index.file_for(location)?;
    let wrapper = file.array_wrapper(u32::try_from(location.index).ok()?)?;
    if !file.is_current()
        || matches!(&wrapper.target, ArrayWrapperTarget::Native { forwarding, .. }
            if !forwarding.is_active(index))
    {
        return None;
    }
    Some(wrapper)
}

fn array_wrapper_destination<'a>(
    index: &'a WorkspaceIndex,
    mut location: DeclLocation,
    mut wrapper: &'a ArrayWrapper,
) -> Option<DeclLocation> {
    let mut visited = HashSet::new();
    loop {
        if !visited.insert(location.clone()) {
            return None;
        }
        match &wrapper.target {
            ArrayWrapperTarget::Native { function, .. } => {
                return selected_function(index, &[function]);
            }
            ArrayWrapperTarget::Function { argument_name } => {
                let file = index.file_for(&location)?;
                let reference = file.name_refs.get(wrapper.reference as usize)?;
                let candidates = file
                    .contexts
                    .get(reference.ctx as usize)?
                    .function_candidates(&reference.name);
                location = selected_function(index, &candidates)?;
                wrapper = current_array_wrapper(index, &location)
                    .filter(|target| target.binds(argument_name.as_deref()))?;
            }
        }
    }
}

fn selected_array_wrapper_destination(
    index: &WorkspaceIndex,
    candidates: &[String],
    argument_name: Option<&str>,
) -> Option<DeclLocation> {
    let (location, wrapper) = selected_array_wrapper(index, candidates, argument_name)?;
    let target = array_wrapper_destination(index, location, wrapper)?;
    index.file_for(&target)?.is_current().then_some(target)
}

fn selected_array_wrapper<'a>(
    index: &'a WorkspaceIndex,
    candidates: &[String],
    argument_name: Option<&str>,
) -> Option<(DeclLocation, &'a ArrayWrapper)> {
    let location = selected_function(index, candidates)?;
    let wrapper = current_array_wrapper(index, &location)?;
    wrapper.binds(argument_name).then_some((location, wrapper))
}

enum ArrayWrapperCaller<'a> {
    Literal(&'a FileIndex, &'a ArrayArgument),
    Wrapper(DeclLocation),
}

fn array_wrapper_callers<'a>(
    index: &'a WorkspaceIndex,
    location: &'a DeclLocation,
    wrapper: &'a ArrayWrapper,
    name: &'a str,
) -> impl Iterator<Item = Result<ArrayWrapperCaller<'a>, &'static str>> + 'a {
    index
        .function_references(name)
        .filter_map(move |(file, ordinal)| {
            let reference = &file.name_refs[ordinal];
            if reference.is_import || reference.call_form == CallForm::Empty {
                return None;
            }
            let candidates = file
                .contexts
                .get(reference.ctx as usize)?
                .function_candidates(&reference.name);
            let selected = selected_function(index, &candidates);
            if selected.as_ref() != Some(location) {
                let current_alternative = selected
                    .as_ref()
                    .and_then(|other| index.file_for(other))
                    .is_some_and(FileIndex::is_current)
                    || types::selected_builtin_function(index, &candidates).is_some();
                return (!current_alternative)
                    .then_some(Err("a call to the array wrapper could not be resolved"));
            }
            if !file.is_current() {
                return Some(Err("a caller of the array wrapper changed since indexing"));
            }
            let input = file.array_call_input(ordinal as u32);
            if let Some(ArrayCallInput::Shared(argument_name)) = input
                && wrapper.binds(argument_name.as_deref())
            {
                // The shared call is indexed with all consumers of its keys.
                return None;
            }
            if let Some(ArrayCallInput::Literal(argument)) = input
                && argument.binds(wrapper)
            {
                return Some(Ok(ArrayWrapperCaller::Literal(file, argument)));
            }
            if let Some(ArrayCallInput::Wrapper(declaration)) = input
                && let Some(caller) = file.array_wrapper(*declaration)
                && let ArrayWrapperTarget::Function { argument_name } = &caller.target
                && wrapper.binds(argument_name.as_deref())
                && let Some(decl) = file.decls.get(*declaration as usize)
            {
                let location = DeclLocation {
                    path: file.path.clone(),
                    index: *declaration as usize,
                };
                return Some(
                    (selected_function(index, &[decl.fqn.as_str()]).as_ref() == Some(&location))
                        .then_some(ArrayWrapperCaller::Wrapper(location))
                        .ok_or("a caller of the array wrapper is ambiguous"),
                );
            }
            Some(Err(
                "the array wrapper also has an opaque call or callable reference",
            ))
        })
}

fn visit_array_wrapper_callers(
    server: &Server,
    root: DeclLocation,
    mut check_wrapper: impl FnMut(&str) -> Result<(), &'static str>,
    mut visit: impl FnMut(
        Result<(&FileIndex, &ArrayArgument), &'static str>,
    ) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let index = &server.index;
    let mut pending = vec![root];
    let mut visited = HashSet::new();
    while let Some(location) = pending.pop() {
        if !visited.insert(location.clone()) {
            continue;
        }
        server.check_cancelled();
        if server.is_cancelled() {
            return Err("array wrapper traversal cancelled");
        }
        let decl = index
            .decl(&location)
            .ok_or("the array wrapper is unavailable")?;
        let wrapper = current_array_wrapper(index, &location)
            .ok_or("the array wrapper changed since indexing")?;
        check_wrapper(&decl.fqn)?;
        for (ordinal, caller) in
            array_wrapper_callers(index, &location, wrapper, &decl.fqn).enumerate()
        {
            if ordinal % 128 == 0 {
                server.check_cancelled();
                if server.is_cancelled() {
                    return Err("array wrapper traversal cancelled");
                }
            }
            match caller {
                Ok(ArrayWrapperCaller::Wrapper(caller)) => pending.push(caller),
                Ok(ArrayWrapperCaller::Literal(file, argument)) => visit(Ok((file, argument)))?,
                Err(message) => visit(Err(message))?,
            }
        }
    }
    Ok(())
}

fn add_array_wrapper_edits(
    server: &Server,
    file: &FileIndex,
    ordinal: u32,
    names: &HashSet<&str>,
    new: Option<&str>,
    edits: &mut ParameterEdits,
) -> Result<(), &'static str> {
    let index = &server.index;
    let decl = file
        .decls
        .get(ordinal as usize)
        .ok_or("the array wrapper is unavailable")?;
    let location = selected_function(index, &[decl.fqn.as_str()])
        .filter(|location| location.path == file.path && location.index == ordinal as usize)
        .ok_or("the array wrapper declaration is ambiguous")?;
    if index.files().any(|file| file.opaque_array_invocation) {
        return Err("the array wrapper may also be called indirectly");
    }
    if index.files().any(|file| !file.is_current()) {
        return Err("workspace files changed before all array wrapper calls could be verified");
    }
    let check_wrapper = |name: &str| {
        let hash = crate::analysis::symbols::callable_name_hash(name);
        if index
            .files()
            .any(|file| file.callable_string_hashes.binary_search(&hash).is_ok())
        {
            return Err("the array wrapper may also be called indirectly");
        }
        Ok(())
    };
    visit_array_wrapper_callers(server, location, check_wrapper, |caller| {
        let (file, argument) = caller?;
        let relevant = |label: &str| names.contains(label) || new == Some(label);
        let Some(keys) = &argument.keys else {
            return Ok(());
        };
        if !keys.may_supply(index, relevant) {
            return Ok(());
        }
        let NamedUnpack::Literal(labels) = keys else {
            return Err("an argument array cannot be edited safely");
        };
        if labels
            .iter()
            .any(|label| new == Some(label.name.as_str()) && !names.contains(label.name.as_str()))
        {
            return Err("an argument array already uses the new parameter name");
        }
        if file.vendor {
            return Err("a caller of the array wrapper is in a dependency");
        }
        edits.entry(file.path.clone()).or_default().extend(
            labels
                .iter()
                .filter(|label| {
                    names.contains(label.name.as_str()) && new != Some(label.name.as_str())
                })
                .map(|label| (label.span, label.written().to_owned())),
        );
        Ok(())
    })
}

fn argument_parameter_from_targets(
    server: &Server,
    path: &Path,
    analysis: &FileAnalysis,
    targets: &[NamedCallTarget],
    name: &str,
    require_same_target: bool,
) -> Option<(DeclLocation, Range)> {
    let mut destinations =
        parameter_destinations(server, path, &analysis.member_refs, targets).into_iter();
    let ParameterDestination::Project(target) = destinations.next()? else {
        return None;
    };
    let decl = server.index.decl(&target)?;
    if server.index.file(&target.path)?.vendor
        || !destinations.all(|candidate| {
            matches!(candidate, ParameterDestination::Project(location)
                if location == target || (!require_same_target && decl.kind == DeclKind::Method))
        })
    {
        return None;
    }
    argument_parameter(server, target, decl, name)
}

fn argument_parameter(
    server: &Server,
    target: DeclLocation,
    decl: &crate::analysis::Decl,
    name: &str,
) -> Option<(DeclLocation, lsp_types::Range)> {
    let parameter = |decl: &crate::analysis::Decl| {
        let mut params = decl.params.iter().filter(|param| param.name == name);
        let param = params.next()?;
        if param.variadic || params.next().is_some() {
            return None;
        }
        param.name_range
    };
    if decl.params.iter().any(|param| param.name == name) {
        return Some((target, parameter(decl)?));
    }
    if decl.kind != DeclKind::Method
        || requires_special_parameter_dispatch(&decl.name)
        || !server.parameter_rename_index_ready()
    {
        return None;
    }

    // The receiver's static signature can have a different spelling from
    // its implementations. The selected declaration only anchors the request;
    // required_call later proves that the entire dispatch group can be edited.
    let (group, _) = parameter_method_group(server, &target, decl).ok()?;
    let mut overrides: Vec<_> = group.into_iter().collect();
    overrides.sort_unstable_by(|a, b| a.path.cmp(&b.path).then(a.index.cmp(&b.index)));
    overrides.into_iter().find_map(|location| {
        let range = parameter(server.index.decl(&location)?)?;
        Some((location, range))
    })
}

pub(crate) fn argument_parameter_failure(request: &Request, message: String) -> Response {
    if matches!(
        request.method.as_str(),
        r::PrepareRenameRequest::METHOD | r::References::METHOD
    ) {
        null(request)
    } else {
        error(request, message)
    }
}

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::PrepareRenameRequest::METHOD => {
            let Some(params) = params::<TextDocumentPositionParams>(request) else {
                return Some(null(request));
            };
            let prepared = if let Some((path, offset)) = references::cursor(server, &params) {
                prepare(server, &path, offset)
            } else {
                prepare_indexed(server, &params)
            };
            if server.is_cancelled() {
                return Some(cancelled(request));
            }
            match prepared {
                Some(response) => Some(ok(request, response)),
                None => Some(null(request)),
            }
        }
        r::Rename::METHOD => {
            let Some(params) = params::<RenameParams>(request) else {
                return Some(null(request));
            };
            let position = &params.text_document_position;
            let edit = if let Some((path, offset)) = references::cursor(server, position) {
                rename(server, &path, offset, &params.new_name)
            } else {
                rename_indexed(server, position, &params.new_name)
            };
            let result = match edit {
                Ok(edit) => Some(ok(request, edit)),
                Err(message) => Some(error(request, message)),
            };
            if server.is_cancelled() {
                return Some(cancelled(request));
            }
            result
        }
        _ => None,
    }
}

pub(super) fn closed_local_response(
    server: &Server,
    request: &Request,
    snapshot: &crate::server::closed_navigation::Snapshot,
    path: &Path,
    uri: Uri,
    local: references::LocalBinding<'_>,
) -> Option<Response> {
    if closure_scope(&local)
        && let Some(external) = external_binding(&local)
    {
        return Some(
            match closure_parameter_response(
                server,
                request,
                path,
                &local,
                external,
                (&snapshot.text, &snapshot.lines),
                (snapshot.range(util::var_span(local.origin.span)), None),
            ) {
                Ok(response) => response,
                Err(message) => argument_parameter_failure(request, message),
            },
        );
    }
    let new_name = if request.method == r::Rename::METHOD {
        Some(params::<RenameParams>(request)?.new_name)
    } else {
        None
    };
    let parameter = external_binding(&local);
    let checked = (|| {
        let decl = parameter
            .map(|span| declared_parameter(&local, snapshot.range(span)))
            .transpose()?;
        check_local_rename(&local, &snapshot.text, new_name.as_deref(), parameter)?;
        if new_name.is_none()
            && let Some(decl) = decl
        {
            named_parameter_uses(server, path, decl, &local.origin.name, None, None)?;
        }
        Ok::<_, &'static str>(decl)
    })();
    let decl = match checked {
        Ok(decl) => decl,
        Err(message) => {
            return Some(if new_name.is_some() {
                error(request, message)
            } else {
                null(request)
            });
        }
    };
    if let Some(name) = new_name {
        if let Some(decl) = decl {
            return Some(
                match rename_parameter(
                    server,
                    path,
                    &local,
                    decl,
                    (&snapshot.text, &snapshot.lines),
                    &name,
                    None,
                ) {
                    Ok(edit) => ok(request, edit),
                    Err(message) => error(request, message),
                },
            );
        }
        let mut ranges: Vec<_> = local
            .occurrences()
            .map(|(_, var)| snapshot.range(util::var_span(var.span)))
            .collect();
        ranges.sort_unstable_by_key(references::range_key);
        ranges.dedup();
        let edits = ranges
            .into_iter()
            .map(|range| TextEdit::new(range, name.clone()))
            .collect();
        return Some(ok(
            request,
            WorkspaceEdit {
                changes: Some(HashMap::from([(uri, edits)])),
                ..Default::default()
            },
        ));
    }
    Some(ok(
        request,
        PrepareRenameResponse::RangeWithPlaceholder {
            range: snapshot.range(util::var_span(local.origin.span)),
            placeholder: local.origin.name.clone(),
        },
    ))
}

fn check_local_rename(
    local: &references::LocalBinding<'_>,
    text: &str,
    new_name: Option<&str>,
    parameter: Option<Span>,
) -> Result<(), &'static str> {
    if local.scope == 0 {
        return Err("a file-scope variable may be named from another file");
    }
    if new_name.is_some_and(|name| !valid_identifier(name) || !references::renameable_var(name)) {
        return Err("invalid local variable name");
    }
    let analysis = local.analysis;
    let mut affected = HashSet::from([local.scope]);
    for (_, var) in local.occurrences() {
        if var.origin == crate::analysis::VariableOrigin::ExternalName
            && Some(var.span) != parameter
        {
            return Err("a parameter or global import may be named outside this binding");
        }
        if dynamic_variable(text, var.span) {
            return Err("cannot rename a variable variable");
        }
        let mut scope = var.scope;
        while scope != local.scope && affected.insert(scope) {
            let Some(parent) = analysis.scopes[scope].parent else {
                break;
            };
            scope = parent;
        }
    }
    if affected
        .iter()
        .any(|&scope| analysis.scopes[scope].dynamic_locals)
        || analysis.calls.iter().any(|call| {
            let crate::analysis::CallTarget::Function(name) = &call.target else {
                return false;
            };
            affected.contains(&call.scope)
                && analysis
                    .contexts
                    .get(call.ctx as usize)
                    .is_some_and(|context| {
                        context
                            .function_candidates(name)
                            .iter()
                            .any(|name| crate::analysis::symbols::accesses_local_symbols(name))
                    })
        })
    {
        return Err("this scope can name variables dynamically");
    }
    if let Some(name) = new_name.filter(|name| *name != local.origin.name)
        && analysis
            .vars
            .iter()
            .filter(|var| var.name == name)
            .any(|var| {
                if affected.contains(&var.scope) {
                    return true;
                }
                // A previously implicit capture could start naming the renamed binding.
                let mut scope = var.scope;
                while scope != local.scope {
                    let current = &analysis.scopes[scope];
                    if current.declared.iter().any(|decl| decl == name)
                        || !(current.implicit_parent
                            || current.captures.iter().any(|capture| capture == name))
                    {
                        return false;
                    }
                    let Some(parent) = current.parent else {
                        return false;
                    };
                    scope = parent;
                }
                true
            })
    {
        return Err("a variable with this name is already visible in the affected scope");
    }
    Ok(())
}

fn error(request: &Request, message: impl Into<String>) -> Response {
    Response::new_err(
        request.id.clone(),
        ErrorCode::RequestFailed as i32,
        message.into(),
    )
}

fn prepare(server: &Server, path: &Path, offset: usize) -> Option<PrepareRenameResponse> {
    let analysis = server.analyses.get(path)?;
    if let Some(selection) = namespace::at_offset(server, path, offset) {
        return namespace::prepare(server, path, selection);
    }
    let text = server.text(path)?;
    if let Some(local) = references::LocalBinding::at(analysis, offset)
        && let Some(external) = external_binding(&local)
    {
        if closure_scope(&local) {
            closure_parameter_spans(server, path, &local, external, &text, None, None).ok()?;
        } else {
            let decl = declared_parameter(&local, server.range(path, external.start, external.end))
                .ok()?;
            check_local_rename(&local, &text, None, Some(external)).ok()?;
            named_parameter_uses(server, path, decl, &local.origin.name, None, None).ok()?;
        }
    }
    let target = references::reference_target_at(server, path, offset)?;
    let (span, variable) = match &target {
        Target::TraitAlias(alias) if alias.path == path && util::contains(alias.span, offset) => {
            (alias.span, false)
        }
        _ => symbol_span(analysis, &text, offset)?,
    };
    prepare_target(server, target, variable, &text, span, |span| {
        server.range(path, span.start, span.end)
    })
}

fn prepare_indexed(
    server: &Server,
    position: &TextDocumentPositionParams,
) -> Option<PrepareRenameResponse> {
    let path = server.path_for(&position.text_document.uri)?;
    let Some((target, span)) = references::indexed_target_at(server, &path, position.position)
    else {
        let selection = namespace::at_position(server, &path, position.position)?;
        return namespace::prepare(server, &path, selection);
    };
    let (text, lines) = rename_text(server, &path)?;
    let span = identifier_span(&text, span);
    prepare_target(server, target, false, &text, span, |span| {
        lsp_types::Range::new(
            lines.position(&text, span.start as usize),
            lines.position(&text, span.end as usize),
        )
    })
}

fn prepare_target(
    server: &Server,
    target: Target,
    variable: bool,
    text: &str,
    span: Span,
    range: impl FnOnce(Span) -> lsp_types::Range,
) -> Option<PrepareRenameResponse> {
    if is_promoted_property(server, &target) {
        return None;
    }
    if let Target::TraitAlias(alias) = &target {
        check_trait_alias_rename(server, alias, None).ok()?;
    }
    if matches!(&target, Target::Class(fqn)
        if crate::analysis::is_anonymous_class(fqn) || server.index.canonical_class(fqn) != fqn)
    {
        return None;
    }
    if variable != matches!(&target, Target::Variable { .. }) {
        return None;
    }
    if references::declaration_hits(server, &target).is_empty() {
        return None;
    }
    let overrides = override_group(server, &target).ok()?;
    check_deferred_callable_name_rename(server, &target, &overrides).ok()?;
    let written = text.get(span.start as usize..span.end as usize)?;
    let mut span = span;
    if let Some(fqn) = target_fqn(&target) {
        let case_insensitive = !matches!(&target, Target::Const(_));
        if let Some(suffix) = qualified_suffix(written) {
            span.start += suffix as u32;
        } else {
            qualified_replacement(written, fqn, written, case_insensitive)?;
        }
    }
    Some(PrepareRenameResponse::RangeWithPlaceholder {
        range: range(span),
        placeholder: text[span.start as usize..span.end as usize].to_owned(),
    })
}

fn is_promoted_property(server: &Server, target: &Target) -> bool {
    promoted_property_parameter(server, target).is_some()
}

pub(crate) fn promoted_property_parameter(
    server: &Server,
    target: &Target,
) -> Option<(DeclLocation, lsp_types::Range)> {
    let Target::Member {
        location,
        kind: MemberKind::Property,
    } = target
    else {
        return None;
    };
    let file = server.index.file_for(location)?;
    let property = file.decls.get(location.index)?;
    let owner = property.container.as_deref()?;
    let range = if server.documents.contains_key(&location.path) {
        Some(server.range(
            &location.path,
            property.name_span.start,
            property.name_span.end,
        ))
    } else {
        file.decl_range(location.index)
    }?;
    server
        .index
        .member_decls(owner, MemberKind::Method, "__construct")
        .into_iter()
        .filter(|constructor| constructor.path == location.path)
        .find_map(|constructor| {
            file.decls[constructor.index]
                .params
                .iter()
                .any(|param| param.name == property.name && param.name_range == Some(range))
                .then_some((constructor, range))
        })
}

fn rename(
    server: &Server,
    path: &Path,
    offset: usize,
    new_name: &str,
) -> Result<WorkspaceEdit, String> {
    if let Some(selection) = namespace::at_offset(server, path, offset) {
        return namespace::rename(server, path, selection, new_name);
    }
    let target = references::reference_target_at(server, path, offset)
        .ok_or_else(|| "no renameable symbol at this position".to_owned())?;
    if matches!(target, Target::Variable { .. }) {
        let analysis = server.analyses.get(path).ok_or("document is not open")?;
        let document = server.documents.get(path).ok_or("document is not open")?;
        let text = &document.text;
        if let Some(local) = references::LocalBinding::at(analysis, offset)
            && let Some(external) = external_binding(&local)
        {
            if closure_scope(&local) {
                return rename_closure_parameter(
                    server,
                    path,
                    &local,
                    external,
                    (text, &document.lines),
                    new_name,
                    None,
                );
            }
            let decl =
                declared_parameter(&local, server.range(path, external.start, external.end))?;
            check_local_rename(&local, text, Some(new_name), Some(external))?;
            return rename_parameter(
                server,
                path,
                &local,
                decl,
                (text, &document.lines),
                new_name,
                None,
            );
        }
        let var = util::var_at(analysis, offset).ok_or("no variable at this position")?;
        if dynamic_variable(text, var.span) {
            return Err("cannot rename a variable variable".to_owned());
        }
    }
    rename_target(server, target, new_name)
}

fn rename_indexed(
    server: &Server,
    position: &TextDocumentPositionParams,
    new_name: &str,
) -> Result<WorkspaceEdit, String> {
    let path = server
        .path_for(&position.text_document.uri)
        .ok_or("no renameable symbol at this position")?;
    if let Some((target, _)) = references::indexed_target_at(server, &path, position.position) {
        return rename_target(server, target, new_name);
    }
    let selection = namespace::at_position(server, &path, position.position)
        .ok_or("no renameable symbol at this position")?;
    namespace::rename(server, &path, selection, new_name)
}

fn external_binding(local: &references::LocalBinding<'_>) -> Option<Span> {
    local.occurrences().find_map(|(_, var)| {
        (var.origin == crate::analysis::VariableOrigin::ExternalName).then_some(var.span)
    })
}

fn closure_scope(local: &references::LocalBinding<'_>) -> bool {
    matches!(
        local.analysis.scopes[local.scope].kind,
        crate::analysis::ScopeKind::Closure | crate::analysis::ScopeKind::ArrowFn
    )
}

#[derive(Default)]
struct ClosureDispatch {
    includes_closure: bool,
    includes_other: bool,
    includes_unknown: bool,
}

impl ClosureDispatch {
    fn of(target: &types::CallbackResult, path: &Path, start: u32) -> Self {
        let mut dispatch = Self::default();
        target.visit_call_targets(&mut |branch| match branch {
            types::CallbackResult::ClosureCallable { signature, .. }
                if signature.start == start && signature.source_path(path) == path =>
            {
                dispatch.includes_closure = true;
            }
            types::CallbackResult::Type(TypeRef::Unknown) => {
                dispatch.includes_other = true;
                dispatch.includes_unknown = true;
            }
            _ => dispatch.includes_other = true,
        });
        dispatch
    }
}

fn closure_parameter_response(
    server: &Server,
    request: &Request,
    path: &Path,
    local: &references::LocalBinding<'_>,
    external: Span,
    source: (&str, &LineIndex),
    (selection, occurrence): (lsp_types::Range, Option<(&Path, Span)>),
) -> Result<Response, String> {
    if request.method == r::PrepareRenameRequest::METHOD {
        closure_parameter_spans(server, path, local, external, source.0, None, occurrence)?;
        return Ok(ok(
            request,
            PrepareRenameResponse::RangeWithPlaceholder {
                range: selection,
                placeholder: local.origin.name.clone(),
            },
        ));
    }
    let rename = params::<RenameParams>(request).ok_or("invalid rename parameters")?;
    let edit = rename_closure_parameter(
        server,
        path,
        local,
        external,
        source,
        &rename.new_name,
        occurrence,
    )?;
    Ok(ok(request, edit))
}

fn closure_parameter_spans(
    server: &Server,
    path: &Path,
    local: &references::LocalBinding<'_>,
    external: Span,
    text: &str,
    new: Option<&str>,
    occurrence: Option<(&Path, Span)>,
) -> Result<ParameterEdits, &'static str> {
    let analysis = local.analysis;
    if analysis.parse_error.is_some() {
        return Err("fix syntax errors in the closure's file before renaming it");
    }
    let closure = analysis
        .closure_renames
        .iter()
        .find(|closure| closure.scope == local.scope && closure.params.contains(&(external, false)))
        .ok_or("the closure parameter is unavailable or variadic")?;
    let start = analysis.scopes[local.scope].span.start;
    let factory = factory::contains(&server.index, path, start);
    if closure.escapes && !factory {
        return Err("the closure can escape or have an ambiguous callable binding");
    }
    check_local_rename(local, text, new, Some(external))?;

    let old = local.origin.name.as_str();
    let mut edits = if factory {
        factory::parameter_uses(server, path, start, old, new)?
    } else {
        let edits = local_closure_calls(analysis, path, start, old, new)?;
        HashMap::from([(path.to_owned(), edits)])
    };
    if let Some((path, span)) = occurrence
        && !edits
            .get(path)
            .is_some_and(|edits| edits.iter().any(|(candidate, _)| *candidate == span))
    {
        return Err("the named argument is absent from the closure's calls");
    }
    collect_parameter_spans(
        local,
        closure.doc_span,
        text,
        edits.entry(path.to_owned()).or_default(),
    )?;
    Ok(edits)
}

fn local_closure_calls(
    analysis: &FileAnalysis,
    path: &Path,
    start: u32,
    old: &str,
    new: Option<&str>,
) -> Result<Vec<(Span, String)>, &'static str> {
    let mut edits = Vec::new();
    for call in &analysis.calls {
        let crate::analysis::CallTarget::Callable(target) = &call.target else {
            continue;
        };
        let unpacked = call.has_uneditable_named_unpack();
        let dispatch = ClosureDispatch::of(target, path, start);
        if dispatch.includes_unknown
            && (unpacked
                || call
                    .named_labels()
                    .any(|(name, _, _, _)| name == old || new == Some(name)))
        {
            return Err("an unresolved callable could use the closure's named parameter");
        }
        if !dispatch.includes_closure {
            continue;
        }
        if unpacked {
            return Err("the closure is invoked with unpacked arguments");
        }
        if new.is_some_and(|name| {
            name != old && call.named_labels().any(|(label, _, _, _)| label == name)
        }) {
            return Err("a call already uses the new parameter name");
        }
        if call
            .named_labels()
            .filter(|(name, _, _, repeated)| *name == old && !repeated)
            .take(2)
            .count()
            > 1
        {
            return Err("a call supplies the same named argument more than once");
        }
        for (_, span, written, _) in call.named_labels().filter(|(name, _, _, _)| *name == old) {
            if dispatch.includes_other {
                return Err("the argument could invoke a different closure");
            }
            edits.push((span, written.to_owned()));
        }
    }
    Ok(edits)
}

fn rename_closure_parameter(
    server: &Server,
    path: &Path,
    local: &references::LocalBinding<'_>,
    external: Span,
    (text, lines): (&str, &LineIndex),
    new: &str,
    occurrence: Option<(&Path, Span)>,
) -> Result<WorkspaceEdit, String> {
    let spans =
        closure_parameter_spans(server, path, local, external, text, Some(new), occurrence)?;
    let mut changes = HashMap::with_capacity(spans.len());
    for (edit_path, spans) in spans {
        let uri = server
            .uri_for(&edit_path)
            .ok_or("invalid closure or caller URI")?;
        let loaded;
        let (text, lines) = if edit_path == path {
            (text, lines)
        } else {
            loaded =
                rename_text(server, &edit_path).ok_or("a closure caller changed since indexing")?;
            (loaded.0.as_str(), &loaded.1)
        };
        let edits = parameter_text_edits(spans, text, lines, new)?;
        if !server.documents.contains_key(&edit_path)
            && !server
                .index
                .file(&edit_path)
                .is_some_and(FileIndex::matches_disk)
        {
            return Err("a closure or caller file changed while collecting edits".into());
        }
        changes.insert(uri, edits);
    }
    let start = local.analysis.scopes[local.scope].span.start;
    if factory::contains(&server.index, path, start) {
        factory::check_current_files(server)?;
    }
    Ok(WorkspaceEdit {
        changes: Some(changes),
        ..WorkspaceEdit::default()
    })
}

fn declared_parameter<'a>(
    local: &references::LocalBinding<'a>,
    range: lsp_types::Range,
) -> Result<&'a crate::analysis::Decl, &'static str> {
    use crate::analysis::ScopeKind;
    let kind = match local.analysis.scopes[local.scope].kind {
        ScopeKind::Function => DeclKind::Function,
        ScopeKind::Method => DeclKind::Method,
        _ => return Err("parameter rename requires a function or method declaration"),
    };
    if local.analysis.parse_error.is_some() {
        return Err("fix syntax errors in the parameter's file before renaming it");
    }
    let decl = local
        .analysis
        .decls
        .iter()
        .find(|decl| {
            decl.kind == kind
                && decl.params.iter().any(|param| {
                    param.name == local.origin.name
                        && param.name_range == Some(range)
                        && !param.variadic
                })
        })
        .ok_or("cannot rename this external binding as a parameter")?;
    Ok(decl)
}

#[derive(PartialEq, Eq)]
enum ParameterDestination {
    Project(DeclLocation),
    Other,
    Unknown,
}

fn trait_class(server: &Server, class: &str) -> bool {
    server
        .index
        .class_entries(class)
        .any(|(file, index)| file.decls[index].kind == DeclKind::Trait)
}

/// Intermediate traits and classes that directly or indirectly compose this trait.
fn trait_users(server: &Server, owner: &str) -> HashSet<String> {
    let mut users = HashSet::new();
    let mut pending = vec![owner.to_ascii_lowercase()];
    while let Some(name) = pending.pop() {
        if !users.insert(name.clone()) {
            continue;
        }
        pending.extend(
            server
                .index
                .subclass_locations(&name)
                .into_iter()
                .filter_map(|location| {
                    let edge = server.index.heritage_at(&location)?;
                    (edge.kind == HeritageKind::UsesTrait).then(|| edge.child.clone())
                }),
        );
    }
    users
}

fn trait_hosts(server: &Server, owner: &str) -> BTreeSet<String> {
    trait_users(server, owner)
        .into_iter()
        .filter(|class| !trait_class(server, class))
        .collect()
}

fn descendant_classes(server: &Server, owner: &str) -> BTreeSet<String> {
    let mut classes = BTreeSet::new();
    let mut pending = vec![owner.to_owned()];
    while let Some(class) = pending.pop() {
        if !classes.insert(class.clone()) {
            continue;
        }
        pending.extend(
            server
                .index
                .subclass_locations(&class)
                .into_iter()
                .filter_map(|location| {
                    let edge = server.index.heritage_at(&location)?;
                    (edge.kind == HeritageKind::Extends).then(|| edge.child.clone())
                }),
        );
    }
    classes
}

fn private_method_in_scope(server: &Server, scope: &str, name: &str) -> Option<DeclLocation> {
    use crate::analysis::MemberVisibility::Private;
    use crate::analysis::methods::{MethodDeclaration, MethodLookup, lookup};
    match lookup(&server.index, scope, name) {
        MethodLookup::Found(owner, method @ MethodDeclaration::Project(file, index), binding)
            if binding.visibility.unwrap_or_else(|| method.visibility()) == Private
                && binding
                    .composed_in
                    .as_deref()
                    .unwrap_or(&owner)
                    .eq_ignore_ascii_case(scope) =>
        {
            Some(DeclLocation {
                path: file.path.clone(),
                index,
            })
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct MethodCallScope<'a> {
    name: &'a str,
    owner: Option<&'a str>,
    instance: bool,
    late_bound: bool,
}

type ParameterDestinations = smallvec::SmallVec<[ParameterDestination; 1]>;

impl MethodCallScope<'_> {
    fn receiver(self, server: &Server, class: &str, destinations: &mut ParameterDestinations) {
        use crate::analysis::MemberVisibility::Private;
        use crate::analysis::methods::{MethodDeclaration, MethodLookup, lookup};
        use ParameterDestination::{Other, Project, Unknown};

        if self.instance
            && let Some(owner) = self.owner
            && let Some(private) = private_method_in_scope(server, owner, self.name)
        {
            let class = server.index.canonical_class(class);
            if class.eq_ignore_ascii_case(owner)
                || server
                    .index
                    .ancestors(&class.to_lowercase())
                    .iter()
                    .any(|parent| parent.eq_ignore_ascii_case(owner))
            {
                destinations.push(Project(private));
                return;
            }
            if server
                .index
                .ancestors(&owner.to_lowercase())
                .iter()
                .any(|parent| parent.eq_ignore_ascii_case(class))
            {
                // An object typed as an ancestor can still belong to this
                // private scope at runtime.
                destinations.push(Project(private));
            }
        }
        let classes = if self.late_bound {
            descendant_classes(server, class)
        } else {
            BTreeSet::from([class.to_owned()])
        };
        for class in classes {
            destinations.push(match lookup(&server.index, &class, self.name) {
                MethodLookup::Found(
                    owner,
                    method @ MethodDeclaration::Project(file, index),
                    binding,
                ) => {
                    let scope = binding.composed_in.as_deref().unwrap_or(&owner);
                    if binding.visibility.unwrap_or_else(|| method.visibility()) == Private
                        && !self
                            .owner
                            .is_some_and(|owner| scope.eq_ignore_ascii_case(owner))
                    {
                        Unknown
                    } else {
                        Project(DeclLocation {
                            path: file.path.clone(),
                            index,
                        })
                    }
                }
                MethodLookup::Found(_, MethodDeclaration::Builtin(_), _) => Other,
                _ => Unknown,
            });
        }
    }

    fn receiver_type(
        self,
        server: &Server,
        ty: &TypeRef,
        destinations: &mut ParameterDestinations,
    ) {
        let before = destinations.len();
        for branch in ty.alternatives() {
            if *branch == TypeRef::Scalar("null") {
                continue;
            }
            if let Some(class) = types::class_of(branch) {
                self.receiver(server, &class, destinations);
            } else {
                destinations.push(ParameterDestination::Unknown);
            }
        }
        if before == destinations.len() {
            destinations.push(ParameterDestination::Unknown);
        }
    }
}

fn parameter_destinations(
    server: &Server,
    path: &Path,
    members: &[MemberRef],
    targets: &[NamedCallTarget],
) -> ParameterDestinations {
    use ParameterDestination::{Other, Project, Unknown};

    let mut destinations = ParameterDestinations::new();
    let member = |target| match target {
        Some((_, util::MemberTarget::Project(location))) => Project(location),
        Some((_, util::MemberTarget::Builtin(_))) => Other,
        None => Unknown,
    };
    for target in targets {
        match target {
            NamedCallTarget::Function(candidates) => {
                destinations.push(selected_function(&server.index, candidates).map_or_else(
                    || {
                        if types::selected_builtin_function(&server.index, candidates).is_some() {
                            Other
                        } else {
                            Unknown
                        }
                    },
                    Project,
                ));
            }
            NamedCallTarget::ArrayWrapper(call) => {
                destinations.push(
                    selected_array_wrapper_destination(
                        &server.index,
                        &call.candidates,
                        call.argument_name.as_deref(),
                    )
                    .map_or(Other, Project),
                );
            }
            NamedCallTarget::SharedArraySafety(safety) => {
                if safety
                    .native
                    .iter()
                    .any(|hop| !hop.is_active(&server.index))
                    || safety.wrappers.iter().any(|call| {
                        selected_array_wrapper(
                            &server.index,
                            &call.candidates,
                            call.argument_name.as_deref(),
                        )
                        .is_none()
                    })
                {
                    destinations.push(Other);
                }
            }
            NamedCallTarget::Member(index) => {
                let Some(reference) = members.get(*index as usize) else {
                    destinations.push(Unknown);
                    continue;
                };
                let call = MethodCallScope {
                    name: &reference.name,
                    owner: reference.enclosing_class.as_deref(),
                    instance: !reference.is_static,
                    late_bound: reference.call_syntax.late_static(),
                };
                if let Some(owner) = call.owner.filter(|owner| trait_class(server, owner)) {
                    let hosts = trait_hosts(server, owner);
                    if hosts.is_empty() {
                        destinations.push(Unknown);
                    }
                    for host in &hosts {
                        let scoped = MethodCallScope {
                            owner: Some(host),
                            ..call
                        };
                        match reference.receiver {
                            Receiver::This => MethodCallScope {
                                late_bound: true,
                                ..scoped
                            }
                            .receiver(server, host, &mut destinations),
                            Receiver::SelfType => scoped.receiver(server, host, &mut destinations),
                            Receiver::Parent => {
                                if let Some(parent) = server.index.class_parent(host) {
                                    scoped.receiver(server, &parent, &mut destinations);
                                } else {
                                    destinations.push(Unknown);
                                }
                            }
                            _ => {
                                if let Some(receiver) =
                                    references::method_receiver_for_ref(server, reference)
                                {
                                    scoped.receiver_type(server, &receiver, &mut destinations);
                                } else {
                                    destinations.push(Unknown);
                                }
                            }
                        }
                    }
                } else if let Some(receiver) =
                    references::method_receiver_for_ref(server, reference)
                {
                    call.receiver_type(server, &receiver, &mut destinations);
                } else {
                    destinations.push(Unknown);
                }
            }
            NamedCallTarget::MethodCallable {
                name,
                receiver,
                scope,
                method_static,
                late_static,
            } => {
                let call = MethodCallScope {
                    name,
                    owner: scope.as_deref(),
                    instance: !method_static,
                    late_bound: *late_static,
                };
                let receiver = types::resolve_value(&server.index, receiver);
                if let Some(owner) = call.owner.filter(|owner| trait_class(server, owner)) {
                    let hosts = trait_hosts(server, owner);
                    if hosts.is_empty() {
                        destinations.push(Unknown);
                    }
                    for host in &hosts {
                        let scoped = MethodCallScope {
                            owner: Some(host),
                            ..call
                        };
                        if types::class_of(&receiver)
                            .is_some_and(|class| class.eq_ignore_ascii_case(owner))
                        {
                            scoped.receiver(server, host, &mut destinations);
                        } else {
                            scoped.receiver_type(server, &receiver, &mut destinations);
                        }
                    }
                } else {
                    call.receiver_type(server, &receiver, &mut destinations);
                }
            }
            NamedCallTarget::Constructor(class) => {
                destinations.push(member(util::constructor_target(server, class)));
            }
            NamedCallTarget::AnonymousConstructor(target) => {
                let resolved = match target.as_ref() {
                    AnonymousConstructor::Declared(index) => Project(DeclLocation {
                        path: path.to_owned(),
                        index: *index,
                    }),
                    _ => member(util::anonymous_constructor_target(server, target)),
                };
                destinations.push(resolved);
            }
            NamedCallTarget::Closure(_) => destinations.push(Other),
            NamedCallTarget::Unknown
            | NamedCallTarget::UnknownMember
            | NamedCallTarget::IndirectValue(_) => destinations.push(Unknown),
            NamedCallTarget::DeferredForwarder(target) => {
                destinations.push(match resolve_forwarder(&server.index, target) {
                    ForwarderResolution::Ambiguous => Unknown,
                    ForwarderResolution::Builtin(_) | ForwarderResolution::Ordinary => Other,
                });
            }
            NamedCallTarget::DeferredCallable { target, scope, .. } => {
                let resolved = NamedCallTarget::resolve_deferred_callable(
                    &server.index,
                    target,
                    scope.as_ref(),
                );
                destinations.extend(parameter_destinations(server, path, members, &resolved));
            }
        }
    }
    destinations
}

pub(super) fn parameter_call_references(
    server: &Server,
    path: &Path,
    local: &references::LocalBinding<'_>,
    include_vendor: bool,
    range: impl Fn(Span) -> Range,
) -> Vec<references::Hit> {
    let mut hits = Vec::new();
    let Some(span) = external_binding(local) else {
        return hits;
    };
    if closure_scope(local) && local.analysis.parse_error.is_none() {
        let start = local.analysis.scopes[local.scope].span.start;
        for (ordinal, call) in local.analysis.calls.iter().enumerate() {
            if ordinal % 64 == 0 {
                server.check_cancelled();
                if server.is_cancelled() {
                    break;
                }
            }
            let crate::analysis::CallTarget::Callable(target) = &call.target else {
                continue;
            };
            let dispatch = ClosureDispatch::of(target, path, start);
            if dispatch.includes_closure && !dispatch.includes_other {
                hits.extend(
                    call.named_labels()
                        .filter(|(name, ..)| *name == local.origin.name)
                        .map(|(_, span, ..)| references::Hit {
                            path: path.to_owned(),
                            span,
                            range: Some(range(span)),
                            write: false,
                            declaration: false,
                        }),
                );
            }
        }
        let name = local.origin.name.as_str();
        for (ordinal, (file, call)) in server.index.named_deferred_callers().enumerate() {
            if ordinal % 64 == 0 {
                server.check_cancelled();
                if server.is_cancelled() {
                    break;
                }
            }
            if (!include_vendor && file.vendor)
                || !call.labels.iter().any(|label| label.name == name)
                || !file.is_current()
                || !call.forwards_at_runtime(&server.index)
            {
                continue;
            }
            if unique_closure_target(&server.index, &file.path, &call.targets).is_some_and(
                |signature| signature.start == start && signature.source_path(&file.path) == path,
            ) {
                hits.extend(
                    call.labels
                        .iter()
                        .filter(|label| label.name == name)
                        .map(|label| references::Hit {
                            path: file.path.clone(),
                            span: label.span,
                            range: None,
                            write: false,
                            declaration: false,
                        }),
                );
            }
        }
        return hits;
    }
    let Ok(decl) = declared_parameter(local, range(span)) else {
        return hits;
    };
    let (locations, callable_name) = match decl.container.as_deref() {
        Some(owner) => (
            server
                .index
                .member_decls(owner, MemberKind::Method, &decl.name),
            &decl.name,
        ),
        None => (server.index.function_decls(&decl.fqn), &decl.fqn),
    };
    let [target] = locations.as_slice() else {
        return hits;
    };
    let matches = |candidate: &ParameterDestination| matches!(candidate, ParameterDestination::Project(location) if location == target);
    let name = local.origin.name.as_str();
    for (ordinal, (file, call)) in server
        .index
        .named_callers(decl.kind, callable_name)
        .chain(server.index.named_deferred_callers())
        .enumerate()
    {
        if ordinal % 64 == 0 {
            server.check_cancelled();
            if server.is_cancelled() {
                break;
            }
        }
        if (!include_vendor && file.vendor)
            || (call.wrapper_parameter().is_none()
                && !call.labels.iter().any(|label| label.name == name))
            || !call.forwards_at_runtime(&server.index)
        {
            continue;
        }
        let destinations =
            parameter_destinations(server, &file.path, &file.member_refs, &call.targets);
        if !destinations.iter().any(matches)
            || (call.targets.iter().any(|target| {
                matches!(
                    target,
                    NamedCallTarget::ArrayWrapper(_) | NamedCallTarget::SharedArraySafety(_)
                )
            }) && !destinations.iter().all(matches))
        {
            continue;
        }
        if !server.documents.contains_key(&file.path) && !file.matches_disk() {
            continue;
        }
        if let Some(ordinal) = call.wrapper_parameter()
            && let Some(decl) = file.decls.get(ordinal as usize)
            && let Some(location) = selected_function(&server.index, &[decl.fqn.as_str()])
            && location.path == file.path
            && location.index == ordinal as usize
        {
            let _ = visit_array_wrapper_callers(
                server,
                location,
                |_| Ok(()),
                |caller| {
                    if let Ok((file, argument)) = caller
                        && (include_vendor || !file.vendor)
                    {
                        hits.extend(
                            argument
                                .labels()
                                .iter()
                                .filter(|label| label.name == name)
                                .map(|label| references::Hit {
                                    path: file.path.clone(),
                                    span: label.span,
                                    range: None,
                                    write: false,
                                    declaration: false,
                                }),
                        );
                    }
                    Ok(())
                },
            );
            continue;
        }
        hits.extend(
            call.labels
                .iter()
                .filter(|label| label.name == name)
                .map(|label| references::Hit {
                    path: file.path.clone(),
                    span: label.span,
                    range: None,
                    write: false,
                    declaration: false,
                }),
        );
    }
    hits
}

type ParameterEdits = HashMap<PathBuf, Vec<(Span, String)>>;

struct ParameterRename<'a> {
    declarations: HashMap<DeclLocation, &'a crate::analysis::ParamInfo>,
    edits: ParameterEdits,
}

fn named_parameter_uses<'a>(
    server: &'a Server,
    path: &Path,
    decl: &crate::analysis::Decl,
    old: &str,
    new: Option<&str>,
    required_call: Option<(&Path, Span)>,
) -> Result<ParameterRename<'a>, &'static str> {
    if !server.parameter_rename_index_ready() {
        return Err("parameter rename requires a complete, up-to-date workspace index");
    }
    let (locations, name) = if decl.kind == DeclKind::Method {
        let owner = decl.container.as_deref().ok_or("the method has no class")?;
        (
            server
                .index
                .member_decls(owner, MemberKind::Method, &decl.name),
            decl.name.as_str(),
        )
    } else {
        (server.index.function_decls(&decl.fqn), decl.fqn.as_str())
    };
    let [target] = locations.as_slice() else {
        return Err("the callable declaration is ambiguous");
    };
    if target.path != path
        || !server
            .index
            .decl(target)
            .is_some_and(|indexed| indexed.name_span == decl.name_span)
    {
        return Err("the callable declaration is not a current workspace source");
    }
    let mut slots = decl
        .params
        .iter()
        .enumerate()
        .filter(|(_, param)| param.name == old);
    let (slot, _) = slots
        .next()
        .ok_or("parameter is absent from the declaration")?;
    if slots.next().is_some() {
        return Err("the callable has duplicate parameter names");
    }

    let mut group = HashSet::from([target.clone()]);
    let mut call_names = HashSet::from([name.to_ascii_lowercase()]);
    if decl.kind == DeclKind::Method {
        let constructor = name.eq_ignore_ascii_case("__construct");
        if (requires_special_parameter_dispatch(name) && !constructor)
            || (util::is_private_method(decl) && constructor)
        {
            return Err("this method needs specialized dispatch analysis for parameter rename");
        }
        let (methods, exposures) = parameter_method_group(server, target, decl)?;
        if methods.len() > 1 && exposures.keys().any(|name| name == "__construct") {
            return Err("constructors in a hierarchy can have independent parameter lists");
        }
        group = methods;
        for (name, owners) in exposures {
            if requires_special_parameter_dispatch(&name) && name != "__construct" {
                return Err(
                    "a trait alias needs specialized dispatch analysis for parameter rename",
                );
            }
            check_parameter_dispatch(
                server,
                &group,
                &owners.iter().map(String::as_str).collect(),
                &name,
            )?;
            call_names.insert(name);
        }
    }
    let mut declarations = HashMap::with_capacity(group.len());
    for location in group {
        let file = server
            .index
            .file_for(&location)
            .ok_or("a declaration is unavailable")?;
        if file.vendor || (!server.documents.contains_key(&file.path) && !file.matches_disk()) {
            return Err("a declaration is in a dependency or changed since indexing");
        }
        let member = &file.decls[location.index];
        let param = member
            .params
            .get(slot)
            .filter(|param| !param.variadic && param.name_range.is_some())
            .ok_or("an override has no corresponding non-variadic parameter")?;
        if member
            .params
            .iter()
            .filter(|other| other.name == param.name)
            .count()
            != 1
            || new.is_some_and(|name| {
                name != param.name && member.params.iter().any(|other| other.name == name)
            })
        {
            return Err("a declaration has conflicting parameter names");
        }
        declarations.insert(location, param);
    }
    let names: HashSet<_> = declarations
        .values()
        .map(|param| param.name.as_str())
        .collect();
    if names.len() > 1 {
        for location in declarations.keys() {
            let member = server
                .index
                .decl(location)
                .ok_or("a declaration is unavailable")?;
            if member.params.iter().enumerate().any(|(index, other)| {
                index != slot && (names.contains(other.name.as_str()) || other.variadic)
            }) {
                return Err("an override can bind a parameter name to a different slot");
            }
        }
    }
    if names
        .iter()
        .copied()
        .chain(new)
        .any(|name| server.index.has_unresolved_argument(decl.kind, name))
    {
        return Err("a named argument can target an unresolved callable");
    }

    let mut edits = ParameterEdits::new();
    let renames_instance_invoke =
        decl.kind == DeclKind::Method && call_names.len() == 1 && call_names.contains("__invoke");
    let direct = call_names
        .iter()
        .flat_map(|name| server.index.named_callers(decl.kind, name))
        .map(|(file, call)| (file, call, false));
    let deferred = server
        .index
        .named_deferred_callers()
        .map(|(file, call)| (file, call, true));
    for (index, (file, call, indirect)) in direct.chain(deferred).enumerate() {
        if index % 128 == 0 {
            server.check_cancelled();
            if server.is_cancelled() {
                return Err("rename cancelled");
            }
        }
        if decl.kind == DeclKind::Function
            && matches!(call.targets.as_ref(), [NamedCallTarget::UnknownMember])
        {
            continue;
        }
        let relevant = |label: &str| names.contains(label) || new == Some(label);
        let unpack = call
            .unpacks
            .iter()
            .any(|unpack| !file.is_current() || unpack.may_supply(&server.index, relevant));
        if !unpack && !call.labels.iter().any(|label| relevant(&label.name)) {
            continue;
        }
        if !call.forwarded_by.is_empty() {
            if !file.is_current() {
                return Err("a forwarded caller changed since indexing");
            }
            if call
                .forwarded_by
                .iter()
                .any(|forwarding| forwarding.shadow_changed(&server.index))
            {
                return Err(
                    "a declaration that can shadow the forwarding function changed since indexing",
                );
            }
        }
        let forwards = call.forwards_at_runtime(&server.index);
        if !forwards && !call.labels.iter().any(|label| label.shared) {
            continue;
        }
        let destinations =
            parameter_destinations(server, &file.path, &file.member_refs, &call.targets);
        let affected = |destination: &ParameterDestination| matches!(destination, ParameterDestination::Project(location) if declarations.contains_key(location));
        if !destinations.iter().any(affected) {
            if destinations.contains(&ParameterDestination::Unknown) {
                if indirect {
                    // Dynamic string calls only select functions or static methods.
                    if renames_instance_invoke
                        && let [target] = call.targets.as_ref()
                        && let Some(value) = target.indirect_value()
                        && file.is_current()
                        && value.is_string(&server.index)
                    {
                        continue;
                    }
                    return Err("a named argument can target an unresolved indirect callable");
                }
                if decl.kind == DeclKind::Method {
                    return Err("a named caller's method or constructor could not be resolved");
                }
            }
            continue;
        }
        if unpack {
            if let Some(ordinal) = call.wrapper_parameter() {
                add_array_wrapper_edits(server, file, ordinal, &names, new, &mut edits)?;
                continue;
            }
            return Err("cannot safely rename arguments of an unpacked call");
        }
        if !forwards {
            return Err("a shared argument array also has a call that no longer forwards");
        }
        // Calls through an interface can use the implementation's spelling.
        // Every old spelling has been checked against the same parameter slot.
        let renamed = |label: &str| names.contains(label) && new != Some(label);
        let count = call
            .labels
            .iter()
            .filter(|label| !label.repeated && renamed(&label.name))
            .count();
        if count > 1
            || new.is_some_and(|name| {
                call.labels.iter().any(|label| label.name == name)
                    && (count > 0 || !names.contains(name))
            })
        {
            return Err("a call already uses the new parameter name");
        }
        if count == 0 {
            continue;
        }
        if new == Some("callback")
            && call
                .forwarded_by
                .last()
                .is_some_and(|forwarding| forwarding.builtin == ForwardingBuiltin::CallUserFunc)
        {
            return Err("call_user_func reserves the named argument callback");
        }
        if !destinations.iter().all(affected) {
            return Err("a named argument can bind to different parameters at runtime");
        }
        if file.vendor || (!server.documents.contains_key(&file.path) && !file.matches_disk()) {
            return Err("a named caller is in a dependency or changed since indexing");
        }
        edits.entry(file.path.clone()).or_default().extend(
            call.labels
                .iter()
                .filter(|label| renamed(&label.name))
                .map(|label| (label.span, label.written().to_owned())),
        );
    }
    for (location, parameter) in &declarations {
        let member = server
            .index
            .decl(location)
            .ok_or("a declaration is unavailable")?;
        if member.kind != DeclKind::Method || !member.name.eq_ignore_ascii_case("__construct") {
            continue;
        }
        let owner = member
            .container
            .as_deref()
            .ok_or("the constructor has no class")?;
        for property in server
            .index
            .member_decls(owner, MemberKind::Property, &parameter.name)
        {
            let target = Target::Member {
                location: property.clone(),
                kind: MemberKind::Property,
            };
            if promoted_property_parameter(server, &target)
                .is_some_and(|(constructor, _)| constructor == *location)
            {
                promoted_property_uses(server, &property, owner, &parameter.name, new, &mut edits)?;
            }
        }
    }
    if let Some((path, span)) = required_call
        && !edits
            .get(path)
            .is_some_and(|edits| edits.iter().any(|(candidate, _)| *candidate == span))
    {
        return Err("the named argument is absent from the current index");
    }
    Ok(ParameterRename {
        declarations,
        edits,
    })
}

fn promoted_property_uses(
    server: &Server,
    property: &DeclLocation,
    owner: &str,
    old: &str,
    new: Option<&str>,
    edits: &mut ParameterEdits,
) -> Result<(), &'static str> {
    let owners = if trait_class(server, owner) {
        trait_users(server, owner)
    } else {
        HashSet::from([owner.to_owned()])
    };
    let mut classes =
        method_dispatch_classes(server, &owners.iter().map(String::as_str).collect())?;
    let related_traits: HashSet<_> = classes
        .iter()
        .flat_map(|class| server.index.declared_member_hierarchy(class))
        .collect();
    classes.extend(related_traits);
    for class in &classes {
        if server
            .index
            .class_entries(class)
            .any(|(file, _)| !server.documents.contains_key(&file.path) && !file.matches_disk())
        {
            return Err("a class in the promoted property's hierarchy changed since indexing");
        }
        for name in std::iter::once(old).chain(new.filter(|name| *name != old)) {
            if let Some(member) = util::member_target_in(server, class, MemberKind::Property, name)
                && !matches!(member, util::MemberTarget::Project(location) if location == *property)
            {
                return Err(
                    "the promoted property shares a name with another property in its hierarchy",
                );
            }
            if server
                .index
                .member_decls(class, MemberKind::Property, name)
                .iter()
                .any(|location| location != property)
            {
                return Err(
                    "the promoted property shares a name with another property in its hierarchy",
                );
            }
        }
    }

    let mut inspect = |file: &crate::analysis::index::FileIndex, reference: &MemberRef| {
        if reference.is_static {
            return Ok(());
        }
        if server.poll_request_cancellation() {
            return Err("rename cancelled");
        }
        let mut related = false;
        let mut unknown = false;
        let mut matches = 0;
        let mut alternatives = 0;
        if let Some(receiver) = references::method_receiver_for_ref(server, reference) {
            for branch in receiver.alternatives() {
                if *branch == TypeRef::Scalar("null") {
                    continue;
                }
                alternatives += 1;
                let Some(class) = types::class_of(branch) else {
                    unknown = true;
                    continue;
                };
                let class = server.index.canonical_class(&class).to_ascii_lowercase();
                related |= classes.contains(&class);
                if reference.name.as_ref() == old && server.index.declared_member_hierarchy(&class).iter().find_map(|owner| {
                    util::member_target_in(server, owner, MemberKind::Property, old)
                }).is_some_and(|member| matches!(member, util::MemberTarget::Project(location) if location == *property)) {
                    matches += 1;
                }
            }
        } else {
            unknown = true;
        }
        if reference.name.is_empty() {
            return if related {
                Err("a dynamic property access can use the promoted property")
            } else {
                Ok(())
            };
        }
        if reference.name.as_ref() != old {
            return if related || unknown {
                Err("an existing access could bind to the new property name")
            } else {
                Ok(())
            };
        }
        if matches == 0 && !related && !unknown {
            return Ok(());
        }
        if unknown || matches == 0 || matches != alternatives {
            return Err("a property access can resolve to more than one declaration");
        }
        if file.vendor || (!server.documents.contains_key(&file.path) && !file.matches_disk()) {
            return Err("a property access is in a dependency or changed since indexing");
        }
        edits
            .entry(file.path.clone())
            .or_default()
            .push((reference.span, old.to_owned()));
        Ok(())
    };
    let names = std::iter::once(old)
        .chain(new.filter(|name| *name != old))
        .chain([""]);
    for name in names {
        for (file, index) in server
            .index
            .reference_entries(ReferenceKind::Member(MemberKind::Property), name)
        {
            inspect(file, &file.member_refs[index])?;
        }
    }
    for file in server.index.files().filter(|file| file.vendor) {
        for reference in &file.member_refs {
            if reference.kind == MemberKind::Property
                && (reference.name.as_ref() == old
                    || new == Some(&reference.name)
                    || reference.name.is_empty())
            {
                inspect(file, reference)?;
            }
        }
    }
    let decl = server
        .index
        .decl(property)
        .ok_or("the promoted property declaration is unavailable")?;
    edits
        .entry(property.path.clone())
        .or_default()
        .push((util::var_span(decl.name_span), old.to_owned()));
    Ok(())
}

type MethodExposures = HashMap<String, HashSet<String>>;

fn parameter_method_group(
    server: &Server,
    target: &DeclLocation,
    decl: &crate::analysis::Decl,
) -> Result<(HashSet<DeclLocation>, MethodExposures), &'static str> {
    let owner = decl.container.as_deref().ok_or("the method has no class")?;
    let mut group = HashSet::from([target.clone()]);
    let mut exposures = MethodExposures::new();
    if !trait_class(server, owner)
        && (!util::is_private_method(decl) || !server.index.traits(owner).is_empty())
    {
        group.extend(parameter_contracts(
            server,
            target,
            [owner.to_owned()],
            &decl.name,
        )?);
    }
    let mut visited_traits = HashSet::new();
    loop {
        let traits: Vec<_> = group
            .iter()
            .filter(|location| {
                server
                    .index
                    .decl(location)
                    .and_then(|decl| decl.container.as_deref())
                    .is_some_and(|owner| trait_class(server, owner))
                    && visited_traits.insert((*location).clone())
            })
            .cloned()
            .collect();
        if traits.is_empty() {
            break;
        }
        for location in traits {
            let method = server
                .index
                .decl(&location)
                .ok_or("a trait declaration is unavailable")?;
            let owner = method
                .container
                .as_deref()
                .ok_or("the trait method has no owner")?;
            for (name, owners) in trait_parameter_exposures(server, &location, owner, &method.name)?
            {
                // Trait aliases can satisfy contracts whose exposed names
                // differ from the source declaration.
                group.extend(parameter_contracts(
                    server,
                    &location,
                    owners.iter().cloned(),
                    &name,
                )?);
                exposures.entry(name).or_default().extend(owners);
            }
        }
    }
    for location in &group {
        let method = server
            .index
            .decl(location)
            .ok_or("a method declaration is unavailable")?;
        let owner = method.container.as_ref().ok_or("the method has no class")?;
        exposures
            .entry(method.name.to_ascii_lowercase())
            .or_default()
            .insert(owner.to_string());
    }
    Ok((group, exposures))
}

fn parameter_contracts(
    server: &Server,
    location: &DeclLocation,
    owners: impl IntoIterator<Item = String>,
    name: &str,
) -> Result<Vec<DeclLocation>, &'static str> {
    method_contract_group(
        server,
        location,
        owners,
        name,
        parameter_method_declarations,
        true,
    )
    .map_err(|_| "the method has an external inheritance contract")
}

fn parameter_method_declarations(
    server: &Server,
    class: &str,
    name: &str,
) -> Vec<MethodDeclaration> {
    use crate::analysis::methods::{MethodDeclaration as ResolvedMethod, MethodLookup, lookup};
    let mut declarations = definition::method_declarations(server, class, name);
    if server.index.traits(class).is_empty()
        || private_method_in_scope(server, class, name).is_some()
    {
        return declarations;
    }
    if declarations.is_empty()
        && let MethodLookup::Found(_, ResolvedMethod::Project(file, index), binding) =
            lookup(&server.index, class, name)
        && binding.composed_in.as_deref() == Some(class)
        && !binding.visibility.map_or_else(
            || util::is_private_method(&file.decls[index]),
            |visibility| visibility == crate::analysis::MemberVisibility::Private,
        )
    {
        declarations.push(MethodDeclaration::Project(DeclLocation {
            path: file.path.clone(),
            index,
        }));
    }
    for location in
        crate::analysis::methods::abstract_trait_requirements(&server.index, class, name)
    {
        let method = MethodDeclaration::Project(location);
        if !declarations.contains(&method) {
            declarations.push(method);
        }
    }
    declarations
}

fn trait_parameter_exposures(
    server: &Server,
    location: &DeclLocation,
    owner: &str,
    name: &str,
) -> Result<MethodExposures, &'static str> {
    use crate::analysis::methods::{MethodDeclaration, MethodLookup, lookup};

    let abstract_requirement = server.index.file_for(location).is_some_and(|file| {
        crate::analysis::methods::abstract_method(&MethodDeclaration::Project(file, location.index))
    });
    let users = trait_users(server, owner);
    if users.iter().any(|user| {
        server
            .index
            .class_entries(user)
            .any(|(file, _)| !server.documents.contains_key(&file.path) && !file.matches_disk())
    }) {
        return Err("a trait composition changed since indexing");
    }
    let mut exposures = MethodExposures::new();
    let mut visited = HashSet::new();
    let mut pending = vec![name.to_ascii_lowercase()];
    while let Some(name) = pending.pop() {
        if !visited.insert(name.clone()) {
            continue;
        }
        if server.poll_request_cancellation() {
            return Err("rename cancelled");
        }
        // Aliases can themselves be aliased by an enclosing trait or class.
        pending.extend(
            server
                .index
                .aliases_of_method_name(&name)
                .map(str::to_ascii_lowercase),
        );
        for user in &users {
            if abstract_requirement
                && crate::analysis::methods::abstract_trait_requirements(&server.index, user, &name)
                    .contains(location)
            {
                exposures
                    .entry(name.clone())
                    .or_default()
                    .insert(user.clone());
            }
            match lookup(&server.index, user, &name) {
                MethodLookup::Found(_, MethodDeclaration::Project(file, index), _)
                    if file.path == location.path && index == location.index =>
                {
                    exposures
                        .entry(name.clone())
                        .or_default()
                        .insert(user.clone());
                }
                // Keep unresolved exposures visible to the caller ambiguity check.
                MethodLookup::Conflict => {
                    exposures.entry(name.clone()).or_default();
                }
                _ => {}
            }
        }
    }
    Ok(exposures)
}

fn check_parameter_dispatch(
    server: &Server,
    group: &HashSet<DeclLocation>,
    owners: &HashSet<&str>,
    name: &str,
) -> Result<(), &'static str> {
    use crate::analysis::methods::{MethodDeclaration, MethodLookup, lookup};

    let invokes_object = name.eq_ignore_ascii_case("__invoke");
    let mut inherited = HashSet::new();
    for &owner in owners {
        if let Some(private) = private_method_in_scope(server, owner, name) {
            if invokes_object {
                return Err(
                    "a non-public __invoke has different dispatch for explicit and object calls",
                );
            }
            if !group.contains(&private) {
                return Err("the method can dispatch outside the parameter rename group");
            }
        } else {
            inherited.insert(owner);
        }
    }
    for class in method_dispatch_classes(server, &inherited)? {
        if server.poll_request_cancellation() {
            return Err("rename cancelled");
        }
        match lookup(&server.index, &class, name) {
            MethodLookup::Found(_, method @ MethodDeclaration::Project(file, index), binding)
                if group.contains(&DeclLocation {
                    path: file.path.clone(),
                    index,
                }) =>
            {
                if invokes_object
                    && (method.is_static()
                        || binding.visibility.unwrap_or_else(|| method.visibility())
                            != crate::analysis::MemberVisibility::Public)
                {
                    return Err("a non-public or static __invoke has unsupported dispatch");
                }
            }
            MethodLookup::Missing => {}
            _ if private_method_in_scope(server, &class, name).is_some() => {}
            _ => return Err("the method can dispatch outside the parameter rename group"),
        }
    }
    Ok(())
}

fn method_dispatch_classes(
    server: &Server,
    owners: &HashSet<&str>,
) -> Result<HashSet<String>, &'static str> {
    let mut classes = HashSet::new();
    // Walk in each direction separately so a common parent does not drag
    // unrelated sibling methods into the rename.
    for ascend in [true, false] {
        let mut seen = HashSet::new();
        let mut pending: Vec<_> = owners.iter().map(|owner| (*owner).to_owned()).collect();
        while let Some(class) = pending.pop() {
            if !seen.insert(class.clone()) {
                continue;
            }
            server.check_cancelled();
            if server.is_cancelled() {
                return Err("rename cancelled");
            }
            if ascend {
                pending.extend(server.index.parents(&class));
            } else {
                pending.extend(server.index.subclass_locations(&class).iter().filter_map(
                    |location| {
                        let edge = server.index.heritage_at(location)?;
                        (edge.kind != HeritageKind::UsesTrait).then(|| edge.child.clone())
                    },
                ));
            }
        }
        classes.extend(seen);
    }
    Ok(classes)
}

fn parameter_binding_edits(
    analysis: &FileAnalysis,
    source: (&str, &LineIndex),
    member: &crate::analysis::Decl,
    param: &crate::analysis::ParamInfo,
    new: &str,
    edits: &mut Vec<(Span, String)>,
) -> Result<(), &'static str> {
    let (text, lines) = source;
    let range = param
        .name_range
        .ok_or("an override's parameter position is unavailable")?;
    let offset = lines.offset(text, range.start);
    let local = references::LocalBinding::at(analysis, offset + 1)
        .filter(|local| local.origin.name == param.name)
        .ok_or("an override's parameter binding is unavailable")?;
    let external = external_binding(&local)
        .filter(|span| span.start as usize == offset)
        .ok_or("an override's parameter declaration changed")?;
    let decl = declared_parameter(&local, range)?;
    if decl.name_span != member.name_span {
        return Err("an override's declaration changed");
    }
    check_local_rename(&local, text, Some(new), Some(external))?;
    collect_parameter_spans(
        &local,
        parameter_doc_span(local.analysis, decl.name_span),
        text,
        edits,
    )
}

fn parameter_doc_span(analysis: &FileAnalysis, name_span: Span) -> Option<Span> {
    analysis
        .parameter_doc_spans
        .iter()
        .find_map(|(name, doc)| (*name == name_span).then_some(*doc))
}

fn collect_parameter_spans(
    local: &references::LocalBinding<'_>,
    doc_span: Option<Span>,
    text: &str,
    edits: &mut Vec<(Span, String)>,
) -> Result<(), &'static str> {
    let old = &local.origin.name;
    edits.extend(
        local
            .occurrences()
            .map(|(_, var)| (util::var_span(var.span), old.clone())),
    );
    if let Some(span) = doc_span {
        let doc = text
            .get(span.start as usize..span.end as usize)
            .filter(|doc| doc.starts_with("/**") && doc.ends_with("*/"))
            .ok_or("the callable's PHPDoc changed since it was parsed")?;
        for offset in crate::analysis::docblock::parameter_name_offsets(doc, old) {
            let start = span.start + offset as u32;
            edits.push((
                Span {
                    start,
                    end: start + old.len() as u32,
                },
                old.clone(),
            ));
        }
    }
    Ok(())
}

fn rename_parameter(
    server: &Server,
    path: &Path,
    local: &references::LocalBinding<'_>,
    decl: &crate::analysis::Decl,
    source: (&str, &LineIndex),
    new: &str,
    required_call: Option<(&Path, Span)>,
) -> Result<WorkspaceEdit, String> {
    let old = &local.origin.name;
    if old == new {
        return Ok(WorkspaceEdit::default());
    }
    let ParameterRename {
        declarations,
        mut edits,
    } = named_parameter_uses(server, path, decl, old, Some(new), required_call)?;
    let mut closed_sources: HashSet<_> = declarations
        .keys()
        .filter(|location| !server.documents.contains_key(&location.path))
        .map(|location| location.path.clone())
        .collect();
    collect_parameter_spans(
        local,
        parameter_doc_span(local.analysis, decl.name_span),
        source.0,
        edits.entry(path.to_owned()).or_default(),
    )?;
    let mut others = HashMap::<_, Vec<_>>::new();
    for (location, param) in declarations {
        let member = server
            .index
            .decl(&location)
            .ok_or("a declaration is unavailable")?;
        if param.name != new && !(location.path == path && member.name_span == decl.name_span) {
            others
                .entry(location.path)
                .or_default()
                .push((member, param));
        }
    }
    for edit_path in others.keys() {
        edits.entry(edit_path.clone()).or_default();
    }
    let mut changes = HashMap::new();
    for (edit_path, mut spans) in edits {
        server.check_cancelled();
        if server.is_cancelled() {
            return Err("rename cancelled".into());
        }
        let uri = server.uri_for(&edit_path).ok_or("invalid caller URI")?;
        let loaded;
        let (text, lines) = if edit_path == path {
            source
        } else {
            loaded = rename_text(server, &edit_path)
                .ok_or("a named caller changed since it was indexed")?;
            (loaded.0.as_str(), &loaded.1)
        };
        if let Some(declarations) = others.get(&edit_path) {
            let analyzed;
            let analysis = if edit_path == path {
                local.analysis
            } else if let Some(analysis) = server.analyses.get(&edit_path) {
                analysis
            } else {
                analyzed = crate::analysis::analyze_navigation_at(
                    &edit_path,
                    text.as_bytes(),
                    (&server.config).into(),
                );
                &analyzed
            };
            for (member, param) in declarations {
                parameter_binding_edits(analysis, (text, lines), member, param, new, &mut spans)?;
            }
        }
        let edits = parameter_text_edits(spans, text, lines, new)?;
        if !server.documents.contains_key(&edit_path) {
            closed_sources.insert(edit_path);
        }
        changes.insert(uri, edits);
    }
    if closed_sources.iter().any(|path| {
        !server
            .index
            .file(path)
            .is_some_and(|file| file.matches_disk())
    }) {
        return Err("a source file changed while collecting parameter edits".into());
    }
    Ok(WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    })
}

fn parameter_text_edits(
    mut spans: Vec<(Span, String)>,
    text: &str,
    lines: &LineIndex,
    new: &str,
) -> Result<Vec<TextEdit>, String> {
    spans.sort_unstable_by_key(|(span, _)| (span.start, span.end));
    spans.dedup();
    let mut edits = Vec::with_capacity(spans.len());
    let mut previous_end = 0;
    for (span, expected) in spans {
        if span.start < previous_end
            || text.get(span.start as usize..span.end as usize) != Some(expected.as_str())
        {
            return Err("a named argument or parameter changed since it was indexed".into());
        }
        previous_end = span.end;
        let start = lines.position(text, span.start as usize);
        let end = lines.position(text, span.end as usize);
        edits.push(TextEdit::new(
            lsp_types::Range::new(start, end),
            new.to_owned(),
        ));
    }
    Ok(edits)
}

fn rename_text(server: &Server, path: &Path) -> Option<(String, crate::document::LineIndex)> {
    if server.documents.contains_key(path) {
        return server.line_index(path);
    }
    let file = server.index.file(path)?;
    if !file.matches_disk() {
        return None;
    }
    let (text, lines) = server.line_index(path)?;
    (text.len() as u64 == file.len && file.matches_disk()).then_some((text, lines))
}

fn check_deferred_callable_name_rename(
    server: &Server,
    target: &Target,
    overrides: &[DeclLocation],
) -> Result<(), &'static str> {
    let location = match target {
        Target::Function(name) => selected_function(&server.index, &[name]),
        Target::Member {
            location,
            kind: MemberKind::Method,
        } => Some(location.clone()),
        _ => None,
    };
    let Some(location) = location else {
        return Ok(());
    };
    for (ordinal, (_, call)) in server.index.deferred_callers().enumerate() {
        if ordinal % 64 == 0 {
            server.check_cancelled();
            if server.is_cancelled() {
                return Err("rename cancelled");
            }
        }
        let CallReceiver::DeferredCallable(callback) = call.receiver else {
            continue;
        };
        if crate::analysis::callables::literal_name_targets(&server.index, callback)
            .iter()
            .flat_map(|branch| references::callable_declarations(server, branch))
            .any(|target| target == location || overrides.contains(&target))
        {
            return Err(
                "an indirect callable uses this name as a string; update the string with the declaration",
            );
        }
    }
    Ok(())
}

fn rename_target(server: &Server, target: Target, new_name: &str) -> Result<WorkspaceEdit, String> {
    if !valid_identifier(new_name) {
        return Err(format!("`{new_name}` is not a valid PHP identifier"));
    }
    if is_promoted_property(server, &target) {
        return Err("constructor property promotion requires a coordinated property rename".into());
    }
    if let Target::TraitAlias(alias) = &target {
        check_trait_alias_rename(server, alias, Some(new_name))?;
    }
    if matches!(&target, Target::Class(fqn) if crate::analysis::is_anonymous_class(fqn)) {
        return Err("anonymous classes have no name to rename".to_owned());
    }
    if matches!(&target, Target::Class(fqn) if server.index.canonical_class(fqn) != fqn) {
        return Err("rename the original class or edit the class_alias declaration".to_owned());
    }
    if matches!(
        &target,
        Target::Member {
            kind: MemberKind::Method,
            ..
        }
    ) && is_magic_method_name(new_name)
    {
        return Err(format!(
            "cannot rename a method to PHP's magic method `{new_name}`"
        ));
    }
    match &target {
        Target::Variable { .. } => {}
        Target::BuiltinMember { .. } => {
            return Err("cannot rename an internal member".to_owned());
        }
        _ => {
            if references::declaration_hits(server, &target).is_empty() {
                return Err("the symbol has no declaration in this workspace".to_owned());
            }
        }
    }

    check_named_rename_destination(server, &target, new_name)?;
    let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
    // Renaming a method renames its whole override group; leaving overrides
    // behind would silently break the relationship.
    let overrides = override_group(server, &target)?;
    check_deferred_callable_name_rename(server, &target, &overrides)?;
    if let Target::Member {
        location,
        kind: MemberKind::Method,
    } = &target
    {
        check_method_rename_destination(server, location, &overrides, new_name)?;
    }
    let mut hits = references::find_for_rename(server, &target, &overrides);
    hits.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    for group in hits.chunk_by(|a, b| a.path == b.path) {
        let path = &group[0].path;
        let Some((text, lines)) = rename_text(server, path) else {
            return Err("a file changed since it was indexed; retry after indexing".to_owned());
        };
        let Some(uri) = server.uri_for(path) else {
            continue;
        };
        let edits = changes.entry(uri).or_default();
        for hit in group {
            let Some(written) = text.get(hit.span.start as usize..hit.span.end as usize) else {
                continue;
            };
            let mut span = identifier_span(&text, hit.span);
            let new_text = match &target {
                Target::Variable { .. } | Target::Member { .. } | Target::TraitAlias(_) => {
                    new_name.to_owned()
                }
                Target::BuiltinMember { .. } => continue,
                Target::Class(fqn) | Target::Function(fqn) | Target::Const(fqn) => {
                    let written = written.strip_prefix('$').unwrap_or(written);
                    let case_insensitive = !matches!(&target, Target::Const(_));
                    if let Some(suffix) = qualified_suffix(written) {
                        span.start += suffix as u32;
                        new_name.to_owned()
                    } else if let Some(replacement) =
                        qualified_replacement(written, fqn, new_name, case_insensitive)
                    {
                        replacement
                    } else {
                        // An alias identifier keeps the name from its import.
                        continue;
                    }
                }
            };
            edits.push(TextEdit {
                range: lsp_types::Range::new(
                    lines.position(&text, span.start as usize),
                    lines.position(&text, span.end as usize),
                ),
                new_text,
            });
        }
    }
    changes.retain(|_, edits| !edits.is_empty());
    if changes.is_empty() {
        return Err("no occurrences found".to_owned());
    }
    for edits in changes.values_mut() {
        edits.sort_by_key(|a| references::range_key(&a.range));
        edits.dedup_by(|a, b| a.range == b.range);
    }
    let moves = if server.rename_file_support
        && let Target::Class(fqn) = &target
    {
        psr4_move(server, fqn, new_name)?.unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(workspace_edit(server, changes, moves))
}

fn workspace_edit(
    server: &Server,
    changes: HashMap<Uri, Vec<TextEdit>>,
    moves: Vec<(Uri, Uri)>,
) -> WorkspaceEdit {
    if !moves.is_empty() {
        use lsp_types::{
            DocumentChangeOperation, DocumentChanges, OneOf,
            OptionalVersionedTextDocumentIdentifier, RenameFile, ResourceOp, TextDocumentEdit,
        };
        let mut changes: Vec<_> = changes.into_iter().collect();
        changes.sort_by(|(a, _), (b, _)| a.as_str().cmp(b.as_str()));
        let mut operations: Vec<_> = changes
            .into_iter()
            .map(|(uri, edits)| {
                let version = server
                    .path_for(&uri)
                    .and_then(|path| server.documents.get(&path))
                    .map(|document| document.version);
                DocumentChangeOperation::Edit(TextDocumentEdit {
                    text_document: OptionalVersionedTextDocumentIdentifier { uri, version },
                    edits: edits.into_iter().map(OneOf::Left).collect(),
                })
            })
            .collect();
        operations.extend(moves.into_iter().map(|(old_uri, new_uri)| {
            DocumentChangeOperation::Op(ResourceOp::Rename(RenameFile {
                old_uri,
                new_uri,
                options: None,
                annotation_id: None,
            }))
        }));
        return WorkspaceEdit {
            document_changes: Some(DocumentChanges::Operations(operations)),
            ..Default::default()
        };
    }
    WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    }
}

fn check_trait_alias_rename(
    server: &Server,
    alias: &references::TraitAliasTarget,
    new_name: Option<&str>,
) -> Result<(), String> {
    use crate::analysis::methods::{self, MethodLookup};
    if is_magic_method_name(&alias.name) || new_name.is_some_and(is_magic_method_name) {
        return Err("cannot rename a PHP magic method alias".to_owned());
    }
    let lookup = |owner: &str, name: &str| methods::lookup(&server.index, owner, name);
    let is_alias = |target| {
        matches!(target, MethodLookup::Found(_, _, binding)
        if binding.alias.is_some_and(|rule| rule.owner == alias.owner && rule.span == alias.span))
    };
    if !is_alias(lookup(&alias.owner, &alias.name)) {
        return Err("the trait method alias is unresolved or shadowed".to_owned());
    }
    let new_name = new_name.filter(|name| !name.eq_ignore_ascii_case(&alias.name));
    let mut seen = HashSet::from([alias.owner.clone()]);
    let mut pending = vec![alias.owner.clone()];
    while let Some(owner) = pending.pop() {
        server.check_cancelled();
        if server.is_cancelled() {
            break;
        }
        if !is_alias(lookup(&owner, &alias.name))
            || server.index.parents(&owner).iter().any(|parent| {
                let inherited = lookup(parent, &alias.name);
                !matches!(inherited, MethodLookup::Missing) && !is_alias(inherited)
            })
        {
            return Err(format!(
                "{}::{} participates in another method contract",
                owner, alias.name
            ));
        }
        if let Some(name) = new_name
            && !matches!(lookup(&owner, name), MethodLookup::Missing)
        {
            return Err(format!("{owner} already has a method named '{name}'"));
        }
        for edge in server.index.subclass_locations(&owner) {
            if let Some(edge) = server.index.heritage_at(&edge)
                && seen.insert(edge.child.clone())
            {
                pending.push(edge.child.clone());
            }
        }
    }
    Ok(())
}

/// Move single-class files that match the project's declared PSR-4 mapping.
fn psr4_move(
    server: &Server,
    fqn: &str,
    new_name: &str,
) -> Result<Option<Vec<(Uri, Uri)>>, String> {
    let locations = server.index.class_decls(fqn);
    let [location] = locations.as_slice() else {
        return Ok(None);
    };
    let Some(file) = server.index.file_for(location) else {
        return Ok(None);
    };
    if file.vendor
        || file
            .decls
            .iter()
            .filter(|decl| decl.kind.is_class_like())
            .count()
            != 1
    {
        return Ok(None);
    }
    let path = &location.path;
    let (_, short) = resolve::split_last(fqn);
    if short == new_name
        || path.file_name().and_then(|name| name.to_str()) != Some(&format!("{short}.php"))
        || !path.is_file()
    {
        return Ok(None);
    }
    let Some(actual) = path.canonicalize().ok() else {
        return Ok(None);
    };
    if !psr4_mappings(server, path).iter().any(|mapping| {
        mapping
            .path(fqn)
            .and_then(|path| path.canonicalize().ok())
            .as_ref()
            == Some(&actual)
    }) {
        return Ok(None);
    }
    let destination = path.with_file_name(format!("{new_name}.php"));
    file_move(server, path, &destination).map(Some)
}

struct Psr4Mapping {
    prefix: String,
    directory: PathBuf,
}

impl Psr4Mapping {
    fn path(&self, fqn: &str) -> Option<PathBuf> {
        let name = fqn.strip_prefix(&self.prefix)?;
        (!name.is_empty()).then(|| {
            let mut path = self.directory.clone();
            path.extend(name.split('\\'));
            path.set_extension("php");
            path
        })
    }
}

fn psr4_mappings(server: &Server, path: &Path) -> Vec<Psr4Mapping> {
    let Some(root) = server
        .roots
        .iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
    else {
        return Vec::new();
    };
    let Some(manifest) = path
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
        .map(|dir| dir.join("composer.json"))
        .find(|path| path.is_file() || server.documents.contains_key(path))
    else {
        return Vec::new();
    };
    let Some(json) = server
        .text(&manifest)
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    else {
        return Vec::new();
    };
    let base = manifest
        .parent()
        .expect("Composer manifest has a directory");
    let mut result = Vec::new();
    for section in ["autoload", "autoload-dev"] {
        if let Some(mappings) = json[section]["psr-4"].as_object() {
            for (prefix, dirs) in mappings {
                if !prefix.is_empty() && !prefix.ends_with('\\') {
                    continue;
                }
                let dirs = dirs
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or(std::slice::from_ref(dirs));
                result.extend(
                    dirs.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(|dir| Psr4Mapping {
                            prefix: prefix.clone(),
                            directory: crate::analysis::composer::normalize(base.join(dir)),
                        }),
                );
            }
        }
    }
    result
}

fn file_move(server: &Server, path: &Path, destination: &Path) -> Result<Vec<(Uri, Uri)>, String> {
    if path == destination {
        return Ok(Vec::new());
    }
    let directory = path.parent().ok_or("class file has no parent directory")?;
    let short = path
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or("invalid class filename")?;
    let case_only = path.parent() == destination.parent()
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .zip(destination.file_name().and_then(|name| name.to_str()))
            .is_some_and(|(old, new)| old.eq_ignore_ascii_case(new));
    let occupied = match std::fs::symlink_metadata(destination) {
        Ok(_) if case_only => {
            // On a case-insensitive filesystem metadata may resolve the
            // destination to the source. An exact directory entry is a
            // different destination, even when it is a hard link.
            let entries = std::fs::read_dir(directory).map_err(|err| err.to_string())?;
            let mut exact = false;
            for entry in entries {
                if Some(
                    entry
                        .map_err(|err| err.to_string())?
                        .file_name()
                        .as_os_str(),
                ) == destination.file_name()
                {
                    exact = true;
                    break;
                }
            }
            exact
        }
        Ok(_) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(err.to_string()),
    };
    if occupied || server.documents.contains_key(destination) {
        return Err(format!(
            "class file destination already exists: {}",
            destination.display()
        ));
    }
    let Some((old, new)) = server
        .uri_for(path)
        .zip(server.file_move_uri(path, destination))
    else {
        return Err("cannot encode class file URI".into());
    };
    if !case_only {
        return Ok(vec![(old, new)]);
    }
    for attempt in 0..100 {
        let intermediate = directory.join(format!(".php-analyzer-rename-{short}-{attempt}.tmp"));
        if server.documents.contains_key(&intermediate) {
            continue;
        }
        match std::fs::symlink_metadata(&intermediate) {
            Ok(_) => continue,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.to_string()),
        }
        let uri = server
            .file_move_uri(path, &intermediate)
            .ok_or("cannot encode intermediate file URI")?;
        return Ok(vec![(old, uri.clone()), (uri, new)]);
    }
    Err("no available intermediate path for case-only rename".to_owned())
}

/// The method target plus every override in its hierarchy, so a rename keeps
/// dynamic dispatch intact. Other member kinds rename only themselves.
fn override_group(server: &Server, target: &Target) -> Result<Vec<DeclLocation>, String> {
    let Target::Member {
        location,
        kind: MemberKind::Method,
    } = target
    else {
        return Ok(Vec::new());
    };
    let Some(decl) = server.index.decl(location) else {
        return Ok(Vec::new());
    };
    if is_magic_method_name(&decl.name) {
        return Err(format!("cannot rename PHP's magic method `{}`", decl.name));
    }
    related_methods(server, location, decl)
}

fn related_methods(
    server: &Server,
    location: &DeclLocation,
    decl: &crate::analysis::Decl,
) -> Result<Vec<DeclLocation>, String> {
    let Some(container) = decl.container.as_deref() else {
        return Ok(Vec::new());
    };
    if util::is_private_method(decl) {
        return Ok(Vec::new());
    }
    method_contract_group(
        server,
        location,
        [container.to_owned()],
        &decl.name,
        definition::method_declarations,
        false,
    )
}

fn method_contract_group(
    server: &Server,
    location: &DeclLocation,
    owners: impl IntoIterator<Item = String>,
    name: &str,
    local_methods: fn(&Server, &str, &str) -> Vec<MethodDeclaration>,
    link_local_contracts: bool,
) -> Result<Vec<DeclLocation>, String> {
    let mut classes: HashSet<_> = owners.into_iter().collect();
    let mut pending: Vec<_> = classes.iter().cloned().collect();
    let mut links: HashMap<MethodDeclaration, Vec<MethodDeclaration>> = HashMap::new();
    while let Some(class) = pending.pop() {
        if server.poll_request_cancellation() {
            return Ok(Vec::new());
        }

        let parents = server.index.parents(&class);
        let children = server.index.subclass_locations(&class);
        for neighbor in parents
            .iter()
            .cloned()
            .chain(children.iter().filter_map(|location| {
                let edge = server.index.heritage_at(location)?;
                (edge.kind != HeritageKind::UsesTrait).then(|| edge.child.clone())
            }))
        {
            if classes.insert(neighbor.clone()) {
                pending.push(neighbor);
            }
        }

        if link_local_contracts
            && !server.index.traits(&class).is_empty()
            && let Some(private) = private_method_in_scope(server, &class, name)
        {
            let implementation = MethodDeclaration::Project(private);
            for requirement in
                crate::analysis::methods::abstract_trait_requirements(&server.index, &class, name)
            {
                let requirement = MethodDeclaration::Project(requirement);
                links
                    .entry(implementation.clone())
                    .or_default()
                    .push(requirement.clone());
                links
                    .entry(requirement)
                    .or_default()
                    .push(implementation.clone());
            }
        }
        let mut methods = local_methods(server, &class, name);
        // A type with no declaration can still connect an inherited
        // implementation and an interface contract at a junction.
        if (parents.is_empty() && (!link_local_contracts || methods.len() < 2))
            || (methods.is_empty() && parents.len() == 1)
        {
            continue;
        }
        methods.extend(definition::parent_method_declarations_with(
            server,
            &class,
            name,
            local_methods,
        ));
        if let Some((first, rest)) = methods.split_first() {
            for other in rest {
                links.entry(first.clone()).or_default().push(other.clone());
                links.entry(other.clone()).or_default().push(first.clone());
            }
        }
    }

    let original = MethodDeclaration::Project(location.clone());
    let mut group = HashSet::from([original.clone()]);
    let mut pending = vec![original];
    let mut overrides = Vec::new();
    while let Some(method) = pending.pop() {
        for linked in links.remove(&method).into_iter().flatten() {
            if group.insert(linked.clone()) {
                pending.push(linked);
            }
        }
        match method {
            MethodDeclaration::Project(other) if &other != location => overrides.push(other),
            MethodDeclaration::Project(_) => {}
            MethodDeclaration::Builtin { class, name } => {
                return Err(format!(
                    "cannot rename a method that overrides PHP's {class}::{name}"
                ));
            }
        }
    }
    Ok(overrides)
}

fn is_magic_method_name(name: &str) -> bool {
    name.starts_with("__")
        && matches!(
            name.to_ascii_lowercase().as_str(),
            "__construct"
                | "__destruct"
                | "__call"
                | "__callstatic"
                | "__get"
                | "__set"
                | "__isset"
                | "__unset"
                | "__sleep"
                | "__wakeup"
                | "__serialize"
                | "__unserialize"
                | "__tostring"
                | "__invoke"
                | "__set_state"
                | "__clone"
                | "__debuginfo"
        )
}

fn requires_special_parameter_dispatch(name: &str) -> bool {
    is_magic_method_name(name) && !name.eq_ignore_ascii_case("__invoke")
}

fn check_method_rename_destination(
    server: &Server,
    original: &DeclLocation,
    overrides: &[DeclLocation],
    new_name: &str,
) -> Result<(), String> {
    let Some(method) = server.index.decl(original) else {
        return Ok(());
    };
    // Methods are case-insensitive. A case-only edit introduces no new name.
    if method.name.eq_ignore_ascii_case(new_name) {
        return Ok(());
    }
    let mut checked = HashSet::new();
    let mut pending = Vec::new();
    for location in std::iter::once(original).chain(overrides) {
        let Some(decl) = server.index.decl(location) else {
            continue;
        };
        let Some(owner) = decl.container.as_deref() else {
            continue;
        };
        server.check_cancelled();
        if server.is_cancelled() {
            return Ok(());
        }
        for inherited in server.index.declared_member_hierarchy(owner) {
            let local = inherited == owner;
            if checked.insert((inherited.clone(), local)) {
                check_existing_method(server, &inherited, new_name, local)?;
            }
        }
        if !util::is_private_method(decl) {
            pending.push(owner.to_owned());
        }
    }
    let mut visited = HashSet::new();
    while let Some(owner) = pending.pop() {
        if !visited.insert(owner.clone()) {
            continue;
        }
        server.check_cancelled();
        if server.is_cancelled() {
            return Ok(());
        }
        if checked.insert((owner.clone(), true)) {
            check_existing_method(server, &owner, new_name, true)?;
        }
        pending.extend(
            server
                .index
                .subclass_locations(&owner)
                .iter()
                .filter_map(|location| server.index.heritage_at(location))
                .map(|edge| edge.child.clone()),
        );
    }
    Ok(())
}

fn check_existing_method(
    server: &Server,
    owner: &str,
    name: &str,
    include_private: bool,
) -> Result<(), String> {
    // Private methods on an ancestor are independent. Private declarations
    // on the renamed type or a descendant still occupy the destination.
    let existing = server
        .index
        .member_decls(owner, MemberKind::Method, name)
        .iter()
        .any(|location| {
            server
                .index
                .decl(location)
                .is_some_and(|decl| include_private || !util::is_private_method(decl))
        });
    let builtin = server
        .index
        .builtins
        .class(owner)
        .and_then(|class| {
            crate::analysis::builtins::member(
                class,
                crate::analysis::builtins::MemberKind::Method,
                name,
            )
        })
        .is_some_and(|member| include_private || !util::has_private_modifier(member.detail));
    if existing || builtin {
        let owner = server
            .index
            .class_display_name(owner)
            .unwrap_or_else(|| owner.to_owned());
        return Err(format!(
            "cannot rename to `{name}`: {owner}::{name} already exists"
        ));
    }
    Ok(())
}

fn check_named_rename_destination(
    server: &Server,
    target: &Target,
    new_name: &str,
) -> Result<(), String> {
    let (kind, original) = match target {
        Target::Class(fqn) => (RefKind::Class, fqn),
        Target::Function(fqn) => (RefKind::Function, fqn),
        Target::Const(fqn) => (RefKind::Const, fqn),
        _ => return Ok(()),
    };
    let destination = renamed_fqn(original, new_name);
    if destination == *original
        || (kind != RefKind::Const && destination.eq_ignore_ascii_case(original))
    {
        return Ok(());
    }
    let builtin = match kind {
        RefKind::Class => server.index.builtins.class(&destination).is_some(),
        RefKind::Function => server.index.builtins.function(&destination).is_some(),
        RefKind::Const => server.index.builtins.constant(&destination).is_some(),
    };
    if builtin || server.index.has_named_declaration(kind, &destination) {
        return Err(format!(
            "cannot rename to `{new_name}`: `{destination}` is already declared"
        ));
    }
    Ok(())
}

/// The identifier span to rename and whether it names a local variable.
fn symbol_span(analysis: &FileAnalysis, text: &str, offset: usize) -> Option<(Span, bool)> {
    if let Some(index) = util::decl_at(analysis, offset) {
        return Some((
            identifier_span(text, analysis.decls[index].name_span),
            false,
        ));
    }
    if let Some(reference) = util::member_ref_at(analysis, offset) {
        return Some((identifier_span(text, reference.span), false));
    }
    if let Some(reference) = util::name_ref_at(analysis, offset) {
        return Some((identifier_span(text, reference.name.span), false));
    }
    let var = util::var_at(analysis, offset)?;
    if !references::renameable_var(&var.name) || dynamic_variable(text, var.span) {
        return None;
    }
    Some((util::var_span(var.span), true))
}

/// Drops a leading `$` so a property declaration renames its identifier.
fn identifier_span(text: &str, span: Span) -> Span {
    if text.as_bytes().get(span.start as usize) == Some(&b'$') {
        Span {
            start: span.start + 1,
            end: span.end,
        }
    } else {
        span
    }
}

fn target_fqn(target: &Target) -> Option<&str> {
    match target {
        Target::Class(fqn) | Target::Function(fqn) | Target::Const(fqn) => Some(fqn),
        _ => None,
    }
}

/// True when the variable token is part of `$$x` or `${x}`.
fn dynamic_variable(text: &str, span: Span) -> bool {
    let bytes = text.as_bytes();
    let start = (span.start as usize).saturating_sub(2);
    let end = (span.end as usize + 2).min(bytes.len());
    bytes[start..end]
        .windows(2)
        .any(|pair| pair == b"$$" || pair == b"${")
}

fn valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first == '_' || first.is_ascii_alphabetic() || !first.is_ascii()) {
        return false;
    }
    chars.all(|c| c == '_' || c.is_ascii_alphanumeric() || !c.is_ascii())
}

/// The final identifier of a legacy qualified name with internal trivia.
fn qualified_suffix(written: &str) -> Option<usize> {
    let bytes = written.as_bytes();
    if !php_lexer::qualified_name_has_trivia(bytes) {
        return None;
    }
    let mut separator = false;
    let last = php_lexer::qualified_name_parts(bytes)
        .filter(|token| !token.is_trivia())
        .inspect(|token| separator |= token.kind == php_lexer::TokenKind::NsSeparator)
        .last()?;
    (separator && last.end == written.len() && valid_identifier(&written[last.start..]))
        .then_some(last.start)
}

/// Rewrites a written name for a renamed declaration, preserving how it was
/// qualified. Returns `None` for an alias identifier that must not change.
///
/// `written` may be `\Vendor\Old`, `Vendor\Old`, or `Old`. A qualified written
/// form keeps its own prefix: it may be namespace-relative or use an alias, so
/// the resolved `old_fqn` prefix would point somewhere else.
fn qualified_replacement(
    written: &str,
    old_fqn: &str,
    new_name: &str,
    case_insensitive: bool,
) -> Option<String> {
    if written.starts_with('\\') {
        Some(format!("\\{}", renamed_fqn(old_fqn, new_name)))
    } else if let Some((written_prefix, _)) = written.rsplit_once('\\') {
        Some(format!("{written_prefix}\\{new_name}"))
    } else {
        let (_, last) = resolve::split_last(old_fqn);
        let same = if case_insensitive {
            last.eq_ignore_ascii_case(written)
        } else {
            last == written
        };
        same.then(|| new_name.to_owned())
    }
}

fn renamed_fqn(original: &str, new_name: &str) -> String {
    let (prefix, _) = resolve::split_last(original);
    if prefix.is_empty() {
        new_name.to_owned()
    } else {
        format!("{prefix}\\{new_name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::path::PathBuf;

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
    fn rename_from_a_closed_file_preserves_qualifiers_and_rejects_stale_edits() {
        let root =
            std::env::temp_dir().join(format!("php-analyzer-closed-rename-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let declaration = root.join("declaration.php");
        let usage = root.join("usage.php");
        let source = r"<?php /* 😀 */ namespace Lib; function render() {}";
        let caller = r"<?php \Lib\render();";
        std::fs::write(&declaration, source).unwrap();
        std::fs::write(&usage, caller).unwrap();
        let mut server = test_server(&[]);
        for path in [&declaration, &usage] {
            server.index.insert_prepared(
                crate::analysis::index::PreparedFile::read(
                    path.to_path_buf(),
                    false,
                    &server.config,
                )
                .unwrap(),
            );
        }
        let position = crate::document::LineIndex::new(source)
            .position(source, source.find("render").unwrap());
        let params = serde_json::json!({
            "textDocument": {"uri": server.uri_for(&declaration).unwrap()},
            "position": position,
        });
        let send = |server: &mut Server, method: &str, params| {
            crate::protocol::handle_request(
                server,
                Request::new(1i32.into(), method.to_owned(), params),
            )
            .response_result
        };
        let prepared = send(&mut server, "textDocument/prepareRename", params.clone()).unwrap();
        assert_eq!(prepared["placeholder"], "render");
        assert_eq!(
            prepared["range"]["start"],
            serde_json::to_value(position).unwrap()
        );
        let mut rename = params.clone();
        rename["newName"] = serde_json::json!("paint");
        let edit = send(&mut server, "textDocument/rename", rename.clone()).unwrap();
        assert_eq!(
            edit["changes"][server.uri_for(&usage).unwrap().as_str()][0]["newText"],
            r"\Lib\paint"
        );
        std::fs::write(&usage, "<?php // external change").unwrap();
        assert!(send(&mut server, "textDocument/rename", rename).is_err());
        std::fs::write(&declaration, "<?php // new origin").unwrap();
        assert!(
            send(&mut server, "textDocument/prepareRename", params)
                .unwrap()
                .is_null()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn psr4_rename_orders_text_edits_before_the_file_move() {
        let root = std::env::temp_dir().join(format!("php-analyzer-psr4-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        let path = root.join("src/Original.php");
        let source = "<?php namespace App; class Original {}";
        std::fs::write(&path, source).unwrap();
        std::fs::write(
            root.join("composer.json"),
            r#"{"autoload":{"psr-4":{"App\\":["src/"]}}}"#,
        )
        .unwrap();
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.roots.push(root.clone());
        server.open_document(path.clone(), 1, source.into());
        let offset = source.find("Original").unwrap();
        assert!(
            rename(&server, &path, offset, "Renamed")
                .unwrap()
                .changes
                .is_some()
        );
        server.rename_file_support = true;
        let edit = rename(&server, &path, offset, "Renamed").unwrap();
        let json = serde_json::to_value(edit).unwrap();
        let operations = json["documentChanges"].as_array().unwrap();
        assert_eq!(operations.len(), 2);
        assert_eq!(operations[0]["textDocument"]["version"], 1);
        assert_eq!(operations[0]["edits"][0]["newText"], "Renamed");
        assert_eq!(operations[1]["kind"], "rename");
        assert!(
            operations[1]["newUri"]
                .as_str()
                .unwrap()
                .ends_with("/src/Renamed.php")
        );
        let occupied_temp = root.join("src/.php-analyzer-rename-Original-0.tmp");
        std::fs::write(&occupied_temp, "keep me").unwrap();
        let edit =
            serde_json::to_value(rename(&server, &path, offset, "ORIGINAL").unwrap()).unwrap();
        let operations = edit["documentChanges"].as_array().unwrap();
        assert_eq!(operations.len(), 3);
        assert_eq!(operations[1]["newUri"], operations[2]["oldUri"]);
        assert!(
            operations[1]["newUri"]
                .as_str()
                .unwrap()
                .ends_with("Original-1.tmp")
        );
        assert!(
            operations[2]["newUri"]
                .as_str()
                .unwrap()
                .ends_with("/ORIGINAL.php")
        );
        let intermediate = server
            .path_for(&serde_json::from_value(operations[1]["newUri"].clone()).unwrap())
            .unwrap();
        std::fs::rename(&path, &intermediate).unwrap();
        std::fs::rename(intermediate, root.join("src/ORIGINAL.php")).unwrap();
        assert!(
            std::fs::read_dir(root.join("src"))
                .unwrap()
                .any(|entry| entry.unwrap().file_name() == "ORIGINAL.php")
        );
        std::fs::rename(root.join("src/ORIGINAL.php"), &path).unwrap();
        std::fs::write(root.join("src/Renamed.php"), "").unwrap();
        assert!(
            rename(&server, &path, offset, "Renamed")
                .unwrap_err()
                .contains("destination already exists")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn qualified_replacement_rules() {
        assert_eq!(
            qualified_replacement("\\Vendor\\Old", "Vendor\\Old", "New", true).as_deref(),
            Some("\\Vendor\\New")
        );
        assert_eq!(
            qualified_replacement("Vendor\\Old", "Vendor\\Old", "New", true).as_deref(),
            Some("Vendor\\New")
        );
        assert_eq!(
            qualified_replacement("Old", "Vendor\\Old", "New", true).as_deref(),
            Some("New")
        );
        // A namespace-relative or aliased prefix stays as written.
        assert_eq!(
            qualified_replacement("Sub\\Old", "App\\Sub\\Old", "New", true).as_deref(),
            Some("Sub\\New")
        );
        assert_eq!(
            qualified_replacement("V\\Old", "Vendor\\Old", "New", true).as_deref(),
            Some("V\\New")
        );
        // Case-insensitive only for classes/functions.
        assert_eq!(
            qualified_replacement("old", "Vendor\\Old", "New", true).as_deref(),
            Some("New")
        );
        assert_eq!(
            qualified_replacement("old", "Vendor\\Old", "New", false),
            None
        );
        // An alias identifier is not rewritten.
        assert_eq!(
            qualified_replacement("Alias", "Vendor\\Old", "New", true),
            None
        );
    }

    #[test]
    fn identifiers_follow_php_rules() {
        assert!(valid_identifier("New"));
        assert!(valid_identifier("_x9"));
        assert!(valid_identifier("Ünicode"));
        assert!(!valid_identifier(""));
        assert!(!valid_identifier("9x"));
        assert!(!valid_identifier("A\\B"));
        assert!(!valid_identifier("$x"));
    }

    #[test]
    fn named_symbol_rename_rejects_collisions_in_the_destination_namespace() {
        let source = r"<?php
namespace App;
class Model {}
function run() {}
const LIMIT = 1;
";
        let destination = r"<?php
namespace App {
    enum Record {}
    function Start() {}
    const MAXIMUM = 2;
}
namespace Other {
    class External {}
}
";
        let path = Path::new("/app.php");
        let server = test_server(&[("/app.php", source), ("/declarations.php", destination)]);
        for (old, new, fqn) in [
            ("Model", "RECORD", r"App\RECORD"),
            ("run", "start", r"App\start"),
            ("LIMIT", "MAXIMUM", r"App\MAXIMUM"),
        ] {
            let error = rename(&server, path, source.find(old).unwrap(), new).unwrap_err();
            assert!(error.contains(fqn), "{error}");
        }
        for (old, new) in [
            ("Model", "External"),
            ("Model", "MODEL"),
            ("Model", "Start"),
            ("LIMIT", "maximum"),
        ] {
            assert!(
                rename(&server, path, source.find(old).unwrap(), new).is_ok(),
                "{old} {new}"
            );
        }
    }

    #[test]
    fn named_symbol_rename_rejects_builtin_destinations() {
        let source = "<?php class Wrapper {} function helper() {} const MY_VERSION = 1;";
        let path = Path::new("/global.php");
        let server = test_server(&[("/global.php", source)]);
        for (old, new) in [
            ("Wrapper", "datetime"),
            ("helper", "STRLEN"),
            ("MY_VERSION", "PHP_VERSION"),
        ] {
            let error = rename(&server, path, source.find(old).unwrap(), new).unwrap_err();
            assert!(error.contains("already declared"), "{error}");
        }
    }

    #[test]
    fn renames_a_chained_method_in_open_and_closed_calls_by_identity() {
        let library = r"<?php
namespace Lib;
class Service { function run() {} }
class Other { function run() {} }
/** @template T */
class Box { /** @return T */ function value() {} }
/** @return Box<Service> */
function service() {}
/** @return Box<Other> */
function other() {}
function ambiguous(): Service|Other {}
";
        let open = r"<?php \Lib\service()->value()->run();";
        let closed = r"<?php '😀'; $item = \Lib\service()->value(); $item->RUN(); $item = \Lib\other()->value(); $item->run(); \Lib\ambiguous()->run();";
        let dir =
            std::env::temp_dir().join(format!("php-analyzer-chain-rename-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let closed_path = dir.join("caller.php");
        std::fs::write(&closed_path, closed).unwrap();
        let mut server = test_server(&[("/library.php", library), ("/open.php", open)]);
        server.index_from_disk(&closed_path);
        let edit = rename(
            &server,
            Path::new("/open.php"),
            open.find("run").unwrap(),
            "start",
        )
        .expect("chained method rename");
        let changes = edit.changes.unwrap();
        assert_eq!(changes.values().map(Vec::len).sum::<usize>(), 3);
        let closed_edits = &changes[&crate::uri::from_path(&closed_path).unwrap()];
        let start = closed[..closed.find("RUN").unwrap()].encode_utf16().count() as u32;
        assert_eq!(closed_edits[0].range.start.character, start);
        assert_eq!(closed_edits[0].new_text, "start");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn renames_a_class_declaration_and_references() {
        let source = "<?php\nnamespace App;\nclass Old {}\nfunction make(Old $x): Old { return new Old(); }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "Old", 0);
        let edit = rename(&server, Path::new("/a.php"), offset, "New").expect("rename");
        let edits = edit.changes.expect("changes");
        let mut texts: Vec<String> = edits
            .values()
            .flat_map(|edits| edits.iter().map(|edit| edit.new_text.clone()))
            .collect();
        texts.sort();
        // Declaration, parameter type, return type and `new Old()`.
        assert_eq!(texts, ["New", "New", "New", "New"]);
    }

    #[test]
    fn global_function_rename_ignores_a_shadowing_namespaced_function() {
        let global = "<?php function handler() {}";
        let scoped = r"<?php namespace App; function handler() {} handler(); \handler();";
        let server = test_server(&[("/global.php", global), ("/scoped.php", scoped)]);
        let edit = rename(
            &server,
            Path::new("/global.php"),
            global.find("handler").unwrap(),
            "updated",
        )
        .unwrap();
        let changes = edit.changes.unwrap();
        let uri = server.uri_for(Path::new("/scoped.php")).unwrap();
        let edits = &changes[&uri];
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].new_text, r"\updated");
        assert_eq!(
            edits[0].range.start.character as usize,
            scoped.find(r"\handler").unwrap()
        );
    }

    #[test]
    fn renames_method_overrides_across_the_hierarchy() {
        let base = "<?php\nclass Base { public function run(): void {} }\n";
        let child = "<?php\nclass Child extends Base { public function run(): void {} public function go(): void { $this->run(); } }\n";
        let server = test_server(&[("/base.php", base), ("/child.php", child)]);
        let offset = offset_of(base, "run", 0);
        let edit = rename(&server, Path::new("/base.php"), offset, "exec").expect("rename");
        let edits = edit.changes.expect("changes");
        // The base declaration, the override and the `$this->run()` call.
        let total: usize = edits.values().map(|edits| edits.len()).sum();
        assert_eq!(total, 3);
        let child_uri = server.uri_for(Path::new("/child.php")).unwrap();
        let child_edits = edits.get(&child_uri).expect("override and call");
        assert_eq!(child_edits.len(), 2);
        assert!(child_edits.iter().all(|edit| edit.new_text == "exec"));
    }

    #[test]
    fn renames_sibling_overrides_from_a_descendant() {
        let base = "<?php\nclass Base { public function run(): void {} }\n";
        let one = "<?php\nclass One extends Base { public function run(): void {} }\n";
        let two = "<?php\nclass Two extends Base { public function run(): void {} }\n";
        let calls = "<?php function call(Base $base, One $one, Two $two, Other $other) { $base->run(); $one->RUN(); $two->run(); $other->run(); }";
        let other = "<?php class Other { public function run(): void {} }";
        let server = test_server(&[
            ("/base.php", base),
            ("/one.php", one),
            ("/two.php", two),
            ("/calls.php", calls),
            ("/other.php", other),
        ]);
        let offset = offset_of(one, "run", 0);
        let edit = rename(&server, Path::new("/one.php"), offset, "exec").expect("rename");
        let edits = edit.changes.expect("changes");
        let total: usize = edits.values().map(|edits| edits.len()).sum();
        assert_eq!(total, 6, "three declarations and their three calls");
        assert_eq!(
            edits[&server.uri_for(Path::new("/calls.php")).unwrap()].len(),
            3
        );
        assert!(!edits.contains_key(&server.uri_for(Path::new("/other.php")).unwrap()));
    }

    #[test]
    fn rejects_method_rename_collisions_across_the_override_group() {
        let source = r"<?php
class Base {
    private function internal() {}
    protected function reserved() {}
}
class ParentType extends Base {
    public function run() {}
    private function occupied() {}
}
class Child extends ParentType {
    public function RUN() {}
    public function childOnly() {}
}
class Grandchild extends Child { private function later() {} }
class Unrelated { public function elsewhere() {} }
";
        let path = Path::new("/methods.php");
        let server = test_server(&[("/methods.php", source)]);
        let offset = source.find("run(").unwrap();
        for (name, owner) in [
            ("OCCUPIED", "ParentType"),
            ("reserved", "Base"),
            ("childOnly", "Child"),
            ("later", "Grandchild"),
        ] {
            let error = rename(&server, path, offset, name).unwrap_err();
            assert!(error.contains(&format!("{owner}::{name}")), "{error}");
        }
        for name in ["internal", "elsewhere", "RuN"] {
            assert!(rename(&server, path, offset, name).is_ok(), "{name}");
        }
    }

    #[test]
    fn rename_preserves_php_magic_method_names() {
        let source = r"<?php
trait Accessor { public function __GET(string $name): mixed { return null; } }
class Bag {
    use Accessor;
    private function __construct() {}
    public function __helper() {}
}
function __get() {}
";
        let path = Path::new("/bag.php");
        let server = test_server(&[("/bag.php", source)]);
        for method in ["__GET", "__construct"] {
            let offset = source.find(method).unwrap();
            assert!(prepare(&server, path, offset).is_none());
            assert!(
                rename(&server, path, offset, "renamed")
                    .unwrap_err()
                    .contains("magic method")
            );
        }
        let offset = source.find("__helper").unwrap();
        assert!(prepare(&server, path, offset).is_some());
        assert!(rename(&server, path, offset, "__helper2").is_ok());
        assert!(
            rename(&server, path, offset, "__ToString")
                .unwrap_err()
                .contains("magic method")
        );
        assert!(rename(&server, path, source.rfind("__get").unwrap(), "read").is_ok());
    }

    #[test]
    fn rejects_renaming_methods_implementing_internal_interfaces() {
        let source = r"<?php
class Direct implements \Countable { public function count(): int { return 0; } }
class Base { public function count(): int { return 0; } }
class Inherited extends Base implements \Countable {}
class Independent { public function count(): int { return 0; } }
";
        let path = Path::new("/count.php");
        let server = test_server(&[("/count.php", source)]);
        for declaration in [0, 1] {
            let offset = offset_of(source, "count(", declaration);
            assert!(prepare(&server, path, offset).is_none());
            let error = rename(&server, path, offset, "size").unwrap_err();
            assert!(error.contains("Countable::count"), "{error}");
        }
        let offset = offset_of(source, "count(", 2);
        assert!(prepare(&server, path, offset).is_some());
        assert!(rename(&server, path, offset, "size").is_ok());
    }

    #[test]
    fn rename_does_not_cross_a_shared_base_without_a_method_contract() {
        let source = r"<?php
class Base {}
class One extends Base { public function run() {} }
class Two extends Base { public function run() {} }
function invoke(One $one, Two $two) { $one->run(); $two->run(); }
";
        let path = Path::new("/branches.php");
        let server = test_server(&[("/branches.php", source)]);
        let changes = rename(&server, path, source.find("run").unwrap(), "execute")
            .unwrap()
            .changes
            .unwrap();
        let edits = &changes[&server.uri_for(path).unwrap()];
        let document = &server.documents[path];
        assert_eq!(
            edits
                .iter()
                .map(|edit| document.offset(edit.range.start))
                .collect::<Vec<_>>(),
            [
                source.find("run").unwrap(),
                source.find("$one->run").unwrap() + "$one->".len()
            ],
        );
    }

    #[test]
    fn rename_does_not_group_private_methods_with_descendant_methods() {
        let source = r"<?php
class Base {
    private function run() {}
    function invoke() { $this->run(); }
}
class Child extends Base {
    public function run() {}
    function invokeChild() { $this->run(); }
}
";
        let path = Path::new("/private.php");
        let server = test_server(&[("/private.php", source)]);
        for (declaration, lines) in [(0, [2, 3]), (2, [6, 7])] {
            let changes = rename(
                &server,
                path,
                offset_of(source, "run(", declaration),
                "execute",
            )
            .unwrap()
            .changes
            .unwrap();
            let edits = &changes[&server.uri_for(path).unwrap()];
            assert_eq!(
                edits
                    .iter()
                    .map(|edit| edit.range.start.line)
                    .collect::<Vec<_>>(),
                lines
            );
        }
    }

    #[test]
    fn rename_connects_inherited_implementations_to_interface_contracts() {
        let source = r"<?php
interface Runner { public function run(); }
class Base { public function run() {} }
class Bridge extends Base implements Runner {}
class Other implements Runner { public function run() {} }
function invoke(Bridge $bridge, Runner $runner, Other $other) {
    $bridge->run(); $runner->run(); $other->run();
}
";
        let path = Path::new("/contract.php");
        let server = test_server(&[("/contract.php", source)]);
        let changes = rename(&server, path, offset_of(source, "run(", 1), "execute")
            .unwrap()
            .changes
            .unwrap();
        let edits = &changes[&server.uri_for(path).unwrap()];
        assert_eq!(
            edits
                .iter()
                .map(|edit| edit.range.start.line)
                .collect::<Vec<_>>(),
            [1, 2, 4, 6, 6, 6]
        );
    }

    #[test]
    fn parameter_rename_rejects_calls_whose_labels_cannot_be_rewritten_safely() {
        let path = Path::new("/parameter.php");
        for call in [
            "collectValue(...$args);",
            "$unknown(value: 1);",
            "$chosen = $flag ? collectValue(...) : other(...); $chosen(value: 1);",
            "collectValue(1, amount: 2);",
        ] {
            let source = format!(
                "<?php function collectValue($value, ...$extra) {{ return $value; }}\nfunction other($value) {{}}\n{call}"
            );
            let server = test_server(&[("/parameter.php", &source)]);
            assert!(
                rename(&server, path, source.find("$value").unwrap() + 1, "amount").is_err(),
                "{call}"
            );
        }
        for source in [
            "<?php interface Contract { function collectValue($value, $other); } class Owner implements Contract { function collectValue($other, $value) {} }",
            "<?php interface Contract { function collectValue($value); } class Owner implements Contract { function collectValue($value) { $amount = 1; } }",
            "<?php class Owner { function collectValue($value) {} } $unknown->collectValue(value: 1);",
            "<?php class Owner { function collectValue($value) {} } $unknown->$dynamic(value: 1);",
            "<?php class Owner { function __construct($value) {} } new $unknown(value: 1);",
            "<?php class Owner { function collectValue($value) {} } class Other { function collectValue($value) {} } function invoke(Owner|Other $object) { $object->collectValue(value: 1); }",
            "<?php class Owner { function collectValue($value, $other) {} } trait Override { function collectValue($other, $value) {} } class Child extends Owner { use Override; }",
            "<?php trait Provider { function collectValue($value) {} function run() { $this->collectValue(value: 1); } } class First { use Provider; } class Other { use Provider; function collectValue($value) {} }",
            "<?php interface Contract { function collectValue($value, $other); } trait Provider { function collectValue($other, $value) {} } class Consumer implements Contract { use Provider; }",
        ] {
            let server = test_server(&[("/parameter.php", source)]);
            assert!(
                rename(&server, path, source.find("$value").unwrap() + 1, "amount").is_err(),
                "{source}"
            );
        }

        for source in [
            "<?php class Owner { public int $amount; function __construct(public int $value) { echo $value; } }",
            "<?php class Owner { function __construct(public int $value) { echo $value; } } class Child extends Owner { public int $value; }",
            "<?php class Owner { function __construct(public int $value) { echo $value; } } class Child extends Owner { public int $amount; }",
        ] {
            let server = test_server(&[("/parameter.php", source)]);
            let offset = source.find("echo $value").unwrap() + "echo $".len();
            assert_eq!(
                rename(&server, path, offset, "amount").unwrap_err(),
                "the promoted property shares a name with another property in its hierarchy"
            );
        }
        let source = "<?php function collectValue($value) { return $value; }";
        let mut server = test_server(&[("/parameter.php", source)]);
        let offset = source.find("$value").unwrap() + 1;
        assert!(prepare(&server, path, offset).is_some());
        server.index.overflowed = true;
        assert!(prepare(&server, path, offset).is_none());
        assert_eq!(
            rename(&server, path, offset, "amount").unwrap_err(),
            "parameter rename requires a complete, up-to-date workspace index"
        );
        let source =
            "<?php function collectValue($value) { return $value; } $unknown->$dynamic(value: 1);";
        let server = test_server(&[("/parameter.php", source)]);
        assert!(rename(&server, path, source.find("$value").unwrap() + 1, "amount").is_ok());
    }

    #[test]
    fn renames_a_captured_variable() {
        let source = "<?php\nfunction f($value) { $g = function () use ($value) { return $value; }; return $g(); }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "$value", 0) + 1;
        let edit = rename(&server, Path::new("/a.php"), offset, "amount").expect("rename");
        let edits = edit.changes.expect("changes");
        let count: usize = edits.values().map(|edits| edits.len()).sum();
        // Parameter, `use (...)` capture and the capture's use in the body.
        assert_eq!(count, 3);
        assert!(
            edits
                .values()
                .flatten()
                .all(|edit| edit.new_text == "amount")
        );
    }

    #[test]
    fn aliases_are_not_renamed() {
        let old = "<?php\nnamespace Vendor;\nclass Old {}\n";
        let app = "<?php\nnamespace App;\nuse Vendor\\Old as Alias;\nfunction make(Alias $x) {}\n";
        let server = test_server(&[("/old.php", old), ("/app.php", app)]);
        let offset = offset_of(old, "Old", 0);
        let edit = rename(&server, Path::new("/old.php"), offset, "New").expect("rename");
        let edits = edit.changes.expect("changes");
        let app_uri = server.uri_for(Path::new("/app.php")).unwrap();
        let app_edits = edits.get(&app_uri).expect("import rewritten");
        assert_eq!(app_edits.len(), 1);
        assert_eq!(app_edits[0].new_text, "Vendor\\New");
    }

    #[test]
    fn renames_only_the_matching_variable_binding() {
        let source = "<?php\nfunction a($p) { return $p + $p; }\nfunction b($p) { return $p; }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "$p", 0) + 1;
        let edit = rename(&server, Path::new("/a.php"), offset, "value").expect("rename");
        let edits = edit.changes.expect("changes");
        let mut starts: Vec<u32> = edits
            .values()
            .flatten()
            .map(|edit| edit.range.start.character)
            .collect();
        starts.sort();
        assert_eq!(starts, [12, 25, 30], "identifiers, never the `$`");
        assert!(
            edits
                .values()
                .flatten()
                .all(|edit| edit.new_text == "value")
        );
    }

    #[test]
    fn prepare_uses_the_identifier_span() {
        let source = "<?php\nfunction f($p) { return $p; }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "$p", 0) + 1;
        match prepare(&server, Path::new("/a.php"), offset) {
            Some(PrepareRenameResponse::RangeWithPlaceholder { range, placeholder }) => {
                assert_eq!(placeholder, "p");
                assert_eq!(range.start.character, 12);
            }
            other => panic!("expected a placeholder range, got {other:?}"),
        }
    }

    #[test]
    fn prepare_refuses_variable_variables() {
        let source = "<?php\n$name = 'x';\n$$name = 1;\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "$name", 1) + 1;
        assert!(prepare(&server, Path::new("/a.php"), offset).is_none());
    }

    #[test]
    fn renames_a_property_identifier_without_the_dollar() {
        let source = "<?php\nclass C { public int $count = 0; public function go() { return $this->count; } }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "count", 0);
        let edit = rename(&server, Path::new("/a.php"), offset, "total").expect("rename");
        let edits = edit.changes.expect("changes");
        let edits: Vec<&TextEdit> = edits.values().flatten().collect();
        assert_eq!(edits.len(), 2, "declaration and $this->count");
        for edit in edits {
            let line_start: usize = source
                .split('\n')
                .take(edit.range.start.line as usize)
                .map(|line| line.len() + 1)
                .sum();
            let absolute = line_start + edit.range.start.character as usize;
            assert_eq!(source.as_bytes()[absolute], b'c', "identifier start");
            assert_eq!(edit.new_text, "total");
        }
    }

    #[test]
    fn prepare_of_a_property_excludes_the_dollar() {
        let source = "<?php\nclass C { public int $count = 0; }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "count", 0);
        match prepare(&server, Path::new("/a.php"), offset) {
            Some(PrepareRenameResponse::RangeWithPlaceholder { placeholder, .. }) => {
                assert_eq!(placeholder, "count");
            }
            other => panic!("expected a placeholder range, got {other:?}"),
        }
    }

    #[test]
    fn handle_serializes_a_workspace_edit() {
        use lsp_server::RequestId;

        let source = "<?php\nfunction f($p) { return $p; }\n";
        let mut server = test_server(&[("/a.php", source)]);
        let uri = server.uri_for(Path::new("/a.php")).unwrap();
        let request = Request {
            id: RequestId::from(9),
            method: r::Rename::METHOD.to_owned(),
            params: serde_json::json!({
                "textDocument": {"uri": uri.as_str()},
                "position": {"line": 1, "character": 12},
                "newName": "value"
            }),
        };
        let response = handle(&mut server, &request).expect("rename handled");
        let result = response.response_result.expect("result");
        let changes = result.get("changes").and_then(|value| value.as_object());
        assert_eq!(changes.map(|changes| changes.len()), Some(1));
    }

    #[test]
    fn handle_reports_invalid_names_as_errors() {
        use lsp_server::RequestId;

        let source = "<?php\nfunction f($p) { return $p; }\n";
        let mut server = test_server(&[("/a.php", source)]);
        let uri = server.uri_for(Path::new("/a.php")).unwrap();
        let request = Request {
            id: RequestId::from(10),
            method: r::Rename::METHOD.to_owned(),
            params: serde_json::json!({
                "textDocument": {"uri": uri.as_str()},
                "position": {"line": 1, "character": 12},
                "newName": "9bad"
            }),
        };
        let response = handle(&mut server, &request).expect("rename handled");
        assert!(response.response_result.is_err());
    }

    #[test]
    fn refuses_superglobals_and_bad_names() {
        let source = "<?php\n$GLOBALS['x'] = 1;\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "GLOBALS", 0);
        assert!(rename(&server, Path::new("/a.php"), offset, "x").is_err());
        let source = "<?php\nfunction f($p) { return $p; }\n";
        let server = test_server(&[("/b.php", source)]);
        let offset = offset_of(source, "$p", 0) + 1;
        assert!(rename(&server, Path::new("/b.php"), offset, "9bad").is_err());
    }
}
