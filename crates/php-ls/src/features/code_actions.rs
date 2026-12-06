//! Code actions: symbol import quickfixes and `source.organizeImports`.
//!
//! Both actions are computed eagerly (there is nothing to resolve later), so
//! `codeAction/resolve` just returns the action it was handed.

// lsp-types hashes and compares URI text. The underlying URI's interior
// mutability does not participate in either operation.
#![allow(clippy::mutable_key_type)]

use std::collections::{HashMap, HashSet};

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams, Diagnostic, NumberOrString,
    TextEdit, Uri, WorkspaceEdit, request as r,
};
use php_lexer::{Token, TokenKind};

use crate::analysis::resolve::{name_text, split_last};
use crate::analysis::{DeclKind, FileAnalysis, RefKind};
use crate::features::{null, ok, params, util};
use crate::server::Server;

mod phpdoc_throws;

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
    let Some(path) = server.path_for(&params.text_document.uri) else {
        return Vec::new();
    };
    let Some(text) = server.text(&path) else {
        return Vec::new();
    };
    let analysis = match server.analyses.get(&path) {
        Some(analysis) => analysis.clone(),
        None => crate::analysis::analyze_at(&path, text.as_bytes(), (&server.config).into()),
    };

    let mut actions = Vec::new();
    if wanted(&params.context.only, &CodeActionKind::QUICKFIX) {
        for diagnostic in &params.context.diagnostics {
            if matches!(&diagnostic.code, Some(NumberOrString::String(code)) if code == "php-version-syntax")
            {
                actions.extend(syntax_fix(
                    &analysis,
                    &text,
                    &params.text_document.uri,
                    diagnostic,
                ));
            } else {
                import_fixes(server, &analysis, &path, diagnostic, &mut actions);
            }
        }
    }
    if wanted(&params.context.only, &CodeActionKind::REFACTOR_REWRITE)
        && let Some(document) = server.documents.get(&path)
        && let Some(edit) = phpdoc_edit(
            server,
            &analysis,
            document,
            document.offset(params.range.start),
        )
    {
        actions.push(CodeActionOrCommand::CodeAction(CodeAction {
            title: "Generate PHPDoc".to_owned(),
            kind: Some(CodeActionKind::REFACTOR_REWRITE),
            edit: Some(edit),
            ..CodeAction::default()
        }));
    }
    if wanted(&params.context.only, &CodeActionKind::REFACTOR_REWRITE)
        && let Some(document) = server.documents.get(&path)
        && let Some(edit) = super::implement_methods::edit(
            server,
            &analysis,
            document,
            document.offset(params.range.start),
        )
    {
        actions.push(CodeActionOrCommand::CodeAction(CodeAction {
            title: "Implement abstract methods".to_owned(),
            kind: Some(CodeActionKind::REFACTOR_REWRITE),
            edit: Some(edit),
            ..CodeAction::default()
        }));
    }
    if wanted(
        &params.context.only,
        &CodeActionKind::SOURCE_ORGANIZE_IMPORTS,
    ) && let Some(edit) = organize_edit(server, &analysis, &text, &path)
    {
        actions.push(CodeActionOrCommand::CodeAction(CodeAction {
            title: "Organize imports".to_owned(),
            kind: Some(CodeActionKind::SOURCE_ORGANIZE_IMPORTS),
            edit: Some(edit),
            ..CodeAction::default()
        }));
    }
    actions
}

fn syntax_fix(
    analysis: &FileAnalysis,
    text: &str,
    uri: &Uri,
    diagnostic: &Diagnostic,
) -> Option<CodeActionOrCommand> {
    let lines = crate::document::LineIndex::new(text);
    let start = lines.offset(text, diagnostic.range.start);
    let end = lines.offset(text, diagnostic.range.end);
    let syntax = analysis
        .versioned_syntax
        .iter()
        .find(|syntax| syntax.span.start as usize == start && syntax.span.end as usize == end)?;
    let replacement = syntax.replacement?;
    let range = lsp_types::Range::new(lines.position(text, start), lines.position(text, end));
    Some(CodeActionOrCommand::CodeAction(CodeAction {
        title: format!("Replace with {replacement}"),
        kind: Some(CodeActionKind::QUICKFIX),
        diagnostics: Some(vec![diagnostic.clone()]),
        edit: Some(WorkspaceEdit::new(HashMap::from([(
            uri.clone(),
            vec![TextEdit::new(range, replacement.to_owned())],
        )]))),
        is_preferred: Some(true),
        ..CodeAction::default()
    }))
}

fn phpdoc_edit(
    server: &Server,
    analysis: &FileAnalysis,
    document: &crate::document::Document,
    offset: usize,
) -> Option<WorkspaceEdit> {
    use crate::analysis::types::{self, TypeRef};
    let (index, decl) = analysis
        .decls
        .iter()
        .enumerate()
        .filter(|(_, decl)| {
            decl.kind.is_class_like() || matches!(decl.kind, DeclKind::Function | DeclKind::Method)
        })
        .filter(|(_, decl)| super::util::contains(decl.span, offset))
        .min_by_key(|(_, decl)| decl.span.end - decl.span.start)?;
    let start = decl.span.start as usize;
    if decl.doc.is_some()
        || analysis
            .tokens
            .iter()
            .rev()
            .find(|token| {
                token.end <= start && (!token.is_trivia() || token.kind == TokenKind::DocComment)
            })
            .is_some_and(|token| token.kind == TokenKind::DocComment)
    {
        return None;
    }
    let newline = if document.text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let indent = line_indent(&document.text, start);
    let mut lines = vec!["/**".to_owned(), format!(" * {}", decl.name)];
    for param in &decl.params {
        lines.push(format!(
            " * @param {} {}${}",
            param.type_text.as_deref().unwrap_or("mixed"),
            if param.variadic { "..." } else { "" },
            param.name
        ));
    }
    let returns: Vec<_> = analysis
        .doc_returns
        .iter()
        .filter(|(function, _)| *function == index)
        .map(|(_, ty)| types::resolve_value(&server.index, ty))
        .collect();
    if let Some(ty) = &decl.return_type {
        lines.push(format!(" * @return {ty}"));
    } else if !returns.is_empty() {
        let mut rendered = if returns.contains(&TypeRef::Unknown) {
            vec!["mixed".to_owned()]
        } else {
            returns
                .iter()
                .map(|ty| types::describe(&qualified_doc_type(ty)))
                .collect()
        };
        rendered.sort();
        rendered.dedup();
        lines.push(format!(" * @return {}", rendered.join("|")));
    }
    lines.extend(
        phpdoc_throws::escaping(server, &document.path, index)
            .into_iter()
            .map(|ty| format!(" * @throws {ty}")),
    );
    lines.push(" */".into());
    let separator = format!("{newline}{indent}");
    let new_text = lines.join(&separator) + &separator;
    let position = document.position(start);
    let edit = TextEdit {
        range: lsp_types::Range::new(position, position),
        new_text,
    };
    Some(WorkspaceEdit {
        changes: Some(HashMap::from([(
            server.uri_for(&document.path)?,
            vec![edit],
        )])),
        ..WorkspaceEdit::default()
    })
}

pub(super) fn qualified_doc_type(
    ty: &crate::analysis::types::TypeRef,
) -> crate::analysis::types::TypeRef {
    use crate::analysis::types::TypeRef;
    match ty {
        TypeRef::Class(name) if crate::analysis::is_anonymous_class(name) => {
            TypeRef::Scalar("object")
        }
        TypeRef::ClassString(name) if crate::analysis::is_anonymous_class(name) => {
            TypeRef::Scalar("class-string")
        }
        TypeRef::Class(name) => TypeRef::Class(format!("\\{}", name.trim_start_matches('\\'))),
        TypeRef::Generic(base, args) => TypeRef::Generic(
            Box::new(qualified_doc_type(base)),
            args.iter().map(qualified_doc_type).collect(),
        ),
        TypeRef::Union(parts) => TypeRef::Union(parts.iter().map(qualified_doc_type).collect()),
        TypeRef::Intersection(parts) => {
            TypeRef::Intersection(parts.iter().map(qualified_doc_type).collect())
        }
        _ => ty.clone(),
    }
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
    let Some((kind, label, modifier)) = [
        ("Undefined class ", RefKind::Class, "class", ""),
        (
            "Undefined function ",
            RefKind::Function,
            "function",
            "function ",
        ),
        ("Undefined constant ", RefKind::Const, "constant", "const "),
    ]
    .into_iter()
    .find_map(|(prefix, kind, label, modifier)| {
        diagnostic
            .message
            .starts_with(prefix)
            .then_some((kind, label, modifier))
    }) else {
        return;
    };
    let Some(document) = server.documents.get(path) else {
        return;
    };
    let offset = document.offset(diagnostic.range.start);
    let Some(reference) = analysis
        .name_refs
        .iter()
        .find(|reference| reference.kind == kind && reference.name.span.start as usize == offset)
    else {
        return;
    };
    let unresolved = name_text(&reference.name);
    if reference.name.kind != php_ast::NameKind::Unqualified || unresolved.contains('\\') {
        return;
    }
    let Some(ctx) = analysis.contexts.get(reference.ctx as usize) else {
        return;
    };
    let import_kind = match kind {
        RefKind::Class => php_ast::UseKind::Class,
        RefKind::Function => php_ast::UseKind::Function,
        RefKind::Const => php_ast::UseKind::Const,
    };
    if ctx.has_import(import_kind, unresolved) {
        return;
    }
    let Some(anchor) = import_anchor(analysis, offset) else {
        return;
    };
    let newline = if document.text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let prefix = if document.text[..anchor].ends_with(char::is_whitespace) {
        ""
    } else {
        newline
    };
    let range = server.range(path, anchor as u32, anchor as u32);
    let candidates = import_candidates(server, kind, unresolved);
    let preferred = candidates.len() == 1;
    for candidate in candidates {
        let edit = TextEdit {
            range,
            new_text: format!("{prefix}use {modifier}{candidate};{newline}"),
        };
        let mut changes = HashMap::new();
        changes
            .entry(params_uri(server, path))
            .or_insert_with(Vec::new)
            .push(edit);
        actions.push(CodeActionOrCommand::CodeAction(CodeAction {
            title: format!("Import {label} {candidate}"),
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![diagnostic.clone()]),
            edit: Some(WorkspaceEdit {
                changes: Some(changes),
                ..WorkspaceEdit::default()
            }),
            is_preferred: Some(preferred),
            ..CodeAction::default()
        }));
    }
}

fn params_uri(server: &Server, path: &std::path::Path) -> lsp_types::Uri {
    server
        .uri_for(path)
        .unwrap_or_else(|| "file:///".parse().expect("static URI"))
}

fn import_candidates(server: &Server, kind: RefKind, short: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    let mut push = |fqn: &str| {
        let last = split_last(fqn).1;
        let matches = if kind == RefKind::Const {
            last == short
        } else {
            last.eq_ignore_ascii_case(short)
        };
        if matches {
            let key = if kind == RefKind::Const {
                fqn.to_owned()
            } else {
                fqn.to_lowercase()
            };
            if seen.insert(key) {
                candidates.push(fqn.to_owned());
            }
        }
    };
    for file in server.index.files() {
        for decl in &file.decls {
            let matches = match kind {
                RefKind::Class => decl.kind.is_class_like(),
                RefKind::Function => decl.kind == DeclKind::Function,
                RefKind::Const => decl.kind == DeclKind::Constant,
            };
            if matches {
                push(&decl.fqn);
            }
        }
    }
    match kind {
        RefKind::Class => server
            .index
            .builtins
            .classes()
            .for_each(|item| push(item.fqn)),
        RefKind::Function => server
            .index
            .builtins
            .functions()
            .for_each(|item| push(item.fqn)),
        RefKind::Const => server
            .index
            .builtins
            .constants()
            .for_each(|item| push(item.fqn)),
    }
    candidates.sort();
    candidates
}

/// Byte offset just after the statement that a new `use` should follow for a
/// reference at `before`: the last import visible there, else the enclosing
/// namespace declaration, else a leading `declare`, else the open tag.
pub(crate) fn import_anchor(analysis: &FileAnalysis, before: usize) -> Option<usize> {
    let scope = namespace_scope(analysis, before);
    if let Some(last) = top_level_uses(analysis).into_iter().rfind(|statement| {
        same_scope(analysis, statement.start, scope.as_ref()) && statement.start < before
    }) {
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
        let tokens = &analysis.tokens;
        let start = tokens.partition_point(|token| token.start <= statement.start);
        let end = tokens.partition_point(|token| token.end < statement.end);
        let body = tokens[start..end]
            .iter()
            .filter(|token| !token.is_trivia())
            .map(|token| util::written_name(util::token_text(token, text)))
            .collect::<Vec<_>>()
            .join(" ");
        if starts_with_keyword(&body, "function") || starts_with_keyword(&body, "const") {
            continue;
        }
        match body.find('{') {
            Some(open) => {
                let Some(close) = body.rfind('}') else {
                    continue;
                };
                let prefix = body[..open].trim().trim_matches('\\').trim();
                for item in body[open + 1..close].split(',') {
                    let item = item.trim();
                    let (name, alias) = split_alias(item);
                    if name.is_empty()
                        || starts_with_keyword(item, "function")
                        || starts_with_keyword(item, "const")
                    {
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
                for item in body.split(',') {
                    let (name, alias) = split_alias(item);
                    if name.is_empty() {
                        continue;
                    }
                    let alias = alias.unwrap_or_else(|| split_last(name).1);
                    aliases.push((
                        alias.to_lowercase(),
                        name.trim_start_matches('\\').to_owned(),
                    ));
                }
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
                if top_level
                    && !closure_use(tokens, index)
                    && let Some(end) = use_end(tokens, index)
                {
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
    fn phpdoc_for_anonymous_return_uses_a_writable_type() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::path::PathBuf::from("/virtual/anonymous-docs.php");
        let source = "<?php function make() { return new class {}; }";
        server.open_document(path.clone(), 1, source.into());
        let edit = phpdoc_edit(
            &server,
            &server.analyses[&path],
            &server.documents[&path],
            source.find("function make").unwrap(),
        )
        .unwrap();
        let changes = edit.changes.unwrap();
        assert!(
            changes[&server.uri_for(&path).unwrap()][0]
                .new_text
                .contains("@return object")
        );
    }

    #[test]
    fn generates_phpdoc_before_attributes_and_preserves_existing_docs() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::path::PathBuf::from("/virtual/docs.php");
        let source = r"<?php
namespace App;
class Result {}
class Service {
    #[Example]
    public function run(int $id, ...$flags) {
        $fn = function () { return false; };
        if ($id < 0) { throw new \InvalidArgumentException(); }
        return new Result();
    }
}";
        server.open_document(path.clone(), 1, source.into());
        let doc = &server.documents[&path];
        let offset = source.find("function run").unwrap();
        let edit = phpdoc_edit(&server, &server.analyses[&path], doc, offset).unwrap();
        let changes = edit.changes.unwrap();
        let edit = &changes[&server.uri_for(&path).unwrap()][0];
        assert!(edit.new_text.contains("@param int $id"));
        assert!(edit.new_text.contains("@param mixed ...$flags"));
        assert!(edit.new_text.contains("@return \\App\\Result"));
        assert!(edit.new_text.contains("@throws \\InvalidArgumentException"));
        let anchor = doc.offset(edit.range.start);
        assert!(source[anchor..].starts_with("#[Example]"));
        let mut fixed = source.to_owned();
        fixed.insert_str(anchor, &edit.new_text);
        assert!(analyze(&fixed).parse_error.is_none());
        let offset = fixed.find("function run").unwrap();
        server.open_document(path.clone(), 2, fixed);
        assert!(
            phpdoc_edit(
                &server,
                &server.analyses[&path],
                &server.documents[&path],
                offset
            )
            .is_none()
        );
    }

    #[test]
    fn generates_escaping_throws_from_calls_and_nested_handlers() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let provider = r"<?php
namespace Vendor;
use LogicException as Internal;
class Retry extends \RuntimeException {}
class Lookup extends \RuntimeException {}
class Configuration extends \RuntimeException {}
/** @throws Internal|Retry description */
function request() {}
class Adapter {
    /** @throws Lookup */
    public function fetch() {}
    /** @throws Configuration */
    public function __construct() {}
}";
        let caller = r"<?php
namespace App;
use Vendor\Adapter;
use function Vendor\request as send;
class Local extends \UnexpectedValueException {}
class CustomAdapter extends Adapter {}
function run(CustomAdapter $adapter, Local $error, int $mode) {
    try {
        try { send(); } catch (\LogicException|\TypeError $caught) {}
        throw $error;
    } catch (\UnexpectedValueException $caught) {}
    if ($mode === 1) {
        try { throw new \DomainException(); }
        catch (\DomainException $caught) { throw $caught; }
    }
    if ($mode === 2) {
        try { throw new \Exception(); } finally { $cleanup = true; }
    }
    try { new CustomAdapter(); } finally { $cleanup = false; }
    $fn = function () { throw new \OutOfBoundsException(); };
    try { throw new \Error(); } finally { return $adapter->fetch(); }
}";
        let path = std::path::PathBuf::from("/virtual/exception-caller.php");
        server.open_document("/virtual/provider.php".into(), 1, provider.into());
        server.open_document(path.clone(), 1, caller.into());
        let edit = phpdoc_edit(
            &server,
            &server.analyses[&path],
            &server.documents[&path],
            caller.find("function run").unwrap(),
        )
        .unwrap();
        let changes = edit.changes.unwrap();
        let text = &changes[&server.uri_for(&path).unwrap()][0].new_text;
        let throws: Vec<_> = text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("* @throws "))
            .collect();
        assert_eq!(
            throws,
            [
                "\\DomainException",
                "\\Exception",
                "\\Vendor\\Configuration",
                "\\Vendor\\Lookup",
                "\\Vendor\\Retry",
            ],
            "{text}"
        );
    }

    #[test]
    fn generates_throws_across_closed_vendor_files_with_recursive_calls() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        for (path, source) in [
            (
                "/virtual/leaf.php",
                r"<?php
function fallback() { throw new \RangeException(); }
",
            ),
            (
                "/virtual/vendor/chain.php",
                r"<?php
namespace Chain;
function first(bool $repeat) {
    if ($repeat) { second(false); }
    throw new \DomainException();
}
function second(bool $repeat) {
    if ($repeat) {
        try { first(false); } catch (\LogicException $caught) {}
    }
    fallback();
}
function hidden() {
    try { first(true); } finally { return; }
}
class Task {
    public function step() { second(true); }
}
class BaseWorker {
    protected function delegate(Task $task) { $task->step(); }
}
class Worker extends BaseWorker {
    public function next() { parent::delegate(new Task()); }
}
",
            ),
        ] {
            let path = std::path::PathBuf::from(path);
            let analysis = crate::analysis::analyze_at(
                &path,
                source.as_bytes(),
                crate::analysis::AnalysisOptions::default_version(true),
            );
            let vendor = path.starts_with("/virtual/vendor");
            server
                .index
                .index_file(path, vendor, source.len() as u64, None, analysis);
        }
        let caller = r"<?php
use Chain\Worker;
use function Chain\first;
use function Chain\hidden;
function run(Worker $worker, bool $repeat) {
    hidden();
    if ($repeat) {
        try { first($repeat); } catch (\RuntimeException $caught) {}
    }
    $worker->next();
}";
        let path = std::path::PathBuf::from("/virtual/recursive-caller.php");
        server.open_document(path.clone(), 1, caller.into());
        assert_eq!(
            server
                .index
                .callers(DeclKind::Function, "Chain\\second")
                .count(),
            0
        );
        assert_eq!(
            phpdoc_throws::escaping(
                &server,
                &path,
                server.analyses[&path]
                    .decls
                    .iter()
                    .position(|decl| decl.name == "run")
                    .unwrap()
            ),
            ["\\DomainException", "\\RangeException"],
        );
    }

    #[test]
    fn generates_throws_for_closed_conditional_and_invokable_targets() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::path::PathBuf::from("/virtual/vendor/dispatch.php");
        let source = r"<?php
namespace Edge;
function first() { throw new \InvalidArgumentException(); }
function second() { throw new \DomainException(); }
function third() { throw new \RangeException(); }
function unused() { throw new \Error(); }
class Handler {
    public function __invoke() { throw new \OverflowException(); }
}
function dispatch(bool $flag, int $mode, Handler $handler) {
    $choice = $flag ? first(...) : second(...);
    try { $choice(); } catch (\InvalidArgumentException $caught) {}
    $matched = match ($mode) { 1 => third(...), default => $handler };
    $matched();
    $literal = match (2) { 1 => unused(...), 2 => third(...), default => unused(...) };
    $literal();
    if ($flag) { $joined = second(...); } else { $joined = third(...); }
    $joined();
}";
        let analysis = crate::analysis::analyze_at(
            &path,
            source.as_bytes(),
            crate::analysis::AnalysisOptions::default_version(true),
        );
        server
            .index
            .index_file(path, true, source.len() as u64, None, analysis);
        let caller = r"<?php
function run(bool $flag, int $mode, \Edge\Handler $handler) {
    \Edge\dispatch($flag, $mode, $handler);
}";
        let path = std::path::PathBuf::from("/virtual/dispatcher-caller.php");
        server.open_document(path.clone(), 1, caller.into());
        assert_eq!(
            phpdoc_throws::escaping(&server, &path, 0),
            [
                "\\DomainException",
                "\\OverflowException",
                "\\RangeException"
            ]
        );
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
    fn import_quickfix_uses_reference_kind_and_namespace() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.open_document(
            "/library.php".into(),
            1,
            r"<?php namespace Lib; function helper() {} const LIMIT = 1;".into(),
        );
        let path = std::path::Path::new("/caller.php");
        let source = "<?php\nnamespace First { helper(); echo LIMIT; }\nnamespace Second {}";
        server.open_document(path.into(), 1, source.into());
        let analysis = &server.analyses[path];
        for (word, message, expected) in [
            (
                "helper",
                "Undefined function helper",
                "use function Lib\\helper;",
            ),
            ("LIMIT", "Undefined constant LIMIT", "use const Lib\\LIMIT;"),
        ] {
            let start = source.find(word).unwrap() as u32;
            let diagnostic = Diagnostic {
                message: message.into(),
                range: server.range(path, start, start + word.len() as u32),
                ..Default::default()
            };
            let mut actions = Vec::new();
            import_fixes(&server, analysis, path, &diagnostic, &mut actions);
            let [CodeActionOrCommand::CodeAction(action)] = actions.as_slice() else {
                panic!("{actions:?}")
            };
            let edit = &action.edit.as_ref().unwrap().changes.as_ref().unwrap()
                [&params_uri(&server, path)][0];
            let anchor = server.documents[path].offset(edit.range.start);
            assert!(source[..anchor].ends_with("namespace First {"));
            assert_eq!(edit.new_text.trim(), expected);
            let mut fixed = source.to_owned();
            fixed.insert_str(anchor, &edit.new_text);
            assert!(analyze(&fixed).parse_error.is_none(), "{fixed}");
        }
    }
}
