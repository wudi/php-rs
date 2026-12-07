//! Position lookups and symbol resolution shared by the feature modules.

use std::collections::HashSet;
use std::path::Path;

use lsp_types::{Position, Range};
use php_ast::{Name, NameKind, Span, UseKind};
use php_lexer::{Token, TokenKind as K};

use crate::analysis::builtins::{self, BuiltinMember};
use crate::analysis::index::{DeclLocation, NamedCall};
use crate::analysis::methods::{
    MethodDeclaration, MethodLookup, abstract_method, composed_trait_method,
};
use crate::analysis::resolve::{NsContext, binding_scope};
use crate::analysis::types;
use crate::analysis::{
    CallSite, CallTarget, Decl, DeclKind, FileAnalysis, MemberKind, MemberRef, MemberVisibility,
    NameRef, Receiver, RefKind, VarOccurrence,
};
use crate::server::Server;

pub(super) fn forwarded_argument_at<'a>(
    server: &Server,
    analysis: &'a FileAnalysis,
    offset: usize,
) -> Option<(&'a NamedCall, &'a crate::analysis::index::NamedLabel)> {
    let tokens = &analysis.tokens;
    let index = tokens.partition_point(|token| token.end <= offset);
    let token = tokens.get(index).filter(|token| token.start <= offset)?;
    let colon = K::Char(b':');
    let position = if token.kind == colon {
        tokens[..index]
            .iter()
            .rfind(|token| !token.is_trivia())?
            .start
    } else {
        let next = tokens.get(next_significant(tokens, index + 1)?)?;
        if next.kind != colon
            && !(token.kind == K::ConstantEncapsedString && next.kind == K::DoubleArrow)
        {
            return None;
        }
        offset
    };
    analysis
        .calls
        .iter()
        // The same spelling may pass through several native wrappers.
        .flat_map(|call| call.forwarded.iter().rev())
        .find_map(|forwarded| {
            let label = forwarded.labels.iter().find(|label| {
                label.span.start as usize <= position && position <= label.span.end as usize
            })?;
            forwarded
                .forwards_at_runtime(&server.index)
                .then_some((forwarded, label))
        })
}

pub(super) fn named_argument_at(
    analysis: &FileAnalysis,
    offset: usize,
) -> Option<(&CallSite, &str, Span)> {
    let tokens = &analysis.tokens;
    let index = tokens.partition_point(|token| token.end <= offset);
    let token = tokens.get(index).filter(|token| token.start <= offset)?;
    if token.kind == K::ConstantEncapsedString {
        return analysis.calls.iter().find_map(|call| {
            let label = call
                .args
                .iter()
                .flat_map(crate::analysis::CallArg::unpacked_labels)
                .find(|label| {
                    label.span.start as usize <= offset && offset <= label.span.end as usize
                })?;
            Some((call, label.name.as_str(), label.span))
        });
    }
    let colon = K::Char(b':');
    let label = if token.kind == colon {
        tokens[..index].iter().rfind(|token| !token.is_trivia())?
    } else {
        (tokens.get(next_significant(tokens, index + 1)?)?.kind == colon).then_some(token)?
    };
    analysis.calls.iter().find_map(|call| {
        let arg = call
            .args
            .iter()
            .find(|arg| arg.span.start as usize == label.start)?;
        let name = arg
            .name
            .as_deref()
            .filter(|name| label.end - label.start == name.len())?;
        Some((
            call,
            name,
            Span {
                start: label.start as u32,
                end: label.end as u32,
            },
        ))
    })
}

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
    for token in tokens_at(&analysis.tokens, offset, true).filter(|token| !token.is_trivia()) {
        fallback = Some(token);
        if offset < token.end {
            break;
        }
    }
    let token = fallback?;
    Some(Word {
        span: Span {
            start: token.start as u32,
            end: token.end as u32,
        },
        text: String::from_utf8_lossy(token.text(server.documents.get(path)?.text.as_bytes()))
            .into_owned(),
    })
}

pub(super) fn tokens_at(
    tokens: &[Token],
    offset: usize,
    include_end: bool,
) -> impl Iterator<Item = &Token> {
    let first =
        tokens.partition_point(|token| token.end < offset || (!include_end && token.end == offset));
    tokens[first..]
        .iter()
        .take_while(move |token| token.start <= offset)
}

pub fn contains(span: Span, offset: usize) -> bool {
    span.start as usize <= offset && offset < span.end as usize
}

pub fn decl_at(analysis: &FileAnalysis, offset: usize) -> Option<usize> {
    analysis
        .positions
        .decls
        .containing(&analysis.decls, offset, |decl| decl.name_span, |_| true)
}

pub fn var_span(span: Span) -> Span {
    Span {
        start: span.start + 1,
        end: span.end,
    }
}

pub fn name_ref_at(analysis: &FileAnalysis, offset: usize) -> Option<&NameRef> {
    let index = analysis.positions.names.containing(
        &analysis.name_refs,
        offset,
        |reference| reference.name.span,
        |_| true,
    )?;
    analysis.name_refs.get(index)
}

pub fn member_ref_at(analysis: &FileAnalysis, offset: usize) -> Option<&MemberRef> {
    let index = analysis.positions.members.containing(
        &analysis.member_refs,
        offset,
        |reference| reference.span,
        |_| true,
    )?;
    analysis.member_refs.get(index)
}

pub(super) fn is_named_instance_property(reference: &MemberRef, text: &str) -> bool {
    reference.kind == MemberKind::Property
        && !reference.name.is_empty()
        && text.get(reference.span.start as usize..reference.span.end as usize)
            == Some(reference.name.as_ref())
}

/// A bare trailing member name can be a method whose opening parenthesis
/// has yet to be typed. Callers first look for the property or constant.
pub(super) fn incomplete_tail_method(
    analysis: &FileAnalysis,
    reference: &MemberRef,
) -> Option<MemberRef> {
    if !matches!(
        reference.kind,
        MemberKind::Property | MemberKind::ClassConst
    ) || reference.name.is_empty()
        || !analysis.repaired_tail
    {
        return None;
    }
    let last = analysis.tokens.iter().rfind(|token| !token.is_trivia())?;
    if last.kind == K::Variable
        || last.start != reference.span.start as usize
        || last.end != reference.span.end as usize
    {
        return None;
    }
    Some(MemberRef {
        kind: MemberKind::Method,
        ..reference.clone()
    })
}

pub(super) fn method_is_static(analysis: &FileAnalysis, reference: &MemberRef) -> bool {
    let before = analysis
        .tokens
        .partition_point(|token| token.start < reference.span.start as usize);
    analysis.tokens[..before]
        .iter()
        .rev()
        .find(|token| !token.is_trivia())
        .is_some_and(|token| token.kind == K::PaamayimNekudotayim)
}

pub(super) fn member_call_receiver(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &MemberRef,
) -> Option<types::TypeRef> {
    exact_call(analysis, reference.span, |call| {
        matches!(call.target, crate::analysis::CallTarget::Method { .. })
    })
    .map(|call| types::resolve_value(&server.index, &call.receiver_type))
    .filter(|ty| *ty != types::TypeRef::Unknown)
    .or_else(|| {
        super::references::receiver_type(
            server,
            &reference.receiver,
            reference.enclosing_class.as_deref(),
        )
    })
}

pub(super) fn property_access(
    analysis: &FileAnalysis,
    reference: &MemberRef,
) -> Option<types::PropertyAccess> {
    use php_lexer::TokenKind;
    if reference.kind != MemberKind::Property || reference.name.is_empty() {
        return None;
    }
    let before = analysis
        .tokens
        .partition_point(|token| token.start < reference.span.start as usize);
    match analysis.tokens[..before]
        .iter()
        .rev()
        .find(|token| !token.is_trivia())?
        .kind
    {
        TokenKind::ObjectOperator => Some(types::PropertyAccess::Instance),
        TokenKind::NullsafeObjectOperator => Some(types::PropertyAccess::Nullsafe),
        TokenKind::PaamayimNekudotayim => Some(types::PropertyAccess::Static),
        _ => None,
    }
}

pub(super) fn property_read_type(
    server: &Server,
    reference: &MemberRef,
    access: types::PropertyAccess,
) -> Option<types::TypeRef> {
    if reference.call_syntax.continues_nullsafe()
        && let Receiver::Value(receiver) = &reference.receiver
    {
        return Some(types::chained_property_type(
            &server.index,
            &receiver.as_type(),
            &reference.name,
            access,
        ));
    }
    let receiver = super::references::receiver_type(
        server,
        &reference.receiver,
        reference.enclosing_class.as_deref(),
    )?;
    Some(types::property_type(
        &server.index,
        &receiver,
        &reference.name,
        access,
    ))
}

pub fn var_at(analysis: &FileAnalysis, offset: usize) -> Option<&VarOccurrence> {
    let index = analysis.positions.vars.containing(
        &analysis.vars,
        offset,
        |var| var_span(var.span),
        |_| true,
    )?;
    analysis.vars.get(index)
}

pub fn call_at(analysis: &FileAnalysis, offset: usize) -> Option<&CallSite> {
    let index =
        analysis
            .positions
            .calls
            .containing(&analysis.calls, offset, |call| call.span, |_| true)?;
    analysis.calls.get(index)
}

pub(super) fn exact_call(
    analysis: &FileAnalysis,
    target: Span,
    matches: impl Fn(&CallSite) -> bool,
) -> Option<&CallSite> {
    let index =
        analysis
            .positions
            .calls
            .exact(&analysis.calls, target, |call| call.span, matches)?;
    analysis.calls.get(index)
}

pub(super) fn call_before_arguments(analysis: &FileAnalysis, open: usize) -> Option<&CallSite> {
    let tokens = &analysis.tokens;
    let callee_index = previous_significant(tokens, open)?;
    let callee = tokens[callee_index];
    let span = php_ast::Span {
        start: callee.start as u32,
        end: callee.end as u32,
    };
    exact_call(analysis, span, |_| true).or_else(|| {
        if !matches!(callee.kind, K::Char(b')' | b']')) {
            return None;
        }
        // The parser can discard grouping delimiters around a callee,
        // leaving its recorded span ending at the inner expression.
        for token in tokens[..=callee_index]
            .iter()
            .rev()
            .filter(|token| !token.is_trivia())
        {
            let call = analysis.positions.calls.containing(
                &analysis.calls,
                token.start,
                |call| call.span,
                |call| {
                    call.span.end as usize == token.end
                        && matches!(call.target, CallTarget::Callable(_))
                },
            );
            if let Some(index) = call {
                return analysis.calls.get(index);
            }
            if token.kind != K::Char(b')') {
                break;
            }
        }
        None
    })
}

pub(super) fn exact_member_ref(analysis: &FileAnalysis, target: Span) -> Option<&MemberRef> {
    let index = analysis.positions.members.exact(
        &analysis.member_refs,
        target,
        |reference| reference.span,
        |_| true,
    )?;
    analysis.member_refs.get(index)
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
    reference: &Name<impl AsRef<[u8]>>,
    ctx: u32,
) -> Option<DeclLocation> {
    let context = analysis.contexts.get(ctx as usize)?;
    let fqn = context.class_name(reference);
    server.index.class_decls(&fqn).into_iter().next()
}

pub fn function_target(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &Name<impl AsRef<[u8]>>,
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
    reference: &Name<impl AsRef<[u8]>>,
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

pub(super) fn is_private_method(decl: &Decl) -> bool {
    has_private_modifier(&decl.detail)
}

pub(super) fn has_private_modifier(detail: &str) -> bool {
    detail
        .split_whitespace()
        .take_while(|word| *word != "function")
        .any(|word| word == "private")
}

/// Resolves `class::name`, walking parents and traits.
pub fn member_target(
    server: &Server,
    class: &str,
    kind: MemberKind,
    name: &str,
) -> Option<MemberTarget> {
    if kind == MemberKind::Method {
        let sources =
            types::member_sources(&server.index, &types::TypeRef::Class(class.to_owned()));
        let (target, _) = types::method_from_sources(&server.index, &sources, name);
        return match target {
            MethodLookup::Found(_, method, _) => Some(method_member_target(method)),
            _ => None,
        };
    }
    server
        .index
        .member_hierarchy(class)
        .iter()
        .find_map(|owner| member_target_in(server, owner, kind, name))
}

pub(super) fn constructor_target(server: &Server, class: &str) -> Option<(String, MemberTarget)> {
    inherited_constructor_target(server, Some(class), &[])
}

pub(super) fn anonymous_constructor_target(
    server: &Server,
    target: &crate::analysis::AnonymousConstructor,
) -> Option<(String, MemberTarget)> {
    use crate::analysis::AnonymousConstructor;
    match target {
        AnonymousConstructor::Declared(_) => None,
        AnonymousConstructor::Composed(class) => constructor_target(server, class),
        AnonymousConstructor::Inherited { parent, traits } => {
            inherited_constructor_target(server, parent.as_deref(), traits)
        }
    }
}

fn inherited_constructor_target(
    server: &Server,
    parent: Option<&str>,
    traits: &[String],
) -> Option<(String, MemberTarget)> {
    const CONSTRUCTOR: &str = "__construct";
    let mut visiting = HashSet::new();
    let traits: Vec<_> = traits.iter().map(|name| name.to_lowercase()).collect();
    match composed_trait_method(&server.index, &traits, &[], CONSTRUCTOR, &mut visiting) {
        MethodLookup::Found(owner, member, _) if !abstract_method(&member) => {
            return Some((owner, method_member_target(member)));
        }
        MethodLookup::Conflict => return None,
        _ => {}
    }
    let mut seen = HashSet::new();
    let mut current = parent.map(str::to_lowercase);
    while let Some(owner) = current {
        if !seen.insert(owner.clone()) {
            break;
        }
        if let Some(member) = member_target_in(server, &owner, MemberKind::Method, CONSTRUCTOR) {
            return Some((owner, member));
        }
        match composed_trait_method(
            &server.index,
            &server.index.traits(&owner),
            server.index.trait_method_rules(&owner),
            CONSTRUCTOR,
            &mut visiting,
        ) {
            // An abstract trait method is a requirement, so a concrete
            // constructor inherited from the parent can satisfy it.
            MethodLookup::Found(owner, member, _) if !abstract_method(&member) => {
                return Some((owner, method_member_target(member)));
            }
            MethodLookup::Conflict => return None,
            _ => {}
        }
        current = server.index.class_parent(&owner);
    }
    None
}

pub(super) fn method_member_target(method: MethodDeclaration<'_>) -> MemberTarget {
    match method {
        MethodDeclaration::Project(file, index) => MemberTarget::Project(DeclLocation {
            path: file.path.clone(),
            index,
        }),
        MethodDeclaration::Builtin(member) => MemberTarget::Builtin(member),
    }
}

pub(super) fn member_target_in(
    server: &Server,
    owner: &str,
    kind: MemberKind,
    name: &str,
) -> Option<MemberTarget> {
    if let Some((file, index)) = server.index.member_entries(owner, kind, name).next() {
        return Some(MemberTarget::Project(DeclLocation {
            path: file.path.clone(),
            index,
        }));
    }
    let kind = match kind {
        MemberKind::Method => builtins::MemberKind::Method,
        MemberKind::Property => builtins::MemberKind::Property,
        MemberKind::ClassConst => builtins::MemberKind::Const,
    };
    let class = server
        .index
        .builtins
        .class(server.index.canonical_class(owner))?;
    let member = builtins::member(class, kind, name);
    let member = match (kind, member) {
        (builtins::MemberKind::Const, None) => {
            builtins::member(class, builtins::MemberKind::EnumCase, name)
        }
        (_, member) => member,
    };
    member.map(MemberTarget::Builtin)
}

/// Inferred value at a variable occurrence, including captured bindings.
pub(super) fn variable_type(
    server: &Server,
    analysis: &FileAnalysis,
    var: &VarOccurrence,
) -> Option<types::TypeRef> {
    let scope = binding_scope(&analysis.scopes, var.scope, &var.name);
    let assignment = analysis
        .assignments
        .iter()
        .filter(|assign| {
            assign.var == var.name
                && assign.at <= var.span.start
                && binding_scope(&analysis.scopes, assign.scope, &assign.var) == scope
        })
        .max_by_key(|assign| assign.at)?;
    Some(types::resolve_value(&server.index, &assignment.ty))
}

pub fn receiver_class(
    server: &Server,
    receiver: &Receiver,
    enclosing_class: Option<&str>,
) -> Option<String> {
    let ty = super::references::receiver_type(server, receiver, enclosing_class)?;
    types::class_of(&ty)
}

pub fn member_target_for_ref(server: &Server, reference: &MemberRef) -> Option<MemberTarget> {
    let class = receiver_class(
        server,
        &reference.receiver,
        reference.enclosing_class.as_deref(),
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

pub(crate) fn written_name(text: &str) -> std::borrow::Cow<'_, str> {
    match php_lexer::qualified_name_text(text.as_bytes()) {
        std::borrow::Cow::Borrowed(_) => std::borrow::Cow::Borrowed(text),
        std::borrow::Cow::Owned(name) => {
            std::borrow::Cow::Owned(String::from_utf8(name).expect("document name is valid UTF-8"))
        }
    }
}

pub fn name_of(written: &str) -> Name {
    let span = Span::default();
    let written = written_name(written);
    if written
        .as_bytes()
        .get(..10)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"namespace\\"))
    {
        Name {
            kind: NameKind::Relative,
            text: written.as_bytes()[10..].to_vec(),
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
            name.push_str(&written_name(token_text(token, text)));
        } else if matches!(token.kind, K::NsSeparator | K::Char(b'\\')) {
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
        if token.start >= offset {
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
        if token.start >= offset {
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
        if token.start >= before {
            break;
        }
        if token.kind != K::Variable || token_text(token, text).trim_start_matches('$') != var {
            continue;
        }
        let Some(next) = next_significant(tokens, i + 1) else {
            continue;
        };
        if tokens[next].kind == K::Char(b'=') {
            if let Some(value) = next_significant(tokens, next + 1)
                && tokens[value].kind == K::New
            {
                let (written, _) = name_run(tokens, text, value + 1);
                if !written.is_empty() {
                    class = Some(context.class_name(&name_of(&written)));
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
        if boundary.is_some()
            && is_name_token(tokens[previous].kind)
            && let Some(found) = types::class_from_type_text(
                &written_name(token_text(&tokens[previous], text)),
                &context,
            )
        {
            class = Some(found);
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
pub(super) struct TokenMember {
    pub kind: DeclKind,
    pub name: String,
    pub visibility: MemberVisibility,
    pub is_static: bool,
}

pub(super) fn token_members(tokens: &[Token], text: &str, class: &str) -> Vec<TokenMember> {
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

fn collect_members(tokens: &[Token], text: &str, body: usize, out: &mut Vec<TokenMember>) {
    let mut depth = 0usize;
    let mut parens = 0usize;
    let mut brackets = 0usize;
    let mut visibility = MemberVisibility::Public;
    let mut is_static = false;
    let mut initializer = false;
    let mut index = body;
    while let Some(i) = next_significant(tokens, index) {
        index = i + 1;
        let token = &tokens[i];
        match token.kind {
            K::Char(b'{') | K::CurlyOpen | K::DollarOpenCurlyBraces => {
                if depth == 1 && parens == 0 && brackets == 0 && !initializer {
                    visibility = MemberVisibility::Public;
                    is_static = false;
                }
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
            K::Char(b'(') => {
                parens += 1;
                continue;
            }
            K::Char(b')') => {
                parens = parens.saturating_sub(1);
                continue;
            }
            K::Attribute | K::Char(b'[') => {
                brackets += 1;
                continue;
            }
            K::Char(b']') => {
                brackets = brackets.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        if parens != 0 || brackets != 0 {
            continue;
        }
        if token.kind == K::Char(b';') {
            visibility = MemberVisibility::Public;
            is_static = false;
            initializer = false;
            continue;
        }
        if token.kind == K::Char(b',') {
            initializer = false;
            continue;
        }
        if token.kind == K::Char(b'=') {
            initializer = true;
        }
        if initializer {
            continue;
        }
        let mut add = |kind, name| {
            out.push(TokenMember {
                kind,
                name,
                visibility,
                is_static,
            })
        };
        match token.kind {
            K::Private => visibility = MemberVisibility::Private,
            K::Protected => visibility = MemberVisibility::Protected,
            K::Public | K::Var => visibility = MemberVisibility::Public,
            K::Static => is_static = true,
            K::Function => {
                let mut next = next_significant(tokens, i + 1).unwrap_or(tokens.len());
                if tokens.get(next).map(|token| token.kind) == Some(K::Char(b'&')) {
                    next = next_significant(tokens, next + 1).unwrap_or(tokens.len());
                }
                if let Some(name) = tokens.get(next).filter(|token| is_name_token(token.kind)) {
                    let written = token_text(name, text);
                    if !written.is_empty() {
                        add(DeclKind::Method, written.to_owned());
                    }
                }
            }
            K::Const => {
                if let Some(name) = last_name_before_equals(tokens, text, i + 1) {
                    add(DeclKind::ClassConst, name);
                }
            }
            K::Case => {
                if let Some(next) = next_significant(tokens, i + 1)
                    && is_name_token(tokens[next].kind)
                {
                    add(
                        DeclKind::EnumCase,
                        token_text(&tokens[next], text).to_owned(),
                    );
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
                        add(DeclKind::Property, name.to_owned());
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
    let mut wanted = prefix.chars();
    let Some(mut next) = wanted.next() else {
        return true;
    };
    let mut previous_lower = false;
    let mut after_separator = false;
    for (index, character) in label.chars().enumerate() {
        let boundary =
            index == 0 || after_separator || (previous_lower && character.is_uppercase());
        if boundary && character.is_alphanumeric() {
            for initial in character.to_lowercase() {
                if initial == next {
                    let Some(character) = wanted.next() else {
                        return true;
                    };
                    next = character;
                }
            }
        }
        after_separator = matches!(character, '_' | '$');
        previous_lower = character.is_lowercase() || character.is_ascii_digit();
    }
    false
}

pub(super) use crate::analysis::callables::compatible_object;
