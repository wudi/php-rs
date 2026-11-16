//! `textDocument/signatureHelp`.
//!
//! The call is located from the token stream (the innermost unclosed `(`), then
//! matched against the analysed call sites so the callee can be resolved in the
//! project index or the builtin tables.

use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    Documentation, MarkupContent, MarkupKind, ParameterInformation, ParameterLabel, SignatureHelp,
    SignatureHelpParams, SignatureInformation,
};
use php_lexer::{Token, TokenKind as K};

use crate::analysis::builtins::{self, BuiltinFunction, BuiltinMember};
use crate::analysis::docblock::{self, param_info_text};
use crate::analysis::types::{self, TypeRef};
use crate::analysis::{AnonymousConstructor, CallSite, CallTarget, Decl, FileAnalysis};
use crate::features::hover::{self, builtin_param_text};
use crate::features::util;
use crate::features::{null, ok, params};
use crate::server::Server;
use crate::uri;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    if request.method != lsp_types::request::SignatureHelpRequest::METHOD {
        return None;
    }
    let Some(request_params) = params::<SignatureHelpParams>(request) else {
        return Some(null(request));
    };
    let Some(path) = uri::to_path(
        &request_params
            .text_document_position_params
            .text_document
            .uri,
    ) else {
        return Some(null(request));
    };
    Some(
        match signature_help(
            server,
            &path,
            request_params.text_document_position_params.position,
        ) {
            Some(help) => ok(request, help),
            None => null(request),
        },
    )
}

fn signature_help(
    server: &Server,
    path: &Path,
    position: lsp_types::Position,
) -> Option<SignatureHelp> {
    let analysis = server.analyses.get(path)?;
    let document = server.documents.get(path)?;
    let text = document.text.as_str();
    let offset = document.offset(position);
    let open = innermost_open_paren(&analysis.tokens, offset)?;
    let signatures = call_signatures(server, analysis, text, open)?;
    let named = named_argument(&analysis.tokens, text, open, offset);
    let positional = argument_index(&analysis.tokens, open, offset);
    let active = signatures
        .iter()
        .position(|signature| match &named {
            Some(name) => signature.names.contains(name),
            None => signature.parameters.len() > positional,
        })
        .unwrap_or(0);
    let parameter = |signature: &Signature| {
        let index = named
            .as_ref()
            .and_then(|name| signature.names.iter().position(|param| param == name))
            .unwrap_or(positional);
        index.min(signature.parameters.len().saturating_sub(1)) as u32
    };
    let has_alternatives = signatures.len() > 1;
    Some(SignatureHelp {
        active_signature: Some(active as u32),
        active_parameter: Some(parameter(&signatures[active])),
        signatures: signatures
            .into_iter()
            .map(|signature| {
                let active_parameter = has_alternatives.then(|| parameter(&signature));
                let mut information = signature.into_information();
                information.active_parameter = active_parameter;
                information
            })
            .collect(),
    })
}

pub(super) fn call_signatures(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    open: usize,
) -> Option<Vec<Signature>> {
    util::call_before_arguments(analysis, open)
        .and_then(|call| signatures_for_call(server, analysis, call))
        // An incomplete document has no call sites; resolve from tokens.
        .or_else(|| token_signatures(server, analysis, text, open))
}

/// The innermost unclosed `(`, using the token stream only.
pub(crate) fn innermost_open_paren(tokens: &[Token], offset: usize) -> Option<usize> {
    open_delimiters(tokens, offset)
        .into_iter()
        .rev()
        .find(|&index| tokens[index].kind == K::Char(b'('))
}

fn open_delimiters(tokens: &[Token], offset: usize) -> Vec<usize> {
    let mut stack: Vec<usize> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.start >= offset {
            break;
        }
        if token.is_trivia() {
            continue;
        }
        match token.kind {
            K::Char(b'(')
            | K::Char(b'[')
            | K::Char(b'{')
            | K::Attribute
            | K::CurlyOpen
            | K::DollarOpenCurlyBraces => stack.push(index),
            K::Char(b')') | K::Char(b']') | K::Char(b'}') => {
                let opener = match token.kind {
                    K::Char(b')') => b'(',
                    K::Char(b']') => b'[',
                    _ => b'{',
                };
                if let Some(position) = stack
                    .iter()
                    .rposition(|&index| opening_byte(tokens[index].kind) == Some(opener))
                {
                    stack.truncate(position);
                }
            }
            _ => {}
        }
    }
    stack
}

fn opening_byte(kind: K) -> Option<u8> {
    match kind {
        K::Char(b'(') => Some(b'('),
        K::Char(b'[') | K::Attribute => Some(b'['),
        K::Char(b'{') | K::CurlyOpen | K::DollarOpenCurlyBraces => Some(b'{'),
        _ => None,
    }
}

/// Direct argument slices, keyed by the index of the opening parenthesis or
/// preceding comma. Nested delimiters keep inner commas out of this list.
pub(super) fn argument_segments(tokens: &[Token], open: usize) -> Vec<(usize, &[Token])> {
    let mut segments = Vec::new();
    let mut boundary = open;
    let mut depth = 0;
    for (index, token) in tokens.iter().enumerate().skip(open + 1) {
        if depth == 0 {
            match token.kind {
                K::Char(b',') => {
                    segments.push((boundary, &tokens[boundary + 1..index]));
                    boundary = index;
                    continue;
                }
                K::CloseTag | K::Char(b')' | b']' | b'}' | b';') => {
                    segments.push((boundary, &tokens[boundary + 1..index]));
                    return segments;
                }
                _ => {}
            }
        }
        if opening_byte(token.kind).is_some() {
            depth += 1;
        } else if matches!(token.kind, K::Char(b')' | b']' | b'}')) {
            depth -= 1;
        }
    }
    segments.push((boundary, &tokens[boundary + 1..]));
    segments
}

fn previous_token_index(tokens: &[Token], before: usize) -> Option<usize> {
    tokens
        .iter()
        .rposition(|token| !token.is_trivia() && token.end <= before)
}

/// Zero-based index of the argument being typed, counting top-level commas.
fn argument_index(tokens: &[Token], open: usize, offset: usize) -> usize {
    let mut depth = 0usize;
    let mut index = 0usize;
    for token in &tokens[open + 1..] {
        if token.start >= offset {
            break;
        }
        if token.is_trivia() {
            continue;
        }
        match token.kind {
            K::Char(b'(')
            | K::Char(b'[')
            | K::Char(b'{')
            | K::Attribute
            | K::CurlyOpen
            | K::DollarOpenCurlyBraces => depth += 1,
            K::Char(b')') | K::Char(b']') | K::Char(b'}') => depth = depth.saturating_sub(1),
            K::Char(b',') if depth == 0 => index += 1,
            _ => {}
        }
    }
    index
}

/// Name of the named argument under the cursor, e.g. `name` in `f(name: 1)`.
fn named_argument(tokens: &[Token], text: &str, open: usize, offset: usize) -> Option<String> {
    let mut depth = 0usize;
    let mut segment = open + 1;
    for (index, token) in tokens.iter().enumerate().skip(open + 1) {
        if token.start >= offset {
            break;
        }
        if token.is_trivia() {
            continue;
        }
        match token.kind {
            K::Char(b'(')
            | K::Char(b'[')
            | K::Char(b'{')
            | K::Attribute
            | K::CurlyOpen
            | K::DollarOpenCurlyBraces => depth += 1,
            K::Char(b')') | K::Char(b']') | K::Char(b'}') => depth = depth.saturating_sub(1),
            K::Char(b',') if depth == 0 => segment = index + 1,
            _ => {}
        }
    }
    let mut words = tokens[segment..]
        .iter()
        .filter(|token| !token.is_trivia() && token.start < offset);
    let name = words.next()?;
    if !matches!(
        name.kind,
        K::String | K::NameQualified | K::NameFullyQualified | K::NameRelative
    ) {
        return None;
    }
    let colon = words.next()?;
    if colon.kind != K::Char(b':') {
        return None;
    }
    Some(
        std::str::from_utf8(name.text(text.as_bytes()))
            .ok()?
            .to_owned(),
    )
}

pub(super) struct Signature {
    label: String,
    /// parameter label and optional documentation, plus the written name
    pub(super) parameters: Vec<(String, Option<String>)>,
    pub(super) names: Vec<String>,
    pub(super) metadata_targets: Vec<String>,
    doc: Option<String>,
}

impl Signature {
    fn from_closure(signature: &types::ClosureSignature) -> Self {
        let labels: Vec<_> = signature.params.iter().map(param_info_text).collect();
        let keyword = if signature.arrow { "fn" } else { "function" };
        let mut label = format!("{keyword} ({})", labels.join(", "));
        if let Some(ty) = &signature.return_type {
            label.push_str(": ");
            label.push_str(ty);
        }
        let documentation = signature.doc.as_deref().map(docblock::parse);
        let parameters = signature
            .params
            .iter()
            .zip(labels)
            .map(|(param, label)| {
                let doc = documentation
                    .as_ref()
                    .and_then(|doc| doc.params.iter().find(|entry| entry.name == param.name));
                (
                    label,
                    doc.filter(|entry| !entry.description.is_empty())
                        .map(|entry| entry.description.clone()),
                )
            })
            .collect();
        Self {
            label,
            parameters,
            names: signature
                .params
                .iter()
                .map(|param| param.name.clone())
                .collect(),
            metadata_targets: Vec::new(),
            doc: signature.doc.clone(),
        }
    }

    fn metadata_target(mut self, server: &Server, target: impl FnOnce() -> String) -> Self {
        if server.index.has_expected_arguments() || server.index.has_expected_return_values() {
            let target = target();
            if !self
                .metadata_targets
                .iter()
                .any(|previous| previous.eq_ignore_ascii_case(&target))
            {
                self.metadata_targets.push(target);
            }
        }
        self
    }

    fn from_decl(decl: &Decl) -> Self {
        let block = decl.doc.as_deref().map(docblock::parse);
        let parameters = decl
            .params
            .iter()
            .map(|param| {
                let documentation = block.as_ref().and_then(|block| {
                    block
                        .params
                        .iter()
                        .find(|doc| doc.name == param.name)
                        .map(|doc| doc.description.clone())
                });
                (
                    param_info_text(param),
                    documentation.filter(|text| !text.is_empty()),
                )
            })
            .collect();
        Self {
            metadata_targets: Vec::new(),
            label: decl.detail.clone(),
            parameters,
            names: decl.params.iter().map(|param| param.name.clone()).collect(),
            doc: decl.doc.clone(),
        }
    }

    fn from_builtin_function(function: &BuiltinFunction) -> Self {
        Self {
            metadata_targets: Vec::new(),
            label: hover::builtin_function_detail(function),
            parameters: function
                .params
                .iter()
                .map(|param| (builtin_param_text(param), None))
                .collect(),
            names: function
                .params
                .iter()
                .map(|param| param.name.to_owned())
                .collect(),
            doc: function.doc.map(str::to_owned),
        }
    }

    fn from_documented(method: &docblock::DocMethod) -> Self {
        Self {
            metadata_targets: Vec::new(),
            label: method.detail.clone(),
            parameters: method
                .params
                .iter()
                .map(|param| (param_info_text(param), None))
                .collect(),
            names: method
                .params
                .iter()
                .map(|param| param.name.clone())
                .collect(),
            doc: (!method.description.is_empty()).then(|| method.description.clone()),
        }
    }

    fn from_builtin_member(member: &BuiltinMember) -> Self {
        Self::from_rendered(member.detail.to_owned(), member.doc.map(str::to_owned))
    }

    fn from_rendered(label: String, doc: Option<String>) -> Self {
        let (names, parameters) = detail_params(&label)
            .into_iter()
            .map(|(name, text)| (name, (text, None)))
            .unzip();
        Self {
            metadata_targets: Vec::new(),
            names,
            parameters,
            label,
            doc,
        }
    }

    fn into_information(self) -> SignatureInformation {
        let parameters = if self.parameters.is_empty() {
            None
        } else {
            Some(
                self.parameters
                    .into_iter()
                    .map(|(label, documentation)| ParameterInformation {
                        label: ParameterLabel::Simple(label),
                        documentation: documentation.map(Documentation::String),
                    })
                    .collect(),
            )
        };
        SignatureInformation {
            label: self.label,
            documentation: self.doc.map(|doc| {
                Documentation::MarkupContent(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: doc,
                })
            }),
            parameters,
            active_parameter: None,
        }
    }
}

fn signatures_for_call(
    server: &Server,
    analysis: &FileAnalysis,
    call: &CallSite,
) -> Option<Vec<Signature>> {
    match &call.target {
        CallTarget::Function(name) => {
            let context = analysis.contexts.get(call.ctx as usize)?;
            function_signature(server, context.function_candidates(name))
                .map(|signature| vec![signature])
        }
        CallTarget::Callable(target) => {
            let mut signatures = Vec::new();
            target.visit_call_targets(&mut |target| match target {
                types::CallbackResult::ClosureCallable { signature, .. } => {
                    signatures.push(Signature::from_closure(signature));
                }
                types::CallbackResult::DocumentedCallable(alias) => {
                    if let Some(params) = alias.callable_parameters(&server.index) {
                        let labels: Vec<_> = params
                            .iter()
                            .map(|param| {
                                let mut label = types::describe(&param.ty);
                                if param.by_ref || param.variadic || !param.name.is_empty() {
                                    label.push(' ');
                                }
                                if param.by_ref {
                                    label.push('&');
                                }
                                if param.variadic {
                                    label.push_str("...");
                                }
                                if !param.name.is_empty() {
                                    label.push('$');
                                    label.push_str(&param.name);
                                }
                                if param.optional {
                                    label.push('=');
                                }
                                (label, None)
                            })
                            .collect();
                        let mut label = format!(
                            "callable({})",
                            labels
                                .iter()
                                .map(|(label, _)| label.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                        let output = alias.callable_return(&server.index);
                        if output != types::TypeRef::Unknown {
                            label.push_str(": ");
                            label.push_str(&types::describe(&output));
                        }
                        signatures.push(Signature {
                            label,
                            parameters: labels,
                            names: params.into_iter().map(|param| param.name).collect(),
                            metadata_targets: Vec::new(),
                            doc: None,
                        });
                    }
                }
                types::CallbackResult::FunctionCallable { candidates, .. } => {
                    signatures.extend(function_signature(server, candidates.clone()));
                }
                types::CallbackResult::MethodCallable {
                    receiver,
                    name,
                    method_static,
                    ..
                } => {
                    let receiver = types::resolve_value(&server.index, receiver);
                    if let Some(methods) =
                        typed_member_signatures(server, &receiver, name, *method_static)
                    {
                        signatures.extend(methods);
                    }
                }
                _ => {}
            });
            (!signatures.is_empty()).then_some(signatures)
        }
        CallTarget::Method {
            receiver,
            name,
            is_static,
        } => {
            let ty = types::resolve_value(&server.index, &call.receiver_type);
            if let Some(signature) = typed_member_signatures(server, &ty, name, *is_static) {
                return Some(signature);
            }
            let enclosing_class = analysis
                .member_refs
                .iter()
                .find(|reference| reference.span == call.span)
                .and_then(|reference| reference.enclosing_class.as_deref());
            let class = util::receiver_class(server, receiver, enclosing_class)?;
            member_signature(server, &class, name, *is_static).map(|signature| vec![signature])
        }
        CallTarget::Constructor { class } => {
            constructor_signature(server, class).map(|signature| vec![signature])
        }
        CallTarget::AnonymousConstructor { target, .. } => {
            let signature = match target {
                AnonymousConstructor::Declared(index) => {
                    Signature::from_decl(analysis.decls.get(*index)?)
                }
                AnonymousConstructor::Inherited { .. }
                | crate::analysis::AnonymousConstructor::Composed(_) => {
                    let (_, member) = util::anonymous_constructor_target(server, target)?;
                    signature_for_member(server, member)?
                }
            };
            Some(vec![signature])
        }
    }
}

fn function_signature(server: &Server, candidates: Vec<String>) -> Option<Signature> {
    for candidate in candidates {
        let locations = server.index.function_decls(&candidate);
        let declaration = locations
            .iter()
            .filter_map(|location| util::decl(server, location))
            .min_by_key(|declaration| {
                declaration.doc.as_deref().is_some_and(|doc| {
                    doc.lines().any(|line| {
                        line.trim()
                            .trim_start_matches('*')
                            .split_whitespace()
                            .next()
                            == Some("@ignore")
                    })
                })
            });
        if let Some(declaration) = declaration {
            return Some(
                Signature::from_decl(declaration)
                    .metadata_target(server, || declaration.fqn.clone()),
            );
        }
        if let Some(function) = builtins::function(&candidate) {
            return Some(
                Signature::from_builtin_function(function)
                    .metadata_target(server, || function.fqn.to_owned()),
            );
        }
    }
    None
}

/// Signature of the call whose `(` is `open`, resolved without the analysis.
fn token_signatures(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    open: usize,
) -> Option<Vec<Signature>> {
    let tokens = &analysis.tokens;
    let callee = previous_token_index(tokens, tokens[open].start)?;
    let token = tokens[callee];
    if !util::is_name_token(token.kind) {
        return None;
    }
    let written = util::token_text(&token, text);
    let context = util::token_context(tokens, text, token.start);
    let name = util::name_of(written);
    let before = previous_token_index(tokens, tokens[callee].start);
    if super::completion::is_parameter_paren(tokens, open) {
        return None;
    }
    let preceding = before.map(|index| tokens[index].kind);
    let is_attribute = preceding == Some(K::Attribute)
        || preceding == Some(K::Char(b','))
            && open_delimiters(tokens, token.start)
                .last()
                .is_some_and(|&index| tokens[index].kind == K::Attribute);
    if preceding == Some(K::New) || is_attribute {
        let class = context.class_name(&name);
        return constructor_signature(server, &class)
            .or_else(|| token_declared_signature(server, tokens, text, Some(&class), "__construct"))
            .map(|signature| vec![signature]);
    }
    match preceding {
        Some(K::ObjectOperator) | Some(K::NullsafeObjectOperator) => {
            let ty =
                super::completion::object_receiver(server, analysis, text, before?, token.start)?;
            typed_member_signatures(server, &ty, written, false).or_else(|| {
                let signatures = ty.alternatives().iter().filter_map(|part| {
                    let class = types::class_of(part)?;
                    token_declared_signature(server, tokens, text, Some(&class), written)
                });
                distinct_signatures(signatures)
            })
        }
        Some(K::PaamayimNekudotayim) => {
            let class =
                super::completion::static_receiver(server, analysis, text, before?, token.start)?;
            member_signature(server, &class, written, true)
                .or_else(|| token_declared_signature(server, tokens, text, Some(&class), written))
                .map(|signature| vec![signature])
        }
        _ => function_signature(server, context.function_candidates(&name))
            .or_else(|| token_declared_signature(server, tokens, text, None, written))
            .map(|signature| vec![signature]),
    }
}

/// Signature of `function name(...)` declared in the token stream, inside
/// `class` when one is given.
fn token_declared_signature(
    server: &Server,
    tokens: &[Token],
    text: &str,
    class: Option<&str>,
    name: &str,
) -> Option<Signature> {
    let mut index = 0;
    while let Some(i) = util::next_significant(tokens, index) {
        index = i + 1;
        if tokens[i].kind != K::Function {
            continue;
        }
        let Some(mut next) = util::next_significant(tokens, i + 1) else {
            continue;
        };
        if matches!(
            tokens[next].kind,
            K::AmpersandFollowedByVarOrVararg | K::AmpersandNotFollowedByVarOrVararg
        ) {
            let Some(after) = util::next_significant(tokens, next + 1) else {
                continue;
            };
            next = after;
        }
        let Some(name_token) = tokens
            .get(next)
            .filter(|token| util::is_name_token(token.kind))
        else {
            continue;
        };
        let written = util::token_text(name_token, text);
        if !written.eq_ignore_ascii_case(name) {
            continue;
        }
        let Some(open) = util::next_significant(tokens, next + 1) else {
            continue;
        };
        if tokens[open].kind != K::Char(b'(')
            || util::token_class(tokens, text, name_token.start).as_deref() != class
        {
            continue;
        }
        let Some(close) = matching_close_paren(tokens, open) else {
            continue;
        };
        let inner = text[tokens[open].end..tokens[close].start].trim();
        return Some(
            Signature::from_rendered(format!("function {written}({inner})"), None).metadata_target(
                server,
                || {
                    if let Some(class) = class {
                        format!("{class}::{written}")
                    } else {
                        let namespace =
                            util::token_context(tokens, text, name_token.start).namespace;
                        if namespace.is_empty() {
                            written.to_owned()
                        } else {
                            format!("{namespace}\\{written}")
                        }
                    }
                },
            ),
        );
    }
    None
}

fn matching_close_paren(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if token.is_trivia() {
            continue;
        }
        match token.kind {
            K::Char(b'(') => depth += 1,
            K::Char(b')') => {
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

fn member_signature(
    server: &Server,
    class: &str,
    name: &str,
    is_static: bool,
) -> Option<Signature> {
    typed_member_signature(server, &TypeRef::Class(class.to_owned()), name, is_static)
}

fn constructor_signature(server: &Server, class: &str) -> Option<Signature> {
    if let Some((owner, member)) = util::constructor_target(server, class) {
        signature_for_member(server, member).map(|signature| {
            signature
                .metadata_target(server, || format!("{class}::__construct"))
                .metadata_target(server, || format!("{owner}::__construct"))
        })
    } else {
        member_signature(server, class, "__construct", false)
    }
}

fn signature_for_member(server: &Server, member: util::MemberTarget) -> Option<Signature> {
    match member {
        util::MemberTarget::Project(location) => {
            util::decl(server, &location).map(Signature::from_decl)
        }
        util::MemberTarget::Builtin(member) => Some(Signature::from_builtin_member(member)),
    }
}

fn typed_member_signatures(
    server: &Server,
    receiver: &TypeRef,
    name: &str,
    is_static: bool,
) -> Option<Vec<Signature>> {
    distinct_signatures(
        receiver
            .alternatives()
            .iter()
            .filter_map(|part| typed_member_signature(server, part, name, is_static)),
    )
}

fn distinct_signatures(signatures: impl Iterator<Item = Signature>) -> Option<Vec<Signature>> {
    let mut unique: Vec<Signature> = Vec::new();
    for signature in signatures {
        if let Some(prior) = unique
            .iter_mut()
            .find(|prior| prior.label == signature.label)
        {
            prior.metadata_targets.extend(signature.metadata_targets);
        } else {
            unique.push(signature);
        }
    }
    (!unique.is_empty()).then_some(unique)
}

fn typed_member_signature(
    server: &Server,
    receiver: &TypeRef,
    name: &str,
    is_static: bool,
) -> Option<Signature> {
    use crate::analysis::methods::{MethodDeclaration, MethodLookup};
    let sources = types::member_sources(&server.index, receiver);
    let signature = match types::method_from_sources(&server.index, &sources, name).0 {
        MethodLookup::Found(_, MethodDeclaration::Project(file, index), binding) => {
            let decl = &file.decls[index];
            let mut signature = Signature::from_decl(decl);
            if binding.visibility.is_some() || !name.eq_ignore_ascii_case(&decl.name) {
                signature.label =
                    crate::analysis::methods::method_detail(decl, name, binding.visibility);
            }
            Some(signature.metadata_target(server, || decl.fqn.clone()))
        }
        MethodLookup::Found(owner, MethodDeclaration::Builtin(member), _) => Some(
            Signature::from_builtin_member(member)
                .metadata_target(server, || format!("{owner}::{}", member.name)),
        ),
        MethodLookup::Conflict => None,
        MethodLookup::Missing => types::documented_method(&server.index, &sources, name, is_static)
            .map(|target| Signature::from_documented(&target.signature(&server.index))),
    }?;
    if let Some(class) = types::class_of(receiver).filter(|_| {
        server.index.has_expected_arguments() || server.index.has_expected_return_values()
    }) {
        Some(signature.metadata_target(server, || format!("{class}::{name}")))
    } else {
        Some(signature)
    }
}

/// Uses PHP tokens so strings and nested defaults cannot split a parameter.
fn detail_params(detail: &str) -> Vec<(String, String)> {
    let source = format!("<?php {detail}");
    let tokens = php_lexer::tokenize_with(source.as_bytes(), false);
    let Some(open) = tokens.iter().position(|token| token.kind == K::Char(b'(')) else {
        return Vec::new();
    };
    argument_segments(&tokens, open)
        .into_iter()
        .filter_map(|(_, segment)| {
            let start = segment.iter().find(|token| !token.is_trivia())?.start;
            let end = segment.iter().rfind(|token| !token.is_trivia())?.end;
            let variable = segment.iter().find(|token| token.kind == K::Variable)?;
            let name = util::token_text(variable, &source).strip_prefix('$')?;
            Some((name.to_owned(), source[start..end].to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use crate::config::Config;
    use lsp_server::Connection;
    use std::path::PathBuf;

    fn test_server(text: &str) -> Server {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.open_document(PathBuf::from("/virtual/signature.php"), 1, text.to_owned());
        server
    }

    fn help(server: &Server, text: &str, needle: &str, skip: usize) -> Option<SignatureHelp> {
        let path = PathBuf::from("/virtual/signature.php");
        let offset = text.find(needle).unwrap() + needle.len() + skip;
        let position = server
            .position(
                std::path::Path::new("/virtual/signature.php"),
                offset as u32,
            )
            .unwrap();
        signature_help(server, &path, position)
    }

    #[test]
    fn closure_signature_help_uses_native_parameter_names_and_defaults() {
        let text = "<?php $f = function (int $number, string $label = 'ok'): int { return $number; }; $g = $f; $g(1, label: 'x'); (fn(int $value): int => $value)(2);";
        let server = test_server(text);
        let through_alias = help(&server, text, "$g(1, label: ", 0).unwrap();
        assert_eq!(through_alias.active_parameter, Some(1));
        assert_eq!(
            through_alias.signatures[0].label,
            "function (int $number, string $label = 'ok'): int"
        );
        let inline = help(&server, text, "=> $value)(", 0).unwrap();
        assert_eq!(inline.signatures[0].label, "fn (int $value): int");
    }

    #[test]
    fn argument_index_counts_only_top_level_commas() {
        let text = "<?php foo($a, [$b, $c], $d";
        let analysis = analyze(text.as_bytes(), true);
        let open = innermost_open_paren(&analysis.tokens, text.len()).unwrap();
        assert_eq!(argument_index(&analysis.tokens, open, text.len()), 2);
    }

    #[test]
    fn argument_index_uses_the_innermost_call() {
        let text = "<?php foo(bar($a, ";
        let analysis = analyze(text.as_bytes(), true);
        let open = innermost_open_paren(&analysis.tokens, text.len()).unwrap();
        let callee = analysis.tokens
            [previous_token_index(&analysis.tokens, analysis.tokens[open].start).unwrap()];
        assert_eq!(
            &text[callee.start..callee.end],
            "bar",
            "innermost open paren belongs to bar"
        );
        assert_eq!(argument_index(&analysis.tokens, open, text.len()), 1);
    }

    #[test]
    fn named_arguments_are_detected() {
        let text = "<?php foo($a, name: ";
        let analysis = analyze(text.as_bytes(), true);
        let open = innermost_open_paren(&analysis.tokens, text.len()).unwrap();
        assert_eq!(
            named_argument(&analysis.tokens, text, open, text.len()).as_deref(),
            Some("name")
        );
    }

    #[test]
    fn project_function_signature_and_active_parameter() {
        let text = "<?php\nfunction helper(int $a, string $b): void {}\nhelper(1, 2);\n";
        let server = test_server(text);
        let help = help(&server, text, "helper(1,", 0).expect("signature help");
        assert_eq!(help.active_parameter, Some(1));
        let signature = &help.signatures[0];
        assert!(
            signature
                .label
                .contains("function helper(int $a, string $b): void")
        );
        let parameters = signature.parameters.as_ref().unwrap();
        assert_eq!(parameters.len(), 2);
        assert!(matches!(&parameters[0].label, ParameterLabel::Simple(label) if label == "int $a"));
    }

    #[test]
    fn method_signature_via_receiver_inference() {
        let text = "<?php\nclass Service { public function run(string $name, int $times = 1): void {} }\n$s = new Service();\n$s->run('a', 2);\n";
        let server = test_server(text);
        let help = help(&server, text, "$s->run('a',", 0).expect("signature help");
        assert_eq!(help.active_parameter, Some(1));
        assert_eq!(help.signatures[0].parameters.as_ref().unwrap().len(), 2);
    }

    #[test]
    fn conditional_and_invokable_calls_expose_signatures_and_parameters() {
        let text = r"<?php
function first(int $value): int { return $value; }
class Handler {
    public function __invoke(string $value): string { return $value; }
}
function run(Handler $handler, bool $flag) {
    $picked = $flag ? first(...) : $handler;
    $picked(value: 12);
    $handler(value: 'work');
}";
        let server = test_server(text);
        let choices = help(&server, text, "$picked(value:", 0).unwrap();
        let labels: Vec<_> = choices
            .signatures
            .iter()
            .map(|item| item.label.as_str())
            .collect();
        assert!(
            labels
                .iter()
                .any(|label| label.contains("first(int $value)"))
        );
        assert!(
            labels
                .iter()
                .any(|label| label.contains("__invoke(string $value)"))
        );
        let invocation = help(&server, text, "$handler(value:", 0).unwrap();
        assert_eq!(invocation.signatures.len(), 1);
        assert!(
            invocation.signatures[0]
                .label
                .contains("__invoke(string $value)")
        );
        let path = std::path::Path::new("/virtual/signature.php");
        let label = text.find("$picked(value:").unwrap() + "$picked(".len();
        let definitions = crate::features::definition::named_argument_definition(
            &server,
            path,
            &server.analyses[path],
            label,
        )
        .unwrap();
        assert_eq!(definitions.len(), 2);
        assert!(
            definitions
                .iter()
                .any(|location| location.range.start.line == 1)
        );
        assert!(
            definitions
                .iter()
                .any(|location| location.range.start.line == 3)
        );
    }

    #[test]
    fn signature_help_resolves_a_generic_mixin() {
        let text = r"<?php
class User {
    public function displayName(string $fallback, bool $trim = true): string {}
}
/**
 * @template Item
 * @mixin Item
 */
class Proxy {}
/** @param Proxy<User> $proxy */
function inspect(Proxy $proxy) {
    $proxy?->displayName(trim: false, fallback: '');
}
";
        let server = test_server(text);
        let signature = help(&server, text, "displayName(trim: false", 0).unwrap();
        assert_eq!(signature.active_parameter, Some(1));
        assert!(
            signature.signatures[0]
                .label
                .contains("displayName(string $fallback, bool $trim = true)")
        );
        assert_eq!(
            help(&server, text, "fallback: '", 0)
                .unwrap()
                .active_parameter,
            Some(0)
        );
    }

    #[test]
    fn builtin_function_signature() {
        let text = "<?php\nsubstr('abc', 1, 2);\n";
        let server = test_server(text);
        let help = help(&server, text, "substr('abc',", 0).expect("signature help");
        assert_eq!(help.active_parameter, Some(1));
        let signature = &help.signatures[0];
        assert!(
            signature.label.starts_with("function substr("),
            "{}",
            signature.label
        );
        assert_eq!(signature.parameters.as_ref().unwrap().len(), 3);
    }

    #[test]
    fn constructor_signature() {
        let text = "<?php\nclass Point { public function __construct(int $x, int $y) {} }\nnew Point(1, 2);\n";
        let server = test_server(text);
        let help = help(&server, text, "new Point(1,", 0).expect("signature help");
        assert_eq!(help.active_parameter, Some(1));
        assert!(
            help.signatures[0]
                .label
                .contains("__construct(int $x, int $y)")
        );
    }

    #[test]
    fn constructor_signature_uses_trait_before_parent_and_handles_contextual_names() {
        let text = r"<?php
class Base { function __construct(int $base) {} }
trait Factory { function __construct(string $source) {} }
class Child extends Base {
    use Factory;
    function build() {
        new self(source: 'x');
        new parent(base: 1);
    }
}
";
        let server = test_server(text);
        for (prefix, expected) in [
            ("new self(source:", "__construct(string $source)"),
            ("new parent(base:", "__construct(int $base)"),
        ] {
            let help = help(&server, text, prefix, 0).unwrap();
            assert!(help.signatures[0].label.contains(expected), "{help:?}");
        }
    }

    #[test]
    fn method_signature_while_the_file_is_incomplete() {
        // The trailing comma leaves the document unparsable, so the signature
        // has to come from tokens: `$t` from `new T()`, `run` from class `T`.
        let text = "<?php\nclass T { public function run(string $a, int $b): void {} }\n$t = new T();\n$t->run('x',";
        let server = test_server(text);
        let help = help(&server, text, "$t->run('x',", 0).expect("signature help");
        assert_eq!(help.active_parameter, Some(1));
        let signature = &help.signatures[0];
        assert!(
            signature.label.contains("run(string $a, int $b)"),
            "{}",
            signature.label
        );
        assert_eq!(signature.parameters.as_ref().unwrap().len(), 2);
    }

    #[test]
    fn function_signature_while_the_file_is_incomplete() {
        let text = "<?php\nfunction pack_it(string $one, int $two): void {}\npack_it(";
        let server = test_server(text);
        let help = help(&server, text, "void {}\npack_it(", 0).expect("signature help");
        assert_eq!(help.active_parameter, Some(0));
        assert_eq!(help.signatures[0].parameters.as_ref().unwrap().len(), 2);
    }

    #[test]
    fn no_call_means_no_help() {
        let text = "<?php\n$value = (1 + 2);\n";
        let server = test_server(text);
        assert!(help(&server, text, "(1", 0).is_none());
    }

    #[test]
    fn detail_parameter_splitting() {
        let params =
            detail_params(r#"public function f(int $a, string $b = 'x), $typo', ...$rest): void"#);
        assert_eq!(
            params,
            [
                ("a".to_owned(), "int $a".to_owned()),
                ("b".to_owned(), "string $b = 'x), $typo'".to_owned()),
                ("rest".to_owned(), "...$rest".to_owned()),
            ]
        );
    }

    #[test]
    fn signature_information_serializes() {
        let signature = Signature {
            label: "function f($a)".to_owned(),
            parameters: vec![("$a".to_owned(), None)],
            names: vec!["a".to_owned()],
            metadata_targets: Vec::new(),
            doc: None,
        };
        let info = signature.into_information();
        assert_eq!(info.label, "function f($a)");
        assert_eq!(info.parameters.unwrap().len(), 1);
    }
}
