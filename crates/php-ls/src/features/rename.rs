//! `textDocument/prepareRename` and `textDocument/rename`.
//!
//! Both requests resolve the cursor with the same identity used by
//! `references`, then rewrite the declaration and every matching occurrence.
//! Qualified written names keep their qualification style; alias identifiers
//! are left alone because changing them would change the import's meaning.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lsp_server::{ErrorCode, Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    PrepareRenameResponse, RenameParams, TextDocumentPositionParams, TextEdit, Uri, WorkspaceEdit,
    request as r,
};
use php_ast::Span;

use crate::analysis::resolve;
use crate::analysis::{FileAnalysis, HeritageKind, MemberKind};
use crate::features::references::{self, Target};
use crate::features::{cancelled, null, ok, params, util};
use crate::server::Server;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::PrepareRenameRequest::METHOD => {
            let Some(params) = params::<TextDocumentPositionParams>(request) else {
                return Some(null(request));
            };
            let Some((path, offset)) = references::cursor(server, &params) else {
                return Some(null(request));
            };
            match prepare(server, &path, offset) {
                Some(response) => Some(ok(request, response)),
                None => Some(null(request)),
            }
        }
        r::Rename::METHOD => {
            let Some(params) = params::<RenameParams>(request) else {
                return Some(null(request));
            };
            let Some((path, offset)) = references::cursor(server, &params.text_document_position)
            else {
                return Some(error(request, "no renameable symbol at this position"));
            };
            let result = match rename(server, &path, offset, &params.new_name) {
                Ok(edit) => Some(ok(request, edit)),
                Err(message) => Some(error(request, message)),
            };
            if server.is_cancelled() {
                return Some(cancelled(request));
            }
            result
        }
        _ => None,
    }
}

fn error(request: &Request, message: impl Into<String>) -> Response {
    Response::new_err(
        request.id.clone(),
        ErrorCode::RequestFailed as i32,
        message.into(),
    )
}

fn prepare(server: &Server, path: &Path, offset: usize) -> Option<PrepareRenameResponse> {
    let analysis = server.analyses.get(path)?;
    let text = server.text(path)?;
    let (span, variable) = symbol_span(analysis, &text, offset)?;
    let target = references::target_at(server, path, offset)?;
    if variable != matches!(&target, Target::Variable { .. }) {
        return None;
    }
    if references::declaration_hits(server, &target).is_empty() {
        return None;
    }
    let placeholder = text.get(span.start as usize..span.end as usize)?.to_owned();
    if let Some(fqn) = target_fqn(&target) {
        let case_insensitive = !matches!(&target, Target::Const(_));
        qualified_replacement(&placeholder, fqn, &placeholder, case_insensitive)?;
    }
    Some(PrepareRenameResponse::RangeWithPlaceholder {
        range: server.range(path, span.start, span.end),
        placeholder,
    })
}

fn rename(
    server: &Server,
    path: &Path,
    offset: usize,
    new_name: &str,
) -> Result<WorkspaceEdit, String> {
    if !valid_identifier(new_name) {
        return Err(format!("`{new_name}` is not a valid PHP identifier"));
    }
    let analysis = server
        .analyses
        .get(path)
        .ok_or_else(|| "document is not open".to_owned())?;
    let target = references::target_at(server, path, offset)
        .ok_or_else(|| "no renameable symbol at this position".to_owned())?;
    match &target {
        Target::Variable { .. } => {
            let text = server
                .text(path)
                .ok_or_else(|| "file is unreadable".to_owned())?;
            let var = util::var_at(analysis, offset)
                .ok_or_else(|| "no variable at this position".to_owned())?;
            if dynamic_variable(&text, var.span) {
                return Err("cannot rename a variable variable".to_owned());
            }
        }
        Target::BuiltinMember { .. } => {
            return Err("cannot rename an internal member".to_owned());
        }
        _ => {
            if references::declaration_hits(server, &target).is_empty() {
                return Err("the symbol has no declaration in this workspace".to_owned());
            }
        }
    }

    let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
    let mut seen: HashSet<(std::path::PathBuf, u32, u32)> = HashSet::new();
    // Renaming a method renames its whole override group; leaving overrides
    // behind would silently break the relationship.
    for target in override_group(server, &target) {
        for hit in references::find(server, &target, true, true) {
            if !seen.insert((hit.path.clone(), hit.span.start, hit.span.end)) {
                continue;
            }
            let text = server.text(&hit.path).unwrap_or_default();
            let Some(written) = text.get(hit.span.start as usize..hit.span.end as usize) else {
                continue;
            };
            let span = identifier_span(&text, hit.span);
            let new_text = match &target {
                // Variables and properties are written with a leading `$`; only
                // the identifier is replaced.
                Target::Variable { .. } | Target::Member { .. } => new_name.to_owned(),
                Target::BuiltinMember { .. } => continue,
                Target::Class(fqn) | Target::Function(fqn) | Target::Const(fqn) => {
                    let written = written.strip_prefix('$').unwrap_or(written);
                    let case_insensitive = !matches!(&target, Target::Const(_));
                    let Some(replacement) =
                        qualified_replacement(written, fqn, new_name, case_insensitive)
                    else {
                        // An alias identifier: the import keeps its name.
                        continue;
                    };
                    replacement
                }
            };
            let Some(uri) = server.uri_for(&hit.path) else {
                continue;
            };
            changes.entry(uri).or_default().push(TextEdit {
                range: server.range(&hit.path, span.start, span.end),
                new_text,
            });
        }
    }
    if changes.is_empty() {
        return Err("no occurrences found".to_owned());
    }
    for edits in changes.values_mut() {
        edits.sort_by(|a, b| references::range_key(&a.range).cmp(&references::range_key(&b.range)));
        edits.dedup_by(|a, b| a.range == b.range);
    }
    Ok(WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    })
}

/// The method target plus every override in its hierarchy, so a rename keeps
/// dynamic dispatch intact. Other member kinds rename only themselves.
fn override_group(server: &Server, target: &Target) -> Vec<Target> {
    let Target::Member {
        location,
        kind: MemberKind::Method,
    } = target
    else {
        return vec![target.clone()];
    };
    let Some(decl) = server.index.decl(location) else {
        return vec![target.clone()];
    };
    let Some(container) = decl.container.clone() else {
        return vec![target.clone()];
    };
    let name = decl.name.clone();

    let mut classes = vec![container.clone()];
    classes.extend(server.index.ancestors(&container));
    // Seed with every ancestor too: sibling overrides under a shared base are
    // otherwise unreachable from the class the rename started in.
    let mut queue = classes.clone();
    while let Some(child) = queue.pop() {
        for edge_location in server.index.subclass_locations(&child) {
            let Some(edge) = server.index.heritage_at(&edge_location) else {
                continue;
            };
            if edge.kind == HeritageKind::UsesTrait || classes.contains(&edge.child) {
                continue;
            }
            classes.push(edge.child.clone());
            queue.push(edge.child.clone());
        }
    }

    let group: Vec<Target> = classes
        .iter()
        .flat_map(|class| server.index.member_decls(class, MemberKind::Method, &name))
        .map(|location| Target::Member {
            location,
            kind: MemberKind::Method,
        })
        .collect();
    if group.is_empty() {
        vec![target.clone()]
    } else {
        group
    }
}

/// The identifier span to rename and whether it names a local variable.
fn symbol_span(analysis: &FileAnalysis, text: &str, offset: usize) -> Option<(Span, bool)> {
    if let Some(index) = util::decl_at(analysis, offset) {
        return Some((
            identifier_span(text, analysis.decls[index].name_span),
            false,
        ));
    }
    if let Some(reference) = util::member_ref_at(analysis, offset) {
        return Some((identifier_span(text, reference.span), false));
    }
    if let Some(reference) = util::name_ref_at(analysis, offset) {
        return Some((identifier_span(text, reference.name.span), false));
    }
    let var = util::var_at(analysis, offset)?;
    if !references::renameable_var(&var.name) || dynamic_variable(text, var.span) {
        return None;
    }
    Some((util::var_span(var.span), true))
}

/// Drops a leading `$` so a property declaration renames its identifier.
fn identifier_span(text: &str, span: Span) -> Span {
    if text.as_bytes().get(span.start as usize) == Some(&b'$') {
        Span {
            start: span.start + 1,
            end: span.end,
        }
    } else {
        span
    }
}

fn target_fqn(target: &Target) -> Option<&str> {
    match target {
        Target::Class(fqn) | Target::Function(fqn) | Target::Const(fqn) => Some(fqn),
        _ => None,
    }
}

/// True when the variable token is part of `$$x` or `${x}`.
fn dynamic_variable(text: &str, span: Span) -> bool {
    let bytes = text.as_bytes();
    let start = (span.start as usize).saturating_sub(2);
    let end = (span.end as usize + 2).min(bytes.len());
    bytes[start..end]
        .windows(2)
        .any(|pair| pair == b"$$" || pair == b"${")
}

fn valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first == '_' || first.is_ascii_alphabetic() || !first.is_ascii()) {
        return false;
    }
    chars.all(|c| c == '_' || c.is_ascii_alphanumeric() || !c.is_ascii())
}

/// Rewrites a written name for a renamed declaration, preserving how it was
/// qualified. Returns `None` for an alias identifier that must not change.
///
/// `written` may be `\Vendor\Old`, `Vendor\Old`, or `Old`. A qualified written
/// form keeps its own prefix: it may be namespace-relative or use an alias, so
/// the resolved `old_fqn` prefix would point somewhere else.
fn qualified_replacement(
    written: &str,
    old_fqn: &str,
    new_name: &str,
    case_insensitive: bool,
) -> Option<String> {
    let (prefix, last) = resolve::split_last(old_fqn);
    let new_fqn = if prefix.is_empty() {
        new_name.to_owned()
    } else {
        format!("{prefix}\\{new_name}")
    };
    if written.starts_with('\\') {
        Some(format!("\\{new_fqn}"))
    } else if let Some((written_prefix, _)) = written.rsplit_once('\\') {
        Some(format!("{written_prefix}\\{new_name}"))
    } else {
        let same = if case_insensitive {
            last.eq_ignore_ascii_case(written)
        } else {
            last == written
        };
        same.then(|| new_name.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::path::PathBuf;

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
    fn qualified_replacement_rules() {
        assert_eq!(
            qualified_replacement("\\Vendor\\Old", "Vendor\\Old", "New", true).as_deref(),
            Some("\\Vendor\\New")
        );
        assert_eq!(
            qualified_replacement("Vendor\\Old", "Vendor\\Old", "New", true).as_deref(),
            Some("Vendor\\New")
        );
        assert_eq!(
            qualified_replacement("Old", "Vendor\\Old", "New", true).as_deref(),
            Some("New")
        );
        // A namespace-relative or aliased prefix stays as written.
        assert_eq!(
            qualified_replacement("Sub\\Old", "App\\Sub\\Old", "New", true).as_deref(),
            Some("Sub\\New")
        );
        assert_eq!(
            qualified_replacement("V\\Old", "Vendor\\Old", "New", true).as_deref(),
            Some("V\\New")
        );
        // Case-insensitive only for classes/functions.
        assert_eq!(
            qualified_replacement("old", "Vendor\\Old", "New", true).as_deref(),
            Some("New")
        );
        assert_eq!(
            qualified_replacement("old", "Vendor\\Old", "New", false),
            None
        );
        // An alias identifier is not rewritten.
        assert_eq!(
            qualified_replacement("Alias", "Vendor\\Old", "New", true),
            None
        );
    }

    #[test]
    fn identifiers_follow_php_rules() {
        assert!(valid_identifier("New"));
        assert!(valid_identifier("_x9"));
        assert!(valid_identifier("Ünicode"));
        assert!(!valid_identifier(""));
        assert!(!valid_identifier("9x"));
        assert!(!valid_identifier("A\\B"));
        assert!(!valid_identifier("$x"));
    }

    #[test]
    fn renames_a_class_declaration_and_references() {
        let source = "<?php\nnamespace App;\nclass Old {}\nfunction make(Old $x): Old { return new Old(); }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "Old", 0);
        let edit = rename(&server, Path::new("/a.php"), offset, "New").expect("rename");
        let edits = edit.changes.expect("changes");
        let mut texts: Vec<String> = edits
            .values()
            .flat_map(|edits| edits.iter().map(|edit| edit.new_text.clone()))
            .collect();
        texts.sort();
        // Declaration, parameter type, return type and `new Old()`.
        assert_eq!(texts, ["New", "New", "New", "New"]);
    }

    #[test]
    fn renames_method_overrides_across_the_hierarchy() {
        let base = "<?php\nclass Base { public function run(): void {} }\n";
        let child = "<?php\nclass Child extends Base { public function run(): void {} public function go(): void { $this->run(); } }\n";
        let server = test_server(&[("/base.php", base), ("/child.php", child)]);
        let offset = offset_of(base, "run", 0);
        let edit = rename(&server, Path::new("/base.php"), offset, "exec").expect("rename");
        let edits = edit.changes.expect("changes");
        // The base declaration, the override and the `$this->run()` call.
        let total: usize = edits.values().map(|edits| edits.len()).sum();
        assert_eq!(total, 3);
        let child_uri = server.uri_for(Path::new("/child.php")).unwrap();
        let child_edits = edits.get(&child_uri).expect("override and call");
        assert_eq!(child_edits.len(), 2);
        assert!(child_edits.iter().all(|edit| edit.new_text == "exec"));
    }

    #[test]
    fn renames_sibling_overrides_from_a_descendant() {
        let base = "<?php\nclass Base { public function run(): void {} }\n";
        let one = "<?php\nclass One extends Base { public function run(): void {} }\n";
        let two = "<?php\nclass Two extends Base { public function run(): void {} }\n";
        let server = test_server(&[("/base.php", base), ("/one.php", one), ("/two.php", two)]);
        let offset = offset_of(one, "run", 0);
        let edit = rename(&server, Path::new("/one.php"), offset, "exec").expect("rename");
        let edits = edit.changes.expect("changes");
        let total: usize = edits.values().map(|edits| edits.len()).sum();
        assert_eq!(total, 3, "base, this override and the sibling override");
    }

    #[test]
    fn renames_a_captured_variable() {
        let source = "<?php\nfunction f($value) { $g = function () use ($value) { return $value; }; return $g(); }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "$value", 0) + 1;
        let edit = rename(&server, Path::new("/a.php"), offset, "amount").expect("rename");
        let edits = edit.changes.expect("changes");
        let count: usize = edits.values().map(|edits| edits.len()).sum();
        // Parameter, `use (...)` capture and the capture's use in the body.
        assert_eq!(count, 3);
        assert!(
            edits
                .values()
                .flatten()
                .all(|edit| edit.new_text == "amount")
        );
    }

    #[test]
    fn aliases_are_not_renamed() {
        let old = "<?php\nnamespace Vendor;\nclass Old {}\n";
        let app = "<?php\nnamespace App;\nuse Vendor\\Old as Alias;\nfunction make(Alias $x) {}\n";
        let server = test_server(&[("/old.php", old), ("/app.php", app)]);
        let offset = offset_of(old, "Old", 0);
        let edit = rename(&server, Path::new("/old.php"), offset, "New").expect("rename");
        let edits = edit.changes.expect("changes");
        let app_uri = server.uri_for(Path::new("/app.php")).unwrap();
        let app_edits = edits.get(&app_uri).expect("import rewritten");
        assert_eq!(app_edits.len(), 1);
        assert_eq!(app_edits[0].new_text, "Vendor\\New");
    }

    #[test]
    fn renames_only_the_matching_variable_binding() {
        let source = "<?php\nfunction a($p) { return $p + $p; }\nfunction b($p) { return $p; }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "$p", 0) + 1;
        let edit = rename(&server, Path::new("/a.php"), offset, "value").expect("rename");
        let edits = edit.changes.expect("changes");
        let mut starts: Vec<u32> = edits
            .values()
            .flatten()
            .map(|edit| edit.range.start.character)
            .collect();
        starts.sort();
        assert_eq!(starts, [12, 25, 30], "identifiers, never the `$`");
        assert!(
            edits
                .values()
                .flatten()
                .all(|edit| edit.new_text == "value")
        );
    }

    #[test]
    fn prepare_uses_the_identifier_span() {
        let source = "<?php\nfunction f($p) { return $p; }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "$p", 0) + 1;
        match prepare(&server, Path::new("/a.php"), offset) {
            Some(PrepareRenameResponse::RangeWithPlaceholder { range, placeholder }) => {
                assert_eq!(placeholder, "p");
                assert_eq!(range.start.character, 12);
            }
            other => panic!("expected a placeholder range, got {other:?}"),
        }
    }

    #[test]
    fn prepare_refuses_variable_variables() {
        let source = "<?php\n$name = 'x';\n$$name = 1;\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "$name", 1) + 1;
        assert!(prepare(&server, Path::new("/a.php"), offset).is_none());
    }

    #[test]
    fn renames_a_property_identifier_without_the_dollar() {
        let source = "<?php\nclass C { public int $count = 0; public function go() { return $this->count; } }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "count", 0);
        let edit = rename(&server, Path::new("/a.php"), offset, "total").expect("rename");
        let edits = edit.changes.expect("changes");
        let edits: Vec<&TextEdit> = edits.values().flatten().collect();
        assert_eq!(edits.len(), 2, "declaration and $this->count");
        for edit in edits {
            let line_start: usize = source
                .split('\n')
                .take(edit.range.start.line as usize)
                .map(|line| line.len() + 1)
                .sum();
            let absolute = line_start + edit.range.start.character as usize;
            assert_eq!(source.as_bytes()[absolute], b'c', "identifier start");
            assert_eq!(edit.new_text, "total");
        }
    }

    #[test]
    fn prepare_of_a_property_excludes_the_dollar() {
        let source = "<?php\nclass C { public int $count = 0; }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "count", 0);
        match prepare(&server, Path::new("/a.php"), offset) {
            Some(PrepareRenameResponse::RangeWithPlaceholder { placeholder, .. }) => {
                assert_eq!(placeholder, "count");
            }
            other => panic!("expected a placeholder range, got {other:?}"),
        }
    }

    #[test]
    fn handle_serializes_a_workspace_edit() {
        use lsp_server::RequestId;

        let source = "<?php\nfunction f($p) { return $p; }\n";
        let mut server = test_server(&[("/a.php", source)]);
        let uri = server.uri_for(Path::new("/a.php")).unwrap();
        let request = Request {
            id: RequestId::from(9),
            method: r::Rename::METHOD.to_owned(),
            params: serde_json::json!({
                "textDocument": {"uri": uri.as_str()},
                "position": {"line": 1, "character": 12},
                "newName": "value"
            }),
        };
        let response = handle(&mut server, &request).expect("rename handled");
        let result = response.response_result.expect("result");
        let changes = result.get("changes").and_then(|value| value.as_object());
        assert_eq!(changes.map(|changes| changes.len()), Some(1));
    }

    #[test]
    fn handle_reports_invalid_names_as_errors() {
        use lsp_server::RequestId;

        let source = "<?php\nfunction f($p) { return $p; }\n";
        let mut server = test_server(&[("/a.php", source)]);
        let uri = server.uri_for(Path::new("/a.php")).unwrap();
        let request = Request {
            id: RequestId::from(10),
            method: r::Rename::METHOD.to_owned(),
            params: serde_json::json!({
                "textDocument": {"uri": uri.as_str()},
                "position": {"line": 1, "character": 12},
                "newName": "9bad"
            }),
        };
        let response = handle(&mut server, &request).expect("rename handled");
        assert!(response.response_result.is_err());
    }

    #[test]
    fn refuses_superglobals_and_bad_names() {
        let source = "<?php\n$GLOBALS['x'] = 1;\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "GLOBALS", 0);
        assert!(rename(&server, Path::new("/a.php"), offset, "x").is_err());
        let source = "<?php\nfunction f($p) { return $p; }\n";
        let server = test_server(&[("/b.php", source)]);
        let offset = offset_of(source, "$p", 0) + 1;
        assert!(rename(&server, Path::new("/b.php"), offset, "9bad").is_err());
    }
}
