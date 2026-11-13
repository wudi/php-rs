#define _GNU_SOURCE
#include "php.h"
#include <stdarg.h>

static _Thread_local php_error_cb_t g_error_cb = NULL;

void php_compat_set_error_cb(php_error_cb_t cb) {
    g_error_cb = cb;
}

void php_error_docref(const char *docref, int type, const char *format, ...) {
    (void)docref;
    va_list args;
    va_start(args, format);
    char *buf = NULL;
    int len = vasprintf(&buf, format, args);
    va_end(args);
    if (len >= 0 && buf) {
        while (len > 0 && (buf[len - 1] == '\n' || buf[len - 1] == '\r')) {
            buf[len - 1] = '\0';
            len--;
        }
        if (g_error_cb) {
            g_error_cb(type, buf);
        }
        free(buf);
    }
}

void zend_error_noreturn(int type, const char *format, ...) {
    (void)type;
    va_list args;
    va_start(args, format);
    vfprintf(stderr, format, args);
    va_end(args);
    fprintf(stderr, "\n");
    abort();
}

int vspprintf(char **pbuf, size_t max_len, const char *format, va_list ap) {
    char *buf = NULL;
    int len = vasprintf(&buf, format, ap);
    if (len < 0 || !buf) {
        *pbuf = NULL;
        return 0;
    }
    if (max_len > 0 && (size_t)len > max_len) {
        buf[max_len] = '\0';
        len = (int)max_len;
    }
    *pbuf = buf;
    return len;
}

int spprintf(char **pbuf, size_t max_len, const char *format, ...) {
    va_list args;
    va_start(args, format);
    int len = vspprintf(pbuf, max_len, format, args);
    va_end(args);
    return len;
}
