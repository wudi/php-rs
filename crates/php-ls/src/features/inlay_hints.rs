//! Inlay hints: argument names at call sites and inferred return types.
//!
//! Return types are shown where the type is absent from the source — at the
//! call site, after the argument list — because a written return type on a
//! declaration would make the hint redundant.

use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{InlayHint, InlayHintKind, InlayHintLabel, InlayHintParams, Range, request as r};
use php_ast::Span;
use php_lexer::{Token, TokenKind};

use crate::analysis::types::{self, TypeRef};
use crate::analysis::{CallSite, CallTarget, Decl, FileAnalysis, MemberKind};
use crate::document::Document;
use crate::features::util::{self, MemberTarget};
use crate::features::{null, ok, params};
use crate::server::Server;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    if request.method != r::InlayHintRequest::METHOD {
        return None;
    }
    let Some(input): Option<InlayHintParams> = params(request) else {
        return Some(null(request));
    };
    let Some(path) = server.path_for(&input.text_document.uri) else {
        return Some(ok(request, Vec::<InlayHint>::new()));
    };
    let hints = hints(server, &path, input.range);
    Some(ok(request, hints))
}

fn hints(server: &Server, path: &Path, range: Range) -> Vec<InlayHint> {
    let (Some(document), Some(analysis)) = (server.documents.get(path), server.analyses.get(path))
    else {
        return Vec::new();
    };
    let from = document.offset(range.start);
    let to = document.offset(range.end);
    let mut hints = Vec::new();
    for call in &analysis.calls {
        if (call.span.end as usize) < from || (call.span.start as usize) > to {
            continue;
        }
        let Some((open, close)) = matching_parens(&analysis.tokens, call.span.end as usize) else {
            continue;
        };
        let Some(signature) = resolve(server, analysis, call) else {
            continue;
        };
        if server.config.inlay_hints.parameter_names {
            parameter_hints(
                document,
                &analysis.tokens,
                call,
                open,
                close,
                &signature,
                &mut hints,
            );
        }
        if server.config.inlay_hints.return_types {
            let union_receiver = matches!(
                call.receiver_type,
                TypeRef::CallbackParameter(..) | TypeRef::Union(..)
            )
            .then(|| types::resolve_value(&server.index, &call.receiver_type))
            .filter(|ty| matches!(ty, TypeRef::Union(..)));
            let inferred = if signature.generic_return
                || signature.return_type.is_none()
                || !call.callback_returns.is_empty()
                || union_receiver.is_some()
                || call.is_nullsafe
                || call.continues_nullsafe
            {
                let ty = match &call.target {
                    CallTarget::Method { name, .. } => {
                        let resolved;
                        let receiver = if call.continues_nullsafe {
                            &call.receiver_type
                        } else {
                            match &union_receiver {
                                Some(receiver) => receiver,
                                None => {
                                    resolved =
                                        types::resolve_value(&server.index, &call.receiver_type);
                                    &resolved
                                }
                            }
                        };
                        types::chained_method_return(
                            &server.index,
                            receiver,
                            name,
                            &call.return_arguments(),
                            call.is_nullsafe,
                            call.continues_nullsafe,
                        )
                    }
                    CallTarget::Function(name) => {
                        let context = &analysis.contexts[call.ctx as usize];
                        types::function_return(
                            &server.index,
                            &context.function_candidates(name),
                            &call.return_arguments(),
                        )
                    }
                    CallTarget::Callable(_) => {
                        super::completion::call_return_type(server, analysis, call)
                            .unwrap_or_default()
                    }
                    CallTarget::Constructor { .. } | CallTarget::AnonymousConstructor { .. } => {
                        TypeRef::Unknown
                    }
                };
                // A signature selected from one branch cannot describe a
                // call whose return type is unresolved on another branch.
                (ty != TypeRef::Unknown || union_receiver.is_some()).then(|| types::describe(&ty))
            } else {
                None
            };
            if let Some(return_type) = inferred.as_ref().or(signature.return_type.as_ref())
                && !matches!(return_type.as_str(), "void" | "never" | "mixed" | "null")
            {
                hints.push(InlayHint {
                    position: document.position(analysis.tokens[close].end),
                    label: InlayHintLabel::String(format!(": {return_type}")),
                    kind: Some(InlayHintKind::TYPE),
                    text_edits: None,
                    tooltip: None,
                    padding_left: Some(true),
                    padding_right: None,
                    data: None,
                });
            }
        }
    }
    if server.config.inlay_hints.closure_parameter_types {
        for (span, ty) in contextual_parameters(server, analysis) {
            if (from..=to).contains(&(span.start as usize)) {
                hints.push(InlayHint {
                    position: document.position(span.start as usize),
                    label: InlayHintLabel::String(format!("{} ", types::describe(&ty))),
                    kind: Some(InlayHintKind::TYPE),
                    text_edits: None,
                    tooltip: None,
                    padding_left: false.into(),
                    padding_right: false.into(),
                    data: None,
                });
            }
        }
    }
    hints.sort_by_key(|hint| (hint.position.line, hint.position.character));
    hints
}

pub(crate) fn contextual_parameters(
    server: &Server,
    analysis: &FileAnalysis,
) -> Vec<(Span, TypeRef)> {
    analysis
        .assignments
        .iter()
        .filter_map(|assignment| {
            let TypeRef::CallbackParameter(param) = &assignment.ty else {
                return None;
            };
            if assignment.at != param.span.start {
                return None;
            }
            let ty = types::resolve_value(&server.index, &assignment.ty);
            (ty != TypeRef::Unknown).then_some((param.span, ty))
        })
        .collect()
}

fn parameter_hints(
    document: &Document,
    tokens: &[Token],
    call: &CallSite,
    open: usize,
    close: usize,
    signature: &Signature,
    hints: &mut Vec<InlayHint>,
) {
    let text = &document.text;
    for (index, argument) in split_arguments(tokens, open, close).iter().enumerate() {
        if argument.spread {
            break;
        }
        if argument.named {
            continue;
        }
        let Some(parameter) = signature.params.get(index) else {
            break;
        };
        if parameter.variadic {
            break;
        }
        let written = text[argument.start..argument.end].trim();
        if written == format!("${}", parameter.name) {
            continue;
        }
        hints.push(InlayHint {
            position: document.position(argument.start),
            label: InlayHintLabel::String(format!("{}:", parameter.name)),
            kind: Some(InlayHintKind::PARAMETER),
            text_edits: None,
            tooltip: Some(lsp_types::InlayHintTooltip::String(format!(
                "{}() parameter",
                callee_name(call)
            ))),
            padding_left: None,
            padding_right: Some(true),
            data: None,
        });
    }
}

fn callee_name(call: &CallSite) -> &str {
    match &call.target {
        CallTarget::Function(name) => crate::analysis::resolve::name_text(name),
        CallTarget::Callable(target) => match target.as_ref() {
            types::CallbackResult::FunctionCallable { candidates, .. } => candidates
                .first()
                .map_or("", |name| crate::analysis::resolve::split_last(name).1),
            types::CallbackResult::MethodCallable { name, .. } => name,
            _ => "",
        },
        CallTarget::Method { name, .. } => name,
        CallTarget::Constructor { class } => class,
        CallTarget::AnonymousConstructor { .. } => "__construct",
    }
}

/// The token indices of the argument list of a call whose callee ends at
/// `after`.
fn matching_parens(tokens: &[Token], after: usize) -> Option<(usize, usize)> {
    let mut cursor = tokens.iter().position(|token| token.start >= after)?;
    while cursor < tokens.len() && tokens[cursor].is_trivia() {
        cursor += 1;
    }
    if tokens.get(cursor)?.kind != TokenKind::Char(b'(') {
        return None;
    }
    let open = cursor;
    let mut depth = 0i32;
    while cursor < tokens.len() {
        match tokens[cursor].kind {
            TokenKind::Char(b'(') => depth += 1,
            TokenKind::Char(b')') => {
                depth -= 1;
                if depth == 0 {
                    return Some((open, cursor));
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    None
}

#[derive(Debug, PartialEq, Eq)]
struct Argument {
    start: usize,
    end: usize,
    /// `name: $value`
    named: bool,
    /// `...$values`
    spread: bool,
}

/// Splits the tokens strictly between the call's parentheses at top-level
/// commas. Trivia is excluded from the argument bounds.
fn split_arguments(tokens: &[Token], open: usize, close: usize) -> Vec<Argument> {
    let mut arguments = Vec::new();
    let mut depth = 0i32;
    let mut start = None;
    let mut end = 0;
    for index in open + 1..close {
        let token = &tokens[index];
        match token.kind {
            TokenKind::Char(b'(') | TokenKind::Char(b'[') | TokenKind::Char(b'{') => depth += 1,
            TokenKind::Char(b')') | TokenKind::Char(b']') | TokenKind::Char(b'}') => depth -= 1,
            TokenKind::Char(b',') if depth == 0 => {
                if let Some(first) = start.take() {
                    arguments.push(argument(tokens, first, end));
                }
                continue;
            }
            _ => {}
        }
        if token.is_trivia() {
            continue;
        }
        if start.is_none() {
            start = Some(index);
        }
        end = index;
    }
    if let Some(first) = start {
        arguments.push(argument(tokens, first, end));
    }
    arguments
}

fn argument(tokens: &[Token], start: usize, end: usize) -> Argument {
    let named = start < end
        && is_name(&tokens[start].kind)
        && tokens[start + 1..=end]
            .iter()
            .find(|token| !token.is_trivia())
            .is_some_and(|token| token.kind == TokenKind::Char(b':'));
    Argument {
        start: tokens[start].start,
        end: tokens[end].end,
        named,
        spread: tokens[start].kind == TokenKind::Ellipsis,
    }
}

fn is_name(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::String
            | TokenKind::NameQualified
            | TokenKind::NameFullyQualified
            | TokenKind::NameRelative
    )
}

#[derive(Debug, PartialEq, Eq)]
struct Parameter {
    name: String,
    variadic: bool,
}

#[derive(Debug)]
struct Signature {
    params: Vec<Parameter>,
    generic_return: bool,
    return_type: Option<String>,
}

impl Signature {
    fn from_decl(decl: &Decl) -> Self {
        Self {
            params: decl
                .params
                .iter()
                .map(|param| Parameter {
                    name: param.name.clone(),
                    variadic: param.variadic,
                })
                .collect(),
            generic_return: decl
                .doc
                .as_deref()
                .is_some_and(|doc| doc.contains("@template")),
            return_type: decl.return_type.as_deref().map(str::to_owned),
        }
    }
}

fn resolve(server: &Server, analysis: &FileAnalysis, call: &CallSite) -> Option<Signature> {
    match &call.target {
        CallTarget::Callable(target) => match target.resolve_call_target(&server.index)?.as_ref() {
            types::CallbackResult::FunctionCallable { candidates, .. } => {
                function_signature(server, candidates)
            }
            types::CallbackResult::MethodCallable { receiver, name, .. } => {
                let class = types::class_of(&types::resolve_value(&server.index, receiver))?;
                member_signature(server, &class, name)
            }
            _ => None,
        },
        CallTarget::Function(name) => {
            let context = analysis.contexts.get(call.ctx as usize)?;
            function_signature(server, context.function_candidates(name))
        }
        CallTarget::Method { receiver, name, .. } => {
            let enclosing = call
                .enclosing
                .and_then(|index| analysis.decls.get(index))
                .and_then(|decl| decl.container.as_deref());
            let class = types::class_of(&types::resolve_value(&server.index, &call.receiver_type))
                .or_else(|| util::receiver_class(server, receiver, enclosing))?;
            member_signature(server, &class, name)
        }
        CallTarget::Constructor { class } => {
            if let Some((_, target)) = util::constructor_target(server, class) {
                signature_for_member(server, target)
            } else {
                member_signature(server, class, "__construct")
            }
        }
        CallTarget::AnonymousConstructor { target, .. } => match target {
            crate::analysis::AnonymousConstructor::Declared(index) => {
                analysis.decls.get(*index).map(Signature::from_decl)
            }
            crate::analysis::AnonymousConstructor::Inherited { .. }
            | crate::analysis::AnonymousConstructor::Composed(_) => {
                let (_, member) = util::anonymous_constructor_target(server, target)?;
                signature_for_member(server, member)
            }
        },
    }
}

fn function_signature(
    server: &Server,
    candidates: impl IntoIterator<Item = impl AsRef<str>>,
) -> Option<Signature> {
    for name in candidates {
        let name = name.as_ref();
        if let Some(location) = server.index.function_decls(name).into_iter().next() {
            return server.index.decl(&location).map(Signature::from_decl);
        }
        if let Some(function) = server.index.builtins.function(name) {
            return Some(Signature {
                generic_return: false,
                params: function
                    .params
                    .iter()
                    .map(|param| Parameter {
                        name: param.name.to_owned(),
                        variadic: param.variadic,
                    })
                    .collect(),
                return_type: function.return_type.map(str::to_owned),
            });
        }
    }
    None
}

fn member_signature(server: &Server, class: &str, name: &str) -> Option<Signature> {
    signature_for_member(
        server,
        util::member_target(server, class, MemberKind::Method, name)?,
    )
}

fn signature_for_member(server: &Server, target: MemberTarget) -> Option<Signature> {
    match target {
        MemberTarget::Project(location) => server.index.decl(&location).map(Signature::from_decl),
        MemberTarget::Builtin(member) => Some(Signature {
            generic_return: false,
            params: detail_params(member.detail),
            return_type: member.return_type.map(str::to_owned),
        }),
    }
}

/// Extracts `$name` parameters from a rendered builtin signature.
fn detail_params(detail: &str) -> Vec<Parameter> {
    let (Some(open), Some(close)) = (detail.find('('), detail.rfind(')')) else {
        return Vec::new();
    };
    if close <= open {
        return Vec::new();
    }
    split_top_level(&detail[open + 1..close])
        .into_iter()
        .filter_map(|part| {
            let dollar = part.find('$')?;
            let name: String = part[dollar + 1..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() {
                return None;
            }
            Some(Parameter {
                name,
                variadic: part.contains("..."),
            })
        })
        .collect()
}

fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use lsp_types::Position;

    #[test]
    fn contextual_parameter_uses_cross_file_collection_templates() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.open_document(
            "/collection.php".into(),
            1,
            r"<?php
namespace Illuminate\Support;
/**
 * @template TKey of array-key
 * @template-covariant TValue
 */
class Collection {
    /**
     * @template TMapValue
     * @param callable(TValue, TKey): TMapValue $callback
     * @return static<TKey, TMapValue>
     */
    public function map(callable $callback) {}
}
"
            .to_owned(),
        );
        let path = Path::new("/app.php");
        let source = r"<?php
namespace App;
use Illuminate\Support\Collection;
class User { function name(): string {} }
/**
 * @template Key
 * @template Item
 * @extends Collection<Key, Item>
 */
class Users extends Collection {}
/** @param Users<int, User> $users */
function names(Users $users) {
    $mapped = $users->map(fn ($user, int $key) => $user->name());
    $mapped->map(callback: function ($value) { return $value; });
}
";
        server.open_document(path.to_owned(), 1, source.to_owned());
        let analysis = &server.analyses[path];
        let result = contextual_parameters(&server, analysis);
        assert_eq!(result.len(), 2, "{result:?}");
        let inferred: Vec<_> = result.iter().map(|(_, ty)| types::describe(ty)).collect();
        assert_eq!(inferred, ["App\\User", "string"]);
        let assignment = analysis
            .assignments
            .iter()
            .find(|assign| assign.var == "mapped")
            .unwrap();
        assert_eq!(
            types::describe(&types::resolve_value(&server.index, &assignment.ty)),
            "App\\Users<int, string>"
        );
        let offset = source.find("$user->name").unwrap() + 1;
        let var = util::var_at(analysis, offset).unwrap();
        assert_eq!(
            util::variable_type(&server, analysis, var),
            Some(TypeRef::Class("App\\User".to_owned()))
        );
        let document = &server.documents[path];
        let items = hints(
            &server,
            path,
            Range::new(Position::new(0, 0), document.position(source.len())),
        );
        assert!(items.iter().any(
            |hint| matches!(&hint.label, InlayHintLabel::String(label) if label == "App\\User ")
        ));
    }

    fn arguments(source: &str) -> Vec<String> {
        let analysis = analyze(source.as_bytes(), true);
        let call = analysis
            .calls
            .iter()
            .find(|call| {
                matches!(&call.target, CallTarget::Function(name)
                    if crate::analysis::resolve::name_text(name) == "f")
            })
            .expect("call to f");
        let (open, close) =
            matching_parens(&analysis.tokens, call.span.end as usize).expect("argument list");
        split_arguments(&analysis.tokens, open, close)
            .into_iter()
            .map(|argument| source[argument.start..argument.end].to_owned())
            .collect()
    }

    #[test]
    fn generic_mixins_project_members_and_callable_parameters() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/mixins.php");
        server.open_document(
            path.into(),
            1,
            r"<?php
namespace App;
class User { function name(): string {} }
/**
 * @template Item
 * @property-read Item $current
 * @mixin Users
 */
class Store {
    /** @return Item */
    function first() {}
    /**
     * @template Output
     * @param callable(Item): Output $fn
     * @return Output
     */
    function apply(callable $fn) {}
}
/**
 * @template T
 * @mixin Store<T>
 * @mixin T
 */
class Proxy {}
/** @extends Proxy<User> */
class Users extends Proxy { function count(): int {} }
function inspect(Users $users) {
    $first = $users->first();
    $property = $users->current;
    $name = $users->name();
    $count = $users->count();
    $result = $users->apply(fn ($item) => $item->name());
}
"
            .into(),
        );
        let analysis = &server.analyses[path];
        for (name, expected) in [
            ("first", r"App\User"),
            ("property", r"App\User"),
            ("name", "string"),
            ("count", "int"),
            ("result", "string"),
        ] {
            let assignment = analysis
                .assignments
                .iter()
                .find(|assign| assign.var == name)
                .unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected,
                "{name}"
            );
        }
        let inferred = contextual_parameters(&server, analysis);
        assert_eq!(inferred.len(), 1);
        assert_eq!(inferred[0].1, TypeRef::Class(r"App\User".into()));
    }

    #[test]
    fn inherited_callback_annotations_project_types_through_the_implementation() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/inherited-callback.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
class Result {}
class Item { public function result(): Result {} }
class Other {}
/** @template T */
interface Transformer {
    /**
     * @template R
     * @param callable(T): R $callback
     * @return R
     */
    public function apply(callable $callback): mixed;
}
/** @implements Transformer<Item> */
class Impl implements Transformer {
    public function apply(callable $handler): mixed {}
}
/** @implements Transformer<Item> */
class Own implements Transformer {
    /** @param callable(Other): string $handler */
    public function apply(callable $handler): mixed {}
}
interface Different {
    /** @param callable(Other): mixed $callback */
    public function apply(callable $callback): mixed;
}
/** @implements Transformer<Item> */
class Ambiguous implements Transformer, Different {
    public function apply(callable $handler): mixed {}
}
function probe(Impl $impl, Own $own, Ambiguous $ambiguous) {
    $result = $impl->apply(handler: fn ($item) => $item->result());
    $own->apply(fn ($other) => '');
    $ambiguous->apply(fn ($unknown) => $unknown);
}
"
            .to_owned(),
        );
        let analysis = &server.analyses[path];
        let hints: Vec<_> = contextual_parameters(&server, analysis)
            .into_iter()
            .map(|(_, ty)| types::describe(&ty))
            .collect();
        assert_eq!(hints, ["Item", "Other"]);
        let result = analysis
            .assignments
            .iter()
            .find(|assign| assign.var == "result")
            .unwrap();
        assert_eq!(
            types::describe(&types::resolve_value(&server.index, &result.ty)),
            "Result"
        );
    }

    #[test]
    fn inherited_return_annotations_use_implementation_parameters_and_native_type() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/inherited-return.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
class Item {}
class Other {}
interface Contract {
    /** @return ($enabled is true ? Item : null) */
    public function pick(bool $enabled = false): ?object;
}
class Impl implements Contract {
    public function pick(bool $flag = true): ?object {}
}
class Narrow implements Contract {
    public function pick(bool $flag = true): Other {}
}
interface Alternate {
    /** @return Other */
    public function pick(bool $enabled = false): ?object;
}
class Ambiguous implements Contract, Alternate {
    public function pick(bool $enabled = true): ?object {}
}
class Own implements Contract {
    /** @phpstan-return Other */
    public function pick(bool $flag = true): ?object {}
}
/** @template T */
abstract class ParentReader {
    /** @return T */
    public function first(): object {}
}
/** @extends ParentReader<Item> */
class ChildReader extends ParentReader {
    public function first(): object {}
}
function probe(Impl $reader, Narrow $narrow, Ambiguous $ambiguous, Own $own, ChildReader $child) {
    $byDefault = $reader->pick();
    $byName = $reader->pick(flag: false);
    $guarded = $narrow->pick();
    $conflict = $ambiguous->pick();
    $explicit = $own->pick();
    $generic = $child->first();
}
"
            .to_owned(),
        );
        let analysis = &server.analyses[path];
        for (name, expected) in [
            ("byDefault", "Item"),
            ("byName", "null"),
            ("guarded", "Other"),
            ("conflict", "?object"),
            ("explicit", "Other"),
            ("generic", "Item"),
        ] {
            let assignment = analysis.assignments.iter().find(|a| a.var == name).unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn conditional_return_reads_live_class_constant_literals() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/caller.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
function check(Reader $reader) {
    $mode = Derived::MODE;
    $inherited = $reader->get($mode);
    $default = $reader->get();
    $shadowed = $reader->get(Shadow::MODE);
    $computed = $reader->get(ComputedMode::MODE);
}
"
            .to_owned(),
        );
        for (value, expected) in [(1, "Item"), (2, "null")] {
            let declarations = format!(
                r"<?php
class Item {{}}
class Modes {{ public const MODE = {value}; }}
class Derived extends Modes {{}}
class Shadow extends Modes {{ public const MODE = 2; }}
class ComputedMode extends Modes {{ public const MODE = 1 + 1; }}
class Reader {{
    private const DEFAULT_MODE = {value};
    /** @return ($mode is 1 ? Item : null) */
    function get(int $mode = self::DEFAULT_MODE): ?Item {{}}
}}
"
            );
            server.open_document("/declarations.php".into(), value, declarations);
            for (name, result) in [
                ("inherited", expected),
                ("default", expected),
                ("shadowed", "null"),
                ("computed", "null"),
            ] {
                let assignment = server.analyses[path]
                    .assignments
                    .iter()
                    .find(|a| a.var == name)
                    .unwrap();
                assert_eq!(
                    types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                    result,
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn magic_member_contracts_specialize_names_and_inherited_templates() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.open_document(
            "/proxy.php".into(),
            1,
            r#"<?php
class User {}
class Native {}
/**
 * @template Item
 * @property-read string $documented
 * @method bool declared()
 */
class Proxy {
    public int $real;
    public function realMethod(): int {}
    /** @return ($property is 'record'|'other' ? Item : string) */
    public function __get(string $property): mixed {}
    /** @return ($method is 'fetch' ? Item : ($method is 'number' ? int : null)) */
    public function __call(string $method, array $args): mixed {}
    /** @return ($method is 'create' ? Item : null) */
    public static function __callStatic(string $method, array $args): mixed {}
}
/** @extends Proxy<User> */
class Users extends Proxy {}
class NativeBound {
    /** @return ($name is 'bad' ? string : User) */
    public function __get(string $name): object {}
    public function __call(string $name, array $arguments): Native {}
}
/** @mixin Users */
class Described {}
class Relay {
    /**
     * @template Value
     * @param array{value: Value} $args
     * @return Value
     */
    public function __call(string $name, array $args): mixed {}
}
"#
            .into(),
        );
        let path = Path::new("/consumer.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
function inspect(Users $proxy, ?Users $nullable, NativeBound $bounded, Described $empty, Relay $relay) {
    $property = $proxy->record;
    $alternate = $proxy->other;
    $unknownName = $proxy->different;
    $nullableProperty = $nullable?->record;
    $objectCall = $proxy->fetch();
    $case = $proxy->Fetch();
    $scalar = $proxy->number();
    $staticCall = Users::create();
    $realProperty = $proxy->real;
    $realMethod = $proxy->realMethod();
    $documentedProperty = $proxy->documented;
    $documentedMethod = $proxy->declared();
    $nativeBound = $bounded->bad;
    $nativeCall = $bounded->fallback();
    $noStaticHandler = NativeBound::fallback();
    $mixinOnly = $empty->fetch();
    $namedArgument = $relay->identity(value: new User());
}
"
            .into(),
        );
        let analysis = &server.analyses[path];
        for (name, expected) in [
            ("property", "User"),
            ("alternate", "User"),
            ("unknownName", "string"),
            ("nullableProperty", "?User"),
            ("objectCall", "User"),
            ("case", "null"),
            ("scalar", "int"),
            ("staticCall", "User"),
            ("realProperty", "int"),
            ("realMethod", "int"),
            ("documentedProperty", "string"),
            ("documentedMethod", "bool"),
            ("nativeBound", "object"),
            ("nativeCall", "Native"),
            ("noStaticHandler", "mixed"),
            ("mixinOnly", "mixed"),
            ("namedArgument", "User"),
        ] {
            let assignment = analysis.assignments.iter().find(|a| a.var == name).unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn nested_conditional_generics_specialize_collection_grouping() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/grouping.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
class User { function department(): string {} }
function department(User $user): string { return $user->department(); }
class Grouping {
    function byDepartment(User $user): string { return $user->department(); }
    static function byId(User $user): int { return 1; }
    /** @return Custom<User, string> */
    function users(): Custom {}
}
/**
 * @template Key
 * @template Value
 */
class Collection {
    /** @return Value|null */
    function first() {}
    /**
     * @template Output
     * @param callable(Value, Key): Output $callback
     * @return Collection<Key, Output>
     */
    function map(callable $callback) {}
    /**
     * @template GroupKey of array-key
     * @param (callable(Value, Key): GroupKey)|array|string $by
     * @return static<($by is string ? array-key : ($by is array ? array-key : GroupKey)), static<($preserveKeys is true ? Key : int), ($by is array ? mixed : Value)>>
     */
    function groupBy($by, bool $preserveKeys = false): static {}
    /**
     * @template DefaultValue
     * @param DefaultValue|(\Closure(): DefaultValue) $fallback
     * @return Value|DefaultValue
     */
    function getOrPut($fallback) {}
}
/**
 * @template Item
 * @template Index
 * @extends Collection<Index, Item>
 */
class Custom extends Collection {}
class Fallback {}
/** @param Custom<User, string> $users */
function check(Custom $users, Grouping $grouping, bool $preserve) {
    $grouped = $users->groupBy(fn ($user) => $user->department());
    $kept = $users->groupBy(preserveKeys: true, by: fn ($user) => $user->department());
    $either = $users->groupBy(fn ($user) => $user->department(), $preserve);
    $column = $users->groupBy('department');
    $columns = $users->groupBy(['department']);
    $first = $grouped->first()?->first();
    $direct = $users->groupBy(department(...));
    $callable = $grouping->byDepartment(...);
    $alias = $callable;
    $aliased = $users->groupBy(preserveKeys: true, by: $alias);
    $static = $users->groupBy(Grouping::byId(...));
    $stringCallable = $users->groupBy('department');
    $arrayCallable = $users->groupBy([$grouping, 'byDepartment']);
    $alias = ['department'];
    $reassigned = $users->groupBy($alias);
    $make = fn () => new Fallback();
    $value = $users->getOrPut($make);
}
/** @param Custom<Grouping, string> $groupings */
function nested(Custom $groupings) {
    $nested = $groupings->map(fn ($grouping) =>
        $grouping->users()->groupBy($grouping->byDepartment(...))
    )->first();
    $nestedItem = $groupings->map(fn ($grouping) =>
        $grouping->users()->groupBy($grouping->byDepartment(...))->first()?->first()
    )->first();
}
"
            .into(),
        );
        let analysis = &server.analyses[path];
        for (name, expected) in [
            ("grouped", "Custom<Custom<User, int>, string>"),
            ("kept", "Custom<Custom<User, string>, string>"),
            ("either", "Custom<Custom<User, string|int>, string>"),
            ("column", "Custom<Custom<User, int>, int|string>"),
            ("columns", "Custom<Custom<mixed, int>, int|string>"),
            ("first", "?User"),
            ("direct", "Custom<Custom<User, int>, string>"),
            ("aliased", "Custom<Custom<User, string>, string>"),
            ("static", "Custom<Custom<User, int>, int>"),
            ("stringCallable", "Custom<Custom<User, int>, int|string>"),
            ("arrayCallable", "Custom<Custom<mixed, int>, int|string>"),
            ("reassigned", "Custom<Custom<mixed, int>, int|string>"),
            ("nested", "?Custom<Custom<User, int>, string>"),
            ("nestedItem", "?User"),
            ("value", "User|Fallback"),
        ] {
            let assignment = analysis.assignments.iter().find(|a| a.var == name).unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn conditional_phpdoc_returns_specialize_known_arguments_and_keep_unknown_branches() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/conditional-docs.php");
        server.open_document(path.to_owned(), 1, r"<?php
class User {}
interface Reader {
    /**
     * @template T of object
     * @template TType of string|class-string<T>
     * @param TType $type
     * @psalm-return (TType is class-string<T> ? T : mixed)
     * @phpstan-return ($type is class-string<T> ? T : mixed)
     */
    public function read(string $type): mixed;
    /**
     * @template T of object
     * @template B
     * @param string|class-string<T> $id
     * @param B $mode
     * @return ($id is class-string<T> ? (B is 0|1 ? T|object : T|object|null) : (B is 0|1 ? object : object|null))
     */
    public function get(string $id, int $mode = 1): ?object;
    /**
     * @return string|resource
     * @psalm-return ($stream is true ? resource : string)
     */
    public function content(bool $stream = false);
}
/** @return ($asUser is not false ? User : null) */
function choose(bool $asUser): ?User {}
function check(Reader $reader, bool $flag, string $name, int $mode) {
    $user = $reader->read(User::class);
    $unknown = $reader->read($name);
    $found = $reader->get(mode: 0, id: User::class);
    $optional = $reader->get(User::class, 2);
    $unspecified = $reader->get(User::class);
    $dynamic = $reader->get(User::class, $mode);
    $resourceResult = $reader->content(true);
    $default = $reader->content();
    $either = $reader->content($flag);
    $chosen = choose(true);
    $omitted = choose(false);
}
".to_owned());
        let analysis = &server.analyses[path];
        for (name, expected) in [
            ("user", "User"),
            ("unknown", "mixed"),
            ("found", "User|object"),
            ("optional", "User|object|null"),
            ("unspecified", "User|object"),
            ("dynamic", "User|object|null"),
            ("resourceResult", "resource"),
            ("default", "string"),
            ("either", "resource|string"),
            ("chosen", "User"),
            ("omitted", "null"),
        ] {
            let assignment = analysis.assignments.iter().find(|a| a.var == name).unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn conditional_trait_callbacks_share_input_templates_and_merge_outputs() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/conditionable.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
trait Conditionable {
    /**
     * @template Value
     * @template Result
     * @param (\Closure($this): Value)|Value|null $value
     * @param (callable($this, Value): Result)|null $callback
     * @param (callable($this, Value): Result)|null $default
     * @return $this|Result
     */
    function when($value = null, ?callable $callback = null, ?callable $default = null) {}
}
/** @template T */
class Box {
    use Conditionable;
    /** @return T */
    function first() {}
}
class Person { function label(): Label {} }
class Label {}
class Fallback {}
/** @param Box<Person> $box */
function labels(Box $box) {
    $nested = $box->when(
        default: fn ($fallback, $other) => new Fallback(),
        callback: fn ($branch, $person) => $person->label(),
        value: fn ($container) => $container->first(),
    );
    $plain = $box->when(new Person(), fn ($direct, $person) => $person->label());
    $literal = $box->when('strlen', fn ($unused, $functionName) => $functionName);
}
"
            .to_owned(),
        );
        let analysis = &server.analyses[path];
        for (name, expected) in [
            ("nested", "Box<Person>|Label|Fallback"),
            ("plain", "Box<Person>|Label"),
            ("literal", "Box<Person>|string"),
        ] {
            let assignment = analysis.assignments.iter().find(|a| a.var == name).unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected
            );
        }
        let parameter_types: Vec<_> = contextual_parameters(&server, analysis)
            .into_iter()
            .map(|(_, ty)| types::describe(&ty))
            .collect();
        assert_eq!(
            parameter_types,
            [
                "Box<Person>",
                "Person",
                "Box<Person>",
                "Person",
                "Box<Person>",
                "Box<Person>",
                "Person",
                "Box<Person>",
                "string",
            ]
        );
    }

    #[test]
    fn nested_collection_callbacks_keep_their_own_parameters_and_outer_captures() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/nested.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
/** @template T */
class Collection {
    /**
     * @template U
     * @param callable(T): U $callback
     * @return Collection<U>
     */
    function map(callable $callback) {}
    /** @return T */
    function first() {}
}
class ChildLabel {}
class OwnerLabel {}
class Child { function label(): ChildLabel {} }
class Owner {
    function label(): OwnerLabel {}
    /** @return Collection<Child> */
    function children() {}
}
/** @param Collection<Owner> $owners */
function labels(Collection $owners) {
    $fromChild = $owners->map(fn($owner) => $owner->children()
        ->map(callback: fn($owner) => $owner->label())->first())->first();
    $fromOwner = $owners->map(function ($owner) {
        $alias = $owner;
        return $owner->children()->map(function ($child) use ($alias) {
            return $alias->label();
        })->first();
    })->first();
}
"
            .to_owned(),
        );
        for (name, class) in [("fromChild", "ChildLabel"), ("fromOwner", "OwnerLabel")] {
            let assignment = server.analyses[path]
                .assignments
                .iter()
                .find(|a| a.var == name)
                .unwrap();
            assert_eq!(
                types::resolve_value(&server.index, &assignment.ty),
                TypeRef::Class(class.into())
            );
        }
    }

    #[test]
    fn collection_map_preserves_generic_union_and_projects_the_mapped_value() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.open_document(
            "/collections.php".into(),
            1,
            r"<?php
namespace Illuminate\Support;
/**
 * @template TKey
 * @template TValue
 */
class Collection {
    /** @return TValue */
    public function first() {}
}
namespace Illuminate\Database\Eloquent;
use Illuminate\Support\Collection as BaseCollection;
/**
 * @template TKey
 * @template TModel
 * @extends BaseCollection<TKey, TModel>
 */
class Collection extends BaseCollection {
    /**
     * @template TMapValue
     * @phpstan-param callable(TModel, TKey): TMapValue $callback
     * @param callable $callback
     * @return BaseCollection<TKey, TMapValue>|static<TKey, TMapValue>
     */
    public function map(callable $callback) {}

    /**
     * @template TMapValue
     * @param callable(TModel, TKey): TMapValue $callback
     * @return ?(BaseCollection<TKey, TMapValue>|static<TKey, TMapValue>)
     */
    public function mapOrNull(callable $callback) {}
}
"
            .to_owned(),
        );
        let path = Path::new("/mapped.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
namespace App;
use Illuminate\Database\Eloquent\Collection;
class Name {}
class OtherName {}
class Model {}
class User extends Model { function name(): Name {} }
class Other { function name(): OtherName {} }
/**
 * @template Item
 * @psalm-template-extends Collection<int, Item>
 */
class Users extends Collection {}
/**
 * @template TItem
 * @extends Users<TItem>
 */
class ActiveUsers extends Users {}
/**
 * @template Item
 * @template Key
 * @extends Collection<Key, Item>
 */
class Reordered extends Collection {}
/** @extends Collection<int, User> */
class Fixed extends Collection {}
/** @extends Collection<int, self> */
class SelfItems extends Collection {
    function name(): Name {}
}
/** @param Collection<int, User> $users */
function names(Collection $users) {
    $mapped = $users->map(callback: function ($user) {
        $name = $user->name();
        return $name;
    });
    $first = $mapped->first();
}
/** @param Users<User> $users */
function inherited(Users $users) {
    $inherited = $users->first();
    $remapped = $users->map(fn ($user) => $user->name());
    $remappedFirst = $remapped->first();
    $joinedMap = $users->map(function ($user) {
        if (rand(0, 1)) { return $user->name(); }
        return new OtherName();
    });
    $joinedFirst = $joinedMap->first();
}
/** @param ActiveUsers<User> $users */
function nullable(ActiveUsers $users) {
    $nullableMapped = $users->mapOrNull(fn ($user) => $user->name());
    $nullableFirst = $nullableMapped?->first();
}
/** @param Reordered<User, string> $users */
function reordered(Reordered $users, Fixed $fixed) {
    $reordered = $users->map(fn ($user) => $user->name());
    $fixedMapped = $fixed->map(fn ($user) => $user->name());
}
/** @param Users<User> $users */
function typed(Users $users, SelfItems $items) {
    $typedResult = $users->map(fn (Model $user) => $user->name())->first();
    $identityResult = $users->map(fn (Model $user) => $user)->first();
    $selfResult = $items->map(fn ($item) => $item->name())->first();
}
/** @param Users<User>|Reordered<Other, string> $users */
function either(Users|Reordered $users) {
    $unionMapped = $users->map(fn ($either, $key) => $either->name());
    $unionFirst = $unionMapped->first();
}
"
            .to_owned(),
        );
        let analysis = &server.analyses[path];
        let inferred = |var| {
            let assignment = analysis
                .assignments
                .iter()
                .find(|assign| assign.var == var)
                .unwrap();
            types::describe(&types::resolve_value(&server.index, &assignment.ty))
        };
        assert_eq!(
            contextual_parameters(&server, analysis)[0].1,
            TypeRef::Class(r"App\User".into())
        );
        assert_eq!(
            inferred("mapped"),
            r"Illuminate\Support\Collection<int, App\Name>|Illuminate\Database\Eloquent\Collection<int, App\Name>"
        );
        assert_eq!(inferred("first"), r"App\Name");
        assert_eq!(inferred("inherited"), r"App\User");
        assert_eq!(
            inferred("remapped"),
            r"Illuminate\Support\Collection<int, App\Name>|App\Users<App\Name>"
        );
        assert_eq!(inferred("remappedFirst"), r"App\Name");
        assert_eq!(
            inferred("nullableMapped"),
            r"Illuminate\Support\Collection<int, App\Name>|App\ActiveUsers<App\Name>|null"
        );
        assert_eq!(inferred("nullableFirst"), r"?App\Name");
        assert_eq!(
            inferred("joinedMap"),
            r"Illuminate\Support\Collection<int, App\Name|App\OtherName>|App\Users<App\Name|App\OtherName>"
        );
        assert_eq!(inferred("joinedFirst"), r"App\Name|App\OtherName");
        assert_eq!(inferred("typedResult"), r"App\Name");
        assert_eq!(inferred("identityResult"), r"App\User");
        assert_eq!(inferred("selfResult"), r"App\Name");
        assert_eq!(
            inferred("reordered"),
            r"Illuminate\Support\Collection<string, App\Name>|App\Reordered<App\Name, string>"
        );
        let hints = contextual_parameters(&server, analysis);
        let hint = |name: &str| {
            let text = &server.documents[path].text;
            let offset = text.find(name).unwrap();
            let (_, ty) = hints
                .iter()
                .find(|(span, _)| span.start as usize == offset)
                .unwrap();
            types::describe(ty)
        };
        assert_eq!(hint("$either"), r"App\User|App\Other");
        assert_eq!(hint("$key"), "int|string");
        assert_eq!(
            inferred("unionMapped"),
            r"Illuminate\Support\Collection<int, App\Name>|App\Users<App\Name>|Illuminate\Support\Collection<string, App\OtherName>|App\Reordered<App\OtherName, string>"
        );
        assert_eq!(inferred("unionFirst"), r"App\Name|App\OtherName");
        assert_eq!(
            inferred("fixedMapped"),
            r"Illuminate\Support\Collection<int, App\Name>|Illuminate\Database\Eloquent\Collection<int, App\Name>"
        );
        server.config.inlay_hints.return_types = true;
        let document = &server.documents[path];
        let call = "$either->name()";
        let end = document.text.find(call).unwrap() + call.len();
        let range = Range::new(Position::new(0, 0), document.position(document.text.len()));
        assert!(super::hints(&server, path, range).iter().any(|hint| {
            hint.position == document.position(end)
                && matches!(
                    &hint.label,
                    InlayHintLabel::String(label) if label == r": App\Name|App\OtherName"
                )
        }));
    }

    #[test]
    fn collection_map_propagates_callback_branch_returns() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/branches.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
/**
 * @template TValue
 */
class Collection {
    /**
     * @template TResult
     * @param callable(TValue): TResult $callback
     * @return Collection<TResult>
     */
    public function map(callable $callback) {}
}
class User {
    public function name(): string {}
    public function id(): int {}
}
/** @param Collection<User> $users */
function results(Collection $users, bool $flag) {
    $arrow = $users->map(fn ($user) => $flag ? $user->name() : $user->id());
    $match = $users->map(fn ($user) => match ($flag) {
        true => $user->name(),
        default => throw new Exception(),
    });
    $closure = $users->map(function ($user) use ($flag) {
        $value = $user->name();
        if ($flag) {
            $value = $user->id();
            return $value;
        }
        return $value;
    });
    $nested = $users->map(fn ($user) => $flag ? $user->id() : match ($flag) {
        true => throw new Exception(),
        default => throw new Exception(),
    });
    $explicit = $users->map(function ($user) use ($flag) {
        if ($flag) { return $user->name(); }
        elseif ($user->id()) { throw new Exception(); }
        else { return $user->id(); }
    });
    $optional = $users->map(function ($user) use ($flag) {
        if ($flag) { return $user->name(); }
    });
    $joined = $users->map(function ($user) use ($flag) {
        $value = $user->name();
        if ($flag) { $value = $user->id(); }
        return $value;
    });
    $both = $users->map(function ($user) use ($flag) {
        if ($flag) { $value = $user->name(); }
        else { $value = $user->id(); }
        return $value;
    });
    $missing = $users->map(function ($user) use ($flag) {
        if ($flag) { $value = $user->id(); }
        return $value;
    });
}
"
            .to_owned(),
        );
        let analysis = &server.analyses[path];
        for (var, expected) in [
            ("arrow", "Collection<string|int>"),
            ("match", "Collection<string>"),
            ("closure", "Collection<int|string>"),
            ("nested", "Collection<int>"),
            ("explicit", "Collection<string|int>"),
            ("optional", "Collection<?string>"),
            ("joined", "Collection<int|string>"),
            ("both", "Collection<string|int>"),
            ("missing", "Collection<mixed>"),
        ] {
            let assignment = analysis
                .assignments
                .iter()
                .find(|assignment| assignment.var == var)
                .unwrap();
            let resolved = types::resolve_value(&server.index, &assignment.ty);
            assert_eq!(types::describe(&resolved), expected, "{var}");
        }
    }

    #[test]
    fn phpdoc_output_types_follow_named_calls_and_subsequent_writes() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/consumer-out.php");
        let source = r"<?php
namespace App;
function use_outputs(Writer $writer) {
    $target = new OldValue();
    $before = $target;
    hydrate(output: $target, type: NewValue::class);
    $after = $target;
    unchanged($target);
    $kept = $target;
    $writer->write(result: $target);
    $from_method = $target;
    $target = hydrate(NewValue::class, $target);
    $overwritten = $target;
}";
        server.open_document(path.to_owned(), 1, source.into());
        server.open_document(
            "/writer.php".into(),
            1,
            r"<?php
namespace App;
class OldValue {}
class NewValue {}
/**
 * @template T
 * @param class-string<T> $type
 * @phpstan-param-out T $output
 */
function hydrate(string $type, mixed &$output): bool { return true; }
/** @param-out OldValue $output */
function unchanged(mixed $output): void {}
interface Contract {
    /** @psalm-param-out OldValue $value */
    public function write(mixed &$value): void;
}
class Writer implements Contract {
    public function write(mixed &$result): void {}
}
"
            .into(),
        );
        let analysis = &server.analyses[path];
        for (name, expected) in [
            ("before", r"App\OldValue"),
            ("after", r"App\NewValue"),
            ("kept", r"App\NewValue"),
            ("from_method", r"App\OldValue"),
            ("overwritten", "bool"),
        ] {
            let assignment = analysis
                .assignments
                .iter()
                .find(|entry| entry.var == name)
                .unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn phpdoc_output_types_merge_union_receivers_and_follow_index_edits() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let caller = Path::new("/caller.php");
        let writer = Path::new("/writers.php");
        server.open_document(
            caller.to_owned(),
            1,
            r"<?php
function dispatch(WriterA|WriterB $writer) {
    $value = new Original();
    $writer->write($value);
    $after = $value;
}"
            .into(),
        );
        let contracts = r"<?php
class Original {}
class ResultA {}
class ResultB {}
class WriterA {
    /** @param-out ResultA $value */
    function write(mixed &$value) {}
}
class WriterB {
    /** @param-out ResultB $value */
    function write(mixed &$value) {}
}";
        server.open_document(writer.to_owned(), 1, contracts.into());
        let after = |server: &Server| {
            let analysis = &server.analyses[caller];
            let assignment = analysis
                .assignments
                .iter()
                .find(|entry| entry.var == "after")
                .unwrap();
            types::describe(&types::resolve_value(&server.index, &assignment.ty))
        };
        assert_eq!(after(&server), "ResultA|ResultB");

        // The caller stays open and unchanged while a contract changes.
        server.open_document(
            writer.to_owned(),
            2,
            contracts.replace("@param-out ResultB", "@param-out ResultA"),
        );
        assert_eq!(after(&server), "ResultA");
        server.open_document(
            writer.to_owned(),
            3,
            contracts.replace("@param-out ResultB", "@param ResultB"),
        );
        assert_eq!(after(&server), "mixed");
    }

    #[test]
    fn collection_map_instantiates_class_strings_from_inherited_templates() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/class-names.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
namespace Library {
    /**
     * @template Key
     * @template Value
     */
    class Collection {
        /**
         * @phpstan-template Mapped
         * @param callable(Value, Key): Mapped $callback
         * @return static<Key, Mapped>
         */
        public function map(callable $callback) {}
        /** @return Value */
        public function first() {}
    }
}
namespace App {
    class User {}
    /**
     * @template Entry
     * @phpstan-template Entry
     * @extends \Library\Collection
     * @phpstan-extends \Library\Collection<int, Entry>
     */
    class Values extends \Library\Collection {}
    /**
     * @psalm-template ObjectType
     * @psalm-extends Values<class-string<ObjectType>>
     */
    class ClassNames extends Values {}
    /** @param ClassNames<User> $classes */
    function instantiate(ClassNames $classes) {
        $instances = $classes->map(callback: static fn ($class) => new $class());
        $first = $instances->first();
    }
}
"
            .to_owned(),
        );
        let analysis = &server.analyses[path];
        let hints: Vec<_> = contextual_parameters(&server, analysis)
            .into_iter()
            .map(|(_, ty)| types::describe(&ty))
            .collect();
        assert_eq!(hints, [r"class-string<App\User>"]);
        for (name, expected) in [
            ("instances", r"Library\Collection<int, App\User>"),
            ("first", r"App\User"),
        ] {
            let assignment = analysis
                .assignments
                .iter()
                .find(|assignment| assignment.var == name)
                .unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected
            );
        }
    }

    #[test]
    fn callable_parameters_substitute_nested_inherited_templates() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/nested.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
namespace App;
/** @template T */
class Collection {
    /**
     * @template U
     * @param (\Closure(array{item: T}, ?T): U)|null $callback
     * @return Collection<U>
     */
    public function map(?\Closure $callback) {}
    /**
     * @param (callable(T): bool)|null $callback
     * @return static
     */
    public function filter(?callable $callback = null) {}
    /**
     * @template U
     * @param \Closure(U[]): U $callback
     * @return Collection<U>
     */
    public function unresolved(\Closure $callback) {}
}
class User { public function name(): string {} }
/** @extends Collection<User> */
class Users extends Collection {}
function names(Users $users) {
    $names = $users->filter(fn ($item) => true)->map(fn ($row, $maybe) => $row['item']->name());
    $unknown = $users->unresolved(fn ($items) => $items[0]);
}
"
            .to_owned(),
        );
        let analysis = &server.analyses[path];
        let hints: Vec<_> = contextual_parameters(&server, analysis)
            .into_iter()
            .map(|(_, ty)| types::describe(&ty))
            .collect();
        assert_eq!(
            hints,
            [
                r"App\User",
                r"array{item: App\User}",
                r"?App\User",
                "array<mixed>"
            ]
        );
        for (name, expected) in [
            ("names", r"App\Collection<string>"),
            ("unknown", r"App\Collection<mixed>"),
        ] {
            let assignment = analysis
                .assignments
                .iter()
                .find(|assign| assign.var == name)
                .unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected
            );
        }
    }

    #[test]
    fn flat_map_infers_structured_outputs_from_generic_trait_methods() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/flat-map.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
namespace App;
/**
 * @template Key
 * @template Value
 */
trait Enumerates {
    /**
     * @template K
     * @template V
     * @param callable(Value, Key): (Collection<K, V>|array<K, V>) $callback
     * @return static<K, V>
     */
    public function flatMap(callable $callback) {}
}
/**
 * @template Index
 * @template Item
 */
class Collection {
    /** @use Enumerates<Index, Item> */
    use Enumerates;
}
class User {
    function name(): string {}
    /** @return Collection<string, float> */
    function scores(): Collection {}
}
/**
 * @param Collection<int, User> $users
 */
function flatten(Collection $users, bool $flag) {
    $items = $users->flatMap(fn ($user) => [$user->name()]);
    $assoc = $users->flatMap(fn ($user, $key) => ['name' => $user->name(), 'id' => $key]);
    $union = $users->flatMap(fn ($user) => $flag ? [$user->name()] : ['id' => 1]);
    $invalid = $users->flatMap(fn ($user) => $flag ? [$user->name()] : false);
    $generic = $users->flatMap(fn ($user) => $user->scores());
    $mixedContainers = $users->flatMap(fn ($user) => $flag ? $user->scores() : [1]);
}
"
            .to_owned(),
        );
        let analysis = &server.analyses[path];
        let parameters: Vec<_> = contextual_parameters(&server, analysis)
            .into_iter()
            .map(|(_, ty)| types::describe(&ty))
            .collect();
        assert_eq!(&parameters[..3], &[r"App\User", r"App\User", "int"]);
        for (name, expected) in [
            ("items", r"App\Collection<int, string>"),
            ("assoc", r"App\Collection<string, string|int>"),
            ("union", r"App\Collection<int|string, string|int>"),
            ("invalid", r"App\Collection<mixed, mixed>"),
            ("generic", r"App\Collection<string, float>"),
            ("mixedContainers", r"App\Collection<string|int, float|int>"),
        ] {
            let assignment = analysis
                .assignments
                .iter()
                .find(|assignment| assignment.var == name)
                .unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn method_arguments_bind_class_strings_and_enforce_template_bounds() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/map-into.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
namespace App;
class Model {}
class User extends Model { function name(): string {} }
class Unrelated {}
/**
 * @template Key
 * @template Value
 */
class Collection {
    /**
     * @template Item of Model
     * @param class-string<Item> $class
     * @return static<Key, Item>
     */
    public function mapInto(string $class): static {}
    /**
     * @template Result
     * @param callable(Value): Result $callback
     * @return static<Key, Result>
     */
    public function map(callable $callback): static {}
}
/** @param Collection<int, string> $values */
function convert(Collection $values) {
    $users = $values->mapInto(class: User::class);
    $names = $users->map(fn ($user) => $user->name());
    $invalid = $values->mapInto(Unrelated::class);
}
"
            .to_owned(),
        );
        let analysis = &server.analyses[path];
        assert_eq!(
            contextual_parameters(&server, analysis)[0].1,
            TypeRef::Class(r"App\User".into())
        );
        for (name, expected) in [
            ("users", r"App\Collection<int, App\User>"),
            ("names", r"App\Collection<int, string>"),
            ("invalid", r"App\Collection<int, mixed>"),
        ] {
            let ty = &analysis
                .assignments
                .iter()
                .find(|assignment| assignment.var == name)
                .unwrap()
                .ty;
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, ty)),
                expected
            );
        }
    }

    #[test]
    fn static_generic_factory_results_feed_chained_callbacks() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/static.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
namespace App;
class User { function name(): string {} }
interface Enumerable {
    /** @return static */
    public static function times(int $count, callable $callback): static;
}
trait CreatesCollection {
    /**
     * @template Value
     * @param callable(int): Value $callback
     * @return static<Value>
     */
    public static function times(int $count, callable $callback): static {}
}
/** @template Item */
class Collection implements Enumerable {
    use CreatesCollection;
    /**
     * @template Value
     * @param class-string<Value> $class
     * @return static<Value>
     */
    public static function ofClass(string $class): static {}
    /**
     * @template Value
     * @param callable(Item): Value $callback
     * @return static<Value>
     */
    public function map(callable $callback): static {}
}
/**
 * @template T
 * @extends Collection<T>
 */
class Users extends Collection {}
function run() {
    $fromCallback = Users::times(2, fn ($index) => new User());
    $fromClass = Users::ofClass(class: User::class);
    $factory = Users::class;
    $fromVariable = $factory::ofClass(User::class);
    $names = Users::times(2, fn ($index) => new User())->map(fn ($user) => $user->name());
}
"
            .to_owned(),
        );
        let analysis = &server.analyses[path];
        let mut parameters: Vec<_> = contextual_parameters(&server, analysis);
        parameters.sort_by_key(|(span, _)| span.start);
        assert_eq!(
            parameters
                .iter()
                .map(|(_, ty)| types::describe(ty))
                .collect::<Vec<_>>(),
            ["int", "int", r"App\User"]
        );
        for (name, expected) in [
            ("fromCallback", r"App\Users<App\User>"),
            ("fromClass", r"App\Users<App\User>"),
            ("fromVariable", r"App\Users<App\User>"),
            ("names", r"App\Users<string>"),
        ] {
            let ty = &analysis
                .assignments
                .iter()
                .find(|assignment| assignment.var == name)
                .unwrap()
                .ty;
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, ty)),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn static_factory_infers_templates_from_array_arguments() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.open_document(
            "/factory.php".into(),
            1,
            r"<?php
/**
 * @template K
 * @template V
 */
class Collection {
    /**
     * @template Key of array-key
     * @template Value
     * @param iterable<Key, Value>|null $items
     * @return static<Key, Value>
     */
    public static function make(?iterable $items): static {}

    /**
     * @template Result
     * @param callable(V): Result $callback
     * @return static<K, Result>
     */
    public function map(callable $callback): static {}
}
class User { public function name(): string {} }
function newUser(): User {}
"
            .into(),
        );
        let path = Path::new("/example.php");
        server.open_document(
            path.to_owned(),
            1,
            r"<?php
function example(array $unknown) {
    $list = Collection::make([newUser()]);
    $named = Collection::make(items: ['first' => new User(), 0 => new User()]);
    $empty = Collection::make([]);
    $spread = Collection::make([...$unknown, new User()]);
    $names = $list->map(fn ($user) => $user->name());
}
"
            .into(),
        );
        let analysis = &server.analyses[path];
        for (name, expected) in [
            ("list", "Collection<int, User>"),
            ("named", "Collection<string|int, User>"),
            ("empty", "Collection<mixed, mixed>"),
            ("spread", "Collection<mixed, mixed>"),
            ("names", "Collection<int, string>"),
        ] {
            let assignment = analysis.assignments.iter().find(|a| a.var == name).unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected,
                "{name}"
            );
        }
        assert_eq!(
            contextual_parameters(&server, analysis)[0].1,
            TypeRef::Class("User".into())
        );
    }

    #[test]
    fn reduce_combines_the_initial_and_callback_return_types() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/reduce.php");
        server.open_document(
            path.into(),
            1,
            r"<?php
namespace App;
/** @template Item */
class Collection {
    /**
     * @template Initial
     * @template Result
     * @param callable(Initial|Result, Item): Result $callback
     * @param Initial $initial
     * @return Result
     */
    public function reduce(callable $callback, $initial = null) {}
}
class User { public function name(): string {} }
/** @param Collection<User> $users */
function combine(Collection $users, array $options) {
    $names = $users->reduce(initial: 0, callback: fn ($carry, $user) => $carry . $user->name());
    $unresolved = $users->reduce(fn ($unknown, $item) => $unknown, false);
    $default = $users->reduce(callback: fn ($carry, $user) => $user->name());
    $spread = $users->reduce(fn ($carry, $user) => $user->name(), ...$options);
}
"
            .into(),
        );
        let analysis = &server.analyses[path];
        let contextual = contextual_parameters(&server, analysis);
        assert_eq!(
            contextual
                .iter()
                .map(|(_, ty)| types::describe(ty))
                .collect::<Vec<_>>(),
            [
                "int|string",
                r"App\User",
                r"App\User",
                "?string",
                r"App\User",
                r"App\User"
            ]
        );
        let names = analysis
            .assignments
            .iter()
            .find(|a| a.var == "names")
            .unwrap();
        assert_eq!(
            types::resolve_value(&server.index, &names.ty),
            TypeRef::Scalar("string")
        );
    }

    #[test]
    fn named_function_propagates_callback_input_and_return_across_files() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.config.inlay_hints.return_types = true;
        server.open_document(
            "/library.php".into(),
            1,
            r"<?php
namespace Library;
/**
 * @template Input
 * @template Output
 * @param Input $item
 * @param callable(Input): Output $callback
 * @return Output
 */
function transform($item, callable $callback): mixed { return $callback($item); }
"
            .into(),
        );
        let path = Path::new("/user.php");
        let source = r"<?php
namespace App;
use function Library\transform as apply;
class User { public function name(): string {} }
function run() {
    $result = apply(callback: fn ($user) => $user->name(), item: new User());
}
";
        server.open_document(path.into(), 1, source.into());
        let analysis = &server.analyses[path];
        assert_eq!(
            contextual_parameters(&server, analysis)[0].1,
            TypeRef::Class(r"App\User".into())
        );
        let assignment = analysis
            .assignments
            .iter()
            .find(|a| a.var == "result")
            .unwrap();
        assert_eq!(
            types::resolve_value(&server.index, &assignment.ty),
            TypeRef::Scalar("string")
        );
        let document = &server.documents[path];
        let hints = hints(
            &server,
            path,
            Range::new(Position::new(0, 0), document.position(source.len())),
        );
        assert!(hints.iter().any(
            |hint| matches!(&hint.label, InlayHintLabel::String(label) if label == ": string")
        ));
    }

    #[test]
    fn collection_map_resolves_first_class_callable_results() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.open_document(
            "/callbacks.php".into(),
            1,
            r"<?php
namespace Lib;
class User {}
function label(User $user): string {}
class Formatter {
    public function id(User $user): int {}
    public static function score(User $user): float {}
    /**
     * @template T
     * @param T $value
     * @return T
     */
    public static function identity($value): mixed {}
}
"
            .into(),
        );
        let path = Path::new("/application.php");
        server.open_document(
            path.into(),
            1,
            r"<?php
namespace App;
use Lib\Formatter;
use Lib\User;
use function Lib\label as render;
/** @template T */
class Collection {
    /**
     * @template U
     * @param callable(T): U $callback
     * @return Collection<U>
     */
    public function map(callable $callback) {}
}
/** @param Collection<User> $users */
function mapUsers(Collection $users, Formatter $format) {
    $names = $users->map(callback: render(...));
    $ids = $users->map($format->id(...));
    $scores = $users->map(Formatter::score(...));
    $same = $users->map(Formatter::identity(...));
    $same->map(fn ($user) => $user);
    $callback = render(...);
    $alias = $callback;
    $stored = $users->map($alias);
    $called = $alias(new User());
    $callback = $format->id(...);
    $updated = $users->map($callback);
    $callback = unknown();
    $overwritten = $users->map($callback);
    unset($alias);
    $removed = $users->map($alias);
    $inline = fn ($user) => 1;
    $storedArrow = $users->map($inline);
    $array = $users->map([$format, 'id']);
    $staticArray = $users->map([Formatter::class, 'score']);
    $runtimeName = $users->map('Lib\label');
    $runtimeMethod = $users->map('Lib\Formatter::score');
    $importAlias = $users->map('render');
    $dynamicMethod = $users->map([$format, unknown()]);
    $wrongIndex = $users->map([2 => $format, 'id']);
}
"
            .into(),
        );
        let analysis = &server.analyses[path];
        for (var, expected) in [
            ("names", r"App\Collection<string>"),
            ("ids", r"App\Collection<int>"),
            ("scores", r"App\Collection<float>"),
            ("same", r"App\Collection<Lib\User>"),
            ("stored", r"App\Collection<string>"),
            ("called", "string"),
            ("updated", r"App\Collection<int>"),
            ("overwritten", r"App\Collection<mixed>"),
            ("removed", r"App\Collection<mixed>"),
            ("storedArrow", r"App\Collection<int>"),
            ("array", r"App\Collection<int>"),
            ("staticArray", r"App\Collection<float>"),
            ("runtimeName", r"App\Collection<string>"),
            ("runtimeMethod", r"App\Collection<float>"),
            ("importAlias", r"App\Collection<mixed>"),
            ("dynamicMethod", r"App\Collection<mixed>"),
            ("wrongIndex", r"App\Collection<mixed>"),
        ] {
            let assignment = analysis.assignments.iter().find(|a| a.var == var).unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected
            );
        }
        assert_eq!(
            contextual_parameters(&server, analysis)[0].1,
            TypeRef::Class(r"Lib\User".into())
        );
    }

    #[test]
    fn collection_map_infers_invokable_objects_from_live_declarations() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/objects.php");
        server.open_document(
            path.into(),
            1,
            r"<?php
namespace App;
class User {}
class MissingInvoke {}
/** @template T */
class Collection {
    /**
     * @template U
     * @param callable(T): U $callback
     * @return Collection<U>
     */
    public function map(callable $callback) {}
}
/** @param Collection<User> $users */
function render(Collection $users) {
    $labels = $users->map(new Formatter());
    $formatter = new Formatter();
    $same = $users->map(callback: $formatter);
    $identity = $users->map(new Identity());
    $missing = $users->map(new MissingInvoke());
    $labels->map(fn ($label) => $label);
}
"
            .into(),
        );
        server.open_document(
            "/formatters.php".into(),
            1,
            r"<?php
namespace App;
class Label {}
class BaseFormatter { public function __invoke(User $user): Label {} }
class Formatter extends BaseFormatter {}
class Identity {
    /**
     * @template Value
     * @param Value $value
     * @return Value
     */
    public function __invoke($value): mixed {}
}
"
            .into(),
        );
        let analysis = &server.analyses[path];
        for (var, expected) in [
            ("labels", r"App\Collection<App\Label>"),
            ("same", r"App\Collection<App\Label>"),
            ("identity", r"App\Collection<App\User>"),
            ("missing", r"App\Collection<mixed>"),
        ] {
            let assignment = analysis.assignments.iter().find(|a| a.var == var).unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected,
                "{var}"
            );
        }
        assert_eq!(
            contextual_parameters(&server, analysis)[0].1,
            TypeRef::Class(r"App\Label".into())
        );
    }

    #[test]
    fn callable_signatures_handle_receiver_names_optional_and_variadic_parameters() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/callable-signature.php");
        server.open_document(
            path.into(),
            1,
            r"<?php
namespace App;
class User { public function id(): int {} }
/** @template T */
class Collection {
    /**
     * @template R
     * @param callable($this): R $callback
     * @return R
     */
    public function pipe(callable $callback) {}
    /** @return T */
    public function first() {}
}
/** @param callable(User &$user, int $limit=, string ...$names): void $callback */
function visit(callable $callback): void {}
/** @param Collection<User> $users */
function render(Collection $users) {
    $found = $users->pipe(fn ($self) => $self->first());
    visit(fn ($user, $limit, $first, $second) => null);
    visit(fn ($user, $limit, ...$names) => null);
}
"
            .into(),
        );
        let analysis = &server.analyses[path];
        let hints: Vec<_> = contextual_parameters(&server, analysis)
            .into_iter()
            .map(|(_, ty)| types::describe(&ty))
            .collect();
        assert_eq!(
            hints,
            [
                r"App\Collection<App\User>",
                r"App\User",
                "int",
                "string",
                "string",
                r"App\User",
                "int",
                "array<int, string>"
            ]
        );
        let found = analysis
            .assignments
            .iter()
            .find(|a| a.var == "found")
            .unwrap();
        assert_eq!(
            types::describe(&types::resolve_value(&server.index, &found.ty)),
            r"App\User"
        );
    }

    #[test]
    fn callback_body_calls_bind_named_arguments_to_generic_callees() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.open_document(
            "/helpers.php".into(),
            1,
            r"<?php
namespace Lib;
/**
 * @template Element
 * @param Element $value
 * @return Element
 */
function identity($value): mixed {}
class Formatter {
    /**
     * @template Element
     * @param Element $value
     * @return Element
     */
    public static function wrap($value): mixed {}
}
"
            .into(),
        );
        let path = Path::new("/composition.php");
        server.open_document(
            path.into(),
            1,
            r"<?php
namespace App;
use Lib\Formatter;
use function Lib\identity as keep;
class User { public function name(): string {} }
/** @template T */
class Collection {
    /**
     * @template R
     * @param callable(T): R $callback
     * @return Collection<R>
     */
    public function map(callable $callback) {}
    /**
     * @template R
     * @param R $replacement
     * @return R
     */
    public function replace($replacement): mixed {}
}
/** @param Collection<User> $users */
function render(Collection $users) {
    $kept = $users->map(fn ($user) => keep(value: $user));
    $wrapped = $kept->map(fn ($user) => Formatter::wrap(value: $user->name()));
}
/** @param Collection<Collection<User>> $nested */
function names(Collection $nested) {
    $replaced = $nested->map(fn ($items) => $items->replace(replacement: 'label'));
}
"
            .into(),
        );
        let analysis = &server.analyses[path];
        for (var, expected) in [
            ("kept", r"App\Collection<App\User>"),
            ("wrapped", r"App\Collection<string>"),
            ("replaced", r"App\Collection<string>"),
        ] {
            let assignment = analysis.assignments.iter().find(|a| a.var == var).unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &assignment.ty)),
                expected,
                "{var}"
            );
        }
    }

    #[test]
    fn map_propagates_nullsafe_calls_and_coalescing() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/nullable.php");
        server.open_document(
            path.into(),
            1,
            r"<?php
class User {
    function name(): string {}
    function nickname(): ?string {}
}
/** @template Item */
class Collection {
    /**
     * @template Output
     * @param callable(Item): Output $callback
     * @return Collection<Output>
     */
    function map(callable $callback) {}
}
/**
 * @param Collection<?User> $users
 * @param Collection<User> $known
 * @param Collection<null> $empty
 * @param Collection<mixed> $unknown
 */
function names(Collection $users, Collection $known, Collection $empty, Collection $unknown) {
    $nullable = $users->map(fn ($user) => $user?->name());
    $fallback = $users->map(fn ($user) => $user?->nickname() ?? 0);
    $present = $known->map(fn ($user) => $user?->name() ?? unknown());
    $absent = $empty->map(fn ($user) => $user?->name() ?? 0);
    $throws = $users->map(fn ($user) => $user?->name() ?? throw new Exception());
    $uncertain = $unknown->map(fn ($user) => $user?->name() ?? 0);
}
"
            .into(),
        );
        let analysis = &server.analyses[path];
        for (name, expected) in [
            ("nullable", "Collection<?string>"),
            ("fallback", "Collection<string|int>"),
            ("present", "Collection<string>"),
            ("absent", "Collection<int>"),
            ("throws", "Collection<string>"),
            ("uncertain", "Collection<mixed>"),
        ] {
            let value = analysis.assignments.iter().find(|a| a.var == name).unwrap();
            assert_eq!(
                types::describe(&types::resolve_value(&server.index, &value.ty)),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn inherited_property_types_flow_through_reads_and_callbacks() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/consumer.php");
        server.open_document(
            path.into(),
            1,
            r"<?php
namespace App;
use Lib\Users;
class User { function name(): string {} }
/** @template Element */
class Collection {
    /**
     * @template Output
     * @param callable(Element): Output $callback
     * @return Collection<Output>
     */
    function map(callable $callback) {}
}
/** @param Collection<?Users> $boxes */
function read(Users $box, Collection $boxes) {
    $direct = $box->item;
    $virtual = $box->virtualItem;
    $writeOnly = $box->writeOnly;
    $name = $box->item->name();
    $native = $box->count;
    $static = Users::$shared;
    $invalid = Users::$item;
    $staticMapped = $boxes->map(fn ($box) => Users::$shared);
    $mapped = $boxes->map(fn ($box) => $box?->item);
    $virtualMapped = $boxes->map(fn ($box) => $box?->virtualItem);
    $names = $boxes->map(fn ($box) => ($box?->item)?->name() ?? '');
}
"
            .into(),
        );
        let library = r"<?php
namespace Lib;
/**
 * @template T
 * @property-read T $virtualItem
 * @property-write T $writeOnly
 * @property string $count
 */
class Box {
    /** @var T */
    public object $item;
    /** @var T */
    public static object $shared;
    /** @var string */
    public int $count;
}
/** @extends Box<\App\User> */
class Users extends Box {}
";
        server.open_document("/library.php".into(), 1, library.into());
        let inferred = |server: &Server, name| {
            let assignment = server.analyses[path]
                .assignments
                .iter()
                .find(|assignment| assignment.var == name)
                .unwrap();
            types::describe(&types::resolve_value(&server.index, &assignment.ty))
        };
        for (name, expected) in [
            ("direct", r"App\User"),
            ("virtual", r"App\User"),
            ("writeOnly", "mixed"),
            ("name", "string"),
            ("native", "int"),
            ("static", r"App\User"),
            ("invalid", "mixed"),
            ("staticMapped", r"App\Collection<App\User>"),
            ("mapped", r"App\Collection<?App\User>"),
            ("virtualMapped", r"App\Collection<?App\User>"),
            ("names", r"App\Collection<string>"),
        ] {
            assert_eq!(inferred(&server, name), expected, "{name}");
        }
        server.open_document(
            "/library.php".into(),
            2,
            library.replace(r"\App\User", r"\DateTime"),
        );
        assert_eq!(inferred(&server, "direct"), "DateTime");
        assert_eq!(inferred(&server, "mapped"), r"App\Collection<?DateTime>");
        assert_eq!(
            inferred(&server, "virtualMapped"),
            r"App\Collection<?DateTime>"
        );
    }

    #[test]
    fn splits_top_level_arguments() {
        assert_eq!(
            arguments("<?php f($a, [$b, $c], g(1, 2), $d);"),
            ["$a", "[$b, $c]", "g(1, 2)", "$d"]
        );
    }

    #[test]
    fn marks_named_and_spread_arguments() {
        let source = "<?php f(name: $a, ...$rest);";
        let analysis = analyze(source.as_bytes(), true);
        let call = &analysis.calls[0];
        let (open, close) = matching_parens(&analysis.tokens, call.span.end as usize).unwrap();
        let arguments = split_arguments(&analysis.tokens, open, close);
        assert!(arguments[0].named);
        assert!(!arguments[0].spread);
        assert!(!arguments[1].named);
        assert!(arguments[1].spread);
    }

    #[test]
    fn trailing_comma_is_not_an_argument() {
        assert_eq!(arguments("<?php f($a,);"), ["$a"]);
        assert!(arguments("<?php f();").is_empty());
    }

    #[test]
    fn parses_rendered_builtin_signatures() {
        assert_eq!(
            detail_params("public function query(string $query, ?int $mode = null): bool"),
            [
                Parameter {
                    name: "query".to_owned(),
                    variadic: false,
                },
                Parameter {
                    name: "mode".to_owned(),
                    variadic: false,
                },
            ]
        );
        assert_eq!(
            detail_params("public function sprintf(string $format, mixed ...$values): string"),
            [
                Parameter {
                    name: "format".to_owned(),
                    variadic: false,
                },
                Parameter {
                    name: "values".to_owned(),
                    variadic: true,
                },
            ]
        );
    }

    #[test]
    fn hint_position_is_the_argument_start() {
        let source = "<?php f($a);";
        let analysis = analyze(source.as_bytes(), true);
        let call = &analysis.calls[0];
        let (open, close) = matching_parens(&analysis.tokens, call.span.end as usize).unwrap();
        let arguments = split_arguments(&analysis.tokens, open, close);
        assert_eq!(
            document_position(source, arguments[0].start),
            Position::new(0, 8)
        );
    }

    #[test]
    fn emits_parameter_hints_for_project_and_builtin_calls() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::path::PathBuf::from("t.php");
        let source = "<?php\nfunction add(int $left, int $right) { return $left; }\nadd(1, 2);\nstrlen(\"x\");\n";
        server.open_document(path.clone(), 1, source.to_owned());

        let hints = hints(
            &server,
            &path,
            Range::new(Position::new(0, 0), Position::new(5, 0)),
        );
        let labels: Vec<&str> = hints
            .iter()
            .filter_map(|hint| match &hint.label {
                InlayHintLabel::String(label) => Some(label.as_str()),
                InlayHintLabel::LabelParts(_) => None,
            })
            .collect();
        assert_eq!(labels, ["left:", "right:", "string:"]);
        assert!(
            hints
                .iter()
                .all(|hint| hint.kind == Some(InlayHintKind::PARAMETER))
        );
    }

    #[test]
    fn skips_redundant_and_named_arguments() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::path::PathBuf::from("t.php");
        let source = "<?php\nfunction f(int $value) {}\nfunction g(int $value) { f($value); f(value: 1); f(2); }\n";
        server.open_document(path.clone(), 1, source.to_owned());

        let hints = hints(
            &server,
            &path,
            Range::new(Position::new(0, 0), Position::new(5, 0)),
        );
        let labels: Vec<&str> = hints
            .iter()
            .filter_map(|hint| match &hint.label {
                InlayHintLabel::String(label) => Some(label.as_str()),
                InlayHintLabel::LabelParts(_) => None,
            })
            .collect();
        // `f($value)` and the named `f(value: 1)` are redundant; only `f(2)`.
        assert_eq!(labels, ["value:"]);
    }

    fn document_position(source: &str, offset: usize) -> Position {
        Document::new(std::path::PathBuf::from("t.php"), 1, source.to_owned()).position(offset)
    }
}
