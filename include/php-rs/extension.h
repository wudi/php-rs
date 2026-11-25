#ifndef PHP_RS_EXTENSION_H
#define PHP_RS_EXTENSION_H
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
#if defined(__GNUC__) || defined(__clang__)
#define PHPRS_EXPORT __attribute__((visibility("default")))
#else
#define PHPRS_EXPORT
#endif
#define PHPRS_ABI_VERSION 1u
#define PHPRS_THREAD_SAFE UINT64_C(1)
#define PHPRS_BYTES(s) { (const uint8_t *)(s), sizeof(s) - 1 }
typedef uint64_t phprs_env;
typedef uint64_t phprs_value;
typedef uint64_t phprs_ref;
typedef uint32_t phprs_status;
typedef struct { const uint8_t *data; size_t len; } phprs_bytes;
enum { PHPRS_OK=0, PHPRS_INVALID_CONTEXT=1, PHPRS_INVALID_HANDLE=2,
       PHPRS_INVALID_ARGUMENT=3, PHPRS_TYPE_ERROR=4, PHPRS_EXCEPTION=5,
       PHPRS_NOT_FOUND=6, PHPRS_WRONG_PHASE=7, PHPRS_HOST_FAILURE=8,
       PHPRS_REJECTED=9, PHPRS_BAILOUT=10 };
enum { PHPRS_NULL=0, PHPRS_BOOL=1, PHPRS_INT=2, PHPRS_FLOAT=3,
       PHPRS_STRING=4, PHPRS_ARRAY=5, PHPRS_OBJECT=6, PHPRS_RESOURCE=7, PHPRS_OTHER=8 };
enum { PHPRS_REQUIRED=0, PHPRS_OPTIONAL=1, PHPRS_CONFLICT=2 };
enum { PHPRS_INI_USER=1, PHPRS_INI_PER_DIRECTORY=2, PHPRS_INI_SYSTEM=4, PHPRS_INI_ALL=7 };
enum { PHPRS_INI_STARTUP=0, PHPRS_INI_RUNTIME=1, PHPRS_INI_RESTORE=2, PHPRS_INI_SHUTDOWN=3 };
enum { PHPRS_NO_NEW=1, PHPRS_NO_CLONE=2 };
typedef phprs_status (*phprs_callback)(phprs_env);
typedef phprs_status (*phprs_initialize)(phprs_env, void **data);
/* No PHP/host API calls, exceptions or unwinding in native allocation/free hooks. */
typedef void (*phprs_finalize)(void *data);
typedef void *(*phprs_allocate)(void *process_data, void *request_data);
typedef void *(*phprs_clone)(void *data);
typedef struct { phprs_bytes name; uint32_t kind; } phprs_dependency;
typedef struct { phprs_bytes name, declaration; phprs_callback invoke; } phprs_function;
typedef struct { phprs_bytes name; phprs_callback invoke; } phprs_method;
typedef struct {
    phprs_bytes name, declaration;
    const phprs_method *methods; size_t method_count;
    uint32_t flags;
    phprs_allocate allocate; phprs_finalize finalize; phprs_clone clone;
} phprs_class;
typedef struct phprs_constant_value phprs_constant_value;
typedef struct phprs_constant_item phprs_constant_item;
struct phprs_constant_value {
    uint32_t kind;
    union { int64_t integer; double floating; phprs_bytes bytes;
            struct { const phprs_constant_item *items; size_t count; } array; } as;
};
/* key_kind: 0 append, 1 integer, 2 binary string. */
struct phprs_constant_item { uint32_t key_kind; int64_t index; phprs_bytes key; phprs_constant_value value; };
typedef struct { phprs_bytes name; phprs_constant_value value; } phprs_constant;
/* A NULL data pointer represents an unset nullable directive; empty strings
   have a non-NULL pointer and zero length. */
typedef phprs_status (*phprs_ini_modify)(phprs_env, phprs_bytes, uint32_t stage);
typedef struct {
    phprs_bytes name, default_value;
    uint32_t has_default, access;
    phprs_ini_modify modify;
} phprs_ini;
typedef struct {
    uint32_t abi_version, struct_size;
    uint64_t flags; /* PHPRS_THREAD_SAFE is required by this host. */
    phprs_bytes name, version;
    const phprs_dependency *dependencies; size_t dependency_count;
    const phprs_function *functions; size_t function_count;
    const phprs_class *classes; size_t class_count;
    const phprs_constant *constants; size_t constant_count;
    const phprs_ini *ini; size_t ini_count;
    phprs_initialize process_initialize; phprs_finalize process_finalize;
    phprs_initialize request_initialize; phprs_finalize request_finalize;
    phprs_callback request_shutdown, post_shutdown;
} phprs_module;
typedef struct {
    uint32_t abi_version, struct_size;
    phprs_status (*get_arg)(phprs_env, uint32_t, phprs_value *);
    phprs_status (*get_this)(phprs_env, phprs_value *);
    phprs_status (*make_null)(phprs_env, phprs_value *);
    phprs_status (*make_bool)(phprs_env, uint32_t, phprs_value *);
    phprs_status (*make_int)(phprs_env, int64_t, phprs_value *);
    phprs_status (*make_float)(phprs_env, double, phprs_value *);
    phprs_status (*make_bytes)(phprs_env, phprs_bytes, phprs_value *);
    phprs_status (*value_kind)(phprs_env, phprs_value, uint32_t *);
    phprs_status (*get_bool)(phprs_env, phprs_value, uint32_t *);
    phprs_status (*get_int)(phprs_env, phprs_value, int64_t *);
    phprs_status (*get_float)(phprs_env, phprs_value, double *);
    /* Returned bytes remain valid until this call scope ends. */
    phprs_status (*get_bytes)(phprs_env, phprs_value, phprs_bytes *);
    phprs_status (*array_new)(phprs_env, phprs_value *);
    phprs_status (*array_len)(phprs_env, phprs_value, size_t *);
    phprs_status (*array_get)(phprs_env, phprs_value, phprs_value key, phprs_value *);
    phprs_status (*array_set)(phprs_env, phprs_value, phprs_value key, phprs_value);
    phprs_status (*array_push)(phprs_env, phprs_value, phprs_value);
    phprs_status (*ref_set)(phprs_env, phprs_value reference, phprs_value);
    /* Arguments array supports positional and named PHP arguments. */
    phprs_status (*call)(phprs_env, phprs_value callable, phprs_value arguments, phprs_value *);
    phprs_status (*throw_error)(phprs_env, phprs_bytes class_name, phprs_bytes message);
    phprs_status (*exception_get)(phprs_env, phprs_value *);
    phprs_status (*exception_clear)(phprs_env);
    phprs_status (*retain)(phprs_env, phprs_value, phprs_ref *);
    phprs_status (*retained_get)(phprs_env, phprs_ref, phprs_value *);
    phprs_status (*retained_release)(phprs_env, phprs_ref);
    phprs_status (*object_new)(phprs_env, phprs_bytes class_name, phprs_value arguments, phprs_value *);
    phprs_status (*property_get)(phprs_env, phprs_value object, phprs_bytes name, phprs_value *);
    phprs_status (*property_set)(phprs_env, phprs_value object, phprs_bytes name, phprs_value);
    phprs_status (*resource_attach)(phprs_env, phprs_value object, void *, phprs_finalize);
    phprs_status (*resource_get)(phprs_env, phprs_value object, void **);
    /* Resource-owned values are GC-traced object edges, not global request roots. */
    phprs_status (*resource_value_get)(phprs_env, phprs_value object, size_t index, phprs_value *);
    phprs_status (*resource_value_set)(phprs_env, phprs_value object, size_t index, phprs_value);
    /* which: 0 persistent process data, 1 current module request data. */
    phprs_status (*module_data)(phprs_env, phprs_bytes module, uint32_t which, void **);
    phprs_status (*collect_cycles)(phprs_env, int64_t *);
    phprs_status (*set_return)(phprs_env, phprs_value);
    phprs_status (*release_value)(phprs_env, phprs_value);
    phprs_status (*exception_throw)(phprs_env, phprs_value);
    phprs_status (*write_output)(phprs_env, phprs_bytes);
    /* Allocate an owned native class without invoking its PHP constructor. */
    phprs_status (*object_allocate)(phprs_env, phprs_bytes class_name, phprs_value *);
    phprs_status (*get_arg_count)(phprs_env, uint32_t *);
    phprs_status (*get_ini)(phprs_env, phprs_bytes name, phprs_value *);
} phprs_api;
/* Export this exact symbol. Descriptor storage is immutable and library-lived.
   Every callback must return normally: no C++ exceptions or Rust unwinding.
   Return promptly after PHPRS_BAILOUT; abort cleanup resumes suspended callbacks
   with bailout set and never executes further PHP code.
   Value handles expire at callback return. Retained refs expire at request end.
   Environment handles are valid only on the active callback's originating thread.
   Native libraries are trusted code; this ABI provides no memory sandbox. */
PHPRS_EXPORT const phprs_module *phprs_module_v1(const phprs_api *api);
#ifdef __cplusplus
}
#endif
#endif
