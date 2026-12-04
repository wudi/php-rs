//! ext/sodium: thin wrappers over the linked libsodium (ext/sodium/libsodium.c).
//!
//! Every operation is a call into the same dylib the reference PHP links, with
//! the same argument checks and the same SodiumException messages. Only the
//! state objects PHP exposes as raw strings need local help: libsodium's
//! `*_statebytes()` sizes an aligned scratch buffer that is copied in and out.

use crate::args::Arguments as CallArgs;
use std::ffi::c_void;

use super::arg;
use crate::array::ZArray;
use crate::vm::Vm;
use crate::vm::ops::to_long as zval_long;
use crate::zval::{ZStr, Zval};

// Sizes from libsodium 1.0.22's headers (the linked dylib's ABI).
const SECRETBOX_KEYBYTES: usize = 32;
const SECRETBOX_NONCEBYTES: usize = 24;
const SECRETBOX_MACBYTES: usize = 16;

const BOX_PUBLICKEYBYTES: usize = 32;
const BOX_SECRETKEYBYTES: usize = 32;
const BOX_NONCEBYTES: usize = 24;
const BOX_MACBYTES: usize = 16;
const BOX_SEEDBYTES: usize = 32;
const BOX_SEALBYTES: usize = BOX_PUBLICKEYBYTES + BOX_MACBYTES;
const BOX_KEYPAIRBYTES: usize = BOX_SECRETKEYBYTES + BOX_PUBLICKEYBYTES;

const SIGN_PUBLICKEYBYTES: usize = 32;
const SIGN_SECRETKEYBYTES: usize = 64;
const SIGN_SEEDBYTES: usize = 32;
const SIGN_BYTES: usize = 64;
const SIGN_KEYPAIRBYTES: usize = SIGN_SECRETKEYBYTES + SIGN_PUBLICKEYBYTES;

const STREAM_KEYBYTES: usize = 32;
const STREAM_NONCEBYTES: usize = 24;

const GENERICHASH_BYTES: i64 = 32;
const GENERICHASH_BYTES_MIN: i64 = 16;
const GENERICHASH_BYTES_MAX: i64 = 64;
const GENERICHASH_KEYBYTES_MIN: usize = 16;
const GENERICHASH_KEYBYTES_MAX: usize = 64;

const AUTH_BYTES: usize = 32;
const AUTH_KEYBYTES: usize = 32;

const SHORTHASH_BYTES: usize = 8;
const SHORTHASH_KEYBYTES: usize = 16;

const KDF_BYTES_MIN: usize = 16;
const KDF_BYTES_MAX: usize = 64;
const KDF_CONTEXTBYTES: usize = 8;
const KDF_KEYBYTES: usize = 32;

const KX_PUBLICKEYBYTES: usize = 32;
const KX_SECRETKEYBYTES: usize = 32;
const KX_SEEDBYTES: usize = 32;
const KX_SESSIONKEYBYTES: usize = 32;
const KX_KEYPAIRBYTES: usize = KX_SECRETKEYBYTES + KX_PUBLICKEYBYTES;

const SCALARMULT_BYTES: usize = 32;
const SCALARMULT_SCALARBYTES: usize = 32;

const PWHASH_SALTBYTES: usize = 16;
const PWHASH_STRBYTES: usize = 128;
const PWHASH_OPSLIMIT_MIN: i64 = 1;
const PWHASH_MEMLIMIT_MIN: i64 = 8192;
const PWHASH_ALG_ARGON2I13: i64 = 1;
const PWHASH_ALG_ARGON2ID13: i64 = 2;

const SCRYPT_SALTBYTES: usize = 32;
const SCRYPT_STRBYTES: usize = 102;
const SCRYPT_OPSLIMIT_INTERACTIVE: i64 = 524288;
const SCRYPT_MEMLIMIT_INTERACTIVE: i64 = 16777216;

const STREAM_XCHACHA_KEYBYTES: usize = 32;
const STREAM_XCHACHA_NONCEBYTES: usize = 24;

const AEAD_AES256GCM_KEYBYTES: usize = 32;
const AEAD_AES256GCM_NPUBBYTES: usize = 12;
const AEAD_AES256GCM_ABYTES: usize = 16;

const AEAD_AEGIS128L_KEYBYTES: usize = 16;
const AEAD_AEGIS128L_NPUBBYTES: usize = 16;
const AEAD_AEGIS128L_ABYTES: usize = 32;

const AEAD_AEGIS256_KEYBYTES: usize = 32;
const AEAD_AEGIS256_NPUBBYTES: usize = 32;
const AEAD_AEGIS256_ABYTES: usize = 32;

const AEAD_CHACHA_KEYBYTES: usize = 32;
const AEAD_CHACHA_NPUBBYTES: usize = 8;
const AEAD_CHACHA_ABYTES: usize = 16;

const AEAD_CHACHA_IETF_KEYBYTES: usize = 32;
const AEAD_CHACHA_IETF_NPUBBYTES: usize = 12;
const AEAD_CHACHA_IETF_ABYTES: usize = 16;
const AEAD_CHACHA_IETF_MAX: u64 = 64 * (1 << 32) - 64;

const AEAD_XCHACHA_KEYBYTES: usize = 32;
const AEAD_XCHACHA_NPUBBYTES: usize = 24;
const AEAD_XCHACHA_ABYTES: usize = 16;

const SECRETSTREAM_KEYBYTES: usize = 32;
const SECRETSTREAM_HEADERBYTES: usize = 24;
const SECRETSTREAM_ABYTES: usize = 17;
const SECRETSTREAM_MESSAGEBYTES_MAX: u64 = 64 * ((1 << 32) - 2);

const RISTRETTO_BYTES: usize = 32;
const RISTRETTO_HASHBYTES: usize = 64;
const RISTRETTO_SCALARBYTES: usize = 32;
const RISTRETTO_NONREDUCEDSCALARBYTES: usize = 64;
const RISTRETTO_SCALARMULT_BYTES: usize = 32;
const RISTRETTO_SCALARMULT_SCALARBYTES: usize = 32;

unsafe extern "C" {
    fn sodium_init() -> i32;
    // `c_`-prefixed to leave the PHP-facing wrapper names free
    #[link_name = "sodium_increment"]
    fn c_increment(n: *mut u8, nlen: usize);
    #[link_name = "sodium_add"]
    fn c_add(a: *mut u8, b: *const u8, len: usize);
    #[link_name = "sodium_memcmp"]
    fn c_memcmp(b1: *const u8, b2: *const u8, len: usize) -> i32;
    #[link_name = "sodium_compare"]
    fn c_compare(b1: *const u8, b2: *const u8, len: usize) -> i32;
    fn randombytes_buf(buf: *mut c_void, size: usize);

    fn crypto_shorthash(out: *mut u8, input: *const u8, inlen: u64, k: *const u8) -> i32;
    fn crypto_generichash(
        out: *mut u8,
        outlen: usize,
        input: *const u8,
        inlen: u64,
        key: *const u8,
        keylen: usize,
    ) -> i32;
    fn crypto_generichash_init(
        state: *mut c_void,
        key: *const u8,
        keylen: usize,
        outlen: usize,
    ) -> i32;
    fn crypto_generichash_update(state: *mut c_void, input: *const u8, inlen: u64) -> i32;
    fn crypto_generichash_final(state: *mut c_void, out: *mut u8, outlen: usize) -> i32;
    fn crypto_generichash_statebytes() -> usize;

    fn crypto_secretbox_easy(
        c: *mut u8,
        m: *const u8,
        mlen: u64,
        n: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_secretbox_open_easy(
        m: *mut u8,
        c: *const u8,
        clen: u64,
        n: *const u8,
        k: *const u8,
    ) -> i32;

    fn crypto_box_keypair(pk: *mut u8, sk: *mut u8) -> i32;
    fn crypto_box_seed_keypair(pk: *mut u8, sk: *mut u8, seed: *const u8) -> i32;
    fn crypto_box_easy(
        c: *mut u8,
        m: *const u8,
        mlen: u64,
        n: *const u8,
        pk: *const u8,
        sk: *const u8,
    ) -> i32;
    fn crypto_box_open_easy(
        m: *mut u8,
        c: *const u8,
        clen: u64,
        n: *const u8,
        pk: *const u8,
        sk: *const u8,
    ) -> i32;
    fn crypto_box_seal(c: *mut u8, m: *const u8, mlen: u64, pk: *const u8) -> i32;
    fn crypto_box_seal_open(
        m: *mut u8,
        c: *const u8,
        clen: u64,
        pk: *const u8,
        sk: *const u8,
    ) -> i32;
    fn crypto_scalarmult(q: *mut u8, n: *const u8, p: *const u8) -> i32;
    fn crypto_scalarmult_base(q: *mut u8, n: *const u8) -> i32;

    fn crypto_sign_keypair(pk: *mut u8, sk: *mut u8) -> i32;
    fn crypto_sign_seed_keypair(pk: *mut u8, sk: *mut u8, seed: *const u8) -> i32;
    fn crypto_sign(sm: *mut u8, smlen: *mut u64, m: *const u8, mlen: u64, sk: *const u8) -> i32;
    fn crypto_sign_open(
        m: *mut u8,
        mlen: *mut u64,
        sm: *const u8,
        smlen: u64,
        pk: *const u8,
    ) -> i32;
    fn crypto_sign_detached(
        sig: *mut u8,
        siglen: *mut u64,
        m: *const u8,
        mlen: u64,
        sk: *const u8,
    ) -> i32;
    fn crypto_sign_verify_detached(sig: *const u8, m: *const u8, mlen: u64, pk: *const u8) -> i32;
    fn crypto_sign_ed25519_sk_to_pk(pk: *mut u8, sk: *const u8) -> i32;
    fn crypto_sign_ed25519_sk_to_curve25519(curve25519_sk: *mut u8, ed25519_sk: *const u8) -> i32;
    fn crypto_sign_ed25519_pk_to_curve25519(curve25519_pk: *mut u8, ed25519_pk: *const u8) -> i32;

    fn crypto_stream(c: *mut u8, clen: u64, n: *const u8, k: *const u8) -> i32;
    fn crypto_stream_xor(c: *mut u8, m: *const u8, mlen: u64, n: *const u8, k: *const u8) -> i32;
    fn crypto_stream_xchacha20(c: *mut u8, clen: u64, n: *const u8, k: *const u8) -> i32;
    fn crypto_stream_xchacha20_xor(
        c: *mut u8,
        m: *const u8,
        mlen: u64,
        n: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_stream_xchacha20_xor_ic(
        c: *mut u8,
        m: *const u8,
        mlen: u64,
        n: *const u8,
        ic: u64,
        k: *const u8,
    ) -> i32;

    fn crypto_pwhash(
        out: *mut u8,
        outlen: u64,
        passwd: *const u8,
        passwdlen: u64,
        salt: *const u8,
        opslimit: u64,
        memlimit: usize,
        alg: i32,
    ) -> i32;
    fn crypto_pwhash_str(
        out: *mut u8,
        passwd: *const u8,
        passwdlen: u64,
        opslimit: u64,
        memlimit: usize,
    ) -> i32;
    fn crypto_pwhash_str_verify(str_: *const u8, passwd: *const u8, passwdlen: u64) -> i32;
    fn crypto_pwhash_str_needs_rehash(str_: *const u8, opslimit: u64, memlimit: usize) -> i32;
    fn crypto_pwhash_scryptsalsa208sha256(
        out: *mut u8,
        outlen: u64,
        passwd: *const u8,
        passwdlen: u64,
        salt: *const u8,
        opslimit: u64,
        memlimit: usize,
    ) -> i32;
    fn crypto_pwhash_scryptsalsa208sha256_str(
        out: *mut u8,
        passwd: *const u8,
        passwdlen: u64,
        opslimit: u64,
        memlimit: usize,
    ) -> i32;
    fn crypto_pwhash_scryptsalsa208sha256_str_verify(
        str_: *const u8,
        passwd: *const u8,
        passwdlen: u64,
    ) -> i32;

    fn crypto_aead_aes256gcm_is_available() -> i32;
    fn crypto_aead_aegis128l_keygen(k: *mut u8);
    fn crypto_aead_aegis256_keygen(k: *mut u8);

    #[link_name = "sodium_bin2hex"]
    fn c_bin2hex(hex: *mut u8, hex_maxlen: usize, bin: *const u8, bin_len: usize) -> *mut u8;
    #[link_name = "sodium_hex2bin"]
    fn c_hex2bin(
        bin: *mut u8,
        bin_maxlen: usize,
        hex: *const u8,
        hex_len: usize,
        ignore: *const u8,
        bin_len: *mut usize,
        hex_end: *mut *const u8,
    ) -> i32;
    fn sodium_base64_encoded_len(bin_len: usize, variant: i32) -> usize;
    #[link_name = "sodium_bin2base64"]
    fn c_bin2base64(
        b64: *mut u8,
        b64_maxlen: usize,
        bin: *const u8,
        bin_len: usize,
        variant: i32,
    ) -> *mut u8;
    #[link_name = "sodium_base642bin"]
    fn c_base642bin(
        bin: *mut u8,
        bin_maxlen: usize,
        b64: *const u8,
        b64_len: usize,
        ignore: *const u8,
        bin_len: *mut usize,
        b64_end: *mut *const u8,
        variant: i32,
    ) -> i32;

    fn crypto_auth(out: *mut u8, input: *const u8, inlen: u64, k: *const u8) -> i32;
    fn crypto_auth_verify(h: *const u8, input: *const u8, inlen: u64, k: *const u8) -> i32;

    fn crypto_kdf_derive_from_key(
        subkey: *mut u8,
        subkey_len: usize,
        subkey_id: u64,
        ctx: *const u8,
        key: *const u8,
    ) -> i32;

    #[link_name = "sodium_pad"]
    fn c_pad(
        padded_buflen_p: *mut usize,
        buf: *mut u8,
        unpadded_buflen: usize,
        blocksize: usize,
        max_buflen: usize,
    ) -> i32;
    #[link_name = "sodium_unpad"]
    fn c_unpad(
        unpadded_buflen_p: *mut usize,
        buf: *const u8,
        padded_buflen: usize,
        blocksize: usize,
    ) -> i32;

    fn crypto_secretstream_xchacha20poly1305_statebytes() -> usize;
    fn crypto_secretstream_xchacha20poly1305_init_push(
        state: *mut c_void,
        header: *mut u8,
        k: *const u8,
    ) -> i32;
    fn crypto_secretstream_xchacha20poly1305_push(
        state: *mut c_void,
        c: *mut u8,
        c_len_p: *mut u64,
        m: *const u8,
        mlen: u64,
        ad: *const u8,
        adlen: u64,
        tag: u8,
    ) -> i32;
    fn crypto_secretstream_xchacha20poly1305_init_pull(
        state: *mut c_void,
        header: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_secretstream_xchacha20poly1305_pull(
        state: *mut c_void,
        m: *mut u8,
        mlen_p: *mut u64,
        tag_p: *mut u8,
        c: *const u8,
        clen: u64,
        ad: *const u8,
        adlen: u64,
    ) -> i32;
    fn crypto_secretstream_xchacha20poly1305_rekey(state: *mut c_void);

    fn crypto_core_ristretto255_add(r: *mut u8, p: *const u8, q: *const u8) -> i32;
    fn crypto_core_ristretto255_sub(r: *mut u8, p: *const u8, q: *const u8) -> i32;
    fn crypto_core_ristretto255_from_hash(r: *mut u8, h: *const u8) -> i32;
    fn crypto_core_ristretto255_is_valid_point(p: *const u8) -> i32;
    fn crypto_core_ristretto255_random(p: *mut u8);
    fn crypto_core_ristretto255_scalar_add(z: *mut u8, x: *const u8, y: *const u8);
    fn crypto_core_ristretto255_scalar_complement(z: *mut u8, x: *const u8);
    fn crypto_core_ristretto255_scalar_invert(recip: *mut u8, s: *const u8) -> i32;
    fn crypto_core_ristretto255_scalar_mul(z: *mut u8, x: *const u8, y: *const u8);
    fn crypto_core_ristretto255_scalar_negate(z: *mut u8, x: *const u8);
    fn crypto_core_ristretto255_scalar_random(r: *mut u8);
    fn crypto_core_ristretto255_scalar_reduce(r: *mut u8, s: *const u8);
    fn crypto_core_ristretto255_scalar_sub(z: *mut u8, x: *const u8, y: *const u8);
    fn crypto_scalarmult_ristretto255(q: *mut u8, n: *const u8, p: *const u8) -> i32;
    fn crypto_scalarmult_ristretto255_base(q: *mut u8, n: *const u8) -> i32;
}

// ------------------------------------------------------------------ helpers

/// Argument bytes (dereffed); ZPP has already coerced the declared string type.
fn bytes(a: &CallArgs, i: usize) -> ZStr {
    match arg(a, i) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    }
}

fn out(v: Vec<u8>) -> Zval {
    Zval::Str(ZStr::new(v))
}

fn fail(vm: &mut Vm, msg: &str) -> Zval {
    vm.throw_error("SodiumException", msg);
    Zval::Null
}

fn arg_fail(vm: &mut Vm, argno: usize, msg: &str) -> Zval {
    vm.arg_error("SodiumException", argno, msg);
    Zval::Null
}

/// `zend_argument_error(... "must be NAME bytes long")`.
fn need_len(vm: &mut Vm, argno: usize, got: usize, want: usize, name: &str) -> bool {
    if got == want {
        return true;
    }
    vm.arg_error(
        "SodiumException",
        argno,
        &format!("must be {name} bytes long"),
    );
    false
}

fn keypair_parts(kp: &[u8]) -> (&[u8], &[u8]) {
    kp.split_at(BOX_SECRETKEYBYTES)
}

/// A libsodium state blob: a zeroed buffer aligned like any malloc'd struct.
fn state_buf(n: usize) -> Vec<u64> {
    vec![0; n.div_ceil(8)]
}

fn state_bytes(buf: &[u64], n: usize) -> &[u8] {
    unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), n) }
}

fn load_state(buf: &mut [u64], state: &[u8], n: usize) {
    unsafe { std::ptr::copy_nonoverlapping(state.as_ptr(), buf.as_mut_ptr().cast::<u8>(), n) };
}

/// `prefix_nul`: libsodium takes these as C strings.
fn cstr(b: &[u8]) -> Vec<u8> {
    let mut v = crate::zval::prefix_nul(b).to_vec();
    v.push(0);
    v
}

fn trunc_nul(mut v: Vec<u8>) -> Vec<u8> {
    if let Some(p) = v.iter().position(|&b| b == 0) {
        v.truncate(p);
    }
    v
}

/// `sodium_memzero`/`sodium_increment`/`sodium_add` take the zval itself.
fn ref_replace(a: &mut CallArgs, i: usize, v: Zval) {
    if let Some(slot) = a.get(i) {
        match &*slot {
            Zval::Ref(r) => {
                r.set(v);
            }
            _ => drop(a.replace(i, v)),
        }
    }
}

// -------------------------------------------------------------------- utils

fn sodium_memzero(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if !matches!(arg(a, 0), Zval::Str(_)) {
        return fail(vm, "a PHP string is required");
    }
    ref_replace(a, 0, Zval::Null);
    Zval::Null
}

fn sodium_increment(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Str(s) = arg(a, 0) else {
        return fail(vm, "a PHP string is required");
    };
    let mut v = s.into_buffer();
    unsafe { c_increment(v.as_mut_ptr(), v.len()) };
    ref_replace(a, 0, Zval::Str(ZStr::from_buffer(v)));
    Zval::Null
}

fn sodium_add(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Str(s) = arg(a, 0) else {
        return fail(vm, "PHP strings are required");
    };
    let addv = bytes(a, 1);
    if s.as_bytes().len() != addv.as_bytes().len() {
        return arg_fail(
            vm,
            1,
            "and argument #2 ($string_2) must have the same length",
        );
    }
    let mut v = s.into_buffer();
    unsafe { c_add(v.as_mut_ptr(), addv.as_bytes().as_ptr(), v.len()) };
    ref_replace(a, 0, Zval::Str(ZStr::from_buffer(v)));
    Zval::Null
}

fn sodium_memcmp(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let b1 = bytes(a, 0);
    let b2 = bytes(a, 1);
    if b1.as_bytes().len() != b2.as_bytes().len() {
        return arg_fail(
            vm,
            1,
            "and argument #2 ($string_2) must have the same length",
        );
    }
    Zval::Long(unsafe {
        c_memcmp(
            b1.as_bytes().as_ptr(),
            b2.as_bytes().as_ptr(),
            b1.as_bytes().len(),
        ) as i64
    })
}

fn sodium_compare(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let b1 = bytes(a, 0);
    let b2 = bytes(a, 1);
    if b1.as_bytes().len() != b2.as_bytes().len() {
        return arg_fail(
            vm,
            1,
            "and argument #2 ($string_2) must have the same length",
        );
    }
    Zval::Long(unsafe {
        c_compare(
            b1.as_bytes().as_ptr(),
            b2.as_bytes().as_ptr(),
            b1.as_bytes().len(),
        ) as i64
    })
}

fn sodium_bin2hex(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _ = vm;
    let bin = bytes(a, 0);
    let mut hex = vec![0u8; bin.as_bytes().len() * 2 + 1];
    unsafe {
        c_bin2hex(
            hex.as_mut_ptr(),
            hex.len(),
            bin.as_bytes().as_ptr(),
            bin.len(),
        )
    };
    hex.truncate(bin.len() * 2);
    out(hex)
}

fn sodium_hex2bin(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let hex = bytes(a, 0);
    let ignore = cstr(bytes(a, 1).as_bytes());
    let bin_len = hex.len() / 2;
    let mut bin = vec![0u8; bin_len];
    let mut real = 0usize;
    let mut end: *const u8 = std::ptr::null();
    let r = unsafe {
        c_hex2bin(
            bin.as_mut_ptr(),
            bin_len,
            hex.as_bytes().as_ptr(),
            hex.len(),
            ignore.as_ptr(),
            &mut real,
            &mut end,
        )
    };
    if r != 0 || end != unsafe { hex.as_bytes().as_ptr().add(hex.len()) } {
        return arg_fail(vm, 1, "must be a valid hexadecimal string");
    }
    bin.truncate(real);
    out(bin)
}

fn base64_variant(vm: &mut Vm, variant: i64) -> bool {
    // ((unsigned int) variant & ~0x6U) != 0x1U
    let v = variant as u32;
    if v & !0x6u32 != 0x1 {
        arg_fail(vm, 2, "must be a valid base64 variant identifier");
        return false;
    }
    true
}

fn sodium_bin2base64(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let bin = bytes(a, 0);
    let variant = zval_long(&arg(a, 1));
    if !base64_variant(vm, variant) {
        return Zval::Null;
    }
    let len = unsafe { sodium_base64_encoded_len(bin.len(), variant as i32) };
    let mut b64 = vec![0u8; len];
    unsafe {
        c_bin2base64(
            b64.as_mut_ptr(),
            len,
            bin.as_bytes().as_ptr(),
            bin.len(),
            variant as i32,
        )
    };
    out(trunc_nul(b64))
}

fn sodium_base642bin(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let b64 = bytes(a, 0);
    let variant = zval_long(&arg(a, 1));
    if !base64_variant(vm, variant) {
        return Zval::Null;
    }
    let ignore = cstr(bytes(a, 2).as_bytes());
    let mut bin = vec![0u8; b64.len() / 4 * 3 + 2];
    let mut real = 0usize;
    let mut end: *const u8 = std::ptr::null();
    let r = unsafe {
        c_base642bin(
            bin.as_mut_ptr(),
            bin.len(),
            b64.as_bytes().as_ptr(),
            b64.len(),
            ignore.as_ptr(),
            &mut real,
            &mut end,
            variant as i32,
        )
    };
    if r != 0 || end != unsafe { b64.as_bytes().as_ptr().add(b64.len()) } {
        return arg_fail(vm, 1, "must be a valid base64 string");
    }
    bin.truncate(real);
    out(bin)
}

fn sodium_pad(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let unpadded = bytes(a, 0);
    let blocksize = zval_long(&arg(a, 1));
    if blocksize <= 0 {
        return arg_fail(vm, 2, "must be greater than 0");
    }
    let blocksize = blocksize as usize;
    let unpadded_len = unpadded.len();
    let mut xpadlen = blocksize - 1;
    if blocksize & (blocksize - 1) == 0 {
        xpadlen -= unpadded_len & (blocksize - 1);
    } else {
        xpadlen -= unpadded_len % blocksize;
    }
    let xpadded_len = unpadded_len + xpadlen;
    let mut buf = vec![0u8; xpadded_len + 1];
    buf[..unpadded_len].copy_from_slice(unpadded.as_bytes());
    let r = unsafe {
        c_pad(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            unpadded_len,
            blocksize,
            xpadded_len + 1,
        )
    };
    if r != 0 {
        return fail(vm, "internal error");
    }
    out(buf)
}

fn sodium_unpad(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let padded = bytes(a, 0);
    let blocksize = zval_long(&arg(a, 1));
    if blocksize <= 0 {
        return arg_fail(vm, 2, "must be greater than 0");
    }
    let blocksize = blocksize as usize;
    if padded.len() < blocksize {
        return arg_fail(vm, 1, "must be at least as long as the block size");
    }
    let mut unpadded_len = 0usize;
    let r = unsafe {
        c_unpad(
            &mut unpadded_len,
            padded.as_bytes().as_ptr(),
            padded.len(),
            blocksize,
        )
    };
    if r != 0 {
        return fail(vm, "invalid padding");
    }
    out(padded.as_bytes()[..unpadded_len].to_vec())
}

// ------------------------------------------------------------------ hashing

fn sodium_crypto_shorthash(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msg = bytes(a, 0);
    let key = bytes(a, 1);
    if !need_len(
        vm,
        2,
        key.len(),
        SHORTHASH_KEYBYTES,
        "SODIUM_CRYPTO_SHORTHASH_KEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut h = vec![0u8; SHORTHASH_BYTES];
    if unsafe {
        crypto_shorthash(
            h.as_mut_ptr(),
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(h)
}

fn sodium_crypto_generichash(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msg = bytes(a, 0);
    let key = bytes(a, 1);
    let hash_len = if super::has_arg(a, 2) {
        zval_long(&arg(a, 2))
    } else {
        GENERICHASH_BYTES
    };
    if !(GENERICHASH_BYTES_MIN..=GENERICHASH_BYTES_MAX).contains(&hash_len) {
        return fail(vm, "unsupported output length");
    }
    let key_len = key.len();
    if key_len != 0 && !(GENERICHASH_KEYBYTES_MIN..=GENERICHASH_KEYBYTES_MAX).contains(&key_len) {
        return fail(vm, "unsupported key length");
    }
    let mut h = vec![0u8; hash_len as usize];
    let key_ptr = if key_len == 0 {
        std::ptr::null()
    } else {
        key.as_bytes().as_ptr()
    };
    if unsafe {
        crypto_generichash(
            h.as_mut_ptr(),
            hash_len as usize,
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            key_ptr,
            key_len,
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(h)
}

fn sodium_crypto_generichash_init(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let key = bytes(a, 0);
    let hash_len = if super::has_arg(a, 1) {
        zval_long(&arg(a, 1))
    } else {
        GENERICHASH_BYTES
    };
    if !(GENERICHASH_BYTES_MIN..=GENERICHASH_BYTES_MAX).contains(&hash_len) {
        return fail(vm, "unsupported output length");
    }
    let key_len = key.len();
    if key_len != 0 && !(GENERICHASH_KEYBYTES_MIN..=GENERICHASH_KEYBYTES_MAX).contains(&key_len) {
        return fail(vm, "unsupported key length");
    }
    let n = unsafe { crypto_generichash_statebytes() };
    let mut buf = state_buf(n);
    let key_ptr = if key_len == 0 {
        std::ptr::null()
    } else {
        key.as_bytes().as_ptr()
    };
    if unsafe {
        crypto_generichash_init(buf.as_mut_ptr().cast(), key_ptr, key_len, hash_len as usize)
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(state_bytes(&buf, n).to_vec())
}

fn sodium_crypto_generichash_update(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Str(state) = arg(a, 0) else {
        return arg_fail(vm, 1, "must be a reference to a state");
    };
    let n = unsafe { crypto_generichash_statebytes() };
    if state.len() != n {
        return fail(vm, "incorrect state length");
    }
    let msg = bytes(a, 1);
    let mut buf = state_buf(n);
    load_state(&mut buf, state.as_bytes(), n);
    if unsafe {
        crypto_generichash_update(
            buf.as_mut_ptr().cast(),
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    ref_replace(a, 0, out(state_bytes(&buf, n).to_vec()));
    Zval::Bool(true)
}

fn sodium_crypto_generichash_final(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Str(state) = arg(a, 0) else {
        return arg_fail(vm, 1, "must be a reference to a state");
    };
    let n = unsafe { crypto_generichash_statebytes() };
    if state.len() != n {
        return fail(vm, "incorrect state length");
    }
    let hash_len = if super::has_arg(a, 1) {
        zval_long(&arg(a, 1))
    } else {
        GENERICHASH_BYTES
    };
    if !(GENERICHASH_BYTES_MIN..=GENERICHASH_BYTES_MAX).contains(&hash_len) {
        return fail(vm, "unsupported output length");
    }
    let mut buf = state_buf(n);
    load_state(&mut buf, state.as_bytes(), n);
    let mut h = vec![0u8; hash_len as usize];
    if unsafe {
        crypto_generichash_final(buf.as_mut_ptr().cast(), h.as_mut_ptr(), hash_len as usize)
    } != 0
    {
        return fail(vm, "internal error");
    }
    ref_replace(a, 0, Zval::Null);
    out(h)
}

fn keygen(vm: &mut Vm, n: usize) -> Zval {
    let _ = vm;
    let mut k = vec![0u8; n];
    unsafe { randombytes_buf(k.as_mut_ptr().cast(), n) };
    out(k)
}

fn sodium_crypto_auth_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, AUTH_KEYBYTES)
}

fn sodium_crypto_generichash_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, 32)
}

fn sodium_crypto_kdf_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, KDF_KEYBYTES)
}

fn sodium_crypto_secretbox_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, SECRETBOX_KEYBYTES)
}

fn sodium_crypto_shorthash_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, SHORTHASH_KEYBYTES)
}

fn sodium_crypto_stream_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, STREAM_KEYBYTES)
}

fn sodium_crypto_stream_xchacha20_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, STREAM_XCHACHA_KEYBYTES)
}

fn sodium_crypto_auth(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msg = bytes(a, 0);
    let key = bytes(a, 1);
    if !need_len(
        vm,
        2,
        key.len(),
        AUTH_KEYBYTES,
        "SODIUM_CRYPTO_AUTH_KEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut mac = vec![0u8; AUTH_BYTES];
    if unsafe {
        crypto_auth(
            mac.as_mut_ptr(),
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(mac)
}

fn sodium_crypto_auth_verify(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let mac = bytes(a, 0);
    let msg = bytes(a, 1);
    let key = bytes(a, 2);
    if !need_len(
        vm,
        3,
        key.len(),
        AUTH_KEYBYTES,
        "SODIUM_CRYPTO_AUTH_KEYBYTES",
    ) {
        return Zval::Null;
    }
    if !need_len(vm, 1, mac.len(), AUTH_BYTES, "SODIUM_CRYPTO_AUTH_BYTES") {
        return Zval::Null;
    }
    Zval::Bool(unsafe {
        crypto_auth_verify(
            mac.as_bytes().as_ptr(),
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            key.as_bytes().as_ptr(),
        ) == 0
    })
}

// ------------------------------------------------------------------ secretbox

fn sodium_crypto_secretbox(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msg = bytes(a, 0);
    let nonce = bytes(a, 1);
    let key = bytes(a, 2);
    if !need_len(
        vm,
        2,
        nonce.len(),
        SECRETBOX_NONCEBYTES,
        "SODIUM_CRYPTO_SECRETBOX_NONCEBYTES",
    ) || !need_len(
        vm,
        3,
        key.len(),
        SECRETBOX_KEYBYTES,
        "SODIUM_CRYPTO_SECRETBOX_KEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut c = vec![0u8; msg.len() + SECRETBOX_MACBYTES];
    if unsafe {
        crypto_secretbox_easy(
            c.as_mut_ptr(),
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            nonce.as_bytes().as_ptr(),
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(c)
}

fn sodium_crypto_secretbox_open(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let c = bytes(a, 0);
    let nonce = bytes(a, 1);
    let key = bytes(a, 2);
    if !need_len(
        vm,
        2,
        nonce.len(),
        SECRETBOX_NONCEBYTES,
        "SODIUM_CRYPTO_SECRETBOX_NONCEBYTES",
    ) || !need_len(
        vm,
        3,
        key.len(),
        SECRETBOX_KEYBYTES,
        "SODIUM_CRYPTO_SECRETBOX_KEYBYTES",
    ) {
        return Zval::Null;
    }
    if c.len() < SECRETBOX_MACBYTES {
        return Zval::Bool(false);
    }
    let mut m = vec![0u8; c.len() - SECRETBOX_MACBYTES];
    if unsafe {
        crypto_secretbox_open_easy(
            m.as_mut_ptr(),
            c.as_bytes().as_ptr(),
            c.len() as u64,
            nonce.as_bytes().as_ptr(),
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return Zval::Bool(false);
    }
    out(m)
}

// ------------------------------------------------------------------------ box

fn sodium_crypto_box_keypair(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut kp = vec![0u8; BOX_KEYPAIRBYTES];
    let (sk, pk) = kp.split_at_mut(BOX_SECRETKEYBYTES);
    if unsafe { crypto_box_keypair(pk.as_mut_ptr(), sk.as_mut_ptr()) } != 0 {
        return fail(vm, "internal error");
    }
    out(kp)
}

fn sodium_crypto_box_seed_keypair(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let seed = bytes(a, 0);
    if !need_len(
        vm,
        1,
        seed.len(),
        BOX_SEEDBYTES,
        "SODIUM_CRYPTO_BOX_SEEDBYTES",
    ) {
        return Zval::Null;
    }
    let mut kp = vec![0u8; BOX_KEYPAIRBYTES];
    let (sk, pk) = kp.split_at_mut(BOX_SECRETKEYBYTES);
    if unsafe {
        crypto_box_seed_keypair(pk.as_mut_ptr(), sk.as_mut_ptr(), seed.as_bytes().as_ptr())
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(kp)
}

fn sodium_crypto_box_keypair_from_secretkey_and_publickey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let sk = bytes(a, 0);
    let pk = bytes(a, 1);
    if !need_len(
        vm,
        1,
        sk.len(),
        BOX_SECRETKEYBYTES,
        "SODIUM_CRYPTO_BOX_SECRETKEYBYTES",
    ) || !need_len(
        vm,
        2,
        pk.len(),
        BOX_PUBLICKEYBYTES,
        "SODIUM_CRYPTO_BOX_PUBLICKEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut kp = Vec::with_capacity(BOX_KEYPAIRBYTES);
    kp.extend_from_slice(sk.as_bytes());
    kp.extend_from_slice(pk.as_bytes());
    out(kp)
}

fn sodium_crypto_box_secretkey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let kp = bytes(a, 0);
    if !need_len(
        vm,
        1,
        kp.len(),
        BOX_KEYPAIRBYTES,
        "SODIUM_CRYPTO_BOX_KEYPAIRBYTES",
    ) {
        return Zval::Null;
    }
    out(keypair_parts(&kp).0.to_vec())
}

fn sodium_crypto_box_publickey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let kp = bytes(a, 0);
    if !need_len(
        vm,
        1,
        kp.len(),
        BOX_KEYPAIRBYTES,
        "SODIUM_CRYPTO_BOX_KEYPAIRBYTES",
    ) {
        return Zval::Null;
    }
    out(keypair_parts(&kp).1.to_vec())
}

fn sodium_crypto_box_publickey_from_secretkey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let sk = bytes(a, 0);
    if !need_len(
        vm,
        1,
        sk.len(),
        BOX_SECRETKEYBYTES,
        "SODIUM_CRYPTO_BOX_SECRETKEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut pk = vec![0u8; BOX_PUBLICKEYBYTES];
    unsafe { crypto_scalarmult_base(pk.as_mut_ptr(), sk.as_bytes().as_ptr()) };
    out(pk)
}

fn sodium_crypto_box(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msg = bytes(a, 0);
    let nonce = bytes(a, 1);
    let kp = bytes(a, 2);
    if !need_len(
        vm,
        2,
        nonce.len(),
        BOX_NONCEBYTES,
        "SODIUM_CRYPTO_BOX_NONCEBYTES",
    ) || !need_len(
        vm,
        3,
        kp.len(),
        BOX_KEYPAIRBYTES,
        "SODIUM_CRYPTO_BOX_KEYPAIRBYTES",
    ) {
        return Zval::Null;
    }
    let (sk, pk) = keypair_parts(&kp);
    let mut c = vec![0u8; msg.len() + BOX_MACBYTES];
    if unsafe {
        crypto_box_easy(
            c.as_mut_ptr(),
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            nonce.as_bytes().as_ptr(),
            pk.as_ptr(),
            sk.as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(c)
}

fn sodium_crypto_box_open(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let c = bytes(a, 0);
    let nonce = bytes(a, 1);
    let kp = bytes(a, 2);
    if !need_len(
        vm,
        2,
        nonce.len(),
        BOX_NONCEBYTES,
        "SODIUM_CRYPTO_BOX_NONCEBYTES",
    ) || !need_len(
        vm,
        3,
        kp.len(),
        BOX_KEYPAIRBYTES,
        "SODIUM_CRYPTO_BOX_KEYPAIRBYTES",
    ) {
        return Zval::Null;
    }
    let (sk, pk) = keypair_parts(&kp);
    if c.len() < BOX_MACBYTES {
        return Zval::Bool(false);
    }
    let mut m = vec![0u8; c.len() - BOX_MACBYTES];
    if unsafe {
        crypto_box_open_easy(
            m.as_mut_ptr(),
            c.as_bytes().as_ptr(),
            c.len() as u64,
            nonce.as_bytes().as_ptr(),
            pk.as_ptr(),
            sk.as_ptr(),
        )
    } != 0
    {
        return Zval::Bool(false);
    }
    out(m)
}

fn sodium_crypto_box_seal(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msg = bytes(a, 0);
    let pk = bytes(a, 1);
    if !need_len(
        vm,
        2,
        pk.len(),
        BOX_PUBLICKEYBYTES,
        "SODIUM_CRYPTO_BOX_PUBLICKEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut c = vec![0u8; msg.len() + BOX_SEALBYTES];
    if unsafe {
        crypto_box_seal(
            c.as_mut_ptr(),
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            pk.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(c)
}

fn sodium_crypto_box_seal_open(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let c = bytes(a, 0);
    let kp = bytes(a, 1);
    if !need_len(
        vm,
        2,
        kp.len(),
        BOX_KEYPAIRBYTES,
        "SODIUM_CRYPTO_BOX_KEYPAIRBYTES",
    ) {
        return Zval::Null;
    }
    let (sk, pk) = keypair_parts(&kp);
    if c.len() < BOX_SEALBYTES {
        return Zval::Bool(false);
    }
    let mut m = vec![0u8; c.len() - BOX_SEALBYTES];
    if unsafe {
        crypto_box_seal_open(
            m.as_mut_ptr(),
            c.as_bytes().as_ptr(),
            c.len() as u64,
            pk.as_ptr(),
            sk.as_ptr(),
        )
    } != 0
    {
        return Zval::Bool(false);
    }
    out(m)
}

// ----------------------------------------------------------------------- sign

fn sodium_crypto_sign_keypair(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut kp = vec![0u8; SIGN_KEYPAIRBYTES];
    let (sk, pk) = kp.split_at_mut(SIGN_SECRETKEYBYTES);
    if unsafe { crypto_sign_keypair(pk.as_mut_ptr(), sk.as_mut_ptr()) } != 0 {
        return fail(vm, "internal error");
    }
    out(kp)
}

fn sodium_crypto_sign_seed_keypair(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let seed = bytes(a, 0);
    if !need_len(
        vm,
        1,
        seed.len(),
        SIGN_SEEDBYTES,
        "SODIUM_CRYPTO_SIGN_SEEDBYTES",
    ) {
        return Zval::Null;
    }
    let mut kp = vec![0u8; SIGN_KEYPAIRBYTES];
    let (sk, pk) = kp.split_at_mut(SIGN_SECRETKEYBYTES);
    if unsafe {
        crypto_sign_seed_keypair(pk.as_mut_ptr(), sk.as_mut_ptr(), seed.as_bytes().as_ptr())
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(kp)
}

fn sodium_crypto_sign_keypair_from_secretkey_and_publickey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let sk = bytes(a, 0);
    let pk = bytes(a, 1);
    if !need_len(
        vm,
        1,
        sk.len(),
        SIGN_SECRETKEYBYTES,
        "SODIUM_CRYPTO_SIGN_SECRETKEYBYTES",
    ) || !need_len(
        vm,
        2,
        pk.len(),
        SIGN_PUBLICKEYBYTES,
        "SODIUM_CRYPTO_SIGN_PUBLICKEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut kp = Vec::with_capacity(SIGN_KEYPAIRBYTES);
    kp.extend_from_slice(sk.as_bytes());
    kp.extend_from_slice(pk.as_bytes());
    out(kp)
}

fn sodium_crypto_sign_publickey_from_secretkey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let sk = bytes(a, 0);
    if !need_len(
        vm,
        1,
        sk.len(),
        SIGN_SECRETKEYBYTES,
        "SODIUM_CRYPTO_SIGN_SECRETKEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut pk = vec![0u8; SIGN_PUBLICKEYBYTES];
    if unsafe { crypto_sign_ed25519_sk_to_pk(pk.as_mut_ptr(), sk.as_bytes().as_ptr()) } != 0 {
        return fail(vm, "internal error");
    }
    out(pk)
}

fn sodium_crypto_sign_secretkey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let kp = bytes(a, 0);
    if !need_len(
        vm,
        1,
        kp.len(),
        SIGN_KEYPAIRBYTES,
        "SODIUM_CRYPTO_SIGN_KEYPAIRBYTES",
    ) {
        return Zval::Null;
    }
    out(kp.as_bytes()[..SIGN_SECRETKEYBYTES].to_vec())
}

fn sodium_crypto_sign_publickey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let kp = bytes(a, 0);
    if !need_len(
        vm,
        1,
        kp.len(),
        SIGN_KEYPAIRBYTES,
        "SODIUM_CRYPTO_SIGN_KEYPAIRBYTES",
    ) {
        return Zval::Null;
    }
    out(kp.as_bytes()[SIGN_SECRETKEYBYTES..].to_vec())
}

fn sodium_crypto_sign(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msg = bytes(a, 0);
    let sk = bytes(a, 1);
    if !need_len(
        vm,
        2,
        sk.len(),
        SIGN_SECRETKEYBYTES,
        "SODIUM_CRYPTO_SIGN_SECRETKEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut sm = vec![0u8; msg.len() + SIGN_BYTES];
    let mut smlen = 0u64;
    if unsafe {
        crypto_sign(
            sm.as_mut_ptr(),
            &mut smlen,
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            sk.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    sm.truncate(smlen as usize);
    out(sm)
}

fn sodium_crypto_sign_open(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let sm = bytes(a, 0);
    let pk = bytes(a, 1);
    if !need_len(
        vm,
        2,
        pk.len(),
        SIGN_PUBLICKEYBYTES,
        "SODIUM_CRYPTO_SIGN_PUBLICKEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut m = vec![0u8; sm.len()];
    let mut mlen = 0u64;
    if unsafe {
        crypto_sign_open(
            m.as_mut_ptr(),
            &mut mlen,
            sm.as_bytes().as_ptr(),
            sm.len() as u64,
            pk.as_bytes().as_ptr(),
        )
    } != 0
    {
        return Zval::Bool(false);
    }
    m.truncate(mlen as usize);
    out(m)
}

fn sodium_crypto_sign_detached(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msg = bytes(a, 0);
    let sk = bytes(a, 1);
    if !need_len(
        vm,
        2,
        sk.len(),
        SIGN_SECRETKEYBYTES,
        "SODIUM_CRYPTO_SIGN_SECRETKEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut sig = vec![0u8; SIGN_BYTES];
    let mut siglen = 0u64;
    if unsafe {
        crypto_sign_detached(
            sig.as_mut_ptr(),
            &mut siglen,
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            sk.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "signature creation failed");
    }
    if siglen == 0 || siglen > SIGN_BYTES as u64 {
        return fail(vm, "signature has a bogus size");
    }
    sig.truncate(siglen as usize);
    out(sig)
}

fn sodium_crypto_sign_verify_detached(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let sig = bytes(a, 0);
    let msg = bytes(a, 1);
    let pk = bytes(a, 2);
    if !need_len(vm, 1, sig.len(), SIGN_BYTES, "SODIUM_CRYPTO_SIGN_BYTES")
        || !need_len(
            vm,
            3,
            pk.len(),
            SIGN_PUBLICKEYBYTES,
            "SODIUM_CRYPTO_SIGN_PUBLICKEYBYTES",
        )
    {
        return Zval::Null;
    }
    Zval::Bool(unsafe {
        crypto_sign_verify_detached(
            sig.as_bytes().as_ptr(),
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            pk.as_bytes().as_ptr(),
        ) == 0
    })
}

fn sodium_crypto_sign_ed25519_sk_to_curve25519(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let sk = bytes(a, 0);
    if !need_len(
        vm,
        1,
        sk.len(),
        SIGN_SECRETKEYBYTES,
        "SODIUM_CRYPTO_SIGN_SECRETKEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut ecdh = vec![0u8; BOX_SECRETKEYBYTES];
    if unsafe { crypto_sign_ed25519_sk_to_curve25519(ecdh.as_mut_ptr(), sk.as_bytes().as_ptr()) }
        != 0
    {
        return fail(vm, "conversion failed");
    }
    out(ecdh)
}

fn sodium_crypto_sign_ed25519_pk_to_curve25519(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let pk = bytes(a, 0);
    if !need_len(
        vm,
        1,
        pk.len(),
        SIGN_PUBLICKEYBYTES,
        "SODIUM_CRYPTO_SIGN_PUBLICKEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut ecdh = vec![0u8; SIGN_PUBLICKEYBYTES];
    if unsafe { crypto_sign_ed25519_pk_to_curve25519(ecdh.as_mut_ptr(), pk.as_bytes().as_ptr()) }
        != 0
    {
        return fail(vm, "conversion failed");
    }
    out(ecdh)
}

// --------------------------------------------------------------------- stream

fn sodium_crypto_stream(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let len = zval_long(&arg(a, 0));
    let nonce = bytes(a, 1);
    let key = bytes(a, 2);
    if len <= 0 {
        return arg_fail(vm, 1, "must be greater than 0");
    }
    if !need_len(
        vm,
        2,
        nonce.len(),
        STREAM_NONCEBYTES,
        "SODIUM_CRYPTO_STREAM_NONCEBYTES",
    ) || !need_len(
        vm,
        3,
        key.len(),
        STREAM_KEYBYTES,
        "SODIUM_CRYPTO_STREAM_KEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut c = vec![0u8; len as usize];
    if unsafe {
        crypto_stream(
            c.as_mut_ptr(),
            len as u64,
            nonce.as_bytes().as_ptr(),
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(c)
}

fn sodium_crypto_stream_xor(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msg = bytes(a, 0);
    let nonce = bytes(a, 1);
    let key = bytes(a, 2);
    if !need_len(
        vm,
        2,
        nonce.len(),
        STREAM_NONCEBYTES,
        "SODIUM_CRYPTO_STREAM_NONCEBYTES",
    ) || !need_len(
        vm,
        3,
        key.len(),
        STREAM_KEYBYTES,
        "SODIUM_CRYPTO_STREAM_KEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut c = vec![0u8; msg.len()];
    if unsafe {
        crypto_stream_xor(
            c.as_mut_ptr(),
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            nonce.as_bytes().as_ptr(),
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(c)
}

fn sodium_crypto_stream_xchacha20(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let len = zval_long(&arg(a, 0));
    let nonce = bytes(a, 1);
    let key = bytes(a, 2);
    if len <= 0 {
        return arg_fail(vm, 1, "must be greater than 0");
    }
    if !need_len(
        vm,
        2,
        nonce.len(),
        STREAM_XCHACHA_NONCEBYTES,
        "SODIUM_CRYPTO_STREAM_XCHACHA20_NONCEBYTES",
    ) || !need_len(
        vm,
        3,
        key.len(),
        STREAM_XCHACHA_KEYBYTES,
        "SODIUM_CRYPTO_STREAM_XCHACHA20_KEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut c = vec![0u8; len as usize];
    if unsafe {
        crypto_stream_xchacha20(
            c.as_mut_ptr(),
            len as u64,
            nonce.as_bytes().as_ptr(),
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(c)
}

fn sodium_crypto_stream_xchacha20_xor(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msg = bytes(a, 0);
    let nonce = bytes(a, 1);
    let key = bytes(a, 2);
    if !need_len(
        vm,
        2,
        nonce.len(),
        STREAM_XCHACHA_NONCEBYTES,
        "SODIUM_CRYPTO_STREAM_XCHACHA20_NONCEBYTES",
    ) || !need_len(
        vm,
        3,
        key.len(),
        STREAM_XCHACHA_KEYBYTES,
        "SODIUM_CRYPTO_STREAM_XCHACHA20_KEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut c = vec![0u8; msg.len()];
    if unsafe {
        crypto_stream_xchacha20_xor(
            c.as_mut_ptr(),
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            nonce.as_bytes().as_ptr(),
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(c)
}

fn sodium_crypto_stream_xchacha20_xor_ic(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msg = bytes(a, 0);
    let nonce = bytes(a, 1);
    let ic = zval_long(&arg(a, 2));
    let key = bytes(a, 3);
    if !need_len(
        vm,
        2,
        nonce.len(),
        STREAM_XCHACHA_NONCEBYTES,
        "SODIUM_CRYPTO_STREAM_XCHACHA20_NONCEBYTES",
    ) || !need_len(
        vm,
        3,
        key.len(),
        STREAM_XCHACHA_KEYBYTES,
        "SODIUM_CRYPTO_STREAM_XCHACHA20_KEYBYTES",
    ) {
        return Zval::Null;
    }
    let mut c = vec![0u8; msg.len()];
    if unsafe {
        crypto_stream_xchacha20_xor_ic(
            c.as_mut_ptr(),
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            nonce.as_bytes().as_ptr(),
            ic as u64,
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(c)
}

// --------------------------------------------------------------------- pwhash

fn sodium_crypto_pwhash(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let hash_len = zval_long(&arg(a, 0));
    let passwd = bytes(a, 1);
    let salt = bytes(a, 2);
    let opslimit = zval_long(&arg(a, 3));
    let memlimit = zval_long(&arg(a, 4));
    let alg = if super::has_arg(a, 5) {
        zval_long(&arg(a, 5))
    } else {
        PWHASH_ALG_ARGON2ID13
    };
    if hash_len <= 0 {
        return arg_fail(vm, 1, "must be greater than 0");
    }
    if hash_len >= 0xffffffff {
        return arg_fail(vm, 1, "is too large");
    }
    if passwd.len() as u64 >= 0xffffffff {
        return arg_fail(vm, 2, "is too long");
    }
    if opslimit <= 0 {
        return arg_fail(vm, 4, "must be greater than 0");
    }
    if memlimit <= 0 {
        return arg_fail(vm, 5, "must be greater than 0");
    }
    if alg != PWHASH_ALG_ARGON2I13 && alg != PWHASH_ALG_ARGON2ID13 {
        return fail(vm, "unsupported password hashing algorithm");
    }
    if passwd.is_empty() {
        vm.warn("empty password");
    }
    if !need_len(
        vm,
        3,
        salt.len(),
        PWHASH_SALTBYTES,
        "SODIUM_CRYPTO_PWHASH_SALTBYTES",
    ) {
        return Zval::Null;
    }
    if opslimit < PWHASH_OPSLIMIT_MIN {
        return arg_fail(
            vm,
            4,
            &format!("must be greater than or equal to {PWHASH_OPSLIMIT_MIN}"),
        );
    }
    if memlimit < PWHASH_MEMLIMIT_MIN {
        return arg_fail(
            vm,
            5,
            &format!("must be greater than or equal to {PWHASH_MEMLIMIT_MIN}"),
        );
    }
    let mut h = vec![0u8; hash_len as usize];
    if unsafe {
        crypto_pwhash(
            h.as_mut_ptr(),
            hash_len as u64,
            passwd.as_bytes().as_ptr(),
            passwd.len() as u64,
            salt.as_bytes().as_ptr(),
            opslimit as u64,
            memlimit as usize,
            alg as i32,
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(h)
}

fn sodium_crypto_pwhash_str(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let passwd = bytes(a, 0);
    let opslimit = zval_long(&arg(a, 1));
    let memlimit = zval_long(&arg(a, 2));
    if opslimit <= 0 {
        return arg_fail(vm, 2, "must be greater than 0");
    }
    if memlimit <= 0 {
        return arg_fail(vm, 3, "must be greater than 0");
    }
    if passwd.len() as u64 >= 0xffffffff {
        return arg_fail(vm, 1, "is too long");
    }
    if passwd.is_empty() {
        vm.warn("empty password");
    }
    if opslimit < PWHASH_OPSLIMIT_MIN {
        return arg_fail(
            vm,
            2,
            &format!("must be greater than or equal to {PWHASH_OPSLIMIT_MIN}"),
        );
    }
    if memlimit < PWHASH_MEMLIMIT_MIN {
        return arg_fail(
            vm,
            3,
            &format!("must be greater than or equal to {PWHASH_MEMLIMIT_MIN}"),
        );
    }
    let mut h = vec![0u8; PWHASH_STRBYTES];
    if unsafe {
        crypto_pwhash_str(
            h.as_mut_ptr(),
            passwd.as_bytes().as_ptr(),
            passwd.len() as u64,
            opslimit as u64,
            memlimit as usize,
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(trunc_nul(h))
}

fn sodium_crypto_pwhash_str_verify(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let hash = bytes(a, 0);
    let passwd = bytes(a, 1);
    if passwd.len() as u64 >= 0xffffffff {
        return arg_fail(vm, 2, "is too long");
    }
    if passwd.is_empty() {
        vm.warn("empty password");
    }
    let mut hash_c = hash.as_bytes().to_vec();
    hash_c.push(0);
    Zval::Bool(unsafe {
        crypto_pwhash_str_verify(
            hash_c.as_ptr(),
            passwd.as_bytes().as_ptr(),
            passwd.len() as u64,
        ) == 0
    })
}

fn sodium_crypto_pwhash_str_needs_rehash(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _ = vm;
    let hash = bytes(a, 0);
    let opslimit = zval_long(&arg(a, 1));
    let memlimit = zval_long(&arg(a, 2));
    let mut hash_c = hash.as_bytes().to_vec();
    hash_c.push(0);
    Zval::Bool(unsafe {
        crypto_pwhash_str_needs_rehash(hash_c.as_ptr(), opslimit as u64, memlimit as usize) != 0
    })
}

fn sodium_crypto_pwhash_scryptsalsa208sha256(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let hash_len = zval_long(&arg(a, 0));
    let passwd = bytes(a, 1);
    let salt = bytes(a, 2);
    let opslimit = zval_long(&arg(a, 3));
    let memlimit = zval_long(&arg(a, 4));
    if hash_len <= 0 || hash_len as u64 > 0x1fffffffe0 {
        return arg_fail(vm, 1, "must be greater than 0");
    }
    if opslimit <= 0 {
        return arg_fail(vm, 4, "must be greater than 0");
    }
    if memlimit <= 0 {
        return arg_fail(vm, 5, "must be greater than 0");
    }
    if passwd.is_empty() {
        vm.warn("empty password");
    }
    if !need_len(
        vm,
        3,
        salt.len(),
        SCRYPT_SALTBYTES,
        "SODIUM_CRYPTO_PWHASH_SCRYPTSALSA208SHA256_SALTBYTES",
    ) {
        return Zval::Null;
    }
    if opslimit < SCRYPT_OPSLIMIT_INTERACTIVE {
        return arg_fail(
            vm,
            4,
            &format!("must be greater than or equal to {SCRYPT_OPSLIMIT_INTERACTIVE}"),
        );
    }
    if memlimit < SCRYPT_MEMLIMIT_INTERACTIVE {
        return arg_fail(
            vm,
            5,
            &format!("must be greater than or equal to {SCRYPT_MEMLIMIT_INTERACTIVE}"),
        );
    }
    let mut h = vec![0u8; hash_len as usize];
    if unsafe {
        crypto_pwhash_scryptsalsa208sha256(
            h.as_mut_ptr(),
            hash_len as u64,
            passwd.as_bytes().as_ptr(),
            passwd.len() as u64,
            salt.as_bytes().as_ptr(),
            opslimit as u64,
            memlimit as usize,
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(h)
}

fn sodium_crypto_pwhash_scryptsalsa208sha256_str(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let passwd = bytes(a, 0);
    let opslimit = zval_long(&arg(a, 1));
    let memlimit = zval_long(&arg(a, 2));
    if opslimit <= 0 {
        return arg_fail(vm, 2, "must be greater than 0");
    }
    if memlimit <= 0 {
        return arg_fail(vm, 3, "must be greater than 0");
    }
    if passwd.is_empty() {
        vm.warn("empty password");
    }
    if opslimit < SCRYPT_OPSLIMIT_INTERACTIVE {
        return arg_fail(
            vm,
            2,
            &format!("must be greater than or equal to {SCRYPT_OPSLIMIT_INTERACTIVE}"),
        );
    }
    if memlimit < SCRYPT_MEMLIMIT_INTERACTIVE {
        return arg_fail(
            vm,
            3,
            &format!("must be greater than or equal to {SCRYPT_MEMLIMIT_INTERACTIVE}"),
        );
    }
    let mut h = vec![0u8; SCRYPT_STRBYTES];
    if unsafe {
        crypto_pwhash_scryptsalsa208sha256_str(
            h.as_mut_ptr(),
            passwd.as_bytes().as_ptr(),
            passwd.len() as u64,
            opslimit as u64,
            memlimit as usize,
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    h.truncate(SCRYPT_STRBYTES - 1);
    out(h)
}

fn sodium_crypto_pwhash_scryptsalsa208sha256_str_verify(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let hash = bytes(a, 0);
    let passwd = bytes(a, 1);
    if passwd.is_empty() {
        vm.warn("empty password");
    }
    if hash.len() != SCRYPT_STRBYTES - 1 {
        vm.warn("wrong size for the hashed password");
        return Zval::Bool(false);
    }
    let mut hash_c = hash.as_bytes().to_vec();
    hash_c.push(0);
    Zval::Bool(unsafe {
        crypto_pwhash_scryptsalsa208sha256_str_verify(
            hash_c.as_ptr(),
            passwd.as_bytes().as_ptr(),
            passwd.len() as u64,
        ) == 0
    })
}

// ----------------------------------------------------------------------- aead

type AeadEncryptFn = unsafe extern "C" fn(
    c: *mut u8,
    clen_p: *mut u64,
    m: *const u8,
    mlen: u64,
    ad: *const u8,
    adlen: u64,
    nsec: *const u8,
    npub: *const u8,
    k: *const u8,
) -> i32;

type AeadDecryptFn = unsafe extern "C" fn(
    m: *mut u8,
    mlen_p: *mut u64,
    nsec: *mut u8,
    c: *const u8,
    clen: u64,
    ad: *const u8,
    adlen: u64,
    npub: *const u8,
    k: *const u8,
) -> i32;

unsafe extern "C" {
    fn crypto_aead_aes256gcm_encrypt(
        c: *mut u8,
        clen_p: *mut u64,
        m: *const u8,
        mlen: u64,
        ad: *const u8,
        adlen: u64,
        nsec: *const u8,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_aead_aes256gcm_decrypt(
        m: *mut u8,
        mlen_p: *mut u64,
        nsec: *mut u8,
        c: *const u8,
        clen: u64,
        ad: *const u8,
        adlen: u64,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_aead_aegis128l_encrypt(
        c: *mut u8,
        clen_p: *mut u64,
        m: *const u8,
        mlen: u64,
        ad: *const u8,
        adlen: u64,
        nsec: *const u8,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_aead_aegis128l_decrypt(
        m: *mut u8,
        mlen_p: *mut u64,
        nsec: *mut u8,
        c: *const u8,
        clen: u64,
        ad: *const u8,
        adlen: u64,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_aead_aegis256_encrypt(
        c: *mut u8,
        clen_p: *mut u64,
        m: *const u8,
        mlen: u64,
        ad: *const u8,
        adlen: u64,
        nsec: *const u8,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_aead_aegis256_decrypt(
        m: *mut u8,
        mlen_p: *mut u64,
        nsec: *mut u8,
        c: *const u8,
        clen: u64,
        ad: *const u8,
        adlen: u64,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_aead_chacha20poly1305_encrypt(
        c: *mut u8,
        clen_p: *mut u64,
        m: *const u8,
        mlen: u64,
        ad: *const u8,
        adlen: u64,
        nsec: *const u8,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_aead_chacha20poly1305_decrypt(
        m: *mut u8,
        mlen_p: *mut u64,
        nsec: *mut u8,
        c: *const u8,
        clen: u64,
        ad: *const u8,
        adlen: u64,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_aead_chacha20poly1305_ietf_encrypt(
        c: *mut u8,
        clen_p: *mut u64,
        m: *const u8,
        mlen: u64,
        ad: *const u8,
        adlen: u64,
        nsec: *const u8,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_aead_chacha20poly1305_ietf_decrypt(
        m: *mut u8,
        mlen_p: *mut u64,
        nsec: *mut u8,
        c: *const u8,
        clen: u64,
        ad: *const u8,
        adlen: u64,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_aead_xchacha20poly1305_ietf_encrypt(
        c: *mut u8,
        clen_p: *mut u64,
        m: *const u8,
        mlen: u64,
        ad: *const u8,
        adlen: u64,
        nsec: *const u8,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
    fn crypto_aead_xchacha20poly1305_ietf_decrypt(
        m: *mut u8,
        mlen_p: *mut u64,
        nsec: *mut u8,
        c: *const u8,
        clen: u64,
        ad: *const u8,
        adlen: u64,
        npub: *const u8,
        k: *const u8,
    ) -> i32;
}

enum LongCheck {
    Arg(usize, u64),
    Message(u64),
    Overflow(u64),
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep the PHP AEAD operands and variant choices explicit"
)]
fn aead_encrypt(
    vm: &mut Vm,
    a: &mut CallArgs,
    npub_len: usize,
    key_len: usize,
    abytes: usize,
    npub_name: &str,
    key_name: &str,
    too_long: Option<(u64, &str)>,
    f: AeadEncryptFn,
) -> Zval {
    let m = bytes(a, 0);
    let ad = bytes(a, 1);
    let npub = bytes(a, 2);
    let key = bytes(a, 3);
    if !need_len(vm, 3, npub.len(), npub_len, npub_name)
        || !need_len(vm, 4, key.len(), key_len, key_name)
    {
        return Zval::Null;
    }
    if let Some((max, msg)) = too_long
        && m.len() as u64 > max
    {
        return fail(vm, msg);
    }
    let mut c = vec![0u8; m.len() + abytes];
    let mut clen = 0u64;
    if unsafe {
        f(
            c.as_mut_ptr(),
            &mut clen,
            m.as_bytes().as_ptr(),
            m.len() as u64,
            ad.as_bytes().as_ptr(),
            ad.len() as u64,
            std::ptr::null(),
            npub.as_bytes().as_ptr(),
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    c.truncate(clen as usize);
    out(c)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep the PHP AEAD operands and variant choices explicit"
)]
fn aead_decrypt(
    vm: &mut Vm,
    a: &mut CallArgs,
    npub_len: usize,
    key_len: usize,
    abytes: usize,
    npub_name: &str,
    key_name: &str,
    long: Option<LongCheck>,
    f: AeadDecryptFn,
) -> Zval {
    let c = bytes(a, 0);
    let ad = bytes(a, 1);
    let npub = bytes(a, 2);
    let key = bytes(a, 3);
    if !need_len(vm, 3, npub.len(), npub_len, npub_name)
        || !need_len(vm, 4, key.len(), key_len, key_name)
    {
        return Zval::Null;
    }
    if c.len() < abytes {
        return Zval::Bool(false);
    }
    if let Some(check) = long {
        let body = (c.len() - abytes) as u64;
        match check {
            LongCheck::Arg(argno, max) if body > max => return arg_fail(vm, argno, "is too long"),
            LongCheck::Message(max) if body > max => {
                return fail(vm, "message too long for a single key");
            }
            LongCheck::Overflow(max) if body > max => return fail(vm, "arithmetic overflow"),
            _ => {}
        }
    }
    let mut m = vec![0u8; c.len()];
    let mut mlen = 0u64;
    if unsafe {
        f(
            m.as_mut_ptr(),
            &mut mlen,
            std::ptr::null_mut(),
            c.as_bytes().as_ptr(),
            c.len() as u64,
            ad.as_bytes().as_ptr(),
            ad.len() as u64,
            npub.as_bytes().as_ptr(),
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return Zval::Bool(false);
    }
    m.truncate(mlen as usize);
    out(m)
}

fn sodium_crypto_aead_aes256gcm_is_available(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Bool(unsafe { crypto_aead_aes256gcm_is_available() != 0 })
}

fn sodium_crypto_aead_aes256gcm_encrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_encrypt(
        vm,
        a,
        AEAD_AES256GCM_NPUBBYTES,
        AEAD_AES256GCM_KEYBYTES,
        AEAD_AES256GCM_ABYTES,
        "SODIUM_CRYPTO_AEAD_AES256GCM_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_AES256GCM_KEYBYTES",
        Some((
            16 * ((1 << 32) - 2) - 16,
            "message too long for a single key",
        )),
        crypto_aead_aes256gcm_encrypt,
    )
}

fn sodium_crypto_aead_aes256gcm_decrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_decrypt(
        vm,
        a,
        AEAD_AES256GCM_NPUBBYTES,
        AEAD_AES256GCM_KEYBYTES,
        AEAD_AES256GCM_ABYTES,
        "SODIUM_CRYPTO_AEAD_AES256GCM_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_AES256GCM_KEYBYTES",
        Some(LongCheck::Arg(1, 16 * ((1 << 32) - 2))),
        crypto_aead_aes256gcm_decrypt,
    )
}

fn sodium_crypto_aead_aes256gcm_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, AEAD_AES256GCM_KEYBYTES)
}

fn sodium_crypto_aead_aegis128l_encrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_encrypt(
        vm,
        a,
        AEAD_AEGIS128L_NPUBBYTES,
        AEAD_AEGIS128L_KEYBYTES,
        AEAD_AEGIS128L_ABYTES,
        "SODIUM_CRYPTO_AEAD_AEGIS128L_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_AEGIS128L_KEYBYTES",
        None,
        crypto_aead_aegis128l_encrypt,
    )
}

fn sodium_crypto_aead_aegis128l_decrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_decrypt(
        vm,
        a,
        AEAD_AEGIS128L_NPUBBYTES,
        AEAD_AEGIS128L_KEYBYTES,
        AEAD_AEGIS128L_ABYTES,
        "SODIUM_CRYPTO_AEAD_AEGIS128L_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_AEGIS128L_KEYBYTES",
        None,
        crypto_aead_aegis128l_decrypt,
    )
}

fn sodium_crypto_aead_aegis128l_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let _ = vm;
    let mut k = vec![0u8; AEAD_AEGIS128L_KEYBYTES];
    unsafe { crypto_aead_aegis128l_keygen(k.as_mut_ptr()) };
    out(k)
}

fn sodium_crypto_aead_aegis256_encrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_encrypt(
        vm,
        a,
        AEAD_AEGIS256_NPUBBYTES,
        AEAD_AEGIS256_KEYBYTES,
        AEAD_AEGIS256_ABYTES,
        "SODIUM_CRYPTO_AEAD_AEGIS256_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_AEGIS256_KEYBYTES",
        None,
        crypto_aead_aegis256_encrypt,
    )
}

fn sodium_crypto_aead_aegis256_decrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_decrypt(
        vm,
        a,
        AEAD_AEGIS256_NPUBBYTES,
        AEAD_AEGIS256_KEYBYTES,
        AEAD_AEGIS256_ABYTES,
        "SODIUM_CRYPTO_AEAD_AEGIS256_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_AEGIS256_KEYBYTES",
        None,
        crypto_aead_aegis256_decrypt,
    )
}

fn sodium_crypto_aead_aegis256_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let _ = vm;
    let mut k = vec![0u8; AEAD_AEGIS256_KEYBYTES];
    unsafe { crypto_aead_aegis256_keygen(k.as_mut_ptr()) };
    out(k)
}

fn sodium_crypto_aead_chacha20poly1305_encrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_encrypt(
        vm,
        a,
        AEAD_CHACHA_NPUBBYTES,
        AEAD_CHACHA_KEYBYTES,
        AEAD_CHACHA_ABYTES,
        "SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_KEYBYTES",
        None,
        crypto_aead_chacha20poly1305_encrypt,
    )
}

fn sodium_crypto_aead_chacha20poly1305_decrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_decrypt(
        vm,
        a,
        AEAD_CHACHA_NPUBBYTES,
        AEAD_CHACHA_KEYBYTES,
        AEAD_CHACHA_ABYTES,
        "SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_KEYBYTES",
        None,
        crypto_aead_chacha20poly1305_decrypt,
    )
}

fn sodium_crypto_aead_chacha20poly1305_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, AEAD_CHACHA_KEYBYTES)
}

fn sodium_crypto_aead_chacha20poly1305_ietf_encrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_encrypt(
        vm,
        a,
        AEAD_CHACHA_IETF_NPUBBYTES,
        AEAD_CHACHA_IETF_KEYBYTES,
        AEAD_CHACHA_IETF_ABYTES,
        "SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_IETF_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_IETF_KEYBYTES",
        Some((AEAD_CHACHA_IETF_MAX, "message too long for a single key")),
        crypto_aead_chacha20poly1305_ietf_encrypt,
    )
}

fn sodium_crypto_aead_chacha20poly1305_ietf_decrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_decrypt(
        vm,
        a,
        AEAD_CHACHA_IETF_NPUBBYTES,
        AEAD_CHACHA_IETF_KEYBYTES,
        AEAD_CHACHA_IETF_ABYTES,
        "SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_IETF_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_CHACHA20POLY1305_IETF_KEYBYTES",
        Some(LongCheck::Message(AEAD_CHACHA_IETF_MAX)),
        crypto_aead_chacha20poly1305_ietf_decrypt,
    )
}

fn sodium_crypto_aead_chacha20poly1305_ietf_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, AEAD_CHACHA_IETF_KEYBYTES)
}

fn sodium_crypto_aead_xchacha20poly1305_ietf_encrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_encrypt(
        vm,
        a,
        AEAD_XCHACHA_NPUBBYTES,
        AEAD_XCHACHA_KEYBYTES,
        AEAD_XCHACHA_ABYTES,
        "SODIUM_CRYPTO_AEAD_XCHACHA20POLY1305_IETF_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_XCHACHA20POLY1305_IETF_KEYBYTES",
        None,
        crypto_aead_xchacha20poly1305_ietf_encrypt,
    )
}

fn sodium_crypto_aead_xchacha20poly1305_ietf_decrypt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    aead_decrypt(
        vm,
        a,
        AEAD_XCHACHA_NPUBBYTES,
        AEAD_XCHACHA_KEYBYTES,
        AEAD_XCHACHA_ABYTES,
        "SODIUM_CRYPTO_AEAD_XCHACHA20POLY1305_IETF_NPUBBYTES",
        "SODIUM_CRYPTO_AEAD_XCHACHA20POLY1305_IETF_KEYBYTES",
        Some(LongCheck::Overflow(AEAD_CHACHA_IETF_MAX)),
        crypto_aead_xchacha20poly1305_ietf_decrypt,
    )
}

fn sodium_crypto_aead_xchacha20poly1305_ietf_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, AEAD_XCHACHA_KEYBYTES)
}

// ------------------------------------------------------------------------ kx

fn sodium_crypto_kx_seed_keypair(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let seed = bytes(a, 0);
    if !need_len(
        vm,
        1,
        seed.len(),
        KX_SEEDBYTES,
        "SODIUM_CRYPTO_KX_SEEDBYTES",
    ) {
        return Zval::Null;
    }
    let mut kp = vec![0u8; KX_KEYPAIRBYTES];
    let (sk, pk) = kp.split_at_mut(KX_SECRETKEYBYTES);
    if unsafe {
        crypto_generichash(
            sk.as_mut_ptr(),
            KX_SECRETKEYBYTES,
            seed.as_bytes().as_ptr(),
            KX_SEEDBYTES as u64,
            std::ptr::null(),
            0,
        )
    } != 0
        || unsafe { crypto_scalarmult_base(pk.as_mut_ptr(), sk.as_ptr()) } != 0
    {
        return fail(vm, "internal error");
    }
    out(kp)
}

fn sodium_crypto_kx_keypair(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut kp = vec![0u8; KX_KEYPAIRBYTES];
    let (sk, pk) = kp.split_at_mut(KX_SECRETKEYBYTES);
    unsafe { randombytes_buf(sk.as_mut_ptr().cast(), KX_SECRETKEYBYTES) };
    if unsafe { crypto_scalarmult_base(pk.as_mut_ptr(), sk.as_ptr()) } != 0 {
        return fail(vm, "internal error");
    }
    out(kp)
}

fn sodium_crypto_kx_secretkey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let kp = bytes(a, 0);
    if !need_len(
        vm,
        1,
        kp.len(),
        KX_KEYPAIRBYTES,
        "SODIUM_CRYPTO_KX_KEYPAIRBYTES",
    ) {
        return Zval::Null;
    }
    out(kp.as_bytes()[..KX_SECRETKEYBYTES].to_vec())
}

fn sodium_crypto_kx_publickey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let kp = bytes(a, 0);
    if !need_len(
        vm,
        1,
        kp.len(),
        KX_KEYPAIRBYTES,
        "SODIUM_CRYPTO_KX_KEYPAIRBYTES",
    ) {
        return Zval::Null;
    }
    out(kp.as_bytes()[KX_SECRETKEYBYTES..].to_vec())
}

fn kx_session_keys(vm: &mut Vm, a: &mut CallArgs, client: bool) -> Zval {
    let kp = bytes(a, 0);
    let peer_pk = bytes(a, 1);
    if !need_len(
        vm,
        1,
        kp.len(),
        KX_KEYPAIRBYTES,
        "SODIUM_CRYPTO_KX_KEYPAIRBYTES",
    ) || !need_len(
        vm,
        2,
        peer_pk.len(),
        KX_PUBLICKEYBYTES,
        "SODIUM_CRYPTO_KX_PUBLICKEYBYTES",
    ) {
        return Zval::Null;
    }
    let sk = &kp.as_bytes()[..KX_SECRETKEYBYTES];
    let own_pk = &kp.as_bytes()[KX_SECRETKEYBYTES..];
    let mut q = [0u8; SCALARMULT_BYTES];
    if unsafe { crypto_scalarmult(q.as_mut_ptr(), sk.as_ptr(), peer_pk.as_bytes().as_ptr()) } != 0 {
        return fail(vm, "internal error");
    }
    // client: (q, client_pk, server_pk); server hashes the same pair order
    let (client_pk, server_pk) = if client {
        (own_pk, peer_pk.as_bytes())
    } else {
        (peer_pk.as_bytes(), own_pk)
    };
    let mut session = [0u8; 2 * KX_SESSIONKEYBYTES];
    let mut buf = state_buf(unsafe { crypto_generichash_statebytes() });
    unsafe {
        crypto_generichash_init(buf.as_mut_ptr().cast(), std::ptr::null(), 0, session.len());
        crypto_generichash_update(buf.as_mut_ptr().cast(), q.as_ptr(), q.len() as u64);
        crypto_generichash_update(
            buf.as_mut_ptr().cast(),
            client_pk.as_ptr(),
            KX_PUBLICKEYBYTES as u64,
        );
        crypto_generichash_update(
            buf.as_mut_ptr().cast(),
            server_pk.as_ptr(),
            KX_PUBLICKEYBYTES as u64,
        );
        crypto_generichash_final(buf.as_mut_ptr().cast(), session.as_mut_ptr(), session.len());
    }
    let mut arr = ZArray::new();
    if client {
        arr.push(Zval::from(&session[..KX_SESSIONKEYBYTES]));
        arr.push(Zval::from(&session[KX_SESSIONKEYBYTES..]));
    } else {
        arr.push(Zval::from(&session[KX_SESSIONKEYBYTES..]));
        arr.push(Zval::from(&session[..KX_SESSIONKEYBYTES]));
    }
    Zval::arr(arr)
}

fn sodium_crypto_kx_client_session_keys(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    kx_session_keys(vm, a, true)
}

fn sodium_crypto_kx_server_session_keys(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    kx_session_keys(vm, a, false)
}

// ----------------------------------------------------------------------- kdf

fn sodium_crypto_kdf_derive_from_key(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let subkey_len = zval_long(&arg(a, 0));
    let subkey_id = zval_long(&arg(a, 1));
    let ctx = bytes(a, 2);
    let key = bytes(a, 3);
    if subkey_len < KDF_BYTES_MIN as i64 {
        return arg_fail(
            vm,
            1,
            "must be greater than or equal to SODIUM_CRYPTO_KDF_BYTES_MIN",
        );
    }
    if subkey_len > KDF_BYTES_MAX as i64 {
        return arg_fail(
            vm,
            1,
            "must be less than or equal to SODIUM_CRYPTO_KDF_BYTES_MAX",
        );
    }
    if subkey_id < 0 {
        return arg_fail(vm, 2, "must be greater than or equal to 0");
    }
    if !need_len(
        vm,
        3,
        ctx.len(),
        KDF_CONTEXTBYTES,
        "SODIUM_CRYPTO_KDF_CONTEXTBYTES",
    ) || !need_len(vm, 4, key.len(), KDF_KEYBYTES, "SODIUM_CRYPTO_KDF_KEYBYTES")
    {
        return Zval::Null;
    }
    let mut subkey = vec![0u8; subkey_len as usize];
    unsafe {
        crypto_kdf_derive_from_key(
            subkey.as_mut_ptr(),
            subkey_len as usize,
            subkey_id as u64,
            ctx.as_bytes().as_ptr(),
            key.as_bytes().as_ptr(),
        )
    };
    out(subkey)
}

// --------------------------------------------------------------- secretstream

fn secretstream_statebytes() -> usize {
    unsafe { crypto_secretstream_xchacha20poly1305_statebytes() }
}

fn sodium_crypto_secretstream_xchacha20poly1305_keygen(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    keygen(vm, SECRETSTREAM_KEYBYTES)
}

fn sodium_crypto_secretstream_xchacha20poly1305_init_push(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let key = bytes(a, 0);
    if !need_len(
        vm,
        1,
        key.len(),
        SECRETSTREAM_KEYBYTES,
        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_KEYBYTES",
    ) {
        return Zval::Null;
    }
    let n = secretstream_statebytes();
    let mut buf = state_buf(n);
    let mut header = [0u8; SECRETSTREAM_HEADERBYTES];
    if unsafe {
        crypto_secretstream_xchacha20poly1305_init_push(
            buf.as_mut_ptr().cast(),
            header.as_mut_ptr(),
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    let mut arr = ZArray::new();
    arr.push(out(state_bytes(&buf, n).to_vec()));
    arr.push(Zval::from(&header[..]));
    Zval::arr(arr)
}

fn sodium_crypto_secretstream_xchacha20poly1305_push(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Str(state) = arg(a, 0) else {
        return arg_fail(vm, 1, "must be a reference to a state");
    };
    let n = secretstream_statebytes();
    if state.len() != n {
        return arg_fail(vm, 1, "must have a correct length");
    }
    let msg = bytes(a, 1);
    if msg.len() as u64 > SECRETSTREAM_MESSAGEBYTES_MAX {
        return arg_fail(
            vm,
            2,
            "must be at most SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_MESSAGEBYTES_MAX bytes long",
        );
    }
    let ad = bytes(a, 2);
    let tag = if super::has_arg(a, 3) {
        zval_long(&arg(a, 3))
    } else {
        0
    };
    if !(0..=255).contains(&tag) {
        return arg_fail(vm, 4, "must be in the range of 0-255");
    }
    let mut buf = state_buf(n);
    load_state(&mut buf, state.as_bytes(), n);
    let mut c = vec![0u8; msg.len() + SECRETSTREAM_ABYTES];
    let mut clen = 0u64;
    if unsafe {
        crypto_secretstream_xchacha20poly1305_push(
            buf.as_mut_ptr().cast(),
            c.as_mut_ptr(),
            &mut clen,
            msg.as_bytes().as_ptr(),
            msg.len() as u64,
            ad.as_bytes().as_ptr(),
            ad.len() as u64,
            tag as u8,
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    ref_replace(a, 0, out(state_bytes(&buf, n).to_vec()));
    c.truncate(clen as usize);
    out(c)
}

fn sodium_crypto_secretstream_xchacha20poly1305_init_pull(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let header = bytes(a, 0);
    let key = bytes(a, 1);
    if !need_len(
        vm,
        1,
        header.len(),
        SECRETSTREAM_HEADERBYTES,
        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_HEADERBYTES",
    ) || !need_len(
        vm,
        2,
        key.len(),
        SECRETSTREAM_KEYBYTES,
        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_KEYBYTES",
    ) {
        return Zval::Null;
    }
    let n = secretstream_statebytes();
    let mut buf = state_buf(n);
    if unsafe {
        crypto_secretstream_xchacha20poly1305_init_pull(
            buf.as_mut_ptr().cast(),
            header.as_bytes().as_ptr(),
            key.as_bytes().as_ptr(),
        )
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(state_bytes(&buf, n).to_vec())
}

fn sodium_crypto_secretstream_xchacha20poly1305_pull(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Str(state) = arg(a, 0) else {
        return arg_fail(vm, 1, "must be a reference to a state");
    };
    let n = secretstream_statebytes();
    if state.len() != n {
        return fail(vm, "incorrect state length");
    }
    let c = bytes(a, 1);
    if c.len() < SECRETSTREAM_ABYTES {
        return Zval::Bool(false);
    }
    let ad = bytes(a, 2);
    let msg_len = c.len() - SECRETSTREAM_ABYTES;
    let mut buf = state_buf(n);
    load_state(&mut buf, state.as_bytes(), n);
    let mut m = vec![0u8; msg_len];
    let mut real = 0u64;
    let mut tag = 0u8;
    if unsafe {
        crypto_secretstream_xchacha20poly1305_pull(
            buf.as_mut_ptr().cast(),
            m.as_mut_ptr(),
            &mut real,
            &mut tag,
            c.as_bytes().as_ptr(),
            c.len() as u64,
            ad.as_bytes().as_ptr(),
            ad.len() as u64,
        )
    } != 0
    {
        return Zval::Bool(false);
    }
    ref_replace(a, 0, out(state_bytes(&buf, n).to_vec()));
    m.truncate(real as usize);
    let mut arr = ZArray::new();
    arr.push(out(m));
    arr.push(Zval::Long(tag as i64));
    Zval::arr(arr)
}

fn sodium_crypto_secretstream_xchacha20poly1305_rekey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Str(state) = arg(a, 0) else {
        return arg_fail(vm, 1, "must be a reference to a state");
    };
    let n = secretstream_statebytes();
    if state.len() != n {
        return fail(vm, "incorrect state length");
    }
    let mut buf = state_buf(n);
    load_state(&mut buf, state.as_bytes(), n);
    unsafe { crypto_secretstream_xchacha20poly1305_rekey(buf.as_mut_ptr().cast()) };
    ref_replace(a, 0, out(state_bytes(&buf, n).to_vec()));
    Zval::Null
}

// ------------------------------------------------------------------ ristretto

fn sodium_crypto_scalarmult(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let n = bytes(a, 0);
    let p = bytes(a, 1);
    if !need_len(
        vm,
        1,
        n.len(),
        SCALARMULT_SCALARBYTES,
        "SODIUM_CRYPTO_SCALARMULT_SCALARBYTES",
    ) || !need_len(
        vm,
        2,
        p.len(),
        SCALARMULT_BYTES,
        "SODIUM_CRYPTO_SCALARMULT_BYTES",
    ) {
        return Zval::Null;
    }
    let mut q = vec![0u8; SCALARMULT_BYTES];
    if unsafe { crypto_scalarmult(q.as_mut_ptr(), n.as_bytes().as_ptr(), p.as_bytes().as_ptr()) }
        != 0
    {
        return fail(vm, "internal error");
    }
    out(q)
}

fn sodium_crypto_scalarmult_ristretto255(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let n = bytes(a, 0);
    let p = bytes(a, 1);
    if !need_len(
        vm,
        1,
        n.len(),
        RISTRETTO_SCALARMULT_SCALARBYTES,
        "SODIUM_CRYPTO_SCALARMULT_RISTRETTO255_SCALARBYTES",
    ) || !need_len(
        vm,
        2,
        p.len(),
        RISTRETTO_SCALARMULT_BYTES,
        "SODIUM_CRYPTO_SCALARMULT_RISTRETTO255_BYTES",
    ) {
        return Zval::Null;
    }
    let mut q = vec![0u8; RISTRETTO_SCALARMULT_BYTES];
    if unsafe {
        crypto_scalarmult_ristretto255(q.as_mut_ptr(), n.as_bytes().as_ptr(), p.as_bytes().as_ptr())
    } != 0
    {
        return fail(vm, "Result is identity element");
    }
    out(q)
}

fn sodium_crypto_scalarmult_ristretto255_base(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let n = bytes(a, 0);
    if !need_len(
        vm,
        1,
        n.len(),
        RISTRETTO_SCALARMULT_SCALARBYTES,
        "SODIUM_CRYPTO_SCALARMULT_RISTRETTO255_SCALARBYTES",
    ) {
        return Zval::Null;
    }
    let mut q = vec![0u8; RISTRETTO_SCALARMULT_BYTES];
    if unsafe { crypto_scalarmult_ristretto255_base(q.as_mut_ptr(), n.as_bytes().as_ptr()) } != 0 {
        return arg_fail(vm, 1, "must not be zero");
    }
    out(q)
}

fn sodium_crypto_core_ristretto255_add(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let p = bytes(a, 0);
    let q = bytes(a, 1);
    if !need_len(
        vm,
        1,
        p.len(),
        RISTRETTO_BYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_BYTES",
    ) || !need_len(
        vm,
        2,
        q.len(),
        RISTRETTO_BYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_BYTES",
    ) {
        return Zval::Null;
    }
    let mut r = vec![0u8; RISTRETTO_BYTES];
    if unsafe {
        crypto_core_ristretto255_add(r.as_mut_ptr(), p.as_bytes().as_ptr(), q.as_bytes().as_ptr())
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(r)
}

fn sodium_crypto_core_ristretto255_sub(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let p = bytes(a, 0);
    let q = bytes(a, 1);
    if !need_len(
        vm,
        1,
        p.len(),
        RISTRETTO_BYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_BYTES",
    ) || !need_len(
        vm,
        2,
        q.len(),
        RISTRETTO_BYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_BYTES",
    ) {
        return Zval::Null;
    }
    let mut r = vec![0u8; RISTRETTO_BYTES];
    if unsafe {
        crypto_core_ristretto255_sub(r.as_mut_ptr(), p.as_bytes().as_ptr(), q.as_bytes().as_ptr())
    } != 0
    {
        return fail(vm, "internal error");
    }
    out(r)
}

fn sodium_crypto_core_ristretto255_from_hash(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = bytes(a, 0);
    if !need_len(
        vm,
        1,
        s.len(),
        RISTRETTO_HASHBYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_HASHBYTES",
    ) {
        return Zval::Null;
    }
    let mut r = vec![0u8; RISTRETTO_SCALARBYTES];
    if unsafe { crypto_core_ristretto255_from_hash(r.as_mut_ptr(), s.as_bytes().as_ptr()) } != 0 {
        return fail(vm, "internal error");
    }
    out(r)
}

fn sodium_crypto_core_ristretto255_is_valid_point(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = bytes(a, 0);
    if !need_len(
        vm,
        1,
        s.len(),
        RISTRETTO_BYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_BYTES",
    ) {
        return Zval::Null;
    }
    Zval::Bool(unsafe { crypto_core_ristretto255_is_valid_point(s.as_bytes().as_ptr()) != 0 })
}

fn sodium_crypto_core_ristretto255_random(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut r = vec![0u8; RISTRETTO_BYTES];
    unsafe { crypto_core_ristretto255_random(r.as_mut_ptr()) };
    out(r)
}

fn sodium_crypto_core_ristretto255_scalar_add(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let p = bytes(a, 0);
    let q = bytes(a, 1);
    if !need_len(
        vm,
        1,
        p.len(),
        RISTRETTO_SCALARBYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_SCALARBYTES",
    ) || !need_len(
        vm,
        2,
        q.len(),
        RISTRETTO_SCALARBYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_SCALARBYTES",
    ) {
        return Zval::Null;
    }
    let mut r = vec![0u8; RISTRETTO_SCALARBYTES];
    unsafe {
        crypto_core_ristretto255_scalar_add(
            r.as_mut_ptr(),
            p.as_bytes().as_ptr(),
            q.as_bytes().as_ptr(),
        )
    };
    out(r)
}

fn sodium_crypto_core_ristretto255_scalar_sub(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let p = bytes(a, 0);
    let q = bytes(a, 1);
    if !need_len(
        vm,
        1,
        p.len(),
        RISTRETTO_SCALARBYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_SCALARBYTES",
    ) || !need_len(
        vm,
        2,
        q.len(),
        RISTRETTO_SCALARBYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_SCALARBYTES",
    ) {
        return Zval::Null;
    }
    let mut r = vec![0u8; RISTRETTO_SCALARBYTES];
    unsafe {
        crypto_core_ristretto255_scalar_sub(
            r.as_mut_ptr(),
            p.as_bytes().as_ptr(),
            q.as_bytes().as_ptr(),
        )
    };
    out(r)
}

fn sodium_crypto_core_ristretto255_scalar_mul(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let x = bytes(a, 0);
    let y = bytes(a, 1);
    if !need_len(
        vm,
        1,
        x.len(),
        RISTRETTO_SCALARBYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_SCALARBYTES",
    ) || !need_len(
        vm,
        2,
        y.len(),
        RISTRETTO_SCALARBYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_SCALARBYTES",
    ) {
        return Zval::Null;
    }
    let mut r = vec![0u8; RISTRETTO_SCALARBYTES];
    unsafe {
        crypto_core_ristretto255_scalar_mul(
            r.as_mut_ptr(),
            x.as_bytes().as_ptr(),
            y.as_bytes().as_ptr(),
        )
    };
    out(r)
}

fn sodium_crypto_core_ristretto255_scalar_complement(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = bytes(a, 0);
    if !need_len(
        vm,
        1,
        s.len(),
        RISTRETTO_SCALARBYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_SCALARBYTES",
    ) {
        return Zval::Null;
    }
    let mut r = vec![0u8; RISTRETTO_SCALARBYTES];
    unsafe { crypto_core_ristretto255_scalar_complement(r.as_mut_ptr(), s.as_bytes().as_ptr()) };
    out(r)
}

fn sodium_crypto_core_ristretto255_scalar_invert(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = bytes(a, 0);
    if !need_len(
        vm,
        1,
        s.len(),
        RISTRETTO_SCALARBYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_SCALARBYTES",
    ) {
        return Zval::Null;
    }
    let mut r = vec![0u8; RISTRETTO_SCALARBYTES];
    if unsafe { crypto_core_ristretto255_scalar_invert(r.as_mut_ptr(), s.as_bytes().as_ptr()) } != 0
    {
        return fail(vm, "internal error");
    }
    out(r)
}

fn sodium_crypto_core_ristretto255_scalar_negate(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = bytes(a, 0);
    if !need_len(
        vm,
        1,
        s.len(),
        RISTRETTO_SCALARBYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_SCALARBYTES",
    ) {
        return Zval::Null;
    }
    let mut r = vec![0u8; RISTRETTO_SCALARBYTES];
    unsafe { crypto_core_ristretto255_scalar_negate(r.as_mut_ptr(), s.as_bytes().as_ptr()) };
    out(r)
}

fn sodium_crypto_core_ristretto255_scalar_random(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut r = vec![0u8; RISTRETTO_SCALARBYTES];
    unsafe { crypto_core_ristretto255_scalar_random(r.as_mut_ptr()) };
    out(r)
}

fn sodium_crypto_core_ristretto255_scalar_reduce(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = bytes(a, 0);
    if !need_len(
        vm,
        1,
        s.len(),
        RISTRETTO_NONREDUCEDSCALARBYTES,
        "SODIUM_CRYPTO_CORE_RISTRETTO255_NONREDUCEDSCALARBYTES",
    ) {
        return Zval::Null;
    }
    let mut r = vec![0u8; RISTRETTO_SCALARBYTES];
    unsafe { crypto_core_ristretto255_scalar_reduce(r.as_mut_ptr(), s.as_bytes().as_ptr()) };
    out(r)
}

// ------------------------------------------------------------------- surface

pub fn register(_vm: &mut Vm) {
    unsafe { sodium_init() };
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("sodium", sodium_add(php_param!(&string1: string), php_param!(string2: string)) -> void),
    crate::builtins::signatures::Function {
        name: "sodium_base642bin",
        module: "sodium",
        handler: sodium_base642bin,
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
                    name: crate::zval::ZStr::from_slice(b"id"),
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
                    name: crate::zval::ZStr::from_slice(b"ignore"),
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
        name: "sodium_bin2base64",
        module: "sodium",
        handler: sodium_bin2base64,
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
                    name: crate::zval::ZStr::from_slice(b"id"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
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
    },
    crate::builtins::signatures::Function {
        name: "sodium_bin2hex",
        module: "sodium",
        handler: sodium_bin2hex,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_compare",
        module: "sodium",
        handler: sodium_compare,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"string1"),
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
                    name: crate::zval::ZStr::from_slice(b"string2"),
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
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_aead_aegis128l_decrypt",
        module: "sodium",
        handler: sodium_crypto_aead_aegis128l_decrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ciphertext"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
            ],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_aead_aegis128l_encrypt",
        module: "sodium",
        handler: sodium_crypto_aead_aegis128l_encrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
    php_function!("sodium", sodium_crypto_aead_aegis128l_keygen() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_aead_aegis256_decrypt",
        module: "sodium",
        handler: sodium_crypto_aead_aegis256_decrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ciphertext"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
            ],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_aead_aegis256_encrypt",
        module: "sodium",
        handler: sodium_crypto_aead_aegis256_encrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
    php_function!("sodium", sodium_crypto_aead_aegis256_keygen() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_aead_aes256gcm_decrypt",
        module: "sodium",
        handler: sodium_crypto_aead_aes256gcm_decrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ciphertext"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
            ],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_aead_aes256gcm_encrypt",
        module: "sodium",
        handler: sodium_crypto_aead_aes256gcm_encrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
    php_function!("sodium", sodium_crypto_aead_aes256gcm_is_available() -> bool),
    php_function!("sodium", sodium_crypto_aead_aes256gcm_keygen() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_aead_chacha20poly1305_decrypt",
        module: "sodium",
        handler: sodium_crypto_aead_chacha20poly1305_decrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ciphertext"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
            ],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_aead_chacha20poly1305_encrypt",
        module: "sodium",
        handler: sodium_crypto_aead_chacha20poly1305_encrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
        name: "sodium_crypto_aead_chacha20poly1305_ietf_decrypt",
        module: "sodium",
        handler: sodium_crypto_aead_chacha20poly1305_ietf_decrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ciphertext"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
            ],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_aead_chacha20poly1305_ietf_encrypt",
        module: "sodium",
        handler: sodium_crypto_aead_chacha20poly1305_ietf_encrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
    php_function!("sodium", sodium_crypto_aead_chacha20poly1305_ietf_keygen() -> string),
    php_function!("sodium", sodium_crypto_aead_chacha20poly1305_keygen() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_aead_xchacha20poly1305_ietf_decrypt",
        module: "sodium",
        handler: sodium_crypto_aead_xchacha20poly1305_ietf_decrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ciphertext"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
            ],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_aead_xchacha20poly1305_ietf_encrypt",
        module: "sodium",
        handler: sodium_crypto_aead_xchacha20poly1305_ietf_encrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
    php_function!("sodium", sodium_crypto_aead_xchacha20poly1305_ietf_keygen() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_auth",
        module: "sodium",
        handler: sodium_crypto_auth,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
    php_function!("sodium", sodium_crypto_auth_keygen() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_auth_verify",
        module: "sodium",
        handler: sodium_crypto_auth_verify,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"mac"),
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
                    name: crate::zval::ZStr::from_slice(b"message"),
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
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_box",
        module: "sodium",
        handler: sodium_crypto_box,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
                    name: crate::zval::ZStr::from_slice(b"key_pair"),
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
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_crypto_box_keypair() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_box_keypair_from_secretkey_and_publickey",
        module: "sodium",
        handler: sodium_crypto_box_keypair_from_secretkey_and_publickey,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"secret_key"),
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
                    name: crate::zval::ZStr::from_slice(b"public_key"),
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
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_box_open",
        module: "sodium",
        handler: sodium_crypto_box_open,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ciphertext"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
                    name: crate::zval::ZStr::from_slice(b"key_pair"),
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
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_box_publickey",
        module: "sodium",
        handler: sodium_crypto_box_publickey,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"key_pair"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_box_publickey_from_secretkey",
        module: "sodium",
        handler: sodium_crypto_box_publickey_from_secretkey,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"secret_key"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_box_seal",
        module: "sodium",
        handler: sodium_crypto_box_seal,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"public_key"),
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
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_box_seal_open",
        module: "sodium",
        handler: sodium_crypto_box_seal_open,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ciphertext"),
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
                    name: crate::zval::ZStr::from_slice(b"key_pair"),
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
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_box_secretkey",
        module: "sodium",
        handler: sodium_crypto_box_secretkey,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"key_pair"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_box_seed_keypair",
        module: "sodium",
        handler: sodium_crypto_box_seed_keypair,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"seed"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_crypto_core_ristretto255_add(php_param!(p: string), php_param!(q: string)) -> string),
    php_function!("sodium", sodium_crypto_core_ristretto255_from_hash(php_param!(s: string)) -> string),
    php_function!("sodium", sodium_crypto_core_ristretto255_is_valid_point(php_param!(s: string)) -> bool),
    php_function!("sodium", sodium_crypto_core_ristretto255_random() -> string),
    php_function!("sodium", sodium_crypto_core_ristretto255_scalar_add(
        php_param!(x: string),
        php_param!(y: string)
    ) -> string),
    php_function!("sodium", sodium_crypto_core_ristretto255_scalar_complement(php_param!(s: string)) -> string),
    php_function!("sodium", sodium_crypto_core_ristretto255_scalar_invert(php_param!(s: string)) -> string),
    php_function!("sodium", sodium_crypto_core_ristretto255_scalar_mul(
        php_param!(x: string),
        php_param!(y: string)
    ) -> string),
    php_function!("sodium", sodium_crypto_core_ristretto255_scalar_negate(php_param!(s: string)) -> string),
    php_function!("sodium", sodium_crypto_core_ristretto255_scalar_random() -> string),
    php_function!("sodium", sodium_crypto_core_ristretto255_scalar_reduce(php_param!(s: string)) -> string),
    php_function!("sodium", sodium_crypto_core_ristretto255_scalar_sub(
        php_param!(x: string),
        php_param!(y: string)
    ) -> string),
    php_function!("sodium", sodium_crypto_core_ristretto255_sub(php_param!(p: string), php_param!(q: string)) -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_generichash",
        module: "sodium",
        handler: sodium_crypto_generichash,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"length"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"SODIUM_CRYPTO_GENERICHASH_BYTES"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("SODIUM_CRYPTO_GENERICHASH_BYTES".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_crypto_generichash_final(
        php_param!(&state: string),
        php_param!(length: int = php_constant_default!(SODIUM_CRYPTO_GENERICHASH_BYTES))
    ) -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_generichash_init",
        module: "sodium",
        handler: sodium_crypto_generichash_init,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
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
                    name: crate::zval::ZStr::from_slice(b"length"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"SODIUM_CRYPTO_GENERICHASH_BYTES"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("SODIUM_CRYPTO_GENERICHASH_BYTES".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(0),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_crypto_generichash_keygen() -> string),
    php_function!("sodium", sodium_crypto_generichash_update(
        php_param!(&state: string),
        php_param!(message: string)
    ) -> true),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_kdf_derive_from_key",
        module: "sodium",
        handler: sodium_crypto_kdf_derive_from_key,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"subkey_length"),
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
                    name: crate::zval::ZStr::from_slice(b"subkey_id"),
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
                    name: crate::zval::ZStr::from_slice(b"context"),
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
    php_function!("sodium", sodium_crypto_kdf_keygen() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_kx_client_session_keys",
        module: "sodium",
        handler: sodium_crypto_kx_client_session_keys,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"client_key_pair"),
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
                    name: crate::zval::ZStr::from_slice(b"server_key"),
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
            return_type: Some(crate::types::TypeDecl::simple(64)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_crypto_kx_keypair() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_kx_publickey",
        module: "sodium",
        handler: sodium_crypto_kx_publickey,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"key_pair"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_kx_secretkey",
        module: "sodium",
        handler: sodium_crypto_kx_secretkey,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"key_pair"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_kx_seed_keypair",
        module: "sodium",
        handler: sodium_crypto_kx_seed_keypair,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"seed"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_kx_server_session_keys",
        module: "sodium",
        handler: sodium_crypto_kx_server_session_keys,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"server_key_pair"),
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
                    name: crate::zval::ZStr::from_slice(b"client_key"),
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
            return_type: Some(crate::types::TypeDecl::simple(64)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_pwhash",
        module: "sodium",
        handler: sodium_crypto_pwhash,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"length"),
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
                    name: crate::zval::ZStr::from_slice(b"opslimit"),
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
                    name: crate::zval::ZStr::from_slice(b"memlimit"),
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
                    name: crate::zval::ZStr::from_slice(b"algo"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"SODIUM_CRYPTO_PWHASH_ALG_DEFAULT"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("SODIUM_CRYPTO_PWHASH_ALG_DEFAULT".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_pwhash_scryptsalsa208sha256",
        module: "sodium",
        handler: sodium_crypto_pwhash_scryptsalsa208sha256,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"length"),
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
                    name: crate::zval::ZStr::from_slice(b"opslimit"),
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
                    name: crate::zval::ZStr::from_slice(b"memlimit"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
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
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_pwhash_scryptsalsa208sha256_str",
        module: "sodium",
        handler: sodium_crypto_pwhash_scryptsalsa208sha256_str,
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
                    name: crate::zval::ZStr::from_slice(b"opslimit"),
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
                    name: crate::zval::ZStr::from_slice(b"memlimit"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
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
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_pwhash_scryptsalsa208sha256_str_verify",
        module: "sodium",
        handler: sodium_crypto_pwhash_scryptsalsa208sha256_str_verify,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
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
        name: "sodium_crypto_pwhash_str",
        module: "sodium",
        handler: sodium_crypto_pwhash_str,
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
                    name: crate::zval::ZStr::from_slice(b"opslimit"),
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
                    name: crate::zval::ZStr::from_slice(b"memlimit"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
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
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_crypto_pwhash_str_needs_rehash(
        php_param!(password: string),
        php_param!(opslimit: int),
        php_param!(memlimit: int)
    ) -> bool),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_pwhash_str_verify",
        module: "sodium",
        handler: sodium_crypto_pwhash_str_verify,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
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
    php_function!("sodium", sodium_crypto_scalarmult(php_param!(n: string), php_param!(p: string)) -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_scalarmult_base",
        module: "sodium",
        handler: sodium_crypto_box_publickey_from_secretkey,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"secret_key"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_crypto_scalarmult_ristretto255(
        php_param!(n: string),
        php_param!(p: string)
    ) -> string),
    php_function!("sodium", sodium_crypto_scalarmult_ristretto255_base(php_param!(n: string)) -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_secretbox",
        module: "sodium",
        handler: sodium_crypto_secretbox,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
    php_function!("sodium", sodium_crypto_secretbox_keygen() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_secretbox_open",
        module: "sodium",
        handler: sodium_crypto_secretbox_open,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ciphertext"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
    crate::builtins::signatures::Function {
        name: "sodium_crypto_secretstream_xchacha20poly1305_init_pull",
        module: "sodium",
        handler: sodium_crypto_secretstream_xchacha20poly1305_init_pull,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"header"),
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
        name: "sodium_crypto_secretstream_xchacha20poly1305_init_push",
        module: "sodium",
        handler: sodium_crypto_secretstream_xchacha20poly1305_init_push,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(64)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_crypto_secretstream_xchacha20poly1305_keygen() -> string),
    php_function!("sodium", sodium_crypto_secretstream_xchacha20poly1305_pull(
        php_param!(&state: string),
        php_param!(ciphertext: string),
        php_param!(additional_data: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|array)),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_secretstream_xchacha20poly1305_push",
        module: "sodium",
        handler: sodium_crypto_secretstream_xchacha20poly1305_push,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"state"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: true,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"additional_data"),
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
                    name: crate::zval::ZStr::from_slice(b"tag"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(
                            b"SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_TAG_MESSAGE",
                        ),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some(
                        "SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_TAG_MESSAGE".to_owned(),
                    ),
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
    php_function!("sodium", sodium_crypto_secretstream_xchacha20poly1305_rekey(php_param!(&state: string)) -> void),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_shorthash",
        module: "sodium",
        handler: sodium_crypto_shorthash,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
    php_function!("sodium", sodium_crypto_shorthash_keygen() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_sign",
        module: "sodium",
        handler: sodium_crypto_sign,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"secret_key"),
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
        name: "sodium_crypto_sign_detached",
        module: "sodium",
        handler: sodium_crypto_sign_detached,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"secret_key"),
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
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_crypto_sign_ed25519_pk_to_curve25519(php_param!(public_key: string)) -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_sign_ed25519_sk_to_curve25519",
        module: "sodium",
        handler: sodium_crypto_sign_ed25519_sk_to_curve25519,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"secret_key"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_crypto_sign_keypair() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_sign_keypair_from_secretkey_and_publickey",
        module: "sodium",
        handler: sodium_crypto_sign_keypair_from_secretkey_and_publickey,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"secret_key"),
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
                    name: crate::zval::ZStr::from_slice(b"public_key"),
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
    },
    php_function!("sodium", sodium_crypto_sign_open(
        php_param!(signed_message: string),
        php_param!(public_key: string)
    ) -> (false|string)),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_sign_publickey",
        module: "sodium",
        handler: sodium_crypto_sign_publickey,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"key_pair"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_sign_publickey_from_secretkey",
        module: "sodium",
        handler: sodium_crypto_sign_publickey_from_secretkey,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"secret_key"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_sign_secretkey",
        module: "sodium",
        handler: sodium_crypto_sign_secretkey,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"key_pair"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_crypto_sign_seed_keypair",
        module: "sodium",
        handler: sodium_crypto_sign_seed_keypair,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"seed"),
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(32)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_crypto_sign_verify_detached(
        php_param!(signature: string),
        php_param!(message: string),
        php_param!(public_key: string)
    ) -> bool),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_stream",
        module: "sodium",
        handler: sodium_crypto_stream,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"length"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
    php_function!("sodium", sodium_crypto_stream_keygen() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_stream_xchacha20",
        module: "sodium",
        handler: sodium_crypto_stream_xchacha20,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"length"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
    php_function!("sodium", sodium_crypto_stream_xchacha20_keygen() -> string),
    crate::builtins::signatures::Function {
        name: "sodium_crypto_stream_xchacha20_xor",
        module: "sodium",
        handler: sodium_crypto_stream_xchacha20_xor,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
        name: "sodium_crypto_stream_xchacha20_xor_ic",
        module: "sodium",
        handler: sodium_crypto_stream_xchacha20_xor_ic,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
                    name: crate::zval::ZStr::from_slice(b"counter"),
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
        name: "sodium_crypto_stream_xor",
        module: "sodium",
        handler: sodium_crypto_stream_xor,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"message"),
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
                    name: crate::zval::ZStr::from_slice(b"nonce"),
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
        name: "sodium_hex2bin",
        module: "sodium",
        handler: sodium_hex2bin,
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
                    name: crate::zval::ZStr::from_slice(b"ignore"),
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
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("sodium", sodium_increment(php_param!(&string: string)) -> void),
    crate::builtins::signatures::Function {
        name: "sodium_memcmp",
        module: "sodium",
        handler: sodium_memcmp,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"string1"),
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
                    name: crate::zval::ZStr::from_slice(b"string2"),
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
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_memzero",
        module: "sodium",
        handler: sodium_memzero,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"string"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: true,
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
            }],
            return_type: Some(crate::types::TypeDecl::simple(512)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "sodium_pad",
        module: "sodium",
        handler: sodium_pad,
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
                    name: crate::zval::ZStr::from_slice(b"block_size"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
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
    },
    crate::builtins::signatures::Function {
        name: "sodium_unpad",
        module: "sodium",
        handler: sodium_unpad,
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
                    name: crate::zval::ZStr::from_slice(b"block_size"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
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
    },
];
