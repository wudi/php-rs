//! Iconv code pages outside mbstring's encoding registry.

use super::{Enc, Info, Kind};

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[path = "transliteration_gnu.rs"]
mod transliteration_gnu;

type Composition = ((u32, u32), u32);
type Mapping = (u32, &'static [u8]);
type Transliteration = (u32, Option<&'static [u8]>);

pub(super) struct Codepage {
    info: Info,
    decode: &'static [u16; 256],
    deferred: &'static [u32],
    compositions: &'static [Composition],
    strict: &'static [Mapping],
    transliteration: &'static [Transliteration],
    replacement: Option<&'static [u8]>,
}

include!("codepage_tables.rs");

static CODEPAGES: &[Codepage] = &[Codepage {
    info: Info {
        name: "Windows-1258",
        mime: "Windows-1258",
        aliases: &["CP1258"],
        kind: Kind::Single(&CP1258_DECODE),
    },
    decode: &CP1258_DECODE,
    deferred: CP1258_DEFERRED,
    compositions: CP1258_COMPOSITIONS,
    strict: CP1258_STRICT,
    transliteration: CP1258_TRANSLITERATION,
    replacement: CP1258_REPLACEMENT,
}];

pub(super) fn lookup(name: &[u8]) -> Option<Enc> {
    CODEPAGES
        .iter()
        .find(|page| {
            name.eq_ignore_ascii_case(page.info.name.as_bytes())
                || page
                    .info
                    .aliases
                    .iter()
                    .any(|alias| name.eq_ignore_ascii_case(alias.as_bytes()))
        })
        .map(|page| &page.info)
}

pub(super) fn for_encoding(enc: Enc) -> Option<&'static Codepage> {
    CODEPAGES.iter().find(|page| std::ptr::eq(enc, &page.info))
}

/// GNU ASCII and Windows-1258 share the locale's transliteration rules.
/// ASCII has no strict mappings above U+007F. Other targets go through
/// the general mbstring encoder in the caller.
pub(super) fn encode(
    enc: Enc,
    cps: &[u32],
    transliterate: bool,
    ignore: bool,
) -> Option<(Vec<u8>, usize)> {
    let page = for_encoding(enc);
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if transliterate
        && (page.is_some() || enc.kind == Kind::Ascii)
        && cps.iter().any(|&point| point >= 0x80)
        && let Some(result) =
            transliteration_gnu::encode(page.map_or(&[][..], |p| p.strict), cps, ignore)
    {
        return Some(result);
    }
    Some(page?.encode(cps, transliterate, ignore))
}

fn strict_bytes(mapping: &[Mapping], point: u32) -> Option<&'static [u8]> {
    let index = mapping.binary_search_by_key(&point, |&(cp, _)| cp).ok()?;
    Some(mapping[index].1)
}

impl Codepage {
    pub(super) fn compose(&self, first: u32, second: u32) -> Option<u32> {
        let index = self
            .compositions
            .binary_search_by_key(&(first, second), |&(key, _)| key)
            .ok()?;
        Some(self.compositions[index].1)
    }

    pub(super) fn can_defer(&self, point: u32) -> bool {
        self.deferred.binary_search(&point).is_ok()
    }

    pub(super) fn deferred_byte(&self, byte: u8) -> Option<u32> {
        let point = self.decode[usize::from(byte)].into();
        self.can_defer(point).then_some(point)
    }

    pub(super) fn encode(
        &self,
        cps: &[u32],
        transliterate: bool,
        ignore: bool,
    ) -> (Vec<u8>, usize) {
        let mut bytes = Vec::with_capacity(cps.len());
        let mut errors = 0;
        for &point in cps {
            if point < 0x80 {
                bytes.push(point as u8);
            } else if let Some(encoded) = self.encode_point(point, transliterate) {
                bytes.extend_from_slice(encoded);
            } else if !ignore {
                errors += 1;
            }
        }
        (bytes, errors)
    }

    fn encode_point(&self, point: u32, transliterate: bool) -> Option<&'static [u8]> {
        if transliterate
            && let Ok(index) = self
                .transliteration
                .binary_search_by_key(&point, |&(cp, _)| cp)
        {
            return self.transliteration[index].1;
        }
        if let Some(bytes) = strict_bytes(self.strict, point) {
            return Some(bytes);
        }
        if transliterate && char::from_u32(point).is_some() {
            return self.replacement;
        }
        None
    }
}
