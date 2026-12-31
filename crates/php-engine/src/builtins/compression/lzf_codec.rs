//! Safe Rust port of the liblzf codec bundled with PECL LZF 1.7.1, in its
//! default speed-optimized mode. The BSD license is in
//! `third_party/liblzf/LICENSE`.

use std::cell::RefCell;

use super::common::allow_bytes;

const HLOG: u32 = 16;
const HSIZE: usize = 1 << HLOG;
const MAX_LIT: usize = 1 << 5;
const MAX_OFF: usize = 1 << 13;
const MAX_REF: usize = (1 << 8) + (1 << 3);

thread_local! {
    /// Reused between calls so short inputs do not pay for a fresh table.
    static TABLE: RefCell<Option<Box<[u32; HSIZE]>>> = const { RefCell::new(None) };
}

#[inline(always)]
fn window(data: &[u8], at: usize) -> u32 {
    (u32::from(data[at]) << 16) | (u32::from(data[at + 1]) << 8) | u32::from(data[at + 2])
}

#[inline(always)]
fn slot(hval: u32) -> usize {
    ((hval >> (24 - HLOG)).wrapping_sub(hval) as usize) & (HSIZE - 1)
}

#[inline(always)]
fn word(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

/// Length of the match between `reference` and `at`, which share three bytes.
#[inline(always)]
fn match_len(data: &[u8], reference: usize, at: usize, max: usize) -> usize {
    let mut len = 3;
    while len + 8 <= max
        && let (Some(a), Some(b)) = (word(data, reference + len), word(data, at + len))
    {
        let diff = a ^ b;
        if diff != 0 {
            return len + (diff.trailing_zeros() / 8) as usize;
        }
        len += 8;
    }
    while len < max && data[reference + len] == data[at + len] {
        len += 1;
    }
    len
}

/// Compress `data` into at most `limit` bytes, using the same capacity
/// checks as liblzf so that the accept/reject decision is identical.
pub(super) fn compress(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    if data.is_empty() || limit == 0 {
        return None;
    }
    TABLE.with_borrow_mut(|table| {
        let table = table.get_or_insert_with(|| {
            let _persistent = crate::mem::pause();
            vec![0u32; HSIZE].into_boxed_slice().try_into().unwrap()
        });
        table.fill(0);
        encode(data, limit, table)
    })
}

fn encode(data: &[u8], limit: usize, table: &mut [u32; HSIZE]) -> Option<Vec<u8>> {
    let n = data.len();
    // The capacity checks below keep `op` within `limit`; the slack covers
    // the reserved control byte of an empty trailing run.
    let mut out = vec![0u8; limit + 4];
    let mut ip = 0;
    let mut op = 1;
    let mut lit = 0;
    let mut hval = window_start(data);

    while ip + 2 < n {
        hval = (hval << 8) | u32::from(data[ip + 2]);
        let index = slot(hval);
        let reference = std::mem::replace(&mut table[index], ip as u32) as usize;
        let off = ip.wrapping_sub(reference).wrapping_sub(1);
        if off < MAX_OFF && reference > 0 && window(data, reference) == window(data, ip) {
            if op + 4 >= limit && op - usize::from(lit == 0) + 4 >= limit {
                return None;
            }
            out[op - lit - 1] = (lit as u8).wrapping_sub(1);
            op -= usize::from(lit == 0);

            let mut max = (n - ip - 2).min(MAX_REF);
            // liblzf's unrolled comparison runs to 19 bytes for these bounds.
            if max == 17 || max == 18 {
                max = 19;
            }
            let len = match_len(data, reference, ip, max);
            ip += len;
            let code = len - 2;
            if code < 7 {
                out[op] = ((off >> 8) + (code << 5)) as u8;
                op += 1;
            } else {
                out[op] = ((off >> 8) + (7 << 5)) as u8;
                out[op + 1] = (code - 7) as u8;
                op += 2;
            }
            out[op] = off as u8;
            op += 2;
            lit = 0;

            if ip + 2 >= n {
                break;
            }
            hval = window(data, ip - 1);
            table[slot(hval)] = (ip - 1) as u32;
        } else {
            if op >= limit {
                return None;
            }
            lit += 1;
            out[op] = data[ip];
            op += 1;
            ip += 1;
            if lit == MAX_LIT {
                out[op - lit - 1] = (lit - 1) as u8;
                lit = 0;
                op += 1;
            }
        }
    }

    if op + 3 > limit {
        return None;
    }
    while ip < n {
        lit += 1;
        out[op] = data[ip];
        op += 1;
        ip += 1;
        if lit == MAX_LIT {
            out[op - lit - 1] = (lit - 1) as u8;
            lit = 0;
            op += 1;
        }
    }
    out[op - lit - 1] = (lit as u8).wrapping_sub(1);
    op -= usize::from(lit == 0);
    out.truncate(op);
    Some(out)
}

fn window_start(data: &[u8]) -> u32 {
    match data {
        [a, b, ..] => (u32::from(*a) << 8) | u32::from(*b),
        _ => 0,
    }
}

/// Decode one LZF stream. `max` bounds the output for framed blocks.
pub(super) fn decompress(data: &[u8], max: Option<usize>) -> Option<Vec<u8>> {
    if data.is_empty() {
        return None;
    }
    let mut capacity = max.unwrap_or_else(|| data.len().max(512).saturating_mul(2));
    if !allow_bytes(capacity) {
        return None;
    }
    let mut out = vec![0u8; capacity];
    let mut ip = 0;
    let mut op = 0;

    while ip < data.len() {
        let ctrl = usize::from(data[ip]);
        ip += 1;
        let (len, back) = if ctrl < MAX_LIT {
            (ctrl + 1, 0)
        } else {
            let mut len = ctrl >> 5;
            if len == 7 {
                len += usize::from(*data.get(ip)?);
                ip += 1;
            }
            let back = ((ctrl & 0x1f) << 8) + usize::from(*data.get(ip)?) + 1;
            ip += 1;
            (len + 2, back)
        };
        let end = op + len;
        if end > out.len() {
            if max.is_some() {
                return None;
            }
            while capacity < end {
                capacity = capacity.checked_mul(2)?;
            }
            if !allow_bytes(capacity) {
                return None;
            }
            out.resize(capacity, 0);
        }
        if back == 0 {
            out[op..end].copy_from_slice(data.get(ip..ip + len)?);
            ip += len;
        } else {
            let start = op.checked_sub(back)?;
            if back == 1 {
                let byte = out[start];
                out[op..end].fill(byte);
            } else if len <= 16 {
                for i in 0..len {
                    out[op + i] = out[start + i];
                }
            } else {
                // Each pass doubles the copied prefix of a repeating pattern.
                let mut done = op;
                while done < end {
                    let chunk = (done - start).min(end - done);
                    out.copy_within(start..start + chunk, done);
                    done += chunk;
                }
            }
        }
        op = end;
    }
    out.truncate(op);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_upstream_encoding() {
        let plain = b"This is test of LZF extension";
        let packed = compress(plain, plain.len() + 128).unwrap();
        assert_eq!(packed, b"\x04This \x20\x02\x14test of LZF extension");
        assert_eq!(decompress(&packed, None).unwrap(), plain);
    }

    #[test]
    fn round_trips_varied_inputs() {
        let mut seed = 0x2545_f491_u32;
        for size in [1, 2, 3, 4, 5, 31, 32, 33, 64, 300, 9000, 70_000] {
            for alphabet in [1u32, 3, 16, 256] {
                let plain: Vec<u8> = (0..size)
                    .map(|_| {
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        (seed % alphabet) as u8
                    })
                    .collect();
                let packed = compress(&plain, size + (size / 25).max(128)).unwrap();
                assert_eq!(decompress(&packed, None).unwrap(), plain);
                assert_eq!(decompress(&packed, Some(size)).unwrap(), plain);
                assert!(decompress(&packed, Some(size - 1)).is_none());
            }
        }
    }

    #[test]
    fn rejects_truncated_and_invalid_streams() {
        for bad in [&[][..], &[1, b'a'], &[0x20], &[0xe0, 5], &[0, b'a', 0x20, 1]] {
            assert!(decompress(bad, None).is_none());
        }
    }
}
