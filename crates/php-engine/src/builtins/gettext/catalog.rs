//! GNU MO string tables. Keep the catalog bytes intact so that message ids,
//! translations and plural separators never pass through UTF-8 decoding.

use super::{cstr, plural::Rule};
use crate::builtins::iconv;
use std::cmp::Ordering;

pub(super) struct Catalog {
    bytes: Vec<u8>,
    little: bool,
    count: usize,
    originals: usize,
    translations: usize,
    charset: Vec<u8>,
    plural: Rule,
}

impl Catalog {
    pub(super) fn parse(bytes: Vec<u8>) -> Option<Self> {
        let little = match bytes.get(..4)? {
            b"\xde\x12\x04\x95" => true,
            b"\x95\x04\x12\xde" => false,
            _ => return None,
        };
        let mut catalog = Self {
            bytes,
            little,
            count: 0,
            originals: 0,
            translations: 0,
            charset: Vec::new(),
            plural: Rule::default(),
        };
        if catalog.bytes.len() < 28 || catalog.word(4)? >> 16 > 1 {
            return None;
        }
        catalog.count = catalog.word(8)?;
        let len = catalog.count.checked_mul(8)?;
        let table = |pos| {
            let offset = catalog.word(pos)?;
            catalog.bytes.get(offset..offset.checked_add(len)?)?;
            Some(offset)
        };
        (catalog.originals, catalog.translations) = (table(12)?, table(16)?);
        if let Some(header) = catalog.find(b"") {
            let mut charset = Vec::new();
            let mut plural = Rule::default();
            for line in header.split(|&b| b == b'\n') {
                let Some(colon) = line.iter().position(|&b| b == b':') else {
                    continue;
                };
                let (key, value) = line.split_at(colon);
                if key.eq_ignore_ascii_case(b"Content-Type") {
                    for field in value[1..].split(|&b| b == b';').skip(1) {
                        let field = field.trim_ascii();
                        if let Some((key, name)) = field.split_at_checked(8)
                            && key.eq_ignore_ascii_case(b"charset=")
                        {
                            charset = name.trim_ascii().to_vec();
                        }
                    }
                } else if key.eq_ignore_ascii_case(b"Plural-Forms") {
                    plural = Rule::parse(&value[1..]).unwrap_or_default();
                }
            }
            catalog.charset = charset;
            catalog.plural = plural;
        }
        Some(catalog)
    }

    fn word(&self, pos: usize) -> Option<usize> {
        let raw = self.bytes.get(pos..pos.checked_add(4)?)?.try_into().ok()?;
        Some(if self.little {
            u32::from_le_bytes(raw)
        } else {
            u32::from_be_bytes(raw)
        } as usize)
    }

    fn string(&self, table: usize, i: usize) -> Option<&[u8]> {
        // Both complete descriptor tables were bounds checked on load.
        let pos = table + i * 8;
        let len = self.word(pos)?;
        let start = self.word(pos + 4)?;
        let end = start.checked_add(len)?;
        if self.bytes.get(end) != Some(&0) {
            return None;
        }
        self.bytes.get(start..end)
    }

    fn find(&self, key: &[u8]) -> Option<&[u8]> {
        // MO sorts originals by their singular C string, even when the stored
        // key includes a second, plural spelling after the NUL.
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match cstr(self.string(self.originals, mid)?).cmp(key) {
                Ordering::Less => lo = mid + 1,
                Ordering::Greater => hi = mid,
                Ordering::Equal => return self.string(self.translations, mid),
            }
        }
        None
    }

    pub(super) fn translate(
        &self,
        key: &[u8],
        count: Option<u64>,
        codeset: &[u8],
    ) -> Option<Vec<u8>> {
        let text = self.find(key)?;
        let index = count.map_or(0, |n| self.plural.index(n));
        let selected = text
            .split(|&b| b == 0)
            .nth(index)
            .unwrap_or_else(|| cstr(text));
        if !self.charset.is_empty() && !self.charset.eq_ignore_ascii_case(codeset) {
            let mut target = codeset.to_vec();
            if !target.contains(&b'/') {
                target.extend_from_slice(b"//TRANSLIT");
            }
            match iconv::convert_string(selected, &target, &self.charset) {
                (Some(mut result), _) => {
                    result.truncate(cstr(&result).len());
                    return Some(result);
                }
                (_, iconv::IErr::WrongCharset) => {}
                _ => return None,
            }
        }
        Some(selected.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_truncated_tables_and_invalid_descriptors() {
        let bytes = include_bytes!(
            "../../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_MESSAGES/messages.mo"
        );
        for end in 0..bytes.len() {
            if let Some(catalog) = Catalog::parse(bytes[..end].to_vec()) {
                assert!(catalog.find(b"Basic test").is_none());
            }
        }
        let mut data = bytes.to_vec();
        data[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Catalog::parse(data).is_none());
        let mut data = bytes.to_vec();
        let table = u32::from_le_bytes(data[16..20].try_into().unwrap()) as usize;
        data[table + 12..table + 16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Catalog::parse(data).unwrap().find(b"Basic test").is_none());
    }
}
