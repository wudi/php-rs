//! Key hashing (`libhashkit`-compatible) and server distribution (Modula, Ketama, Virtual Bucket).

use std::io::Cursor;

use md5::{Digest, Md5};

use super::options::{Distribution, HashAlgo, Options};

/// Compute the 32-bit hash for `key` using the selected `libhashkit` algorithm.
pub fn hash_key(algo: HashAlgo, key: &[u8]) -> u32 {
    match algo {
        HashAlgo::Default => one_at_a_time(key),
        HashAlgo::Md5 => hash_md5(key),
        HashAlgo::Crc => hash_crc(key),
        HashAlgo::Fnv1_64 => fnv1_64(key) as u32,
        HashAlgo::Fnv1a64 => fnv1a_64(key) as u32,
        HashAlgo::Fnv1_32 => fnv1_32(key),
        HashAlgo::Fnv1a32 => fnv1a_32(key),
        HashAlgo::Hsieh => hsieh_hash(key),
        HashAlgo::Murmur => hash_murmur(key),
    }
}

/// Jenkins one-at-a-time (`hashkit_one_at_a_time`).
fn one_at_a_time(key: &[u8]) -> u32 {
    let mut hash: u32 = 0;
    for &b in key {
        hash = hash.wrapping_add(u32::from(b));
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash = hash.wrapping_add(hash << 15);
    hash
}

/// `hashkit_md5`: little-endian first 4 bytes of MD5 digest.
fn hash_md5(key: &[u8]) -> u32 {
    let digest = Md5::digest(key);
    u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]])
}

/// `hashkit_crc32`: `(crc32 >> 16) & 0x7fff`.
fn hash_crc(key: &[u8]) -> u32 {
    let crc = crc32fast::hash(key);
    (crc >> 16) & 0x7fff
}

const FNV_64_INIT: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_64_PRIME: u64 = 0x0000_0100_0000_01b3;
const FNV_32_INIT: u32 = 0x811c_9dc5;
const FNV_32_PRIME: u32 = 0x0100_0193;

fn fnv1_64(key: &[u8]) -> u64 {
    let mut hash = FNV_64_INIT;
    for &b in key {
        hash = hash.wrapping_mul(FNV_64_PRIME);
        hash ^= u64::from(b);
    }
    hash
}

fn fnv1a_64(key: &[u8]) -> u64 {
    let mut hash = FNV_64_INIT;
    for &b in key {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_64_PRIME);
    }
    hash
}

fn fnv1_32(key: &[u8]) -> u32 {
    let mut hash = FNV_32_INIT;
    for &b in key {
        hash = hash.wrapping_mul(FNV_32_PRIME);
        hash ^= u32::from(b);
    }
    hash
}

fn fnv1a_32(key: &[u8]) -> u32 {
    let mut hash = FNV_32_INIT;
    for &b in key {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(FNV_32_PRIME);
    }
    hash
}

/// Paul Hsieh's SuperFastHash (`hashkit_hsieh`).
fn hsieh_hash(key: &[u8]) -> u32 {
    if key.is_empty() {
        return 0;
    }
    let mut hash = key.len() as u32;
    let rem = key.len() & 3;
    let mut chunks = key.chunks_exact(4);
    for chunk in &mut chunks {
        let lo = u32::from(u16::from_le_bytes([chunk[0], chunk[1]]));
        let hi = u32::from(u16::from_le_bytes([chunk[2], chunk[3]]));
        hash = hash.wrapping_add(lo);
        let tmp = (hi << 11) ^ hash;
        hash = (hash << 16) ^ tmp;
        hash = hash.wrapping_add(hash >> 11);
    }
    let tail = chunks.remainder();
    match rem {
        3 => {
            let lo = u32::from(u16::from_le_bytes([tail[0], tail[1]]));
            hash = hash.wrapping_add(lo);
            hash ^= hash << 16;
            hash ^= (u32::from(tail[2])) << 18;
            hash = hash.wrapping_add(hash >> 11);
        }
        2 => {
            let lo = u32::from(u16::from_le_bytes([tail[0], tail[1]]));
            hash = hash.wrapping_add(lo);
            hash ^= hash << 11;
            hash = hash.wrapping_add(hash >> 17);
        }
        1 => {
            hash = hash.wrapping_add(u32::from(tail[0]));
            hash ^= hash << 10;
            hash = hash.wrapping_add(hash >> 1);
        }
        _ => {}
    }
    hash ^= hash << 3;
    hash = hash.wrapping_add(hash >> 5);
    hash ^= hash << 4;
    hash = hash.wrapping_add(hash >> 17);
    hash ^= hash << 25;
    hash = hash.wrapping_add(hash >> 6);
    hash
}

/// `hashkit_murmur`: MurmurHash3 32-bit with `libhashkit` seed `0xdeadbeef`.
fn hash_murmur(key: &[u8]) -> u32 {
    let mut cursor = Cursor::new(key);
    murmur3::murmur3_32(&mut cursor, 0xdead_beef).unwrap_or(0)
}

/// Ketama continuum ring point.
#[derive(Debug, Clone, Copy)]
pub struct ContinuumPoint {
    pub point: u32,
    pub server_index: usize,
}

/// Virtual bucket table configured by `Memcached::setBucket()`.
#[derive(Debug, Clone)]
pub struct VirtualBucketTable {
    pub buckets: Vec<usize>,
    pub forward: Vec<Option<usize>>,
}

/// Lightweight server descriptor needed for continuum construction.
pub struct ServerMeta<'a> {
    pub host: &'a str,
    pub port: u16,
    pub weight: u32,
    pub active: bool,
}

/// Build a `libmemcached`-compatible Ketama continuum ring.
pub fn build_ketama_continuum(servers: &[ServerMeta<'_>], weighted: bool) -> Vec<ContinuumPoint> {
    let active_count = servers.iter().filter(|s| s.active).count();
    if active_count == 0 {
        return Vec::new();
    }
    let total_weight: u64 = servers
        .iter()
        .filter(|s| s.active)
        .map(|s| u64::from(s.weight.max(1)))
        .sum();

    let mut ring = Vec::with_capacity(active_count * 160);
    for (idx, srv) in servers.iter().enumerate() {
        if !srv.active {
            continue;
        }
        let pct = if weighted && total_weight > 0 {
            f64::from(srv.weight.max(1)) / total_weight as f64
        } else {
            1.0 / active_count as f64
        };
        let hashes = ((pct * 40.0 * active_count as f64).floor() as usize).max(1);
        for i in 0..hashes {
            let label = if srv.port == 11211 {
                format!("{}-{i}", srv.host)
            } else {
                format!("{}:{}-{i}", srv.host, srv.port)
            };
            let digest = Md5::digest(label.as_bytes());
            for j in 0..4 {
                let offset = j * 4;
                let point = u32::from_le_bytes([
                    digest[offset],
                    digest[offset + 1],
                    digest[offset + 2],
                    digest[offset + 3],
                ]);
                ring.push(ContinuumPoint {
                    point,
                    server_index: idx,
                });
            }
        }
    }
    ring.sort_by_key(|p| (p.point, p.server_index));
    ring
}

/// Pick the primary server index for `key` (and optionally N replica indices).
pub fn select_server(
    key: &[u8],
    opts: &Options,
    server_count: usize,
    continuum: &[ContinuumPoint],
    virtual_buckets: Option<&VirtualBucketTable>,
) -> Option<usize> {
    if server_count == 0 {
        return None;
    }
    if server_count == 1 {
        return Some(0);
    }
    let h = hash_key(opts.hash, key);
    match opts.distribution {
        Distribution::Modula => Some((h as usize) % server_count),
        Distribution::Consistent | Distribution::ConsistentWeighted => {
            if continuum.is_empty() {
                return Some((h as usize) % server_count);
            }
            let pos = match continuum.binary_search_by_key(&h, |p| p.point) {
                Ok(i) | Err(i) => {
                    if i >= continuum.len() {
                        0
                    } else {
                        i
                    }
                }
            };
            Some(continuum[pos].server_index)
        }
        Distribution::VirtualBucket => {
            if let Some(vb) = virtual_buckets
                && !vb.buckets.is_empty()
            {
                let b = (h as usize) % vb.buckets.len();
                let idx = vb.forward.get(b).and_then(|f| *f).unwrap_or(vb.buckets[b]);
                if idx < server_count {
                    return Some(idx);
                }
            }
            Some((h as usize) % server_count)
        }
    }
}

/// Build the full prefixed key and determine which bytes should be hashed.
pub fn prepare_key(opts: &Options, server_key: Option<&[u8]>, key: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut full_key = Vec::with_capacity(opts.prefix_key.len() + key.len());
    full_key.extend_from_slice(&opts.prefix_key);
    full_key.extend_from_slice(key);

    let hash_target = match server_key {
        Some(sk) => {
            if opts.hash_with_prefix_key && !opts.prefix_key.is_empty() {
                let mut v = Vec::with_capacity(opts.prefix_key.len() + sk.len());
                v.extend_from_slice(&opts.prefix_key);
                v.extend_from_slice(sk);
                v
            } else {
                sk.to_vec()
            }
        }
        None => {
            if opts.hash_with_prefix_key {
                full_key.clone()
            } else {
                key.to_vec()
            }
        }
    };

    (full_key, hash_target)
}

/// Validate a memcached key according to `OPT_VERIFY_KEY` and protocol constraints.
pub fn validate_key(key: &[u8], binary_protocol: bool) -> bool {
    if key.is_empty() || key.len() > 250 {
        return false;
    }
    if !binary_protocol {
        for &b in key {
            if b <= 0x20 || b == 0x7f {
                return false;
            }
        }
    }
    true
}
