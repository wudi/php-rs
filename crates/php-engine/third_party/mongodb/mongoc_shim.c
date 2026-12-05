/*
 * Thin C shim over libmongoc and libbson for php-rs ext-mongodb.
 * Keeps all C struct layouts, macros, and version-specific details in C so
 * Rust interacts solely via opaque pointers and plain C primitives.
 */

#include <bson/bson.h>
#include <mongoc/mongoc.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint32_t domain;
    uint32_t code;
    char message[504];
} phprs_bson_error_t;

static void copy_error(const bson_error_t *src, phprs_bson_error_t *dst) {
    if (!dst) {
        return;
    }
    if (!src) {
        dst->domain = 0;
        dst->code = 0;
        dst->message[0] = '\0';
        return;
    }
    dst->domain = src->domain;
    dst->code = src->code;
    strncpy(dst->message, src->message, sizeof(dst->message) - 1);
    dst->message[sizeof(dst->message) - 1] = '\0';
}

/* ---------- Init & Version ---------- */

void phprs_mongoc_init(void) {
    mongoc_init();
}

void phprs_mongoc_cleanup(void) {
    mongoc_cleanup();
}

const char *phprs_mongoc_version(void) {
    return mongoc_get_version();
}

const char *phprs_bson_version(void) {
    return bson_get_version();
}

const char *phprs_mongoc_ssl_lib(void) {
#if defined(MONGOC_ENABLE_SSL_OPENSSL)
    return "OpenSSL";
#elif defined(MONGOC_ENABLE_SSL_SECURE_TRANSPORT)
    return "Secure Transport";
#elif defined(MONGOC_ENABLE_SSL_SECURE_CHANNEL)
    return "Secure Channel";
#elif defined(MONGOC_ENABLE_SSL_LIBRESSL)
    return "LibreSSL";
#else
    return "disabled";
#endif
}

int phprs_mongoc_has_zstd(void) {
#ifdef MONGOC_ENABLE_COMPRESSION_ZSTD
    return 1;
#else
    return 0;
#endif
}

int phprs_mongoc_has_zlib(void) {
#ifdef MONGOC_ENABLE_COMPRESSION_ZLIB
    return 1;
#else
    return 0;
#endif
}

int phprs_mongoc_has_snappy(void) {
#ifdef MONGOC_ENABLE_COMPRESSION_SNAPPY
    return 1;
#else
    return 0;
#endif
}

int phprs_mongoc_has_sasl(void) {
#ifdef MONGOC_ENABLE_SASL
    return 1;
#else
    return 0;
#endif
}

/* ---------- BSON Document Lifecycle ---------- */

bson_t *phprs_bson_new(void) {
    return bson_new();
}

bson_t *phprs_bson_new_from_data(const uint8_t *data, size_t len) {
    if (!data || len < 5) {
        return NULL;
    }
    return bson_new_from_data(data, len);
}

bson_t *phprs_bson_new_from_json(const uint8_t *data, ssize_t len, phprs_bson_error_t *err) {
    bson_error_t berr;
    bson_t *b = bson_new_from_json(data, len, &berr);
    if (!b) {
        copy_error(&berr, err);
    }
    return b;
}

bson_t *phprs_bson_copy(const bson_t *b) {
    return b ? bson_copy(b) : NULL;
}

void phprs_bson_destroy(bson_t *b) {
    if (b) {
        bson_destroy(b);
    }
}

const uint8_t *phprs_bson_get_data(const bson_t *b, uint32_t *out_len) {
    if (!b) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    if (out_len) {
        *out_len = b->len;
    }
    return bson_get_data(b);
}

int phprs_bson_validate(const uint8_t *data, size_t len, uint32_t flags, size_t *out_offset) {
    bson_t b;
    if (!bson_init_static(&b, data, len)) {
        if (out_offset) *out_offset = 0;
        return 0;
    }
    size_t err_off = 0;
    bool ok = bson_validate(&b, (bson_validate_flags_t)flags, &err_off);
    if (out_offset) {
        *out_offset = err_off;
    }
    return ok ? 1 : 0;
}

char *phprs_bson_as_canonical_extended_json(const bson_t *b, size_t *out_len) {
    return b ? bson_as_canonical_extended_json(b, out_len) : NULL;
}

char *phprs_bson_as_relaxed_extended_json(const bson_t *b, size_t *out_len) {
    return b ? bson_as_relaxed_extended_json(b, out_len) : NULL;
}

void phprs_bson_free_str(char *s) {
    if (s) {
        bson_free(s);
    }
}

int phprs_bson_utf8_validate(const char *str, size_t len, int allow_null) {
    return bson_utf8_validate(str, len, allow_null != 0) ? 1 : 0;
}

/* ---------- BSON Append ---------- */

int phprs_bson_append_null(bson_t *b, const char *key, int key_len) {
    return bson_append_null(b, key, key_len) ? 1 : 0;
}

int phprs_bson_append_bool(bson_t *b, const char *key, int key_len, int val) {
    return bson_append_bool(b, key, key_len, val != 0) ? 1 : 0;
}

int phprs_bson_append_int32(bson_t *b, const char *key, int key_len, int32_t val) {
    return bson_append_int32(b, key, key_len, val) ? 1 : 0;
}

int phprs_bson_append_int64(bson_t *b, const char *key, int key_len, int64_t val) {
    return bson_append_int64(b, key, key_len, val) ? 1 : 0;
}

int phprs_bson_append_double(bson_t *b, const char *key, int key_len, double val) {
    return bson_append_double(b, key, key_len, val) ? 1 : 0;
}

int phprs_bson_append_utf8(bson_t *b, const char *key, int key_len, const char *val, int val_len) {
    return bson_append_utf8(b, key, key_len, val, val_len) ? 1 : 0;
}

int phprs_bson_append_document(bson_t *b, const char *key, int key_len, const bson_t *doc) {
    return bson_append_document(b, key, key_len, doc) ? 1 : 0;
}

int phprs_bson_append_array(bson_t *b, const char *key, int key_len, const bson_t *arr) {
    return bson_append_array(b, key, key_len, arr) ? 1 : 0;
}

int phprs_bson_append_binary(bson_t *b, const char *key, int key_len, uint8_t subtype, const uint8_t *data, uint32_t len) {
    return bson_append_binary(b, key, key_len, (bson_subtype_t)subtype, data, len) ? 1 : 0;
}

int phprs_bson_append_oid(bson_t *b, const char *key, int key_len, const uint8_t *oid12) {
    bson_oid_t oid;
    memcpy(oid.bytes, oid12, 12);
    return bson_append_oid(b, key, key_len, &oid) ? 1 : 0;
}

int phprs_bson_append_date_time(bson_t *b, const char *key, int key_len, int64_t ms) {
    return bson_append_date_time(b, key, key_len, ms) ? 1 : 0;
}

int phprs_bson_append_decimal128(bson_t *b, const char *key, int key_len, uint64_t high, uint64_t low) {
    bson_decimal128_t dec;
    dec.high = high;
    dec.low = low;
    return bson_append_decimal128(b, key, key_len, &dec) ? 1 : 0;
}

int phprs_bson_append_regex(bson_t *b, const char *key, int key_len, const char *pattern, const char *options) {
    return bson_append_regex(b, key, key_len, pattern, options) ? 1 : 0;
}

int phprs_bson_append_timestamp(bson_t *b, const char *key, int key_len, uint32_t timestamp, uint32_t increment) {
    return bson_append_timestamp(b, key, key_len, timestamp, increment) ? 1 : 0;
}

int phprs_bson_append_code(bson_t *b, const char *key, int key_len, const char *code) {
    return bson_append_code(b, key, key_len, code) ? 1 : 0;
}

int phprs_bson_append_code_with_scope(bson_t *b, const char *key, int key_len, const char *code, const bson_t *scope) {
    return bson_append_code_with_scope(b, key, key_len, code, scope) ? 1 : 0;
}

int phprs_bson_append_minkey(bson_t *b, const char *key, int key_len) {
    return bson_append_minkey(b, key, key_len) ? 1 : 0;
}

int phprs_bson_append_maxkey(bson_t *b, const char *key, int key_len) {
    return bson_append_maxkey(b, key, key_len) ? 1 : 0;
}

/* ---------- BSON Iterator ---------- */

bson_iter_t *phprs_bson_iter_new(const bson_t *b) {
    if (!b) return NULL;
    bson_iter_t *it = (bson_iter_t *)malloc(sizeof(bson_iter_t));
    if (!it) return NULL;
    if (!bson_iter_init(it, b)) {
        free(it);
        return NULL;
    }
    return it;
}

void phprs_bson_iter_free(bson_iter_t *it) {
    free(it);
}

int phprs_bson_iter_next(bson_iter_t *it) {
    return (it && bson_iter_next(it)) ? 1 : 0;
}

int phprs_bson_iter_find(bson_iter_t *it, const char *key) {
    return (it && bson_iter_find(it, key)) ? 1 : 0;
}

const char *phprs_bson_iter_key(const bson_iter_t *it, uint32_t *out_len) {
    if (!it) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    if (out_len) {
        *out_len = bson_iter_key_len(it);
    }
    return bson_iter_key(it);
}

uint32_t phprs_bson_iter_type(const bson_iter_t *it) {
    return it ? (uint32_t)bson_iter_type(it) : 0;
}

int phprs_bson_iter_bool(const bson_iter_t *it) {
    return bson_iter_bool(it) ? 1 : 0;
}

int32_t phprs_bson_iter_int32(const bson_iter_t *it) {
    return bson_iter_int32(it);
}

int64_t phprs_bson_iter_int64(const bson_iter_t *it) {
    return bson_iter_int64(it);
}

double phprs_bson_iter_double(const bson_iter_t *it) {
    return bson_iter_double(it);
}

const char *phprs_bson_iter_utf8(const bson_iter_t *it, uint32_t *out_len) {
    return bson_iter_utf8(it, out_len);
}

void phprs_bson_iter_document(const bson_iter_t *it, uint32_t *out_len, const uint8_t **out_data) {
    bson_iter_document(it, out_len, out_data);
}

void phprs_bson_iter_array(const bson_iter_t *it, uint32_t *out_len, const uint8_t **out_data) {
    bson_iter_array(it, out_len, out_data);
}

void phprs_bson_iter_binary(const bson_iter_t *it, uint8_t *out_subtype, uint32_t *out_len, const uint8_t **out_data) {
    bson_subtype_t st = BSON_SUBTYPE_BINARY;
    bson_iter_binary(it, &st, out_len, out_data);
    if (out_subtype) *out_subtype = (uint8_t)st;
}

void phprs_bson_iter_oid(const bson_iter_t *it, uint8_t *out12) {
    const bson_oid_t *oid = bson_iter_oid(it);
    if (oid && out12) {
        memcpy(out12, oid->bytes, 12);
    }
}

int64_t phprs_bson_iter_date_time(const bson_iter_t *it) {
    return bson_iter_date_time(it);
}

int phprs_bson_iter_decimal128(const bson_iter_t *it, uint64_t *out_high, uint64_t *out_low) {
    bson_decimal128_t dec;
    if (!bson_iter_decimal128(it, &dec)) {
        return 0;
    }
    if (out_high) *out_high = dec.high;
    if (out_low) *out_low = dec.low;
    return 1;
}

const char *phprs_bson_iter_regex(const bson_iter_t *it, const char **out_options) {
    return bson_iter_regex(it, out_options);
}

void phprs_bson_iter_timestamp(const bson_iter_t *it, uint32_t *out_ts, uint32_t *out_inc) {
    bson_iter_timestamp(it, out_ts, out_inc);
}

const char *phprs_bson_iter_code(const bson_iter_t *it, uint32_t *out_len) {
    return bson_iter_code(it, out_len);
}

const char *phprs_bson_iter_codewscope(const bson_iter_t *it, uint32_t *out_code_len, uint32_t *out_scope_len, const uint8_t **out_scope_data) {
    return bson_iter_codewscope(it, out_code_len, out_scope_len, out_scope_data);
}

const char *phprs_bson_iter_symbol(const bson_iter_t *it, uint32_t *out_len) {
    return bson_iter_symbol(it, out_len);
}

/* ---------- ObjectId & Decimal128 ---------- */

void phprs_bson_oid_init(uint8_t *out12) {
    bson_oid_t oid;
    bson_oid_init(&oid, NULL);
    memcpy(out12, oid.bytes, 12);
}

int phprs_bson_oid_is_valid(const char *str, size_t len) {
    return bson_oid_is_valid(str, len) ? 1 : 0;
}

void phprs_bson_oid_init_from_string(uint8_t *out12, const char *str) {
    bson_oid_t oid;
    bson_oid_init_from_string(&oid, str);
    memcpy(out12, oid.bytes, 12);
}

void phprs_bson_oid_to_string(const uint8_t *in12, char *out25) {
    bson_oid_t oid;
    memcpy(oid.bytes, in12, 12);
    bson_oid_to_string(&oid, out25);
}

int64_t phprs_bson_oid_get_time_t(const uint8_t *in12) {
    bson_oid_t oid;
    memcpy(oid.bytes, in12, 12);
    return (int64_t)bson_oid_get_time_t(&oid);
}

int phprs_bson_decimal128_from_string(const char *str, uint64_t *out_high, uint64_t *out_low) {
    bson_decimal128_t dec;
    if (!bson_decimal128_from_string(str, &dec)) {
        return 0;
    }
    *out_high = dec.high;
    *out_low = dec.low;
    return 1;
}

void phprs_bson_decimal128_to_string(uint64_t high, uint64_t low, char *out_buf) {
    bson_decimal128_t dec;
    dec.high = high;
    dec.low = low;
    bson_decimal128_to_string(&dec, out_buf);
}

/* ---------- ReadPreference / ReadConcern / WriteConcern / ServerApi ---------- */

mongoc_read_prefs_t *phprs_read_prefs_new(uint32_t mode) {
    return mongoc_read_prefs_new((mongoc_read_mode_t)mode);
}

mongoc_read_prefs_t *phprs_read_prefs_copy(const mongoc_read_prefs_t *rp) {
    return rp ? mongoc_read_prefs_copy(rp) : NULL;
}

void phprs_read_prefs_destroy(mongoc_read_prefs_t *rp) {
    if (rp) mongoc_read_prefs_destroy(rp);
}

uint32_t phprs_read_prefs_get_mode(const mongoc_read_prefs_t *rp) {
    return (uint32_t)mongoc_read_prefs_get_mode(rp);
}

const bson_t *phprs_read_prefs_get_tags(const mongoc_read_prefs_t *rp) {
    return mongoc_read_prefs_get_tags(rp);
}

void phprs_read_prefs_set_tags(mongoc_read_prefs_t *rp, const bson_t *tags) {
    mongoc_read_prefs_set_tags(rp, tags);
}

int64_t phprs_read_prefs_get_max_staleness_seconds(const mongoc_read_prefs_t *rp) {
    return mongoc_read_prefs_get_max_staleness_seconds(rp);
}

void phprs_read_prefs_set_max_staleness_seconds(mongoc_read_prefs_t *rp, int64_t secs) {
    mongoc_read_prefs_set_max_staleness_seconds(rp, secs);
}

const bson_t *phprs_read_prefs_get_hedge(const mongoc_read_prefs_t *rp) {
    return mongoc_read_prefs_get_hedge(rp);
}

void phprs_read_prefs_set_hedge(mongoc_read_prefs_t *rp, const bson_t *hedge) {
    mongoc_read_prefs_set_hedge(rp, hedge);
}

int phprs_read_prefs_is_valid(const mongoc_read_prefs_t *rp) {
    return mongoc_read_prefs_is_valid(rp) ? 1 : 0;
}

mongoc_read_concern_t *phprs_read_concern_new(void) {
    return mongoc_read_concern_new();
}

mongoc_read_concern_t *phprs_read_concern_copy(const mongoc_read_concern_t *rc) {
    return rc ? mongoc_read_concern_copy(rc) : NULL;
}

void phprs_read_concern_destroy(mongoc_read_concern_t *rc) {
    if (rc) mongoc_read_concern_destroy(rc);
}

const char *phprs_read_concern_get_level(const mongoc_read_concern_t *rc) {
    return mongoc_read_concern_get_level(rc);
}

int phprs_read_concern_set_level(mongoc_read_concern_t *rc, const char *level) {
    return mongoc_read_concern_set_level(rc, level) ? 1 : 0;
}

int phprs_read_concern_is_default(const mongoc_read_concern_t *rc) {
    return mongoc_read_concern_is_default(rc) ? 1 : 0;
}

mongoc_write_concern_t *phprs_write_concern_new(void) {
    return mongoc_write_concern_new();
}

mongoc_write_concern_t *phprs_write_concern_copy(const mongoc_write_concern_t *wc) {
    return wc ? mongoc_write_concern_copy(wc) : NULL;
}

void phprs_write_concern_destroy(mongoc_write_concern_t *wc) {
    if (wc) mongoc_write_concern_destroy(wc);
}

int32_t phprs_write_concern_get_w(const mongoc_write_concern_t *wc) {
    return mongoc_write_concern_get_w(wc);
}

void phprs_write_concern_set_w(mongoc_write_concern_t *wc, int32_t w) {
    mongoc_write_concern_set_w(wc, w);
}

const char *phprs_write_concern_get_wtag(const mongoc_write_concern_t *wc) {
    return mongoc_write_concern_get_wtag(wc);
}

void phprs_write_concern_set_wtag(mongoc_write_concern_t *wc, const char *tag) {
    mongoc_write_concern_set_wtag(wc, tag);
}

int64_t phprs_write_concern_get_wtimeout(const mongoc_write_concern_t *wc) {
    return mongoc_write_concern_get_wtimeout_int64(wc);
}

void phprs_write_concern_set_wtimeout(mongoc_write_concern_t *wc, int64_t ms) {
    mongoc_write_concern_set_wtimeout_int64(wc, ms);
}

int phprs_write_concern_get_journal(const mongoc_write_concern_t *wc) {
    return mongoc_write_concern_get_journal(wc) ? 1 : 0;
}

int phprs_write_concern_journal_is_set(const mongoc_write_concern_t *wc) {
    return mongoc_write_concern_journal_is_set(wc) ? 1 : 0;
}

void phprs_write_concern_set_journal(mongoc_write_concern_t *wc, int j) {
    mongoc_write_concern_set_journal(wc, j != 0);
}

int phprs_write_concern_is_acknowledged(const mongoc_write_concern_t *wc) {
    return mongoc_write_concern_is_acknowledged(wc) ? 1 : 0;
}

int phprs_write_concern_is_valid(const mongoc_write_concern_t *wc) {
    return mongoc_write_concern_is_valid(wc) ? 1 : 0;
}

int phprs_write_concern_is_default(const mongoc_write_concern_t *wc) {
    return mongoc_write_concern_is_default(wc) ? 1 : 0;
}

int phprs_write_concern_append(mongoc_write_concern_t *wc, bson_t *doc) {
    return mongoc_write_concern_append(wc, doc) ? 1 : 0;
}

int phprs_read_concern_append(mongoc_read_concern_t *rc, bson_t *doc) {
    return mongoc_read_concern_append(rc, doc) ? 1 : 0;
}

mongoc_server_api_t *phprs_server_api_new(const char *version, int has_strict, int strict, int has_dep, int dep, phprs_bson_error_t *err) {
    mongoc_server_api_version_t ver;
    if (!mongoc_server_api_version_from_string(version, &ver)) {
        if (err) {
            err->domain = MONGOC_ERROR_CLIENT;
            err->code = MONGOC_ERROR_CLIENT_API_FROM_POOL;
            snprintf(err->message, sizeof(err->message), "Unsupported server API version: %s", version ? version : "");
        }
        return NULL;
    }
    mongoc_server_api_t *api = mongoc_server_api_new(ver);
    if (!api) return NULL;
    if (has_strict) mongoc_server_api_strict(api, strict != 0);
    if (has_dep) mongoc_server_api_deprecation_errors(api, dep != 0);
    return api;
}

mongoc_server_api_t *phprs_server_api_copy(const mongoc_server_api_t *api) {
    return api ? mongoc_server_api_copy(api) : NULL;
}

void phprs_server_api_destroy(mongoc_server_api_t *api) {
    if (api) mongoc_server_api_destroy(api);
}

const char *phprs_server_api_get_version(const mongoc_server_api_t *api) {
    return mongoc_server_api_version_to_string(mongoc_server_api_get_version(api));
}

/* ---------- URI & Client ---------- */

mongoc_uri_t *phprs_uri_new(const char *uri_str, phprs_bson_error_t *err) {
    bson_error_t berr;
    mongoc_uri_t *uri = mongoc_uri_new_with_error(uri_str, &berr);
    if (!uri) copy_error(&berr, err);
    return uri;
}

void phprs_uri_destroy(mongoc_uri_t *uri) {
    if (uri) mongoc_uri_destroy(uri);
}

const char *phprs_uri_get_string(const mongoc_uri_t *uri) {
    return uri ? mongoc_uri_get_string(uri) : NULL;
}

int phprs_uri_set_option_as_int32(mongoc_uri_t *uri, const char *opt, int32_t val) {
    return mongoc_uri_set_option_as_int32(uri, opt, val) ? 1 : 0;
}

int phprs_uri_set_option_as_int64(mongoc_uri_t *uri, const char *opt, int64_t val) {
    return mongoc_uri_set_option_as_int64(uri, opt, val) ? 1 : 0;
}

int phprs_uri_set_option_as_bool(mongoc_uri_t *uri, const char *opt, int val) {
    return mongoc_uri_set_option_as_bool(uri, opt, val != 0) ? 1 : 0;
}

int phprs_uri_set_option_as_utf8(mongoc_uri_t *uri, const char *opt, const char *val) {
    return mongoc_uri_set_option_as_utf8(uri, opt, val) ? 1 : 0;
}

int phprs_uri_set_username(mongoc_uri_t *uri, const char *val) {
    return mongoc_uri_set_username(uri, val) ? 1 : 0;
}

int phprs_uri_set_password(mongoc_uri_t *uri, const char *val) {
    return mongoc_uri_set_password(uri, val) ? 1 : 0;
}

int phprs_uri_set_auth_source(mongoc_uri_t *uri, const char *val) {
    return mongoc_uri_set_auth_source(uri, val) ? 1 : 0;
}

int phprs_uri_set_auth_mechanism(mongoc_uri_t *uri, const char *val) {
    return mongoc_uri_set_auth_mechanism(uri, val) ? 1 : 0;
}

int phprs_uri_set_compressors(mongoc_uri_t *uri, const char *val) {
    return mongoc_uri_set_compressors(uri, val) ? 1 : 0;
}

int phprs_uri_set_appname(mongoc_uri_t *uri, const char *val) {
    return mongoc_uri_set_appname(uri, val) ? 1 : 0;
}

void phprs_uri_set_read_prefs(mongoc_uri_t *uri, const mongoc_read_prefs_t *rp) {
    mongoc_uri_set_read_prefs_t(uri, rp);
}

void phprs_uri_set_read_concern(mongoc_uri_t *uri, const mongoc_read_concern_t *rc) {
    mongoc_uri_set_read_concern(uri, rc);
}

void phprs_uri_set_write_concern(mongoc_uri_t *uri, const mongoc_write_concern_t *wc) {
    mongoc_uri_set_write_concern(uri, wc);
}

mongoc_client_t *phprs_client_new_from_uri(const mongoc_uri_t *uri, phprs_bson_error_t *err) {
    bson_error_t berr;
    mongoc_client_t *c = mongoc_client_new_from_uri_with_error(uri, &berr);
    if (!c) copy_error(&berr, err);
    return c;
}

void phprs_client_destroy(mongoc_client_t *client) {
    if (client) mongoc_client_destroy(client);
}

int phprs_client_set_server_api(mongoc_client_t *client, const mongoc_server_api_t *api, phprs_bson_error_t *err) {
    bson_error_t berr;
    if (!mongoc_client_set_server_api(client, api, &berr)) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

void phprs_client_set_ssl_opts(
    mongoc_client_t *client,
    const char *pem_file,
    const char *pem_pwd,
    const char *ca_file,
    const char *ca_dir,
    const char *crl_file,
    int weak_cert_validation,
    int allow_invalid_hostname
) {
#ifdef MONGOC_ENABLE_SSL
    mongoc_ssl_opt_t opts = {0};
    opts.pem_file = pem_file;
    opts.pem_pwd = pem_pwd;
    opts.ca_file = ca_file;
    opts.ca_dir = ca_dir;
    opts.crl_file = crl_file;
    opts.weak_cert_validation = weak_cert_validation != 0;
    opts.allow_invalid_hostname = allow_invalid_hostname != 0;
    mongoc_client_set_ssl_opts(client, &opts);
#else
    (void)client; (void)pem_file; (void)pem_pwd; (void)ca_file;
    (void)ca_dir; (void)crl_file; (void)weak_cert_validation; (void)allow_invalid_hostname;
#endif
}

const mongoc_read_prefs_t *phprs_client_get_read_prefs(const mongoc_client_t *client) {
    return mongoc_client_get_read_prefs(client);
}

const mongoc_read_concern_t *phprs_client_get_read_concern(const mongoc_client_t *client) {
    return mongoc_client_get_read_concern(client);
}

const mongoc_write_concern_t *phprs_client_get_write_concern(const mongoc_client_t *client) {
    return mongoc_client_get_write_concern(client);
}

/* ---------- Server Selection & Descriptions ---------- */

mongoc_server_description_t *phprs_client_select_server(
    mongoc_client_t *client,
    int for_writes,
    const mongoc_read_prefs_t *prefs,
    phprs_bson_error_t *err
) {
    bson_error_t berr;
    mongoc_server_description_t *sd = mongoc_client_select_server(client, for_writes != 0, prefs, &berr);
    if (!sd) copy_error(&berr, err);
    return sd;
}

mongoc_server_description_t *phprs_client_get_server_description(mongoc_client_t *client, uint32_t server_id) {
    return mongoc_client_get_server_description(client, server_id);
}

mongoc_server_description_t **phprs_client_get_server_descriptions(const mongoc_client_t *client, size_t *out_n) {
    return mongoc_client_get_server_descriptions(client, out_n);
}

void phprs_server_descriptions_destroy_all(mongoc_server_description_t **sds, size_t n) {
    if (sds) mongoc_server_descriptions_destroy_all(sds, n);
}

void phprs_server_description_destroy(mongoc_server_description_t *sd) {
    if (sd) mongoc_server_description_destroy(sd);
}

mongoc_server_description_t *phprs_server_description_copy(const mongoc_server_description_t *sd) {
    return sd ? mongoc_server_description_new_copy(sd) : NULL;
}

uint32_t phprs_server_description_id(const mongoc_server_description_t *sd) {
    return mongoc_server_description_id(sd);
}

const char *phprs_server_description_host(const mongoc_server_description_t *sd) {
    const mongoc_host_list_t *h = mongoc_server_description_host(sd);
    return h ? h->host : "";
}

uint16_t phprs_server_description_port(const mongoc_server_description_t *sd) {
    const mongoc_host_list_t *h = mongoc_server_description_host(sd);
    return h ? h->port : 0;
}

const char *phprs_server_description_type(const mongoc_server_description_t *sd) {
    return mongoc_server_description_type(sd);
}

int64_t phprs_server_description_round_trip_time(const mongoc_server_description_t *sd) {
    return mongoc_server_description_round_trip_time(sd);
}

const bson_t *phprs_server_description_hello_response(const mongoc_server_description_t *sd) {
    return mongoc_server_description_hello_response(sd);
}

/* ---------- Commands & Cursors ---------- */

int phprs_client_command_with_opts(
    mongoc_client_t *client,
    const char *db_name,
    const bson_t *command,
    const mongoc_read_prefs_t *read_prefs,
    const bson_t *opts,
    bson_t **out_reply,
    phprs_bson_error_t *err,
    int mode /* 0=generic, 1=read, 2=write, 3=read_write */
) {
    bson_error_t berr;
    bson_t *reply = bson_new();
    bool ok = false;
    switch (mode) {
        case 1:
            ok = mongoc_client_read_command_with_opts(client, db_name, command, read_prefs, opts, reply, &berr);
            break;
        case 2:
            ok = mongoc_client_write_command_with_opts(client, db_name, command, opts, reply, &berr);
            break;
        case 3:
            ok = mongoc_client_read_write_command_with_opts(client, db_name, command, read_prefs, opts, reply, &berr);
            break;
        default:
            ok = mongoc_client_command_with_opts(client, db_name, command, read_prefs, opts, reply, &berr);
            break;
    }
    if (out_reply) {
        *out_reply = reply;
    } else {
        bson_destroy(reply);
    }
    if (!ok) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

mongoc_cursor_t *phprs_cursor_new_from_command_reply_with_opts(
    mongoc_client_t *client,
    bson_t *reply_owned,
    const bson_t *opts
) {
    /* Note: libmongoc takes ownership of reply_owned */
    return mongoc_cursor_new_from_command_reply_with_opts(client, reply_owned, opts);
}

mongoc_cursor_t *phprs_collection_find_with_opts(
    mongoc_client_t *client,
    const char *db_name,
    const char *coll_name,
    const bson_t *filter,
    const bson_t *opts,
    const mongoc_read_prefs_t *read_prefs
) {
    mongoc_collection_t *coll = mongoc_client_get_collection(client, db_name, coll_name);
    if (!coll) return NULL;
    mongoc_cursor_t *cursor = mongoc_collection_find_with_opts(coll, filter, opts, read_prefs);
    mongoc_collection_destroy(coll);
    return cursor;
}

int phprs_cursor_next(mongoc_cursor_t *cursor, const bson_t **out_doc) {
    return mongoc_cursor_next(cursor, out_doc) ? 1 : 0;
}

int phprs_cursor_error_document(mongoc_cursor_t *cursor, phprs_bson_error_t *err, const bson_t **out_reply) {
    bson_error_t berr;
    bool has_err = mongoc_cursor_error_document(cursor, &berr, out_reply);
    if (has_err) {
        copy_error(&berr, err);
        return 1;
    }
    return 0;
}

int phprs_cursor_more(mongoc_cursor_t *cursor) {
    return mongoc_cursor_more(cursor) ? 1 : 0;
}

int64_t phprs_cursor_get_id(const mongoc_cursor_t *cursor) {
    return mongoc_cursor_get_id(cursor);
}

uint32_t phprs_cursor_get_server_id(const mongoc_cursor_t *cursor) {
#if MONGOC_CHECK_VERSION(2, 0, 0)
    return mongoc_cursor_get_server_id(cursor);
#else
    return mongoc_cursor_get_hint(cursor);
#endif
}

void phprs_cursor_set_max_await_time_ms(mongoc_cursor_t *cursor, uint32_t ms) {
    mongoc_cursor_set_max_await_time_ms(cursor, ms);
}

void phprs_cursor_destroy(mongoc_cursor_t *cursor) {
    if (cursor) mongoc_cursor_destroy(cursor);
}

/* ---------- BulkWrite ---------- */

mongoc_bulk_operation_t *phprs_bulk_new(
    mongoc_client_t *client,
    const char *db_name,
    const char *coll_name,
    const bson_t *opts
) {
    mongoc_collection_t *coll = mongoc_client_get_collection(client, db_name, coll_name);
    if (!coll) return NULL;
    mongoc_bulk_operation_t *bulk = mongoc_collection_create_bulk_operation_with_opts(coll, opts);
    mongoc_collection_destroy(coll);
    return bulk;
}

int phprs_bulk_insert_with_opts(mongoc_bulk_operation_t *bulk, const bson_t *doc, const bson_t *opts, phprs_bson_error_t *err) {
    bson_error_t berr;
    if (!mongoc_bulk_operation_insert_with_opts(bulk, doc, opts, &berr)) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

int phprs_bulk_update_one_with_opts(mongoc_bulk_operation_t *bulk, const bson_t *selector, const bson_t *update, const bson_t *opts, phprs_bson_error_t *err) {
    bson_error_t berr;
    if (!mongoc_bulk_operation_update_one_with_opts(bulk, selector, update, opts, &berr)) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

int phprs_bulk_update_many_with_opts(mongoc_bulk_operation_t *bulk, const bson_t *selector, const bson_t *update, const bson_t *opts, phprs_bson_error_t *err) {
    bson_error_t berr;
    if (!mongoc_bulk_operation_update_many_with_opts(bulk, selector, update, opts, &berr)) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

int phprs_bulk_replace_one_with_opts(mongoc_bulk_operation_t *bulk, const bson_t *selector, const bson_t *replacement, const bson_t *opts, phprs_bson_error_t *err) {
    bson_error_t berr;
    if (!mongoc_bulk_operation_replace_one_with_opts(bulk, selector, replacement, opts, &berr)) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

int phprs_bulk_remove_one_with_opts(mongoc_bulk_operation_t *bulk, const bson_t *selector, const bson_t *opts, phprs_bson_error_t *err) {
    bson_error_t berr;
    if (!mongoc_bulk_operation_remove_one_with_opts(bulk, selector, opts, &berr)) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

int phprs_bulk_remove_many_with_opts(mongoc_bulk_operation_t *bulk, const bson_t *selector, const bson_t *opts, phprs_bson_error_t *err) {
    bson_error_t berr;
    if (!mongoc_bulk_operation_remove_many_with_opts(bulk, selector, opts, &berr)) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

void phprs_bulk_set_bypass_document_validation(mongoc_bulk_operation_t *bulk, int bypass) {
    mongoc_bulk_operation_set_bypass_document_validation(bulk, bypass != 0);
}

void phprs_bulk_set_server_id(mongoc_bulk_operation_t *bulk, uint32_t server_id) {
#if MONGOC_CHECK_VERSION(2, 0, 0)
    mongoc_bulk_operation_set_server_id(bulk, server_id);
#else
    mongoc_bulk_operation_set_hint(bulk, server_id);
#endif
}

void phprs_bulk_set_let(mongoc_bulk_operation_t *bulk, const bson_t *let_doc) {
    mongoc_bulk_operation_set_let(bulk, let_doc);
}

void phprs_bulk_set_client_session(mongoc_bulk_operation_t *bulk, mongoc_client_session_t *session) {
    mongoc_bulk_operation_set_client_session(bulk, session);
}

uint32_t phprs_bulk_execute(mongoc_bulk_operation_t *bulk, bson_t **out_reply, phprs_bson_error_t *err) {
    bson_error_t berr;
    bson_t *reply = bson_new();
    uint32_t server_id = mongoc_bulk_operation_execute(bulk, reply, &berr);
    if (out_reply) {
        *out_reply = reply;
    } else {
        bson_destroy(reply);
    }
    if (server_id == 0) {
        copy_error(&berr, err);
    }
    return server_id;
}

void phprs_bulk_destroy(mongoc_bulk_operation_t *bulk) {
    if (bulk) mongoc_bulk_operation_destroy(bulk);
}

/* ---------- Sessions & Transactions ---------- */

mongoc_client_session_t *phprs_client_start_session(
    mongoc_client_t *client,
    int has_causal,
    int causal,
    int has_snapshot,
    int snapshot,
    const mongoc_read_concern_t *tx_rc,
    const mongoc_write_concern_t *tx_wc,
    const mongoc_read_prefs_t *tx_rp,
    int64_t tx_max_commit_time_ms,
    phprs_bson_error_t *err
) {
    mongoc_session_opt_t *opts = mongoc_session_opts_new();
    if (has_causal) {
        mongoc_session_opts_set_causal_consistency(opts, causal != 0);
    }
    if (has_snapshot) {
        mongoc_session_opts_set_snapshot(opts, snapshot != 0);
    }
    if (tx_rc || tx_wc || tx_rp || tx_max_commit_time_ms > 0) {
        mongoc_transaction_opt_t *topts = mongoc_transaction_opts_new();
        if (tx_rc) mongoc_transaction_opts_set_read_concern(topts, tx_rc);
        if (tx_wc) mongoc_transaction_opts_set_write_concern(topts, tx_wc);
        if (tx_rp) mongoc_transaction_opts_set_read_prefs(topts, tx_rp);
        if (tx_max_commit_time_ms > 0) {
            mongoc_transaction_opts_set_max_commit_time_ms(topts, tx_max_commit_time_ms);
        }
        mongoc_session_opts_set_default_transaction_opts(opts, topts);
        mongoc_transaction_opts_destroy(topts);
    }
    bson_error_t berr;
    mongoc_client_session_t *s = mongoc_client_start_session(client, opts, &berr);
    mongoc_session_opts_destroy(opts);
    if (!s) copy_error(&berr, err);
    return s;
}

void phprs_session_destroy(mongoc_client_session_t *s) {
    if (s) mongoc_client_session_destroy(s);
}

int phprs_session_append(const mongoc_client_session_t *s, bson_t *opts, phprs_bson_error_t *err) {
    bson_error_t berr;
    if (!mongoc_client_session_append(s, opts, &berr)) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

int phprs_session_start_transaction(
    mongoc_client_session_t *s,
    const mongoc_read_concern_t *rc,
    const mongoc_write_concern_t *wc,
    const mongoc_read_prefs_t *rp,
    int64_t max_commit_time_ms,
    phprs_bson_error_t *err
) {
    mongoc_transaction_opt_t *topts = NULL;
    if (rc || wc || rp || max_commit_time_ms > 0) {
        topts = mongoc_transaction_opts_new();
        if (rc) mongoc_transaction_opts_set_read_concern(topts, rc);
        if (wc) mongoc_transaction_opts_set_write_concern(topts, wc);
        if (rp) mongoc_transaction_opts_set_read_prefs(topts, rp);
        if (max_commit_time_ms > 0) {
            mongoc_transaction_opts_set_max_commit_time_ms(topts, max_commit_time_ms);
        }
    }
    bson_error_t berr;
    bool ok = mongoc_client_session_start_transaction(s, topts, &berr);
    if (topts) mongoc_transaction_opts_destroy(topts);
    if (!ok) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

int phprs_session_commit_transaction(mongoc_client_session_t *s, bson_t **out_reply, phprs_bson_error_t *err) {
    bson_error_t berr;
    bson_t *reply = bson_new();
    bool ok = mongoc_client_session_commit_transaction(s, reply, &berr);
    if (out_reply) {
        *out_reply = reply;
    } else {
        bson_destroy(reply);
    }
    if (!ok) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

int phprs_session_abort_transaction(mongoc_client_session_t *s, phprs_bson_error_t *err) {
    bson_error_t berr;
    if (!mongoc_client_session_abort_transaction(s, &berr)) {
        copy_error(&berr, err);
        return 0;
    }
    return 1;
}

const bson_t *phprs_session_get_lsid(const mongoc_client_session_t *s) {
    return mongoc_client_session_get_lsid(s);
}

const bson_t *phprs_session_get_cluster_time(const mongoc_client_session_t *s) {
    return mongoc_client_session_get_cluster_time(s);
}

void phprs_session_advance_cluster_time(mongoc_client_session_t *s, const bson_t *ct) {
    mongoc_client_session_advance_cluster_time(s, ct);
}

void phprs_session_get_operation_time(const mongoc_client_session_t *s, uint32_t *ts, uint32_t *inc) {
    mongoc_client_session_get_operation_time(s, ts, inc);
}

void phprs_session_advance_operation_time(mongoc_client_session_t *s, uint32_t ts, uint32_t inc) {
    mongoc_client_session_advance_operation_time(s, ts, inc);
}

int phprs_session_in_transaction(const mongoc_client_session_t *s) {
    return mongoc_client_session_in_transaction(s) ? 1 : 0;
}

uint32_t phprs_session_get_transaction_state(const mongoc_client_session_t *s) {
    return (uint32_t)mongoc_client_session_get_transaction_state(s);
}

int phprs_session_get_dirty(mongoc_client_session_t *s) {
    return mongoc_client_session_get_dirty(s) ? 1 : 0;
}

uint32_t phprs_session_get_server_id(const mongoc_client_session_t *s) {
    return mongoc_client_session_get_server_id(s);
}

/* ---------- APM / SDAM Callbacks ---------- */

typedef void (*phprs_cmd_started_cb)(
    void *ctx,
    const bson_t *cmd,
    const char *db_name,
    const char *cmd_name,
    int64_t request_id,
    int64_t operation_id,
    uint32_t server_id,
    const char *host,
    uint16_t port
);

typedef void (*phprs_cmd_succeeded_cb)(
    void *ctx,
    const bson_t *reply,
    const char *cmd_name,
    int64_t duration_us,
    int64_t request_id,
    int64_t operation_id,
    uint32_t server_id,
    const char *host,
    uint16_t port
);

typedef void (*phprs_cmd_failed_cb)(
    void *ctx,
    const bson_t *reply,
    const char *cmd_name,
    int64_t duration_us,
    int64_t request_id,
    int64_t operation_id,
    uint32_t server_id,
    const char *host,
    uint16_t port,
    uint32_t err_domain,
    uint32_t err_code,
    const char *err_msg
);

typedef struct {
    void *user_ctx;
    phprs_cmd_started_cb on_started;
    phprs_cmd_succeeded_cb on_succeeded;
    phprs_cmd_failed_cb on_failed;
} phprs_apm_ctx_t;

static void tramp_cmd_started(const mongoc_apm_command_started_t *ev) {
    phprs_apm_ctx_t *ctx = (phprs_apm_ctx_t *)mongoc_apm_command_started_get_context(ev);
    if (!ctx || !ctx->on_started) return;
    const mongoc_host_list_t *h = mongoc_apm_command_started_get_host(ev);
    ctx->on_started(
        ctx->user_ctx,
        mongoc_apm_command_started_get_command(ev),
        mongoc_apm_command_started_get_database_name(ev),
        mongoc_apm_command_started_get_command_name(ev),
        mongoc_apm_command_started_get_request_id(ev),
        mongoc_apm_command_started_get_operation_id(ev),
        mongoc_apm_command_started_get_server_id(ev),
        h ? h->host : "",
        h ? h->port : 0
    );
}

static void tramp_cmd_succeeded(const mongoc_apm_command_succeeded_t *ev) {
    phprs_apm_ctx_t *ctx = (phprs_apm_ctx_t *)mongoc_apm_command_succeeded_get_context(ev);
    if (!ctx || !ctx->on_succeeded) return;
    const mongoc_host_list_t *h = mongoc_apm_command_succeeded_get_host(ev);
    ctx->on_succeeded(
        ctx->user_ctx,
        mongoc_apm_command_succeeded_get_reply(ev),
        mongoc_apm_command_succeeded_get_command_name(ev),
        mongoc_apm_command_succeeded_get_duration(ev),
        mongoc_apm_command_succeeded_get_request_id(ev),
        mongoc_apm_command_succeeded_get_operation_id(ev),
        mongoc_apm_command_succeeded_get_server_id(ev),
        h ? h->host : "",
        h ? h->port : 0
    );
}

static void tramp_cmd_failed(const mongoc_apm_command_failed_t *ev) {
    phprs_apm_ctx_t *ctx = (phprs_apm_ctx_t *)mongoc_apm_command_failed_get_context(ev);
    if (!ctx || !ctx->on_failed) return;
    const mongoc_host_list_t *h = mongoc_apm_command_failed_get_host(ev);
    bson_error_t berr;
    mongoc_apm_command_failed_get_error(ev, &berr);
    ctx->on_failed(
        ctx->user_ctx,
        mongoc_apm_command_failed_get_reply(ev),
        mongoc_apm_command_failed_get_command_name(ev),
        mongoc_apm_command_failed_get_duration(ev),
        mongoc_apm_command_failed_get_request_id(ev),
        mongoc_apm_command_failed_get_operation_id(ev),
        mongoc_apm_command_failed_get_server_id(ev),
        h ? h->host : "",
        h ? h->port : 0,
        berr.domain,
        berr.code,
        berr.message
    );
}

phprs_apm_ctx_t *phprs_client_set_apm_callbacks(
    mongoc_client_t *client,
    void *user_ctx,
    phprs_cmd_started_cb on_started,
    phprs_cmd_succeeded_cb on_succeeded,
    phprs_cmd_failed_cb on_failed
) {
    phprs_apm_ctx_t *ctx = (phprs_apm_ctx_t *)calloc(1, sizeof(phprs_apm_ctx_t));
    if (!ctx) return NULL;
    ctx->user_ctx = user_ctx;
    ctx->on_started = on_started;
    ctx->on_succeeded = on_succeeded;
    ctx->on_failed = on_failed;
    mongoc_apm_callbacks_t *cbs = mongoc_apm_callbacks_new();
    mongoc_apm_set_command_started_cb(cbs, tramp_cmd_started);
    mongoc_apm_set_command_succeeded_cb(cbs, tramp_cmd_succeeded);
    mongoc_apm_set_command_failed_cb(cbs, tramp_cmd_failed);
    mongoc_client_set_apm_callbacks(client, cbs, ctx);
    mongoc_apm_callbacks_destroy(cbs);
    return ctx;
}

void phprs_apm_ctx_free(phprs_apm_ctx_t *ctx) {
    free(ctx);
}

/*
 * Error classification using the exact linked libmongoc enum constants.
 * Returns:
 *   1 = ExecutionTimeoutException
 *   2 = AuthenticationException
 *   3 = ConnectionTimeoutException
 *   4 = ConnectionException
 *   5 = CommandException
 *   6 = ServerException
 *   7 = WriteException
 *   0 = RuntimeException
 */
int phprs_classify_error(uint32_t domain, uint32_t code, int has_reply) {
    if (code == 50) {
        return 1;
    }
    if (domain == MONGOC_ERROR_CLIENT && code == MONGOC_ERROR_CLIENT_AUTHENTICATE) {
        return 2;
    }
    if (domain == MONGOC_ERROR_SERVER_SELECTION) {
        return 3;
    }
    if (domain == MONGOC_ERROR_STREAM) {
        if (code == MONGOC_ERROR_STREAM_CONNECT || code == MONGOC_ERROR_STREAM_SOCKET) {
            return 3;
        }
        return 4;
    }
    if (domain == MONGOC_ERROR_PROTOCOL) {
        return 4;
    }
    if (domain == MONGOC_ERROR_COMMAND || domain == MONGOC_ERROR_SERVER || domain == MONGOC_ERROR_QUERY) {
        return has_reply ? 5 : 6;
    }
    if (domain == MONGOC_ERROR_WRITE_CONCERN) {
        return 7;
    }
    return 0;
}
