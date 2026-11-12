#include "php_glob.h"
#include <stdlib.h>

/* Own the platform-dependent php_glob_t entirely in C. Rust only sees an
 * opaque handle; every error path frees partial matches with php_globfree. */
void *php_rs_glob_open(const char *pattern, int flags, int *error)
{
    *error = PHP_GLOB_ABORTED;
    if ((flags & PHP_GLOB_AVAILABLE_FLAGS) != flags) {
        return NULL;
    }
    php_glob_t *g = calloc(1, sizeof(*g));
    if (!g) {
        *error = PHP_GLOB_NOSPACE;
        return NULL;
    }
    *error = php_glob(pattern, flags & PHP_GLOB_FLAGMASK, NULL, g);
    if (*error) {
        php_globfree(g);
        free(g);
        return NULL;
    }
    return g;
}

size_t php_rs_glob_count(const void *handle)
{
    return ((const php_glob_t *)handle)->gl_pathc;
}

const char *php_rs_glob_path(const void *handle, size_t index)
{
    const php_glob_t *g = handle;
    return index < g->gl_pathc ? g->gl_pathv[g->gl_offs + index] : NULL;
}

void php_rs_glob_close(void *handle)
{
    php_globfree(handle);
    free(handle);
}
