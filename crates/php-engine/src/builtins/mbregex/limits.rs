//! Account for a greedy character run that the matcher can store as one
//! backtrack record. PHP's stack limit counts the logical choices instead.
use ferroni::regenc::OnigEncoding;

#[derive(Clone, Copy)]
pub(super) struct Run {
    initial: usize,
    multibyte_literal: bool,
}

impl Run {
    // Recognize only a single repeated atom. A span for a concatenation
    // or an alternative does not tell us the number of loop iterations.
    pub(super) fn parse(pattern: &[u8], enc: OnigEncoding) -> Option<Self> {
        let mut p = pattern;
        loop {
            p = match p {
                [b'^', rest @ ..] | [b'\\', b'A', rest @ ..] => rest,
                [rest @ .., b'$'] | [rest @ .., b'\\', b'Z' | b'z'] => rest,
                [b'(', b'?', b':', inner @ .., b')'] | [b'(', inner @ .., b')'] => inner,
                _ => break,
            };
        }
        let (atom, star) = match p {
            [atom @ .., b'+'] | [atom @ .., b'{', b'1', b',', b'}'] => (atom, false),
            [atom @ .., b'*'] | [atom @ .., b'{', b'0', b',', b'}'] => (atom, true),
            _ => return None,
        };
        let class = match atom {
            [b'\\', b'd' | b'D' | b'h' | b'H' | b's' | b'S' | b'w' | b'W'] => true,
            [b'\\', b'p' | b'P', b'{', name @ .., b'}'] if !name.contains(&b'}') => true,
            [b'[', b'[', b':', name @ .., b':', b']', b']'] if !name.contains(&b']') => true,
            [b'[', inner @ .., b']'] if !inner.contains(&b']') => true,
            [b'\\', b] if b.is_ascii_punctuation() => false,
            [first, ..]
                if !b"^$.*+?()[]{}|\\".contains(first) && enc.mbc_enc_len(atom) == atom.len() =>
            {
                false
            }
            _ => return None,
        };
        // A class has an extra exit choice. A plus consumes its first
        // character before the loop, while a star can exit immediately.
        Some(Self {
            initial: usize::from(class) + usize::from(star),
            multibyte_literal: !class && enc.mbc_enc_len(atom) > 1,
        })
    }

    // Ferroni keeps one extra exit record for a multibyte literal.
    // Leave room for that record, then check the original PHP limit.
    pub(super) fn engine_limit(self, limit: u32) -> u32 {
        if self.multibyte_literal && limit != 0 {
            Self::capacity(limit).saturating_add(1)
        } else {
            limit
        }
    }

    fn capacity(limit: u32) -> u32 {
        // The initial 320 stack entries are allocated before the first
        // limit check. Smaller limits are checked at the first growth.
        if (1..320).contains(&limit) {
            321
        } else {
            limit
        }
    }

    pub(super) fn exceeds(self, limit: u32, enc: OnigEncoding, mut bytes: &[u8]) -> bool {
        let cap = Self::capacity(limit) as usize;
        if limit == 0 || bytes.len() + self.initial <= cap {
            return false;
        }
        let mut available = cap - self.initial;
        while !bytes.is_empty() {
            if available == 0 {
                return true;
            }
            let n = enc.mbc_enc_len(bytes).min(bytes.len());
            bytes = &bytes[n..];
            available -= 1;
        }
        false
    }
}
