//! Position lookups and symbol resolution shared by the feature modules.

use std::path::Path;

use lsp_types::{Position, Range};
use php_ast::{Name, NameKind, Span, UseKind};
use php_lexer::{Token, TokenKind as K};

use crate::analysis::builtins::{self, BuiltinMember};
use crate::analysis::index::DeclLocation;
use crate::analysis::resolve::{NsContext, binding_scope};
use crate::analysis::types;
use crate::analysis::{
    CallSite, Decl, DeclKind, FileAnalysis, MemberKind, MemberRef, NameRef, Receiver, RefKind,
    VarOccurrence,
};
use crate::server::Server;

/// The byte offset of `position` in an open document.
pub fn offset(server: &Server, path: &Path, position: Position) -> Option<usize> {
    server
        .documents
        .get(path)
        .map(|document| document.offset(position))
}

pub fn position(server: &Server, path: &Path, offset: usize) -> Option<Position> {
    server
        .documents
        .get(path)
        .map(|document| document.position(offset))
}

pub fn range(server: &Server, path: &Path, span: Span) -> Range {
    server.range(path, span.start, span.end)
}

/// A non-trivia token under the cursor.
pub struct Word {
    pub span: Span,
    pub text: String,
}

pub fn word_at(server: &Server, path: &Path, offset: usize) -> Option<Word> {
    let analysis = server.analyses.get(path)?;
    let mut fallback = None;
    for token in &analysis.tokens {
        if token.is_trivia() {
            continue;
        }
        if token.start <= offset && offset < token.end {
            return Some(Word {
                span: Span {
                    start: token.start as u32,
                    end: token.end as u32,
                },
                text: String::from_utf8_lossy(
                    token.text(server.documents.get(path)?.text.as_bytes()),
                )
                .into_owned(),
            });
        }
        if token.end == offset {
            fallback = Some(Word {
                span: Span {
                    start: token.start as u32,
                    end: token.end as u32,
                },
                text: String::from_utf8_lossy(
                    token.text(server.documents.get(path)?.text.as_bytes()),
                )
                .into_owned(),
            });
        }
    }
    fallback
}

pub fn contains(span: Span, offset: usize) -> bool {
    span.start as usize <= offset && offset < span.end as usize
}

pub fn decl_at(analysis: &FileAnalysis, offset: usize) -> Option<usize> {
    analysis
        .decls
        .iter()
        .position(|decl| contains(decl.name_span, offset))
}

pub fn var_span(span: Span) -> Span {
    Span {
        start: span.start + 1,
        end: span.end,
    }
}

pub fn name_ref_at(analysis: &FileAnalysis, offset: usize) -> Option<&NameRef> {
    analysis
        .name_refs
        .iter()
        .find(|reference| contains(reference.name.span, offset))
}

pub fn member_ref_at(analysis: &FileAnalysis, offset: usize) -> Option<&MemberRef> {
    analysis
        .member_refs
        .iter()
        .find(|reference| contains(reference.span, offset))
}

pub fn var_at(analysis: &FileAnalysis, offset: usize) -> Option<&VarOccurrence> {
    analysis.vars.iter().find(|var| {
        let span = var_span(var.span);
        contains(span, offset)
    })
}

pub fn call_at(analysis: &FileAnalysis, offset: usize) -> Option<&CallSite> {
    analysis
        .calls
        .iter()
        .find(|call| contains(call.span, offset))
}

pub fn scope_of(analysis: &FileAnalysis, offset: usize) -> usize {
    var_at(analysis, offset).map(|var| var.scope).unwrap_or(0)
}

pub fn binding_for(analysis: &FileAnalysis, offset: usize, name: &str) -> Option<usize> {
    let var = var_at(analysis, offset)?;
    Some(binding_scope(&analysis.scopes, var.scope, name))
}

/// The declaration a written class reference resolves to.
pub fn class_target(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &Name,
    ctx: u32,
) -> Option<DeclLocation> {
    let context = analysis.contexts.get(ctx as usize)?;
    let fqn = context.class_name(reference);
    server.index.class_decls(&fqn).into_iter().next()
}

pub fn function_target(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &Name,
    ctx: u32,
) -> Option<DeclLocation> {
    let context = analysis.contexts.get(ctx as usize)?;
    for fqn in context.function_candidates(reference) {
        if let Some(location) = server.index.function_decls(&fqn).into_iter().next() {
            return Some(location);
        }
    }
    None
}

pub fn const_target(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &Name,
    ctx: u32,
) -> Option<DeclLocation> {
    let context = analysis.contexts.get(ctx as usize)?;
    for fqn in context.const_candidates(reference) {
        if let Some(location) = server.index.constant_decls(&fqn).into_iter().next() {
            return Some(location);
        }
    }
    None
}

pub fn name_ref_target(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &NameRef,
) -> Option<DeclLocation> {
    match reference.kind {
        RefKind::Class => class_target(server, analysis, &reference.name, reference.ctx),
        RefKind::Function => function_target(server, analysis, &reference.name, reference.ctx),
        RefKind::Const => const_target(server, analysis, &reference.name, reference.ctx),
    }
}

pub enum MemberTarget {
    Project(DeclLocation),
    Builtin(&'static BuiltinMember),
}

/// Resolves `class::name`, walking parents and traits.
pub fn member_target(
    server: &Server,
    class: &str,
    kind: MemberKind,
    name: &str,
) -> Option<MemberTarget> {
    let mut hierarchy = vec![class.to_lowercase()];
    for ancestor in server.index.ancestors(&hierarchy[0]) {
        if !hierarchy.contains(&ancestor) {
            hierarchy.push(ancestor);
        }
    }
    let mut index = 0;
    while index < hierarchy.len() {
        let class = hierarchy[index].clone();
        for used in server.index.traits(&class) {
            if !hierarchy.contains(&used) {
                hierarchy.push(used);
            }
        }
        index += 1;
    }
    for class in &hierarchy {
        if let Some(location) = server
            .index
            .member_decls(class, kind, name)
            .into_iter()
            .next()
        {
            return Some(MemberTarget::Project(location));
        }
        let builtin_kind = match kind {
            MemberKind::Method => builtins::MemberKind::Method,
            MemberKind::Property => builtins::MemberKind::Property,
            MemberKind::ClassConst => builtins::MemberKind::Const,
        };
        if let Some(builtin) =
            builtins::class(class).and_then(|builtin| builtins::member(builtin, builtin_kind, name))
        {
            return Some(MemberTarget::Builtin(builtin));
        }
    }
    None
}

pub fn receiver_class(
    server: &Server,
    analysis: &FileAnalysis,
    receiver: &Receiver,
    enclosing_class: Option<&str>,
    function: Option<usize>,
) -> Option<String> {
    receiver_class_at(
        server,
        analysis,
        receiver,
        enclosing_class,
        function,
        u32::MAX,
    )
}

/// As [`receiver_class`], but a variable takes the type assigned before `at`,
/// so `$x->run(); $x = new Other;` resolves against the first class.
pub fn receiver_class_at(
    server: &Server,
    analysis: &FileAnalysis,
    receiver: &Receiver,
    enclosing_class: Option<&str>,
    function: Option<usize>,
    at: u32,
) -> Option<String> {
    match receiver {
        Receiver::Parent => {
            let child = enclosing_class?.to_lowercase();
            server.index.parents(&child).into_iter().next()
        }
        Receiver::Class(class) | Receiver::New(class) => Some(class.clone()),
        Receiver::This | Receiver::SelfType => enclosing_class.map(str::to_owned),
        Receiver::Var(var) => types::infer_var_class_at(analysis, function, var, at),
        Receiver::Unknown => None,
    }
}

pub fn member_target_for_ref(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &MemberRef,
) -> Option<MemberTarget> {
    let class = receiver_class(
        server,
        analysis,
        &reference.receiver,
        reference.enclosing_class.as_deref(),
        reference.enclosing,
    )?;
    member_target(server, &class, reference.kind, &reference.name)
}

pub fn decl<'a>(server: &'a Server, location: &DeclLocation) -> Option<&'a Decl> {
    server.index.decl(location)
}

pub fn decl_name_range(server: &Server, location: &DeclLocation) -> Option<Range> {
    let decl = server.index.decl(location)?;
    Some(range(server, &location.path, decl.name_span))
}

// ---------------------------------------------------------------------------
// Token-level fallbacks
//
// While a document is being typed it usually does not parse, and `analyze`
// then has no symbols. These helpers recover the few facts completion and
// signature help need straight from the token stream.

pub(crate) fn next_significant(tokens: &[Token], mut index: usize) -> Option<usize> {
    while index < tokens.len() {
        if !tokens[index].is_trivia() {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn previous_significant(tokens: &[Token], index: usize) -> Option<usize> {
    (0..index).rev().find(|&i| !tokens[i].is_trivia())
}

pub(crate) fn is_name_token(kind: K) -> bool {
    matches!(
        kind,
        K::String | K::NameQualified | K::NameFullyQualified | K::NameRelative
    )
}

pub(crate) fn token_text<'a>(token: &Token, text: &'a str) -> &'a str {
    std::str::from_utf8(token.text(text.as_bytes())).unwrap_or("")
}

pub fn name_of(written: &str) -> Name {
    let span = Span::default();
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

/// Reads a (possibly qualified) name starting at `start`; returns it with the
/// index of the token that ended it.
fn name_run(tokens: &[Token], text: &str, start: usize) -> (String, usize) {
    let mut name = String::new();
    let mut index = start;
    while let Some(i) = next_significant(tokens, index) {
        let token = &tokens[i];
        if is_name_token(token.kind) {
            name.push_str(token_text(token, text));
        } else if token.kind == K::Char(b'\\') {
            name.push('\\');
        } else {
            return (name, i);
        }
        index = i + 1;
    }
    (name, index)
}

/// The namespace and imports in force at `offset`, rebuilt from tokens.
pub fn token_context(tokens: &[Token], text: &str, offset: usize) -> NsContext {
    let mut context = NsContext::new(String::new());
    let mut namespace_depth = 0usize;
    let mut depth = 0usize;
    let mut index = 0;
    while let Some(i) = next_significant(tokens, index) {
        let token = &tokens[i];
        index = i + 1;
        if token.start as usize >= offset {
            break;
        }
        match token.kind {
            K::Char(b'{') | K::CurlyOpen | K::DollarOpenCurlyBraces => depth += 1,
            K::Char(b'}') => depth = depth.saturating_sub(1),
            K::Namespace if depth == 0 || depth == namespace_depth => {
                let (name, next) = name_run(tokens, text, i + 1);
                context = NsContext::new(name);
                let braced = tokens.get(next).map(|token| token.kind) == Some(K::Char(b'{'));
                namespace_depth = if braced { depth + 1 } else { depth };
            }
            // A trait `use` inside a class body sits deeper than the namespace.
            K::Use if depth == namespace_depth => {
                index = use_statement(tokens, text, i + 1, &mut context);
            }
            _ => {}
        }
    }
    context
}

fn use_statement(tokens: &[Token], text: &str, start: usize, context: &mut NsContext) -> usize {
    let mut index = next_significant(tokens, start).unwrap_or(tokens.len());
    let kind = match tokens.get(index).map(|token| token.kind) {
        Some(K::Function) => {
            index += 1;
            UseKind::Function
        }
        Some(K::Const) => {
            index += 1;
            UseKind::Const
        }
        _ => UseKind::Class,
    };
    let (name, terminator) = name_run(tokens, text, index);
    index = terminator;
    // Group imports (`use A\{B, C};`) need bracket handling; skip them.
    let group = tokens.get(index).map(|token| token.kind) == Some(K::Char(b'{'));
    if !group && !name.is_empty() {
        let mut alias = None;
        if tokens.get(index).map(|token| token.kind) == Some(K::As) {
            let (written, next) = name_run(tokens, text, index + 1);
            alias = Some(written);
            index = next;
        }
        let alias = alias.filter(|written| !written.is_empty());
        let fqn = name.trim_end_matches('\\').to_owned();
        context.add_import(kind, fqn, alias.as_deref());
    }
    while let Some(i) = next_significant(tokens, index) {
        index = i + 1;
        if tokens[i].kind == K::Char(b';') {
            break;
        }
    }
    index
}

/// Resolved name of the class-like body containing `offset`.
pub fn token_class(tokens: &[Token], text: &str, offset: usize) -> Option<String> {
    let context = token_context(tokens, text, offset);
    let mut stack: Vec<Option<String>> = Vec::new();
    let mut pending = None;
    let mut index = 0;
    while let Some(i) = next_significant(tokens, index) {
        let token = &tokens[i];
        index = i + 1;
        if token.start as usize >= offset {
            break;
        }
        match token.kind {
            K::Class | K::Trait | K::Interface | K::Enum => {
                let access = previous_significant(tokens, i)
                    .is_some_and(|p| matches!(tokens[p].kind, K::New | K::PaamayimNekudotayim));
                if access {
                    pending = None;
                    continue;
                }
                let (written, _) = name_run(tokens, text, i + 1);
                pending = (!written.is_empty()).then(|| context.class_name(&name_of(&written)));
            }
            K::Char(b'{') | K::CurlyOpen | K::DollarOpenCurlyBraces => stack.push(pending.take()),
            K::Char(b'}') => {
                stack.pop();
            }
            _ => {}
        }
    }
    stack.iter().rev().flatten().next().cloned()
}

/// Class of `$var` as inferred from an earlier `new` or a parameter type.
pub fn token_var_class(tokens: &[Token], text: &str, before: usize, var: &str) -> Option<String> {
    let context = token_context(tokens, text, before);
    let mut class = None;
    let mut index = 0;
    while let Some(i) = next_significant(tokens, index) {
        let token = &tokens[i];
        index = i + 1;
        if token.start as usize >= before {
            break;
        }
        if token.kind != K::Variable || token_text(token, text).trim_start_matches('$') != var {
            continue;
        }
        let Some(next) = next_significant(tokens, i + 1) else {
            continue;
        };
        if tokens[next].kind == K::Char(b'=') {
            if let Some(value) = next_significant(tokens, next + 1) {
                if tokens[value].kind == K::New {
                    let (written, _) = name_run(tokens, text, value + 1);
                    if !written.is_empty() {
                        class = Some(context.class_name(&name_of(&written)));
                    }
                }
            }
            continue;
        }
        // `Type $var` in a parameter list.
        let Some(previous) = previous_significant(tokens, i) else {
            continue;
        };
        let boundary = previous_significant(tokens, previous)
            .map(|b| tokens[b].kind)
            .and_then(|kind| match kind {
                K::Char(b'(') | K::Char(b',') | K::Char(b'?') => Some(()),
                _ => None,
            });
        if boundary.is_some() && is_name_token(tokens[previous].kind) {
            if let Some(found) =
                types::class_from_type_text(token_text(&tokens[previous], text), &context)
            {
                class = Some(found);
            }
        }
    }
    class
}

/// Class of the receiver immediately before a `->` / `?->` operator.
pub fn token_receiver(tokens: &[Token], text: &str, op_index: usize) -> Option<String> {
    let receiver = previous_significant(tokens, op_index)?;
    let token = tokens[receiver];
    match token.kind {
        K::Variable => {
            let name = token_text(&token, text).trim_start_matches('$');
            if name.eq_ignore_ascii_case("this") {
                token_class(tokens, text, token.start)
            } else {
                token_var_class(tokens, text, token.start, name)
            }
        }
        // `new Foo()->`
        K::Char(b')') => {
            let open = matching_open_paren(tokens, receiver)?;
            let callee = previous_significant(tokens, open)?;
            if tokens[callee].kind != K::New {
                return None;
            }
            let (written, _) = name_run(tokens, text, callee + 1);
            if written.is_empty() {
                return None;
            }
            let context = token_context(tokens, text, token.start);
            Some(context.class_name(&name_of(&written)))
        }
        kind if is_name_token(kind) => {
            let context = token_context(tokens, text, token.start);
            Some(context.class_name(&name_of(token_text(&token, text))))
        }
        _ => None,
    }
}

/// Class of the receiver immediately before a `::` operator.
pub fn token_static_receiver(tokens: &[Token], text: &str, op_index: usize) -> Option<String> {
    let receiver = previous_significant(tokens, op_index)?;
    let token = tokens[receiver];
    let written = token_text(&token, text);
    match written.to_lowercase().as_str() {
        "self" | "static" => token_class(tokens, text, token.start),
        "parent" => None,
        _ if is_name_token(token.kind) => {
            let context = token_context(tokens, text, token.start);
            Some(context.class_name(&name_of(written)))
        }
        _ => None,
    }
}

/// Methods, properties and constants declared in the token stream for `class`
/// (lowercase FQN).
pub fn token_members(tokens: &[Token], text: &str, class: &str) -> Vec<(DeclKind, String)> {
    let mut members = Vec::new();
    let mut index = 0;
    while let Some(i) = next_significant(tokens, index) {
        let token = &tokens[i];
        index = i + 1;
        if !matches!(token.kind, K::Class | K::Trait | K::Interface | K::Enum) {
            continue;
        }
        if previous_significant(tokens, i)
            .is_some_and(|p| matches!(tokens[p].kind, K::New | K::PaamayimNekudotayim))
        {
            continue;
        }
        let (written, _) = name_run(tokens, text, i + 1);
        if written.is_empty() {
            continue;
        }
        let context = token_context(tokens, text, token.start);
        if context.class_name(&name_of(&written)).to_lowercase() != class {
            continue;
        }
        let Some(body) = (i + 1..tokens.len())
            .find(|&j| !tokens[j].is_trivia() && tokens[j].kind == K::Char(b'{'))
        else {
            continue;
        };
        collect_members(tokens, text, body, &mut members);
    }
    members
}

fn collect_members(tokens: &[Token], text: &str, body: usize, out: &mut Vec<(DeclKind, String)>) {
    let mut depth = 0usize;
    let mut index = body;
    while let Some(i) = next_significant(tokens, index) {
        index = i + 1;
        let token = &tokens[i];
        match token.kind {
            K::Char(b'{') | K::CurlyOpen | K::DollarOpenCurlyBraces => {
                depth += 1;
                continue;
            }
            K::Char(b'}') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return;
                }
                continue;
            }
            _ => {}
        }
        if depth != 1 {
            continue;
        }
        match token.kind {
            K::Function => {
                let mut next = next_significant(tokens, i + 1).unwrap_or(tokens.len());
                if tokens.get(next).map(|token| token.kind) == Some(K::Char(b'&')) {
                    next = next_significant(tokens, next + 1).unwrap_or(tokens.len());
                }
                if let Some(name) = tokens.get(next).filter(|token| is_name_token(token.kind)) {
                    let written = token_text(name, text);
                    if !written.is_empty() {
                        out.push((DeclKind::Method, written.to_owned()));
                    }
                }
            }
            K::Const => {
                if let Some(name) = last_name_before_equals(tokens, text, i + 1) {
                    out.push((DeclKind::ClassConst, name));
                }
            }
            K::Case => {
                if let Some(next) = next_significant(tokens, i + 1) {
                    if is_name_token(tokens[next].kind) {
                        out.push((
                            DeclKind::EnumCase,
                            token_text(&tokens[next], text).to_owned(),
                        ));
                    }
                }
            }
            K::Variable => {
                let followed = next_significant(tokens, i + 1)
                    .map(|next| tokens[next].kind)
                    .is_some_and(|kind| {
                        matches!(
                            kind,
                            K::Char(b';') | K::Char(b'=') | K::Char(b',') | K::Char(b'{')
                        )
                    });
                if followed {
                    let name = token_text(token, text).trim_start_matches('$');
                    if !name.is_empty() {
                        out.push((DeclKind::Property, name.to_owned()));
                    }
                }
            }
            _ => {}
        }
    }
}

/// The last name token before `=` / `;`, skipping a `const` type (`const int X`).
fn last_name_before_equals(tokens: &[Token], text: &str, start: usize) -> Option<String> {
    let mut last = None;
    let mut index = start;
    while let Some(i) = next_significant(tokens, index) {
        index = i + 1;
        match tokens[i].kind {
            K::Char(b'=') | K::Char(b';') | K::Char(b'}') => break,
            kind if is_name_token(kind) => last = Some(token_text(&tokens[i], text).to_owned()),
            _ => {}
        }
    }
    last
}

pub fn matching_open_paren(tokens: &[Token], close_index: usize) -> Option<usize> {
    let mut depth = 0i32;
    for index in (0..=close_index).rev() {
        let token = &tokens[index];
        if token.is_trivia() {
            continue;
        }
        match token.kind {
            K::Char(b')') => depth += 1,
            K::Char(b'(') => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// Splits an identifier at the cursor from its surrounding text.
pub fn word_prefix(text: &str, offset: usize) -> &str {
    let bytes = text.as_bytes();
    let mut start = offset.min(bytes.len());
    while start > 0
        && (bytes[start - 1].is_ascii_alphanumeric()
            || bytes[start - 1] == b'_'
            || bytes[start - 1] == b'\\')
    {
        start -= 1;
    }
    &text[start..offset.min(text.len())]
}

/// Camel/underscore-case match: `gFB` matches `getFooBar`, `uc` matches
/// `UserController`. `prefix` is already lowercase.
pub(crate) fn initials_match(prefix: &str, label: &str) -> bool {
    let mut initials = String::new();
    let mut previous_lower = false;
    let mut after_separator = false;
    for (index, character) in label.chars().enumerate() {
        let boundary =
            index == 0 || after_separator || (previous_lower && character.is_uppercase());
        if boundary && character.is_alphanumeric() {
            initials.extend(character.to_lowercase());
        }
        after_separator = matches!(character, '_' | '$');
        previous_lower = character.is_lowercase() || character.is_ascii_digit();
    }
    let mut wanted = prefix.chars();
    let Some(mut next) = wanted.next() else {
        return true;
    };
    for character in initials.chars() {
        if character == next {
            match wanted.next() {
                Some(character) => next = character,
                None => return true,
            }
        }
    }
    false
}
