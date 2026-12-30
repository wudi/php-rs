//! zlib and gzip framing, per behaviour class.
//!
//! Ported from zlib's `deflate()` header and trailer code (deflate.c of each
//! release); the per-release rules were confirmed against the upstream builds:
//! - zlib header FLEVEL: up to 1.2.0 it is `(level - 1) >> 1` capped at 3 (so level
//!   0 writes 3, levels 1–2 write 0); from 1.2.1 it is 0 for levels 0–1 and for the
//!   Huffman-only, RLE and fixed strategies (`strategy >= Z_HUFFMAN_ONLY`), 1 for levels 2–5, 2 for level 6, 3 above.
//! - windowBits 8: from 1.2.1 zlib silently uses 9, so CINFO says 9.
//! - gzip default header: XFL 2 at level 9, 4 at levels 0–1 or `strategy >= Z_HUFFMAN_ONLY`,
//!   else 0; OS byte 255 in 1.2.1–1.2.2, `OS_CODE` (3 on Unix) from 1.2.3.

use crate::checksum::crc32;
use crate::params::{Container, GzFields, GzHeader, Strategy};
use crate::profile::Era;
use alloc::vec::Vec;

/// zlib header FLEVEL bits for this class.
pub(crate) fn flevel(era: Era, level: u8, strategy: Strategy) -> u8 {
    if era.modern_flevel() {
        if matches!(
            strategy,
            Strategy::HuffmanOnly | Strategy::Rle | Strategy::Fixed
        ) || level < 2
        {
            0
        } else if level < 6 {
            1
        } else if level == 6 {
            2
        } else {
            3
        }
    } else {
        let f = (i32::from(level) - 1) >> 1;
        if !(0..=3).contains(&f) {
            3
        } else {
            f as u8
        }
    }
}

/// The 2-byte zlib header (plus DICTID when a dictionary was set).
pub(crate) fn zlib_header(
    era: Era,
    w_bits: u8,
    level: u8,
    strategy: Strategy,
    dict_adler: Option<u32>,
) -> Vec<u8> {
    let mut h: u32 = (8 + ((u32::from(w_bits) - 8) << 4)) << 8;
    h |= u32::from(flevel(era, level, strategy)) << 6;
    if dict_adler.is_some() {
        h |= 0x20;
    }
    h += 31 - (h % 31);
    let mut v = Vec::with_capacity(6);
    v.push((h >> 8) as u8);
    v.push(h as u8);
    if let Some(a) = dict_adler {
        v.extend_from_slice(&a.to_be_bytes());
    }
    v
}

fn xfl(level: u8, strategy: Strategy) -> u8 {
    if level == 9 {
        2
    } else if matches!(
        strategy,
        Strategy::HuffmanOnly | Strategy::Rle | Strategy::Fixed
    ) || level < 2
    {
        4
    } else {
        0
    }
}

/// The gzip header zlib writes.
pub(crate) fn gzip_header(era: Era, header: &GzHeader, level: u8, strategy: Strategy) -> Vec<u8> {
    let default_os = if era.has_gzip_header() { 3 } else { 255 };
    match header {
        GzHeader::ZlibDefault | GzHeader::ZlibDefaultOs(_) => {
            let os = if let GzHeader::ZlibDefaultOs(o) = header {
                *o
            } else {
                default_os
            };
            alloc::vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, xfl(level, strategy), os]
        }
        GzHeader::Custom(g) => custom_gzip_header(g, level, strategy),
    }
}

fn until_nul(s: &[u8]) -> &[u8] {
    &s[..s.iter().position(|&b| b == 0).unwrap_or(s.len())]
}

fn custom_gzip_header(g: &GzFields, level: u8, strategy: Strategy) -> Vec<u8> {
    let flg = u8::from(g.text)
        | if g.hcrc { 2 } else { 0 }
        | if g.extra.is_some() { 4 } else { 0 }
        | if g.name.is_some() { 8 } else { 0 }
        | if g.comment.is_some() { 16 } else { 0 };
    let mut v = alloc::vec![0x1f, 0x8b, 8, flg];
    v.extend_from_slice(&g.mtime.to_le_bytes());
    v.push(xfl(level, strategy));
    v.push(g.os);
    if let Some(x) = &g.extra {
        let n = x.len() & 0xffff;
        v.extend_from_slice(&(n as u16).to_le_bytes());
        v.extend_from_slice(&x[..n]);
    }
    for s in [&g.name, &g.comment].into_iter().flatten() {
        v.extend_from_slice(until_nul(s));
        v.push(0);
    }
    if g.hcrc {
        let c = crc32(&v) as u16;
        v.extend_from_slice(&c.to_le_bytes());
    }
    v
}

/// The container header for `params` at the moment of the first `deflate()` call.
pub(crate) fn header(
    era: Era,
    container: &Container,
    w_bits: u8,
    level: u8,
    strategy: Strategy,
    dict_adler: Option<u32>,
) -> Vec<u8> {
    match container {
        Container::Raw => Vec::new(),
        Container::Zlib => zlib_header(era, w_bits, level, strategy, dict_adler),
        Container::Gzip(h) => gzip_header(era, h, level, strategy),
    }
}

/// The trailer: big-endian Adler-32 for zlib, CRC-32 and ISIZE for gzip.
pub(crate) fn trailer(container: &Container, adler: u32, crc: u32, total_in: u64) -> Vec<u8> {
    match container {
        Container::Raw => Vec::new(),
        Container::Zlib => adler.to_be_bytes().to_vec(),
        Container::Gzip(_) => {
            let mut v = crc.to_le_bytes().to_vec();
            v.extend_from_slice(&(total_in as u32).to_le_bytes());
            v
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_match_upstream() {
        // values observed from the upstream builds (see module docs)
        let h = |era, l| zlib_header(era, 15, l, Strategy::Default, None);
        assert_eq!(h(Era::E1_0_6, 0), [0x78, 0xda]);
        assert_eq!(h(Era::E1_0_6, 2), [0x78, 0x01]);
        assert_eq!(h(Era::E1_0_6, 5), [0x78, 0x9c]);
        assert_eq!(h(Era::E1_2_13, 0), [0x78, 0x01]);
        assert_eq!(h(Era::E1_2_13, 5), [0x78, 0x5e]);
        assert_eq!(h(Era::E1_2_13, 6), [0x78, 0x9c]);
        assert_eq!(h(Era::E1_2_13, 9), [0x78, 0xda]);
        assert_eq!(
            zlib_header(Era::E1_2_13, 9, 6, Strategy::Default, None),
            [0x18, 0x95]
        );
        let g = gzip_header(Era::E1_2_1, &GzHeader::ZlibDefault, 9, Strategy::Default);
        assert_eq!(g, [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 2, 255]);
        let g = gzip_header(
            Era::E1_2_13,
            &GzHeader::ZlibDefault,
            6,
            Strategy::HuffmanOnly,
        );
        assert_eq!(g, [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 4, 3]);
    }
}
