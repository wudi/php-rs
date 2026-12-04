//! ext/hash: `hash()`, `hash_hmac()`, `hash_pbkdf2()`, `hash_hkdf()` and
//! `HashContext`. Algorithms come from the `allthehashes` crate; the ones it
//! lacks (murmur3, xxhash) use their own crates.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use allthehashes::get_algorithm;
use sha2::{Digest, Sha256};

use super::{BuiltinClass, arg, has_arg};
use crate::array::Key;
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// PHP's `hash_algos()` order and the `is_crypto` flag of each (`php_hash_ops`).
/// `(name, digest_size, block_size, is_crypto)`
const ALGOS: &[(&str, usize, usize, bool)] = &[
    ("md2", 16, 16, true),
    ("md4", 16, 64, true),
    ("md5", 16, 64, true),
    ("sha1", 20, 64, true),
    ("sha224", 28, 64, true),
    ("sha256", 32, 64, true),
    ("sha384", 48, 128, true),
    ("sha512/224", 28, 128, true),
    ("sha512/256", 32, 128, true),
    ("sha512", 64, 128, true),
    ("sha3-224", 28, 144, true),
    ("sha3-256", 32, 136, true),
    ("sha3-384", 48, 104, true),
    ("sha3-512", 64, 72, true),
    ("ripemd128", 16, 64, true),
    ("ripemd160", 20, 64, true),
    ("ripemd256", 32, 64, true),
    ("ripemd320", 40, 64, true),
    ("whirlpool", 64, 64, true),
    ("tiger128,3", 16, 64, true),
    ("tiger160,3", 20, 64, true),
    ("tiger192,3", 24, 64, true),
    ("tiger128,4", 16, 64, true),
    ("tiger160,4", 20, 64, true),
    ("tiger192,4", 24, 64, true),
    ("snefru", 32, 32, true),
    ("snefru256", 32, 32, true),
    ("gost", 32, 32, true),
    ("gost-crypto", 32, 32, true),
    ("adler32", 4, 4, false),
    ("crc32", 4, 4, false),
    ("crc32b", 4, 4, false),
    ("crc32c", 4, 4, false),
    ("fnv132", 4, 4, false),
    ("fnv1a32", 4, 4, false),
    ("fnv164", 8, 4, false),
    ("fnv1a64", 8, 4, false),
    ("joaat", 4, 4, false),
    ("murmur3a", 4, 4, false),
    ("murmur3c", 16, 4, false),
    ("murmur3f", 16, 8, false),
    ("xxh32", 4, 4, false),
    ("xxh64", 8, 8, false),
    ("xxh3", 8, 8, false),
    ("xxh128", 16, 8, false),
    ("haval128,3", 16, 128, true),
    ("haval160,3", 20, 128, true),
    ("haval192,3", 24, 128, true),
    ("haval224,3", 28, 128, true),
    ("haval256,3", 32, 128, true),
    ("haval128,4", 16, 128, true),
    ("haval160,4", 20, 128, true),
    ("haval192,4", 24, 128, true),
    ("haval224,4", 28, 128, true),
    ("haval256,4", 32, 128, true),
    ("haval128,5", 16, 128, true),
    ("haval160,5", 20, 128, true),
    ("haval192,5", 24, 128, true),
    ("haval224,5", 28, 128, true),
    ("haval256,5", 32, 128, true),
];

fn algo_info(name: &[u8]) -> Option<(&'static str, usize, usize, bool)> {
    let lc = name.to_ascii_lowercase();
    ALGOS
        .iter()
        .copied()
        .find(|(n, ..)| n.as_bytes() == lc.as_slice())
}

/// `hash_init()`'s `$options` for the algorithms that take them.
#[derive(Default, Clone)]
struct Opts {
    seed: Option<u64>,
    /// xxh3/xxh128 only; `Err(())` once init raised (e.g. seed+secret)
    secret: Option<Vec<u8>>,
}

/// Read `['seed' => int, 'secret' => string]`, with Zend's deprecations.
fn opts_from(vm: &mut Vm, algo: &str, options: Option<&Zval>) -> Option<Opts> {
    let Some(Zval::Arr(a)) = options else {
        return Some(Opts::default());
    };
    let mut o = Opts::default();
    let get = |k: &str| a.get(&Key::from(k)).map(|v| v.deref());
    let seed = get("seed");
    let secret = get("secret");
    if algo == "xxh3" || algo == "xxh128" {
        if seed.is_some() && secret.is_some() {
            vm.throw_error(
                "Error",
                format!("{algo}: Only one of seed or secret is to be passed for initialization"),
            );
            return None;
        }
        if let Some(s) = seed {
            match s {
                Zval::Long(l) => o.seed = Some(l as u64),
                _ => vm.deprecated(
                    "hash_init(): Passing a seed of a type other than int is deprecated because it is ignored",
                ),
            }
        } else if let Some(s) = secret {
            if !matches!(s, Zval::Str(_)) {
                vm.deprecated("hash_init(): Passing a secret of a type other than string is deprecated because it implicitly converts to a string, potentially hiding bugs");
            }
            let bytes = {
                let b = vm.to_zstr(&s)?;
                b.to_vec()
            };
            // hash_xxhash.c: PHP_XXH3_SECRET_SIZE_MIN
            if bytes.len() < 136 {
                vm.throw_error(
                    "Error",
                    format!(
                        "{algo}: Secret length must be >= 136 bytes, {} bytes passed",
                        bytes.len()
                    ),
                );
                return None;
            }
            o.secret = Some(bytes);
        }
        return Some(o);
    }
    // murmur3a/c/f and xxh32/xxh64 accept only a seed
    let _ = secret;
    if let Some(s) = seed {
        match s {
            Zval::Long(l) => o.seed = Some(l as u64),
            _ => vm.deprecated(
                "hash_init(): Passing a seed of a type other than int is deprecated because it is the same as setting the seed to 0",
            ),
        }
    }
    Some(o)
}

/// Raw digest of `data` under `algo` (already validated).
fn digest(algo: &str, data: &[u8]) -> Vec<u8> {
    digest_opts(algo, data, &Opts::default())
}

fn digest_opts(algo: &str, data: &[u8], o: &Opts) -> Vec<u8> {
    let seed32 = o.seed.unwrap_or(0) as u32;
    match algo {
        "sha1" => super::hash::sha1_digest(data).to_vec(),
        // Use the same hardware-dispatched SHA-256 as the Composer worker.
        "sha256" => Sha256::digest(data).to_vec(),
        // hash_murmur.c writes each lane big-endian, but the lanes come out in
        // reverse order from the crate's little-endian packing
        "murmur3a" => murmur3a(data, seed32).to_be_bytes().to_vec(),
        "murmur3c" => (0..4)
            .flat_map(|i| ((murmur3c(data, seed32) >> (i * 32)) as u32).to_be_bytes())
            .collect(),
        "murmur3f" => (0..2)
            .flat_map(|i| ((murmur3f(data, seed32) >> (i * 64)) as u64).to_be_bytes())
            .collect(),
        "xxh32" => xxhash_rust::xxh32::xxh32(data, seed32)
            .to_be_bytes()
            .to_vec(),
        "xxh64" => xxhash_rust::xxh64::xxh64(data, o.seed.unwrap_or(0))
            .to_be_bytes()
            .to_vec(),
        "xxh3" => {
            let h = match (&o.secret, o.seed) {
                (Some(s), _) => xxhash_rust::xxh3::xxh3_64_with_secret(data, s),
                (_, seed) => xxhash_rust::xxh3::xxh3_64_with_seed(data, seed.unwrap_or(0)),
            };
            h.to_be_bytes().to_vec()
        }
        "xxh128" => {
            let h = match (&o.secret, o.seed) {
                (Some(s), _) => xxhash_rust::xxh3::xxh3_128_with_secret(data, s),
                (_, seed) => xxhash_rust::xxh3::xxh3_128_with_seed(data, seed.unwrap_or(0)),
            };
            h.to_be_bytes().to_vec()
        }
        _ => get_algorithm(algo)
            .and_then(|a| a.hash(data))
            .unwrap_or_default(),
    }
}

// PHP's murmur3a/c/f (hash_murmur.c) are MurmurHash3_x86_32 / _x86_128 / _x64_128;
// the `murmur3` crate exposes exactly those.
fn murmur3a(data: &[u8], seed: u32) -> u32 {
    murmur3::murmur3_32(&mut &data[..], seed).unwrap()
}
fn murmur3c(data: &[u8], seed: u32) -> u128 {
    murmur3::murmur3_x86_128(&mut &data[..], seed).unwrap()
}
fn murmur3f(data: &[u8], seed: u32) -> u128 {
    murmur3::murmur3_x64_128(&mut &data[..], seed).unwrap()
}

fn hex(v: &[u8]) -> Vec<u8> {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(v.len() * 2);
    for &b in v {
        out.push(H[(b >> 4) as usize]);
        out.push(H[(b & 0xf) as usize]);
    }
    out
}

fn out(d: Vec<u8>, raw: bool) -> Zval {
    Zval::Str(ZStr::new(if raw { d } else { hex(&d) }))
}

/// `php_hash_hmac_prep_key`: the key padded to a block and XORed with ipad.
fn hmac_prep(algo: &str, block: usize, key: &[u8]) -> Vec<u8> {
    let mut k = vec![0u8; block];
    if key.len() > block {
        let d = digest(algo, key);
        k[..d.len()].copy_from_slice(&d);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    for b in &mut k {
        *b ^= 0x36;
    }
    k
}

fn hmac(algo: &str, block: usize, key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut k1 = hmac_prep(algo, block, key);
    let mut msg = k1.clone();
    msg.extend_from_slice(data);
    let inner = digest(algo, &msg);
    for b in &mut k1 {
        *b ^= 0x6a; // ipad ^ opad
    }
    let mut msg = k1;
    msg.extend_from_slice(&inner);
    digest(algo, &msg)
}

fn s(vm: &mut Vm, args: &CallArgs, i: usize) -> Vec<u8> {
    match args.get(i).as_deref() {
        Some(Zval::Str(s)) => s.to_vec(),
        Some(v) => vm.zval_to_bytes_silent(v),
        None => Vec::new(),
    }
}

fn raw_flag(args: &CallArgs, i: usize) -> bool {
    has_arg(args, i) && crate::vm::ops::truthy(&arg(args, i))
}

/// Resolve the algorithm argument, raising the documented ValueError.
fn fetch(
    vm: &mut Vm,
    args: &CallArgs,
    crypto_only: bool,
    argno: usize,
) -> Option<(&'static str, usize, usize)> {
    let name = s(vm, args, 0);
    match algo_info(&name) {
        Some((n, d, b, crypto)) if !crypto_only || crypto => Some((n, d, b)),
        // php_hash_do_hash_hmac/hash_pbkdf2/hash_hkdf reject non-crypto algos
        Some(_) if crypto_only => {
            vm.arg_value_error(argno, "must be a valid cryptographic hashing algorithm");
            None
        }
        Some(_) => {
            vm.arg_value_error(argno, "must be a valid hashing algorithm");
            None
        }
        None if crypto_only => {
            vm.arg_value_error(argno, "must be a valid cryptographic hashing algorithm");
            None
        }
        None => {
            vm.arg_value_error(argno, "must be a valid hashing algorithm");
            None
        }
    }
}

fn hash(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((algo, ..)) = fetch(vm, args, false, 1) else {
        return Zval::Null;
    };
    let data_arg = args.get(1);
    let data = match data_arg.as_deref() {
        Some(Zval::Str(data)) => Cow::Borrowed(data.as_bytes()),
        value => Cow::Owned(value.map_or_else(Vec::new, |v| vm.zval_to_bytes_silent(v))),
    };
    let opts = if has_arg(args, 3) {
        Some(arg(args, 3))
    } else {
        None
    };
    let Some(o) = opts_from(vm, algo, opts.as_ref()) else {
        return Zval::Null;
    };
    out(digest_opts(algo, &data, &o), raw_flag(args, 2))
}

fn hash_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((algo, ..)) = fetch(vm, args, false, 1) else {
        return Zval::Null;
    };
    let path = s(vm, args, 1);
    let opts = if has_arg(args, 3) {
        Some(arg(args, 3))
    } else {
        None
    };
    let Some(o) = opts_from(vm, algo, opts.as_ref()) else {
        return Zval::Null;
    };
    match super::streams::open_for_read(vm, &path, "hash_file") {
        Some(data) => out(digest_opts(algo, &data, &o), raw_flag(args, 2)),
        None => Zval::Bool(false),
    }
}

fn hash_hmac(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((algo, _, block)) = fetch(vm, args, true, 1) else {
        return Zval::Null;
    };
    let data = s(vm, args, 1);
    let key = s(vm, args, 2);
    out(hmac(algo, block, &key, &data), raw_flag(args, 3))
}

fn hash_hmac_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((algo, _, block)) = fetch(vm, args, true, 1) else {
        return Zval::Null;
    };
    let path = s(vm, args, 1);
    if path.contains(&0) {
        vm.arg_value_error(2, "must not contain any null bytes");
        return Zval::Null;
    }
    let key = s(vm, args, 2);
    match super::streams::open_for_read(vm, &path, "hash_hmac_file") {
        Some(data) => out(hmac(algo, block, &key, &data), raw_flag(args, 3)),
        None => Zval::Bool(false),
    }
}

fn hash_algos(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::arr(ALGOS.iter().map(|a| Zval::from(a.0)).collect())
}

fn hash_hmac_algos(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::arr(
        ALGOS
            .iter()
            .filter(|a| a.3)
            .map(|a| Zval::from(a.0))
            .collect(),
    )
}

/// `php_hash_bin2hex` of the first `length` bytes of `result`, as pbkdf2 emits.
#[allow(
    clippy::too_many_arguments,
    reason = "The wrapper receives the PHP arguments and selected hash operation"
)]
fn pbkdf2(
    algo: &str,
    digest_size: usize,
    block: usize,
    pass: &[u8],
    salt: &[u8],
    iterations: i64,
    length: usize,
    raw: bool,
) -> Vec<u8> {
    let k1 = hmac_prep(algo, block, pass);
    let mut k2 = k1.clone();
    for b in &mut k2 {
        *b ^= 0x6a;
    }
    let digest_length = if raw { length } else { length.div_ceil(2) };
    let loops = (digest_length.saturating_sub(1)) / digest_size + 1;
    let mut result = Vec::with_capacity(loops * digest_size);
    for i in 1..=loops {
        let mut msg = salt.to_vec();
        msg.extend_from_slice(&(i as u32).to_be_bytes());
        let mut u = {
            let mut m = k1.clone();
            m.extend_from_slice(&msg);
            digest(algo, &m)
        };
        u = {
            let mut m = k2.clone();
            m.extend_from_slice(&u);
            digest(algo, &m)
        };
        let mut temp = u.clone();
        for _ in 1..iterations {
            let mut m = k1.clone();
            m.extend_from_slice(&u);
            u = digest(algo, &m);
            let mut m = k2.clone();
            m.extend_from_slice(&u);
            u = digest(algo, &m);
            for (t, d) in temp.iter_mut().zip(u.iter()) {
                *t ^= d;
            }
        }
        result.extend_from_slice(&temp);
    }
    let mut v = if raw {
        result[..length.min(result.len())].to_vec()
    } else {
        hex(&result)
    };
    v.truncate(length);
    v
}

fn hash_pbkdf2(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((algo, digest_size, block)) = fetch(vm, args, true, 1) else {
        return Zval::Null;
    };
    let pass = s(vm, args, 1);
    let salt = s(vm, args, 2);
    let iterations = crate::vm::ops::to_long(&arg(args, 3));
    if iterations <= 0 {
        vm.arg_value_error(4, "must be greater than 0");
        return Zval::Null;
    }
    let mut length = crate::vm::ops::to_long(&arg(args, 4));
    if length < 0 {
        vm.arg_value_error(5, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let raw = raw_flag(args, 5);
    if length == 0 {
        length = if raw {
            digest_size as i64
        } else {
            digest_size as i64 * 2
        };
    }
    let length = length as usize;
    if crate::mem::demand_infallible(length.saturating_add(32)) {
        return Zval::Null;
    }
    let v = pbkdf2(
        algo,
        digest_size,
        block,
        &pass,
        &salt,
        iterations,
        length,
        raw,
    );
    Zval::Str(ZStr::new(v))
}

fn hash_hkdf(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((algo, digest_size, block)) = fetch(vm, args, true, 1) else {
        return Zval::Null;
    };
    let ikm = s(vm, args, 1);
    if ikm.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let mut length = crate::vm::ops::to_long(&arg(args, 2));
    if length < 0 {
        vm.arg_value_error(3, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if length == 0 {
        length = digest_size as i64;
    } else if length > (digest_size * 255) as i64 {
        vm.arg_value_error(
            3,
            &format!("must be less than or equal to {}", digest_size * 255),
        );
        return Zval::Null;
    }
    let info = s(vm, args, 3);
    let salt = s(vm, args, 4);
    // extract
    let prk = hmac(algo, block, &salt, &ikm);
    // expand
    let mut out = Vec::with_capacity(length as usize);
    let mut prev: Vec<u8> = Vec::new();
    let mut i = 1u8;
    while out.len() < length as usize {
        let mut msg = prev.clone();
        msg.extend_from_slice(&info);
        msg.push(i);
        prev = hmac(algo, block, &prk, &msg);
        out.extend_from_slice(&prev);
        i = i.wrapping_add(1);
    }
    out.truncate(length as usize);
    Zval::Str(ZStr::new(out))
}

fn hash_equals(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // strict strings only: no coercion, null is rejected (ext/hash/hash.c:1119)
    for i in 0..2 {
        let v = arg(args, i).clone();
        if matches!(v, Zval::Str(_)) {
            continue;
        }
        vm.arg_type_error(
            i + 1,
            &format!("must be of type string, {} given", v.value_name()),
        );
        return Zval::Null;
    }
    let a = s(vm, args, 0);
    let b = s(vm, args, 1);
    // constant-time compare; length difference leaks, as in php_safe_bcmp
    let mut r = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().min(b.len()) {
        r |= a[i] ^ b[i];
    }
    Zval::Bool(r == 0)
}

// ------------------------------------------------------------------ HashContext

struct HashCtx {
    algo: &'static str,
    block: usize,
    /// HMAC key when HASH_HMAC was requested
    key: Option<Vec<u8>>,
    opts: Opts,
    buf: Vec<u8>,
    /// Running PHP context when the serial form is not the original message.
    carry: super::hash_serial::Carry,
    /// hash_final() frees the context; further use is a TypeError
    finalized: bool,
    /// hash_init() allocated the context; a freshly unserialized object has none
    initialized: bool,
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(RefCell::new(HashCtx {
        algo: "md5",
        block: 64,
        key: None,
        opts: Opts::default(),
        buf: Vec::new(),
        carry: super::hash_serial::Carry::None,
        finalized: false,
        initialized: false,
    })))
}

fn with_ctx<R>(o: &ZObj, f: impl FnOnce(&mut HashCtx) -> R) -> Option<R> {
    o.native::<RefCell<HashCtx>, R>(|c| f(&mut c.borrow_mut()))
}

fn hash_init(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((algo, _, block)) = fetch(vm, args, false, 1) else {
        return Zval::Null;
    };
    let flags = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    let key = s(vm, args, 2);
    let mut hmac_key = None;
    if flags & 1 != 0 {
        // HASH_HMAC
        if !ALGOS.iter().any(|a| a.0 == algo && a.3) {
            vm.arg_value_error(
                1,
                "must be a cryptographic hashing algorithm if HMAC is requested",
            );
            return Zval::Null;
        }
        if key.is_empty() {
            vm.arg_value_error(3, "must not be empty when HMAC is requested");
            return Zval::Null;
        }
        hmac_key = Some(key);
    }
    let opts = if has_arg(args, 3) {
        Some(arg(args, 3))
    } else {
        None
    };
    let Some(o) = opts_from(vm, algo, opts.as_ref()) else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(b"HashContext") else {
        return Zval::Null;
    };
    let ctx = vm.instantiate_raw(&ce);
    with_ctx(&ctx, |c| {
        c.algo = algo;
        c.block = block;
        c.key = hmac_key;
        c.opts = o;
        c.initialized = true;
    });
    Zval::Obj(ctx)
}

fn ctx_from(vm: &mut Vm, args: &CallArgs) -> Option<ZObj> {
    let o = match arg(args, 0).deref() {
        Zval::Obj(o) if with_ctx(&o, |_| ()).is_some() => o,
        _ => {
            vm.arg_type_error(1, "must be of type HashContext");
            return None;
        }
    };
    // PHP_HASHCONTEXT_VERIFY (ext/hash/hash.c:684)
    if with_ctx(&o, |c| c.finalized) == Some(true) {
        vm.arg_type_error(1, "must be a valid, non-finalized HashContext");
        return None;
    }
    Some(o)
}

fn hash_update(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ctx_from(vm, args) else {
        return Zval::Null;
    };
    let data = s(vm, args, 1);
    with_ctx(&o, |c| take_bytes(c, &data));
    Zval::Bool(true)
}

fn take_bytes(c: &mut HashCtx, data: &[u8]) {
    super::hash_serial::absorb(&mut c.carry, &mut c.buf, data);
}

fn ctx_digest(c: &HashCtx) -> Vec<u8> {
    if let Some(digest) = super::hash_serial::carried_digest(&c.carry) {
        return digest;
    }
    match &c.key {
        Some(k) => hmac(c.algo, c.block, k, &c.buf),
        None => digest_opts(c.algo, &c.buf, &c.opts),
    }
}

fn hash_final(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ctx_from(vm, args) else {
        return Zval::Null;
    };
    let raw = raw_flag(args, 1);
    let d = with_ctx(&o, |c| {
        c.finalized = true;
        ctx_digest(c)
    })
    .unwrap_or_default();
    out(d, raw)
}

fn hash_copy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ctx_from(vm, args) else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(b"HashContext") else {
        return Zval::Null;
    };
    let copy = vm.instantiate_raw(&ce);
    with_ctx(&o, |c| {
        let (algo, block, key, opts, buf, carry) = (
            c.algo,
            c.block,
            c.key.clone(),
            c.opts.clone(),
            c.buf.clone(),
            c.carry.clone(),
        );
        with_ctx(&copy, |n| {
            n.algo = algo;
            n.block = block;
            n.key = key;
            n.opts = opts;
            n.buf = buf;
            n.carry = carry;
        });
    });
    Zval::Obj(copy)
}

fn hash_update_stream(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ctx_from(vm, args) else {
        return Zval::Null;
    };
    // hash.c:720 reads 1024-byte chunks until EOF or `length` bytes
    let v = arg(args, 1);
    let Some(mut st) = crate::resource::stream_of(vm, &v) else {
        return Zval::Null;
    };
    let mut length = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        -1
    };
    let mut data = Vec::new();
    while length != 0 {
        let n = if length > 0 {
            (length as usize).min(1024)
        } else {
            1024
        };
        match st.read_exact_up_to(n, vm) {
            Some(b) if b.is_empty() => break,
            Some(b) => {
                length -= b.len() as i64;
                data.extend_from_slice(&b);
            }
            None => break,
        }
    }
    drop(st);
    let n = data.len() as i64;
    with_ctx(&o, |c| take_bytes(c, &data));
    Zval::Long(n)
}

fn hash_update_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ctx_from(vm, args) else {
        return Zval::Null;
    };
    let path = s(vm, args, 1);
    match super::streams::open_for_read(vm, &path, "hash_update_file") {
        Some(data) => {
            with_ctx(&o, |c| take_bytes(c, &data));
            Zval::Bool(true)
        }
        None => Zval::Bool(false),
    }
}

fn hash_context_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let o = match vm.this() {
        Some(o) => o,
        None => return Zval::Null,
    };
    let Some((algo, key, finalized, buf, opts, block, carry)) = with_ctx(&o, |c| {
        (
            c.algo,
            c.key.clone(),
            c.finalized,
            c.buf.clone(),
            c.opts.clone(),
            c.block,
            c.carry.clone(),
        )
    }) else {
        return Zval::Null;
    };
    if key.is_some() {
        vm.throw_error(
            "Exception",
            "HashContext with HASH_HMAC option cannot be serialized",
        );
        return Zval::Null;
    }
    // a finalized context has no serializable state (hash.c:1471)
    if finalized {
        vm.throw_error(
            "Exception",
            format!("HashContext for algorithm \"{algo}\" cannot be serialized"),
        );
        return Zval::Null;
    }
    // O:... layout is [algo, options, state, magic, members]. Algorithms PHP
    // specifies use that context; xxh/murmur keep the streamed bytes.
    let (name, state) =
        if let Some(state) = super::hash_serial::php_state(algo, block, &buf, &carry) {
            (super::hash_serial::serial_name(algo), state)
        } else {
            let mut state = crate::array::ZArray::new();
            state.set(Key::from("buf"), Zval::Str(ZStr::new(buf)));
            if let Some(seed) = opts.seed {
                state.set(Key::from("seed"), Zval::Long(seed as i64));
            }
            if let Some(secret) = opts.secret {
                state.set(Key::from("secret"), Zval::Str(ZStr::new(secret)));
            }
            (algo, Zval::arr(state))
        };
    Zval::Arr(ArrayHandle::new(crate::array::ZArray::from_iter([
        Zval::from(name),
        Zval::Long(0),
        state,
        Zval::Long(2),
        Zval::new_arr(),
    ])))
}

/// `php_hashcontext_clone`: a deep copy, refused once finalized.
pub fn clone_ctx(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let (algo, block, key, opts, buf, carry, finalized) = with_ctx(o, |c| {
        (
            c.algo,
            c.block,
            c.key.clone(),
            c.opts.clone(),
            c.buf.clone(),
            c.carry.clone(),
            c.finalized,
        )
    })?;
    if finalized {
        vm.value_error("Cannot clone a finalized HashContext");
        return None;
    }
    Some(Extra::Native(Box::new(RefCell::new(HashCtx {
        algo,
        block,
        key,
        opts,
        buf,
        carry,
        finalized: false,
        initialized: true,
    }))))
}

fn hash_context_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let algo = vm
        .this()
        .and_then(|o| with_ctx(&o, |c| c.algo))
        .unwrap_or("md5");
    let mut a = crate::array::ZArray::new();
    a.set(Key::from("algo"), Zval::from(algo));
    Zval::arr(a)
}

fn hash_context_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    if with_ctx(&o, |c| c.initialized).unwrap_or(false) {
        vm.throw_error(
            "Exception",
            "HashContext::__unserialize called on initialized object",
        );
        return Zval::Null;
    }
    let Zval::Arr(data) = arg(args, 0) else {
        return Zval::Null;
    };
    let idx = |i: i64| data.query_int(i, Zval::deref);
    let (algo, options, state, magic) = match (idx(0), idx(1), idx(2), idx(3), idx(4)) {
        (
            Some(Zval::Str(a)),
            Some(Zval::Long(opt)),
            Some(st),
            Some(Zval::Long(magic)),
            Some(Zval::Arr(_)),
        ) => (a.clone(), opt, st, magic),
        _ => {
            vm.throw_error("Exception", "Incomplete or ill-formed serialization data");
            return Zval::Null;
        }
    };
    if options & 1 != 0 {
        vm.throw_error(
            "Exception",
            "HashContext with HASH_HMAC option cannot be serialized",
        );
        return Zval::Null;
    }
    let Some((name, ..)) = algo_info(&algo) else {
        vm.throw_error("Exception", "Unknown hash algorithm");
        return Zval::Null;
    };
    if magic != 2 {
        vm.throw_error(
            "Exception",
            format!("Incomplete or ill-formed serialization data (\"{name}\" code -1)"),
        );
        return Zval::Null;
    }
    // the digest state is the algorithm's context blob; we understand PHP's
    // spec array and our own `buf`/`seed`/`secret` form
    let Zval::Arr(st) = state else {
        vm.throw_error(
            "Exception",
            format!("Incomplete or ill-formed serialization data (\"{name}\" code -1)"),
        );
        return Zval::Null;
    };
    let (buf, seed, secret) = match (
        st.get(&Key::from("buf")).as_deref(),
        st.get(&Key::from("seed")).as_deref(),
    ) {
        (Some(Zval::Str(b)), seed) => {
            let seed = match seed {
                Some(Zval::Long(l)) => Some(*l as u64),
                _ => None,
            };
            let secret = match st.get(&Key::from("secret")).as_deref() {
                Some(Zval::Str(s)) => Some(s.to_vec()),
                _ => None,
            };
            (b.to_vec(), seed, secret)
        }
        _ => {
            let items: Vec<Zval> = (0..st.len() as i64)
                .map(|i| st.query_int(i, Zval::deref))
                .take_while(|v| v.is_some())
                .flatten()
                .collect();
            if let Some(restored) = super::hash_serial::restore(name, &items) {
                let Some((_, _, block, _)) = algo_info(name.as_bytes()) else {
                    return Zval::Null;
                };
                with_ctx(&o, |c| {
                    c.algo = name;
                    c.block = block;
                    c.initialized = true;
                    match restored {
                        super::hash_serial::Restored::Bytes(buf) => {
                            c.buf = buf;
                            c.carry = super::hash_serial::Carry::None;
                        }
                        super::hash_serial::Restored::Live(carry) => {
                            c.buf.clear();
                            c.carry = carry;
                        }
                    }
                });
                return Zval::Null;
            }
            // Zend's own context blob: a scalar of the wrong type inside the
            // state is reported at its byte offset (BYTE_OFFSET_POS_ERROR)
            let wrong = st
                .iter()
                .take(st.len().saturating_sub(1))
                .any(|(_, v)| matches!(v.deref(), Zval::Str(_)));
            // php_hash_xxh32/64_unserialize reject a memsize past `mem`
            // (CONTEXT_VALIDATION_FAILURE); the spec stores it at these slots
            let memsize = match name {
                "xxh32" => Some((10, 16)),
                "xxh64" => Some((18, 32)),
                _ => None,
            }
            .and_then(|(i, limit)| match st.query_int(i as i64, Zval::deref) {
                Some(Zval::Long(m)) if m >= limit => Some(-2000),
                _ => None,
            });
            vm.throw_error(
                "Exception",
                format!(
                    "Incomplete or ill-formed serialization data (\"{name}\" code {})",
                    memsize.unwrap_or(if wrong { -1024 } else { -1 })
                ),
            );
            return Zval::Null;
        }
    };
    let Some((_, _, block, _)) = algo_info(name.as_bytes()) else {
        return Zval::Null;
    };
    with_ctx(&o, |c| {
        c.algo = name;
        c.block = block;
        c.buf = buf;
        c.opts = Opts { seed, secret };
        c.carry = super::hash_serial::Carry::None;
        c.initialized = true;
    });
    Zval::Null
}

fn hash_context_construct(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    vm.throw_error("Error", "Illegal call to private/final constructor");
    Zval::Null
}

pub static HASH_CONTEXT: BuiltinClass = BuiltinClass {
    name: "hashcontext",
    methods: &[
        ("__construct", hash_context_construct),
        ("__serialize", hash_context_serialize),
        ("__unserialize", hash_context_unserialize),
        ("__debuginfo", hash_context_debug_info),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

/// `mhash_to_hash` (hash.c:56): mhash algorithm id -> (MHASH name, hash name).
/// Ids 4 and 26 have no algorithm.
const MHASH_TO_HASH: [Option<(&str, &str)>; 42] = [
    Some(("CRC32", "crc32")),
    Some(("MD5", "md5")),
    Some(("SHA1", "sha1")),
    Some(("HAVAL256", "haval256,3")),
    None,
    Some(("RIPEMD160", "ripemd160")),
    None,
    Some(("TIGER", "tiger192,3")),
    Some(("GOST", "gost")),
    Some(("CRC32B", "crc32b")),
    Some(("HAVAL224", "haval224,3")),
    Some(("HAVAL192", "haval192,3")),
    Some(("HAVAL160", "haval160,3")),
    Some(("HAVAL128", "haval128,3")),
    Some(("TIGER128", "tiger128,3")),
    Some(("TIGER160", "tiger160,3")),
    Some(("MD4", "md4")),
    Some(("SHA256", "sha256")),
    Some(("ADLER32", "adler32")),
    Some(("SHA224", "sha224")),
    Some(("SHA512", "sha512")),
    Some(("SHA384", "sha384")),
    Some(("WHIRLPOOL", "whirlpool")),
    Some(("RIPEMD128", "ripemd128")),
    Some(("RIPEMD256", "ripemd256")),
    Some(("RIPEMD320", "ripemd320")),
    None,
    Some(("SNEFRU256", "snefru256")),
    Some(("MD2", "md2")),
    Some(("FNV132", "fnv132")),
    Some(("FNV1A32", "fnv1a32")),
    Some(("FNV164", "fnv164")),
    Some(("FNV1A64", "fnv1a64")),
    Some(("JOAAT", "joaat")),
    Some(("CRC32C", "crc32c")),
    Some(("MURMUR3A", "murmur3a")),
    Some(("MURMUR3C", "murmur3c")),
    Some(("MURMUR3F", "murmur3f")),
    Some(("XXH32", "xxh32")),
    Some(("XXH64", "xxh64")),
    Some(("XXH3", "xxh3")),
    Some(("XXH128", "xxh128")),
];

fn mhash_lookup(id: i64) -> Option<(&'static str, &'static str)> {
    usize::try_from(id)
        .ok()
        .and_then(|i| MHASH_TO_HASH.get(i))
        .copied()
        .flatten()
}

fn mhash_algo(arg: &Zval) -> Option<(&'static str, &'static str)> {
    match arg {
        Zval::Long(i) => mhash_lookup(*i),
        _ => None,
    }
}

fn mhash(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, algo)) = mhash_algo(&arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let data = s(vm, args, 1);
    let d = match &arg(args, 2) {
        Zval::Str(key) => {
            let Some((_, _, block, crypto)) = algo_info(algo.as_bytes()) else {
                return Zval::Bool(false);
            };
            if !crypto {
                vm.arg_value_error(1, "must be a valid cryptographic hashing algorithm");
                return Zval::Null;
            }
            hmac(algo, block, key.as_bytes(), &data)
        }
        _ => digest(algo, &data),
    };
    Zval::Str(ZStr::new(d))
}

fn mhash_get_hash_name(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    match mhash_algo(&arg(args, 0)) {
        Some((name, _)) => Zval::from(name),
        None => Zval::Bool(false),
    }
}

fn mhash_count(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(MHASH_TO_HASH.len() as i64 - 1)
}

fn mhash_get_block_size(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the C code reports `ops->digest_size`
    match mhash_algo(&arg(args, 0)).and_then(|(_, a)| algo_info(a.as_bytes())) {
        Some((_, digest_size, ..)) => Zval::Long(digest_size as i64),
        None => Zval::Bool(false),
    }
}

/// `mhash_keygen_s2k`: OpenSSL's EVP_BytesToKey-style salt derivation, repeated
/// `i` times with `i` leading NUL bytes.
fn mhash_keygen_s2k(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let bytes = match &arg(args, 3) {
        Zval::Long(l) => *l,
        _ => 0,
    };
    if bytes <= 0 {
        vm.arg_value_error(4, "must be a greater than 0");
        return Zval::Null;
    }
    let Some((_, algo)) = mhash_algo(&arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let Some((_, digest_size, ..)) = algo_info(algo.as_bytes()) else {
        return Zval::Bool(false);
    };
    let password = s(vm, args, 1);
    let salt = s(vm, args, 2);
    let mut padded = [0u8; 8];
    let n = salt.len().min(8);
    padded[..n].copy_from_slice(&salt[..n]);
    let times = (bytes as usize).div_ceil(digest_size);
    let mut key = Vec::with_capacity(times * digest_size);
    for i in 0..times {
        let mut msg = vec![0u8; i];
        msg.extend_from_slice(&padded);
        msg.extend_from_slice(&password);
        key.extend_from_slice(&digest(algo, &msg));
    }
    key.truncate(bytes as usize);
    Zval::Str(ZStr::new(key))
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("hash", mhash(
        php_param!(algo: int),
        php_param!(data: string),
        php_param!(key: (null|string) = php_default!(null))
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.1"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("hash", mhash_get_hash_name(
        php_param!(algo: int)
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.1"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("hash", mhash_count() -> int; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.1"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("hash", mhash_get_block_size(
        php_param!(algo: int)
    ) -> (false|int); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.1"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("hash", mhash_keygen_s2k(
        php_param!(algo: int),
        php_param!(password: string),
        php_param!(salt: string),
        php_param!(length: int)
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.1"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("hash", hash(
        php_param!(algo: string),
        php_param!(data: string),
        php_param!(binary: bool = php_default!(false)),
        php_param!(options: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> string),
    php_function!("hash", hash_file(
        php_param!(algo: string),
        php_param!(filename: string),
        php_param!(binary: bool = php_default!(false)),
        php_param!(options: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> (false|string)),
    crate::builtins::signatures::Function {
        name: "hash_hmac",
        module: "hash",
        handler: hash_hmac,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"algo"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"data"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"key"),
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
                    name: crate::zval::ZStr::from_slice(b"binary"),
                    ty: Some(crate::types::TypeDecl::simple(6)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Bool(false))),
                    default_text: Some("false".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "hash_hmac_file",
        module: "hash",
        handler: hash_hmac_file,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"algo"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"filename"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"key"),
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
                    name: crate::zval::ZStr::from_slice(b"binary"),
                    ty: Some(crate::types::TypeDecl::simple(6)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Bool(false))),
                    default_text: Some("false".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("hash", hash_algos() -> array),
    php_function!("hash", hash_hmac_algos() -> array),
    crate::builtins::signatures::Function {
        name: "hash_pbkdf2",
        module: "hash",
        handler: hash_pbkdf2,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"algo"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"password"),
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
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"iterations"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"length"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(0))),
                    default_text: Some("0".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"binary"),
                    ty: Some(crate::types::TypeDecl::simple(6)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Bool(false))),
                    default_text: Some("false".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"options"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(
                        crate::builtins::signatures::empty_array_default(),
                    )),
                    default_text: Some("[]".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "hash_hkdf",
        module: "hash",
        handler: hash_hkdf,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"algo"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"key"),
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
                    name: crate::zval::ZStr::from_slice(b"length"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(0))),
                    default_text: Some("0".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"info"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(
                        crate::zval::ZStr::from_slice(b""),
                    ))),
                    default_text: Some("''".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"salt"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(
                        crate::zval::ZStr::from_slice(b""),
                    ))),
                    default_text: Some("''".to_owned()),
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
    },
    crate::builtins::signatures::Function {
        name: "hash_equals",
        module: "hash",
        handler: hash_equals,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"known_string"),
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
                    name: crate::zval::ZStr::from_slice(b"user_string"),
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
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "hash_init",
        module: "hash",
        handler: hash_init,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"algo"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"flags"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(0))),
                    default_text: Some("0".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"key"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(
                        crate::zval::ZStr::from_slice(b""),
                    ))),
                    default_text: Some("''".to_owned()),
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
                    name: crate::zval::ZStr::from_slice(b"options"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(
                        crate::builtins::signatures::empty_array_default(),
                    )),
                    default_text: Some("[]".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 0,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"HashContext"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("hash", hash_update(
        php_param!(context: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"HashContext"))] }]),
        php_param!(data: string)
    ) -> true),
    php_function!("hash", hash_final(
        php_param!(context: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"HashContext"))] }]),
        php_param!(binary: bool = php_default!(false))
    ) -> string),
    php_function!("hash", hash_copy(
        php_param!(context: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"HashContext"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"HashContext"))] }]),
    php_function!("hash", hash_update_stream(
        php_param!(context: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"HashContext"))] }]),
        php_param!(stream: none),
        php_param!(length: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> int),
    php_function!("hash", hash_update_file(
        php_param!(context: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"HashContext"))] }]),
        php_param!(filename: string),
        php_param!(stream_context: none = php_default!(null))
    ) -> bool),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    HashCtx,
    HashCtx {
        algo: _,
        block: _,
        key: _,
        opts: _,
        buf: _,
        carry: _,
        finalized: _,
        initialized: _
    }
);
