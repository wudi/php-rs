//! Document outline (`textDocument/documentSymbol`) and workspace symbol search.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    DocumentSymbol, DocumentSymbolParams, DocumentSymbolResponse, Location, Position, Range,
    SymbolInformation, SymbolKind, WorkspaceSymbolParams, request as r,
};
use php_ast::Span;

use crate::analysis::index::DeclLocation;
use crate::analysis::resolve::split_last;
use crate::analysis::{self, Decl, DeclKind};
use crate::document::LineIndex;
use crate::features::util;
use crate::features::{cancelled, null, ok, params};
use crate::server::Server;

type SymbolOffsets = ((usize, usize), (usize, usize));

/// Upper bound for `workspace/symbol` results.
const SYMBOL_LIMIT: usize = 500;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::DocumentSymbolRequest::METHOD => {
            let Some(params) = params::<DocumentSymbolParams>(request) else {
                return Some(null(request));
            };
            let Some(path) = server.path_for(&params.text_document.uri) else {
                return Some(null(request));
            };
            let Some(symbols) = outline(server, &path) else {
                return Some(null(request));
            };
            Some(ok(request, DocumentSymbolResponse::Nested(symbols)))
        }
        r::WorkspaceSymbolRequest::METHOD => {
            let Some(params) = params::<WorkspaceSymbolParams>(request) else {
                return Some(null(request));
            };
            let symbols = workspace_symbols(server, &params.query);
            if server.is_cancelled() {
                return Some(cancelled(request));
            }
            Some(ok(request, symbols))
        }
        _ => None,
    }
}

fn outline(server: &Server, path: &Path) -> Option<Vec<DocumentSymbol>> {
    if let Some(document) = server.documents.get(path) {
        if let Some(analysis) = server.analyses.get(path) {
            return Some(document_symbols(
                &analysis.decls,
                analysis.repaired_tail,
                &document.lines,
                &document.text,
            ));
        }
        let analysis =
            analysis::analyze_at(path, document.text.as_bytes(), (&server.config).into());
        return Some(document_symbols(
            &analysis.decls,
            analysis.repaired_tail,
            &document.lines,
            &document.text,
        ));
    }

    let metadata = std::fs::metadata(path).ok()?;
    if metadata.len() > server.config.max_file_size {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let lines = LineIndex::new(&text);
    let modified = metadata.modified().ok();
    if let Some(file) = server.index.file(path)
        && modified.is_some()
        && !file.is_stale(text.len() as u64, modified)
        && std::fs::metadata(path)
            .is_ok_and(|current| !file.is_stale(current.len(), current.modified().ok()))
    {
        return Some(document_symbols(&file.decls, false, &lines, &text));
    }
    let analysis = analysis::analyze_at(path, text.as_bytes(), (&server.config).into());
    Some(document_symbols(
        &analysis.decls,
        analysis.repaired_tail,
        &lines,
        &text,
    ))
}

/// A declaration's `(range, selection_range)` in byte offsets, or `None` when
/// the span is synthetic (zero length or past the end of the text).
fn offsets(decl: &Decl, len: usize, repaired_tail: bool) -> Option<SymbolOffsets> {
    let mut written = decl.span;
    if repaired_tail {
        written.end = written.end.min(len as u32);
    }
    let span = valid(written, len).or_else(|| valid(decl.name_span, len))?;
    let name = valid(decl.name_span, len)
        .filter(|(start, end)| *start >= span.0 && *end <= span.1)
        .unwrap_or(span);
    Some((span, name))
}

fn valid(span: Span, len: usize) -> Option<(usize, usize)> {
    let (start, end) = (span.start as usize, span.end as usize);
    (start < end && end <= len).then_some((start, end))
}

fn symbol_kind(kind: DeclKind) -> SymbolKind {
    match kind {
        DeclKind::Function => SymbolKind::FUNCTION,
        DeclKind::Class | DeclKind::Trait => SymbolKind::CLASS,
        DeclKind::Interface => SymbolKind::INTERFACE,
        DeclKind::Enum => SymbolKind::ENUM,
        DeclKind::Method => SymbolKind::METHOD,
        DeclKind::Property => SymbolKind::PROPERTY,
        DeclKind::ClassConst | DeclKind::Constant => SymbolKind::CONSTANT,
        DeclKind::EnumCase => SymbolKind::ENUM_MEMBER,
    }
}

fn document_symbols(
    decls: &[Decl],
    repaired_tail: bool,
    lines: &LineIndex,
    text: &str,
) -> Vec<DocumentSymbol> {
    let len = text.len();
    let mut owners: HashMap<String, usize> = HashMap::new();
    for (index, decl) in decls.iter().enumerate() {
        if decl.kind.is_class_like() {
            owners.entry(decl.fqn.to_lowercase()).or_insert(index);
        }
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); decls.len()];
    let mut rendered: Vec<Option<SymbolOffsets>> = Vec::with_capacity(decls.len());
    let mut seen = HashSet::with_capacity(decls.len());
    let mut roots = Vec::new();
    for (index, decl) in decls.iter().enumerate() {
        let Some(ranges) = offsets(decl, len, repaired_tail) else {
            rendered.push(None);
            continue;
        };
        if !seen.insert(ranges.1) {
            rendered.push(None);
            continue;
        }
        rendered.push(Some(ranges));
        match decl
            .container
            .as_deref()
            .and_then(|class| owners.get(class))
        {
            Some(&parent) if decl.kind.is_member() && parent != index => {
                children[parent].push(index);
            }
            _ => roots.push(index),
        }
    }

    roots
        .iter()
        .map(|&index| render(index, decls, &children, &rendered, lines, text))
        .collect()
}

#[allow(deprecated)] // `deprecated` is the only wire field lsp-types offers; `tags` stays None.
fn render(
    index: usize,
    decls: &[Decl],
    children: &[Vec<usize>],
    rendered: &[Option<SymbolOffsets>],
    lines: &LineIndex,
    text: &str,
) -> DocumentSymbol {
    let decl = &decls[index];
    let (range, selection) = rendered[index].expect("validated above");
    let kids: Vec<DocumentSymbol> = children[index]
        .iter()
        .map(|&child| render(child, decls, children, rendered, lines, text))
        .collect();
    DocumentSymbol {
        name: decl.name.clone(),
        detail: (!decl.detail.is_empty()).then(|| decl.detail.to_string()),
        kind: symbol_kind(decl.kind),
        tags: None,
        deprecated: None,
        range: lsp_range(lines, text, range),
        selection_range: lsp_range(lines, text, selection),
        children: (!kids.is_empty()).then_some(kids),
    }
}

fn lsp_range(lines: &LineIndex, text: &str, (start, end): (usize, usize)) -> Range {
    Range::new(lines.position(text, start), lines.position(text, end))
}

enum SymbolSource<'a> {
    Project {
        path: &'a Path,
        index: usize,
    },
    BuiltinMember(String),
    Builtin {
        category: &'static str,
        fqn: &'static str,
    },
}

struct SymbolHit<'a> {
    name: &'a str,
    container: &'a str,
    kind: SymbolKind,
    source: SymbolSource<'a>,
}

#[allow(deprecated)]
fn workspace_symbols<'a>(server: &'a Server, query: &str) -> Vec<SymbolInformation> {
    let query = query.trim();
    if let Some((owner, member)) = query.split_once("::") {
        return workspace_members(server, owner, member);
    }
    let query = query.to_lowercase();
    let (namespace, query) = match query.rsplit_once('\\') {
        Some((namespace, name)) => (Some(namespace.trim_start_matches('\\')), name),
        None => (None, query.as_str()),
    };
    let mut hits = Vec::new();
    let mut add_hit = |name: &'a str, fqn: &'a str, kind, source| {
        let (container, _) = split_last(fqn.trim_start_matches('\\'));
        if let Some(namespace) = namespace {
            let lowered = container.to_lowercase();
            let matches = lowered == namespace
                || (query.is_empty()
                    && !namespace.is_empty()
                    && lowered
                        .strip_prefix(namespace)
                        .is_some_and(|suffix| suffix.starts_with('\\')));
            if !matches {
                return;
            }
        }
        let lowered = name.to_lowercase();
        if let Some(rank) = rank(query, name, &lowered) {
            hits.push((
                rank,
                lowered,
                SymbolHit {
                    name,
                    container,
                    kind,
                    source,
                },
            ));
        }
    };

    for file in server.index.files() {
        server.check_cancelled();
        if server.is_cancelled() {
            return Vec::new();
        }
        for (index, decl) in file.workspace_symbols() {
            add_hit(
                decl.name.as_str(),
                decl.fqn.as_str(),
                symbol_kind(decl.kind),
                SymbolSource::Project {
                    path: &file.path,
                    index,
                },
            );
        }
    }

    if server.config.builtins {
        let classes = server
            .index
            .builtins
            .classes()
            .map(|class| (class.name, class.fqn, builtin_kind(class.kind), "class"));
        let functions = server.index.builtins.functions().map(|function| {
            (
                function.name,
                function.fqn,
                SymbolKind::FUNCTION,
                "function",
            )
        });
        let constants = server
            .index
            .builtins
            .constants()
            .map(|constant| (constant.name, constant.fqn, SymbolKind::CONSTANT, "const"));
        for (name, fqn, kind, category) in classes.chain(functions).chain(constants) {
            add_hit(name, fqn, kind, SymbolSource::Builtin { category, fqn });
        }
    }

    render_hits(server, hits)
}

fn workspace_members(server: &Server, owner: &str, member: &str) -> Vec<SymbolInformation> {
    use crate::analysis::builtins::MemberKind;

    let owner = owner.trim_start_matches('\\');
    let key = owner.to_lowercase();
    let display_owner = server.index.class_display_name(&key);
    let properties_only = member.starts_with('$');
    let query = member.trim_start_matches('$').to_lowercase();
    let mut hits = Vec::new();

    for (path, index, decl) in server.index.declared_member_entries(&key) {
        if properties_only && decl.kind != DeclKind::Property {
            continue;
        }
        let lowered = decl.name.to_lowercase();
        if let Some(rank) = rank(&query, &decl.name, &lowered) {
            hits.push((
                rank,
                lowered,
                SymbolHit {
                    name: &decl.name,
                    container: display_owner.as_deref().unwrap_or(owner),
                    kind: symbol_kind(decl.kind),
                    source: SymbolSource::Project { path, index },
                },
            ));
        }
    }
    if server.config.builtins
        && let Some(class) = server.index.builtins.class(owner)
    {
        for member in class.members {
            if properties_only && member.kind != MemberKind::Property {
                continue;
            }
            let Some(rank) = rank(&query, member.name, member.lower) else {
                continue;
            };
            let (kind, prefix, name) = match member.kind {
                MemberKind::Method => (SymbolKind::METHOD, "method", member.lower),
                MemberKind::Property => (SymbolKind::PROPERTY, "property", member.name),
                MemberKind::Const => (SymbolKind::CONSTANT, "member-const", member.name),
                MemberKind::EnumCase => (SymbolKind::ENUM_MEMBER, "member-const", member.name),
            };
            hits.push((
                rank,
                member.lower.to_owned(),
                SymbolHit {
                    name: member.name,
                    container: class.fqn,
                    kind,
                    source: SymbolSource::BuiltinMember(format!("{prefix}:{key}::{name}")),
                },
            ));
        }
    }
    render_hits(server, hits)
}

#[allow(deprecated)]
fn render_hits(
    server: &Server,
    mut hits: Vec<(u8, String, SymbolHit<'_>)>,
) -> Vec<SymbolInformation> {
    let mut stub_uris = HashMap::new();
    let mut stub_location = |key: &str| {
        let (file, line) = server.index.builtins.source_location(key)?;
        let uri = stub_uris
            .entry(file)
            .or_insert_with(|| {
                server
                    .stub_files
                    .source(file)
                    .and_then(|path| server.uri_for(&path))
            })
            .clone()?;
        let position = Position::new(line, 0);
        Some(Location::new(uri, Range::new(position, position)))
    };
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    hits.into_iter()
        .filter_map(|(_, _, hit)| {
            let location = match hit.source {
                SymbolSource::Project { path, index } => server.location(&DeclLocation {
                    path: path.to_path_buf(),
                    index,
                })?,
                SymbolSource::BuiltinMember(key) => stub_location(&key)?,
                SymbolSource::Builtin { category, fqn } => {
                    let key = if category == "const" {
                        format!("{category}:{fqn}")
                    } else {
                        format!("{category}:{}", fqn.to_lowercase())
                    };
                    stub_location(&key).or_else(|| builtin_location(category, fqn))?
                }
            };
            Some(SymbolInformation {
                name: hit.name.to_owned(),
                kind: hit.kind,
                tags: None,
                deprecated: None,
                location,
                container_name: (!hit.container.is_empty()).then(|| hit.container.to_owned()),
            })
        })
        .take(SYMBOL_LIMIT)
        .collect()
}

/// `0` for a prefix match, `1` for a substring match.
fn rank(query: &str, name: &str, lowered: &str) -> Option<u8> {
    if lowered.starts_with(query) {
        Some(0)
    } else if lowered.contains(query) {
        Some(1)
    } else if util::initials_match(query, name) {
        Some(2)
    } else {
        None
    }
}

fn builtin_kind(kind: &str) -> SymbolKind {
    match kind {
        "interface" => SymbolKind::INTERFACE,
        "enum" => SymbolKind::ENUM,
        _ => SymbolKind::CLASS,
    }
}

/// Retain discoverability for builtins without a bundled source location.
fn builtin_location(kind: &str, name: &str) -> Option<Location> {
    let kind = if kind == "const" { "constant" } else { kind };
    let uri = format!("php-analyzer-builtin://{kind}/{name}")
        .parse()
        .ok()?;
    Some(Location::new(
        uri,
        Range::new(Position::new(0, 0), Position::new(0, 0)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::FileAnalysis;

    fn symbols(src: &str) -> (Vec<DocumentSymbol>, FileAnalysis) {
        let analysis = analysis::analyze(src.as_bytes(), true);
        let lines = LineIndex::new(src);
        (
            document_symbols(&analysis.decls, analysis.repaired_tail, &lines, src),
            analysis,
        )
    }

    #[test]
    fn members_nest_under_their_class() {
        let (symbols, _) = symbols(
            "<?php\nclass A {\n    const K = 1;\n    public int $p = 0;\n    public function m() {}\n}\nfunction f() {}\n",
        );
        let class = symbols
            .iter()
            .find(|symbol| symbol.name == "A")
            .expect("class A");
        assert_eq!(class.kind, SymbolKind::CLASS);
        let kids = class.children.as_ref().expect("members");
        assert_eq!(kids.len(), 3);
        assert!(
            kids.iter()
                .any(|kid| kid.name == "K" && kid.kind == SymbolKind::CONSTANT)
        );
        assert!(
            kids.iter()
                .any(|kid| kid.name == "p" && kid.kind == SymbolKind::PROPERTY)
        );
        assert!(
            kids.iter()
                .any(|kid| kid.name == "m" && kid.kind == SymbolKind::METHOD)
        );
        assert!(
            symbols
                .iter()
                .any(|symbol| symbol.name == "f" && symbol.kind == SymbolKind::FUNCTION)
        );
        for symbol in symbols {
            assert!(symbol.selection_range.start <= symbol.selection_range.end);
            assert!(symbol.range.start <= symbol.selection_range.start);
        }
    }

    #[test]
    fn workspace_symbol_ranks_camel_case_initials() {
        assert_eq!(rank("gfb", "getFooBar", "getfoobar"), Some(2));
        assert_eq!(rank("gtf", "getFooBar", "getfoobar"), None);
        assert_eq!(rank("foo", "getFooBar", "getfoobar"), Some(1));
        assert_eq!(rank("get", "getFooBar", "getfoobar"), Some(0));
        assert_eq!(rank("gfb", "get_foo_bar", "get_foo_bar"), Some(2));
        assert_eq!(rank("zzz", "getFooBar", "getfoobar"), None);
    }

    #[test]
    fn parse_errors_have_no_symbols() {
        let (symbols, analysis) = symbols("<?php function (");
        assert!(analysis.parse_error.is_some());
        assert!(symbols.is_empty());
    }

    #[test]
    fn recovered_document_symbols_keep_nested_selection_ranges() {
        for body in ["$invalid = ;\n return 1; } }", "return $value->read("] {
            let source = format!("<?php class Editor {{ function edit(Service $value) {{ {body}");
            let analysis = analysis::analyze_open(source.as_bytes(), true);
            assert!(analysis.parse_error.is_some());
            let lines = LineIndex::new(&source);
            let symbols =
                document_symbols(&analysis.decls, analysis.repaired_tail, &lines, &source);
            let [class] = symbols.as_slice() else {
                panic!("expected recovered class");
            };
            assert_eq!(class.name, "Editor");
            let method = &class.children.as_ref().unwrap()[0];
            assert_eq!(method.name, "edit");
            assert_eq!(
                method.selection_range.start,
                lines.position(&source, source.find("edit").unwrap())
            );
            assert!(class.range.start <= method.range.start);
            assert!(method.range.end <= class.range.end);
            assert!(class.range.end <= lines.position(&source, source.len()));
        }
    }

    #[test]
    fn duplicate_and_synthetic_spans_are_skipped() {
        let src = "<?php\nfunction a() {}\n";
        let analysis = analysis::analyze(src.as_bytes(), true);
        let mut decls = analysis.decls.to_vec();
        assert_eq!(decls.len(), 1);
        decls.push(decls[0].clone());
        let lines = LineIndex::new(src);
        let symbols = document_symbols(&decls, analysis.repaired_tail, &lines, src);
        assert_eq!(symbols.len(), 1);

        decls.truncate(1);
        decls[0].span = Span::default();
        decls[0].name_span = Span::default();
        assert!(document_symbols(&decls, analysis.repaired_tail, &lines, src).is_empty());
    }

    #[test]
    fn prefix_matches_sort_before_substrings() {
        assert_eq!(rank("str", "strlen", "strlen"), Some(0));
        assert_eq!(rank("len", "strlen", "strlen"), Some(1));
        assert_eq!(rank("zzz", "strlen", "strlen"), None);
    }

    fn request(method: &str, params: serde_json::Value) -> Request {
        Request {
            id: lsp_server::RequestId::from(1),
            method: method.to_owned(),
            params,
        }
    }

    #[test]
    fn document_symbol_request_returns_nested_json() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, crate::config::Config::default());
        let path = std::path::PathBuf::from("/tmp/php-analyzer-document-symbols.php");
        server.open_document(
            path.clone(),
            1,
            "<?php\nclass A { public function m() {} }\n".to_owned(),
        );
        let uri = crate::uri::from_path(&path).expect("uri");
        let request = request(
            r::DocumentSymbolRequest::METHOD,
            serde_json::json!({ "textDocument": { "uri": uri } }),
        );
        let value = handle(&mut server, &request)
            .expect("handled")
            .response_result
            .expect("result");
        assert_eq!(value[0]["name"], "A");
        assert_eq!(value[0]["children"][0]["name"], "m");
    }

    #[test]
    fn closed_outline_uses_current_disk_contents() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let dir = std::env::temp_dir().join(format!("php-analyzer-outline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("outline.php");
        std::fs::write(
            &path,
            "<?php /* 📦 */ class Original { function child() {} }",
        )
        .unwrap();
        let uncached = outline(&server, &path).unwrap();
        server.index_from_disk(&path);
        assert!(server.index.file(&path).is_some());
        assert_eq!(outline(&server, &path).unwrap(), uncached);

        std::fs::write(&path, "<?php class Updated {}").unwrap();
        assert_eq!(outline(&server, &path).unwrap()[0].name, "Updated");
        assert!(server.index.file(&path).is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn qualified_member_search_resolves_project_and_builtin_declarations() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, crate::config::Config::default());
        server.open_document(
            "/members.php".into(),
            1,
            r"<?php
namespace Vendor;
class Service {
    public string $value;
    public const LIMIT = 2;
    public function value() {}
    public function getFooBar() {}
}
class Other { function getFooBar() {} }
"
            .to_owned(),
        );
        let methods = workspace_symbols(&server, r"\vendor\service::gFB");
        assert_eq!(methods.len(), 1);
        assert_eq!(methods[0].name, "getFooBar");
        assert_eq!(methods[0].kind, SymbolKind::METHOD);
        assert_eq!(
            methods[0].container_name.as_deref(),
            Some(r"Vendor\Service")
        );
        assert_eq!(methods[0].location.range.start.line, 6);
        let properties = workspace_symbols(&server, r"Vendor\Service::$val");
        assert_eq!(properties.len(), 1);
        assert_eq!(properties[0].kind, SymbolKind::PROPERTY);
        assert_eq!(
            workspace_symbols(&server, r"Vendor\Service::LIMIT")[0].kind,
            SymbolKind::CONSTANT
        );
        assert_eq!(workspace_symbols(&server, r"Vendor\Service::").len(), 4);
        let builtins = workspace_symbols(&server, r"\ArrayIterator::current");
        let hit = builtins.iter().find(|hit| hit.name == "current").unwrap();
        let path = server.path_for(&hit.location.uri).unwrap();
        let source = std::fs::read_to_string(path).unwrap();
        assert!(
            source
                .lines()
                .nth(hit.location.range.start.line as usize)
                .unwrap()
                .contains("function current(")
        );
    }

    #[test]
    fn workspace_symbols_filter_namespaces_and_report_containers() {
        let (connection, _client) = lsp_server::Connection::memory();
        let config = crate::config::Config {
            builtins: false,
            ..Default::default()
        };
        let mut server = Server::new(connection, config);
        server.open_document(
            "/symbols.php".into(),
            1,
            r"<?php
namespace App\Http { class ApiRequest {} function decode() {} }
namespace App\Http\Nested { class ApiRequest {} }
namespace App\HttpExtra { class ApiRequest {} }
namespace Vendor\Http { class ApiRequest {} }
namespace { class ApiRequest {} }
"
            .to_owned(),
        );
        let hits = workspace_symbols(&server, r"\APP\http\AR");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "ApiRequest");
        assert_eq!(hits[0].container_name.as_deref(), Some(r"App\Http"));
        let nested = workspace_symbols(&server, "App\\Http\\");
        assert_eq!(nested.len(), 3);
        assert!(
            nested
                .iter()
                .any(|hit| hit.container_name.as_deref() == Some(r"App\Http\Nested"))
        );
        let global = workspace_symbols(&server, r"\ApiRequest");
        assert_eq!(global.len(), 1);
        assert!(global[0].container_name.is_none());
        assert_eq!(workspace_symbols(&server, "ApiRequest").len(), 5);
    }

    #[test]
    fn workspace_symbol_limit_applies_after_ranking() {
        let (connection, _client) = lsp_server::Connection::memory();
        let config = crate::config::Config {
            builtins: false,
            ..Default::default()
        };
        let mut server = Server::new(connection, config);
        let mut text = String::from("<?php\n");
        for n in (0..SYMBOL_LIMIT + 5).rev() {
            text.push_str(&format!("function elsewhereNeedle{n:03}() {{}}\n"));
        }
        text.push_str("function needleFirst() {}\n");
        server.open_document("/symbols.php".into(), 1, text);
        let results = workspace_symbols(&server, "Needle");
        assert_eq!(results.len(), SYMBOL_LIMIT);
        assert_eq!(results[0].name, "needleFirst");
        assert_eq!(
            results[0].location.range.start.line as usize,
            SYMBOL_LIMIT + 6
        );
        assert_eq!(results[1].name, "elsewhereNeedle000");
        assert_eq!(results[SYMBOL_LIMIT - 1].name, "elsewhereNeedle498");
    }

    #[test]
    fn workspace_builtin_symbols_link_to_stub_declarations() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, crate::config::Config::default());
        for (name, declaration) in [
            ("strlen", "function strlen("),
            ("ArrayIterator", "class ArrayIterator"),
            ("PHP_VERSION", "define('PHP_VERSION',"),
        ] {
            let hits = workspace_symbols(&server, name);
            let hit = hits.iter().find(|hit| hit.name == name).unwrap();
            let path = server.path_for(&hit.location.uri).unwrap();
            let source = std::fs::read_to_string(path).unwrap();
            let line = source
                .lines()
                .nth(hit.location.range.start.line as usize)
                .unwrap();
            assert!(line.contains(declaration), "{line}");
        }
        server.config.builtins = false;
        assert!(workspace_symbols(&server, "strlen").is_empty());
    }

    #[test]
    fn workspace_symbol_request_finds_project_declarations() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, crate::config::Config::default());
        let path = std::path::PathBuf::from("/tmp/php-analyzer-workspace-symbols.php");
        server.open_document(path, 1, "<?php\nfunction uniqueHelper() {}\n".to_owned());
        let request = request(
            r::WorkspaceSymbolRequest::METHOD,
            serde_json::json!({ "query": "uniqueHelper" }),
        );
        let value = handle(&mut server, &request)
            .expect("handled")
            .response_result
            .expect("result");
        assert_eq!(value[0]["name"], "uniqueHelper");
        assert_eq!(value[0]["kind"], 12);
    }
}
