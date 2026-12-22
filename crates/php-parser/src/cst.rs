//! Concrete syntax tree built directly into a contiguous node buffer.

use php_lexer::Token;

use crate::grammar::BuildTree;

#[derive(Clone, Copy)]
pub(crate) enum Node {
    Term {
        token: usize,
    },
    Nonterm {
        ridx: u8,
        count: u8,
        positions: PackedPositions,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct PackedPositions {
    start: u32,
    first: u32,
    last: u32,
}

#[derive(Clone, Copy)]
struct Positions {
    start: usize,
    // One-based indices of the first and last tokens, or zero for
    // subtrees that contain only empty productions.
    first: usize,
    last: usize,
}

impl PackedPositions {
    // This only occurs after a node or token index exceeds the packed range.
    // The other two words then store an index into the wide positions table.
    const WIDE: u32 = u32::MAX;

    fn pack(pos: Positions, wide: &mut Vec<Positions>) -> Self {
        if let [Ok(start), Ok(first), Ok(last)] =
            [pos.start, pos.first, pos.last].map(u32::try_from)
            && start != Self::WIDE
        {
            return Self { start, first, last };
        }
        let index = wide.len() as u64;
        wide.push(pos);
        Self {
            start: Self::WIDE,
            first: index as u32,
            last: (index >> 32) as u32,
        }
    }

    fn get(self, wide: &[Positions]) -> Positions {
        if self.start == Self::WIDE {
            let index = u64::from(self.first) | (u64::from(self.last) << 32);
            wide[index as usize]
        } else {
            Positions {
                start: self.start as usize,
                first: self.first as usize,
                last: self.last as usize,
            }
        }
    }
}

pub(crate) struct Cst<'a> {
    tokens: &'a [Token],
    nodes: Vec<Node>,
    wide: Vec<Positions>,
    root: Node,
}

impl Cst<'_> {
    pub(crate) fn root(&self) -> &Node {
        &self.root
    }

    pub(crate) fn token(&self, index: usize) -> &Token {
        &self.tokens[index]
    }

    pub(crate) fn children(&self, node: &Node) -> &[Node] {
        match *node {
            Node::Term { .. } => &[],
            Node::Nonterm {
                count, positions, ..
            } => {
                let start = positions.get(&self.wide).start;
                &self.nodes[start..start + usize::from(count)]
            }
        }
    }

    pub(crate) fn first(&self, node: &Node) -> Option<&Token> {
        match *node {
            Node::Term { token } => Some(self.token(token)),
            Node::Nonterm { positions, .. } => self.edge(positions.get(&self.wide).first),
        }
    }

    pub(crate) fn last(&self, node: &Node) -> Option<&Token> {
        match *node {
            Node::Term { token } => Some(self.token(token)),
            Node::Nonterm { positions, .. } => self.edge(positions.get(&self.wide).last),
        }
    }

    fn edge(&self, index: usize) -> Option<&Token> {
        Some(self.token(index.checked_sub(1)?))
    }
}

#[derive(Default)]
pub(super) struct Builder {
    nodes: Vec<Node>,
    stack: Vec<Node>,
    last_shifted: usize,
    wide: Vec<Positions>,
}

impl<'a> BuildTree<'a> for Builder {
    type Output = Cst<'a>;

    fn shift(&mut self, token: usize) {
        self.last_shifted = token + 1;
        self.stack.push(Node::Term { token });
    }

    #[inline]
    fn reduce(&mut self, ridx: u8, count: u8) {
        // Fixed arities let the optimizer inline the child copy and unroll
        // the boundary search for the common short productions.
        match count {
            0 => self.reduce_nodes(ridx, 0),
            1 => {
                // The parent's edges are identical, including empty subtrees.
                // Replace the top in place and save its old value as the child.
                let child = self.stack.last_mut().unwrap();
                let start = self.nodes.len();
                let (first, last) = match *child {
                    Node::Term { token } => (token + 1, token + 1),
                    Node::Nonterm { positions, .. } => {
                        let pos = positions.get(&self.wide);
                        (pos.first, pos.last)
                    }
                };
                let positions =
                    PackedPositions::pack(Positions { start, first, last }, &mut self.wide);
                self.nodes.push(*child);
                *child = Node::Nonterm {
                    ridx,
                    count,
                    positions,
                };
            }
            2 => self.reduce_nodes(ridx, 2),
            3 => self.reduce_nodes(ridx, 3),
            _ => self.reduce_nodes(ridx, count),
        }
    }

    fn finish(mut self, tokens: &'a [Token]) -> Cst<'a> {
        debug_assert_eq!(self.stack.len(), 1);
        Cst {
            tokens,
            root: self.stack.pop().expect("accepted parse tree"),
            nodes: self.nodes,
            wide: self.wide,
        }
    }
}

impl Builder {
    #[inline(always)]
    fn reduce_nodes(&mut self, ridx: u8, count: u8) {
        let pop = self.stack.len() - usize::from(count);
        let start = self.nodes.len();
        let children = &self.stack[pop..];

        // A reduction consumes a suffix of the stack. If it contains a
        // terminal, its right edge is always the last token shifted, even
        // when the production ends in nullable rules.
        let first = children
            .iter()
            .find_map(|node| match *node {
                Node::Term { token } => Some(token + 1),
                Node::Nonterm { positions, .. } => {
                    let first = positions.get(&self.wide).first;
                    (first != 0).then_some(first)
                }
            })
            .unwrap_or(0);
        let last = if first == 0 { 0 } else { self.last_shifted };
        let positions = PackedPositions::pack(Positions { start, first, last }, &mut self.wide);
        self.nodes.extend_from_slice(children);
        self.stack.truncate(pop);
        self.stack.push(Node::Nonterm {
            ridx,
            count,
            positions,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_boundaries_match_descendant_tokens() {
        fn verify<'a>(tree: &'a Cst<'_>, node: &Node) -> Option<(&'a Token, &'a Token)> {
            if let Node::Term { token } = *node {
                let t = tree.token(token);
                return Some((t, t));
            }
            let mut edges = None;
            for child in tree.children(node) {
                if let Some((first, last)) = verify(tree, child) {
                    edges.get_or_insert((first, last)).1 = last;
                }
            }
            assert_eq!(tree.first(node), edges.map(|(first, _)| first));
            assert_eq!(tree.last(node), edges.map(|(_, last)| last));
            edges
        }

        for src in [
            &b"<?php /* empty */"[..],
            b"<?php $a = []; $b = [42, /* gap */];",
            b"<?php function f() {} /* gap */ if ($x) { f(); } // trailing",
            b"<?php #[A] class C { function m($x) { return $x{0}; } }",
        ] {
            let (tokens, errors) = php_lexer::tokenize_and_errors(src, true);
            let tree = crate::parse_tree_with_offsets(src, &tokens, errors, true).unwrap();
            verify(&tree, tree.root());
        }
    }

    #[test]
    fn unit_reductions_keep_both_rules_and_their_token() {
        use crate::rules::{R_EXPR, R_SCALAR};

        for src in [&b"<?php echo /* gap */ 42;"[..], b"<?php $x{42};"] {
            let (tokens, errors) = php_lexer::tokenize_and_errors(src, true);
            let tree = crate::parse_tree_with_offsets(src, &tokens, errors, true).unwrap();
            let expr = tree
                .nodes
                .iter()
                .find(|n| {
                    matches!(n, Node::Nonterm { ridx, .. } if u32::from(*ridx) == R_EXPR)
                        && tree.first(n).is_some_and(|t| t.text(src) == b"42")
                })
                .unwrap();
            let [scalar @ Node::Nonterm { ridx, .. }] = tree.children(expr) else {
                panic!("expected a single scalar in the expression");
            };
            assert_eq!(u32::from(*ridx), R_SCALAR);
            let [Node::Term { token }] = tree.children(scalar) else {
                panic!("expected a single token in the scalar");
            };
            assert_eq!(tree.token(*token).text(src), b"42");
        }
    }

    #[test]
    fn wide_positions_round_trip() {
        let base = u32::MAX as usize;
        let mut wide = Vec::new();
        let a = PackedPositions::pack(
            Positions {
                start: base,
                first: base - 1,
                last: base,
            },
            &mut wide,
        );
        let b = PackedPositions::pack(
            Positions {
                start: base - 1,
                first: 0,
                last: base - 2,
            },
            &mut wide,
        );
        let a = a.get(&wide);
        let b = b.get(&wide);
        assert_eq!((a.start, a.first, a.last), (base, base - 1, base));
        assert_eq!((b.start, b.first, b.last), (base - 1, 0, base - 2));
        assert_eq!(wide.len(), 1);
    }
}
