//! ext/standard/crypt.c: `crypt()` with the md5/sha256/sha512, Blowfish and
//! DES implementations PHP bundles (`PHP_USE_PHP_CRYPT_R`).

mod bf_tables;

use super::arg;
use crate::args::Arguments as CallArgs;
use crate::builtins::hash::md5_digest;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `PHP_MAX_SALT_LEN`
const MAX_SALT_LEN: usize = 123;

const ITOA64: &[u8; 64] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// `to64()`: `n` base64 digits, least significant first.
fn to64(out: &mut Vec<u8>, mut v: u32, n: usize) {
    for _ in 0..n {
        out.push(ITOA64[(v & 0x3f) as usize]);
        v >>= 6;
    }
}

/// `b64_from_24bit()` of the SHA-crypt code.
fn b64_24(out: &mut Vec<u8>, b2: u8, b1: u8, b0: u8, n: usize) {
    to64(out, ((b2 as u32) << 16) | ((b1 as u32) << 8) | b0 as u32, n);
}

// ---------------------------------------------------------------- MD5 crypt

/// `php_md5_crypt_r`.
fn md5_crypt(pw: &[u8], salt: &[u8]) -> Vec<u8> {
    let sp = salt.strip_prefix(b"$1$").unwrap_or(salt);
    let sl = sp
        .iter()
        .position(|&c| c == b'$')
        .unwrap_or(sp.len())
        .min(8);
    let sp = &sp[..sl];

    let mut ctx = pw.to_vec();
    ctx.extend_from_slice(b"$1$");
    ctx.extend_from_slice(sp);

    let mut inner = pw.to_vec();
    inner.extend_from_slice(sp);
    inner.extend_from_slice(pw);
    let mut final_ = md5_digest(&inner);
    let mut pl = pw.len();
    while pl > 0 {
        ctx.extend_from_slice(&final_[..pl.min(16)]);
        pl = pl.saturating_sub(16);
    }
    // Zend zeroes `final` before this loop, so the odd branch appends a NUL
    // byte rather than the first digest byte.
    let mut i = pw.len();
    while i != 0 {
        if i & 1 != 0 {
            ctx.push(0);
        } else if let Some(&c) = pw.first() {
            ctx.push(c);
        }
        i >>= 1;
    }
    final_ = md5_digest(&ctx);

    let mut out = b"$1$".to_vec();
    out.extend_from_slice(sp);
    out.push(b'$');
    for i in 0..1000u32 {
        let mut c = Vec::with_capacity(pw.len() * 2 + 16 + sl);
        if i & 1 != 0 {
            c.extend_from_slice(pw);
        } else {
            c.extend_from_slice(&final_);
        }
        if i % 3 != 0 {
            c.extend_from_slice(sp);
        }
        if i % 7 != 0 {
            c.extend_from_slice(pw);
        }
        if i & 1 != 0 {
            c.extend_from_slice(&final_);
        } else {
            c.extend_from_slice(pw);
        }
        final_ = md5_digest(&c);
    }
    let f = &final_;
    for (a, b, c) in [(0, 6, 12), (1, 7, 13), (2, 8, 14), (3, 9, 15), (4, 10, 5)] {
        to64(
            &mut out,
            ((f[a] as u32) << 16) | ((f[b] as u32) << 8) | f[c] as u32,
            4,
        );
    }
    to64(&mut out, f[11] as u32, 2);
    out
}

// --------------------------------------------------------- SHA-256/512 crypt

const ROUNDS_DEFAULT: usize = 5000;
const ROUNDS_MIN: u64 = 1000;
const ROUNDS_MAX: u64 = 999_999_999;
const SALT_LEN_MAX: usize = 16;

/// `php_sha256_crypt_r` / `php_sha512_crypt_r` share this body; `dsize` is the
/// digest length and `orders`/`tail` reproduce the trailing `b64_from_24bit`
/// calls of each variant.
fn sha2_crypt(
    key: &[u8],
    salt_in: &[u8],
    prefix: &[u8],
    dsize: usize,
    digest: fn(&[u8]) -> Vec<u8>,
    orders: &[[u8; 3]],
    tail: (u8, Option<u8>, u8, usize),
) -> Option<Vec<u8>> {
    let mut salt = salt_in.strip_prefix(prefix).unwrap_or(salt_in);
    let mut rounds = ROUNDS_DEFAULT;
    let mut rounds_custom = false;
    if let Some(num) = salt.strip_prefix(b"rounds=") {
        let end = num
            .iter()
            .position(|c| !c.is_ascii_digit())
            .unwrap_or(num.len());
        if num.get(end) == Some(&b'$') {
            let srounds = std::str::from_utf8(&num[..end])
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            salt = &num[end + 1..];
            if !(ROUNDS_MIN..=ROUNDS_MAX).contains(&srounds) {
                return None;
            }
            rounds = srounds as usize;
            rounds_custom = true;
        }
    }
    let salt_len = salt
        .iter()
        .position(|&c| c == b'$')
        .unwrap_or(salt.len())
        .min(SALT_LEN_MAX);
    let salt = &salt[..salt_len];

    let mut alt = {
        let mut b = key.to_vec();
        b.extend_from_slice(salt);
        b.extend_from_slice(key);
        digest(&b)
    };

    let mut a = key.to_vec();
    a.extend_from_slice(salt);
    let mut cnt = key.len();
    while cnt > dsize {
        a.extend_from_slice(&alt);
        cnt -= dsize;
    }
    a.extend_from_slice(&alt[..cnt]);

    let mut cnt = key.len();
    while cnt > 0 {
        if cnt & 1 != 0 {
            a.extend_from_slice(&alt);
        } else {
            a.extend_from_slice(key);
        }
        cnt >>= 1;
    }
    alt = digest(&a);

    let mut t = Vec::with_capacity(key.len() * key.len());
    for _ in 0..key.len() {
        t.extend_from_slice(key);
    }
    let temp = digest(&t);
    let mut p_bytes = Vec::with_capacity(key.len());
    let mut cnt = key.len();
    while cnt >= dsize {
        p_bytes.extend_from_slice(&temp);
        cnt -= dsize;
    }
    p_bytes.extend_from_slice(&temp[..cnt]);

    let mut t = Vec::with_capacity(salt.len() * (16 + alt[0] as usize));
    for _ in 0..(16 + alt[0] as usize) {
        t.extend_from_slice(salt);
    }
    let temp = digest(&t);
    let mut s_bytes = Vec::with_capacity(salt_len);
    let mut cnt = salt_len;
    while cnt >= dsize {
        s_bytes.extend_from_slice(&temp);
        cnt -= dsize;
    }
    s_bytes.extend_from_slice(&temp[..cnt]);

    for cnt in 0..rounds {
        let mut c = Vec::with_capacity(key.len() * 2 + salt.len() + dsize);
        if cnt & 1 != 0 {
            c.extend_from_slice(&p_bytes);
        } else {
            c.extend_from_slice(&alt);
        }
        if cnt % 3 != 0 {
            c.extend_from_slice(&s_bytes);
        }
        if cnt % 7 != 0 {
            c.extend_from_slice(&p_bytes);
        }
        if cnt & 1 != 0 {
            c.extend_from_slice(&alt);
        } else {
            c.extend_from_slice(&p_bytes);
        }
        alt = digest(&c);
    }

    let mut out = prefix.to_vec();
    if rounds_custom {
        out.extend_from_slice(b"rounds=");
        out.extend_from_slice(rounds.to_string().as_bytes());
        out.push(b'$');
    }
    out.extend_from_slice(salt);
    out.push(b'$');
    for [a, b, c] in orders {
        b64_24(
            &mut out,
            alt[*a as usize],
            alt[*b as usize],
            alt[*c as usize],
            4,
        );
    }
    let b1 = tail.1.map(|i| alt[i as usize]).unwrap_or(0);
    b64_24(&mut out, tail.0, b1, alt[tail.2 as usize], tail.3);

    Some(out)
}

const SHA256_ORDERS: [[u8; 3]; 10] = [
    [0, 10, 20],
    [21, 1, 11],
    [12, 22, 2],
    [3, 13, 23],
    [24, 4, 14],
    [15, 25, 5],
    [6, 16, 26],
    [27, 7, 17],
    [18, 28, 8],
    [9, 19, 29],
];

const SHA512_ORDERS: [[u8; 3]; 21] = [
    [0, 21, 42],
    [22, 43, 1],
    [44, 2, 23],
    [3, 24, 45],
    [25, 46, 4],
    [47, 5, 26],
    [6, 27, 48],
    [28, 49, 7],
    [50, 8, 29],
    [9, 30, 51],
    [31, 52, 10],
    [53, 11, 32],
    [12, 33, 54],
    [34, 55, 13],
    [56, 14, 35],
    [15, 36, 57],
    [37, 58, 16],
    [59, 17, 38],
    [18, 39, 60],
    [40, 61, 19],
    [62, 20, 41],
];

fn sha256_digest(data: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha256::digest(data).to_vec()
}

fn sha512_digest(data: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha512::digest(data).to_vec()
}

// -------------------------------------------------------------- Blowfish

const BF_MAGIC: [u32; 6] = [
    0x4F727068, 0x65616E42, 0x65686F6C, 0x64657253, 0x63727944, 0x6F756274,
];

const BF_ITOA64: &[u8; 64] = b"./ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

const BF_ATOI64: [u8; 0x60] = [
    64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 0, 1, 54, 55, 56, 57, 58, 59, 60, 61,
    62, 63, 64, 64, 64, 64, 64, 64, 64, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
    19, 20, 21, 22, 23, 24, 25, 26, 27, 64, 64, 64, 64, 64, 64, 28, 29, 30, 31, 32, 33, 34, 35, 36,
    37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 64, 64, 64, 64, 64,
];

/// `flags_by_subtype[]`: 2 = `$2a$`, 4 = `$2b$`/`$2y$`, 1 = `$2x$`.
const BF_FLAGS: [u8; 26] = [
    2, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 4, 0,
];

struct BfCtx {
    s: [[u32; 256]; 4],
    p: [u32; 18],
}

impl BfCtx {
    fn round(&self, l: u32) -> u32 {
        let tmp1 = self.s[3][(l & 0xff) as usize];
        let tmp2 = self.s[2][((l >> 8) & 0xff) as usize];
        let mut tmp3 = self.s[1][((l >> 16) & 0xff) as usize];
        tmp3 = tmp3.wrapping_add(self.s[0][(l >> 24) as usize]);
        tmp3 ^= tmp2;
        tmp3.wrapping_add(tmp1)
    }

    /// `BF_ENCRYPT`
    fn encrypt(&self, l: u32, r: u32) -> (u32, u32) {
        let mut l = l ^ self.p[0];
        let mut r = r;
        for n in 0..8 {
            r ^= self.round(l) ^ self.p[n * 2 + 1];
            l ^= self.round(r) ^ self.p[n * 2 + 2];
        }
        (r ^ self.p[17], l)
    }

    /// `BF_body()`: re-encrypt P and S in place starting from (0, 0).
    fn body(&mut self) {
        let (mut l, mut r) = (0u32, 0u32);
        for i in 0..9 {
            (l, r) = self.encrypt(l, r);
            self.p[i * 2] = l;
            self.p[i * 2 + 1] = r;
        }
        for i in 0..4 {
            for j in 0..128 {
                (l, r) = self.encrypt(l, r);
                self.s[i][j * 2] = l;
                self.s[i][j * 2 + 1] = r;
            }
        }
    }
}

fn bf_decode(src: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut dst = Vec::with_capacity(size);
    let mut i = 0usize;
    let at = |i: &mut usize| -> Option<u8> {
        let c = *src.get(*i)?;
        *i += 1;
        let t = c.wrapping_sub(0x20);
        if t >= 0x60 {
            return None;
        }
        match BF_ATOI64[t as usize] {
            d if d > 63 => None,
            d => Some(d),
        }
    };
    loop {
        let c1 = at(&mut i)?;
        let c2 = at(&mut i)?;
        dst.push((c1 << 2) | ((c2 & 0x30) >> 4));
        if dst.len() >= size {
            break;
        }
        let c3 = at(&mut i)?;
        dst.push(((c2 & 0x0f) << 4) | ((c3 & 0x3c) >> 2));
        if dst.len() >= size {
            break;
        }
        let c4 = at(&mut i)?;
        dst.push(((c3 & 0x03) << 6) | c4);
        if dst.len() >= size {
            break;
        }
    }
    Some(dst)
}

fn bf_encode(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < src.len() {
        let c1 = src[i];
        i += 1;
        out.push(BF_ITOA64[(c1 >> 2) as usize]);
        let mut c1 = (c1 & 0x03) << 4;
        if i >= src.len() {
            out.push(BF_ITOA64[c1 as usize]);
            break;
        }
        let c2 = src[i];
        i += 1;
        c1 |= c2 >> 4;
        out.push(BF_ITOA64[c1 as usize]);
        let mut c1 = (c2 & 0x0f) << 2;
        if i >= src.len() {
            out.push(BF_ITOA64[c1 as usize]);
            break;
        }
        let c2 = src[i];
        i += 1;
        c1 |= c2 >> 6;
        out.push(BF_ITOA64[c1 as usize]);
        out.push(BF_ITOA64[(c2 & 0x3f) as usize]);
    }
    out
}

/// `BF_set_key`: fills `expanded` (the Eksblowfish key) and `initial` (the
/// starting P array). The `$2a$` safety measure and the `$2x$` sign-extension
/// bug emulation are both keyed off `flags`.
fn bf_set_key(key: &[u8], flags: u8) -> ([u32; 18], [u32; 18]) {
    let bug = (flags & 1) as usize;
    let safety = ((flags as u32) & 2) << 15;
    let mut expanded = [0u32; 18];
    let mut initial = [0u32; 18];
    let mut ptr = 0usize;
    let mut sign = 0u32;
    let mut diff = 0u32;
    for i in 0..18 {
        let mut tmp = [0u32; 2];
        for j in 0..4 {
            // a password whose length is a multiple of 4 ends exactly on the
            // NUL the caller appends
            let c = key.get(ptr).copied().unwrap_or(0);
            tmp[0] = (tmp[0] << 8) | c as u32;
            // the buggy variant sign-extends the char to 32 bits first
            tmp[1] = (tmp[1] << 8) | ((c as i8 as i32) as u32);
            if j > 0 {
                sign |= tmp[1] & 0x80;
            }
            if c == 0 {
                ptr = 0;
            } else {
                ptr += 1;
            }
        }
        diff |= tmp[0] ^ tmp[1];
        expanded[i] = tmp[bug];
        initial[i] = bf_tables::P[i] ^ tmp[bug];
    }
    let mut d = diff;
    d |= d >> 16;
    d &= 0xffff;
    d = d.wrapping_add(0xffff);
    sign <<= 9;
    sign &= !d & safety;
    initial[0] ^= sign;
    (expanded, initial)
}

/// `BF_crypt`; `None` is the `*0` failure path.
fn bf_crypt(key: &[u8], setting: &[u8]) -> Option<Vec<u8>> {
    if setting.len() < 7
        || setting[0] != b'$'
        || setting[1] != b'2'
        || !setting[2].is_ascii_lowercase()
        || BF_FLAGS[(setting[2] - b'a') as usize] == 0
        || setting[3] != b'$'
        || !(b'0'..=b'3').contains(&setting[4])
        || !setting[5].is_ascii_digit()
        || (setting[4] == b'3' && setting[5] > b'1')
        || setting[6] != b'$'
    {
        return None;
    }
    let count = 1u32 << ((setting[4] - b'0') as u32 * 10 + (setting[5] - b'0') as u32);
    if count < 16 {
        return None;
    }
    let salt_bytes = bf_decode(&setting[7..], 16)?;
    let mut salt = [0u32; 4];
    for i in 0..4 {
        salt[i] = u32::from_be_bytes([
            salt_bytes[i * 4],
            salt_bytes[i * 4 + 1],
            salt_bytes[i * 4 + 2],
            salt_bytes[i * 4 + 3],
        ]);
    }

    let (expanded, initial) = bf_set_key(key, BF_FLAGS[(setting[2] - b'a') as usize]);
    let mut ctx = BfCtx {
        s: bf_tables::S,
        p: initial,
    };

    let (mut l, mut r) = (0u32, 0u32);
    for i in (0..18).step_by(2) {
        l ^= salt[i & 2];
        r ^= salt[(i & 2) + 1];
        (l, r) = ctx.encrypt(l, r);
        ctx.p[i] = l;
        ctx.p[i + 1] = r;
    }
    let mut k = 0usize;
    loop {
        k += 4;
        l ^= salt[(16 + 2) & 3];
        r ^= salt[(16 + 3) & 3];
        (l, r) = ctx.encrypt(l, r);
        set_s(&mut ctx, k - 4, l);
        set_s(&mut ctx, k - 3, r);
        l ^= salt[(16 + 4) & 3];
        r ^= salt[(16 + 5) & 3];
        (l, r) = ctx.encrypt(l, r);
        set_s(&mut ctx, k - 2, l);
        set_s(&mut ctx, k - 1, r);
        if k >= 0x3ff {
            break;
        }
    }

    for _ in 0..count {
        for (word, key) in ctx.p.iter_mut().zip(expanded) {
            *word ^= key;
        }
        ctx.body();
        for i in 0..16 {
            ctx.p[i] ^= salt[i % 4];
        }
        ctx.p[16] ^= salt[0];
        ctx.p[17] ^= salt[1];
        ctx.body();
    }

    let mut words = [0u32; 6];
    for i in (0..6).step_by(2) {
        let (mut l, mut r) = (BF_MAGIC[i], BF_MAGIC[i + 1]);
        for _ in 0..64 {
            (l, r) = ctx.encrypt(l, r);
        }
        words[i] = l;
        words[i + 1] = r;
    }

    let mut out = setting[..7 + 22 - 1].to_vec();
    let last = setting[7 + 22 - 1].wrapping_sub(0x20) as usize;
    out.push(BF_ITOA64[(BF_ATOI64[last] & 0x30) as usize]);
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
    out.extend_from_slice(&bf_encode(&bytes[..23]));
    Some(out)
}

fn set_s(ctx: &mut BfCtx, i: usize, v: u32) {
    ctx.s[i / 256][i % 256] = v;
}

// ------------------------------------------------------------------- DES

// The crypt(3) DES works on the raw 8 key bytes; crypt_freesec.c's tables
// below are the standard permutations.

const DES_IP: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6,
    64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61,
    53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];

const DES_P: [u8; 32] = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19,
    13, 30, 6, 22, 11, 4, 25,
];

const DES_PC1: [u8; 56] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60,
    52, 44, 36, 63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29,
    21, 13, 5, 28, 20, 12, 4,
];

const DES_PC2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2, 41, 52,
    31, 37, 47, 55, 30, 40, 51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
];

const DES_SHIFTS: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];

const DES_SBOX: [[u8; 64]; 8] = [
    [
        14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12,
        11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9,
        1, 7, 5, 11, 3, 14, 10, 0, 6, 13,
    ],
    [
        15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1,
        10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15,
        4, 2, 11, 6, 7, 12, 0, 5, 14, 9,
    ],
    [
        10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5,
        14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6,
        9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12,
    ],
    [
        7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2,
        12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 1,
        13, 8, 9, 4, 5, 11, 12, 7, 2, 14,
    ],
    [
        2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15,
        10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14,
        2, 13, 6, 15, 0, 9, 10, 4, 5, 3,
    ],
    [
        12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13,
        14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5,
        15, 10, 11, 14, 1, 7, 6, 0, 8, 13,
    ],
    [
        4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5,
        12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4,
        10, 7, 9, 5, 0, 15, 14, 2, 3, 12,
    ],
    [
        13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6,
        11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10,
        8, 13, 15, 12, 9, 0, 3, 5, 6, 11,
    ],
];

/// `des_setkey()` + the E-round subkeys of crypt_freesec.c.
struct DesState {
    /// `en_keysl[r]`, `en_keysr[r]` for round `r`
    keys: [(u32, u32); 16],
}

impl DesState {
    fn new(key: &[u8; 8]) -> DesState {
        let rawkey0 = u32::from_be_bytes([key[0], key[1], key[2], key[3]]);
        let rawkey1 = u32::from_be_bytes([key[4], key[5], key[6], key[7]]);
        let mut k0 = 0u32;
        let mut k1 = 0u32;
        for (i, x) in [
            rawkey0 >> 25,
            (rawkey0 >> 17) & 0x7f,
            (rawkey0 >> 9) & 0x7f,
            (rawkey0 >> 1) & 0x7f,
            rawkey1 >> 25,
            (rawkey1 >> 17) & 0x7f,
            (rawkey1 >> 9) & 0x7f,
            (rawkey1 >> 1) & 0x7f,
        ]
        .iter()
        .enumerate()
        {
            k0 |= tables().key_l[i][*x as usize];
            k1 |= tables().key_r[i][*x as usize];
        }
        let mut shifts = 0u32;
        let mut keys = [(0u32, 0u32); 16];
        for (round, slot) in keys.iter_mut().enumerate() {
            shifts += DES_SHIFTS[round];
            let t0 = (k0 << shifts) | (k0 >> (28 - shifts));
            let t1 = (k1 << shifts) | (k1 >> (28 - shifts));
            let t0 = t0 & 0x0fff_ffff;
            let t1 = t1 & 0x0fff_ffff;
            let idx0 = [
                (t0 >> 21) & 0x7f,
                (t0 >> 14) & 0x7f,
                (t0 >> 7) & 0x7f,
                t0 & 0x7f,
                (t1 >> 21) & 0x7f,
                (t1 >> 14) & 0x7f,
                (t1 >> 7) & 0x7f,
                t1 & 0x7f,
            ];
            let mut l = 0u32;
            let mut r = 0u32;
            for (i, x) in idx0.iter().enumerate() {
                l |= tables().comp_l[i][*x as usize];
                r |= tables().comp_r[i][*x as usize];
            }
            *slot = (l, r);
        }
        DesState { keys }
    }
}

const DES_BITS32: [u32; 32] = [
    0x80000000, 0x40000000, 0x20000000, 0x10000000, 0x08000000, 0x04000000, 0x02000000, 0x01000000,
    0x00800000, 0x00400000, 0x00200000, 0x00100000, 0x00080000, 0x00040000, 0x00020000, 0x00010000,
    0x00008000, 0x00004000, 0x00002000, 0x00001000, 0x00000800, 0x00000400, 0x00000200, 0x00000100,
    0x00000080, 0x00000040, 0x00000020, 0x00000010, 0x00000008, 0x00000004, 0x00000002, 0x00000001,
];

/// Tables from crypt_freesec.c, built at compile time by `build_masks()`.
static DES_TABLES: std::sync::OnceLock<DesTables> = std::sync::OnceLock::new();

struct DesTables {
    ip_l: [[u32; 256]; 8],
    ip_r: [[u32; 256]; 8],
    fp_l: [[u32; 256]; 8],
    fp_r: [[u32; 256]; 8],
    key_l: [[u32; 128]; 8],
    key_r: [[u32; 128]; 8],
    comp_l: [[u32; 128]; 8],
    comp_r: [[u32; 128]; 8],
    m_sbox: [[u8; 4096]; 4],
    psbox: [[u32; 256]; 4],
}

fn tables() -> &'static DesTables {
    DES_TABLES.get_or_init(build_masks)
}

fn build_masks() -> DesTables {
    let mut t = DesTables {
        ip_l: [[0; 256]; 8],
        ip_r: [[0; 256]; 8],
        fp_l: [[0; 256]; 8],
        fp_r: [[0; 256]; 8],
        key_l: [[0; 128]; 8],
        key_r: [[0; 128]; 8],
        comp_l: [[0; 128]; 8],
        comp_r: [[0; 128]; 8],
        m_sbox: [[0; 4096]; 4],
        psbox: [[0; 256]; 4],
    };
    // `u_sbox` inverts the bit order of each S-box entry
    let mut u_sbox = [[0u8; 64]; 8];
    for (inverted, original) in u_sbox.iter_mut().zip(DES_SBOX) {
        for (j, entry) in inverted.iter_mut().enumerate() {
            let b = (j & 0x20) | ((j & 1) << 4) | ((j >> 1) & 0xf);
            *entry = original[b];
        }
    }
    for b in 0..4 {
        for i in 0..64 {
            for j in 0..64 {
                t.m_sbox[b][(i << 6) | j] = (u_sbox[b * 2][i] << 4) | u_sbox[b * 2 + 1][j];
            }
        }
    }
    let mut init_perm = [0u8; 64];
    let mut final_perm = [0u8; 64];
    for i in 0..64 {
        init_perm[DES_IP[i] as usize - 1] = i as u8;
        final_perm[i] = DES_IP[i] - 1;
    }
    let mut inv_key_perm = [255u8; 64];
    for i in 0..56 {
        inv_key_perm[DES_PC1[i] as usize - 1] = i as u8;
    }
    let mut inv_comp_perm = [255u8; 56];
    for i in 0..48 {
        inv_comp_perm[DES_PC2[i] as usize - 1] = i as u8;
    }
    let bits8: [u32; 8] = [0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01];
    for k in 0..8 {
        for i in 0..256usize {
            for (j, bit) in bits8.iter().enumerate() {
                let inbit = 8 * k + j;
                if i as u32 & bit != 0 {
                    let obit = init_perm[inbit] as usize;
                    if obit < 32 {
                        t.ip_l[k][i] |= DES_BITS32[obit];
                    } else {
                        t.ip_r[k][i] |= DES_BITS32[obit - 32];
                    }
                    let obit = final_perm[inbit] as usize;
                    if obit < 32 {
                        t.fp_l[k][i] |= DES_BITS32[obit];
                    } else {
                        t.fp_r[k][i] |= DES_BITS32[obit - 32];
                    }
                }
            }
        }
    }
    // bits28/bits24 are bits32 shifted by 4 and 8 entries in the C code
    let bits28: Vec<u32> = DES_BITS32.iter().skip(4).copied().collect();
    let bits24: Vec<u32> = DES_BITS32.iter().skip(8).copied().collect();
    for k in 0..8 {
        for i in 0..128usize {
            for j in 0..7 {
                let inbit = 8 * k + j;
                if i as u32 & bits8[j + 1] != 0 {
                    let obit = inv_key_perm[inbit];
                    if obit == 255 {
                        continue;
                    }
                    let obit = obit as usize;
                    if obit < 28 {
                        t.key_l[k][i] |= bits28[obit];
                    } else {
                        t.key_r[k][i] |= bits28[obit - 28];
                    }
                }
            }
            for j in 0..7 {
                let inbit = 7 * k + j;
                if i as u32 & bits8[j + 1] != 0 {
                    let obit = inv_comp_perm[inbit];
                    if obit == 255 {
                        continue;
                    }
                    let obit = obit as usize;
                    if obit < 24 {
                        t.comp_l[k][i] |= bits24[obit];
                    } else {
                        t.comp_r[k][i] |= bits24[obit - 24];
                    }
                }
            }
        }
    }
    let mut un_pbox = [0usize; 32];
    for (i, &p) in DES_P.iter().enumerate() {
        un_pbox[p as usize - 1] = i;
    }
    for (b, table) in t.psbox.iter_mut().enumerate() {
        for (i, entry) in table.iter_mut().enumerate() {
            let mut p = 0u32;
            for (j, bit) in bits8.iter().enumerate() {
                if i as u32 & bit != 0 {
                    p |= DES_BITS32[un_pbox[8 * b + j]];
                }
            }
            *entry = p;
        }
    }
    t
}

fn do_des(l_in: u32, r_in: u32, mut count: u32, saltbits: u32, st: &DesState) -> (u32, u32) {
    let t = tables();
    let mut l = 0u32;
    let mut r = 0u32;
    for (i, x) in [
        l_in >> 24,
        (l_in >> 16) & 0xff,
        (l_in >> 8) & 0xff,
        l_in & 0xff,
        r_in >> 24,
        (r_in >> 16) & 0xff,
        (r_in >> 8) & 0xff,
        r_in & 0xff,
    ]
    .iter()
    .enumerate()
    {
        l |= t.ip_l[i][*x as usize];
        r |= t.ip_r[i][*x as usize];
    }
    while count > 0 {
        let mut f = 0u32;
        for &(kl, kr) in st.keys.iter() {
            let r48l = ((r & 0x0000_0001) << 23)
                | ((r & 0xf800_0000) >> 9)
                | ((r & 0x1f80_0000) >> 11)
                | ((r & 0x01f8_0000) >> 13)
                | ((r & 0x001f_8000) >> 15);
            let mut r48r = ((r & 0x0001_f800) << 7)
                | ((r & 0x0000_1f80) << 5)
                | ((r & 0x0000_01f8) << 3)
                | ((r & 0x0000_001f) << 1)
                | ((r & 0x8000_0000) >> 31);
            let x = (r48l ^ r48r) & saltbits;
            let r48l = r48l ^ x ^ kl;
            r48r ^= x ^ kr;
            f = t.psbox[0][t.m_sbox[0][(r48l >> 12) as usize] as usize]
                | t.psbox[1][t.m_sbox[1][(r48l & 0xfff) as usize] as usize]
                | t.psbox[2][t.m_sbox[2][(r48r >> 12) as usize] as usize]
                | t.psbox[3][t.m_sbox[3][(r48r & 0xfff) as usize] as usize];
            f ^= l;
            l = r;
            r = f;
        }
        r = l;
        l = f;
        count -= 1;
    }
    let mut l_out = 0u32;
    let mut r_out = 0u32;
    for (i, x) in [
        l >> 24,
        (l >> 16) & 0xff,
        (l >> 8) & 0xff,
        l & 0xff,
        r >> 24,
        (r >> 16) & 0xff,
        (r >> 8) & 0xff,
        r & 0xff,
    ]
    .iter()
    .enumerate()
    {
        l_out |= t.fp_l[i][*x as usize];
        r_out |= t.fp_r[i][*x as usize];
    }
    (l_out, r_out)
}

/// `setup_salt()`: spread the 24 salt bits over the E-expanded 48-bit block.
fn salt_bits(salt: u32) -> u32 {
    let mut bits = 0u32;
    for i in 0..24 {
        if salt & (1 << i) != 0 {
            bits |= 0x80_0000 >> i;
        }
    }
    bits
}

fn des_ascii_to_bin(ch: u8) -> u8 {
    let sch = ch as i8;
    let mut retval = (sch as i32) - (b'.' as i32);
    if sch >= b'A' as i8 {
        retval = (sch as i32) - (b'A' as i32 - 12);
        if sch >= b'a' as i8 {
            retval = (sch as i32) - (b'a' as i32 - 38);
        }
    }
    (retval & 0x3f) as u8
}

fn des_ascii_is_unsafe(ch: u8) -> bool {
    ch == 0 || ch == b'\n' || ch == b':'
}

/// `_crypt_extended_r`.
fn des_crypt(key: &[u8], setting: &[u8]) -> Option<Vec<u8>> {
    let mut keybuf = [0u8; 8];
    let mut rest = key;
    for slot in keybuf.iter_mut() {
        let c = rest.first().copied().unwrap_or(0);
        *slot = c << 1;
        if c != 0 {
            rest = &rest[1..];
        }
    }
    let mut state = DesState::new(&keybuf);
    let mut out = Vec::new();
    let count;
    let salt;
    if setting[0] == b'_' {
        if setting.len() < 9 {
            return None;
        }
        let mut c = 0u32;
        for (i, &digit) in setting[1..5].iter().enumerate() {
            let v = des_ascii_to_bin(digit);
            if ITOA64[v as usize] != digit {
                return None;
            }
            c |= (v as u32) << (i * 6);
        }
        if c == 0 {
            return None;
        }
        count = c;
        let mut s = 0u32;
        for (i, &digit) in setting[5..9].iter().enumerate() {
            let v = des_ascii_to_bin(digit);
            if ITOA64[v as usize] != digit {
                return None;
            }
            s |= (v as u32) << (i * 6);
        }
        salt = s;
        // `key` has already advanced past the 8 bytes folded into keybuf
        while rest.first().copied().unwrap_or(0) != 0 {
            // encrypt the key with itself, then fold in the next 8 key bytes
            let pre = u64::from_be_bytes(keybuf);
            let (r0, r1) = do_des((pre >> 32) as u32, pre as u32, 1, 0, &state);
            keybuf = [r0.to_be_bytes(), r1.to_be_bytes()]
                .concat()
                .try_into()
                .unwrap();
            let mut q = 0usize;
            while q < 8 && rest.first().copied().unwrap_or(0) != 0 {
                keybuf[q] ^= rest[0] << 1;
                rest = &rest[1..];
                q += 1;
            }
            state = DesState::new(&keybuf);
        }
        out.extend_from_slice(&setting[..9]);
    } else {
        count = 25;
        if des_ascii_is_unsafe(setting[0]) || des_ascii_is_unsafe(setting[1]) {
            return None;
        }
        salt = ((des_ascii_to_bin(setting[1]) as u32) << 6) | des_ascii_to_bin(setting[0]) as u32;
        out.push(setting[0]);
        out.push(setting[1]);
    }
    let (r0, r1) = do_des(0, 0, count, salt_bits(salt), &state);
    let mut l = r0 >> 8;
    out.push(ITOA64[((l >> 18) & 0x3f) as usize]);
    out.push(ITOA64[((l >> 12) & 0x3f) as usize]);
    out.push(ITOA64[((l >> 6) & 0x3f) as usize]);
    out.push(ITOA64[(l & 0x3f) as usize]);
    l = (r0 << 16) | ((r1 >> 16) & 0xffff);
    out.push(ITOA64[((l >> 18) & 0x3f) as usize]);
    out.push(ITOA64[((l >> 12) & 0x3f) as usize]);
    out.push(ITOA64[((l >> 6) & 0x3f) as usize]);
    out.push(ITOA64[(l & 0x3f) as usize]);
    l = r1 << 2;
    out.push(ITOA64[((l >> 12) & 0x3f) as usize]);
    out.push(ITOA64[((l >> 6) & 0x3f) as usize]);
    out.push(ITOA64[(l & 0x3f) as usize]);
    Some(out)
}

pub static FUNCS: &[crate::builtins::signatures::Function] =
    &[crate::builtins::signatures::Function {
        name: "crypt",
        module: "standard",
        handler: crypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"string"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![crate::func::AttrDecl {
                        name: crate::zval::ZStr::from_slice(b"SensitiveParameter"),
                        args: vec![],
                        line: 1,
                        strict_types: false,
                        validation_error: None,
                    }],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"salt"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    }];

/// The crypt result for a setting, or None when it cannot be honoured. This
/// is `php_crypt()`'s dispatch without the PHP-level "*0"/"*1" fallback, which
/// `password_verify()` needs to tell "wrong password" from "bad setting".
pub(crate) fn crypt_dispatch(pw: &[u8], salt: &[u8]) -> Option<Vec<u8>> {
    if salt.starts_with(b"*0") || salt.starts_with(b"*1") {
        None
    } else if salt.starts_with(b"$1$") {
        Some(md5_crypt(pw, salt))
    } else if salt.starts_with(b"$6$") {
        sha2_crypt(
            pw,
            salt,
            b"$6$",
            64,
            sha512_digest,
            &SHA512_ORDERS,
            (0, None, 63, 2),
        )
    } else if salt.starts_with(b"$5$") {
        sha2_crypt(
            pw,
            salt,
            b"$5$",
            32,
            sha256_digest,
            &SHA256_ORDERS,
            (0, Some(31), 30, 3),
        )
    } else if salt.len() >= 4
        && salt[0] == b'$'
        && salt[1] == b'2'
        && salt[3] == b'$'
        && salt[2] != 0
    {
        bf_crypt(pw, salt)
    } else if !salt.is_empty()
        && (salt[0] == b'_'
            || (salt.len() >= 2 && is_valid_des_salt(salt[0]) && is_valid_des_salt(salt[1])))
    {
        des_crypt(pw, salt)
    } else {
        None
    }
}

/// `PHP_FUNCTION(crypt)`.
fn crypt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let pw = match arg(args, 0) {
        Zval::Str(s) => s.to_vec(),
        v => vm.zval_to_bytes_silent(&v),
    };
    let salt_in = match arg(args, 1) {
        Zval::Str(s) => s.to_vec(),
        v => vm.zval_to_bytes_silent(&v),
    };
    // Zend pads the salt with '$' to PHP_MAX_SALT_LEN before dispatching
    let n = salt_in.len().min(MAX_SALT_LEN);
    let mut salt = [b'$'; MAX_SALT_LEN];
    salt[..n].copy_from_slice(&salt_in[..n]);
    let salt = &salt[..n];

    let out = crypt_dispatch(&pw, salt);
    match out {
        Some(o) => Zval::Str(ZStr::new(o)),
        None if salt.starts_with(b"*0") => Zval::Str(ZStr::new(b"*1".to_vec())),
        None => Zval::Str(ZStr::new(b"*0".to_vec())),
    }
}

fn is_valid_des_salt(c: u8) -> bool {
    c.is_ascii_alphanumeric() || (b'.'..=b'9').contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(v: &[u8]) -> String {
        v.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn run(pw: &[u8], salt: &[u8]) -> String {
        let n = salt.len().min(MAX_SALT_LEN);
        let mut s = [b'$'; MAX_SALT_LEN];
        s[..n].copy_from_slice(&salt[..n]);
        let salt = &s[..n];
        let out = if salt.starts_with(b"$1$") {
            Some(md5_crypt(pw, salt))
        } else if salt.starts_with(b"$6$") {
            sha2_crypt(
                pw,
                salt,
                b"$6$",
                64,
                sha512_digest,
                &SHA512_ORDERS,
                (0, None, 63, 2),
            )
        } else if salt.starts_with(b"$5$") {
            sha2_crypt(
                pw,
                salt,
                b"$5$",
                32,
                sha256_digest,
                &SHA256_ORDERS,
                (0, Some(31), 30, 3),
            )
        } else if salt.starts_with(b"$2") {
            bf_crypt(pw, salt)
        } else {
            des_crypt(pw, salt)
        };
        String::from_utf8_lossy(&out.unwrap_or_else(|| b"*0".to_vec())).into_owned()
    }

    #[test]
    fn md5_debug() {
        let pw = b"rasmuslerdorf";
        let sp = b"rasmusle";
        let mut inner = pw.to_vec();
        inner.extend_from_slice(sp);
        inner.extend_from_slice(pw);
        eprintln!("inner {}", hex(&md5_digest(&inner)));
        let mut ctx = pw.to_vec();
        ctx.extend_from_slice(b"$1$");
        ctx.extend_from_slice(sp);
        let mut final_ = md5_digest(&inner);
        let mut pl = pw.len();
        while pl > 0 {
            ctx.extend_from_slice(&final_[..pl.min(16)]);
            pl = pl.saturating_sub(16);
        }
        let mut i = pw.len();
        while i != 0 {
            if i & 1 != 0 {
                ctx.extend_from_slice(&final_[..1]);
            } else {
                ctx.push(pw[0]);
            }
            i >>= 1;
        }
        final_ = md5_digest(&ctx);
        eprintln!("after-a {}", hex(&final_));
        for k in 0..1000u32 {
            let mut c = Vec::new();
            if k & 1 != 0 {
                c.extend_from_slice(pw);
            } else {
                c.extend_from_slice(&final_);
            }
            if k % 3 != 0 {
                c.extend_from_slice(sp);
            }
            if k % 7 != 0 {
                c.extend_from_slice(pw);
            }
            if k & 1 != 0 {
                c.extend_from_slice(&final_);
            } else {
                c.extend_from_slice(pw);
            }
            final_ = md5_digest(&c);
            if !(3..=997).contains(&k) {
                eprintln!("iter {} {}", k, hex(&final_));
            }
        }
    }

    #[test]
    fn crypt_vectors() {
        assert_eq!(run(b"rasmuslerdorf", b"rl"), "rl.3StKT.4T8M");
        assert_eq!(run(b"rasmuslerdorf", b"_J9..rasm"), "_J9..rasmBYk8r9AiWNc");
        assert_eq!(
            run(b"rasmuslerdorf", b"$1$rasmusle$"),
            "$1$rasmusle$rISCgZzpwk3UhDidwXvin0"
        );
        assert_eq!(
            run(b"rasmuslerdorf", b"$2a$07$rasmuslerd............"),
            "$2a$07$rasmuslerd............nIdrcHdxcUxWomQX9j6kvERCFjTg7Ra"
        );
        assert_eq!(
            run(b"Hello world!", b"$5$saltstring"),
            "$5$saltstring$5B8vYYiY.CVt1RlTTf8KbXBH3hsxY/GNooZaBBGWEc5"
        );
        assert_eq!(
            run(b"Hello world!", b"$6$saltstring"),
            "$6$saltstring$svn8UoSVapNtMuq1ukKS4tPQd8iKwSMHWjl/O817G3uBnIFNjnQJuesI68u4OTLiBFdcbYEdFCoEOfaS35inz1"
        );
    }
}
