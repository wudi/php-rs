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
