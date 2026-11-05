//! `textDocument/references` and `textDocument/documentHighlight`.
//!
//! Both features share one symbol identity: the cursor's declaration or
//! reference is resolved to a resolved FQN / declaration location, then every
//! known file is scanned for references that resolve to the same identity.
//! Closed files only expose the data kept in [`FileIndex`]; open documents use
//! the full analysis, which adds local variables and assignment-based receiver
//! inference.

use std::path::{Path, PathBuf};

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    DocumentHighlight, DocumentHighlightKind, DocumentHighlightParams, Location, Range,
    ReferenceParams, request as r,
};
use php_ast::Span;

use crate::analysis::builtins::{self, MemberKind as BuiltinKind};
use crate::analysis::index::{DeclLocation, FileIndex};
use crate::analysis::resolve::{self, NsContext};
use crate::analysis::types;
use crate::analysis::{
    Decl, DeclKind, FileAnalysis, MemberKind, MemberRef, NameRef, Receiver, RefKind, ValueAssign,
    VarOccurrence,
};
use crate::features::{cancelled, null, ok, params, util};
use crate::server::Server;
use crate::uri;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::References::METHOD => {
            let Some(params) = params::<ReferenceParams>(request) else {
                return Some(null(request));
            };
            let Some((path, offset)) = cursor(server, &params.text_document_position) else {
                return Some(null(request));
            };
            let Some(target) = target_at(server, &path, offset) else {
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
            let Some(target) = target_at(server, &path, offset) else {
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
    let path = uri::to_path(&position.text_document.uri)?;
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

/// One matched occurrence.
pub(crate) struct Hit {
    pub path: PathBuf,
    pub span: Span,
    pub write: bool,
    pub declaration: bool,
}

/// Resolves the symbol under the cursor, in Zend's order: a declaration name,
/// then a member access, then a named reference, then a local variable.
pub(crate) fn target_at(server: &Server, path: &Path, offset: usize) -> Option<Target> {
    let analysis = server.analyses.get(path)?;
    if let Some(index) = util::decl_at(analysis, offset) {
        let decl = analysis.decls.get(index)?;
        return match decl.kind {
            DeclKind::Class | DeclKind::Interface | DeclKind::Trait | DeclKind::Enum => {
                Some(Target::Class(decl.fqn.clone()))
            }
            DeclKind::Function => Some(Target::Function(decl.fqn.clone())),
            DeclKind::Constant => Some(Target::Const(decl.fqn.clone())),
            kind => Some(Target::Member {
                location: DeclLocation {
                    path: path.to_path_buf(),
                    index,
                },
                kind: member_kind(kind)?,
            }),
        };
    }
    if let Some(reference) = util::member_ref_at(analysis, offset) {
        return resolve_member(server, &FileData::from_analysis(path, analysis), reference);
    }
    if let Some(reference) = util::name_ref_at(analysis, offset) {
        return name_ref_target(server, analysis, reference);
    }
    if let Some(var) = util::var_at(analysis, offset) {
        return variable_target(path, analysis, var);
    }
    None
}

fn member_kind(kind: DeclKind) -> Option<MemberKind> {
    match kind {
        DeclKind::Method => Some(MemberKind::Method),
        DeclKind::Property => Some(MemberKind::Property),
        DeclKind::ClassConst | DeclKind::EnumCase => Some(MemberKind::ClassConst),
        _ => None,
    }
}

fn name_ref_target(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &NameRef,
) -> Option<Target> {
    let context = analysis.contexts.get(reference.ctx as usize)?;
    match reference.kind {
        RefKind::Class => {
            let fqn = context.class_name(&reference.name);
            let resolved = declared_fqn(server, &server.index.class_decls(&fqn)).unwrap_or(fqn);
            Some(Target::Class(resolved))
        }
        RefKind::Function => {
            let candidates = context.function_candidates(&reference.name);
            for candidate in &candidates {
                if let Some(fqn) = declared_fqn(server, &server.index.function_decls(candidate)) {
                    return Some(Target::Function(fqn));
                }
            }
            candidates.first().cloned().map(Target::Function)
        }
        RefKind::Const => {
            let candidates = context.const_candidates(&reference.name);
            for candidate in &candidates {
                if let Some(fqn) = declared_fqn(server, &server.index.constant_decls(candidate)) {
                    return Some(Target::Const(fqn));
                }
            }
            candidates.first().cloned().map(Target::Const)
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
pub(crate) struct FileData<'a> {
    path: &'a Path,
    contexts: &'a [NsContext],
    decls: &'a [Decl],
    name_refs: &'a [NameRef],
    member_refs: &'a [MemberRef],
    assignments: &'a [ValueAssign],
}

impl<'a> FileData<'a> {
    pub(crate) fn from_analysis(path: &'a Path, analysis: &'a FileAnalysis) -> Self {
        Self {
            path,
            contexts: &analysis.contexts,
            decls: &analysis.decls,
            name_refs: &analysis.name_refs,
            member_refs: &analysis.member_refs,
            assignments: &analysis.assignments,
        }
    }

    fn from_index(file: &'a FileIndex) -> Self {
        Self {
            path: &file.path,
            contexts: &file.contexts,
            decls: &file.decls,
            name_refs: &file.name_refs,
            member_refs: &file.member_refs,
            assignments: &[],
        }
    }

    fn context(&self, ctx: u32) -> Option<&NsContext> {
        self.contexts.get(ctx as usize)
    }
}

/// Resolves a member access to the declaration it refers to, walking parents
/// and traits nearest-first. `util::member_target` needs assignment data that
/// indexed files do not keep, so the walk is repeated here over [`FileData`].
pub(crate) fn resolve_member(
    server: &Server,
    file: &FileData,
    reference: &MemberRef,
) -> Option<Target> {
    let class = receiver_class(
        server,
        file,
        &reference.receiver,
        reference.enclosing_class.as_deref(),
        reference.enclosing,
    )?;
    member_in_class(server, &class, reference.kind, &reference.name)
}

fn receiver_class(
    server: &Server,
    file: &FileData,
    receiver: &Receiver,
    enclosing_class: Option<&str>,
    function: Option<usize>,
) -> Option<String> {
    match receiver {
        Receiver::This | Receiver::SelfType => enclosing_class.map(str::to_owned),
        Receiver::Parent => {
            let child = enclosing_class?.to_lowercase();
            server.index.parents(&child).into_iter().next()
        }
        Receiver::Class(class) | Receiver::New(class) => Some(class.clone()),
        Receiver::Var(name) => {
            if let Some(decl) = function.and_then(|index| file.decls.get(index)) {
                if let Some(context) = file.context(decl.ctx) {
                    if let Some(param) = decl.params.iter().find(|param| &param.name == name) {
                        if let Some(class) = param
                            .type_text
                            .as_deref()
                            .and_then(|text| types::class_from_type_text(text, context))
                        {
                            return Some(class);
                        }
                    }
                }
            }
            file.assignments
                .iter()
                .filter(|assign| assign.function == function && &assign.var == name)
                .filter_map(|assign| types::class_of(&assign.ty))
                .next_back()
        }
        Receiver::Unknown => None,
    }
}

fn member_in_class(server: &Server, class: &str, kind: MemberKind, name: &str) -> Option<Target> {
    let mut hierarchy = vec![class.to_lowercase()];
    for ancestor in server.index.ancestors(&hierarchy[0]) {
        if !hierarchy.contains(&ancestor) {
            hierarchy.push(ancestor);
        }
    }
    let mut index = 0;
    while index < hierarchy.len() {
        let class = hierarchy[index].clone();
        for used in server.index.traits(&class) {
            if !hierarchy.contains(&used) {
                hierarchy.push(used);
            }
        }
        index += 1;
    }
    for class in hierarchy {
        if let Some(location) = server
            .index
            .member_decls(&class, kind, name)
            .into_iter()
            .next()
        {
            return Some(Target::Member { location, kind });
        }
        let builtin_kind = match kind {
            MemberKind::Method => BuiltinKind::Method,
            MemberKind::Property => BuiltinKind::Property,
            MemberKind::ClassConst => BuiltinKind::Const,
        };
        if let Some(member) = builtins::class(&class)
            .and_then(|builtin| builtins::member(builtin, builtin_kind, name))
        {
            return Some(Target::BuiltinMember {
                class,
                kind,
                name: member.name.to_owned(),
            });
        }
    }
    None
}

/// Visits every known file once: open documents first (full analysis), then
/// indexed files that have no open document.
fn for_each_file<'a>(
    server: &'a Server,
    include_vendor: bool,
    mut visit: impl FnMut(&FileData<'a>),
) {
    for (path, analysis) in &server.analyses {
        if server.is_cancelled() {
            return;
        }
        server.check_cancelled();
        visit(&FileData::from_analysis(path, analysis));
    }
    for file in server.index.files() {
        if server.is_cancelled() {
            return;
        }
        server.check_cancelled();
        if server.analyses.contains_key(&file.path) || (file.vendor && !include_vendor) {
            continue;
        }
        visit(&FileData::from_index(file));
    }
}

/// All occurrences of `target` in the workspace.
pub(crate) fn find(
    server: &Server,
    target: &Target,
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
            for (index, var) in analysis.vars.iter().enumerate() {
                if &var.name != name {
                    continue;
                }
                if resolve::binding_scope(&analysis.scopes, var.scope, name) != *binding {
                    continue;
                }
                let is_declaration = declaration == Some(index);
                if is_declaration && !include_declaration {
                    continue;
                }
                hits.push(Hit {
                    path: path.clone(),
                    span: var.span,
                    write: var.write,
                    declaration: is_declaration,
                });
            }
        }
        return hits;
    }

    if include_declaration {
        hits.extend(declaration_hits(server, target));
    }
    for_each_file(server, include_vendor, |file| {
        for reference in file.name_refs {
            if name_matches(file, reference, target) {
                hits.push(Hit {
                    path: file.path.to_path_buf(),
                    span: reference.name.span,
                    write: false,
                    declaration: false,
                });
            }
        }
        for reference in file.member_refs {
            if member_matches(server, file, reference, target) {
                hits.push(Hit {
                    path: file.path.to_path_buf(),
                    span: reference.span,
                    write: false,
                    declaration: false,
                });
            }
        }
    });
    hits
}

/// The declaration(s) denoted by `target`; builtins have none.
pub(crate) fn declaration_hits(server: &Server, target: &Target) -> Vec<Hit> {
    match target {
        Target::Class(fqn) => decl_hits(server, &server.index.class_decls(fqn)),
        Target::Function(fqn) => decl_hits(server, &server.index.function_decls(fqn)),
        Target::Const(fqn) => decl_hits(server, &server.index.constant_decls(fqn)),
        Target::Member { location, .. } => decl_hits(server, std::slice::from_ref(location)),
        Target::BuiltinMember { .. } => Vec::new(),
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
                write: var.write,
                declaration: true,
            }]
        }
    }
}

fn decl_hits(server: &Server, locations: &[DeclLocation]) -> Vec<Hit> {
    locations
        .iter()
        .filter_map(|location| {
            let decl = server.index.decl(location)?;
            Some(Hit {
                path: location.path.clone(),
                span: decl.name_span,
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

fn name_matches(file: &FileData, reference: &NameRef, target: &Target) -> bool {
    let Some(context) = file.context(reference.ctx) else {
        return false;
    };
    match (target, reference.kind) {
        (Target::Class(fqn), RefKind::Class) => context
            .class_name(&reference.name)
            .eq_ignore_ascii_case(fqn),
        (Target::Function(fqn), RefKind::Function) => context
            .function_candidates(&reference.name)
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(fqn)),
        (Target::Const(fqn), RefKind::Const) => context
            .const_candidates(&reference.name)
            .iter()
            .any(|candidate| candidate == fqn),
        _ => false,
    }
}

fn member_matches(
    server: &Server,
    file: &FileData,
    reference: &MemberRef,
    target: &Target,
) -> bool {
    let Some(resolved) = resolve_member(server, file, reference) else {
        return false;
    };
    match (target, &resolved) {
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
    entries.sort_by(|a, b| range_key(&a.0).cmp(&range_key(&b.0)));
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
    let mut entries: Vec<(PathBuf, Range)> = hits
        .iter()
        .map(|hit| {
            (
                hit.path.clone(),
                server.range(&hit.path, hit.span.start, hit.span.end),
            )
        })
        .collect();
    entries.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| range_key(&a.1).cmp(&range_key(&b.1)))
    });
    entries.dedup();
    entries
        .into_iter()
        .filter_map(|(path, range)| uri::from_path(&path).map(|uri| Location::new(uri, range)))
        .collect()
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
    fn member_references_resolve_this_and_typed_parameters() {
        let source = "<?php\nclass Service {\n    public function run(): void {}\n    public function go() { $this->run(); }\n}\nfunction call(Service $s) { $s->run(); }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "run", 0);
        let target = target_at(&server, Path::new("/a.php"), offset).expect("target");
        let hits = find(&server, &target, true, false);
        assert_eq!(hits.len(), 3, "declaration, $this->run and $s->run");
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
