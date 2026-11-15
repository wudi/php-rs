//! Build the php-ast from lrpar's generic parse tree of the Zend grammar.
//!
//! The grammar stays action-free (regenerable from
//! `Zend/zend_language_parser.y` via `scripts/strip_zend_grammar.py`);
//! this module is the single place mapping productions to AST nodes, following
//! the semantic actions of the original grammar and `zend_compile.c`.

use std::borrow::Cow;

use lrlex::DefaultLexeme;
use lrpar::parser::_deprecated_moved_::Node;
use smallvec::SmallVec;

use php_ast::*;

use crate::zend_y;

type PNode = Node<DefaultLexeme<u32>, u32>;

/// Parse-tree walker with access to the original source bytes.
pub struct Ctx<'a> {
    pub src: &'a [u8],
    /// Byte offsets where each line starts (line 1 = offset 0).
    line_starts: Vec<usize>,
    /// Significant tokens (trivia dropped, doc comments kept), for
    /// `backup_doc_comment` lookup.
    tokens: Vec<php_lexer::Token>,
    doc_scopes: Vec<DocScope>,
    attribute_groups: Vec<(usize, usize)>,
}

/// Token visibility for backup_doc_comment. An attribute group saves the
/// outer pending comment; declarations inside it see only that group's tokens.
struct DocScope {
    // With no attribute groups, the scope uses the original token list.
    tokens: Option<Vec<php_lexer::Token>>,
    comments: Vec<usize>,
}

impl DocScope {
    fn new(tokens: Vec<php_lexer::Token>) -> Self {
        let comments = Self::comment_positions(&tokens);
        Self {
            tokens: Some(tokens),
            comments,
        }
    }

    fn comment_positions(tokens: &[php_lexer::Token]) -> Vec<usize> {
        tokens
            .iter()
            .enumerate()
            .filter_map(|(i, t)| (t.kind == php_lexer::TokenKind::DocComment).then_some(i))
            .collect()
    }
}

fn boxed(e: Expr) -> Box<Expr> {
    Box::new(e)
}

fn expr(kind: ExprKind, line: u32, span: Span) -> Expr {
    Expr { kind, line, span }
}

fn stmt(kind: StmtKind, line: u32, span: Span) -> Stmt {
    Stmt { kind, line, span }
}

// ---------------------------------------------------------------------------
// node inspection helpers
// ---------------------------------------------------------------------------

/// Find an edge terminal without copying the siblings onto the search stack.
fn edge_tok<const LAST: bool>(mut node: &PNode) -> Option<&DefaultLexeme<u32>> {
    let mut pending = SmallVec::<[&[PNode]; 16]>::new();
    loop {
        match node {
            Node::Term { lexeme } => return Some(lexeme),
            Node::Nonterm { nodes, .. } => {
                let edge = if LAST {
                    nodes.split_last()
                } else {
                    nodes.split_first()
                };
                if let Some((child, siblings)) = edge {
                    if !siblings.is_empty() {
                        pending.push(siblings);
                    }
                    node = child;
                    continue;
                }
            }
        }
        let siblings = pending.last_mut()?;
        let (child, rest) = if LAST {
            siblings.split_last()
        } else {
            siblings.split_first()
        }?;
        if rest.is_empty() {
            pending.pop();
        } else {
            *siblings = rest;
        }
        node = child;
    }
}

pub(crate) fn last_tok(n: &PNode) -> Option<&DefaultLexeme<u32>> {
    edge_tok::<true>(n)
}

pub(crate) fn first_tok(n: &PNode) -> Option<&DefaultLexeme<u32>> {
    edge_tok::<false>(n)
}

impl<'a> Ctx<'a> {
    pub fn new(src: &'a [u8], tokens: &[php_lexer::Token]) -> Ctx<'a> {
        let mut line_starts = vec![0usize];
        for (i, b) in src.iter().enumerate() {
            if *b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        let tokens: Vec<_> = tokens
            .iter()
            .copied()
            .filter(|t| {
                !matches!(
                    t.kind,
                    php_lexer::TokenKind::Whitespace
                        | php_lexer::TokenKind::Comment
                        | php_lexer::TokenKind::InlineHtml
                )
            })
            .collect();
        // Build the visibility index once, rather than scan/allocate a full
        // file-sized token vector for every declaration (quadratic on classes).
        let mut groups = Vec::new();
        let mut depth = 0usize;
        let mut gstart = 0usize;
        for t in &tokens {
            match t.kind {
                php_lexer::TokenKind::Attribute if depth == 0 => {
                    depth = 1;
                    gstart = t.start;
                }
                php_lexer::TokenKind::Char(b'[') if depth > 0 => depth += 1,
                php_lexer::TokenKind::Char(b']') if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        groups.push((gstart, t.end));
                    }
                }
                _ => {}
            }
        }
        let doc_scopes = if groups.is_empty() {
            vec![DocScope {
                tokens: None,
                comments: DocScope::comment_positions(&tokens),
            }]
        } else {
            let mut scoped = vec![Vec::new(); groups.len() + 1];
            let mut group = 0;
            for token in &tokens {
                while group < groups.len() && token.start >= groups[group].1 {
                    group += 1;
                }
                let scope = if group < groups.len()
                    && token.start >= groups[group].0
                    && token.end <= groups[group].1
                {
                    group + 1
                } else {
                    0
                };
                scoped[scope].push(*token);
            }
            scoped.into_iter().map(DocScope::new).collect()
        };
        Ctx {
            src,
            line_starts,
            tokens,
            doc_scopes,
            attribute_groups: groups,
        }
    }

    /// `backup_doc_comment`: Zend keeps the last `T_DOC_COMMENT` in a scanner
    /// slot (`CG(doc_comment)`) that the next declaration consumes, and `}` or
    /// `namespace` resets. Ordinary statements in between do not clear it, so
    /// `/** d */ $x = 1; function f() {}` still gives `f` the comment, while
    /// `/** d */ const A = 1; function f() {}` gives it to `A`.
    fn doc_before(&self, at: usize, in_class: bool) -> Option<Bytes> {
        let span = self.doc_span_before(at, in_class)?;
        Some(self.src[span.start as usize..span.end as usize].to_vec())
    }

    fn doc_span_before(&self, at: usize, in_class: bool) -> Option<Span> {
        // `attribute: T_ATTRIBUTE backup_doc_comment attribute_group ... ']'
        // { CG(doc_comment) = $2; }`: `#[` saves the pending comment and clears
        // it, so a declaration after the group sees the comment before `#[`
        // while a closure inside the group sees only the group's own. A group
        // is opaque: its braces and commas do not separate a declaration.
        let group = self.attribute_groups.partition_point(|&(s, _)| s < at);
        let scope = if group > 0 && at < self.attribute_groups[group - 1].1 {
            &self.doc_scopes[group]
        } else {
            &self.doc_scopes[0]
        };
        let vis = scope.tokens.as_deref().unwrap_or(&self.tokens);
        let seen = vis.partition_point(|t| t.start < at);
        let comment = scope.comments.partition_point(|&i| i < seen);
        let pos = *scope.comments.get(comment.checked_sub(1)?)?;
        let start = &vis[pos];
        let sep = |t: &php_lexer::Token| {
            matches!(
                t.kind,
                php_lexer::TokenKind::Char(b';' | b'{' | b'}' | b',')
            )
        };
        let mut nest = 0usize;
        for t in &vis[pos + 1..] {
            match t.kind {
                php_lexer::TokenKind::Char(b'(' | b'[') => nest += 1,
                php_lexer::TokenKind::Char(b')' | b']') => nest = nest.saturating_sub(1),
                _ => {}
            }
            if matches!(
                t.kind,
                php_lexer::TokenKind::Char(b'}') | php_lexer::TokenKind::Namespace
            ) {
                return None;
            }
            // a `,` in a declaration list (`public $a, $b;`) means an earlier
            // element already took the comment
            if nest == 0 && t.kind == php_lexer::TokenKind::Char(b',') {
                return None;
            }
            let consumer = matches!(
                t.kind,
                php_lexer::TokenKind::Function
                    | php_lexer::TokenKind::Fn
                    | php_lexer::TokenKind::Class
                    | php_lexer::TokenKind::Interface
                    | php_lexer::TokenKind::Trait
                    | php_lexer::TokenKind::Enum
                    | php_lexer::TokenKind::Case
                    | php_lexer::TokenKind::Const
            ) || (in_class && t.kind == php_lexer::TokenKind::Variable);
            if !consumer {
                continue;
            }
            // a consumer before `at` is this declaration's own keyword
            // (`const A = 1`) only if nothing separated it from `at`
            let same = t.start >= at || !vis[pos + 1..seen].iter().any(sep);
            return same.then_some(Span {
                start: start.start as u32,
                end: start.end as u32,
            });
        }
        None
    }

    /// Byte span from the subtree's first terminal to its last. An empty
    /// production has no terminal, so it is synthetic.
    fn span(&self, n: &PNode) -> Span {
        match (first_tok(n), last_tok(n)) {
            (Some(a), Some(b)) => {
                let a = crate::lexeme_span(a);
                let b = crate::lexeme_span(b);
                Span {
                    start: a.start() as u32,
                    end: b.end() as u32,
                }
            }
            _ => Span::default(),
        }
    }

    /// Span from `a`'s first terminal to `b`'s last.
    fn span_from(&self, a: &PNode, b: &PNode) -> Span {
        let (Some(a), Some(b)) = (first_tok(a), last_tok(b)) else {
            return Span::default();
        };
        let a = crate::lexeme_span(a);
        let b = crate::lexeme_span(b);
        Span {
            start: a.start() as u32,
            end: b.end() as u32,
        }
    }

    /// Line of the first terminal in the subtree.
    fn line_of(&self, n: &PNode) -> u32 {
        first_tok(n).map_or(0, |l| self.line_of_byte(crate::lexeme_span(l).start()))
    }

    /// Line of the last terminal in the subtree (the closing `}`).
    fn end_line_of(&self, n: &PNode) -> u32 {
        last_tok(n).map_or(0, |l| self.line_of_byte(crate::lexeme_span(l).start()))
    }

    /// Byte offset of the first terminal in the subtree.
    fn line_byte(&self, n: &PNode) -> usize {
        first_tok(n).map_or(0, |l| crate::lexeme_span(l).start())
    }

    /// 1-based line containing byte offset `at`.
    fn line_of_byte(&self, at: usize) -> u32 {
        match self.line_starts.binary_search(&at) {
            Ok(i) => i as u32 + 1,
            Err(i) => i as u32,
        }
    }

    /// Source text of a terminal node.
    fn tok_text(&self, n: &PNode) -> &[u8] {
        match n {
            Node::Term { lexeme } => {
                &self.src[crate::lexeme_span(lexeme).start()..crate::lexeme_span(lexeme).end()]
            }
            Node::Nonterm { .. } => &[],
        }
    }

    /// Last terminal in the subtree.
    fn text(&self, n: &PNode) -> &[u8] {
        first_tok(n).map_or(&[], |l| {
            &self.src[crate::lexeme_span(l).start()..crate::lexeme_span(l).end()]
        })
    }

    /// First terminal of a subtree is the given character token?
    fn is_tok(&self, n: &PNode, ch: u8) -> bool {
        first_tok(n).is_some_and(|l| {
            self.src[crate::lexeme_span(l).start()] == ch && crate::lexeme_span(l).len() == 1
        })
    }

    fn is_kw(&self, n: &PNode, kw: &str) -> bool {
        self.text(n).eq_ignore_ascii_case(kw.as_bytes())
    }

    /// Lowercased first-terminal text for keyword dispatch: PHP keywords are
    /// case-insensitive (`IF`, `Interface`), names are not.
    fn kw(&self, n: &PNode) -> Cow<'_, [u8]> {
        let t = self.text(n);
        if t.iter().any(u8::is_ascii_uppercase) {
            Cow::Owned(t.to_ascii_lowercase())
        } else {
            Cow::Borrowed(t)
        }
    }
}

/// `zend_lex_tstring`: `<?=` is mapped to `T_ECHO` for the grammar, but its
/// original spelling is not legal when a semi-reserved token is reduced to
/// an identifier.
pub(crate) fn invalid_open_echo_identifier(ctx: &Ctx<'_>, n: &PNode) -> Option<(u32, usize)> {
    // the left-recursive statement list makes the tree as deep as the file is
    // long, so walk it with an explicit stack
    let mut stack = vec![n];
    while let Some(n) = stack.pop() {
        if ridx_if(n) == Some(zend_y::R_IDENTIFIER) && ctx.text(n) == b"<?=" {
            return Some((ctx.line_of(n), ctx.line_byte(n)));
        }
        if let Node::Nonterm { nodes, .. } = n {
            for c in nodes.iter().rev() {
                stack.push(c);
            }
        }
    }
    None
}

/// Children of a nonterminal (empty for terminals).
fn children(n: &PNode) -> &[PNode] {
    match n {
        Node::Nonterm { nodes, .. } => nodes,
        Node::Term { .. } => &[],
    }
}

fn ridx_if(n: &PNode) -> Option<u32> {
    match n {
        Node::Nonterm { ridx, .. } => Some((*ridx).into()),
        Node::Term { .. } => None,
    }
}

fn ridx(n: &PNode) -> u32 {
    match n {
        Node::Nonterm { ridx, .. } => (*ridx).into(),
        Node::Term { .. } => u32::MAX,
    }
}

// ---------------------------------------------------------------------------
// lists: right-recursion collapsed into Vec by the left-recursive productions
// ---------------------------------------------------------------------------

/// `list: list ',' item | item` -> Vec<item>, preserving order.
// ---------------------------------------------------------------------------
// entry point
// ---------------------------------------------------------------------------

pub fn program(ctx: &Ctx, tree: &PNode) -> Program {
    // start: top_statement_list
    let tsl = &children(tree)[0];
    let mut out = Vec::new();
    top_statement_list(ctx, tsl, &mut out);
    out
}

fn top_statement_list(ctx: &Ctx, n: &PNode, out: &mut Vec<Stmt>) {
    // top_statement_list / inner_statement_list:
    //   list list-continued item | <empty>
    // The item is a top_statement at file level and an inner_statement inside
    // bodies; both dispatch to the same statement/declaration forms.
    // The list is left-recursive, so the spine can be as deep as the file has
    // statements; walk it iteratively rather than recursing (zend_compile.c
    // appends statement by statement too).
    let mut spine = Vec::new();
    let mut cur = n;
    while let Node::Nonterm { nodes, .. } = cur {
        if nodes.len() != 2 {
            break;
        }
        spine.push(&nodes[1]);
        cur = &nodes[0];
    }
    for item in spine.into_iter().rev() {
        // item is a top_statement / inner_statement; dispatch on its first child
        let inner = &children(item)[0];
        if matches!(inner, Node::Term { .. }) {
            out.push(keyword_top_statement(ctx, item));
        } else if ridx(inner) == zend_y::R_STATEMENT {
            out.push(statement(ctx, inner));
        } else if ridx(inner) == zend_y::R_ATTRIBUTES {
            // attributes attributed_top_statement
            let span = ctx.span(item);
            let attrs = attributes(ctx, inner);
            let mut s = attributed_top_statement(ctx, &children(item)[1]);
            attach_attrs(attrs, &mut s);
            widen_decl_span(&mut s, span);
            out.push(s);
        } else {
            out.push(attributed_top_statement(ctx, inner));
        }
    }
}

fn attributed_top_statement(ctx: &Ctx, n: &PNode) -> Stmt {
    // `n` is the first child of a top_statement / inner_statement: either a
    // terminal (keyword-led statement) or a nonterminal wrapper.
    if matches!(n, Node::Term { .. }) {
        // A bare terminal wrapped directly (e.g. T_INLINE_HTML inside statement)
        return statement(ctx, n);
    }
    let c = children(n);
    let inner = &c[0];
    if matches!(inner, Node::Term { .. }) {
        // attributed_top_statement: T_CONST const_list ';'
        return keyword_top_statement(ctx, n);
    }
    if ridx(inner) == zend_y::R_ATTRIBUTES {
        // attributes attributed_top_statement
        let span = ctx.span(n);
        let attrs = attributes(ctx, inner);
        let mut s = attributed_top_statement(ctx, &c[1]);
        attach_attrs(attrs, &mut s);
        widen_decl_span(&mut s, span);
        return s;
    }
    if ridx(inner) == zend_y::R_ATTRIBUTED_STATEMENT {
        return attributed_statement(ctx, inner);
    }
    match ridx(inner) {
        zend_y::R_ATTRIBUTED_STATEMENT => attributed_statement(ctx, inner),
        zend_y::R_FUNCTION_DECLARATION_STATEMENT
        | zend_y::R_CLASS_DECLARATION_STATEMENT
        | zend_y::R_TRAIT_DECLARATION_STATEMENT
        | zend_y::R_INTERFACE_DECLARATION_STATEMENT
        | zend_y::R_ENUM_DECLARATION_STATEMENT => attributed_statement(ctx, n),
        _ => statement(ctx, inner),
    }
}

/// Keyword-led top-level statement: `kw` is the first terminal of `n`, whose
/// children (including the keyword) are `n`'s own children.
fn keyword_top_statement(ctx: &Ctx, n: &PNode) -> Stmt {
    let line = ctx.line_of(n);
    let span = ctx.span(n);
    let c = children(n);
    let kw = ctx.kw(&c[0]);
    match kw.as_ref() {
        b"const" => {
            // T_CONST const_list ';'
            stmt(StmtKind::Const(const_list(ctx, &c[1])), line, span)
        }
        b"use" => {
            // T_USE mixed_group_use_declaration ';'
            //   | T_USE use_type group_use_declaration ';'
            //   | T_USE use_declarations ';'
            //   | T_USE use_type use_declarations ';'
            let (kind, decls) = match ridx(&c[1]) {
                zend_y::R_MIXED_GROUP_USE_DECLARATION => (None, group_use(ctx, &c[1])),
                zend_y::R_GROUP_USE_DECLARATION => (None, group_use(ctx, &c[1])),
                zend_y::R_USE_TYPE => {
                    let kind = Some(use_type_kind(ctx, &c[1]));
                    // `T_USE use_type group_use_declaration ';'` or
                    // `T_USE use_type use_declarations ';'`
                    match ridx(&c[2]) {
                        zend_y::R_GROUP_USE_DECLARATION => (kind, group_use(ctx, &c[2])),
                        _ => (kind, plain_use(ctx, &c[2])),
                    }
                }
                _ => (None, plain_use(ctx, &c[1])),
            };
            stmt(StmtKind::Use(apply_use_kind(decls, kind)), line, span)
        }
        b"namespace" => {
            // T_NAMESPACE namespace_declaration_name ';'
            // T_NAMESPACE namespace_declaration_name '{' top_statement_list '}'
            // T_NAMESPACE '{' top_statement_list '}'
            let name = c
                .get(1)
                .filter(|x| ridx_if(x) == Some(zend_y::R_NAMESPACE_DECLARATION_NAME))
                .map(|nd| name_from_tok(ctx, &children(nd)[0]));
            if c.len() == 3 {
                stmt(StmtKind::Namespace { name, body: None }, line, span)
            } else {
                let body_idx = if name.is_some() { 3 } else { 2 };
                let mut body = Vec::new();
                top_statement_list(ctx, &c[body_idx], &mut body);
                stmt(
                    StmtKind::Namespace {
                        name,
                        body: Some(body),
                    },
                    line,
                    span,
                )
            }
        }
        b"__halt_compiler" => halt_compiler(ctx, n, line),
        _ if kw.eq_ignore_ascii_case(b"__halt_compiler") => halt_compiler(ctx, n, line),
        _ => statement(ctx, n),
    }
}

/// `T_HALT_COMPILER '(' ')' ';'`: `__COMPILER_HALT_OFFSET__` is
/// `zend_get_scanned_file_offset()`, the cursor right after `();`.
fn halt_compiler(ctx: &Ctx, n: &PNode, line: u32) -> Stmt {
    let start = ctx.line_byte(n);
    let end = ctx
        .tokens
        .iter()
        .filter(|t| t.start >= start)
        .take(4)
        .find(|t| t.text(ctx.src) == b";")
        .map(|t| t.end)
        .or_else(|| first_tok(n).map(|l| crate::lexeme_span(l).end()))
        .unwrap_or(start);
    stmt(StmtKind::HaltCompiler(end), line, ctx.span(n))
}

/// use_declarations: use_declaration (',')...
fn plain_use(ctx: &Ctx, n: &PNode) -> Vec<RawUse> {
    // use_declarations: use_declarations ',' use_declaration | use_declaration
    comma_list(ctx, n, |ctx, u| {
        // use_declaration: legacy_namespace_name | legacy_namespace_name T_AS T_STRING
        let uc = children(u);
        let name = name_from_use(ctx, &uc[0]);
        let alias = uc.len().eq(&3).then(|| ctx.text(&uc[2]).to_vec());
        (None, name, alias, ctx.span(u))
    })
}

/// mixed_group_use_declaration / group_use_declaration bodies.
fn group_use(ctx: &Ctx, n: &PNode) -> Vec<RawUse> {
    // legacy_namespace_name T_NS_SEPARATOR '{' ... '}' — the prefix
    let c = children(n);
    let prefix = name_from_use(ctx, &c[0]);
    // find the inline/unprefixed declarations list
    let list = c.iter().find_map(|x| match ridx_if(x) {
        Some(r @ (zend_y::R_INLINE_USE_DECLARATIONS | zend_y::R_UNPREFIXED_USE_DECLARATIONS)) => {
            Some((r, x))
        }
        _ => None,
    });
    // `unprefixed_use_declarations` holds `unprefixed_use_declaration`s (no
    // per-item `use_type`); `inline_use_declarations` may carry one. Both go
    // through `inline_use`, which handles either shape.
    let mut items = match list {
        Some((_, l)) => comma_list(ctx, l, |ctx, u| inline_use(ctx, u)),
        None => Vec::new(),
    };
    for u in &mut items {
        let mut text = prefix.text.clone();
        text.push(b'\\');
        text.extend(u.1.text.iter().copied());
        // `zend_compile_group_use` builds `\\\\<prefix>\\\\<name>` on top of the
        // lexeme values: a fully-qualified prefix keeps its leading separator
        u.1 = Name {
            kind: match prefix.kind {
                NameKind::FullyQualified => NameKind::FullyQualified,
                _ => NameKind::Unqualified,
            },
            text,
            // the written span is only the item text: the prefix was not written here
            span: u.1.span,
        };
    }
    items
}

/// inline_use_declaration: unprefixed_use_declaration | use_type unprefixed_use_declaration
///
/// GenericParseTree collapses a single-child production, so `n` is either the
/// `inline_use_declaration` node itself or the bare `unprefixed_use_declaration`
/// it wraps.
fn inline_use(ctx: &Ctx, n: &PNode) -> RawUse {
    let c = children(n);
    if ridx_if(n) == Some(zend_y::R_INLINE_USE_DECLARATION)
        && ridx_if(&c[0]) == Some(zend_y::R_USE_TYPE)
    {
        let kind = use_type_kind(ctx, &c[0]);
        let u = unprefixed_use(ctx, &c[1]);
        (Some(kind), u.1, u.2, u.3)
    } else if ridx_if(n) == Some(zend_y::R_INLINE_USE_DECLARATION) {
        unprefixed_use(ctx, &c[0])
    } else {
        unprefixed_use(ctx, n)
    }
}

fn use_type_kind(ctx: &Ctx, n: &PNode) -> UseKind {
    match ctx.kw(n).as_ref() {
        b"function" => UseKind::Function,
        b"const" => UseKind::Const,
        _ => UseKind::Class,
    }
}

fn unprefixed_use(ctx: &Ctx, n: &PNode) -> RawUse {
    // unprefixed_use_declaration: namespace_name | namespace_name T_AS T_STRING
    let c = children(n);
    let name = name_from_use(ctx, &c[0]);
    let alias = (c.len() == 3).then(|| ctx.text(&c[2]).to_vec());
    (None, name, alias, ctx.span(n))
}

fn name_from_use(ctx: &Ctx, n: &PNode) -> Name {
    // legacy_namespace_name: namespace_name | T_NAME_FULLY_QUALIFIED ; namespace_name: T_STRING | T_NAME_QUALIFIED
    let t = ctx.text(n);
    let span = ctx.span(n);
    if t.starts_with(b"\\") {
        // `RETURN_TOKEN_WITH_STR(T_NAME_FULLY_QUALIFIED, 1)`: the lexeme value
        // drops the leading separator
        Name {
            kind: NameKind::FullyQualified,
            text: t[1..].to_vec(),
            span,
        }
    } else {
        Name {
            kind: NameKind::Unqualified,
            text: t.to_vec(),
            span,
        }
    }
}

type RawUse = (Option<UseKind>, Name, Option<Bytes>, Span);

fn apply_use_kind(items: Vec<RawUse>, kind: Option<UseKind>) -> Vec<UseItem> {
    items
        .into_iter()
        .map(|(k, name, alias, span)| {
            let name_span = name.span;
            UseItem {
                kind: k.or(kind).unwrap_or(UseKind::Class),
                name,
                alias,
                name_span,
                span,
            }
        })
        .collect()
}

fn attributed_statement(ctx: &Ctx, n: &PNode) -> Stmt {
    // attributed_statement: function/class/trait/interface/enum declaration
    let inner = &children(n)[0];
    let line = ctx.line_of(inner);
    let kind = match ridx(inner) {
        zend_y::R_FUNCTION_DECLARATION_STATEMENT => StmtKind::Function(function_decl(ctx, inner)),
        zend_y::R_CLASS_DECLARATION_STATEMENT
        | zend_y::R_TRAIT_DECLARATION_STATEMENT
        | zend_y::R_INTERFACE_DECLARATION_STATEMENT
        | zend_y::R_ENUM_DECLARATION_STATEMENT => StmtKind::Class(class_decl(ctx, inner)),
        _ => panic!("unexpected attributed_statement child"),
    };
    stmt(kind, line, ctx.span(n))
}

fn attach_attrs(attrs: Vec<Attribute>, s: &mut Stmt) {
    match &mut s.kind {
        StmtKind::Function(f) => f.attrs = attrs,
        StmtKind::Class(c) => c.attrs = attrs,
        // `zend_compile_const_decl`: one attribute list for the declaration
        StmtKind::Const(items) => {
            for it in items {
                it.attrs = attrs.clone();
            }
        }
        _ => {}
    }
}

/// Attributes are attached after the declaration is built, so extend its span
/// back over the wrapper that holds them.
fn widen_decl_span(s: &mut Stmt, span: Span) {
    s.span = span;
    match &mut s.kind {
        StmtKind::Function(f) => f.span = span,
        StmtKind::Class(c) => c.span = span,
        StmtKind::Const(items) => {
            for it in items {
                it.span.start = span.start;
            }
        }
        _ => {}
    }
}

fn widen_member_span(m: &mut Member, span: Span) {
    match m {
        Member::Method(m) => m.span.start = span.start,
        Member::Properties { props, .. } => {
            for p in props {
                p.span.start = span.start;
            }
        }
        Member::Consts { consts, .. } => {
            for c in consts {
                c.span.start = span.start;
            }
        }
        Member::EnumCase { span: s, .. } => s.start = span.start,
        Member::UseTrait { .. } => {}
    }
}

fn attributes(ctx: &Ctx, n: &PNode) -> Vec<Attribute> {
    // attributes: attribute | attributes attribute (left-recursive)
    let mut out = Vec::new();
    attributes_rec(ctx, n, &mut out);
    out
}

fn attributes_rec(ctx: &Ctx, n: &PNode, out: &mut Vec<Attribute>) {
    let c = children(n);
    if c.len() == 2 {
        attributes_rec(ctx, &c[0], out);
    }
    out.extend(attribute(ctx, c.last().unwrap()));
}

/// All attributes in one `#[...]` group (comma-separated declarations).
fn attribute(ctx: &Ctx, n: &PNode) -> Vec<Attribute> {
    // attribute: T_ATTRIBUTE backup_doc_comment attribute_group possible_comma ']'
    let group = &children(n)[2];
    group_decls(ctx, group)
        .into_iter()
        .map(|d| attribute_decl_into(ctx, d, None))
        .collect()
}

/// Flatten the left-recursive attribute_group into its attribute_decl nodes.
fn group_decls<'a>(ctx: &Ctx, n: &'a PNode) -> Vec<&'a PNode> {
    let c = children(n);
    match c.len() {
        1 => {
            // base production: the group's single child is the decl itself
            if ridx(&c[0]) == zend_y::R_ATTRIBUTE_DECL {
                vec![&c[0]]
            } else {
                vec![n]
            }
        }
        3 => {
            // group ',' decl
            let mut out = group_decls(ctx, &c[0]);
            out.push(&c[2]);
            out
        }
        _ => vec![n],
    }
}

/// attribute_decl: class_name | class_name argument_list
fn attribute_decl_into(ctx: &Ctx, n: &PNode, base: Option<Attribute>) -> Attribute {
    let c = children(n);
    let name = name_from_class_name(ctx, &c[0]);
    match base {
        Some(a) if c.len() == 1 => a, // group continuation — unreachable this way
        _ => {
            let (args, fcc) = if c.len() == 2 {
                match argument_list_node(ctx, &c[1]) {
                    Some(v) => (v, false),
                    None => (Vec::new(), true),
                }
            } else {
                (Vec::new(), false)
            };
            Attribute {
                name,
                args,
                fcc,
                line: ctx.line_of(n),
                span: ctx.span(n),
            }
        }
    }
}

fn name_from_class_name(ctx: &Ctx, n: &PNode) -> Name {
    // class_name: T_STATIC | name
    let c = children(n);
    if c.is_empty() {
        return Name {
            kind: NameKind::Unqualified,
            text: Vec::new(),
            span: Span::default(),
        };
    }
    if matches!(c[0], Node::Term { .. }) {
        // `static` as class name (late static binding)
        return Name {
            kind: NameKind::Unqualified,
            text: ctx.text(&c[0]).to_vec(),
            span: ctx.span(&c[0]),
        };
    }
    name_from_tok(ctx, &c[0])
}

fn name_from_tok(ctx: &Ctx, n: &PNode) -> Name {
    // name: T_STRING | T_NAME_QUALIFIED | T_NAME_FULLY_QUALIFIED | T_NAME_RELATIVE
    let t = ctx.text(n);
    let span = ctx.span(n);
    if t.starts_with(b"\\") {
        Name {
            kind: NameKind::FullyQualified,
            text: t[1..].to_vec(),
            span,
        }
    } else if t.starts_with(b"namespace\\") {
        Name {
            kind: NameKind::Relative,
            text: t["namespace\\".len()..].to_vec(),
            span,
        }
    } else {
        Name {
            kind: NameKind::Unqualified,
            text: t.to_vec(),
            span,
        }
    }
}

// ... to be continued (lists, statements, expressions)

// ---------------------------------------------------------------------------
// comma lists (various left-recursive list rules; children = [list, ',', item])
// ---------------------------------------------------------------------------

fn comma_list<T>(ctx: &Ctx, n: &PNode, f: impl Fn(&Ctx, &PNode) -> T + Copy) -> Vec<T> {
    // the list is left-recursive, so collect the spine iteratively: a call
    // with 65520 arguments would otherwise recurse that deep
    let mut items: Vec<&PNode> = Vec::new();
    let mut cur = n;
    loop {
        let c = children(cur);
        if c.len() != 3 {
            break;
        }
        items.push(&c[2]);
        cur = &c[0];
    }
    let mut out = Vec::with_capacity(items.len() + 1);
    let c = children(cur);
    if c.len() == 1 {
        // base production `item` — the single child is the item itself
        out.push(f(ctx, &c[0]));
    } else {
        out.push(f(ctx, cur));
    }
    for it in items.iter().rev() {
        out.push(f(ctx, it));
    }
    out
}

/// `const_list: const_list ',' const_decl | const_decl`
fn const_list(ctx: &Ctx, n: &PNode) -> Vec<ConstItem> {
    comma_list(ctx, n, |ctx, c| {
        // const_decl: T_STRING '=' expr backup_doc_comment
        let cc = children(c);
        ConstItem {
            name: ctx.text(&cc[0]).to_vec(),
            value: expr_node(ctx, &cc[2]),
            attrs: Vec::new(),
            name_span: ctx.span(&cc[0]),
            span: ctx.span(c),
        }
    })
}

// ---------------------------------------------------------------------------
// statements
// ---------------------------------------------------------------------------

fn statement(ctx: &Ctx, n: &PNode) -> Stmt {
    let c = children(n);
    let line = ctx.line_of(n);
    let span = ctx.span(n);
    if c.is_empty() {
        return stmt(StmtKind::Nop, line, Span::default());
    }
    let kind = match ctx.kw(&c[0]).as_ref() {
        b"{" => {
            // '{' inner_statement_list '}'
            let mut body = Vec::new();
            top_statement_list(ctx, &c[1], &mut body);
            StmtKind::Block(body)
        }
        b"if" => {
            // alt syntax `if (...): ... endif;` is a different nonterminal
            if ridx(&c[0]) == zend_y::R_ALT_IF_STMT {
                return alt_if_stmt(ctx, &c[0]);
            }
            return if_stmt(ctx, &c[0]);
        }
        b"while" => {
            // T_WHILE '(' expr ')' while_statement
            let cond = expr_node(ctx, &c[2]);
            let body = loop_body(ctx, &c[4], zend_y::R_WHILE_STATEMENT, b"endwhile");
            StmtKind::While(cond, body)
        }
        b"do" => {
            // T_DO statement T_WHILE '(' expr ')' ';'
            let body = body_stmts(ctx, &c[1]);
            let cond = expr_node(ctx, &c[4]);
            StmtKind::DoWhile(body, cond)
        }
        b"for" => {
            // T_FOR '(' for_exprs ';' for_cond_exprs ';' for_exprs ')' for_statement
            let init = for_exprs(ctx, &c[2]);
            let cond = for_cond_exprs(ctx, &c[4]);
            let step = for_exprs(ctx, &c[6]);
            let body = loop_body(ctx, &c[8], zend_y::R_FOR_STATEMENT, b"endfor");
            StmtKind::For {
                init,
                cond,
                step,
                body,
            }
        }
        b"switch" => {
            // T_SWITCH '(' expr ')' switch_case_list
            let subject = expr_node(ctx, &c[2]);
            let cases = switch_case_list(ctx, &c[4]);
            StmtKind::Switch(subject, cases)
        }
        b"break" => {
            // T_BREAK optional_expr ';'
            StmtKind::Break(optional_expr(ctx, &c[1]))
        }
        b"continue" => StmtKind::Continue(optional_expr(ctx, &c[1])),
        b"return" => StmtKind::Return(optional_expr(ctx, &c[1])),
        b"global" => {
            // T_GLOBAL global_var_list ';'
            let vars = comma_list(ctx, &c[1], |ctx, g| {
                // global_var: simple_variable
                expr_from_simple_variable(ctx, &children(g)[0])
            });
            StmtKind::Global(vars)
        }
        b"static" if ridx(&c[1]) == zend_y::R_STATIC_VAR_LIST => {
            // T_STATIC static_var_list ';'
            let vars = comma_list(ctx, &c[1], |ctx, sv| {
                // static_var: T_VARIABLE | T_VARIABLE '=' expr
                let sc = children(sv);
                StaticVar {
                    name: var_name(ctx, &sc[0]),
                    init: (sc.len() == 3).then(|| expr_node(ctx, &sc[2])),
                    name_span: ctx.span(&sc[0]),
                    span: ctx.span(sv),
                }
            });
            StmtKind::Static(vars)
        }
        b"echo" => {
            // T_ECHO echo_expr_list ';'
            let exprs = comma_list(ctx, &c[1], |ctx, e| expr_node(ctx, &children(e)[0]));
            StmtKind::Echo(exprs)
        }
        b"<?=" => {
            // T_OPEN_TAG_WITH_ECHO (lexed as T_ECHO) echo_expr_list T_CLOSE_TAG
            let exprs = comma_list(ctx, &c[1], |ctx, e| expr_node(ctx, &children(e)[0]));
            StmtKind::Echo(exprs)
        }
        b"unset" => {
            // T_UNSET '(' unset_variables possible_comma ')' ';'
            let vars = unset_variables(ctx, &c[2]);
            StmtKind::Unset(vars)
        }
        b"foreach" => {
            // T_FOREACH '(' expr T_AS foreach_variable [T_DOUBLE_ARROW foreach_variable] ')' foreach_statement
            let subject = expr_node(ctx, &c[2]);
            let (key, key_by_ref, value, by_ref) = if c.len() == 9 {
                let (k, kr) = foreach_variable(ctx, &c[4]);
                let (v, vr) = foreach_variable(ctx, &c[6]);
                (Some(k), kr, v, vr)
            } else {
                let (v, vr) = foreach_variable(ctx, &c[4]);
                (None, false, v, vr)
            };
            let body = loop_body(
                ctx,
                c.last().unwrap(),
                zend_y::R_FOREACH_STATEMENT,
                b"endforeach",
            );
            StmtKind::Foreach {
                subject,
                key,
                key_by_ref,
                value,
                by_ref,
                body,
            }
        }
        b"declare" => {
            // T_DECLARE '(' const_list ')' declare_statement
            let directives = const_list(ctx, &c[2]);
            let body = declare_body(ctx, &c[4]);
            StmtKind::Declare(directives, body)
        }
        b"try" => {
            // T_TRY '{' inner_statement_list '}' catch_list finally_statement
            let mut body = Vec::new();
            top_statement_list(ctx, &c[2], &mut body);
            let mut catches = Vec::new();
            let mut finally_body = None;
            for x in &c[4..] {
                match ridx(x) {
                    zend_y::R_CATCH_LIST => catch_list(ctx, x, &mut catches),
                    zend_y::R_FINALLY_STATEMENT if !children(x).is_empty() => {
                        // T_FINALLY '{' inner_statement_list '}'
                        let mut fb = Vec::new();
                        top_statement_list(ctx, &children(x)[2], &mut fb);
                        finally_body = Some(fb);
                    }
                    _ => {}
                }
            }
            StmtKind::Try {
                body,
                catches,
                finally: finally_body,
            }
        }
        b"goto" => {
            // T_GOTO T_STRING ';'
            StmtKind::Goto(ctx.text(&c[1]).to_vec())
        }
        // T_HALT_COMPILER '(' ')' ';'
        b"__halt_compiler" => halt_compiler(ctx, n, line).kind,
        _ if ridx(&c[0]) == zend_y::R_IF_STMT => return if_stmt(ctx, &c[0]),
        _ if ridx(&c[0]) == zend_y::R_ALT_IF_STMT => return alt_if_stmt(ctx, &c[0]),
        _ if ridx(&c[0]) == zend_y::R_EXPR => {
            // expr ';'
            StmtKind::Expr(expr_node(ctx, &c[0]))
        }
        _ if ridx(&c[0]) == zend_y::R_STATEMENT && c.len() == 4 && ctx.is_tok(&c[1], b':') => {
            // T_STRING ':' label
            StmtKind::Label(ctx.text(&c[0]).to_vec())
        }
        _ if c.len() == 2 && ctx.is_tok(&c[1], b':') && ridx(&c[0]) == zend_y::R_IDENTIFIER => {
            StmtKind::Label(ctx.text(&c[0]).to_vec())
        }
        _ if is_void_cast_stmt(ctx, c) => {
            // T_VOID_CAST expr ';' — the cast's span excludes the `;`
            let span = ctx.span_from(&c[0], &c[1]);
            return stmt(
                StmtKind::Expr(expr(
                    ExprKind::VoidCast(boxed(expr_node(ctx, &c[1]))),
                    line,
                    span,
                )),
                line,
                span,
            );
        }
        _ if c.len() == 1 => {
            // statement: expr ';' | expr reached via single non-expr child is invalid;
            // T_INLINE_HTML comes here as a terminal child. The close tag maps
            // to the ';' terminal but keeps its `?>` text.
            let t = ctx.text(&c[0]);
            // the close tag maps to the ';' terminal; its text is `?>`
            // plus the swallowed trailing newline
            if t == b";" || t.starts_with(b"?>") {
                StmtKind::Nop
            } else {
                StmtKind::InlineHtml(t.to_vec())
            }
        }
        _ => {
            // expr ';' / label / inline-html / ';'
            match c.len() {
                1 if matches!(c[0], Node::Term { .. }) => {
                    let t = ctx.tok_text(&c[0]);
                    if t == b";" || t.starts_with(b"?>") {
                        StmtKind::Nop
                    } else {
                        // T_INLINE_HTML
                        StmtKind::InlineHtml(t.to_vec())
                    }
                }
                2 if matches!(c[0], Node::Term { .. }) && ctx.is_tok(&c[1], b':') => {
                    // T_STRING ':' label
                    StmtKind::Label(ctx.tok_text(&c[0]).to_vec())
                }
                2 => {
                    // expr ';' / expr '?>'
                    StmtKind::Expr(expr_node(ctx, &c[0]))
                }
                _ => panic!("unhandled statement shape"),
            }
        }
    };
    stmt(kind, line, span)
}

fn is_void_cast_stmt(ctx: &Ctx, c: &[PNode]) -> bool {
    ctx.text(c.first().unwrap()).eq_ignore_ascii_case(b"(void)")
}

/// Helper used to mark rule constants not generated (placeholder removed below).
fn var_name(ctx: &Ctx, n: &PNode) -> Bytes {
    let t = ctx.text(n);
    t.strip_prefix(b"$").unwrap_or(t).to_vec()
}

fn optional_expr(ctx: &Ctx, n: &PNode) -> Option<Expr> {
    // optional_expr: <empty> | expr
    let c = children(n);
    if c.is_empty() {
        return None;
    }
    (ridx(&c[0]) == zend_y::R_EXPR).then(|| expr_node(ctx, &c[0]))
}

/// for_exprs: <empty> | non_empty_for_exprs — a list of expr / void-cast items.
fn for_exprs(ctx: &Ctx, n: &PNode) -> Vec<Expr> {
    // for_cond_exprs hands over the `non_empty_for_exprs` node directly, so
    // accept either wrapper and parse the list node itself.
    let c = children(n);
    if c.is_empty() {
        return Vec::new();
    }
    let list = if ridx(n) == zend_y::R_NON_EMPTY_FOR_EXPRS {
        n
    } else {
        &c[0]
    };
    let mut out = Vec::new();
    for_items(ctx, list, &mut out);
    out
}

/// `non_empty_for_exprs`: the left-recursive list of for-loop exprs.
fn for_items(ctx: &Ctx, n: &PNode, out: &mut Vec<Expr>) {
    let c = children(n);
    match c.len() {
        // non_empty_for_exprs ',' expr
        3 => {
            for_items(ctx, &c[0], out);
            out.push(expr_node(ctx, &c[2]));
        }
        // non_empty_for_exprs ',' T_VOID_CAST expr
        4 => {
            for_items(ctx, &c[0], out);
            let line = ctx.line_of(&c[2]);
            let span = ctx.span_from(&c[2], &c[3]);
            out.push(expr(
                ExprKind::VoidCast(boxed(expr_node(ctx, &c[3]))),
                line,
                span,
            ));
        }
        // T_VOID_CAST expr
        2 => {
            let line = ctx.line_of(&c[0]);
            out.push(expr(
                ExprKind::VoidCast(boxed(expr_node(ctx, &c[1]))),
                line,
                ctx.span(n),
            ));
        }
        // expr
        _ => out.push(expr_node(ctx, &c[0])),
    }
}

/// for_cond_exprs: <empty> | non_empty_for_exprs ',' expr | expr
fn for_cond_exprs(ctx: &Ctx, n: &PNode) -> Vec<Expr> {
    // for_cond_exprs: <empty> | non_empty_for_exprs ',' expr | expr
    let c = children(n);
    if c.is_empty() {
        return Vec::new();
    }
    if c.len() == 3 {
        let mut out = for_exprs(ctx, &c[0]);
        out.push(expr_node(ctx, &c[2]));
        out
    } else {
        // single expr
        vec![expr_node(ctx, &c[0])]
    }
}

fn unset_variables(ctx: &Ctx, n: &PNode) -> Vec<Expr> {
    // unset_variables: unset_variable ',' ... ; unset_variable: variable
    comma_list(ctx, n, |ctx, u| expr_from_variable(ctx, &children(u)[0]))
}

fn isset_variables(ctx: &Ctx, n: &PNode) -> Vec<Expr> {
    // isset_variables: isset_variable ',' ... ; isset_variable: expr
    comma_list(ctx, n, |ctx, u| {
        let uc = children(u);
        if uc.len() == 1 {
            expr_node(ctx, &uc[0])
        } else {
            expr_node(ctx, u)
        }
    })
}

fn foreach_variable(ctx: &Ctx, n: &PNode) -> (Expr, bool) {
    // foreach_variable: variable | ampersand variable | T_LIST(...) | [...]
    let c = children(n);
    match ridx(&c[0]) {
        zend_y::R_VARIABLE => (expr_from_variable(ctx, &c[0]), false),
        zend_y::R_AMPERSAND => (expr_from_variable(ctx, &c[1]), true),
        _ => {
            // T_LIST '(' array_pair_list ')' | '[' array_pair_list ']'
            let (syntax, list) = if ctx.is_kw(&c[0], "list") {
                (ArraySyntax::List, &c[2])
            } else {
                (ArraySyntax::Short, &c[1])
            };
            let items = array_pair_list(ctx, list);
            (
                expr(
                    ExprKind::Array(syntax, items),
                    ctx.line_of(&c[0]),
                    ctx.span(n),
                ),
                false,
            )
        }
    }
}

/// Loop bodies: `statement` or `':' inner_statement_list T_ENDxxx ';'`.
fn loop_body(ctx: &Ctx, n: &PNode, _alt_ridx: u32, _kw: &[u8]) -> Vec<Stmt> {
    let c = children(n);
    if c.len() == 1 {
        body_stmts(ctx, &c[0])
    } else {
        let mut out = Vec::new();
        top_statement_list(ctx, &c[1], &mut out);
        out
    }
}

fn body_stmts(ctx: &Ctx, s: &PNode) -> Vec<Stmt> {
    // a statement used as a body: '{ ... }' flattens, ';' is empty
    let Stmt { kind, line, span } = statement(ctx, s);
    match kind {
        StmtKind::Block(v) => v,
        StmtKind::Nop => vec![],
        other => vec![stmt(other, line, span)],
    }
}

fn switch_case_list(ctx: &Ctx, n: &PNode) -> Vec<SwitchCase> {
    // switch_case_list: '{' case_list '}' | '{' ';' case_list '}' | ':' case_list T_ENDSWITCH ';' | ':' ';' case_list T_ENDSWITCH ';'
    let c = children(n);
    let cl = c.iter().find(|x| ridx(x) == zend_y::R_CASE_LIST).unwrap();
    let mut out = Vec::new();
    case_list(ctx, cl, &mut out);
    out
}

fn case_list(ctx: &Ctx, n: &PNode, out: &mut Vec<SwitchCase>) {
    // case_list: <empty> | case_list T_CASE expr ':'/';' inner_statement_list | case_list T_DEFAULT ...
    let c = children(n);
    if c.is_empty() {
        return;
    }
    case_list(ctx, &c[0], out);
    // `case_list T_CASE expr separator inner_statement_list`: the separator is
    // c[3] (a terminal) for both `:` and `;`
    let sep_is_semicolon =
        matches!(c.get(3), Some(Node::Term { .. })) && ctx.tok_text(c.get(3).unwrap()).eq(b";");
    // `case_list T_DEFAULT separator inner_statement_list` (3 children)
    let semicolon = if c.len() == 5 {
        sep_is_semicolon
    } else {
        c.len() == 4
            && matches!(c.get(2), Some(Node::Term { .. }))
            && ctx.tok_text(c.get(2).unwrap()).eq(b";")
    };
    let line = ctx.line_of(&c[1]);
    let mut body = Vec::new();
    top_statement_list(ctx, c.last().unwrap(), &mut body);
    if ctx.is_kw(&c[1], "case") {
        out.push(SwitchCase {
            cond: Some(expr_node(ctx, &c[2])),
            body,
            semicolon,
            line,
        });
    } else {
        out.push(SwitchCase {
            cond: None,
            body,
            semicolon,
            line,
        });
    }
}

fn declare_body(ctx: &Ctx, n: &PNode) -> Option<Vec<Stmt>> {
    // declare_statement: statement | ':' inner_statement_list T_ENDDECLARE ';'
    let c = children(n);
    if c.len() == 1 {
        let Stmt { kind, line, span } = statement(ctx, &c[0]);
        match kind {
            StmtKind::Nop => None,
            StmtKind::Block(v) => Some(v),
            other => Some(vec![stmt(other, line, span)]),
        }
    } else {
        let mut out = Vec::new();
        top_statement_list(ctx, &c[1], &mut out);
        Some(out)
    }
}

fn catch_list(ctx: &Ctx, n: &PNode, out: &mut Vec<CatchClause>) {
    // catch_list: <empty> | catch_list T_CATCH '(' catch_name_list optional_variable ')' '{' inner_statement_list '}'
    let c = children(n);
    if c.is_empty() {
        return;
    }
    if c.len() == 9 {
        catch_list(ctx, &c[0], out);
    }
    let (name_list, var, body_list) = if c.len() == 9 {
        (&c[3], &c[4], &c[7])
    } else {
        (&c[2], &c[3], &c[6])
    };
    let types = catch_name_list(ctx, name_list);
    let mut name_span = Span::default();
    let var = children(var).first().and_then(|v| {
        // optional_variable: <empty> | T_VARIABLE
        match v {
            Node::Term { .. } if ctx.tok_text(v)[0] == b'$' => {
                name_span = ctx.span(v);
                Some(var_name(ctx, v))
            }
            _ => None,
        }
    });
    let mut body = Vec::new();
    top_statement_list(ctx, body_list, &mut body);
    // the individual clause starts at `catch`, not at the first catch of the list
    let clause_start = if c.len() == 9 { &c[1] } else { &c[0] };
    out.push(CatchClause {
        types,
        var,
        body,
        // the `catch` keyword's line (zend_compile_try's catch_ast->lineno)
        line: ctx.line_of(n),
        name_span,
        span: ctx.span_from(clause_start, c.last().unwrap()),
    });
}

fn catch_name_list(ctx: &Ctx, n: &PNode) -> Vec<Name> {
    comma_list(ctx, n, |ctx, c| name_from_class_name(ctx, c))
}

// if_stmt: if_stmt_without_else %prec T_NOELSE | if_stmt_without_else T_ELSE statement
// if_stmt_without_else: T_IF '(' expr ')' statement | if_stmt_without_else T_ELSEIF '(' expr ')' statement
fn if_stmt(ctx: &Ctx, n: &PNode) -> Stmt {
    let c = children(n);
    let inner = &c[0]; // if_stmt_without_else
    let (branches, else_body) = if_stmt_without_else(ctx, inner);
    let else_body = if c.len() == 3 {
        Some(body_stmts(ctx, &c[2]))
    } else {
        else_body
    };
    let line = branches.first().map_or(0, |b| line_of_expr(&b.cond));
    stmt(
        StmtKind::If {
            branches,
            else_body,
        },
        line,
        ctx.span(n),
    )
}

fn if_stmt_without_else(ctx: &Ctx, n: &PNode) -> (Vec<IfBranch>, Option<Vec<Stmt>>) {
    let c = children(n);
    // base: T_IF '(' expr ')' statement — the first child is a terminal
    if matches!(c[0], Node::Term { .. }) {
        (
            vec![IfBranch {
                cond: expr_node(ctx, &c[2]),
                body: body_stmts(ctx, &c[4]),
            }],
            None,
        )
    } else {
        // if_stmt_without_else T_ELSEIF '(' expr ')' statement
        let (mut branches, else_body) = if_stmt_without_else(ctx, &c[0]);
        branches.push(IfBranch {
            cond: expr_node(ctx, &c[3]),
            body: body_stmts(ctx, &c[5]),
        });
        (branches, else_body)
    }
}

fn line_of_expr(e: &Expr) -> u32 {
    e.line
}

// alt_if_stmt: alt_if_stmt_without_else T_ENDIF ';'
//            | alt_if_stmt_without_else T_ELSE ':' inner_statement_list T_ENDIF ';'
fn alt_if_stmt(ctx: &Ctx, n: &PNode) -> Stmt {
    let c = children(n);
    let (branches, _) = alt_if_stmt_without_else(ctx, &c[0]);
    let else_body = if c.len() == 3 {
        None
    } else {
        let mut out = Vec::new();
        top_statement_list(ctx, &c[3], &mut out);
        Some(out)
    };
    let line = branches.first().map_or(0, |b| b.cond.line);
    stmt(
        StmtKind::If {
            branches,
            else_body,
        },
        line,
        ctx.span(n),
    )
}

fn alt_if_stmt_without_else(ctx: &Ctx, n: &PNode) -> (Vec<IfBranch>, Option<Vec<Stmt>>) {
    let c = children(n);
    if matches!(c[0], Node::Term { .. }) {
        // T_IF '(' expr ')' ':' inner_statement_list
        let mut body = Vec::new();
        top_statement_list(ctx, &c[5], &mut body);
        (
            vec![IfBranch {
                cond: expr_node(ctx, &c[2]),
                body,
            }],
            None,
        )
    } else {
        let (mut branches, else_body) = alt_if_stmt_without_else(ctx, &c[0]);
        let mut body = Vec::new();
        top_statement_list(ctx, &c[5], &mut body);
        branches.push(IfBranch {
            cond: expr_node(ctx, &c[3]),
            body,
        });
        (branches, else_body)
    }
}

// ---------------------------------------------------------------------------
// declarations
// ---------------------------------------------------------------------------

fn function_decl(ctx: &Ctx, n: &PNode) -> FuncDecl {
    // function_declaration_statement:
    //   function returns_ref function_name backup_doc_comment '(' parameter_list ')' return_type backup_fn_flags '{' inner_statement_list '}' backup_fn_flags
    let c = children(n);
    let by_ref = returns_ref(ctx, &c[1]);
    let name = ctx.text(&c[2]).to_vec();
    let doc_span = ctx.doc_span_before(ctx.line_byte(n), false);
    let doc = doc_span.map(|span| ctx.src[span.start as usize..span.end as usize].to_vec());
    let params = parameter_list(ctx, &c[5]);
    let return_type = return_type(ctx, &c[7]);
    let mut body = Vec::new();
    top_statement_list(ctx, &c[10], &mut body);
    FuncDecl {
        attrs: Vec::new(),
        doc,
        doc_span,
        by_ref,
        name,
        params,
        return_type,
        body,
        end_line: ctx.end_line_of(n),
        name_span: ctx.span(&c[2]),
        span: ctx.span(n),
    }
}

fn returns_ref(_ctx: &Ctx, n: &PNode) -> bool {
    // returns_ref: <empty> | ampersand
    !children(n).is_empty()
}

fn parameter_list(ctx: &Ctx, n: &PNode) -> Vec<Param> {
    // parameter_list: non_empty_parameter_list possible_comma | <empty>
    let c = children(n);
    if c.is_empty() {
        return Vec::new();
    }
    non_empty_parameter_list(ctx, &c[0])
}

fn non_empty_parameter_list(ctx: &Ctx, n: &PNode) -> Vec<Param> {
    comma_list(ctx, n, attributed_parameter)
}

fn attributed_parameter(ctx: &Ctx, n: &PNode) -> Param {
    // attributed_parameter: attributes parameter | parameter
    let c = children(n);
    if ridx(&c[0]) == zend_y::R_ATTRIBUTES {
        let mut p = parameter(ctx, &c[1]);
        p.attrs = attributes(ctx, &c[0]);
        p.span = ctx.span(n);
        p
    } else {
        parameter(ctx, &c[0])
    }
}

fn parameter(ctx: &Ctx, n: &PNode) -> Param {
    // parameter: optional_cpp_modifiers optional_type_without_static is_reference is_variadic
    //           T_VARIABLE backup_doc_comment [ '=' expr ] optional_property_hook_list
    let c = children(n);
    let mut modifiers = Modifiers::default();
    if !children(&c[0]).is_empty() {
        // optional_cpp_modifiers: non_empty_member_modifiers
        apply_member_modifiers(ctx, &children(&c[0])[0], ModTarget::Cpp, &mut modifiers);
    }
    let ty = optional_type(ctx, &c[1]);
    let by_ref = !children(&c[2]).is_empty();
    let variadic = !children(&c[3]).is_empty();
    let name = var_name(ctx, &c[4]);
    // find '=' expr and hooks among the tail
    let mut default = None;
    let mut hooks = None;
    for x in &c[5..] {
        if ridx_if(x) == Some(zend_y::R_EXPR) {
            default = Some(expr_node(ctx, x));
        } else if ridx_if(x) == Some(zend_y::R_OPTIONAL_PROPERTY_HOOK_LIST) {
            // optional_property_hook_list: <empty> | '{' property_hook_list '}'
            let hc = children(x);
            if !hc.is_empty() {
                hooks = Some(property_hook_list(ctx, &hc[1]));
            }
        }
    }
    // `T_VARIABLE backup_doc_comment`: the comment before `=` is the
    // promoted property's
    let doc = ctx.doc_before(var_end(ctx, &c[4]), true);
    Param {
        attrs: Vec::new(),
        modifiers,
        ty,
        by_ref,
        variadic,
        name,
        default,
        hooks,
        doc,
        line: ctx.line_of(&c[4]),
        name_span: ctx.span(&c[4]),
        span: ctx.span(n),
    }
}

/// Byte offset just past a node's last terminal.
fn var_end(_ctx: &Ctx, n: &PNode) -> usize {
    last_tok(n).map_or(0, |l| crate::lexeme_span(l).end())
}

fn property_hook_list(ctx: &Ctx, n: &PNode) -> Vec<PropertyHook> {
    // property_hook_list: <empty> | property_hook_list property_hook | property_hook_list attributes property_hook
    let c = children(n);
    if c.is_empty() {
        return Vec::new();
    }
    let mut out = property_hook_list(ctx, &c[0]);
    if c.len() == 3 {
        let mut h = property_hook(ctx, &c[2]);
        h.attrs = attributes(ctx, &c[1]);
        h.span = ctx.span_from(&c[1], &c[2]);
        out.push(h);
    } else {
        out.push(property_hook(ctx, &c[1]));
    }
    out
}

fn property_hook(ctx: &Ctx, n: &PNode) -> PropertyHook {
    // property_hook: property_hook_modifiers returns_ref T_STRING backup_doc_comment optional_parameter_list backup_fn_flags property_hook_body backup_fn_flags
    let c = children(n);
    let mut modifiers = Modifiers::default();
    if !children(&c[0]).is_empty() {
        apply_member_modifiers(
            ctx,
            &children(&c[0])[0],
            ModTarget::PropertyHook,
            &mut modifiers,
        );
    }
    let by_ref = returns_ref(ctx, &c[1]);
    let name = ctx.text(&c[2]).to_vec();
    let params = {
        // optional_parameter_list: <empty> | '(' parameter_list ')'
        let opc = children(&c[4]);
        if opc.is_empty() {
            None
        } else {
            Some(parameter_list(ctx, &opc[1]))
        }
    };
    let body = {
        // property_hook_body: ';' | '{' inner_statement_list '}' | T_DOUBLE_ARROW expr ';'
        let bc = children(&c[6]);
        if bc.len() == 1 {
            HookBody::None
        } else if ctx.is_tok(&bc[0], b'{') {
            let mut body = Vec::new();
            top_statement_list(ctx, &bc[1], &mut body);
            HookBody::Block(body)
        } else {
            HookBody::Short(expr_node(ctx, &bc[1]))
        }
    };
    PropertyHook {
        attrs: Vec::new(),
        modifiers,
        by_ref,
        name,
        params,
        body,
        line: ctx.line_of(n),
        name_span: ctx.span(&c[2]),
        span: ctx.span(n),
    }
}

/// `zend_modifier_target`: which member a modifier list belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ModTarget {
    Property,
    Method,
    Constant,
    Cpp,
    PropertyHook,
}

impl ModTarget {
    fn name(self) -> &'static str {
        match self {
            ModTarget::Property => "property",
            ModTarget::Method => "method",
            ModTarget::Constant => "class constant",
            ModTarget::Cpp => "parameter",
            ModTarget::PropertyHook => "property hook",
        }
    }
}

/// The line Zend reports a member-modifier error on: the lookahead token
/// that triggered the reduction (`function`, `const`, the type, `$x`, the
/// hook name), i.e. the first token after the modifier list.
fn next_token_line(ctx: &Ctx, n: &PNode) -> u32 {
    let Some(end) = last_tok(n).map(|l| crate::lexeme_span(l).end()) else {
        return 0;
    };
    ctx.tokens
        .iter()
        .find(|t| t.start >= end)
        .map_or(0, |t| t.line)
}

/// `zend_modifier_list_to_flags`: validate the list for `target` and record
/// the first error Zend would throw (the parser cannot report one).
fn apply_member_modifiers(ctx: &Ctx, n: &PNode, target: ModTarget, m: &mut Modifiers) {
    // non_empty_member_modifiers: member_modifier | non_empty_member_modifiers member_modifier
    let c = children(n);
    if c.len() == 2 {
        apply_member_modifiers(ctx, &c[0], target, m);
    }
    let kw = ctx.kw(c.last().unwrap());
    let set = |b: &mut bool| std::mem::replace(b, true);
    // zend_add_member_modifier compares the flags set so far against this
    // token's flag, so the access conflicts look at the state before it
    let read_before = m.public || m.protected || m.private;
    let set_before = m.public_set || m.protected_set || m.private_set;
    // zend_modifier_token_to_flag: a modifier the target does not accept
    // throws before zend_add_member_modifier runs
    let (dup, read_access, set_access, dup_msg) = match kw.as_ref() {
        b"public" if target != ModTarget::PropertyHook => {
            (set(&mut m.public), true, false, "public")
        }
        b"protected" if target != ModTarget::PropertyHook => {
            (set(&mut m.protected), true, false, "protected")
        }
        b"private" if target != ModTarget::PropertyHook => {
            (set(&mut m.private), true, false, "private")
        }
        b"readonly" if matches!(target, ModTarget::Property | ModTarget::Cpp) => {
            (set(&mut m.readonly), false, false, "readonly")
        }
        b"abstract" if matches!(target, ModTarget::Property | ModTarget::Method) => {
            (set(&mut m.is_abstract), false, false, "abstract")
        }
        b"final" => (set(&mut m.is_final), false, false, "final"),
        b"static" if matches!(target, ModTarget::Property | ModTarget::Method) => {
            (set(&mut m.is_static), false, false, "static")
        }
        b"public(set)" if matches!(target, ModTarget::Property | ModTarget::Cpp) => {
            (set(&mut m.public_set), false, true, "public(set)")
        }
        b"protected(set)" if matches!(target, ModTarget::Property | ModTarget::Cpp) => {
            (set(&mut m.protected_set), false, true, "protected(set)")
        }
        b"private(set)" if matches!(target, ModTarget::Property | ModTarget::Cpp) => {
            (set(&mut m.private_set), false, true, "private(set)")
        }
        _ => {
            let name: &'static str = match kw.as_ref() {
                b"public" => "public",
                b"protected" => "protected",
                b"private" => "private",
                b"readonly" => "readonly",
                b"abstract" => "abstract",
                b"static" => "static",
                b"public(set)" => "public(set)",
                b"protected(set)" => "protected(set)",
                b"private(set)" => "private(set)",
                _ => return,
            };
            if m.err.is_none() {
                m.err = Some(ModifierError::WrongTarget(name, target.name()));
                m.err_line = next_token_line(ctx, n);
            }
            return;
        }
    };
    if m.err.is_some() {
        return;
    }
    // a second access-type modifier is a conflict, whether it repeats or not
    let conflict = (read_access && read_before) || (set_access && set_before);
    // zend_add_member_modifier: abstract+final is checked before duplicates
    if conflict {
        m.err = Some(ModifierError::Access);
    } else if m.is_abstract && m.is_final {
        m.err = Some(ModifierError::FinalAbstract(match target {
            ModTarget::Method => "method",
            _ => "property",
        }));
    } else if dup {
        m.err = Some(ModifierError::Duplicate(dup_msg));
    } else {
        return;
    }
    m.err_line = next_token_line(ctx, n);
}

fn class_decl(ctx: &Ctx, n: &PNode) -> ClassDecl {
    let c = children(n);
    let line = ctx.line_of(n);
    match ctx.kw(&c[0]).as_ref() {
        b"trait" => class_like(ctx, n, ClassKind::Trait, line),
        b"interface" => class_like(ctx, n, ClassKind::Interface, line),
        b"enum" => class_like(ctx, n, ClassKind::Enum, line),
        _ => class_like(ctx, n, ClassKind::Class, line),
    }
}

fn class_like(ctx: &Ctx, n: &PNode, kind: ClassKind, line: u32) -> ClassDecl {
    let c = children(n);
    let mut attrs = Vec::new();
    let mut is_abstract = false;
    let mut is_final = false;
    let mut readonly = false;
    let mut mod_err = None;
    let mut mod_err_line = 0;
    let mut name: Option<Bytes> = None;
    let mut name_span = Span::default();
    let mut extends = Vec::new();
    let mut implements = Vec::new();
    let mut backing_type = None;
    let mut members = Vec::new();

    let mut i = 0;
    // Optional leading class_modifiers (named classes only).
    if !c.is_empty() && ridx(&c[0]) == zend_y::R_CLASS_MODIFIERS {
        for m in children(&c[0]) {
            let dup = match ctx.kw(m).as_ref() {
                b"abstract" => std::mem::replace(&mut is_abstract, true),
                b"final" => std::mem::replace(&mut is_final, true),
                b"readonly" => std::mem::replace(&mut readonly, true),
                _ => false,
            };
            // zend_add_class_modifier: duplicates first, then abstract+final
            if mod_err.is_none() {
                mod_err = if dup {
                    Some(ModifierError::Duplicate(match ctx.kw(m).as_ref() {
                        b"abstract" => "abstract",
                        b"final" => "final",
                        _ => "readonly",
                    }))
                } else if is_abstract && is_final {
                    Some(ModifierError::FinalAbstractClass)
                } else {
                    None
                };
                if mod_err.is_some() {
                    mod_err_line = ctx.line_of(m);
                }
            }
        }
        i = 1;
    }
    // The class-kind keyword terminal.
    let kw_line = c.get(i).map_or(line, |k| ctx.line_of(k));
    i += 1;
    if i < c.len() {
        if let Node::Term { .. } = c[i] {
            name = Some(ctx.tok_text(&c[i]).to_vec());
            name_span = ctx.span(&c[i]);
            i += 1;
        }
    }
    // enum_backing_type: <empty> | ':' type_expr
    if kind == ClassKind::Enum && i < c.len() {
        if let Node::Nonterm { nodes, .. } = &c[i] {
            if nodes.len() == 2 && ctx.is_tok(&nodes[0], b':') {
                backing_type = Some(type_expr(ctx, &nodes[1]));
                i += 1;
            } else if nodes.is_empty() {
                i += 1;
            }
        } else if ctx.is_tok(&c[i], b':') {
            backing_type = Some(type_expr(ctx, &c[i + 1]));
            i += 2;
        }
    }
    while i < c.len() {
        let x = &c[i];
        if let Node::Nonterm { nodes, .. } = x {
            if nodes.is_empty() {
                i += 1;
                continue;
            }
            match ridx(x) {
                zend_y::R_EXTENDS_FROM => {
                    // T_EXTENDS class_name
                    extends.push(name_from_class_name(ctx, &children(x)[1]));
                }
                zend_y::R_INTERFACE_EXTENDS_LIST => {
                    // T_EXTENDS class_name_list
                    extends.extend(class_name_list(ctx, &children(x)[1]));
                }
                zend_y::R_IMPLEMENTS_LIST => {
                    implements.extend(class_name_list(ctx, &children(x)[1]));
                }
                zend_y::R_CLASS_STATEMENT_LIST => {
                    class_statement_list(ctx, x, &mut members);
                }
                zend_y::R_ATTRIBUTES => {
                    attrs = attributes(ctx, x);
                }
                _ => {}
            }
        }
        i += 1;
    }
    ClassDecl {
        attrs,
        doc: ctx.doc_before(ctx.line_byte(n), false),
        kind,
        name,
        is_abstract,
        is_final,
        readonly,
        extends,
        implements,
        backing_type,
        members,
        line,
        kw_line,
        end_line: ctx.end_line_of(n),
        mod_err,
        mod_err_line,
        name_span,
        span: ctx.span(n),
    }
}

fn class_name_list(ctx: &Ctx, n: &PNode) -> Vec<Name> {
    comma_list(ctx, n, |ctx, x| name_from_class_name(ctx, x))
}

fn class_statement_list(ctx: &Ctx, n: &PNode, out: &mut Vec<Member>) {
    // class_statement_list: class_statement_list class_statement | <empty>
    let c = children(n);
    if c.len() == 2 {
        class_statement_list(ctx, &c[0], out);
        out.push(class_statement(ctx, &c[1]));
    }
}

fn class_statement(ctx: &Ctx, n: &PNode) -> Member {
    // class_statement: attributed_class_statement | attributes attributed_class_statement | T_USE class_name_list trait_adaptations
    let c = children(n);
    if ctx.is_kw(&c[0], "use") {
        let traits = class_name_list(ctx, &c[1]);
        let adaptations = trait_adaptations(ctx, &c[2]);
        return Member::UseTrait {
            traits,
            adaptations,
            line: ctx.line_of(n),
        };
    }
    let attributed = ridx(&c[0]) == zend_y::R_ATTRIBUTES;
    let (acs, attrs) = if attributed {
        (&c[1], attributes(ctx, &c[0]))
    } else {
        (&c[0], Vec::new())
    };
    let mut m = attributed_class_statement(ctx, acs, attrs);
    if attributed {
        widen_member_span(&mut m, ctx.span(n));
    }
    m
}

fn attributed_class_statement(ctx: &Ctx, n: &PNode, attrs: Vec<Attribute>) -> Member {
    let c = children(n);
    match ridx(&c[0]) {
        zend_y::R_PROPERTY_MODIFIERS => {
            let mut modifiers = Modifiers::default();
            let pc = children(&c[0]);
            if pc.len() == 1 && ctx.is_kw(&pc[0], "var") {
                modifiers.public = true;
            } else {
                apply_member_modifiers(ctx, &pc[0], ModTarget::Property, &mut modifiers);
            }
            let ty = optional_type(ctx, &c[1]);
            if ridx(&c[2]) == zend_y::R_PROPERTY_LIST {
                let props = comma_list(ctx, &c[2], |ctx, p| {
                    // property: T_VARIABLE backup_doc_comment | T_VARIABLE '=' expr backup_doc_comment
                    let pc = children(p);
                    PropDecl {
                        name: var_name(ctx, &pc[0]),
                        doc: ctx.doc_before(ctx.line_byte(p), true),
                        default: (pc.len() > 2).then(|| expr_node(ctx, &pc[2])),
                        hooks: None,
                        line: ctx.line_of(p),
                        name_span: ctx.span(&pc[0]),
                        span: ctx.span(p),
                    }
                });
                Member::Properties {
                    attrs,
                    modifiers,
                    ty,
                    props,
                }
            } else {
                // hooked_property: T_VARIABLE ['=' expr] '{' property_hook_list '}'
                let hc = children(&c[2]);
                let name = var_name(ctx, &hc[0]);
                let default = hc
                    .iter()
                    .position(|y| ridx_if(y) == Some(zend_y::R_EXPR))
                    .map(|p| expr_node(ctx, &hc[p]));
                let hooks = hc
                    .iter()
                    .find(|y| ridx_if(y) == Some(zend_y::R_PROPERTY_HOOK_LIST))
                    .map(|hl| property_hook_list(ctx, hl))
                    .unwrap_or_default();
                Member::Properties {
                    attrs,
                    modifiers,
                    ty,
                    props: vec![PropDecl {
                        name,
                        doc: ctx.doc_before(ctx.line_byte(n), true),
                        default,
                        hooks: Some(hooks),
                        line: ctx.line_of(&hc[0]),
                        name_span: ctx.span(&hc[0]),
                        span: ctx.span(&c[2]),
                    }],
                }
            }
        }
        zend_y::R_CLASS_CONST_MODIFIERS => {
            let mut modifiers = Modifiers::default();
            let cc0 = children(&c[0]);
            if !cc0.is_empty() {
                apply_member_modifiers(ctx, &cc0[0], ModTarget::Constant, &mut modifiers);
            }
            // class_const_modifiers T_CONST [type_expr] class_const_list ';'
            let (ty, ccl) = if ridx(&c[2]) == zend_y::R_CLASS_CONST_LIST {
                (None, &c[2])
            } else {
                (Some(type_expr(ctx, &c[2])), &c[3])
            };
            // in `/** d */ const A = 1, B = 2;` the comment documents A only,
            // and doc_before() rejects a gap containing `A = 1,`
            let consts = comma_list(ctx, ccl, |ctx, d| {
                // class_const_decl: T_STRING '=' expr backup_doc_comment | semi_reserved '=' expr backup_doc_comment
                let dc = children(d);
                ClassConstDecl {
                    name: ctx.text(&dc[0]).to_vec(),
                    doc: ctx.doc_before(ctx.line_byte(d), true),
                    value: expr_node(ctx, &dc[2]),
                    name_span: ctx.span(&dc[0]),
                    span: ctx.span(d),
                }
            });
            Member::Consts {
                attrs,
                modifiers,
                ty,
                consts,
            }
        }
        zend_y::R_METHOD_MODIFIERS => {
            let mut modifiers = Modifiers::default();
            let mc = children(&c[0]);
            if !mc.is_empty() {
                apply_member_modifiers(ctx, &mc[0], ModTarget::Method, &mut modifiers);
            }
            // method_modifiers function returns_ref identifier backup_doc_comment '(' parameter_list ')' return_type backup_fn_flags method_body backup_fn_flags
            let by_ref = returns_ref(ctx, &c[2]);
            let name = ctx.text(&c[3]).to_vec();
            let params = parameter_list(ctx, &c[6]);
            let return_type = return_type(ctx, &c[8]);
            let (body, mline) = {
                // method_body: ';' | '{' inner_statement_list '}'
                let bc = children(&c[10]);
                if bc.len() == 1 {
                    (None, ctx.line_of(&c[1]))
                } else {
                    let mut body = Vec::new();
                    top_statement_list(ctx, &bc[1], &mut body);
                    (Some(body), ctx.line_of(&c[1]))
                }
            };
            let doc_span = ctx.doc_span_before(ctx.line_byte(n), true);
            Member::Method(Method {
                attrs,
                doc: doc_span.map(|span| ctx.src[span.start as usize..span.end as usize].to_vec()),
                doc_span,
                modifiers,
                by_ref,
                name,
                params,
                return_type,
                body,
                line: mline,
                end_line: ctx.end_line_of(n),
                name_span: ctx.span(&c[3]),
                span: ctx.span(n),
            })
        }
        _ => {
            // enum_case: T_CASE backup_doc_comment identifier enum_case_expr ';'
            let case = &c[0]; // enum_case node
            let ec = children(case);
            let name_idx = ec
                .iter()
                .position(|x| ridx_if(x) == Some(zend_y::R_IDENTIFIER))
                .unwrap();
            let value = ec
                .iter()
                .position(|x| ridx_if(x) == Some(zend_y::R_ENUM_CASE_EXPR))
                .and_then(|p| {
                    // enum_case_expr: <empty> | '=' expr
                    let xc = children(&ec[p]);
                    if xc.is_empty() {
                        None
                    } else {
                        Some(expr_node(ctx, &xc[1]))
                    }
                });
            Member::EnumCase {
                attrs,
                doc: ctx.doc_before(ctx.line_byte(case), true),
                name: ctx.text(&ec[name_idx]).to_vec(),
                value,
                line: ctx.line_of(&ec[name_idx]),
                name_span: ctx.span(&ec[name_idx]),
                span: ctx.span(case),
            }
        }
    }
}

fn trait_adaptations(ctx: &Ctx, n: &PNode) -> Vec<TraitAdaptation> {
    // trait_adaptations: ';' | '{' '}' | '{' trait_adaptation_list '}'
    let c = children(n);
    if c.len() < 3 {
        return Vec::new();
    }
    trait_adaptation_list(ctx, &c[1])
}

fn trait_adaptation_list(ctx: &Ctx, n: &PNode) -> Vec<TraitAdaptation> {
    // trait_adaptation_list: trait_adaptation | trait_adaptation_list trait_adaptation
    let c = children(n);
    if c.len() == 2 {
        let mut out = trait_adaptation_list(ctx, &c[0]);
        out.push(trait_adaptation(ctx, &c[1]));
        out
    } else {
        vec![trait_adaptation(ctx, &c[0])]
    }
}

fn trait_adaptation(ctx: &Ctx, n: &PNode) -> TraitAdaptation {
    // trait_adaptation: trait_precedence ';' | trait_alias ';'
    let inner = &children(n)[0];
    let c = children(inner);
    let span = ctx.span(n);
    if ridx(inner) == zend_y::R_TRAIT_PRECEDENCE {
        // absolute_trait_method_reference T_INSTEADOF class_name_list
        let (tname, method, name_span) = absolute_trait_method_reference(ctx, &c[0]);
        let instead_of = class_name_list(ctx, &c[2]);
        TraitAdaptation::Precedence {
            trait_name: tname,
            method,
            instead_of,
            name_span,
            span,
        }
    } else {
        // trait_alias: trait_method_reference T_AS ...
        let (tname, method, name_span) = trait_method_reference(ctx, &c[0]);
        let mut modifiers = Modifiers::default();
        let alias_node = match &c[2] {
            x if ridx_if(x) == Some(zend_y::R_MEMBER_MODIFIER) => {
                apply_member_modifiers(ctx, x, ModTarget::Method, &mut modifiers);
                c.get(3)
            }
            x => {
                // T_STRING or reserved_non_modifiers used as alias name
                Some(x)
            }
        };
        TraitAdaptation::Alias {
            trait_name: tname,
            method,
            modifiers,
            alias: alias_node.map(|node| ctx.text(node).to_vec()),
            alias_span: alias_node.map(|node| ctx.span(node)),
            name_span,
            span,
        }
    }
}

fn absolute_trait_method_reference(ctx: &Ctx, n: &PNode) -> (Name, Bytes, Span) {
    // class_name T_DOUBLE_COLON identifier
    let c = children(n);
    (
        name_from_class_name(ctx, &c[0]),
        ctx.text(&c[2]).to_vec(),
        ctx.span(&c[2]),
    )
}

fn trait_method_reference(ctx: &Ctx, n: &PNode) -> (Option<Name>, Bytes, Span) {
    // trait_method_reference: identifier | absolute_trait_method_reference
    let n = children(n).first().unwrap_or(n);
    if ridx(n) == zend_y::R_ABSOLUTE_TRAIT_METHOD_REFERENCE {
        let (t, m, s) = absolute_trait_method_reference(ctx, n);
        (Some(t), m, s)
    } else {
        (None, ctx.text(n).to_vec(), ctx.span(n))
    }
}

// ---------------------------------------------------------------------------
// types
// ---------------------------------------------------------------------------

fn optional_type(ctx: &Ctx, n: &PNode) -> Option<Type> {
    // optional_type_without_static: <empty> | type_expr_without_static
    let c = children(n);
    if c.is_empty() {
        return None;
    }
    Some(type_like(ctx, &c[0], false))
}

fn type_expr(ctx: &Ctx, n: &PNode) -> Type {
    type_like(ctx, n, true)
}

/// type_expr / type_expr_without_static: type | '?' type | union | intersection
fn type_like(ctx: &Ctx, n: &PNode, allow_static: bool) -> Type {
    let c = children(n);
    if c.is_empty() {
        return Type::Named(Name {
            kind: NameKind::Unqualified,
            text: Vec::new(),
            span: Span::default(),
        });
    }
    if ctx.is_tok(&c[0], b'?') {
        return Type::Nullable(boxed_type(type_like(ctx, &c[1], allow_static)));
    }
    if c.len() > 1 {
        // union_type / intersection_type — left-leaning chains
        let mut parts = Vec::new();
        flatten_type(ctx, n, allow_static, &mut parts);
        if parts.len() == 1 {
            return parts.pop().unwrap();
        }
        // union vs intersection by the operator between children
        let is_intersection = c.iter().any(|x| ctx.is_tok(x, b'&'));
        let is_union = c.iter().any(|x| ctx.is_tok(x, b'|'));
        if is_intersection {
            return Type::Intersection(parts);
        }
        if is_union {
            return Type::Union(parts);
        }
        return Type::Union(parts);
    }
    // single child: type / type_without_static / union / intersection
    let inner = &c[0];
    if let Some(r) = ridx_if(inner) {
        if r == zend_y::R_UNION_TYPE || r == zend_y::R_UNION_TYPE_WITHOUT_STATIC {
            let mut parts = Vec::new();
            flatten_type(ctx, inner, allow_static, &mut parts);
            return Type::Union(parts);
        }
        if r == zend_y::R_INTERSECTION_TYPE || r == zend_y::R_INTERSECTION_TYPE_WITHOUT_STATIC {
            let mut parts = Vec::new();
            flatten_type(ctx, inner, allow_static, &mut parts);
            return Type::Intersection(parts);
        }
    }
    if ctx.is_tok(inner, b'(') {
        // '(' intersection_type ')'
        let mut parts = Vec::new();
        flatten_type(ctx, &children(inner)[1], allow_static, &mut parts);
        return Type::Intersection(parts);
    }
    type_atom(ctx, inner, allow_static)
}

fn flatten_type(ctx: &Ctx, n: &PNode, allow_static: bool, out: &mut Vec<Type>) {
    // union: union '|' element | element; intersection likewise with '&'.
    // A parenthesized element `'(' intersection ')'` also has three children.
    let c = children(n);
    if c.len() == 3 && (ctx.is_tok(&c[1], b'|') || ctx.is_tok(&c[1], b'&')) {
        flatten_type(ctx, &c[0], allow_static, out);
        out.push(union_element(ctx, &c[2], allow_static));
    } else {
        out.push(union_element(ctx, n, allow_static));
    }
}

fn union_element(ctx: &Ctx, n: &PNode, allow_static: bool) -> Type {
    // union_type_element: type | '(' intersection_type ')'
    let c = children(n);
    if !c.is_empty() && ctx.is_tok(&c[0], b'(') {
        let mut parts = Vec::new();
        flatten_type(ctx, &c[1], allow_static, &mut parts);
        return Type::Intersection(parts);
    }
    type_atom(ctx, n, allow_static)
}

fn type_atom(ctx: &Ctx, n: &PNode, allow_static: bool) -> Type {
    // type: type_without_static | T_STATIC
    // type_without_static: T_ARRAY | T_CALLABLE | name
    let c = children(n);
    let target = if c.len() == 1
        && matches!(c[0], Node::Nonterm { .. })
        && ridx(&c[0]) == zend_y::R_TYPE_WITHOUT_STATIC
    {
        &c[0]
    } else if c.is_empty() {
        n
    } else if c.len() == 1 {
        return type_atom(ctx, &c[0], allow_static);
    } else {
        n
    };
    let t = ctx.kw(target);
    let name = match t.as_ref() {
        b"array" => "array",
        b"callable" => "callable",
        b"static" if allow_static => "static",
        b"void" => "void",
        b"never" => "never",
        b"iterable" => "iterable",
        b"mixed" => "mixed",
        _ => {
            // a general name
            return Type::Named(name_from_tok(ctx, target));
        }
    };
    Type::Named(Name {
        kind: NameKind::Unqualified,
        text: name.as_bytes().to_vec(),
        span: ctx.span(target),
    })
}

fn boxed_type(t: Type) -> Box<Type> {
    Box::new(t)
}

fn return_type(ctx: &Ctx, n: &PNode) -> Option<Type> {
    // return_type: <empty> | ':' type_expr
    let c = children(n);
    if c.is_empty() {
        return None;
    }
    Some(type_expr(ctx, &c[1]))
}

// ---------------------------------------------------------------------------
// expressions
// ---------------------------------------------------------------------------

fn expr_node(ctx: &Ctx, n: &PNode) -> Expr {
    let span = ctx.span(n);
    // expr: <all the alternatives>
    let c = children(n);
    let line = ctx.line_of(n);
    let first = &c[0];

    // Cases by leading symbol:
    if let Node::Term { lexeme } = first {
        let t = ctx.kw(first);
        let n_terms = c.len();
        let _ = lexeme;
        return match (t.as_ref(), n_terms) {
            (b"list", _) => {
                // T_LIST '(' array_pair_list ')' '=' expr
                let items = array_pair_list(ctx, &c[2]);
                let target = expr(
                    ExprKind::Array(ArraySyntax::List, items),
                    line,
                    ctx.span_from(&c[0], &c[3]),
                );
                let value = expr_node(ctx, &c[5]);
                return expr(ExprKind::Assign(boxed(target), boxed(value)), line, span);
            }
            (b"[", 5) => {
                // '[' array_pair_list ']' '=' expr
                let items = array_pair_list(ctx, &c[1]);
                let target = expr(
                    ExprKind::Array(ArraySyntax::Short, items),
                    line,
                    ctx.span_from(&c[0], &c[2]),
                );
                let value = expr_node(ctx, &c[4]);
                return expr(ExprKind::Assign(boxed(target), boxed(value)), line, span);
            }
            (b"clone", 2) => {
                // T_CLONE clone_argument_list | T_CLONE expr
                if ridx(&c[1]) == zend_y::R_CLONE_ARGUMENT_LIST {
                    return clone_with(ctx, n, &c[1], line, span);
                }
                return expr(ExprKind::Clone(boxed(expr_node(ctx, &c[1]))), line, span);
            }
            (b"++", 2) => expr(
                ExprKind::PreInc(boxed(expr_from_variable(ctx, &c[1]))),
                line,
                span,
            ),
            (b"--", 2) => expr(
                ExprKind::PreDec(boxed(expr_from_variable(ctx, &c[1]))),
                line,
                span,
            ),
            (b"!", 2) => expr(
                ExprKind::Unary(UnaryOp::BoolNot, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"~", 2) => expr(
                ExprKind::Unary(UnaryOp::BitNot, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"+", 2) => expr(
                ExprKind::Unary(UnaryOp::Plus, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"-", 2) => expr(
                ExprKind::Unary(UnaryOp::Minus, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"(", 3) => expr(
                ExprKind::Parenthesized(boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"@", 2) => expr(ExprKind::Silence(boxed(expr_node(ctx, &c[1]))), line, span),
            (b"`", 3) => {
                let parts = decode_parts(backticks_parts(ctx, &c[1]), b'`');
                expr(ExprKind::ShellExec(parts), line, span)
            }
            (b"print", 2) => expr(ExprKind::Print(boxed(expr_node(ctx, &c[1]))), line, span),
            (b"yield", 1) => expr(ExprKind::Yield(None, None), line, span),
            (b"yield", 2) => expr(
                ExprKind::Yield(Some(boxed(expr_node(ctx, &c[1]))), None),
                line,
                span,
            ),
            (b"yield", 4) => {
                // T_YIELD expr T_DOUBLE_ARROW expr
                let k = expr_node(ctx, &c[1]);
                let v = expr_node(ctx, &c[3]);
                expr(ExprKind::Yield(Some(boxed(v)), Some(boxed(k))), line, span)
            }
            (t, 2) if is_yield_from(t) => {
                // the opcode line is whatever compiling the operand leaves in
                // the compiler (`CG(zend_lineno)`), not this span
                expr(
                    ExprKind::YieldFrom(boxed(expr_node(ctx, &c[1]))),
                    line,
                    span,
                )
            }
            (b"throw", 2) => expr(ExprKind::Throw(boxed(expr_node(ctx, &c[1]))), line, span),
            (b"isset", 5) => expr(ExprKind::Isset(unset_variables(ctx, &c[2])), line, span),
            (b"empty", 4) => expr(ExprKind::Empty(boxed(expr_node(ctx, &c[2]))), line, span),
            (b"include", 2) => expr(
                ExprKind::Include(IncludeKind::Include, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"include_once", 2) => expr(
                ExprKind::Include(IncludeKind::IncludeOnce, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"eval", 4) => expr(
                ExprKind::Include(IncludeKind::Eval, boxed(expr_node(ctx, &c[2]))),
                line,
                span,
            ),
            (b"require", 2) => expr(
                ExprKind::Include(IncludeKind::Require, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"require_once", 2) => expr(
                ExprKind::Include(IncludeKind::RequireOnce, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"(int)", 2) => expr(
                ExprKind::Cast(CastKind::Int, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"(integer)", 2) => expr(
                ExprKind::Cast(
                    CastKind::NonCanonical(CanonCast::Int),
                    boxed(expr_node(ctx, &c[1])),
                ),
                line,
                span,
            ),
            (b"(float)", 2) => expr(
                ExprKind::Cast(CastKind::Float, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"(double)", 2) | (b"(real)", 2) => expr(
                ExprKind::Cast(
                    CastKind::NonCanonical(CanonCast::Float),
                    boxed(expr_node(ctx, &c[1])),
                ),
                line,
                span,
            ),
            (b"(string)", 2) => expr(
                ExprKind::Cast(CastKind::String, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"(binary)", 2) => expr(
                ExprKind::Cast(
                    CastKind::NonCanonical(CanonCast::String),
                    boxed(expr_node(ctx, &c[1])),
                ),
                line,
                span,
            ),
            (b"(array)", 2) => expr(
                ExprKind::Cast(CastKind::Array, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"(object)", 2) => expr(
                ExprKind::Cast(CastKind::Object, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"(bool)", 2) => expr(
                ExprKind::Cast(CastKind::Bool, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"(boolean)", 2) => expr(
                ExprKind::Cast(
                    CastKind::NonCanonical(CanonCast::Bool),
                    boxed(expr_node(ctx, &c[1])),
                ),
                line,
                span,
            ),
            (b"(unset)", 2) => expr(
                ExprKind::Cast(CastKind::Null, boxed(expr_node(ctx, &c[1]))),
                line,
                span,
            ),
            (b"exit", 2) | (b"die", 2) => {
                // T_EXIT ctor_arguments is a call of the fully-qualified
                // function `exit` (`die` is the same function). `(...)` is a
                // first-class callable, not an immediate exit.
                let cc = children(&c[1]);
                let args = if cc.is_empty() {
                    Some(Vec::new())
                } else {
                    argument_list_node(ctx, &cc[0])
                };
                // the callee spans the `exit`/`die` keyword, not the call
                let callee = expr(
                    ExprKind::Name(Name {
                        kind: NameKind::FullyQualified,
                        text: b"exit".to_vec(),
                        span: ctx.span(&c[0]),
                    }),
                    line,
                    ctx.span(&c[0]),
                );
                expr(ExprKind::Call(boxed(callee), args), line, span)
            }
            (b"fn", _) | (b"function", _) if is_inline_function(ctx, n) => {
                return inline_function(ctx, n, line, Vec::new(), false, span);
            }
            (b"static", _) => {
                // T_STATIC inline_function (attributes handled at start)
                if c.len() == 3 && ridx(&c[0]) == zend_y::R_ATTRIBUTES {
                    let attrs = attributes(ctx, &c[0]);
                    return inline_function(ctx, &c[2], line, attrs, true, span);
                }
                return inline_function(ctx, &c[1], line, Vec::new(), true, span);
            }
            _ => {
                // fall through to nonterminal dispatch below
                expr_from_nonterm(ctx, n, line)
            }
        };
    }

    // attributes inline_function / attributes T_STATIC inline_function
    if ridx(first) == zend_y::R_ATTRIBUTES {
        let attrs = attributes(ctx, first);
        if c.len() == 3 {
            // T_STATIC inline_function
            return inline_function(ctx, &c[2], line, attrs, true, span);
        }
        return inline_function(ctx, &c[1], line, attrs, false, span);
    }

    expr_from_nonterm(ctx, n, line)
}

/// `yield from` token text, allowing arbitrary whitespace between the words.
fn is_yield_from(t: &[u8]) -> bool {
    t.starts_with(b"yield")
        && t[t.len() - 4..].eq_ignore_ascii_case(b"from")
        && t[5..t.len() - 4].iter().all(u8::is_ascii_whitespace)
}

fn is_inline_function(ctx: &Ctx, n: &PNode) -> bool {
    // inline_function: function ... | fn ...
    let c = children(n);
    matches!(ctx.kw(&c[0]).as_ref(), b"fn" | b"function")
}

/// internal_functions_in_yacc:
///   T_ISSET '(' isset_variables possible_comma ')' | T_EMPTY '(' expr ')'
///   T_INCLUDE/T_INCLUDE_ONCE/T_REQUIRE/T_REQUIRE_ONCE expr | T_EVAL '(' expr ')'
fn internal_functions(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    let c = children(n);
    let kw = ctx.kw(&c[0]);
    match kw.as_ref() {
        b"isset" => expr(ExprKind::Isset(isset_variables(ctx, &c[2])), line, span),
        b"empty" => expr(ExprKind::Empty(boxed(expr_node(ctx, &c[2]))), line, span),
        b"eval" => expr(
            ExprKind::Include(IncludeKind::Eval, boxed(expr_node(ctx, &c[2]))),
            line,
            span,
        ),
        b"include" => expr(
            ExprKind::Include(IncludeKind::Include, boxed(expr_node(ctx, &c[1]))),
            line,
            span,
        ),
        b"include_once" => expr(
            ExprKind::Include(IncludeKind::IncludeOnce, boxed(expr_node(ctx, &c[1]))),
            line,
            span,
        ),
        b"require" => expr(
            ExprKind::Include(IncludeKind::Require, boxed(expr_node(ctx, &c[1]))),
            line,
            span,
        ),
        b"require_once" => expr(
            ExprKind::Include(IncludeKind::RequireOnce, boxed(expr_node(ctx, &c[1]))),
            line,
            span,
        ),
        _ => panic!("unhandled internal function {kw:?}"),
    }
}

/// expr alternatives whose first child is a nonterminal.
fn expr_from_nonterm(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    let c = children(n);
    let first = &c[0];
    match ridx(first) {
        zend_y::R_VARIABLE => variable_or_assign(ctx, n, line),
        zend_y::R_CALLABLE_VARIABLE => callable_variable(ctx, first, line),
        zend_y::R_SCALAR => scalar(ctx, first, line),
        zend_y::R_INTERNAL_FUNCTIONS_IN_YACC => internal_functions(ctx, first, line),
        zend_y::R_NEW_DEREFERENCEABLE | zend_y::R_NEW_NON_DEREFERENCEABLE => {
            new_expr(ctx, first, line)
        }
        zend_y::R_MATCH => match_expr(ctx, first, line),
        zend_y::R_INLINE_FUNCTION => inline_function(ctx, first, line, Vec::new(), false, span),
        zend_y::R_ATTRIBUTES => {
            let attrs = attributes(ctx, first);
            let rest = &c[1];
            if ctx.is_kw(rest, "static") {
                inline_function(ctx, &children(rest)[0], line, attrs, true, span)
            } else {
                inline_function(ctx, rest, line, attrs, false, span)
            }
        }
        _ => {
            // infix operator chain: expr OP expr (OP is a terminal)
            if c.len() == 3 {
                if let Node::Term { .. } = &c[1] {
                    let op = ctx.tok_text(&c[1]);
                    let lhs = expr_node(ctx, first);
                    if op.eq_ignore_ascii_case(b"instanceof") {
                        // expr T_INSTANCEOF class_name_reference
                        let class = class_name_reference(ctx, &c[2]);
                        return expr(ExprKind::Instanceof(boxed(lhs), boxed(class)), line, span);
                    }
                    let rhs = expr_node(ctx, &c[2]);
                    if let Some(kind) = binary_kind(op) {
                        return expr(kind(lhs, rhs), line, span);
                    }
                }
            }
            // post-increment/decrement: expr T_INC / expr T_DEC (2 children)
            if c.len() == 2 && matches!(c[1], Node::Term { .. }) {
                let op = ctx.tok_text(&c[1]);
                let lhs = expr_node(ctx, first);
                let kind = match op {
                    b"++" => ExprKind::PostInc(boxed(lhs)),
                    b"--" => ExprKind::PostDec(boxed(lhs)),
                    _ => panic!("unhandled 2-child expr op {op:?}"),
                };
                return expr(kind, line, span);
            }
            // expr '?' ... ':' forms
            if c.len() == 5 && ctx.is_tok(&c[1], b'?') && ctx.is_tok(&c[3], b':') {
                let cond = expr_node(ctx, first);
                let mid = expr_node(ctx, &c[2]);
                let els = expr_node(ctx, &c[4]);
                return expr(
                    ExprKind::Conditional(boxed(cond), Some(boxed(mid)), boxed(els)),
                    line,
                    span,
                );
            }
            if c.len() == 4 && ctx.is_tok(&c[1], b'?') && ctx.is_tok(&c[2], b':') {
                let cond = expr_node(ctx, first);
                let els = expr_node(ctx, &c[3]);
                return expr(
                    ExprKind::Conditional(boxed(cond), None, boxed(els)),
                    line,
                    span,
                );
            }
            panic!(
                "unhandled expr shape: first child rule {:?}",
                crate::RULE_NAMES
                    .get(ridx(first) as usize)
                    .copied()
                    .unwrap_or("?")
            );
        }
    }
}

/// variable-led alternatives: plain variable, assignment, compound assign, inc/dec
fn variable_or_assign(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    let c = children(n);
    let lhs = expr_from_variable(ctx, &c[0]);
    if c.len() == 1 {
        return lhs;
    }
    let op = ctx.text(&c[1]);
    match (op, c.len()) {
        (b"=", 3) => expr(
            ExprKind::Assign(boxed(lhs), boxed(expr_node(ctx, &c[2]))),
            line,
            span,
        ),
        (b"=", 4) => {
            // variable '=' ampersand variable
            expr(
                ExprKind::AssignRef(boxed(lhs), boxed(expr_from_variable(ctx, &c[3]))),
                line,
                span,
            )
        }
        (b"++", 2) => expr(ExprKind::PostInc(boxed(lhs)), line, span),
        (b"--", 2) => expr(ExprKind::PostDec(boxed(lhs)), line, span),
        (b"+=", 3) => assign_op(ctx, n, BinOp::Add, lhs, line),
        (b"-=", 3) => assign_op(ctx, n, BinOp::Sub, lhs, line),
        (b"*=", 3) => assign_op(ctx, n, BinOp::Mul, lhs, line),
        (b"/=", 3) => assign_op(ctx, n, BinOp::Div, lhs, line),
        (b".=", 3) => assign_op(ctx, n, BinOp::Concat, lhs, line),
        (b"%=", 3) => assign_op(ctx, n, BinOp::Mod, lhs, line),
        (b"&=", 3) => assign_op(ctx, n, BinOp::BitAnd, lhs, line),
        (b"|=", 3) => assign_op(ctx, n, BinOp::BitOr, lhs, line),
        (b"^=", 3) => assign_op(ctx, n, BinOp::BitXor, lhs, line),
        (b"<<=", 3) => assign_op(ctx, n, BinOp::Sl, lhs, line),
        (b">>=", 3) => assign_op(ctx, n, BinOp::Sr, lhs, line),
        (b"**=", 3) => assign_op(ctx, n, BinOp::Pow, lhs, line),
        (b"??=", 3) => {
            let rhs = expr_node(ctx, &c[2]);
            expr(ExprKind::AssignCoalesce(boxed(lhs), boxed(rhs)), line, span)
        }
        _ => panic!(
            "unhandled variable-led expr: op={:?}",
            String::from_utf8_lossy(op)
        ),
    }
}

fn assign_op(ctx: &Ctx, n: &PNode, op: BinOp, lhs: Expr, line: u32) -> Expr {
    let span = ctx.span(n);
    let rhs = expr_node(ctx, &children(n)[2]);
    expr(ExprKind::AssignOp(op, boxed(lhs), boxed(rhs)), line, span)
}

/// Binary operators + assignment/special dispatch for `expr OP expr`.
fn binary_kind(op: &[u8]) -> Option<fn(Expr, Expr) -> ExprKind> {
    Some(match op {
        t if t.eq_ignore_ascii_case(b"||") || t.eq_ignore_ascii_case(b"or") => {
            |l, r| ExprKind::Or(boxed(l), boxed(r))
        }
        t if t.eq_ignore_ascii_case(b"&&") || t.eq_ignore_ascii_case(b"and") => {
            |l, r| ExprKind::And(boxed(l), boxed(r))
        }
        t if t.eq_ignore_ascii_case(b"xor") => {
            |l, r| ExprKind::Binary(BinOp::BoolXor, boxed(l), boxed(r))
        }
        b"|" => |l, r| ExprKind::Binary(BinOp::BitOr, boxed(l), boxed(r)),
        b"&" => |l, r| ExprKind::Binary(BinOp::BitAnd, boxed(l), boxed(r)),
        b"^" => |l, r| ExprKind::Binary(BinOp::BitXor, boxed(l), boxed(r)),
        b"." => |l, r| ExprKind::Binary(BinOp::Concat, boxed(l), boxed(r)),
        b"+" => |l, r| ExprKind::Binary(BinOp::Add, boxed(l), boxed(r)),
        b"-" => |l, r| ExprKind::Binary(BinOp::Sub, boxed(l), boxed(r)),
        b"*" => |l, r| ExprKind::Binary(BinOp::Mul, boxed(l), boxed(r)),
        b"**" => |l, r| ExprKind::Binary(BinOp::Pow, boxed(l), boxed(r)),
        b"/" => |l, r| ExprKind::Binary(BinOp::Div, boxed(l), boxed(r)),
        b"%" => |l, r| ExprKind::Binary(BinOp::Mod, boxed(l), boxed(r)),
        b"<<" => |l, r| ExprKind::Binary(BinOp::Sl, boxed(l), boxed(r)),
        b">>" => |l, r| ExprKind::Binary(BinOp::Sr, boxed(l), boxed(r)),
        b"===" => |l, r| ExprKind::Binary(BinOp::Identical, boxed(l), boxed(r)),
        b"!==" => |l, r| ExprKind::Binary(BinOp::NotIdentical, boxed(l), boxed(r)),
        b"==" => |l, r| ExprKind::Binary(BinOp::Equal, boxed(l), boxed(r)),
        b"!=" | b"<>" => |l, r| ExprKind::Binary(BinOp::NotEqual, boxed(l), boxed(r)),
        b"|>" => |l, r| ExprKind::Pipe(boxed(l), boxed(r)),
        b"<" => |l, r| ExprKind::Binary(BinOp::Smaller, boxed(l), boxed(r)),
        b"<=" => |l, r| ExprKind::Binary(BinOp::SmallerOrEqual, boxed(l), boxed(r)),
        b">" => |l, r| ExprKind::Binary(BinOp::Greater, boxed(l), boxed(r)),
        b">=" => |l, r| ExprKind::Binary(BinOp::GreaterOrEqual, boxed(l), boxed(r)),
        b"<=>" => |l, r| ExprKind::Binary(BinOp::Spaceship, boxed(l), boxed(r)),
        b"??" => |l, r| ExprKind::Coalesce(boxed(l), boxed(r)),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// new / clone / match / closures / scalar / variable
// ---------------------------------------------------------------------------

fn new_expr(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    // new_dereferenceable: T_NEW class_name_reference argument_list | T_NEW anonymous_class | T_NEW attributes anonymous_class
    // new_non_dereferenceable: T_NEW class_name_reference
    let c = children(n);
    match ridx(n) {
        zend_y::R_NEW_NON_DEREFERENCEABLE => {
            // T_NEW class_name_reference. ZEND_AST_NEW takes the class's line.
            let class = class_name_reference(ctx, &c[1]);
            let line = class.line;
            expr(ExprKind::New(boxed(class), Some(Vec::new())), line, span)
        }
        _ => {
            let i = 1;
            if ridx(&c[i]) == zend_y::R_ANONYMOUS_CLASS {
                let (decl, args) = anonymous_class(ctx, &c[i]);
                return expr(ExprKind::NewAnon(Box::new(decl), args), line, span);
            }
            if ridx(&c[i]) == zend_y::R_ATTRIBUTES {
                let (mut decl, args) = anonymous_class(ctx, &c[i + 1]);
                decl.attrs = attributes(ctx, &c[i]);
                // attributes attached after the declaration widen its span
                decl.span.start = ctx.span(&c[i]).start;
                return expr(ExprKind::NewAnon(Box::new(decl), args), line, span);
            }
            // T_NEW class_name_reference argument_list.
            // ZEND_AST_NEW's line is the class name, not `new`.
            let class = class_name_reference(ctx, &c[i]);
            let args = argument_list_node(ctx, &c[i + 1]);
            let line = class.line;
            expr(ExprKind::New(boxed(class), args), line, span)
        }
    }
}

/// class_name_reference: class_name | new_variable | '(' expr ')'
fn class_name_reference(ctx: &Ctx, n: &PNode) -> Expr {
    let c = children(n);
    match &c[0] {
        x if ridx_if(x) == Some(zend_y::R_CLASS_NAME) => {
            let name = name_from_class_name(ctx, x);
            expr(ExprKind::Name(name), ctx.line_of(x), ctx.span(x))
        }
        x if ridx_if(x) == Some(zend_y::R_NEW_VARIABLE) => new_variable_chain(ctx, x),
        _ => expr_node(ctx, &c[1]), // '(' expr ')'
    }
}

/// non_empty_clone_argument_list: expr ',' argument | argument_no_expr | list ',' argument
fn clone_list_rec(ctx: &Ctx, n: &PNode, out: &mut Vec<Arg>) {
    let c = children(n);
    if c.len() == 3 && ridx_if(&c[0]) == Some(zend_y::R_NON_EMPTY_CLONE_ARGUMENT_LIST) {
        // list ',' argument
        clone_list_rec(ctx, &c[0], out);
        out.push(argument(ctx, &c[2]));
    } else if c.len() == 3 {
        // base `expr ',' argument`
        let value = expr_node(ctx, &c[0]);
        let span = value.span;
        out.push(Arg {
            name: None,
            unpack: false,
            value,
            span,
        });
        out.push(argument(ctx, &c[2]));
    } else if c.len() == 1 {
        // argument_no_expr
        out.push(argument(ctx, n));
    }
}

fn clone_with(ctx: &Ctx, outer: &PNode, n: &PNode, line: u32, span: Span) -> Expr {
    // clone_argument_list: '(' ')' | '(' non_empty_clone_argument_list possible_comma ')'
    //                    | '(' expr ',' ')' | '(' T_ELLIPSIS ')'
    let c = children(n);
    // find the object expr: non_empty_clone_argument_list starts with `expr ','`
    for x in &c[1..c.len() - 1] {
        if ridx_if(x) == Some(zend_y::R_NON_EMPTY_CLONE_ARGUMENT_LIST) {
            let mut items = Vec::new();
            clone_list_rec(ctx, x, &mut items);
            return expr(ExprKind::CloneWith(items), line, span);
        }
    }
    // '(' T_ELLIPSIS ')' is the first-class callable `clone(...)`, same as
    // `argument_list`'s FCC form. `clone()` with no arguments stays a call.
    for x in &c[1..c.len().saturating_sub(1)] {
        if ctx.is_kw(x, "...") {
            // the synthetic callee spans the `clone` keyword
            let kw = ctx.span(&children(outer)[0]);
            let callee = expr(
                ExprKind::Name(Name {
                    kind: NameKind::FullyQualified,
                    text: b"clone".to_vec(),
                    span: kw,
                }),
                line,
                kw,
            );
            return expr(ExprKind::Call(boxed(callee), None), line, span);
        }
    }
    // '(' expr ',' ')' — clone with a single trailing-comma argument
    if c.len() == 4 && matches!(c[1], Node::Nonterm { .. }) && ridx(&c[1]) == zend_y::R_EXPR {
        let obj = expr_node(ctx, &c[1]);
        let obj_span = obj.span;
        return expr(
            ExprKind::CloneWith(vec![Arg {
                name: None,
                unpack: false,
                value: obj,
                span: obj_span,
            }]),
            line,
            span,
        );
    }
    expr(ExprKind::CloneWith(Vec::new()), line, span)
}

fn argument_list_node(ctx: &Ctx, n: &PNode) -> Option<Vec<Arg>> {
    // argument_list: '(' ')' | '(' non_empty_argument_list possible_comma ')' | '(' T_ELLIPSIS ')'
    let c = children(n);
    for x in &c[1..c.len() - 1] {
        if ridx_if(x) == Some(zend_y::R_NON_EMPTY_CLONE_ARGUMENT_LIST) {
            // not for us
        }
        if ridx_if(x) == Some(zend_y::R_NON_EMPTY_ARGUMENT_LIST) {
            return Some(comma_list(ctx, x, argument));
        }
        if ctx.is_kw(x, "...") {
            // first-class callable f(...) — represented by args == None
            return None;
        }
    }
    Some(Vec::new())
}

fn argument(ctx: &Ctx, n: &PNode) -> Arg {
    // argument: expr | argument_no_expr
    // argument_no_expr: identifier ':' expr | T_ELLIPSIS expr
    let c = children(n);
    let span = ctx.span(n);
    match ridx(&c[0]) {
        zend_y::R_ARGUMENT_NO_EXPR => {
            let nc = children(&c[0]);
            if ctx.is_kw(&nc[0], "...") {
                Arg {
                    name: None,
                    unpack: true,
                    value: expr_node(ctx, &nc[1]),
                    span,
                }
            } else {
                Arg {
                    name: Some(ctx.text(&nc[0]).to_vec()),
                    unpack: false,
                    value: expr_node(ctx, &nc[2]),
                    span,
                }
            }
        }
        _ => Arg {
            name: None,
            unpack: false,
            value: expr_node(ctx, &c[0]),
            span,
        },
    }
}

/// The class declaration and the constructor arguments `new class(...)` passes.
fn anonymous_class(ctx: &Ctx, n: &PNode) -> (ClassDecl, Option<Vec<Arg>>) {
    // anonymous_class: anonymous_class_modifiers_optional T_CLASS ctor_arguments extends_from implements_list backup_doc_comment '{' class_statement_list '}'
    let c = children(n);
    let mut is_final = false;
    let mut readonly = false;
    let mut is_abstract = false;
    let mut mod_err = None;
    let mut mod_err_line = 0;
    let mut i = 0;
    if !c.is_empty() && ridx(&c[0]) == zend_y::R_ANONYMOUS_CLASS_MODIFIERS_OPTIONAL {
        let oc = children(&c[0]);
        if !oc.is_empty() {
            // anonymous_class_modifiers: class_modifier | anonymous_class_modifiers class_modifier
            for m in modifier_list(ctx, &oc[0]) {
                let kw = ctx.kw(m);
                // zend_add_anonymous_class_modifier
                let err = match kw.as_ref() {
                    b"abstract" => Some(ModifierError::AnonClass("abstract")),
                    b"final" => Some(ModifierError::AnonClass("final")),
                    b"readonly" if readonly => Some(ModifierError::Duplicate("readonly")),
                    _ => None,
                };
                match kw.as_ref() {
                    b"abstract" => is_abstract = true,
                    b"final" => is_final = true,
                    b"readonly" => readonly = true,
                    _ => {}
                }
                if mod_err.is_none() && err.is_some() {
                    mod_err = err;
                    mod_err_line = ctx.line_of(m);
                }
            }
        }
        i = 1;
    }
    // skip T_CLASS
    i += 1;
    let mut args = Some(Vec::new());
    if i < c.len() && ridx_if(&c[i]) == Some(zend_y::R_CTOR_ARGUMENTS) {
        let ac = children(&c[i]);
        if !ac.is_empty() {
            args = argument_list_node(ctx, &ac[0]);
        }
        i += 1;
    }
    let mut extends = Vec::new();
    let mut implements = Vec::new();
    let mut members = Vec::new();
    while i < c.len() {
        let x = &c[i];
        if let Node::Nonterm { nodes, .. } = x {
            if !nodes.is_empty() {
                match ridx(x) {
                    zend_y::R_EXTENDS_FROM => {
                        extends.push(name_from_class_name(ctx, &children(x)[1]))
                    }
                    zend_y::R_IMPLEMENTS_LIST => {
                        implements.extend(class_name_list(ctx, &children(x)[1]))
                    }
                    zend_y::R_CLASS_STATEMENT_LIST => class_statement_list(ctx, x, &mut members),
                    _ => {}
                }
            }
        }
        i += 1;
    }
    let decl = ClassDecl {
        attrs: Vec::new(),
        doc: ctx.doc_before(ctx.line_byte(n), false),
        kind: ClassKind::Class,
        name: None,
        is_abstract,
        is_final,
        readonly,
        extends,
        implements,
        backing_type: None,
        members,
        line: ctx.line_of(n),
        kw_line: ctx.line_of(n),
        end_line: ctx.end_line_of(n),
        mod_err,
        mod_err_line,
        name_span: Span::default(),
        span: ctx.span(n),
    };
    (decl, args)
}

/// The modifier nodes of an `anonymous_class_modifiers` list, left to right.
fn modifier_list<'a>(ctx: &Ctx, n: &'a PNode) -> Vec<&'a PNode> {
    let c = children(n);
    if c.len() == 2 {
        let mut out = modifier_list(ctx, &c[0]);
        out.push(&c[1]);
        out
    } else {
        vec![n]
    }
}

fn match_expr(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    // match: T_MATCH '(' expr ')' '{' match_arm_list '}'
    let c = children(n);
    let subject = expr_node(ctx, &c[2]);
    let arms = match_arm_list(ctx, &c[5]);
    expr(ExprKind::Match(boxed(subject), arms), line, span)
}

fn match_arm_list(ctx: &Ctx, n: &PNode) -> Vec<MatchArm> {
    // match_arm_list: <empty> | non_empty_match_arm_list possible_comma
    let c = children(n);
    if c.is_empty() {
        return Vec::new();
    }
    // non_empty_match_arm_list: match_arm | non_empty_match_arm_list ',' match_arm
    let mut out = Vec::new();
    fn rec(ctx: &Ctx, n: &PNode, out: &mut Vec<MatchArm>) {
        let c = children(n);
        if c.len() == 3 {
            rec(ctx, &c[0], out);
            out.push(match_arm(ctx, &c[2]));
        } else {
            out.push(match_arm(ctx, &c[0]));
        }
    }
    rec(ctx, &c[0], &mut out);
    out
}

fn match_arm(ctx: &Ctx, n: &PNode) -> MatchArm {
    // match_arm: match_arm_cond_list possible_comma T_DOUBLE_ARROW expr | T_DEFAULT possible_comma T_DOUBLE_ARROW expr
    let c = children(n);
    if ctx.is_kw(&c[0], "default") {
        MatchArm {
            conds: None,
            body: expr_node(ctx, c.last().unwrap()),
        }
    } else {
        // match_arm_cond_list: expr | match_arm_cond_list ',' expr
        let mut conds = Vec::new();
        fn rec(ctx: &Ctx, n: &PNode, out: &mut Vec<Expr>) {
            let c = children(n);
            if c.len() == 3 {
                rec(ctx, &c[0], out);
                out.push(expr_node(ctx, &c[2]));
            } else {
                out.push(expr_node(ctx, &c[0]));
            }
        }
        rec(ctx, &c[0], &mut conds);
        MatchArm {
            conds: Some(conds),
            body: expr_node(ctx, c.last().unwrap()),
        }
    }
}

// ---------------------------------------------------------------------------
// inline functions (closures / arrow fns)
// ---------------------------------------------------------------------------

fn inline_function(
    ctx: &Ctx,
    n: &PNode,
    line: u32,
    attrs: Vec<Attribute>,
    is_static: bool,
    span: Span,
) -> Expr {
    // inline_function:
    //   function returns_ref backup_doc_comment '(' parameter_list ')' lexical_vars return_type backup_fn_flags '{' inner_statement_list '}' backup_fn_flags
    //   fn returns_ref backup_doc_comment '(' parameter_list ')' return_type T_DOUBLE_ARROW backup_fn_flags backup_lex_pos expr backup_fn_flags
    let c = children(n);
    let by_ref = returns_ref(ctx, &c[1]);
    let keyword = ctx.line_byte(&c[0]);
    let parameters = ctx.line_byte(&c[3]);
    // The inline declaration consumes the pending doc comment immediately
    // before its parameter list. A doc comment after the keyword can replace
    // one that was already pending before the keyword.
    let start = ctx.tokens.partition_point(|token| token.start < keyword);
    let end = ctx.tokens.partition_point(|token| token.start < parameters);
    let doc_span = ctx.tokens[start..end]
        .iter()
        .rfind(|token| token.kind == php_lexer::TokenKind::DocComment)
        .map(|token| Span {
            start: token.start as u32,
            end: token.end as u32,
        })
        .or_else(|| ctx.doc_span_before(parameters, false));
    let doc = doc_span.map(|span| ctx.src[span.start as usize..span.end as usize].to_vec());
    let params = parameter_list(ctx, &c[4]);
    if ctx.is_kw(&c[0], "fn") {
        // arrow function: find return_type, then the body expr
        let return_type = return_type(ctx, &c[6]);
        // body expr is the R_EXPR child
        let body = c
            .iter()
            .find(|x| ridx_if(x) == Some(zend_y::R_EXPR))
            .map(|x| expr_node(ctx, x))
            .unwrap_or_else(|| expr(ExprKind::Int(0), line, span));
        expr(
            ExprKind::ArrowFn(Box::new(ArrowFn {
                is_static,
                by_ref,
                params,
                return_type,
                body: boxed(body),
                attrs,
                doc,
                doc_span,
                kw_line: ctx.line_of(&c[0]),
            })),
            line,
            span,
        )
    } else {
        // closure: function returns_ref backup_doc_comment '(' parameter_list ')'
        //           lexical_vars return_type backup_fn_flags '{' inner_statement_list '}' backup_fn_flags
        let uses = lexical_vars(ctx, &c[6]);
        let return_type = return_type(ctx, &c[7]);
        let mut body = Vec::new();
        top_statement_list(ctx, &c[10], &mut body);
        expr(
            ExprKind::Closure(Box::new(Closure {
                is_static,
                by_ref,
                params,
                uses,
                return_type,
                body,
                attrs,
                doc,
                doc_span,
                kw_line: ctx.line_of(&c[0]),
            })),
            line,
            span,
        )
    }
}

fn lexical_vars(ctx: &Ctx, n: &PNode) -> Vec<ClosureUse> {
    // lexical_vars: <empty> | T_USE '(' lexical_var_list possible_comma ')'
    let c = children(n);
    if c.is_empty() || c.len() < 3 {
        return Vec::new();
    }
    // lexical_var_list: lexical_var_list ',' lexical_var | lexical_var
    let mut out = Vec::new();
    fn rec(ctx: &Ctx, n: &PNode, out: &mut Vec<ClosureUse>) {
        let c = children(n);
        if c.len() == 3 {
            rec(ctx, &c[0], out);
            out.push(lexical_var(ctx, &c[2]));
        } else if c.len() == 1 {
            out.push(lexical_var(ctx, &c[0]));
        }
    }
    rec(ctx, &c[2], &mut out);
    out
}

fn lexical_var(ctx: &Ctx, n: &PNode) -> ClosureUse {
    // lexical_var: T_VARIABLE | ampersand T_VARIABLE
    let c = children(n);
    if c.len() == 2 {
        ClosureUse {
            name: var_name(ctx, &c[1]),
            by_ref: true,
            name_span: ctx.span(&c[1]),
            span: ctx.span(n),
        }
    } else {
        ClosureUse {
            name: var_name(ctx, &c[0]),
            by_ref: false,
            name_span: ctx.span(&c[0]),
            span: ctx.span(n),
        }
    }
}

// ---------------------------------------------------------------------------
// scalars
// ---------------------------------------------------------------------------

fn scalar(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    // scalar: T_LNUMBER | T_DNUMBER | heredoc/nowdoc | dereferenceable_scalar | constant | class_constant
    let c = children(n);
    let first = &c[0];
    if let Node::Term { .. } = first {
        let t = ctx.tok_text(first);
        // `<<<`, `b<<<`, `B<<<`
        if t.starts_with(b"<<<")
            || (t.len() > 3 && t[0].eq_ignore_ascii_case(&b'b') && t[1..].starts_with(b"<<<"))
        {
            // T_START_HEREDOC ... T_END_HEREDOC
            return heredoc(ctx, n);
        }
        // number literal
        return crate::build_num(ctx.src, t, line, span);
    }
    match ridx(first) {
        zend_y::R_DEREFERENCEABLE_SCALAR => dereferenceable_scalar(ctx, first, line),
        zend_y::R_CONSTANT => constant(ctx, first, line),
        zend_y::R_CLASS_CONSTANT => class_constant(ctx, first, line),
        _ => panic!("unhandled scalar"),
    }
}

fn dereferenceable_scalar(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    // T_ARRAY '(' array_pair_list ')' | '[' array_pair_list ']' | T_CONSTANT_ENCAPSED_STRING | '"' encaps_list '"'
    let c = children(n);
    let first = &c[0];
    if let Node::Term { .. } = first {
        let t = ctx.tok_text(first);
        if t.eq_ignore_ascii_case(b"array") {
            let items = array_pair_list(ctx, &c[2]);
            return expr(ExprKind::Array(ArraySyntax::Long, items), line, span);
        }
        if t == b"[" {
            let items = array_pair_list(ctx, &c[1]);
            return expr(ExprKind::Array(ArraySyntax::Short, items), line, span);
        }
        if t == b"\"" || t == b"b\"" {
            let parts = decode_parts(encaps_list(ctx, &c[1]), b'"');
            return crate::encaps_to_expr(parts, line, span);
        }
        // T_CONSTANT_ENCAPSED_STRING
        return crate::build_const_string(ctx.src, t, line, span);
    }
    panic!("unhandled dereferenceable_scalar")
}

fn constant(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    // constant: name | magic constants
    let c = children(n);
    let first = &c[0];
    if let Node::Term { .. } = first {
        return expr(
            ExprKind::Magic(magic_const(ctx.tok_text(first))),
            line,
            span,
        );
    }
    expr(ExprKind::Const(name_from_tok(ctx, first)), line, span)
}

fn magic_const(t: &[u8]) -> MagicConst {
    // The scanner already recognized the token. Preserve its original
    // spelling and compare without allocating a lowercase copy.
    const NAMES: [(&[u8], MagicConst); 8] = [
        (b"__line__", MagicConst::Line),
        (b"__file__", MagicConst::File),
        (b"__dir__", MagicConst::Dir),
        (b"__trait__", MagicConst::Trait),
        (b"__method__", MagicConst::Method),
        (b"__function__", MagicConst::Function),
        (b"__property__", MagicConst::Property),
        (b"__namespace__", MagicConst::Namespace),
    ];
    NAMES
        .iter()
        .find_map(|&(name, kind)| t.eq_ignore_ascii_case(name).then_some(kind))
        .unwrap_or(MagicConst::Class)
}

fn class_constant(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    // class_constant: (class_name|variable_class_name) T_DOUBLE_COLON (identifier | '{' expr '}')
    let c = children(n);
    let class = if ridx(&c[0]) == zend_y::R_CLASS_NAME {
        let name = name_from_class_name(ctx, &c[0]);
        expr(ExprKind::Name(name), line, ctx.span(&c[0]))
    } else {
        // variable_class_name: fully_dereferenceable
        fully_dereferenceable(ctx, &children(&c[0])[0], line)
    };
    let member = if ctx.is_tok(&c[2], b'{') {
        MemberName::Expr(boxed(expr_node(ctx, &c[3])))
    } else {
        MemberName::Ident(ctx.text(&c[2]).to_vec())
    };
    expr(ExprKind::ClassConst(boxed(class), member), line, span)
}

fn fully_dereferenceable(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    // fully_dereferenceable: variable | '(' expr ')' | dereferenceable_scalar | class_constant | new_dereferenceable
    let c = children(n);
    match ridx(&c[0]) {
        zend_y::R_VARIABLE => expr_from_variable(ctx, &c[0]),
        zend_y::R_DEREFERENCEABLE_SCALAR => dereferenceable_scalar(ctx, &c[0], line),
        zend_y::R_CLASS_CONSTANT => class_constant(ctx, &c[0], line),
        zend_y::R_NEW_DEREFERENCEABLE => new_expr(ctx, &c[0], line),
        // '(' expr ')' keeps `ZEND_PARENTHESIZED_STATIC_PROP`, so
        // `(parent::$p)::get()` is a plain static call, not a parent hook call
        _ => {
            let inner = expr_node(ctx, &c[1]);
            let line = inner.line;
            expr(ExprKind::Parenthesized(boxed(inner)), line, span)
        }
    }
}

// ---------------------------------------------------------------------------
// variables and member access
// ---------------------------------------------------------------------------

fn expr_from_variable(ctx: &Ctx, n: &PNode) -> Expr {
    let line = ctx.line_of(n);
    variable_forms(ctx, n, line)
}

fn expr_from_simple_variable(ctx: &Ctx, n: &PNode) -> Expr {
    let span = ctx.span(n);
    // simple_variable: T_VARIABLE | '$' '{' expr '}' | '$' simple_variable
    let c = children(n);
    let line = ctx.line_of(n);
    match c.len() {
        1 => expr(ExprKind::Var(var_name(ctx, &c[0])), line, span),
        4 => expr(ExprKind::VarVar(boxed(expr_node(ctx, &c[2]))), line, span),
        _ => {
            let inner = expr_from_simple_variable(ctx, &c[1]);
            expr(ExprKind::VarVar(boxed(inner)), line, span)
        }
    }
}

/// variable: callable_variable | static_member | array_object_dereferenceable (->|?->) property_name
/// callable_variable: simple_variable | aod '[' expr ']' | aod (->|?->) property_name argument_list | function_call
fn variable_forms(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    let c = children(n);
    match ridx(&c[0]) {
        zend_y::R_CALLABLE_VARIABLE => callable_variable(ctx, &c[0], line),
        zend_y::R_STATIC_MEMBER => {
            // static_member: class_name '::' simple_variable | variable_class_name '::' simple_variable
            let sc = children(&c[0]);
            let class = if ridx(&sc[0]) == zend_y::R_CLASS_NAME {
                let name = name_from_class_name(ctx, &sc[0]);
                expr(ExprKind::Name(name), line, ctx.span(&sc[0]))
            } else {
                fully_dereferenceable(ctx, &children(&sc[0])[0], line)
            };
            let prop = expr_from_simple_variable(ctx, &sc[2]);
            expr(ExprKind::StaticProp(boxed(class), boxed(prop)), line, span)
        }
        _ => {
            // array_object_dereferenceable T_OBJECT_OPERATOR property_name
            // array_object_dereferenceable T_NULLSAFE_OBJECT_OPERATOR property_name
            let obj = array_object_dereferenceable(ctx, &c[0], line);
            let (nullsafe, name_node) = if ctx.is_kw(&c[1], "?->") {
                (true, &c[2])
            } else {
                (false, &c[2])
            };
            let name = property_name(ctx, name_node);
            let kind = if nullsafe {
                ExprKind::NullsafeProp
            } else {
                ExprKind::Prop
            };
            expr(kind(boxed(obj), name), line, span)
        }
    }
}

fn property_name(ctx: &Ctx, n: &PNode) -> MemberName {
    // property_name: T_STRING | '{' expr '}' | simple_variable
    let c = children(n);
    if c.len() == 1 {
        if ridx_if(&c[0]) == Some(zend_y::R_SIMPLE_VARIABLE) {
            return MemberName::Expr(boxed(expr_from_simple_variable(ctx, &c[0])));
        }
        return MemberName::Ident(ctx.text(&c[0]).to_vec());
    }
    MemberName::Expr(boxed(expr_node(ctx, &c[1])))
}

fn array_object_dereferenceable(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    // array_object_dereferenceable: fully_dereferenceable | constant
    let c = children(n);
    if ridx(&c[0]) == zend_y::R_CONSTANT {
        constant(ctx, &c[0], line)
    } else {
        fully_dereferenceable(ctx, &c[0], line)
    }
}

fn callable_variable(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    let c = children(n);
    match ridx(&c[0]) {
        zend_y::R_SIMPLE_VARIABLE => expr_from_simple_variable(ctx, &c[0]),
        zend_y::R_FUNCTION_CALL => function_call(ctx, &c[0], line),
        _ => {
            // array_object_dereferenceable '[' optional_expr ']'
            // array_object_dereferenceable (->|?->) property_name argument_list
            let base = array_object_dereferenceable(ctx, &c[0], line);
            if ctx.is_tok(&c[1], b'[') {
                let idx = optional_expr(ctx, &c[2]);
                expr(ExprKind::Dim(boxed(base), idx.map(boxed)), line, span)
            } else {
                let nullsafe = ctx.is_kw(&c[1], "?->");
                let name = property_name(ctx, &c[2]);
                let args = argument_list_node(ctx, &c[3]);
                // DO_FCALL's line is the method name, not `->`
                // (zend_compile_method_call: zend_ast_get_lineno(method_ast))
                let line = ctx.line_of(&c[2]);
                match (nullsafe, args) {
                    (false, None) => {
                        expr(ExprKind::MethodCall(boxed(base), name, None), line, span)
                    }
                    (true, None) => expr(
                        ExprKind::NullsafeMethodCall(boxed(base), name, None),
                        line,
                        span,
                    ),
                    (false, Some(a)) => {
                        expr(ExprKind::MethodCall(boxed(base), name, Some(a)), line, span)
                    }
                    (true, Some(a)) => expr(
                        ExprKind::NullsafeMethodCall(boxed(base), name, Some(a)),
                        line,
                        span,
                    ),
                }
            }
        }
    }
}

fn function_call(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    let span = ctx.span(n);
    // function_call: name argument_list | T_READONLY argument_list
    //              | class_name '::' member_name argument_list | variable_class_name '::' member_name argument_list
    //              | callable_expr argument_list
    let c = children(n);
    // Find argument_list (last child).
    let al = c.last().unwrap();
    let args = if ridx_if(al) == Some(zend_y::R_ARGUMENT_LIST) {
        argument_list_node(ctx, al)
    } else {
        None
    };
    // name argument_list
    if ridx(&c[0]) == zend_y::R_NAME && c.len() == 2 {
        let name = name_from_tok(ctx, &c[0]);
        let callee = expr(ExprKind::Name(name), line, ctx.span(&c[0]));
        return make_call(callee, args, line, span);
    }
    // T_READONLY argument_list: Zend builds a *string* callee, so the lookup
    // is global and never namespace-resolved (zend_language_parser.y:1448)
    if ctx.is_kw(&c[0], "readonly") && c.len() == 2 {
        let callee = expr(ExprKind::Str(b"readonly".to_vec()), line, ctx.span(&c[0]));
        return make_call(callee, args, line, span);
    }
    // class_name '::' member_name argument_list
    if c.len() == 4 && ridx_if(&c[1]).is_none() && ctx.is_kw(&c[1], "::") {
        let class = if ridx(&c[0]) == zend_y::R_CLASS_NAME {
            let name = name_from_class_name(ctx, &c[0]);
            expr(ExprKind::Name(name), line, ctx.span(&c[0]))
        } else {
            fully_dereferenceable(ctx, &children(&c[0])[0], line)
        };
        let member = member_name(ctx, &c[2]);
        // same as a method call: the member name's line, not the class
        let line = ctx.line_of(&c[2]);
        return expr(ExprKind::StaticCall(boxed(class), member, args), line, span);
    }
    // callable_expr argument_list. The call line is CG(zend_lineno) once
    // `(` is the lookahead, i.e. the line of the argument list
    // (zend_language_parser.y callable_expr argument_list).
    let callee = callable_expr(ctx, &c[0], line);
    let line = ctx.line_of(al);
    make_call(callee, args, line, span)
}

fn make_call(callee: Expr, args: Option<Vec<Arg>>, line: u32, span: Span) -> Expr {
    // `callable_expr argument_list` is always a dynamic call (ZEND_AST_CALL):
    // `$o->m()` and `Foo::m()` have their own grammar rules, so a member access
    // reaching here came from `(...)` or a variable and must not become one
    // (zend_compile_call / zend_compile_dynamic_call).
    expr(ExprKind::Call(Box::new(callee), args), line, span)
}

fn member_name(ctx: &Ctx, n: &PNode) -> MemberName {
    // member_name: identifier | '{' expr '}' | simple_variable
    let c = children(n);
    match &c[0] {
        x if ridx_if(x) == Some(zend_y::R_SIMPLE_VARIABLE) => {
            MemberName::Expr(boxed(expr_from_simple_variable(ctx, x)))
        }
        _ => {
            if c.len() == 3 {
                MemberName::Expr(boxed(expr_node(ctx, &c[1])))
            } else {
                MemberName::Ident(ctx.text(&c[0]).to_vec())
            }
        }
    }
}

fn callable_expr(ctx: &Ctx, n: &PNode, line: u32) -> Expr {
    // callable_expr: callable_variable | '(' expr ')' | dereferenceable_scalar | new_dereferenceable
    let c = children(n);
    match ridx(&c[0]) {
        zend_y::R_CALLABLE_VARIABLE => callable_variable(ctx, &c[0], line),
        zend_y::R_DEREFERENCEABLE_SCALAR => dereferenceable_scalar(ctx, &c[0], line),
        zend_y::R_NEW_DEREFERENCEABLE => new_expr(ctx, &c[0], line),
        _ => expr_node(ctx, &c[1]),
    }
}

fn new_variable_chain(ctx: &Ctx, n: &PNode) -> Expr {
    let span = ctx.span(n);
    // new_variable: simple_variable | new_variable '[' optional_expr ']'
    //             | new_variable (->|?->) property_name | class_name '::' simple_variable
    //             | new_variable '::' simple_variable
    let c = children(n);
    let line = ctx.line_of(n);
    // Only the bare T_STATIC token is a class-name keyword here: a nested
    // new_variable whose first token happens to be `static` (e.g. the base of
    // `static::$m[static::class]`) must take the chain path instead.
    if (ridx_if(&c[0]).is_none() && ctx.is_kw(&c[0], "static"))
        || ridx_if(&c[0]) == Some(zend_y::R_CLASS_NAME) && c.len() == 3 && ctx.is_kw(&c[1], "::")
    {
        // the synthetic `static` class name spans the keyword
        let kw_span = ctx.span(&c[0]);
        // `static` in a class-name position is the late-static-binding keyword,
        // not a constant: compile_class_ref resolves self/parent/static by name.
        let class = if ridx(&c[0]) == zend_y::R_CLASS_NAME {
            expr(
                ExprKind::Name(name_from_class_name(ctx, &c[0])),
                line,
                kw_span,
            )
        } else {
            expr(
                ExprKind::Name(Name {
                    kind: NameKind::Unqualified,
                    text: b"static".to_vec(),
                    span: kw_span,
                }),
                line,
                kw_span,
            )
        };
        let prop = expr_from_simple_variable(ctx, &c[2]);
        return expr(ExprKind::StaticProp(boxed(class), boxed(prop)), line, span);
    }
    if ridx(&c[0]) == zend_y::R_SIMPLE_VARIABLE && c.len() == 1 {
        return expr_from_simple_variable(ctx, &c[0]);
    }
    // chains
    let base = new_variable_chain(ctx, &c[0]);
    if ctx.is_tok(&c[1], b'[') {
        let idx = optional_expr(ctx, &c[2]);
        return expr(ExprKind::Dim(boxed(base), idx.map(boxed)), line, span);
    }
    if ctx.is_kw(&c[1], "::") {
        let prop = expr_from_simple_variable(ctx, &c[2]);
        return expr(ExprKind::StaticProp(boxed(base), boxed(prop)), line, span);
    }
    let name = property_name(ctx, &c[2]);
    let kind = if ctx.is_kw(&c[1], "?->") {
        ExprKind::NullsafeProp
    } else {
        ExprKind::Prop
    };
    expr(kind(boxed(base), name), line, span)
}

// ---------------------------------------------------------------------------
// array pairs / encapsulated strings / heredocs
// ---------------------------------------------------------------------------

fn array_pair_list(ctx: &Ctx, n: &PNode) -> Vec<Option<ArrayItem>> {
    // array_pair_list: non_empty_array_pair_list
    let c = children(n);
    // non_empty_array_pair_list: non_empty_array_pair_list ',' possible_array_pair | possible_array_pair
    let mut out: Vec<Option<ArrayItem>> = Vec::new();
    fn rec(ctx: &Ctx, n: &PNode, out: &mut Vec<Option<ArrayItem>>) {
        let c = children(n);
        if c.len() == 3 {
            rec(ctx, &c[0], out);
            out.push(possible_array_pair(ctx, &c[2]));
        } else if c.len() == 1 {
            out.push(possible_array_pair(ctx, &c[0]));
        }
    }
    rec(ctx, &c[0], &mut out);
    // zend_ast_list_rtrim: a trailing empty element is dropped ([1, 2,] / [])
    if matches!(out.last(), Some(None)) {
        out.pop();
    }
    out
}

fn possible_array_pair(ctx: &Ctx, n: &PNode) -> Option<ArrayItem> {
    // possible_array_pair: <empty> | array_pair
    let c = children(n);
    if c.is_empty() {
        return None;
    }
    Some(array_pair(ctx, &c[0]))
}

fn array_pair(ctx: &Ctx, n: &PNode) -> ArrayItem {
    let span = ctx.span(n);
    // array_pair: expr T_DOUBLE_ARROW expr | expr | expr T_DOUBLE_ARROW ampersand variable
    //           | ampersand variable | T_ELLIPSIS expr
    //           | expr T_DOUBLE_ARROW T_LIST '(' array_pair_list ')' | T_LIST '(' array_pair_list ')'
    let c = children(n);
    let line = ctx.line_of(n);
    if ctx.is_kw(&c[0], "...") {
        return ArrayItem {
            key: None,
            value: expr_node(ctx, &c[1]),
            by_ref: false,
            unpack: true,
        };
    }
    // array_pair: ampersand variable — ampersand is a nonterminal here
    if ridx_if(&c[0]) == Some(zend_y::R_AMPERSAND) {
        return ArrayItem {
            key: None,
            value: expr_from_variable(ctx, &c[1]),
            by_ref: true,
            unpack: false,
        };
    }
    if matches!(c[0], Node::Term { .. }) && ctx.is_kw(&c[0], "list") {
        // nested list in array literal: T_LIST '(' array_pair_list ')'
        let items = array_pair_list(ctx, &c[2]);
        return ArrayItem {
            key: None,
            value: expr(ExprKind::Array(ArraySyntax::List, items), line, span),
            by_ref: false,
            unpack: false,
        };
    }
    // expr-led
    let value = expr_node(ctx, &c[0]);
    if c.len() == 1 {
        return ArrayItem {
            key: None,
            value,
            by_ref: false,
            unpack: false,
        };
    }
    // T_DOUBLE_ARROW …
    if ridx_if(&c[2]) == Some(zend_y::R_AMPERSAND) {
        return ArrayItem {
            key: Some(value),
            value: expr_from_variable(ctx, &c[3]),
            by_ref: true,
            unpack: false,
        };
    }
    if matches!(c[2], Node::Term { .. }) && ctx.is_kw(&c[2], "list") {
        // expr T_DOUBLE_ARROW T_LIST '(' array_pair_list ')'
        let items = array_pair_list(ctx, &c[4]);
        return ArrayItem {
            key: Some(value),
            value: expr(ExprKind::Array(ArraySyntax::List, items), line, span),
            by_ref: false,
            unpack: false,
        };
    }
    ArrayItem {
        key: Some(value),
        value: expr_node(ctx, &c[2]),
        by_ref: false,
        unpack: false,
    }
}

/// Decode escape sequences in the literal chunks of "..." / `...` strings.
fn decode_parts(parts: Vec<EncapsPart>, quote: u8) -> Vec<EncapsPart> {
    parts
        .into_iter()
        .map(|p| match p {
            EncapsPart::Lit(l) => EncapsPart::Lit(crate::lit::unescape_double(&l, quote)),
            e => e,
        })
        .collect()
}

fn encaps_list(ctx: &Ctx, n: &PNode) -> Vec<EncapsPart> {
    // encaps_list: encaps_list encaps_var | encaps_list T_ENCAPSED_AND_WHITESPACE
    //            | encaps_var | T_ENCAPSED_AND_WHITESPACE encaps_var
    let _c = children(n);
    let mut out = Vec::new();
    fn rec(ctx: &Ctx, n: &PNode, out: &mut Vec<EncapsPart>) {
        let c = children(n);
        match c.len() {
            2 if matches!(c[0], Node::Nonterm { .. }) => {
                // encaps_list encaps_var | encaps_list T_ENCAPSED_AND_WHITESPACE
                rec(ctx, &c[0], out);
                push_encaps_child(ctx, &c[1], out);
            }
            2 => {
                // T_ENCAPSED_AND_WHITESPACE encaps_var
                push_encaps_child(ctx, &c[0], out);
                push_encaps_child(ctx, &c[1], out);
            }
            1 => push_encaps_child(ctx, &c[0], out),
            _ => {}
        }
    }
    rec(ctx, n, &mut out);
    out
}

fn push_encaps_child(ctx: &Ctx, n: &PNode, out: &mut Vec<EncapsPart>) {
    match n {
        Node::Term { .. } => out.push(EncapsPart::Lit(ctx.tok_text(n).to_vec())),
        Node::Nonterm { .. } if ridx(n) == zend_y::R_ENCAPS_VAR => {
            out.push(encaps_part(ctx, n));
        }
        _ => {}
    }
}

/// `encaps_var`, tagging the `${...}` forms so the compiler can warn.
fn encaps_part(ctx: &Ctx, n: &PNode) -> EncapsPart {
    let c = children(n);
    let dollar = c.first().is_some_and(|t| ctx.text(t) == b"${");
    if !dollar {
        return EncapsPart::Expr(encaps_var(ctx, n));
    }
    // T_DOLLAR_OPEN_CURLY_BRACES expr '}' is the variable-variable form
    let var_var = c.get(1).is_some_and(|x| ridx_if(x) == Some(zend_y::R_EXPR));
    EncapsPart::DollarCurly(encaps_var(ctx, n), var_var)
}

fn encaps_var(ctx: &Ctx, n: &PNode) -> Expr {
    let span = ctx.span(n);
    // encaps_var: T_VARIABLE | T_VARIABLE '[' encaps_var_offset ']' | T_VARIABLE (->|?->) T_STRING
    //           | T_DOLLAR_OPEN_CURLY_BRACES expr '}' | T_DOLLAR_OPEN_CURLY_BRACES T_STRING_VARNAME '}'
    //           | T_DOLLAR_OPEN_CURLY_BRACES T_STRING_VARNAME '[' expr ']' '}'
    //           | T_CURLY_OPEN variable '}'
    let c = children(n);
    let line = ctx.line_of(n);
    match c.len() {
        1 => expr(ExprKind::Var(var_name(ctx, &c[0])), line, span),
        4 => {
            // T_VARIABLE '[' encaps_var_offset ']'
            let base = expr(ExprKind::Var(var_name(ctx, &c[0])), line, ctx.span(&c[0]));
            let idx = encaps_var_offset(ctx, &c[2]);
            expr(ExprKind::Dim(boxed(base), Some(boxed(idx))), line, span)
        }
        3 => {
            if ctx.text(&c[0]) == b"${" {
                if ridx_if(&c[1]) == Some(zend_y::R_EXPR) {
                    // T_DOLLAR_OPEN_CURLY_BRACES expr '}'
                    expr(ExprKind::VarVar(boxed(expr_node(ctx, &c[1]))), line, span)
                } else {
                    // T_DOLLAR_OPEN_CURLY_BRACES T_STRING_VARNAME '}'
                    expr(
                        ExprKind::Var(ctx.text(&c[1]).to_vec()),
                        line,
                        ctx.span(&c[1]),
                    )
                }
            } else if ridx_if(&c[1]) == Some(zend_y::R_VARIABLE) {
                // T_CURLY_OPEN variable '}'
                expr_from_variable(ctx, &c[1])
            } else {
                // T_VARIABLE (->|?->) T_STRING
                let base = expr(ExprKind::Var(var_name(ctx, &c[0])), line, ctx.span(&c[0]));
                let name = ctx.text(&c[2]).to_vec();
                let kind = if ctx.is_kw(&c[1], "?->") {
                    ExprKind::NullsafeProp
                } else {
                    ExprKind::Prop
                };
                expr(kind(boxed(base), MemberName::Ident(name)), line, span)
            }
        }
        6 => {
            // T_DOLLAR_OPEN_CURLY_BRACES T_STRING_VARNAME '[' expr ']' '}'
            let base = expr(
                ExprKind::Var(ctx.text(&c[1]).to_vec()),
                line,
                ctx.span(&c[1]),
            );
            let idx = expr_node(ctx, &c[3]);
            expr(ExprKind::Dim(boxed(base), Some(boxed(idx))), line, span)
        }
        _ => {
            // T_DOLLAR_OPEN_CURLY_BRACES expr '}' | T_DOLLAR_OPEN_CURLY_BRACES T_STRING_VARNAME '}'
            if ridx_if(&c[1]) == Some(zend_y::R_EXPR) {
                expr(ExprKind::VarVar(boxed(expr_node(ctx, &c[1]))), line, span)
            } else {
                expr(
                    ExprKind::Var(ctx.text(&c[1]).to_vec()),
                    line,
                    ctx.span(&c[1]),
                )
            }
        }
    }
}

fn encaps_var_offset(ctx: &Ctx, n: &PNode) -> Expr {
    let span = ctx.span(n);
    // encaps_var_offset: T_STRING | T_NUM_STRING | '-' T_NUM_STRING | T_VARIABLE
    let c = children(n);
    let line = ctx.line_of(n);
    if c.len() == 2 {
        let neg = b"-".to_vec();
        let mut text = neg;
        text.extend_from_slice(ctx.text(&c[1]));
        return crate::build_num_offset(&text, line, span);
    }
    let t = ctx.text(&c[0]);
    if t.first() == Some(&b'$') {
        expr(ExprKind::Var(var_name(ctx, &c[0])), line, span)
    } else if t.iter().all(u8::is_ascii_digit) {
        crate::build_num_offset(t, line, span)
    } else {
        expr(ExprKind::Str(t.to_vec()), line, span)
    }
}

fn backticks_parts(ctx: &Ctx, n: &PNode) -> Vec<EncapsPart> {
    // backticks_expr: <empty> | T_ENCAPSED_AND_WHITESPACE | encaps_list
    let c = children(n);
    if c.is_empty() {
        return Vec::new();
    }
    if c.len() == 1 && matches!(c[0], Node::Term { .. }) {
        return vec![EncapsPart::Lit(ctx.tok_text(&c[0]).to_vec())];
    }
    encaps_list(ctx, &c[0])
}

fn heredoc(ctx: &Ctx, n: &PNode) -> Expr {
    let span = ctx.span(n);
    // scalar heredoc productions:
    //   T_START_HEREDOC T_ENCAPSED_AND_WHITESPACE T_END_HEREDOC
    //   T_START_HEREDOC T_END_HEREDOC
    //   T_START_HEREDOC encaps_list T_END_HEREDOC
    let c = children(n);
    let start = ctx.tok_text(&c[0]);
    let end = ctx.tok_text(c.last().unwrap());
    let nowdoc = start.contains(&b'\'');
    let indent = end.iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
    let raw: Vec<EncapsPart> = if c.len() == 3 && matches!(c[1], Node::Term { .. }) {
        vec![EncapsPart::Lit(ctx.tok_text(&c[1]).to_vec())]
    } else if c.len() == 3 {
        encaps_list(ctx, &c[1])
    } else {
        Vec::new()
    };
    let parts = crate::heredoc_parts(start, end, raw, indent, nowdoc);
    // the scanner has already counted the opening newline, so the heredoc's
    // AST line is where its body starts (`zend_ast_create_zval_with_lineno`)
    let line = if c.len() == 3 {
        ctx.line_of(&c[1])
    } else {
        ctx.line_of(c.last().unwrap())
    };
    crate::encaps_to_expr(parts, line, span)
}
