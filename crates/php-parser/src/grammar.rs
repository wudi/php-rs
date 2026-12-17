//! Strict shift/reduce driver for the generated PHP grammar tables.

use lrlex::DefaultLexeme;
use lrpar::Lexeme;
use php_lexer::Token;

pub(super) struct Grammar {
    start: usize,
    eof: u32,
    actions: PackedRows,
    inner_rules: &'static [u8],
    offsets: &'static [u8],
    gotos: &'static [u8],
}

struct PackedRows {
    states: usize,
    indices: &'static [u8],
    blocks: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/grammar_tables.rs"));

impl PackedRows {
    fn get(&self, row: usize, col: usize) -> u16 {
        let slot = (col / BLOCK_WIDTH) * self.states + row;
        let block = usize::from(word(self.indices, slot));
        word(self.blocks, block + col % BLOCK_WIDTH)
    }
}

fn word(bytes: &[u8], slot: usize) -> u16 {
    u16::from_le_bytes(bytes.as_chunks::<2>().0[slot])
}

/// The tree builder and syntax check visit the same states. Syntax checks
/// only need the state stack, so their builder stores no values.
pub(super) trait BuildTree<'a>: Default {
    type Output;

    fn shift(&mut self, token: usize);
    fn reduce(&mut self, rule: u8, count: u8);
    fn finish(self, tokens: &'a [Token]) -> Self::Output;
}

#[derive(Default)]
pub(super) struct Check;

impl BuildTree<'_> for Check {
    type Output = ();

    fn shift(&mut self, _: usize) {}
    fn reduce(&mut self, _: u8, _: u8) {}
    fn finish(self, _: &[Token]) {}
}

impl Grammar {
    pub(super) fn parse<'a, B: BuildTree<'a>>(
        &self,
        tokens: &'a [Token],
        mut input: impl Iterator<Item = (usize, u32)>,
    ) -> Result<B::Output, DefaultLexeme<u32>> {
        let mut tree = B::default();
        // Only the top state needs an action row. Save just the goto
        // offset for each preceding state, ready for the next reduction.
        let mut offsets = Vec::with_capacity(32);
        let mut state = self.start;
        let eof = (tokens.len(), self.eof);
        let (mut index, mut terminal) = input.next().unwrap_or(eof);
        let mut last_shifted = tokens.len();
        loop {
            let action = self.actions.get(state, terminal as usize);
            match action {
                0 => {
                    let error = match tokens.get(index) {
                        Some(t) => DefaultLexeme::new(terminal, t.start, t.end - t.start),
                        None => {
                            let end = tokens.get(last_shifted).map_or(0, |token| token.end);
                            DefaultLexeme::new_faulty(self.eof, end, 0)
                        }
                    };
                    return Err(error);
                }
                ACCEPT => return Ok(tree.finish(tokens)),
                action if action & REDUCE != 0 => {
                    let mut count = ((action & !REDUCE) >> 8) as u8;
                    let rule = action as u8;
                    // Unit reductions leave the offset stack unchanged. A
                    // fused pair still contributes both nodes to the tree.
                    match count {
                        1 => {}
                        UNIT_PAIR.. => {
                            tree.reduce(self.inner_rules[usize::from(count - UNIT_PAIR)], 1);
                            count = 1;
                        }
                        0 => offsets.push(word(self.offsets, state)),
                        _ => offsets.truncate(offsets.len() + 1 - usize::from(count)),
                    }
                    let base = usize::from(*offsets.last().unwrap());
                    let next = word(self.gotos, base + usize::from(rule));
                    // The table encodes destinations one-based, reserving zero
                    // for a missing entry. Each valid reduction has a goto.
                    debug_assert_ne!(next, 0);
                    state = usize::from(next - 1);
                    tree.reduce(rule, count);
                }
                shift => {
                    debug_assert_ne!(terminal, self.eof);
                    offsets.push(word(self.offsets, state));
                    state = usize::from(shift - 1);
                    last_shifted = index;
                    tree.shift(index);
                    (index, terminal) = input.next().unwrap_or(eof);
                }
            }
        }
    }
}
