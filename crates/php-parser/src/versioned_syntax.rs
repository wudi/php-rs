//! Release-specific syntax diagnostics for an editor's target PHP.

use php_ast::Span;
use php_lexer::{Token, TokenKind as K};

use crate::zend_y::*;
use crate::{Cst, ParseNode};

type Release = (u16, u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VersionedSyntax {
    pub span: Span,
    pub version: Release,
    pub feature: &'static str,
    pub change: SyntaxChange,
    pub replacement: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SyntaxChange {
    Requires,
    Deprecated,
    Removed,
}

pub(crate) fn check_syntax(
    source: &[u8],
    tokens: &[Token],
    tree: &Cst<'_>,
    target: Option<Release>,
) -> Vec<VersionedSyntax> {
    let mut check = Check {
        source,
        tree,
        target: target.unwrap_or((8, 5)),
        findings: Vec::new(),
    };
    for token in tokens {
        let bytes = &source[token.start..token.end];
        let (since, feature) = match token.kind {
            K::DoubleCast | K::UnsetCast | K::BoolCast | K::IntCast | K::StringCast => {
                check.cast(token, bytes);
                continue;
            }
            K::Pipe => ((8, 5), "The pipe operator"),
            K::VoidCast => ((8, 5), "The void cast"),
            K::NullsafeObjectOperator => ((8, 0), "Nullsafe access"),
            K::CoalesceEqual => ((7, 4), "Null coalescing assignment"),
            K::Coalesce => ((7, 0), "The null coalescing operator"),
            K::Spaceship => ((7, 0), "The spaceship operator"),
            K::YieldFrom => ((7, 0), "Yield delegation"),
            K::Pow | K::PowEqual => ((5, 6), "Exponentiation"),
            K::LNumber | K::DNumber if bytes.starts_with(b"0o") || bytes.starts_with(b"0O") => {
                ((8, 1), "Explicit octal literals")
            }
            K::LNumber | K::DNumber if bytes.contains(&b'_') => {
                ((7, 4), "Numeric literal separators")
            }
            K::LNumber | K::DNumber if bytes.starts_with(b"0b") || bytes.starts_with(b"0B") => {
                ((5, 4), "Binary integer literals")
            }
            _ => continue,
        };
        check.record(token.start, token.end, since, feature);
    }
    if target.is_none() {
        return check.findings;
    }
    let mut pending = vec![(tree.root(), 0, false)];
    while let Some((node, parent, constant)) = pending.pop() {
        let Node::Nonterm { ridx, .. } = node else {
            continue;
        };
        let nodes = tree.children(node);
        let rule = (*ridx).into();
        check.reduction(rule, nodes, parent, constant);
        pending.extend(nodes.iter().rev().map(|child| {
            let constant = check.target < (8, 5)
                && ((constant && rule != R_INLINE_FUNCTION)
                    || starts_constant_expression(rule, child));
            (child, rule, constant)
        }));
    }
    check.findings.sort_unstable_by_key(|finding| {
        (
            finding.span.start,
            finding.span.end,
            finding.version,
            finding.feature,
            finding.change,
        )
    });
    check.findings.dedup();
    check.findings
}

struct Check<'a> {
    source: &'a [u8],
    tree: &'a Cst<'a>,
    target: Release,
    findings: Vec<VersionedSyntax>,
}

impl Check<'_> {
    fn record(&mut self, start: usize, end: usize, since: Release, feature: &'static str) {
        if since > self.target {
            self.findings.push(VersionedSyntax {
                span: Span {
                    start: start as u32,
                    end: end as u32,
                },
                version: since,
                feature,
                change: SyntaxChange::Requires,
                replacement: None,
            });
        }
    }

    fn cast(&mut self, token: &Token, bytes: &[u8]) {
        let word = crate::cast_spelling(bytes).unwrap_or_default();
        let (deprecated, removed, feature, replacement) = match token.kind {
            K::DoubleCast if word.eq_ignore_ascii_case(b"real") => {
                ((7, 4), Some((8, 0)), "The (real) cast", Some("(float)"))
            }
            K::UnsetCast => ((7, 2), Some((8, 0)), "The (unset) cast", None),
            K::DoubleCast if word.eq_ignore_ascii_case(b"double") => {
                ((8, 5), None, "The (double) cast", Some("(float)"))
            }
            K::BoolCast if word.eq_ignore_ascii_case(b"boolean") => {
                ((8, 5), None, "The (boolean) cast", Some("(bool)"))
            }
            K::IntCast if word.eq_ignore_ascii_case(b"integer") => {
                ((8, 5), None, "The (integer) cast", Some("(int)"))
            }
            K::StringCast if word.eq_ignore_ascii_case(b"binary") => {
                ((8, 5), None, "The (binary) cast", Some("(string)"))
            }
            _ => return,
        };
        if let Some(removed) = removed.filter(|&version| self.target >= version) {
            self.cast_finding(token, removed, feature, SyntaxChange::Removed, replacement);
        } else if self.target >= deprecated {
            self.cast_finding(
                token,
                deprecated,
                feature,
                SyntaxChange::Deprecated,
                replacement,
            );
        }
    }

    fn cast_finding(
        &mut self,
        token: &Token,
        version: Release,
        feature: &'static str,
        change: SyntaxChange,
        replacement: Option<&'static str>,
    ) {
        self.findings.push(VersionedSyntax {
            span: Span {
                start: token.start as u32,
                end: token.end as u32,
            },
            version,
            feature,
            change,
            replacement,
        });
    }

    fn mark(&mut self, node: &ParseNode, since: Release, feature: &'static str) {
        if since > self.target
            && let Some(token) = self.tree.first(node)
        {
            self.record(token.start, token.end, since, feature);
        }
    }

    fn text(&self, node: &ParseNode) -> &[u8] {
        match node {
            Node::Term { token } => self.tree.token(*token).text(self.source),
            Node::Nonterm { .. } => &[],
        }
    }

    fn reduction(&mut self, rule: u32, nodes: &[ParseNode], parent: u32, constant: bool) {
        match (rule, nodes) {
            (R_MATCH, [keyword, ..]) => self.mark(keyword, (8, 0), "Match expressions"),
            (R_ENUM_DECLARATION_STATEMENT, [keyword, ..]) => {
                self.mark(keyword, (8, 1), "Enums");
            }
            (R_TRAIT_DECLARATION_STATEMENT, [keyword, ..]) => {
                self.mark(keyword, (5, 4), "Traits");
            }
            (R_FN, [keyword]) => self.mark(keyword, (7, 4), "Arrow functions"),
            (R_CLASS_MODIFIER, [modifier])
                if self.text(modifier).eq_ignore_ascii_case(b"readonly") =>
            {
                let (since, feature) = if parent == R_ANONYMOUS_CLASS_MODIFIERS {
                    ((8, 3), "Readonly anonymous classes")
                } else {
                    ((8, 2), "Readonly classes")
                };
                self.mark(modifier, since, feature);
            }
            (R_ANONYMOUS_CLASS, [_, keyword, ..]) => {
                self.mark(keyword, (7, 0), "Anonymous classes");
            }
            (R_ATTRIBUTE, [start, ..]) => self.mark(start, (8, 0), "Attributes"),
            (R_TOP_STATEMENT, [attributes, declaration])
                if grammar_rule(attributes) == R_ATTRIBUTES
                    && matches!(self.tree.children(declaration), [keyword, ..] if self.text(keyword).eq_ignore_ascii_case(b"const")) =>
            {
                self.mark(attributes, (8, 5), "Attributes on global constants");
            }
            (R_ARGUMENT_NO_EXPR, [name, _, _]) => {
                self.mark(name, (8, 0), "Named arguments");
            }
            (R_ARGUMENT_NO_EXPR, [spread, _]) => {
                self.mark(spread, (5, 6), "Argument unpacking");
            }
            (R_IS_VARIADIC, [ellipsis]) => {
                self.mark(ellipsis, (5, 6), "Variadic parameters");
            }
            (R_ARGUMENT_LIST, [_, ellipsis, _]) if self.text(ellipsis) == b"..." => {
                if constant {
                    self.mark(
                        ellipsis,
                        (8, 5),
                        "First-class callables in constant expressions",
                    );
                } else {
                    self.mark(ellipsis, (8, 1), "First-class callables");
                }
            }
            (R_INLINE_FUNCTION, [keyword, ..])
                if constant && grammar_rule(keyword) == R_FUNCTION =>
            {
                self.mark(keyword, (8, 5), "Closures in constant expressions");
            }
            (R_CLONE_ARGUMENT_LIST, [open, ..]) => {
                self.mark(open, (8, 5), "The clone function syntax");
            }
            (R_POSSIBLE_COMMA, [comma]) => match parent {
                R_ARGUMENT_LIST => self.mark(comma, (7, 3), "Trailing commas in argument lists"),
                R_PARAMETER_LIST | R_LEXICAL_VARS => {
                    self.mark(
                        comma,
                        (8, 0),
                        "Trailing commas in parameters or closure captures",
                    );
                }
                _ => {}
            },
            (R_RETURN_TYPE, [colon, _]) => self.mark(colon, (7, 0), "Return type declarations"),
            (R_TYPE_EXPR | R_TYPE_EXPR_WITHOUT_STATIC, [question, _]) => {
                self.mark(question, (7, 1), "Nullable types");
            }
            (R_TYPE, [keyword]) if self.text(keyword).eq_ignore_ascii_case(b"static") => {
                self.mark(keyword, (8, 0), "The static return type");
            }
            (R_TYPE_EXPR | R_TYPE_EXPR_WITHOUT_STATIC, [ty]) => {
                self.compound_type(ty);
            }
            (R_PARAMETER, [modifiers, ..]) => {
                if !self.tree.children(modifiers).is_empty() {
                    self.mark(modifiers, (8, 0), "Constructor property promotion");
                    self.property_modifiers(modifiers, true);
                }
            }
            (R_ATTRIBUTED_CLASS_STATEMENT, [modifiers, ty, ..])
                if grammar_rule(modifiers) == R_PROPERTY_MODIFIERS =>
            {
                if !self.tree.children(ty).is_empty() {
                    self.mark(ty, (7, 4), "Typed properties");
                }
                self.property_modifiers(modifiers, false);
            }
            (R_ATTRIBUTED_CLASS_STATEMENT, [modifiers, _, ty, ..])
                if grammar_rule(modifiers) == R_CLASS_CONST_MODIFIERS =>
            {
                if grammar_rule(ty) == R_TYPE_EXPR {
                    self.mark(ty, (8, 3), "Typed class constants");
                }
                for modifier in modifier_tokens(self.tree, modifiers) {
                    let (since, feature) = if self.text(modifier).eq_ignore_ascii_case(b"final") {
                        ((8, 1), "Final class constants")
                    } else {
                        ((7, 1), "Visibility on class constants")
                    };
                    self.mark(modifier, since, feature);
                }
            }
            (R_HOOKED_PROPERTY | R_OPTIONAL_PROPERTY_HOOK_LIST, _) => {
                if let Some(brace) = nodes.iter().find(|child| self.text(child) == b"{") {
                    self.mark(brace, (8, 4), "Property hooks");
                }
            }
            (R_TRAIT_ALIAS, [_, _, modifier, ..])
                if grammar_rule(modifier) == R_MEMBER_MODIFIER
                    && modifier_tokens(self.tree, modifier)
                        .any(|token| self.text(token).eq_ignore_ascii_case(b"final")) =>
            {
                self.mark(modifier, (8, 3), "Final trait method adaptations");
            }
            (R_CATCH_LIST, [_, keyword, _, _, variable, ..])
                if self.tree.children(variable).is_empty() =>
            {
                self.mark(keyword, (8, 0), "Catch clauses without a variable");
            }
            (R_CATCH_NAME_LIST, [left, pipe, _]) if self.tree.children(left).len() == 1 => {
                self.mark(pipe, (7, 1), "Multi-catch clauses");
            }
            (R_FINALLY_STATEMENT, [keyword, ..]) => self.mark(keyword, (5, 5), "Finally clauses"),
            (R_GROUP_USE_DECLARATION | R_MIXED_GROUP_USE_DECLARATION, [_, _, brace, ..]) => {
                self.mark(brace, (7, 0), "Group imports");
            }
            (R_USE_TYPE, [keyword]) => self.mark(keyword, (5, 6), "Function and constant imports"),
            (R_ARRAY_PAIR, [spread, _]) if self.text(spread) == b"..." => {
                self.mark(spread, (7, 4), "Array unpacking");
            }
            (R_DEREFERENCEABLE_SCALAR, [open, _, _]) if self.text(open) == b"[" => {
                self.mark(open, (5, 4), "Short array literals");
            }
            (R_EXPR, [open, _, _, _, _]) if self.text(open) == b"[" => {
                self.mark(open, (7, 1), "Short array destructuring");
            }
            (R_FOREACH_VARIABLE, [open, _, _]) if self.text(open) == b"[" => {
                self.mark(open, (7, 1), "Short array destructuring");
            }
            (R_EXPR, [keyword, _])
                if parent != R_STATEMENT && self.text(keyword).eq_ignore_ascii_case(b"throw") =>
            {
                self.mark(keyword, (8, 0), "Throw expressions");
            }
            (R_EXPR, [keyword, ..]) if self.text(keyword).eq_ignore_ascii_case(b"yield") => {
                self.mark(keyword, (5, 5), "Yield expressions");
            }
            (R_CLASS_CONSTANT, [_, _, brace, _, _]) => {
                self.mark(brace, (8, 3), "Dynamic class constant access");
            }
            (R_CLASS_CONSTANT, [receiver, _, name])
                if grammar_rule(name) == R_IDENTIFIER
                    && self.tree.first(name).is_some_and(|token| {
                        token.text(self.source).eq_ignore_ascii_case(b"class")
                    }) =>
            {
                let since = if grammar_rule(receiver) == R_VARIABLE_CLASS_NAME {
                    (8, 0)
                } else {
                    (5, 5)
                };
                self.mark(name, since, "The ::class name expression");
            }
            (
                R_VARIABLE | R_CALLABLE_VARIABLE | R_STATIC_MEMBER | R_CLASS_CONSTANT
                | R_FUNCTION_CALL,
                [receiver, op, ..],
            ) if is_direct_new(self.tree, receiver) && self.is_dereference(op) => {
                self.mark(op, (8, 4), "Dereferencing new without parentheses");
            }
            _ => {}
        }
    }

    fn compound_type(&mut self, ty: &ParseNode) {
        let mut ty = ty;
        let rule = grammar_rule(ty);
        let (since, name) = match rule {
            R_UNION_TYPE | R_UNION_TYPE_WITHOUT_STATIC => ((8, 0), "Union types"),
            R_INTERSECTION_TYPE | R_INTERSECTION_TYPE_WITHOUT_STATIC => {
                ((8, 1), "Intersection types")
            }
            _ => return,
        };
        if self.target >= (8, 2) {
            return;
        }
        while let [left, operator, right] = self.tree.children(ty) {
            let open = [left, right].into_iter().find_map(|element| {
                if matches!(
                    grammar_rule(element),
                    R_UNION_TYPE_ELEMENT | R_UNION_TYPE_WITHOUT_STATIC_ELEMENT
                ) && let [open, _, _] = self.tree.children(element)
                {
                    return Some(open);
                }
                None
            });
            if let Some(open) = open {
                self.mark(open, (8, 2), "Disjunctive normal form types");
                return;
            }
            if grammar_rule(left) != rule {
                self.mark(operator, since, name);
                return;
            }
            ty = left;
        }
    }

    fn is_dereference(&self, node: &ParseNode) -> bool {
        matches!(self.text(node), b"->" | b"?->" | b"::" | b"[" | b"(")
            || grammar_rule(node) == R_ARGUMENT_LIST
    }

    fn property_modifiers(&mut self, group: &ParseNode, promoted: bool) {
        let is_static = modifier_tokens(self.tree, group)
            .any(|node| self.text(node).eq_ignore_ascii_case(b"static"));
        for modifier in modifier_tokens(self.tree, group) {
            let spelling = self.text(modifier);
            let (since, feature) = if spelling.eq_ignore_ascii_case(b"readonly") {
                ((8, 1), "Readonly properties")
            } else if spelling.ends_with(b")") {
                if is_static {
                    ((8, 5), "Asymmetric visibility on static properties")
                } else {
                    ((8, 4), "Asymmetric property visibility")
                }
            } else if spelling.eq_ignore_ascii_case(b"final") && promoted {
                ((8, 5), "Final promoted properties")
            } else if spelling.eq_ignore_ascii_case(b"final")
                || spelling.eq_ignore_ascii_case(b"abstract")
            {
                ((8, 4), "Final or abstract properties")
            } else {
                continue;
            };
            self.mark(modifier, since, feature);
        }
    }
}

fn grammar_rule(node: &ParseNode) -> u32 {
    match node {
        Node::Nonterm { ridx, .. } => (*ridx).into(),
        Node::Term { .. } => 0,
    }
}

fn starts_constant_expression(parent: u32, child: &ParseNode) -> bool {
    match parent {
        R_CONST_DECL | R_CLASS_CONST_DECL | R_PARAMETER | R_PROPERTY | R_HOOKED_PROPERTY => {
            grammar_rule(child) == R_EXPR
        }
        R_ATTRIBUTE_DECL => grammar_rule(child) == R_ARGUMENT_LIST,
        _ => false,
    }
}

fn modifier_tokens<'a>(
    tree: &'a Cst<'a>,
    group: &'a ParseNode,
) -> impl Iterator<Item = &'a ParseNode> {
    let mut pending = vec![group];
    std::iter::from_fn(move || {
        while let Some(node) = pending.pop() {
            if grammar_rule(node) == R_MEMBER_MODIFIER {
                return tree.children(node).first();
            }
            pending.extend(tree.children(node).iter().rev());
        }
        None
    })
}

fn is_direct_new(tree: &Cst<'_>, receiver: &ParseNode) -> bool {
    let mut receiver = receiver;
    while matches!(
        grammar_rule(receiver),
        R_ARRAY_OBJECT_DEREFERENCEABLE
            | R_FULLY_DEREFERENCEABLE
            | R_VARIABLE_CLASS_NAME
            | R_CALLABLE_EXPR
    ) {
        let [child] = tree.children(receiver) else {
            return false;
        };
        receiver = child;
    }
    matches!(grammar_rule(receiver), R_NEW_DEREFERENCEABLE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn features(source: &str, target: Release) -> Vec<(&str, Release)> {
        let (tokens, errors) = crate::tokenize_for_editor(source.as_bytes(), true, Some(target));
        crate::parse_tokens_for_editor(source.as_bytes(), &tokens, errors, false, Some(target))
            .unwrap_or_else(|error| panic!("{source}: {error:?}"))
            .versioned_syntax
            .into_iter()
            .map(|syntax| {
                let Span { start, end } = syntax.span;
                (&source[start as usize..end as usize], syntax.version)
            })
            .collect()
    }

    #[test]
    fn language_features_report_their_original_tokens_until_the_introduction_release() {
        for (before, since, code, token) in [
            ((5, 3), (5, 4), "trait Shared {}", "trait"),
            ((5, 3), (5, 4), "$arr = [0];", "["),
            ((5, 4), (5, 5), "echo Entry::class;", "class"),
            ((5, 4), (5, 5), "function stream() { yield 1; }", "yield"),
            ((5, 5), (5, 6), "echo 2 ** 3;", "**"),
            ((5, 5), (5, 6), "consume(...$arr);", "..."),
            ((5, 5), (5, 6), "function consume(...$arr) {}", "..."),
            ((5, 6), (7, 0), "function value(): int { return 1; }", ":"),
            ((5, 6), (7, 0), "$out = new class {};", "class"),
            ((7, 0), (7, 1), "function nullable(?Entry $value) {}", "?"),
            ((7, 0), (7, 1), "[$first] = $array;", "["),
            ((7, 0), (7, 1), "foreach ($array as [$first]) {}", "["),
            ((7, 0), (7, 1), "try {} catch (A|B|C $exception) {}", "|"),
            ((7, 2), (7, 3), "consume(1,);", ","),
            ((7, 3), (7, 4), "$arrow = static fn($x) => $x;", "fn"),
            ((7, 3), (7, 4), "$arr = [...$base];", "..."),
            ((7, 3), (7, 4), "class Entry { public int $value; }", "int"),
            ((7, 3), (7, 4), "$integer = 10_000;", "10_000"),
            (
                (7, 4),
                (8, 0),
                "function f() { return match (1) { 1 => 2 }; }",
                "match",
            ),
            ((7, 4), (8, 0), "consume(value: $value);", "value"),
            ((7, 4), (8, 0), "#[Example]\nclass Entry {}", "#["),
            ((7, 4), (8, 0), "$value = $model?->current();", "?->"),
            ((7, 4), (8, 0), "try {} catch (Exception) {}", "catch"),
            (
                (7, 4),
                (8, 0),
                "$value = $other ?? throw new Exception();",
                "throw",
            ),
            (
                (7, 4),
                (8, 0),
                "class Entry { function __construct(private $value) {} }",
                "private",
            ),
            ((7, 4), (8, 0), "function f(A|B|C $value) {}", "|"),
            ((7, 4), (8, 0), "echo $value::class;", "class"),
            ((8, 0), (8, 1), "enum CaseName { case First; }", "enum"),
            ((8, 0), (8, 1), "$callable = strlen(...);", "..."),
            (
                (8, 0),
                (8, 1),
                "class Entry { public readonly int $value; }",
                "readonly",
            ),
            ((8, 0), (8, 1), "function f(A&B $value) {}", "&"),
            ((8, 0), (8, 1), "echo 0o17;", "0o17"),
            ((8, 1), (8, 2), "readonly class Entry {}", "readonly"),
            ((8, 1), (8, 2), "function f((A&B)|C $value) {}", "("),
            (
                (8, 2),
                (8, 3),
                "class Entry { const int CAPACITY = 1; }",
                "int",
            ),
            ((8, 2), (8, 3), "echo Entry::{CAPACITY};", "{"),
            (
                (8, 2),
                (8, 3),
                "$value = new readonly class {};",
                "readonly",
            ),
            (
                (8, 3),
                (8, 4),
                "class Entry { public int $value { get => 1; } }",
                "{",
            ),
            (
                (8, 3),
                (8, 4),
                "class Entry { public private(set) int $value; }",
                "private(set)",
            ),
            ((8, 3), (8, 4), "$value = new Entry()->value();", "->"),
            ((8, 4), (8, 5), "$result = 'value' |> strlen(...);", "|>"),
            ((8, 4), (8, 5), "(void) consume(1);", "(void)"),
            (
                (8, 4),
                (8, 5),
                "$copy = clone($value, ['name' => 'next']);",
                "(",
            ),
            ((8, 4), (8, 5), "#[Example]\nconst LIMIT = 1;", "#["),
            ((8, 4), (8, 5), "const HANDLER = [strlen(...)];", "..."),
            (
                (8, 4),
                (8, 5),
                "class Entry { const HANDLER = static function () { return strlen(...); }; }",
                "function",
            ),
            (
                (8, 4),
                (8, 5),
                "function f(Closure $handler = strlen(...)) {}",
                "...",
            ),
            (
                (8, 4),
                (8, 5),
                "class Entry { public Closure $handler = strlen(...); }",
                "...",
            ),
            (
                (8, 4),
                (8, 5),
                "#[Example(strlen(...))] class Entry {}",
                "...",
            ),
            (
                (8, 4),
                (8, 5),
                "class Entry { public private(set) static int $value; }",
                "private(set)",
            ),
        ] {
            let source = format!("<?php {code}");
            assert_eq!(features(&source, before), vec![(token, since)], "{source}");
            assert!(features(&source, since).is_empty(), "{source}");
        }
    }

    #[test]
    fn compatible_syntax_can_reuse_the_same_spellings() {
        let source = r#"<?php
// match enum readonly fn (...), ?->, |> and #[Example] are just words here.
class Entry { public function match() {} public function enum() {} }
function demo($value, $first, $second) {
    $string = 'match (1) { 1 => 2 } |> strlen(...)';
    $ordinary_clone = clone($value);
    (new Entry())->match();
    consume(...$first);
    $result = $first | $second & $first;
    throw new Exception();
}
"#;
        assert!(features(source, (7, 4)).is_empty());
    }
}
