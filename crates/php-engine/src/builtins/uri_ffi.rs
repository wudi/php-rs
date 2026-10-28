//! FFI for the vendored C libraries behind ext/uri. Only the declarations the
//! extension calls are repeated here; the layouts mirror the C headers exactly
//! (see `third_party/uriparser/include/uriparser/Uri.h` and
//! `third_party/lexbor/url/url.h`).

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::os::raw::{c_char, c_int, c_uint, c_ushort, c_void};

// ---- uriparser (RFC 3986) -------------------------------------------------------------

pub const URI_SUCCESS: c_int = 0;
pub const URI_ERROR_SYNTAX: c_int = 1;
pub const URI_ERROR_ADDBASE_REL_BASE: c_int = 5;
pub const URI_ERROR_SETUSERINFO_HOST_NOT_SET: c_int = 12;
pub const URI_ERROR_SETPORT_HOST_NOT_SET: c_int = 13;
pub const URI_ERROR_SETHOST_USERINFO_SET: c_int = 14;
pub const URI_ERROR_SETHOST_PORT_SET: c_int = 15;
/// `uriNormalizeSyntaxEx(uri, (unsigned int) -1)`: every component.
pub const URI_NORMALIZE_ALL: c_uint = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UriTextRangeA {
    pub first: *const c_char,
    pub after_last: *const c_char,
}

#[repr(C)]
pub struct UriHostDataA {
    pub ip4: *mut c_void,
    pub ip6: *mut c_void,
    pub ip_future: UriTextRangeA,
}

#[repr(C)]
pub struct UriPathSegmentA {
    pub text: UriTextRangeA,
    pub next: *mut UriPathSegmentA,
}

#[repr(C)]
pub struct UriUriA {
    pub scheme: UriTextRangeA,
    pub user_info: UriTextRangeA,
    pub host_text: UriTextRangeA,
    pub host_data: UriHostDataA,
    pub port_text: UriTextRangeA,
    pub path_head: *mut UriPathSegmentA,
    pub path_tail: *mut UriPathSegmentA,
    pub query: UriTextRangeA,
    pub fragment: UriTextRangeA,
    pub absolute_path: c_int,
    pub owner: c_int,
    pub reserved: *mut c_void,
}

unsafe extern "C" {
    #[link_name = "uriParseSingleUriA"]
    pub safe fn uri_parse_single_uri_a(
        uri: *mut UriUriA,
        first: *const c_char,
        after_last: *const c_char,
        error_pos: *mut *const c_char,
    ) -> c_int;
    #[link_name = "uriParseSingleUriExMmA"]
    pub fn uri_parse_single_uri_ex_mm_a(
        uri: *mut UriUriA,
        first: *const c_char,
        after_last: *const c_char,
        error_pos: *mut *const c_char,
        memory: *mut c_void,
    ) -> c_int;
    #[link_name = "uriAddBaseUriExA"]
    pub fn uri_add_base_uri_ex_a(
        absolute_dest: *mut UriUriA,
        relative_source: *const UriUriA,
        absolute_base: *const UriUriA,
        options: c_int,
    ) -> c_int;
    #[link_name = "uriFreeUriMembersA"]
    pub fn uri_free_uri_members_a(uri: *mut UriUriA);
    #[link_name = "uriCopyUriA"]
    pub fn uri_copy_uri_a(dest: *mut UriUriA, source: *const UriUriA) -> c_int;
    #[link_name = "uriMakeOwnerA"]
    pub fn uri_make_owner_a(uri: *mut UriUriA) -> c_int;
    #[link_name = "uriNormalizeSyntaxExA"]
    pub fn uri_normalize_syntax_ex_a(uri: *mut UriUriA, mask: c_uint) -> c_int;
    #[link_name = "uriToStringCharsRequiredA"]
    pub fn uri_to_string_chars_required_a(uri: *const UriUriA, chars_required: *mut c_int)
    -> c_int;
    #[link_name = "uriToStringA"]
    pub fn uri_to_string_a(
        dest: *mut c_char,
        uri: *const UriUriA,
        max_chars: c_int,
        chars_written: *mut c_int,
    ) -> c_int;
    #[link_name = "uriHasHostA"]
    pub safe fn uri_has_host_a(uri: *const UriUriA) -> c_int;
    #[link_name = "uriSetSchemeA"]
    pub fn uri_set_scheme_a(
        uri: *mut UriUriA,
        first: *const c_char,
        after_last: *const c_char,
    ) -> c_int;
    #[link_name = "uriSetUserInfoA"]
    pub fn uri_set_user_info_a(
        uri: *mut UriUriA,
        first: *const c_char,
        after_last: *const c_char,
    ) -> c_int;
    #[link_name = "uriSetHostAutoA"]
    pub fn uri_set_host_auto_a(
        uri: *mut UriUriA,
        first: *const c_char,
        after_last: *const c_char,
    ) -> c_int;
    #[link_name = "uriSetPortTextA"]
    pub fn uri_set_port_text_a(
        uri: *mut UriUriA,
        first: *const c_char,
        after_last: *const c_char,
    ) -> c_int;
    #[link_name = "uriSetPathA"]
    pub fn uri_set_path_a(
        uri: *mut UriUriA,
        first: *const c_char,
        after_last: *const c_char,
    ) -> c_int;
    #[link_name = "uriSetQueryA"]
    pub fn uri_set_query_a(
        uri: *mut UriUriA,
        first: *const c_char,
        after_last: *const c_char,
    ) -> c_int;
    #[link_name = "uriSetFragmentA"]
    pub fn uri_set_fragment_a(
        uri: *mut UriUriA,
        first: *const c_char,
        after_last: *const c_char,
    ) -> c_int;
}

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
