//! PHP counts the logical backtrack choices in a greedy run. The Rust
//! matcher can collapse these choices into one record.
use ferroni::regenc::OnigEncoding;

#[derive(Clone, Copy)]
pub(super) enum Run {
    // PHP tests a literal before pushing the capture and exit records for
    // another iteration. The matcher attempts the iteration first.
    CapturedLiteral,
    Character {
        initial: usize,
        prefix: usize,
        multibyte_literal: bool,
    },
}

// Return the byte offset of the last character of a literal sequence.
// In abc+ only c is quantified. The ab prefix consumes no stack entries.
fn literal(bytes: &[u8], enc: OnigEncoding) -> Option<usize> {
    let mut last = 0;
    let mut pos = 0;
    while pos < bytes.len() {
        if b"^$.*+?()[]{}|\\".contains(&bytes[pos]) {
            return None;
        }
        last = pos;
        pos += enc.mbc_enc_len(&bytes[pos..]);
    }
    (!bytes.is_empty() && pos == bytes.len()).then_some(last)
}

impl Run {
    // Only infer iteration counts when the matched span determines them.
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
        let (atom, minimum) = match p {
            [atom @ .., b'+'] => (atom, 1),
            [atom @ .., b'*'] => (atom, 0),
            [body @ .., b',', b'}'] => {
                let open = body.iter().rposition(|&c| c == b'{')?;
                let lower = std::str::from_utf8(&body[open + 1..])
                    .ok()?
                    .parse::<usize>()
                    .ok()?;
                (&body[..open], lower)
            }
            _ => return None,
        };
        let mut prefix = 0;
        let mut multibyte_literal = false;
        let class = match atom {
            [b'\\', b'd' | b'D' | b'h' | b'H' | b's' | b'S' | b'w' | b'W'] => true,
            [b'\\', b'p' | b'P', b'{', name @ .., b'}'] if !name.contains(&b'}') => true,
            [b'[', b'[', b':', name @ .., b':', b']', b']'] if !name.contains(&b']') => true,
            [b'[', inner @ .., b']'] if !inner.contains(&b']') => true,
            [b'\\', b] if b.is_ascii_punctuation() => false,
            [b'(', b'?', b':', body @ .., b')'] if literal(body, enc) == Some(0) => {
                multibyte_literal = body.len() > 1;
                false
            }
            [b'(', body @ .., b')'] => {
                let body = if let Some(named) = body.strip_prefix(b"?<") {
                    let end = named.iter().position(|&b| b == b'>')?;
                    &named[end + 1..]
                } else {
                    body
                };
                literal(body, enc)?;
                return Some(Self::CapturedLiteral);
            }
            _ => {
                prefix = literal(atom, enc)?;
                multibyte_literal = atom.len() - prefix > 1;
                false
            }
        };
        if minimum > 1 {
            return None;
        }
        // A class has an extra exit choice. A plus consumes its first
        // character before the loop, while a star can exit immediately.
        Some(Self::Character {
            initial: usize::from(class) + usize::from(minimum == 0),
            prefix,
            multibyte_literal,
        })
    }

    pub(super) fn engine_limit(self, limit: u32) -> u32 {
        if limit == 0 {
            return 0;
        }
        let extra = match self {
            Self::CapturedLiteral => 2,
            Self::Character {
                multibyte_literal, ..
            } => u32::from(multibyte_literal),
        };
        Self::capacity(limit).saturating_add(extra)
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

    pub(super) fn exceeds(self, limit: u32, enc: OnigEncoding, bytes: &[u8]) -> bool {
        let Self::Character {
            initial, prefix, ..
        } = self
        else {
            return false;
        };
        let cap = Self::capacity(limit) as usize;
        if limit == 0 || bytes.len() + initial <= cap {
            return false;
        }
        let mut bytes = bytes.get(prefix..).unwrap_or_default();
        let mut available = cap - initial;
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

// A class inside a compound expression may consume more input than the
// final match reveals. Keep each iteration visible to the VM by putting
// the class in a non-capturing, exactly-once group. Only handle simple
// Ruby syntax with unambiguous atom boundaries. Never enter a bracket
// expression, comment, option scope or escaped sequence to find an atom.
pub(super) fn expand_classes(pattern: &[u8]) -> Option<Vec<u8>> {
    if !pattern.is_ascii() || !pattern.iter().any(|b| matches!(b, b'*' | b'+')) {
        return None;
    }
    let mut out = Vec::new();
    let mut start = 0;
    let mut pos = 0;
    while pos < pattern.len() {
        let at = &pattern[pos..];
        let size = match at {
            [
                b'\\',
                b'd' | b'D' | b'h' | b'H' | b's' | b'S' | b'w' | b'W',
                ..,
            ] => 2,
            [b'\\', b'p' | b'P', b'{', ..] => at.iter().position(|&b| b == b'}')? + 1,
            [b'\\', b, ..] if b.is_ascii_punctuation() || b"AbBGnrtZz".contains(b) => {
                pos += 2;
                continue;
            }
            [b'[', b'[', b':', ..] => {
                let end = at[3..].iter().position(|b| !b.is_ascii_alphabetic())? + 3;
                if !at[end..].starts_with(b":]]") {
                    return None;
                }
                end + 3
            }
            [b'[', ..] => {
                let end = at.iter().position(|&b| b == b']')?;
                if at[1..end].iter().any(|b| b"[\\".contains(b)) || end == 1 || &at[..end] == b"[^"
                {
                    return None;
                }
                end + 1
            }
            [b'(', b'?', b':' | b'!' | b'=', ..] => {
                pos += 3;
                continue;
            }
            [b'(', b'?', ..] | [b'\\', ..] => return None,
            _ => {
                pos += 1;
                continue;
            }
        };
        let end = pos + size;
        let greedy = match &pattern[end..] {
            [b'*' | b'+', b'?' | b'+', ..] => false,
            [b'*' | b'+', ..] => true,
            // A class at the start of a repeated alternation can also
            // become a class-star instruction.
            [b'|', ..] => pattern[..pos].ends_with(b"(?:"),
            _ => false,
        };
        if greedy {
            out.extend_from_slice(&pattern[start..pos]);
            out.extend_from_slice(b"(?:");
            out.extend_from_slice(&pattern[pos..end]);
            out.extend_from_slice(b"{1})");
            start = end;
        }
        pos = end;
    }
    if out.is_empty() {
        return None;
    }
    out.extend_from_slice(&pattern[start..]);
    Some(out)
}
