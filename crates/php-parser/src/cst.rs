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
    // One-based indices of the first and last terminal nodes, or zero for
    // subtrees that contain only empty productions.
    first: usize,
    last: usize,
}

impl PackedPositions {
    // This only occurs after the tree has grown beyond 32-bit node indices.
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
        let Node::Term { token } = self.nodes[index.checked_sub(1)?] else {
            unreachable!("cached boundary points to a terminal");
        };
        Some(self.token(token))
    }
}

#[derive(Default)]
pub(super) struct Builder {
    nodes: Vec<Node>,
    stack: Vec<Node>,
    wide: Vec<Positions>,
}

impl<'a> BuildTree<'a> for Builder {
    type Output = Cst<'a>;

    fn shift(&mut self, token: usize) {
        self.stack.push(Node::Term { token });
    }

    fn reduce(&mut self, ridx: u8, count: u8) {
        let pop = self.stack.len() - usize::from(count);
        let start = self.nodes.len();
        let children = &self.stack[pop..];

        // A terminal child gets its index as it is copied to the buffer.
        // A nonterminal child already records the terminals in its subtree.
        let edge = |(i, node): (usize, &Node), last| {
            let index = match *node {
                Node::Term { .. } => start + i + 1,
                Node::Nonterm { positions, .. } => {
                    let pos = positions.get(&self.wide);
                    if last { pos.last } else { pos.first }
                }
            };
            (index != 0).then_some(index)
        };
        let first = children
            .iter()
            .enumerate()
            .find_map(|v| edge(v, false))
            .unwrap_or(0);
        let last = children
            .iter()
            .enumerate()
            .rev()
            .find_map(|v| edge(v, true))
            .unwrap_or(0);
        let positions = PackedPositions::pack(Positions { start, first, last }, &mut self.wide);
        self.nodes.extend_from_slice(children);
        self.stack.truncate(pop);
        self.stack.push(Node::Nonterm {
            ridx,
            count,
            positions,
        });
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

#[cfg(test)]
mod tests {
    use super::*;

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
