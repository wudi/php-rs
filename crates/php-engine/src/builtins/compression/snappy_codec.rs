//! Safe Rust implementation of the raw Snappy block format.
#![forbid(unsafe_code)]

use std::cell::RefCell;

const BLOCK: usize = 1 << 16;
const HASH_BITS: u32 = 14;
/// Bytes kept unread at the end of a block so four-byte loads stay in range.
const MARGIN: usize = 15;

thread_local! {
    /// Reused between calls so short inputs do not pay for a fresh table.
    static TABLE: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
}

pub(super) enum DecodeError {
    Length,
    Memory,
    Data,
}

fn emit_literal(out: &mut Vec<u8>, literal: &[u8]) {
    let n = literal.len() - 1;
    if n < 60 {
        out.push((n << 2) as u8);
    } else {
        let bytes = (n as u32).to_le_bytes();
        let count = (32 - (n as u32).leading_zeros()).div_ceil(8) as usize;
        out.push(((59 + count) << 2) as u8);
        out.extend_from_slice(&bytes[..count]);
    }
    out.extend_from_slice(literal);
}

fn emit_copy_short(out: &mut Vec<u8>, offset: usize, len: usize) {
    if len < 12 && offset < 2048 {
        out.push(1 | (((len - 4) as u8) << 2) | (((offset >> 8) as u8) << 5));
        out.push(offset as u8);
    } else {
        out.extend_from_slice(&[
            2 | (((len - 1) as u8) << 2),
            offset as u8,
            (offset >> 8) as u8,
        ]);
    }
}

fn emit_copy(out: &mut Vec<u8>, offset: usize, mut len: usize) {
    while len >= 68 {
        emit_copy_short(out, offset, 64);
        len -= 64;
    }
    if len > 64 {
        emit_copy_short(out, offset, 60);
        len -= 60;
    }
    emit_copy_short(out, offset, len);
}

#[inline(always)]
fn load32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

#[inline(always)]
fn hash(word: u32) -> usize {
    (word.wrapping_mul(0x1e35_a7bd) >> (32 - HASH_BITS)) as usize
}

fn match_len(data: &[u8], from: usize, to: usize) -> usize {
    let mut len = 4;
    while to + len + 8 <= data.len() {
        let a = u64::from_le_bytes(data[from + len..from + len + 8].try_into().unwrap());
        let b = u64::from_le_bytes(data[to + len..to + len + 8].try_into().unwrap());
        let diff = a ^ b;
        if diff != 0 {
            return len + (diff.trailing_zeros() / 8) as usize;
        }
        len += 8;
    }
    while to + len < data.len() && data[from + len] == data[to + len] {
        len += 1;
    }
    len
}

fn compress_block(out: &mut Vec<u8>, data: &[u8], table: &mut [u16]) {
    let mut emitted = 0;
    if data.len() >= MARGIN {
        table.fill(0);
        let limit = data.len() - MARGIN;
        let mut at = 1;
        let mut skip = 32;
        while at <= limit {
            let word = load32(data, at);
            let slot = hash(word);
            let candidate = usize::from(table[slot]);
            table[slot] = at as u16;
            if candidate >= at || load32(data, candidate) != word {
                at += skip >> 5;
                skip += 1;
                continue;
            }
            emit_literal(out, &data[emitted..at]);
            let mut candidate = candidate;
            loop {
                let len = match_len(data, candidate, at);
                emit_copy(out, at - candidate, len);
                at += len;
                emitted = at;
                if at >= limit {
                    at = limit + 1;
                    break;
                }
                table[hash(load32(data, at - 1))] = (at - 1) as u16;
                let word = load32(data, at);
                let slot = hash(word);
                candidate = usize::from(table[slot]);
                table[slot] = at as u16;
                if candidate >= at || load32(data, candidate) != word {
                    at += 1;
                    break;
                }
            }
            skip = 32;
        }
    }
    if emitted < data.len() {
        emit_literal(out, &data[emitted..]);
    }
}

pub(super) fn compress(input: &[u8]) -> Option<Vec<u8>> {
    let mut len = u32::try_from(input.len()).ok()?;
    let mut out = Vec::with_capacity(32 + input.len() + input.len() / 6);
    while len >= 0x80 {
        out.push((len as u8) | 0x80);
        len >>= 7;
    }
    out.push(len as u8);
    TABLE.with_borrow_mut(|table| {
        if input.len() >= MARGIN && table.is_empty() {
            let _persistent = crate::mem::pause();
            table.resize(1 << HASH_BITS, 0);
        }
        for block in input.chunks(BLOCK) {
            compress_block(&mut out, block, table);
        }
    });
    Some(out)
}

fn read_length(input: &[u8]) -> Option<(usize, &[u8])> {
    let mut value = 0u64;
    for (i, &byte) in input.iter().take(5).enumerate() {
        value |= u64::from(byte & 0x7f) << (7 * i);
        if byte < 0x80 {
            let len = u32::try_from(value).ok()?;
            return Some((len as usize, &input[i + 1..]));
        }
    }
    None
}

fn copy_match(out: &mut [u8], at: usize, offset: usize, n: usize) {
    let from = at - offset;
    let mut copied = 0;
    // Each pass doubles the available run when the copy overlaps itself.
    while copied < n {
        let step = (offset + copied).min(n - copied);
        out.copy_within(from..from + step, at + copied);
        copied += step;
    }
}

/// Slack that lets the fast decoder move whole 16-byte chunks.
const SLACK: usize = 80;

#[inline(always)]
fn move16(out: &mut [u8], from: usize, to: usize) {
    let chunk: [u8; 16] = out[from..from + 16].try_into().unwrap();
    out[to..to + 16].copy_from_slice(&chunk);
}

/// Decode common elements while both buffers have slack for wide copies.
/// Stops at anything unusual so the checked decoder handles it.
fn decompress_fast<'a>(mut src: &'a [u8], out: &mut [u8], mut at: usize) -> (&'a [u8], usize) {
    while src.len() >= SLACK && out.len() - at >= SLACK {
        let tag = src[0];
        let high = usize::from(tag >> 2);
        let (n, offset, used) = match tag & 3 {
            0 => {
                if high >= 60 {
                    break;
                }
                let n = high + 1;
                let mut i = 0;
                while i < n {
                    let chunk: [u8; 16] = src[1 + i..17 + i].try_into().unwrap();
                    out[at + i..at + i + 16].copy_from_slice(&chunk);
                    i += 16;
                }
                at += n;
                src = &src[1 + n..];
                continue;
            }
            1 => (4 + (high & 7), ((high >> 3) << 8) | usize::from(src[1]), 2),
            2 => (
                high + 1,
                usize::from(u16::from_le_bytes([src[1], src[2]])),
                3,
            ),
            _ => break,
        };
        if offset == 0 || offset > at {
            break;
        }
        if offset >= 16 {
            let from = at - offset;
            let mut i = 0;
            while i < n {
                move16(out, from + i, at + i);
                i += 16;
            }
        } else {
            copy_match(out, at, offset, n);
        }
        at += n;
        src = &src[used..];
    }
    (src, at)
}

pub(super) fn decompress(
    input: &[u8],
    allow: impl FnOnce(usize) -> bool,
) -> Result<Vec<u8>, DecodeError> {
    let (len, mut src) = read_length(input).ok_or(DecodeError::Length)?;
    // The densest element is a three-byte copy of 64 bytes.
    if len > src.len().saturating_mul(22) {
        return Err(DecodeError::Data);
    }
    if !allow(len) {
        return Err(DecodeError::Memory);
    }
    let mut out = vec![0u8; len];
    let mut at = 0;
    while !src.is_empty() {
        (src, at) = decompress_fast(src, &mut out, at);
        let Some((&tag, rest)) = src.split_first() else {
            break;
        };
        src = rest;
        let kind = tag & 3;
        let high = usize::from(tag >> 2);
        if kind == 0 {
            let mut n = high;
            if n >= 60 {
                let count = n - 59;
                let (bytes, rest) = src.split_at_checked(count).ok_or(DecodeError::Data)?;
                src = rest;
                let mut raw = [0u8; 4];
                raw[..count].copy_from_slice(bytes);
                n = u32::from_le_bytes(raw) as usize;
            }
            let n = n.checked_add(1).ok_or(DecodeError::Data)?;
            if n > len - at {
                return Err(DecodeError::Data);
            }
            let (literal, rest) = src.split_at_checked(n).ok_or(DecodeError::Data)?;
            src = rest;
            out[at..at + n].copy_from_slice(literal);
            at += n;
            continue;
        }
        let (n, offset) = match kind {
            1 => {
                let (&low, rest) = src.split_first().ok_or(DecodeError::Data)?;
                src = rest;
                (4 + (high & 7), ((high >> 3) << 8) | usize::from(low))
            }
            2 => {
                let (bytes, rest) = src.split_first_chunk::<2>().ok_or(DecodeError::Data)?;
                src = rest;
                (high + 1, usize::from(u16::from_le_bytes(*bytes)))
            }
            _ => {
                let (bytes, rest) = src.split_first_chunk::<4>().ok_or(DecodeError::Data)?;
                src = rest;
                (high + 1, u32::from_le_bytes(*bytes) as usize)
            }
        };
        if offset == 0 || offset > at || n > len - at {
            return Err(DecodeError::Data);
        }
        copy_match(&mut out, at, offset, n);
        at += n;
    }
    if at != len {
        return Err(DecodeError::Data);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let mut seed = 7u32;
        let noise: Vec<u8> = (0..200_000)
            .map(|i| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                if (i / 1000) % 2 == 0 {
                    (seed >> 16) as u8
                } else {
                    (i % 7) as u8
                }
            })
            .collect();
        for len in [0, 1, 14, 15, 16, 60, 61, 300, 70_000, 200_000] {
            let packed = compress(&noise[..len]).unwrap();
            assert!(decompress(&packed, |_| true).ok().unwrap() == noise[..len]);
            for cut in 0..packed.len().min(400) {
                assert!(decompress(&packed[..cut], |_| true).is_err());
            }
        }
    }

    #[test]
    fn round_trips_matches_near_block_ends() {
        for len in (15..400).chain(BLOCK - 40..BLOCK + 40) {
            let data: Vec<u8> = (0..len)
                .map(|i| b"abcabcabd0123456789abcdef0123456789"[(i + i / 97) % 35])
                .collect();
            let packed = compress(&data).unwrap();
            assert!(decompress(&packed, |_| true).ok().unwrap() == data, "{len}");
        }
    }

    #[test]
    fn rejects_bad_input() {
        assert!(matches!(
            decompress(&[], |_| true),
            Err(DecodeError::Length)
        ));
        assert!(matches!(
            decompress(&[0xff, 0xff, 0xff, 0xff, 0x1f], |_| true),
            Err(DecodeError::Length)
        ));
        assert!(matches!(
            decompress(&[8, 0, b'a', 0x0e, 0], |_| true),
            Err(DecodeError::Data)
        ));
    }
}
