//! ext/standard/password.c: `password_hash()` and friends.
//!
//! bcrypt reuses the in-repo Blowfish crypt (`builtins/crypt`), Argon2 goes
//! through the linked libargon2 — the dylib the reference PHP links. No
//! primitive is hand-written here.

use super::arg;
use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use crate::array::Key;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `PHP_PASSWORD_BCRYPT_COST`
const BCRYPT_COST: i64 = 12;
/// `PHP_PASSWORD_ARGON2_{MEMORY_COST,TIME_COST,THREADS}`
const ARGON2_MEMORY_COST: i64 = 64 << 10;
const ARGON2_TIME_COST: i64 = 4;
const ARGON2_THREADS: i64 = 1;

/// `Argon2_i` / `Argon2_id`
#[cfg(feature = "password-argon2")]
const ARGON2_I: u32 = 1;
#[cfg(feature = "password-argon2")]
const ARGON2_ID: u32 = 2;
/// `ARGON2_VERSION_NUMBER`
#[cfg(feature = "password-argon2")]
const ARGON2_VERSION: u32 = 0x13;

#[cfg(feature = "password-argon2")]
#[link(name = "argon2")]
unsafe extern "C" {
    #[link_name = "argon2_hash"]
    fn c_argon2_hash(
        t_cost: u32,
        m_cost: u32,
        parallelism: u32,
        pwd: *const std::ffi::c_void,
        pwdlen: usize,
        salt: *const std::ffi::c_void,
        saltlen: usize,
        hash: *mut std::ffi::c_void,
        hashlen: usize,
        encoded: *mut std::ffi::c_char,
        encodedlen: usize,
        kind: u32,
        version: u32,
    ) -> std::ffi::c_int;
    #[link_name = "argon2_verify"]
    fn c_argon2_verify(
        encoded: *const std::ffi::c_char,
        pwd: *const std::ffi::c_void,
        pwdlen: usize,
        kind: u32,
    ) -> std::ffi::c_int;
    fn argon2_error_message(code: std::ffi::c_int) -> *const std::ffi::c_char;
    fn argon2_encodedlen(
        t_cost: u32,
        m_cost: u32,
        parallelism: u32,
        saltlen: u32,
        hashlen: u32,
        kind: u32,
    ) -> usize;
}

#[derive(Clone, Copy, PartialEq)]
enum Algo {
    Bcrypt,
    Argon2i,
    Argon2id,
}

impl Algo {
    fn name(self) -> &'static str {
        match self {
            Algo::Bcrypt => "bcrypt",
            Algo::Argon2i => "argon2i",
            Algo::Argon2id => "argon2id",
        }
    }
}

/// `php_password_algo_find`: by name, or by the numeric algorithm constant.
fn find_algo_by_name(name: &[u8]) -> Option<Algo> {
    match name {
        b"2y" => Some(Algo::Bcrypt),
        b"argon2i" => Some(Algo::Argon2i),
        b"argon2id" => Some(Algo::Argon2id),
        _ => None,
    }
}

fn find_algo_by_long(v: i64) -> Option<Algo> {
    match v {
        0 | 1 => Some(Algo::Bcrypt),
        2 => Some(Algo::Argon2i),
        3 => Some(Algo::Argon2id),
        _ => None,
    }
}

/// `php_password_algo_extract_ident`: the text between the first two `$`.
fn extract_ident(hash: &[u8]) -> Option<&[u8]> {
    if hash.len() < 3 || hash[0] != b'$' {
        return None;
    }
    let end = hash[1..].iter().position(|&c| c == b'$')? + 1;
    Some(&hash[1..end])
}

/// `php_password_algo_identify_ex(hash, default)`: an unnamed or invalid
/// algorithm falls back to `default` (None = "no algorithm").
fn identify_ex(hash: &[u8], default: Option<Algo>) -> Option<Algo> {
    let Some(ident) = extract_ident(hash) else {
        return default;
    };
    match find_algo_by_name(ident) {
        None => default,
        Some(Algo::Bcrypt) if bcrypt_cost(hash).is_none() => default,
        Some(a) => Some(a),
    }
}

/// `php_password_algo_identify_ex(hash, NULL)` for password_get_info.
fn identify(hash: &[u8]) -> Option<Algo> {
    identify_ex(hash, None)
}

/// `php_password_bcrypt_get_cost`: PHP 8.5.14 validates two decimal cost
/// digits and both delimiters before identifying a bcrypt hash.
fn bcrypt_cost(hash: &[u8]) -> Option<i64> {
    if hash.len() != 60
        || !hash.starts_with(b"$2y$")
        || !hash[4].is_ascii_digit()
        || !hash[5].is_ascii_digit()
        || hash[6] != b'$'
    {
        return None;
    }
    let cost = ((hash[4] - b'0') * 10 + hash[5] - b'0') as i64;
    (4..=31).contains(&cost).then_some(cost)
}

/// `php_password_make_salt`: OS bytes, base64 with `+` -> `.`.
fn make_salt(vm: &mut Vm, len: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; len * 3 / 4 + 1];
    crate::builtins::random::cspng(&mut buf);
    use base64::Engine;
    let enc = base64::engine::general_purpose::STANDARD.encode(&buf);
    let out: Vec<u8> = enc
        .into_bytes()
        .into_iter()
        .take(len)
        .map(|c| match c {
            b'+' => b'.',
            c => c,
        })
        .collect();
    if out.len() < len {
        vm.value_error("Generated salt too short");
        return None;
    }
    Some(out)
}

/// The `salt` option is ignored with a docref'd warning (php_password_get_salt),
/// so the message carries the calling function's name.
fn warn_salt_option(vm: &mut Vm, opts: Option<&crate::array::ZArray>) {
    if let Some(o) = opts
        && o.get_str(b"salt").is_some()
    {
        let m = "The \"salt\" option has been ignored, since providing a custom salt is no longer supported";
        let fname = vm.current_function_name();
        vm.docref_warning(&fname, m.as_bytes());
    }
}

fn opt_long(opts: Option<&crate::array::ZArray>, name: &[u8], def: i64) -> i64 {
    match opts.and_then(|o| o.get_str(name)) {
        Some(v) => crate::vm::ops::to_long(&v.deref()),
        None => def,
    }
}

/// The bcrypt digest through the shared `crypt()` implementation.
fn bcrypt_hash(
    vm: &mut Vm,
    password: &[u8],
    opts: Option<&crate::array::ZArray>,
) -> Option<Vec<u8>> {
    if password.contains(&0) {
        vm.value_error("Bcrypt password must not contain null character");
        return None;
    }
    let cost = opt_long(opts, b"cost", BCRYPT_COST);
    if !(4..=31).contains(&cost) {
        vm.value_error(format!("Invalid bcrypt cost parameter specified: {cost}"));
        return None;
    }
    // php_password_get_salt: the salt option is ignored with a warning
    warn_salt_option(vm, opts);
    let salt = make_salt(vm, 22)?;
    let mut setting = format!("$2y${cost:02}$").into_bytes();
    setting.extend_from_slice(&salt);
    match crate::builtins::crypt::crypt_dispatch(password, &setting) {
        Some(s) if s.len() >= 13 => Some(s),
        _ => None,
    }
}

fn bcrypt_verify(password: &[u8], hash: &[u8]) -> bool {
    // php_crypt() then a constant-time compare
    let Some(ret) = crate::builtins::crypt::crypt_dispatch(password, hash) else {
        return false;
    };
    if hash.len() < 13 || ret.len() != hash.len() {
        return false;
    }
    ret.iter().zip(hash).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(feature = "password-argon2")]
fn argon2_kind(a: Algo) -> u32 {
    if a == Algo::Argon2i {
        ARGON2_I
    } else {
        ARGON2_ID
    }
}

#[cfg(feature = "password-argon2")]
fn argon2_hash(
    vm: &mut Vm,
    password: &[u8],
    opts: Option<&crate::array::ZArray>,
    algo: Algo,
) -> Option<Vec<u8>> {
    let memory = opt_long(opts, b"memory_cost", ARGON2_MEMORY_COST);
    // ARGON2_MIN_MEMORY is 8 * lanes; ARGON2_MAX_MEMORY is 2^32-1
    if memory > u32::MAX as i64 || memory < 8 {
        vm.value_error("Memory cost is outside of allowed memory range");
        return None;
    }
    let time = opt_long(opts, b"time_cost", ARGON2_TIME_COST);
    if time > u32::MAX as i64 || time < 1 {
        vm.value_error("Time cost is outside of allowed time range");
        return None;
    }
    let threads = opt_long(opts, b"threads", ARGON2_THREADS);
    if threads > 0xFFFFFF || threads == 0 {
        vm.value_error("Invalid number of threads");
        return None;
    }
    warn_salt_option(vm, opts);
    let salt = make_salt(vm, 16)?;
    let kind = argon2_kind(algo);
    let mut out = vec![0u8; 32];
    // argon2_encodedlen includes the NUL
    let enc_len = unsafe {
        argon2_encodedlen(
            time as u32,
            memory as u32,
            threads as u32,
            salt.len() as u32,
            out.len() as u32,
            kind,
        )
    };
    let mut encoded = vec![0 as std::ffi::c_char; enc_len];
    let status = unsafe {
        c_argon2_hash(
            time as u32,
            memory as u32,
            threads as u32,
            password.as_ptr().cast(),
            password.len(),
            salt.as_ptr().cast(),
            salt.len(),
            out.as_mut_ptr().cast(),
            out.len(),
            encoded.as_mut_ptr(),
            enc_len,
            kind,
            ARGON2_VERSION,
        )
    };
    if status != 0 {
        let msg = unsafe { std::ffi::CStr::from_ptr(argon2_error_message(status)) }
            .to_string_lossy()
            .into_owned();
        vm.value_error(msg);
        return None;
    }
    let len = encoded.iter().position(|&c| c == 0).unwrap_or(enc_len);
    Some(encoded[..len].iter().map(|&c| c.to_ne_bytes()[0]).collect())
}

#[cfg(not(feature = "password-argon2"))]
fn argon2_hash(
    vm: &mut Vm,
    _password: &[u8],
    _opts: Option<&crate::array::ZArray>,
    _algo: Algo,
) -> Option<Vec<u8>> {
    vm.value_error("Argon2 password hashing is not enabled in this runtime");
    None
}

#[cfg(feature = "password-argon2")]
fn argon2_verify(password: &[u8], hash: &[u8], algo: Algo) -> bool {
    let Ok(c_hash) = std::ffi::CString::new(hash) else {
        return false;
    };
    unsafe {
        c_argon2_verify(
            c_hash.as_ptr(),
            password.as_ptr().cast(),
            password.len(),
            argon2_kind(algo),
        ) == 0
    }
}

#[cfg(not(feature = "password-argon2"))]
fn argon2_verify(_password: &[u8], _hash: &[u8], _algo: Algo) -> bool {
    false
}

/// `extract_argon2_parameters`: v=..$m=..,t=..,p=..
fn argon2_params(hash: &[u8]) -> Option<(i64, i64, i64, i64)> {
    let rest = hash
        .strip_prefix(b"$argon2i$")
        .or_else(|| hash.strip_prefix(b"$argon2id$"))?;
    let s = std::str::from_utf8(rest).ok()?;
    let mut it = s.split('$');
    let ver = it.next()?;
    let v: i64 = ver.strip_prefix("v=")?.parse().ok()?;
    let mut p = it.next()?.split(',');
    let m: i64 = p.next()?.strip_prefix("m=")?.parse().ok()?;
    let t: i64 = p.next()?.strip_prefix("t=")?.parse().ok()?;
    let th: i64 = p.next()?.strip_prefix("p=")?.parse().ok()?;
    Some((v, m, t, th))
}

// ---- the PHP functions -------------------------------------------------------------------

/// The `algo` argument: null, a string name or a numeric constant.
fn resolve_algo(a: &CallArgs, i: usize) -> Option<Algo> {
    match arg(a, i) {
        Zval::Null => Some(Algo::Bcrypt),
        Zval::Str(s) => find_algo_by_name(s.as_bytes()),
        v => find_algo_by_long(crate::vm::ops::to_long(&v)),
    }
}

fn options_arg(a: &CallArgs, i: usize) -> Option<ArrayHandle> {
    match a.get(i).map(|v| v.deref()) {
        Some(Zval::Arr(x)) => Some(x),
        _ => None,
    }
}

fn password_hash(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let password = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(algo) = resolve_algo(a, 1) else {
        vm.arg_value_error(2, "must be a valid password hashing algorithm");
        return Zval::Null;
    };
    let opts = options_arg(a, 2);
    let digest = match algo {
        Algo::Bcrypt => bcrypt_hash(vm, &password, opts.as_deref()),
        _ => argon2_hash(vm, &password, opts.as_deref(), algo),
    };
    match digest {
        Some(d) => Zval::Str(ZStr::new(d)),
        None => {
            if vm.exception.is_none() {
                vm.plain_error("Password hashing failed for unknown reason");
            }
            Zval::Null
        }
    }
}

fn password_verify(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let password = vm.zval_to_bytes_silent(&arg(a, 0));
    let hash = vm.zval_to_bytes_silent(&arg(a, 1));
    // php_password_algo_identify: an unknown or invalid hash falls back to
    // bcrypt, whose verify runs crypt() on whatever it was given
    let ok = match identify_ex(&hash, Some(Algo::Bcrypt)) {
        Some(Algo::Bcrypt) => bcrypt_verify(&password, &hash),
        Some(algo) => argon2_verify(&password, &hash, algo),
        // an unnamed algorithm (e.g. a DES setting) still goes through crypt
        None => bcrypt_verify(&password, &hash),
    };
    Zval::Bool(ok)
}

fn password_get_info(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let hash = vm.zval_to_bytes_silent(&arg(a, 0));
    let mut out = crate::array::ZArray::new();
    let Some(algo) = identify(&hash) else {
        out.set(Key::from("algo"), Zval::Null);
        out.set(Key::from("algoName"), Zval::from("unknown"));
        out.set(Key::from("options"), Zval::arr(crate::array::ZArray::new()));
        return Zval::arr(out);
    };
    out.set(
        Key::from("algo"),
        Zval::from(String::from_utf8_lossy(extract_ident(&hash).unwrap_or(b"")).into_owned()),
    );
    out.set(Key::from("algoName"), Zval::from(algo.name()));
    let mut o = crate::array::ZArray::new();
    match algo {
        Algo::Bcrypt => {
            if let Some(c) = bcrypt_cost(&hash) {
                o.set(Key::from("cost"), Zval::Long(c));
            }
        }
        _ => {
            let (_, m, t, th) = argon2_params(&hash).unwrap_or((
                0,
                ARGON2_MEMORY_COST,
                ARGON2_TIME_COST,
                ARGON2_THREADS,
            ));
            o.set(Key::from("memory_cost"), Zval::Long(m));
            o.set(Key::from("time_cost"), Zval::Long(t));
            o.set(Key::from("threads"), Zval::Long(th));
        }
    }
    out.set(Key::from("options"), Zval::arr(o));
    Zval::arr(out)
}

fn password_needs_rehash(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let hash = vm.zval_to_bytes_silent(&arg(a, 0));
    // Z_PARAM_STR_OR_LONG_OR_NULL for the new algorithm
    let new = match arg(a, 1) {
        Zval::Null => Some(Algo::Bcrypt),
        Zval::Str(s) => find_algo_by_name(s.as_bytes()),
        v => find_algo_by_long(crate::vm::ops::to_long(&v)),
    };
    let Some(new) = new else {
        return Zval::Bool(false);
    };
    let Some(old) = identify(&hash) else {
        // php_password_algo_identify_ex(hash, NULL)
        return Zval::Bool(true);
    };
    if old != new {
        return Zval::Bool(true);
    }
    let opts = options_arg(a, 2);
    let needs = match old {
        Algo::Bcrypt => {
            let new_cost = opt_long(opts.as_deref(), b"cost", BCRYPT_COST);
            bcrypt_cost(&hash) != Some(new_cost)
        }
        _ => {
            let (_, m, t, th) = argon2_params(&hash).unwrap_or((
                0,
                ARGON2_MEMORY_COST,
                ARGON2_TIME_COST,
                ARGON2_THREADS,
            ));
            opt_long(opts.as_deref(), b"memory_cost", ARGON2_MEMORY_COST) != m
                || opt_long(opts.as_deref(), b"time_cost", ARGON2_TIME_COST) != t
                || opt_long(opts.as_deref(), b"threads", ARGON2_THREADS) != th
        }
    };
    Zval::Bool(needs)
}

fn password_algos(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::arr(crate::array::ZArray::from_list(vec![
        Zval::from("2y"),
        Zval::from("argon2i"),
        Zval::from("argon2id"),
    ]))
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    crate::builtins::signatures::Function {
        name: "password_hash",
        module: "standard",
        handler: password_hash,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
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
                    name: crate::zval::ZStr::from_slice(b"algo"),
                    ty: Some(crate::types::TypeDecl::simple(41)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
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
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "password_verify",
        module: "standard",
        handler: password_verify,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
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
                    name: crate::zval::ZStr::from_slice(b"hash"),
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
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("standard", password_get_info(php_param!(hash: string)) -> array),
    php_function!("standard", password_needs_rehash(
        php_param!(hash: string),
        php_param!(algo: (null|int|string)),
        php_param!(options: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> bool),
    php_function!("standard", password_algos() -> array),
];
