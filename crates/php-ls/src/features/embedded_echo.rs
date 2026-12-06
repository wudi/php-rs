//! Evaluate the small set of PHP short echoes with statically known output.

use std::{borrow::Cow, ops};

use php_ast::{BinOp, Expr, ExprKind, StmtKind, UnaryOp};
use php_lexer::{Token, TokenKind as K};

pub(super) fn echo_close(tokens: &[Token], after_open: usize, end: usize) -> Option<usize> {
    tokens[after_open..]
        .iter()
        .take_while(|token| token.end <= end)
        .position(|token| token.kind == K::CloseTag)
        .map(|offset| after_open + offset)
}

pub(super) enum ProjectedEcho<'a> {
    Static(Cow<'a, str>),
    Json,
}

pub(super) fn projected_echo<'a>(
    source: &'a str,
    tag: ops::Range<usize>,
    tokens: &[Token],
    is_json: impl FnOnce(&Expr) -> bool,
) -> Option<ProjectedEcho<'a>> {
    if let Some(text) = literal_echo(source, tokens) {
        return Some(ProjectedEcho::Static(Cow::Borrowed(text)));
    }
    if tag.len() > 512 || tokens.iter().any(|token| token.kind == K::StartHeredoc) {
        return None;
    }
    let program = php_parser::parse_with(source[tag.clone()].as_bytes(), false).ok()?;
    let [statement] = program.as_slice() else {
        return None;
    };
    let StmtKind::Echo(expressions) = &statement.kind else {
        return None;
    };
    let [expression] = expressions.as_slice() else {
        return None;
    };
    if is_json(expression) {
        return Some(ProjectedEcho::Json);
    }
    // Only evaluate escape forms that cannot emit a PHP diagnostic.
    if tokens
        .iter()
        .filter(|token| token.kind == K::ConstantEncapsedString)
        .any(|token| {
            source.as_bytes()[token.start..token.end]
                .split(|&byte| byte == b'\\')
                .skip(1)
                .any(|escape| {
                    !matches!(escape, [b'x', hi, lo, ..]
                    if hi.is_ascii_hexdigit() && lo.is_ascii_hexdigit())
                })
        })
    {
        return None;
    }
    let rendered = constant_echo_value(expression)?.into_text();
    safe_echo_text(&rendered).then(|| ProjectedEcho::Static(Cow::Owned(rendered.into_owned())))
}

enum EchoValue<'a> {
    Integer(i32),
    Text(Cow<'a, str>),
}

impl<'a> EchoValue<'a> {
    fn into_text(self) -> Cow<'a, str> {
        match self {
            Self::Integer(value) => Cow::Owned(value.to_string()),
            Self::Text(value) => value,
        }
    }
}

fn constant_echo_value(expression: &Expr) -> Option<EchoValue<'_>> {
    use EchoValue::{Integer, Text};
    match &expression.kind {
        // Keep each intermediate value representable on both PHP integer widths.
        ExprKind::Int(value) => Some(Integer(i32::try_from(*value).ok()?)),
        ExprKind::Str(value) => Some(Text(Cow::Borrowed(std::str::from_utf8(value).ok()?))),
        ExprKind::Parenthesized(inner) => constant_echo_value(inner),
        ExprKind::Unary(operator, inner) => {
            let Integer(value) = constant_echo_value(inner)? else {
                return None;
            };
            match operator {
                UnaryOp::Plus => Some(Integer(value)),
                UnaryOp::Minus => Some(Integer(value.checked_neg()?)),
                _ => None,
            }
        }
        ExprKind::Binary(operator, left, right) => {
            let left = constant_echo_value(left)?;
            let right = constant_echo_value(right)?;
            if *operator == BinOp::Concat {
                let mut text = left.into_text().into_owned();
                text.push_str(&right.into_text());
                return Some(Text(Cow::Owned(text)));
            }
            let (Integer(left), Integer(right)) = (left, right) else {
                return None;
            };
            let result = match operator {
                BinOp::Add => left.checked_add(right),
                BinOp::Sub => left.checked_sub(right),
                BinOp::Mul => left.checked_mul(right),
                BinOp::Mod => left.checked_rem(right),
                _ => None,
            };
            result.map(Integer)
        }
        _ => None,
    }
}

fn safe_echo_text(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b" _-.#%".contains(&byte))
}

/// Accept outputs that can be rendered exactly without executing PHP or
/// introducing HTML control characters.
fn literal_echo<'a>(source: &'a str, tokens: &[Token]) -> Option<&'a str> {
    let mut significant = tokens.iter().filter(|token| token.kind != K::Whitespace);
    let literal = significant.next()?;
    if let Some(token) = significant.next()
        && (token.kind != K::Char(b';') || significant.next().is_some())
    {
        return None;
    }
    let text = &source[literal.start..literal.end];
    match literal.kind {
        K::LNumber
            if text.len() <= 9
                && (text == "0" || !text.starts_with('0'))
                && text.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            Some(text)
        }
        K::ConstantEncapsedString => {
            let quote = char::from(*text.as_bytes().first()?);
            if !matches!(quote, '\'' | '"') {
                return None;
            }
            let content = text.strip_prefix(quote)?.strip_suffix(quote)?;
            safe_echo_text(content).then_some(content)
        }
        _ => None,
    }
}
