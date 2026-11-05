//! `textDocument/completion` and `completionItem/resolve`.
//!
//! Completion is token driven: the token before the typed word selects the
//! context (members, a class name, variables or the general symbol pool).

use std::collections::HashSet;
use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionList, CompletionParams, CompletionTextEdit,
    Documentation, Position, Range, TextEdit, request as r,
};
use php_ast::{Name, NameKind, Span};
use php_lexer::{Token, TokenKind as K};

use crate::analysis::builtins;
use crate::analysis::resolve;
use crate::analysis::types;
use crate::analysis::{CallSite, CallTarget, DeclKind, FileAnalysis, MemberKind};
use crate::document::Document;
use crate::features::hover::{self, enclosing_class_index, enclosing_function_index};
use crate::features::signature::innermost_open_paren;
use crate::features::util;
use crate::features::{null, ok, params};
use crate::server::Server;
use crate::uri;

/// Names without the leading `$`.
pub(crate) const SUPERGLOBALS: &[&str] = &[
    "GLOBALS",
    "_SERVER",
    "_GET",
    "_POST",
    "_FILES",
    "_COOKIE",
    "_SESSION",
    "_REQUEST",
    "_ENV",
    "argv",
    "argc",
    "http_response_header",
];

const MAX_ITEMS: usize = 5000;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::Completion::METHOD => {
            let Some(request_params) = params::<CompletionParams>(request) else {
                return Some(null(request));
            };
            let Some(path) = uri::to_path(&request_params.text_document_position.text_document.uri)
            else {
                return Some(null(request));
            };
            match completions(
                server,
                &path,
                request_params.text_document_position.position,
            ) {
                Some(items) => Some(ok(
                    request,
                    CompletionList {
                        is_incomplete: false,
                        items,
                    },
                )),
                None => Some(null(request)),
            }
        }
        // Everything needed for resolve is filled in at completion time.
        r::ResolveCompletionItem::METHOD => {
            let Some(item) = params::<CompletionItem>(request) else {
                return Some(null(request));
            };
            Some(ok(request, item))
        }
        _ => None,
    }
}

fn completions(server: &Server, path: &Path, position: Position) -> Option<Vec<CompletionItem>> {
    let analysis = server.analyses.get(path)?;
    let document = server.documents.get(path)?;
    let text = document.text.as_str();
    let offset = document.offset(position);
    let prefix = util::word_prefix(text, offset);
    let word_start = offset - prefix.len();

    // A variable name being typed, or a bare `$`, completes variables only.
    let cursor_variable = analysis
        .tokens
        .iter()
        .find(|token| !token.is_trivia() && token.start <= offset && offset <= token.end)
        .filter(|token| token.kind == K::Variable && offset > token.start);
    if let Some(token) = cursor_variable {
        let replace = replacement(document, token.start, offset);
        return Some(variable_items(analysis, offset, prefix, replace));
    }

    // At `Class::$` the word is empty and `word_start` is the `$` token's
    // start; use the cursor so the `$` itself is found as the previous token.
    let previous = previous_token_index(&analysis.tokens, word_start).or_else(|| {
        (word_start == offset)
            .then(|| previous_token_index(&analysis.tokens, offset))
            .flatten()
    });
    if let Some(index) = previous {
        if analysis.tokens[index].kind == K::Char(b'$') {
            // `Class::$` starts a static property, while a bare `$` in any
            // other position starts a local variable.
            let op = previous_token_index(&analysis.tokens, analysis.tokens[index].start)
                .filter(|before| analysis.tokens[*before].kind == K::PaamayimNekudotayim);
            if let Some(op) = op {
                // Replace the written `$` too: `Service::$ex` becomes
                // `Service::$exists`, not `Service::$$exists`.
                let replace = replacement(document, analysis.tokens[index].start, offset);
                let class = static_receiver(server, analysis, text, op, offset);
                return Some(class.map_or_else(Vec::new, |class| {
                    let mut items = member_items(server, &class, true, prefix, replace);
                    items.extend(token_member_items(
                        analysis, text, &class, true, prefix, replace,
                    ));
                    dollar_static_properties(&mut items);
                    items
                }));
            }
            let replace = replacement(document, analysis.tokens[index].start, offset);
            return Some(variable_items(analysis, offset, prefix, replace));
        }
    }

    let replace = replacement(document, word_start, offset);
    let previous_kind = previous.map(|index| analysis.tokens[index].kind);
    let mode = match previous_kind {
        Some(K::ObjectOperator) | Some(K::NullsafeObjectOperator) => Mode::Member,
        Some(K::PaamayimNekudotayim) => Mode::StaticMember,
        Some(K::New) | Some(K::Extends) | Some(K::Implements) | Some(K::Instanceof)
        | Some(K::Attribute) | Some(K::Public) | Some(K::Private) | Some(K::Protected)
        | Some(K::Readonly) | Some(K::Var) | Some(K::Char(b':')) | Some(K::Char(b'?'))
        | Some(K::Char(b'|')) | Some(K::Char(b'&')) => Mode::Class,
        Some(K::Use) => Mode::Use,
        Some(K::Char(b',')) | Some(K::Char(b'(')) => {
            if innermost_open_paren(&analysis.tokens, offset)
                .is_some_and(|open| is_parameter_paren(&analysis.tokens, open))
            {
                Mode::Class
            } else {
                Mode::General
            }
        }
        _ => Mode::General,
    };

    let mut items = match mode {
        Mode::Member => {
            let class =
                previous.and_then(|index| object_receiver(server, analysis, text, index, offset));
            match class {
                Some(class) => {
                    let mut items = member_items(server, &class, false, prefix, replace);
                    items.extend(token_member_items(
                        analysis, text, &class, false, prefix, replace,
                    ));
                    items
                }
                None => Vec::new(),
            }
        }
        Mode::StaticMember => {
            let class =
                previous.and_then(|index| static_receiver(server, analysis, text, index, offset));
            match class {
                Some(class) => {
                    let mut items = member_items(server, &class, true, prefix, replace);
                    items.extend(token_member_items(
                        analysis, text, &class, true, prefix, replace,
                    ));
                    items
                }
                None => Vec::new(),
            }
        }
        Mode::Class => {
            let imports = Imports::new(analysis, text, offset);
            class_items(server, document, Some(&imports), prefix, false, replace)
        }
        Mode::Use => class_items(server, document, None, prefix, true, replace),
        Mode::General => general_items(server, analysis, offset, prefix, replace),
    };
    items.truncate(MAX_ITEMS);
    Some(items)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Member,
    StaticMember,
    Class,
    Use,
    General,
}

fn replacement(document: &crate::document::Document, start: usize, end: usize) -> Range {
    Range::new(document.position(start), document.position(end))
}

fn previous_token_index(tokens: &[Token], before: usize) -> Option<usize> {
    tokens
        .iter()
        .rposition(|token| !token.is_trivia() && token.end <= before)
}

fn is_parameter_paren(tokens: &[Token], open: usize) -> bool {
    let Some(previous) = previous_token_index(tokens, tokens[open].start) else {
        return false;
    };
    if matches!(tokens[previous].kind, K::Function | K::Fn) {
        return true;
    }
    previous_token_index(tokens, tokens[previous].start)
        .is_some_and(|before| matches!(tokens[before].kind, K::Function | K::Fn))
}

fn item(
    label: String,
    kind: CompletionItemKind,
    detail: Option<String>,
    documentation: Option<String>,
    insert: String,
    replace: Range,
) -> CompletionItem {
    CompletionItem {
        label,
        kind: Some(kind),
        detail,
        documentation: documentation.map(Documentation::String),
        insert_text: Some(insert.clone()),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
            range: replace,
            new_text: insert,
        })),
        ..CompletionItem::default()
    }
}

fn variable_items(
    analysis: &FileAnalysis,
    offset: usize,
    prefix: &str,
    replace: Range,
) -> Vec<CompletionItem> {
    let visible = resolve::visible_vars(&analysis.scopes, util::scope_of(analysis, offset));
    let mut names: Vec<&str> = visible.iter().map(String::as_str).collect();
    names.extend(SUPERGLOBALS);
    let has_this = enclosing_class_index(analysis, offset).is_some();
    let prefix = prefix.to_lowercase();
    let mut items: Vec<CompletionItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for name in names {
        let label = format!("${name}");
        if !seen.insert(label.clone()) || !name.to_lowercase().starts_with(&prefix) {
            continue;
        }
        items.push(item(
            label.clone(),
            CompletionItemKind::VARIABLE,
            None,
            None,
            label,
            replace,
        ));
    }
    if has_this && "this".starts_with(&prefix) && seen.insert("$this".to_owned()) {
        items.push(item(
            "$this".to_owned(),
            CompletionItemKind::VARIABLE,
            None,
            None,
            "$this".to_owned(),
            replace,
        ));
    }
    items
}

fn general_items(
    server: &Server,
    analysis: &FileAnalysis,
    offset: usize,
    prefix: &str,
    replace: Range,
) -> Vec<CompletionItem> {
    let mut items: Vec<CompletionItem> = Vec::new();
    let mut seen: HashSet<(u8, String)> = HashSet::new();

    if util::scope_of(analysis, offset) != 0 {
        for name in resolve::visible_vars(&analysis.scopes, util::scope_of(analysis, offset)) {
            let key = (4, name.to_lowercase());
            if !seen.insert(key) || !matches_prefix(prefix, &name, &name) {
                continue;
            }
            let label = format!("${name}");
            items.push(item(
                label.clone(),
                CompletionItemKind::VARIABLE,
                None,
                None,
                label,
                replace,
            ));
        }
        for name in SUPERGLOBALS {
            let key = (4, name.to_lowercase());
            if !seen.insert(key) || !matches_prefix(prefix, name, name) {
                continue;
            }
            let label = format!("${name}");
            items.push(item(
                label.clone(),
                CompletionItemKind::VARIABLE,
                None,
                None,
                label,
                replace,
            ));
        }
    }

    for keyword in KEYWORDS {
        let key = (5, (*keyword).to_owned());
        if !seen.insert(key) || !matches_prefix(prefix, keyword, keyword) {
            continue;
        }
        items.push(item(
            (*keyword).to_owned(),
            CompletionItemKind::KEYWORD,
            Some("keyword".to_owned()),
            None,
            (*keyword).to_owned(),
            replace,
        ));
    }

    for file in server.index.files() {
        push_file_symbols(file, prefix, replace, &mut seen, &mut items);
    }
    // Classes go before the large function/constant tables so the item cap
    // never cuts them off.
    for class in builtins::classes() {
        let key = (2, class.fqn.to_lowercase());
        if !seen.insert(key) || !matches_prefix(prefix, class.name, class.fqn) {
            continue;
        }
        items.push(item(
            class.name.to_owned(),
            builtin_class_kind(class.kind),
            Some(class.fqn.to_owned()),
            None,
            class.name.to_owned(),
            replace,
        ));
    }
    for function in builtins::functions() {
        let key = (0, function.fqn.to_lowercase());
        if !seen.insert(key) || !matches_prefix(prefix, function.name, function.fqn) {
            continue;
        }
        items.push(item(
            function.name.to_owned(),
            CompletionItemKind::FUNCTION,
            Some(hover::builtin_function_detail(function)),
            function.doc.map(str::to_owned),
            function.name.to_owned(),
            replace,
        ));
    }
    for constant in builtins::constants() {
        let key = (1, constant.fqn.to_owned());
        if !seen.insert(key) || !matches_prefix(prefix, constant.name, constant.fqn) {
            continue;
        }
        items.push(item(
            constant.name.to_owned(),
            CompletionItemKind::CONSTANT,
            Some(constant.detail.to_owned()),
            constant.doc.map(str::to_owned),
            constant.name.to_owned(),
            replace,
        ));
    }
    items
}

fn push_file_symbols(
    file: &crate::analysis::index::FileIndex,
    prefix: &str,
    replace: Range,
    seen: &mut HashSet<(u8, String)>,
    items: &mut Vec<CompletionItem>,
) {
    for decl in &file.decls {
        match decl.kind {
            DeclKind::Function => {
                let key = (0, decl.fqn.to_lowercase());
                if !seen.insert(key) || !matches_prefix(prefix, &decl.name, &decl.fqn) {
                    continue;
                }
                items.push(item(
                    decl.name.clone(),
                    CompletionItemKind::FUNCTION,
                    Some(decl.detail.clone()),
                    decl.doc.clone(),
                    decl.name.clone(),
                    replace,
                ));
            }
            DeclKind::Constant => {
                let key = (1, decl.fqn.clone());
                if !seen.insert(key) || !matches_prefix(prefix, &decl.name, &decl.fqn) {
                    continue;
                }
                items.push(item(
                    decl.name.clone(),
                    CompletionItemKind::CONSTANT,
                    Some(decl.detail.clone()),
                    decl.doc.clone(),
                    decl.name.clone(),
                    replace,
                ));
            }
            kind if kind.is_class_like() => {
                let key = (2, decl.fqn.to_lowercase());
                if !seen.insert(key) || !matches_prefix(prefix, &decl.name, &decl.fqn) {
                    continue;
                }
                items.push(item(
                    decl.name.clone(),
                    class_kind(kind),
                    Some(decl.fqn.clone()),
                    decl.doc.clone(),
                    decl.name.clone(),
                    replace,
                ));
            }
            _ => {}
        }
    }
}

/// Import state at the completion site, used to keep an inserted short class
/// name resolvable.
struct Imports {
    namespace: String,
    /// `(lowercase alias, FQN)` from the file's top-level `use` statements.
    aliases: Vec<(String, String)>,
    /// Byte offset where a new `use` statement can be inserted.
    anchor: Option<usize>,
}

enum ClassInsertion {
    /// The short name already resolves here.
    Short,
    /// Insert the short name plus a `use` statement.
    Imported,
    /// Another class owns the short name; use the fully qualified form.
    Qualified,
}

impl Imports {
    fn new(analysis: &FileAnalysis, text: &str, offset: usize) -> Self {
        Self {
            namespace: util::token_context(&analysis.tokens, text, offset).namespace,
            aliases: super::code_actions::import_aliases(analysis, text, offset),
            anchor: super::code_actions::import_anchor(analysis, offset),
        }
    }

    fn insertion(&self, fqn: &str) -> ClassInsertion {
        let short = resolve::split_last(fqn).1;
        let class_namespace = fqn.rsplit_once('\\').map_or("", |(namespace, _)| namespace);
        // An import shadows the namespace rule, so consult aliases first.
        match self
            .aliases
            .iter()
            .find(|(alias, _)| alias.eq_ignore_ascii_case(short))
        {
            Some((_, imported)) if imported.eq_ignore_ascii_case(fqn) => ClassInsertion::Short,
            Some(_) => ClassInsertion::Qualified,
            None if class_namespace.eq_ignore_ascii_case(&self.namespace) => ClassInsertion::Short,
            None if self.anchor.is_some() => ClassInsertion::Imported,
            None => ClassInsertion::Qualified,
        }
    }
}

#[allow(clippy::too_many_arguments)] // a completion item needs every field
fn class_item(
    document: &Document,
    imports: Option<&Imports>,
    name: &str,
    fqn: &str,
    kind: CompletionItemKind,
    documentation: Option<String>,
    replace: Range,
    qualified: bool,
    namespaces: bool,
) -> CompletionItem {
    let (label, insert, additional_edits) = if namespaces {
        (fqn.to_owned(), fqn.to_owned(), None)
    } else if qualified {
        (fqn.to_owned(), format!("\\{fqn}"), None)
    } else {
        match imports.map(|imports| imports.insertion(fqn)) {
            Some(ClassInsertion::Imported) => {
                let edit = imports.and_then(|imports| imports.anchor).map(|anchor| {
                    vec![TextEdit {
                        range: Range::new(document.position(anchor), document.position(anchor)),
                        new_text: format!("\nuse {fqn};"),
                    }]
                });
                (name.to_owned(), name.to_owned(), edit)
            }
            Some(ClassInsertion::Qualified) => (fqn.to_owned(), format!("\\{fqn}"), None),
            Some(ClassInsertion::Short) | None => (name.to_owned(), name.to_owned(), None),
        }
    };
    let mut entry = item(
        label,
        kind,
        Some(fqn.to_owned()),
        documentation,
        insert,
        replace,
    );
    entry.additional_text_edits = additional_edits;
    entry
}

fn class_items(
    server: &Server,
    document: &Document,
    imports: Option<&Imports>,
    prefix: &str,
    namespaces: bool,
    replace: Range,
) -> Vec<CompletionItem> {
    let mut items: Vec<CompletionItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut prefixes: HashSet<String> = HashSet::new();
    let qualified = prefix.contains('\\');
    for file in server.index.files() {
        for decl in &file.decls {
            if !decl.kind.is_class_like() {
                continue;
            }
            if namespaces {
                collect_namespaces(&decl.fqn, &mut prefixes);
            }
            if !seen.insert(decl.fqn.to_lowercase())
                || !matches_prefix(prefix, &decl.name, &decl.fqn)
            {
                continue;
            }
            items.push(class_item(
                document,
                imports,
                &decl.name,
                &decl.fqn,
                class_kind(decl.kind),
                decl.doc.clone(),
                replace,
                qualified,
                namespaces,
            ));
        }
    }
    for class in builtins::classes() {
        if namespaces {
            collect_namespaces(class.fqn, &mut prefixes);
        }
        if !seen.insert(class.fqn.to_lowercase()) || !matches_prefix(prefix, class.name, class.fqn)
        {
            continue;
        }
        items.push(class_item(
            document,
            imports,
            class.name,
            class.fqn,
            builtin_class_kind(class.kind),
            None,
            replace,
            qualified,
            namespaces,
        ));
    }
    if namespaces {
        let mut sorted: Vec<String> = prefixes.into_iter().collect();
        sorted.sort();
        for namespace in sorted {
            if namespace.is_empty() || !matches_prefix(prefix, &namespace, &namespace) {
                continue;
            }
            items.push(item(
                namespace.clone(),
                CompletionItemKind::MODULE,
                Some("namespace".to_owned()),
                None,
                namespace,
                replace,
            ));
        }
    }
    items
}

fn collect_namespaces(fqn: &str, prefixes: &mut HashSet<String>) {
    let mut text = fqn;
    while let Some(index) = text.rfind('\\') {
        text = &text[..index];
        prefixes.insert(text.to_owned());
    }
}

fn class_kind(kind: DeclKind) -> CompletionItemKind {
    match kind {
        DeclKind::Interface | DeclKind::Trait => CompletionItemKind::INTERFACE,
        DeclKind::Enum => CompletionItemKind::ENUM,
        _ => CompletionItemKind::CLASS,
    }
}

fn builtin_class_kind(kind: &str) -> CompletionItemKind {
    match kind {
        "interface" | "trait" => CompletionItemKind::INTERFACE,
        "enum" => CompletionItemKind::ENUM,
        _ => CompletionItemKind::CLASS,
    }
}

/// `$receiver->` / `$receiver?->` receiver class.
fn object_receiver(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    op_index: usize,
    offset: usize,
) -> Option<String> {
    let known = (|| {
        let receiver = previous_token_index(&analysis.tokens, analysis.tokens[op_index].start)?;
        let token = analysis.tokens[receiver];
        match token.kind {
            K::Variable => {
                let name = std::str::from_utf8(token.text(text.as_bytes())).ok()?;
                let name = name.trim_start_matches('$');
                if name.eq_ignore_ascii_case("this") {
                    enclosing_class_index(analysis, offset)
                        .map(|index| analysis.decls[index].fqn.clone())
                } else {
                    types::infer_var_class(
                        analysis,
                        enclosing_function_index(analysis, offset),
                        name,
                    )
                }
            }
            K::Char(b')') => call_result_class(server, analysis, receiver),
            _ => None,
        }
    })();
    // An incomplete document has no symbols; recover the receiver from tokens.
    known.or_else(|| util::token_receiver(&analysis.tokens, text, op_index))
}

/// Class written before `::` (`Foo`, `self`, `static` or `parent`).
fn static_receiver(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    op_index: usize,
    offset: usize,
) -> Option<String> {
    let known = (|| {
        let receiver = previous_token_index(&analysis.tokens, analysis.tokens[op_index].start)?;
        let token = analysis.tokens[receiver];
        let written = std::str::from_utf8(token.text(text.as_bytes())).ok()?;
        let written = written.trim();
        match written.to_lowercase().as_str() {
            "self" | "static" => enclosing_class_index(analysis, offset)
                .map(|index| analysis.decls[index].fqn.clone()),
            "parent" => {
                let index = enclosing_class_index(analysis, offset)?;
                let child = analysis.decls[index].fqn.to_lowercase();
                server.index.parents(&child).into_iter().next()
            }
            _ => match token.kind {
                K::String | K::NameQualified | K::NameFullyQualified | K::NameRelative => {
                    let name = name_from_token(written, &token);
                    let ctx = context_at(analysis, offset);
                    Some(analysis.contexts.get(ctx)?.class_name(&name))
                }
                _ => None,
            },
        }
    })();
    known.or_else(|| util::token_static_receiver(&analysis.tokens, text, op_index))
}

/// Return class of a completed call ending at the `)` at `close_index`.
fn call_result_class(
    server: &Server,
    analysis: &FileAnalysis,
    close_index: usize,
) -> Option<String> {
    let open = util::matching_open_paren(&analysis.tokens, close_index)?;
    let callee = previous_token_index(&analysis.tokens, analysis.tokens[open].start)?;
    let token = analysis.tokens[callee];
    let call = analysis.calls.iter().find(|call| {
        call.span.start as usize == token.start && call.span.end as usize == token.end
    })?;
    if let CallTarget::Constructor { class } = &call.target {
        return Some(class.clone());
    }
    call_return_class(server, analysis, call)
}

/// Members of a class declared in an incomplete document, straight from tokens.
/// A parsed document already has them in the index.
fn token_member_items(
    analysis: &FileAnalysis,
    text: &str,
    class: &str,
    static_context: bool,
    prefix: &str,
    replace: Range,
) -> Vec<CompletionItem> {
    if !analysis.decls.is_empty() {
        return Vec::new();
    }
    let mut seen: HashSet<(u8, String)> = HashSet::new();
    util::token_members(&analysis.tokens, text, &class.to_lowercase())
        .into_iter()
        .filter_map(|(kind, name)| {
            let kind = member_decl_kind(kind, static_context)?;
            if !seen.insert(member_key(kind, &name)) || !matches_prefix(prefix, &name, &name) {
                return None;
            }
            Some(item(
                name.clone(),
                completion_kind(kind),
                None,
                None,
                name,
                replace,
            ))
        })
        .collect()
}

fn call_return_class(server: &Server, analysis: &FileAnalysis, call: &CallSite) -> Option<String> {
    let (return_type, ctx) = match &call.target {
        CallTarget::Function(name) => {
            let context = analysis.contexts.get(call.ctx as usize)?;
            let mut found = None;
            for candidate in context.function_candidates(name) {
                if let Some(location) = server.index.function_decls(&candidate).into_iter().next() {
                    let decl = server.index.decl(&location)?;
                    found = Some((decl.return_type.clone()?, decl.ctx));
                    break;
                }
                if let Some(function) = builtins::function(&candidate) {
                    found = Some((function.return_type?.to_owned(), call.ctx));
                    break;
                }
            }
            found?
        }
        CallTarget::Method { receiver, name } => {
            let enclosing_class = analysis
                .member_refs
                .iter()
                .find(|reference| reference.span == call.span)
                .and_then(|reference| reference.enclosing_class.as_deref());
            let class =
                util::receiver_class(server, analysis, receiver, enclosing_class, call.enclosing)?;
            match util::member_target(server, &class, MemberKind::Method, name)? {
                util::MemberTarget::Project(location) => {
                    let decl = util::decl(server, &location)?;
                    (decl.return_type.clone()?, decl.ctx)
                }
                util::MemberTarget::Builtin(member) => (member.return_type?.to_owned(), call.ctx),
            }
        }
        CallTarget::Constructor { .. } => return None,
    };
    let context = analysis.contexts.get(ctx as usize)?;
    types::class_from_type_text(&return_type, context)
}

fn name_from_token(written: &str, token: &Token) -> Name {
    let span = Span {
        start: token.start as u32,
        end: token.end as u32,
    };
    if let Some(rest) = written.strip_prefix("namespace\\") {
        Name {
            kind: NameKind::Relative,
            text: rest.as_bytes().to_vec(),
            span,
        }
    } else if let Some(rest) = written.strip_prefix('\\') {
        Name {
            kind: NameKind::FullyQualified,
            text: rest.as_bytes().to_vec(),
            span,
        }
    } else {
        Name {
            kind: NameKind::Unqualified,
            text: written.as_bytes().to_vec(),
            span,
        }
    }
}

/// Namespace context of the nearest declaration or reference before `offset`.
fn context_at(analysis: &FileAnalysis, offset: usize) -> usize {
    let mut best: Option<(usize, usize)> = None;
    for decl in &analysis.decls {
        let start = decl.span.start as usize;
        if start <= offset && best.is_none_or(|(best, _)| start >= best) {
            best = Some((start, decl.ctx as usize));
        }
    }
    for reference in &analysis.name_refs {
        let start = reference.name.span.start as usize;
        if start <= offset && best.is_none_or(|(best, _)| start >= best) {
            best = Some((start, reference.ctx as usize));
        }
    }
    best.map(|(_, ctx)| ctx).unwrap_or(0)
}

fn member_items(
    server: &Server,
    class: &str,
    static_context: bool,
    prefix: &str,
    replace: Range,
) -> Vec<CompletionItem> {
    let class = class.to_lowercase();
    let mut hierarchy = vec![class.clone()];
    for ancestor in server.index.ancestors(&class) {
        if !hierarchy.contains(&ancestor) {
            hierarchy.push(ancestor);
        }
    }
    let mut index = 0;
    while index < hierarchy.len() {
        let current = hierarchy[index].clone();
        for used in server.index.traits(&current) {
            if !hierarchy.contains(&used) {
                hierarchy.push(used);
            }
        }
        index += 1;
    }

    let mut items: Vec<CompletionItem> = Vec::new();
    let mut seen: HashSet<(u8, String)> = HashSet::new();
    for current in &hierarchy {
        for file in server.index.files() {
            for decl in &file.decls {
                if decl.container.as_deref() != Some(current.as_str()) {
                    continue;
                }
                let Some(kind) = member_decl_kind(decl.kind, static_context) else {
                    continue;
                };
                if seen.insert(member_key(kind, &decl.name))
                    && matches_prefix(prefix, &decl.name, &decl.name)
                {
                    items.push(item(
                        decl.name.clone(),
                        completion_kind(kind),
                        Some(decl.detail.clone()),
                        decl.doc.clone(),
                        decl.name.clone(),
                        replace,
                    ));
                }
            }
        }
        if let Some(builtin) = builtins::class(current) {
            for member in builtin.members {
                let Some(kind) = builtin_member_kind(member.kind, static_context) else {
                    continue;
                };
                if seen.insert(member_key(kind, member.name))
                    && matches_prefix(prefix, member.name, member.name)
                {
                    items.push(item(
                        member.name.to_owned(),
                        completion_kind(kind),
                        Some(member.detail.to_owned()),
                        member.doc.map(str::to_owned),
                        member.name.to_owned(),
                        replace,
                    ));
                }
            }
        }
    }
    items
}

/// A static property is written with `$`; constants and methods keep their
/// bare names. Completion after `Class::$` replaces the `$` as well.
fn dollar_static_properties(items: &mut [CompletionItem]) {
    for item in items {
        if item.kind != Some(CompletionItemKind::PROPERTY) {
            continue;
        }
        if let Some(insert) = &item.insert_text {
            item.insert_text = Some(format!("${insert}"));
        }
        if let Some(CompletionTextEdit::Edit(edit)) = &mut item.text_edit {
            edit.new_text = format!("${}", edit.new_text);
        }
    }
}

fn member_decl_kind(kind: DeclKind, static_context: bool) -> Option<MemberKind> {
    match kind {
        DeclKind::Method => Some(MemberKind::Method),
        DeclKind::Property => Some(MemberKind::Property),
        DeclKind::ClassConst | DeclKind::EnumCase if static_context => Some(MemberKind::ClassConst),
        _ => None,
    }
}

fn builtin_member_kind(kind: builtins::MemberKind, static_context: bool) -> Option<MemberKind> {
    match kind {
        builtins::MemberKind::Method => Some(MemberKind::Method),
        builtins::MemberKind::Property => Some(MemberKind::Property),
        builtins::MemberKind::Const if static_context => Some(MemberKind::ClassConst),
        builtins::MemberKind::EnumCase if static_context => Some(MemberKind::ClassConst),
        _ => None,
    }
}

fn completion_kind(kind: MemberKind) -> CompletionItemKind {
    match kind {
        MemberKind::Method => CompletionItemKind::METHOD,
        MemberKind::Property => CompletionItemKind::PROPERTY,
        MemberKind::ClassConst => CompletionItemKind::CONSTANT,
    }
}

fn member_key(kind: MemberKind, name: &str) -> (u8, String) {
    match kind {
        MemberKind::Method => (0, name.to_lowercase()),
        MemberKind::Property => (1, name.to_owned()),
        MemberKind::ClassConst => (2, name.to_owned()),
    }
}

/// Case-insensitive substring match over the short name and the FQN, plus
/// camel/underscore initials (`gFB` matches `getFooBar`).
fn matches_prefix(prefix: &str, label: &str, fqn: &str) -> bool {
    let prefix = prefix.trim_start_matches('\\').to_lowercase();
    if prefix.is_empty() {
        return true;
    }
    let trimmed = label.trim_start_matches(['$', '\\']);
    let label = trimmed.to_lowercase();
    let fqn = fqn.trim_start_matches('\\').to_lowercase();
    label.contains(&prefix) || fqn.contains(&prefix) || util::initials_match(&prefix, trimmed)
}

const KEYWORDS: &[&str] = &[
    "abstract",
    "and",
    "array",
    "as",
    "break",
    "callable",
    "case",
    "catch",
    "class",
    "clone",
    "const",
    "continue",
    "declare",
    "default",
    "do",
    "echo",
    "else",
    "elseif",
    "empty",
    "enddeclare",
    "endfor",
    "endforeach",
    "endif",
    "endswitch",
    "endwhile",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "fn",
    "for",
    "foreach",
    "function",
    "global",
    "goto",
    "if",
    "implements",
    "include",
    "include_once",
    "instanceof",
    "insteadof",
    "interface",
    "isset",
    "list",
    "match",
    "namespace",
    "new",
    "null",
    "or",
    "print",
    "private",
    "protected",
    "public",
    "readonly",
    "require",
    "require_once",
    "return",
    "static",
    "switch",
    "throw",
    "trait",
    "true",
    "try",
    "unset",
    "use",
    "var",
    "while",
    "xor",
    "yield",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::document::Document;
    use lsp_server::Connection;
    use std::path::PathBuf;

    fn test_server(text: &str) -> Server {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.open_document(PathBuf::from("/virtual/completion.php"), 1, text.to_owned());
        server
    }

    fn complete(server: &Server, text: &str, needle: &str, extra: usize) -> Vec<CompletionItem> {
        let path = PathBuf::from("/virtual/completion.php");
        let document = Document::new(path.clone(), 1, text.to_owned());
        let offset = text.find(needle).unwrap() + needle.len() + extra;
        completions(server, &path, document.position(offset)).unwrap_or_default()
    }

    fn labels(items: &[CompletionItem]) -> Vec<&str> {
        items.iter().map(|item| item.label.as_str()).collect()
    }

    #[test]
    fn member_completion_walks_parents_and_traits() {
        let text = "<?php\nclass Base { public function base(): void {} }\ntrait T { public function fromTrait(): void {} }\nclass Child extends Base { use T; public function own(): void {} }\n$c = new Child();\n$c->own();\n";
        let server = test_server(text);
        let items = complete(&server, text, "$c->", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"own"), "{labels:?}");
        assert!(labels.contains(&"base"), "{labels:?}");
        assert!(labels.contains(&"fromTrait"), "{labels:?}");
        assert_eq!(labels.iter().filter(|label| **label == "base").count(), 1);
    }

    #[test]
    fn member_completion_while_the_file_is_incomplete() {
        // No trailing statement: the file does not parse, so `analyze` has no
        // declarations and the members must come from the token stream.
        let text = "<?php\nclass T { public function run(): void {} public string $name; }\n$t = new T();\n$t->";
        let server = test_server(text);
        let items = complete(&server, text, "$t->", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"run"), "{labels:?}");
        assert!(labels.contains(&"name"), "{labels:?}");
    }

    #[test]
    fn static_member_completion_while_the_file_is_incomplete() {
        let text = "<?php\nclass T { public const KIND = 't'; public static function make(): void {} }\nT::";
        let server = test_server(text);
        let items = complete(&server, text, "T::", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"KIND"), "{labels:?}");
        assert!(labels.contains(&"make"), "{labels:?}");
    }

    #[test]
    fn member_completion_filters_by_typed_prefix() {
        let text = "<?php\nclass A { public function run(): void {} public function other(): void {} }\n$a = new A();\n$a->run();\n";
        let server = test_server(text);
        let items = complete(&server, text, "$a->ru", 0);
        assert_eq!(labels(&items), ["run"]);
    }

    #[test]
    fn builtin_member_completion() {
        let text = "<?php\n$e = new Exception('x');\n$e->getMessage();\n";
        let server = test_server(text);
        let items = complete(&server, text, "$e->", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"getMessage"), "{labels:?}");
    }

    #[test]
    fn variable_completion_after_dollar() {
        let text = "<?php\nfunction f() {\n    $alpha = 1;\n    $beta = 2;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "$bet", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"$beta"), "{labels:?}");
        assert!(!labels.contains(&"$alpha"), "{labels:?}");
    }

    #[test]
    fn general_completion_has_keywords_functions_and_classes() {
        let text = "<?php\nfunction localThing(): void {}\n";
        let server = test_server(text);
        let items = complete(&server, text, "}\n", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"class"), "{labels:?}");
        assert!(labels.contains(&"Closure"), "{labels:?}");
        assert!(labels.contains(&"localThing"), "{labels:?}");
    }

    #[test]
    fn type_completion_after_new() {
        let text = "<?php\nclass Widget {}\n$w = new Widget();\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Wid", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"Widget"), "{labels:?}");
    }

    #[test]
    fn static_property_completion_adds_the_dollar() {
        let text = "<?php\nclass Service { public static string $exists = 'x'; public const VALUE = 1; public static function ok(): void {} }\necho Service::$";
        let server = test_server(text);
        let items = complete(&server, text, "Service::$", 0);
        let property = items
            .iter()
            .find(|item| item.label == "exists")
            .unwrap_or_else(|| panic!("static property completion: {:?}", labels(&items)));
        assert_eq!(inserted(property), "$exists");
        let method = items.iter().find(|item| item.label == "ok").unwrap();
        assert_eq!(inserted(method), "ok");
    }

    #[test]
    fn resolve_returns_item_unchanged() {
        let item = item(
            "foo".to_owned(),
            CompletionItemKind::FUNCTION,
            Some("function foo()".to_owned()),
            None,
            "foo".to_owned(),
            Range::new(Position::new(0, 0), Position::new(0, 3)),
        );
        let value = serde_json::to_value(&item).unwrap();
        let parsed: CompletionItem = serde_json::from_value(value).unwrap();
        assert_eq!(parsed.label, "foo");
        assert_eq!(parsed.detail.as_deref(), Some("function foo()"));
    }

    #[test]
    fn prefix_matching() {
        assert!(matches_prefix("", "anything", "x\\anything"));
        assert!(matches_prefix("run", "run", "App\\run"));
        assert!(matches_prefix("App\\Us", "User", "App\\User"));
        assert!(!matches_prefix("zzz", "User", "App\\User"));
        // camel/underscore initials
        assert!(matches_prefix("gFB", "getFooBar", "X\\getFooBar"));
        assert!(matches_prefix(
            "uc",
            "UserController",
            "App\\UserController"
        ));
        assert!(matches_prefix("gfb", "get_foo_bar", "X\\get_foo_bar"));
        assert!(!matches_prefix("gBz", "getFooBar", "X\\getFooBar"));
    }

    fn inserted(item: &CompletionItem) -> &str {
        match item.text_edit.as_ref() {
            Some(CompletionTextEdit::Edit(edit)) => &edit.new_text,
            _ => item.insert_text.as_deref().unwrap_or_default(),
        }
    }

    #[test]
    fn class_completion_imports_from_another_namespace() {
        let text =
            "<?php\nnamespace Vendor { class Service {} }\nnamespace App {\n    $x = new Ser;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Ser", 0);
        let item = items
            .iter()
            .find(|item| item.label == "Service")
            .expect("Service completion");
        assert_eq!(inserted(item), "Service");
        let edits = item.additional_text_edits.as_ref().expect("import edit");
        assert_eq!(edits[0].new_text, "\nuse Vendor\\Service;");
        // Inserted inside the `namespace App {` block, not the first namespace.
        assert_eq!(edits[0].range.start.line, 2);
        assert!(edits[0].range.start == edits[0].range.end);
    }

    #[test]
    fn class_completion_imports_a_global_class_inside_a_namespace() {
        let text = "<?php\nnamespace App {\n    $x = new Exc;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Exc", 0);
        let item = items
            .iter()
            .find(|item| item.label == "Exception")
            .expect("Exception completion");
        let edits = item.additional_text_edits.as_ref().expect("import edit");
        assert_eq!(edits[0].new_text, "\nuse Exception;");
    }

    #[test]
    fn class_completion_keeps_same_namespace_names_short() {
        let text = "<?php\nnamespace App {\n    class Service {}\n    $x = new Ser;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Ser", 0);
        let item = items
            .iter()
            .find(|item| item.label == "Service")
            .expect("Service completion");
        assert_eq!(inserted(item), "Service");
        assert!(item.additional_text_edits.is_none());
    }

    #[test]
    fn class_completion_qualifies_when_the_short_name_is_taken() {
        let text = "<?php\nnamespace Vendor { class Service {} }\nnamespace App {\n    use Other\\Service;\n    $x = new Ser;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Ser", 0);
        let item = items
            .iter()
            .find(|item| item.label == "Vendor\\Service")
            .expect("qualified completion");
        assert_eq!(inserted(item), "\\Vendor\\Service");
        assert!(item.additional_text_edits.is_none());
    }

    #[test]
    fn class_completion_respects_an_existing_import() {
        let text = "<?php\nnamespace Vendor { class Service {} }\nnamespace App {\n    use Vendor\\Service;\n    $x = new Ser;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Ser", 0);
        let item = items
            .iter()
            .find(|item| item.label == "Service")
            .expect("Service completion");
        assert_eq!(inserted(item), "Service");
        assert!(item.additional_text_edits.is_none());
    }

    #[test]
    fn namespace_prefixes_are_derived() {
        let mut prefixes = HashSet::new();
        collect_namespaces("App\\Service\\Client", &mut prefixes);
        assert!(prefixes.contains("App"));
        assert!(prefixes.contains("App\\Service"));
        assert!(!prefixes.contains("App\\Service\\Client"));
    }

    #[test]
    fn call_result_receiver() {
        let text = "<?php\nclass Profile { public function save(): void {} }\nclass User { public function profile(): Profile {} }\n$user = new User();\n$user->profile()->save();\n";
        let server = test_server(text);
        let items = complete(&server, text, "$user->profile()->", 0);
        assert!(labels(&items).contains(&"save"), "{:?}", labels(&items));
    }

    #[test]
    fn import_insertion_respects_namespace_and_aliases() {
        let analyze = |source: &str| crate::analysis::analyze(source.as_bytes(), true);

        // A class in the cursor's own namespace needs no import.
        let source = "<?php\nnamespace App;\nnew Service();\n";
        let analysis = analyze(source);
        let offset = source.find("new Service").unwrap() + 4;
        assert!(matches!(
            Imports::new(&analysis, source, offset).insertion("App\\Service"),
            ClassInsertion::Short
        ));

        // An import in the same section shadows the namespace rule.
        let source = "<?php\nnamespace App;\nuse Other\\Service;\nnew Service();\n";
        let analysis = analyze(source);
        let offset = source.find("new Service").unwrap() + 4;
        assert!(matches!(
            Imports::new(&analysis, source, offset).insertion("App\\Service"),
            ClassInsertion::Qualified
        ));

        // An import from a sibling namespace section does not.
        let source = "<?php\nnamespace A;\nuse Other\\Service;\nnamespace B;\nnew Service();\n";
        let analysis = analyze(source);
        let offset = source.find("new Service").unwrap() + 4;
        assert!(matches!(
            Imports::new(&analysis, source, offset).insertion("Vendor\\Service"),
            ClassInsertion::Imported
        ));
    }

    #[test]
    fn new_receiver() {
        let text =
            "<?php\nclass Fresh { public function touch(): void {} }\nnew Fresh()->touch();\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Fresh()->", 0);
        assert!(labels(&items).contains(&"touch"), "{:?}", labels(&items));
    }
}
