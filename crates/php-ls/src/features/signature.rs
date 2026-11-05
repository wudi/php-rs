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
use crate::analysis::docblock;
use crate::analysis::{CallSite, CallTarget, Decl, FileAnalysis, MemberKind, ParamInfo};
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
    let callee = callee_at(&analysis.tokens, open)?;
    let signature = analysis
        .calls
        .iter()
        .find(|call| {
            call.span.start as usize == callee.start && call.span.end as usize == callee.end
        })
        .and_then(|call| signature_for_call(server, analysis, call))
        // An incomplete document has no call sites; resolve from tokens.
        .or_else(|| token_signature(server, analysis, text, open))?;

    let index = named_argument(&analysis.tokens, text, open, offset)
        .and_then(|name| signature.names.iter().position(|param| *param == name))
        .unwrap_or_else(|| argument_index(&analysis.tokens, open, offset));
    let active = if signature.parameters.is_empty() {
        0
    } else {
        index.min(signature.parameters.len() - 1)
    };
    Some(SignatureHelp {
        signatures: vec![signature.into_information()],
        active_signature: Some(0),
        active_parameter: Some(active as u32),
    })
}

/// The innermost unclosed `(`, using the token stream only.
pub(crate) fn innermost_open_paren(tokens: &[Token], offset: usize) -> Option<usize> {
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
        .iter()
        .rev()
        .find(|&&index| tokens[index].kind == K::Char(b'('))
        .copied()
}

fn opening_byte(kind: K) -> Option<u8> {
    match kind {
        K::Char(b'(') => Some(b'('),
        K::Char(b'[') | K::Attribute => Some(b'['),
        K::Char(b'{') | K::CurlyOpen | K::DollarOpenCurlyBraces => Some(b'{'),
        _ => None,
    }
}

fn previous_token_index(tokens: &[Token], before: usize) -> Option<usize> {
    tokens
        .iter()
        .rposition(|token| !token.is_trivia() && token.end <= before)
}

/// The callee name token directly before the call's `(`.
fn callee_at(tokens: &[Token], open: usize) -> Option<Token> {
    let index = previous_token_index(tokens, tokens[open].start)?;
    let token = tokens[index];
    matches!(
        token.kind,
        K::String | K::NameQualified | K::NameFullyQualified | K::NameRelative
    )
    .then_some(token)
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

struct Signature {
    label: String,
    /// parameter label and optional documentation, plus the written name
    parameters: Vec<(String, Option<String>)>,
    names: Vec<String>,
    doc: Option<String>,
}

impl Signature {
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
            label: decl.detail.clone(),
            parameters,
            names: decl.params.iter().map(|param| param.name.clone()).collect(),
            doc: decl.doc.clone(),
        }
    }

    fn from_builtin_function(function: &BuiltinFunction) -> Self {
        Self {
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

    fn from_builtin_member(member: &BuiltinMember) -> Self {
        let parameters: Vec<String> = detail_params(member.detail);
        Self {
            names: parameters
                .iter()
                .filter_map(|label| param_name(label))
                .collect(),
            parameters: parameters.into_iter().map(|label| (label, None)).collect(),
            label: member.detail.to_owned(),
            doc: member.doc.map(str::to_owned),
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

fn signature_for_call(
    server: &Server,
    analysis: &FileAnalysis,
    call: &CallSite,
) -> Option<Signature> {
    match &call.target {
        CallTarget::Function(name) => {
            let context = analysis.contexts.get(call.ctx as usize)?;
            for candidate in context.function_candidates(name) {
                if let Some(location) = server.index.function_decls(&candidate).into_iter().next() {
                    if let Some(decl) = util::decl(server, &location) {
                        return Some(Signature::from_decl(decl));
                    }
                }
                if let Some(function) = builtins::function(&candidate) {
                    return Some(Signature::from_builtin_function(function));
                }
            }
            None
        }
        CallTarget::Method { receiver, name } => {
            let enclosing_class = analysis
                .member_refs
                .iter()
                .find(|reference| reference.span == call.span)
                .and_then(|reference| reference.enclosing_class.as_deref());
            let class =
                util::receiver_class(server, analysis, receiver, enclosing_class, call.enclosing)?;
            member_signature(server, &class, name)
        }
        CallTarget::Constructor { class } => member_signature(server, class, "__construct"),
    }
}

/// Signature of the call whose `(` is `open`, resolved without the analysis.
fn token_signature(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    open: usize,
) -> Option<Signature> {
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
    match before.map(|index| tokens[index].kind) {
        Some(K::Function) | Some(K::Fn) => None,
        Some(K::New) => {
            let class = context.class_name(&name);
            member_signature(server, &class, "__construct")
                .or_else(|| token_declared_signature(tokens, text, Some(&class), "__construct"))
        }
        Some(K::ObjectOperator) | Some(K::NullsafeObjectOperator) => {
            let class = util::token_receiver(tokens, text, before?)?;
            member_signature(server, &class, written)
                .or_else(|| token_declared_signature(tokens, text, Some(&class), written))
        }
        Some(K::PaamayimNekudotayim) => {
            let class = match written.to_lowercase().as_str() {
                "self" | "static" => util::token_class(tokens, text, token.start)?,
                "parent" => return None,
                _ => context.class_name(&name),
            };
            member_signature(server, &class, written)
                .or_else(|| token_declared_signature(tokens, text, Some(&class), written))
        }
        _ => {
            for candidate in context.function_candidates(&name) {
                if let Some(location) = server.index.function_decls(&candidate).into_iter().next() {
                    if let Some(decl) = util::decl(server, &location) {
                        return Some(Signature::from_decl(decl));
                    }
                }
                if let Some(function) = builtins::function(&candidate) {
                    return Some(Signature::from_builtin_function(function));
                }
            }
            token_declared_signature(tokens, text, None, written)
        }
    }
}

/// Signature of `function name(...)` declared in the token stream, inside
/// `class` when one is given.
fn token_declared_signature(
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
        if tokens[next].kind == K::Char(b'&') {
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
        let parameters = detail_params(&format!("function {written}({inner})"));
        return Some(Signature {
            label: format!("function {written}({inner})"),
            names: parameters
                .iter()
                .filter_map(|label| param_name(label))
                .collect(),
            parameters: parameters.into_iter().map(|label| (label, None)).collect(),
            doc: None,
        });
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

fn member_signature(server: &Server, class: &str, name: &str) -> Option<Signature> {
    match util::member_target(server, class, MemberKind::Method, name)? {
        util::MemberTarget::Project(location) => {
            util::decl(server, &location).map(Signature::from_decl)
        }
        util::MemberTarget::Builtin(member) => Some(Signature::from_builtin_member(member)),
    }
}

fn param_info_text(param: &ParamInfo) -> String {
    let mut text = String::new();
    if let Some(ty) = &param.type_text {
        text.push_str(ty);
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
        text.push_str(" = ");
        text.push_str(default);
    }
    text
}

/// Splits the parameter list of a rendered declaration (`f(int $a, ?B $b)`)
/// into its top-level parameter labels.
fn detail_params(detail: &str) -> Vec<String> {
    let Some(start) = detail.find('(') else {
        return Vec::new();
    };
    let mut depth = 0i32;
    let mut end = None;
    for (index, byte) in detail.bytes().enumerate().skip(start) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(end) = end else {
        return Vec::new();
    };
    let inner = &detail[start + 1..end];
    let mut params = Vec::new();
    let mut depth = 0i32;
    let mut begin = 0;
    for (index, byte) in inner.bytes().enumerate() {
        match byte {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' | b'>' => depth -= 1,
            b',' if depth == 0 => {
                params.push(inner[begin..index].trim().to_owned());
                begin = index + 1;
            }
            _ => {}
        }
    }
    let last = inner[begin..].trim();
    if !last.is_empty() {
        params.push(last.to_owned());
    }
    params
        .into_iter()
        .filter(|param| !param.is_empty())
        .collect()
}

/// `...$name` -> `name`.
fn param_name(label: &str) -> Option<String> {
    let dollar = label.rfind('$')?;
    let name: String = label[dollar + 1..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    (!name.is_empty()).then_some(name)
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
        let callee = callee_at(&analysis.tokens, open).unwrap();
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
            detail_params("public function f(int $a, array $b = [], ?Foo $c = null): void");
        assert_eq!(params, ["int $a", "array $b = []", "?Foo $c = null"]);
        assert_eq!(param_name("...$rest"), Some("rest".to_owned()));
    }

    #[test]
    fn signature_information_serializes() {
        let signature = Signature {
            label: "function f($a)".to_owned(),
            parameters: vec![("$a".to_owned(), None)],
            names: vec!["a".to_owned()],
            doc: None,
        };
        let info = signature.into_information();
        assert_eq!(info.label, "function f($a)");
        assert_eq!(info.parameters.unwrap().len(), 1);
    }
}
