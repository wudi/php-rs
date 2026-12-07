//! Generate method skeletons from indexed project contracts.

// lsp-types hashes and compares URI text. The underlying URI's interior
// mutability does not participate in either operation.
#![allow(clippy::mutable_key_type)]

use std::collections::{BTreeMap, HashMap, HashSet};

use lsp_types::{Range, TextEdit, WorkspaceEdit};

use crate::analysis::methods::{self, MethodLookup};
use crate::analysis::resolve::NsContext;
use crate::analysis::types::{self, TypeRef};
use crate::analysis::{Decl, DeclKind, FileAnalysis, HeritageKind, MemberVisibility};
use crate::document::Document;
use crate::server::Server;

pub(super) fn edit(
    server: &Server,
    analysis: &FileAnalysis,
    document: &Document,
    offset: usize,
) -> Option<WorkspaceEdit> {
    if analysis.parse_error.is_some() {
        return None;
    }
    let class = analysis
        .decls
        .iter()
        .filter(|decl| decl.kind == DeclKind::Class && super::util::contains(decl.span, offset))
        .min_by_key(|decl| decl.span.end - decl.span.start)?;
    let owner = class.fqn.to_lowercase();
    let mut declared = HashSet::new();
    let mut contracts = Vec::new();
    for source in server.index.declared_member_hierarchy(&owner) {
        let locations = server.index.class_decls(&source);
        let [location] = locations.as_slice() else {
            continue;
        };
        let file = server.index.file_for(location)?;
        let declaration = &file.decls[location.index];
        let parent = file
            .heritage
            .iter()
            .find(|edge| edge.kind == HeritageKind::Extends && edge.child == source);
        for method in file.decls.iter().filter(|decl| {
            decl.kind == DeclKind::Method && decl.container.as_deref() == Some(&source)
        }) {
            let modifiers = method.detail.split("function ").next()?;
            let name = method.name.to_ascii_lowercase();
            let has = |modifier| modifiers.split_whitespace().any(|word| word == modifier);
            if source == owner {
                declared.insert(name);
            } else if !has("private")
                && (declaration.kind == DeclKind::Interface || has("abstract"))
            {
                contracts.push((
                    name,
                    method,
                    &file.contexts[method.ctx as usize],
                    declaration.fqn.as_str(),
                    parent.map(|edge| edge.parent.as_str()),
                    declaration.kind == DeclKind::Interface || !has("protected"),
                ));
            }
        }
    }
    let mut signatures = BTreeMap::new();
    for (name, method, ctx, declaring_class, parent, public) in contracts {
        if declared.contains(&name) {
            continue;
        }
        if let MethodLookup::Found(source, implementation, binding) =
            methods::lookup(&server.index, &owner, &name)
            && methods::concrete_method(&server.index, &source, &implementation)
            && match binding
                .visibility
                .unwrap_or_else(|| implementation.visibility())
            {
                MemberVisibility::Public => true,
                MemberVisibility::Protected => !public,
                MemberVisibility::Private => false,
            }
        {
            continue;
        }
        let rendered = signature(method, ctx, declaring_class, parent)?;
        match signatures.entry(name) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(rendered);
            }
            std::collections::btree_map::Entry::Occupied(entry) if entry.get() != &rendered => {
                return None;
            }
            _ => {}
        }
    }
    if signatures.is_empty() {
        return None;
    }
    let close = (class.span.end as usize).checked_sub(1)?;
    if document.text.as_bytes().get(close) != Some(&b'}') {
        return None;
    }
    let line_start = document.text[..close].rfind('\n').map_or(0, |at| at + 1);
    let prefix = &document.text[line_start..close];
    let (anchor, indent) = if prefix.trim().is_empty() {
        (line_start, prefix)
    } else {
        (close, "")
    };
    let newline = if document.text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut text = String::new();
    if anchor == close && !document.text[..anchor].ends_with('\n') {
        text.push_str(newline);
    }
    for signature in signatures.values() {
        text.push_str(&format!("{indent}    {signature}{newline}{indent}    {{{newline}{indent}        throw new \\LogicException('Not implemented');{newline}{indent}    }}{newline}"));
    }
    let position = document.position(anchor);
    Some(WorkspaceEdit {
        changes: Some(HashMap::from([(
            server.uri_for(&document.path)?,
            vec![TextEdit {
                range: Range::new(position, position),
                new_text: text,
            }],
        )])),
        ..WorkspaceEdit::default()
    })
}

fn signature(method: &Decl, ctx: &NsContext, owner: &str, parent: Option<&str>) -> Option<String> {
    let modifiers = method.detail.split("function ").next()?;
    let static_modifier = if modifiers.split_whitespace().any(|word| word == "static") {
        "static "
    } else {
        ""
    };
    let reference = if method.detail.contains("function &") {
        "&"
    } else {
        ""
    };
    let mut parameters = Vec::new();
    for param in &method.params {
        let mut text = String::new();
        if let Some(ty) = &param.type_text {
            text.push_str(&render_type(ty, ctx, owner, parent)?);
            text.push(' ');
        }
        if param.by_ref {
            text.push('&');
        }
        if param.variadic {
            text.push_str("...");
        }
        text.push('$');
        text.push_str(&param.name);
        if let Some(default) = &param.default {
            // Constants, new expressions, and magic values can change meaning
            // when copied into another class or namespace.
            if !literal_default(default) {
                return None;
            }
            text.push_str(" = ");
            text.push_str(default);
        }
        parameters.push(text);
    }
    let mut result = format!(
        "public {static_modifier}function {reference}{}({})",
        method.name,
        parameters.join(", ")
    );
    if let Some(ty) = &method.return_type {
        result.push_str(": ");
        result.push_str(&render_type(ty, ctx, owner, parent)?);
    }
    Some(result)
}

fn render_type(text: &str, ctx: &NsContext, owner: &str, parent: Option<&str>) -> Option<String> {
    // Keep late static binding in the copied return signature.
    if text.eq_ignore_ascii_case("static") {
        return Some("static".into());
    }
    let ty = types::parse_type_text(text, ctx, Some(owner), parent);
    fn known(ty: &TypeRef) -> bool {
        match ty {
            TypeRef::Class(_) | TypeRef::Scalar(_) => true,
            TypeRef::Union(parts) | TypeRef::Intersection(parts) => parts.iter().all(known),
            _ => false,
        }
    }
    if text
        .split(['?', '|', '&', '(', ')'])
        .any(|part| part.eq_ignore_ascii_case("static"))
        || !known(&ty)
    {
        return None;
    }
    Some(types::describe(&super::code_actions::qualified_doc_type(
        &ty,
    )))
}

fn literal_default(text: &str) -> bool {
    use php_lexer::TokenKind as K;
    let source = format!("<?php {text}");
    php_lexer::tokenize_with(source.as_bytes(), false)
        .iter()
        .filter(|token| !token.is_trivia())
        .all(|token| {
            matches!(
                token.kind,
                K::OpenTag
                    | K::LNumber
                    | K::DNumber
                    | K::ConstantEncapsedString
                    | K::Char(b'[' | b']' | b',' | b'+' | b'-')
                    | K::DoubleArrow
            ) || token.kind == K::String
                && matches!(
                    token
                        .text(source.as_bytes())
                        .to_ascii_lowercase()
                        .as_slice(),
                    b"true" | b"false" | b"null"
                )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_inherited_contracts_in_the_target_namespace() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.open_document(
            "/contract.php".into(),
            1,
            r"<?php
namespace Library;
use Model\Item as Input;
interface Contract {
    public static function &create(Input &$item, int $limit = 3): self;
}
abstract class Base implements Contract {
    abstract protected function close(): void;
    public function ready(): bool { return true; }
}"
            .into(),
        );
        let path = std::path::PathBuf::from("/child.php");
        let source = r"<?php namespace App; class Child extends \Library\Base {}";
        server.open_document(path.clone(), 1, source.into());
        let document = &server.documents[&path];
        let changes = edit(
            &server,
            &server.analyses[&path],
            document,
            source.find("Child").unwrap(),
        )
        .unwrap()
        .changes
        .unwrap();
        let edit = &changes[&server.uri_for(&path).unwrap()][0];
        assert!(edit.new_text.contains(
            r"public static function &create(\Model\Item &$item, int $limit = 3): \Library\Contract"
        ));
        assert!(edit.new_text.contains("public function close(): void"));
        assert!(!edit.new_text.contains("ready"));
        let mut applied = source.to_owned();
        applied.insert_str(document.offset(edit.range.start), &edit.new_text);
        assert!(
            crate::analysis::analyze(applied.as_bytes(), true)
                .parse_error
                .is_none()
        );
        server.open_document(path.clone(), 2, applied);
        assert!(
            super::edit(
                &server,
                &server.analyses[&path],
                &server.documents[&path],
                source.find("Child").unwrap()
            )
            .is_none()
        );
    }
}
