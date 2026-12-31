//! Extra single-byte and East Asian encodings for Ferroni. A multibyte
//! code is the packed sequence of original bytes, including in ranges.
use ferroni::encodings::ONIG_ENCODING_ASCII as ASCII;
use ferroni::oniguruma::{
    INTERNAL_ONIGENC_CASE_FOLD_MULTI_CHAR, ONIGENC_CTYPE_GRAPH, ONIGENC_CTYPE_PRINT,
    ONIGENC_CTYPE_WORD, ONIGERR_INVALID_CODE_POINT_VALUE, OnigCaseFoldCodeItem,
};
use ferroni::regenc::Encoding as RegexEncoding;

pub(super) struct SingleByte {
    pub name: &'static str,
    pub classes: [u16; 128],
    pub pairs: &'static [(u8, u8)],
    pub sharp_s: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Encoding {
    Ascii,
    Single(&'static SingleByte),
    EucJp,
    EucTw,
    EucKr,
    EucCn,
    Sjis,
    Big5,
}

impl Encoding {
    fn kana(self, ctype: u32) -> Option<&'static [u32]> {
        // Ferroni expects consecutive pairs of inclusive range endpoints.
        match (self, ctype) {
            (Self::Sjis, 15) => Some(&[0x829f, 0x82f1]),
            (Self::Sjis, 16) => Some(&[0x8340, 0x837e, 0x8380, 0x8396]),
            (Self::EucJp, 15) => Some(&[0xa4a1, 0xa4f3]),
            (Self::EucJp, 16) => Some(&[0xa5a1, 0xa5f6, 0xaaa6, 0xaaaf, 0xaab1, 0xaadd]),
            _ => None,
        }
    }
}

impl RegexEncoding for Encoding {
    fn name(&self) -> &str {
        match self {
            Self::Ascii => "US-ASCII",
            Self::Single(table) => table.name,
            Self::EucJp => "EUC-JP",
            Self::EucTw => "EUC-TW",
            Self::EucKr => "EUC-KR",
            Self::EucCn => "EUC-CN",
            Self::Sjis => "Shift_JIS",
            Self::Big5 => "Big5",
        }
    }
    fn max_enc_len(&self) -> usize {
        match self {
            Self::Ascii | Self::Single(_) => 1,
            Self::EucJp => 3,
            Self::Sjis | Self::EucKr | Self::EucCn | Self::Big5 => 2,
            _ => 4,
        }
    }
    fn min_enc_len(&self) -> usize {
        1
    }
    fn mbc_enc_len(&self, p: &[u8]) -> usize {
        match (self, p.first().copied()) {
            (Self::Ascii | Self::Single(_), _) => 1,
            (Self::Sjis, Some(0x81..=0x9f | 0xe0..=0xfc)) => 2,
            (Self::Sjis, _) => 1,
            (Self::EucTw, Some(0x8e)) => 4,
            (Self::EucJp, Some(0x8e)) => 2,
            (Self::EucJp, Some(0x8f)) => 3,
            (_, Some(0xa1..=0xfe)) => 2,
            _ => 1,
        }
    }
    fn is_mbc_newline(&self, p: &[u8], end: usize) -> bool {
        self.mbc_to_code(p, end) == 10
    }
    fn mbc_to_code(&self, p: &[u8], end: usize) -> u32 {
        let len = self.mbc_enc_len(p);
        let Some(bytes) = p.get(..len).filter(|_| len <= end) else {
            return 0;
        };
        bytes.iter().fold(0, |v, b| (v << 8) | u32::from(*b))
    }
    fn code_to_mbclen(&self, code: u32) -> i32 {
        let n = (4 - code.leading_zeros() as usize / 8).max(1);
        if n == self.mbc_enc_len(&code.to_be_bytes()[4 - n..]) {
            n as i32
        } else {
            ONIGERR_INVALID_CODE_POINT_VALUE
        }
    }
    fn code_to_mbc(&self, code: u32, buf: &mut [u8]) -> i32 {
        let len = self.code_to_mbclen(code);
        let Some(dst) = buf.get_mut(..len as usize) else {
            return ONIGERR_INVALID_CODE_POINT_VALUE;
        };
        dst.copy_from_slice(&code.to_be_bytes()[4 - len as usize..]);
        len
    }

    fn mbc_case_fold(
        &self,
        flag: u32,
        pp: &mut usize,
        end: usize,
        source: &[u8],
        out: &mut [u8],
    ) -> i32 {
        let p = source.get(*pp..end).unwrap_or_default();
        let n = self.mbc_enc_len(p);
        if p.len() < n || out.len() < n {
            return 0;
        }
        *pp += n;
        if n == 1 {
            let byte = p[0];
            out[0] = byte.to_ascii_lowercase();
            if let Self::Single(table) = self {
                if byte == 0xdf
                    && table.sharp_s
                    && flag & INTERNAL_ONIGENC_CASE_FOLD_MULTI_CHAR != 0
                    && out.len() >= 2
                {
                    out[..2].copy_from_slice(b"ss");
                    return 2;
                }
                if let Some(&(_, lower)) = table.pairs.iter().find(|&&(upper, _)| upper == byte) {
                    out[0] = lower;
                }
            }
        } else {
            out[..n].copy_from_slice(&p[..n]);
        }
        n as i32
    }

    fn apply_all_case_fold(&self, flag: u32, f: &mut dyn FnMut(u32, &[u32]) -> i32) -> i32 {
        let status = ASCII.apply_all_case_fold(flag, f);
        if status != 0 {
            return status;
        }
        if let Self::Single(table) = self {
            for &(upper, lower) in table.pairs {
                for (a, b) in [(upper, lower), (lower, upper)] {
                    let result = f(u32::from(a), &[u32::from(b)]);
                    if result != 0 {
                        return result;
                    }
                }
            }
            if table.sharp_s {
                return f(0xdf, &[0x73, 0x73]);
            }
        }
        0
    }

    fn get_case_fold_codes_by_str(
        &self,
        flag: u32,
        p: &[u8],
        end: usize,
        items: &mut [OnigCaseFoldCodeItem],
    ) -> i32 {
        let p = &p[..p.len().min(end)];
        if p.is_empty() || items.is_empty() {
            return 0;
        }
        if let Self::Single(table) = self {
            let byte = p[0];
            let mut count = 0;
            let mut push = |len, codes: &[u32]| {
                if let Some(item) = items.get_mut(count) {
                    item.byte_len = len;
                    item.code_len = codes.len() as i32;
                    item.code[..codes.len()].copy_from_slice(codes);
                    count += 1;
                }
            };
            let ss = p.get(..2).is_some_and(|s| s.eq_ignore_ascii_case(b"ss"));
            if table.sharp_s && (byte == 0xdf || ss) {
                if ss {
                    push(2, &[0xdf]);
                }
                for pair in [*b"ss", *b"SS", *b"sS", *b"Ss"] {
                    if !p.starts_with(&pair) {
                        push(if ss { 2 } else { 1 }, &pair.map(u32::from));
                    }
                }
                return count as i32;
            }
            if byte >= 128 {
                for &(upper, lower) in table.pairs {
                    if byte == upper {
                        push(1, &[lower as u32]);
                    }
                    if byte == lower {
                        push(1, &[upper as u32]);
                    }
                }
                return count as i32;
            }
        }
        ASCII.get_case_fold_codes_by_str(flag, p, p.len(), items)
    }

    fn property_name_to_ctype(&self, p: &[u8]) -> i32 {
        // Property escapes in legacy encodings use case-sensitive names.
        // The one-based positions are the class bits in the generated tables.
        const NAMES: [&[u8]; 16] = [
            b"Alpha",
            b"Blank",
            b"Cntrl",
            b"Digit",
            b"Graph",
            b"Lower",
            b"Print",
            b"Punct",
            b"Space",
            b"Upper",
            b"XDigit",
            b"Word",
            b"Alnum",
            b"ASCII",
            b"Hiragana",
            b"Katakana",
        ];
        let n = if matches!(self, Self::Sjis | Self::EucJp) {
            16
        } else {
            14
        };
        NAMES[..n].iter().position(|&name| p == name).map_or(
            ferroni::oniguruma::ONIGERR_INVALID_CHAR_PROPERTY_NAME,
            |i| i as i32 + 1,
        )
    }
    fn is_code_ctype(&self, code: u32, ctype: u32) -> bool {
        if code < 128 {
            return ctype < 16 && super::tables::ASCII_CLASSES[code as usize] & (1 << ctype) != 0;
        }
        if let Self::Single(table) = self {
            return ctype < 16
                && table
                    .classes
                    .get((code - 128) as usize)
                    .is_some_and(|mask| mask & (1 << ctype) != 0);
        }
        if let Some(ranges) = self.kana(ctype) {
            return ranges
                .as_chunks::<2>()
                .0
                .iter()
                .any(|&[first, last]| (first..=last).contains(&code));
        }
        matches!(
            ctype,
            ONIGENC_CTYPE_WORD | ONIGENC_CTYPE_GRAPH | ONIGENC_CTYPE_PRINT
        ) && self.code_to_mbclen(code) > 1
    }
    fn get_ctype_code_range(&self, ctype: u32, sb_out: &mut u32) -> Option<&'static [u32]> {
        *sb_out = 0x100;
        if matches!(self, Self::Ascii | Self::Single(_)) {
            return None;
        }
        // The POSIX class compiler needs explicit multibyte intervals.
        // All valid multibyte characters in these encodings are printable
        // word characters. Single-byte kana remain outside these classes.
        match ctype {
            ONIGENC_CTYPE_GRAPH => Some(&[0x21, 0x7e, 0x100, u32::MAX]),
            ONIGENC_CTYPE_PRINT => Some(&[0x20, 0x7e, 0x100, u32::MAX]),
            ONIGENC_CTYPE_WORD => Some(&[
                0x30,
                0x39,
                0x41,
                0x5a,
                0x5f,
                0x5f,
                0x61,
                0x7a,
                0x100,
                u32::MAX,
            ]),
            _ => self.kana(ctype),
        }
    }

    fn left_adjust_char_head(&self, start: usize, s: usize, data: &[u8]) -> usize {
        if s <= start || s >= data.len() {
            return s;
        }
        if matches!(self, Self::Ascii | Self::Single(_)) {
            return s;
        }
        let mut pos = s;
        while pos > start && !self.is_allowed_reverse_match(&data[pos..]) {
            pos -= 1;
        }
        while pos < s {
            let next = pos + self.mbc_enc_len(&data[pos..]);
            if next > s {
                break;
            }
            pos = next;
        }
        pos
    }

    fn is_allowed_reverse_match(&self, p: &[u8]) -> bool {
        match (self, p.first().copied()) {
            (Self::Ascii | Self::Single(_), _) => true,
            (Self::Sjis, Some(c)) => !matches!(c,0x40..=0x7e|0x80..=0xfc),
            (Self::Big5, Some(c)) => !matches!(c,0x40..=0x7e|0xa1..=0xfe),
            (Self::EucJp, Some(c)) => matches!(c, 0..=0x7e | 0x8e | 0x8f),
            (Self::EucKr | Self::EucCn | Self::EucTw, Some(c)) => c <= 0x7e,
            _ => false,
        }
    }
    fn is_valid_mbc_string(&self, mut bytes: &[u8]) -> bool {
        // mbregex already validates the subject and pattern with mbfl.
        while !bytes.is_empty() {
            let Some(tail) = bytes.get(self.mbc_enc_len(bytes)..) else {
                return false;
            };
            bytes = tail;
        }
        true
    }
    fn flag(&self) -> u32 {
        // Ferroni's Encoding flags are the Oniguruma ASCII/Unicode bits
        // followed by the three-bit byte skip offset.
        match self {
            Self::Ascii | Self::Single(_) | Self::Big5 | Self::EucTw => 1 | (1 << 2),
            _ => 1 | (7 << 2),
        }
    }
}
