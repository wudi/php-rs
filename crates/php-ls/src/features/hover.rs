//! `textDocument/hover`.
//!
//! Resolves the symbol under the cursor and renders a small Markdown card: the
//! qualified name, the declaration in a `php` fence, then the docblock.

use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{Hover, HoverContents, HoverParams, MarkupContent, MarkupKind};
use php_ast::Span;

use crate::analysis::builtins::{
    self, BuiltinClass, BuiltinConstant, BuiltinFunction, BuiltinMember, BuiltinParam,
};
use crate::analysis::resolve::name_text;
use crate::analysis::types;
use crate::analysis::{
    Decl, DeclKind, FileAnalysis, MemberKind, MemberRef, RefKind, VarOccurrence,
};
use crate::features::completion::SUPERGLOBALS;
use crate::features::references::{self, Target};
use crate::features::util;
use crate::features::{null, ok, params};
use crate::server::Server;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    if request.method != lsp_types::request::HoverRequest::METHOD {
        return None;
    }
    let Some(request_params) = params::<HoverParams>(request) else {
        return Some(null(request));
    };
    let Some(path) = server.path_for(
        &request_params
            .text_document_position_params
            .text_document
            .uri,
    ) else {
        return Some(null(request));
    };
    Some(
        match hover(
            server,
            &path,
            request_params.text_document_position_params.position,
        ) {
            Some(hover) => ok(request, hover),
            None => null(request),
        },
    )
}

/// The hover card for `position`, or `None` when nothing is known.
fn hover(server: &Server, path: &Path, position: lsp_types::Position) -> Option<Hover> {
    let analysis = server.analyses.get(path)?;
    let text = &server.documents.get(path)?.text;
    let offset = util::offset(server, path, position)?;
    let (value, span) = resolve(server, analysis, text, offset)?;
    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value,
        }),
        range: Some(server.range(path, span.start, span.end)),
    })
}

/// Everything hover needs to render one card.
#[derive(PartialEq, Eq)]
struct Entry {
    name: String,
    detail: String,
    doc: Option<String>,
    manual: Option<String>,
}

impl Entry {
    fn render(&self) -> String {
        let mut value = format!(
            "**{}**\n\n```php\n{}\n```",
            self.name,
            self.detail.trim_end()
        );
        if let Some(doc) = &self.doc {
            let doc = doc.trim();
            if !doc.is_empty() {
                value.push_str("\n\n---\n\n");
                value.push_str(doc);
            }
        }
        if let Some(url) = &self.manual {
            value.push_str(&format!("\n\n[PHP manual]({url})"));
        }
        value
    }
}

fn resolve(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    offset: usize,
) -> Option<(String, Span)> {
    // Declarations first: a declaration name is also a reference in the index.
    if let Some(index) = util::decl_at(analysis, offset) {
        let decl = &analysis.decls[index];
        return Some((decl_entry(server, decl).render(), decl.name_span));
    }
    if let Some(reference) = util::member_ref_at(analysis, offset)
        && let Some(entry) = member_hover(server, analysis, text, reference).or_else(|| {
            let method = util::incomplete_tail_method(analysis, reference)?;
            member_hover(server, analysis, text, &method)
        })
    {
        return Some((entry, reference.span));
    }
    if let Some(reference) = util::name_ref_at(analysis, offset)
        && let Some(entry) = name_entry(server, analysis, reference, offset)
    {
        return Some((entry.render(), reference.name.span));
    }
    if let Some(var) = util::var_at(analysis, offset).or_else(|| util::var_at(analysis, offset + 1))
    {
        return Some((
            variable_entry(server, analysis, offset, var).render(),
            var.span,
        ));
    }
    let token = util::tokens_at(&analysis.tokens, offset, true).find(|token| !token.is_trivia())?;
    let text_at = std::str::from_utf8(token.text(text.as_bytes()))
        .ok()?
        .trim();
    keyword_entry(text_at).map(|entry| (entry.render(), span_of(token)))
}

fn span_of(token: &php_lexer::Token) -> Span {
    Span {
        start: token.start as u32,
        end: token.end as u32,
    }
}

fn decl_entry(server: &Server, decl: &Decl) -> Entry {
    let name = if decl.kind.is_member() {
        let class = decl
            .container
            .as_deref()
            .map(|class| display_class(server, class))
            .unwrap_or_default();
        let sigil = match decl.kind {
            DeclKind::Property => "$",
            _ => "",
        };
        format!("{class}::{sigil}{}", decl.name)
    } else {
        crate::analysis::display_type_name(&decl.fqn).to_owned()
    };
    Entry {
        name,
        detail: decl.detail.to_string(),
        doc: decl.doc.as_deref().map(str::to_owned),
        manual: None,
    }
}

fn member_hover(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    reference: &MemberRef,
) -> Option<String> {
    if let Some(target) = references::resolve_member(server, reference) {
        return member_entry(server, target).map(|entry| entry.render());
    }
    let is_method = reference.kind == MemberKind::Method;
    let receiver = if is_method {
        util::member_call_receiver(server, analysis, reference)?
    } else {
        references::receiver_type(
            server,
            &reference.receiver,
            reference.enclosing_class.as_deref(),
        )?
    };
    let mut entries = Vec::new();
    for part in receiver.alternatives() {
        let entry =
            match references::member_on_receiver(server, part, reference.kind, &reference.name) {
                Some(target) => member_entry(server, target),
                None if is_method => {
                    let sources = types::member_sources(&server.index, part);
                    types::documented_method(
                        &server.index,
                        &sources,
                        &reference.name,
                        reference.is_static,
                    )
                    .map(|target| {
                        let method = target.signature(&server.index);
                        Entry {
                            name: format!("{}::{}", target.class.fqn, method.name),
                            detail: method.detail.clone(),
                            doc: (!method.description.is_empty())
                                .then(|| method.description.clone()),
                            manual: None,
                        }
                    })
                }
                None if util::is_named_instance_property(reference, text) => {
                    documented_property_entry(server, part, &reference.name)
                }
                None => None,
            };
        if let Some(entry) = entry
            && !entries.contains(&entry)
        {
            entries.push(entry);
        }
    }
    (!entries.is_empty()).then(|| {
        entries
            .iter()
            .map(Entry::render)
            .collect::<Vec<_>>()
            .join("\n\n---\n\n")
    })
}

fn member_entry(server: &Server, target: Target) -> Option<Entry> {
    match target {
        Target::Member { location, .. } => Some(decl_entry(server, util::decl(server, &location)?)),
        Target::BuiltinMember { class, kind, name } => {
            let kind = match kind {
                MemberKind::Method => builtins::MemberKind::Method,
                MemberKind::Property => builtins::MemberKind::Property,
                MemberKind::ClassConst => builtins::MemberKind::Const,
            };
            let member = builtins::member(server.index.builtins.class(&class)?, kind, &name)?;
            Some(builtin_member_entry(server, &class, member))
        }
        _ => None,
    }
}

fn documented_property_entry(
    server: &Server,
    receiver: &types::TypeRef,
    name: &str,
) -> Option<Entry> {
    for (owner, projected) in types::member_sources(&server.index, receiver) {
        let Some((_, decl, context, properties)) = server.index.documented_properties(&owner)
        else {
            continue;
        };
        let mut matches = properties
            .iter()
            .map(|property| &property.param)
            .filter(|param| param.name == name);
        let Some(property) = matches.next() else {
            continue;
        };
        if matches.any(|other| other.type_text != property.type_text) {
            return None;
        }
        let bindings = types::template_bindings(&server.index, &projected, &owner);
        let ty = types::substitute(&property.type_text, context, Some(&decl.fqn), &bindings);
        return Some(Entry {
            name: format!("{}::${}", decl.fqn, property.name),
            detail: format!("{} ${}", types::describe(&ty), property.name),
            doc: Some(property.description.clone()),
            manual: None,
        });
    }
    None
}

fn name_entry(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &crate::analysis::NameRef,
    offset: usize,
) -> Option<Entry> {
    if let Some(location) = util::name_ref_target(server, analysis, reference)
        && let Some(decl) = util::decl(server, &location)
    {
        return Some(decl_entry(server, decl));
    }
    let written = name_text(&reference.name);
    if reference.kind == RefKind::Class {
        match written.to_lowercase().as_str() {
            "self" | "static" => {
                let index = enclosing_class_index(analysis, offset)?;
                return Some(decl_entry(server, &analysis.decls[index]));
            }
            "parent" => {
                let index = enclosing_class_index(analysis, offset)?;
                let child = analysis.decls[index].fqn.to_lowercase();
                let parent = server.index.parents(&child).into_iter().next()?;
                return builtin_or_project_class(server, &parent);
            }
            _ => {}
        }
    }
    let context = analysis.contexts.get(reference.ctx as usize)?;
    match reference.kind {
        RefKind::Class => builtin_or_project_class(server, &context.class_name(&reference.name)),
        RefKind::Function => context
            .function_candidates(&reference.name)
            .into_iter()
            .find_map(|candidate| server.index.builtins.function(&candidate))
            .map(builtin_function_entry),
        RefKind::Const => context
            .const_candidates(&reference.name)
            .into_iter()
            .find_map(|candidate| server.index.builtins.constant(&candidate))
            .map(builtin_constant_entry),
    }
}

fn builtin_or_project_class(server: &Server, fqn: &str) -> Option<Entry> {
    if let Some(location) = server.index.class_decls(fqn).into_iter().next()
        && let Some(decl) = util::decl(server, &location)
    {
        return Some(decl_entry(server, decl));
    }
    server
        .index
        .builtins
        .class(fqn)
        .map(|class| builtin_class_entry(server, class))
}

fn builtin_class_entry(server: &Server, class: &BuiltinClass) -> Entry {
    let mut detail = format!("{} {}", class.kind, class.fqn);
    if !class.extends.is_empty() {
        detail.push_str(" extends ");
        detail.push_str(&display_class_list(server, class.extends));
    }
    if !class.implements.is_empty() {
        detail.push_str(" implements ");
        detail.push_str(&display_class_list(server, class.implements));
    }
    Entry {
        name: class.fqn.to_owned(),
        detail,
        doc: None,
        manual: Some(manual_page("class.", class.fqn)),
    }
}

fn display_class_list(server: &Server, classes: &[&'static str]) -> String {
    classes
        .iter()
        .map(|class| display_class(server, class))
        .collect::<Vec<_>>()
        .join(", ")
}

fn builtin_function_entry(function: &BuiltinFunction) -> Entry {
    Entry {
        name: function.fqn.to_owned(),
        detail: builtin_function_detail(function),
        doc: function.doc.map(str::to_owned),
        manual: Some(manual_page("function.", function.fqn)),
    }
}

fn builtin_constant_entry(constant: &BuiltinConstant) -> Entry {
    Entry {
        name: constant.fqn.to_owned(),
        detail: constant.detail.to_owned(),
        doc: constant.doc.map(str::to_owned),
        manual: Some(manual_lookup(constant.fqn)),
    }
}

fn builtin_member_entry(server: &Server, class: &str, member: &BuiltinMember) -> Entry {
    let owner = server
        .index
        .member_hierarchy(class)
        .into_iter()
        .filter_map(|name| server.index.builtins.class(&name))
        .find(|builtin| {
            builtin
                .members
                .iter()
                .any(|candidate| std::ptr::eq(candidate, member))
        })
        .map_or(class, |builtin| builtin.fqn);
    let display = display_class(server, class);
    let sigil = if member.kind == builtins::MemberKind::Property {
        "$"
    } else {
        ""
    };
    Entry {
        name: format!("{display}::{sigil}{}", member.name),
        detail: member.detail.to_owned(),
        doc: member.doc.map(str::to_owned),
        manual: Some(manual_lookup(&format!("{owner}::{sigil}{}", member.name))),
    }
}

pub(super) fn manual_page(prefix: &str, symbol: &str) -> String {
    if symbol
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        format!(
            "https://www.php.net/manual/en/{prefix}{}.php",
            symbol.to_ascii_lowercase().replace('_', "-")
        )
    } else {
        manual_lookup(symbol)
    }
}

pub(super) fn manual_lookup(symbol: &str) -> String {
    let mut url = String::from("https://www.php.net/manual-lookup.php?pattern=");
    for byte in symbol.bytes() {
        if byte.is_ascii_alphanumeric() || byte == b'_' {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

fn display_class(server: &Server, class: &str) -> String {
    if crate::analysis::is_anonymous_class(class) {
        return crate::analysis::display_type_name(class).to_owned();
    }
    server
        .index
        .class_display_name(&class.to_lowercase())
        .unwrap_or_else(|| class.to_owned())
}

fn variable_entry(
    server: &Server,
    analysis: &FileAnalysis,
    offset: usize,
    var: &VarOccurrence,
) -> Entry {
    let ty = if var.name == "this" {
        enclosing_class_index(analysis, offset)
            .map(|index| types::TypeRef::Class(analysis.decls[index].fqn.clone()))
    } else {
        util::variable_type(server, analysis, var)
    };
    let kind = binding_kind(analysis, offset, var);
    let mut detail = format!("// {kind}\n");
    if let Some(ty) = ty.filter(|ty| *ty != types::TypeRef::Unknown) {
        match ty {
            types::TypeRef::Class(class) => detail.push_str(&display_class(server, &class)),
            ty => detail.push_str(&types::describe(&ty)),
        }
        detail.push(' ');
    }
    detail.push('$');
    detail.push_str(&var.name);
    Entry {
        name: format!("${}", var.name),
        detail,
        doc: None,
        manual: None,
    }
}

fn binding_kind(analysis: &FileAnalysis, offset: usize, var: &VarOccurrence) -> &'static str {
    if var.name == "this" {
        return "current object";
    }
    if SUPERGLOBALS.iter().any(|name| *name == var.name) {
        return "superglobal";
    }
    if let Some(index) = enclosing_function_index(analysis, offset)
        && analysis.decls[index]
            .params
            .iter()
            .any(|param| param.name == var.name)
    {
        return "parameter";
    }
    if var.scope == 0 {
        return "global variable";
    }
    match util::binding_for(analysis, var.span.start as usize + 1, &var.name) {
        Some(binding) if binding < var.scope => "captured variable",
        _ => "local variable",
    }
}

/// The innermost function-like declaration whose span contains `offset`.
pub(crate) fn enclosing_function_index(analysis: &FileAnalysis, offset: usize) -> Option<usize> {
    analysis
        .decls
        .iter()
        .enumerate()
        .filter(|(_, decl)| {
            matches!(decl.kind, DeclKind::Function | DeclKind::Method)
                && util::contains(decl.span, offset)
        })
        .min_by_key(|(_, decl)| decl.span.end - decl.span.start)
        .map(|(index, _)| index)
}

/// The innermost class-like declaration whose span contains `offset`.
pub(crate) fn enclosing_class_index(analysis: &FileAnalysis, offset: usize) -> Option<usize> {
    analysis
        .decls
        .iter()
        .enumerate()
        .filter(|(_, decl)| decl.kind.is_class_like() && util::contains(decl.span, offset))
        .min_by_key(|(_, decl)| decl.span.end - decl.span.start)
        .map(|(index, _)| index)
}

fn keyword_entry(text: &str) -> Option<Entry> {
    let description = KEYWORDS
        .iter()
        .find(|(keyword, _)| keyword.eq_ignore_ascii_case(text))
        .map(|(_, description)| *description)?;
    Some(Entry {
        name: text.to_owned(),
        detail: format!("// {description}"),
        doc: None,
        manual: None,
    })
}

const KEYWORDS: &[(&str, &str)] = &[
    ("abstract", "abstract class or method modifier"),
    ("array", "array type"),
    ("as", "foreach key/value or use alias"),
    ("break", "leave the innermost loop"),
    ("callable", "callable type"),
    ("case", "switch or enum case label"),
    ("catch", "exception handler clause"),
    ("class", "class declaration"),
    ("clone", "clone an object"),
    ("const", "constant declaration"),
    ("continue", "continue the innermost loop"),
    ("declare", "declare directive block"),
    ("default", "switch default label"),
    ("do", "do-while loop"),
    ("echo", "output one or more expressions"),
    ("else", "conditional alternative branch"),
    ("elseif", "conditional alternative branch"),
    ("empty", "true when the expression is empty"),
    ("enum", "enum declaration"),
    ("extends", "inheritance clause"),
    ("false", "boolean false literal"),
    ("final", "final class or method modifier"),
    ("finally", "always-run try clause"),
    ("fn", "arrow function"),
    ("for", "for loop"),
    ("foreach", "iterate an iterable"),
    ("function", "function or method declaration"),
    ("global", "import a global variable"),
    ("if", "conditional branch"),
    ("implements", "interface clause"),
    ("include", "include another file"),
    ("include_once", "include another file once"),
    ("instanceof", "type test"),
    ("insteadof", "trait conflict resolution"),
    ("interface", "interface declaration"),
    ("isset", "true when variables are set"),
    ("list", "destructuring assignment"),
    ("match", "match expression"),
    ("namespace", "namespace declaration"),
    ("new", "object or exception construction"),
    ("null", "null literal"),
    ("or", "low-precedence logical or"),
    ("print", "output one expression"),
    ("private", "private visibility"),
    ("protected", "protected visibility"),
    ("public", "public visibility"),
    ("readonly", "readonly property or class modifier"),
    ("require", "require another file"),
    ("require_once", "require another file once"),
    ("return", "return from the current function"),
    ("static", "static modifier or late static binding"),
    ("switch", "switch statement"),
    ("throw", "throw an exception"),
    ("trait", "trait declaration"),
    ("true", "boolean true literal"),
    ("try", "exception handling block"),
    ("unset", "unset variables or elements"),
    ("use", "trait, closure capture or import clause"),
    ("var", "legacy property modifier"),
    ("while", "while loop"),
    ("yield", "yield from a generator"),
];

/// `int $name = 1` as builtin stubs render a parameter.
pub(crate) fn builtin_param_text(param: &BuiltinParam) -> String {
    let mut text = String::new();
    if !param.ty.is_empty() {
        text.push_str(param.ty);
        text.push(' ');
    }
    if param.by_ref {
        text.push('&');
    }
    if param.variadic {
        text.push_str("...");
    }
    text.push('$');
    text.push_str(param.name);
    if let Some(default) = param.default {
        text.push_str(" = ");
        text.push_str(default);
    }
    text
}

/// `function fqn(params): return` for a builtin function.
pub(crate) fn builtin_function_detail(function: &BuiltinFunction) -> String {
    let params = function
        .params
        .iter()
        .map(builtin_param_text)
        .collect::<Vec<_>>()
        .join(", ");
    let ret = function
        .return_type
        .map(|ty| format!(": {ty}"))
        .unwrap_or_default();
    format!("function {}({params}){ret}", function.fqn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use lsp_server::Connection;
    use lsp_types::Position;

    fn test_server(text: &str) -> Server {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.open_document(
            std::path::PathBuf::from("/virtual/hover.php"),
            1,
            text.to_owned(),
        );
        server
    }

    fn hover_text(server: &Server, offset: usize, position: Position) -> String {
        let path = std::path::PathBuf::from("/virtual/hover.php");
        let hover = hover(server, &path, position).unwrap();
        let HoverContents::Markup(markup) = hover.contents else {
            panic!("expected markdown hover");
        };
        assert!(hover.range.is_some());
        assert!(offset > 0);
        markup.value
    }

    #[test]
    fn hover_shows_method_declaration_and_doc() {
        let text = "<?php\nnamespace App;\nclass Service {\n    /** Runs it. */\n    public function run(int $x): string { return ''; }\n}\n";
        let server = test_server(text);
        let offset = text.find("run(").unwrap();
        let position = server
            .position(std::path::Path::new("/virtual/hover.php"), offset as u32)
            .unwrap();
        let value = hover_text(&server, offset, position);
        assert!(value.contains("App\\Service::run"), "{value}");
        assert!(
            value.contains("public function run(int $x): string"),
            "{value}"
        );
        assert!(value.contains("Runs it."), "{value}");
    }

    #[test]
    fn hover_resolves_generic_mixin_members_and_magic_property_types() {
        let text = r"<?php
namespace App;
/**
 * @property-read string $label A readable label.
 */
class User {
    /** Formats the name. */
    public function name(): string {}
}
/**
 * @template Item
 * @mixin Item
 * @property-read Item $current Selected item.
 */
class Proxy {}
/** @param Proxy<User> $proxy */
function inspect(Proxy $proxy) {
    $proxy->name();
    $proxy->label;
    $proxy->current;
}
";
        let server = test_server(text);
        let path = Path::new("/virtual/hover.php");
        for (needle, expected, doc) in [
            ("->name", r"App\User::name", "Formats the name."),
            ("->label", r"App\User::$label", "A readable label."),
            ("->current", r"App\User $current", "Selected item."),
        ] {
            let offset = text.find(needle).unwrap() + 2;
            let position = server.position(path, offset as u32).unwrap();
            let value = hover_text(&server, offset, position);
            assert!(value.contains(expected) && value.contains(doc), "{value}");
        }
    }

    #[test]
    fn hover_shows_a_typed_class_constant_once() {
        let text = "<?php\nclass C { protected const string B = 'x'; }\necho C::B;\n";
        let server = test_server(text);
        let offset = text.find("C::B").unwrap() + 3;
        let position = server
            .position(std::path::Path::new("/virtual/hover.php"), offset as u32)
            .unwrap();
        let value = hover_text(&server, offset, position);
        assert!(value.contains("protected const string B"), "{value}");
        assert!(!value.contains("const const"), "{value}");
    }

    #[test]
    fn builtin_member_manual_uses_the_declaring_class() {
        let server = test_server("<?php class Items extends ArrayIterator {}");
        let builtin = builtins::Catalog::default().class("ArrayIterator").unwrap();
        let member = builtins::member(builtin, builtins::MemberKind::Method, "current").unwrap();
        let hover = builtin_member_entry(&server, "Items", member).render();
        assert!(
            hover.contains("pattern=ArrayIterator%3A%3Acurrent"),
            "{hover}"
        );
    }

    #[test]
    fn hover_builtin_function() {
        let text = "<?php\nstrlen('x');\n";
        let server = test_server(text);
        let offset = text.find("strlen").unwrap();
        let position = server
            .position(std::path::Path::new("/virtual/hover.php"), offset as u32)
            .unwrap();
        let value = hover_text(&server, offset, position);
        assert!(value.contains("strlen"), "{value}");
        assert!(value.contains("function strlen"), "{value}");
        assert!(
            value.contains("[PHP manual](https://www.php.net/manual/en/function.strlen.php)"),
            "{value}"
        );
    }

    #[test]
    fn hover_variable_reports_binding_kind() {
        let text = "<?php\nfunction f(Service $service) {\n    $service->run();\n}\n";
        let server = test_server(text);
        let offset = text.find("$service->").unwrap();
        let position = server
            .position(std::path::Path::new("/virtual/hover.php"), offset as u32)
            .unwrap();
        let value = hover_text(&server, offset, position);
        assert!(value.contains("parameter"), "{value}");
        assert!(value.contains("Service $service"), "{value}");
    }

    #[test]
    fn hover_unknown_is_null() {
        let text = "<?php\n$value = 1;\n";
        let server = test_server(text);
        let path = std::path::PathBuf::from("/virtual/hover.php");
        let position = Position::new(0, 0);
        assert!(hover(&server, &path, position).is_none());
    }

    #[test]
    fn keyword_hover() {
        let entry = keyword_entry("function").expect("keyword");
        assert!(entry.render().contains("declaration"));
        assert!(keyword_entry("not_a_keyword").is_none());
    }
}
