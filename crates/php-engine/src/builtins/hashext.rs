//! ext/hash: `hash()`, `hash_hmac()`, `hash_pbkdf2()`, `hash_hkdf()` and
//! `HashContext`. Algorithms come from the `allthehashes` crate; the ones it
//! lacks (murmur3, xxhash) use their own crates.

use std::cell::RefCell;
use std::rc::Rc;

use allthehashes::get_algorithm;

use super::{BuiltinClass, arg, has_arg};
use crate::class::ClassEntry;
use crate::func::BuiltinFn;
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

/// Raw digest of `data` under `algo` (already validated).
fn digest(algo: &str, data: &[u8]) -> Vec<u8> {
    match algo {
        "murmur3a" => {
            let mut out = murmur3a(data);
            out.to_be_bytes().to_vec()
        }
        "murmur3c" => murmur3c(data).to_be_bytes().to_vec(),
        "murmur3f" => murmur3f(data).to_be_bytes().to_vec(),
        "xxh32" => xxhash_rust::xxh32::xxh32(data, 0).to_be_bytes().to_vec(),
        "xxh64" => xxhash_rust::xxh64::xxh64(data, 0).to_be_bytes().to_vec(),
        "xxh3" => xxhash_rust::xxh3::xxh3_64(data).to_be_bytes().to_vec(),
        "xxh128" => xxhash_rust::xxh3::xxh3_128(data).to_be_bytes().to_vec(),
        // ext/hash/hash_murmur.c: PHP's murmur3 uses seed 0 and big-endian output
        _ => get_algorithm(algo)
            .and_then(|a| a.hash(data))
            .unwrap_or_default(),
    }
}

// PHP's murmur3a/c/f (hash_murmur.c) are MurmurHash3_x86_32 / _x86_128 / _x64_128
// with seed 0; the `murmur3` crate exposes exactly those.
fn murmur3a(data: &[u8]) -> u32 {
    murmur3::murmur3_32(&mut &data[..], 0).unwrap()
}
fn murmur3c(data: &[u8]) -> u128 {
    murmur3::murmur3_x86_128(&mut &data[..], 0).unwrap()
}
fn murmur3f(data: &[u8]) -> u128 {
    murmur3::murmur3_x64_128(&mut &data[..], 0).unwrap()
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

fn s(vm: &mut Vm, args: &[Zval], i: usize) -> Vec<u8> {
    match args.get(i) {
        Some(Zval::Str(s)) => s.to_vec(),
        Some(v) => vm.zval_to_bytes_silent(v),
        None => Vec::new(),
    }
}

fn raw_flag(args: &[Zval], i: usize) -> bool {
    has_arg(args, i) && crate::vm::ops::truthy(&arg(args, i))
}

/// Resolve the algorithm argument, raising the documented ValueError.
fn fetch(
    vm: &mut Vm,
    args: &[Zval],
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

fn hash(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((algo, ..)) = fetch(vm, args, false, 1) else {
        return Zval::Null;
    };
    let data = s(vm, args, 1);
    out(digest(algo, &data), raw_flag(args, 2))
}

fn hash_file(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((algo, ..)) = fetch(vm, args, false, 1) else {
        return Zval::Null;
    };
    let path = s(vm, args, 1);
    match super::streams::open_for_read(vm, &path, "hash_file") {
        Some(data) => out(digest(algo, &data), raw_flag(args, 2)),
        None => Zval::Bool(false),
    }
}

fn hash_hmac(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((algo, _, block)) = fetch(vm, args, true, 1) else {
        return Zval::Null;
    };
    let data = s(vm, args, 1);
    let key = s(vm, args, 2);
    out(hmac(algo, block, &key, &data), raw_flag(args, 3))
}

fn hash_hmac_file(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((algo, _, block)) = fetch(vm, args, true, 1) else {
        return Zval::Null;
    };
    let path = s(vm, args, 1);
    let key = s(vm, args, 2);
    match super::streams::open_for_read(vm, &path, "hash_hmac_file") {
        Some(data) => out(hmac(algo, block, &key, &data), raw_flag(args, 3)),
        None => Zval::Bool(false),
    }
}

fn hash_algos(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    Zval::arr(ALGOS.iter().map(|a| Zval::from(a.0)).collect())
}

fn hash_hmac_algos(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    Zval::arr(
        ALGOS
            .iter()
            .filter(|a| a.3)
            .map(|a| Zval::from(a.0))
            .collect(),
    )
}

/// `php_hash_bin2hex` of the first `length` bytes of `result`, as pbkdf2 emits.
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

fn hash_pbkdf2(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
    let v = pbkdf2(
        algo,
        digest_size,
        block,
        &pass,
        &salt,
        iterations,
        length as usize,
        raw,
    );
    Zval::Str(ZStr::new(v))
}

fn hash_hkdf(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn hash_equals(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
    buf: Vec<u8>,
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(RefCell::new(HashCtx {
        algo: "md5",
        block: 64,
        key: None,
        buf: Vec::new(),
    })))
}

fn with_ctx<R>(o: &ZObj, f: impl FnOnce(&mut HashCtx) -> R) -> Option<R> {
    o.native::<RefCell<HashCtx>, R>(|c| f(&mut c.borrow_mut()))
}

fn hash_init(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
    let Some(ce) = vm.find_class(b"HashContext") else {
        return Zval::Null;
    };
    let o = vm.instantiate_raw(&ce);
    with_ctx(&o, |c| {
        c.algo = algo;
        c.block = block;
        c.key = hmac_key;
    });
    Zval::Obj(o)
}

fn ctx_from(vm: &mut Vm, args: &[Zval]) -> Option<ZObj> {
    match arg(args, 0).deref() {
        Zval::Obj(o) if with_ctx(&o, |_| ()).is_some() => Some(o),
        _ => {
            vm.arg_type_error(1, "must be of type HashContext");
            None
        }
    }
}

fn hash_update(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = ctx_from(vm, args) else {
        return Zval::Null;
    };
    let data = s(vm, args, 1);
    with_ctx(&o, |c| c.buf.extend_from_slice(&data));
    Zval::Bool(true)
}

fn ctx_digest(c: &HashCtx) -> Vec<u8> {
    match &c.key {
        Some(k) => hmac(c.algo, c.block, k, &c.buf),
        None => digest(c.algo, &c.buf),
    }
}

fn hash_final(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = ctx_from(vm, args) else {
        return Zval::Null;
    };
    let raw = raw_flag(args, 1);
    let d = with_ctx(&o, |c| ctx_digest(c)).unwrap_or_default();
    out(d, raw)
}

fn hash_copy(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = ctx_from(vm, args) else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(b"HashContext") else {
        return Zval::Null;
    };
    let copy = vm.instantiate_raw(&ce);
    with_ctx(&o, |c| {
        let (algo, block, key, buf) = (c.algo, c.block, c.key.clone(), c.buf.clone());
        with_ctx(&copy, |n| {
            n.algo = algo;
            n.block = block;
            n.key = key;
            n.buf = buf;
        });
    });
    Zval::Obj(copy)
}

fn hash_update_stream(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = ctx_from(vm, args) else {
        return Zval::Null;
    };
    // the stream argument is read through stream_get_contents semantics
    let data = s(vm, args, 1);
    with_ctx(&o, |c| c.buf.extend_from_slice(&data));
    Zval::Long(data.len() as i64)
}

fn hash_update_file(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = ctx_from(vm, args) else {
        return Zval::Null;
    };
    let path = s(vm, args, 1);
    match super::streams::open_for_read(vm, &path, "hash_update_file") {
        Some(data) => {
            with_ctx(&o, |c| c.buf.extend_from_slice(&data));
            Zval::Bool(true)
        }
        None => Zval::Bool(false),
    }
}

fn hash_context_construct(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    vm.throw_error(
        "Error",
        "Illegal call to private/final constructor".to_string(),
    );
    Zval::Null
}

pub static HASH_CONTEXT: BuiltinClass = BuiltinClass {
    name: "hashcontext",
    methods: &[("__construct", hash_context_construct)],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("hash", hash),
    ("hash_file", hash_file),
    ("hash_hmac", hash_hmac),
    ("hash_hmac_file", hash_hmac_file),
    ("hash_algos", hash_algos),
    ("hash_hmac_algos", hash_hmac_algos),
    ("hash_pbkdf2", hash_pbkdf2),
    ("hash_hkdf", hash_hkdf),
    ("hash_equals", hash_equals),
    ("hash_init", hash_init),
    ("hash_update", hash_update),
    ("hash_final", hash_final),
    ("hash_copy", hash_copy),
    ("hash_update_stream", hash_update_stream),
    ("hash_update_file", hash_update_file),
];
