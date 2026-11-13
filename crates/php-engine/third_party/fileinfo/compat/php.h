#ifndef PHP_COMPAT_H
#define PHP_COMPAT_H

#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>
#include <string.h>
#include <ctype.h>
#include <sys/types.h>
#include <sys/stat.h>
#include <unistd.h>
#include <fcntl.h>
#include <errno.h>
#include <time.h>
#include <dirent.h>
#include <stdarg.h>

#define HAVE_STDINT_H 1
#define HAVE_INTTYPES_H 1
#define HAVE_STRLCPY 1
#define HAVE_STRLCAT 1
#define HAVE_STRCASESTR 1
#define HAVE_GETLINE 1
#define HAVE_CTIME_R 1
#define HAVE_ASCTIME_R 1
#define HAVE_UTIMES 1
#define HAVE_STRNDUP 1

#ifndef MAXPATHLEN
#define MAXPATHLEN 1024
#endif

#define ZEND_NONSTRING

#define SUCCESS 0
#define FAILURE -1

#define PHP_STREAM_AS_FD 1
#define REPORT_ERRORS 0

typedef struct stat zend_stat_t;
typedef off_t zend_off_t;
typedef intptr_t zend_long;

#define ZEND_LONG_FMT "%ld"

typedef struct _zend_string {
    size_t len;
    char val[1];
} zend_string;

#define ZSTR_VAL(s) ((s)->val)
#define ZSTR_LEN(s) ((s)->len)
#define ZSTR_INIT_LITERAL(str, persistent) zend_string_init(str, sizeof(str) - 1, persistent)

#define EXPECTED(c) (c)
#define UNEXPECTED(c) (c)

static inline zend_string *zend_string_alloc(size_t len, int persistent) {
    (void)persistent;
    zend_string *s = (zend_string *)malloc(sizeof(zend_string) + len);
    if (!s) return NULL;
    s->len = len;
    s->val[len] = '\0';
    return s;
}

static inline zend_string *zend_string_init(const char *str, size_t len, int persistent) {
    (void)persistent;
    zend_string *s = (zend_string *)malloc(sizeof(zend_string) + len);
    if (!s) return NULL;
    s->len = len;
    if (str && len) memcpy(s->val, str, len);
    s->val[len] = '\0';
    return s;
}

static inline void zend_string_release(zend_string *s) {
    if (s) free(s);
}

static inline void zend_string_release_ex(zend_string *s, int persistent) {
    (void)persistent;
    if (s) free(s);
}

static inline char *zend_str_tolower_dup(const char *source, size_t length) {
    char *res = (char *)malloc(length + 1);
    if (!res) return NULL;
    for (size_t i = 0; i < length; i++) {
        res[i] = (char)tolower((unsigned char)source[i]);
    }
    res[length] = '\0';
    return res;
}

static inline void *emalloc(size_t size) { return malloc(size ? size : 1); }
static inline void *safe_emalloc(size_t nmemb, size_t size, size_t offset) {
    return malloc(nmemb * size + offset);
}
static inline void *ecalloc(size_t nmemb, size_t size) { return calloc(nmemb, size); }
static inline void *erealloc(void *ptr, size_t size) { return realloc(ptr, size); }
static inline void efree(void *ptr) { if (ptr) free(ptr); }
static inline void *pemalloc(size_t size, int persistent) { (void)persistent; return malloc(size ? size : 1); }
static inline void pefree(void *ptr, int persistent) { (void)persistent; if (ptr) free(ptr); }

static inline char *estrdup(const char *s) { return s ? strdup(s) : NULL; }
static inline char *estrndup(const char *s, size_t length) { return s ? strndup(s, length) : NULL; }

#define zend_stat stat
#define zend_fstat fstat
#define php_sys_stat stat
#define VCWD_ACCESS(p, m) access(p, m)

#define php_asctime_r asctime_r
#define php_ctime_r ctime_r
#define php_gmtime_r gmtime_r
#define php_localtime_r localtime_r

static inline const void *php_memnstr(const void *haystack, const void *needle, size_t needle_len, const void *end) {
    const char *h = (const char *)haystack;
    const char *e = (const char *)end;
    if (needle_len == 0 || (size_t)(e - h) < needle_len) return NULL;
    return memmem(haystack, (size_t)(e - h), needle, needle_len);
}

int spprintf(char **pbuf, size_t max_len, const char *format, ...);
int vspprintf(char **pbuf, size_t max_len, const char *format, va_list ap);
typedef void (*php_error_cb_t)(int type, const char *msg);
void php_compat_set_error_cb(php_error_cb_t cb);
void php_error_docref(const char *docref, int type, const char *format, ...);
void zend_error_noreturn(int type, const char *format, ...);
#define E_ERROR 1
#define E_WARNING 2
#define E_NOTICE 8

#endif
