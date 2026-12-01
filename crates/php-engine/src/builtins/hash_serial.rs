//! PHP `HashContext` state arrays (`php_hash_serialize_spec` in ext/hash/hash.c).
//!
//! A 64-bit integer is two signed 32-bit longs, low half first. A run of bytes
//! is one string. Messages that are still entirely inside the block buffer are
//! rebuilt from that buffer; checksums and MD2 keep a running state because
//! their serial form does not contain the input.

use std::sync::LazyLock;

use md2::digest::common::hazmat::SerializableState;
use md2::{Digest, Md2};

use crate::array::ZArray;
use crate::zval::{ZStr, Zval};

#[derive(Clone, Copy)]
pub(super) enum SumKind {
    Adler,
    Crc32,
    Crc32b,
    Crc32c,
    Fnv132,
    Fnv1a32,
    Fnv164,
    Fnv1a64,
    Joaat,
}

#[derive(Clone)]
pub(super) enum Carry {
    None,
    Sum { kind: SumKind, state: u128 },
    Md2(Md2),
}

pub(super) enum Restored {
    Bytes(Vec<u8>),
    Live(Carry),
}

pub(super) fn serial_name(algo: &str) -> &str {
    // Both names share `php_hash_snefru_ops`, whose algo string is "snefru".
    if algo == "snefru256" { "snefru" } else { algo }
}

pub(super) fn absorb(carry: &mut Carry, buf: &mut Vec<u8>, data: &[u8]) {
    match carry {
        Carry::None => buf.extend_from_slice(data),
        Carry::Sum { kind, state } => *state = sum_update(*kind, *state, data),
        Carry::Md2(hasher) => hasher.update(data),
    }
}

/// Digest of a context that is no longer "the original message in `buf`".
pub(super) fn carried_digest(carry: &Carry) -> Option<Vec<u8>> {
    match carry {
        Carry::None => None,
        Carry::Sum { kind, state } => Some(sum_final(*kind, *state)),
        Carry::Md2(hasher) => Some(hasher.clone().finalize().to_vec()),
    }
}

pub(super) fn php_state(algo: &str, block: usize, data: &[u8], carry: &Carry) -> Option<Zval> {
    match carry {
        Carry::Sum { kind, state } => return Some(sum_array(*kind, *state)),
        Carry::Md2(hasher) => return Some(md2_from_hasher(hasher)),
        Carry::None => {}
    }
    if algo == "md2" {
        return Some(md2_from_bytes(data));
    }
    if let Some(kind) = sum_kind(algo) {
        return Some(sum_array(kind, sum_of(kind, data)));
    }
    if data.len() >= block {
        return None;
    }
    if let Some(iv) = u32_iv(algo) {
        let mut items = iv.iter().copied().map(long_u32).collect::<Vec<_>>();
        let bits = (data.len() as u64).wrapping_mul(8);
        items.push(long_u32(bits as u32));
        items.push(long_u32((bits >> 32) as u32));
        items.push(zpad(data, block));
        return Some(packed(items));
    }
    if let Some(iv) = u64_iv(algo) {
        let mut items = Vec::new();
        for word in iv {
            push_u64(&mut items, *word);
        }
        push_u64(&mut items, (data.len() as u64).wrapping_mul(8));
        push_u64(&mut items, 0);
        items.push(zpad(data, block));
        return Some(packed(items));
    }
    match algo {
        "md5" => Some(md5_state(data)),
        "whirlpool" => Some(whirlpool_state(data)),
        "snefru" | "snefru256" => Some(byte_count_state(data, false)),
        "gost" | "gost-crypto" => Some(byte_count_state(data, true)),
        "sha3-224" | "sha3-256" | "sha3-384" | "sha3-512" => Some(sha3_state(data)),
        name if name.starts_with("tiger") => Some(tiger_state(data)),
        _ => None,
    }
}

pub(super) fn restore(algo: &str, items: &[Zval]) -> Option<Restored> {
    if algo == "md2" {
        return restore_md2(items).map(Restored::Live);
    }
    if let Some(kind) = sum_kind(algo) {
        let state = restore_sum(kind, items)?;
        return Some(Restored::Live(Carry::Sum { kind, state }));
    }
    if u32_iv(algo).is_some() {
        return restore_u32(algo, items).map(Restored::Bytes);
    }
    if u64_iv(algo).is_some() {
        return restore_u64(items).map(Restored::Bytes);
    }
    match algo {
        "md5" => restore_md5(items).map(Restored::Bytes),
        "whirlpool" => restore_whirlpool(items).map(Restored::Bytes),
        "snefru" | "snefru256" | "gost" | "gost-crypto" => {
            restore_byte_count(items).map(Restored::Bytes)
        }
        "sha3-224" | "sha3-256" | "sha3-384" | "sha3-512" => {
            restore_sha3(algo, items).map(Restored::Bytes)
        }
        name if name.starts_with("tiger") => restore_tiger(items).map(Restored::Bytes),
        _ => None,
    }
}

fn sum_kind(algo: &str) -> Option<SumKind> {
    Some(match algo {
        "adler32" => SumKind::Adler,
        "crc32" => SumKind::Crc32,
        "crc32b" => SumKind::Crc32b,
        "crc32c" => SumKind::Crc32c,
        "fnv132" => SumKind::Fnv132,
        "fnv1a32" => SumKind::Fnv1a32,
        "fnv164" => SumKind::Fnv164,
        "fnv1a64" => SumKind::Fnv1a64,
        "joaat" => SumKind::Joaat,
        _ => return None,
    })
}

fn u32_iv(algo: &str) -> Option<&'static [u32]> {
    Some(match algo {
        "md4" | "ripemd128" => &[0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476],
        "sha1" | "ripemd160" => &[
            0x6745_2301,
            0xefcd_ab89,
            0x98ba_dcfe,
            0x1032_5476,
            0xc3d2_e1f0,
        ],
        "sha224" => &[
            0xc105_9ed8,
            0x367c_d507,
            0x3070_dd17,
            0xf70e_5939,
            0xffc0_0b31,
            0x6858_1511,
            0x64f9_8fa7,
            0xbefa_4fa4,
        ],
        "sha256" => &[
            0x6a09_e667,
            0xbb67_ae85,
            0x3c6e_f372,
            0xa54f_f53a,
            0x510e_527f,
            0x9b05_688c,
            0x1f83_d9ab,
            0x5be0_cd19,
        ],
        "ripemd256" => &[
            0x6745_2301,
            0xefcd_ab89,
            0x98ba_dcfe,
            0x1032_5476,
            0x7654_3210,
            0xfedc_ba98,
            0x89ab_cdef,
            0x0123_4567,
        ],
        "ripemd320" => &[
            0x6745_2301,
            0xefcd_ab89,
            0x98ba_dcfe,
            0x1032_5476,
            0xc3d2_e1f0,
            0x7654_3210,
            0xfedc_ba98,
            0x89ab_cdef,
            0x0123_4567,
            0x3c2d_1e0f,
        ],
        name if name.starts_with("haval") => &[
            0x243f_6a88,
            0x85a3_08d3,
            0x1319_8a2e,
            0x0370_7344,
            0xa409_3822,
            0x299f_31d0,
            0x082e_fa98,
            0xec4e_6c89,
        ],
        _ => return None,
    })
}

fn u64_iv(algo: &str) -> Option<&'static [u64]> {
    Some(match algo {
        "sha384" => &[
            0xcbbb_9d5d_c105_9ed8,
            0x629a_292a_367c_d507,
            0x9159_015a_3070_dd17,
            0x152f_ecd8_f70e_5939,
            0x6733_2667_ffc0_0b31,
            0x8eb4_4a87_6858_1511,
            0xdb0c_2e0d_64f9_8fa7,
            0x47b5_481d_befa_4fa4,
        ],
        "sha512" => &[
            0x6a09_e667_f3bc_c908,
            0xbb67_ae85_84ca_a73b,
            0x3c6e_f372_fe94_f82b,
            0xa54f_f53a_5f1d_36f1,
            0x510e_527f_ade6_82d1,
            0x9b05_688c_2b3e_6c1f,
            0x1f83_d9ab_fb41_bd6b,
            0x5be0_cd19_137e_2179,
        ],
        "sha512/224" => &[
            0x8c3d_37c8_1954_4da2,
            0x73e1_9966_89dc_d4d6,
            0x1dfa_b7ae_32ff_9c82,
            0x679d_d514_582f_9fcf,
            0x0f6d_2b69_7bd4_4da8,
            0x77e3_6f73_04c4_8942,
            0x3f9d_85a8_6a1d_36c8,
            0x1112_e6ad_91d6_92a1,
        ],
        "sha512/256" => &[
            0x2231_2194_fc2b_f72c,
            0x9f55_5fa3_c84c_64c2,
            0x2393_b86b_6f53_b151,
            0x9638_7719_5940_eabd,
            0x9628_3ee2_a88e_ffe3,
            0xbe5e_1e25_5386_3992,
            0x2b01_99fc_2c85_b8aa,
            0x0eb7_2ddc_81c5_2ca2,
        ],
        _ => return None,
    })
}

fn long_u32(word: u32) -> Zval {
    Zval::Long(word as i32 as i64)
}

fn push_u64(items: &mut Vec<Zval>, word: u64) {
    items.push(long_u32(word as u32));
    items.push(long_u32((word >> 32) as u32));
}

fn zpad(data: &[u8], len: usize) -> Zval {
    let mut bytes = vec![0u8; len];
    bytes[..data.len()].copy_from_slice(data);
    Zval::Str(ZStr::new(bytes))
}

fn packed(items: Vec<Zval>) -> Zval {
    Zval::arr(ZArray::from_iter(items))
}

fn md5_state(data: &[u8]) -> Zval {
    let mut items = vec![
        long_u32(data.len() as u32),
        long_u32(0),
        long_u32(0x6745_2301),
        long_u32(0xefcd_ab89),
        long_u32(0x98ba_dcfe),
        long_u32(0x1032_5476),
        zpad(data, 64),
    ];
    items.extend(std::iter::repeat_n(Zval::Long(0), 16));
    packed(items)
}

fn whirlpool_state(data: &[u8]) -> Zval {
    let mut items = vec![Zval::Long(0); 16];
    let mut length = vec![0u8; 32];
    let mut bits = (data.len() as u64).wrapping_mul(8);
    let mut carry = 0u32;
    for byte in length.iter_mut().rev() {
        if carry == 0 && bits == 0 {
            break;
        }
        let sum = carry + (bits & 0xff) as u32;
        *byte = sum as u8;
        carry = sum >> 8;
        bits >>= 8;
    }
    items.push(Zval::Str(ZStr::new(length)));
    items.push(Zval::Long(data.len() as i64));
    items.push(Zval::Long((data.len() as i64).wrapping_mul(8)));
    items.push(zpad(data, 64));
    packed(items)
}

/// Snefru stores the bit count high word first; GOST stores it low word first.
fn byte_count_state(data: &[u8], low_first: bool) -> Zval {
    let bits = (data.len() as u64).wrapping_mul(8);
    let (first, second) = if low_first {
        (bits as u32, (bits >> 32) as u32)
    } else {
        ((bits >> 32) as u32, bits as u32)
    };
    let mut items = vec![Zval::Long(0); 16];
    items.push(long_u32(first));
    items.push(long_u32(second));
    items.push(Zval::Long(data.len() as i64));
    items.push(zpad(data, 32));
    packed(items)
}

fn tiger_state(data: &[u8]) -> Zval {
    let mut items = Vec::new();
    for word in [
        0x0123_4567_89ab_cdef_u64,
        0xfedc_ba98_7654_3210,
        0xf096_a5b4_c3b2_e187,
    ] {
        push_u64(&mut items, word);
    }
    push_u64(&mut items, 0);
    items.push(zpad(data, 64));
    items.push(Zval::Long(data.len() as i64));
    packed(items)
}

fn sha3_state(data: &[u8]) -> Zval {
    let mut bytes = vec![0u8; 200];
    bytes[..data.len()].copy_from_slice(data);
    packed(vec![
        Zval::Str(ZStr::new(bytes)),
        Zval::Long(data.len() as i64),
    ])
}

fn md2_from_bytes(data: &[u8]) -> Zval {
    let mut hasher = Md2::new();
    let full = data.len() / 16 * 16;
    hasher.update(&data[..full]);
    md2_from_hasher_and_tail(&hasher, &data[full..])
}

fn md2_from_hasher(hasher: &Md2) -> Zval {
    let raw = hasher.serialize();
    let raw: &[u8] = raw.as_ref();
    let pos = raw[64] as usize;
    let tail = raw[65..65 + pos].to_vec();
    // The pending block is already inside the hasher. Rebuild from its parts
    // rather than treating those bytes as a second unprocessed tail.
    let x = raw[..48].to_vec();
    let checksum = raw[48..64].to_vec();
    md2_array(&x, &checksum, &tail, pos as i64)
}

fn md2_from_hasher_and_tail(hasher: &Md2, tail: &[u8]) -> Zval {
    let raw = hasher.serialize();
    let raw: &[u8] = raw.as_ref();
    md2_array(&raw[..48], &raw[48..64], tail, tail.len() as i64)
}

fn md2_array(state: &[u8], checksum: &[u8], buffer: &[u8], length: i64) -> Zval {
    packed(vec![
        Zval::Str(ZStr::new(state.to_vec())),
        Zval::Str(ZStr::new(checksum.to_vec())),
        zpad(buffer, 16),
        Zval::Long(length),
    ])
}

fn sum_array(kind: SumKind, state: u128) -> Zval {
    let mut items = Vec::new();
    match kind {
        SumKind::Fnv164 | SumKind::Fnv1a64 => push_u64(&mut items, state as u64),
        _ => items.push(long_u32(state as u32)),
    }
    packed(items)
}

fn sum_of(kind: SumKind, data: &[u8]) -> u128 {
    sum_update(kind, sum_init(kind), data)
}

fn sum_init(kind: SumKind) -> u128 {
    match kind {
        SumKind::Adler => 1,
        SumKind::Crc32 | SumKind::Crc32b | SumKind::Crc32c => 0xffff_ffff,
        SumKind::Fnv132 | SumKind::Fnv1a32 => 0x811c_9dc5,
        SumKind::Fnv164 | SumKind::Fnv1a64 => 0xcbf2_9ce4_8422_2325,
        SumKind::Joaat => 0,
    }
}

fn sum_update(kind: SumKind, state: u128, data: &[u8]) -> u128 {
    match kind {
        SumKind::Adler => adler_update(state as u32, data) as u128,
        SumKind::Crc32 => crc_update(state as u32, data, &CRC32_TABLE, false) as u128,
        SumKind::Crc32b => crc_update(state as u32, data, &CRC32B_TABLE, true) as u128,
        SumKind::Crc32c => crc_update(state as u32, data, &CRC32C_TABLE, true) as u128,
        SumKind::Fnv132 => fnv_update(state as u64, data, 0x0100_0193, false, 32),
        SumKind::Fnv1a32 => fnv_update(state as u64, data, 0x0100_0193, true, 32),
        SumKind::Fnv164 => fnv_update(state as u64, data, 0x100_0000_01b3, false, 64),
        SumKind::Fnv1a64 => fnv_update(state as u64, data, 0x100_0000_01b3, true, 64),
        SumKind::Joaat => joaat_update(state as u32, data) as u128,
    }
}

fn sum_final(kind: SumKind, state: u128) -> Vec<u8> {
    match kind {
        SumKind::Adler | SumKind::Fnv132 | SumKind::Fnv1a32 | SumKind::Joaat => {
            let word = match kind {
                SumKind::Joaat => joaat_avalanche(state as u32),
                _ => state as u32,
            };
            word.to_be_bytes().to_vec()
        }
        SumKind::Crc32 => (!state as u32).to_le_bytes().to_vec(),
        SumKind::Crc32b | SumKind::Crc32c => (!state as u32).to_be_bytes().to_vec(),
        SumKind::Fnv164 | SumKind::Fnv1a64 => (state as u64).to_be_bytes().to_vec(),
    }
}

fn adler_update(state: u32, data: &[u8]) -> u32 {
    let mut s0 = state & 0xffff;
    let mut s1 = state >> 16;
    for &byte in data {
        s0 = s0.wrapping_add(byte as u32);
        s1 = s1.wrapping_add(s0);
        if s1 >= 0x7fff_ffff {
            s0 %= 65521;
            s1 %= 65521;
        }
    }
    s0 %= 65521;
    s1 %= 65521;
    s0 + (s1 << 16)
}

fn crc_update(mut state: u32, data: &[u8], table: &[u32; 256], reflected: bool) -> u32 {
    for &byte in data {
        state = if reflected {
            (state >> 8) ^ table[((state ^ byte as u32) & 0xff) as usize]
        } else {
            (state << 8) ^ table[((state >> 24) ^ byte as u32) as usize]
        };
    }
    state
}

fn fnv_update(mut hash: u64, data: &[u8], prime: u64, alternate: bool, bits: u32) -> u128 {
    let mask = if bits == 32 { 0xffff_ffff } else { u64::MAX };
    for &byte in data {
        if alternate {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(prime) & mask;
        } else {
            hash = hash.wrapping_mul(prime) & mask;
            hash ^= byte as u64;
        }
    }
    hash as u128
}

fn joaat_update(mut hash: u32, data: &[u8]) -> u32 {
    for &byte in data {
        hash = hash.wrapping_add(byte as u32);
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash
}

fn joaat_avalanche(mut hash: u32) -> u32 {
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash.wrapping_add(hash << 15)
}

fn crc_table(poly: u32, reflected: bool) -> [u32; 256] {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut crc = if reflected {
            i as u32
        } else {
            (i as u32) << 24
        };
        for _ in 0..8 {
            crc = if reflected {
                if crc & 1 != 0 {
                    (crc >> 1) ^ poly
                } else {
                    crc >> 1
                }
            } else if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ poly
            } else {
                crc << 1
            };
        }
        *slot = crc;
    }
    table
}

static CRC32_TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| crc_table(0x04c1_1db7, false));
static CRC32B_TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| crc_table(0xedb8_8320, true));
static CRC32C_TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| crc_table(0x82f6_3b78, true));

fn long_at(items: &[Zval], index: usize) -> Option<u32> {
    match items.get(index)? {
        Zval::Long(value) => Some(*value as u32),
        _ => None,
    }
}

fn bytes_at(items: &[Zval], index: usize, len: usize) -> Option<Vec<u8>> {
    match items.get(index)? {
        Zval::Str(text) if text.as_bytes().len() == len => Some(text.as_bytes().to_vec()),
        _ => None,
    }
}

fn message_from_buffer(buffer: &[u8], nbytes: u64, block: usize) -> Option<Vec<u8>> {
    if nbytes >= block as u64 || nbytes > buffer.len() as u64 {
        return None;
    }
    Some(buffer[..nbytes as usize].to_vec())
}

fn restore_u32(algo: &str, items: &[Zval]) -> Option<Vec<u8>> {
    let iv = u32_iv(algo)?;
    let block = if algo.starts_with("haval") { 128 } else { 64 };
    let lo = long_at(items, iv.len())?;
    let hi = long_at(items, iv.len() + 1)?;
    let buffer = bytes_at(items, iv.len() + 2, block)?;
    let bits = lo as u64 | ((hi as u64) << 32);
    message_from_buffer(&buffer, bits / 8, block)
}

fn restore_u64(items: &[Zval]) -> Option<Vec<u8>> {
    let lo = long_at(items, 16)?;
    let hi = long_at(items, 17)?;
    let buffer = bytes_at(items, 20, 128)?;
    let bits = lo as u64 | ((hi as u64) << 32);
    message_from_buffer(&buffer, bits / 8, 128)
}

fn restore_md5(items: &[Zval]) -> Option<Vec<u8>> {
    let lo = long_at(items, 0)?;
    let hi = long_at(items, 1)?;
    if hi != 0 {
        return None;
    }
    let buffer = bytes_at(items, 6, 64)?;
    message_from_buffer(&buffer, lo as u64, 64)
}

fn restore_whirlpool(items: &[Zval]) -> Option<Vec<u8>> {
    let pos = long_at(items, 17)? as u64;
    let buffer = bytes_at(items, 19, 64)?;
    message_from_buffer(&buffer, pos, 64)
}

fn restore_byte_count(items: &[Zval]) -> Option<Vec<u8>> {
    let length = long_at(items, 18)? as u64;
    let buffer = bytes_at(items, 19, 32)?;
    message_from_buffer(&buffer, length, 32)
}

fn restore_tiger(items: &[Zval]) -> Option<Vec<u8>> {
    let length = long_at(items, 9)? as u64;
    let buffer = bytes_at(items, 8, 64)?;
    message_from_buffer(&buffer, length, 64)
}

fn restore_sha3(algo: &str, items: &[Zval]) -> Option<Vec<u8>> {
    let rate = match algo {
        "sha3-224" => 144,
        "sha3-256" => 136,
        "sha3-384" => 104,
        "sha3-512" => 72,
        _ => return None,
    };
    let state = bytes_at(items, 0, 200)?;
    let pos = long_at(items, 1)? as usize;
    if pos > state.len() || pos >= rate || state[pos..].iter().any(|&byte| byte != 0) {
        return None;
    }
    Some(state[..pos].to_vec())
}

fn restore_sum(kind: SumKind, items: &[Zval]) -> Option<u128> {
    match kind {
        SumKind::Fnv164 | SumKind::Fnv1a64 => {
            let lo = long_at(items, 0)?;
            let hi = long_at(items, 1)?;
            Some((lo as u64 | ((hi as u64) << 32)) as u128)
        }
        _ => long_at(items, 0).map(|word| word as u128),
    }
}

fn restore_md2(items: &[Zval]) -> Option<Carry> {
    let state = bytes_at(items, 0, 48)?;
    let checksum = bytes_at(items, 1, 16)?;
    let buffer = bytes_at(items, 2, 16)?;
    let length = long_at(items, 3)? as usize;
    if length > 16 {
        return None;
    }
    // Eager MD2 stores the fill count in the first byte of its 16-byte buffer,
    // so the serialized hasher is 80 bytes: 48 + 16 + 16.
    type StateSize = <Md2 as SerializableState>::SerializedStateSize;
    let size = <StateSize as md2::digest::typenum::Unsigned>::USIZE;
    let mut raw = vec![0u8; size];
    if raw.len() < 65 + length {
        return None;
    }
    raw[..48].copy_from_slice(&state);
    raw[48..64].copy_from_slice(&checksum);
    raw[64] = length as u8;
    raw[65..65 + length].copy_from_slice(&buffer[..length]);
    let serialized = md2::digest::array::Array::<u8, StateSize>::try_from(raw.as_slice()).ok()?;
    Md2::deserialize(&serialized).ok().map(Carry::Md2)
}
