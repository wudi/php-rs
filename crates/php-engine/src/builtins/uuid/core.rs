//! libuuid-compatible UUID parse, format, compare and generation.
//!
//! Parsing follows util-linux `uuid_parse`: exactly 36 characters, hyphens at
//! the canonical positions, ASCII hex digits, and a C-string length (bytes
//! after the first NUL are ignored). Formatting is lowercase hex.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const UUID_TYPE_DCE_TIME: i64 = 1;
pub(super) const UUID_TYPE_DCE_MD5: i64 = 3;
pub(super) const UUID_TYPE_DCE_RANDOM: i64 = 4;
pub(super) const UUID_TYPE_DCE_SHA1: i64 = 5;
pub(super) const UUID_TYPE_DCE_TIME_V6: i64 = 6;
pub(super) const UUID_TYPE_DCE_TIME_V7: i64 = 7;

pub(super) const UUID_VARIANT_NCS: i64 = 0;
pub(super) const UUID_VARIANT_DCE: i64 = 1;
pub(super) const UUID_VARIANT_MICROSOFT: i64 = 2;
pub(super) const UUID_VARIANT_OTHER: i64 = 3;

const GREGORIAN_OFFSET: u64 = 0x01B2_1DD2_1381_4000;
const HYPHEN_AT: [usize; 4] = [8, 13, 18, 23];

struct ClockState {
    last: u64,
    clock_seq: u16,
    node: [u8; 6],
    ready: bool,
}

impl ClockState {
    const fn new() -> Self {
        Self {
            last: 0,
            clock_seq: 0,
            node: [0; 6],
            ready: false,
        }
    }
}

static CLOCK: Mutex<ClockState> = Mutex::new(ClockState::new());

fn c_str_bytes(input: &[u8]) -> &[u8] {
    match input.iter().position(|&b| b == 0) {
        Some(i) => &input[..i],
        None => input,
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parse a 36-character UUID. `input` is treated as a C string.
pub(super) fn parse(input: &[u8]) -> Option<[u8; 16]> {
    let s = c_str_bytes(input);
    if s.len() != 36 {
        return None;
    }
    let mut out = [0u8; 16];
    let mut oi = 0;
    let mut i = 0;
    while i < 36 {
        if HYPHEN_AT.contains(&i) {
            if s[i] != b'-' {
                return None;
            }
            i += 1;
            continue;
        }
        let hi = hex_val(s[i])?;
        let lo = hex_val(*s.get(i + 1)?)?;
        out[oi] = (hi << 4) | lo;
        oi += 1;
        i += 2;
    }
    Some(out)
}

pub(super) fn unparse(uuid: &[u8; 16]) -> [u8; 36] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u8; 36];
    let mut p = 0;
    for (i, &b) in uuid.iter().enumerate() {
        if i == 4 || i == 6 || i == 8 || i == 10 {
            out[p] = b'-';
            p += 1;
        }
        out[p] = HEX[(b >> 4) as usize];
        out[p + 1] = HEX[(b & 15) as usize];
        p += 2;
    }
    out
}

/// UUID bytes are big-endian fields, so lexicographic order matches libuuid.
pub(super) fn compare(a: &[u8; 16], b: &[u8; 16]) -> i32 {
    match a.cmp(b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub(super) fn is_null(u: &[u8; 16]) -> bool {
    u.iter().all(|&b| b == 0)
}

pub(super) fn uuid_type(u: &[u8; 16]) -> i64 {
    i64::from(u[6] >> 4)
}

pub(super) fn uuid_variant(u: &[u8; 16]) -> i64 {
    let var = u[8];
    if var & 0x80 == 0 {
        UUID_VARIANT_NCS
    } else if var & 0x40 == 0 {
        UUID_VARIANT_DCE
    } else if var & 0x20 == 0 {
        UUID_VARIANT_MICROSOFT
    } else {
        UUID_VARIANT_OTHER
    }
}

/// Unix timestamp seconds from a version-1 UUID, matching libuuid `uuid_time`.
pub(super) fn uuid_time_v1(u: &[u8; 16]) -> i64 {
    let time_low = u32::from_be_bytes([u[0], u[1], u[2], u[3]]);
    let time_mid = u16::from_be_bytes([u[4], u[5]]);
    let time_hi = u16::from_be_bytes([u[6], u[7]]);
    let high = u32::from(time_mid) | (u32::from(time_hi & 0x0fff) << 16);
    let clock_reg = u64::from(time_low) | (u64::from(high) << 32);
    let clock_reg = clock_reg.wrapping_sub(GREGORIAN_OFFSET) as i64;
    clock_reg / 10_000_000
}

fn set_variant_and_version(u: &mut [u8; 16], version: u8) {
    u[6] = (u[6] & 0x0f) | (version << 4);
    u[8] = (u[8] & 0x3f) | 0x80;
}

fn fill_random(buf: &mut [u8]) -> bool {
    getrandom::fill(buf).is_ok()
}

fn now_ticks() -> u64 {
    let unix_100ns = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() * 10_000_000 + u64::from(d.subsec_nanos()) / 100,
        Err(_) => 0,
    };
    unix_100ns.saturating_add(GREGORIAN_OFFSET)
}

fn ensure_clock(state: &mut ClockState) {
    if state.ready {
        return;
    }
    if !fill_random(&mut state.node) {
        state.node = [0x01, 0, 0, 0, 0, 0];
    }
    state.node[0] |= 0x01;
    let mut seq = [0u8; 2];
    state.clock_seq = if fill_random(&mut seq) {
        u16::from_be_bytes(seq) & 0x3fff
    } else {
        1
    };
    if state.clock_seq == 0 {
        state.clock_seq = 1;
    }
    state.ready = true;
}

/// Next unique 100ns timestamp: `max(now, last+1)`, without busy waiting.
/// The clock never goes backwards, so the sequence stays fixed.
fn next_clock(state: &mut ClockState) -> u64 {
    ensure_clock(state);
    state.last = now_ticks().max(state.last + 1);
    state.last
}

fn fill_or_counter(buf: &mut [u8], counter: u64) {
    if fill_random(buf) {
        return;
    }
    // Keep the UUID unique when the CSPRNG is unavailable.
    let bytes = counter.to_be_bytes();
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = bytes[i % bytes.len()] ^ (i as u8).wrapping_mul(17);
    }
}

pub(super) fn generate_time() -> [u8; 16] {
    let mut state = CLOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ts = next_clock(&mut state);
    let clock_high = (ts >> 32) as u32;
    let clock_low = ts as u32;
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&clock_low.to_be_bytes());
    out[4..6].copy_from_slice(&((clock_high & 0xffff) as u16).to_be_bytes());
    let hi = ((clock_high >> 16) as u16 & 0x0fff) | 0x1000;
    out[6..8].copy_from_slice(&hi.to_be_bytes());
    out[8..10].copy_from_slice(&(state.clock_seq | 0x8000).to_be_bytes());
    out[10..16].copy_from_slice(&state.node);
    out
}

pub(super) fn generate_random() -> [u8; 16] {
    let mut out = [0u8; 16];
    if !fill_random(&mut out) {
        return generate_time();
    }
    set_variant_and_version(&mut out, UUID_TYPE_DCE_RANDOM as u8);
    out
}

pub(super) fn generate_time_v6() -> [u8; 16] {
    let mut state = CLOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ts = next_clock(&mut state);
    let clock_high = (ts >> 32) as u32;
    let clock_low = ts as u32;
    let mut out = [0u8; 16];
    out[0] = (clock_high >> 20) as u8;
    out[1] = (clock_high >> 12) as u8;
    out[2] = (clock_high >> 4) as u8;
    out[3] = ((clock_high << 4) as u8) | ((clock_low >> 28) as u8);
    out[4] = (clock_low >> 20) as u8;
    out[5] = (clock_low >> 12) as u8;
    out[6] = (clock_low >> 8) as u8;
    out[7] = clock_low as u8;
    fill_or_counter(&mut out[8..], ts);
    set_variant_and_version(&mut out, UUID_TYPE_DCE_TIME_V6 as u8);
    out
}

pub(super) fn generate_time_v7() -> [u8; 16] {
    let ticks = now_ticks().saturating_sub(GREGORIAN_OFFSET);
    let ms = ticks / 10_000;
    let mut out = [0u8; 16];
    out[0] = (ms >> 40) as u8;
    out[1] = (ms >> 32) as u8;
    out[2] = (ms >> 24) as u8;
    out[3] = (ms >> 16) as u8;
    out[4] = (ms >> 8) as u8;
    out[5] = ms as u8;
    fill_or_counter(&mut out[6..], ticks);
    set_variant_and_version(&mut out, UUID_TYPE_DCE_TIME_V7 as u8);
    out
}

pub(super) fn generate_default() -> [u8; 16] {
    generate_random()
}

pub(super) fn generate_md5(ns: &[u8; 16], name: &[u8]) -> [u8; 16] {
    use md5::{Digest, Md5};
    let mut hasher = Md5::new();
    hasher.update(ns);
    hasher.update(name);
    let mut out = [0u8; 16];
    out.copy_from_slice(&hasher.finalize());
    set_variant_and_version(&mut out, UUID_TYPE_DCE_MD5 as u8);
    out
}

pub(super) fn generate_sha1(ns: &[u8; 16], name: &[u8]) -> [u8; 16] {
    use sha1::{Digest, Sha1};
    let mut hasher = Sha1::new();
    hasher.update(ns);
    hasher.update(name);
    let mut out = [0u8; 16];
    out.copy_from_slice(&hasher.finalize()[..16]);
    set_variant_and_version(&mut out, UUID_TYPE_DCE_SHA1 as u8);
    out
}
