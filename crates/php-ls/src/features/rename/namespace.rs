//! Move the declarations of one namespace block while preserving their bindings.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lsp_types::{Position, PrepareRenameResponse, Range, TextEdit, Uri, WorkspaceEdit};
use php_ast::{Stmt, StmtKind, UseItem, UseKind};
use php_lexer::{Token, TokenKind};

use super::{file_move, psr4_mappings, rename_text, valid_identifier, workspace_edit};
use crate::analysis::index::FileIndex;
use crate::analysis::resolve::{self, NsContext};
use crate::analysis::{CallForm, DeclKind, NameRef, RefKind, is_anonymous_class};
use crate::document::LineIndex;
use crate::server::Server;
use php_ast::Span;

#[derive(Clone, Copy)]
pub(super) struct Selection {
    context: usize,
    span: Span,
}

pub(super) fn at_offset(server: &Server, path: &Path, offset: usize) -> Option<Selection> {
    let file = server.index.file(path)?;
    if file.vendor {
        return None;
    }
    file.contexts
        .iter()
        .enumerate()
        .find_map(|(context, namespace)| {
            let span = namespace.declaration?;
            // The cursor can sit immediately after the last component of the name.
            (offset >= span.start as usize && offset <= span.end as usize)
                .then_some(Selection { context, span })
        })
}

pub(super) fn at_position(server: &Server, path: &Path, position: Position) -> Option<Selection> {
    let file = server.index.file(path)?;
    if file.vendor || !file.contexts.iter().any(|ns| ns.declaration.is_some()) {
        return None;
    }
    let (text, lines) = rename_text(server, path)?;
    if position.line as usize >= lines.line_count() {
        return None;
    }
    at_offset(server, path, lines.offset(&text, position))
}

pub(super) fn prepare(
    server: &Server,
    path: &Path,
    selection: Selection,
) -> Option<PrepareRenameResponse> {
    let file = server.index.file(path)?;
    (valid_source(server, file) && server.parameter_rename_index_ready()).then(|| {
        PrepareRenameResponse::RangeWithPlaceholder {
            range: server.range(path, selection.span.start, selection.span.end),
            placeholder: file.contexts[selection.context].namespace.clone(),
        }
    })
}

pub(super) fn rename(
    server: &Server,
    path: &Path,
    selection: Selection,
    new_namespace: &str,
) -> Result<WorkspaceEdit, String> {
    let options = crate::analysis::AnalysisOptions::from(&server.config);
    if !new_namespace.split('\\').all(valid_identifier)
        || check_source(&format!("<?php namespace {new_namespace};"), options).is_err()
    {
        return Err(format!(
            "'{new_namespace}' is not a valid named PHP namespace"
        ));
    }
    let origin = server
        .index
        .file(path)
        .ok_or("namespace file is unavailable")?;
    if !valid_source(server, origin) {
        return Err("fix syntax errors in the namespace file before renaming it".into());
    }
    if !server.parameter_rename_index_ready() {
        return Err("wait for the workspace index to finish before renaming a namespace".into());
    }
    let old_namespace = &origin.contexts[selection.context].namespace;
    if old_namespace == new_namespace {
        return Ok(WorkspaceEdit::default());
    }
    let symbols = Symbols::for_namespace(server, origin, selection.context, new_namespace)?;
    let moves = namespace_file_move(server, origin, &symbols)?;
    let mut changes = HashMap::new();
    for file in server.index.files() {
        server.check_cancelled();
        if server.is_cancelled() {
            break;
        }
        let selected = (file.path == path).then_some(&selection);
        let mut edits = name_edits(server, file, selected, new_namespace, &symbols);
        if let Some(selected) = selected {
            edits.names.push((selected.span, new_namespace.to_owned()));
        }
        if edits.names.is_empty() && edits.strings.is_empty() && !edits.imports {
            continue;
        }
        if file.vendor || !valid_source(server, file) {
            return Err(format!("cannot safely update {}", file.path.display()));
        }
        let (text, lines) = rename_text(server, &file.path)
            .ok_or("a file changed since it was indexed; retry after indexing")?;
        if edits.imports || !edits.strings.is_empty() {
            let target = options.grammar_target();
            let (tokens, errors) =
                php_parser::tokenize_for_editor(text.as_bytes(), options.short_tags, target);
            if edits.imports {
                let parsed = php_parser::parse_tokens_for_editor(
                    text.as_bytes(),
                    &tokens,
                    errors,
                    false,
                    target,
                )
                .map_err(|err| err.message)?;
                import_edits(&parsed.program, &text, &tokens, &symbols, &mut edits.names)?;
            }
            class_string_edits(&text, &tokens, edits.strings, &mut edits.names)?;
        }
        let uri = server
            .uri_for(&file.path)
            .ok_or("invalid namespace edit URI")?;
        let edits = text_edits(&text, &lines, edits.names, options)?;
        if !edits.is_empty() {
            changes.insert(uri, edits);
        }
    }
    Ok(workspace_edit(server, changes, moves))
}

fn valid_source(server: &Server, file: &FileIndex) -> bool {
    if let Some(analysis) = server.analyses.get(&file.path) {
        analysis.parse_error.is_none()
    } else {
        file.syntax_diagnostics.is_empty() && file.matches_disk()
    }
}

#[derive(Default)]
struct Symbols {
    moved: HashMap<RefKind, HashMap<String, String>>,
    destinations: HashSet<(RefKind, String)>,
    names: HashSet<String>,
}

impl Symbols {
    fn for_namespace(
        server: &Server,
        file: &FileIndex,
        context: usize,
        new_namespace: &str,
    ) -> Result<Self, String> {
        let mut result = Self::default();
        for (index, decl) in file.decls.iter().enumerate() {
            let Some(kind) = declaration_kind(decl.kind) else {
                continue;
            };
            if decl.ctx as usize != context || is_anonymous_class(&decl.fqn) {
                continue;
            }
            let old = &decl.fqn;
            let locations = match kind {
                RefKind::Class => server.index.class_decls(old),
                RefKind::Function => server.index.function_decls(old),
                RefKind::Const => server.index.constant_decls(old),
            };
            if !matches!(locations.as_slice(), [location] if location.path == file.path && location.index == index)
            {
                return Err(format!("'{old}' has an ambiguous declaration"));
            }
            let destination = format!("{new_namespace}\\{}", decl.name);
            let old_key = name_key(kind, old);
            let new_key = name_key(kind, &destination);
            if (old_key != new_key && known(server, kind, &destination))
                || !result.destinations.insert((kind, new_key))
            {
                return Err(format!("'{destination}' is already declared"));
            }
            result
                .moved
                .entry(kind)
                .or_default()
                .insert(old_key, destination);
            result.names.insert(decl.name.to_lowercase());
        }
        Ok(result)
    }

    fn destination(&self, kind: RefKind, name: &str) -> Option<&str> {
        self.moved
            .get(&kind)?
            .get(&name_key(kind, name))
            .map(String::as_str)
    }

    fn known_after(&self, server: &Server, kind: RefKind, name: &str) -> bool {
        self.destinations.contains(&(kind, name_key(kind, name)))
            || (self.destination(kind, name).is_none() && known(server, kind, name))
    }
}

fn declaration_kind(kind: DeclKind) -> Option<RefKind> {
    match kind {
        kind if kind.is_class_like() => Some(RefKind::Class),
        DeclKind::Function => Some(RefKind::Function),
        DeclKind::Constant => Some(RefKind::Const),
        _ => None,
    }
}

fn name_key(kind: RefKind, name: &str) -> String {
    if kind == RefKind::Const {
        resolve::constant_key(name)
    } else {
        name.to_lowercase()
    }
}

fn known(server: &Server, kind: RefKind, name: &str) -> bool {
    server.index.has_named_declaration(kind, name)
        || match kind {
            RefKind::Class => server.index.builtins.class(name).is_some(),
            RefKind::Function => server.index.builtins.function(name).is_some(),
            RefKind::Const => server.index.builtins.constant(name).is_some(),
        }
}

fn namespace_file_move(
    server: &Server,
    file: &FileIndex,
    symbols: &Symbols,
) -> Result<Vec<(Uri, Uri)>, String> {
    let classes: Vec<_> = file
        .decls
        .iter()
        .filter(|decl| decl.kind.is_class_like() && !is_anonymous_class(&decl.fqn))
        .collect();
    let Some(actual) = file.path.canonicalize().ok() else {
        return Ok(Vec::new());
    };
    if !actual.is_file() {
        return Ok(Vec::new());
    }
    let mappings = psr4_mappings(server, &file.path);
    for class in &classes {
        let Some(new) = symbols.destination(RefKind::Class, &class.fqn) else {
            continue;
        };
        let Some(source) = mappings.iter().find(|mapping| {
            mapping
                .path(&class.fqn)
                .and_then(|path| path.canonicalize().ok())
                .as_ref()
                == Some(&actual)
        }) else {
            continue;
        };
        if classes.len() != 1 {
            return Err(
                "PSR-4 namespace move requires one named class-like declaration in the file".into(),
            );
        }
        let target = mappings
            .iter()
            .rev()
            .filter(|mapping| new.starts_with(&mapping.prefix))
            .max_by_key(|mapping| (mapping.prefix.len(), std::ptr::eq(*mapping, source)))
            .and_then(|mapping| mapping.path(new))
            .ok_or("no Composer PSR-4 mapping covers the destination namespace")?;
        if target == file.path {
            return Ok(Vec::new());
        }
        if !server.rename_file_support {
            return Err(
                "the client must support file renames for this PSR-4 namespace move".into(),
            );
        }
        if !editable_destination(server, &target) {
            return Err("PSR-4 move destination is outside the editable workspace".into());
        }
        return file_move(server, &file.path, &target);
    }
    Ok(Vec::new())
}

fn editable_destination(server: &Server, target: &Path) -> bool {
    let mut ancestors = target.ancestors().skip(1);
    let Some(parent) = ancestors
        .find(|ancestor| {
            !matches!(
                std::fs::symlink_metadata(ancestor),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            )
        })
        .and_then(|ancestor| ancestor.canonicalize().ok())
    else {
        return false;
    };
    parent.is_dir()
        && !crate::analysis::index::is_vendor(target)
        && !crate::analysis::index::is_vendor(&parent)
        && server.roots.iter().any(|root| {
            target.starts_with(root)
                && root
                    .canonicalize()
                    .is_ok_and(|root| parent.starts_with(root))
        })
}

fn binding(
    context: &NsContext,
    reference: &NameRef,
    mut known: impl FnMut(RefKind, &str) -> bool,
) -> String {
    let names = match reference.kind {
        RefKind::Class => return context.class_name(&reference.name),
        RefKind::Function => context.function_candidates(&reference.name),
        RefKind::Const => context.const_candidates(&reference.name),
    };
    names
        .iter()
        .find(|name| known(reference.kind, name))
        .unwrap_or(&names[0])
        .clone()
}

#[derive(Default)]
struct NameEdits {
    names: Vec<(Span, String)>,
    strings: Vec<(Span, String)>,
    imports: bool,
}

fn name_edits(
    server: &Server,
    file: &FileIndex,
    selected: Option<&Selection>,
    new_namespace: &str,
    symbols: &Symbols,
) -> NameEdits {
    let mut projected = HashMap::new();
    let mut edits = NameEdits::default();
    for reference in file.name_refs.iter() {
        let kind = reference.kind;
        if reference.is_import {
            edits.imports |= symbols
                .destination(kind, resolve::name_text(&reference.name))
                .is_some();
            continue;
        }
        if reference.name.kind == php_ast::NameKind::Unqualified
            && match kind {
                RefKind::Class => ["self", "static", "parent"]
                    .iter()
                    .any(|name| reference.name.text.eq_ignore_ascii_case(name.as_bytes())),
                RefKind::Const => ["true", "false", "null"]
                    .iter()
                    .any(|name| reference.name.text.eq_ignore_ascii_case(name.as_bytes())),
                RefKind::Function => false,
            }
        {
            continue;
        }
        let Some(context) = file.contexts.get(reference.ctx as usize) else {
            continue;
        };
        let after = projected.entry(reference.ctx).or_insert_with(|| {
            let mut after = context.clone();
            let imports_changed = after
                .remap_imports(|kind, name| symbols.destination(kind, name).map(str::to_owned));
            let namespace_changed =
                selected.is_some_and(|selected| selected.context == reference.ctx as usize);
            if namespace_changed {
                after.namespace = new_namespace.to_owned();
            }
            (imports_changed || namespace_changed).then_some(after)
        });
        if after.is_none()
            && !symbols.names.contains(
                &resolve::split_last(resolve::name_text(&reference.name))
                    .1
                    .to_lowercase(),
            )
        {
            continue;
        }
        let old = binding(context, reference, |kind, name| known(server, kind, name));
        let expected = symbols.destination(kind, &old).unwrap_or(&old);
        let actual = binding(
            after.as_ref().unwrap_or(context),
            reference,
            |kind, name| symbols.known_after(server, kind, name),
        );
        if expected != actual {
            if reference.call_form == CallForm::ClassString {
                edits
                    .strings
                    .push((reference.name.span, expected.to_owned()));
            } else {
                edits
                    .names
                    .push((reference.name.span, format!("\\{expected}")));
            }
        }
    }
    edits
}

fn class_string_edits(
    text: &str,
    tokens: &[Token],
    strings: Vec<(Span, String)>,
    edits: &mut Vec<(Span, String)>,
) -> Result<(), String> {
    for (span, target) in strings {
        let token = tokens
            .get(tokens.partition_point(|token| token.end <= span.start as usize))
            .filter(|token| {
                token.kind == TokenKind::ConstantEncapsedString
                    && token.start < span.start as usize
                    && token.end == span.end as usize + 1
            })
            .ok_or("class name string changed since indexing")?;
        let quote = char::from(text.as_bytes()[token.start]);
        let target = if quote == '"' {
            target.replace('\\', "\\\\")
        } else {
            target
        };
        edits.push((
            Span {
                start: token.start as u32,
                end: token.end as u32,
            },
            format!("{quote}{target}{quote}"),
        ));
    }
    Ok(())
}

fn import_edits(
    program: &[Stmt],
    text: &str,
    tokens: &[Token],
    symbols: &Symbols,
    edits: &mut Vec<(Span, String)>,
) -> Result<(), String> {
    for statement in program {
        match &statement.kind {
            StmtKind::Namespace {
                body: Some(body), ..
            } => {
                import_edits(body, text, tokens, symbols, edits)?;
            }
            StmtKind::Use(items) => {
                edit_use(statement.span, items, text, tokens, symbols, edits)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn import_kind(kind: UseKind) -> RefKind {
    match kind {
        UseKind::Class => RefKind::Class,
        UseKind::Function => RefKind::Function,
        UseKind::Const => RefKind::Const,
    }
}

fn edit_use(
    span: Span,
    items: &[UseItem],
    text: &str,
    tokens: &[Token],
    symbols: &Symbols,
    edits: &mut Vec<(Span, String)>,
) -> Result<(), String> {
    let targets: Vec<_> = items
        .iter()
        .map(|item| {
            let old = resolve::name_text(&item.name);
            (
                old,
                symbols
                    .destination(import_kind(item.kind), old)
                    .unwrap_or(old),
            )
        })
        .collect();
    if targets.iter().all(|(old, new)| old == new) {
        return Ok(());
    }
    let start = tokens.partition_point(|token| token.start < span.start as usize);
    let end = tokens.partition_point(|token| token.start < span.end as usize);
    let tokens = &tokens[start..end];
    let Some(open) = tokens
        .iter()
        .position(|token| token.kind == TokenKind::Char(b'{'))
    else {
        for (item, (old, new)) in items.iter().zip(targets) {
            if old != new {
                let prefix = if source(text, item.name_span)?.starts_with('\\') {
                    "\\"
                } else {
                    ""
                };
                edits.push((item.name_span, format!("{prefix}{new}")));
            }
        }
        return Ok(());
    };

    // Rewrite a shared prefix when all items keep their original group suffix.
    let relative: Vec<_> = items
        .iter()
        .map(|item| source(text, item.name_span).map(crate::features::util::written_name))
        .collect::<Result<_, _>>()?;
    let prefix = |target: &str, suffix: &str| {
        target
            .strip_suffix(suffix)
            .and_then(|prefix| prefix.strip_suffix('\\'))
            .map(str::to_owned)
    };
    if let Some(new_prefix) = prefix(targets[0].1, &relative[0])
        && targets
            .iter()
            .zip(&relative)
            .all(|((_, target), suffix)| prefix(target, suffix).as_deref() == Some(&new_prefix))
    {
        let prefix_token = tokens[..open]
            .iter()
            .copied()
            .find(|token| {
                matches!(
                    token.kind,
                    TokenKind::String | TokenKind::NameQualified | TokenKind::NameFullyQualified
                )
            })
            .ok_or("cannot locate grouped import prefix")?;
        let leading = if text.as_bytes()[prefix_token.start] == b'\\' {
            "\\"
        } else {
            ""
        };
        let trailing = if text.as_bytes()[prefix_token.end - 1] == b'\\' {
            "\\"
        } else {
            ""
        };
        edits.push((
            Span {
                start: prefix_token.start as u32,
                end: prefix_token.end as u32,
            },
            format!("{leading}{new_prefix}{trailing}"),
        ));
        return Ok(());
    }

    // A mixed group may import declarations from files that stay put.
    // Emit separate imports, keeping each item's alias and every comment.
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let indent = text[..span.start as usize]
        .rsplit('\n')
        .next()
        .unwrap_or_default();
    let indent = if indent.bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
        indent
    } else {
        ""
    };
    let mut lines = Vec::new();
    // Scan the original statement so comments inside a composite token are
    // available when the group is broken into individual imports.
    let group = source(text, span)?.as_bytes();
    let mut comments = php_lexer::qualified_name_parts(group)
        .filter(|token| matches!(token.kind, TokenKind::Comment | TokenKind::DocComment))
        .map(|token| Token {
            start: span.start as usize + token.start,
            end: span.start as usize + token.end,
            ..token
        })
        .peekable();
    for (item, (_, target)) in items.iter().zip(targets) {
        while let Some(comment) =
            comments.next_if(|comment| comment.end <= item.name_span.end as usize)
        {
            lines.push(
                text[comment.start..comment.end]
                    .trim_end_matches(['\r', '\n'])
                    .to_owned(),
            );
        }
        let kind = match item.kind {
            UseKind::Class => "",
            UseKind::Function => "function ",
            UseKind::Const => "const ",
        };
        let alias = &text[item.name_span.end as usize..item.span.end as usize];
        let leading = if item.name.kind == php_ast::NameKind::FullyQualified {
            "\\"
        } else {
            ""
        };
        lines.push(format!("use {kind}{leading}{target}{alias};"));
        while comments
            .next_if(|comment| comment.end <= item.span.end as usize)
            .is_some()
        {}
    }
    lines.extend(comments.map(|comment| {
        text[comment.start..comment.end]
            .trim_end_matches(['\r', '\n'])
            .to_owned()
    }));
    edits.push((span, lines.join(&format!("{newline}{indent}"))));
    Ok(())
}

fn source(text: &str, span: Span) -> Result<&str, String> {
    text.get(span.start as usize..span.end as usize)
        .ok_or_else(|| "namespace occurrence changed since indexing".to_owned())
}

fn text_edits(
    text: &str,
    lines: &LineIndex,
    mut changes: Vec<(Span, String)>,
    options: crate::analysis::AnalysisOptions,
) -> Result<Vec<TextEdit>, String> {
    for (span, replacement) in &mut changes {
        if let Some(written) = preserve_name_trivia(source(text, *span)?, replacement) {
            *replacement = written;
        }
    }
    changes.sort_unstable_by_key(|(span, _)| (span.start, span.end));
    changes.dedup();
    let mut end = 0;
    let mut edits = Vec::with_capacity(changes.len());
    for (span, new_text) in &changes {
        if span.start < end {
            return Err("namespace rename found overlapping occurrences".into());
        }
        end = span.end;
        if source(text, *span)? != new_text {
            edits.push(TextEdit {
                range: Range::new(
                    lines.position(text, span.start as usize),
                    lines.position(text, span.end as usize),
                ),
                new_text: new_text.clone(),
            });
        }
    }
    if !edits.is_empty() {
        let mut proposed = text.to_owned();
        for (span, replacement) in changes.iter().rev() {
            proposed.replace_range(span.start as usize..span.end as usize, replacement);
        }
        check_source(&proposed, options)
            .map_err(|error| format!("namespace edits would invalidate PHP: {error}"))?;
    }
    Ok(edits)
}

fn check_source(text: &str, options: crate::analysis::AnalysisOptions) -> Result<(), String> {
    let target = options.grammar_target();
    let bytes = text.as_bytes();
    let (tokens, errors) = php_parser::tokenize_for_editor(bytes, options.short_tags, target);
    php_parser::parse_tokens_for_editor(bytes, &tokens, errors, false, target)
        .map(|_| ())
        .map_err(|error| error.message)
}

fn preserve_name_trivia(written: &str, replacement: &str) -> Option<String> {
    let bytes = written.as_bytes();
    if !php_lexer::qualified_name_has_trivia(bytes) {
        return None;
    }
    let parts: Vec<_> = php_lexer::qualified_name_parts(bytes)
        .filter(|token| !token.is_trivia())
        .collect();
    // Whole statements and string literals also pass through text_edits.
    // Only rewrite the written pieces of a qualified name.
    let mut expect_separator = parts.first()?.kind == TokenKind::NsSeparator;
    for part in &parts {
        let valid = if expect_separator {
            part.kind == TokenKind::NsSeparator
        } else {
            valid_identifier(&written[part.start..part.end])
        };
        if !valid {
            return None;
        }
        expect_separator = !expect_separator;
    }
    if !expect_separator {
        return None;
    }

    let new: Vec<_> = php_lexer::qualified_name_parts(replacement.as_bytes()).collect();
    // Align from the final component so it and its nearby comments stay
    // together when a namespace gains or loses components.
    let old_extra = parts.len().saturating_sub(new.len());
    let new_extra = new.len().saturating_sub(parts.len());
    let mut result = String::new();
    let mut cursor = 0;
    for (i, part) in parts.iter().enumerate() {
        result.push_str(&written[cursor..part.start]);
        if let Some(j) = i.checked_sub(old_extra).map(|index| index + new_extra) {
            let start = if i == 0 { 0 } else { new[j].start };
            result.push_str(&replacement[start..new[j].end]);
        }
        cursor = part.end;
    }
    result.push_str(&written[cursor..]);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::{DocumentChangeOperation, DocumentChanges, ResourceOp};
    use std::path::PathBuf;

    fn open(server: &mut Server, path: &Path, source: &str) {
        server.open_document(path.to_path_buf(), 9, source.to_owned());
    }

    fn apply(source: &str, edits: &[TextEdit]) -> String {
        let lines = LineIndex::new(source);
        let mut result = source.to_owned();
        for edit in edits.iter().rev() {
            let start = lines.offset(source, edit.range.start);
            let end = lines.offset(source, edit.range.end);
            result.replace_range(start..end, &edit.new_text);
        }
        result
    }

    #[test]
    fn moves_a_legacy_namespace_and_retains_internal_comments_in_split_imports() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let provider = root.join("Widget.php");
        let caller = root.join("Caller.php");
        let neighbor = root.join("Neighbor.php");
        let source = r"<?php namespace Vendor /* declaration */ \ Old; class Widget {}";
        let consumer = r"<?php
namespace Consumer;
use Vendor /* prefix */ \ Old \ { Widget as Model, Sub /* item */ \ Neighbor };
new Model();
new \ Vendor /* reference */ \ Old \ Widget;
new Neighbor();
";
        std::fs::write(&caller, consumer).unwrap();
        std::fs::write(
            &neighbor,
            r"<?php namespace Vendor \ Old \ Sub; class Neighbor {}",
        )
        .unwrap();
        let (connection, _) = lsp_server::Connection::memory();
        let config = crate::config::Config::from_value(&serde_json::json!({"phpVersion": "7.4"}));
        let mut server = Server::new(connection, config);
        server.roots.push(root.to_owned());
        server.index_from_disk(&caller);
        server.index_from_disk(&neighbor);
        open(&mut server, &provider, source);
        let selection = at_offset(&server, &provider, source.find("Vendor").unwrap()).unwrap();

        let changes = rename(&server, &provider, selection, "Modern")
            .unwrap()
            .changes
            .unwrap();
        let new_provider = apply(source, &changes[&server.uri_for(&provider).unwrap()]);
        let new_consumer = apply(consumer, &changes[&server.uri_for(&caller).unwrap()]);
        assert!(new_provider.contains("/* declaration */"), "{new_provider}");
        assert!(new_provider.contains("Modern;"), "{new_provider}");
        for marker in ["/* prefix */", "/* item */", "/* reference */"] {
            assert_eq!(new_consumer.matches(marker).count(), 1, "{new_consumer}");
        }
        assert!(
            new_consumer.contains(r"use Modern\Widget as Model;"),
            "{new_consumer}"
        );
        assert!(
            new_consumer.contains(r"use Vendor\Old\Sub\Neighbor;"),
            "{new_consumer}"
        );
        let options = crate::analysis::AnalysisOptions::from(&server.config);
        check_source(&new_provider, options).unwrap();
        check_source(&new_consumer, options).unwrap();
    }

    #[test]
    fn moves_psr4_class_and_fixes_grouped_imports_and_qualified_calls() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let dir = root.join("src/Old");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Widget.php");
        let friend = dir.join("Neighbor.php");
        let caller = root.join("consumer.php");
        let source = r#"<?php /* 😀 */ namespace App\Old;
class Widget {
    public function cloneMe(): self { return new self; }
}
function run(Widget $widget): bool { return $widget instanceof namespace\Widget; }
const MODE = true;
function local(): Neighbor { return new Neighbor; }
"#;
        let consumer = r#"<?php namespace Client;
use App\Old\{Widget as Model, /* stays */ Neighbor, function run as execute, const MODE};
use App\Old as O;
\class_alias('App\Old\Widget', 'Legacy\Widget');
$widget = new \App\Old\Widget;
$model = new Model;
execute($widget);
echo O\MODE, MODE, O\run($model);
new O\Neighbor;
"#;
        std::fs::write(&path, "<?php namespace App\\Old; class Widget {}").unwrap();
        std::fs::write(&friend, "<?php namespace App\\Old; class Neighbor {}").unwrap();
        std::fs::write(&caller, consumer).unwrap();
        std::fs::write(
            root.join("composer.json"),
            r#"{"autoload":{"psr-4":{"App\\":"src/","App\\Feature\\":"modules/feature/"}}}"#,
        )
        .unwrap();
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.roots.push(root.to_path_buf());
        server.index_from_disk(&friend);
        server.index_from_disk(&caller);
        open(&mut server, &path, source);
        let offset = source.find("App\\Old").unwrap();
        let selection = || at_offset(&server, &path, offset).unwrap();
        let prepared = prepare(&server, &path, selection()).unwrap();
        assert_eq!(
            prepared,
            PrepareRenameResponse::RangeWithPlaceholder {
                range: server.range(&path, offset as u32, (offset + 7) as u32),
                placeholder: "App\\Old".to_owned(),
            }
        );
        assert!(
            rename(&server, &path, selection(), "App\\Feature")
                .unwrap_err()
                .contains("client")
        );
        server.rename_file_support = true;
        let selection = || at_offset(&server, &path, offset).unwrap();
        let workspace = rename(&server, &path, selection(), "App\\Feature").unwrap();
        let Some(DocumentChanges::Operations(ops)) = workspace.document_changes else {
            panic!("expected versioned edits and a file move");
        };
        let [
            DocumentChangeOperation::Edit(consumer_edit),
            DocumentChangeOperation::Edit(provider_edit),
            DocumentChangeOperation::Op(ResourceOp::Rename(move_file)),
        ] = ops.as_slice()
        else {
            panic!("{ops:?}");
        };
        assert_eq!(provider_edit.text_document.version, Some(9));
        assert_eq!(consumer_edit.text_document.version, None);
        let changes = |edits: &[lsp_types::OneOf<TextEdit, lsp_types::AnnotatedTextEdit>]| {
            edits
                .iter()
                .map(|edit| match edit {
                    lsp_types::OneOf::Left(edit) => edit.clone(),
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            apply(source, &changes(&provider_edit.edits)),
            source
                .replace("namespace App\\Old", "namespace App\\Feature")
                .replace("(): Neighbor", "(): \\App\\Old\\Neighbor")
                .replace("new Neighbor", "new \\App\\Old\\Neighbor")
        );
        assert_eq!(
            apply(consumer, &changes(&consumer_edit.edits)),
            r#"<?php namespace Client;
use App\Feature\Widget as Model;
/* stays */
use App\Old\Neighbor;
use function App\Feature\run as execute;
use const App\Feature\MODE;
use App\Old as O;
\class_alias('App\Feature\Widget', 'Legacy\Widget');
$widget = new \App\Feature\Widget;
$model = new Model;
execute($widget);
echo \App\Feature\MODE, MODE, \App\Feature\run($model);
new O\Neighbor;
"#
        );
        let destination = root.join("modules/feature/Widget.php");
        assert_eq!(move_file.new_uri, server.uri_for(&destination).unwrap());
        assert_eq!(move_file.old_uri, server.uri_for(&path).unwrap());
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        std::fs::write(destination, "<?php // reserved").unwrap();
        assert!(
            rename(&server, &path, selection(), "App\\Feature")
                .unwrap_err()
                .contains("destination already exists")
        );
    }

    #[test]
    fn changes_only_the_selected_braced_namespace_and_preserves_global_fallback() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let source = r#"<?php
namespace { function size() {} }
namespace Old { function resize() { size(); sibling(); } }
namespace Old { function sibling() { resize(); } }
namespace New { function size() {} }
"#;
        let path = PathBuf::from("/project/blocks.php");
        open(&mut server, &path, source);
        let selection = at_offset(&server, &path, source.find("Old").unwrap()).unwrap();
        let edit = rename(&server, &path, selection, "New").unwrap();
        let edits = edit
            .changes
            .unwrap()
            .remove(&server.uri_for(&path).unwrap())
            .unwrap();
        assert_eq!(
            apply(source, &edits),
            r#"<?php
namespace { function size() {} }
namespace New { function resize() { \size(); \Old\sibling(); } }
namespace Old { function sibling() { \New\resize(); } }
namespace New { function size() {} }
"#
        );
        let conflict = Path::new("/project/conflict.php");
        open(
            &mut server,
            conflict,
            "<?php namespace New; function resize() {}",
        );
        assert!(
            rename(&server, &path, selection, "New")
                .unwrap_err()
                .contains("already declared")
        );
        assert!(rename(&server, &path, selection, "New\\").is_err());
    }
}
