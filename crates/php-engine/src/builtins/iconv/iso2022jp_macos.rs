//! ISO-2022-JP reads through the small UCS-4 buffers used by the macOS
//! character functions. Whole-string conversions use the normal decoder.

use super::{BAD, Enc, IErr, Kind, mbstring};

fn applies(enc: Enc, input: &[u8]) -> bool {
    matches!(enc.kind, Kind::Iso2022Jp)
        && input.contains(&0x1b)
        && input.is_ascii()
        && !input.iter().any(|b| matches!(b, 0x0e | 0x0f))
        && input
            .split(|&b| b == 0x1b)
            .skip(1)
            .all(|s| matches!(s, [b'$', b'B' | b'@', ..] | [b'(', b'B', ..]))
}

struct Reader<'a> {
    rest: &'a [u8],
    jis: bool,
}

impl<'a> Reader<'a> {
    fn next(&mut self) -> Option<&'a [u8]> {
        while let [0x1b, shift, _, rest @ ..] = self.rest {
            self.jis = *shift == b'$';
            self.rest = rest;
        }
        let (&first, tail) = self.rest.split_first()?;
        let pair = self.jis && (0x21..=0x7e).contains(&first) && matches!(tail, [0x21..=0x7e, ..]);
        let (unit, rest) = self.rest.split_at(if pair { 2 } else { 1 });
        self.rest = rest;
        Some(unit)
    }
}

// After a short write, the macOS converter retries the unconsumed bytes
// from ASCII with no output space. It saves the shift state before each
// character in a batch, then restores the last saved state on E2BIG.
fn resumed_shift(rest: &[u8]) -> bool {
    const BATCH: usize = 32;
    if !rest[..rest.len().min(BATCH - 1)].contains(&0x1b) {
        return false;
    }
    let mut peek = Reader { rest, jis: false };
    for i in 1..=BATCH {
        let previous = peek.jis;
        if peek.next().is_none() {
            return false;
        }
        if i == BATCH || peek.rest.is_empty() {
            return previous;
        }
    }
    false
}

/// Length reads pairs of UCS-4 characters. Search and slicing read singles.
pub(super) fn read(
    enc: Enc,
    input: &[u8],
    width: usize,
) -> Option<impl Iterator<Item = Result<u32, IErr>>> {
    if !applies(enc, input) {
        return None;
    }
    let mut reader = Reader {
        rest: input,
        jis: false,
    };
    let mut remaining = width;
    Some(std::iter::from_fn(move || {
        if remaining == 0 {
            reader.jis = resumed_shift(reader.rest);
            remaining = width;
        }
        remaining -= 1;
        let unit = reader.next()?;
        Some(match unit {
            [a, b] => {
                let cp = mbstring::jis0208(u32::from(*a), u32::from(*b));
                if cp == BAD {
                    Err(IErr::IllegalSeq)
                } else {
                    Ok(cp)
                }
            }
            [_] if reader.jis && reader.rest.is_empty() => Err(IErr::IllegalChar),
            _ => Ok(u32::from(unit[0])),
        })
    }))
}
