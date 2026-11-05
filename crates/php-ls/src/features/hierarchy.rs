//! Call and type hierarchies.
//!
//! Items carry a small JSON `data` blob naming the resolved symbol so the
//! follow-up requests keep working after the source file was closed; the
//! `uri` + `selection_range` pair is the fallback.

use std::collections::HashSet;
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

use crate::analysis::index::DeclLocation;
use crate::analysis::{
    CallSite, CallTarget, Decl, DeclKind, FileAnalysis, HeritageKind, MemberKind,
};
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
            Some(ok(request, outgoing_calls(server, &params.item)))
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
            Some(ok(request, subtypes(server, &params.item)))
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
    Some(crate::analysis::analyze(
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
        detail: decl.container.clone(),
        uri: server.uri_for(path)?,
        range: server.range(path, decl.span.start, decl.span.end),
        selection_range: server.range(path, decl.name_span.start, decl.name_span.end),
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

fn type_item(server: &Server, path: &Path, decl: &Decl) -> Option<TypeHierarchyItem> {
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
        range: server.range(path, decl.span.start, decl.span.end),
        selection_range: server.range(path, decl.name_span.start, decl.name_span.end),
        data: serde_json::to_value(data).ok(),
    })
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
        } else if let Some(location) = server.index.function_decls(&data.fqn).into_iter().next() {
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
    let Some(offset) = offset_at(server, &path, params.text_document_position_params.position)
    else {
        return Vec::new();
    };
    let Some(analysis) = analysis_for(server, &path) else {
        return Vec::new();
    };

    if let Some(index) = util::decl_at(&analysis, offset) {
        return call_item(server, &path, &analysis.decls[index])
            .into_iter()
            .collect();
    }
    if let Some(call) = util::call_at(&analysis, offset) {
        return resolve_call_target(server, &analysis, call)
            .into_iter()
            .filter_map(|location| {
                let decl = server.index.decl(&location)?;
                call_item(server, &location.path, decl)
            })
            .collect();
    }
    if let Some(reference) = util::member_ref_at(&analysis, offset) {
        if reference.kind == MemberKind::Method
            && let Some(MemberTarget::Project(location)) =
                util::member_target_for_ref(server, &analysis, reference)
        {
            let Some(decl) = server.index.decl(&location) else {
                return Vec::new();
            };
            return call_item(server, &location.path, decl)
                .into_iter()
                .collect();
        }
        return Vec::new();
    }
    if let Some(reference) = util::name_ref_at(&analysis, offset) {
        if let Some(location) = util::name_ref_target(server, &analysis, reference) {
            let Some(decl) = server.index.decl(&location) else {
                return Vec::new();
            };
            return call_item(server, &location.path, decl)
                .into_iter()
                .collect();
        }
    }
    Vec::new()
}

/// Declarations a call site resolves to, project-only (builtins have no
/// location to navigate to).
fn resolve_call_target(
    server: &Server,
    analysis: &FileAnalysis,
    call: &CallSite,
) -> Vec<DeclLocation> {
    match &call.target {
        CallTarget::Function(name) => {
            let Some(context) = analysis.contexts.get(call.ctx as usize) else {
                return Vec::new();
            };
            context
                .function_candidates(name)
                .into_iter()
                .find_map(|fqn| server.index.function_decls(&fqn).into_iter().next())
                .into_iter()
                .collect()
        }
        CallTarget::Method { receiver, name } => {
            let enclosing_class = call
                .enclosing
                .and_then(|index| analysis.decls.get(index))
                .and_then(|decl| decl.container.as_deref());
            let Some(class) =
                util::receiver_class(server, analysis, receiver, enclosing_class, call.enclosing)
            else {
                return Vec::new();
            };
            match util::member_target(server, &class, MemberKind::Method, name) {
                Some(MemberTarget::Project(location)) => vec![location],
                _ => Vec::new(),
            }
        }
        CallTarget::Constructor { class } => {
            match util::member_target(server, class, MemberKind::Method, "__construct") {
                Some(MemberTarget::Project(location)) => vec![location],
                _ => Vec::new(),
            }
        }
    }
}

fn class_matches(server: &Server, class: &str, target_lower: &str) -> bool {
    let class_lower = class.to_lowercase();
    if class_lower == target_lower {
        return true;
    }
    let ancestors = server.index.ancestors(&class_lower);
    if ancestors.iter().any(|ancestor| ancestor == target_lower) {
        return true;
    }
    std::iter::once(class_lower)
        .chain(ancestors)
        .any(|current| {
            server
                .index
                .traits(&current)
                .iter()
                .any(|used| used == target_lower)
        })
}

fn call_matches_target(
    server: &Server,
    analysis: &FileAnalysis,
    call: &CallSite,
    target: &Decl,
) -> bool {
    match &call.target {
        CallTarget::Function(name) => {
            if target.kind != DeclKind::Function {
                return false;
            }
            analysis
                .contexts
                .get(call.ctx as usize)
                .is_some_and(|context| {
                    context
                        .function_candidates(name)
                        .iter()
                        .any(|fqn| fqn.eq_ignore_ascii_case(&target.fqn))
                })
        }
        CallTarget::Method { receiver, name } => {
            if target.kind != DeclKind::Method || !name.eq_ignore_ascii_case(&target.name) {
                return false;
            }
            let Some(target_class) = &target.container else {
                return false;
            };
            let enclosing_class = call
                .enclosing
                .and_then(|index| analysis.decls.get(index))
                .and_then(|decl| decl.container.as_deref());
            let Some(class) =
                util::receiver_class(server, analysis, receiver, enclosing_class, call.enclosing)
            else {
                return false;
            };
            class_matches(server, &class, target_class)
        }
        CallTarget::Constructor { class } => {
            target.kind == DeclKind::Method
                && target.name.eq_ignore_ascii_case("__construct")
                && target
                    .container
                    .as_deref()
                    .is_some_and(|container| class_matches(server, class, container))
        }
    }
}

fn incoming_calls(server: &Server, item: &CallHierarchyItem) -> Vec<CallHierarchyIncomingCall> {
    let Some((_, _, target)) = call_item_decl(server, item) else {
        return Vec::new();
    };
    let paths: Vec<PathBuf> = server
        .index
        .files()
        .filter(|file| !file.vendor)
        .map(|file| file.path.clone())
        .collect();
    let mut calls = Vec::new();
    for path in paths {
        server.check_cancelled();
        if server.is_cancelled() {
            break;
        }
        let Some(analysis) = analysis_for(server, &path) else {
            continue;
        };
        let mut groups: Vec<(usize, Vec<Range>)> = Vec::new();
        for call in &analysis.calls {
            let Some(enclosing) = call.enclosing else {
                continue;
            };
            if !call_matches_target(server, &analysis, call, &target) {
                continue;
            }
            let range = server.range(&path, call.span.start, call.span.end);
            match groups.iter_mut().find(|(index, _)| *index == enclosing) {
                Some((_, ranges)) => ranges.push(range),
                None => groups.push((enclosing, vec![range])),
            }
        }
        for (index, from_ranges) in groups {
            let Some(decl) = analysis.decls.get(index) else {
                continue;
            };
            if let Some(from) = call_item(server, &path, decl) {
                calls.push(CallHierarchyIncomingCall { from, from_ranges });
            }
        }
    }
    calls
}

fn outgoing_calls(server: &Server, item: &CallHierarchyItem) -> Vec<CallHierarchyOutgoingCall> {
    let Some((path, index, decl)) = call_item_decl(server, item) else {
        return Vec::new();
    };
    let Some(analysis) = analysis_for(server, &path) else {
        return Vec::new();
    };
    let mut groups: Vec<(DeclLocation, Vec<Range>)> = Vec::new();
    for call in &analysis.calls {
        if call.enclosing != Some(index) || !span_contains(decl.span, call.span.start) {
            continue;
        }
        for location in resolve_call_target(server, &analysis, call) {
            let range = server.range(&path, call.span.start, call.span.end);
            match groups
                .iter_mut()
                .find(|(existing, _)| *existing == location)
            {
                Some((_, ranges)) => ranges.push(range),
                None => groups.push((location, vec![range])),
            }
        }
    }
    groups
        .into_iter()
        .filter_map(|(location, from_ranges)| {
            let decl = server.index.decl(&location)?;
            let to = call_item(server, &location.path, decl)?;
            Some(CallHierarchyOutgoingCall { to, from_ranges })
        })
        .collect()
}

fn span_contains(span: Span, offset: u32) -> bool {
    span.start <= offset && offset < span.end
}

fn prepare_type(server: &Server, params: &TypeHierarchyPrepareParams) -> Vec<TypeHierarchyItem> {
    let Some(path) = uri::to_path(&params.text_document_position_params.text_document.uri) else {
        return Vec::new();
    };
    let Some(offset) = offset_at(server, &path, params.text_document_position_params.position)
    else {
        return Vec::new();
    };
    let Some(analysis) = analysis_for(server, &path) else {
        return Vec::new();
    };

    if let Some(index) = util::decl_at(&analysis, offset) {
        return type_item(server, &path, &analysis.decls[index])
            .into_iter()
            .collect();
    }
    if let Some(reference) = util::name_ref_at(&analysis, offset)
        && let Some(location) =
            util::class_target(server, &analysis, &reference.name, reference.ctx)
    {
        let Some(decl) = server.index.decl(&location) else {
            return Vec::new();
        };
        return type_item(server, &location.path, decl)
            .into_iter()
            .collect();
    }
    Vec::new()
}

fn type_fqn(server: &Server, item: &TypeHierarchyItem) -> Option<String> {
    if let Some(data) = item
        .data
        .as_ref()
        .and_then(|value| serde_json::from_value::<TypeData>(value.clone()).ok())
    {
        if !server.index.class_decls(&data.fqn).is_empty() {
            return Some(data.fqn);
        }
        // A builtin class has no declarations; keep its FQN so parents can
        // still be walked. Otherwise fall back to the URI in case the file
        // was dropped from the index.
        if let Some(builtin) = crate::analysis::builtins::class(&data.fqn) {
            return Some(builtin.fqn.to_owned());
        }
    }
    let path = uri::to_path(&item.uri)?;
    let offset = offset_at(server, &path, item.selection_range.start)?;
    let analysis = analysis_for(server, &path)?;
    let index = util::decl_at(&analysis, offset)?;
    let decl = analysis.decls.get(index)?;
    decl.kind.is_class_like().then(|| decl.fqn.clone())
}

fn supertypes(server: &Server, item: &TypeHierarchyItem) -> Vec<TypeHierarchyItem> {
    let Some(fqn) = type_fqn(server, item) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for parent in server.index.parents(&fqn.to_lowercase()) {
        let project = server
            .index
            .class_decls(&parent)
            .into_iter()
            .next()
            .and_then(|location| {
                let decl = server.index.decl(&location)?;
                type_item(server, &location.path, decl)
            });
        match project {
            Some(item) => items.push(item),
            // A builtin parent has no file; point at a synthetic URI.
            None => {
                items.extend(crate::analysis::builtins::class(&parent).and_then(builtin_type_item))
            }
        }
    }
    items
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
    let parent = fqn.to_lowercase();
    let mut seen: HashSet<(PathBuf, usize)> = HashSet::new();
    let mut items = Vec::new();
    for location in server.index.subclass_locations(&parent) {
        if let Some(edge) = server.index.heritage_at(&location) {
            if edge.kind == HeritageKind::UsesTrait {
                continue;
            }
            for child in server.index.class_decls(&edge.child) {
                push_subtype(server, &child, &mut seen, &mut items);
            }
        }
    }
    // Open documents are indexed too, but this also catches any file whose
    // heritage edge was indexed before the subclass key existed.
    let files: Vec<PathBuf> = server.index.files().map(|file| file.path.clone()).collect();
    for path in files {
        let Some(file) = server.index.file(&path) else {
            continue;
        };
        for edge in &file.heritage {
            if edge.kind == HeritageKind::UsesTrait || edge.parent != parent {
                continue;
            }
            for child in server.index.class_decls(&edge.child) {
                push_subtype(server, &child, &mut seen, &mut items);
            }
        }
    }
    items
}

fn push_subtype(
    server: &Server,
    location: &DeclLocation,
    seen: &mut HashSet<(PathBuf, usize)>,
    items: &mut Vec<TypeHierarchyItem>,
) {
    if !seen.insert((location.path.clone(), location.index)) {
        return;
    }
    let Some(decl) = server.index.decl(location) else {
        return;
    };
    if let Some(item) = type_item(server, &location.path, decl) {
        items.push(item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use crate::analysis::index::WorkspaceIndex;
    use crate::server::Server;

    fn temp_dir() -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("php-ls-hier-{nanos}"));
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
        let decl = file
            .decls
            .iter()
            .find(|decl| decl.name == name)
            .expect("declaration");
        type_item(server, path, decl).expect("item")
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
        index_file(&mut server.index, &path, source);

        let item = type_item_for(&server, &path, "Impl");
        let parents = supertypes(&server, &item);
        let names: Vec<&str> = parents.iter().map(|item| item.name.as_str()).collect();
        assert!(names.contains(&"JsonSerializable"), "{names:?}");
    }

    #[test]
    fn type_hierarchy_walks_both_directions() {
        let (server, base, child) = fixture();
        let child_item = type_item_for(&server, &child, "Child");
        let base_item = type_item_for(&server, &base, "Base");

        let parents = supertypes(&server, &child_item);
        assert_eq!(parents.len(), 1);
        assert_eq!(parents[0].name, "Base");

        let children = subtypes(&server, &base_item);
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].name, "Child");
    }
}
