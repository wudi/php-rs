//! Selection ranges: a chain from the token under the cursor out to the file.

use std::borrow::Cow;
use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{Range, SelectionRange, SelectionRangeParams, request as r};

use crate::analysis::{self, FileAnalysis};
use crate::document::LineIndex;
use crate::features::folding::pairs;
use crate::features::{null, ok, params};
use crate::server::Server;
use crate::uri;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    if request.method != r::SelectionRangeRequest::METHOD {
        return None;
    }
    let Some(params) = params::<SelectionRangeParams>(request) else {
        return Some(null(request));
    };
    let Some(path) = uri::to_path(&params.text_document.uri) else {
        return Some(null(request));
    };
    let Some((text, lines)) = server.line_index(&path) else {
        return Some(null(request));
    };
    let analysis = analysis_for(server, &path, &text);
    Some(ok(
        request,
        selection_ranges(&analysis, &lines, &text, &params.positions),
    ))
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

fn selection_ranges(
    analysis: &FileAnalysis,
    lines: &LineIndex,
    text: &str,
    positions: &[lsp_types::Position],
) -> Vec<SelectionRange> {
    let len = text.len();
    positions
        .iter()
        .map(|position| {
            let offset = lines.offset(text, *position).min(len);
            let chain = chain(analysis, offset, len);
            // Build outward-in; the returned node is the innermost, whose
            // `parent` links point outward as the protocol requires.
            let mut node: Option<SelectionRange> = None;
            for (start, end) in chain {
                let range = Range::new(lines.position(text, start), lines.position(text, end));
                node = Some(SelectionRange {
                    range,
                    parent: node.map(Box::new),
                });
            }
            node.unwrap_or_default()
        })
        .collect()
}

/// Candidate spans from innermost to outermost, filtered to a strict chain.
fn chain(analysis: &FileAnalysis, offset: usize, len: usize) -> Vec<(usize, usize)> {
    let mut candidates: Vec<(usize, usize)> = vec![(0, len)];
    if let Some(span) = token_at(analysis, offset) {
        candidates.push(span);
    }
    let mut nested: Vec<(usize, usize)> = Vec::new();
    for pair in pairs(&analysis.tokens) {
        let span = (pair.open.start as usize, pair.close.end as usize);
        if contains(span, offset) {
            nested.push(span);
        }
    }
    for decl in &analysis.decls {
        let (start, end) = (decl.span.start as usize, decl.span.end as usize);
        if start < end && end <= len && contains((start, end), offset) {
            nested.push((start, end));
        }
    }
    // Siblings of the cursor cannot happen (all candidates contain it), but
    // sorting by start and then by length keeps nesting deterministic.
    nested.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
    for span in nested {
        if !candidates.contains(&span) {
            candidates.push(span);
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));

    let mut chain: Vec<(usize, usize)> = Vec::new();
    for span in candidates {
        match chain.last() {
            None => chain.push(span),
            Some(&parent) => {
                if span.0 >= parent.0 && span.1 <= parent.1 {
                    if span != parent {
                        chain.push(span);
                    }
                } else {
                    // Not nested under the previous (outermost) span.
                    continue;
                }
            }
        }
    }
    chain
}

fn contains((start, end): (usize, usize), offset: usize) -> bool {
    start <= offset && offset < end
}

fn token_at(analysis: &FileAnalysis, offset: usize) -> Option<(usize, usize)> {
    let mut trivia = None;
    let mut after = None;
    for token in &analysis.tokens {
        if token.start <= offset && offset < token.end {
            if !token.is_trivia() {
                return Some((token.start, token.end));
            }
            trivia.get_or_insert((token.start, token.end));
        }
        if token.end == offset && !token.is_trivia() && after.is_none() {
            after = Some((token.start, token.end));
        }
    }
    trivia.or(after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::Position;

    fn ranges(src: &str, positions: &[(u32, u32)]) -> Vec<SelectionRange> {
        let analysis = analysis::analyze(src.as_bytes(), true);
        let lines = LineIndex::new(src);
        let positions: Vec<Position> = positions
            .iter()
            .map(|(line, character)| Position::new(*line, *character))
            .collect();
        selection_ranges(&analysis, &lines, src, &positions)
    }

    fn chain_of(mut range: &SelectionRange) -> Vec<((u32, u32), (u32, u32))> {
        let mut out = Vec::new();
        loop {
            out.push((
                (range.range.start.line, range.range.start.character),
                (range.range.end.line, range.range.end.character),
            ));
            match &range.parent {
                Some(parent) => range = parent,
                None => break,
            }
        }
        out
    }

    #[test]
    fn empty_positions_return_nothing() {
        assert!(ranges("<?php", &[]).is_empty());
    }

    #[test]
    fn chain_nests_token_declaration_class_file() {
        let src = "<?php\nclass A {\n    public function m() {\n        return 42;\n    }\n}\n";
        // Character 15 on line 3 is inside `42`.
        let result = ranges(src, &[(3, 15)]);
        let chain = chain_of(&result[0]);
        // token, method braces, method declaration, class braces, class
        // declaration, file
        assert_eq!(chain.len(), 6, "{chain:?}");
        // innermost is the number token
        assert_eq!(chain[0], ((3, 15), (3, 17)));
        // parents strictly contain their children
        for pair in chain.windows(2) {
            assert!(pair[1].0 <= pair[0].0 && pair[0].1 <= pair[1].1);
            assert_ne!(pair[0], pair[1]);
        }
        // outermost is the whole file
        assert_eq!(chain.last().unwrap().0, (0, 0));
    }

    #[test]
    fn bracket_pairs_appear_between_token_and_declaration() {
        let src = "<?php\nfunction f($a) { return g($a); }\n";
        // Inside the argument of `g`.
        let result = ranges(src, &[(1, 27)]);
        let chain = chain_of(&result[0]);
        let has_call_parens = chain
            .iter()
            .any(|&(start, end)| start == (1, 25) && end == (1, 29));
        assert!(has_call_parens, "{chain:?}");
    }

    #[test]
    fn duplicate_spans_are_merged() {
        let src = "<?php\n$x = 1;\n";
        let result = ranges(src, &[(1, 5)]);
        let chain = chain_of(&result[0]);
        let mut unique = chain.clone();
        unique.dedup();
        assert_eq!(unique.len(), chain.len(), "{chain:?}");
    }

    #[test]
    fn request_returns_innermost_with_parents() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, crate::config::Config::default());
        let path = std::path::PathBuf::from("/tmp/php-ls-selection.php");
        server.open_document(path.clone(), 1, "<?php\n$x = 1;\n".to_owned());
        let uri = uri::from_path(&path).expect("uri");
        let request = Request {
            id: lsp_server::RequestId::from(1),
            method: r::SelectionRangeRequest::METHOD.to_owned(),
            params: serde_json::json!({
                "textDocument": { "uri": uri },
                "positions": [{ "line": 1, "character": 5 }],
            }),
        };
        let value = handle(&mut server, &request)
            .expect("handled")
            .response_result
            .expect("result");
        assert_eq!(value.as_array().map(Vec::len), Some(1));
        assert_eq!(value[0]["range"]["start"]["character"], 5);
        assert!(value[0]["parent"].is_object());
    }
}
