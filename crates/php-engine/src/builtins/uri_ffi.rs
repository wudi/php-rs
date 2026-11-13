//! ABI declarations for the vendored lexbor WHATWG URL parser.

#![allow(dead_code)]

use std::os::raw::{c_uint, c_ushort, c_void};

// ---- lexbor (WHATWG URL) --------------------------------------------------------------

pub const LXB_STATUS_OK: c_uint = 0;

pub const LXB_URL_ERROR_TYPE_DOMAIN_TO_ASCII: c_uint = 0;
pub const LXB_URL_ERROR_TYPE_DOMAIN_TO_UNICODE: c_uint = 1;
pub const LXB_URL_ERROR_TYPE_DOMAIN_INVALID_CODE_POINT: c_uint = 2;
pub const LXB_URL_ERROR_TYPE_HOST_INVALID_CODE_POINT: c_uint = 3;
pub const LXB_URL_ERROR_TYPE_IPV4_EMPTY_PART: c_uint = 4;
pub const LXB_URL_ERROR_TYPE_IPV4_TOO_MANY_PARTS: c_uint = 5;
pub const LXB_URL_ERROR_TYPE_IPV4_NON_NUMERIC_PART: c_uint = 6;
pub const LXB_URL_ERROR_TYPE_IPV4_NON_DECIMAL_PART: c_uint = 7;
pub const LXB_URL_ERROR_TYPE_IPV4_OUT_OF_RANGE_PART: c_uint = 8;
pub const LXB_URL_ERROR_TYPE_IPV6_UNCLOSED: c_uint = 9;
pub const LXB_URL_ERROR_TYPE_IPV6_INVALID_COMPRESSION: c_uint = 10;
pub const LXB_URL_ERROR_TYPE_IPV6_TOO_MANY_PIECES: c_uint = 11;
pub const LXB_URL_ERROR_TYPE_IPV6_MULTIPLE_COMPRESSION: c_uint = 12;
pub const LXB_URL_ERROR_TYPE_IPV6_INVALID_CODE_POINT: c_uint = 13;
pub const LXB_URL_ERROR_TYPE_IPV6_TOO_FEW_PIECES: c_uint = 14;
pub const LXB_URL_ERROR_TYPE_IPV4_IN_IPV6_TOO_MANY_PIECES: c_uint = 15;
pub const LXB_URL_ERROR_TYPE_IPV4_IN_IPV6_INVALID_CODE_POINT: c_uint = 16;
pub const LXB_URL_ERROR_TYPE_IPV4_IN_IPV6_OUT_OF_RANGE_PART: c_uint = 17;
pub const LXB_URL_ERROR_TYPE_IPV4_IN_IPV6_TOO_FEW_PARTS: c_uint = 18;
pub const LXB_URL_ERROR_TYPE_INVALID_URL_UNIT: c_uint = 19;
pub const LXB_URL_ERROR_TYPE_SPECIAL_SCHEME_MISSING_FOLLOWING_SOLIDUS: c_uint = 20;
pub const LXB_URL_ERROR_TYPE_MISSING_SCHEME_NON_RELATIVE_URL: c_uint = 21;
pub const LXB_URL_ERROR_TYPE_INVALID_REVERSE_SOLIDUS: c_uint = 22;
pub const LXB_URL_ERROR_TYPE_INVALID_CREDENTIALS: c_uint = 23;
pub const LXB_URL_ERROR_TYPE_HOST_MISSING: c_uint = 24;
pub const LXB_URL_ERROR_TYPE_PORT_OUT_OF_RANGE: c_uint = 25;
pub const LXB_URL_ERROR_TYPE_PORT_INVALID: c_uint = 26;
pub const LXB_URL_ERROR_TYPE_FILE_INVALID_WINDOWS_DRIVE_LETTER: c_uint = 27;
pub const LXB_URL_ERROR_TYPE_FILE_INVALID_WINDOWS_DRIVE_LETTER_HOST: c_uint = 28;

pub const LXB_URL_HOST_TYPE_UNDEF: c_uint = 0;
pub const LXB_URL_HOST_TYPE_DOMAIN: c_uint = 1;
pub const LXB_URL_HOST_TYPE_OPAQUE: c_uint = 2;
pub const LXB_URL_HOST_TYPE_IPV4: c_uint = 3;
pub const LXB_URL_HOST_TYPE_IPV6: c_uint = 4;
pub const LXB_URL_HOST_TYPE_EMPTY: c_uint = 5;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LexborStr {
    pub data: *mut u8,
    pub length: usize,
}

#[repr(C)]
pub union LxbUrlHostUnion {
    pub ipv6: [c_ushort; 8],
    pub ipv4: u32,
    pub opaque: LexborStr,
    pub domain: LexborStr,
}

#[repr(C)]
pub struct LxbUrlHost {
    pub type_: c_uint,
    pub u: LxbUrlHostUnion,
}

#[repr(C)]
pub struct LxbUrlPath {
    pub str_: LexborStr,
    pub length: usize,
    pub opaque: bool,
}

#[repr(C)]
pub struct LxbUrlScheme {
    pub name: LexborStr,
    pub type_: c_uint,
}

#[repr(C)]
pub struct LxbUrl {
    pub scheme: LxbUrlScheme,
    pub host: LxbUrlHost,
    pub username: LexborStr,
    pub password: LexborStr,
    pub port: c_ushort,
    pub has_port: bool,
    pub path: LxbUrlPath,
    pub query: LexborStr,
    pub fragment: LexborStr,
    pub mraw: *mut c_void,
}

// `lxb_url_parser_t` and `lexbor_mraw_t` are opaque here: they live on the
// Rust side as boxed blobs sized by `parser_size`/`mraw_size`.
#[repr(C)]
pub struct LexborPlogEntry {
    pub data: *const u8,
    pub context: *mut c_void,
    pub id: c_uint,
}

#[repr(C)]
pub struct LexborPlog {
    /// `lexbor_array_obj_t list` — layout below
    pub list: LexborArrayObj,
}

#[repr(C)]
pub struct LexborArrayObj {
    pub list: *mut c_void,
    pub size: usize,
    pub length: usize,
    pub struct_size: usize,
}

/// `lxb_url_parser_t`: the fields ext/uri touches, then the opaque tail. The
/// C side owns the real definition; only the leading pointers are read here.
#[repr(C)]
pub struct LxbUrlParser {
    pub url: *mut LxbUrl,
    pub mraw: *mut c_void,
    pub log: *mut LexborPlog,
    pub idna: *mut c_void,
    pub buffer: *mut u8,
}

pub type LexborSerializeCb =
    unsafe extern "C" fn(data: *const u8, length: usize, ctx: *mut c_void) -> c_uint;

unsafe extern "C" {
    pub fn lexbor_mraw_init(mraw: *mut c_void, chunk_size: usize) -> c_uint;
    pub fn lexbor_mraw_destroy(mraw: *mut c_void, destroy_self: bool) -> *mut c_void;
    pub fn lxb_url_parser_init(parser: *mut LxbUrlParser, mraw: *mut c_void) -> c_uint;
    pub fn lxb_url_parser_clean(parser: *mut LxbUrlParser);
    pub fn lxb_url_parser_destroy(
        parser: *mut LxbUrlParser,
        destroy_self: bool,
    ) -> *mut LxbUrlParser;
    pub fn lxb_url_parse(
        parser: *mut LxbUrlParser,
        base_url: *const LxbUrl,
        data: *const u8,
        length: usize,
    ) -> *mut LxbUrl;
    pub fn lxb_url_clone(mraw: *mut c_void, url: *const LxbUrl) -> *mut LxbUrl;
    pub fn lxb_url_destroy(url: *mut LxbUrl) -> *mut LxbUrl;
    pub fn lxb_url_serialize(
        url: *const LxbUrl,
        cb: LexborSerializeCb,
        ctx: *mut c_void,
        exclude_fragment: bool,
    ) -> c_uint;
    pub fn lxb_url_serialize_idna(
        idna: *mut c_void,
        url: *const LxbUrl,
        cb: LexborSerializeCb,
        ctx: *mut c_void,
        exclude_fragment: bool,
    ) -> c_uint;
    pub fn lxb_url_serialize_host_unicode(
        idna: *mut c_void,
        host: *const LxbUrlHost,
        cb: LexborSerializeCb,
        ctx: *mut c_void,
    ) -> c_uint;
    pub fn lxb_url_serialize_host_ipv4(
        ipv4: u32,
        cb: LexborSerializeCb,
        ctx: *mut c_void,
    ) -> c_uint;
    pub fn lxb_url_serialize_host_ipv6(
        ipv6: *const c_ushort,
        cb: LexborSerializeCb,
        ctx: *mut c_void,
    ) -> c_uint;
    pub fn lxb_url_api_protocol_set(
        url: *mut LxbUrl,
        parser: *mut LxbUrlParser,
        protocol: *const u8,
        length: usize,
    ) -> c_uint;
    pub fn lxb_url_api_username_set(url: *mut LxbUrl, username: *const u8, length: usize)
    -> c_uint;
    pub fn lxb_url_api_password_set(url: *mut LxbUrl, password: *const u8, length: usize)
    -> c_uint;
    pub fn lxb_url_api_hostname_set(
        url: *mut LxbUrl,
        parser: *mut LxbUrlParser,
        hostname: *const u8,
        length: usize,
    ) -> c_uint;
    pub fn lxb_url_api_port_set(
        url: *mut LxbUrl,
        parser: *mut LxbUrlParser,
        port: *const u8,
        length: usize,
    ) -> c_uint;
    pub fn lxb_url_api_pathname_set(
        url: *mut LxbUrl,
        parser: *mut LxbUrlParser,
        pathname: *const u8,
        length: usize,
    ) -> c_uint;
    pub fn lxb_url_api_search_set(
        url: *mut LxbUrl,
        parser: *mut LxbUrlParser,
        search: *const u8,
        length: usize,
    ) -> c_uint;
    pub fn lxb_url_api_hash_set(
        url: *mut LxbUrl,
        parser: *mut LxbUrlParser,
        hash: *const u8,
        length: usize,
    ) -> c_uint;
    pub fn lxb_unicode_idna_init(idna: *mut c_void) -> c_uint;
    pub fn lxb_unicode_idna_clean(idna: *mut c_void);
    pub fn lxb_unicode_idna_destroy(idna: *mut c_void, destroy_self: bool) -> *mut c_void;
}
