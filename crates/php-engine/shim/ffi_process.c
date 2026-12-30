#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* Process ABI symbols the reference binary exports for FFI::cdef(). */

static size_t (*php_rs_output)(const char *, size_t);

size_t php_rs_zend_write_default(const char *str, size_t len) {
    if (php_rs_output && str) {
        return php_rs_output(str, len);
    }
    return len;
}

size_t (*zend_write)(const char *, size_t) = php_rs_zend_write_default;

void php_rs_ffi_set_output(size_t (*fn)(const char *, size_t)) {
    php_rs_output = fn;
}

static size_t php_rs_printf_impl(const char *format, ...) {
    char buffer[8192];
    va_list args;
    va_start(args, format);
    int length = vsnprintf(buffer, sizeof(buffer), format ? format : "", args);
    va_end(args);
    if (length < 0) {
        return 0;
    }
    size_t written = (size_t)length;
    if (written >= sizeof(buffer)) {
        written = sizeof(buffer) - 1;
    }
    if (zend_write) {
        zend_write(buffer, written);
    }
    return (size_t)length;
}

size_t (*zend_printf)(const char *, ...) = php_rs_printf_impl;

const char *get_zend_version(void) {
    return "php-rs " PHPRS_VERSION "\n";
}

/* The high bit keeps the string hash nonzero. */
static uint64_t php_rs_hash_term(int64_t term) {
    return (uint64_t)term;
}

unsigned long long zend_hash_func(const char *str, size_t len) {
    uint64_t hash = 5381ULL;
    const unsigned char *bytes = (const unsigned char *)str;
    while (len >= 8) {
        uint64_t chunk;
        memcpy(&chunk, bytes, sizeof(chunk));
        hash = hash * 33ULL * 33 * 33 * 33
            + ((chunk >> 0) & 0xff) * 33ULL * 33 * 33
            + ((chunk >> 8) & 0xff) * 33ULL * 33
            + ((chunk >> 16) & 0xff) * 33ULL
            + ((chunk >> 24) & 0xff);
        hash = hash * 33ULL * 33 * 33 * 33
            + ((chunk >> 32) & 0xff) * 33ULL * 33 * 33
            + ((chunk >> 40) & 0xff) * 33ULL * 33
            + ((chunk >> 48) & 0xff) * 33ULL
            + ((chunk >> 56) & 0xff);
        bytes += 8;
        len -= 8;
    }
    if (len >= 4) {
        hash = hash * 1185921ULL
            + php_rs_hash_term((int64_t)(signed char)bytes[0] * 35937)
            + php_rs_hash_term((int64_t)(signed char)bytes[1] * 1089)
            + php_rs_hash_term((int64_t)(signed char)bytes[2] * 33)
            + php_rs_hash_term((signed char)bytes[3]);
        bytes += 4;
        len -= 4;
    }
    if (len >= 2) {
        if (len > 2) {
            hash = hash * 35937ULL
                + php_rs_hash_term((int64_t)(signed char)bytes[0] * 1089)
                + php_rs_hash_term((int64_t)(signed char)bytes[1] * 33)
                + php_rs_hash_term((signed char)bytes[2]);
        } else {
            hash = hash * 1089ULL
                + php_rs_hash_term((int64_t)(signed char)bytes[0] * 33)
                + php_rs_hash_term((signed char)bytes[1]);
        }
    } else if (len != 0) {
        hash = hash * 33ULL + php_rs_hash_term((signed char)bytes[0]);
    }
    return hash | 0x8000000000000000ULL;
}

void zend_str_tolower(char *str, size_t length) {
    if (!str) {
        return;
    }
    for (size_t i = 0; i < length; i++) {
        unsigned char byte = (unsigned char)str[i];
        if (byte >= 'A' && byte <= 'Z') {
            str[i] = (char)(byte + ('a' - 'A'));
        }
    }
}
