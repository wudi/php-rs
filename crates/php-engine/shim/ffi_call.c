#if defined(__APPLE__)
#include <ffi/ffi.h>
#else
#include <ffi.h>
#endif
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* Type IDs mirror the scalar kinds in ffi_types.rs, with 15 for pointers. */
static ffi_type *php_rs_ffi_type(unsigned char kind) {
    switch (kind) {
        case 0: return &ffi_type_void;
        case 1: return &ffi_type_float;
        case 2: return &ffi_type_double;
        case 4: case 13: return &ffi_type_uint8;
        case 5: return &ffi_type_sint8;
        case 6: return &ffi_type_uint16;
        case 7: return &ffi_type_sint16;
        case 8: return &ffi_type_uint32;
        case 9: return &ffi_type_sint32;
        case 10: return &ffi_type_uint64;
        case 11: return &ffi_type_sint64;
        case 14: return &ffi_type_schar;
        case 15: return &ffi_type_pointer;
        default: return NULL;
    }
}

ffi_type *php_rs_ffi_scalar_type(unsigned char kind) {
    return php_rs_ffi_type(kind);
}

unsigned short php_rs_ffi_struct_kind(void) {
    return FFI_TYPE_STRUCT;
}

int php_rs_ffi_default_abi(void) {
    return FFI_DEFAULT_ABI;
}

int php_rs_ffi_call(void *function, unsigned char returns, unsigned int fixed,
    unsigned int count, int variadic, const unsigned char *kinds,
    void **arguments, void *result) {
    ffi_cif interface;
    ffi_type *return_type = php_rs_ffi_type(returns);
    if (!return_type) {
        return FFI_BAD_TYPEDEF;
    }
    ffi_type **types = count ? calloc(count, sizeof(*types)) : NULL;
    if (count && !types) {
        return -1;
    }
    for (unsigned int i = 0; i < count; i++) {
        types[i] = php_rs_ffi_type(kinds[i]);
        if (!types[i] || types[i] == &ffi_type_void) {
            free(types);
            return FFI_BAD_TYPEDEF;
        }
    }
    ffi_status status = variadic
        ? ffi_prep_cif_var(&interface, FFI_DEFAULT_ABI, fixed, count, return_type, types)
        : ffi_prep_cif(&interface, FFI_DEFAULT_ABI, count, return_type, types);
    if (status == FFI_OK) {
        ffi_call(&interface, FFI_FN(function), result, arguments);
    }
    free(types);
    return status;
}

int php_rs_ffi_call_typed(void *function, ffi_type *returns, unsigned int fixed,
    unsigned int count, int variadic, ffi_type **types, void **arguments,
    void *result) {
    ffi_cif interface;
    if (!returns) {
        return FFI_BAD_TYPEDEF;
    }
    ffi_status status = variadic
        ? ffi_prep_cif_var(&interface, FFI_DEFAULT_ABI, fixed, count, returns, types)
        : ffi_prep_cif(&interface, FFI_DEFAULT_ABI, count, returns, types);
    if (status == FFI_OK) {
        ffi_call(&interface, FFI_FN(function), result, arguments);
    }
    return status;
}

typedef void (*php_rs_ffi_tramp)(void *data, void *ret, void **args);

struct php_rs_closure {
    ffi_closure *closure;
    ffi_cif cif;
    ffi_type **args;
    php_rs_ffi_tramp tramp;
    void *data;
};

static void php_rs_closure_entry(ffi_cif *cif, void *ret, void **args, void *user) {
    struct php_rs_closure *closure = user;
    (void)cif;
    closure->tramp(closure->data, ret, args);
}

/* 0 ok, 1 CIF, 2 closure, 3 allocation. */
int php_rs_ffi_closure_new(php_rs_ffi_tramp tramp, void *data, ffi_type *returns,
    unsigned int count, ffi_type **types, void **handle_out, void **code_out) {
    void *code = NULL;
    ffi_closure *allocated = ffi_closure_alloc(sizeof(ffi_closure), &code);
    if (!allocated || !code) {
        return 3;
    }
    struct php_rs_closure *handle = calloc(1, sizeof(*handle));
    if (!handle) {
        ffi_closure_free(allocated);
        return 3;
    }
    handle->closure = allocated;
    handle->tramp = tramp;
    handle->data = data;
    if (count) {
        handle->args = calloc(count, sizeof(*handle->args));
        if (!handle->args) {
            free(handle);
            ffi_closure_free(allocated);
            return 3;
        }
        memcpy(handle->args, types, count * sizeof(*handle->args));
    }
    if (ffi_prep_cif(&handle->cif, FFI_DEFAULT_ABI, count, returns, handle->args) != FFI_OK) {
        free(handle->args);
        free(handle);
        ffi_closure_free(allocated);
        return 1;
    }
    if (ffi_prep_closure_loc(allocated, &handle->cif, php_rs_closure_entry, handle, code) != FFI_OK) {
        free(handle->args);
        free(handle);
        ffi_closure_free(allocated);
        return 2;
    }
    *handle_out = handle;
    *code_out = code;
    return 0;
}

void php_rs_ffi_closure_free(void *handle_ptr) {
    struct php_rs_closure *handle = handle_ptr;
    if (!handle) {
        return;
    }
    ffi_closure_free(handle->closure);
    free(handle->args);
    free(handle);
}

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

static size_t php_rs_zend_printf_impl(const char *format, ...) {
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

size_t (*zend_printf)(const char *, ...) = php_rs_zend_printf_impl;

static const char php_rs_zend_version[] =
    "Zend Engine v4.5.14-dev, Copyright (c) Zend Technologies\n"
    "    with Zend OPcache v8.5.14-dev, Copyright (c), by Zend Technologies\n";

const char *get_zend_version(void) {
    return php_rs_zend_version;
}

/* zend_inline_hash_func, including the high bit that keeps the hash non-zero. */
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
