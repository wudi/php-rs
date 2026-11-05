//! Code actions: import-class quickfixes and `source.organizeImports`.
//!
//! Both actions are computed eagerly (there is nothing to resolve later), so
//! `codeAction/resolve` just returns the action it was handed.

use std::collections::{HashMap, HashSet};

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams, Diagnostic, TextEdit,
    WorkspaceEdit, request as r,
};
use php_lexer::{Token, TokenKind};

use crate::analysis::FileAnalysis;
use crate::analysis::builtins;
use crate::analysis::resolve::{name_text, split_last};
use crate::features::{null, ok, params};
use crate::server::Server;
use crate::uri;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::CodeActionRequest::METHOD => {
            let Some(params) = params::<CodeActionParams>(request) else {
                return Some(null(request));
            };
            Some(ok(request, code_actions(server, &params)))
        }
        r::CodeActionResolveRequest::METHOD => {
            let Some(action) = params::<CodeAction>(request) else {
                return Some(null(request));
            };
            Some(ok(request, action))
        }
        _ => None,
    }
}

fn code_actions(server: &Server, params: &CodeActionParams) -> Vec<CodeActionOrCommand> {
    let Some(path) = uri::to_path(&params.text_document.uri) else {
        return Vec::new();
    };
    let Some(text) = server.text(&path) else {
        return Vec::new();
    };
    let analysis = match server.analyses.get(&path) {
        Some(analysis) => analysis.clone(),
        None => crate::analysis::analyze(text.as_bytes(), server.config.short_open_tag),
    };

    let mut actions = Vec::new();
    if wanted(&params.context.only, &CodeActionKind::QUICKFIX) {
        for diagnostic in &params.context.diagnostics {
            import_fixes(server, &analysis, &path, diagnostic, &mut actions);
        }
    }
    if wanted(
        &params.context.only,
        &CodeActionKind::SOURCE_ORGANIZE_IMPORTS,
    ) {
        if let Some(edit) = organize_edit(server, &analysis, &text, &path) {
            actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                title: "Organize imports".to_owned(),
                kind: Some(CodeActionKind::SOURCE_ORGANIZE_IMPORTS),
                edit: Some(edit),
                ..CodeAction::default()
            }));
        }
    }
    actions
}

/// LSP kind filtering: a requested kind matches its own kind and every
/// sub-kind (requested `source` matches `source.organizeImports`).
fn wanted(only: &Option<Vec<CodeActionKind>>, kind: &CodeActionKind) -> bool {
    match only {
        None => true,
        Some(kinds) => kinds
            .iter()
            .any(|requested| kind.as_str().starts_with(requested.as_str())),
    }
}

fn import_fixes(
    server: &Server,
    analysis: &FileAnalysis,
    path: &std::path::Path,
    diagnostic: &Diagnostic,
    actions: &mut Vec<CodeActionOrCommand>,
) {
    const PREFIX: &str = "Undefined class ";
    let Some(rest) = diagnostic.message.strip_prefix(PREFIX) else {
        return;
    };
    let unresolved = rest.trim();
    let Some(anchor) = import_anchor(analysis, usize::MAX) else {
        return;
    };
    let range = server.range(path, anchor as u32, anchor as u32);
    for candidate in import_candidates(server, analysis, unresolved) {
        let edit = TextEdit {
            range,
            new_text: format!("use {candidate};\n"),
        };
        let mut changes = HashMap::new();
        changes
            .entry(params_uri(server, path))
            .or_insert_with(Vec::new)
            .push(edit);
        actions.push(CodeActionOrCommand::CodeAction(CodeAction {
            title: format!("Import class {candidate}"),
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![diagnostic.clone()]),
            edit: Some(WorkspaceEdit {
                changes: Some(changes),
                ..WorkspaceEdit::default()
            }),
            is_preferred: Some(true),
            ..CodeAction::default()
        }));
    }
}

fn params_uri(server: &Server, path: &std::path::Path) -> lsp_types::Uri {
    server
        .uri_for(path)
        .unwrap_or_else(|| "file:///".parse().expect("static URI"))
}

/// Project and builtin classes whose short name matches the unresolved
/// reference. Fully qualified references also accept an exact known class.
fn import_candidates(server: &Server, analysis: &FileAnalysis, unresolved: &str) -> Vec<String> {
    let short = split_last(unresolved).1;
    let mut seen: HashSet<String> = HashSet::new();
    let mut candidates = Vec::new();
    let mut push = |fqn: &str| {
        if split_last(fqn).1.eq_ignore_ascii_case(short) && seen.insert(fqn.to_lowercase()) {
            candidates.push(fqn.to_owned());
        }
    };

    for file in server.index.files() {
        for decl in &file.decls {
            if decl.kind.is_class_like() {
                push(&decl.fqn);
            }
        }
    }
    for class in builtins::classes() {
        push(class.fqn);
    }

    candidates.retain(|candidate| !already_imported(analysis, candidate));
    candidates
}

/// A reference already resolving to `candidate` means the short name is
/// imported (possibly under an alias) under the cursor's namespace.
fn already_imported(analysis: &FileAnalysis, candidate: &str) -> bool {
    let short = split_last(candidate).1;
    analysis.name_refs.iter().any(|reference| {
        let written = name_text(&reference.name);
        split_last(written).1.eq_ignore_ascii_case(short)
            && analysis
                .contexts
                .get(reference.ctx as usize)
                .is_some_and(|ctx| {
                    ctx.class_name(&reference.name)
                        .eq_ignore_ascii_case(candidate)
                })
    })
}

/// Byte offset just after the statement that a new `use` should follow for a
/// reference at `before`: the last import visible there, else the enclosing
/// namespace declaration, else a leading `declare`, else the open tag.
pub(crate) fn import_anchor(analysis: &FileAnalysis, before: usize) -> Option<usize> {
    let scope = namespace_scope(analysis, before);
    if let Some(last) = top_level_uses(analysis)
        .into_iter()
        .filter(|statement| same_scope(analysis, statement.start, scope.as_ref()))
        .filter(|statement| statement.start < before)
        .last()
    {
        return Some(last.end);
    }
    if let Some(scope) = scope {
        return Some(scope.decl_end);
    }
    leading_declare_end(analysis).or_else(|| {
        analysis
            .tokens
            .iter()
            .find(|token| matches!(token.kind, TokenKind::OpenTag | TokenKind::OpenTagWithEcho))
            .map(|token| token.end)
    })
}

struct NamespaceScope {
    start: usize,
    /// Just after the `;` or `{` that ends the declaration.
    decl_end: usize,
}

/// The namespace declaration enclosing `offset`, or `None` in the global
/// namespace. An import only applies inside the declaration that introduces
/// it, so a sibling namespace's `use` is not visible.
fn namespace_scope(analysis: &FileAnalysis, offset: usize) -> Option<NamespaceScope> {
    let tokens = &analysis.tokens;
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Namespace || token.start >= offset {
            continue;
        }
        // `namespace\Foo` is a relative name, not a declaration.
        if next_significant(tokens, index).is_some_and(|next| next.kind == TokenKind::Char(b'\\')) {
            continue;
        }
        let Some((braced, decl_end, after)) = declaration_end(tokens, index) else {
            continue;
        };
        let last_end = tokens.last().map_or(decl_end, |token| token.end);
        let end = if braced {
            matching_brace(tokens, after)
        } else {
            next_namespace(tokens, after)
        }
        .unwrap_or(last_end);
        // Anything at or past the end of the last section belongs to it; that
        // is where `import_anchor(.., usize::MAX)` and EOF cursors land.
        if offset < end || end == last_end {
            return Some(NamespaceScope {
                start: token.start,
                decl_end,
            });
        }
    }
    None
}

/// `(is braced, offset after the terminator, index after it)` for the `;` or
/// `{` that ends the namespace declaration at `namespace_index`.
fn declaration_end(tokens: &[Token], namespace_index: usize) -> Option<(bool, usize, usize)> {
    tokens
        .iter()
        .enumerate()
        .skip(namespace_index + 1)
        .find(|(_, token)| matches!(token.kind, TokenKind::Char(b';') | TokenKind::Char(b'{')))
        .map(|(index, token)| (token.kind == TokenKind::Char(b'{'), token.end, index + 1))
}

/// Offset just after the `}` matching the `{` that ended a braced namespace.
fn matching_brace(tokens: &[Token], after_open: usize) -> Option<usize> {
    let mut depth = 1usize;
    for token in &tokens[after_open..] {
        match token.kind {
            TokenKind::Char(b'{') => depth += 1,
            TokenKind::Char(b'}') => {
                depth -= 1;
                if depth == 0 {
                    return Some(token.end);
                }
            }
            _ => {}
        }
    }
    None
}

/// Start offset of the next top-level namespace declaration at or after `from`.
fn next_namespace(tokens: &[Token], from: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(from) {
        match token.kind {
            TokenKind::Char(b'{') => depth += 1,
            TokenKind::Char(b'}') => depth = depth.saturating_sub(1),
            TokenKind::Namespace
                if depth == 0
                    && !next_significant(tokens, index)
                        .is_some_and(|next| next.kind == TokenKind::Char(b'\\')) =>
            {
                return Some(token.start);
            }
            _ => {}
        }
    }
    None
}

fn same_scope(analysis: &FileAnalysis, at: usize, scope: Option<&NamespaceScope>) -> bool {
    match scope {
        Some(scope) => {
            namespace_scope(analysis, at).is_some_and(|enclosing| enclosing.start == scope.start)
        }
        None => namespace_scope(analysis, at).is_none(),
    }
}

/// End of the file's leading `declare(...)` statement. A `use` inserted ahead
/// of `declare(strict_types=1)` makes the file fatal.
fn leading_declare_end(analysis: &FileAnalysis) -> Option<usize> {
    let tokens = &analysis.tokens;
    let mut index = 0;
    while let Some(token) = tokens.get(index) {
        index += 1;
        if token.is_trivia()
            || matches!(token.kind, TokenKind::OpenTag | TokenKind::OpenTagWithEcho)
        {
            continue;
        }
        if token.kind != TokenKind::Declare {
            return None;
        }
        let mut depth = 0usize;
        for candidate in &tokens[index..] {
            if candidate.is_trivia() {
                continue;
            }
            match candidate.kind {
                TokenKind::Char(b'(') => depth += 1,
                TokenKind::Char(b')') => depth = depth.saturating_sub(1),
                TokenKind::Char(b';') | TokenKind::Char(b'{') if depth == 0 => {
                    return Some(candidate.end);
                }
                _ => {}
            }
        }
        return None;
    }
    None
}

/// `(lowercase alias, FQN)` for every class imported by a top-level `use`
/// statement, group imports included. Function and constant imports are
/// skipped: they do not occupy the class alias.
pub(crate) fn import_aliases(
    analysis: &FileAnalysis,
    text: &str,
    offset: usize,
) -> Vec<(String, String)> {
    let scope = namespace_scope(analysis, offset);
    let mut aliases = Vec::new();
    for statement in top_level_uses(analysis) {
        if !same_scope(analysis, statement.start, scope.as_ref()) {
            continue;
        }
        let Some(raw) = text.get(statement.start..statement.end) else {
            continue;
        };
        if !raw
            .get(..3)
            .is_some_and(|head| head.eq_ignore_ascii_case("use"))
        {
            continue;
        }
        let body = raw[3..].trim().trim_end_matches(';').trim();
        // `use A\B\nas C;` is legal; collapse the whitespace so `as` is found.
        let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
        if starts_with_keyword(&body, "function") || starts_with_keyword(&body, "const") {
            continue;
        }
        match body.find('{') {
            Some(open) => {
                let Some(close) = body.rfind('}') else {
                    continue;
                };
                let prefix = body[..open].trim().trim_end_matches('\\');
                for item in body[open + 1..close].split(',') {
                    let (name, alias) = split_alias(item.trim());
                    if name.is_empty() {
                        continue;
                    }
                    let fqn = if prefix.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{prefix}\\{name}")
                    };
                    let alias = alias.unwrap_or_else(|| split_last(name).1);
                    aliases.push((alias.to_lowercase(), fqn));
                }
            }
            None => {
                let (name, alias) = split_alias(&body);
                if name.is_empty() {
                    continue;
                }
                let alias = alias.unwrap_or_else(|| split_last(name).1);
                aliases.push((alias.to_lowercase(), name.to_owned()));
            }
        }
    }
    aliases
}

fn starts_with_keyword(body: &str, keyword: &str) -> bool {
    body.get(..keyword.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(keyword))
        && body[keyword.len()..]
            .chars()
            .next()
            .is_some_and(char::is_whitespace)
}

/// `A\B as C` -> (`A\B`, `C`); the `as` keyword is case-insensitive.
fn split_alias(item: &str) -> (&str, Option<&str>) {
    match item.to_ascii_lowercase().find(" as ") {
        Some(index) => (item[..index].trim(), Some(item[index + 4..].trim())),
        None => (item.trim(), None),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UseStmt {
    start: usize,
    end: usize,
}

/// Top-level `use` import statements, in source order. Closure `use (...)`
/// and trait `use` inside a class body are excluded.
fn top_level_uses(analysis: &FileAnalysis) -> Vec<UseStmt> {
    let tokens = &analysis.tokens;
    // `true` marks a brace that opens a braced namespace body.
    let mut braces: Vec<bool> = Vec::new();
    let mut pending_namespace = false;
    let mut uses = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        if token.is_trivia() {
            index += 1;
            continue;
        }
        match token.kind {
            TokenKind::Namespace => pending_namespace = true,
            TokenKind::Char(b';') => pending_namespace = false,
            TokenKind::Char(b'{') => {
                braces.push(pending_namespace);
                pending_namespace = false;
            }
            TokenKind::Char(b'}') => {
                braces.pop();
            }
            TokenKind::Use => {
                let top_level = braces.iter().all(|namespace| *namespace);
                if top_level && !closure_use(tokens, index) {
                    if let Some(end) = use_end(tokens, index) {
                        uses.push(UseStmt {
                            start: token.start,
                            end,
                        });
                        index = tokens
                            .iter()
                            .position(|candidate| candidate.start >= end)
                            .unwrap_or(tokens.len());
                        continue;
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
    uses
}

fn next_significant(tokens: &[Token], from: usize) -> Option<&Token> {
    tokens[from + 1..].iter().find(|token| !token.is_trivia())
}

fn closure_use(tokens: &[Token], at: usize) -> bool {
    matches!(
        next_significant(tokens, at).map(|token| token.kind),
        Some(TokenKind::Char(b'('))
    )
}

/// End offset of the `;` terminating a `use` statement, accounting for group
/// imports such as `use A\{B, C};`.
fn use_end(tokens: &[Token], at: usize) -> Option<usize> {
    let mut depth = 0usize;
    for token in &tokens[at + 1..] {
        if token.is_trivia() {
            continue;
        }
        match token.kind {
            TokenKind::Char(b'{') => depth += 1,
            TokenKind::Char(b'}') => depth = depth.saturating_sub(1),
            TokenKind::Char(b';') if depth == 0 => return Some(token.end),
            _ => {}
        }
    }
    None
}

fn organize_edit(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    path: &std::path::Path,
) -> Option<WorkspaceEdit> {
    let runs = organize_runs(analysis, text);
    if runs.is_empty() {
        return None;
    }
    let uri = server.uri_for(path)?;
    let edits = runs
        .into_iter()
        .map(|(start, end, new_text)| TextEdit {
            range: server.range(path, start as u32, end as u32),
            new_text,
        })
        .collect();
    let mut changes = HashMap::new();
    changes.insert(uri, edits);
    Some(WorkspaceEdit {
        changes: Some(changes),
        ..WorkspaceEdit::default()
    })
}

/// `(start, end, replacement)` for every use-run whose order or duplicates
/// actually changed.
fn organize_runs(analysis: &FileAnalysis, text: &str) -> Vec<(usize, usize, String)> {
    let uses = top_level_uses(analysis);
    let mut runs: Vec<Vec<&UseStmt>> = Vec::new();
    for statement in &uses {
        match runs.last_mut() {
            Some(run)
                if only_trivia_between(analysis, run.last().unwrap().end, statement.start) =>
            {
                run.push(statement)
            }
            _ => runs.push(vec![statement]),
        }
    }

    let mut edits = Vec::new();
    for run in runs {
        let items: Vec<&str> = run
            .iter()
            .filter_map(|statement| text.get(statement.start..statement.end))
            .map(str::trim)
            .collect();
        if items.len() < 2 {
            continue;
        }
        let mut sorted = items.clone();
        sorted.sort_by(|a, b| {
            a.to_lowercase()
                .cmp(&b.to_lowercase())
                .then_with(|| a.cmp(b))
        });
        sorted.dedup();
        if sorted == items {
            continue;
        }
        let indent = line_indent(text, run[0].start);
        let replacement = sorted
            .iter()
            .map(|item| format!("{indent}{item}"))
            .collect::<Vec<_>>()
            .join("\n");
        edits.push((run[0].start, run.last().unwrap().end, replacement));
    }
    edits
}

fn only_trivia_between(analysis: &FileAnalysis, start: usize, end: usize) -> bool {
    analysis
        .tokens
        .iter()
        .filter(|token| token.start >= start && token.end <= end)
        .all(|token| token.is_trivia())
}

fn line_indent(text: &str, offset: usize) -> &str {
    let line_start = text[..offset].rfind('\n').map_or(0, |newline| newline + 1);
    let indent = &text[line_start..offset];
    if indent.bytes().all(|byte| byte == b' ' || byte == b'\t') {
        indent
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analyze(source: &str) -> FileAnalysis {
        crate::analysis::analyze(source.as_bytes(), true)
    }

    #[test]
    fn import_anchor_follows_imports() {
        let source = "<?php\nnamespace App;\n\nuse Vendor\\Base;\n\nclass X {}\n";
        let analysis = analyze(source);
        let anchor = import_anchor(&analysis, usize::MAX).unwrap();
        assert_eq!(&source[anchor - 1..anchor], ";");
        assert_eq!(&source[anchor..], "\n\nclass X {}\n");
        // The semicolon belongs to the last use statement, not the class.
        assert!(source[..anchor].ends_with("use Vendor\\Base;"));
    }

    #[test]
    fn import_anchor_uses_namespace_then_open_tag() {
        let with_namespace = "<?php\nnamespace App;\n\nclass X {}\n";
        let analysis = analyze(with_namespace);
        let anchor = import_anchor(&analysis, usize::MAX).unwrap();
        assert!(with_namespace[..anchor].ends_with("namespace App;"));

        let plain = "<?php\necho 1;\n";
        let analysis = analyze(plain);
        let anchor = import_anchor(&analysis, usize::MAX).unwrap();
        assert_eq!(anchor, "<?php\n".len());
    }

    #[test]
    fn import_anchor_prefers_the_use_before_the_cursor() {
        let source = "<?php\nnamespace App;\nuse A\\First;\nuse B\\Second;\nf();\n";
        let analysis = analyze(source);
        let before_second = source.find("use B").unwrap();
        let anchor = import_anchor(&analysis, before_second).unwrap();
        assert!(source[..anchor].ends_with("use A\\First;"));
    }

    #[test]
    fn import_anchor_finds_the_enclosing_braced_namespace() {
        let source = "<?php\nnamespace A { class X {} }\nnamespace B { class Y {} }\n";
        let analysis = analyze(source);
        let before = source.find("class Y").unwrap();
        let anchor = import_anchor(&analysis, before).unwrap();
        assert!(source[..anchor].ends_with("namespace B {"));
    }

    #[test]
    fn import_anchor_ignores_another_namespace() {
        let source = "<?php\nnamespace A;\nuse Vendor\\Lib;\nnamespace B;\nclass X {}\n";
        let analysis = analyze(source);
        let anchor = import_anchor(&analysis, usize::MAX).unwrap();
        assert!(source[..anchor].ends_with("namespace B;"));
    }

    #[test]
    fn import_anchor_follows_a_leading_declare() {
        let source = "<?php\ndeclare(strict_types=1);\necho 1;\n";
        let analysis = analyze(source);
        let anchor = import_anchor(&analysis, usize::MAX).unwrap();
        assert!(source[..anchor].ends_with("declare(strict_types=1);"));
    }

    #[test]
    fn import_aliases_only_see_the_cursor_namespace() {
        let source = "<?php\nnamespace A;\nuse Vendor\\Service;\nnamespace B;\n";
        let analysis = analyze(source);
        assert!(import_aliases(&analysis, source, usize::MAX).is_empty());
        let inside_a = source.find("Service").unwrap();
        assert_eq!(
            import_aliases(&analysis, source, inside_a),
            [("service".to_owned(), "Vendor\\Service".to_owned())]
        );
    }

    #[test]
    fn import_aliases_include_group_and_alias_forms() {
        let source = "<?php\nnamespace App;\nuse Vendor\\Pkg\\Service;\nuse Vendor\\Pkg\\{Client, Deep\\Pool as P};\nuse function Vendor\\Pkg\\helper;\nuse const Vendor\\Pkg\\LIMIT;\n";
        let analysis = analyze(source);
        let aliases = import_aliases(&analysis, source, usize::MAX);
        assert_eq!(
            aliases,
            [
                ("service".to_owned(), "Vendor\\Pkg\\Service".to_owned()),
                ("client".to_owned(), "Vendor\\Pkg\\Client".to_owned()),
                ("p".to_owned(), "Vendor\\Pkg\\Deep\\Pool".to_owned()),
            ]
        );
    }

    #[test]
    fn top_level_uses_skips_closures_and_trait_uses() {
        let source = "<?php\nnamespace App;\nuse A\\B;\nclass X {\n    use T;\n    function f() { $g = function () use ($x) {}; }\n}\nuse C\\D;\n";
        let analysis = analyze(source);
        let uses = top_level_uses(&analysis);
        let texts: Vec<&str> = uses
            .iter()
            .map(|statement| source[statement.start..statement.end].trim())
            .collect();
        assert_eq!(texts, ["use A\\B;", "use C\\D;"]);
    }

    #[test]
    fn organize_sorts_dedupes_and_keeps_indent() {
        let source =
            "<?php\nnamespace App {\n    use Z\\Last;\n    use a\\First;\n    use Z\\Last;\n}\n";
        let analysis = analyze(source);
        let edits = organize_runs(&analysis, source);
        assert_eq!(edits.len(), 1);
        let (start, end, replacement) = &edits[0];
        assert_eq!(
            &source[*start..*end],
            "use Z\\Last;\n    use a\\First;\n    use Z\\Last;"
        );
        assert_eq!(replacement, "    use a\\First;\n    use Z\\Last;");
    }

    #[test]
    fn organize_leaves_already_sorted_runs_alone() {
        let source = "<?php\nuse A\\B;\nuse C\\D;\n";
        let analysis = analyze(source);
        assert!(organize_runs(&analysis, source).is_empty());
    }

    #[test]
    fn candidates_respect_existing_imports() {
        let source = "<?php\nnamespace App;\nuse Other\\Thing;\nnew Thing();\n";
        let analysis = analyze(source);
        assert!(already_imported(&analysis, "Other\\Thing"));
        assert!(!already_imported(&analysis, "Vendor\\Thing"));
    }
}
