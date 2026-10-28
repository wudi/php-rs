/* The four allocators and the setup hook that lexbor expects its host to
 * provide (php-src supplies them from php_lexbor.c). Rust owns the memory, so
 * these are plain libc allocators. */
#include <stdlib.h>

#include "lexbor/core/base.h"

void *lexbor_malloc(size_t size) { return malloc(size); }
void *lexbor_realloc(void *dst, size_t size) { return realloc(dst, size); }
void *lexbor_calloc(size_t num, size_t size) { return calloc(num, size); }
void *lexbor_free(void *dst) {
    free(dst);
    return NULL;
}

lxb_status_t
lexbor_memory_setup(lexbor_memory_malloc_f new_malloc,
                    lexbor_memory_realloc_f new_realloc,
                    lexbor_memory_calloc_f new_calloc,
                    lexbor_memory_free_f new_free)
{
    (void) new_malloc;
    (void) new_realloc;
    (void) new_calloc;
    (void) new_free;
    return LXB_STATUS_OK;
}
