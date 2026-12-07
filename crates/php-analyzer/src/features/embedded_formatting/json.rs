//! Recognize JSON emitted into independent JavaScript value positions.

use std::collections::HashSet;

use dprint_plugin_typescript::dprint_swc_ext::{
    swc::{
        ast::EsVersion,
        common::{BytePos, input::StringInput},
        lexer::{Lexer, Parser},
        parser::Syntax,
    },
    view::{Expr as JsExpr, Ident, Node, NodeTrait, ProgramInfo, with_ast_view},
};
use php_ast::{BinOp, Expr, ExprKind, Name, NameKind, Span};

use crate::analysis::{FileAnalysis, RefKind};

pub(super) const MARKER_PREFIX: &str = "__php_analyzer_json_value_";

const HEX_TAG: u64 = 1;
const THROW_ON_ERROR: u64 = 4_194_304;
const JSON_FLAGS: &[(&str, u64)] = &[
    ("JSON_HEX_TAG", HEX_TAG),
    ("JSON_HEX_AMP", 2),
    ("JSON_HEX_APOS", 4),
    ("JSON_HEX_QUOT", 8),
    ("JSON_FORCE_OBJECT", 16),
    ("JSON_NUMERIC_CHECK", 32),
    ("JSON_UNESCAPED_SLASHES", 64),
    ("JSON_PRETTY_PRINT", 128),
    ("JSON_UNESCAPED_UNICODE", 256),
    ("JSON_PRESERVE_ZERO_FRACTION", 1024),
    ("JSON_INVALID_UTF8_IGNORE", 1_048_576),
    ("JSON_INVALID_UTF8_SUBSTITUTE", 2_097_152),
    ("JSON_THROW_ON_ERROR", THROW_ON_ERROR),
];

pub(super) fn is_json_value(expression: &Expr, analysis: &FileAnalysis, offset: u32) -> bool {
    let ExprKind::Call(callee, Some(args)) = &unparen(expression).kind else {
        return false;
    };
    let ExprKind::Name(name) = &callee.kind else {
        return false;
    };
    let version = analysis.options.builtins.version().minor();
    if version < (7, 3)
        || !global_name(analysis, name, RefKind::Function, offset)
            .is_some_and(|name| name.eq_ignore_ascii_case("json_encode"))
    {
        return false;
    }
    let mut values = [None; 3];
    let mut named = false;
    for (position, argument) in args.iter().enumerate() {
        if argument.unpack || argument.name.is_some() && version < (8, 0) {
            return false;
        }
        let slot = match argument.name.as_deref() {
            Some(b"value") => 0,
            Some(b"flags") => 1,
            Some(b"depth") => 2,
            None if !named && position < values.len() => position,
            _ => return false,
        };
        named |= argument.name.is_some();
        if values[slot].replace(unparen(&argument.value)).is_some() {
            return false;
        }
    }
    let [Some(_), Some(flags), depth] = values else {
        return false;
    };
    if !depth.is_none_or(|depth| matches!(depth.kind, ExprKind::Int(value) if i32::try_from(value).is_ok_and(|value| value > 0))) {
        return false;
    }
    const REQUIRED: u64 = HEX_TAG | THROW_ON_ERROR;
    let allowed = JSON_FLAGS.iter().fold(0, |mask, (_, flag)| mask | flag);
    json_flags(flags, analysis, offset)
        .is_some_and(|flags| flags & REQUIRED == REQUIRED && flags & !allowed == 0)
}

fn unparen(mut expression: &Expr) -> &Expr {
    while let ExprKind::Parenthesized(inner) = &expression.kind {
        expression = inner;
    }
    expression
}

fn global_name(analysis: &FileAnalysis, name: &Name, kind: RefKind, offset: u32) -> Option<String> {
    if name.kind == NameKind::FullyQualified {
        return Some(std::str::from_utf8(&name.text).ok()?.to_owned());
    }
    // Resolve names in the original document, including use-function and
    // use-const aliases. A namespace fallback could call a different function.
    let target = Span {
        start: offset.checked_add(name.span.start)?,
        end: offset.checked_add(name.span.end)?,
    };
    let reference = analysis.positions.names.exact(
        &analysis.name_refs,
        target,
        |reference| reference.name.span,
        |reference| reference.kind == kind && !reference.is_import,
    )?;
    let reference = &analysis.name_refs[reference];
    let context = analysis.contexts.get(reference.ctx as usize)?;
    let mut candidates = match kind {
        RefKind::Function => context.function_candidates(&reference.name),
        RefKind::Const => context.const_candidates(&reference.name),
        RefKind::Class => return None,
    };
    (candidates.len() == 1).then(|| candidates.remove(0))
}

fn json_flags(expression: &Expr, analysis: &FileAnalysis, offset: u32) -> Option<u64> {
    match &unparen(expression).kind {
        ExprKind::Int(value) => u64::try_from(*value).ok(),
        ExprKind::Binary(BinOp::BitOr, left, right) => {
            Some(json_flags(left, analysis, offset)? | json_flags(right, analysis, offset)?)
        }
        ExprKind::Const(name) => {
            let key = global_name(analysis, name, RefKind::Const, offset)?;
            JSON_FLAGS
                .iter()
                .find_map(|(name, flag)| (*name == key).then_some(*flag))
        }
        _ => None,
    }
}

pub(super) fn valid_positions(source: &str, markers: &[String]) -> bool {
    if markers.is_empty() {
        return true;
    }
    if source.matches(MARKER_PREFIX).count() != markers.len() {
        return false;
    }
    // A marker inside a string, comment, or generated identifier must not
    // stand in for a JSON value. Parse the JS without error recovery.
    let Ok(end) = u32::try_from(source.len() + 1) else {
        return false;
    };
    let input = StringInput::new(source, BytePos(1), BytePos(end));
    let lexer = Lexer::new(
        Syntax::Es(Default::default()),
        EsVersion::Es2021,
        input,
        None,
    );
    let mut parser = Parser::new_from(lexer);
    let Ok(program) = parser.parse_program() else {
        return false;
    };
    if !parser.take_errors().is_empty() {
        return false;
    }
    with_ast_view(
        ProgramInfo {
            program: (&program).into(),
            text_info: None,
            tokens: None,
            comments: None,
        },
        |program| {
            let mut remaining: HashSet<_> = markers.iter().map(String::as_str).collect();
            let mut pending = program.children();
            while let Some(node) = pending.pop() {
                if let Node::Ident(ident) = node
                    && remaining.remove(ident.sym().as_ref())
                    && !whole_value(ident)
                {
                    return false;
                }
                pending.extend(node.children());
            }
            remaining.is_empty()
        },
    )
}

fn whole_value(ident: &Ident<'_>) -> bool {
    // A JSON value can have a leading unary minus or be an object literal.
    // Keep it in a slot that accepts either without relying on precedence.
    let is_marker =
        |expression| matches!(expression, JsExpr::Ident(child) if std::ptr::eq(ident, child));
    match ident.parent() {
        Node::VarDeclarator(node) => node.init.is_some_and(is_marker),
        Node::ExprOrSpread(node) => {
            node.spread().is_none()
                && matches!(
                    node.parent(),
                    Node::ArrayLit(_) | Node::CallExpr(_) | Node::OptCall(_) | Node::NewExpr(_)
                )
        }
        Node::KeyValueProp(node) => is_marker(node.value),
        Node::AssignExpr(node) => is_marker(node.right),
        Node::ParenExpr(node) => is_marker(node.expr),
        Node::ReturnStmt(node) => node.arg.is_some_and(is_marker),
        Node::IfStmt(node) => is_marker(node.test),
        _ => false,
    }
}
