//! Folding ranges from token pairs, comment runs, imports, regions and heredocs.

use std::borrow::Cow;
use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{FoldingRange, FoldingRangeKind, FoldingRangeParams, request as r};
use php_ast::Span;
use php_lexer::{Token, TokenKind};

use crate::analysis::{self, DeclKind, FileAnalysis};
use crate::document::LineIndex;
use crate::features::{null, ok, params};
use crate::server::Server;
use crate::uri;

/// Upper bound for one document's folding ranges.
const RANGE_LIMIT: usize = 5000;

/// A matched `{...}`, `(...)` or `[...]` pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pair {
    pub open: Span,
    pub close: Span,
}

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    if request.method != r::FoldingRangeRequest::METHOD {
        return None;
    }
    let Some(params) = params::<FoldingRangeParams>(request) else {
        return Some(null(request));
    };
    let Some(path) = uri::to_path(&params.text_document.uri) else {
        return Some(null(request));
    };
    let Some((text, lines)) = server.line_index(&path) else {
        return Some(null(request));
    };
    let analysis = analysis_for(server, &path, &text);
    Some(ok(request, folding_ranges(&analysis, &lines, &text)))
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

/// Pairs brackets using a stack. Mismatched inner brackets are dropped with
/// the opener they were nested in, which matches what an editor expects from
/// a file that does not parse.
pub(crate) fn pairs(tokens: &[Token]) -> Vec<Pair> {
    let mut stack: Vec<(u8, Span)> = Vec::new();
    let mut pairs = Vec::new();
    for token in tokens {
        let TokenKind::Char(c) = token.kind else {
            continue;
        };
        let span = Span {
            start: token.start as u32,
            end: token.end as u32,
        };
        match c {
            b'{' | b'(' | b'[' => stack.push((c, span)),
            b'}' | b')' | b']' => {
                let want = match c {
                    b'}' => b'{',
                    b')' => b'(',
                    _ => b'[',
                };
                if let Some(index) = stack.iter().rposition(|(open, _)| *open == want) {
                    let (_, open) = stack[index];
                    stack.truncate(index);
                    pairs.push(Pair { open, close: span });
                }
            }
            _ => {}
        }
    }
    pairs
}

fn folding_ranges(analysis: &FileAnalysis, lines: &LineIndex, text: &str) -> Vec<FoldingRange> {
    let mut ranges = Vec::new();
    let line_of = |offset: usize| lines.position(text, offset.min(text.len())).line;

    for pair in pairs(&analysis.tokens) {
        let start = line_of(pair.open.start as usize);
        let end = line_of(pair.close.start as usize);
        push(&mut ranges, start, end, None);
    }

    for decl in &analysis.decls {
        if !(decl.kind.is_class_like()
            || matches!(decl.kind, DeclKind::Function | DeclKind::Method))
        {
            continue;
        }
        let end = decl.span.end as usize;
        if end == 0 || end > text.len() {
            continue;
        }
        let start = line_of(decl.span.start as usize);
        let end = line_of(end - 1);
        push(&mut ranges, start, end, None);
    }

    comment_runs(analysis, lines, text, &mut ranges);
    imports(analysis, &mut ranges);
    regions(analysis, text, &mut ranges);
    heredocs(analysis, &mut ranges);

    ranges.sort_by(|a, b| {
        a.start_line
            .cmp(&b.start_line)
            .then_with(|| a.end_line.cmp(&b.end_line))
    });
    ranges.truncate(RANGE_LIMIT);
    ranges
}

/// Adds a range, extending an existing one that starts on the same line so a
/// comment run and its docblock do not produce two overlapping folds.
fn push(
    ranges: &mut Vec<FoldingRange>,
    start_line: u32,
    end_line: u32,
    kind: Option<FoldingRangeKind>,
) {
    if start_line >= end_line {
        return;
    }
    if let Some(existing) = ranges
        .iter_mut()
        .find(|range| range.start_line == start_line)
    {
        if end_line > existing.end_line {
            existing.end_line = end_line;
        }
        if existing.kind.is_none() {
            existing.kind = kind;
        }
        return;
    }
    ranges.push(FoldingRange {
        start_line,
        start_character: None,
        end_line,
        end_character: None,
        kind,
        collapsed_text: None,
    });
}

fn comment_runs(
    analysis: &FileAnalysis,
    lines: &LineIndex,
    text: &str,
    ranges: &mut Vec<FoldingRange>,
) {
    // (run start line, previous comment end line)
    let mut run: Option<(u32, u32)> = None;
    let mut adjacent = true;
    let flush = |run: &mut Option<(u32, u32)>, ranges: &mut Vec<FoldingRange>| {
        if let Some((start, end)) = run.take() {
            push(ranges, start, end, Some(FoldingRangeKind::Comment));
        }
    };
    for token in &analysis.tokens {
        match token.kind {
            TokenKind::Whitespace => continue,
            TokenKind::Comment | TokenKind::DocComment => {
                // `Token.line` is 1-based; LSP lines are 0-based.
                let start_line = token.line.saturating_sub(1);
                let end = token.end.saturating_sub(1);
                let end_line = lines.position(text, end.min(text.len())).line;
                if end_line > start_line {
                    push(
                        ranges,
                        start_line,
                        end_line,
                        Some(FoldingRangeKind::Comment),
                    );
                }
                if !alone_on_line(text, token.start) {
                    flush(&mut run, ranges);
                    adjacent = false;
                    continue;
                }
                run = match run {
                    Some((start, previous_end)) if adjacent && start_line <= previous_end + 1 => {
                        Some((start, end_line))
                    }
                    _ => {
                        flush(&mut run, ranges);
                        Some((start_line, end_line))
                    }
                };
                adjacent = true;
            }
            _ => {
                flush(&mut run, ranges);
                adjacent = false;
            }
        }
    }
    flush(&mut run, ranges);
}

fn alone_on_line(text: &str, offset: usize) -> bool {
    let start = text[..offset.min(text.len())]
        .rfind('\n')
        .map_or(0, |index| index + 1);
    let prefix = text[start..offset.min(text.len())].trim();
    prefix.is_empty() || prefix.starts_with("<?")
}

fn imports(analysis: &FileAnalysis, ranges: &mut Vec<FoldingRange>) {
    let tokens = &analysis.tokens;
    // Brace depth per token, so group-use braces do not disturb the scan.
    let mut depths = Vec::with_capacity(tokens.len());
    let mut depth = 0usize;
    for token in tokens {
        depths.push(depth);
        match token.kind {
            TokenKind::Char(b'{') => depth += 1,
            TokenKind::Char(b'}') => depth = depth.saturating_sub(1),
            _ => {}
        }
    }

    let mut statements: Vec<(u32, u32)> = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        if token.kind == TokenKind::Use
            && depths[index] == 0
            && previous_significant(tokens, index) != Some(TokenKind::Char(b')'))
        {
            let mut end = index + 1;
            while end < tokens.len() && tokens[end].kind != TokenKind::Char(b';') {
                end += 1;
            }
            let start_line = token.line.saturating_sub(1);
            let end_line = tokens
                .get(end)
                .map_or(start_line, |semicolon| semicolon.line.saturating_sub(1));
            statements.push((start_line, end_line));
            index = end + 1;
            continue;
        }
        index += 1;
    }

    let mut index = 0;
    while index < statements.len() {
        let (start, mut end) = statements[index];
        index += 1;
        while index < statements.len() && statements[index].0 <= end + 1 {
            end = end.max(statements[index].1);
            index += 1;
        }
        push(ranges, start, end, Some(FoldingRangeKind::Imports));
    }
}

fn previous_significant(tokens: &[Token], index: usize) -> Option<TokenKind> {
    tokens[..index]
        .iter()
        .rev()
        .find(|token| !token.is_trivia() && token.kind != TokenKind::OpenTag)
        .map(|token| token.kind)
}

fn regions(analysis: &FileAnalysis, text: &str, ranges: &mut Vec<FoldingRange>) {
    let mut opens = Vec::new();
    for token in &analysis.tokens {
        if token.kind != TokenKind::Comment {
            continue;
        }
        let body = token.text(text.as_bytes());
        let body = body.strip_prefix(b"//").unwrap_or(body);
        let body = String::from_utf8_lossy(body);
        let body = body.trim();
        let line = token.line.saturating_sub(1);
        if body.starts_with("#endregion") {
            if let Some(start) = opens.pop() {
                push(ranges, start, line, Some(FoldingRangeKind::Region));
            }
        } else if body.starts_with("#region") {
            opens.push(line);
        }
    }
}

fn heredocs(analysis: &FileAnalysis, ranges: &mut Vec<FoldingRange>) {
    let mut opens = Vec::new();
    for token in &analysis.tokens {
        match token.kind {
            TokenKind::StartHeredoc => opens.push(token.line.saturating_sub(1)),
            TokenKind::EndHeredoc => {
                if let Some(start) = opens.pop() {
                    push(ranges, start, token.line.saturating_sub(1), None);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fold(src: &str) -> Vec<FoldingRange> {
        let analysis = analysis::analyze(src.as_bytes(), true);
        let lines = LineIndex::new(src);
        folding_ranges(&analysis, &lines, src)
    }

    fn has(ranges: &[FoldingRange], start: u32, end: u32) -> bool {
        ranges
            .iter()
            .any(|range| range.start_line == start && range.end_line == end)
    }

    #[test]
    fn bracket_pairs_are_matched() {
        let src = "<?php function f($a) { if ($a) { return [$a]; } }";
        let analysis = analysis::analyze(src.as_bytes(), true);
        let pairs = pairs(&analysis.tokens);
        assert_eq!(pairs.len(), 5);
        for pair in pairs {
            let open = src.as_bytes()[pair.open.start as usize];
            let close = src.as_bytes()[pair.close.start as usize];
            assert!(matches!(
                (open, close),
                (b'{', b'}') | (b'(', b')') | (b'[', b']')
            ));
            assert!(pair.open.start < pair.close.start);
        }
    }

    #[test]
    fn multiline_blocks_and_declarations_fold() {
        let src =
            "<?php\nclass A\n{\n    public function m()\n    {\n        return 1;\n    }\n}\n";
        let ranges = fold(src);
        assert!(has(&ranges, 1, 7), "class body: {ranges:?}");
        assert!(has(&ranges, 3, 6), "method body: {ranges:?}");
        assert!(ranges.iter().all(|range| range.start_line < range.end_line));
    }

    #[test]
    fn comment_run_and_docblock_fold_as_comments() {
        let src = "<?php\n// one\n// two\n/**\n * doc\n */\nfunction f() {}\n";
        let ranges = fold(src);
        let comment = ranges
            .iter()
            .find(|range| range.start_line == 1 && range.end_line == 5)
            .expect("comment run");
        assert_eq!(comment.kind, Some(FoldingRangeKind::Comment));
        assert_eq!(
            ranges.iter().filter(|range| range.start_line == 1).count(),
            1
        );
    }

    #[test]
    fn imports_and_regions_fold() {
        let src = "<?php\nuse A\\B;\nuse C\\D;\n\n#region x\n$a = 1;\n#endregion\n";
        let ranges = fold(src);
        let imports = ranges
            .iter()
            .find(|range| range.kind == Some(FoldingRangeKind::Imports))
            .expect("imports");
        assert_eq!((imports.start_line, imports.end_line), (1, 2));
        let region = ranges
            .iter()
            .find(|range| range.kind == Some(FoldingRangeKind::Region))
            .expect("region");
        assert_eq!((region.start_line, region.end_line), (4, 6));
    }

    #[test]
    fn heredoc_body_folds() {
        let src = "<?php\n$x = <<<TXT\none\ntwo\nTXT;\n";
        let ranges = fold(src);
        assert!(has(&ranges, 1, 4), "{ranges:?}");
    }

    #[test]
    fn request_returns_zero_based_lines() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, crate::config::Config::default());
        let path = std::path::PathBuf::from("/tmp/php-ls-folding.php");
        server.open_document(path.clone(), 1, "<?php\nfunction f()\n{\n}\n".to_owned());
        let uri = uri::from_path(&path).expect("uri");
        let request = Request {
            id: lsp_server::RequestId::from(1),
            method: r::FoldingRangeRequest::METHOD.to_owned(),
            params: serde_json::json!({ "textDocument": { "uri": uri } }),
        };
        let value = handle(&mut server, &request)
            .expect("handled")
            .response_result
            .expect("result");
        let first = &value[0];
        assert_eq!(first["startLine"], 1);
        assert_eq!(first["endLine"], 3);
    }
}
