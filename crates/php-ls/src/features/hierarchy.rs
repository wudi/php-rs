//! Call and type hierarchies.
//!
//! Items carry a small JSON `data` blob naming the resolved symbol so the
//! follow-up requests keep working after the source file was closed; the
//! `uri` + `selection_range` pair is the fallback.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    CallHierarchyIncomingCall, CallHierarchyIncomingCallsParams, CallHierarchyItem,
    CallHierarchyOutgoingCall, CallHierarchyOutgoingCallsParams, CallHierarchyPrepareParams,
    Position, Range, SymbolKind, TypeHierarchyItem, TypeHierarchyPrepareParams,
    TypeHierarchySubtypesParams, TypeHierarchySupertypesParams, request as r,
};
use php_ast::Span;
use serde::{Deserialize, Serialize};

use crate::analysis::index::{CallReceiver, DeclLocation, FileIndex, IndexedCall};
use crate::analysis::types;
use crate::analysis::{
    CallSite, CallTarget, Decl, DeclKind, FileAnalysis, HeritageKind, MemberKind, Receiver,
    RefKind, builtins,
};
use crate::features::references::{self, Target};
use crate::features::util::{self, MemberTarget};
use crate::features::{cancelled, null, ok, params};
use crate::server::Server;
use crate::uri;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::CallHierarchyPrepare::METHOD => {
            let Some(params) = params::<CallHierarchyPrepareParams>(request) else {
                return Some(null(request));
            };
            Some(ok(request, prepare_call(server, &params)))
        }
        r::CallHierarchyIncomingCalls::METHOD => {
            let Some(params) = params::<CallHierarchyIncomingCallsParams>(request) else {
                return Some(null(request));
            };
            let calls = incoming_calls(server, &params.item);
            if server.is_cancelled() {
                return Some(cancelled(request));
            }
            Some(ok(request, calls))
        }
        r::CallHierarchyOutgoingCalls::METHOD => {
            let Some(params) = params::<CallHierarchyOutgoingCallsParams>(request) else {
                return Some(null(request));
            };
            let calls = outgoing_calls(server, &params.item);
            if server.is_cancelled() {
                return Some(cancelled(request));
            }
            Some(ok(request, calls))
        }
        r::TypeHierarchyPrepare::METHOD => {
            let Some(params) = params::<TypeHierarchyPrepareParams>(request) else {
                return Some(null(request));
            };
            Some(ok(request, prepare_type(server, &params)))
        }
        r::TypeHierarchySupertypes::METHOD => {
            let Some(params) = params::<TypeHierarchySupertypesParams>(request) else {
                return Some(null(request));
            };
            Some(ok(request, supertypes(server, &params.item)))
        }
        r::TypeHierarchySubtypes::METHOD => {
            let Some(params) = params::<TypeHierarchySubtypesParams>(request) else {
                return Some(null(request));
            };
            let items = subtypes(server, &params.item);
            if server.is_cancelled() {
                return Some(cancelled(request));
            }
            Some(ok(request, items))
        }
        _ => None,
    }
}

#[derive(Serialize, Deserialize)]
struct CallData {
    fqn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    class: Option<String>,
    name: String,
}

#[derive(Serialize, Deserialize)]
struct TypeData {
    fqn: String,
}

fn analysis_for(server: &Server, path: &Path) -> Option<FileAnalysis> {
    if let Some(analysis) = server.analyses.get(path) {
        return Some(analysis.clone());
    }
    let text = server.text(path)?;
    Some(crate::analysis::analyze_at(
        path,
        text.as_bytes(),
        server.config.short_open_tag,
    ))
}

fn offset_at(server: &Server, path: &Path, position: Position) -> Option<usize> {
    if let Some(document) = server.documents.get(path) {
        return Some(document.offset(position));
    }
    let text = server.text(path)?;
    let lines = crate::document::LineIndex::new(&text);
    Some(lines.offset(&text, position))
}

fn call_kind(decl: &Decl) -> Option<SymbolKind> {
    match decl.kind {
        DeclKind::Method => Some(SymbolKind::METHOD),
        DeclKind::Function => Some(SymbolKind::FUNCTION),
        _ => None,
    }
}

fn call_item(server: &Server, path: &Path, decl: &Decl) -> Option<CallHierarchyItem> {
    if let Some(document) = server.documents.get(path) {
        return call_item_with_range(server, path, decl, |span| {
            Range::new(
                document.position(span.start as usize),
                document.position(span.end as usize),
            )
        });
    }
    let (text, lines) = server.line_index(path)?;
    call_item_with_range(server, path, decl, |span| {
        Range::new(
            lines.position(&text, span.start as usize),
            lines.position(&text, span.end as usize),
        )
    })
}

fn call_item_at(server: &Server, location: &DeclLocation) -> Option<CallHierarchyItem> {
    let file = server.index.file_for(location)?;
    let decl = file.decls.get(location.index)?;
    if !server.documents.contains_key(&file.path) && file.modified.is_some() {
        if !file.matches_disk() {
            return None;
        }
        let body = file.body_range(location.index)?;
        let name = file.decl_range(location.index)?;
        return call_item_with_range(server, &file.path, decl, |span| {
            if span == decl.name_span { name } else { body }
        });
    }
    call_item(server, &file.path, decl)
}

fn call_item_with_range(
    server: &Server,
    path: &Path,
    decl: &Decl,
    range: impl Fn(Span) -> Range,
) -> Option<CallHierarchyItem> {
    let kind = call_kind(decl)?;
    let data = CallData {
        fqn: decl.fqn.clone(),
        class: decl.container.clone(),
        name: decl.name.clone(),
    };
    Some(CallHierarchyItem {
        name: decl.name.clone(),
        kind,
        tags: None,
        detail: decl
            .container
            .as_deref()
            .map(crate::analysis::display_type_name)
            .map(str::to_owned),
        uri: server.uri_for(path)?,
        range: range(decl.span),
        selection_range: range(decl.name_span),
        data: serde_json::to_value(data).ok(),
    })
}

fn type_kind(decl: &Decl) -> SymbolKind {
    match decl.kind {
        DeclKind::Interface => SymbolKind::INTERFACE,
        DeclKind::Enum => SymbolKind::ENUM,
        _ => SymbolKind::CLASS,
    }
}

fn type_item(
    server: &Server,
    path: &Path,
    decl: &Decl,
    range: Range,
    selection_range: Range,
) -> Option<TypeHierarchyItem> {
    if !decl.kind.is_class_like() {
        return None;
    }
    let data = TypeData {
        fqn: decl.fqn.clone(),
    };
    Some(TypeHierarchyItem {
        name: decl.name.clone(),
        kind: type_kind(decl),
        tags: None,
        detail: Some(decl.detail.clone()),
        uri: server.uri_for(path)?,
        range,
        selection_range,
        data: serde_json::to_value(data).ok(),
    })
}

#[derive(Default)]
struct TypeItems<'a> {
    fresh: HashMap<&'a Path, bool>,
}

impl<'a> TypeItems<'a> {
    fn declaration(
        &mut self,
        server: &'a Server,
        location: &DeclLocation,
    ) -> Option<TypeHierarchyItem> {
        let file = server.index.file_for(location)?;
        let decl = file.decls.get(location.index)?;
        if let Some(document) = server.documents.get(&file.path) {
            let range = |span: Span| {
                Range::new(
                    document.position(span.start as usize),
                    document.position(span.end as usize),
                )
            };
            return type_item(
                server,
                &file.path,
                decl,
                range(decl.span),
                range(decl.name_span),
            );
        }
        let range = file.body_range(location.index)?;
        let selection = file.decl_range(location.index)?;
        if !*self
            .fresh
            .entry(&file.path)
            .or_insert_with(|| file.matches_disk())
        {
            return None;
        }
        type_item(server, &file.path, decl, range, selection)
    }

    fn named(&mut self, server: &'a Server, fqn: &str) -> Option<TypeHierarchyItem> {
        let locations = server.index.class_decls(fqn);
        if locations.is_empty() {
            return builtins::class(fqn).and_then(builtin_type_item);
        }
        locations
            .iter()
            .find_map(|location| self.declaration(server, location))
    }

    fn referenced(
        &mut self,
        server: &'a Server,
        contexts: &[crate::analysis::resolve::NsContext],
        reference: &crate::analysis::NameRef,
    ) -> Option<TypeHierarchyItem> {
        if reference.kind != RefKind::Class {
            return None;
        }
        let fqn = contexts
            .get(reference.ctx as usize)?
            .class_name(&reference.name);
        self.named(server, server.index.canonical_class(&fqn))
    }
}

fn item_location(
    server: &Server,
    uri: &lsp_types::Uri,
    selection: Range,
) -> Option<(PathBuf, usize, Decl)> {
    let path = uri::to_path(uri)?;
    let offset = offset_at(server, &path, selection.start)?;
    let analysis = analysis_for(server, &path)?;
    let index = util::decl_at(&analysis, offset)?;
    let decl = analysis.decls.get(index)?.clone();
    Some((path, index, decl))
}

fn call_item_decl(server: &Server, item: &CallHierarchyItem) -> Option<(PathBuf, usize, Decl)> {
    if let Some(data) = item
        .data
        .as_ref()
        .and_then(|value| serde_json::from_value::<CallData>(value.clone()).ok())
    {
        if let Some(class) = &data.class {
            if let Some(location) = server
                .index
                .member_decls(&class.to_lowercase(), MemberKind::Method, &data.name)
                .into_iter()
                .next()
            {
                let decl = server.index.decl(&location)?.clone();
                return Some((location.path, location.index, decl));
            }
        } else if item.kind != SymbolKind::METHOD
            && let Some(location) = server.index.function_decls(&data.fqn).into_iter().next()
        {
            let decl = server.index.decl(&location)?.clone();
            return Some((location.path, location.index, decl));
        }
    }
    item_location(server, &item.uri, item.selection_range)
}

fn prepare_call(server: &Server, params: &CallHierarchyPrepareParams) -> Vec<CallHierarchyItem> {
    let Some(path) = uri::to_path(&params.text_document_position_params.text_document.uri) else {
        return Vec::new();
    };
    if !server.documents.contains_key(&path)
        && let Some(file) = server
            .index
            .file(&path)
            .filter(|file| file.modified.is_some())
    {
        if !file.matches_disk() {
            return Vec::new();
        }
        if let Some(index) = file.declaration_at(params.text_document_position_params.position)
            && call_kind(&file.decls[index]).is_some()
        {
            return call_item_at(server, &DeclLocation { path, index })
                .into_iter()
                .collect();
        }
    }
    let Some(offset) = offset_at(server, &path, params.text_document_position_params.position)
    else {
        return Vec::new();
    };
    let Some(analysis) = analysis_for(server, &path) else {
        return Vec::new();
    };

    if let Some(index) = util::decl_at(&analysis, offset)
        && let Some(item) = call_item(server, &path, &analysis.decls[index])
    {
        return vec![item];
    }
    if let Some(call) = util::call_at(&analysis, offset) {
        return resolve_call_target(server, &path, &analysis, call)
            .into_iter()
            .filter_map(|location| call_item_at(server, &location))
            .collect();
    }
    if let Some(reference) = util::member_ref_at(&analysis, offset) {
        if reference.kind == MemberKind::Method
            && let Some(MemberTarget::Project(location)) =
                util::member_target_for_ref(server, reference)
        {
            return call_item_at(server, &location).into_iter().collect();
        }
        return Vec::new();
    }
    if let Some(reference) = util::name_ref_at(&analysis, offset) {
        if let Some(location) = util::name_ref_target(server, &analysis, reference) {
            return call_item_at(server, &location).into_iter().collect();
        }
    }
    Vec::new()
}

/// Declarations a call site resolves to, project-only (builtins have no
/// location to navigate to).
fn resolve_call_target(
    server: &Server,
    path: &Path,
    analysis: &FileAnalysis,
    call: &CallSite,
) -> Vec<DeclLocation> {
    match &call.target {
        CallTarget::Function(name) => {
            let Some(context) = analysis.contexts.get(call.ctx as usize) else {
                return Vec::new();
            };
            types::selected_function(&server.index, &context.function_candidates(name))
                .into_iter()
                .collect()
        }
        CallTarget::Callable(target) => {
            let mut locations = Vec::new();
            target.visit_call_targets(&mut |target| {
                let location = match target {
                    types::CallbackResult::FunctionCallable { candidates, .. } => {
                        types::selected_function(&server.index, candidates)
                    }
                    types::CallbackResult::MethodCallable { receiver, name, .. } => {
                        let receiver = types::resolve_value(&server.index, receiver);
                        method_call_location(server, &receiver, name)
                    }
                    _ => None,
                };
                if let Some(location) = location
                    && !locations.contains(&location)
                {
                    locations.push(location);
                }
            });
            locations
        }
        CallTarget::Method { receiver, name, .. } => {
            let enclosing_class = call
                .enclosing
                .and_then(|index| analysis.decls.get(index))
                .and_then(|decl| decl.container.as_deref());
            references::receiver_type(server, receiver, enclosing_class)
                .and_then(|receiver| method_call_location(server, &receiver, name))
                .into_iter()
                .collect()
        }
        CallTarget::Constructor { class } => match util::constructor_target(server, class) {
            Some((_, MemberTarget::Project(location))) => vec![location],
            _ => Vec::new(),
        },
        CallTarget::AnonymousConstructor { target, .. } => {
            anonymous_constructor_location(server, path, target)
                .into_iter()
                .collect()
        }
    }
}

fn anonymous_constructor_location(
    server: &Server,
    path: &Path,
    target: &crate::analysis::AnonymousConstructor,
) -> Option<DeclLocation> {
    match target {
        crate::analysis::AnonymousConstructor::Declared(index) => Some(DeclLocation {
            path: path.to_owned(),
            index: *index,
        }),
        crate::analysis::AnonymousConstructor::Inherited { .. }
        | crate::analysis::AnonymousConstructor::Composed(_) => {
            match util::anonymous_constructor_target(server, target) {
                Some((_, MemberTarget::Project(location))) => Some(location),
                _ => None,
            }
        }
    }
}

fn method_call_location(
    server: &Server,
    receiver: &types::TypeRef,
    name: &str,
) -> Option<DeclLocation> {
    match references::member_on_receiver(server, receiver, MemberKind::Method, name)? {
        Target::Member { location, .. } => Some(location),
        _ => None,
    }
}

fn incoming_call_names(server: &Server, target: &Decl) -> Vec<String> {
    if target.kind == DeclKind::Function {
        return vec![target.fqn.clone()];
    }
    let original = target.name.to_ascii_lowercase();
    let mut names = vec![original.clone()];
    let mut seen = HashSet::from([original]);
    let mut next = 0;
    while next < names.len() {
        server.check_cancelled();
        if server.is_cancelled() {
            break;
        }
        let aliases: Vec<_> = server
            .index
            .aliases_of_method_name(&names[next])
            .filter_map(|alias| {
                let key = alias.to_ascii_lowercase();
                seen.insert(key.clone()).then_some(key)
            })
            .collect();
        names.extend(aliases);
        next += 1;
    }
    names
}

fn incoming_calls(server: &Server, item: &CallHierarchyItem) -> Vec<CallHierarchyIncomingCall> {
    let Some((target_path, target_index, target)) = call_item_decl(server, item) else {
        return Vec::new();
    };
    let mut matches = Vec::new();
    let mut constructors = std::collections::HashMap::new();
    let is_target =
        |location: &DeclLocation| location.path == target_path && location.index == target_index;
    'names: for name in incoming_call_names(server, &target) {
        let mut classes = std::collections::HashMap::new();
        let mut namespaces = std::collections::HashMap::new();
        let fallback_matches = |preferred: &str| {
            name.eq_ignore_ascii_case(preferred)
                || (!server
                    .index
                    .has_named_declaration(RefKind::Function, preferred)
                    && builtins::function(preferred).is_none())
        };
        let method_matches = |receiver| {
            method_call_location(server, &receiver, &name)
                .as_ref()
                .is_some_and(is_target)
        };
        for (file, call) in server.index.callers(target.kind, &name) {
            server.check_cancelled();
            if server.is_cancelled() {
                break 'names;
            }
            let Some(decl) = file.decls.get(call.enclosing as usize) else {
                continue;
            };
            let matches_receiver = match call.receiver {
                CallReceiver::Function(_) | CallReceiver::FunctionCallable(_) => true,
                CallReceiver::FunctionNamespace(reference) => {
                    let namespace = &file.contexts[reference.ctx as usize].namespace;
                    // A qualified candidate is already the preferred name.
                    name.contains('\\')
                        || *namespaces
                            .entry(namespace.as_str())
                            .or_insert_with(|| fallback_matches(&format!("{namespace}\\{name}")))
                }
                CallReceiver::FunctionFallback(preferred, _) => fallback_matches(preferred),
                CallReceiver::Member(member) => {
                    let receiver = &member.receiver;
                    let class = match receiver {
                        Receiver::Class(class) | Receiver::New(class) => Some(class.as_str()),
                        Receiver::This | Receiver::SelfType => decl.container.as_deref(),
                        Receiver::Parent | Receiver::Value(_) | Receiver::Unknown => None,
                    };
                    if let Some(class) = class {
                        *classes.entry(class).or_insert_with(|| {
                            method_matches(types::TypeRef::Class(class.to_owned()))
                        })
                    } else {
                        references::receiver_type(server, receiver, decl.container.as_deref())
                            .is_some_and(&method_matches)
                    }
                }
                CallReceiver::Constructor(class) => {
                    *constructors.entry(class).or_insert_with(|| {
                        matches!(
                            util::constructor_target(server, class),
                            Some((_, MemberTarget::Project(location))) if is_target(&location)
                        )
                    })
                }
                CallReceiver::AnonymousConstructor(constructor) => {
                    anonymous_constructor_location(server, &file.path, constructor)
                        .as_ref()
                        .is_some_and(is_target)
                }
                CallReceiver::MethodCallable(ty, _) => {
                    method_matches(types::resolve_value(&server.index, ty))
                }
            };
            if matches_receiver {
                matches.push((file, call));
            }
        }
    }
    // Group by file so calls without stored ranges share one source read.
    matches.sort_by(|(a, _), (b, _)| a.path.cmp(&b.path));
    let mut incoming = Vec::new();
    for files in matches.chunk_by(|(a, _), (b, _)| a.path == b.path) {
        server.check_cancelled();
        if server.is_cancelled() {
            break;
        }
        let path = &files[0].0.path;
        let file = files[0].0;
        let closed_indexed = file.modified.is_some() && !server.documents.contains_key(path);
        if closed_indexed && !file.matches_disk() {
            continue;
        }
        let source = if closed_indexed && files.iter().all(|(_, call)| call.range.is_some()) {
            None
        } else {
            let Some(source) = server.line_index(path) else {
                continue;
            };
            Some(source)
        };
        if closed_indexed && !file.matches_disk() {
            continue;
        }
        let mut groups: Vec<(u32, Vec<Range>)> = Vec::new();
        for (_, call) in files {
            let position = call
                .range
                .or_else(|| {
                    source
                        .as_ref()
                        .map(|source| source_range(source, call.span))
                })
                .expect("call range or source");
            match groups
                .iter_mut()
                .find(|(index, _)| *index == call.enclosing)
            {
                Some((_, positions)) => positions.push(position),
                None => groups.push((call.enclosing, vec![position])),
            }
        }
        for (index, mut from_ranges) in groups {
            from_ranges.sort_by_key(references::range_key);
            from_ranges.dedup();
            let decl = &file.decls[index as usize];
            let item = match source.as_ref() {
                Some(source) => {
                    call_item_with_range(server, path, decl, |span| source_range(source, span))
                }
                None => call_item_at(
                    server,
                    &DeclLocation {
                        path: path.clone(),
                        index: index as usize,
                    },
                ),
            };
            if let Some(from) = item {
                incoming.push(CallHierarchyIncomingCall { from, from_ranges });
            }
        }
    }
    incoming
}

fn indexed_outgoing_target(
    server: &Server,
    file: &FileIndex,
    call: IndexedCall<'_>,
    owner: &Decl,
) -> Option<DeclLocation> {
    match call.receiver {
        CallReceiver::Function(reference) | CallReceiver::FunctionNamespace(reference) => {
            let context = file.contexts.get(reference.ctx as usize)?;
            types::selected_function(&server.index, &context.function_candidates(&reference.name))
        }
        CallReceiver::FunctionCallable(name) => types::selected_function(&server.index, &[name]),
        CallReceiver::FunctionFallback(preferred, fallback) => {
            types::selected_function(&server.index, &[preferred, fallback])
        }
        CallReceiver::Member(member) => {
            let receiver =
                references::receiver_type(server, &member.receiver, owner.container.as_deref())?;
            method_call_location(server, &receiver, &member.name)
        }
        CallReceiver::MethodCallable(receiver, name) => {
            method_call_location(server, &types::resolve_value(&server.index, receiver), name)
        }
        CallReceiver::Constructor(class) => match util::constructor_target(server, class) {
            Some((_, MemberTarget::Project(location))) => Some(location),
            _ => None,
        },
        CallReceiver::AnonymousConstructor(target) => {
            anonymous_constructor_location(server, &file.path, target)
        }
    }
}

fn outgoing_calls(server: &Server, item: &CallHierarchyItem) -> Vec<CallHierarchyOutgoingCall> {
    let Some((path, index, decl)) = call_item_decl(server, item) else {
        return Vec::new();
    };
    let mut groups: Vec<(DeclLocation, Vec<Range>)> = Vec::new();
    let mut ordinals = HashMap::new();
    let mut add = |location: DeclLocation, range: Range| {
        let ordinal = *ordinals.entry(location.clone()).or_insert_with(|| {
            let ordinal = groups.len();
            groups.push((location, Vec::new()));
            ordinal
        });
        groups[ordinal].1.push(range);
    };
    let collect = |analysis: &FileAnalysis,
                   position: &dyn Fn(usize) -> Position,
                   add: &mut dyn FnMut(DeclLocation, Range)| {
        for call in &analysis.calls {
            if call.enclosing != Some(index) || !span_contains(decl.span, call.span.start) {
                continue;
            }
            for location in resolve_call_target(server, &path, analysis, call) {
                add(
                    location,
                    Range::new(
                        position(call.span.start as usize),
                        position(call.span.end as usize),
                    ),
                );
            }
        }
    };
    if let Some(document) = server.documents.get(&path) {
        let Some(analysis) = server.analyses.get(&path) else {
            return Vec::new();
        };
        collect(analysis, &|offset| document.position(offset), &mut add);
    } else {
        let indexed = server
            .index
            .file(&path)
            .filter(|file| file.modified.is_some());
        if indexed.is_some_and(|file| !file.matches_disk()) {
            return Vec::new();
        }
        if let Some(file) = indexed {
            let source = if file.calls_in(index).any(|call| call.range.is_none()) {
                let Some(source) = server.line_index(&path) else {
                    return Vec::new();
                };
                Some(source)
            } else {
                None
            };
            if !file.matches_disk() {
                return Vec::new();
            }
            for (ordinal, call) in file.calls_in(index).enumerate() {
                if ordinal % 128 == 0 {
                    server.check_cancelled();
                    if server.is_cancelled() {
                        return Vec::new();
                    }
                }
                let span = call.span;
                let call_range = call.range;
                if span_contains(decl.span, span.start)
                    && let Some(location) = indexed_outgoing_target(server, file, call, &decl)
                {
                    let range = call_range
                        .or_else(|| source.as_ref().map(|source| source_range(source, span)))
                        .expect("call range or source");
                    add(location, range);
                }
            }
        } else {
            let Some((text, lines)) = server.line_index(&path) else {
                return Vec::new();
            };
            let analysis =
                crate::analysis::analyze_at(&path, text.as_bytes(), server.config.short_open_tag);
            collect(&analysis, &|offset| lines.position(&text, offset), &mut add);
        }
    }
    groups
        .into_iter()
        .filter_map(|(location, mut from_ranges)| {
            from_ranges.sort_by_key(references::range_key);
            from_ranges.dedup();
            let to = call_item_at(server, &location)?;
            Some(CallHierarchyOutgoingCall { to, from_ranges })
        })
        .collect()
}

fn source_range((text, lines): &(String, crate::document::LineIndex), span: Span) -> Range {
    Range::new(
        lines.position(text, span.start as usize),
        lines.position(text, span.end as usize),
    )
}

fn span_contains(span: Span, offset: u32) -> bool {
    span.start <= offset && offset < span.end
}

fn prepare_type(server: &Server, params: &TypeHierarchyPrepareParams) -> Vec<TypeHierarchyItem> {
    let position = &params.text_document_position_params;
    let Some(path) = server.path_for(&position.text_document.uri) else {
        return Vec::new();
    };
    prepare_type_at(server, &path, position.position)
        .into_iter()
        .collect()
}

fn prepare_type_at(server: &Server, path: &Path, position: Position) -> Option<TypeHierarchyItem> {
    if let Some(document) = server.documents.get(path) {
        return type_item_in_analysis(
            server,
            path,
            server.analyses.get(path)?,
            document.offset(position),
            |offset| document.position(offset),
        );
    }
    if let Some(file) = server.index.file(path) {
        if !file.matches_disk() {
            return None;
        }
        let mut items = TypeItems::default();
        items.fresh.insert(&file.path, true);
        if let Some(index) = file.declaration_at(position) {
            return items.declaration(
                server,
                &DeclLocation {
                    path: path.to_owned(),
                    index,
                },
            );
        }
        if let Some(reference) = file
            .reference_at(position, false)
            .and_then(|index| file.name_refs.get(index))
        {
            return items.referenced(server, &file.contexts, reference);
        }
        if !file.vendor {
            return None;
        }
    }
    // Unindexed documents and vendor references have no stored cursor ranges.
    let (text, lines) = server.line_index(path)?;
    let analysis = crate::analysis::analyze_at(path, text.as_bytes(), server.config.short_open_tag);
    type_item_in_analysis(
        server,
        path,
        &analysis,
        lines.offset(&text, position),
        |offset| lines.position(&text, offset),
    )
}

fn type_item_in_analysis(
    server: &Server,
    path: &Path,
    analysis: &FileAnalysis,
    offset: usize,
    position: impl Fn(usize) -> Position,
) -> Option<TypeHierarchyItem> {
    if let Some(ordinal) = util::decl_at(analysis, offset) {
        let decl = &analysis.decls[ordinal];
        let range =
            |span: Span| Range::new(position(span.start as usize), position(span.end as usize));
        return type_item(server, path, decl, range(decl.span), range(decl.name_span));
    }
    TypeItems::default().referenced(
        server,
        &analysis.contexts,
        util::name_ref_at(analysis, offset)?,
    )
}

fn type_fqn(server: &Server, item: &TypeHierarchyItem) -> Option<String> {
    if let Some(data) = item
        .data
        .as_ref()
        .and_then(|value| serde_json::from_value::<TypeData>(value.clone()).ok())
    {
        // Keep the symbol's identity after an edit. A stale range may now
        // contain an unrelated declaration.
        return (!server.index.class_decls(&data.fqn).is_empty()
            || builtins::class(&data.fqn).is_some())
        .then_some(data.fqn);
    }
    let path = server.path_for(&item.uri)?;
    let resolved = prepare_type_at(server, &path, item.selection_range.start)?;
    serde_json::from_value::<TypeData>(resolved.data?)
        .ok()
        .map(|data| data.fqn)
}

fn supertypes(server: &Server, item: &TypeHierarchyItem) -> Vec<TypeHierarchyItem> {
    let Some(fqn) = type_fqn(server, item) else {
        return Vec::new();
    };
    let mut items = TypeItems::default();
    server
        .index
        .parents(&fqn.to_lowercase())
        .iter()
        .filter_map(|parent| items.named(server, parent))
        .collect()
}

fn builtin_type_item(
    builtin: &crate::analysis::builtins::BuiltinClass,
) -> Option<TypeHierarchyItem> {
    let uri = format!("php-ls-builtin://class/{}", builtin.fqn)
        .parse()
        .ok()?;
    let range = Range::new(Position::new(0, 0), Position::new(0, 0));
    let kind = match builtin.kind {
        "interface" | "trait" => SymbolKind::INTERFACE,
        "enum" => SymbolKind::ENUM,
        _ => SymbolKind::CLASS,
    };
    Some(TypeHierarchyItem {
        name: builtin.name.to_owned(),
        kind,
        tags: None,
        detail: Some(builtin.kind.to_owned()),
        uri,
        range,
        selection_range: range,
        data: serde_json::to_value(TypeData {
            fqn: builtin.fqn.to_owned(),
        })
        .ok(),
    })
}

fn subtypes(server: &Server, item: &TypeHierarchyItem) -> Vec<TypeHierarchyItem> {
    let Some(fqn) = type_fqn(server, item) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut items = TypeItems::default();
    let mut result = Vec::new();
    for (index, location) in server
        .index
        .subclass_locations(&fqn)
        .into_iter()
        .enumerate()
    {
        if index % 128 == 0 {
            server.check_cancelled();
            if server.is_cancelled() {
                break;
            }
        }
        let Some(edge) = server.index.heritage_at(&location) else {
            continue;
        };
        if edge.kind == HeritageKind::UsesTrait {
            continue;
        }
        for child in server.index.class_decls(&edge.child) {
            if seen.insert((child.path.clone(), child.index))
                && let Some(item) = items.declaration(server, &child)
            {
                result.push(item);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use crate::analysis::index::WorkspaceIndex;
    use crate::server::Server;

    fn temp_dir() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "php-ls-hier-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn index_file(index: &mut WorkspaceIndex, path: &Path, source: &str) {
        let analysis = analyze(source.as_bytes(), true);
        index.index_file(
            path.to_path_buf(),
            false,
            source.len() as u64,
            None,
            analysis,
        );
    }

    fn fixture() -> (Server, PathBuf, PathBuf) {
        let dir = temp_dir();
        let base = dir.join("a.php");
        let child = dir.join("b.php");
        std::fs::write(
            &base,
            "<?php\nclass Base {\n    public function greet(): string { return \"hi\"; }\n}\n",
        )
        .unwrap();
        std::fs::write(
            &child,
            "<?php\nclass Child extends Base {\n    public function caller(): string { return $this->greet(); }\n}\n",
        )
        .unwrap();
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, crate::config::Config::default());
        index_file(
            &mut server.index,
            &base,
            "<?php\nclass Base {\n    public function greet(): string { return \"hi\"; }\n}\n",
        );
        index_file(
            &mut server.index,
            &child,
            "<?php\nclass Child extends Base {\n    public function caller(): string { return $this->greet(); }\n}\n",
        );
        (server, base, child)
    }

    fn call_item_for(server: &Server, path: &Path, name: &str) -> CallHierarchyItem {
        let file = server.index.file(path).expect("indexed");
        let decl = file
            .decls
            .iter()
            .find(|decl| decl.name == name)
            .expect("declaration");
        call_item(server, path, decl).expect("item")
    }

    fn type_item_for(server: &Server, path: &Path, name: &str) -> TypeHierarchyItem {
        let file = server.index.file(path).expect("indexed");
        let index = file
            .decls
            .iter()
            .position(|decl| decl.name == name)
            .expect("declaration");
        TypeItems::default()
            .declaration(
                server,
                &DeclLocation {
                    path: path.to_owned(),
                    index,
                },
            )
            .expect("item")
    }

    #[test]
    fn incoming_calls_find_method_callers() {
        let (server, base, child) = fixture();
        let greet = call_item_for(&server, &base, "greet");
        let incoming = incoming_calls(&server, &greet);
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].from.name, "caller");
        assert_eq!(incoming[0].from.uri, server.uri_for(&child).unwrap());
        assert_eq!(incoming[0].from_ranges.len(), 1);
    }

    #[test]
    fn incoming_calls_find_aliased_functions_and_constructors_in_closed_files() {
        let dir = temp_dir();
        let library = dir.join("library.php");
        let consumer = dir.join("consumer.php");
        let library_source = r"<?php
namespace Lib;
function run() {}
class Service { public function __construct() {} }
";
        let consumer_source = r"<?php
namespace App;
use function Lib\run as invoke;
use Lib\Service as Dependency;
function caller() { INVOKE(); invoke(); new Dependency(); }
";
        std::fs::write(&library, library_source).unwrap();
        std::fs::write(&consumer, consumer_source).unwrap();
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        index_file(&mut server.index, &library, library_source);
        index_file(&mut server.index, &consumer, consumer_source);

        for (callee, count) in [("run", 2), ("__construct", 1)] {
            let target = call_item_for(&server, &library, callee);
            let calls = incoming_calls(&server, &target);
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].from.uri, server.uri_for(&consumer).unwrap());
            assert_eq!(calls[0].from.name, "caller");
            assert_eq!(calls[0].from_ranges.len(), count);
            assert!(server.analyses.is_empty());
        }

        index_file(&mut server.index, &consumer, "<?php function caller() {}");
        let target = call_item_for(&server, &library, "run");
        assert!(incoming_calls(&server, &target).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn first_class_callable_edges_point_to_invocations_in_closed_files() {
        let dir = temp_dir();
        let library = dir.join("library.php");
        let consumer = dir.join("consumer.php");
        let shadow = dir.join("shadow.php");
        let library_source = r"<?php
namespace { function probe() {} }
namespace Lib {
    function render(string $name) {}
    class Service {
        function fetch() {}
        static function build() {}
    }
}
";
        let consumer_source = r"<?php
namespace App;
use function Lib\render as format;
use Lib\Service;
function createOnly(Service $service) {
    $a = format(...);
    $b = $service->fetch(...);
    $c = Service::build(...);
}
function execute(Service $service) {
    $a = format(...);
    $alias = $a;
    $alias('hello');
    $b = $service->fetch(...);
    $b();
    $c = Service::build(...);
    $c();
    $c = unknown();
    $c();
    $local = probe(...);
    $local();
    probe();
}
";
        let shadow_source = "<?php namespace App; function probe() {}";
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        for (path, source) in [
            (&library, library_source),
            (&consumer, consumer_source),
            (&shadow, shadow_source),
        ] {
            std::fs::write(path, source).unwrap();
            server.index.insert_prepared(
                crate::analysis::index::PreparedFile::read(
                    path.to_path_buf(),
                    false,
                    &server.config,
                )
                .unwrap(),
            );
        }

        let creation = call_item_for(&server, &consumer, "createOnly");
        assert!(outgoing_calls(&server, &creation).is_empty());
        let execution = call_item_for(&server, &consumer, "execute");
        let outgoing = outgoing_calls(&server, &execution);
        let lines = crate::document::LineIndex::new(consumer_source);
        let position = |needle: &str, within| {
            lines.position(
                consumer_source,
                consumer_source.find(needle).unwrap() + within,
            )
        };
        let uri = server.uri_for(&consumer).unwrap();
        let request = |server: &mut Server, method: &str, params| {
            crate::protocol::handle_request(
                server,
                Request::new(1i32.into(), method.to_owned(), params),
            )
            .response_result
            .unwrap()
        };
        for (target, call, creation, offset) in [
            ("render", "$alias('hello')", "format(...)", 0),
            ("fetch", "$b();", "->fetch(...)", 2),
            ("build", "$c();", "::build(...)", 2),
        ] {
            let item = call_item_for(&server, &library, target);
            let incoming = incoming_calls(&server, &item);
            assert_eq!(incoming.len(), 1, "{target}: {incoming:?}");
            assert_eq!(incoming[0].from.name, "execute");
            assert_eq!(incoming[0].from_ranges.len(), 1);
            assert_eq!(incoming[0].from_ranges[0].start, position(call, 0));
            let edge = outgoing.iter().find(|edge| edge.to.name == target).unwrap();
            assert_eq!(edge.from_ranges, incoming[0].from_ranges);

            let params = serde_json::from_value(serde_json::json!({
                "textDocument": {"uri": uri}, "position": position(creation, offset),
            }))
            .unwrap();
            let prepared = prepare_call(&server, &params);
            assert_eq!(prepared.len(), 1);
            assert_eq!(prepared[0].selection_range, item.selection_range);
            assert_eq!(prepared[0].uri, item.uri);
        }
        let global = call_item_for(&server, &library, "probe");
        let local = call_item_for(&server, &shadow, "probe");
        assert!(incoming_calls(&server, &global).is_empty());
        assert_eq!(incoming_calls(&server, &local)[0].from_ranges.len(), 2);
        server.index.remove(&shadow);
        assert_eq!(incoming_calls(&server, &global)[0].from_ranges.len(), 2);
        assert!(server.analyses.is_empty());

        server.open_document(consumer, 1, consumer_source.to_owned());
        for (target, creation, offset) in [
            ("render", "format(...)", 0),
            ("fetch", "->fetch(...)", 2),
            ("build", "::build(...)", 2),
        ] {
            let item = call_item_for(&server, &library, target);
            let definition = request(
                &mut server,
                "textDocument/definition",
                serde_json::json!({
                    "textDocument": {"uri": uri}, "position": position(creation, offset),
                }),
            );
            assert_eq!(definition["uri"], item.uri.as_str());
            assert_eq!(
                definition["range"]["start"],
                serde_json::json!(item.selection_range.start)
            );
        }
        let refs = request(
            &mut server,
            "textDocument/references",
            serde_json::json!({
                "textDocument": {"uri": uri}, "position": position("->fetch(...)", 2),
                "context": {"includeDeclaration": false},
            }),
        );
        let refs = refs.as_array().unwrap();
        assert_eq!(refs.len(), 2);
        assert_eq!(
            refs[0]["range"]["start"],
            serde_json::json!(position("->fetch(...)", 2))
        );
        let renamed = request(
            &mut server,
            "textDocument/rename",
            serde_json::json!({
                "textDocument": {"uri": uri}, "position": position("->fetch(...)", 2),
                "newName": "fetchUpdated",
            }),
        );
        let edits = renamed["changes"][uri.as_str()].as_array().unwrap();
        assert_eq!(edits.len(), 2);
        assert!(edits.iter().all(|edit| edit["newText"] == "fetchUpdated"));
        let signature = request(
            &mut server,
            "textDocument/signatureHelp",
            serde_json::json!({
                "textDocument": {"uri": uri}, "position": position("$alias('hello')", "$alias(".len()),
            }),
        );
        assert_eq!(
            signature["signatures"][0]["parameters"][0]["label"],
            "string $name"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn trait_aliases_and_precedence_agree_in_both_directions() {
        let dir = temp_dir();
        let first = dir.join("first.php");
        let second = dir.join("second.php");
        let service = dir.join("service.php");
        let caller = dir.join("caller.php");
        let first_source = r"<?php
trait FirstBuilder { public function seed() { echo 'first '; } }
";
        let second_source = r"<?php
trait SecondBuilder { public function seed() { echo 'second '; } }
";
        let service_source = r"<?php
trait RoutedBuilders {
    use FirstBuilder, SecondBuilder {
        SecondBuilder::seed insteadof FirstBuilder;
        FirstBuilder::seed as alternate;
    }
}
class Service { use RoutedBuilders { alternate as fallback; alternate as __construct; } }
class ChildService extends Service {}
class Unrelated { public function fallback() { echo 'other '; } }
";
        let caller_source = r"<?php
function caller() {
    $child = new ChildService();
    $child->seed();
    $child->fallback();
    $child->alternate();
    (new Unrelated())->fallback();
}
";
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        for (path, source) in [
            (&first, first_source),
            (&second, second_source),
            (&service, service_source),
            (&caller, caller_source),
        ] {
            std::fs::write(path, source).unwrap();
            index_file(&mut server.index, path, source);
        }

        let first_method = call_item_for(&server, &first, "seed");
        let second_method = call_item_for(&server, &second, "seed");
        for (callee, lines) in [(&first_method, &[2, 4, 5][..]), (&second_method, &[3][..])] {
            let calls = incoming_calls(&server, callee);
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert_eq!(calls[0].from.name, "caller");
            assert_eq!(
                calls[0]
                    .from_ranges
                    .iter()
                    .map(|range| range.start.line)
                    .collect::<Vec<_>>(),
                lines,
            );
        }
        let caller_item = call_item_for(&server, &caller, "caller");
        let outgoing = outgoing_calls(&server, &caller_item);
        assert_eq!(outgoing.len(), 3, "{outgoing:?}");
        for (callee, count) in [(&first_method, 3), (&second_method, 1)] {
            let calls = outgoing
                .iter()
                .find(|call| call.to.uri == callee.uri)
                .unwrap();
            assert_eq!(calls.to.selection_range, callee.selection_range);
            assert_eq!(calls.from_ranges.len(), count);
        }

        let changed = service_source.replace("alternate as fallback; ", "");
        std::fs::write(&service, &changed).unwrap();
        index_file(&mut server.index, &service, &changed);
        let remaining = incoming_calls(&server, &first_method);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].from_ranges.len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn incoming_constructor_calls_select_the_override_or_inherited_constructor() {
        let dir = temp_dir();
        let base = dir.join("base.php");
        let derived = dir.join("derived.php");
        let consumer = dir.join("consumer.php");
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        for (path, source) in [
            (&base, "<?php class Base { function __construct() {} }"),
            (
                &derived,
                "<?php class Derived extends Base { function __construct() {} } class Inherited extends Base {}",
            ),
            (
                &consumer,
                "<?php function overridden() { new Derived(); } function inherited() { new Inherited(); }",
            ),
        ] {
            std::fs::write(path, source).unwrap();
            index_file(&mut server.index, path, source);
        }
        for (path, name) in [(&base, "inherited"), (&derived, "overridden")] {
            let target = call_item_for(&server, path, "__construct");
            let calls = incoming_calls(&server, &target);
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].from.name, name);
            assert_eq!(calls[0].from_ranges.len(), 1);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn indexed_call_receivers_resolve_against_the_live_workspace() {
        let (mut server, base, path) = fixture();
        let caller = r"<?php
class Other { function greet() {} }
function caller() {
    $receiver = factory();
    $receiver->greet();
    $receiver = new Other();
    $receiver->greet();
    $receiver = factory();
    $receiver = $GLOBALS['value'];
    $receiver->greet();
}";
        std::fs::write(&path, caller).unwrap();
        index_file(&mut server.index, &path, caller);
        let target = call_item_for(&server, &base, "greet");
        assert!(incoming_calls(&server, &target).is_empty());

        index_file(
            &mut server.index,
            &base,
            "<?php class Base { public function greet(): string { return 'hi'; } } function factory(): Base {}",
        );
        let calls = incoming_calls(&server, &target);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].from.name, "caller");
        assert_eq!(calls[0].from_ranges.len(), 1);
        assert_eq!(calls[0].from_ranges[0].start.line, 4);

        server.open_document(path.clone(), 1, "<?php function edited() {}".into());
        assert!(incoming_calls(&server, &target).is_empty());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn indexed_outgoing_preserves_constructor_and_callable_targets() {
        let dir = temp_dir();
        let path = dir.join("caller.php");
        let library = dir.join("lib.php");
        let source = r"<?php
namespace App;
use function Lib\work as imported;
class Job {
    public function __construct() {}
    function run(): void {}
}
function invoke(Job $job, bool $flag): void {
    /* 🧪 */ imported();
    new Job();
    $chosen = $flag ? imported(...) : $job->run(...);
    $chosen();
    $job->run();
}
";
        std::fs::write(&path, source).unwrap();
        std::fs::write(&library, "<?php namespace Lib; function work(): void {}").unwrap();
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.index_from_disk(&library);
        server.index_from_disk(&path);
        let item = call_item_for(&server, &path, "invoke");
        let closed = outgoing_calls(&server, &item);
        let names: Vec<_> = closed.iter().map(|call| call.to.name.as_str()).collect();
        assert_eq!(names, ["work", "__construct", "run"]);
        assert_eq!(closed[0].from_ranges.len(), 2);
        assert_eq!(closed[1].from_ranges.len(), 1);
        assert_eq!(closed[2].from_ranges.len(), 2);
        let lines = crate::document::LineIndex::new(source);
        let call = source.find("imported();").unwrap();
        assert_eq!(
            closed[0].from_ranges[0],
            Range::new(
                lines.position(source, call),
                lines.position(source, call + "imported".len())
            )
        );
        assert_eq!(
            incoming_calls(&server, &closed[0].to)[0].from_ranges,
            closed[0].from_ranges
        );
        std::fs::write(&path, "<?php // stale").unwrap();
        assert!(outgoing_calls(&server, &item).is_empty());
        assert!(incoming_calls(&server, &closed[0].to).is_empty());
        server.open_document(path, 1, source.into());
        assert_eq!(
            serde_json::to_value(outgoing_calls(&server, &item)).unwrap(),
            serde_json::to_value(closed).unwrap()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn outgoing_calls_resolve_method_targets() {
        let (server, base, child) = fixture();
        let caller = call_item_for(&server, &child, "caller");
        let outgoing = outgoing_calls(&server, &caller);
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].to.name, "greet");
        assert_eq!(outgoing[0].to.uri, server.uri_for(&base).unwrap());
    }

    #[test]
    fn supertypes_include_builtin_interfaces() {
        let dir = temp_dir();
        let path = dir.join("impl.php");
        let source = "<?php\nclass Impl implements \\JsonSerializable {\n    public function jsonSerialize(): array { return []; }\n}\n";
        std::fs::write(&path, source).unwrap();
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, crate::config::Config::default());
        server.index_from_disk(&path);

        let item = type_item_for(&server, &path, "Impl");
        let parents = supertypes(&server, &item);
        let names: Vec<&str> = parents.iter().map(|item| item.name.as_str()).collect();
        assert!(names.contains(&"JsonSerializable"), "{names:?}");
    }

    #[test]
    fn type_hierarchy_walks_both_directions() {
        let (mut server, base, child) = fixture();
        server.index_from_disk(&base);
        server.index_from_disk(&child);
        let child_item = type_item_for(&server, &child, "Child");
        let base_item = type_item_for(&server, &base, "Base");

        let parents = supertypes(&server, &child_item);
        assert_eq!(parents.len(), 1);
        assert_eq!(parents[0].name, "Base");

        let children = subtypes(&server, &base_item);
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].name, "Child");
    }

    #[test]
    fn type_hierarchy_rejects_stale_ranges_and_preserves_item_identity() {
        let (mut server, base, child) = fixture();
        server.index_from_disk(&base);
        server.index_from_disk(&child);
        let base_item = type_item_for(&server, &base, "Base");
        let child_item = type_item_for(&server, &child, "Child");
        assert_eq!(subtypes(&server, &base_item).len(), 1);

        let source = "<?php\nclass Replacement extends Base {}\n";
        std::fs::write(&child, source).unwrap();
        assert!(subtypes(&server, &base_item).is_empty());
        assert!(prepare_type_at(&server, &child, child_item.selection_range.start).is_none());

        server.index_from_disk(&child);
        assert!(supertypes(&server, &child_item).is_empty());
        let children = subtypes(&server, &base_item);
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].name, "Replacement");
        std::fs::remove_dir_all(base.parent().unwrap()).unwrap();
    }
}
