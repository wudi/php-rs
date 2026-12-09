//! Grammar roles and statement boundaries used by the formatter.

use php_ast::{Stmt, StmtKind, UseKind};
use php_lexer::TokenKind as K;

use crate::{Cst, ParseNode, zend_y};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenRole {
    Infix,
    Prefix,
    CompoundType,
    TypeOrArgumentColon,
    ArgumentsOpen,
    ClosureParametersOpen,
    ClosureUse,
    ShortTernaryQuestion,
    ShortTernaryColon,
    BlockColon(K),
    AlternativeBranch,
    AlternativeEnd,
    CaseLabel,
    CaseSeparator,
    SwitchClose,
    DeclarationOpen,
    InlineBodyOpen,
    BlockOpen,
    BlockClose,
    CompactDeclare,
    ImportGroupOpen,
    ImportGroupClose,
    BraceOffsetOpen,
    BraceOffsetClose,
    Modifier,
    HeaderKeyword,
}

pub struct LineGap {
    pub after: usize,
    pub before: usize,
    pub blank_line: bool,
}

pub struct BooleanBreak {
    pub before: (usize, usize),
    pub after: (usize, usize),
    pub leading: bool,
}

/// Byte offsets refer to the original buffer and are sorted in source order.
#[derive(Default)]
pub struct FormattingSyntax {
    pub token_roles: Vec<(usize, TokenRole)>,
    pub statement_starts: Vec<usize>,
    pub line_gaps: Vec<LineGap>,
    pub tight_list_gaps: Vec<(usize, usize)>,
    pub inline_list_opens: Vec<usize>,
    pub inheritance_lists: Vec<(usize, usize)>,
    pub boolean_breaks: Vec<BooleanBreak>,
    pub first_header_statement: Option<usize>,
}

pub(crate) fn formatting_syntax(
    source: &[u8],
    tree: &Cst<'_>,
    program: &[Stmt],
) -> FormattingSyntax {
    use TokenRole::*;
    use zend_y::*;

    let mut syntax = FormattingSyntax::default();
    let mut pending = vec![(tree.root(), None, false)];
    while let Some((node, parent, inside_directives)) = pending.pop() {
        let Node::Nonterm { ridx, .. } = node else {
            continue;
        };
        let nodes = tree.children(node);
        let rule: u32 = (*ridx).into();
        let declare = rule == R_STATEMENT
            && matches!(nodes.first(), Some(Node::Term { token }) if
                tree.token(*token).text(source).eq_ignore_ascii_case(b"declare"));
        pending.extend(nodes.iter().enumerate().rev().map(|(index, child)| {
            (
                child,
                Some(rule),
                inside_directives || declare && index == 2,
            )
        }));
        if matches!(
            rule,
            R_TOP_STATEMENT_LIST | R_INNER_STATEMENT_LIST | R_CLASS_STATEMENT_LIST
        ) && let Some(first) = nodes.get(1).and_then(|child| tree.first(child))
        {
            syntax.statement_starts.push(first.start);
        }
        let multiline_list = matches!(
            rule,
            R_ARGUMENT_LIST
                | R_CLONE_ARGUMENT_LIST
                | R_FUNCTION_DECLARATION_STATEMENT
                | R_ATTRIBUTED_CLASS_STATEMENT
                | R_INLINE_FUNCTION
                | R_LEXICAL_VARS
                | R_OPTIONAL_PARAMETER_LIST
        ) && collect_list_gaps(tree, source, nodes, &mut syntax);
        collect_control_gaps(tree, source, rule, nodes, &mut syntax);
        let wrapped_inheritance = matches!(
            rule,
            R_CLASS_DECLARATION_STATEMENT
                | R_INTERFACE_DECLARATION_STATEMENT
                | R_ENUM_DECLARATION_STATEMENT
                | R_ANONYMOUS_CLASS
        ) && collect_inheritance_gaps(tree, source, nodes, &mut syntax);
        let declaration_open = if multiline_list {
            InlineBodyOpen
        } else {
            DeclarationOpen
        };
        if rule == R_ATTRIBUTED_CLASS_STATEMENT {
            for child in nodes {
                if let Node::Nonterm { ridx, .. } = child
                    && u32::from(*ridx) == R_METHOD_BODY
                    && let Some(Node::Term { token }) = tree.children(child).first()
                    && source[tree.token(*token).start] == b'{'
                {
                    syntax
                        .token_roles
                        .push((tree.token(*token).start, declaration_open));
                }
            }
        }
        for child in nodes {
            let Node::Term { token } = child else {
                continue;
            };
            let terminal = tree.token(*token);
            let token = terminal.text(source);
            let role = match (rule, token) {
                (_, b"(") if declare => CompactDeclare,
                (_, b"=" | b",") if inside_directives => CompactDeclare,
                (R_CALLABLE_VARIABLE | R_NEW_VARIABLE, b"{") => BraceOffsetOpen,
                (R_CALLABLE_VARIABLE | R_NEW_VARIABLE, b"}") => BraceOffsetClose,
                (R_GROUP_USE_DECLARATION | R_MIXED_GROUP_USE_DECLARATION, b"{") => ImportGroupOpen,
                (R_GROUP_USE_DECLARATION | R_MIXED_GROUP_USE_DECLARATION, b"}") => ImportGroupClose,
                (R_CLASS_MODIFIER | R_MEMBER_MODIFIER, _) => Modifier,
                (R_USE_TYPE, _) | (R_TOP_STATEMENT, _)
                    if rule == R_USE_TYPE
                        || token.eq_ignore_ascii_case(b"use")
                        || token.eq_ignore_ascii_case(b"namespace") =>
                {
                    HeaderKeyword
                }
                (R_EXPR, b"?" | b":") if nodes.len() == 4 => {
                    if token == b"?" {
                        ShortTernaryQuestion
                    } else {
                        ShortTernaryColon
                    }
                }
                (R_EXPR, b"+" | b"-" | b"!" | b"~") if nodes.len() == 2 => Prefix,
                (R_EXPR, b"?" | b":" | b"+" | b"-" | b"|" | b"&" | b"|>") => Infix,
                (
                    R_UNION_TYPE
                    | R_UNION_TYPE_WITHOUT_STATIC
                    | R_CATCH_NAME_LIST
                    | R_INTERSECTION_TYPE
                    | R_INTERSECTION_TYPE_WITHOUT_STATIC,
                    b"|" | b"&",
                ) => CompoundType,
                (R_TYPE_EXPR | R_TYPE_EXPR_WITHOUT_STATIC, b"?")
                | (R_AMPERSAND | R_IS_REFERENCE, b"&")
                | (R_IS_VARIADIC | R_ARGUMENT_NO_EXPR | R_ARRAY_PAIR, b"...") => Prefix,
                (R_RETURN_TYPE | R_ARGUMENT_NO_EXPR, b":") => TypeOrArgumentColon,
                (
                    R_ARGUMENT_LIST
                    | R_CLONE_ARGUMENT_LIST
                    | R_FUNCTION_DECLARATION_STATEMENT
                    | R_ATTRIBUTED_CLASS_STATEMENT
                    | R_OPTIONAL_PARAMETER_LIST,
                    b"(",
                ) => ArgumentsOpen,
                (R_INLINE_FUNCTION | R_LEXICAL_VARS, b"(") => ClosureParametersOpen,
                (R_LEXICAL_VARS, token) if token.eq_ignore_ascii_case(b"use") => ClosureUse,
                (R_ALT_IF_STMT | R_ALT_IF_STMT_WITHOUT_ELSE, b":") => BlockColon(K::Endif),
                (R_FOR_STATEMENT, b":") => BlockColon(K::Endfor),
                (R_FOREACH_STATEMENT, b":") => BlockColon(K::Endforeach),
                (R_WHILE_STATEMENT, b":") => BlockColon(K::Endwhile),
                (R_DECLARE_STATEMENT, b":") => BlockColon(K::Enddeclare),
                (R_SWITCH_CASE_LIST, b":") => BlockColon(K::Endswitch),
                (R_ALT_IF_STMT | R_ALT_IF_STMT_WITHOUT_ELSE, keyword)
                    if keyword.eq_ignore_ascii_case(b"else")
                        || keyword.eq_ignore_ascii_case(b"elseif") =>
                {
                    AlternativeBranch
                }
                (R_ALT_IF_STMT, keyword) if keyword.eq_ignore_ascii_case(b"endif") => {
                    AlternativeEnd
                }
                (R_FOR_STATEMENT, keyword) if keyword.eq_ignore_ascii_case(b"endfor") => {
                    AlternativeEnd
                }
                (R_FOREACH_STATEMENT, keyword) if keyword.eq_ignore_ascii_case(b"endforeach") => {
                    AlternativeEnd
                }
                (R_WHILE_STATEMENT, keyword) if keyword.eq_ignore_ascii_case(b"endwhile") => {
                    AlternativeEnd
                }
                (R_DECLARE_STATEMENT, keyword) if keyword.eq_ignore_ascii_case(b"enddeclare") => {
                    AlternativeEnd
                }
                (R_CASE_LIST, b":" | b";") => CaseSeparator,
                (R_CASE_LIST, keyword)
                    if keyword.eq_ignore_ascii_case(b"case")
                        || keyword.eq_ignore_ascii_case(b"default") =>
                {
                    CaseLabel
                }
                (R_SWITCH_CASE_LIST, keyword)
                    if keyword == b"}" || keyword.eq_ignore_ascii_case(b"endswitch") =>
                {
                    SwitchClose
                }
                (
                    R_CLASS_DECLARATION_STATEMENT
                    | R_TRAIT_DECLARATION_STATEMENT
                    | R_INTERFACE_DECLARATION_STATEMENT
                    | R_ENUM_DECLARATION_STATEMENT,
                    b"{",
                ) => DeclarationOpen,
                (R_ANONYMOUS_CLASS, b"{") if wrapped_inheritance => DeclarationOpen,
                (R_FUNCTION_DECLARATION_STATEMENT, b"{") => declaration_open,
                (R_STATEMENT, b"{") if nodes.len() == 3 => {
                    if matches!(
                        parent,
                        Some(
                            R_IF_STMT
                                | R_IF_STMT_WITHOUT_ELSE
                                | R_WHILE_STATEMENT
                                | R_FOR_STATEMENT
                                | R_FOREACH_STATEMENT
                                | R_DECLARE_STATEMENT
                                | R_STATEMENT
                        )
                    ) {
                        InlineBodyOpen
                    } else {
                        BlockOpen
                    }
                }
                (
                    R_STATEMENT | R_INLINE_FUNCTION | R_ANONYMOUS_CLASS | R_CATCH_LIST
                    | R_FINALLY_STATEMENT | R_SWITCH_CASE_LIST | R_TOP_STATEMENT,
                    b"{",
                ) => InlineBodyOpen,
                (
                    R_CLASS_DECLARATION_STATEMENT
                    | R_TRAIT_DECLARATION_STATEMENT
                    | R_INTERFACE_DECLARATION_STATEMENT
                    | R_ENUM_DECLARATION_STATEMENT
                    | R_FUNCTION_DECLARATION_STATEMENT
                    | R_METHOD_BODY
                    | R_STATEMENT
                    | R_INLINE_FUNCTION
                    | R_ANONYMOUS_CLASS
                    | R_CATCH_LIST
                    | R_FINALLY_STATEMENT
                    | R_TOP_STATEMENT,
                    b"}",
                ) => BlockClose,
                _ => continue,
            };
            syntax.token_roles.push((terminal.start, role));
        }
    }
    syntax
        .token_roles
        .sort_unstable_by_key(|&(offset, _)| offset);
    syntax.statement_starts.sort_unstable();
    syntax.first_header_statement = program.first().and_then(|first| {
        (header_block(first) != HeaderBlock::Body).then_some(first.span.start as usize)
    });
    collect_header_gaps(program, &mut syntax.line_gaps);
    syntax.line_gaps.sort_unstable_by_key(|gap| gap.after);
    syntax.tight_list_gaps.sort_unstable();
    syntax.inline_list_opens.sort_unstable();
    syntax.inheritance_lists.sort_unstable();
    syntax
        .boolean_breaks
        .sort_unstable_by_key(|edit| edit.before);
    syntax
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HeaderBlock {
    Declare,
    Namespace,
    Import(Option<UseKind>),
    Body,
}

fn terminal<'a>(tree: &Cst<'_>, source: &'a [u8], node: &ParseNode) -> Option<&'a [u8]> {
    let zend_y::Node::Term { token } = node else {
        return None;
    };
    Some(tree.token(*token).text(source))
}

fn node_span(tree: &Cst<'_>, node: &ParseNode) -> Option<(usize, usize)> {
    let first = tree.first(node)?;
    let last = tree.last(node)?;
    Some((first.start, last.end))
}

fn collect_control_gaps(
    tree: &Cst<'_>,
    source: &[u8],
    rule: u32,
    nodes: &[ParseNode],
    syntax: &mut FormattingSyntax,
) {
    use zend_y::*;
    if !matches!(
        rule,
        R_STATEMENT | R_IF_STMT_WITHOUT_ELSE | R_ALT_IF_STMT_WITHOUT_ELSE
    ) {
        return;
    }
    let keyword = nodes.first().and_then(|node| terminal(tree, source, node));
    let is_for =
        rule == R_STATEMENT && keyword.is_some_and(|text| text.eq_ignore_ascii_case(b"for"));
    let control = match rule {
        R_IF_STMT_WITHOUT_ELSE | R_ALT_IF_STMT_WITHOUT_ELSE => true,
        R_STATEMENT => keyword.is_some_and(|text| {
            [b"while".as_slice(), b"do", b"for", b"foreach", b"switch"]
                .into_iter()
                .any(|keyword| text.eq_ignore_ascii_case(keyword))
        }),
        _ => false,
    };
    if !control {
        return;
    }
    let Some(open) = nodes
        .iter()
        .position(|node| terminal(tree, source, node) == Some(b"("))
    else {
        return;
    };
    let Some(close) = nodes
        .iter()
        .rposition(|node| terminal(tree, source, node) == Some(b")"))
    else {
        return;
    };
    let Some(middle) = nodes.get(open + 1..close) else {
        return;
    };

    let opening = node_span(tree, &nodes[open]).expect("control parentheses");
    let closing = node_span(tree, &nodes[close]).expect("control parentheses");
    let mut parts = vec![(opening, false)];
    let mut boolean_operators = Vec::new();
    let mut pending: Vec<_> = middle.iter().rev().collect();
    while let Some(node) = pending.pop() {
        if let Node::Nonterm { ridx, .. } = node
            && (is_for
                && matches!(
                    u32::from(*ridx),
                    R_FOR_EXPRS | R_FOR_COND_EXPRS | R_NON_EMPTY_FOR_EXPRS
                )
                || u32::from(*ridx) == R_EXPR
                    && is_infix_expression(tree, source, tree.children(node)))
        {
            pending.extend(tree.children(node).iter().rev());
        } else if let Some(span) = node_span(tree, node) {
            let spelling = terminal(tree, source, node);
            if !is_for && spelling.is_some_and(is_boolean_operator) {
                boolean_operators.push(parts.len());
            }
            parts.push((span, is_for && spelling == Some(b";")));
        }
    }
    parts.push((closing, false));
    if !parts
        .windows(2)
        .any(|pair| source[pair[0].0.1..pair[1].0.0].contains(&b'\n'))
    {
        syntax.inline_list_opens.push(opening.0);
        return;
    }
    collect_boolean_breaks(
        source,
        &parts,
        &boolean_operators,
        &mut syntax.boolean_breaks,
    );
    for (index, pair) in parts.windows(2).enumerate() {
        let [(left, semicolon), (right, next_is_semicolon)] = pair else {
            unreachable!()
        };
        if index == 0 || *right == closing || *semicolon && !next_is_semicolon {
            syntax.line_gaps.push(LineGap {
                after: left.1,
                before: right.0,
                blank_line: false,
            });
        } else if *next_is_semicolon
            && source[left.1..right.0].iter().all(u8::is_ascii_whitespace)
            && source[left.1..right.0].contains(&b'\n')
        {
            syntax.tight_list_gaps.push((left.1, right.0));
        }
    }
}

fn is_boolean_operator(spelling: &[u8]) -> bool {
    [b"&&".as_slice(), b"||", b"and", b"or", b"xor"]
        .into_iter()
        .any(|operator| spelling.eq_ignore_ascii_case(operator))
}

fn collect_boolean_breaks(
    source: &[u8],
    parts: &[((usize, usize), bool)],
    operators: &[usize],
    edits: &mut Vec<BooleanBreak>,
) {
    let mut fixed_leading = false;
    let mut fixed_trailing = false;
    let mut has_leading = false;
    let mut movable = Vec::new();
    for &index in operators {
        let ((start, end), _) = parts[index];
        let before = (parts[index - 1].0.1, start);
        let after = (end, parts[index + 1].0.0);
        let left = &source[before.0..before.1];
        let right = &source[after.0..after.1];
        let leading = left.contains(&b'\n');
        let trailing = right.contains(&b'\n');
        if !leading && !trailing {
            continue;
        }
        has_leading |= leading;
        if left.iter().chain(right).all(u8::is_ascii_whitespace) {
            movable.push((before, after, leading, trailing));
        } else {
            // Keep operators adjacent to comments on their original line.
            fixed_leading |= leading;
            fixed_trailing |= trailing;
        }
    }
    if fixed_leading && fixed_trailing {
        return;
    }
    let leading = fixed_leading || !fixed_trailing && has_leading;
    edits.extend(
        movable
            .into_iter()
            .filter_map(|(before, after, left, right)| {
                (left != leading || right == leading).then_some(BooleanBreak {
                    before,
                    after,
                    leading,
                })
            }),
    );
}

fn is_infix_expression(tree: &Cst<'_>, source: &[u8], nodes: &[ParseNode]) -> bool {
    use zend_y::Node;
    matches!(
        nodes,
        [
            Node::Nonterm { .. },
            Node::Term { .. },
            Node::Nonterm { .. }
        ]
    ) || matches!(nodes, [Node::Nonterm { .. }, question, ..] if terminal(tree, source, question) == Some(b"?"))
}

fn collect_inheritance_gaps(
    tree: &Cst<'_>,
    source: &[u8],
    nodes: &[ParseNode],
    syntax: &mut FormattingSyntax,
) -> bool {
    use zend_y::*;
    let Some([keyword, names]) = nodes.iter().find_map(|child| {
        let Node::Nonterm { ridx, .. } = child else {
            return None;
        };
        matches!(
            u32::from(*ridx),
            R_IMPLEMENTS_LIST | R_INTERFACE_EXTENDS_LIST
        )
        .then(|| tree.children(child))
        .filter(|nodes| !nodes.is_empty())
    }) else {
        return false;
    };
    let keyword = node_span(tree, keyword).expect("inheritance keyword");
    let Some(brace) = nodes
        .iter()
        .find(|node| terminal(tree, source, node) == Some(b"{"))
        .and_then(|node| node_span(tree, node))
    else {
        return false;
    };
    let mut parts = vec![(keyword, false)];
    let mut pending = vec![names];
    while let Some(node) = pending.pop() {
        if let Node::Nonterm { ridx, .. } = node
            && u32::from(*ridx) == R_CLASS_NAME_LIST
        {
            pending.extend(tree.children(node).iter().rev());
        } else if let Some(span) = node_span(tree, node) {
            parts.push((span, terminal(tree, source, node) == Some(b",")));
        }
    }
    if !parts
        .windows(2)
        .any(|pair| source[pair[0].0.1..pair[1].0.0].contains(&b'\n'))
    {
        return false;
    }
    syntax.inheritance_lists.push((keyword.1, brace.0));
    for pair in parts.windows(2) {
        let after = pair[0].0.1;
        let (before, comma) = (pair[1].0.0, pair[1].1);
        if comma {
            if source[after..before].contains(&b'\n') {
                syntax.tight_list_gaps.push((after, before));
            }
        } else {
            syntax.line_gaps.push(LineGap {
                after,
                before,
                blank_line: false,
            });
        }
    }
    true
}

/// Find newlines at the list's own boundaries, skipping each item as a whole.
fn collect_list_gaps(
    tree: &Cst<'_>,
    source: &[u8],
    nodes: &[ParseNode],
    syntax: &mut FormattingSyntax,
) -> bool {
    use zend_y::*;

    let delimiter =
        |node: &ParseNode, spelling: &[u8]| terminal(tree, source, node) == Some(spelling);
    let Some(open) = nodes.iter().position(|node| delimiter(node, b"(")) else {
        return false;
    };
    let Some(close) = nodes.iter().rposition(|node| delimiter(node, b")")) else {
        return false;
    };
    let Some(middle) = nodes.get(open + 1..close) else {
        return false;
    };
    if matches!(middle, [node] if delimiter(node, b"...")) {
        return false;
    }

    let opening = node_span(tree, &nodes[open]).expect("opening delimiter");
    let mut parts = vec![(opening, false)];
    let mut pending: Vec<_> = middle.iter().rev().collect();
    while let Some(node) = pending.pop() {
        if let Node::Nonterm { ridx, .. } = node
            && matches!(
                u32::from(*ridx),
                R_PARAMETER_LIST
                    | R_NON_EMPTY_PARAMETER_LIST
                    | R_NON_EMPTY_ARGUMENT_LIST
                    | R_NON_EMPTY_CLONE_ARGUMENT_LIST
                    | R_LEXICAL_VAR_LIST
                    | R_POSSIBLE_COMMA
            )
        {
            pending.extend(tree.children(node).iter().rev());
        } else if let Some(span) = node_span(tree, node) {
            parts.push((span, delimiter(node, b",")));
        }
    }
    if parts.len() == 1 {
        return false;
    }
    parts.push((
        node_span(tree, &nodes[close]).expect("closing delimiter"),
        false,
    ));
    let gaps = parts
        .windows(2)
        .map(|pair| (pair[0].0.1, pair[1].0.0, pair[1].1));
    if !gaps
        .clone()
        .any(|(after, before, _)| source[after..before].contains(&b'\n'))
    {
        syntax.inline_list_opens.push(opening.0);
        return false;
    }
    for (after, before, comma) in gaps {
        if comma {
            if source[after..before].contains(&b'\n') {
                syntax.tight_list_gaps.push((after, before));
            }
        } else {
            syntax.line_gaps.push(LineGap {
                after,
                before,
                blank_line: false,
            });
        }
    }
    true
}

fn header_block(statement: &Stmt) -> HeaderBlock {
    match &statement.kind {
        StmtKind::Declare(_, None) => HeaderBlock::Declare,
        StmtKind::Namespace { .. } => HeaderBlock::Namespace,
        StmtKind::Use(items) => {
            let kind = items.first().map(|first| first.kind);
            HeaderBlock::Import(kind.filter(|kind| items.iter().all(|item| item.kind == *kind)))
        }
        _ => HeaderBlock::Body,
    }
}

fn collect_header_gaps(statements: &[Stmt], gaps: &mut Vec<LineGap>) {
    let mut previous: Option<(usize, HeaderBlock)> = None;
    for statement in statements {
        let block = header_block(statement);
        if let Some((after, prior)) = previous
            && (prior != HeaderBlock::Body || block != HeaderBlock::Body)
        {
            let same_group =
                prior == block && matches!(block, HeaderBlock::Declare | HeaderBlock::Import(_));
            gaps.push(LineGap {
                after,
                before: statement.span.start as usize,
                blank_line: !same_group,
            });
        }
        if let StmtKind::Namespace {
            body: Some(body), ..
        } = &statement.kind
        {
            collect_header_gaps(body, gaps);
        }
        previous = Some((statement.span.end as usize, block));
    }
}
