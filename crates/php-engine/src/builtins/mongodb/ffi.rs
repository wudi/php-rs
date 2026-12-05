//! Safe Rust wrappers around the C shim over libmongoc and libbson.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;

#[repr(C)]
#[derive(Clone)]
pub(super) struct BsonError {
    pub domain: u32,
    pub code: u32,
    pub message: [c_char; 504],
}

impl Default for BsonError {
    fn default() -> Self {
        Self {
            domain: 0,
            code: 0,
            message: [0; 504],
        }
    }
}

impl BsonError {
    pub(super) fn message_str(&self) -> String {
        // SAFETY: `copy_error` in C always NUL-terminates `message`.
        unsafe { CStr::from_ptr(self.message.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }
}

// Opaque C types
pub(super) enum BsonT {}
pub(super) enum BsonIterT {}
pub(super) enum MongocReadPrefsT {}
pub(super) enum MongocReadConcernT {}
pub(super) enum MongocWriteConcernT {}
pub(super) enum MongocServerApiT {}
pub(super) enum MongocUriT {}
pub(super) enum MongocClientT {}
pub(super) enum MongocServerDescT {}
pub(super) enum MongocCursorT {}
pub(super) enum MongocBulkOpT {}
pub(super) enum MongocSessionT {}
pub(super) enum ApmCtxT {}

// BSON type constants (from bson-types.h)
pub(super) const BSON_TYPE_DOUBLE: u32 = 0x01;
pub(super) const BSON_TYPE_UTF8: u32 = 0x02;
pub(super) const BSON_TYPE_DOCUMENT: u32 = 0x03;
pub(super) const BSON_TYPE_ARRAY: u32 = 0x04;
pub(super) const BSON_TYPE_BINARY: u32 = 0x05;
pub(super) const BSON_TYPE_UNDEFINED: u32 = 0x06;
pub(super) const BSON_TYPE_OID: u32 = 0x07;
pub(super) const BSON_TYPE_BOOL: u32 = 0x08;
pub(super) const BSON_TYPE_DATE_TIME: u32 = 0x09;
pub(super) const BSON_TYPE_NULL: u32 = 0x0A;
pub(super) const BSON_TYPE_REGEX: u32 = 0x0B;
pub(super) const BSON_TYPE_CODE: u32 = 0x0D;
pub(super) const BSON_TYPE_SYMBOL: u32 = 0x0E;
pub(super) const BSON_TYPE_CODEWSCOPE: u32 = 0x0F;
pub(super) const BSON_TYPE_INT32: u32 = 0x10;
pub(super) const BSON_TYPE_TIMESTAMP: u32 = 0x11;
pub(super) const BSON_TYPE_INT64: u32 = 0x12;
pub(super) const BSON_TYPE_DECIMAL128: u32 = 0x13;
pub(super) const BSON_TYPE_MAXKEY: u32 = 0x7F;
pub(super) const BSON_TYPE_MINKEY: u32 = 0xFF;

// mongoc_read_mode_t
pub(super) const MONGOC_READ_PRIMARY: u32 = 1;
pub(super) const MONGOC_READ_SECONDARY: u32 = 2;
pub(super) const MONGOC_READ_PRIMARY_PREFERRED: u32 = 5;
pub(super) const MONGOC_READ_SECONDARY_PREFERRED: u32 = 6;
pub(super) const MONGOC_READ_NEAREST: u32 = 10;

// mongoc_write_concern_t w constants
pub(super) const MONGOC_WRITE_CONCERN_W_UNACKNOWLEDGED: i32 = 0;
pub(super) const MONGOC_WRITE_CONCERN_W_DEFAULT: i32 = -2;
pub(super) const MONGOC_WRITE_CONCERN_W_MAJORITY: i32 = -3;
pub(super) const MONGOC_WRITE_CONCERN_W_TAG: i32 = -4;

// mongoc_transaction_state_t
pub(super) const MONGOC_TRANSACTION_NONE: u32 = 0;
pub(super) const MONGOC_TRANSACTION_STARTING: u32 = 1;
pub(super) const MONGOC_TRANSACTION_IN_PROGRESS: u32 = 2;
pub(super) const MONGOC_TRANSACTION_COMMITTED: u32 = 3;
pub(super) const MONGOC_TRANSACTION_ABORTED: u32 = 4;

pub(super) type CmdStartedCb = extern "C" fn(
    *mut c_void,
    *const BsonT,
    *const c_char,
    *const c_char,
    i64,
    i64,
    u32,
    *const c_char,
    u16,
);

pub(super) type CmdSucceededCb =
    extern "C" fn(*mut c_void, *const BsonT, *const c_char, i64, i64, i64, u32, *const c_char, u16);

pub(super) type CmdFailedCb = extern "C" fn(
    *mut c_void,
    *const BsonT,
    *const c_char,
    i64,
    i64,
    i64,
    u32,
    *const c_char,
    u16,
    u32,
    u32,
    *const c_char,
);

unsafe extern "C" {
    pub(super) fn phprs_mongoc_init();
    pub(super) fn phprs_mongoc_version() -> *const c_char;
    pub(super) fn phprs_bson_version() -> *const c_char;
    pub(super) fn phprs_mongoc_ssl_lib() -> *const c_char;
    pub(super) fn phprs_mongoc_has_zstd() -> c_int;
    pub(super) fn phprs_mongoc_has_zlib() -> c_int;
    pub(super) fn phprs_mongoc_has_snappy() -> c_int;
    pub(super) fn phprs_mongoc_has_sasl() -> c_int;

    pub(super) fn phprs_bson_new() -> *mut BsonT;
    pub(super) fn phprs_bson_new_from_data(data: *const u8, len: usize) -> *mut BsonT;
    pub(super) fn phprs_bson_new_from_json(
        data: *const u8,
        len: isize,
        err: *mut BsonError,
    ) -> *mut BsonT;
    pub(super) fn phprs_bson_copy(b: *const BsonT) -> *mut BsonT;
    pub(super) fn phprs_bson_destroy(b: *mut BsonT);
    pub(super) fn phprs_bson_get_data(b: *const BsonT, out_len: *mut u32) -> *const u8;
    pub(super) fn phprs_bson_as_canonical_extended_json(
        b: *const BsonT,
        out_len: *mut usize,
    ) -> *mut c_char;
    pub(super) fn phprs_bson_as_relaxed_extended_json(
        b: *const BsonT,
        out_len: *mut usize,
    ) -> *mut c_char;
    pub(super) fn phprs_bson_free_str(s: *mut c_char);
    pub(super) fn phprs_bson_utf8_validate(
        s: *const c_char,
        len: usize,
        allow_null: c_int,
    ) -> c_int;

    pub(super) fn phprs_bson_append_null(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
    ) -> c_int;
    pub(super) fn phprs_bson_append_bool(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        val: c_int,
    ) -> c_int;
    pub(super) fn phprs_bson_append_int32(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        val: i32,
    ) -> c_int;
    pub(super) fn phprs_bson_append_int64(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        val: i64,
    ) -> c_int;
    pub(super) fn phprs_bson_append_double(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        val: f64,
    ) -> c_int;
    pub(super) fn phprs_bson_append_utf8(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        val: *const c_char,
        val_len: c_int,
    ) -> c_int;
    pub(super) fn phprs_bson_append_document(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        doc: *const BsonT,
    ) -> c_int;
    pub(super) fn phprs_bson_append_array(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        arr: *const BsonT,
    ) -> c_int;
    pub(super) fn phprs_bson_append_binary(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        subtype: u8,
        data: *const u8,
        len: u32,
    ) -> c_int;
    pub(super) fn phprs_bson_append_oid(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        oid12: *const u8,
    ) -> c_int;
    pub(super) fn phprs_bson_append_date_time(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        ms: i64,
    ) -> c_int;
    pub(super) fn phprs_bson_append_decimal128(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        high: u64,
        low: u64,
    ) -> c_int;
    pub(super) fn phprs_bson_append_regex(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        pattern: *const c_char,
        options: *const c_char,
    ) -> c_int;
    pub(super) fn phprs_bson_append_timestamp(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        ts: u32,
        inc: u32,
    ) -> c_int;
    pub(super) fn phprs_bson_append_code(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        code: *const c_char,
    ) -> c_int;
    pub(super) fn phprs_bson_append_code_with_scope(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
        code: *const c_char,
        scope: *const BsonT,
    ) -> c_int;
    pub(super) fn phprs_bson_append_minkey(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
    ) -> c_int;
    pub(super) fn phprs_bson_append_maxkey(
        b: *mut BsonT,
        key: *const c_char,
        key_len: c_int,
    ) -> c_int;

    pub(super) fn phprs_bson_iter_new(b: *const BsonT) -> *mut BsonIterT;
    pub(super) fn phprs_bson_iter_free(it: *mut BsonIterT);
    pub(super) fn phprs_bson_iter_next(it: *mut BsonIterT) -> c_int;
    pub(super) fn phprs_bson_iter_find(it: *mut BsonIterT, key: *const c_char) -> c_int;
    pub(super) fn phprs_bson_iter_key(it: *const BsonIterT, out_len: *mut u32) -> *const c_char;
    pub(super) fn phprs_bson_iter_type(it: *const BsonIterT) -> u32;
    pub(super) fn phprs_bson_iter_bool(it: *const BsonIterT) -> c_int;
    pub(super) fn phprs_bson_iter_int32(it: *const BsonIterT) -> i32;
    pub(super) fn phprs_bson_iter_int64(it: *const BsonIterT) -> i64;
    pub(super) fn phprs_bson_iter_double(it: *const BsonIterT) -> f64;
    pub(super) fn phprs_bson_iter_utf8(it: *const BsonIterT, out_len: *mut u32) -> *const c_char;
    pub(super) fn phprs_bson_iter_document(
        it: *const BsonIterT,
        out_len: *mut u32,
        out_data: *mut *const u8,
    );
    pub(super) fn phprs_bson_iter_array(
        it: *const BsonIterT,
        out_len: *mut u32,
        out_data: *mut *const u8,
    );
    pub(super) fn phprs_bson_iter_binary(
        it: *const BsonIterT,
        out_subtype: *mut u8,
        out_len: *mut u32,
        out_data: *mut *const u8,
    );
    pub(super) fn phprs_bson_iter_oid(it: *const BsonIterT, out12: *mut u8);
    pub(super) fn phprs_bson_iter_date_time(it: *const BsonIterT) -> i64;
    pub(super) fn phprs_bson_iter_decimal128(
        it: *const BsonIterT,
        out_high: *mut u64,
        out_low: *mut u64,
    ) -> c_int;
    pub(super) fn phprs_bson_iter_regex(
        it: *const BsonIterT,
        out_options: *mut *const c_char,
    ) -> *const c_char;
    pub(super) fn phprs_bson_iter_timestamp(
        it: *const BsonIterT,
        out_ts: *mut u32,
        out_inc: *mut u32,
    );
    pub(super) fn phprs_bson_iter_code(it: *const BsonIterT, out_len: *mut u32) -> *const c_char;
    pub(super) fn phprs_bson_iter_codewscope(
        it: *const BsonIterT,
        out_code_len: *mut u32,
        out_scope_len: *mut u32,
        out_scope_data: *mut *const u8,
    ) -> *const c_char;
    pub(super) fn phprs_bson_iter_symbol(it: *const BsonIterT, out_len: *mut u32) -> *const c_char;

    pub(super) fn phprs_bson_oid_init(out12: *mut u8);
    pub(super) fn phprs_bson_oid_is_valid(s: *const c_char, len: usize) -> c_int;
    pub(super) fn phprs_bson_oid_init_from_string(out12: *mut u8, s: *const c_char);
    pub(super) fn phprs_bson_oid_to_string(in12: *const u8, out25: *mut c_char);
    pub(super) fn phprs_bson_oid_get_time_t(in12: *const u8) -> i64;

    pub(super) fn phprs_bson_decimal128_from_string(
        s: *const c_char,
        out_high: *mut u64,
        out_low: *mut u64,
    ) -> c_int;
    pub(super) fn phprs_bson_decimal128_to_string(high: u64, low: u64, out_buf: *mut c_char);

    pub(super) fn phprs_read_prefs_new(mode: u32) -> *mut MongocReadPrefsT;
    pub(super) fn phprs_read_prefs_copy(rp: *const MongocReadPrefsT) -> *mut MongocReadPrefsT;
    pub(super) fn phprs_read_prefs_destroy(rp: *mut MongocReadPrefsT);
    pub(super) fn phprs_read_prefs_get_mode(rp: *const MongocReadPrefsT) -> u32;
    pub(super) fn phprs_read_prefs_get_tags(rp: *const MongocReadPrefsT) -> *const BsonT;
    pub(super) fn phprs_read_prefs_set_tags(rp: *mut MongocReadPrefsT, tags: *const BsonT);
    pub(super) fn phprs_read_prefs_get_max_staleness_seconds(rp: *const MongocReadPrefsT) -> i64;
    pub(super) fn phprs_read_prefs_set_max_staleness_seconds(rp: *mut MongocReadPrefsT, secs: i64);
    pub(super) fn phprs_read_prefs_get_hedge(rp: *const MongocReadPrefsT) -> *const BsonT;
    pub(super) fn phprs_read_prefs_set_hedge(rp: *mut MongocReadPrefsT, hedge: *const BsonT);
    pub(super) fn phprs_read_prefs_is_valid(rp: *const MongocReadPrefsT) -> c_int;

    pub(super) fn phprs_read_concern_new() -> *mut MongocReadConcernT;
    pub(super) fn phprs_read_concern_copy(rc: *const MongocReadConcernT)
    -> *mut MongocReadConcernT;
    pub(super) fn phprs_read_concern_destroy(rc: *mut MongocReadConcernT);
    pub(super) fn phprs_read_concern_get_level(rc: *const MongocReadConcernT) -> *const c_char;
    pub(super) fn phprs_read_concern_set_level(
        rc: *mut MongocReadConcernT,
        level: *const c_char,
    ) -> c_int;
    pub(super) fn phprs_read_concern_is_default(rc: *const MongocReadConcernT) -> c_int;
    pub(super) fn phprs_read_concern_append(rc: *mut MongocReadConcernT, doc: *mut BsonT) -> c_int;

    pub(super) fn phprs_write_concern_new() -> *mut MongocWriteConcernT;
    pub(super) fn phprs_write_concern_copy(
        wc: *const MongocWriteConcernT,
    ) -> *mut MongocWriteConcernT;
    pub(super) fn phprs_write_concern_destroy(wc: *mut MongocWriteConcernT);
    pub(super) fn phprs_write_concern_get_w(wc: *const MongocWriteConcernT) -> i32;
    pub(super) fn phprs_write_concern_set_w(wc: *mut MongocWriteConcernT, w: i32);
    pub(super) fn phprs_write_concern_get_wtag(wc: *const MongocWriteConcernT) -> *const c_char;
    pub(super) fn phprs_write_concern_set_wtag(wc: *mut MongocWriteConcernT, tag: *const c_char);
    pub(super) fn phprs_write_concern_get_wtimeout(wc: *const MongocWriteConcernT) -> i64;
    pub(super) fn phprs_write_concern_set_wtimeout(wc: *mut MongocWriteConcernT, ms: i64);
    pub(super) fn phprs_write_concern_get_journal(wc: *const MongocWriteConcernT) -> c_int;
    pub(super) fn phprs_write_concern_journal_is_set(wc: *const MongocWriteConcernT) -> c_int;
    pub(super) fn phprs_write_concern_set_journal(wc: *mut MongocWriteConcernT, j: c_int);
    pub(super) fn phprs_write_concern_is_acknowledged(wc: *const MongocWriteConcernT) -> c_int;
    pub(super) fn phprs_write_concern_is_valid(wc: *const MongocWriteConcernT) -> c_int;
    pub(super) fn phprs_write_concern_is_default(wc: *const MongocWriteConcernT) -> c_int;
    pub(super) fn phprs_write_concern_append(
        wc: *mut MongocWriteConcernT,
        doc: *mut BsonT,
    ) -> c_int;

    pub(super) fn phprs_server_api_new(
        version: *const c_char,
        has_strict: c_int,
        strict: c_int,
        has_dep: c_int,
        dep: c_int,
        err: *mut BsonError,
    ) -> *mut MongocServerApiT;
    pub(super) fn phprs_server_api_copy(api: *const MongocServerApiT) -> *mut MongocServerApiT;
    pub(super) fn phprs_server_api_destroy(api: *mut MongocServerApiT);
    pub(super) fn phprs_server_api_get_version(api: *const MongocServerApiT) -> *const c_char;

    pub(super) fn phprs_uri_new(uri_str: *const c_char, err: *mut BsonError) -> *mut MongocUriT;
    pub(super) fn phprs_uri_destroy(uri: *mut MongocUriT);
    pub(super) fn phprs_uri_get_string(uri: *const MongocUriT) -> *const c_char;
    pub(super) fn phprs_uri_set_option_as_int32(
        uri: *mut MongocUriT,
        opt: *const c_char,
        val: i32,
    ) -> c_int;
    pub(super) fn phprs_uri_set_option_as_int64(
        uri: *mut MongocUriT,
        opt: *const c_char,
        val: i64,
    ) -> c_int;
    pub(super) fn phprs_uri_set_option_as_bool(
        uri: *mut MongocUriT,
        opt: *const c_char,
        val: c_int,
    ) -> c_int;
    pub(super) fn phprs_uri_set_option_as_utf8(
        uri: *mut MongocUriT,
        opt: *const c_char,
        val: *const c_char,
    ) -> c_int;
    pub(super) fn phprs_uri_set_username(uri: *mut MongocUriT, val: *const c_char) -> c_int;
    pub(super) fn phprs_uri_set_password(uri: *mut MongocUriT, val: *const c_char) -> c_int;
    pub(super) fn phprs_uri_set_auth_source(uri: *mut MongocUriT, val: *const c_char) -> c_int;
    pub(super) fn phprs_uri_set_auth_mechanism(uri: *mut MongocUriT, val: *const c_char) -> c_int;
    pub(super) fn phprs_uri_set_compressors(uri: *mut MongocUriT, val: *const c_char) -> c_int;
    pub(super) fn phprs_uri_set_appname(uri: *mut MongocUriT, val: *const c_char) -> c_int;
    pub(super) fn phprs_uri_set_read_prefs(uri: *mut MongocUriT, rp: *const MongocReadPrefsT);
    pub(super) fn phprs_uri_set_read_concern(uri: *mut MongocUriT, rc: *const MongocReadConcernT);
    pub(super) fn phprs_uri_set_write_concern(uri: *mut MongocUriT, wc: *const MongocWriteConcernT);

    pub(super) fn phprs_client_new_from_uri(
        uri: *const MongocUriT,
        err: *mut BsonError,
    ) -> *mut MongocClientT;
    pub(super) fn phprs_client_destroy(client: *mut MongocClientT);
    pub(super) fn phprs_client_set_server_api(
        client: *mut MongocClientT,
        api: *const MongocServerApiT,
        err: *mut BsonError,
    ) -> c_int;
    pub(super) fn phprs_client_set_ssl_opts(
        client: *mut MongocClientT,
        pem_file: *const c_char,
        pem_pwd: *const c_char,
        ca_file: *const c_char,
        ca_dir: *const c_char,
        crl_file: *const c_char,
        weak_cert_validation: c_int,
        allow_invalid_hostname: c_int,
    );
    pub(super) fn phprs_client_get_read_prefs(
        client: *const MongocClientT,
    ) -> *const MongocReadPrefsT;
    pub(super) fn phprs_client_get_read_concern(
        client: *const MongocClientT,
    ) -> *const MongocReadConcernT;
    pub(super) fn phprs_client_get_write_concern(
        client: *const MongocClientT,
    ) -> *const MongocWriteConcernT;

    pub(super) fn phprs_client_select_server(
        client: *mut MongocClientT,
        for_writes: c_int,
        prefs: *const MongocReadPrefsT,
        err: *mut BsonError,
    ) -> *mut MongocServerDescT;
    pub(super) fn phprs_client_get_server_description(
        client: *mut MongocClientT,
        server_id: u32,
    ) -> *mut MongocServerDescT;
    pub(super) fn phprs_client_get_server_descriptions(
        client: *const MongocClientT,
        out_n: *mut usize,
    ) -> *mut *mut MongocServerDescT;
    pub(super) fn phprs_server_descriptions_destroy_all(sds: *mut *mut MongocServerDescT, n: usize);
    pub(super) fn phprs_server_description_destroy(sd: *mut MongocServerDescT);
    pub(super) fn phprs_server_description_copy(
        sd: *const MongocServerDescT,
    ) -> *mut MongocServerDescT;
    pub(super) fn phprs_server_description_id(sd: *const MongocServerDescT) -> u32;
    pub(super) fn phprs_server_description_host(sd: *const MongocServerDescT) -> *const c_char;
    pub(super) fn phprs_server_description_port(sd: *const MongocServerDescT) -> u16;
    pub(super) fn phprs_server_description_type(sd: *const MongocServerDescT) -> *const c_char;
    pub(super) fn phprs_server_description_round_trip_time(sd: *const MongocServerDescT) -> i64;
    pub(super) fn phprs_server_description_hello_response(
        sd: *const MongocServerDescT,
    ) -> *const BsonT;

    pub(super) fn phprs_client_command_with_opts(
        client: *mut MongocClientT,
        db_name: *const c_char,
        command: *const BsonT,
        read_prefs: *const MongocReadPrefsT,
        opts: *const BsonT,
        out_reply: *mut *mut BsonT,
        err: *mut BsonError,
        mode: c_int,
    ) -> c_int;

    pub(super) fn phprs_cursor_new_from_command_reply_with_opts(
        client: *mut MongocClientT,
        reply_owned: *mut BsonT,
        opts: *const BsonT,
    ) -> *mut MongocCursorT;
    pub(super) fn phprs_collection_find_with_opts(
        client: *mut MongocClientT,
        db_name: *const c_char,
        coll_name: *const c_char,
        filter: *const BsonT,
        opts: *const BsonT,
        read_prefs: *const MongocReadPrefsT,
    ) -> *mut MongocCursorT;
    pub(super) fn phprs_cursor_next(
        cursor: *mut MongocCursorT,
        out_doc: *mut *const BsonT,
    ) -> c_int;
    pub(super) fn phprs_cursor_error_document(
        cursor: *mut MongocCursorT,
        err: *mut BsonError,
        out_reply: *mut *const BsonT,
    ) -> c_int;
    pub(super) fn phprs_cursor_more(cursor: *mut MongocCursorT) -> c_int;
    pub(super) fn phprs_cursor_get_id(cursor: *const MongocCursorT) -> i64;
    pub(super) fn phprs_cursor_get_server_id(cursor: *const MongocCursorT) -> u32;
    pub(super) fn phprs_cursor_set_max_await_time_ms(cursor: *mut MongocCursorT, ms: u32);
    pub(super) fn phprs_cursor_destroy(cursor: *mut MongocCursorT);

    pub(super) fn phprs_bulk_new(
        client: *mut MongocClientT,
        db_name: *const c_char,
        coll_name: *const c_char,
        opts: *const BsonT,
    ) -> *mut MongocBulkOpT;
    pub(super) fn phprs_bulk_insert_with_opts(
        bulk: *mut MongocBulkOpT,
        doc: *const BsonT,
        opts: *const BsonT,
        err: *mut BsonError,
    ) -> c_int;
    pub(super) fn phprs_bulk_update_one_with_opts(
        bulk: *mut MongocBulkOpT,
        selector: *const BsonT,
        update: *const BsonT,
        opts: *const BsonT,
        err: *mut BsonError,
    ) -> c_int;
    pub(super) fn phprs_bulk_update_many_with_opts(
        bulk: *mut MongocBulkOpT,
        selector: *const BsonT,
        update: *const BsonT,
        opts: *const BsonT,
        err: *mut BsonError,
    ) -> c_int;
    pub(super) fn phprs_bulk_replace_one_with_opts(
        bulk: *mut MongocBulkOpT,
        selector: *const BsonT,
        replacement: *const BsonT,
        opts: *const BsonT,
        err: *mut BsonError,
    ) -> c_int;
    pub(super) fn phprs_bulk_remove_one_with_opts(
        bulk: *mut MongocBulkOpT,
        selector: *const BsonT,
        opts: *const BsonT,
        err: *mut BsonError,
    ) -> c_int;
    pub(super) fn phprs_bulk_remove_many_with_opts(
        bulk: *mut MongocBulkOpT,
        selector: *const BsonT,
        opts: *const BsonT,
        err: *mut BsonError,
    ) -> c_int;
    pub(super) fn phprs_bulk_set_bypass_document_validation(
        bulk: *mut MongocBulkOpT,
        bypass: c_int,
    );
    pub(super) fn phprs_bulk_set_server_id(bulk: *mut MongocBulkOpT, server_id: u32);
    pub(super) fn phprs_bulk_set_let(bulk: *mut MongocBulkOpT, let_doc: *const BsonT);
    pub(super) fn phprs_bulk_set_client_session(
        bulk: *mut MongocBulkOpT,
        session: *mut MongocSessionT,
    );
    pub(super) fn phprs_bulk_execute(
        bulk: *mut MongocBulkOpT,
        out_reply: *mut *mut BsonT,
        err: *mut BsonError,
    ) -> u32;
    pub(super) fn phprs_bulk_destroy(bulk: *mut MongocBulkOpT);

    pub(super) fn phprs_client_start_session(
        client: *mut MongocClientT,
        has_causal: c_int,
        causal: c_int,
        has_snapshot: c_int,
        snapshot: c_int,
        tx_rc: *const MongocReadConcernT,
        tx_wc: *const MongocWriteConcernT,
        tx_rp: *const MongocReadPrefsT,
        tx_max_commit_time_ms: i64,
        err: *mut BsonError,
    ) -> *mut MongocSessionT;
    pub(super) fn phprs_session_destroy(s: *mut MongocSessionT);
    pub(super) fn phprs_session_append(
        s: *const MongocSessionT,
        opts: *mut BsonT,
        err: *mut BsonError,
    ) -> c_int;
    pub(super) fn phprs_session_start_transaction(
        s: *mut MongocSessionT,
        rc: *const MongocReadConcernT,
        wc: *const MongocWriteConcernT,
        rp: *const MongocReadPrefsT,
        max_commit_time_ms: i64,
        err: *mut BsonError,
    ) -> c_int;
    pub(super) fn phprs_session_commit_transaction(
        s: *mut MongocSessionT,
        out_reply: *mut *mut BsonT,
        err: *mut BsonError,
    ) -> c_int;
    pub(super) fn phprs_session_abort_transaction(
        s: *mut MongocSessionT,
        err: *mut BsonError,
    ) -> c_int;
    pub(super) fn phprs_session_get_lsid(s: *const MongocSessionT) -> *const BsonT;
    pub(super) fn phprs_session_get_cluster_time(s: *const MongocSessionT) -> *const BsonT;
    pub(super) fn phprs_session_advance_cluster_time(s: *mut MongocSessionT, ct: *const BsonT);
    pub(super) fn phprs_session_get_operation_time(
        s: *const MongocSessionT,
        ts: *mut u32,
        inc: *mut u32,
    );
    pub(super) fn phprs_session_advance_operation_time(s: *mut MongocSessionT, ts: u32, inc: u32);
    pub(super) fn phprs_session_in_transaction(s: *const MongocSessionT) -> c_int;
    pub(super) fn phprs_session_get_transaction_state(s: *const MongocSessionT) -> u32;
    pub(super) fn phprs_session_get_dirty(s: *mut MongocSessionT) -> c_int;
    pub(super) fn phprs_session_get_server_id(s: *const MongocSessionT) -> u32;

    pub(super) fn phprs_client_set_apm_callbacks(
        client: *mut MongocClientT,
        user_ctx: *mut c_void,
        on_started: Option<CmdStartedCb>,
        on_succeeded: Option<CmdSucceededCb>,
        on_failed: Option<CmdFailedCb>,
    ) -> *mut ApmCtxT;
    pub(super) fn phprs_apm_ctx_free(ctx: *mut ApmCtxT);
    pub(super) fn phprs_classify_error(domain: u32, code: u32, has_reply: c_int) -> c_int;
}

/* ---------- Safe RAII Wrappers ---------- */

pub(super) fn libmongoc_version() -> &'static str {
    unsafe { CStr::from_ptr(phprs_mongoc_version()) }
        .to_str()
        .unwrap_or("unknown")
}

pub(super) fn libbson_version() -> &'static str {
    unsafe { CStr::from_ptr(phprs_bson_version()) }
        .to_str()
        .unwrap_or("unknown")
}

pub(super) fn libmongoc_ssl_lib() -> &'static str {
    unsafe { CStr::from_ptr(phprs_mongoc_ssl_lib()) }
        .to_str()
        .unwrap_or("disabled")
}

pub(super) fn cstr(s: &[u8]) -> Result<CString, String> {
    CString::new(s).map_err(|_| "String must not contain NUL bytes".to_string())
}

pub(super) struct BsonDoc {
    ptr: *mut BsonT,
}

impl BsonDoc {
    pub(super) fn new() -> Self {
        let ptr = unsafe { phprs_bson_new() };
        assert!(!ptr.is_null(), "bson_new failed");
        Self { ptr }
    }

    pub(super) unsafe fn from_raw(ptr: *mut BsonT) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self { ptr })
        }
    }

    pub(super) fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < 5 {
            return None;
        }
        let ptr = unsafe { phprs_bson_new_from_data(data.as_ptr(), data.len()) };
        if ptr.is_null() {
            None
        } else {
            Some(Self { ptr })
        }
    }

    pub(super) fn from_json(json: &[u8]) -> Result<Self, Box<BsonError>> {
        let mut err = BsonError::default();
        let ptr = unsafe { phprs_bson_new_from_json(json.as_ptr(), json.len() as isize, &mut err) };
        if ptr.is_null() {
            Err(Box::new(err))
        } else {
            Ok(Self { ptr })
        }
    }

    pub(super) fn from_const_ptr(p: *const BsonT) -> Option<Self> {
        if p.is_null() {
            return None;
        }
        let copy = unsafe { phprs_bson_copy(p) };
        if copy.is_null() {
            None
        } else {
            Some(Self { ptr: copy })
        }
    }

    pub(super) fn as_ptr(&self) -> *const BsonT {
        self.ptr
    }

    pub(super) fn as_mut_ptr(&mut self) -> *mut BsonT {
        self.ptr
    }

    pub(super) fn into_raw(self) -> *mut BsonT {
        let p = self.ptr;
        std::mem::forget(self);
        p
    }

    pub(super) fn as_bytes(&self) -> &[u8] {
        let mut len: u32 = 0;
        let p = unsafe { phprs_bson_get_data(self.ptr, &mut len) };
        if p.is_null() || len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(p, len as usize) }
        }
    }

    pub(super) fn to_canonical_extjson(&self) -> Option<String> {
        let mut len: usize = 0;
        let s = unsafe { phprs_bson_as_canonical_extended_json(self.ptr, &mut len) };
        if s.is_null() {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(s.cast::<u8>(), len) }.to_vec();
        unsafe { phprs_bson_free_str(s) };
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub(super) fn to_relaxed_extjson(&self) -> Option<String> {
        let mut len: usize = 0;
        let s = unsafe { phprs_bson_as_relaxed_extended_json(self.ptr, &mut len) };
        if s.is_null() {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(s.cast::<u8>(), len) }.to_vec();
        unsafe { phprs_bson_free_str(s) };
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub(super) fn append_null(&mut self, key: &[u8]) -> bool {
        unsafe {
            phprs_bson_append_null(self.ptr, key.as_ptr().cast::<c_char>(), key.len() as c_int) != 0
        }
    }

    pub(super) fn append_bool(&mut self, key: &[u8], val: bool) -> bool {
        unsafe {
            phprs_bson_append_bool(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                c_int::from(val),
            ) != 0
        }
    }

    pub(super) fn append_int32(&mut self, key: &[u8], val: i32) -> bool {
        unsafe {
            phprs_bson_append_int32(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                val,
            ) != 0
        }
    }

    pub(super) fn append_int64(&mut self, key: &[u8], val: i64) -> bool {
        unsafe {
            phprs_bson_append_int64(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                val,
            ) != 0
        }
    }

    pub(super) fn append_double(&mut self, key: &[u8], val: f64) -> bool {
        unsafe {
            phprs_bson_append_double(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                val,
            ) != 0
        }
    }

    pub(super) fn append_utf8(&mut self, key: &[u8], val: &[u8]) -> bool {
        unsafe {
            phprs_bson_append_utf8(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                val.as_ptr().cast::<c_char>(),
                val.len() as c_int,
            ) != 0
        }
    }

    pub(super) fn append_document(&mut self, key: &[u8], doc: &BsonDoc) -> bool {
        unsafe {
            phprs_bson_append_document(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                doc.ptr,
            ) != 0
        }
    }

    pub(super) fn append_array(&mut self, key: &[u8], arr: &BsonDoc) -> bool {
        unsafe {
            phprs_bson_append_array(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                arr.ptr,
            ) != 0
        }
    }

    pub(super) fn append_binary(&mut self, key: &[u8], subtype: u8, data: &[u8]) -> bool {
        unsafe {
            phprs_bson_append_binary(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                subtype,
                data.as_ptr(),
                data.len() as u32,
            ) != 0
        }
    }

    pub(super) fn append_oid(&mut self, key: &[u8], oid: &[u8; 12]) -> bool {
        unsafe {
            phprs_bson_append_oid(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                oid.as_ptr(),
            ) != 0
        }
    }

    pub(super) fn append_date_time(&mut self, key: &[u8], ms: i64) -> bool {
        unsafe {
            phprs_bson_append_date_time(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                ms,
            ) != 0
        }
    }

    pub(super) fn append_decimal128(&mut self, key: &[u8], high: u64, low: u64) -> bool {
        unsafe {
            phprs_bson_append_decimal128(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                high,
                low,
            ) != 0
        }
    }

    pub(super) fn append_regex(&mut self, key: &[u8], pattern: &CStr, flags: &CStr) -> bool {
        unsafe {
            phprs_bson_append_regex(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                pattern.as_ptr(),
                flags.as_ptr(),
            ) != 0
        }
    }

    pub(super) fn append_timestamp(&mut self, key: &[u8], ts: u32, inc: u32) -> bool {
        unsafe {
            phprs_bson_append_timestamp(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                ts,
                inc,
            ) != 0
        }
    }

    pub(super) fn append_code(&mut self, key: &[u8], code: &CStr) -> bool {
        unsafe {
            phprs_bson_append_code(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                code.as_ptr(),
            ) != 0
        }
    }

    pub(super) fn append_code_with_scope(
        &mut self,
        key: &[u8],
        code: &CStr,
        scope: &BsonDoc,
    ) -> bool {
        unsafe {
            phprs_bson_append_code_with_scope(
                self.ptr,
                key.as_ptr().cast::<c_char>(),
                key.len() as c_int,
                code.as_ptr(),
                scope.ptr,
            ) != 0
        }
    }

    pub(super) fn append_minkey(&mut self, key: &[u8]) -> bool {
        unsafe {
            phprs_bson_append_minkey(self.ptr, key.as_ptr().cast::<c_char>(), key.len() as c_int)
                != 0
        }
    }

    pub(super) fn append_maxkey(&mut self, key: &[u8]) -> bool {
        unsafe {
            phprs_bson_append_maxkey(self.ptr, key.as_ptr().cast::<c_char>(), key.len() as c_int)
                != 0
        }
    }

    pub(super) fn iter(&self) -> Option<BsonIter<'_>> {
        let ptr = unsafe { phprs_bson_iter_new(self.ptr) };
        if ptr.is_null() {
            None
        } else {
            Some(BsonIter {
                ptr,
                _owner: std::marker::PhantomData,
            })
        }
    }
}

impl Clone for BsonDoc {
    fn clone(&self) -> Self {
        let ptr = unsafe { phprs_bson_copy(self.ptr) };
        assert!(!ptr.is_null(), "bson_copy failed");
        Self { ptr }
    }
}

impl Drop for BsonDoc {
    fn drop(&mut self) {
        unsafe { phprs_bson_destroy(self.ptr) };
    }
}

pub(super) struct BsonIter<'a> {
    ptr: *mut BsonIterT,
    _owner: std::marker::PhantomData<&'a BsonDoc>,
}

impl<'a> BsonIter<'a> {
    pub(super) fn advance(&mut self) -> bool {
        unsafe { phprs_bson_iter_next(self.ptr) != 0 }
    }

    pub(super) fn find(&mut self, key: &CStr) -> bool {
        unsafe { phprs_bson_iter_find(self.ptr, key.as_ptr()) != 0 }
    }

    pub(super) fn key(&self) -> &[u8] {
        let mut len: u32 = 0;
        let p = unsafe { phprs_bson_iter_key(self.ptr, &mut len) };
        if p.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(p.cast::<u8>(), len as usize) }
        }
    }

    pub(super) fn bson_type(&self) -> u32 {
        unsafe { phprs_bson_iter_type(self.ptr) }
    }

    pub(super) fn as_bool(&self) -> bool {
        unsafe { phprs_bson_iter_bool(self.ptr) != 0 }
    }

    pub(super) fn as_int32(&self) -> i32 {
        unsafe { phprs_bson_iter_int32(self.ptr) }
    }

    pub(super) fn as_int64(&self) -> i64 {
        unsafe { phprs_bson_iter_int64(self.ptr) }
    }

    pub(super) fn as_double(&self) -> f64 {
        unsafe { phprs_bson_iter_double(self.ptr) }
    }

    pub(super) fn as_utf8(&self) -> &[u8] {
        let mut len: u32 = 0;
        let p = unsafe { phprs_bson_iter_utf8(self.ptr, &mut len) };
        if p.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(p.cast::<u8>(), len as usize) }
        }
    }

    pub(super) fn as_document_bytes(&self) -> &[u8] {
        let mut len: u32 = 0;
        let mut data: *const u8 = ptr::null();
        unsafe { phprs_bson_iter_document(self.ptr, &mut len, &mut data) };
        if data.is_null() || len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(data, len as usize) }
        }
    }

    pub(super) fn as_array_bytes(&self) -> &[u8] {
        let mut len: u32 = 0;
        let mut data: *const u8 = ptr::null();
        unsafe { phprs_bson_iter_array(self.ptr, &mut len, &mut data) };
        if data.is_null() || len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(data, len as usize) }
        }
    }

    pub(super) fn as_binary(&self) -> (u8, &[u8]) {
        let mut st: u8 = 0;
        let mut len: u32 = 0;
        let mut data: *const u8 = ptr::null();
        unsafe { phprs_bson_iter_binary(self.ptr, &mut st, &mut len, &mut data) };
        let slice = if data.is_null() || len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(data, len as usize) }
        };
        (st, slice)
    }

    pub(super) fn as_oid(&self) -> [u8; 12] {
        let mut out = [0u8; 12];
        unsafe { phprs_bson_iter_oid(self.ptr, out.as_mut_ptr()) };
        out
    }

    pub(super) fn as_date_time(&self) -> i64 {
        unsafe { phprs_bson_iter_date_time(self.ptr) }
    }

    pub(super) fn as_decimal128(&self) -> Option<(u64, u64)> {
        let mut high = 0u64;
        let mut low = 0u64;
        if unsafe { phprs_bson_iter_decimal128(self.ptr, &mut high, &mut low) != 0 } {
            Some((high, low))
        } else {
            None
        }
    }

    pub(super) fn as_regex(&self) -> (&[u8], &[u8]) {
        let mut opts: *const c_char = ptr::null();
        let pat = unsafe { phprs_bson_iter_regex(self.ptr, &mut opts) };
        let pat_bytes = if pat.is_null() {
            &[][..]
        } else {
            unsafe { CStr::from_ptr(pat) }.to_bytes()
        };
        let opts_bytes = if opts.is_null() {
            &[][..]
        } else {
            unsafe { CStr::from_ptr(opts) }.to_bytes()
        };
        (pat_bytes, opts_bytes)
    }

    pub(super) fn as_timestamp(&self) -> (u32, u32) {
        let mut ts = 0u32;
        let mut inc = 0u32;
        unsafe { phprs_bson_iter_timestamp(self.ptr, &mut ts, &mut inc) };
        (ts, inc)
    }

    pub(super) fn as_code(&self) -> &[u8] {
        let mut len: u32 = 0;
        let p = unsafe { phprs_bson_iter_code(self.ptr, &mut len) };
        if p.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(p.cast::<u8>(), len as usize) }
        }
    }

    pub(super) fn as_codewscope(&self) -> (&[u8], &[u8]) {
        let mut code_len: u32 = 0;
        let mut scope_len: u32 = 0;
        let mut scope_data: *const u8 = ptr::null();
        let code_p = unsafe {
            phprs_bson_iter_codewscope(self.ptr, &mut code_len, &mut scope_len, &mut scope_data)
        };
        let code = if code_p.is_null() {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(code_p.cast::<u8>(), code_len as usize) }
        };
        let scope = if scope_data.is_null() || scope_len == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(scope_data, scope_len as usize) }
        };
        (code, scope)
    }

    pub(super) fn as_symbol(&self) -> &[u8] {
        let mut len: u32 = 0;
        let p = unsafe { phprs_bson_iter_symbol(self.ptr, &mut len) };
        if p.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(p.cast::<u8>(), len as usize) }
        }
    }
}

impl Drop for BsonIter<'_> {
    fn drop(&mut self) {
        unsafe { phprs_bson_iter_free(self.ptr) };
    }
}

/* ---------- ObjectId & Decimal128 helpers ---------- */

pub(super) fn oid_generate() -> [u8; 12] {
    let mut out = [0u8; 12];
    unsafe { phprs_bson_oid_init(out.as_mut_ptr()) };
    out
}

pub(super) fn oid_from_hex(hex: &[u8]) -> Option<[u8; 12]> {
    if hex.len() != 24 || hex.contains(&0) {
        return None;
    }
    let cs = CString::new(hex).ok()?;
    if unsafe { phprs_bson_oid_is_valid(cs.as_ptr(), hex.len()) == 0 } {
        return None;
    }
    let mut out = [0u8; 12];
    unsafe { phprs_bson_oid_init_from_string(out.as_mut_ptr(), cs.as_ptr()) };
    Some(out)
}

pub(super) fn oid_to_hex(oid: &[u8; 12]) -> String {
    let mut buf = [0 as c_char; 25];
    unsafe { phprs_bson_oid_to_string(oid.as_ptr(), buf.as_mut_ptr()) };
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

pub(super) fn oid_timestamp(oid: &[u8; 12]) -> i64 {
    unsafe { phprs_bson_oid_get_time_t(oid.as_ptr()) }
}

pub(super) fn decimal128_from_str(s: &[u8]) -> Option<(u64, u64)> {
    let cs = CString::new(s).ok()?;
    let mut high = 0u64;
    let mut low = 0u64;
    if unsafe { phprs_bson_decimal128_from_string(cs.as_ptr(), &mut high, &mut low) != 0 } {
        Some((high, low))
    } else {
        None
    }
}

pub(super) fn decimal128_to_string(high: u64, low: u64) -> String {
    let mut buf = [0 as c_char; 64];
    unsafe { phprs_bson_decimal128_to_string(high, low, buf.as_mut_ptr()) };
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

pub(super) fn utf8_is_valid(s: &[u8], allow_null: bool) -> bool {
    unsafe {
        phprs_bson_utf8_validate(
            s.as_ptr().cast::<c_char>(),
            s.len(),
            c_int::from(allow_null),
        ) != 0
    }
}

/* ---------- RAII Driver Option & Handle Wrappers ---------- */

pub(super) struct ReadPrefs(*mut MongocReadPrefsT);
impl ReadPrefs {
    pub(super) fn new(mode: u32) -> Self {
        Self(unsafe { phprs_read_prefs_new(mode) })
    }
    pub(super) fn from_const(p: *const MongocReadPrefsT) -> Option<Self> {
        if p.is_null() {
            None
        } else {
            Some(Self(unsafe { phprs_read_prefs_copy(p) }))
        }
    }
    pub(super) fn as_ptr(&self) -> *const MongocReadPrefsT {
        self.0
    }
    pub(super) fn mode(&self) -> u32 {
        unsafe { phprs_read_prefs_get_mode(self.0) }
    }
    pub(super) fn tags(&self) -> Option<BsonDoc> {
        let p = unsafe { phprs_read_prefs_get_tags(self.0) };
        BsonDoc::from_const_ptr(p)
    }
    pub(super) fn set_tags(&mut self, tags: &BsonDoc) {
        unsafe { phprs_read_prefs_set_tags(self.0, tags.as_ptr()) };
    }
    pub(super) fn max_staleness_seconds(&self) -> i64 {
        unsafe { phprs_read_prefs_get_max_staleness_seconds(self.0) }
    }
    pub(super) fn set_max_staleness_seconds(&mut self, secs: i64) {
        unsafe { phprs_read_prefs_set_max_staleness_seconds(self.0, secs) };
    }
    pub(super) fn hedge(&self) -> Option<BsonDoc> {
        let p = unsafe { phprs_read_prefs_get_hedge(self.0) };
        BsonDoc::from_const_ptr(p)
    }
    pub(super) fn set_hedge(&mut self, hedge: &BsonDoc) {
        unsafe { phprs_read_prefs_set_hedge(self.0, hedge.as_ptr()) };
    }
    pub(super) fn is_valid(&self) -> bool {
        unsafe { phprs_read_prefs_is_valid(self.0) != 0 }
    }
}
impl Clone for ReadPrefs {
    fn clone(&self) -> Self {
        Self(unsafe { phprs_read_prefs_copy(self.0) })
    }
}
impl Drop for ReadPrefs {
    fn drop(&mut self) {
        unsafe { phprs_read_prefs_destroy(self.0) };
    }
}

pub(super) struct ReadConcern(*mut MongocReadConcernT);
impl ReadConcern {
    pub(super) fn new() -> Self {
        Self(unsafe { phprs_read_concern_new() })
    }
    pub(super) fn from_const(p: *const MongocReadConcernT) -> Option<Self> {
        if p.is_null() {
            None
        } else {
            Some(Self(unsafe { phprs_read_concern_copy(p) }))
        }
    }
    pub(super) fn as_ptr(&self) -> *const MongocReadConcernT {
        self.0
    }
    pub(super) fn as_mut_ptr(&mut self) -> *mut MongocReadConcernT {
        self.0
    }
    pub(super) fn level(&self) -> Option<String> {
        let p = unsafe { phprs_read_concern_get_level(self.0) };
        if p.is_null() {
            None
        } else {
            Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
        }
    }
    pub(super) fn set_level(&mut self, level: &CStr) -> bool {
        unsafe { phprs_read_concern_set_level(self.0, level.as_ptr()) != 0 }
    }
    pub(super) fn is_default(&self) -> bool {
        unsafe { phprs_read_concern_is_default(self.0) != 0 }
    }
}
impl Clone for ReadConcern {
    fn clone(&self) -> Self {
        Self(unsafe { phprs_read_concern_copy(self.0) })
    }
}
impl Drop for ReadConcern {
    fn drop(&mut self) {
        unsafe { phprs_read_concern_destroy(self.0) };
    }
}

pub(super) struct WriteConcern(*mut MongocWriteConcernT);
impl WriteConcern {
    pub(super) fn new() -> Self {
        Self(unsafe { phprs_write_concern_new() })
    }
    pub(super) fn from_const(p: *const MongocWriteConcernT) -> Option<Self> {
        if p.is_null() {
            None
        } else {
            Some(Self(unsafe { phprs_write_concern_copy(p) }))
        }
    }
    pub(super) fn as_ptr(&self) -> *const MongocWriteConcernT {
        self.0
    }
    pub(super) fn as_mut_ptr(&mut self) -> *mut MongocWriteConcernT {
        self.0
    }
    pub(super) fn w(&self) -> i32 {
        unsafe { phprs_write_concern_get_w(self.0) }
    }
    pub(super) fn set_w(&mut self, w: i32) {
        unsafe { phprs_write_concern_set_w(self.0, w) };
    }
    pub(super) fn wtag(&self) -> Option<String> {
        let p = unsafe { phprs_write_concern_get_wtag(self.0) };
        if p.is_null() {
            None
        } else {
            Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
        }
    }
    pub(super) fn set_wtag(&mut self, tag: &CStr) {
        unsafe { phprs_write_concern_set_wtag(self.0, tag.as_ptr()) };
    }
    pub(super) fn wtimeout(&self) -> i64 {
        unsafe { phprs_write_concern_get_wtimeout(self.0) }
    }
    pub(super) fn set_wtimeout(&mut self, ms: i64) {
        unsafe { phprs_write_concern_set_wtimeout(self.0, ms) };
    }
    pub(super) fn journal(&self) -> Option<bool> {
        if unsafe { phprs_write_concern_journal_is_set(self.0) != 0 } {
            Some(unsafe { phprs_write_concern_get_journal(self.0) != 0 })
        } else {
            None
        }
    }
    pub(super) fn set_journal(&mut self, j: bool) {
        unsafe { phprs_write_concern_set_journal(self.0, c_int::from(j)) };
    }
    pub(super) fn is_acknowledged(&self) -> bool {
        unsafe { phprs_write_concern_is_acknowledged(self.0) != 0 }
    }
    pub(super) fn is_valid(&self) -> bool {
        unsafe { phprs_write_concern_is_valid(self.0) != 0 }
    }
    pub(super) fn is_default(&self) -> bool {
        unsafe { phprs_write_concern_is_default(self.0) != 0 }
    }
}
impl Clone for WriteConcern {
    fn clone(&self) -> Self {
        Self(unsafe { phprs_write_concern_copy(self.0) })
    }
}
impl Drop for WriteConcern {
    fn drop(&mut self) {
        unsafe { phprs_write_concern_destroy(self.0) };
    }
}

pub(super) struct ServerApi {
    ptr: *mut MongocServerApiT,
    pub(super) version: String,
    pub(super) strict: Option<bool>,
    pub(super) deprecation_errors: Option<bool>,
}
impl ServerApi {
    pub(super) fn new(
        version: &str,
        strict: Option<bool>,
        deprecation_errors: Option<bool>,
    ) -> Result<Self, Box<BsonError>> {
        let ver_c = CString::new(version).map_err(|_| {
            let mut e = BsonError::default();
            let msg = b"Unsupported server API version\0";
            for (i, &b) in msg.iter().enumerate() {
                e.message[i] = b as c_char;
            }
            Box::new(e)
        })?;
        let mut err = BsonError::default();
        let ptr = unsafe {
            phprs_server_api_new(
                ver_c.as_ptr(),
                c_int::from(strict.is_some()),
                c_int::from(strict.unwrap_or(false)),
                c_int::from(deprecation_errors.is_some()),
                c_int::from(deprecation_errors.unwrap_or(false)),
                &mut err,
            )
        };
        if ptr.is_null() {
            Err(Box::new(err))
        } else {
            let ver = unsafe { CStr::from_ptr(phprs_server_api_get_version(ptr)) }
                .to_string_lossy()
                .into_owned();
            Ok(Self {
                ptr,
                version: ver,
                strict,
                deprecation_errors,
            })
        }
    }
    pub(super) fn as_ptr(&self) -> *const MongocServerApiT {
        self.ptr
    }
}
impl Clone for ServerApi {
    fn clone(&self) -> Self {
        Self {
            ptr: unsafe { phprs_server_api_copy(self.ptr) },
            version: self.version.clone(),
            strict: self.strict,
            deprecation_errors: self.deprecation_errors,
        }
    }
}
impl Drop for ServerApi {
    fn drop(&mut self) {
        unsafe { phprs_server_api_destroy(self.ptr) };
    }
}

pub(super) struct MongocUri(*mut MongocUriT);
impl MongocUri {
    pub(super) fn new(uri: &CStr) -> Result<Self, Box<BsonError>> {
        let mut err = BsonError::default();
        let ptr = unsafe { phprs_uri_new(uri.as_ptr(), &mut err) };
        if ptr.is_null() {
            Err(Box::new(err))
        } else {
            Ok(Self(ptr))
        }
    }
    pub(super) fn as_ptr(&self) -> *const MongocUriT {
        self.0
    }
    pub(super) fn as_mut_ptr(&mut self) -> *mut MongocUriT {
        self.0
    }
    pub(super) fn as_str(&self) -> String {
        let p = unsafe { phprs_uri_get_string(self.0) };
        if p.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    }
}
impl Drop for MongocUri {
    fn drop(&mut self) {
        unsafe { phprs_uri_destroy(self.0) };
    }
}

pub(super) struct ServerDesc(*mut MongocServerDescT);
impl ServerDesc {
    pub(super) unsafe fn from_raw(ptr: *mut MongocServerDescT) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }
    pub(super) fn id(&self) -> u32 {
        unsafe { phprs_server_description_id(self.0) }
    }
    pub(super) fn host(&self) -> String {
        let p = unsafe { phprs_server_description_host(self.0) };
        if p.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    }
    pub(super) fn port(&self) -> u16 {
        unsafe { phprs_server_description_port(self.0) }
    }
    pub(super) fn type_str(&self) -> String {
        let p = unsafe { phprs_server_description_type(self.0) };
        if p.is_null() {
            "Unknown".into()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    }
    pub(super) fn rtt(&self) -> i64 {
        unsafe { phprs_server_description_round_trip_time(self.0) }
    }
    pub(super) fn hello_response(&self) -> Option<BsonDoc> {
        let p = unsafe { phprs_server_description_hello_response(self.0) };
        BsonDoc::from_const_ptr(p)
    }
}
impl Clone for ServerDesc {
    fn clone(&self) -> Self {
        Self(unsafe { phprs_server_description_copy(self.0) })
    }
}
impl Drop for ServerDesc {
    fn drop(&mut self) {
        unsafe { phprs_server_description_destroy(self.0) };
    }
}
