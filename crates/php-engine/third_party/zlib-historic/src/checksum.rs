//! Adler-32 and CRC-32, with zlib's `combine` operations.
//!
//! Provenance: the algorithms are the ones zlib uses (RFC 1950 Adler-32, RFC 1952
//! CRC-32 with the reflected polynomial `0xEDB88320`). `adler32_combine` follows
//! zlib's `adler32_combine_()` arithmetic; `crc32_combine` uses the
//! multiply-by-`x^(8·len)` method of zlib 1.2.12+'s `crc32_combine_op()`, which is
//! equivalent to the older GF(2) matrix method. Rewritten in Rust; no code is
//! shared with zlib's C beyond the published constants.

const BASE: u32 = 65521;
const NMAX: usize = 5552;

/// Adler-32 of `data` (initial value 1).
pub fn adler32(data: &[u8]) -> u32 {
    adler32_update(1, data)
}

/// Continue an Adler-32 from `adler` over `data`.
pub fn adler32_update(adler: u32, data: &[u8]) -> u32 {
    let mut a = adler & 0xffff;
    let mut b = adler >> 16;
    for chunk in data.chunks(NMAX) {
        for &x in chunk {
            a += u32::from(x);
            b += a;
        }
        a %= BASE;
        b %= BASE;
    }
    (b << 16) | a
}

/// Adler-32 of the concatenation `A ‖ B` from `adler32(A)`, `adler32(B)` and `len(B)`.
pub fn adler32_combine(adler1: u32, adler2: u32, len2: u64) -> u32 {
    let rem = (len2 % u64::from(BASE)) as u32;
    let mut sum1 = adler1 & 0xffff;
    let mut sum2 = (rem * sum1) % BASE;
    sum1 += (adler2 & 0xffff) + BASE - 1;
    sum2 += (adler1 >> 16) + (adler2 >> 16) + BASE - rem;
    if sum1 >= BASE {
        sum1 -= BASE;
    }
    if sum1 >= BASE {
        sum1 -= BASE;
    }
    if sum2 >= BASE << 1 {
        sum2 -= BASE << 1;
    }
    if sum2 >= BASE {
        sum2 -= BASE;
    }
    sum1 | (sum2 << 16)
}

const POLY: u32 = 0xEDB8_8320;

const fn make_table() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ POLY } else { c >> 1 };
            k += 1;
        }
        t[0][n] = c;
        n += 1;
    }
    let mut n = 0;
    while n < 256 {
        let mut k = 1;
        while k < 8 {
            let prev = t[k - 1][n];
            t[k][n] = (prev >> 8) ^ t[0][(prev & 0xff) as usize];
            k += 1;
        }
        n += 1;
    }
    t
}

static TABLE: [[u32; 256]; 8] = make_table();

/// CRC-32 of `data` (initial value 0).
pub fn crc32(data: &[u8]) -> u32 {
    crc32_update(0, data)
}

/// Continue a CRC-32 from `crc` over `data`.
pub fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    let (chunks, tail) = data.as_chunks::<8>();
    for ch in chunks {
        let lo = c ^ u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
        let hi = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
        c = TABLE[7][(lo & 0xff) as usize]
            ^ TABLE[6][((lo >> 8) & 0xff) as usize]
            ^ TABLE[5][((lo >> 16) & 0xff) as usize]
            ^ TABLE[4][(lo >> 24) as usize]
            ^ TABLE[3][(hi & 0xff) as usize]
            ^ TABLE[2][((hi >> 8) & 0xff) as usize]
            ^ TABLE[1][((hi >> 16) & 0xff) as usize]
            ^ TABLE[0][(hi >> 24) as usize];
    }
    for &x in tail {
        c = (c >> 8) ^ TABLE[0][((c ^ u32::from(x)) & 0xff) as usize];
    }
    !c
}

/// `a(x)·b(x) mod p(x)` in the reflected bit order CRC-32 uses.
fn multmodp(a: u32, mut b: u32) -> u32 {
    let mut m = 1u32 << 31;
    let mut p = 0u32;
    loop {
        if a & m != 0 {
            p ^= b;
            if a & (m - 1) == 0 {
                break;
            }
        }
        m >>= 1;
        b = if b & 1 != 0 { (b >> 1) ^ POLY } else { b >> 1 };
    }
    p
}

/// `x^(8·len) mod p(x)`.
fn x8nmodp(mut len: u64) -> u32 {
    // x^(2^k) for k = 3.. computed on the fly by squaring
    let mut p = 1u32 << 31; // x^0
    let mut sq = 1u32 << 23; // x^8
    while len != 0 {
        if len & 1 != 0 {
            p = multmodp(sq, p);
        }
        sq = multmodp(sq, sq);
        len >>= 1;
    }
    p
}

/// CRC-32 of the concatenation `A ‖ B` from `crc32(A)`, `crc32(B)` and `len(B)`.
pub fn crc32_combine(crc1: u32, crc2: u32, len2: u64) -> u32 {
    multmodp(x8nmodp(len2), crc1) ^ crc2
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    fn known_values() {
        assert_eq!(adler32(b""), 1);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(
            crc32(b"The quick brown fox jumps over the lazy dog"),
            0x414F_A339
        );
    }

    #[test]
    fn large_adler_uses_modulus() {
        let v = vec![0xffu8; 100_000];
        let (mut a, mut b) = (1u64, 0u64);
        for &x in &v {
            a = (a + u64::from(x)) % 65521;
            b = (b + a) % 65521;
        }
        assert_eq!(adler32(&v), ((b << 16) | a) as u32);
    }

    #[test]
    fn combine_matches_concatenation() {
        let data: Vec<u8> = (0..20_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        for split in [0usize, 1, 7, 8, 9, 5552, 5553, 10_000, 20_000] {
            let (a, b) = data.split_at(split);
            assert_eq!(
                adler32_combine(adler32(a), adler32(b), b.len() as u64),
                adler32(&data),
                "adler {split}"
            );
            assert_eq!(
                crc32_combine(crc32(a), crc32(b), b.len() as u64),
                crc32(&data),
                "crc {split}"
            );
            assert_eq!(adler32_update(adler32(a), b), adler32(&data));
            assert_eq!(crc32_update(crc32(a), b), crc32(&data));
        }
    }
}
