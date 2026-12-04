//! ext/openssl: the crypto half. The TLS stream wrappers live in `streams.rs`
//! and are not implemented here.
//!
//! Everything goes through libcrypto, the same library the reference PHP links.
//! `openssl-sys` does not expose every symbol php-src uses (the provider/name
//! enumeration, `NCONF_load`, `X509_NAME_oneline`, ...), so the gaps are
//! declared in the `extern "C"` block below against the linked libcrypto.

#![allow(non_camel_case_types, non_snake_case)]

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void};
use std::rc::Rc;

use base64::Engine;
use openssl_sys as sys;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::Extra;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

// ---- constants from the OpenSSL headers ------------------------------------------------------------

const OBJ_NAME_TYPE_MD_METH: c_int = 0x01;
const OBJ_NAME_TYPE_CIPHER_METH: c_int = 0x02;

const EVP_CIPH_GCM_MODE: c_int = 0x6;
const EVP_CIPH_CCM_MODE: c_int = 0x7;
const EVP_CIPH_OCB_MODE: c_int = 0x10003;
const EVP_CIPH_WRAP_MODE: c_int = 0x10002;

const EVP_CTRL_AEAD_SET_IVLEN: c_int = 0x9;
const EVP_CTRL_AEAD_GET_TAG: c_int = 0x10;
const EVP_CTRL_AEAD_SET_TAG: c_int = 0x11;

const OPENSSL_RAW_DATA: i64 = 1;
const OPENSSL_ZERO_PADDING: i64 = 2;
const OPENSSL_DONT_ZERO_PAD_KEY: i64 = 4;

#[allow(non_upper_case_globals)]
const OPENSSL_KEYTYPE_RSA: i64 = 0;
const OPENSSL_KEYTYPE_DSA: i64 = 1;
const OPENSSL_KEYTYPE_DH: i64 = 2;
const OPENSSL_KEYTYPE_EC: i64 = 3;

/// `MIN_KEY_LENGTH` (openssl_backend_common.c).
const MIN_KEY_LENGTH: i64 = 384;

/// `PHP_OPENSSL_ERR_BUFFER_SIZE` is 16, but the ring keeps `top` and `bottom`
/// indices that collide after 16 stores, so 15 entries stay readable.
const ERR_RING_MAX: usize = 15;

const RSA_PKCS1_PADDING: c_int = 1;
const RSA_PKCS1_OAEP_PADDING: c_int = 4;
const RSA_PKCS1_PSS_PADDING: c_int = 6;

#[allow(non_upper_case_globals)]
const NID_undef: c_int = 0;
#[allow(non_upper_case_globals)]
const NID_pkcs7_signed: c_int = 22;
#[allow(non_upper_case_globals)]
const NID_pkcs7_signedAndEnveloped: c_int = 24;
#[allow(non_upper_case_globals)]
const NID_subject_alt_name: c_int = 85;
#[allow(non_upper_case_globals)]
const NID_chacha20_poly1305: c_int = sys::NID_chacha20_poly1305;

const EVP_PKEY_KEYPAIR: c_int = 0x87;
const EVP_PKEY_RSA: c_int = 6;
const EVP_PKEY_DSA: c_int = 116;
const EVP_PKEY_DH: c_int = 28;
const EVP_PKEY_EC: c_int = 408;
const EVP_PKEY_X25519: c_int = 1034;
const EVP_PKEY_ED25519: c_int = 1087;
const EVP_PKEY_X448: c_int = 1035;
const EVP_PKEY_ED448: c_int = 1088;
const EVP_PKEY_KEYMGMT: c_int = -1;

const OPENSSL_EC_NAMED_CURVE: c_int = 0x1;

// ---- libcrypto symbols openssl-sys does not declare ------------------------------------------------

#[repr(C)]
struct ObjName {
    ty: c_int,
    alias: c_int,
    name: *const c_char,
    data: *const c_char,
}

#[repr(C)]
struct EcBuiltinCurve {
    nid: c_int,
    comment: *const c_char,
}

#[repr(C)]
struct GeneralName {
    ty: c_int,
    // the union is at least pointer-sized; only the tag is read here
    d: *mut c_void,
}

#[repr(C)]
struct X509V3Ctx {
    flags: c_int,
    issuer_cert: *mut sys::X509,
    subject_cert: *mut sys::X509,
    subject_req: *mut sys::X509_REQ,
    crl: *mut c_void,
    db_meth: *mut c_void,
    db: *mut c_void,
    issuer_pkey: *mut sys::EVP_PKEY,
}

// Netscape_spki_st / Netscape_spkac_st (openssl/x509v3.h)
#[repr(C)]
struct NetscapeSpkac {
    pubkey: *mut c_void,
    challenge: *mut sys::ASN1_IA5STRING,
}

#[repr(C)]
struct NetscapeSpki {
    spkac: *mut NetscapeSpkac,
    sig_algor: *mut sys::X509_ALGOR,
    signature: *mut sys::ASN1_BIT_STRING,
}

// NCONF's CONF and the CONF_VALUE stack entries (openssl/conf.h)
#[repr(C)]
struct ConfValue {
    section: *mut c_char,
    name: *mut c_char,
    value: *mut c_char,
}

unsafe extern "C" {
    fn OBJ_NAME_get(name: *const c_char, ty: c_int) -> *const c_void;
    fn OBJ_NAME_do_all_sorted(
        ty: c_int,
        f: extern "C" fn(*const ObjName, *mut c_void),
        arg: *mut c_void,
    );
    fn OBJ_txt2nid(s: *const c_char) -> c_int;
    fn OBJ_ln2nid(s: *const c_char) -> c_int;
    fn OBJ_create_objects(bio: *mut sys::BIO) -> c_int;

    // libcrypto entry points openssl-sys does not declare.
    fn EC_GROUP_set_seed(group: *mut sys::EC_GROUP, buf: *const u8, len: usize) -> usize;
    fn EC_GROUP_check_named_curve(
        group: *const sys::EC_GROUP,
        nid_flags: c_int,
        ctx: *mut sys::BN_CTX,
    ) -> c_int;
    fn EVP_PKEY_public_check_quick(ctx: *mut sys::EVP_PKEY_CTX) -> c_int;

    fn ERR_error_string_n(e: c_ulong, buf: *mut c_char, len: usize);
    fn ERR_set_mark() -> c_int;
    fn ERR_pop_to_mark() -> c_int;

    fn EVP_CIPHER_get0_name(c: *const sys::EVP_CIPHER) -> *const c_char;
    fn EVP_CIPHER_names_do_all(
        c: *const sys::EVP_CIPHER,
        f: extern "C" fn(*const c_char, *mut c_void),
        arg: *mut c_void,
    );
    fn EVP_CIPHER_do_all_provided(
        libctx: *mut c_void,
        f: extern "C" fn(*mut sys::EVP_CIPHER, *mut c_void),
        arg: *mut c_void,
    );
    fn EVP_CIPHER_get_mode(c: *const sys::EVP_CIPHER) -> c_int;
    fn EVP_CIPHER_CTX_reset(c: *mut sys::EVP_CIPHER_CTX) -> c_int;

    fn EVP_PKEY_get_base_id(p: *const sys::EVP_PKEY) -> c_int;
    fn EVP_PKEY_type(nid: c_int) -> c_int;
    fn EVP_PKEY_CTX_new_from_pkey(
        libctx: *mut c_void,
        pkey: *mut sys::EVP_PKEY,
        propq: *const c_char,
    ) -> *mut sys::EVP_PKEY_CTX;
    fn EVP_PKEY_CTX_set_rsa_oaep_md(ctx: *mut sys::EVP_PKEY_CTX, md: *const sys::EVP_MD) -> c_int;
    fn EVP_PKEY_CTX_set_ec_param_enc(ctx: *mut sys::EVP_PKEY_CTX, enc: c_int) -> c_int;

    fn X509_NAME_oneline(name: *const sys::X509_NAME, buf: *mut c_char, len: c_int) -> *mut c_char;
    fn i2s_ASN1_INTEGER(m: *const c_void, a: *const sys::ASN1_INTEGER) -> *mut c_char;
    fn EC_get_builtin_curves(curves: *mut EcBuiltinCurve, n: usize) -> usize;
    fn X509_check_private_key(x: *const sys::X509, k: *const sys::EVP_PKEY) -> c_int;
    fn X509_PURPOSE_get_count() -> c_int;
    fn X509_PURPOSE_get0(idx: c_int) -> *const sys::X509_PURPOSE;
    fn X509_PURPOSE_get0_name(p: *const sys::X509_PURPOSE) -> *const c_char;
    fn X509_PURPOSE_get0_sname(p: *const sys::X509_PURPOSE) -> *const c_char;
    fn X509_check_purpose(x: *mut sys::X509, id: c_int, ca: c_int) -> c_int;
    fn X509_get_default_private_dir() -> *const c_char;
    fn X509_get_default_cert_area() -> *const c_char;

    fn GENERAL_NAME_print(b: *mut sys::BIO, n: *const GeneralName) -> c_int;

    fn BIO_free(b: *mut sys::BIO) -> c_int;
    fn BIO_new_file(filename: *const c_char, mode: *const c_char) -> *mut sys::BIO;

    fn OPENSSL_sk_num(s: *const c_void) -> c_int;
    fn OPENSSL_sk_value(s: *const c_void, i: c_int) -> *mut c_void;
    fn OPENSSL_sk_pop_free(s: *mut c_void, f: extern "C" fn(*mut c_void));
    fn OPENSSL_sk_new_null() -> *mut c_void;
    fn OPENSSL_sk_push(s: *mut c_void, p: *mut c_void) -> c_int;

    fn X509V3_set_ctx(
        ctx: *mut X509V3Ctx,
        issuer: *mut sys::X509,
        subject: *mut sys::X509,
        req: *mut sys::X509_REQ,
        crl: *mut c_void,
        flags: c_int,
    );
    fn X509_STORE_CTX_set_purpose(ctx: *mut sys::X509_STORE_CTX, purpose: c_int) -> c_int;

    fn NCONF_load(conf: *mut sys::CONF, file: *const c_char, eline: *mut c_long) -> c_int;
    fn NCONF_get_string(
        conf: *const sys::CONF,
        group: *const c_char,
        name: *const c_char,
    ) -> *const c_char;
    fn NCONF_get_number_e(
        conf: *const sys::CONF,
        group: *const c_char,
        name: *const c_char,
        result: *mut c_long,
    ) -> c_int;
    fn NCONF_get_section(conf: *const sys::CONF, section: *const c_char) -> *const c_void;

    fn X509V3_EXT_add_nconf(
        conf: *mut sys::CONF,
        ctx: *mut X509V3Ctx,
        section: *const c_char,
        cert: *mut sys::X509,
    ) -> c_int;
    fn X509V3_EXT_REQ_add_nconf(
        conf: *mut sys::CONF,
        ctx: *mut X509V3Ctx,
        section: *const c_char,
        req: *mut sys::X509_REQ,
    ) -> c_int;

    fn EVP_PKEY_get0_type_name(p: *const sys::EVP_PKEY) -> *const c_char;
    fn EVP_PKEY_set1_encoded_public_key(
        pkey: *mut sys::EVP_PKEY,
        p: *const c_uchar,
        len: usize,
    ) -> c_int;
    fn X509_STORE_load_locations(
        store: *mut sys::X509_STORE,
        file: *const c_char,
        dir: *const c_char,
    ) -> c_int;
    fn ASN1_STRING_set_default_mask_asc(s: *const c_char) -> c_int;

    fn EVP_SealInit(
        ctx: *mut sys::EVP_CIPHER_CTX,
        ty: *const sys::EVP_CIPHER,
        ek: *mut *mut c_uchar,
        eklen: *mut c_int,
        iv: *mut c_uchar,
        pubk: *mut *mut sys::EVP_PKEY,
        npubk: c_int,
    ) -> c_int;
    fn EVP_SealFinal(ctx: *mut sys::EVP_CIPHER_CTX, out: *mut c_uchar, outl: *mut c_int) -> c_int;
    fn EVP_OpenInit(
        ctx: *mut sys::EVP_CIPHER_CTX,
        ty: *const sys::EVP_CIPHER,
        ek: *mut c_uchar,
        ekl: c_int,
        iv: *mut c_uchar,
        priv_: *mut sys::EVP_PKEY,
    ) -> c_int;
    fn EVP_OpenFinal(ctx: *mut sys::EVP_CIPHER_CTX, out: *mut c_uchar, outl: *mut c_int) -> c_int;

    fn NETSCAPE_SPKI_new() -> *mut NetscapeSpki;
    fn NETSCAPE_SPKI_free(x: *mut NetscapeSpki);
    fn NETSCAPE_SPKI_set_pubkey(x: *mut NetscapeSpki, pkey: *mut sys::EVP_PKEY) -> c_int;
    fn NETSCAPE_SPKI_sign(
        x: *mut NetscapeSpki,
        pkey: *mut sys::EVP_PKEY,
        md: *const sys::EVP_MD,
    ) -> c_int;
    fn NETSCAPE_SPKI_b64_encode(x: *mut NetscapeSpki) -> *mut c_char;
    fn NETSCAPE_SPKI_b64_decode(s: *const c_char, len: c_int) -> *mut NetscapeSpki;
    fn NETSCAPE_SPKI_verify(x: *mut NetscapeSpki, pkey: *mut sys::EVP_PKEY) -> c_int;
    fn X509_PUBKEY_get(k: *mut c_void) -> *mut sys::EVP_PKEY;

    // PKCS7/CMS. openssl-sys carries the read/write entry points but not the
    // stack accessors, the DER writers or the CMS variants php-src uses.
    fn BIO_printf(b: *mut sys::BIO, fmt: *const c_char, ...) -> c_int;
    fn PEM_write_bio_X509_CRL(b: *mut sys::BIO, x: *const sys::X509_CRL) -> c_int;
    fn OBJ_obj2nid(o: *const c_void) -> c_int;
    fn CMS_get0_type(cms: *const sys::CMS_ContentInfo) -> *const c_void;
    fn CMS_get0_signers(cms: *mut sys::CMS_ContentInfo) -> *mut sys::stack_st_X509;
    fn CMS_get1_certs(cms: *mut sys::CMS_ContentInfo) -> *mut sys::stack_st_X509;
    fn CMS_get1_crls(cms: *mut sys::CMS_ContentInfo) -> *mut sys::stack_st_X509_CRL;
    fn CMS_final(
        cms: *mut sys::CMS_ContentInfo,
        data: *mut sys::BIO,
        dcont: *mut sys::BIO,
        flags: c_uint,
    ) -> c_int;
    fn SMIME_write_CMS(
        bio: *mut sys::BIO,
        cms: *mut sys::CMS_ContentInfo,
        data: *mut sys::BIO,
        flags: c_int,
    ) -> c_int;
    fn i2d_CMS_bio(b: *mut sys::BIO, cms: *mut sys::CMS_ContentInfo) -> c_int;
    fn PEM_write_bio_CMS_stream(
        b: *mut sys::BIO,
        cms: *mut sys::CMS_ContentInfo,
        data: *mut sys::BIO,
        flags: c_int,
    ) -> c_int;
    fn d2i_CMS_bio(
        b: *mut sys::BIO,
        cms: *mut *mut sys::CMS_ContentInfo,
    ) -> *mut sys::CMS_ContentInfo;
    fn SMIME_read_CMS_ex(
        bio: *mut sys::BIO,
        flags: c_int,
        bcont: *mut *mut sys::BIO,
        cms: *mut *mut sys::CMS_ContentInfo,
    ) -> *mut sys::CMS_ContentInfo;
}

extern "C" fn x509_free_cb(p: *mut c_void) {
    unsafe { sys::X509_free(p as *mut sys::X509) };
}

extern "C" fn general_name_free_cb(p: *mut c_void) {
    unsafe { sys::GENERAL_NAME_free(p as *mut sys::GENERAL_NAME) };
}

extern "C" fn x509_crl_free_cb(p: *mut c_void) {
    unsafe { sys::X509_CRL_free(p as *mut sys::X509_CRL) };
}

// ---- small helpers --------------------------------------------------------------------------------

fn zs(b: impl Into<Vec<u8>>) -> Zval {
    Zval::Str(ZStr::new(b.into()))
}

fn warn(vm: &mut Vm, msg: impl AsRef<str>) {
    let name = vm.current_function_name();
    vm.warn(format!("{name}(): {}", msg.as_ref()));
}

fn bytes_of(vm: &mut Vm, args: &CallArgs, i: usize) -> Vec<u8> {
    match args.get(i).as_deref() {
        Some(Zval::Str(s)) => s.to_vec(),
        Some(v) => vm.zval_to_bytes_silent(v),
        None => Vec::new(),
    }
}

fn long_of(args: &CallArgs, i: usize, default: i64) -> i64 {
    match args.get(i) {
        Some(v) if !v.is_undef() => crate::vm::ops::to_long(&v.deref()),
        _ => default,
    }
}

/// `ZEND_TRY_ASSIGN_REF_*`: assign an out parameter, ignoring a non-reference.
fn set_ref(args: &CallArgs, i: usize, v: Zval) {
    if let Some(Zval::Ref(r)) = args.get(i).as_deref() {
        r.set(v);
    }
}

fn cstr(bytes: &[u8]) -> CString {
    CString::new(bytes).unwrap_or_default()
}

/// `php_openssl_store_errors()`: drain libcrypto's queue into the 16-entry ring.
pub fn store_errors(vm: &mut Vm) {
    loop {
        let code = unsafe { sys::ERR_get_error() };
        if code == 0 {
            return;
        }
        if vm.ext.openssl_errors.len() == ERR_RING_MAX {
            vm.ext.openssl_errors.pop_front();
        }
        vm.ext.openssl_errors.push_back(code);
    }
}

fn copy_err_string(code: u64) -> String {
    let mut buf: [c_char; 256] = [0; 256];
    unsafe { ERR_error_string_n(code as c_ulong, buf.as_mut_ptr(), buf.len()) };
    let s = unsafe { CStr::from_ptr(buf.as_ptr()) };
    s.to_string_lossy().into_owned()
}

// ---- cipher lookup ---------------------------------------------------------------------------------

/// `php_openssl_get_evp_cipher_by_name`: the legacy name table first, then a
/// provider fetch in the default library context.
fn cipher_by_name(name: &[u8]) -> Option<*mut sys::EVP_CIPHER> {
    let cname = cstr(name);
    let legacy = unsafe { OBJ_NAME_get(cname.as_ptr(), OBJ_NAME_TYPE_CIPHER_METH) };
    if !legacy.is_null() {
        return Some(legacy as *mut sys::EVP_CIPHER);
    }
    let fetched =
        unsafe { sys::EVP_CIPHER_fetch(std::ptr::null_mut(), cname.as_ptr(), std::ptr::null()) };
    (!fetched.is_null()).then_some(fetched)
}

fn md_by_name(name: &[u8]) -> Option<*mut sys::EVP_MD> {
    let cname = cstr(name);
    let legacy = unsafe { OBJ_NAME_get(cname.as_ptr(), OBJ_NAME_TYPE_MD_METH) };
    if !legacy.is_null() {
        return Some(legacy as *mut sys::EVP_MD);
    }
    let fetched =
        unsafe { sys::EVP_MD_fetch(std::ptr::null_mut(), cname.as_ptr(), std::ptr::null()) };
    (!fetched.is_null()).then_some(fetched)
}

fn release_cipher(c: *mut sys::EVP_CIPHER) {
    unsafe { sys::EVP_CIPHER_free(c) };
}

fn release_md(m: *mut sys::EVP_MD) {
    unsafe { sys::EVP_MD_free(m) };
}

/// `php_openssl_load_cipher_mode`.
#[derive(Default)]
struct CipherMode {
    is_aead: bool,
    is_single_run_aead: bool,
    set_tag_length_always: bool,
    set_tag_length_when_encrypting: bool,
}

fn load_cipher_mode(cipher: *const sys::EVP_CIPHER) -> CipherMode {
    let mut mode = CipherMode::default();
    let m = unsafe { EVP_CIPHER_get_mode(cipher) };
    match m {
        EVP_CIPH_GCM_MODE | EVP_CIPH_CCM_MODE | EVP_CIPH_OCB_MODE => {
            mode.is_aead = true;
            mode.set_tag_length_always = m == EVP_CIPH_OCB_MODE;
            mode.set_tag_length_when_encrypting = m == EVP_CIPH_CCM_MODE;
            mode.is_single_run_aead = m == EVP_CIPH_CCM_MODE;
        }
        _ if unsafe { sys::EVP_CIPHER_nid(cipher) } == NID_chacha20_poly1305 => {
            mode.is_aead = true;
        }
        _ => {}
    }
    mode
}

// ---- the cipher state machine (php_openssl_cipher_init/update) --------------------------------------

struct CipherIo {
    ctx: *mut sys::EVP_CIPHER_CTX,
    mode: CipherMode,
    cipher: *mut sys::EVP_CIPHER,
    /// libcrypto allocations released by Drop
    key: Option<Vec<u8>>,
    #[allow(dead_code)] // keeps the IV buffer alive for the ctx
    iv: Option<Vec<u8>>,
}

impl Drop for CipherIo {
    fn drop(&mut self) {
        unsafe {
            if !self.ctx.is_null() {
                EVP_CIPHER_CTX_reset(self.ctx);
                sys::EVP_CIPHER_CTX_free(self.ctx);
            }
        }
        release_cipher(self.cipher);
    }
}

impl CipherIo {
    /// `php_openssl_cipher_init`.
    #[allow(
        clippy::too_many_arguments,
        reason = "The function forwards explicit OpenSSL initialization parameters"
    )]
    fn init(
        vm: &mut Vm,
        cipher: *mut sys::EVP_CIPHER,
        ctx: *mut sys::EVP_CIPHER_CTX,
        password: &[u8],
        iv: &[u8],
        tag: Option<&[u8]>,
        tag_len: i64,
        options: i64,
        enc: bool,
    ) -> Result<CipherIo, ()> {
        let mode = load_cipher_mode(cipher);
        let iv_required = unsafe { sys::EVP_CIPHER_iv_length(cipher) }.max(0) as usize;
        if enc && iv.is_empty() && iv_required > 0 && !mode.is_aead {
            warn(
                vm,
                "Using an empty Initialization Vector (iv) is potentially insecure and not recommended",
            );
        }
        if unsafe {
            sys::EVP_CipherInit_ex(
                ctx,
                cipher,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                enc as c_int,
            )
        } == 0
        {
            store_errors(vm);
            return Err(());
        }
        // php_openssl_validate_iv
        let mut iv_buf: Vec<u8> = iv.to_vec();
        if mode.is_aead {
            if unsafe {
                sys::EVP_CIPHER_CTX_ctrl(
                    ctx,
                    EVP_CTRL_AEAD_SET_IVLEN,
                    iv.len() as c_int,
                    std::ptr::null_mut(),
                )
            } <= 0
            {
                warn(vm, "Setting of IV length for AEAD mode failed");
                return Err(());
            }
        } else if iv.len() != iv_required {
            if iv.is_empty() {
                // BC behavior: a zero-filled IV of the required length
                iv_buf = vec![0; iv_required];
            } else if iv.len() < iv_required {
                warn(
                    vm,
                    format!(
                        "IV passed is only {} bytes long, cipher expects an IV of precisely {} bytes, padding with \\0",
                        iv.len(),
                        iv_required
                    ),
                );
                iv_buf = iv.to_vec();
                iv_buf.resize(iv_required, 0);
            } else {
                warn(
                    vm,
                    format!(
                        "IV passed is {} bytes long which is longer than the {} expected by selected cipher, truncating",
                        iv.len(),
                        iv_required
                    ),
                );
                iv_buf.truncate(iv_required);
            }
        }
        if (mode.set_tag_length_always || (enc && mode.set_tag_length_when_encrypting))
            && unsafe {
                sys::EVP_CIPHER_CTX_ctrl(
                    ctx,
                    EVP_CTRL_AEAD_SET_TAG,
                    tag_len as c_int,
                    std::ptr::null_mut(),
                )
            } <= 0
        {
            warn(vm, "Setting tag length for AEAD cipher failed");
            return Err(());
        }
        if !enc && let Some(t) = tag.filter(|t| !t.is_empty()) {
            if !mode.is_aead {
                warn(
                    vm,
                    "The tag cannot be used because the cipher algorithm does not support AEAD",
                );
            } else if unsafe {
                sys::EVP_CIPHER_CTX_ctrl(
                    ctx,
                    EVP_CTRL_AEAD_SET_TAG,
                    t.len() as c_int,
                    t.as_ptr() as *mut c_void,
                )
            } <= 0
            {
                warn(vm, "Setting tag for AEAD cipher decryption failed");
                return Err(());
            }
        }
        // check and set key
        let key_len = unsafe { sys::EVP_CIPHER_key_length(cipher) }.max(0) as usize;
        let mut key = password.to_vec();
        if key_len > key.len() {
            if options & OPENSSL_DONT_ZERO_PAD_KEY != 0
                && unsafe { sys::EVP_CIPHER_CTX_set_key_length(ctx, key.len() as c_int) } == 0
            {
                store_errors(vm);
                warn(vm, "Key length cannot be set for the cipher algorithm");
                return Err(());
            }
            key.resize(key_len, 0);
        } else if key.len() > key_len
            && unsafe { sys::EVP_CIPHER_CTX_set_key_length(ctx, key.len() as c_int) } == 0
        {
            store_errors(vm);
        }
        if unsafe {
            sys::EVP_CipherInit_ex(
                ctx,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                key.as_ptr(),
                iv_buf.as_ptr(),
                enc as c_int,
            )
        } == 0
        {
            store_errors(vm);
            return Err(());
        }
        if options & OPENSSL_ZERO_PADDING != 0 {
            unsafe { sys::EVP_CIPHER_CTX_set_padding(ctx, 0) };
        }
        Ok(CipherIo {
            ctx,
            mode,
            cipher,
            key: Some(key),
            iv: Some(iv_buf),
        })
    }

    /// `php_openssl_cipher_update`: AAD first, then the data.
    fn update(&mut self, vm: &mut Vm, data: &[u8], aad: &[u8], enc: bool) -> Result<Vec<u8>, ()> {
        if let Some(key) = self.key.take() {
            self.key = Some(key);
        }
        let mut i: c_int = 0;
        if self.mode.is_single_run_aead
            && unsafe {
                sys::EVP_CipherUpdate(
                    self.ctx,
                    std::ptr::null_mut(),
                    &mut i,
                    std::ptr::null(),
                    data.len() as c_int,
                )
            } == 0
        {
            store_errors(vm);
            warn(vm, "Setting of data length failed");
            return Err(());
        }
        if self.mode.is_aead
            && unsafe {
                sys::EVP_CipherUpdate(
                    self.ctx,
                    std::ptr::null_mut(),
                    &mut i,
                    aad.as_ptr(),
                    aad.len() as c_int,
                )
            } == 0
        {
            store_errors(vm);
            warn(vm, "Setting of additional application data failed");
            return Err(());
        }
        let block = unsafe { sys::EVP_CIPHER_block_size(self.cipher) }.max(1) as usize;
        let mut outlen = data.len() + block;
        if unsafe { EVP_CIPHER_get_mode(self.cipher) } == EVP_CIPH_WRAP_MODE {
            outlen += block;
        }
        let mut out = vec![0u8; outlen];
        let _ = enc;
        if unsafe {
            sys::EVP_CipherUpdate(
                self.ctx,
                out.as_mut_ptr(),
                &mut i,
                data.as_ptr(),
                data.len() as c_int,
            )
        } == 0
        {
            store_errors(vm);
            return Err(());
        }
        out.truncate(i.max(0) as usize);
        Ok(out)
    }

    fn final_encrypt(&mut self, vm: &mut Vm, out: &mut Vec<u8>) -> bool {
        let block = unsafe { sys::EVP_CIPHER_block_size(self.cipher) }.max(1) as usize;
        let start = out.len();
        out.resize(start + block, 0);
        let mut i: c_int = 0;
        let ok = unsafe { sys::EVP_EncryptFinal_ex(self.ctx, out.as_mut_ptr().add(start), &mut i) };
        if ok == 0 {
            store_errors(vm);
            return false;
        }
        out.truncate(start + i.max(0) as usize);
        true
    }

    fn final_decrypt(&mut self, vm: &mut Vm, out: &mut Vec<u8>) -> bool {
        let block = unsafe { sys::EVP_CIPHER_block_size(self.cipher) }.max(1) as usize;
        let start = out.len();
        out.resize(start + block, 0);
        let mut i: c_int = 0;
        let ok = unsafe { sys::EVP_DecryptFinal_ex(self.ctx, out.as_mut_ptr().add(start), &mut i) };
        if ok == 0 {
            store_errors(vm);
            return false;
        }
        out.truncate(start + i.max(0) as usize);
        true
    }
}

fn new_cipher_ctx() -> Option<*mut sys::EVP_CIPHER_CTX> {
    let ctx = unsafe { sys::EVP_CIPHER_CTX_new() };
    (!ctx.is_null()).then_some(ctx)
}

// ---- openssl_encrypt / openssl_decrypt ---------------------------------------------------------------

fn openssl_encrypt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    let method = bytes_of(vm, args, 1);
    let password = bytes_of(vm, args, 2);
    let options = long_of(args, 3, 0);
    let iv = bytes_of(vm, args, 4);
    let aad = bytes_of(vm, args, 6);
    let tag_len = long_of(args, 7, 16);
    // Zend tests the zval pointer: only an omitted $tag is the missing-tag case, an explicit
    // null still receives the tag. Use the count from before argument preparation filled in defaults.
    let nargs = vm
        .frames
        .last()
        .map(|f| f.num_args as usize)
        .unwrap_or(args.len());
    let tag_arg = if nargs >= 6 {
        args.get(5).as_deref().cloned()
    } else {
        None
    };

    let Some(cipher) = cipher_by_name(&method) else {
        warn(vm, "Unknown cipher algorithm");
        return Zval::Bool(false);
    };
    let Some(ctx) = new_cipher_ctx() else {
        release_cipher(cipher);
        warn(vm, "Failed to create cipher context");
        return Zval::Bool(false);
    };
    let mut io = match CipherIo::init(
        vm, cipher, ctx, &password, &iv, None, tag_len, options, true,
    ) {
        Ok(io) => io,
        Err(()) => return Zval::Bool(false),
    };
    let mut out = match io.update(vm, &data, &aad, true) {
        Ok(o) => o,
        Err(()) => return Zval::Bool(false),
    };
    if !io.final_encrypt(vm, &mut out) {
        return Zval::Bool(false);
    }
    let result = if options & OPENSSL_RAW_DATA != 0 {
        out
    } else {
        base64::engine::general_purpose::STANDARD
            .encode(&out)
            .into_bytes()
    };
    if io.mode.is_aead {
        if tag_arg.is_some() {
            let len = tag_len.max(0) as usize;
            let mut tag = vec![0u8; len];
            if unsafe {
                sys::EVP_CIPHER_CTX_ctrl(
                    io.ctx,
                    EVP_CTRL_AEAD_GET_TAG,
                    len as c_int,
                    tag.as_mut_ptr() as *mut c_void,
                )
            } > 0
            {
                set_ref(args, 5, zs(tag));
            } else {
                warn(vm, "Retrieving verification tag failed");
                return Zval::Bool(false);
            }
        } else {
            warn(vm, "A tag should be provided when using AEAD mode");
            return Zval::Bool(false);
        }
    } else if tag_arg.is_some() {
        set_ref(args, 5, Zval::Null);
    }
    zs(result)
}

fn openssl_decrypt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    let method = bytes_of(vm, args, 1);
    let password = bytes_of(vm, args, 2);
    let options = long_of(args, 3, 0);
    let iv = bytes_of(vm, args, 4);
    // `s!` — null means no tag
    let tag = match args.get(5).as_deref() {
        Some(Zval::Null) | None => None,
        Some(Zval::Str(s)) => Some(s.to_vec()),
        Some(v) => Some(vm.zval_to_bytes_silent(&v.deref())),
    };
    let aad = bytes_of(vm, args, 6);

    if method.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let Some(cipher) = cipher_by_name(&method) else {
        warn(vm, "Unknown cipher algorithm");
        return Zval::Bool(false);
    };
    let Some(ctx) = new_cipher_ctx() else {
        release_cipher(cipher);
        warn(vm, "Failed to create cipher context");
        return Zval::Bool(false);
    };
    let input = if options & OPENSSL_RAW_DATA != 0 {
        data
    } else {
        match crate::builtins::hash::base64_decode(&data, false) {
            Some(d) => d,
            None => {
                warn(vm, "Failed to base64 decode the input");
                release_cipher(cipher);
                unsafe { sys::EVP_CIPHER_CTX_free(ctx) };
                return Zval::Bool(false);
            }
        }
    };
    let tag_slice = tag.as_deref();
    let tag_len = tag_slice.map(|t| t.len() as i64).unwrap_or(0);
    let mut io = match CipherIo::init(
        vm, cipher, ctx, &password, &iv, tag_slice, tag_len, options, false,
    ) {
        Ok(io) => io,
        Err(()) => return Zval::Bool(false),
    };
    let mut out = match io.update(vm, &input, &aad, false) {
        Ok(o) => o,
        Err(()) => return Zval::Bool(false),
    };
    if !io.mode.is_single_run_aead && !io.final_decrypt(vm, &mut out) {
        return Zval::Bool(false);
    }
    zs(out)
}

fn openssl_cipher_iv_length(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let method = bytes_of(vm, args, 0);
    if method.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(cipher) = cipher_by_name(&method) else {
        warn(vm, "Unknown cipher algorithm");
        return Zval::Bool(false);
    };
    let len = unsafe { sys::EVP_CIPHER_iv_length(cipher) };
    release_cipher(cipher);
    Zval::Long(len as i64)
}

fn openssl_cipher_key_length(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let method = bytes_of(vm, args, 0);
    if method.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(cipher) = cipher_by_name(&method) else {
        warn(vm, "Unknown cipher algorithm");
        return Zval::Bool(false);
    };
    let len = unsafe { sys::EVP_CIPHER_key_length(cipher) };
    release_cipher(cipher);
    Zval::Long(len as i64)
}

// ---- method lists ------------------------------------------------------------------------------------

extern "C" fn md_name_cb(name: *const ObjName, arg: *mut c_void) {
    let out = unsafe { &mut *(arg as *mut Vec<Vec<u8>>) };
    if unsafe { (*name).alias } == 0 {
        let s = unsafe { CStr::from_ptr((*name).name) };
        out.push(s.to_bytes().to_vec());
    }
}

extern "C" fn md_name_alias_cb(name: *const ObjName, arg: *mut c_void) {
    let out = unsafe { &mut *(arg as *mut Vec<Vec<u8>>) };
    let s = unsafe { CStr::from_ptr((*name).name) };
    out.push(s.to_bytes().to_vec());
}

fn openssl_get_md_methods(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let aliases = has_arg(args, 0) && crate::vm::ops::truthy(&arg(args, 0));
    let mut names: Vec<Vec<u8>> = Vec::new();
    let cb = if aliases {
        md_name_alias_cb
    } else {
        md_name_cb
    };
    unsafe {
        OBJ_NAME_do_all_sorted(
            OBJ_NAME_TYPE_MD_METH,
            cb,
            &mut names as *mut _ as *mut c_void,
        )
    };
    let _ = vm;
    Zval::arr(ZArray::from_list(names.into_iter().map(zs).collect()))
}

extern "C" fn cipher_name_cb(cipher: *mut sys::EVP_CIPHER, arg: *mut c_void) {
    let out = unsafe { &mut *(arg as *mut Vec<Vec<u8>>) };
    let n = unsafe { EVP_CIPHER_get0_name(cipher) };
    if !n.is_null() {
        let s = unsafe { CStr::from_ptr(n) };
        out.push(s.to_bytes().to_ascii_lowercase());
    }
}

extern "C" fn cipher_alias_cb(name: *const c_char, arg: *mut c_void) {
    let out = unsafe { &mut *(arg as *mut Vec<Vec<u8>>) };
    if !name.is_null() {
        let s = unsafe { CStr::from_ptr(name) };
        out.push(s.to_bytes().to_ascii_lowercase());
    }
}

extern "C" fn cipher_alias_all_cb(cipher: *mut sys::EVP_CIPHER, arg: *mut c_void) {
    unsafe { EVP_CIPHER_names_do_all(cipher, cipher_alias_cb, arg) };
}

fn openssl_get_cipher_methods(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let aliases = has_arg(args, 0) && crate::vm::ops::truthy(&arg(args, 0));
    let mut names: Vec<Vec<u8>> = Vec::new();
    let cb = if aliases {
        cipher_alias_all_cb
    } else {
        cipher_name_cb
    };
    unsafe {
        EVP_CIPHER_do_all_provided(
            std::ptr::null_mut(),
            cb,
            &mut names as *mut _ as *mut c_void,
        )
    };
    names.sort();
    let _ = vm;
    Zval::arr(ZArray::from_list(names.into_iter().map(zs).collect()))
}

fn openssl_get_curve_names(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut curves: Vec<EcBuiltinCurve> = Vec::new();
    let n = unsafe { EC_get_builtin_curves(std::ptr::null_mut(), 0) };
    curves.reserve(n);
    for _ in 0..n {
        curves.push(EcBuiltinCurve {
            nid: 0,
            comment: std::ptr::null(),
        });
    }
    if unsafe { EC_get_builtin_curves(curves.as_mut_ptr(), n) } == 0 {
        return Zval::Bool(false);
    }
    let mut out = Vec::new();
    for c in &curves {
        let sn = unsafe { sys::OBJ_nid2sn(c.nid) };
        if !sn.is_null() {
            out.push(zs(unsafe { CStr::from_ptr(sn) }.to_bytes().to_vec()));
        }
    }
    let _ = vm;
    Zval::arr(ZArray::from_list(out))
}

// ---- digest / pbkdf2 / random ------------------------------------------------------------------------

fn openssl_digest(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    let method = bytes_of(vm, args, 1);
    let raw = has_arg(args, 2) && crate::vm::ops::truthy(&arg(args, 2));
    let Some(md) = md_by_name(&method) else {
        warn(vm, "Unknown digest algorithm");
        return Zval::Bool(false);
    };
    let mut out = vec![0u8; unsafe { sys::EVP_MD_size(md) }.max(0) as usize];
    let ctx = unsafe { sys::EVP_MD_CTX_new() };
    let mut len: c_uint = 0;
    let ok = !ctx.is_null()
        && unsafe { sys::EVP_DigestInit(ctx, md) } != 0
        && unsafe { sys::EVP_DigestUpdate(ctx, data.as_ptr() as *const c_void, data.len()) } != 0
        && unsafe { sys::EVP_DigestFinal(ctx, out.as_mut_ptr(), &mut len) } != 0;
    if !ctx.is_null() {
        unsafe { sys::EVP_MD_CTX_free(ctx) };
    }
    release_md(md);
    if !ok {
        store_errors(vm);
        return Zval::Bool(false);
    }
    out.truncate(len as usize);
    if raw {
        zs(out)
    } else {
        zs(crate::builtins::hash::hex(&out))
    }
}

fn openssl_pbkdf2(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let password = bytes_of(vm, args, 0);
    let salt = bytes_of(vm, args, 1);
    let key_length = long_of(args, 2, 0);
    let iterations = long_of(args, 3, 0);
    let method = bytes_of(vm, args, 4);

    if key_length <= 0 {
        vm.arg_value_error(3, "must be greater than 0");
        return Zval::Null;
    }
    let md = if method.is_empty() {
        md_by_name(b"SHA1")
    } else {
        md_by_name(&method)
    };
    let Some(md) = md else {
        warn(vm, "Unknown digest algorithm");
        return Zval::Bool(false);
    };
    let mut out = vec![0u8; key_length as usize];
    let rc = unsafe {
        sys::PKCS5_PBKDF2_HMAC(
            password.as_ptr() as *const c_char,
            password.len() as c_int,
            salt.as_ptr(),
            salt.len() as c_int,
            iterations as c_int,
            md,
            key_length as c_int,
            out.as_mut_ptr(),
        )
    };
    release_md(md);
    if rc == 1 {
        zs(out)
    } else {
        store_errors(vm);
        Zval::Bool(false)
    }
}

fn openssl_random_pseudo_bytes(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let len = long_of(args, 0, 0);
    if len <= 0 {
        vm.arg_value_error(1, "must be greater than 0");
        return Zval::Null;
    }
    if len > i32::MAX as i64 {
        vm.arg_value_error(1, &format!("must be less than or equal to {}", i32::MAX));
        return Zval::Null;
    }
    let mut buf = vec![0u8; len as usize];
    if unsafe { sys::RAND_bytes(buf.as_mut_ptr(), len as c_int) } <= 0 {
        store_errors(vm);
        if has_arg(args, 1) {
            set_ref(args, 1, Zval::Bool(false));
        }
        vm.throw_error("Exception", "Error reading from source device");
        return Zval::Null;
    }
    if has_arg(args, 1) {
        set_ref(args, 1, Zval::Bool(true));
    }
    zs(buf)
}

fn openssl_error_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    store_errors(vm);
    match vm.ext.openssl_errors.pop_front() {
        Some(code) if code != 0 => zs(copy_err_string(code).into_bytes()),
        _ => Zval::Bool(false),
    }
}

fn openssl_get_cert_locations(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut a = ZArray::new();
    let push_str = |a: &mut ZArray, k: &str, p: *const c_char| {
        let v = if p.is_null() {
            Vec::new()
        } else {
            unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
        };
        a.set(Key::from(k), zs(v));
    };
    unsafe {
        push_str(
            &mut a,
            "default_cert_file",
            sys::X509_get_default_cert_file(),
        );
        push_str(
            &mut a,
            "default_cert_file_env",
            sys::X509_get_default_cert_file_env(),
        );
        push_str(&mut a, "default_cert_dir", sys::X509_get_default_cert_dir());
        push_str(
            &mut a,
            "default_cert_dir_env",
            sys::X509_get_default_cert_dir_env(),
        );
        push_str(
            &mut a,
            "default_private_dir",
            X509_get_default_private_dir(),
        );
        push_str(
            &mut a,
            "default_default_cert_area",
            X509_get_default_cert_area(),
        );
    }
    for k in ["openssl.cafile", "openssl.capath"] {
        let v = vm
            .ini
            .get(k.as_bytes())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        a.set(
            Key::from(if k.ends_with("cafile") {
                "ini_cafile"
            } else {
                "ini_capath"
            }),
            zs(v),
        );
    }
    Zval::arr(a)
}

// ---- the three opaque handle classes ---------------------------------------------------------------

pub struct PkeyData {
    pub key: *mut sys::EVP_PKEY,
    pub is_private: bool,
}

impl Drop for PkeyData {
    fn drop(&mut self) {
        if !self.key.is_null() {
            unsafe { sys::EVP_PKEY_free(self.key) };
        }
    }
}

pub struct CertData {
    pub x509: *mut sys::X509,
}

impl Drop for CertData {
    fn drop(&mut self) {
        if !self.x509.is_null() {
            unsafe { sys::X509_free(self.x509) };
        }
    }
}

pub struct CsrData {
    pub req: *mut sys::X509_REQ,
}

impl Drop for CsrData {
    fn drop(&mut self) {
        if !self.req.is_null() {
            unsafe { sys::X509_REQ_free(self.req) };
        }
    }
}

fn create_pkey(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(PkeyData {
        key: std::ptr::null_mut(),
        is_private: false,
    }))
}

fn create_cert(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(CertData {
        x509: std::ptr::null_mut(),
    }))
}

fn create_csr(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(CsrData {
        req: std::ptr::null_mut(),
    }))
}

pub static PKEY_CLASS: BuiltinClass = BuiltinClass {
    name: "opensslasymmetrickey",
    methods: &[],
    create: Some(create_pkey),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some(
        "Cannot directly construct OpenSSLAsymmetricKey, use openssl_pkey_new() instead",
    ),
};

pub static CERT_CLASS: BuiltinClass = BuiltinClass {
    name: "opensslcertificate",
    methods: &[],
    create: Some(create_cert),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some(
        "Cannot directly construct OpenSSLCertificate, use openssl_x509_read() instead",
    ),
};

pub static CSR_CLASS: BuiltinClass = BuiltinClass {
    name: "opensslcertificatesigningrequest",
    methods: &[],
    create: Some(create_csr),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some(
        "Cannot directly construct OpenSSLCertificateSigningRequest, use openssl_csr_new() instead",
    ),
};

fn pkey_of(v: &Zval) -> Option<(*mut sys::EVP_PKEY, bool)> {
    v.as_obj()
        .and_then(|o| o.native::<PkeyData, _>(|d| (d.key, d.is_private)))
}

fn cert_of(v: &Zval) -> Option<*mut sys::X509> {
    v.as_obj().and_then(|o| o.native::<CertData, _>(|d| d.x509))
}

fn csr_of(v: &Zval) -> Option<*mut sys::X509_REQ> {
    v.as_obj().and_then(|o| o.native::<CsrData, _>(|d| d.req))
}

/// `X509_STORE_CTX_set_error` with a raw verify code; net/tls.rs's verify
/// callback needs it and that module denies unsafe code.
pub(crate) fn set_x509_ctx_error(ctx: &mut openssl::x509::X509StoreContextRef, code: i32) {
    // from_raw is unsafe only because an invalid code makes error_string
    // touch static tables out of bounds; callers pass X509_V_ERR_* constants
    ctx.set_error(unsafe { openssl::x509::X509VerifyResult::from_raw(code) });
}

fn new_pkey_obj(vm: &mut Vm, key: *mut sys::EVP_PKEY, is_private: bool) -> Zval {
    let Some(ce) = vm.find_class(b"OpenSSLAsymmetricKey") else {
        unsafe { sys::EVP_PKEY_free(key) };
        return Zval::Bool(false);
    };
    let o = vm.instantiate_raw(&ce);
    o.native::<PkeyData, _>(|d| {
        d.key = key;
        d.is_private = is_private;
    });
    Zval::Obj(o)
}

/// Extract public key portion by round-tripping through PEM
/// (`php_openssl_extract_public_key`): a keypair object keeps its private part otherwise.
fn extract_public_key(pkey: *mut sys::EVP_PKEY) -> *mut sys::EVP_PKEY {
    unsafe {
        let bio = sys::BIO_new(sys::BIO_s_mem());
        if bio.is_null() || sys::PEM_write_bio_PUBKEY(bio, pkey) == 0 {
            if !bio.is_null() {
                BIO_free(bio);
            }
            return std::ptr::null_mut();
        }
        let pub_key =
            sys::PEM_read_bio_PUBKEY(bio, std::ptr::null_mut(), None, std::ptr::null_mut());
        BIO_free(bio);
        pub_key
    }
}

fn new_cert_obj(vm: &mut Vm, x509: *mut sys::X509) -> Zval {
    let Some(ce) = vm.find_class(b"OpenSSLCertificate") else {
        unsafe { sys::X509_free(x509) };
        return Zval::Bool(false);
    };
    let o = vm.instantiate_raw(&ce);
    o.native::<CertData, _>(|d| d.x509 = x509);
    Zval::Obj(o)
}

/// `new_cert_obj` from PEM, for the TLS stream metadata path.
pub fn cert_object_in(vm: &mut Vm, pem: &[u8]) -> Option<Zval> {
    let x = x509_from_bytes(pem);
    if x.is_null() {
        return None;
    }
    Some(new_cert_obj(vm, x))
}

fn new_csr_obj(vm: &mut Vm, req: *mut sys::X509_REQ) -> Zval {
    let Some(ce) = vm.find_class(b"OpenSSLCertificateSigningRequest") else {
        unsafe { sys::X509_REQ_free(req) };
        return Zval::Bool(false);
    };
    let o = vm.instantiate_raw(&ce);
    o.native::<CsrData, _>(|d| d.req = req);
    Zval::Obj(o)
}

// ---- config file handling (php_openssl_parse_config) ------------------------------------------------

const KEYTYPE_DEFAULT: i64 = 0;
const KEYTYPE_EC: i64 = 3;
const KEYTYPE_X25519: i64 = 4;
const KEYTYPE_ED25519: i64 = 5;
const KEYTYPE_X448: i64 = 6;
const KEYTYPE_ED448: i64 = 7;

fn default_conf_filename() -> Vec<u8> {
    for var in ["OPENSSL_CONF", "SSLEAY_CONF"] {
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
        {
            return v.into_bytes();
        }
    }
    let area = unsafe { X509_get_default_cert_area() };
    let mut out = if area.is_null() {
        Vec::new()
    } else {
        unsafe { CStr::from_ptr(area) }.to_bytes().to_vec()
    };
    out.extend_from_slice(b"/openssl.cnf");
    out
}

fn conf_get_string(conf: *mut sys::CONF, group: Option<&[u8]>, name: &str) -> Option<Vec<u8>> {
    let cname = cstr(name.as_bytes());
    let cgroup = group.map(cstr);
    let gptr = cgroup.as_ref().map_or(std::ptr::null(), |g| g.as_ptr());
    unsafe {
        ERR_set_mark();
        let s = NCONF_get_string(conf, gptr, cname.as_ptr());
        ERR_pop_to_mark();
        (!s.is_null()).then(|| CStr::from_ptr(s).to_bytes().to_vec())
    }
}

fn conf_get_number(conf: *mut sys::CONF, group: Option<&[u8]>, name: &str) -> i64 {
    let cname = cstr(name.as_bytes());
    let cgroup = group.map(cstr);
    let gptr = cgroup.as_ref().map_or(std::ptr::null(), |g| g.as_ptr());
    let mut res: c_long = 0;
    unsafe {
        ERR_set_mark();
        NCONF_get_number_e(conf, gptr, cname.as_ptr(), &mut res);
        ERR_pop_to_mark();
    }
    res as i64
}

struct Req {
    conf: *mut sys::CONF,
    section: Vec<u8>,
    digest_name: Option<Vec<u8>>,
    digest: *mut sys::EVP_MD,
    digest_is_null: bool,
    extensions_section: Option<Vec<u8>>,
    request_extensions_section: Option<Vec<u8>>,
    priv_key_bits: i64,
    priv_key_type: i64,
    priv_key_encrypt: bool,
    priv_key_encrypt_cipher: *mut sys::EVP_CIPHER,
    curve_name: c_int,
    priv_key: *mut sys::EVP_PKEY,
}

impl Drop for Req {
    fn drop(&mut self) {
        if !self.conf.is_null() {
            unsafe { sys::NCONF_free(self.conf) };
        }
        if !self.privey().is_null() {
            unsafe { sys::EVP_PKEY_free(self.priv_key) };
        }
        if !self.digest.is_null() && !self.digest_is_null {
            release_md(self.digest);
        }
        if !self.priv_key_encrypt_cipher.is_null() {
            release_cipher(self.priv_key_encrypt_cipher);
        }
    }
}

impl Req {
    fn privey(&self) -> *mut sys::EVP_PKEY {
        self.priv_key
    }
}

fn opts_str(opts: Option<&ArrayHandle>, key: &str) -> Option<Vec<u8>> {
    match &*opts?.get_str(key.as_bytes())? {
        Zval::Str(s) => Some(s.to_vec()),
        _ => None,
    }
}

fn opts_long(opts: Option<&ArrayHandle>, key: &str) -> Option<i64> {
    match &*opts?.get_str(key.as_bytes())? {
        Zval::Long(l) => Some(*l),
        _ => None,
    }
}

/// `php_openssl_parse_config`. Returns `None` on the C `FAILURE` paths, which
/// all callers treat as "return false".
fn parse_config(vm: &mut Vm, opts: Option<&ArrayHandle>) -> Option<Req> {
    let config_filename = opts_str(opts, "config").unwrap_or_else(default_conf_filename);
    let section = opts_str(opts, "config_section_name").unwrap_or_else(|| b"req".to_vec());

    let conf = unsafe { sys::NCONF_new(std::ptr::null_mut()) };
    if conf.is_null() {
        return None;
    }
    let cfile = cstr(&config_filename);
    if unsafe { NCONF_load(conf, cfile.as_ptr(), std::ptr::null_mut()) } == 0 {
        unsafe { sys::NCONF_free(conf) };
        return None;
    }
    // php_openssl_parse_config: oid_file registers extra objects; a path that
    // expand_filepath cannot produce warns (php_openssl_check_path_ex), everything
    // else about a bad file is silent.
    if let Some(oid_file) = conf_get_string(conf, None, "oid_file")
        && !oid_file.is_empty()
    {
        // the C resolves into a char[MAXPATHLEN] (main/php.h: PATH_MAX)
        match crate::builtins::fs::expand_filepath(vm, &oid_file, None) {
            Some(path) if path.len() < libc::PATH_MAX as usize => {
                if let Ok(bytes) = std::fs::read(crate::builtins::fs::os_path(&path)) {
                    let bio = unsafe {
                        sys::BIO_new_mem_buf(bytes.as_ptr() as *const c_void, bytes.len() as c_int)
                    };
                    if !bio.is_null() {
                        unsafe { OBJ_create_objects(bio) };
                        unsafe { BIO_free(bio) };
                        store_errors(vm);
                    }
                }
            }
            _ => warn(vm, "Path for oid_file option must be a valid file path"),
        }
    }
    // php_openssl_add_oid_section: config-declared OIDs become resolvable by OBJ_txt2nid.
    if let Some(oid_sect) = conf_get_string(conf, None, "oid_section") {
        let sk = unsafe { NCONF_get_section(conf, cstr(&oid_sect).as_ptr()) };
        if sk.is_null() {
            store_errors(vm);
            warn(
                vm,
                format!(
                    "Problem loading oid section {}",
                    String::from_utf8_lossy(&oid_sect)
                ),
            );
            unsafe { sys::NCONF_free(conf) };
            return None;
        }
        for i in 0..unsafe { OPENSSL_sk_num(sk) } {
            let v = unsafe { OPENSSL_sk_value(sk, i) as *const ConfValue };
            if v.is_null() || unsafe { (*v).name.is_null() || (*v).value.is_null() } {
                continue;
            }
            let (name, value) = unsafe { ((*v).name, (*v).value) };
            if unsafe { sys::OBJ_sn2nid(name) } == NID_undef
                && unsafe { OBJ_ln2nid(name) } == NID_undef
                && unsafe { sys::OBJ_create(value, name, name) } == NID_undef
            {
                store_errors(vm);
                warn(
                    vm,
                    format!(
                        "Problem creating object {}={}",
                        unsafe { CStr::from_ptr(name) }.to_string_lossy(),
                        unsafe { CStr::from_ptr(value) }.to_string_lossy()
                    ),
                );
                unsafe { sys::NCONF_free(conf) };
                return None;
            }
        }
    }
    let sect = Some(section.as_slice());
    let mut req = Req {
        conf,
        section: section.clone(),
        digest_name: opts_str(opts, "digest_alg")
            .or_else(|| conf_get_string(conf, sect, "default_md")),
        digest: std::ptr::null_mut(),
        digest_is_null: false,
        extensions_section: opts_str(opts, "x509_extensions")
            .or_else(|| conf_get_string(conf, sect, "x509_extensions")),
        request_extensions_section: opts_str(opts, "req_extensions")
            .or_else(|| conf_get_string(conf, sect, "req_extensions")),
        priv_key_bits: opts_long(opts, "private_key_bits")
            .unwrap_or_else(|| conf_get_number(conf, sect, "default_bits")),
        priv_key_type: opts_long(opts, "private_key_type").unwrap_or(KEYTYPE_DEFAULT),
        priv_key_encrypt: false,
        priv_key_encrypt_cipher: std::ptr::null_mut(),
        curve_name: NID_undef,
        priv_key: std::ptr::null_mut(),
    };

    // encrypt_key, else the config's encrypt_rsa_key / encrypt_key ("no" disables)
    req.priv_key_encrypt = match opts.and_then(|a| a.get_str(b"encrypt_key")).as_deref() {
        Some(Zval::Bool(true)) => true,
        Some(_) => false,
        None => {
            let s = conf_get_string(conf, sect, "encrypt_rsa_key")
                .or_else(|| conf_get_string(conf, sect, "encrypt_key"));
            !matches!(s.as_deref(), Some(b"no"))
        }
    };
    if req.priv_key_encrypt
        && let Some(algo) = opts_long(opts, "encrypt_key_cipher")
    {
        match cipher_from_algo(algo) {
            Some(c) => req.priv_key_encrypt_cipher = c,
            None => {
                warn(vm, "Unknown cipher algorithm for private key");
                return None;
            }
        }
    }

    if req.digest_name.is_none() {
        req.digest_name = conf_get_string(conf, sect, "default_md");
    }
    if let Some(name) = &req.digest_name {
        if name == b"null" {
            req.digest = unsafe { sys::EVP_md_null() } as *mut sys::EVP_MD;
            req.digest_is_null = true;
        } else {
            req.digest = md_by_name(name).unwrap_or(std::ptr::null_mut());
        }
    }
    if req.digest.is_null() {
        req.digest = md_by_name(b"sha1").unwrap_or(std::ptr::null_mut());
        store_errors(vm);
    }

    if let Some(name) = opts_str(opts, "curve_name") {
        req.curve_name = unsafe { sys::OBJ_sn2nid(cstr(&name).as_ptr()) };
        if req.curve_name == NID_undef {
            warn(
                vm,
                format!(
                    "Unknown elliptic curve (short) name {}",
                    String::from_utf8_lossy(&name)
                ),
            );
            return None;
        }
    }

    if let Some(mask) = conf_get_string(conf, sect, "string_mask")
        && unsafe { ASN1_STRING_set_default_mask_asc(cstr(&mask).as_ptr()) } == 0
    {
        warn(
            vm,
            format!(
                "Invalid global string mask setting {}",
                String::from_utf8_lossy(&mask)
            ),
        );
        return None;
    }
    Some(req)
}

/// `php_openssl_get_evp_cipher_from_algo`.
fn cipher_from_algo(algo: i64) -> Option<*mut sys::EVP_CIPHER> {
    const NAMES: &[&str] = &[
        "",
        "RC2-CBC",
        "IDEA-CBC",
        "DES-CBC",
        "DES-EDE3-CBC",
        "AES-128-CBC",
        "AES-192-CBC",
        "AES-256-CBC",
        "CAMELLIA-128-CBC",
        "CAMELLIA-192-CBC",
        "CAMELLIA-256-CBC",
    ];
    let name = NAMES.get(algo as usize)?;
    (!name.is_empty())
        .then(|| cipher_by_name(name.as_bytes()))
        .flatten()
}

// ---- key generation and construction from parameters -----------------------------------------------

fn pkey_ctx_from_name(name: &str) -> *mut sys::EVP_PKEY_CTX {
    let c = cstr(name.as_bytes());
    unsafe { sys::EVP_PKEY_CTX_new_from_name(std::ptr::null_mut(), c.as_ptr(), std::ptr::null()) }
}

fn pkey_ctx_from_pkey(p: *mut sys::EVP_PKEY) -> *mut sys::EVP_PKEY_CTX {
    unsafe { EVP_PKEY_CTX_new_from_pkey(std::ptr::null_mut(), p, std::ptr::null()) }
}

/// `php_openssl_generate_private_key`.
fn generate_private_key(vm: &mut Vm, req: &mut Req) -> Option<*mut sys::EVP_PKEY> {
    let t = req.priv_key_type;
    if matches!(t, 0..=2) && req.priv_key_bits < MIN_KEY_LENGTH {
        warn(
            vm,
            format!(
                "Private key length must be at least {} bits, configured to {}",
                MIN_KEY_LENGTH, req.priv_key_bits
            ),
        );
        return None;
    }
    let (type_, name) = match t {
        0 => (EVP_PKEY_RSA, "RSA"),
        1 => (EVP_PKEY_DSA, "DSA"),
        2 => (EVP_PKEY_DH, "DH"),
        KEYTYPE_EC => (EVP_PKEY_EC, "EC"),
        KEYTYPE_X25519 => (EVP_PKEY_X25519, "X25519"),
        KEYTYPE_ED25519 => (EVP_PKEY_ED25519, "ED25519"),
        KEYTYPE_X448 => (EVP_PKEY_X448, "X448"),
        KEYTYPE_ED448 => (EVP_PKEY_ED448, "ED448"),
        _ => {
            warn(vm, "Unsupported private key type");
            return None;
        }
    };
    let mut ctx = pkey_ctx_from_name(name);
    if ctx.is_null() {
        store_errors(vm);
        return None;
    }
    let mut params: *mut sys::EVP_PKEY = std::ptr::null_mut();
    if type_ != EVP_PKEY_RSA as c_int {
        if unsafe { sys::EVP_PKEY_paramgen_init(ctx) } <= 0 {
            store_errors(vm);
            unsafe { sys::EVP_PKEY_CTX_free(ctx) };
            return None;
        }
        let ok = match type_ {
            EVP_PKEY_DSA => {
                (unsafe {
                    sys::EVP_PKEY_CTX_set_dsa_paramgen_bits(ctx, req.priv_key_bits as c_int)
                }) > 0
            }
            EVP_PKEY_DH => {
                (unsafe {
                    sys::EVP_PKEY_CTX_set_dh_paramgen_prime_len(ctx, req.priv_key_bits as c_int)
                }) > 0
            }
            EVP_PKEY_EC => {
                if req.curve_name == NID_undef {
                    warn(vm, "Missing configuration value: \"curve_name\" not set");
                    unsafe { sys::EVP_PKEY_CTX_free(ctx) };
                    return None;
                }
                unsafe {
                    sys::EVP_PKEY_CTX_set_ec_paramgen_curve_nid(ctx, req.curve_name) > 0
                        && EVP_PKEY_CTX_set_ec_param_enc(ctx, OPENSSL_EC_NAMED_CURVE) > 0
                }
            }
            _ => true,
        };
        if !ok {
            store_errors(vm);
            unsafe { sys::EVP_PKEY_CTX_free(ctx) };
            return None;
        }
        if unsafe { sys::EVP_PKEY_paramgen(ctx, &mut params) } <= 0 {
            store_errors(vm);
            unsafe { sys::EVP_PKEY_CTX_free(ctx) };
            return None;
        }
        unsafe { sys::EVP_PKEY_CTX_free(ctx) };
        ctx = pkey_ctx_from_pkey(params);
        if ctx.is_null() {
            store_errors(vm);
            unsafe { sys::EVP_PKEY_free(params) };
            return None;
        }
    }
    let mut key: *mut sys::EVP_PKEY = std::ptr::null_mut();
    let ok = unsafe { sys::EVP_PKEY_keygen_init(ctx) } > 0
        && (type_ != EVP_PKEY_RSA as c_int
            || unsafe { sys::EVP_PKEY_CTX_set_rsa_keygen_bits(ctx, req.priv_key_bits as c_int) }
                > 0)
        && unsafe { sys::EVP_PKEY_keygen(ctx, &mut key) } > 0;
    unsafe {
        sys::EVP_PKEY_CTX_free(ctx);
        if !params.is_null() {
            sys::EVP_PKEY_free(params);
        }
    }
    if !ok {
        store_errors(vm);
        return None;
    }
    Some(key)
}

fn arr_bn(vm: &Vm, a: &ZArray, key: &str) -> *mut sys::BIGNUM {
    match a.get_str(key.as_bytes()) {
        Some(v) => match &*v {
            Zval::Str(s) => unsafe {
                sys::BN_bin2bn(
                    s.as_bytes().as_ptr(),
                    s.len() as c_int,
                    std::ptr::null_mut(),
                )
            },
            other => {
                let b = vm.zval_to_bytes_silent(other);
                unsafe { sys::BN_bin2bn(b.as_ptr(), b.len() as c_int, std::ptr::null_mut()) }
            }
        },
        None => std::ptr::null_mut(),
    }
}

/// Build a `EVP_PKEY` from `OSSL_PARAM_BLD` entries. Mirrors the v3 backend:
/// `f` returns true when every push succeeded.
unsafe fn fromdata(
    ctx: *mut sys::EVP_PKEY_CTX,
    bld: *mut sys::OSSL_PARAM_BLD,
    selection: c_int,
) -> *mut sys::EVP_PKEY {
    unsafe {
        let params = sys::OSSL_PARAM_BLD_to_param(bld);
        let mut pkey: *mut sys::EVP_PKEY = std::ptr::null_mut();
        if !params.is_null()
            && sys::EVP_PKEY_fromdata_init(ctx) > 0
            && sys::EVP_PKEY_fromdata(ctx, &mut pkey, selection, params) > 0
        {
            sys::OSSL_PARAM_free(params);
            return pkey;
        }
        if !params.is_null() {
            sys::OSSL_PARAM_free(params);
        }
        std::ptr::null_mut()
    }
}

fn push_bn(bld: *mut sys::OSSL_PARAM_BLD, name: &CStr, bn: *mut sys::BIGNUM) -> bool {
    !bn.is_null() && unsafe { sys::OSSL_PARAM_BLD_push_BN(bld, name.as_ptr(), bn) > 0 }
}

fn pkey_init_rsa(vm: &Vm, a: &ZArray) -> *mut sys::EVP_PKEY {
    unsafe {
        let n = arr_bn(vm, a, "n");
        let e = arr_bn(vm, a, "e");
        let d = arr_bn(vm, a, "d");
        let p = arr_bn(vm, a, "p");
        let q = arr_bn(vm, a, "q");
        let dmp1 = arr_bn(vm, a, "dmp1");
        let dmq1 = arr_bn(vm, a, "dmq1");
        let iqmp = arr_bn(vm, a, "iqmp");
        let ctx = pkey_ctx_from_name("RSA");
        let bld = sys::OSSL_PARAM_BLD_new();
        let mut pkey = std::ptr::null_mut();
        if !ctx.is_null() && !bld.is_null() && !n.is_null() && !d.is_null() {
            let mut ok = push_bn(bld, c"n", n) && push_bn(bld, c"d", d);
            if !e.is_null() {
                ok &= push_bn(bld, c"e", e);
            }
            if !p.is_null() {
                ok &= push_bn(bld, c"rsa-factor1", p);
            }
            if !q.is_null() {
                ok &= push_bn(bld, c"rsa-factor2", q);
            }
            if !dmp1.is_null() {
                ok &= push_bn(bld, c"rsa-exponent1", dmp1);
            }
            if !dmq1.is_null() {
                ok &= push_bn(bld, c"rsa-exponent2", dmq1);
            }
            if !iqmp.is_null() {
                ok &= push_bn(bld, c"rsa-coefficient1", iqmp);
            }
            if ok {
                pkey = fromdata(ctx, bld, EVP_PKEY_KEYPAIR);
            }
        }
        if !ctx.is_null() {
            sys::EVP_PKEY_CTX_free(ctx);
        }
        if !bld.is_null() {
            sys::OSSL_PARAM_BLD_free(bld);
        }
        for bn in [n, e, d, p, q, dmp1, dmq1, iqmp] {
            if !bn.is_null() {
                sys::BN_free(bn);
            }
        }
        pkey
    }
}

fn pkey_init_dsa(vm: &Vm, a: &ZArray) -> (*mut sys::EVP_PKEY, bool) {
    unsafe {
        let p = arr_bn(vm, a, "p");
        let q = arr_bn(vm, a, "q");
        let g = arr_bn(vm, a, "g");
        let priv_key = arr_bn(vm, a, "priv_key");
        let pub_key = arr_bn(vm, a, "pub_key");
        let ctx = pkey_ctx_from_name("DSA");
        let bld = sys::OSSL_PARAM_BLD_new();
        let mut param_key = std::ptr::null_mut();
        let mut pkey = std::ptr::null_mut();
        let mut is_private = false;
        if !ctx.is_null() && !bld.is_null() && !p.is_null() && !q.is_null() && !g.is_null() {
            let mut ok = push_bn(bld, c"p", p) && push_bn(bld, c"q", q) && push_bn(bld, c"g", g);
            if !pub_key.is_null() {
                ok &= push_bn(bld, c"pub", pub_key);
                if !priv_key.is_null() {
                    ok &= push_bn(bld, c"priv", priv_key);
                }
            }
            if ok {
                param_key = fromdata(ctx, bld, EVP_PKEY_KEYPAIR);
            }
            if !param_key.is_null() {
                if !pub_key.is_null() {
                    is_private = !priv_key.is_null();
                    sys::EVP_PKEY_up_ref(param_key);
                    pkey = param_key;
                } else {
                    is_private = true;
                    let ctx2 = pkey_ctx_from_pkey(param_key);
                    if !ctx2.is_null() {
                        if sys::EVP_PKEY_keygen_init(ctx2) > 0 {
                            sys::EVP_PKEY_keygen(ctx2, &mut pkey);
                        }
                        sys::EVP_PKEY_CTX_free(ctx2);
                    }
                }
            }
        }
        if !ctx.is_null() {
            sys::EVP_PKEY_CTX_free(ctx);
        }
        if !bld.is_null() {
            sys::OSSL_PARAM_BLD_free(bld);
        }
        if !param_key.is_null() {
            sys::EVP_PKEY_free(param_key);
        }
        for bn in [p, q, g, priv_key, pub_key] {
            if !bn.is_null() {
                sys::BN_free(bn);
            }
        }
        (pkey, is_private)
    }
}

fn pkey_init_dh(vm: &Vm, a: &ZArray) -> (*mut sys::EVP_PKEY, bool) {
    unsafe {
        let p = arr_bn(vm, a, "p");
        let q = arr_bn(vm, a, "q");
        let g = arr_bn(vm, a, "g");
        let priv_key = arr_bn(vm, a, "priv_key");
        let mut pub_key = arr_bn(vm, a, "pub_key");
        let ctx = pkey_ctx_from_name("DH");
        let bld = sys::OSSL_PARAM_BLD_new();
        let mut param_key = std::ptr::null_mut();
        let mut pkey = std::ptr::null_mut();
        let mut is_private = false;
        if !ctx.is_null() && !bld.is_null() && !p.is_null() && !g.is_null() {
            let mut ok = push_bn(bld, c"p", p) && push_bn(bld, c"g", g);
            if !q.is_null() {
                ok &= push_bn(bld, c"q", q);
            }
            if !priv_key.is_null() {
                ok &= push_bn(bld, c"priv", priv_key);
                if pub_key.is_null() {
                    pub_key = dh_pub_from_priv(priv_key, g, p);
                }
            }
            if !pub_key.is_null() {
                ok &= push_bn(bld, c"pub", pub_key);
            }
            if ok {
                param_key = fromdata(ctx, bld, EVP_PKEY_KEYPAIR);
            }
            if !param_key.is_null() {
                if !pub_key.is_null() || !priv_key.is_null() {
                    is_private = !priv_key.is_null();
                    sys::EVP_PKEY_up_ref(param_key);
                    pkey = param_key;
                } else {
                    is_private = true;
                    let ctx2 = pkey_ctx_from_pkey(param_key);
                    if !ctx2.is_null() {
                        if sys::EVP_PKEY_keygen_init(ctx2) > 0 {
                            sys::EVP_PKEY_keygen(ctx2, &mut pkey);
                        }
                        sys::EVP_PKEY_CTX_free(ctx2);
                    }
                }
            }
        }
        if !ctx.is_null() {
            sys::EVP_PKEY_CTX_free(ctx);
        }
        if !bld.is_null() {
            sys::OSSL_PARAM_BLD_free(bld);
        }
        if !param_key.is_null() {
            sys::EVP_PKEY_free(param_key);
        }
        for bn in [p, q, g, priv_key, pub_key] {
            if !bn.is_null() {
                sys::BN_free(bn);
            }
        }
        (pkey, is_private)
    }
}

/// `php_openssl_dh_pub_from_priv`: g^priv mod p.
unsafe fn dh_pub_from_priv(
    priv_key: *mut sys::BIGNUM,
    g: *mut sys::BIGNUM,
    p: *mut sys::BIGNUM,
) -> *mut sys::BIGNUM {
    unsafe {
        let mut pub_key = sys::BN_new();
        let bctx = sys::BN_CTX_new();
        if pub_key.is_null() || bctx.is_null() {
            if !pub_key.is_null() {
                sys::BN_free(pub_key);
            }
            if !bctx.is_null() {
                sys::BN_CTX_free(bctx);
            }
            return std::ptr::null_mut();
        }
        if sys::BN_mod_exp(pub_key, g, priv_key, p, bctx) == 0 {
            sys::BN_free(pub_key);
            pub_key = std::ptr::null_mut();
        }
        sys::BN_CTX_free(bctx);
        pub_key
    }
}

/// `php_openssl_pkey_init_ec` (openssl_backend_v3.c:300): a named curve, or explicit
/// p/a/b/order + generator parameters, then optional d (or x/y) to build the keypair.
fn pkey_init_ec(vm: &mut Vm, data: &ZArray) -> (*mut sys::EVP_PKEY, bool) {
    unsafe {
        let mut ctx = pkey_ctx_from_name("EC");
        let bctx = sys::BN_CTX_new();
        let bld = sys::OSSL_PARAM_BLD_new();
        let mut group: *mut sys::EC_GROUP = std::ptr::null_mut();
        let mut point_g: *mut sys::EC_POINT = std::ptr::null_mut();
        let mut point_q: *mut sys::EC_POINT = std::ptr::null_mut();
        let mut params: *mut sys::OSSL_PARAM = std::ptr::null_mut();
        let mut param_key: *mut sys::EVP_PKEY = std::ptr::null_mut();
        let mut pkey: *mut sys::EVP_PKEY = std::ptr::null_mut();
        // OSSL_PARAM_BLD_push_octet_string does not copy: the buffers must outlive
        // the OSSL_PARAM array built further down.
        let mut keep: Vec<Vec<u8>> = Vec::new();
        let bns = [
            arr_bn(vm, data, "p"),
            arr_bn(vm, data, "a"),
            arr_bn(vm, data, "b"),
            arr_bn(vm, data, "order"),
            arr_bn(vm, data, "g_x"),
            arr_bn(vm, data, "g_y"),
            arr_bn(vm, data, "cofactor"),
            arr_bn(vm, data, "d"),
            arr_bn(vm, data, "x"),
            arr_bn(vm, data, "y"),
        ];
        let [p, a, b, order, g_x, g_y, cofactor, d, x, y] = bns;

        let mut out = None;
        if !ctx.is_null() && !bld.is_null() && !bctx.is_null() {
            out = (|| -> Option<(*mut sys::EVP_PKEY, bool)> {
                let nid;
                let push_octet = |name: &CStr, bytes: &[u8]| -> bool {
                    sys::OSSL_PARAM_BLD_push_octet_string(
                        bld,
                        name.as_ptr(),
                        bytes.as_ptr() as *mut c_void,
                        bytes.len(),
                    ) > 0
                };
                match data.get_str(b"curve_name").as_deref() {
                    Some(Zval::Str(s)) if !s.is_empty() => {
                        nid = sys::OBJ_sn2nid(cstr(s).as_ptr());
                        if nid == NID_undef {
                            warn(
                                vm,
                                format!(
                                    "Unknown elliptic curve (short) name {}",
                                    String::from_utf8_lossy(s)
                                ),
                            );
                            return None;
                        }
                        group = sys::EC_GROUP_new_by_curve_name(nid);
                        if group.is_null() {
                            return None;
                        }
                        if sys::OSSL_PARAM_BLD_push_utf8_string(
                            bld,
                            c"group".as_ptr(),
                            s.as_ptr() as *const c_char,
                            s.len(),
                        ) <= 0
                        {
                            return None;
                        }
                    }
                    _ => {
                        if p.is_null() || a.is_null() || b.is_null() || order.is_null() {
                            if p.is_null() && a.is_null() && b.is_null() && order.is_null() {
                                warn(vm, "Missing params: curve_name");
                            } else {
                                warn(vm, "Missing params: curve_name or p, a, b, order");
                            }
                            return None;
                        }
                        if !push_bn(bld, c"p", p)
                            || !push_bn(bld, c"a", a)
                            || !push_bn(bld, c"b", b)
                            || !push_bn(bld, c"order", order)
                            || sys::OSSL_PARAM_BLD_push_utf8_string(
                                bld,
                                c"field-type".as_ptr(),
                                c"prime-field".as_ptr(),
                                0,
                            ) <= 0
                        {
                            return None;
                        }
                        group = sys::EC_GROUP_new_curve_GFp(p, a, b, bctx);
                        if group.is_null() {
                            return None;
                        }
                        point_g = sys::EC_POINT_new(group);
                        if point_g.is_null() {
                            return None;
                        }
                        let encoded = |pt: *const sys::EC_POINT| -> Option<Vec<u8>> {
                            let len = sys::EC_POINT_point2oct(
                                group,
                                pt,
                                sys::point_conversion_form_t::POINT_CONVERSION_COMPRESSED,
                                std::ptr::null_mut(),
                                0,
                                bctx,
                            );
                            if len == 0 {
                                return None;
                            }
                            let mut buf = vec![0u8; len];
                            let n = sys::EC_POINT_point2oct(
                                group,
                                pt,
                                sys::point_conversion_form_t::POINT_CONVERSION_COMPRESSED,
                                buf.as_mut_ptr(),
                                len,
                                bctx,
                            );
                            (n > 0).then_some(buf)
                        };
                        match data.get_str(b"generator").as_deref() {
                            Some(Zval::Str(s)) if !s.is_empty() => {
                                if sys::EC_POINT_oct2point(
                                    group,
                                    point_g,
                                    s.as_ptr(),
                                    s.len(),
                                    bctx,
                                ) <= 0
                                    || !push_octet(c"generator", s)
                                {
                                    return None;
                                }
                            }
                            _ => {
                                if g_x.is_null() || g_y.is_null() {
                                    warn(vm, "Missing params: generator or g_x and g_y");
                                    return None;
                                }
                                if sys::EC_POINT_set_affine_coordinates(
                                    group, point_g, g_x, g_y, bctx,
                                ) <= 0
                                {
                                    return None;
                                }
                                keep.push(encoded(point_g)?);
                                if !push_octet(c"generator", keep.last().unwrap()) {
                                    return None;
                                }
                            }
                        }
                        let s_entry = data.get_str(b"seed");
                        if let Some(Zval::Str(s)) = s_entry.as_deref()
                            && !s.is_empty()
                            && (EC_GROUP_set_seed(group, s.as_ptr(), s.len()) == 0
                                || !push_octet(c"seed", s))
                        {
                            return None;
                        }
                        if sys::OSSL_PARAM_BLD_push_BN(bld, c"cofactor".as_ptr(), cofactor) <= 0 {
                            return None;
                        }
                        if sys::EC_GROUP_set_generator(group, point_g, order, cofactor) <= 0 {
                            return None;
                        }
                        nid = EC_GROUP_check_named_curve(group, 0, bctx);
                    }
                }
                // custom params are not supported with SM2
                if nid != sys::NID_sm2 {
                    if !d.is_null() {
                        point_q = sys::EC_POINT_new(group);
                        if point_q.is_null()
                            || sys::EC_POINT_mul(
                                group,
                                point_q,
                                d,
                                std::ptr::null_mut(),
                                std::ptr::null_mut(),
                                bctx,
                            ) <= 0
                            || !push_bn(bld, c"priv", d)
                        {
                            return None;
                        }
                    } else if !x.is_null() && !y.is_null() {
                        point_q = sys::EC_POINT_new(group);
                        if point_q.is_null()
                            || sys::EC_POINT_set_affine_coordinates(group, point_q, x, y, bctx) <= 0
                        {
                            return None;
                        }
                    }
                    if !point_q.is_null() {
                        let len = sys::EC_POINT_point2oct(
                            group,
                            point_q,
                            sys::point_conversion_form_t::POINT_CONVERSION_COMPRESSED,
                            std::ptr::null_mut(),
                            0,
                            bctx,
                        );
                        if len == 0 {
                            return None;
                        }
                        let mut buf = vec![0u8; len];
                        let n = sys::EC_POINT_point2oct(
                            group,
                            point_q,
                            sys::point_conversion_form_t::POINT_CONVERSION_COMPRESSED,
                            buf.as_mut_ptr(),
                            len,
                            bctx,
                        );
                        if n == 0 {
                            return None;
                        }
                        keep.push(buf);
                        if !push_octet(c"pub", keep.last().unwrap()) {
                            return None;
                        }
                    }
                }
                params = sys::OSSL_PARAM_BLD_to_param(bld);
                if params.is_null() {
                    return None;
                }
                if !d.is_null() || (!x.is_null() && !y.is_null()) {
                    if sys::EVP_PKEY_fromdata_init(ctx) <= 0
                        || sys::EVP_PKEY_fromdata(ctx, &mut param_key, EVP_PKEY_KEYPAIR, params)
                            <= 0
                    {
                        return None;
                    }
                    sys::EVP_PKEY_CTX_free(ctx);
                    ctx = sys::EVP_PKEY_CTX_new(param_key, std::ptr::null_mut());
                    if ctx.is_null() {
                        return None;
                    }
                }
                let is_private;
                if sys::EVP_PKEY_check(ctx) != 0 || EVP_PKEY_public_check_quick(ctx) != 0 {
                    is_private = !d.is_null();
                    sys::EVP_PKEY_up_ref(param_key);
                    pkey = param_key;
                } else {
                    is_private = true;
                    if sys::EVP_PKEY_keygen_init(ctx) != 1
                        || sys::EVP_PKEY_CTX_set_params(ctx, params) != 1
                        || sys::EVP_PKEY_generate(ctx, &mut pkey) != 1
                    {
                        return None;
                    }
                }
                Some((pkey, is_private))
            })();
        }
        if !param_key.is_null() {
            sys::EVP_PKEY_free(param_key);
        }
        if !ctx.is_null() {
            sys::EVP_PKEY_CTX_free(ctx);
        }
        if !params.is_null() {
            sys::OSSL_PARAM_free(params);
        }
        sys::OSSL_PARAM_BLD_free(bld);
        if !group.is_null() {
            sys::EC_GROUP_free(group);
        }
        if !point_g.is_null() {
            sys::EC_POINT_free(point_g);
        }
        if !point_q.is_null() {
            sys::EC_POINT_free(point_q);
        }
        for bn in bns {
            if !bn.is_null() {
                sys::BN_free(bn);
            }
        }
        if !bctx.is_null() {
            sys::BN_CTX_free(bctx);
        }
        store_errors(vm);
        out.unwrap_or((std::ptr::null_mut(), false))
    }
}

/// `php_openssl_pkey_object_curve_25519_448`.
fn pkey_curve_25519(name: &str, a: &ZArray) -> (*mut sys::EVP_PKEY, bool) {
    unsafe {
        let bld = sys::OSSL_PARAM_BLD_new();
        if bld.is_null() {
            return (std::ptr::null_mut(), false);
        }
        // Zend keys the fromdata branch and is_private off the *presence* of the array keys
        let has_priv = a.get_str(b"priv_key").is_some();
        let has_pub = a.get_str(b"pub_key").is_some();
        for key in ["priv_key", "pub_key"] {
            let s_entry = a.get_str(key.as_bytes());
            if let Some(Zval::Str(s)) = s_entry.as_deref()
                && !s.is_empty()
            {
                let n = if key == "priv_key" { c"priv" } else { c"pub" };
                sys::OSSL_PARAM_BLD_push_octet_string(
                    bld,
                    n.as_ptr(),
                    s.as_bytes().as_ptr() as *mut c_void,
                    s.len(),
                );
            }
        }
        let params = sys::OSSL_PARAM_BLD_to_param(bld);
        let ctx = pkey_ctx_from_name(name);
        let mut pkey = std::ptr::null_mut();
        let mut is_priv = true;
        if !params.is_null() && !ctx.is_null() {
            let ok = if has_priv || has_pub {
                is_priv = has_priv;
                sys::EVP_PKEY_fromdata_init(ctx) > 0
                    && sys::EVP_PKEY_fromdata(ctx, &mut pkey, EVP_PKEY_KEYPAIR, params) > 0
            } else {
                sys::EVP_PKEY_keygen_init(ctx) > 0 && sys::EVP_PKEY_keygen(ctx, &mut pkey) > 0
            };
            if !ok {
                pkey = std::ptr::null_mut();
            }
        }
        if !ctx.is_null() {
            sys::EVP_PKEY_CTX_free(ctx);
        }
        if !params.is_null() {
            sys::OSSL_PARAM_free(params);
        }
        sys::OSSL_PARAM_BLD_free(bld);
        (pkey, is_priv)
    }
}

// ---- loading a key/cert/csr from a zval -------------------------------------------------------------

fn bio_from_bytes(data: &[u8]) -> *mut sys::BIO {
    unsafe { sys::BIO_new_mem_buf(data.as_ptr() as *const c_void, data.len() as c_int) }
}

fn read_pem_private_key(bio: *mut sys::BIO, pass: Option<&[u8]>) -> *mut sys::EVP_PKEY {
    unsafe {
        match pass {
            None => {
                sys::PEM_read_bio_PrivateKey(bio, std::ptr::null_mut(), None, std::ptr::null_mut())
            }
            Some(p) => {
                // the callback copies the passphrase; the C buffer lives in this frame
                let mut passbuf: Vec<u8> = p.to_vec();
                struct Cb {
                    data: *mut u8,
                    len: usize,
                }
                extern "C" fn cb(
                    buf: *mut c_char,
                    size: c_int,
                    _rw: c_int,
                    u: *mut c_void,
                ) -> c_int {
                    let pw = unsafe { &*(u as *const Cb) };
                    let n = pw.len.min(size.max(0) as usize);
                    unsafe { std::ptr::copy_nonoverlapping(pw.data, buf.cast::<u8>(), n) };
                    n as c_int
                }
                let mut info = Cb {
                    data: passbuf.as_mut_ptr(),
                    len: passbuf.len(),
                };
                let key = sys::PEM_read_bio_PrivateKey(
                    bio,
                    std::ptr::null_mut(),
                    Some(cb),
                    &mut info as *mut _ as *mut c_void,
                );
                passbuf.clear();
                key
            }
        }
    }
}

fn x509_from_bytes(data: &[u8]) -> *mut sys::X509 {
    unsafe {
        let bio = bio_from_bytes(data);
        if bio.is_null() {
            return std::ptr::null_mut();
        }
        let x = sys::PEM_read_bio_X509(bio, std::ptr::null_mut(), None, std::ptr::null_mut());
        BIO_free(bio);
        if !x.is_null() {
            return x;
        }
        // PEM_ASN1_read_bio also accepts the DER encoding
        let bio = bio_from_bytes(data);
        if bio.is_null() {
            return std::ptr::null_mut();
        }
        let mut p = data.as_ptr();
        let x = sys::d2i_X509(std::ptr::null_mut(), &mut p, data.len() as c_long);
        BIO_free(bio);
        x
    }
}

fn csr_from_bytes(data: &[u8]) -> *mut sys::X509_REQ {
    unsafe {
        let bio = bio_from_bytes(data);
        if bio.is_null() {
            return std::ptr::null_mut();
        }
        let x = sys::PEM_read_bio_X509_REQ(bio, std::ptr::null_mut(), None, std::ptr::null_mut());
        BIO_free(bio);
        x
    }
}

/// `BIO_new_file` + read: a failed open leaves libcrypto's own error in the queue
/// (e.g. 10000080), which `openssl_error_string()` is expected to report.
fn read_file(vm: &mut Vm, path: &[u8]) -> Option<Vec<u8>> {
    // php_openssl_check_path: the resolved path must sit inside open_basedir
    let real =
        crate::builtins::fs::expand_filepath(vm, path, None).unwrap_or_else(|| path.to_vec());
    if crate::builtins::fs::check_open_basedir_ex(vm, &real, true) {
        return None;
    }
    unsafe {
        let bio = BIO_new_file(cstr(&real).as_ptr(), c"rb".as_ptr());
        if bio.is_null() {
            store_errors(vm);
            return None;
        }
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = sys::BIO_read(bio, buf.as_mut_ptr() as *mut c_void, buf.len() as c_int);
            if n <= 0 {
                break;
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
        BIO_free(bio);
        Some(out)
    }
}

fn is_file_url(s: &[u8]) -> bool {
    s.len() > 7 && &s[..7] == b"file://"
}

/// `php_openssl_x509_from_param`: object, `file://` path, or PEM/DER data.
fn x509_from_param(v: &Zval, vm: &mut Vm) -> Option<*mut sys::X509> {
    x509_from_param_arg(v, vm, 1, false)
}

fn x509_from_param_arg(
    v: &Zval,
    vm: &mut Vm,
    arg_num: usize,
    is_from_array: bool,
) -> Option<*mut sys::X509> {
    let v = &v.deref();
    if let Some(x) = cert_of(v) {
        return Some(x);
    }
    match v {
        Zval::Str(_) | Zval::Obj(_) => {}
        _ => return None,
    }
    // zend_parse_parameters' OBJ_OR_STR slot, then zval_try_get_string: the
    // conversion raises the "could not be converted to string" Error itself.
    let data = vm.to_zstr(v).map(|s| s.to_vec())?;
    let bytes = if is_file_url(&data) {
        if !check_path_null(vm, &data[7..], arg_num, is_from_array) {
            return None;
        }
        read_file(vm, &data[7..])?
    } else {
        data
    };
    let x = x509_from_bytes(&bytes);
    (!x.is_null()).then_some(x)
}

fn csr_from_param(v: &Zval, vm: &mut Vm) -> Option<*mut sys::X509_REQ> {
    csr_from_param_arg(v, vm, 1)
}

fn csr_from_param_arg(v: &Zval, vm: &mut Vm, arg_num: usize) -> Option<*mut sys::X509_REQ> {
    let v = &v.deref();
    if let Some(x) = csr_of(v) {
        return Some(x);
    }
    let data = match v {
        Zval::Str(s) => s.to_vec(),
        Zval::Obj(_) => vm.zval_to_bytes_silent(v),
        _ => return None,
    };
    let bytes = if is_file_url(&data) {
        if !check_path_null(vm, &data[7..], arg_num, false) {
            return None;
        }
        read_file(vm, &data[7..])?
    } else {
        data
    };
    let x = csr_from_bytes(&bytes);
    (!x.is_null()).then_some(x)
}

/// `php_openssl_pkey_from_zval`.
fn pkey_from_zval(
    vm: &mut Vm,
    val: &Zval,
    public_key: bool,
    passphrase: Option<&[u8]>,
    arg_num: usize,
) -> Option<*mut sys::EVP_PKEY> {
    let mut passphrase = passphrase.map(|p| p.to_vec());
    // by-ref key args arrive as a Ref; zpp dereferences before the C sees them
    let mut val = val.deref();
    if let Zval::Arr(a) = &val {
        let phrase = match a.get_int(1) {
            Some(v) => v,
            None => {
                vm.value_error("Key array must be of the form array(0 => key, 1 => phrase)");
                return None;
            }
        };
        // zval_try_get_string: a throwing __toString aborts the conversion
        passphrase = Some(match &*phrase {
            Zval::Str(s) => s.to_vec(),
            other => {
                let s = vm.to_zstr(other)?;
                s.to_vec()
            }
        });
        drop(phrase);
        match a.query_int(0, Zval::clone) {
            Some(v) => val = v,
            None => {
                vm.value_error("Key array must be of the form array(0 => key, 1 => phrase)");
                return None;
            }
        }
    }

    let mut key: *mut sys::EVP_PKEY = std::ptr::null_mut();
    let mut free_cert = false;
    let mut cert: *mut sys::X509 = std::ptr::null_mut();

    if let Some((k, is_priv)) = pkey_of(&val) {
        if !public_key && !is_priv {
            warn(vm, "Supplied key param is a public key");
            return None;
        }
        if public_key && is_priv {
            warn(vm, "Don't know how to get public key from this private key");
            return None;
        }
        unsafe { sys::EVP_PKEY_up_ref(k) };
        return Some(k);
    } else if let Some(c) = cert_of(&val) {
        cert = c;
    } else {
        if !matches!(val, Zval::Str(_) | Zval::Obj(_)) {
            return None;
        }
        let data = vm.zval_to_bytes_silent(&val);
        let (bytes, is_file) = if is_file_url(&data) {
            if !check_path_null(vm, &data[7..], arg_num, false) {
                return None;
            }
            {
                let b = read_file(vm, &data[7..])?;
                (b, true)
            }
        } else {
            (data, false)
        };
        let _ = is_file;
        if public_key {
            unsafe { ERR_set_mark() };
            let c = x509_from_bytes(&bytes);
            if !c.is_null() {
                cert = c;
                free_cert = true;
            } else {
                unsafe { ERR_pop_to_mark() };
                let bio = bio_from_bytes(&bytes);
                if bio.is_null() {
                    store_errors(vm);
                    return None;
                }
                key = unsafe {
                    sys::PEM_read_bio_PUBKEY(bio, std::ptr::null_mut(), None, std::ptr::null_mut())
                };
                unsafe { BIO_free(bio) };
            }
        } else {
            let bio = bio_from_bytes(&bytes);
            if bio.is_null() {
                return None;
            }
            key = read_pem_private_key(bio, passphrase.as_deref());
            unsafe { BIO_free(bio) };
        }
        let _ = arg_num;
    }

    if key.is_null() {
        store_errors(vm);
        if public_key && !cert.is_null() {
            key = unsafe { sys::X509_get_pubkey(cert) };
            if key.is_null() {
                store_errors(vm);
            }
        }
    }
    if free_cert && !cert.is_null() {
        unsafe { sys::X509_free(cert) };
    }
    (!key.is_null()).then_some(key)
}

// ---- openssl_pkey_* --------------------------------------------------------------------------------

fn openssl_pkey_new(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let opts = match args.first().as_deref() {
        Some(Zval::Arr(a)) => Some(a.clone()),
        _ => None,
    };
    if let Some(a) = &opts {
        for (name, is_curve) in [
            ("rsa", false),
            ("dsa", false),
            ("dh", false),
            ("ec", false),
            ("x25519", true),
            ("ed25519", true),
            ("x448", true),
            ("ed448", true),
        ] {
            let sub_entry = a.get_str(name.as_bytes());
            let Some(Zval::Arr(sub)) = sub_entry.as_deref() else {
                continue;
            };
            if is_curve {
                let (pkey, is_priv) = pkey_curve_25519(&name.to_ascii_uppercase(), sub);
                if pkey.is_null() {
                    store_errors(vm);
                    return Zval::Bool(false);
                }
                return new_pkey_obj(vm, pkey, is_priv);
            }
            match name {
                "rsa" => {
                    let pkey = pkey_init_rsa(vm, sub);
                    if pkey.is_null() {
                        store_errors(vm);
                        return Zval::Bool(false);
                    }
                    return new_pkey_obj(vm, pkey, true);
                }
                "dsa" => {
                    let (pkey, is_priv) = pkey_init_dsa(vm, sub);
                    if pkey.is_null() {
                        store_errors(vm);
                        return Zval::Bool(false);
                    }
                    return new_pkey_obj(vm, pkey, is_priv);
                }
                "dh" => {
                    let (pkey, is_priv) = pkey_init_dh(vm, sub);
                    if pkey.is_null() {
                        store_errors(vm);
                        return Zval::Bool(false);
                    }
                    return new_pkey_obj(vm, pkey, is_priv);
                }
                "ec" => {
                    let (pkey, is_priv) = pkey_init_ec(vm, sub);
                    if pkey.is_null() {
                        return Zval::Bool(false);
                    }
                    return new_pkey_obj(vm, pkey, is_priv);
                }
                _ => continue,
            }
        }
    }
    let mut req = match parse_config(vm, opts.as_ref()) {
        Some(r) => r,
        None => return Zval::Bool(false),
    };
    match generate_private_key(vm, &mut req) {
        Some(key) => {
            req.priv_key = key;
            let key = std::mem::replace(&mut req.priv_key, std::ptr::null_mut());
            new_pkey_obj(vm, key, true)
        }
        None => Zval::Bool(false),
    }
}

fn export_key_bytes(
    vm: &mut Vm,
    key: *mut sys::EVP_PKEY,
    passphrase: Option<&[u8]>,
    req: &Req,
) -> Option<Vec<u8>> {
    let bio = unsafe { sys::BIO_new(sys::BIO_s_mem()) };
    if bio.is_null() {
        store_errors(vm);
        return None;
    }
    let cipher = if passphrase.is_some() && req.priv_key_encrypt {
        if req.priv_key_encrypt_cipher.is_null() {
            unsafe { sys::EVP_des_ede3_cbc() }
        } else {
            req.priv_key_encrypt_cipher
        }
    } else {
        std::ptr::null()
    };
    let (pass, passlen) = match passphrase {
        Some(p) => (p.as_ptr(), p.len() as c_int),
        None => (std::ptr::null(), 0),
    };
    let ok = unsafe {
        sys::PEM_write_bio_PrivateKey(bio, key, cipher, pass, passlen, None, std::ptr::null_mut())
    };
    if ok == 0 {
        store_errors(vm);
        unsafe { BIO_free(bio) };
        return None;
    }
    let out = bio_mem(bio);
    unsafe { BIO_free(bio) };
    Some(out)
}

fn bio_mem(bio: *mut sys::BIO) -> Vec<u8> {
    let mut p: *mut c_char = std::ptr::null_mut();
    let len = unsafe { sys::BIO_get_mem_data(bio, &mut p) };
    if len <= 0 || p.is_null() {
        return Vec::new();
    }
    unsafe { std::slice::from_raw_parts(p as *const u8, len as usize) }.to_vec()
}

fn openssl_pkey_export(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let pass = match args.get(2).as_deref() {
        Some(Zval::Str(s)) => Some(s.to_vec()),
        _ => None,
    };
    let opts = match args.get(3).as_deref() {
        Some(Zval::Arr(a)) => Some(a.clone()),
        _ => None,
    };
    let Some(key) = pkey_from_zval(vm, &key_arg, false, pass.as_deref(), 1) else {
        if vm.exception.is_none() {
            warn(vm, "Cannot get key from parameter 1");
        }
        return Zval::Bool(false);
    };
    let Some(req) = parse_config(vm, opts.as_ref()) else {
        unsafe { sys::EVP_PKEY_free(key) };
        return Zval::Bool(false);
    };
    let out = export_key_bytes(vm, key, pass.as_deref(), &req);
    unsafe { sys::EVP_PKEY_free(key) };
    match out {
        Some(bytes) => {
            set_ref(args, 1, zs(bytes));
            Zval::Bool(true)
        }
        None => Zval::Bool(false),
    }
}

fn openssl_pkey_export_to_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let filename = bytes_of(vm, args, 1);
    let pass = match args.get(2).as_deref() {
        Some(Zval::Str(s)) => Some(s.to_vec()),
        _ => None,
    };
    let opts = match args.get(3).as_deref() {
        Some(Zval::Arr(a)) => Some(a.clone()),
        _ => None,
    };
    let Some(key) = pkey_from_zval(vm, &key_arg, false, pass.as_deref(), 1) else {
        if vm.exception.is_none() {
            warn(vm, "Cannot get key from parameter 1");
        }
        return Zval::Bool(false);
    };
    // the C checks the output path before parsing the config
    if !check_path_null(vm, &filename, 2, false) {
        unsafe { sys::EVP_PKEY_free(key) };
        return Zval::Bool(false);
    }
    let Some(req) = parse_config(vm, opts.as_ref()) else {
        unsafe { sys::EVP_PKEY_free(key) };
        return Zval::Bool(false);
    };
    let out = export_key_bytes(vm, key, pass.as_deref(), &req);
    unsafe { sys::EVP_PKEY_free(key) };
    let Some(bytes) = out else {
        return Zval::Bool(false);
    };
    Zval::Bool(write_openssl_file_arg(vm, &filename, &bytes, false, 2))
}

fn openssl_pkey_get_public(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    match pkey_from_zval(vm, &v, true, None, 1) {
        Some(k) => new_pkey_obj(vm, k, false),
        None => Zval::Bool(false),
    }
}

fn openssl_pkey_get_private(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    // the C initialises $passphrase to "" (never NULL) when it is omitted, so an encrypted
    // key fails cleanly instead of hitting OpenSSL's interactive tty prompt
    let nargs = vm
        .frames
        .last()
        .map(|f| f.num_args as usize)
        .unwrap_or(args.len());
    let pass = match args.get(1).as_deref() {
        Some(Zval::Str(s)) => Some(s.to_vec()),
        _ if nargs < 2 => Some(Vec::new()),
        _ => None,
    };
    match pkey_from_zval(vm, &v, false, pass.as_deref(), 1) {
        Some(k) => new_pkey_obj(vm, k, true),
        None => Zval::Bool(false),
    }
}

fn openssl_pkey_free(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    // Zend's implementation only validates the argument.
    Zval::Null
}

fn bn_param(pkey: *mut sys::EVP_PKEY, name: &CStr) -> Option<Vec<u8>> {
    unsafe {
        let mut bn: *mut sys::BIGNUM = std::ptr::null_mut();
        if sys::EVP_PKEY_get_bn_param(pkey, name.as_ptr(), &mut bn) <= 0 || bn.is_null() {
            return None;
        }
        let len = ((sys::BN_num_bits(bn) + 7) / 8).max(0) as usize;
        let mut out = vec![0u8; len];
        sys::BN_bn2bin(bn, out.as_mut_ptr());
        sys::BN_free(bn);
        Some(out)
    }
}

fn copy_bn(ary: &mut ZArray, pkey: *mut sys::EVP_PKEY, param: &CStr, name: &str) {
    if let Some(v) = bn_param(pkey, param) {
        ary.set(Key::from(name), zs(v));
    }
}

fn octet_param(pkey: *mut sys::EVP_PKEY, name: &CStr) -> Option<Vec<u8>> {
    let mut buf = [0u8; 64];
    let mut len: usize = 0;
    let ok = unsafe {
        sys::EVP_PKEY_get_octet_string_param(
            pkey,
            name.as_ptr(),
            buf.as_mut_ptr(),
            buf.len(),
            &mut len,
        )
    };
    (ok > 0).then(|| buf[..len.min(buf.len())].to_vec())
}

fn utf8_param(pkey: *mut sys::EVP_PKEY, name: &CStr) -> Option<Vec<u8>> {
    let mut buf = [0u8; 64];
    let mut len: usize = 0;
    let ok = unsafe {
        sys::EVP_PKEY_get_utf8_string_param(
            pkey,
            name.as_ptr(),
            buf.as_mut_ptr() as *mut c_char,
            buf.len(),
            &mut len,
        )
    };
    (ok > 0).then(|| buf[..len.min(buf.len())].to_vec())
}

fn openssl_pkey_get_details(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((pkey, _)) = args.first().as_deref().and_then(pkey_of) else {
        return Zval::Bool(false);
    };
    let bio = unsafe { sys::BIO_new(sys::BIO_s_mem()) };
    if bio.is_null() || unsafe { sys::PEM_write_bio_PUBKEY(bio, pkey) } == 0 {
        if !bio.is_null() {
            unsafe { BIO_free(bio) };
        }
        store_errors(vm);
        return Zval::Bool(false);
    }
    let key_pem = bio_mem(bio);
    unsafe { BIO_free(bio) };

    let mut out = ZArray::new();
    out.set(
        Key::from("bits"),
        Zval::Long(unsafe { sys::EVP_PKEY_bits(pkey) } as i64),
    );
    out.set(Key::from("key"), zs(key_pem));

    let mut base_id = 0;
    if unsafe { sys::EVP_PKEY_id(pkey) } != EVP_PKEY_KEYMGMT {
        base_id = unsafe { EVP_PKEY_get_base_id(pkey) };
    } else {
        let tn = unsafe { EVP_PKEY_get0_type_name(pkey) };
        if !tn.is_null() {
            let nid = unsafe { OBJ_txt2nid(tn) };
            if nid != NID_undef {
                base_id = unsafe { EVP_PKEY_type(nid) };
            }
        }
    }
    let mut ktype = -1i64;
    match base_id {
        EVP_PKEY_RSA => {
            ktype = OPENSSL_KEYTYPE_RSA;
            let mut a = ZArray::new();
            for (p, n) in [
                (c"n", "n"),
                (c"e", "e"),
                (c"d", "d"),
                (c"rsa-factor1", "p"),
                (c"rsa-factor2", "q"),
                (c"rsa-exponent1", "dmp1"),
                (c"rsa-exponent2", "dmq1"),
                (c"rsa-coefficient1", "iqmp"),
            ] {
                copy_bn(&mut a, pkey, p, n);
            }
            out.set(Key::from("rsa"), Zval::arr(a));
        }
        EVP_PKEY_DSA => {
            ktype = OPENSSL_KEYTYPE_DSA;
            let mut a = ZArray::new();
            for (p, n) in [
                (c"p", "p"),
                (c"q", "q"),
                (c"g", "g"),
                (c"priv", "priv_key"),
                (c"pub", "pub_key"),
            ] {
                copy_bn(&mut a, pkey, p, n);
            }
            out.set(Key::from("dsa"), Zval::arr(a));
        }
        EVP_PKEY_DH => {
            ktype = OPENSSL_KEYTYPE_DH;
            let mut a = ZArray::new();
            for (p, n) in [
                (c"p", "p"),
                (c"g", "g"),
                (c"priv", "priv_key"),
                (c"pub", "pub_key"),
            ] {
                copy_bn(&mut a, pkey, p, n);
            }
            out.set(Key::from("dh"), Zval::arr(a));
        }
        EVP_PKEY_EC => {
            ktype = OPENSSL_KEYTYPE_EC;
            let mut a = ZArray::new();
            if let Some(curve) = utf8_param(pkey, c"group") {
                a.set(Key::from("curve_name"), zs(curve.clone()));
                if let Ok(s) = std::str::from_utf8(&curve) {
                    let nid = unsafe { sys::OBJ_sn2nid(cstr(&curve).as_ptr()) };
                    if nid != NID_undef {
                        let obj = unsafe { sys::OBJ_nid2obj(nid) };
                        if !obj.is_null() {
                            let mut buf: [c_char; 80] = [0; 80];
                            let n = unsafe {
                                sys::OBJ_obj2txt(buf.as_mut_ptr(), buf.len() as c_int, obj, 1)
                            };
                            if n > 0 {
                                let b = unsafe {
                                    std::slice::from_raw_parts(
                                        buf.as_ptr().cast::<u8>(),
                                        n as usize,
                                    )
                                };
                                a.set(Key::from("curve_oid"), zs(b.to_vec()));
                            }
                            unsafe { sys::ASN1_OBJECT_free(obj) };
                        }
                    }
                    let _ = s;
                }
            }
            copy_bn(&mut a, pkey, c"qx", "x");
            copy_bn(&mut a, pkey, c"qy", "y");
            copy_bn(&mut a, pkey, c"priv", "d");
            out.set(Key::from("ec"), Zval::arr(a));
        }
        EVP_PKEY_X25519 | EVP_PKEY_ED25519 | EVP_PKEY_X448 | EVP_PKEY_ED448 => {
            let (name, key) = match base_id {
                EVP_PKEY_X25519 => (KEYTYPE_X25519, "x25519"),
                EVP_PKEY_ED25519 => (KEYTYPE_ED25519, "ed25519"),
                EVP_PKEY_X448 => (KEYTYPE_X448, "x448"),
                _ => (KEYTYPE_ED448, "ed448"),
            };
            ktype = name;
            let mut a = ZArray::new();
            if let Some(v) = octet_param(pkey, c"priv") {
                a.set(Key::from("priv_key"), zs(v));
            }
            if let Some(v) = octet_param(pkey, c"pub") {
                a.set(Key::from("pub_key"), zs(v));
            }
            out.set(Key::from(key), Zval::arr(a));
        }
        _ => {}
    }
    out.set(Key::from("type"), Zval::Long(ktype));
    Zval::arr(out)
}

fn pkey_derive(
    vm: &mut Vm,
    key: *mut sys::EVP_PKEY,
    peer: *mut sys::EVP_PKEY,
    requested: usize,
) -> Option<Vec<u8>> {
    let ctx = unsafe { sys::EVP_PKEY_CTX_new(key, std::ptr::null_mut()) };
    if ctx.is_null() {
        return None;
    }
    let mut key_size = requested;
    let ok = unsafe { sys::EVP_PKEY_derive_init(ctx) } > 0
        && unsafe { sys::EVP_PKEY_derive_set_peer(ctx, peer) } > 0
        && (key_size != 0
            || unsafe { sys::EVP_PKEY_derive(ctx, std::ptr::null_mut(), &mut key_size) } > 0);
    if !ok {
        store_errors(vm);
        unsafe { sys::EVP_PKEY_CTX_free(ctx) };
        return None;
    }
    let mut out = vec![0u8; key_size];
    let ok = unsafe { sys::EVP_PKEY_derive(ctx, out.as_mut_ptr(), &mut key_size) } > 0;
    unsafe { sys::EVP_PKEY_CTX_free(ctx) };
    if !ok {
        store_errors(vm);
        return None;
    }
    out.truncate(key_size);
    Some(out)
}

fn openssl_pkey_derive(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let pub_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let priv_arg = args.get(1).as_deref().cloned().unwrap_or(Zval::Null);
    if vm.frames.last().map(|f| f.num_args as usize) == Some(3) {
        vm.deprecated(format!(
            "{}(): the $key_length parameter is deprecated as it is either ignored or truncates the key",
            vm.current_function_name()
        ));
    }
    if long_of(args, 2, 0) < 0 {
        vm.arg_value_error(3, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let key_length = long_of(args, 2, 0) as usize;
    // the C resolves the private key first (openssl.c's PHP_FUNCTION(openssl_pkey_derive))
    let Some(key) = pkey_from_zval(vm, &priv_arg, false, Some(b""), 2) else {
        return Zval::Bool(false);
    };
    let Some(peer) = pkey_from_zval(vm, &pub_arg, true, None, 1) else {
        unsafe { sys::EVP_PKEY_free(key) };
        return Zval::Bool(false);
    };
    let out = pkey_derive(vm, key, peer, key_length);
    unsafe {
        sys::EVP_PKEY_free(peer);
        sys::EVP_PKEY_free(key);
    }
    match out {
        Some(v) => zs(v),
        None => Zval::Bool(false),
    }
}

fn openssl_dh_compute_key(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let pub_str = bytes_of(vm, args, 0);
    let Some((pkey, _)) = args.get(1).as_deref().and_then(pkey_of) else {
        return Zval::Bool(false);
    };
    if unsafe { EVP_PKEY_get_base_id(pkey) } != EVP_PKEY_DH {
        return Zval::Bool(false);
    }
    unsafe {
        let peer = sys::EVP_PKEY_new();
        let ok = !peer.is_null()
            && sys::EVP_PKEY_copy_parameters(peer, pkey) > 0
            && EVP_PKEY_set1_encoded_public_key(peer, pub_str.as_ptr(), pub_str.len()) > 0;
        if !ok {
            store_errors(vm);
            if !peer.is_null() {
                sys::EVP_PKEY_free(peer);
            }
            return Zval::Bool(false);
        }
        let out = pkey_derive(vm, pkey, peer, 0);
        sys::EVP_PKEY_free(peer);
        match out {
            Some(v) => zs(v),
            None => Zval::Bool(false),
        }
    }
}

// ---- sign / verify / RSA encrypt -------------------------------------------------------------------

fn md_from_algo(algo: i64) -> Option<*mut sys::EVP_MD> {
    // PHP's own OPENSSL_ALGO_* values (php_openssl.h), not OpenSSL's bit flags
    let name = match algo {
        1 => "SHA1",
        2 => "MD5",
        3 => "MD4",
        4 => "MD2",
        6 => "SHA224",
        7 => "SHA256",
        8 => "SHA384",
        9 => "SHA512",
        10 => "RIPEMD160",
        _ => return None,
    };
    md_by_name(name.as_bytes())
}

fn md_from_arg(_vm: &mut Vm, v: Option<&Zval>) -> Option<*mut sys::EVP_MD> {
    match v {
        Some(Zval::Str(s)) => md_by_name(s.to_vec().as_slice()),
        Some(other) => md_from_algo(crate::vm::ops::to_long(&other.deref())),
        None => md_from_algo(1),
    }
}

fn setup_rsa_padding(
    vm: &mut Vm,
    pctx: *mut sys::EVP_PKEY_CTX,
    pkey: *mut sys::EVP_PKEY,
    padding: i64,
) -> bool {
    let key_type = unsafe { EVP_PKEY_type(sys::EVP_PKEY_id(pkey)) };
    if padding != 0 {
        if key_type != EVP_PKEY_RSA as c_int {
            warn(vm, "Padding parameter is only supported for RSA keys");
            return false;
        }
        if padding == RSA_PKCS1_PSS_PADDING as i64 {
            if unsafe { sys::EVP_PKEY_CTX_set_rsa_padding(pctx, RSA_PKCS1_PSS_PADDING) } <= 0 {
                store_errors(vm);
                return false;
            }
        } else if padding != RSA_PKCS1_PADDING as i64 {
            warn(vm, "Unknown padding type");
            return false;
        }
    }
    true
}

fn openssl_sign(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    let key_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let padding = long_of(args, 4, 0);
    let Some(pkey) = pkey_from_zval(vm, &key_arg, false, Some(b""), 3) else {
        if vm.exception.is_none() {
            warn(
                vm,
                "Supplied key param cannot be coerced into a private key",
            );
        }
        return Zval::Bool(false);
    };
    let md = md_from_arg(vm, args.get(3).as_deref());
    let can_default_digest = true;
    let method_is_zero = match args.get(3).as_deref() {
        Some(Zval::Str(_)) => false,
        Some(v) => crate::vm::ops::to_long(&v.deref()) == 0,
        None => false,
    };
    if md.is_none() && (!can_default_digest || !method_is_zero) {
        unsafe { sys::EVP_PKEY_free(pkey) };
        warn(vm, "Unknown digest algorithm");
        return Zval::Bool(false);
    }
    let md_ctx = unsafe { sys::EVP_MD_CTX_new() };
    let mut pctx: *mut sys::EVP_PKEY_CTX = std::ptr::null_mut();
    let mut siglen: usize = 0;
    let ok = !md_ctx.is_null()
        && unsafe {
            sys::EVP_DigestSignInit(
                md_ctx,
                &mut pctx,
                md.unwrap_or(std::ptr::null_mut()),
                std::ptr::null_mut(),
                pkey,
            )
        } > 0
        && setup_rsa_padding(vm, pctx, pkey, padding)
        && unsafe {
            sys::EVP_DigestSign(
                md_ctx,
                std::ptr::null_mut(),
                &mut siglen,
                data.as_ptr(),
                data.len(),
            )
        } > 0;
    if !ok {
        store_errors(vm);
        if !md_ctx.is_null() {
            unsafe { sys::EVP_MD_CTX_free(md_ctx) };
        }
        if let Some(m) = md {
            release_md(m);
        }
        unsafe { sys::EVP_PKEY_free(pkey) };
        return Zval::Bool(false);
    }
    let mut sig = vec![0u8; siglen];
    let ok = unsafe {
        sys::EVP_DigestSign(
            md_ctx,
            sig.as_mut_ptr(),
            &mut siglen,
            data.as_ptr(),
            data.len(),
        )
    } > 0;
    unsafe { sys::EVP_MD_CTX_free(md_ctx) };
    if let Some(m) = md {
        release_md(m);
    }
    unsafe { sys::EVP_PKEY_free(pkey) };
    if !ok {
        store_errors(vm);
        return Zval::Bool(false);
    }
    sig.truncate(siglen);
    set_ref(args, 1, zs(sig));
    Zval::Bool(true)
}

fn openssl_verify(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    let sig = bytes_of(vm, args, 1);
    let key_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let padding = long_of(args, 4, 0);
    let md = md_from_arg(vm, args.get(3).as_deref());
    let method_is_zero = match args.get(3).as_deref() {
        Some(Zval::Str(_)) => false,
        Some(v) => crate::vm::ops::to_long(&v.deref()) == 0,
        None => false,
    };
    if md.is_none() && !method_is_zero {
        warn(vm, "Unknown digest algorithm");
        return Zval::Bool(false);
    }
    let Some(pkey) = pkey_from_zval(vm, &key_arg, true, None, 3) else {
        if vm.exception.is_none() {
            warn(vm, "Supplied key param cannot be coerced into a public key");
        }
        return Zval::Bool(false);
    };
    let md_ctx = unsafe { sys::EVP_MD_CTX_new() };
    let mut pctx: *mut sys::EVP_PKEY_CTX = std::ptr::null_mut();
    let ok = !md_ctx.is_null()
        && unsafe {
            sys::EVP_DigestVerifyInit(
                md_ctx,
                &mut pctx,
                md.unwrap_or(std::ptr::null_mut()),
                std::ptr::null_mut(),
                pkey,
            )
        } > 0
        && setup_rsa_padding(vm, pctx, pkey, padding);
    let ret = if !ok {
        store_errors(vm);
        -1
    } else {
        let r = unsafe {
            sys::EVP_DigestVerify(md_ctx, sig.as_ptr(), sig.len(), data.as_ptr(), data.len())
        };
        if r < 0 {
            store_errors(vm);
        }
        r as i64
    };
    if !md_ctx.is_null() {
        unsafe { sys::EVP_MD_CTX_free(md_ctx) };
    }
    if let Some(m) = md {
        release_md(m);
    }
    unsafe { sys::EVP_PKEY_free(pkey) };
    Zval::Long(ret)
}

/// `php_openssl_set_rsa_padding_and_digest`.
fn set_rsa_padding_and_digest(
    vm: &mut Vm,
    ctx: *mut sys::EVP_PKEY_CTX,
    padding: i64,
    digest: Option<&[u8]>,
) -> (bool, *mut sys::EVP_MD) {
    if unsafe { sys::EVP_PKEY_CTX_set_rsa_padding(ctx, padding as c_int) } <= 0 {
        return (false, std::ptr::null_mut());
    }
    let mut md = std::ptr::null_mut();
    if let Some(name) = digest {
        match md_by_name(name) {
            Some(m) => {
                md = m;
                if padding == RSA_PKCS1_OAEP_PADDING as i64
                    && unsafe { EVP_PKEY_CTX_set_rsa_oaep_md(ctx, m) } <= 0
                {
                    return (false, md);
                }
            }
            None => {
                warn(
                    vm,
                    format!(
                        "Unknown digest algorithm: {}",
                        String::from_utf8_lossy(name)
                    ),
                );
                return (false, std::ptr::null_mut());
            }
        }
    }
    (true, md)
}

fn rsa_op(
    vm: &mut Vm,
    args: &mut CallArgs,
    public: bool,
    encrypt: bool,
    init: unsafe extern "C" fn(*mut sys::EVP_PKEY_CTX) -> c_int,
    op: unsafe extern "C" fn(
        *mut sys::EVP_PKEY_CTX,
        *mut c_uchar,
        *mut usize,
        *const c_uchar,
        usize,
    ) -> c_int,
) -> Zval {
    let data = bytes_of(vm, args, 0);
    let key_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let padding = long_of(args, 3, RSA_PKCS1_PADDING as i64);
    let digest = match args.get(4).as_deref() {
        Some(Zval::Str(s)) => {
            if s.as_bytes().contains(&0) {
                vm.arg_value_error(5, "must not contain any null bytes");
                return Zval::Null;
            }
            Some(s.to_vec())
        }
        _ => None,
    };
    let key = pkey_from_zval(vm, &key_arg, public, Some(b""), 3);
    let Some(pkey) = key else {
        if vm.exception.is_none() {
            let msg = if public {
                "key parameter is not a valid public key"
            } else if encrypt {
                "key param is not a valid private key"
            } else {
                "key parameter is not a valid private key"
            };
            warn(vm, msg);
        }
        return Zval::Bool(false);
    };
    let ctx = unsafe { sys::EVP_PKEY_CTX_new(pkey, std::ptr::null_mut()) };
    let (md, ok) = if ctx.is_null() {
        (std::ptr::null_mut(), false)
    } else {
        let init_ok = unsafe { init(ctx) } > 0;
        let (padtok, md) = if init_ok {
            if digest.is_some() {
                set_rsa_padding_and_digest(vm, ctx, padding, digest.as_deref())
            } else {
                (
                    unsafe { sys::EVP_PKEY_CTX_set_rsa_padding(ctx, padding as c_int) } > 0,
                    std::ptr::null_mut(),
                )
            }
        } else {
            (false, std::ptr::null_mut())
        };
        (md, padtok)
    };
    let mut out_len: usize = 0;
    let mut out: Option<Vec<u8>> = None;
    if ok
        && unsafe {
            op(
                ctx,
                std::ptr::null_mut(),
                &mut out_len,
                data.as_ptr(),
                data.len(),
            )
        } > 0
    {
        let mut buf = vec![0u8; out_len];
        if unsafe {
            op(
                ctx,
                buf.as_mut_ptr(),
                &mut out_len,
                data.as_ptr(),
                data.len(),
            )
        } > 0
        {
            buf.truncate(out_len);
            out = Some(buf);
        }
    }
    if !ctx.is_null() {
        unsafe { sys::EVP_PKEY_CTX_free(ctx) };
    }
    if !md.is_null() {
        release_md(md);
    }
    unsafe { sys::EVP_PKEY_free(pkey) };
    match out {
        Some(v) => {
            set_ref(args, 1, zs(v));
            Zval::Bool(true)
        }
        None => {
            store_errors(vm);
            Zval::Bool(false)
        }
    }
}

fn openssl_private_encrypt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rsa_op(
        vm,
        args,
        false,
        true,
        sys::EVP_PKEY_sign_init,
        sys::EVP_PKEY_sign,
    )
}

fn openssl_private_decrypt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rsa_op(
        vm,
        args,
        false,
        false,
        sys::EVP_PKEY_decrypt_init,
        sys::EVP_PKEY_decrypt,
    )
}

fn openssl_public_encrypt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rsa_op(
        vm,
        args,
        true,
        true,
        sys::EVP_PKEY_encrypt_init,
        sys::EVP_PKEY_encrypt,
    )
}

fn openssl_public_decrypt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rsa_op(
        vm,
        args,
        true,
        false,
        sys::EVP_PKEY_verify_recover_init,
        sys::EVP_PKEY_verify_recover,
    )
}

// ---- X.509 -----------------------------------------------------------------------------------------

fn x509_export_bytes(vm: &mut Vm, cert: *mut sys::X509, notext: bool) -> Option<Vec<u8>> {
    let bio = unsafe { sys::BIO_new(sys::BIO_s_mem()) };
    if bio.is_null() {
        store_errors(vm);
        return None;
    }
    if !notext && unsafe { sys::X509_print(bio, cert) } == 0 {
        store_errors(vm);
    }
    if unsafe { sys::PEM_write_bio_X509(bio, cert) } == 0 {
        store_errors(vm);
        unsafe { BIO_free(bio) };
        return None;
    }
    let out = bio_mem(bio);
    unsafe { BIO_free(bio) };
    Some(out)
}

fn openssl_x509_export(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cert_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let notext = args
        .get(2)
        .map(|v| crate::vm::ops::truthy(&v))
        .unwrap_or(true);
    let Some(cert) = x509_from_param(&cert_arg, vm) else {
        warn(vm, "X.509 Certificate cannot be retrieved");
        return Zval::Bool(false);
    };
    let free = cert_of(&cert_arg).is_none();
    let out = x509_export_bytes(vm, cert, notext);
    if free {
        unsafe { sys::X509_free(cert) };
    }
    match out {
        Some(v) => {
            set_ref(args, 1, zs(v));
            Zval::Bool(true)
        }
        None => Zval::Bool(false),
    }
}

/// `php_openssl_check_path`'s `CHECK_NULL_PATH`: a NUL byte in a path argument
/// raises the argument ValueError the reference does (`arg_num` is 1-based).
fn check_path_null(vm: &mut Vm, path: &[u8], arg_num: usize, from_array: bool) -> bool {
    if !path.contains(&0) {
        return true;
    }
    let msg = if from_array {
        "array item must not contain any null bytes"
    } else {
        "must not contain any null bytes"
    };
    vm.arg_value_error(arg_num, msg);
    false
}

/// `php_openssl_check_path` + `BIO_new_file`: resolve the path against the virtual cwd
/// (so the result follows chdir) and write. A failed open warns with the resolved path,
/// except in `openssl_pkey_export_to_file`, which only stores errors.
fn write_openssl_file(vm: &mut Vm, filename: &[u8], bytes: &[u8], warn_open: bool) -> bool {
    write_openssl_file_arg(vm, filename, bytes, warn_open, 2)
}

/// `write_openssl_file` with the argument number the C's `php_openssl_check_path`
/// reports for a path problem.
fn write_openssl_file_arg(
    vm: &mut Vm,
    filename: &[u8],
    bytes: &[u8],
    warn_open: bool,
    arg_num: usize,
) -> bool {
    if !check_path_null(vm, filename, arg_num, false) {
        return false;
    }
    // php_openssl_check_path: expand_filepath returns NULL when the resolved path does
    // not fit MAXPATHLEN — that refusal is not a failed open. An empty path is
    // accepted there and fails later in BIO_new_file instead.
    let real = match crate::builtins::fs::expand_filepath(vm, filename, None) {
        Some(p) if p.len() >= libc::PATH_MAX as usize => {
            // php_verror formatting: "func(arg_name): msg", no "func(): " prefix
            let name = vm.current_function_name();
            vm.warn(format!(
                "{name}(output_filename): must be a valid file path"
            ));
            return false;
        }
        Some(p) => p,
        None if filename.is_empty() => filename.to_vec(),
        None => {
            let name = vm.current_function_name();
            vm.warn(format!(
                "{name}(output_filename): must be a valid file path"
            ));
            return false;
        }
    };
    unsafe {
        let bio = BIO_new_file(cstr(&real).as_ptr(), c"wb".as_ptr());
        if bio.is_null() {
            store_errors(vm);
        } else {
            let n = sys::BIO_write(bio, bytes.as_ptr() as *const c_void, bytes.len() as c_int);
            BIO_free(bio);
            if n == bytes.len() as c_int {
                return true;
            }
            store_errors(vm);
        }
    }
    if warn_open {
        warn(
            vm,
            format!("Error opening file {}", String::from_utf8_lossy(&real)),
        );
    }
    false
}

fn openssl_x509_export_to_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cert_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let filename = bytes_of(vm, args, 1);
    let notext = args
        .get(2)
        .map(|v| crate::vm::ops::truthy(&v))
        .unwrap_or(true);
    let Some(cert) = x509_from_param(&cert_arg, vm) else {
        warn(vm, "X.509 Certificate cannot be retrieved");
        return Zval::Bool(false);
    };
    let free = cert_of(&cert_arg).is_none();
    let out = x509_export_bytes(vm, cert, notext);
    if free {
        unsafe { sys::X509_free(cert) };
    }
    let Some(bytes) = out else {
        return Zval::Bool(false);
    };
    Zval::Bool(write_openssl_file(vm, &filename, &bytes, true))
}

fn openssl_x509_fingerprint(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cert_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let method = match args.get(1).as_deref() {
        Some(Zval::Str(s)) => s.to_vec(),
        _ => b"sha1".to_vec(),
    };
    let raw = args
        .get(2)
        .map(|v| crate::vm::ops::truthy(&v))
        .unwrap_or(false);
    let Some(cert) = x509_from_param(&cert_arg, vm) else {
        warn(vm, "X.509 Certificate cannot be retrieved");
        return Zval::Bool(false);
    };
    let free = cert_of(&cert_arg).is_none();
    let Some(md) = md_by_name(&method) else {
        warn(vm, "Unknown digest algorithm");
        if free {
            unsafe { sys::X509_free(cert) };
        }
        return Zval::Bool(false);
    };
    let mut buf = vec![0u8; unsafe { sys::EVP_MD_size(md) }.max(0) as usize];
    let mut len: c_uint = 0;
    let ok = unsafe { sys::X509_digest(cert, md, buf.as_mut_ptr(), &mut len) } > 0;
    release_md(md);
    if free {
        unsafe { sys::X509_free(cert) };
    }
    if !ok {
        store_errors(vm);
        return Zval::Bool(false);
    }
    buf.truncate(len as usize);
    if raw {
        zs(buf)
    } else {
        zs(crate::builtins::hash::hex(&buf))
    }
}

fn openssl_x509_read(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cert_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let Some(cert) = x509_from_param(&cert_arg, vm) else {
        warn(vm, "X.509 Certificate cannot be retrieved");
        return Zval::Bool(false);
    };
    if cert_of(&cert_arg).is_some() {
        unsafe { sys::X509_up_ref(cert) };
    }
    new_cert_obj(vm, cert)
}

fn openssl_x509_free(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

fn openssl_x509_check_private_key(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cert_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let key_arg = args.get(1).as_deref().cloned().unwrap_or(Zval::Null);
    let Some(cert) = x509_from_param(&cert_arg, vm) else {
        return Zval::Bool(false);
    };
    let free = cert_of(&cert_arg).is_none();
    let mut ret = Zval::Bool(false);
    if let Some(key) = pkey_from_zval(vm, &key_arg, false, Some(b""), 2) {
        ret = Zval::Bool(unsafe { X509_check_private_key(cert, key) } != 0);
        unsafe { sys::EVP_PKEY_free(key) };
    }
    if free {
        unsafe { sys::X509_free(cert) };
    }
    ret
}

fn openssl_x509_verify(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cert_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let key_arg = args.get(1).as_deref().cloned().unwrap_or(Zval::Null);
    let Some(cert) = x509_from_param(&cert_arg, vm) else {
        return Zval::Long(-1);
    };
    let free = cert_of(&cert_arg).is_none();
    let mut err = -1i64;
    if let Some(key) = pkey_from_zval(vm, &key_arg, true, None, 2) {
        err = unsafe { sys::X509_verify(cert, key) } as i64;
        if err < 0 {
            store_errors(vm);
        }
        unsafe { sys::EVP_PKEY_free(key) };
    }
    if free {
        unsafe { sys::X509_free(cert) };
    }
    Zval::Long(err)
}

/// `php_openssl_add_assoc_name_entry`: repeated names become arrays.
fn add_name_entry(out: &mut ZArray, key: Option<&str>, name: *mut sys::X509_NAME, short: bool) {
    let mut pairs: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    if !name.is_null() {
        unsafe {
            for i in 0..sys::X509_NAME_entry_count(name) {
                let ne = sys::X509_NAME_get_entry(name, i);
                if ne.is_null() {
                    continue;
                }
                let obj = sys::X509_NAME_ENTRY_get_object(ne);
                let nid = sys::OBJ_obj2nid(obj);
                let sn = if short {
                    sys::OBJ_nid2sn(nid)
                } else {
                    sys::OBJ_nid2ln(nid)
                };
                if sn.is_null() {
                    continue;
                }
                let sname = CStr::from_ptr(sn).to_bytes().to_vec();
                let st = sys::X509_NAME_ENTRY_get_data(ne);
                if st.is_null() {
                    continue;
                }
                let data = if sys::ASN1_STRING_type(st) != 12 {
                    let mut buf: *mut c_uchar = std::ptr::null_mut();
                    let n = sys::ASN1_STRING_to_UTF8(&mut buf, st);
                    if n < 0 {
                        continue;
                    }
                    let v = std::slice::from_raw_parts(buf, n as usize).to_vec();
                    sys::CRYPTO_free(buf as *mut c_void, std::ptr::null(), 0);
                    v
                } else {
                    let p = sys::ASN1_STRING_get0_data(st);
                    let n = sys::ASN1_STRING_length(st);
                    std::slice::from_raw_parts(p, n.max(0) as usize).to_vec()
                };
                pairs.push((sname, data));
            }
        }
    }
    let mut grouped: Vec<(Vec<u8>, Vec<Vec<u8>>)> = Vec::new();
    for (k, v) in pairs {
        match grouped.iter_mut().find(|(gk, _)| *gk == k) {
            Some((_, vals)) => vals.push(v),
            None => grouped.push((k, vec![v])),
        }
    }
    if let Some(key) = key {
        let mut sub = ZArray::new();
        for (k, vals) in grouped {
            if vals.len() == 1 {
                sub.set(Key::from_bytes(&k), zs(vals.into_iter().next().unwrap()));
            } else {
                let a = ZArray::from_list(vals.into_iter().map(zs).collect());
                sub.set(Key::from_bytes(&k), Zval::arr(a));
            }
        }
        out.set(Key::from(key), Zval::arr(sub));
    } else {
        for (k, vals) in grouped {
            if vals.len() == 1 {
                out.set(Key::from_bytes(&k), zs(vals.into_iter().next().unwrap()));
            } else {
                let a = ZArray::from_list(vals.into_iter().map(zs).collect());
                out.set(Key::from_bytes(&k), Zval::arr(a));
            }
        }
    }
}

/// `php_openssl_asn1_time_to_time_t`.
fn asn1_time_to_time_t(vm: &mut Vm, t: *mut sys::ASN1_TIME) -> i64 {
    if t.is_null() {
        return -1;
    }
    unsafe {
        let ty = sys::ASN1_STRING_type(t as *const sys::ASN1_STRING);
        let utc = ty == 23;
        if !utc && ty != 24 {
            warn(vm, "Illegal ASN1 data type for timestamp");
            return -1;
        }
        let len = sys::ASN1_STRING_length(t as *const sys::ASN1_STRING).max(0) as usize;
        let data = sys::ASN1_STRING_get0_data(t as *const sys::ASN1_STRING);
        let bytes = std::slice::from_raw_parts(data, len);
        if bytes.contains(&0) {
            warn(vm, "Illegal length in timestamp");
            return -1;
        }
        if len < 13 || (!utc && len < 15) {
            warn(
                vm,
                format!(
                    "Unable to parse time string {} correctly",
                    String::from_utf8_lossy(bytes)
                ),
            );
            return -1;
        }
        let mut buf = bytes.to_vec();
        let mut p = buf.len() - 3;
        let atoi = |b: &[u8]| -> i64 {
            let mut v: i64 = 0;
            for &c in b {
                if c.is_ascii_digit() {
                    v = v * 10 + (c - b'0') as i64;
                } else {
                    break;
                }
            }
            v
        };
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_sec = atoi(&buf[p..p + 2]) as c_int;
        buf[p] = 0;
        p -= 2;
        tm.tm_min = atoi(&buf[p..p + 2]) as c_int;
        buf[p] = 0;
        p -= 2;
        tm.tm_hour = atoi(&buf[p..p + 2]) as c_int;
        buf[p] = 0;
        p -= 2;
        tm.tm_mday = atoi(&buf[p..p + 2]) as c_int;
        buf[p] = 0;
        p -= 2;
        tm.tm_mon = atoi(&buf[p..p + 2]) as c_int - 1;
        buf[p] = 0;
        if utc {
            p -= 2;
            let mut y = atoi(&buf[p..p + 2]) as c_int;
            if y < 68 {
                y += 100;
            }
            tm.tm_year = y;
        } else {
            p -= 4;
            tm.tm_year = atoi(&buf[p..p + 4]) as c_int - 1900;
        }
        tm.tm_isdst = -1;
        let ret = libc::mktime(&mut tm);
        ret + tm.tm_gmtoff as i64
    }
}

fn x509_parse(vm: &mut Vm, cert: *mut sys::X509, short: bool) -> Option<ZArray> {
    let mut out = ZArray::new();
    unsafe {
        let subject = sys::X509_get_subject_name(cert);
        let name = X509_NAME_oneline(subject, std::ptr::null_mut(), 0);
        if name.is_null() {
            store_errors(vm);
            return None;
        }
        out.set(
            Key::from("name"),
            zs(CStr::from_ptr(name).to_bytes().to_vec()),
        );
        sys::CRYPTO_free(name as *mut c_void, std::ptr::null(), 0);

        add_name_entry(&mut out, Some("subject"), subject, short);
        let hash = sys::X509_subject_name_hash(cert);
        out.set(Key::from("hash"), zs(format!("{hash:08x}").into_bytes()));
        add_name_entry(
            &mut out,
            Some("issuer"),
            sys::X509_get_issuer_name(cert),
            short,
        );
        out.set(
            Key::from("version"),
            Zval::Long(sys::X509_get_version(cert) as i64),
        );

        let asn1_serial = sys::X509_get_serialNumber(cert);
        let bn_serial = sys::ASN1_INTEGER_to_BN(asn1_serial, std::ptr::null_mut());
        if bn_serial.is_null() {
            store_errors(vm);
            return None;
        }
        let hex_serial = sys::BN_bn2hex(bn_serial);
        sys::BN_free(bn_serial);
        if hex_serial.is_null() {
            store_errors(vm);
            return None;
        }
        let str_serial = i2s_ASN1_INTEGER(std::ptr::null(), asn1_serial);
        if str_serial.is_null() {
            sys::CRYPTO_free(hex_serial as *mut c_void, std::ptr::null(), 0);
            store_errors(vm);
            return None;
        }
        out.set(
            Key::from("serialNumber"),
            zs(CStr::from_ptr(str_serial).to_bytes().to_vec()),
        );
        sys::CRYPTO_free(str_serial as *mut c_void, std::ptr::null(), 0);
        out.set(
            Key::from("serialNumberHex"),
            zs(CStr::from_ptr(hex_serial).to_bytes().to_vec()),
        );
        sys::CRYPTO_free(hex_serial as *mut c_void, std::ptr::null(), 0);

        for (key, p) in [
            ("validFrom", sys::X509_getm_notBefore(cert)),
            ("validTo", sys::X509_getm_notAfter(cert)),
        ] {
            let d = sys::ASN1_STRING_get0_data(p as *const sys::ASN1_STRING);
            let n = sys::ASN1_STRING_length(p as *const sys::ASN1_STRING).max(0) as usize;
            out.set(
                Key::from(key),
                zs(std::slice::from_raw_parts(d, n).to_vec()),
            );
        }
        out.set(
            Key::from("validFrom_time_t"),
            Zval::Long(asn1_time_to_time_t(vm, sys::X509_getm_notBefore(cert))),
        );
        out.set(
            Key::from("validTo_time_t"),
            Zval::Long(asn1_time_to_time_t(vm, sys::X509_getm_notAfter(cert))),
        );
        let alias = sys::X509_alias_get0(cert, std::ptr::null_mut());
        if !alias.is_null() {
            out.set(
                Key::from("alias"),
                zs(CStr::from_ptr(alias as *const c_char).to_bytes().to_vec()),
            );
        }
        let sig_nid = sys::X509_get_signature_nid(cert);
        let sn = sys::OBJ_nid2sn(sig_nid);
        let ln = sys::OBJ_nid2ln(sig_nid);
        out.set(
            Key::from("signatureTypeSN"),
            zs(if sn.is_null() {
                Vec::new()
            } else {
                CStr::from_ptr(sn).to_bytes().to_vec()
            }),
        );
        out.set(
            Key::from("signatureTypeLN"),
            zs(if ln.is_null() {
                Vec::new()
            } else {
                CStr::from_ptr(ln).to_bytes().to_vec()
            }),
        );
        out.set(Key::from("signatureTypeNID"), Zval::Long(sig_nid as i64));

        let mut purposes = ZArray::new();
        for i in 0..X509_PURPOSE_get_count() {
            let purp = X509_PURPOSE_get0(i);
            let id = sys::X509_PURPOSE_get_id(purp);
            let mut subsub = ZArray::new();
            subsub.push(Zval::Bool(X509_check_purpose(cert, id, 0) != 0));
            subsub.push(Zval::Bool(X509_check_purpose(cert, id, 1) != 0));
            let pname = if short {
                X509_PURPOSE_get0_sname(purp)
            } else {
                X509_PURPOSE_get0_name(purp)
            };
            subsub.push(zs(if pname.is_null() {
                Vec::new()
            } else {
                CStr::from_ptr(pname).to_bytes().to_vec()
            }));
            purposes.set(Key::from(id as i64), Zval::arr(subsub));
        }
        out.set(Key::from("purposes"), Zval::arr(purposes));

        let mut exts = ZArray::new();
        for i in 0..sys::X509_get_ext_count(cert) {
            let ext = sys::X509_get_ext(cert, i);
            if ext.is_null() {
                continue;
            }
            let obj = sys::X509_EXTENSION_get_object(ext);
            let nid = sys::OBJ_obj2nid(obj);
            let extname = if nid != NID_undef {
                let n = sys::OBJ_nid2sn(nid);
                if n.is_null() {
                    continue;
                }
                CStr::from_ptr(n).to_bytes().to_vec()
            } else {
                let mut buf: [c_char; 256] = [0; 256];
                let n = sys::OBJ_obj2txt(buf.as_mut_ptr(), 255, obj, 1);
                std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), n.max(0) as usize).to_vec()
            };
            let bio = sys::BIO_new(sys::BIO_s_mem());
            if bio.is_null() {
                store_errors(vm);
                return None;
            }
            if nid == NID_subject_alt_name {
                match san_print(bio, ext) {
                    Some(()) => {
                        exts.set(Key::from_bytes(&extname), zs(bio_mem(bio)));
                    }
                    None => {
                        BIO_free(bio);
                        return None;
                    }
                }
            } else if X509V3_EXT_print_wrap(bio, ext) {
                exts.set(Key::from_bytes(&extname), zs(bio_mem(bio)));
            } else {
                let d = sys::X509_EXTENSION_get_data(ext);
                let p = sys::ASN1_STRING_get0_data(d as *const sys::ASN1_STRING);
                let n = sys::ASN1_STRING_length(d as *const sys::ASN1_STRING).max(0) as usize;
                exts.set(
                    Key::from_bytes(&extname),
                    zs(std::slice::from_raw_parts(p, n).to_vec()),
                );
            }
            BIO_free(bio);
        }
        out.set(Key::from("extensions"), Zval::arr(exts));
    }
    Some(out)
}

fn X509V3_EXT_print_wrap(bio: *mut sys::BIO, ext: *mut sys::X509_EXTENSION) -> bool {
    unsafe { sys::X509V3_EXT_print(bio, ext, 0, 0) > 0 }
}

/// `openssl_x509v3_subjectAltName`.
fn san_print(bio: *mut sys::BIO, ext: *mut sys::X509_EXTENSION) -> Option<()> {
    unsafe {
        let names = sys::X509V3_EXT_d2i(ext);
        if names.is_null() {
            return None;
        }
        let num = OPENSSL_sk_num(names);
        for i in 0..num {
            let name = OPENSSL_sk_value(names, i) as *const GeneralName;
            if name.is_null() {
                continue;
            }
            match (*name).ty {
                1 | 2 | 6 => {
                    let prefix: &[u8] = match (*name).ty {
                        1 => b"email:",
                        2 => b"DNS:",
                        _ => b"URI:",
                    };
                    sys::BIO_write(bio, prefix.as_ptr() as *const c_void, prefix.len() as c_int);
                    let st = (*name).d as *const sys::ASN1_STRING;
                    if !st.is_null() {
                        let d = sys::ASN1_STRING_get0_data(st);
                        let n = sys::ASN1_STRING_length(st).max(0) as usize;
                        sys::BIO_write(bio, d as *const c_void, n as c_int);
                    }
                }
                _ => {
                    GENERAL_NAME_print(bio, name);
                }
            }
            if i < num - 1 {
                sys::BIO_write(bio, b", ".as_ptr() as *const c_void, 2);
            }
        }
        OPENSSL_sk_pop_free(names, general_name_free_cb);
        Some(())
    }
}

fn openssl_x509_parse(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cert_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let short = args
        .get(1)
        .map(|v| crate::vm::ops::truthy(&v))
        .unwrap_or(true);
    let Some(cert) = x509_from_param(&cert_arg, vm) else {
        return Zval::Bool(false);
    };
    let free = cert_of(&cert_arg).is_none();
    let out = x509_parse(vm, cert, short);
    if free {
        unsafe { sys::X509_free(cert) };
    }
    match out {
        Some(a) => Zval::arr(a),
        None => Zval::Bool(false),
    }
}

/// `php_openssl_setup_verify` (simplified: file/dir lookups via load_locations).
fn setup_verify(vm: &mut Vm, calist: Option<&ArrayHandle>) -> Option<*mut sys::X509_STORE> {
    setup_verify_arg(vm, calist, 4)
}

/// `php_openssl_setup_verify`: `ca_arg_num` is the ca_info argument number the
/// per-item path checks report against.
fn setup_verify_arg(
    vm: &mut Vm,
    calist: Option<&ArrayHandle>,
    ca_arg_num: usize,
) -> Option<*mut sys::X509_STORE> {
    let store = unsafe { sys::X509_STORE_new() };
    if store.is_null() {
        store_errors(vm);
        return None;
    }
    let mut nfiles = 0;
    let mut ndirs = 0;
    if let Some(list) = calist {
        for (_, item) in list.iter() {
            // zval_try_get_string: a throwing __toString aborts the whole call,
            // and the store is freed (this is what memory_leak_x509_store tests).
            let Some(path) = string_data(vm, &item) else {
                unsafe { sys::X509_STORE_free(store) };
                return None;
            };
            // php_openssl_check_path_str_ex(..., is_from_array = true): a NUL in
            // an item raises the "array item" ValueError; the item is skipped.
            if !check_path_null(vm, &path, ca_arg_num, true) {
                continue;
            }
            if crate::builtins::fs::check_open_basedir_ex(vm, &path, true) {
                continue;
            }
            let Ok(s) = std::str::from_utf8(&path) else {
                continue;
            };
            match std::fs::metadata(s) {
                Ok(m) if m.is_file() => {
                    if unsafe {
                        X509_STORE_load_locations(store, cstr(&path).as_ptr(), std::ptr::null())
                    } > 0
                    {
                        nfiles += 1;
                    } else {
                        store_errors(vm);
                        warn(vm, format!("Error loading file {}", s));
                    }
                }
                Ok(_) => {
                    if unsafe {
                        X509_STORE_load_locations(store, std::ptr::null(), cstr(&path).as_ptr())
                    } > 0
                    {
                        ndirs += 1;
                    } else {
                        store_errors(vm);
                        warn(vm, format!("Error loading directory {}", s));
                    }
                }
                Err(_) => {
                    warn(vm, format!("Unable to stat {}", s));
                }
            }
        }
    }
    if nfiles == 0 && ndirs == 0 {
        unsafe { sys::X509_STORE_set_default_paths(store) };
    }
    Some(store)
}

fn openssl_x509_checkpurpose(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cert_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let purpose = long_of(args, 1, 0) as c_int;
    let calist = match args.get(2).as_deref() {
        Some(Zval::Arr(a)) => Some(a.clone()),
        _ => None,
    };
    let untrusted = match args.get(3).as_deref() {
        Some(Zval::Str(s)) => Some(s.to_vec()),
        _ => None,
    };
    let mut untrusted_sk: *mut c_void = std::ptr::null_mut();
    if let Some(file) = &untrusted {
        match load_all_certs_arg(vm, file, 4) {
            Some(sk) => untrusted_sk = sk,
            None => return Zval::Long(-1),
        }
    }
    let store = match setup_verify_arg(vm, calist.as_ref(), 3) {
        Some(s) => s,
        None => {
            if !untrusted_sk.is_null() {
                unsafe { OPENSSL_sk_pop_free(untrusted_sk, x509_free_cb) };
            }
            return Zval::Long(-1);
        }
    };
    let Some(cert) = x509_from_param(&cert_arg, vm) else {
        unsafe { sys::X509_STORE_free(store) };
        if !untrusted_sk.is_null() {
            unsafe { OPENSSL_sk_pop_free(untrusted_sk, x509_free_cb) };
        }
        return Zval::Long(-1);
    };
    let free = cert_of(&cert_arg).is_none();
    let ret = unsafe {
        let csc = sys::X509_STORE_CTX_new();
        let mut ret = 0;
        if !csc.is_null() {
            if sys::X509_STORE_CTX_init(csc, store, cert, untrusted_sk as *mut sys::stack_st_X509)
                == 0
            {
                store_errors(vm);
                warn(vm, "Certificate store initialization failed");
            } else {
                if purpose >= 0 && X509_STORE_CTX_set_purpose(csc, purpose) == 0 {
                    store_errors(vm);
                }
                ret = sys::X509_verify_cert(csc);
                if ret < 0 {
                    store_errors(vm);
                }
            }
            sys::X509_STORE_CTX_free(csc);
        }
        ret
    };
    if free {
        unsafe { sys::X509_free(cert) };
    }
    unsafe { sys::X509_STORE_free(store) };
    if !untrusted_sk.is_null() {
        unsafe { OPENSSL_sk_pop_free(untrusted_sk, x509_free_cb) };
    }
    if ret == 0 || ret == 1 {
        Zval::Bool(ret == 1)
    } else {
        Zval::Long(ret as i64)
    }
}

/// `php_openssl_load_all_certs_from_file`: the path is validated against the
/// argument number first (a NUL is a ValueError), then read.
fn load_all_certs_arg(vm: &mut Vm, path: &[u8], arg_num: usize) -> Option<*mut c_void> {
    if !path.is_empty() && !check_path_null(vm, path, arg_num, false) {
        return None;
    }
    let data = read_file(vm, path)?;
    let mut out: Vec<*mut sys::X509> = Vec::new();
    let mut rest: &[u8] = &data;
    while let Some(pos) = find_sub(rest, b"-----BEGIN CERTIFICATE-----") {
        let from = &rest[pos..];
        if let Some(end) = find_sub(from, b"-----END CERTIFICATE-----") {
            let block = &from[..end + 25];
            unsafe {
                let bio = bio_from_bytes(block);
                if !bio.is_null() {
                    let x = sys::PEM_read_bio_X509(
                        bio,
                        std::ptr::null_mut(),
                        None,
                        std::ptr::null_mut(),
                    );
                    if !x.is_null() {
                        out.push(x);
                    }
                    BIO_free(bio);
                }
            }
            rest = &from[end + 25..];
        } else {
            break;
        }
    }
    if out.is_empty() {
        store_errors(vm);
        warn(
            vm,
            format!("No certificates in file, {}", String::from_utf8_lossy(path)),
        );
        return None;
    }
    unsafe {
        let sk = OPENSSL_sk_new_null();
        if sk.is_null() {
            for x in out {
                sys::X509_free(x);
            }
            return None;
        }
        for x in out {
            OPENSSL_sk_push(sk, x as *mut c_void);
        }
        Some(sk)
    }
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

// ---- PKCS7 / CMS -----------------------------------------------------------------------------------

const PKCS7_BINARY: i64 = 0x80;
const PKCS7_DETACHED: i64 = 0x40;
const CMS_DETACHED: i64 = 0x40;
const CMS_STREAM: i64 = 0x1000;
const CMS_PARTIAL: i64 = 0x4000;
// enum php_openssl_encoding: DER, SMIME, PEM.
const ENCODING_DER: i64 = 0;
const ENCODING_SMIME: i64 = 1;
const ENCODING_PEM: i64 = 2;

/// `BIO_reset` is a macro over `BIO_ctrl(BIO_CTRL_RESET)`.
fn bio_reset(b: *mut sys::BIO) -> c_int {
    unsafe { sys::BIO_ctrl(b, 1, 0, std::ptr::null_mut()) as c_int }
}

fn bio_new_file(vm: &mut Vm, path: &[u8], mode: &std::ffi::CStr) -> Option<*mut sys::BIO> {
    bio_new_file_arg(vm, path, mode, 1)
}

/// ZPP's `Z_PARAM_PATH` slots reject a NUL byte at parse time, in declaration
/// order, before the function body runs. `paths` is (argument index, arg no).
fn zpp_path_nulls(vm: &mut Vm, args: &CallArgs, paths: &[(usize, usize)]) -> bool {
    for &(i, n) in paths {
        if let Some(Zval::Str(s)) = args.get(i).as_deref()
            && !check_path_null(vm, s, n, false)
        {
            return false;
        }
    }
    true
}

fn bio_new_file_arg(
    vm: &mut Vm,
    path: &[u8],
    mode: &std::ffi::CStr,
    arg_num: usize,
) -> Option<*mut sys::BIO> {
    // php_openssl_check_path: a NUL is a ValueError, then open_basedir, then
    // the open itself (on the expanded path, so the warning names it).
    if !path.is_empty() && !check_path_null(vm, path, arg_num, false) {
        return None;
    }
    let real = if path.is_empty() {
        path.to_vec()
    } else {
        crate::builtins::fs::expand_filepath(vm, path, None).unwrap_or_else(|| path.to_vec())
    };
    if !real.is_empty() && crate::builtins::fs::check_open_basedir_ex(vm, &real, true) {
        return None;
    }
    unsafe {
        let bio = BIO_new_file(cstr(&real).as_ptr(), mode.as_ptr());
        if bio.is_null() {
            store_errors(vm);
            return None;
        }
        Some(bio)
    }
}

/// `php_openssl_get_evp_cipher_from_algo` (the PKCS7/CMS enum, which differs
/// from the `openssl_encrypt` algorithm numbers handled by `cipher_from_algo`).
fn pkcs7_cipher_from_algo(algo: i64) -> Option<*mut sys::EVP_CIPHER> {
    match algo {
        0 => cipher_by_name(b"RC2-40-CBC"),
        1 => cipher_by_name(b"RC2-CBC"),
        2 => cipher_by_name(b"RC2-64-CBC"),
        3 => cipher_by_name(b"DES-CBC"),
        4 => cipher_by_name(b"DES-EDE3-CBC"),
        5 => cipher_by_name(b"AES-128-CBC"),
        6 => cipher_by_name(b"AES-192-CBC"),
        7 => cipher_by_name(b"AES-256-CBC"),
        _ => None,
    }
}

/// The recipient stack of `openssl_{pkcs7,cms}_encrypt`: array items are read
/// with `is_from_array`, a lone cert without it (`php_openssl_array_to_X509_sk`
/// keeps the argument numbers the C passes to `php_openssl_x509_from_zval`).
fn recipient_certs(vm: &mut Vm, val: &Zval) -> Option<*mut sys::stack_st_X509> {
    let (items, from_array): (Vec<Zval>, bool) = match val {
        Zval::Arr(a) => (a.map_entries(|_, v| v.clone()), true),
        _ => (vec![val.clone()], false),
    };
    unsafe {
        let sk = OPENSSL_sk_new_null();
        if sk.is_null() {
            return None;
        }
        for item in &items {
            // php_openssl_x509_from_zval: object -> shared pointer, else string
            // data (no file:// support — the path is passed as raw PEM).
            let Some(c) = x509_from_param_arg(item, vm, 3, from_array) else {
                OPENSSL_sk_pop_free(sk, x509_free_cb);
                return None;
            };
            let by_obj = cert_of(&item.deref()).is_some();
            let cert = if by_obj { sys::X509_dup(c) } else { c };
            if cert.is_null() {
                store_errors(vm);
                OPENSSL_sk_pop_free(sk, x509_free_cb);
                return None;
            }
            if OPENSSL_sk_push(sk, cert as *mut c_void) <= 0 {
                sys::X509_free(cert);
                OPENSSL_sk_pop_free(sk, x509_free_cb);
                return None;
            }
        }
        Some(sk as *mut sys::stack_st_X509)
    }
}

/// `zval_try_get_string`: objects convert through `__toString`, and a failed
/// conversion (or a throwing `__toString`) propagates the raised error.
fn string_data(vm: &mut Vm, v: &Zval) -> Option<Vec<u8>> {
    let v = v.deref();
    match &v {
        Zval::Str(s) => Some(s.to_vec()),
        _ => vm.to_zstr(&v).map(|s| s.to_vec()),
    }
}

fn x509_stack_value(sk: *mut sys::stack_st_X509, i: c_int) -> *mut sys::X509 {
    unsafe { OPENSSL_sk_value(sk as *const c_void, i) as *mut sys::X509 }
}

fn x509_crl_stack_value(sk: *mut sys::stack_st_X509_CRL, i: c_int) -> *mut sys::X509_CRL {
    unsafe { OPENSSL_sk_value(sk as *const c_void, i) as *mut sys::X509_CRL }
}

fn x509_stack_len(sk: *mut sys::stack_st_X509) -> c_int {
    unsafe { OPENSSL_sk_num(sk as *const c_void) }
}

fn x509_crl_stack_len(sk: *mut sys::stack_st_X509_CRL) -> c_int {
    unsafe { OPENSSL_sk_num(sk as *const c_void) }
}

fn pem_x509_bytes(cert: *mut sys::X509) -> Option<Vec<u8>> {
    unsafe {
        let bio = sys::BIO_new(sys::BIO_s_mem());
        if bio.is_null() {
            return None;
        }
        let ok = sys::PEM_write_bio_X509(bio, cert) != 0;
        let out = ok.then(|| bio_mem(bio));
        BIO_free(bio);
        out
    }
}

fn pem_crl_bytes(crl: *mut sys::X509_CRL) -> Option<Vec<u8>> {
    unsafe {
        let bio = sys::BIO_new(sys::BIO_s_mem());
        if bio.is_null() {
            return None;
        }
        let ok = PEM_write_bio_X509_CRL(bio, crl) != 0;
        let out = ok.then(|| bio_mem(bio));
        BIO_free(bio);
        out
    }
}

/// `php_openssl_pem_read_bio_cms`.
fn pem_read_cms(bio: *mut sys::BIO) -> *mut sys::CMS_ContentInfo {
    unsafe { sys::PEM_read_bio_CMS(bio, std::ptr::null_mut(), None, std::ptr::null_mut()) }
}

/// `php_openssl_d2i_bio_cms`.
fn d2i_bio_cms(bio: *mut sys::BIO) -> *mut sys::CMS_ContentInfo {
    unsafe { d2i_CMS_bio(bio, std::ptr::null_mut()) }
}

/// `php_openssl_smime_read_cms`: the CMS_ContentInfo is preallocated, so
/// `SMIME_read_CMS_ex` fills it in rather than returning a new one.
fn smime_read_cms(bio: *mut sys::BIO, cont: *mut *mut sys::BIO) -> *mut sys::CMS_ContentInfo {
    unsafe { SMIME_read_CMS_ex(bio, 0, cont, std::ptr::null_mut()) }
}

fn pem_read_pkcs7(bio: *mut sys::BIO) -> *mut sys::PKCS7 {
    unsafe { sys::PEM_read_bio_PKCS7(bio, std::ptr::null_mut(), None, std::ptr::null_mut()) }
}

/// `php_openssl_x509_from_zval`: the bool is the caller's `free_cert`.
fn x509_from_zval_arg(vm: &mut Vm, v: &Zval, arg_num: usize) -> Option<(*mut sys::X509, bool)> {
    let cert = x509_from_param_arg(v, vm, arg_num, false)?;
    Some((cert, cert_of(&v.deref()).is_none()))
}

/// Headers are written verbatim before the S/MIME body: `Key: value` for a
/// string key, the bare value otherwise.
fn write_headers(vm: &mut Vm, out: *mut sys::BIO, headers: Option<&ArrayHandle>) -> bool {
    let Some(h) = headers else { return true };
    for (k, v) in h.iter() {
        let Some(s) = string_data(vm, &v) else {
            return false;
        };
        let c = cstr(&s);
        let ret = unsafe {
            match &*k {
                Key::Str(name) => {
                    let kc = cstr(name.as_bytes());
                    BIO_printf(out, c"%s: %s\n".as_ptr(), kc.as_ptr(), c.as_ptr())
                }
                Key::Int(_) => BIO_printf(out, c"%s\n".as_ptr(), c.as_ptr()),
            }
        };
        if ret < 0 {
            store_errors(vm);
            return false;
        }
    }
    true
}

fn headers_arg(args: &CallArgs, i: usize) -> Option<ArrayHandle> {
    match args.get(i).as_deref() {
        Some(Zval::Arr(a)) => Some(a.clone()),
        _ => None,
    }
}

/// A `?string` path argument; empty means "not given" in the C (`p!` yields an
/// empty buffer, which `if (p7bfilename)` treats as absent only for NULL —
/// an empty string is still a path, and BIO_new_file reports the failed open).
fn path_arg(args: &CallArgs, i: usize) -> Option<Vec<u8>> {
    match args.get(i).as_deref() {
        Some(Zval::Str(s)) => Some(s.to_vec()),
        Some(Zval::Null) | None => None,
        Some(v) => Some(vm_bytes(v)),
    }
}

fn vm_bytes(v: &Zval) -> Vec<u8> {
    match v.deref() {
        Zval::Str(s) => s.to_vec(),
        _ => Vec::new(),
    }
}

fn openssl_pkcs7_verify(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // "pl|p!ap!p!p!": every path slot is checked before the body runs
    if !zpp_path_nulls(vm, args, &[(0, 1), (2, 3), (4, 5), (5, 6), (6, 7)]) {
        return Zval::Long(-1);
    }
    let filename = bytes_of(vm, args, 0);
    let mut flags = long_of(args, 1, 0);
    let signers_filename = path_arg(args, 2);
    let ca_info = headers_arg(args, 3);
    let extracerts = path_arg(args, 4);
    let data_filename = path_arg(args, 5);
    let p7b_filename = path_arg(args, 6);

    let mut others: *mut c_void = std::ptr::null_mut();
    if let Some(f) = &extracerts {
        match load_all_certs_arg(vm, f, 5) {
            Some(sk) => others = sk,
            None => return Zval::Long(-1),
        }
    }
    flags &= !PKCS7_DETACHED;
    let Some(store) = setup_verify(vm, ca_info.as_ref()) else {
        if !others.is_null() {
            unsafe { OPENSSL_sk_pop_free(others, x509_free_cb) };
        }
        return Zval::Long(-1);
    };
    let mode = if flags & PKCS7_BINARY != 0 {
        c"rb"
    } else {
        c"r"
    };
    let Some(input) = bio_new_file_arg(vm, &filename, mode, 1) else {
        unsafe { sys::X509_STORE_free(store) };
        if !others.is_null() {
            unsafe { OPENSSL_sk_pop_free(others, x509_free_cb) };
        }
        return Zval::Long(-1);
    };
    unsafe {
        let mut datain: *mut sys::BIO = std::ptr::null_mut();
        let p7 = sys::SMIME_read_PKCS7(input, &mut datain);
        if p7.is_null() {
            store_errors(vm);
            BIO_free(input);
            sys::X509_STORE_free(store);
            if !others.is_null() {
                OPENSSL_sk_pop_free(others, x509_free_cb);
            }
            return Zval::Long(-1);
        }
        let mut dataout: *mut sys::BIO = std::ptr::null_mut();
        if let Some(f) = &data_filename {
            let m = if flags & PKCS7_BINARY != 0 {
                c"wb"
            } else {
                c"w"
            };
            match bio_new_file_arg(vm, f, m, 6) {
                Some(b) => dataout = b,
                None => {
                    BIO_free(input);
                    sys::PKCS7_free(p7);
                    BIO_free(datain);
                    sys::X509_STORE_free(store);
                    if !others.is_null() {
                        OPENSSL_sk_pop_free(others, x509_free_cb);
                    }
                    return Zval::Long(-1);
                }
            }
        }
        let mut p7bout: *mut sys::BIO = std::ptr::null_mut();
        if let Some(f) = &p7b_filename {
            let m = if flags & PKCS7_BINARY != 0 {
                c"wb"
            } else {
                c"w"
            };
            match bio_new_file_arg(vm, f, m, 7) {
                Some(b) => p7bout = b,
                None => {
                    BIO_free(input);
                    sys::PKCS7_free(p7);
                    BIO_free(datain);
                    BIO_free(dataout);
                    sys::X509_STORE_free(store);
                    if !others.is_null() {
                        OPENSSL_sk_pop_free(others, x509_free_cb);
                    }
                    return Zval::Long(-1);
                }
            }
        }

        let mut ret;
        if sys::PKCS7_verify(
            p7,
            others as *mut sys::stack_st_X509,
            store,
            datain,
            dataout,
            flags as c_int,
        ) != 0
        {
            ret = Zval::Bool(true);
            if let Some(f) = &signers_filename {
                let m = if flags & PKCS7_BINARY != 0 {
                    c"wb"
                } else {
                    c"w"
                };
                if let Some(certout) = bio_new_file_arg(vm, f, m, 3) {
                    let signers = sys::PKCS7_get0_signers(
                        p7,
                        others as *mut sys::stack_st_X509,
                        flags as c_int,
                    );
                    if !signers.is_null() {
                        for i in 0..x509_stack_len(signers) {
                            if sys::PEM_write_bio_X509(certout, x509_stack_value(signers, i)) == 0 {
                                store_errors(vm);
                                ret = Zval::Long(-1);
                                warn(vm, format!("Failed to write signer {i}"));
                            }
                        }
                        OPENSSL_sk_pop_free(signers as *mut c_void, x509_free_cb);
                    } else {
                        ret = Zval::Long(-1);
                        store_errors(vm);
                    }
                    BIO_free(certout);
                } else {
                    warn(
                        vm,
                        format!(
                            "Signature OK, but cannot open {} for writing",
                            String::from_utf8_lossy(f)
                        ),
                    );
                    ret = Zval::Long(-1);
                }
                if !p7bout.is_null() && sys::PEM_write_bio_PKCS7(p7bout, p7) == 0 {
                    warn(vm, "Failed to write PKCS7 to file");
                    store_errors(vm);
                    ret = Zval::Bool(false);
                }
            }
        } else {
            store_errors(vm);
            ret = Zval::Bool(false);
        }
        if !p7bout.is_null() {
            BIO_free(p7bout);
        }
        sys::X509_STORE_free(store);
        BIO_free(datain);
        BIO_free(input);
        BIO_free(dataout);
        sys::PKCS7_free(p7);
        if !others.is_null() {
            OPENSSL_sk_pop_free(others, x509_free_cb);
        }
        ret
    }
}

fn openssl_pkcs7_encrypt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // "ppza!|ll": the two path slots are checked before the body runs
    if !zpp_path_nulls(vm, args, &[(0, 1), (1, 2)]) {
        return Zval::Bool(false);
    }
    let infilename = bytes_of(vm, args, 0);
    let outfilename = bytes_of(vm, args, 1);
    let certs_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let headers = headers_arg(args, 3);
    let flags = long_of(args, 4, 0);
    let cipherid = long_of(args, 5, 5);

    let mode_in = if flags & PKCS7_BINARY != 0 {
        c"rb"
    } else {
        c"r"
    };
    let Some(infile) = bio_new_file_arg(vm, &infilename, mode_in, 1) else {
        return Zval::Bool(false);
    };
    let mode_out = if flags & PKCS7_BINARY != 0 {
        c"wb"
    } else {
        c"w"
    };
    let Some(outfile) = bio_new_file_arg(vm, &outfilename, mode_out, 2) else {
        unsafe { BIO_free(infile) };
        return Zval::Bool(false);
    };
    unsafe {
        let mut ret = Zval::Bool(false);
        let sk = recipient_certs(vm, &certs_arg);
        if let Some(sk) = sk {
            let Some(cipher) = pkcs7_cipher_from_algo(cipherid) else {
                warn(vm, "Failed to get cipher");
                OPENSSL_sk_pop_free(sk as *mut c_void, x509_free_cb);
                BIO_free(infile);
                BIO_free(outfile);
                return Zval::Bool(false);
            };
            let p7 = sys::PKCS7_encrypt(sk, infile, cipher, flags as c_int);
            if p7.is_null() {
                store_errors(vm);
            } else {
                if write_headers(vm, outfile, headers.as_ref()) {
                    bio_reset(infile);
                    if sys::SMIME_write_PKCS7(outfile, p7, infile, flags as c_int) != 0 {
                        ret = Zval::Bool(true);
                    } else {
                        store_errors(vm);
                    }
                }
                sys::PKCS7_free(p7);
            }
            OPENSSL_sk_pop_free(sk as *mut c_void, x509_free_cb);
            release_cipher(cipher);
        }
        BIO_free(infile);
        BIO_free(outfile);
        ret
    }
}

fn openssl_pkcs7_read(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    unsafe {
        // BIO_s_mem(): the C writes the input into a fresh memory BIO.
        let bio = sys::BIO_new(sys::BIO_s_mem());
        if bio.is_null() {
            return Zval::Bool(false);
        }
        if sys::BIO_write(bio, data.as_ptr() as *const c_void, data.len() as c_int) <= 0 {
            store_errors(vm);
            BIO_free(bio);
            return Zval::Bool(false);
        }
        let p7 = pem_read_pkcs7(bio);
        if p7.is_null() {
            store_errors(vm);
            BIO_free(bio);
            return Zval::Bool(false);
        }
        let nid = OBJ_obj2nid((*p7).type_ as *const c_void);
        let (mut certs, mut crls): (*mut sys::stack_st_X509, *mut sys::stack_st_X509_CRL) =
            (std::ptr::null_mut(), std::ptr::null_mut());
        if nid == NID_pkcs7_signed {
            if !(*p7).d.sign.is_null() {
                certs = (*(*p7).d.sign).cert;
                crls = (*(*p7).d.sign).crl;
            }
        } else if nid == NID_pkcs7_signedAndEnveloped && !(*p7).d.signed_and_enveloped.is_null() {
            certs = (*(*p7).d.signed_and_enveloped).cert;
            crls = (*(*p7).d.signed_and_enveloped).crl;
        }

        let mut out = ZArray::new();
        if !certs.is_null() {
            for i in 0..x509_stack_len(certs) {
                if let Some(bytes) = pem_x509_bytes(x509_stack_value(certs, i)) {
                    out.push(zs(bytes));
                }
            }
        }
        if !crls.is_null() {
            for i in 0..x509_crl_stack_len(crls) {
                if let Some(bytes) = pem_crl_bytes(x509_crl_stack_value(crls, i)) {
                    out.push(zs(bytes));
                }
            }
        }
        BIO_free(bio);
        sys::PKCS7_free(p7);
        set_ref(args, 1, Zval::arr(out));
        Zval::Bool(true)
    }
}

fn openssl_pkcs7_sign(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the path slots (plus #7) are checked before the body runs
    if !zpp_path_nulls(vm, args, &[(0, 1), (1, 2), (6, 7)]) {
        return Zval::Bool(false);
    }
    let infilename = bytes_of(vm, args, 0);
    let outfilename = bytes_of(vm, args, 1);
    let cert_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let key_arg = args.get(3).as_deref().cloned().unwrap_or(Zval::Null);
    let headers = headers_arg(args, 4);
    let flags = long_of(args, 5, PKCS7_DETACHED);
    let extracertsfilename = path_arg(args, 6);

    let mut others: *mut c_void = std::ptr::null_mut();
    if let Some(f) = &extracertsfilename {
        match load_all_certs_arg(vm, f, 7) {
            Some(sk) => others = sk,
            None => return Zval::Bool(false),
        }
    }
    let Some(privkey) = pkey_from_zval(vm, &key_arg, false, None, 4) else {
        if vm.exception.is_none() {
            warn(vm, "Error getting private key");
        }
        if !others.is_null() {
            unsafe { OPENSSL_sk_pop_free(others, x509_free_cb) };
        }
        return Zval::Bool(false);
    };
    let Some((cert, free_cert)) = x509_from_zval_arg(vm, &cert_arg, 3) else {
        warn(vm, "X.509 Certificate cannot be retrieved");
        unsafe {
            sys::EVP_PKEY_free(privkey);
            if !others.is_null() {
                OPENSSL_sk_pop_free(others, x509_free_cb);
            }
        }
        return Zval::Bool(false);
    };
    let mode_in = if flags & PKCS7_BINARY != 0 {
        c"rb"
    } else {
        c"r"
    };
    let infile = bio_new_file_arg(vm, &infilename, mode_in, 1);
    let Some(infile) = infile else {
        warn(
            vm,
            format!(
                "Error opening input file {}!",
                String::from_utf8_lossy(&infilename)
            ),
        );
        unsafe {
            sys::EVP_PKEY_free(privkey);
            if free_cert {
                sys::X509_free(cert);
            }
            if !others.is_null() {
                OPENSSL_sk_pop_free(others, x509_free_cb);
            }
        }
        return Zval::Bool(false);
    };
    let outfile = bio_new_file_arg(vm, &outfilename, c"wb", 2);
    let Some(outfile) = outfile else {
        warn(
            vm,
            format!(
                "Error opening output file {}!",
                String::from_utf8_lossy(&outfilename)
            ),
        );
        unsafe {
            BIO_free(infile);
            sys::EVP_PKEY_free(privkey);
            if free_cert {
                sys::X509_free(cert);
            }
            if !others.is_null() {
                OPENSSL_sk_pop_free(others, x509_free_cb);
            }
        }
        return Zval::Bool(false);
    };
    let mut ret = Zval::Bool(false);
    unsafe {
        let p7 = sys::PKCS7_sign(
            cert,
            privkey,
            others as *mut sys::stack_st_X509,
            infile,
            flags as c_int,
        );
        if p7.is_null() {
            store_errors(vm);
            warn(vm, "Error creating PKCS7 structure!");
        } else {
            bio_reset(infile);
            if write_headers(vm, outfile, headers.as_ref())
                && sys::SMIME_write_PKCS7(outfile, p7, infile, flags as c_int) != 0
            {
                ret = Zval::Bool(true);
            } else {
                store_errors(vm);
            }
            sys::PKCS7_free(p7);
        }
        BIO_free(infile);
        BIO_free(outfile);
        sys::EVP_PKEY_free(privkey);
        if free_cert {
            sys::X509_free(cert);
        }
        if !others.is_null() {
            OPENSSL_sk_pop_free(others, x509_free_cb);
        }
    }
    ret
}

fn openssl_pkcs7_decrypt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the two path slots are checked before the body runs
    if !zpp_path_nulls(vm, args, &[(0, 1), (1, 2)]) {
        return Zval::Bool(false);
    }
    let infilename = bytes_of(vm, args, 0);
    let outfilename = bytes_of(vm, args, 1);
    let cert_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let key_arg = match args.get(3).as_deref() {
        Some(Zval::Null) | None => cert_arg.clone(),
        Some(v) => v.clone(),
    };
    let Some((cert, free_cert)) = x509_from_zval_arg(vm, &cert_arg, 3) else {
        warn(vm, "X.509 Certificate cannot be retrieved");
        return Zval::Bool(false);
    };
    let Some(key) = pkey_from_zval(vm, &key_arg, false, None, 4) else {
        if vm.exception.is_none() {
            warn(vm, "Unable to get private key");
        }
        unsafe {
            if free_cert {
                sys::X509_free(cert);
            }
        }
        return Zval::Bool(false);
    };
    unsafe {
        let mut ret = Zval::Bool(false);
        let input = bio_new_file_arg(vm, &infilename, c"rb", 1);
        let output = bio_new_file_arg(vm, &outfilename, c"wb", 2);
        match (input, output) {
            (Some(input), Some(output)) => {
                let mut datain: *mut sys::BIO = std::ptr::null_mut();
                let p7 = sys::SMIME_read_PKCS7(input, &mut datain);
                if p7.is_null() {
                    store_errors(vm);
                } else {
                    if sys::PKCS7_decrypt(p7, key, cert, output, PKCS7_DETACHED as c_int) != 0 {
                        ret = Zval::Bool(true);
                    } else {
                        store_errors(vm);
                    }
                    sys::PKCS7_free(p7);
                }
                BIO_free(datain);
                BIO_free(input);
                BIO_free(output);
            }
            (input, output) => {
                if let Some(b) = input {
                    BIO_free(b);
                }
                if let Some(b) = output {
                    BIO_free(b);
                }
            }
        }
        sys::EVP_PKEY_free(key);
        if free_cert {
            sys::X509_free(cert);
        }
        ret
    }
}

fn openssl_cms_verify(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // "pl|p!ap!p!p!p!l": every path slot is checked before the body runs
    if !zpp_path_nulls(vm, args, &[(0, 1), (2, 3), (4, 5), (5, 6), (6, 7), (7, 8)]) {
        return Zval::Bool(false);
    }
    let filename = bytes_of(vm, args, 0);
    let flags = long_of(args, 1, 0);
    let signers_filename = path_arg(args, 2);
    let ca_info = headers_arg(args, 3);
    let extracerts = path_arg(args, 4);
    let data_filename = path_arg(args, 5);
    let p7b_filename = path_arg(args, 6);
    let sigfile = path_arg(args, 7);
    let encoding = long_of(args, 8, ENCODING_SMIME);

    let mode_in = if flags & PKCS7_BINARY != 0 {
        c"rb"
    } else {
        c"r"
    };
    let Some(input) = bio_new_file(vm, &filename, mode_in) else {
        return Zval::Bool(false);
    };
    unsafe {
        let mut ret = Zval::Bool(false);
        let mut sigbio = input;
        let mut sigbio_owned = false;
        if flags & CMS_DETACHED != 0
            && let Some(sigfile) = &sigfile
        {
            if encoding == ENCODING_SMIME {
                warn(vm, "Detached signatures not possible with S/MIME encoding");
                BIO_free(input);
                return Zval::Bool(false);
            }
            match bio_new_file_arg(vm, sigfile, mode_in, 8) {
                Some(b) => {
                    sigbio = b;
                    sigbio_owned = true;
                }
                None => {
                    BIO_free(input);
                    return Zval::Bool(false);
                }
            }
        }
        let mut datain: *mut sys::BIO = std::ptr::null_mut();
        let cms = match encoding {
            ENCODING_PEM => {
                datain = input;
                pem_read_cms(sigbio)
            }
            ENCODING_DER => {
                datain = input;
                d2i_bio_cms(sigbio)
            }
            ENCODING_SMIME => smime_read_cms(sigbio, &mut datain),
            _ => {
                warn(vm, "Unknown encoding");
                std::ptr::null_mut()
            }
        };
        if cms.is_null() {
            store_errors(vm);
            if datain != input && !datain.is_null() {
                BIO_free(datain);
            }
            if sigbio_owned {
                BIO_free(sigbio);
            }
            BIO_free(input);
            return ret;
        }
        if encoding != ENCODING_SMIME && flags & CMS_DETACHED == 0 {
            datain = std::ptr::null_mut();
        }
        let mut others: *mut c_void = std::ptr::null_mut();
        let mut ok = true;
        if let Some(f) = &extracerts {
            match load_all_certs_arg(vm, f, 5) {
                Some(sk) => others = sk,
                None => ok = false,
            }
        }
        if ok && let Some(store) = setup_verify(vm, ca_info.as_ref()) {
            let dataout_bio = match &data_filename {
                Some(f) => bio_new_file(vm, f, c"wb"),
                None => Some(std::ptr::null_mut()),
            };
            if let Some(dataout) = dataout_bio {
                let p7bout_bio = match &p7b_filename {
                    Some(f) => bio_new_file(vm, f, c"wb"),
                    None => Some(std::ptr::null_mut()),
                };
                if let Some(p7bout) = p7bout_bio {
                    if sys::CMS_verify(
                        cms,
                        others as *mut sys::stack_st_X509,
                        store,
                        datain,
                        dataout,
                        flags as c_uint,
                    ) != 0
                    {
                        ret = Zval::Bool(true);
                        if let Some(f) = &signers_filename {
                            match bio_new_file_arg(vm, f, c"wb", 3) {
                                Some(certout) => {
                                    let signers = CMS_get0_signers(cms);
                                    if !signers.is_null() {
                                        for i in 0..x509_stack_len(signers) {
                                            if sys::PEM_write_bio_X509(
                                                certout,
                                                x509_stack_value(signers, i),
                                            ) == 0
                                            {
                                                store_errors(vm);
                                                ret = Zval::Bool(false);
                                                warn(vm, format!("Failed to write signer {i}"));
                                            }
                                        }
                                        OPENSSL_sk_pop_free(signers as *mut c_void, x509_free_cb);
                                    } else {
                                        ret = Zval::Bool(false);
                                        store_errors(vm);
                                    }
                                    BIO_free(certout);
                                }
                                None => {
                                    warn(
                                        vm,
                                        format!(
                                            "Signature OK, but cannot open {} for writing",
                                            String::from_utf8_lossy(f)
                                        ),
                                    );
                                    ret = Zval::Bool(false);
                                }
                            }
                            if !p7bout.is_null() && sys::PEM_write_bio_CMS(p7bout, cms) == 0 {
                                warn(vm, "Failed to write CMS to file");
                                store_errors(vm);
                                ret = Zval::Bool(false);
                            }
                        }
                    } else {
                        store_errors(vm);
                        ret = Zval::Bool(false);
                    }
                    if !p7bout.is_null() {
                        BIO_free(p7bout);
                    }
                }
                BIO_free(dataout);
            }
            sys::X509_STORE_free(store);
        }
        if !others.is_null() {
            OPENSSL_sk_pop_free(others, x509_free_cb);
        }
        if !datain.is_null() && datain != input {
            BIO_free(datain);
        }
        if sigbio_owned {
            BIO_free(sigbio);
        }
        BIO_free(input);
        sys::CMS_ContentInfo_free(cms);
        ret
    }
}

fn openssl_cms_encrypt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the two path slots are checked before the body runs
    if !zpp_path_nulls(vm, args, &[(0, 1), (1, 2)]) {
        return Zval::Bool(false);
    }
    let infilename = bytes_of(vm, args, 0);
    let outfilename = bytes_of(vm, args, 1);
    let certs_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let headers = headers_arg(args, 3);
    let flags = long_of(args, 4, 0);
    let encoding = long_of(args, 5, ENCODING_SMIME);
    let cipher_arg = args.get(6).map(|v| v.deref());
    let cipherid = long_of(args, 6, 5);

    let mode_in = if flags & PKCS7_BINARY != 0 {
        c"rb"
    } else {
        c"r"
    };
    let Some(infile) = bio_new_file_arg(vm, &infilename, mode_in, 1) else {
        return Zval::Bool(false);
    };
    let mode_out = if flags & PKCS7_BINARY != 0 {
        c"wb"
    } else {
        c"w"
    };
    let Some(outfile) = bio_new_file_arg(vm, &outfilename, mode_out, 2) else {
        unsafe { BIO_free(infile) };
        return Zval::Bool(false);
    };
    unsafe {
        let mut ret = Zval::Bool(false);
        let Some(sk) = recipient_certs(vm, &certs_arg) else {
            BIO_free(infile);
            BIO_free(outfile);
            return ret;
        };
        let cipher = match cipher_arg {
            Some(Zval::Str(s)) => cipher_by_name(&s),
            _ => pkcs7_cipher_from_algo(cipherid),
        };
        let Some(cipher) = cipher else {
            warn(vm, "Failed to get cipher");
            OPENSSL_sk_pop_free(sk as *mut c_void, x509_free_cb);
            BIO_free(infile);
            BIO_free(outfile);
            return ret;
        };
        let cms = sys::CMS_encrypt(sk, infile, cipher, flags as c_uint);
        if cms.is_null() {
            store_errors(vm);
        } else {
            let need_final = flags & CMS_PARTIAL != 0 && flags & CMS_STREAM == 0;
            let headers_ok =
                encoding != ENCODING_SMIME || write_headers(vm, outfile, headers.as_ref());
            bio_reset(infile);
            if !headers_ok {
                // ret stays false
            } else {
                let ok = match encoding {
                    ENCODING_SMIME => SMIME_write_CMS(outfile, cms, infile, flags as c_int) != 0,
                    ENCODING_DER => {
                        (need_final
                            && CMS_final(cms, infile, std::ptr::null_mut(), flags as c_uint) == 1
                            || !need_final)
                            && i2d_CMS_bio(outfile, cms) == 1
                    }
                    ENCODING_PEM => {
                        (need_final
                            && CMS_final(cms, infile, std::ptr::null_mut(), flags as c_uint) == 1
                            || !need_final)
                            && if flags & CMS_STREAM != 0 {
                                PEM_write_bio_CMS_stream(outfile, cms, infile, flags as c_int) != 0
                            } else {
                                sys::PEM_write_bio_CMS(outfile, cms) != 0
                            }
                    }
                    _ => {
                        warn(vm, "Unknown OPENSSL encoding");
                        false
                    }
                };
                if ok {
                    ret = Zval::Bool(true);
                } else {
                    store_errors(vm);
                }
            }
            sys::CMS_ContentInfo_free(cms);
        }
        OPENSSL_sk_pop_free(sk as *mut c_void, x509_free_cb);
        release_cipher(cipher);
        BIO_free(infile);
        BIO_free(outfile);
        ret
    }
}

fn openssl_cms_read(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    unsafe {
        // BIO_s_mem(): the C writes the input into a fresh memory BIO.
        let bio = sys::BIO_new(sys::BIO_s_mem());
        if bio.is_null() {
            return Zval::Bool(false);
        }
        if sys::BIO_write(bio, data.as_ptr() as *const c_void, data.len() as c_int) <= 0 {
            store_errors(vm);
            BIO_free(bio);
            return Zval::Bool(false);
        }
        let cms = pem_read_cms(bio);
        if cms.is_null() {
            store_errors(vm);
            BIO_free(bio);
            return Zval::Bool(false);
        }
        let nid = OBJ_obj2nid(CMS_get0_type(cms));
        let (mut certs, mut crls): (*mut sys::stack_st_X509, *mut sys::stack_st_X509_CRL) =
            (std::ptr::null_mut(), std::ptr::null_mut());
        if nid == NID_pkcs7_signed || nid == NID_pkcs7_signedAndEnveloped {
            certs = CMS_get1_certs(cms);
            crls = CMS_get1_crls(cms);
        }
        let mut out = ZArray::new();
        if !certs.is_null() {
            for i in 0..x509_stack_len(certs) {
                if let Some(bytes) = pem_x509_bytes(x509_stack_value(certs, i)) {
                    out.push(zs(bytes));
                }
            }
        }
        if !crls.is_null() {
            for i in 0..x509_crl_stack_len(crls) {
                if let Some(bytes) = pem_crl_bytes(x509_crl_stack_value(crls, i)) {
                    out.push(zs(bytes));
                }
            }
        }
        BIO_free(bio);
        sys::CMS_ContentInfo_free(cms);
        if !certs.is_null() {
            OPENSSL_sk_pop_free(certs as *mut c_void, x509_free_cb);
        }
        if !crls.is_null() {
            OPENSSL_sk_pop_free(crls as *mut c_void, x509_crl_free_cb);
        }
        set_ref(args, 1, Zval::arr(out));
        Zval::Bool(true)
    }
}

fn openssl_cms_sign(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the path slots (plus #8) are checked before the body runs
    if !zpp_path_nulls(vm, args, &[(0, 1), (1, 2), (7, 8)]) {
        return Zval::Bool(false);
    }
    let infilename = bytes_of(vm, args, 0);
    let outfilename = bytes_of(vm, args, 1);
    let cert_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let key_arg = args.get(3).as_deref().cloned().unwrap_or(Zval::Null);
    let headers = headers_arg(args, 4);
    let flags = long_of(args, 5, 0);
    let encoding = long_of(args, 6, ENCODING_SMIME);
    let extracertsfilename = path_arg(args, 7);

    let mut others: *mut c_void = std::ptr::null_mut();
    if let Some(f) = &extracertsfilename {
        match load_all_certs_arg(vm, f, 8) {
            Some(sk) => others = sk,
            None => return Zval::Bool(false),
        }
    }
    let Some(privkey) = pkey_from_zval(vm, &key_arg, false, None, 4) else {
        if vm.exception.is_none() {
            warn(vm, "Error getting private key");
        }
        if !others.is_null() {
            unsafe { OPENSSL_sk_pop_free(others, x509_free_cb) };
        }
        return Zval::Bool(false);
    };
    let Some((cert, free_cert)) = x509_from_zval_arg(vm, &cert_arg, 3) else {
        warn(vm, "X.509 Certificate cannot be retrieved");
        unsafe {
            sys::EVP_PKEY_free(privkey);
            if !others.is_null() {
                OPENSSL_sk_pop_free(others, x509_free_cb);
            }
        }
        return Zval::Bool(false);
    };
    if encoding & ENCODING_SMIME != 0 && flags & CMS_DETACHED != 0 {
        warn(vm, "Detached signatures not possible with S/MIME encoding");
        unsafe {
            sys::EVP_PKEY_free(privkey);
            if free_cert {
                sys::X509_free(cert);
            }
            if !others.is_null() {
                OPENSSL_sk_pop_free(others, x509_free_cb);
            }
        }
        return Zval::Bool(false);
    }
    let need_final = flags & CMS_PARTIAL != 0 && flags & CMS_STREAM == 0;
    let mode_in = if flags & PKCS7_BINARY != 0 {
        c"rb"
    } else {
        c"r"
    };
    let infile = bio_new_file_arg(vm, &infilename, mode_in, 1);
    let Some(infile) = infile else {
        warn(
            vm,
            format!(
                "Error opening input file {}!",
                String::from_utf8_lossy(&infilename)
            ),
        );
        unsafe {
            sys::EVP_PKEY_free(privkey);
            if free_cert {
                sys::X509_free(cert);
            }
            if !others.is_null() {
                OPENSSL_sk_pop_free(others, x509_free_cb);
            }
        }
        return Zval::Bool(false);
    };
    let outfile = bio_new_file_arg(vm, &outfilename, c"wb", 2);
    let Some(outfile) = outfile else {
        warn(
            vm,
            format!(
                "Error opening output file {}!",
                String::from_utf8_lossy(&outfilename)
            ),
        );
        unsafe {
            BIO_free(infile);
            sys::EVP_PKEY_free(privkey);
            if free_cert {
                sys::X509_free(cert);
            }
            if !others.is_null() {
                OPENSSL_sk_pop_free(others, x509_free_cb);
            }
        }
        return Zval::Bool(false);
    };
    let mut ret = Zval::Bool(false);
    unsafe {
        let cms = sys::CMS_sign(
            cert,
            privkey,
            others as *mut sys::stack_st_X509,
            infile,
            flags as c_uint,
        );
        if cms.is_null() {
            store_errors(vm);
            warn(vm, "Error creating CMS structure!");
        } else if bio_reset(infile) != 0 {
            store_errors(vm);
        } else {
            let headers_ok =
                encoding != ENCODING_SMIME || write_headers(vm, outfile, headers.as_ref());
            if headers_ok {
                let ok = match encoding {
                    ENCODING_SMIME => SMIME_write_CMS(outfile, cms, infile, flags as c_int) != 0,
                    ENCODING_DER => {
                        (need_final
                            && CMS_final(cms, infile, std::ptr::null_mut(), flags as c_uint) == 1
                            || !need_final)
                            && i2d_CMS_bio(outfile, cms) == 1
                    }
                    ENCODING_PEM => {
                        (need_final
                            && CMS_final(cms, infile, std::ptr::null_mut(), flags as c_uint) == 1
                            || !need_final)
                            && if flags & CMS_STREAM != 0 {
                                PEM_write_bio_CMS_stream(outfile, cms, infile, flags as c_int) != 0
                            } else {
                                sys::PEM_write_bio_CMS(outfile, cms) != 0
                            }
                    }
                    _ => {
                        warn(vm, "Unknown OPENSSL encoding");
                        false
                    }
                };
                if ok {
                    ret = Zval::Bool(true);
                } else {
                    store_errors(vm);
                }
            }
            sys::CMS_ContentInfo_free(cms);
        }
        BIO_free(infile);
        BIO_free(outfile);
        sys::EVP_PKEY_free(privkey);
        if free_cert {
            sys::X509_free(cert);
        }
        if !others.is_null() {
            OPENSSL_sk_pop_free(others, x509_free_cb);
        }
    }
    ret
}

fn openssl_cms_decrypt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the two path slots are checked before the body runs
    if !zpp_path_nulls(vm, args, &[(0, 1), (1, 2)]) {
        return Zval::Bool(false);
    }
    let infilename = bytes_of(vm, args, 0);
    let outfilename = bytes_of(vm, args, 1);
    let cert_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let key_arg = match args.get(3).as_deref() {
        Some(Zval::Null) | None => cert_arg.clone(),
        Some(v) => v.clone(),
    };
    let encoding = long_of(args, 4, ENCODING_SMIME);
    let Some((cert, free_cert)) = x509_from_zval_arg(vm, &cert_arg, 3) else {
        warn(vm, "X.509 Certificate cannot be retrieved");
        return Zval::Bool(false);
    };
    let Some(key) = pkey_from_zval(vm, &key_arg, false, None, 4) else {
        if vm.exception.is_none() {
            warn(vm, "Unable to get private key");
        }
        unsafe {
            if free_cert {
                sys::X509_free(cert);
            }
        }
        return Zval::Bool(false);
    };
    unsafe {
        let mut ret = Zval::Bool(false);
        let input = bio_new_file_arg(vm, &infilename, c"rb", 1);
        let output = bio_new_file_arg(vm, &outfilename, c"wb", 2);
        if let (Some(input), Some(output)) = (input, output) {
            let mut datain: *mut sys::BIO = std::ptr::null_mut();
            let cms = match encoding {
                ENCODING_DER => d2i_bio_cms(input),
                ENCODING_PEM => pem_read_cms(input),
                ENCODING_SMIME => smime_read_cms(input, &mut datain),
                _ => {
                    vm.value_error("must be an OPENSSL_ENCODING_* constant");
                    std::ptr::null_mut()
                }
            };
            if !cms.is_null() {
                if sys::CMS_decrypt(cms, key, cert, std::ptr::null_mut(), output, 0) != 0 {
                    ret = Zval::Bool(true);
                } else {
                    store_errors(vm);
                }
                sys::CMS_ContentInfo_free(cms);
            } else {
                store_errors(vm);
            }
            BIO_free(datain);
            BIO_free(input);
            BIO_free(output);
        } else {
            if let Some(b) = input {
                BIO_free(b);
            }
            if let Some(b) = output {
                BIO_free(b);
            }
        }
        sys::EVP_PKEY_free(key);
        if free_cert {
            sys::X509_free(cert);
        }
        ret
    }
}

// ---- CSR ------------------------------------------------------------------------------------------

fn openssl_csr_new(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let dn = match args.first().as_deref() {
        Some(Zval::Arr(a)) => a.clone(),
        _ => return Zval::Bool(false),
    };
    let key_arg = args.get(1).map(|v| v.deref()).unwrap_or(Zval::Null);
    let opts = match args.get(2).as_deref() {
        Some(Zval::Arr(a)) => Some(a.clone()),
        _ => None,
    };
    let attribs = match args.get(3).as_deref() {
        Some(Zval::Arr(a)) => Some(a.clone()),
        _ => None,
    };
    let mut req = match parse_config(vm, opts.as_ref()) {
        Some(r) => r,
        None => return Zval::Bool(false),
    };
    let mut we_made_the_key = false;
    let out_pkey_val = match &key_arg {
        Zval::Null | Zval::Undef => None,
        other => pkey_from_zval(vm, other, false, None, 2),
    };
    if let Some(k) = out_pkey_val {
        req.priv_key = k;
    }
    if req.priv_key.is_null() {
        match generate_private_key(vm, &mut req) {
            Some(k) => {
                req.priv_key = k;
                we_made_the_key = true;
            }
            None => {
                warn(vm, "Unable to generate a private key");
                return Zval::Bool(false);
            }
        }
    }
    let csr = unsafe { sys::X509_REQ_new() };
    if csr.is_null() {
        store_errors(vm);
        return Zval::Bool(false);
    }
    let mut ret = Zval::Bool(false);
    let mut csr_used = false;
    if csr_make(vm, &req, csr, &dn, attribs.as_ref()) {
        if let Some(sect) = &req.request_extensions_section {
            let mut ctx: X509V3Ctx = unsafe { std::mem::zeroed() };
            unsafe {
                X509V3_set_ctx(
                    &mut ctx,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                );
                ctx.subject_req = csr;
                X509V3_EXT_REQ_add_nconf(req.conf, &mut ctx, cstr(sect).as_ptr(), csr);
            }
        }
        if unsafe { sys::X509_REQ_sign(csr, req.priv_key, req.digest) } != 0 {
            ret = new_csr_obj(vm, csr);
            csr_used = true;
            if we_made_the_key {
                let key = std::mem::replace(&mut req.priv_key, std::ptr::null_mut());
                let obj = new_pkey_obj(vm, key, true);
                set_ref(args, 1, obj);
            }
        } else {
            store_errors(vm);
            warn(vm, "Error signing request");
        }
    }
    if !csr_used {
        unsafe { sys::X509_REQ_free(csr) };
    }
    ret
}

fn csr_add_subj_entry(vm: &mut Vm, item: &Zval, subj: *mut sys::X509_NAME, nid: c_int) -> bool {
    let val = vm.zval_to_bytes_silent(item);
    let ok = unsafe {
        sys::X509_NAME_add_entry_by_NID(
            subj,
            nid,
            0x1000, // MBSTRING_UTF8
            val.as_ptr(),
            val.len() as c_int,
            -1,
            0,
        )
    };
    if ok == 0 {
        store_errors(vm);
        warn(
            vm,
            format!(
                "dn: add_entry_by_NID {} -> {} (failed)",
                nid,
                String::from_utf8_lossy(&val)
            ),
        );
    }
    ok != 0
}

fn csr_make(
    vm: &mut Vm,
    req: &Req,
    csr: *mut sys::X509_REQ,
    dn: &ArrayHandle,
    attribs: Option<&ArrayHandle>,
) -> bool {
    unsafe {
        let sect = conf_get_string(req.conf, Some(&req.section), "distinguished_name");
        let Some(sect) = sect else {
            store_errors(vm);
            return false;
        };
        let dn_sk = NCONF_get_section(req.conf, cstr(&sect).as_ptr());
        if dn_sk.is_null() {
            store_errors(vm);
            return false;
        }
        let attr_sect = conf_get_string(req.conf, Some(&req.section), "attributes");
        let attr_sk = match &attr_sect {
            Some(s) => NCONF_get_section(req.conf, cstr(s).as_ptr()),
            None => std::ptr::null(),
        };
        if attr_sect.is_some() && attr_sk.is_null() {
            store_errors(vm);
            return false;
        }
        if sys::X509_REQ_set_version(csr, 0) == 0 {
            store_errors(vm);
            return false;
        }
        let subj = sys::X509_REQ_get_subject_name(csr);
        for (k, item) in dn.iter() {
            let Key::Str(name) = &*k else { continue };
            let nid = OBJ_txt2nid(cstr(name).as_ptr());
            if nid == NID_undef {
                warn(
                    vm,
                    format!(
                        "dn: {} is not a recognized name",
                        String::from_utf8_lossy(name)
                    ),
                );
                continue;
            }
            match &*item {
                Zval::Arr(list) => {
                    for (_, sub) in list.iter() {
                        if !csr_add_subj_entry(vm, &sub, subj, nid) {
                            return false;
                        }
                    }
                }
                other => {
                    if !csr_add_subj_entry(vm, other, subj, nid) {
                        return false;
                    }
                }
            }
        }
        // defaults from the config section ([req_distinguished_name])
        for i in 0..OPENSSL_sk_num(dn_sk) {
            let v = OPENSSL_sk_value(dn_sk, i) as *const ConfValue;
            if v.is_null() || (*v).name.is_null() || (*v).value.is_null() {
                continue;
            }
            let tname = CStr::from_ptr((*v).name).to_bytes().to_vec();
            if !tname.ends_with(b"_default") {
                continue;
            }
            let mut t = &tname[..tname.len() - 8];
            if let Some(pos) = t.iter().position(|&c| c == b':' || c == b',' || c == b'.') {
                t = &t[pos + 1..];
            }
            let nid = OBJ_txt2nid(cstr(t).as_ptr());
            let existing = sys::X509_NAME_get_index_by_NID(subj, nid, -1);
            if existing >= 0 {
                continue;
            }
            let val = CStr::from_ptr((*v).value).to_bytes().to_vec();
            if sys::X509_NAME_add_entry_by_NID(
                subj,
                nid,
                0x1000,
                val.as_ptr(),
                val.len() as c_int,
                -1,
                0,
            ) == 0
            {
                store_errors(vm);
                warn(
                    vm,
                    format!(
                        "add_entry_by_txt {} -> {} (failed)",
                        String::from_utf8_lossy(t),
                        String::from_utf8_lossy(&val)
                    ),
                );
                return false;
            }
        }
        if let Some(attribs) = attribs {
            for (k, item) in attribs.iter() {
                let Key::Str(name) = &*k else {
                    warn(vm, "attributes: numeric fild names are not supported");
                    continue;
                };
                let nid = OBJ_txt2nid(cstr(name).as_ptr());
                if nid != NID_undef {
                    let val = vm.zval_to_bytes_silent(&item);
                    if sys::X509_REQ_add1_attr_by_NID(
                        csr,
                        nid,
                        0x1000,
                        val.as_ptr(),
                        val.len() as c_int,
                    ) == 0
                    {
                        store_errors(vm);
                        warn(
                            vm,
                            format!(
                                "attributes: add_attr_by_NID {} -> {} (failed)",
                                nid,
                                String::from_utf8_lossy(&val)
                            ),
                        );
                        return false;
                    }
                } else {
                    warn(
                        vm,
                        format!(
                            "attributes: {} is not a recognized attribute name",
                            String::from_utf8_lossy(name)
                        ),
                    );
                }
            }
            for i in 0..OPENSSL_sk_num(attr_sk) {
                let v = OPENSSL_sk_value(attr_sk, i) as *const ConfValue;
                if v.is_null() || (*v).name.is_null() || (*v).value.is_null() {
                    continue;
                }
                let nid = OBJ_txt2nid((*v).name);
                if sys::X509_REQ_get_attr_by_NID(csr, nid, -1) >= 0 {
                    continue;
                }
                if sys::X509_REQ_add1_attr_by_txt(
                    csr,
                    (*v).name,
                    0x1000,
                    (*v).value as *const c_uchar,
                    CStr::from_ptr((*v).value).to_bytes().len() as c_int,
                ) == 0
                {
                    store_errors(vm);
                    warn(
                        vm,
                        format!(
                            "add1_attr_by_txt {} -> {} (failed; check error queue and value of string_mask OpenSSL option if illegal characters are reported)",
                            CStr::from_ptr((*v).name).to_string_lossy(),
                            CStr::from_ptr((*v).value).to_string_lossy()
                        ),
                    );
                    return false;
                }
            }
        }
        if sys::X509_REQ_set_pubkey(csr, req.priv_key) == 0 {
            store_errors(vm);
        }
        true
    }
}

fn openssl_csr_export(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let csr_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let notext = args
        .get(2)
        .map(|v| crate::vm::ops::truthy(&v))
        .unwrap_or(true);
    let Some(csr) = csr_from_param(&csr_arg, vm) else {
        warn(vm, "X.509 Certificate Signing Request cannot be retrieved");
        return Zval::Bool(false);
    };
    let free = csr_of(&csr_arg).is_none();
    let out = csr_export_bytes(vm, csr, notext);
    if free {
        unsafe { sys::X509_REQ_free(csr) };
    }
    match out {
        Some(v) => {
            set_ref(args, 1, zs(v));
            Zval::Bool(true)
        }
        None => Zval::Bool(false),
    }
}

fn csr_export_bytes(vm: &mut Vm, csr: *mut sys::X509_REQ, notext: bool) -> Option<Vec<u8>> {
    let bio = unsafe { sys::BIO_new(sys::BIO_s_mem()) };
    if bio.is_null() {
        store_errors(vm);
        return None;
    }
    if !notext && unsafe { sys::X509_REQ_print(bio, csr) } == 0 {
        store_errors(vm);
    }
    if unsafe { sys::PEM_write_bio_X509_REQ(bio, csr) } == 0 {
        store_errors(vm);
        unsafe { BIO_free(bio) };
        return None;
    }
    let out = bio_mem(bio);
    unsafe { BIO_free(bio) };
    Some(out)
}

fn openssl_csr_export_to_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let csr_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let filename = bytes_of(vm, args, 1);
    let notext = args
        .get(2)
        .map(|v| crate::vm::ops::truthy(&v))
        .unwrap_or(true);
    let Some(csr) = csr_from_param(&csr_arg, vm) else {
        warn(vm, "X.509 Certificate Signing Request cannot be retrieved");
        return Zval::Bool(false);
    };
    let free = csr_of(&csr_arg).is_none();
    let out = csr_export_bytes(vm, csr, notext);
    if free {
        unsafe { sys::X509_REQ_free(csr) };
    }
    let Some(bytes) = out else {
        return Zval::Bool(false);
    };
    Zval::Bool(write_openssl_file(vm, &filename, &bytes, true))
}

fn openssl_csr_get_subject(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let csr_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let short = args
        .get(1)
        .map(|v| crate::vm::ops::truthy(&v))
        .unwrap_or(true);
    // the C returns false without a warning here (php_openssl_csr_from_param is silent)
    let Some(csr) = csr_from_param(&csr_arg, vm) else {
        return Zval::Bool(false);
    };
    let free = csr_of(&csr_arg).is_none();
    let mut out = ZArray::new();
    let subj = unsafe { sys::X509_REQ_get_subject_name(csr) };
    add_name_entry(&mut out, None, subj, short);
    if free {
        unsafe { sys::X509_REQ_free(csr) };
    }
    Zval::arr(out)
}

fn openssl_csr_get_public_key(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let csr_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let Some(csr) = csr_from_param(&csr_arg, vm) else {
        return Zval::Bool(false);
    };
    let free = csr_of(&csr_arg).is_none();
    let orig = unsafe { sys::X509_REQ_get_pubkey(csr) };
    let pkey = if orig.is_null() {
        std::ptr::null_mut()
    } else {
        extract_public_key(orig)
    };
    if !orig.is_null() {
        unsafe { sys::EVP_PKEY_free(orig) };
    }
    if free {
        unsafe { sys::X509_REQ_free(csr) };
    }
    if pkey.is_null() {
        store_errors(vm);
        return Zval::Bool(false);
    }
    new_pkey_obj(vm, pkey, false)
}

#[allow(
    clippy::unnecessary_cast,
    reason = "Native C integer widths vary by target ABI"
)]
fn openssl_csr_sign(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let csr_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let ca_arg = args.get(1).as_deref().cloned().unwrap_or(Zval::Null);
    let key_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let days = long_of(args, 3, 0);
    let opts = match args.get(4).as_deref() {
        Some(Zval::Arr(a)) => Some(a.clone()),
        _ => None,
    };
    let serial = long_of(args, 5, 0);
    let serial_hex = match args.get(6).as_deref() {
        Some(Zval::Str(s)) => Some(s.to_vec()),
        _ => None,
    };
    let Some(csr) = csr_from_param(&csr_arg, vm) else {
        warn(vm, "X.509 Certificate Signing Request cannot be retrieved");
        return Zval::Bool(false);
    };
    let csr_free = csr_of(&csr_arg).is_none();
    let mut cert: *mut sys::X509 = std::ptr::null_mut();
    if !ca_arg.is_null() {
        match x509_from_param(&ca_arg, vm) {
            Some(x) => cert = x,
            None => {
                warn(vm, "X.509 Certificate cannot be retrieved");
                if csr_free {
                    unsafe { sys::X509_REQ_free(csr) };
                }
                return Zval::Bool(false);
            }
        }
    }
    let ca_free = cert_of(&ca_arg).is_none() && !cert.is_null();
    let mut priv_key = pkey_from_zval(vm, &key_arg, false, Some(b""), 3);
    let result = (|| -> Option<Zval> {
        let priv_key = match priv_key.as_mut() {
            Some(k) => *k,
            None => {
                if vm.exception.is_none() {
                    warn(vm, "Cannot get private key from parameter 3");
                }
                return None;
            }
        };
        unsafe {
            if !cert.is_null() && X509_check_private_key(cert, priv_key) == 0 {
                store_errors(vm);
                warn(vm, "Private key does not correspond to signing cert");
                return None;
            }
            if days < 0 || days > c_long::MAX as i64 / 86400 {
                warn(
                    vm,
                    format!("Days must be between 0 and {}", c_long::MAX / 86400),
                );
                return None;
            }
            let req = parse_config(vm, opts.as_ref())?;
            let req_key = sys::X509_REQ_get_pubkey(csr);
            if req_key.is_null() {
                store_errors(vm);
                warn(vm, "Error unpacking public key");
                return None;
            }
            let verified = sys::X509_REQ_verify(csr, req_key);
            if verified < 0 {
                store_errors(vm);
                warn(vm, "Signature verification problems");
                sys::EVP_PKEY_free(req_key);
                return None;
            }
            if verified == 0 {
                warn(vm, "Signature did not match the certificate request");
                sys::EVP_PKEY_free(req_key);
                return None;
            }
            let new_cert = sys::X509_new();
            if new_cert.is_null() {
                store_errors(vm);
                warn(vm, "No memory");
                sys::EVP_PKEY_free(req_key);
                return None;
            }
            let fail = |_vm: &mut Vm| -> Option<Zval> {
                sys::X509_free(new_cert);
                sys::EVP_PKEY_free(req_key);
                None
            };
            if sys::X509_set_version(new_cert, 2) == 0 {
                return fail(vm);
            }
            match &serial_hex {
                Some(hex) => {
                    if hex.len() > 200 {
                        warn(vm, "Error parsing serial number because it is too long");
                        return fail(vm);
                    }
                    let in_ =
                        sys::BIO_new_mem_buf(hex.as_ptr() as *const c_void, hex.len() as c_int);
                    if in_.is_null() {
                        store_errors(vm);
                        warn(
                            vm,
                            "Error parsing serial number because memory allocation failed",
                        );
                        return fail(vm);
                    }
                    let mut buffer = [0u8; 256];
                    let success = a2i_ASN1_INTEGER(
                        in_,
                        sys::X509_get_serialNumber(new_cert),
                        buffer.as_mut_ptr() as *mut c_char,
                        buffer.len() as c_int,
                    );
                    BIO_free(in_);
                    if success == 0 {
                        store_errors(vm);
                        warn(vm, "Error parsing serial number");
                        return fail(vm);
                    }
                }
                None => {
                    if sys::ASN1_INTEGER_set(sys::X509_get_serialNumber(new_cert), serial as c_long)
                        == 0
                    {
                        store_errors(vm);
                        warn(vm, "Error setting serial number");
                        return fail(vm);
                    }
                }
            }
            if sys::X509_set_subject_name(new_cert, sys::X509_REQ_get_subject_name(csr)) == 0 {
                store_errors(vm);
                return fail(vm);
            }
            let issuer_src = if cert.is_null() { new_cert } else { cert };
            if sys::X509_set_issuer_name(new_cert, sys::X509_get_subject_name(issuer_src)) == 0 {
                store_errors(vm);
                return fail(vm);
            }
            let not_after = 60 * 60 * 24 * days;
            if sys::X509_gmtime_adj(sys::X509_getm_notBefore(new_cert), 0).is_null()
                || sys::X509_gmtime_adj(sys::X509_getm_notAfter(new_cert), not_after as c_long)
                    .is_null()
            {
                store_errors(vm);
                return fail(vm);
            }
            if sys::X509_set_pubkey(new_cert, req_key) == 0 {
                store_errors(vm);
                return fail(vm);
            }
            if let Some(sect) = &req.extensions_section {
                let mut ctx: X509V3Ctx = std::mem::zeroed();
                X509V3_set_ctx(&mut ctx, issuer_src, new_cert, csr, std::ptr::null_mut(), 0);
                sys::X509V3_set_nconf(&mut ctx as *mut X509V3Ctx as *mut sys::X509V3_CTX, req.conf);
                if X509V3_EXT_add_nconf(req.conf, &mut ctx, cstr(sect).as_ptr(), new_cert) == 0 {
                    store_errors(vm);
                    return fail(vm);
                }
            }
            if sys::X509_sign(new_cert, priv_key, req.digest) == 0 {
                store_errors(vm);
                warn(vm, "Failed to sign it");
                return fail(vm);
            }
            sys::EVP_PKEY_free(req_key);
            Some(new_cert_obj(vm, new_cert))
        }
    })();
    if let Some(k) = priv_key.as_ref() {
        unsafe { sys::EVP_PKEY_free(*k) };
    }
    if csr_free {
        unsafe { sys::X509_REQ_free(csr) };
    }
    if ca_free {
        unsafe { sys::X509_free(cert) };
    }
    result.unwrap_or(Zval::Bool(false))
}

// libcrypto's asn1/a_int.c helper; not declared by openssl-sys.
unsafe extern "C" {
    fn a2i_ASN1_INTEGER(
        bp: *mut sys::BIO,
        bs: *mut sys::ASN1_INTEGER,
        buf: *mut c_char,
        size: c_int,
    ) -> c_int;
}

// ---- PKCS#12 ---------------------------------------------------------------------------------------

fn openssl_pkcs12_export(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cert_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let key_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let pass = match args.get(3).as_deref() {
        Some(Zval::Str(s)) => s.to_vec(),
        _ => Vec::new(),
    };
    let opts = match args.get(4).as_deref() {
        Some(Zval::Arr(a)) => Some(a.clone()),
        _ => None,
    };
    let Some(cert) = x509_from_param(&cert_arg, vm) else {
        warn(vm, "X.509 Certificate cannot be retrieved");
        return Zval::Bool(false);
    };
    let cert_free = cert_of(&cert_arg).is_none();
    let Some(key) = pkey_from_zval(vm, &key_arg, false, Some(&pass), 3) else {
        if vm.exception.is_none() {
            warn(vm, "Cannot get private key from parameter 3");
        }
        if cert_free {
            unsafe { sys::X509_free(cert) };
        }
        return Zval::Bool(false);
    };
    let out = pkcs12_bytes(vm, cert, key, &pass, opts.as_ref());
    unsafe { sys::EVP_PKEY_free(key) };
    if cert_free {
        unsafe { sys::X509_free(cert) };
    }
    match out {
        Some(v) => {
            set_ref(args, 1, zs(v));
            Zval::Bool(true)
        }
        None => Zval::Bool(false),
    }
}

/// `php_openssl_array_to_X509_sk`.
fn certs_stack_from_zval(vm: &mut Vm, val: &Zval) -> Option<*mut sys::stack_st_X509> {
    let (items, from_array): (Vec<Zval>, bool) = match val {
        Zval::Arr(a) => (a.map_entries(|_, v| v.clone()), true),
        _ => (vec![val.clone()], false),
    };
    unsafe {
        let sk = OPENSSL_sk_new_null();
        if sk.is_null() {
            return None;
        }
        for item in &items {
            // php_openssl_x509_from_zval(..., 5, is_from_array, "extracerts"):
            // the option array item is reported against the $options argument.
            let item = item.deref();
            let from_file = match &item {
                Zval::Str(s) => is_file_url(s.as_bytes()),
                Zval::Obj(_) => {
                    let b = vm.zval_to_bytes_silent(&item);
                    is_file_url(&b)
                }
                _ => false,
            };
            if from_file {
                let data = match &item {
                    Zval::Str(s) => s.to_vec(),
                    _ => vm.zval_to_bytes_silent(&item),
                };
                if data[7..].contains(&0) {
                    if from_array {
                        vm.arg_value_error(
                            5,
                            "option extracerts array item must not contain any null bytes",
                        );
                    } else {
                        vm.arg_value_error(5, "option extracerts must not contain any null bytes");
                    }
                    OPENSSL_sk_pop_free(sk, x509_free_cb);
                    return None;
                }
            }
            let Some(cert) = x509_from_param(&item, vm) else {
                OPENSSL_sk_pop_free(sk, x509_free_cb);
                return None;
            };
            let cert = if cert_of(&item).is_some() {
                sys::X509_dup(cert)
            } else {
                cert
            };
            if cert.is_null() || OPENSSL_sk_push(sk, cert as *mut c_void) <= 0 {
                if !cert.is_null() {
                    sys::X509_free(cert);
                }
                OPENSSL_sk_pop_free(sk, x509_free_cb);
                return None;
            }
        }
        Some(sk as *mut sys::stack_st_X509)
    }
}

fn pkcs12_bytes(
    vm: &mut Vm,
    cert: *mut sys::X509,
    key: *mut sys::EVP_PKEY,
    pass: &[u8],
    opts: Option<&ArrayHandle>,
) -> Option<Vec<u8>> {
    if unsafe { X509_check_private_key(cert, key) } == 0 {
        warn(vm, "Private key does not correspond to cert");
        return None;
    }
    unsafe {
        let name = match opts.and_then(|o| o.get_str(b"friendly_name")).as_deref() {
            Some(Zval::Str(s)) => cstr(s),
            _ => cstr(b""),
        };
        let extracerts = match opts.and_then(|o| o.get_str(b"extracerts")) {
            Some(v) => certs_stack_from_zval(vm, &v),
            _ => None,
        };
        let p12 = sys::PKCS12_create(
            cstr(pass).as_ptr(),
            if name.as_bytes().is_empty() {
                std::ptr::null()
            } else {
                name.as_ptr()
            },
            key,
            cert,
            extracerts.unwrap_or(std::ptr::null_mut()),
            0,
            0,
            0,
            0,
            0,
        );
        if let Some(sk) = extracerts {
            OPENSSL_sk_pop_free(sk as *mut c_void, x509_free_cb);
        }
        if p12.is_null() {
            store_errors(vm);
            return None;
        }
        let bio = sys::BIO_new(sys::BIO_s_mem());
        let ok = !bio.is_null() && sys::i2d_PKCS12_bio(bio, p12) > 0;
        let out = if ok { bio_mem(bio) } else { Vec::new() };
        if !bio.is_null() {
            BIO_free(bio);
        }
        sys::PKCS12_free(p12);
        if !ok {
            store_errors(vm);
            return None;
        }
        Some(out)
    }
}

fn openssl_pkcs12_export_to_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // Z_PARAM_PATH($output_filename) is checked at parse time, before the body
    if !zpp_path_nulls(vm, args, &[(1, 2)]) {
        return Zval::Bool(false);
    }
    let cert_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let filename = bytes_of(vm, args, 1);
    let key_arg = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let pass = match args.get(3).as_deref() {
        Some(Zval::Str(s)) => s.to_vec(),
        _ => Vec::new(),
    };
    let opts = match args.get(4).as_deref() {
        Some(Zval::Arr(a)) => Some(a.clone()),
        _ => None,
    };
    let Some(cert) = x509_from_param(&cert_arg, vm) else {
        warn(vm, "X.509 Certificate cannot be retrieved");
        return Zval::Bool(false);
    };
    let cert_free = cert_of(&cert_arg).is_none();
    let Some(key) = pkey_from_zval(vm, &key_arg, false, Some(&pass), 3) else {
        if vm.exception.is_none() {
            warn(vm, "Cannot get private key from parameter 3");
        }
        if cert_free {
            unsafe { sys::X509_free(cert) };
        }
        return Zval::Bool(false);
    };
    let out = pkcs12_bytes(vm, cert, key, &pass, opts.as_ref());
    unsafe { sys::EVP_PKEY_free(key) };
    if cert_free {
        unsafe { sys::X509_free(cert) };
    }
    let Some(bytes) = out else {
        return Zval::Bool(false);
    };
    Zval::Bool(write_openssl_file(vm, &filename, &bytes, true))
}

fn openssl_pkcs12_read(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    let pass = match args.get(2).as_deref() {
        Some(Zval::Str(s)) => s.to_vec(),
        _ => Vec::new(),
    };
    unsafe {
        let mut p: *const u8 = data.as_ptr();
        let mut p12: *mut sys::PKCS12 = std::ptr::null_mut();
        let p12 = sys::d2i_PKCS12(&mut p12, &mut p, data.len() as c_long);
        if p12.is_null() {
            store_errors(vm);
            return Zval::Bool(false);
        }
        let mut cert: *mut sys::X509 = std::ptr::null_mut();
        let mut ca: *mut sys::stack_st_X509 = std::ptr::null_mut();
        let mut pkey: *mut sys::EVP_PKEY = std::ptr::null_mut();
        let ok = sys::PKCS12_parse(p12, cstr(&pass).as_ptr(), &mut pkey, &mut cert, &mut ca) > 0;
        sys::PKCS12_free(p12);
        if !ok {
            store_errors(vm);
            if !cert.is_null() {
                sys::X509_free(cert);
            }
            if !pkey.is_null() {
                sys::EVP_PKEY_free(pkey);
            }
            if !ca.is_null() {
                OPENSSL_sk_pop_free(ca as *mut c_void, x509_free_cb);
            }
            return Zval::Bool(false);
        }
        // a parsed file may hold only some of the three parts, so each key is conditional
        let mut certs = ZArray::new();
        if !cert.is_null() {
            certs.set(Key::from("cert"), zs(cert_pem(cert)));
        }
        if !pkey.is_null() {
            certs.set(Key::from("pkey"), zs(pkey_pem(pkey)));
        }
        if !ca.is_null() {
            let n = OPENSSL_sk_num(ca as *const c_void);
            if n > 0 {
                // the C pops the stack, so the array comes out in reverse order
                let mut extra = Vec::new();
                for i in (0..n).rev() {
                    let x = OPENSSL_sk_value(ca as *const c_void, i) as *mut sys::X509;
                    if !x.is_null() {
                        extra.push(zs(cert_pem(x)));
                    }
                }
                certs.set(Key::from("extracerts"), Zval::arr(ZArray::from_list(extra)));
            }
        }
        let out = Zval::arr(certs);
        // zend_try_array_init: a reference bound to a typed property verifies
        // the assignment (and throws) instead of being silently replaced.
        let assigned = match args.get(1).as_deref() {
            Some(Zval::Ref(r)) if r.has_sources() => {
                vm.assign_to_typed_ref(r, out);
                vm.exception.is_none()
            }
            _ => {
                set_ref(args, 1, out);
                true
            }
        };
        sys::X509_free(cert);
        sys::EVP_PKEY_free(pkey);
        if !ca.is_null() {
            OPENSSL_sk_pop_free(ca as *mut c_void, x509_free_cb);
        }
        Zval::Bool(assigned)
    }
}

fn cert_pem(x: *mut sys::X509) -> Vec<u8> {
    unsafe {
        let bio = sys::BIO_new(sys::BIO_s_mem());
        if bio.is_null() {
            return Vec::new();
        }
        let out = if sys::PEM_write_bio_X509(bio, x) != 0 {
            bio_mem(bio)
        } else {
            Vec::new()
        };
        BIO_free(bio);
        out
    }
}

fn pkey_pem(k: *mut sys::EVP_PKEY) -> Vec<u8> {
    unsafe {
        let bio = sys::BIO_new(sys::BIO_s_mem());
        if bio.is_null() {
            return Vec::new();
        }
        let out = if sys::PEM_write_bio_PrivateKey(
            bio,
            k,
            std::ptr::null(),
            std::ptr::null(),
            0,
            None,
            std::ptr::null_mut(),
        ) != 0
        {
            bio_mem(bio)
        } else {
            Vec::new()
        };
        BIO_free(bio);
        out
    }
}

// ---- SPKI / SPKAC ----------------------------------------------------------------------------------

/// `php_openssl_spki_cleanup`: strips CR and LF only.
fn spki_clean(s: &[u8]) -> Vec<u8> {
    s.iter()
        .copied()
        .filter(|&c| c != b'\n' && c != b'\r')
        .collect()
}

fn spki_decode(vm: &mut Vm, s: &[u8], decode_msg: &str) -> Option<(*mut NetscapeSpki, Vec<u8>)> {
    let clean = spki_clean(s);
    if clean.is_empty() {
        warn(vm, "Invalid SPKAC");
        return None;
    }
    let spki = unsafe { NETSCAPE_SPKI_b64_decode(cstr(&clean).as_ptr(), clean.len() as c_int) };
    if spki.is_null() {
        store_errors(vm);
        warn(vm, decode_msg);
        return None;
    }
    Some((spki, clean))
}

fn spki_pubkey(vm: &mut Vm, spki: *mut NetscapeSpki) -> Option<*mut sys::EVP_PKEY> {
    unsafe {
        let k = X509_PUBKEY_get((*spki).spkac.as_ref()?.pubkey);
        if k.is_null() {
            store_errors(vm);
            warn(vm, "Unable to acquire signed public key");
        }
        (!k.is_null()).then_some(k)
    }
}

fn openssl_spki_new(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let challenge = bytes_of(vm, args, 1);
    let algo = long_of(args, 2, 4);
    let key_arg = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    let Some(pkey) = pkey_from_zval(vm, &key_arg, false, Some(&challenge), 1) else {
        if vm.exception.is_none() {
            warn(vm, "Unable to use supplied private key");
        }
        return Zval::Bool(false);
    };
    let Some(md) = md_from_algo(algo) else {
        warn(vm, "Unknown digest algorithm");
        unsafe { sys::EVP_PKEY_free(pkey) };
        return Zval::Bool(false);
    };
    unsafe {
        let spki = NETSCAPE_SPKI_new();
        if spki.is_null() {
            store_errors(vm);
            warn(vm, "Unable to create new SPKAC");
            sys::EVP_PKEY_free(pkey);
            release_md(md);
            return Zval::Bool(false);
        }
        let mut out = Zval::Bool(false);
        let challenge_ok = challenge.is_empty()
            || sys::ASN1_STRING_set(
                (*spki).spkac.as_ref().unwrap().challenge as *mut sys::ASN1_STRING,
                challenge.as_ptr() as *const c_void,
                challenge.len() as c_int,
            ) != 0;
        if !challenge_ok {
            store_errors(vm);
            warn(vm, "Unable to set challenge data");
        } else if NETSCAPE_SPKI_set_pubkey(spki, pkey) == 0 {
            store_errors(vm);
            warn(vm, "Unable to embed public key");
        } else if NETSCAPE_SPKI_sign(spki, pkey, md) == 0 {
            store_errors(vm);
            warn(vm, "Unable to sign with specified digest algorithm");
        } else {
            let b64 = NETSCAPE_SPKI_b64_encode(spki);
            if b64.is_null() {
                store_errors(vm);
                warn(vm, "Unable to encode SPKAC");
            } else {
                let enc = CStr::from_ptr(b64).to_bytes().to_vec();
                sys::CRYPTO_free(b64 as *mut c_void, std::ptr::null(), 0);
                let mut s = b"SPKAC=".to_vec();
                s.extend_from_slice(&enc);
                out = zs(s);
            }
        }
        NETSCAPE_SPKI_free(spki);
        sys::EVP_PKEY_free(pkey);
        release_md(md);
        out
    }
}

fn openssl_spki_verify(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    let Some((spki, _)) = spki_decode(vm, &data, "Unable to decode supplied SPKAC") else {
        return Zval::Bool(false);
    };
    let pkey = spki_pubkey(vm, spki);
    let mut ret = Zval::Bool(false);
    if let Some(pkey) = pkey {
        if unsafe { NETSCAPE_SPKI_verify(spki, pkey) } > 0 {
            ret = Zval::Bool(true);
        } else {
            store_errors(vm);
        }
        unsafe { sys::EVP_PKEY_free(pkey) };
    } else {
        store_errors(vm);
    }
    unsafe { NETSCAPE_SPKI_free(spki) };
    ret
}

fn openssl_spki_export(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    let Some((spki, _)) = spki_decode(vm, &data, "Unable to decode supplied SPKAC") else {
        return Zval::Bool(false);
    };
    let mut ret = Zval::Bool(false);
    if let Some(pkey) = spki_pubkey(vm, spki) {
        unsafe {
            let bio = sys::BIO_new(sys::BIO_s_mem());
            if !bio.is_null() && sys::PEM_write_bio_PUBKEY(bio, pkey) != 0 {
                ret = zs(bio_mem(bio));
            } else {
                store_errors(vm);
            }
            if !bio.is_null() {
                BIO_free(bio);
            }
            sys::EVP_PKEY_free(pkey);
        }
    }
    unsafe { NETSCAPE_SPKI_free(spki) };
    ret
}

fn openssl_spki_export_challenge(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    let Some((spki, _)) = spki_decode(vm, &data, "Unable to decode SPKAC") else {
        return Zval::Bool(false);
    };
    let mut ret = Zval::Bool(false);
    unsafe {
        let ch = (*spki).spkac.as_ref().map(|s| s.challenge);
        if let Some(ch) = ch
            && !ch.is_null()
        {
            // ZVAL_STRINGL over the ASN1 string: embedded NULs are kept
            let p = sys::ASN1_STRING_get0_data(ch as *const sys::ASN1_STRING);
            let n = sys::ASN1_STRING_length(ch as *const sys::ASN1_STRING).max(0) as usize;
            let bytes = std::slice::from_raw_parts(p, n);
            ret = zs(bytes.to_vec());
        }
        NETSCAPE_SPKI_free(spki);
    }
    ret
}

// ---- seal / open -----------------------------------------------------------------------------------

fn openssl_seal(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    let pubkeys = match args.get(3).as_deref() {
        Some(Zval::Arr(a)) => a.clone(),
        _ => return Zval::Bool(false),
    };
    let method = bytes_of(vm, args, 4);
    let nkeys = pubkeys.iter().count();
    if nkeys == 0 {
        vm.value_error("openssl_seal(): Argument #4 ($public_key) must not be empty");
        return Zval::Bool(false);
    }
    let Some(cipher) = cipher_by_name(&method) else {
        warn(vm, "Unknown cipher algorithm");
        return Zval::Bool(false);
    };
    let iv_len = unsafe { sys::EVP_CIPHER_iv_length(cipher) }.max(0) as usize;
    // Zend tests the zval pointer, so an explicitly passed null is fine; only an omitted
    // argument is the ValueError case. Use the count from before argument preparation filled in defaults.
    let nargs = vm
        .frames
        .last()
        .map(|f| f.num_args as usize)
        .unwrap_or(args.len());
    if nargs < 6 && iv_len > 0 {
        vm.value_error(
            "openssl_seal(): Argument #6 ($iv) cannot be null for the chosen cipher algorithm",
        );
        release_cipher(cipher);
        return Zval::Bool(false);
    }
    let mut pkeys: Vec<*mut sys::EVP_PKEY> = Vec::new();
    let mut eks: Vec<Vec<u8>> = Vec::new();
    for (_k, item) in pubkeys.iter() {
        match pkey_from_zval(vm, &item, true, None, 4) {
            Some(k) => {
                pkeys.push(k);
                eks.push(vec![
                    0u8;
                    unsafe { sys::EVP_PKEY_size(k) }.max(0) as usize + 1
                ]);
            }
            None => {
                if vm.exception.is_none() {
                    warn(
                        vm,
                        format!("Not a public key ({}th member of pubkeys)", pkeys.len() + 1),
                    );
                }
                free_pkeys(&mut pkeys);
                release_cipher(cipher);
                return Zval::Bool(false);
            }
        }
    }
    let mut eksl: Vec<c_int> = vec![0; nkeys];
    let mut eksp: Vec<*mut c_uchar> = eks.iter_mut().map(|v| v.as_mut_ptr()).collect();
    let mut iv_buf = [0u8; 17];
    let mut out = Zval::Bool(false);
    unsafe {
        let ctx = sys::EVP_CIPHER_CTX_new();
        let mut ok = false;
        if !ctx.is_null() {
            if sys::EVP_EncryptInit_ex(
                ctx,
                cipher,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            ) > 0
            {
                let block = sys::EVP_CIPHER_CTX_block_size(ctx).max(0) as usize;
                let mut buf = vec![0u8; data.len() + block];
                EVP_CIPHER_CTX_reset(ctx);
                let mut len1: c_int = 0;
                let mut len2: c_int = 0;
                if EVP_SealInit(
                    ctx,
                    cipher,
                    eksp.as_mut_ptr(),
                    eksl.as_mut_ptr(),
                    iv_buf.as_mut_ptr(),
                    pkeys.as_mut_ptr(),
                    nkeys as c_int,
                ) > 0
                    && sys::EVP_EncryptUpdate(
                        ctx,
                        buf.as_mut_ptr(),
                        &mut len1,
                        data.as_ptr(),
                        data.len() as c_int,
                    ) > 0
                    && EVP_SealFinal(ctx, buf.as_mut_ptr().add(len1 as usize), &mut len2) > 0
                    && len1 + len2 > 0
                {
                    ok = true;
                    let total = (len1 + len2) as usize;
                    buf.truncate(total);
                    set_ref(args, 1, zs(buf));
                    let mut arr = ZArray::new();
                    for (i, v) in eks.iter().enumerate() {
                        arr.push(zs(v[..eksl[i].max(0) as usize].to_vec()));
                    }
                    set_ref(args, 2, Zval::arr(arr));
                    if let Some(Zval::Ref(_)) = args.get(5).as_deref() {
                        set_ref(args, 5, zs(iv_buf[..iv_len].to_vec()));
                    }
                    out = Zval::Long(total as i64);
                }
            }
            if !ok {
                store_errors(vm);
                out = Zval::Bool(false);
            }
            sys::EVP_CIPHER_CTX_free(ctx);
        }
    }
    free_pkeys(&mut pkeys);
    release_cipher(cipher);
    out
}

fn free_pkeys(keys: &mut Vec<*mut sys::EVP_PKEY>) {
    for k in keys.drain(..) {
        unsafe { sys::EVP_PKEY_free(k) };
    }
}

fn openssl_open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(vm, args, 0);
    let ekey = bytes_of(vm, args, 2);
    let key_arg = args.get(3).as_deref().cloned().unwrap_or(Zval::Null);
    let method = bytes_of(vm, args, 4);
    let iv = match args.get(5).as_deref() {
        Some(Zval::Str(s)) => Some(s.to_vec()),
        _ => None,
    };
    let Some(pkey) = pkey_from_zval(vm, &key_arg, false, Some(b""), 4) else {
        if vm.exception.is_none() {
            warn(vm, "Unable to coerce parameter 4 into a private key");
        }
        return Zval::Bool(false);
    };
    let Some(cipher) = cipher_by_name(&method) else {
        warn(vm, "Unknown cipher algorithm");
        unsafe { sys::EVP_PKEY_free(pkey) };
        return Zval::Bool(false);
    };
    let iv_len = unsafe { sys::EVP_CIPHER_iv_length(cipher) }.max(0) as usize;
    let mut iv_buf: Vec<u8> = Vec::new();
    if iv_len > 0 {
        match &iv {
            None => {
                vm.value_error(
                    "openssl_open(): Argument #6 ($iv) cannot be null for the chosen cipher algorithm",
                );
                release_cipher(cipher);
                unsafe { sys::EVP_PKEY_free(pkey) };
                return Zval::Bool(false);
            }
            Some(v) if v.len() != iv_len => {
                warn(vm, "IV length is invalid");
                release_cipher(cipher);
                unsafe { sys::EVP_PKEY_free(pkey) };
                return Zval::Bool(false);
            }
            Some(v) => iv_buf = v.clone(),
        }
    }
    let mut out = Zval::Bool(false);
    unsafe {
        let ctx = sys::EVP_CIPHER_CTX_new();
        let mut ok = false;
        if !ctx.is_null() {
            let mut buf = vec![0u8; data.len() + 1];
            let mut len1: c_int = 0;
            let mut len2: c_int = 0;
            if EVP_OpenInit(
                ctx,
                cipher,
                ekey.as_ptr() as *mut c_uchar,
                ekey.len() as c_int,
                if iv_len > 0 {
                    iv_buf.as_mut_ptr()
                } else {
                    std::ptr::null_mut()
                },
                pkey,
            ) > 0
                && sys::EVP_DecryptUpdate(
                    ctx,
                    buf.as_mut_ptr(),
                    &mut len1,
                    data.as_ptr(),
                    data.len() as c_int,
                ) > 0
                && EVP_OpenFinal(ctx, buf.as_mut_ptr().add(len1 as usize), &mut len2) > 0
                && len1 + len2 > 0
            {
                ok = true;
                buf.truncate((len1 + len2) as usize);
                set_ref(args, 1, zs(buf));
                out = Zval::Bool(true);
            }
            sys::EVP_CIPHER_CTX_free(ctx);
        }
        if !ok {
            store_errors(vm);
            out = Zval::Bool(false);
        }
    }
    release_cipher(cipher);
    unsafe { sys::EVP_PKEY_free(pkey) };
    out
}

pub const VERSION: &str = super::constants::PHP_VERSION;

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    crate::builtins::signatures::Function {
        name: "openssl_encrypt",
        module: "openssl",
        handler: openssl_encrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"data"),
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
                    name: crate::zval::ZStr::from_slice(b"cipher_algo"),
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
                    name: crate::zval::ZStr::from_slice(b"passphrase"),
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
                    name: crate::zval::ZStr::from_slice(b"options"),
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
                    name: crate::zval::ZStr::from_slice(b"iv"),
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
                    ty: None,
                    by_ref: true,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"aad"),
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
                    name: crate::zval::ZStr::from_slice(b"tag_length"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(16))),
                    default_text: Some("16".to_owned()),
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
    crate::builtins::signatures::Function {
        name: "openssl_decrypt",
        module: "openssl",
        handler: openssl_decrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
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
                    name: crate::zval::ZStr::from_slice(b"cipher_algo"),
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
                    name: crate::zval::ZStr::from_slice(b"passphrase"),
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
                    name: crate::zval::ZStr::from_slice(b"options"),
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
                    name: crate::zval::ZStr::from_slice(b"iv"),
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
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"aad"),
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
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("openssl", openssl_cipher_iv_length(php_param!(cipher_algo: string)) -> (false|int)),
    php_function!("openssl", openssl_cipher_key_length(php_param!(cipher_algo: string)) -> (false|int)),
    php_function!("openssl", openssl_get_cipher_methods(php_param!(aliases: bool = php_default!(false))) -> array),
    php_function!("openssl", openssl_get_md_methods(php_param!(aliases: bool = php_default!(false))) -> array),
    php_function!("openssl", openssl_get_curve_names() -> (false|array)),
    php_function!("openssl", openssl_digest(
        php_param!(data: string),
        php_param!(digest_algo: string),
        php_param!(binary: bool = php_default!(false))
    ) -> (false|string)),
    crate::builtins::signatures::Function {
        name: "openssl_pbkdf2",
        module: "openssl",
        handler: openssl_pbkdf2,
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
                    name: crate::zval::ZStr::from_slice(b"key_length"),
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
                    name: crate::zval::ZStr::from_slice(b"digest_algo"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(
                        crate::zval::ZStr::from_slice(b"sha1"),
                    ))),
                    default_text: Some("'sha1'".to_owned()),
                    attrs: vec![],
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
    php_function!("openssl", openssl_random_pseudo_bytes(
        php_param!(length: int),
        php_param!(&strong_result: none = php_default!(null))
    ) -> string),
    php_function!("openssl", openssl_error_string() -> (false|string)),
    php_function!("openssl", openssl_get_cert_locations() -> array),
    php_function!("openssl", openssl_pkey_new(
        php_param!(options: (null|array) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLAsymmetricKey"))] }]),
    crate::builtins::signatures::Function {
        name: "openssl_pkey_export",
        module: "openssl",
        handler: openssl_pkey_export,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"output"),
                    ty: None,
                    by_ref: true,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"passphrase"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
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
                    ty: Some(crate::types::TypeDecl::simple(65)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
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
    crate::builtins::signatures::Function {
        name: "openssl_pkey_export_to_file",
        module: "openssl",
        handler: openssl_pkey_export_to_file,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"output_filename"),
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
                    name: crate::zval::ZStr::from_slice(b"passphrase"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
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
                    ty: Some(crate::types::TypeDecl::simple(65)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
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
    php_function!("openssl", openssl_pkey_get_public(
        php_param!(public_key: none)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLAsymmetricKey"))] }]),
    crate::builtins::signatures::Function {
        name: "openssl_pkey_get_private",
        module: "openssl",
        handler: openssl_pkey_get_private,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"passphrase"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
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
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"OpenSSLAsymmetricKey"),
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
    php_function!("openssl", openssl_pkey_get_details(
        php_param!(key: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLAsymmetricKey"))] }])
    ) -> (false|array)),
    php_function!("openssl", openssl_pkey_free(
        php_param!(key: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLAsymmetricKey"))] }])
    ) -> void; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"as OpenSSLAsymmetricKey objects are freed automatically"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    crate::builtins::signatures::Function {
        name: "openssl_pkey_derive",
        module: "openssl",
        handler: openssl_pkey_derive,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"public_key"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"key_length"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(0))),
                    default_text: Some("0".to_owned()),
                    attrs: vec![],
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
        name: "openssl_dh_compute_key",
        module: "openssl",
        handler: openssl_dh_compute_key,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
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
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"OpenSSLAsymmetricKey"),
                        )],
                    }),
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
        name: "openssl_sign",
        module: "openssl",
        handler: openssl_sign,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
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
                    name: crate::zval::ZStr::from_slice(b"signature"),
                    ty: None,
                    by_ref: true,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"algorithm"),
                    ty: Some(crate::types::TypeDecl::simple(40)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"OPENSSL_ALGO_SHA1"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("OPENSSL_ALGO_SHA1".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"padding"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(0))),
                    default_text: Some("0".to_owned()),
                    attrs: vec![],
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
    php_function!("openssl", openssl_verify(
        php_param!(data: string),
        php_param!(signature: string),
        php_param!(public_key: none),
        php_param!(algorithm: (int|string) = php_constant_default!(OPENSSL_ALGO_SHA1)),
        php_param!(padding: int = php_default!(0))
    ) -> (false|int)),
    crate::builtins::signatures::Function {
        name: "openssl_private_encrypt",
        module: "openssl",
        handler: openssl_private_encrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"data"),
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
                    name: crate::zval::ZStr::from_slice(b"encrypted_data"),
                    ty: None,
                    by_ref: true,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"padding"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"OPENSSL_PKCS1_PADDING"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("OPENSSL_PKCS1_PADDING".to_owned()),
                    attrs: vec![],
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
        name: "openssl_private_decrypt",
        module: "openssl",
        handler: openssl_private_decrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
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
                    name: crate::zval::ZStr::from_slice(b"decrypted_data"),
                    ty: None,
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
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"padding"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"OPENSSL_PKCS1_PADDING"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("OPENSSL_PKCS1_PADDING".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"digest_algo"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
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
        name: "openssl_public_encrypt",
        module: "openssl",
        handler: openssl_public_encrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"data"),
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
                    name: crate::zval::ZStr::from_slice(b"encrypted_data"),
                    ty: None,
                    by_ref: true,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"public_key"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"padding"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"OPENSSL_PKCS1_PADDING"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("OPENSSL_PKCS1_PADDING".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"digest_algo"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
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
        name: "openssl_public_decrypt",
        module: "openssl",
        handler: openssl_public_decrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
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
                    name: crate::zval::ZStr::from_slice(b"decrypted_data"),
                    ty: None,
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
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"public_key"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"padding"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"OPENSSL_PKCS1_PADDING"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("OPENSSL_PKCS1_PADDING".to_owned()),
                    attrs: vec![],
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
    php_function!("openssl", openssl_x509_read(
        php_param!(certificate: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificate"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificate"))] }]),
    php_function!("openssl", openssl_x509_export(
        php_param!(certificate: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificate"))] }]),
        php_param!(&output: none),
        php_param!(no_text: bool = php_default!(true))
    ) -> bool),
    php_function!("openssl", openssl_x509_export_to_file(
        php_param!(certificate: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificate"))] }]),
        php_param!(output_filename: string),
        php_param!(no_text: bool = php_default!(true))
    ) -> bool),
    php_function!("openssl", openssl_x509_fingerprint(
        php_param!(certificate: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificate"))] }]),
        php_param!(digest_algo: string = ("'sha1'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"sha1"))))),
        php_param!(binary: bool = php_default!(false))
    ) -> (false|string)),
    php_function!("openssl", openssl_x509_free(
        php_param!(certificate: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificate"))] }])
    ) -> void; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"as OpenSSLCertificate objects are freed automatically"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("openssl", openssl_x509_parse(
        php_param!(certificate: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificate"))] }]),
        php_param!(short_names: bool = php_default!(true))
    ) -> (false|array)),
    php_function!("openssl", openssl_x509_checkpurpose(
        php_param!(certificate: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificate"))] }]),
        php_param!(purpose: int),
        php_param!(ca_info: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(untrusted_certificates_file: (null|string) = php_default!(null))
    ) -> (bool|int)),
    crate::builtins::signatures::Function {
        name: "openssl_x509_check_private_key",
        module: "openssl",
        handler: openssl_x509_check_private_key,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"certificate"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 32,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"OpenSSLCertificate"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
    php_function!("openssl", openssl_x509_verify(
        php_param!(certificate: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificate"))] }]),
        php_param!(public_key: none)
    ) -> int),
    crate::builtins::signatures::Function {
        name: "openssl_csr_new",
        module: "openssl",
        handler: openssl_csr_new,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"distinguished_names"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"options"),
                    ty: Some(crate::types::TypeDecl::simple(65)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"extra_attributes"),
                    ty: Some(crate::types::TypeDecl::simple(65)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 6,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"OpenSSLCertificateSigningRequest"),
                )],
            }),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "openssl_csr_sign",
        module: "openssl",
        handler: openssl_csr_sign,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"csr"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 32,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"OpenSSLCertificateSigningRequest"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ca_certificate"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 33,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"OpenSSLCertificate"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"days"),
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
                    name: crate::zval::ZStr::from_slice(b"options"),
                    ty: Some(crate::types::TypeDecl::simple(65)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"serial"),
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
                    name: crate::zval::ZStr::from_slice(b"serial_hex"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"OpenSSLCertificate"),
                )],
            }),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("openssl", openssl_csr_export(
        php_param!(csr: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificateSigningRequest"))] }]),
        php_param!(&output: none),
        php_param!(no_text: bool = php_default!(true))
    ) -> bool),
    php_function!("openssl", openssl_csr_export_to_file(
        php_param!(csr: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificateSigningRequest"))] }]),
        php_param!(output_filename: string),
        php_param!(no_text: bool = php_default!(true))
    ) -> bool),
    php_function!("openssl", openssl_csr_get_subject(
        php_param!(csr: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificateSigningRequest"))] }]),
        php_param!(short_names: bool = php_default!(true))
    ) -> (false|array)),
    php_function!("openssl", openssl_csr_get_public_key(
        php_param!(csr: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLCertificateSigningRequest"))] }]),
        php_param!(short_names: bool = php_default!(true))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLAsymmetricKey"))] }]),
    crate::builtins::signatures::Function {
        name: "openssl_pkcs12_export",
        module: "openssl",
        handler: openssl_pkcs12_export,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"certificate"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 32,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"OpenSSLCertificate"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"output"),
                    ty: None,
                    by_ref: true,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"passphrase"),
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
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "openssl_pkcs12_export_to_file",
        module: "openssl",
        handler: openssl_pkcs12_export_to_file,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"certificate"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 32,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"OpenSSLCertificate"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"output_filename"),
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
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"passphrase"),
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
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "openssl_pkcs12_read",
        module: "openssl",
        handler: openssl_pkcs12_read,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"pkcs12"),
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
                    name: crate::zval::ZStr::from_slice(b"certificates"),
                    ty: None,
                    by_ref: true,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"passphrase"),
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
    php_function!("openssl", "openssl_get_publickey" => openssl_pkey_get_public(
        php_param!(public_key: none)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLAsymmetricKey"))] }]),
    crate::builtins::signatures::Function {
        name: "openssl_get_privatekey",
        module: "openssl",
        handler: openssl_pkey_get_private,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"passphrase"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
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
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"OpenSSLAsymmetricKey"),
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
    php_function!("openssl", "openssl_free_key" => openssl_pkey_free(
        php_param!(key: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"OpenSSLAsymmetricKey"))] }])
    ) -> void; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"as OpenSSLAsymmetricKey objects are freed automatically"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    crate::builtins::signatures::Function {
        name: "openssl_spki_new",
        module: "openssl",
        handler: openssl_spki_new,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"OpenSSLAsymmetricKey"),
                        )],
                    }),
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
                    name: crate::zval::ZStr::from_slice(b"challenge"),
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
                    name: crate::zval::ZStr::from_slice(b"digest_algo"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"OPENSSL_ALGO_MD5"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("OPENSSL_ALGO_MD5".to_owned()),
                    attrs: vec![],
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
    php_function!("openssl", openssl_spki_verify(php_param!(spki: string)) -> bool),
    php_function!("openssl", openssl_spki_export(php_param!(spki: string)) -> (false|string)),
    php_function!("openssl", openssl_spki_export_challenge(php_param!(spki: string)) -> (false|string)),
    crate::builtins::signatures::Function {
        name: "openssl_seal",
        module: "openssl",
        handler: openssl_seal,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"data"),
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
                    name: crate::zval::ZStr::from_slice(b"sealed_data"),
                    ty: None,
                    by_ref: true,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"encrypted_keys"),
                    ty: None,
                    by_ref: true,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"public_key"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"cipher_algo"),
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
                    name: crate::zval::ZStr::from_slice(b"iv"),
                    ty: None,
                    by_ref: true,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(10)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "openssl_open",
        module: "openssl",
        handler: openssl_open,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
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
                    name: crate::zval::ZStr::from_slice(b"output"),
                    ty: None,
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
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"encrypted_key"),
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
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"cipher_algo"),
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
                    name: crate::zval::ZStr::from_slice(b"iv"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("openssl", openssl_pkcs7_verify(
        php_param!(input_filename: string),
        php_param!(flags: int),
        php_param!(signers_certificates_filename: (null|string) = php_default!(null)),
        php_param!(ca_info: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(untrusted_certificates_filename: (null|string) = php_default!(null)),
        php_param!(content: (null|string) = php_default!(null)),
        php_param!(output_filename: (null|string) = php_default!(null))
    ) -> (bool|int)),
    php_function!("openssl", openssl_pkcs7_encrypt(
        php_param!(input_filename: string),
        php_param!(output_filename: string),
        php_param!(certificate: none),
        php_param!(headers: (null|array)),
        php_param!(flags: int = php_default!(0)),
        php_param!(cipher_algo: int = php_constant_default!(OPENSSL_CIPHER_AES_128_CBC))
    ) -> bool),
    php_function!("openssl", openssl_pkcs7_read(php_param!(data: string), php_param!(&certificates: none)) -> bool),
    crate::builtins::signatures::Function {
        name: "openssl_pkcs7_sign",
        module: "openssl",
        handler: openssl_pkcs7_sign,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"input_filename"),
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
                    name: crate::zval::ZStr::from_slice(b"output_filename"),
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
                    name: crate::zval::ZStr::from_slice(b"certificate"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 32,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"OpenSSLCertificate"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"headers"),
                    ty: Some(crate::types::TypeDecl::simple(65)),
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
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"PKCS7_DETACHED"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("PKCS7_DETACHED".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"untrusted_certificates_filename"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "openssl_pkcs7_decrypt",
        module: "openssl",
        handler: openssl_pkcs7_decrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"input_filename"),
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
                    name: crate::zval::ZStr::from_slice(b"output_filename"),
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
                    name: crate::zval::ZStr::from_slice(b"certificate"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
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
    php_function!("openssl", openssl_cms_verify(
        php_param!(input_filename: string),
        php_param!(flags: int = php_default!(0)),
        php_param!(certificates: (null|string) = php_default!(null)),
        php_param!(ca_info: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(untrusted_certificates_filename: (null|string) = php_default!(null)),
        php_param!(content: (null|string) = php_default!(null)),
        php_param!(pk7: (null|string) = php_default!(null)),
        php_param!(sigfile: (null|string) = php_default!(null)),
        php_param!(encoding: int = php_constant_default!(OPENSSL_ENCODING_SMIME))
    ) -> bool),
    php_function!("openssl", openssl_cms_encrypt(
        php_param!(input_filename: string),
        php_param!(output_filename: string),
        php_param!(certificate: none),
        php_param!(headers: (null|array)),
        php_param!(flags: int = php_default!(0)),
        php_param!(encoding: int = php_constant_default!(OPENSSL_ENCODING_SMIME)),
        php_param!(cipher_algo: (int|string) = php_constant_default!(OPENSSL_CIPHER_AES_128_CBC))
    ) -> bool),
    php_function!("openssl", openssl_cms_read(
        php_param!(input_filename: string),
        php_param!(&certificates: none)
    ) -> bool),
    crate::builtins::signatures::Function {
        name: "openssl_cms_sign",
        module: "openssl",
        handler: openssl_cms_sign,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"input_filename"),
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
                    name: crate::zval::ZStr::from_slice(b"output_filename"),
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
                    name: crate::zval::ZStr::from_slice(b"certificate"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 32,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"OpenSSLCertificate"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"headers"),
                    ty: Some(crate::types::TypeDecl::simple(65)),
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
                    name: crate::zval::ZStr::from_slice(b"encoding"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"OPENSSL_ENCODING_SMIME"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("OPENSSL_ENCODING_SMIME".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"untrusted_certificates_filename"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "openssl_cms_decrypt",
        module: "openssl",
        handler: openssl_cms_decrypt,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"input_filename"),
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
                    name: crate::zval::ZStr::from_slice(b"output_filename"),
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
                    name: crate::zval::ZStr::from_slice(b"certificate"),
                    ty: None,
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
                    name: crate::zval::ZStr::from_slice(b"private_key"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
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
                    name: crate::zval::ZStr::from_slice(b"encoding"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"OPENSSL_ENCODING_SMIME"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("OPENSSL_ENCODING_SMIME".to_owned()),
                    attrs: vec![],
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
];

pub fn register(_vm: &mut Vm) {}

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    PkeyData,
    PkeyData {
        key: _,
        is_private: _
    }
);

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(CertData, CertData { x509: _ });

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(CsrData, CsrData { req: _ });
