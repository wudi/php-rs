//! Older token spellings that are valid at an editor's target PHP release.

use php_lexer::{Token, TokenKind as K};

pub(crate) fn adapt(src: &[u8], tokens: Vec<Token>, target: (u16, u16)) -> Vec<Token> {
    if target >= (8, 5) || !tokens.iter().any(|token| token.kind == K::VoidCast) {
        return adapt_names(tokens, target);
    }

    // Before 8.5 the spelling can be a grouped expression or the entire
    // argument or condition list. Keep that interpretation whenever it parses.
    let project = |casts: &[usize]| {
        let mut expanded = Vec::with_capacity(tokens.len());
        for token in &tokens {
            if token.kind == K::VoidCast && casts.binary_search(&token.start).is_err() {
                split_void(src, *token, &mut expanded);
            } else {
                expanded.push(*token);
            }
        }
        adapt_names(expanded, target)
    };
    let mut casts = Vec::new();
    let mut preferred = project(&casts);
    let parse_error = |tokens: &[Token]| {
        crate::parse_tree_with_offsets(src, tokens, Vec::new(), target < (8, 0)).err()
    };
    let mut attempt = parse_error(&preferred);
    // Try a PHP 8.5 cast when the legacy interpretation fails immediately
    // after the parentheses and the cast lets the parser advance. Bound the
    // retries for incomplete buffers with many incompatible statements.
    for _ in 0..8 {
        let Some(error) = attempt else {
            break;
        };
        let end = tokens.partition_point(|token| token.start < error.offset);
        let Some(cast) = tokens[..end].iter().rev().find(|token| !token.is_trivia()) else {
            break;
        };
        if cast.kind != K::VoidCast || casts.last().is_some_and(|&at| cast.start <= at) {
            break;
        }
        casts.push(cast.start);
        let candidate = project(&casts);
        attempt = parse_error(&candidate);
        if attempt
            .as_ref()
            .is_some_and(|later| later.offset <= error.offset)
        {
            break;
        }
        preferred = candidate;
    }
    preferred
}

fn adapt_names(mut tokens: Vec<Token>, target: (u16, u16)) -> Vec<Token> {
    if target < (8, 1) {
        adapt_keywords(&mut tokens, target);
    }
    if target < (8, 0) {
        return join_qualified_names(tokens);
    }
    tokens
}

fn split_void(src: &[u8], token: Token, tokens: &mut Vec<Token>) {
    let inner = &src[token.start + 1..token.end - 1];
    let start = token.start + 1 + inner.len() - inner.trim_ascii_start().len();
    let end = start + b"void".len();
    for (kind, start, end) in [
        (K::Char(b'('), token.start, token.start + 1),
        (K::Whitespace, token.start + 1, start),
        (K::String, start, end),
        (K::Whitespace, end, token.end - 1),
        (K::Char(b')'), token.end - 1, token.end),
    ] {
        if start < end {
            tokens.push(Token {
                kind,
                start,
                end,
                line: token.line,
            });
        }
    }
}

/// Join the PHP 7 name productions into the terminals of the editor grammar.
/// The composite token spans the exact written form, including internal trivia.
pub(crate) fn join_qualified_names(tokens: Vec<Token>) -> Vec<Token> {
    if !tokens.iter().any(|token| token.kind == K::NsSeparator) {
        return tokens;
    }
    let significant: Vec<_> = tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| !token.is_trivia())
        .map(|(index, token)| (index, token.kind))
        .collect();
    let mut joined = Vec::with_capacity(tokens.len());
    let mut next = 0;
    let mut cursor = 0;
    while let Some(&(start, first)) = significant.get(cursor) {
        let (kind, mut last) = match &significant[cursor..] {
            [(_, K::Namespace), (_, K::NsSeparator), (_, K::String), ..] => {
                (K::NameRelative, cursor + 2)
            }
            [(_, K::NsSeparator), (_, K::String), ..] => (K::NameFullyQualified, cursor + 1),
            [(_, K::String), (_, K::NsSeparator), (_, K::String), ..] => {
                (K::NameQualified, cursor + 2)
            }
            _ => (first, cursor),
        };
        if last > cursor {
            while matches!(
                significant.get(last + 1..),
                Some([(_, K::NsSeparator), (_, K::String), ..])
            ) {
                last += 2;
            }
        }
        joined.extend_from_slice(&tokens[next..start]);
        let end = significant[last].0;
        joined.push(Token {
            kind,
            end: tokens[end].end,
            ..tokens[start]
        });
        cursor = last + 1;
        next = end + 1;
    }
    joined.extend_from_slice(&tokens[next..]);
    joined
}

pub(crate) fn adapt_keywords(tokens: &mut [Token], target: (u16, u16)) {
    let legacy_keyword = |kind| match kind {
        K::Fn => target < (7, 4),
        K::Match => target < (8, 0),
        K::Readonly => target < (8, 1),
        _ => false,
    };
    if !tokens.iter().any(|token| legacy_keyword(token.kind)) {
        return;
    }
    let significant: Vec<_> = tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| !token.is_trivia())
        .map(|(index, token)| (index, token.kind))
        .collect();
    let context = Context::new(&significant);
    for (index, &(raw, kind)) in significant.iter().enumerate() {
        if legacy_keyword(kind) && !context.modern_keyword(index, kind) {
            tokens[raw].kind = K::String;
        }
    }
}

struct Context<'a> {
    tokens: &'a [(usize, K)],
    closing: Vec<Option<usize>>,
    enclosing: Vec<Option<usize>>,
}

impl<'a> Context<'a> {
    fn new(tokens: &'a [(usize, K)]) -> Self {
        let mut closing = vec![None; tokens.len()];
        let mut enclosing = Vec::with_capacity(tokens.len());
        let mut open = Vec::<(usize, K)>::new();
        for (index, &(_, kind)) in tokens.iter().enumerate() {
            enclosing.push(open.last().map(|&(at, _)| at));
            let close = match kind {
                K::Char(b'(') => K::Char(b')'),
                K::Char(b'[') | K::Attribute => K::Char(b']'),
                K::Char(b'{') | K::CurlyOpen | K::DollarOpenCurlyBraces => K::Char(b'}'),
                K::Char(b')' | b']' | b'}') => {
                    if let Some((at, expected)) = open.last().copied()
                        && expected == kind
                    {
                        open.pop();
                        closing[at] = Some(index);
                    }
                    continue;
                }
                _ => continue,
            };
            open.push((index, close));
        }
        Self {
            tokens,
            closing,
            enclosing,
        }
    }

    fn at(&self, index: usize) -> Option<K> {
        self.tokens.get(index).map(|&(_, kind)| kind)
    }

    fn before(&self, index: usize) -> Option<K> {
        self.at(index.checked_sub(1)?)
    }

    fn modern_keyword(&self, index: usize, keyword: K) -> bool {
        // Keep keywords in actual modern constructs so they still receive a
        // version diagnostic, including in a file that uses the old name.
        if self.identifier_position(index) {
            return false;
        }
        match keyword {
            K::Match => self.match_expression(index + 1),
            K::Fn => self.arrow_function(index),
            K::Readonly => matches!(
                self.at(index + 1),
                Some(
                    K::Class
                        | K::Abstract
                        | K::Final
                        | K::Readonly
                        | K::Public
                        | K::Protected
                        | K::Private
                        | K::PublicSet
                        | K::ProtectedSet
                        | K::PrivateSet
                        | K::Static
                        | K::Array
                        | K::Callable
                        | K::String
                        | K::NameQualified
                        | K::NameFullyQualified
                        | K::NameRelative
                        | K::Char(b'?')
                )
            ),
            _ => unreachable!(),
        }
    }

    fn identifier_position(&self, index: usize) -> bool {
        let previous = self.before(index);
        let previous = match previous {
            Some(K::AmpersandFollowedByVarOrVararg | K::AmpersandNotFollowedByVarOrVararg)
                if index > 1 && self.before(index - 1) == Some(K::Function) =>
            {
                Some(K::Function)
            }
            _ => previous,
        };
        matches!(
            previous,
            Some(
                K::Function
                    | K::Class
                    | K::Interface
                    | K::Trait
                    | K::Enum
                    | K::Extends
                    | K::Implements
                    | K::ObjectOperator
                    | K::NullsafeObjectOperator
                    | K::PaamayimNekudotayim
                    | K::NsSeparator
            )
        )
    }

    fn match_expression(&self, open: usize) -> bool {
        if self.at(open) != Some(K::Char(b'(')) {
            return false;
        }
        let Some(close) = self.closing[open] else {
            // A call to the old function can still be completed as it is typed.
            return false;
        };
        let body = close + 1;
        if self.at(body) != Some(K::Char(b'{')) {
            return false;
        }
        let Some(end) = self.closing[body] else {
            return true;
        };
        // PHP 7 can dereference the result of match(...) with curly braces.
        // Empty braces or a top-level arm arrow identify a match expression.
        end == body + 1
            || self
                .top_level(body, end)
                .any(|index| self.at(index) == Some(K::DoubleArrow))
    }

    fn top_level(&self, open: usize, close: usize) -> impl Iterator<Item = usize> + '_ {
        let mut next = open + 1;
        std::iter::from_fn(move || {
            if next >= close {
                return None;
            }
            let index = next;
            next = self.closing[index].unwrap_or(index) + 1;
            Some(index)
        })
    }

    fn arrow_function(&self, index: usize) -> bool {
        let mut open = index + 1;
        let by_ref = matches!(
            self.at(open),
            Some(K::AmpersandFollowedByVarOrVararg | K::AmpersandNotFollowedByVarOrVararg)
        );
        if by_ref {
            open += 1;
        }
        if self.at(open) != Some(K::Char(b'(')) {
            return false;
        }
        let Some(close) = self.closing[open] else {
            return by_ref || self.before(index) == Some(K::Static);
        };
        match self.at(close + 1) {
            Some(K::DoubleArrow) => {
                by_ref
                    || self.before(index) == Some(K::Static)
                    || !self.may_be_key(index, open, close)
            }
            Some(K::Char(b':')) => {
                self.tokens[close + 2..]
                    .iter()
                    .map(|&(_, kind)| kind)
                    .find(|kind| !type_token(*kind))
                    == Some(K::DoubleArrow)
            }
            _ => false,
        }
    }

    fn may_be_key(&self, index: usize, open: usize, close: usize) -> bool {
        let array_or_yield = self.before(index) == Some(K::Yield)
            || self.enclosing[index].is_some_and(|outer| match self.at(outer) {
                Some(K::Char(b'(')) => self.before(outer) == Some(K::Array),
                Some(K::Char(b'[')) => !matches!(
                    self.before(outer),
                    Some(
                        K::String
                            | K::Variable
                            | K::Char(b')' | b']' | b'}')
                            | K::ConstantEncapsedString
                            | K::NameQualified
                            | K::NameFullyQualified
                            | K::NameRelative
                    )
                ),
                _ => false,
            }) && matches!(self.before(index), Some(K::Char(b'[' | b'(' | b',')));
        if !array_or_yield {
            return false;
        }
        // A call used as a key and an untyped arrow can have the same tokens.
        // Let the old target read it as a key unless the parameters show a
        // construct that could not be used as a call argument.
        let mut start = open + 1;
        self.top_level(open, close)
            .filter(|&index| self.at(index) == Some(K::Char(b',')))
            .chain(std::iter::once(close))
            .all(|end| {
                let eligible = self.could_be_call_argument(start, end);
                start = end + 1;
                eligible
            })
    }

    fn could_be_call_argument(&self, start: usize, end: usize) -> bool {
        if matches!(
            self.at(start),
            Some(
                K::Attribute
                    | K::Public
                    | K::Protected
                    | K::Private
                    | K::PublicSet
                    | K::ProtectedSet
                    | K::PrivateSet
                    | K::AmpersandFollowedByVarOrVararg
            )
        ) {
            return false;
        }
        let mut prefix = None;
        for &(_, kind) in &self.tokens[start..end] {
            match kind {
                K::Variable
                    if prefix.is_some_and(|last| {
                        type_name(last) || matches!(last, K::Char(b')') | K::Ellipsis)
                    }) =>
                {
                    return false;
                }
                K::Ellipsis if prefix.is_some_and(type_name) => prefix = Some(kind),
                _ if type_token(kind) => prefix = Some(kind),
                _ => break,
            }
        }
        true
    }
}

fn type_name(kind: K) -> bool {
    matches!(
        kind,
        K::String
            | K::NameQualified
            | K::NameRelative
            | K::NameFullyQualified
            | K::Static
            | K::Array
            | K::Callable
            | K::Match
            | K::Fn
            | K::Readonly
    )
}

fn type_token(kind: K) -> bool {
    type_name(kind)
        || matches!(
            kind,
            K::AmpersandFollowedByVarOrVararg
                | K::AmpersandNotFollowedByVarOrVararg
                | K::Char(b'?' | b'|' | b'(' | b')')
        )
}

#[cfg(test)]
mod tests {
    use php_ast::{ExprKind, StmtKind};

    fn parse(source: &str, target: (u16, u16)) -> crate::EditorParse {
        let (tokens, errors) = crate::tokenize_for_editor(source.as_bytes(), true, Some(target));
        crate::parse_tokens_for_editor(source.as_bytes(), &tokens, errors, true, Some(target))
            .unwrap_or_else(|error| panic!("{source}: {error:?}"))
    }

    #[test]
    fn parenthesized_void_prefers_the_old_grammar_without_hiding_new_casts() {
        let source = concat!(
            "<?php const void = 'consume'; ",
            "if(void) consume(void); (void)(42); ",
            "$value = (void)[0]; ",
            "(void) consume(42); ",
            "for ($i = 0; $i < 1; (void) consume($i), $i++) {} ",
            "(void) ++$i;",
        );
        for target in [(7, 4), (8, 4)] {
            let parsed = parse(source, target);
            let offsets: Vec<_> = parsed
                .versioned_syntax
                .iter()
                .map(|syntax| syntax.span.start as usize)
                .collect();
            assert_eq!(
                offsets,
                ["(void) consume(42)", "(void) consume($i)", "(void) ++$i"]
                    .map(|marker| source.find(marker).unwrap())
            );
            assert!(matches!(&parsed.program[2].kind,
                StmtKind::Expr(expression) if matches!(expression.kind, ExprKind::Call(..))));
            assert!(matches!(&parsed.program[4].kind,
                StmtKind::Expr(expression) if matches!(expression.kind, ExprKind::VoidCast(_))));
        }
        let source = "<?php (void)(42);";
        let parsed = parse(source, (8, 5));
        assert!(matches!(&parsed.program[0].kind,
            StmtKind::Expr(expression) if matches!(expression.kind, ExprKind::VoidCast(_))));
    }

    #[test]
    fn php7_qualified_names_keep_source_spans_and_canonical_names() {
        use php_ast::NameKind;

        let source = r#"<?php
namespace Library /* declaration */ \ Model {
    class Product {}
    function example() { return new NameSpace /* relative */ \ Product; }
}
namespace Caller {
    use \ Library /* package */ \
        Model \ { Product as P, function helpers /* item */ \ log as logger };
    $product = new \ Library \ Model /* name */ \ Product;
}
"#;
        let parsed = parse(source, (7, 4));
        let [(local, expected, kind), (absolute, abs_expected, abs_kind)] = [
            (
                "NameSpace /* relative */ \\ Product",
                "Product",
                NameKind::Relative,
            ),
            (
                "\\ Library \\ Model /* name */ \\ Product",
                "Library\\Model\\Product",
                NameKind::FullyQualified,
            ),
        ];
        let StmtKind::Namespace {
            name: Some(namespace),
            body: Some(body),
        } = &parsed.program[0].kind
        else {
            panic!("expected a namespace")
        };
        assert_eq!(namespace.text, b"Library\\Model");
        assert_eq!(
            &source[namespace.span.start as usize..namespace.span.end as usize],
            "Library /* declaration */ \\ Model"
        );
        let StmtKind::Function(function) = &body[1].kind else {
            panic!("expected a function")
        };
        let StmtKind::Return(Some(returned)) = &function.body[0].kind else {
            panic!("expected a return")
        };

        let StmtKind::Namespace {
            body: Some(body), ..
        } = &parsed.program[1].kind
        else {
            panic!("expected a namespace")
        };
        let StmtKind::Use(imports) = &body[0].kind else {
            panic!("expected a group import")
        };
        assert_eq!(imports[0].name.text, b"Library\\Model\\Product");
        assert_eq!(imports[0].alias.as_deref(), Some(b"P".as_slice()));
        assert_eq!(imports[1].name.text, b"Library\\Model\\helpers\\log");
        assert_eq!(
            &source[imports[1].name_span.start as usize..imports[1].name_span.end as usize],
            "helpers /* item */ \\ log"
        );
        let StmtKind::Expr(expression) = &body[1].kind else {
            panic!("expected an assignment")
        };
        let ExprKind::Assign(_, assigned) = &expression.kind else {
            panic!("expected an assignment")
        };

        for (expression, text, expected, kind) in [
            (returned, local, expected, kind),
            (assigned.as_ref(), absolute, abs_expected, abs_kind),
        ] {
            let ExprKind::New(class, _) = &expression.kind else {
                panic!("expected new")
            };
            let ExprKind::Name(name) = &class.kind else {
                panic!("expected a name")
            };
            assert_eq!(name.text, expected.as_bytes());
            assert_eq!(name.kind, kind);
            assert_eq!(
                &source[name.span.start as usize..name.span.end as usize],
                text
            );
        }
        assert!(parsed.versioned_syntax.is_empty());
        assert!(crate::parse(source.as_bytes()).is_err());
    }

    #[test]
    fn php7_scans_reserved_words_before_namespace_separators() {
        let source = r"<?php new\Product();";
        let parsed = parse(source, (7, 4));
        assert!(matches!(&parsed.program[0].kind, StmtKind::Expr(expression)
            if matches!(&expression.kind, ExprKind::New(class, _)
                if matches!(&class.kind, ExprKind::Name(name)
                    if name.text == b"Product" && name.kind == php_ast::NameKind::FullyQualified))));
        assert!(
            matches!(&crate::parse(source.as_bytes()).unwrap()[0].kind, StmtKind::Expr(expression)
            if matches!(&expression.kind, ExprKind::Call(_, _)))
        );

        for source in [r"<?php new Vendor\echo();", r"<?php use namespace \ Name;"] {
            let (tokens, errors) =
                crate::tokenize_for_editor(source.as_bytes(), true, Some((7, 4)));
            assert!(
                crate::parse_tokens_for_editor(
                    source.as_bytes(),
                    &tokens,
                    errors,
                    false,
                    Some((7, 4))
                )
                .is_err()
            );
        }
    }

    #[test]
    fn legacy_names_and_offsets_coexist_with_match_expressions() {
        let source = r#"<?php
class Match {}
function &match(Match $argument) { return $argument; }
function copy(match $value): MATCH { return $value; }
function build() { return new Match(); }
$first = match($value){[1 => 0][1]};
$second = ($value){0}{1};
$third = match($value) { 'x' => 4, default => 0 };
$fourth = 'abcd'{0};
$object = new $names{0}();
class Hooked { public string $value { get => 'hello'; } }
if ($value) { echo $value{0}; }
"#;
        let parsed = parse(source, (7, 4));
        let required: Vec<_> = parsed
            .versioned_syntax
            .iter()
            .map(|syntax| syntax.feature)
            .collect();
        assert_eq!(required, ["Match expressions", "Property hooks"]);
        let StmtKind::Expr(first) = &parsed.program[4].kind else {
            panic!("{:?}", parsed.program[4]);
        };
        let ExprKind::Assign(_, first) = &first.kind else {
            panic!("{first:?}");
        };
        let ExprKind::Dim(base, Some(_)) = &first.kind else {
            panic!("{first:?}");
        };
        assert!(matches!(base.kind, ExprKind::Call(_, _)));
        assert!(crate::parse(source.as_bytes()).is_err());
    }

    #[test]
    fn fn_can_be_an_old_name_or_an_array_key_call() {
        let source = r#"<?php
function fn($value) { return $value; }
class Fn {}
function passthrough(fn $value): fn { return $value; }
$ordinary = Fn($key);
$map = [fn($key) => $value];
$long = array(1, Fn($key) => $value);
$arrow = fn($x) => $x;
$typed = [fn(int $x): int => $x];
$nested = foo(fn($x) => $x);
$expression_key = [fn(4 + 2) => 'numeric key'];
$typed_parameter = [fn(int $x) => $x];
"#;
        let parsed = parse(source, (7, 3));
        assert_eq!(
            parsed.versioned_syntax.len(),
            4,
            "{:?}",
            parsed.versioned_syntax
        );
        assert!(
            parsed
                .versioned_syntax
                .iter()
                .all(|syntax| syntax.feature == "Arrow functions")
        );
        let StmtKind::Expr(map) = &parsed.program[4].kind else {
            panic!("{:?}", parsed.program[4]);
        };
        let ExprKind::Assign(_, map) = &map.kind else {
            panic!("{map:?}");
        };
        let ExprKind::Array(_, items) = &map.kind else {
            panic!("{map:?}");
        };
        let key = items[0].as_ref().unwrap().key.as_ref().unwrap();
        assert!(matches!(key.kind, ExprKind::Call(_, _)));
    }

    #[test]
    fn readonly_name_and_modifier_are_distinguished() {
        let parsed = parse(
            "<?php class readonly {} class Entry { public readonly $name; public readonly int $size; }
             function readonly(readonly $value): readonly { return $value; }
             $copy = new readonly();
             readonly class Updated {}
             $anonymous = new readonly class {};",
            (8, 0),
        );
        let required: Vec<_> = parsed
            .versioned_syntax
            .iter()
            .map(|syntax| syntax.feature)
            .collect();
        assert_eq!(
            required,
            [
                "Readonly properties",
                "Readonly classes",
                "Readonly anonymous classes"
            ]
        );
    }

    #[test]
    fn newer_targets_keep_rejecting_the_retired_spelling_and_offsets() {
        for (threshold, source) in [
            ((7, 4), "<?php function fn() {}"),
            ((8, 0), "<?php function match() {}"),
            ((8, 0), "<?php echo $value{0};"),
            ((8, 1), "<?php class readonly {}"),
        ] {
            let (tokens, errors) =
                crate::tokenize_for_editor(source.as_bytes(), true, Some(threshold));
            assert!(
                crate::parse_tokens_for_editor(
                    source.as_bytes(),
                    &tokens,
                    errors,
                    false,
                    Some(threshold)
                )
                .is_err()
            );
            assert!(crate::parse(source.as_bytes()).is_err());
        }
        for source in [
            "<?php echo $value{};",
            "<?php const ARR = [1]; echo ARR{0};",
        ] {
            let (tokens, errors) =
                crate::tokenize_for_editor(source.as_bytes(), true, Some((7, 4)));
            assert!(
                crate::parse_tokens_for_editor(
                    source.as_bytes(),
                    &tokens,
                    errors,
                    false,
                    Some((7, 4))
                )
                .is_err()
            );
        }
    }
}
