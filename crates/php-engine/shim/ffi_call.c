#if defined(__APPLE__)
#include <ffi/ffi.h>
#else
#include <ffi.h>
#endif
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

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
