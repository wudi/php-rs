//! Document outline (`textDocument/documentSymbol`) and workspace symbol search.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    DocumentSymbol, DocumentSymbolParams, DocumentSymbolResponse, Location, Position, Range,
    SymbolInformation, SymbolKind, WorkspaceSymbolParams, request as r,
};
use php_ast::Span;

use crate::analysis::index::DeclLocation;
use crate::analysis::{self, Decl, DeclKind, FileAnalysis};
use crate::document::LineIndex;
use crate::features::util;
use crate::features::{cancelled, null, ok, params};
use crate::server::Server;
use crate::uri;

/// Upper bound for `workspace/symbol` results.
const SYMBOL_LIMIT: usize = 500;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::DocumentSymbolRequest::METHOD => {
            let Some(params) = params::<DocumentSymbolParams>(request) else {
                return Some(null(request));
            };
            let Some(path) = uri::to_path(&params.text_document.uri) else {
                return Some(null(request));
            };
            let Some((text, lines)) = server.line_index(&path) else {
                return Some(null(request));
            };
            let analysis = analysis_for(server, &path, &text);
            let symbols = document_symbols(&analysis, &lines, &text);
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

fn analysis_for<'a>(server: &'a Server, path: &Path, text: &str) -> Cow<'a, FileAnalysis> {
    match server.analyses.get(path) {
        Some(analysis) => Cow::Borrowed(analysis),
        None => Cow::Owned(analysis::analyze(
            text.as_bytes(),
            server.config.short_open_tag,
        )),
    }
}

/// A declaration's `(range, selection_range)` in byte offsets, or `None` when
/// the span is synthetic (zero length or past the end of the text).
fn offsets(decl: &Decl, len: usize) -> Option<((usize, usize), (usize, usize))> {
    let span = valid(decl.span, len).or_else(|| valid(decl.name_span, len))?;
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

fn document_symbols(analysis: &FileAnalysis, lines: &LineIndex, text: &str) -> Vec<DocumentSymbol> {
    if analysis.parse_error.is_some() {
        return Vec::new();
    }
    let len = text.len();
    let mut owners: HashMap<String, usize> = HashMap::new();
    for (index, decl) in analysis.decls.iter().enumerate() {
        if decl.kind.is_class_like() {
            owners.entry(decl.fqn.to_lowercase()).or_insert(index);
        }
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); analysis.decls.len()];
    let mut rendered: Vec<Option<((usize, usize), (usize, usize))>> =
        Vec::with_capacity(analysis.decls.len());
    let mut seen: Vec<(usize, usize)> = Vec::new();
    let mut roots = Vec::new();
    for (index, decl) in analysis.decls.iter().enumerate() {
        let Some(ranges) = offsets(decl, len) else {
            rendered.push(None);
            continue;
        };
        if seen.contains(&ranges.1) {
            rendered.push(None);
            continue;
        }
        seen.push(ranges.1);
        rendered.push(Some(ranges));
        match decl.container.as_ref().and_then(|class| owners.get(class)) {
            Some(&parent) if decl.kind.is_member() && parent != index => {
                children[parent].push(index);
            }
            _ => roots.push(index),
        }
    }

    roots
        .iter()
        .map(|&index| render(index, analysis, &children, &rendered, lines, text))
        .collect()
}

#[allow(deprecated)] // `deprecated` is the only wire field lsp-types offers; `tags` stays None.
fn render(
    index: usize,
    analysis: &FileAnalysis,
    children: &[Vec<usize>],
    rendered: &[Option<((usize, usize), (usize, usize))>],
    lines: &LineIndex,
    text: &str,
) -> DocumentSymbol {
    let decl = &analysis.decls[index];
    let (range, selection) = rendered[index].expect("validated above");
    let kids: Vec<DocumentSymbol> = children[index]
        .iter()
        .map(|&child| render(child, analysis, children, rendered, lines, text))
        .collect();
    DocumentSymbol {
        name: decl.name.clone(),
        detail: (!decl.detail.is_empty()).then(|| decl.detail.clone()),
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

#[allow(deprecated)] // see `render`
fn workspace_symbols(server: &Server, query: &str) -> Vec<SymbolInformation> {
    let query = query.to_lowercase();
    let mut hits: Vec<(u8, String, SymbolInformation)> = Vec::new();

    for file in server.index.files() {
        if server.is_cancelled() {
            break;
        }
        server.check_cancelled();
        for (index, decl) in file.decls.iter().enumerate() {
            if !(decl.kind.is_class_like()
                || matches!(decl.kind, DeclKind::Function | DeclKind::Constant))
            {
                continue;
            }
            let Some(rank) = rank(&query, &decl.name) else {
                continue;
            };
            let location = DeclLocation {
                path: file.path.clone(),
                index,
            };
            let Some(location) = server.location(&location) else {
                continue;
            };
            hits.push((
                rank,
                decl.name.to_lowercase(),
                SymbolInformation {
                    name: decl.name.clone(),
                    kind: symbol_kind(decl.kind),
                    tags: None,
                    deprecated: None,
                    location,
                    container_name: None,
                },
            ));
        }
    }

    if server.config.builtins {
        for class in crate::analysis::builtins::classes() {
            let Some(rank) = rank(&query, class.name) else {
                continue;
            };
            if let Some(location) = builtin_location("class", class.name) {
                hits.push(builtin_hit(
                    rank,
                    class.name,
                    builtin_kind(class.kind),
                    location,
                ));
            }
        }
        for function in crate::analysis::builtins::functions() {
            let Some(rank) = rank(&query, function.name) else {
                continue;
            };
            if let Some(location) = builtin_location("function", function.name) {
                hits.push(builtin_hit(
                    rank,
                    function.name,
                    SymbolKind::FUNCTION,
                    location,
                ));
            }
        }
        for constant in crate::analysis::builtins::constants() {
            let Some(rank) = rank(&query, constant.name) else {
                continue;
            };
            if let Some(location) = builtin_location("constant", constant.name) {
                hits.push(builtin_hit(
                    rank,
                    constant.name,
                    SymbolKind::CONSTANT,
                    location,
                ));
            }
        }
    }

    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    hits.truncate(SYMBOL_LIMIT);
    hits.into_iter().map(|(_, _, info)| info).collect()
}

/// `0` for a prefix match, `1` for a substring match.
fn rank(query: &str, name: &str) -> Option<u8> {
    let lowered = name.to_lowercase();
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

#[allow(deprecated)] // see `render`
fn builtin_hit(
    rank: u8,
    name: &str,
    kind: SymbolKind,
    location: Location,
) -> (u8, String, SymbolInformation) {
    (
        rank,
        name.to_lowercase(),
        SymbolInformation {
            name: name.to_owned(),
            kind,
            tags: None,
            deprecated: None,
            location,
            container_name: None,
        },
    )
}

/// Builtins have no source file; clients that jump there simply open nothing.
fn builtin_location(kind: &str, name: &str) -> Option<Location> {
    let uri = format!("php-ls-builtin://{kind}/{name}").parse().ok()?;
    Some(Location::new(
        uri,
        Range::new(Position::new(0, 0), Position::new(0, 0)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbols(src: &str) -> (Vec<DocumentSymbol>, FileAnalysis) {
        let analysis = analysis::analyze(src.as_bytes(), true);
        let lines = LineIndex::new(src);
        (document_symbols(&analysis, &lines, src), analysis)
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
        assert_eq!(rank("gfb", "getFooBar"), Some(2));
        assert_eq!(rank("gtf", "getFooBar"), None);
        assert_eq!(rank("foo", "getFooBar"), Some(1));
        assert_eq!(rank("get", "getFooBar"), Some(0));
        assert_eq!(rank("gfb", "get_foo_bar"), Some(2));
        assert_eq!(rank("zzz", "getFooBar"), None);
    }

    #[test]
    fn parse_errors_have_no_symbols() {
        let (symbols, analysis) = symbols("<?php function (");
        assert!(analysis.parse_error.is_some());
        assert!(symbols.is_empty());
    }

    #[test]
    fn duplicate_and_synthetic_spans_are_skipped() {
        let src = "<?php\nfunction a() {}\n";
        let mut analysis = analysis::analyze(src.as_bytes(), true);
        assert_eq!(analysis.decls.len(), 1);
        let duplicate = analysis.decls[0].clone();
        analysis.decls.push(duplicate);
        let lines = LineIndex::new(src);
        let symbols = document_symbols(&analysis, &lines, src);
        assert_eq!(symbols.len(), 1);

        analysis.decls.truncate(1);
        analysis.decls[0].span = Span::default();
        analysis.decls[0].name_span = Span::default();
        assert!(document_symbols(&analysis, &lines, src).is_empty());
    }

    #[test]
    fn prefix_matches_sort_before_substrings() {
        assert_eq!(rank("str", "strlen"), Some(0));
        assert_eq!(rank("len", "strlen"), Some(1));
        assert_eq!(rank("zzz", "strlen"), None);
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
        let path = std::path::PathBuf::from("/tmp/php-ls-document-symbols.php");
        server.open_document(
            path.clone(),
            1,
            "<?php\nclass A { public function m() {} }\n".to_owned(),
        );
        let uri = uri::from_path(&path).expect("uri");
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
    fn workspace_symbol_request_finds_project_declarations() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, crate::config::Config::default());
        let path = std::path::PathBuf::from("/tmp/php-ls-workspace-symbols.php");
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
