//! Match the active GNU LC_CTYPE rules against decoded Unicode, then try
//! each replacement using the target code page's strict Rust encoder.
//! The locale owns the data. A filter can see a different locale on each write.

use super::{Mapping, strict_bytes};
use std::sync::MutexGuard;

// GNU <langinfo.h>, LC_CTYPE items _NL_CTYPE_TRANSLIT_*.
// These are word counts, offsets in 32-bit units and terminated UTF-32
// sequences. The C locale has its own built-in tables.
const TAB_SIZE: libc::nl_item = 61;
const FROM_IDX: libc::nl_item = 62;
const FROM_TBL: libc::nl_item = 63;
const TO_IDX: libc::nl_item = 64;
const TO_TBL: libc::nl_item = 65;
const DEFAULT_MISSING_LEN: libc::nl_item = 66;
const DEFAULT_MISSING: libc::nl_item = 67;
const IGNORE_LEN: libc::nl_item = 68;
const IGNORE: libc::nl_item = 69;

#[derive(Clone, Copy)]
pub(super) enum Target {
    Ascii,
    Latin1,
    Page(&'static [Mapping]),
}

struct Rules<'a> {
    keys: &'a [u32],
    values: &'a [u32],
    from: &'a [u32],
    to: &'a [u32],
    ignored: &'a [u32],
    missing: &'a [u32],
}

impl<'a> Rules<'a> {
    fn current(_guard: &'a MutexGuard<'_, ()>) -> Option<Self> {
        // SAFETY: as with LC_CTYPE classification, glibc supplies the tables
        // of a valid installed locale. The lock excludes changes by setlocale
        // while these pointers are borrowed. No VM callbacks run under it.
        let item = |id| unsafe { libc::nl_langinfo(id) }.cast::<u32>().cast_const();
        // GNU word items occupy the first four bytes of the returned union.
        let word = |id| {
            let bytes = item(id).addr().to_ne_bytes();
            u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as usize
        };
        let table = |id, count| {
            if count == 0 {
                return Some(&[][..]);
            }
            let ptr = item(id);
            if ptr.is_null() || !ptr.is_aligned() || count > isize::MAX as usize / size_of::<u32>()
            {
                return None;
            }
            // SAFETY: each count below comes from the matching locale item.
            Some(unsafe { std::slice::from_raw_parts(ptr, count) })
        };
        // GNU stores strings in index order. Measure only the final entry,
        // then use bounds-checked slice offsets for every lookup. The built-in
        // C locale need not store adjacent items in one contiguous allocation.
        let strings = |id, index: &[u32], alternatives: bool| {
            let Some(&last) = index.last() else {
                return Some(&[][..]);
            };
            let ptr = item(id);
            if ptr.is_null() || !ptr.is_aligned() {
                return None;
            }
            let mut end = last as usize;
            // SAFETY: FROM_IDX and TO_IDX contain word offsets into the
            // corresponding glibc string table. Keys have a zero terminator.
            // A list of replacements ends with two consecutive zero words.
            unsafe {
                while *ptr.add(end) != 0 || (alternatives && *ptr.add(end + 1) != 0) {
                    end += 1;
                }
            }
            table(id, end + 1 + usize::from(alternatives))
        };
        let count = word(TAB_SIZE);
        let keys = table(FROM_IDX, count)?;
        let values = table(TO_IDX, count)?;
        Some(Self {
            keys,
            values,
            from: strings(FROM_TBL, keys, false)?,
            to: strings(TO_TBL, values, true)?,
            ignored: table(IGNORE, word(IGNORE_LEN).checked_mul(3)?)?,
            missing: table(DEFAULT_MISSING, word(DEFAULT_MISSING_LEN))?,
        })
    }

    fn substitute(&self, target: Target, input: &[u32], bytes: &mut Vec<u8>) -> Option<usize> {
        let mut lo = 0;
        let mut hi = self.keys.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let key = self
                .from
                .get(self.keys[mid] as usize..)?
                .split(|&cp| cp == 0)
                .next()?;
            if key.is_empty() {
                return None;
            }
            if input.starts_with(key) {
                let list = self.to.get(self.values[mid] as usize..)?;
                for (i, candidate) in list.split(|&cp| cp == 0).enumerate() {
                    // A first empty replacement deletes the input. A later
                    // empty sequence terminates the list of alternatives.
                    if i != 0 && candidate.is_empty() {
                        break;
                    }
                    if append(target, candidate, bytes) {
                        return Some(key.len());
                    }
                }
                break;
            }
            if input[0] == key[0] {
                // A partial match makes the converter request more input.
                return None;
            }
            if key < input {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let cp = input[0];
        for &[start, end, step] in self.ignored.as_chunks::<3>().0 {
            if step != 0 && (start..=end).contains(&cp) && (cp - start).is_multiple_of(step) {
                return Some(1);
            }
        }
        Some(usize::from(
            !self.missing.is_empty() && append(target, self.missing, bytes),
        ))
    }
}

fn append(target: Target, points: &[u32], bytes: &mut Vec<u8>) -> bool {
    let start = bytes.len();
    for &cp in points {
        if cp < 128 || (cp < 256 && matches!(target, Target::Latin1)) {
            bytes.push(cp as u8);
        } else if let Target::Page(mapping) = target
            && let Some(encoded) = strict_bytes(mapping, cp)
        {
            bytes.extend_from_slice(encoded);
        } else {
            bytes.truncate(start);
            return false;
        }
    }
    true
}

pub(super) fn encode(target: Target, mut input: &[u32], ignore: bool) -> Option<(Vec<u8>, usize)> {
    let guard = crate::builtins::locale::locale_lock();
    let rules = Rules::current(&guard)?;
    let mut bytes = Vec::with_capacity(input.len());
    while let Some((cp, rest)) = input.split_first() {
        if append(target, std::slice::from_ref(cp), &mut bytes) {
            input = rest;
            continue;
        }
        let consumed = rules.substitute(target, input, &mut bytes)?;
        if consumed == 0 && !ignore {
            return Some((Vec::new(), 1));
        }
        input = &input[consumed.max(1)..];
    }
    Some((bytes, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_candidates_are_atomic_and_can_consume_multiple_characters() {
        let target = Target::Page(super::super::CODEPAGES[0].strict);
        let rules = Rules {
            keys: &[0, 3],
            from: &[0x300, 0x301, 0, 0x400, 0],
            values: &[0, 7],
            // 'x' is representable but the following snowman is not.
            // Try the second candidate without retaining a partial prefix.
            to: &[120, 0x2603, 0, 65, 66, 0, 0, 0, 0],
            ignored: &[0x500, 0x510, 2],
            missing: &[63],
        };
        let mut bytes = vec![b'!'];
        assert_eq!(
            rules.substitute(target, &[0x300, 0x301], &mut bytes),
            Some(2)
        );
        assert_eq!(bytes, b"!AB");
        assert_eq!(rules.substitute(target, &[0x300], &mut bytes), None);
        assert_eq!(rules.substitute(target, &[0x400], &mut bytes), Some(1));
        assert_eq!(rules.substitute(target, &[0x502], &mut bytes), Some(1));
        assert_eq!(bytes, b"!AB");
        assert_eq!(rules.substitute(target, &[0x503], &mut bytes), Some(1));
        assert_eq!(bytes, b"!AB?");
    }
}
