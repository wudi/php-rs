#define _GNU_SOURCE
#include "php.h"
#include "ext/pcre/php_pcre.h"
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

struct _php_stream {
    FILE *fp;
    DIR *dir;
};

php_stream *php_stream_open_wrapper(const char *path, const char *mode, int options, void *context) {
    (void)options;
    (void)context;
    FILE *fp = fopen(path, mode);
    if (!fp) return NULL;
    php_stream *s = (php_stream *)malloc(sizeof(php_stream));
    if (!s) { fclose(fp); return NULL; }
    s->fp = fp;
    s->dir = NULL;
    return s;
}

char *php_stream_get_line(php_stream *stream, char *buf, size_t maxlen, size_t *returned_len) {
    if (!stream || !stream->fp) return NULL;
    char *res = fgets(buf, (int)maxlen, stream->fp);
    if (res && returned_len) {
        *returned_len = strlen(res);
    }
    return res;
}

ssize_t php_stream_read(php_stream *stream, char *buf, size_t count) {
    if (!stream || !stream->fp) return -1;
    ssize_t n = (ssize_t)read(fileno(stream->fp), buf, count);
    if (n < 0) {
        php_error_docref(NULL, E_NOTICE, "Read of 8192 bytes failed with errno=%d %s",
                         errno, strerror(errno));
    }
    return n;
}

int php_stream_close(php_stream *stream) {
    if (!stream) return 0;
    int res = 0;
    if (stream->fp) res = fclose(stream->fp);
    if (stream->dir) res = closedir(stream->dir);
    free(stream);
    return res;
}

int php_stream_stat(php_stream *stream, php_stream_statbuf *ssb) {
    if (!stream || !stream->fp || !ssb) return -1;
    return fstat(fileno(stream->fp), &ssb->sb);
}

int php_stream_stat_path_ex(const char *path, int flags, php_stream_statbuf *ssb, void *context) {
    (void)flags;
    (void)context;
    if (!path || !ssb) return -1;
    return stat(path, &ssb->sb) == 0 ? SUCCESS : FAILURE;
}

int php_stream_cast(php_stream *stream, int castas, void **ret, int show_err) {
    (void)show_err;
    if (!stream || !stream->fp) return FAILURE;
    if (castas == PHP_STREAM_AS_FD) {
        *(int *)ret = fileno(stream->fp);
        return SUCCESS;
    }
    return FAILURE;
}

php_stream *php_stream_opendir(const char *path, int options, void *context) {
    (void)options;
    (void)context;
    DIR *d = opendir(path);
    if (!d) return NULL;
    php_stream *s = (php_stream *)malloc(sizeof(php_stream));
    if (!s) { closedir(d); return NULL; }
    s->fp = NULL;
    s->dir = d;
    return s;
}

php_stream_dirent *php_stream_readdir(php_stream *dirstream, php_stream_dirent *ent) {
    if (!dirstream || !dirstream->dir) return NULL;
    struct dirent *d = readdir(dirstream->dir);
    if (!d) return NULL;
    if (ent) *ent = *d;
    return ent;
}

int php_stream_closedir(php_stream *dirstream) {
    return php_stream_close(dirstream);
}

zend_off_t php_stream_tell(php_stream *stream) {
    if (!stream || !stream->fp) return -1;
    return (zend_off_t)ftello(stream->fp);
}

int php_stream_seek(php_stream *stream, zend_off_t offset, int whence) {
    if (!stream || !stream->fp) return -1;
    return fseeko(stream->fp, offset, whence);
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

ssize_t php_stream_write(php_stream *stream, const char *buf, size_t count) {
    if (!stream || !stream->fp) return -1;
    return (ssize_t)fwrite(buf, 1, count, stream->fp);
}

// PCRE implementation
pcre_cache_entry *pcre_get_compiled_regex_cache_ex(zend_string *regex, int flags) {
    (void)flags;
    if (!regex) return NULL;
    const char *str = regex->val;
    size_t len = regex->len;
    if (len < 2 || str[0] != '~') return NULL;
    // Find matching trailing delimiter '~'
    const char *last = strrchr(str, '~');
    if (!last || last == str) return NULL;
    size_t pat_len = last - (str + 1);
    const char *pat = str + 1;
    uint32_t options = 0;
    for (const char *opt = last + 1; *opt; opt++) {
        if (*opt == 'i') options |= PCRE2_CASELESS;
        if (*opt == 'm') options |= PCRE2_MULTILINE;
    }
    int errcode;
    PCRE2_SIZE erroffset;
    pcre2_code *re = pcre2_compile((PCRE2_SPTR8)pat, pat_len, options, &errcode, &erroffset, NULL);
    if (!re) return NULL;
    pcre_cache_entry *pce = (pcre_cache_entry *)malloc(sizeof(pcre_cache_entry));
    if (!pce) {
        pcre2_code_free(re);
        return NULL;
    }
    pce->re = re;
    return pce;
}

pcre_cache_entry *pcre_get_compiled_regex_cache(zend_string *regex) {
    return pcre_get_compiled_regex_cache_ex(regex, 0);
}

struct _HashTable {
    zval entries[2];
};

void zval_ptr_dtor(zval *zv) {
    if (!zv) return;
    if (zv->type == IS_ARRAY && zv->value.arr) {
        HashTable *ht = zv->value.arr;
        zval_ptr_dtor(&ht->entries[0]);
        zval_ptr_dtor(&ht->entries[1]);
        free(ht);
        zv->value.arr = NULL;
    } else if (zv->type == IS_STRING && zv->value.str) {
        zend_string_release(zv->value.str);
        zv->value.str = NULL;
    }
    zv->type = IS_NULL;
}

zval *zend_hash_index_find(HashTable *ht, unsigned long idx) {
    if (!ht || idx > 1) return NULL;
    return &ht->entries[idx];
}

void php_pcre_match_impl(pcre_cache_entry *pce, zend_string *subject, zval *return_value,
                         zval *subpats, int global, int flags, size_t start_offset) {
    (void)global;
    (void)flags;
    (void)start_offset;
    if (!pce || !pce->re || !subject) {
        ZVAL_LONG(return_value, -1);
        return;
    }
    pcre2_match_data *mdata = pcre2_match_data_create_from_pattern(pce->re, NULL);
    if (!mdata) {
        ZVAL_LONG(return_value, -1);
        return;
    }
    int rc = pcre2_match(pce->re, (PCRE2_SPTR8)subject->val, subject->len, 0, 0, mdata, NULL);
    if (rc <= 0) {
        pcre2_match_data_free(mdata);
        ZVAL_LONG(return_value, rc == PCRE2_ERROR_NOMATCH ? 0 : -1);
        return;
    }
    ZVAL_LONG(return_value, 1);
    if (subpats) {
        PCRE2_SIZE *ovector = pcre2_get_ovector_pointer(mdata);
        size_t start = ovector[0];
        size_t end = ovector[1];
        size_t match_len = end >= start ? end - start : 0;

        // Construct subpats array: subpats[0] = [match_str, offset_long]
        HashTable *sub0 = (HashTable *)calloc(1, sizeof(HashTable));
        sub0->entries[0].type = IS_STRING;
        sub0->entries[0].value.str = zend_string_init(subject->val + start, match_len, 0);
        sub0->entries[1].type = IS_LONG;
        sub0->entries[1].value.lval = (zend_long)start;

        HashTable *top = (HashTable *)calloc(1, sizeof(HashTable));
        top->entries[0].type = IS_ARRAY;
        top->entries[0].value.arr = sub0;

        subpats->type = IS_ARRAY;
        subpats->value.arr = top;
    }
    pcre2_match_data_free(mdata);
}

zend_string *php_pcre_replace_impl(pcre_cache_entry *pce, zend_string *subject_str,
                                  char *subject, size_t subject_len, zend_string *replace_str,
                                  size_t limit, size_t *replace_count) {
    (void)subject_str;
    (void)limit;
    if (!pce || !pce->re || !subject || !replace_str) return NULL;
    PCRE2_SIZE outlength = subject_len * 2 + replace_str->len + 128;
    PCRE2_UCHAR *outbuf = (PCRE2_UCHAR *)malloc(outlength);
    if (!outbuf) return NULL;
    uint32_t flags = PCRE2_SUBSTITUTE_GLOBAL;
    int rc = pcre2_substitute(pce->re, (PCRE2_SPTR8)subject, subject_len, 0, flags,
                             NULL, NULL, (PCRE2_SPTR8)replace_str->val, replace_str->len,
                             outbuf, &outlength);
    if (rc < 0) {
        free(outbuf);
        return NULL;
    }
    if (replace_count) *replace_count = (size_t)rc;
    zend_string *res = zend_string_init((char *)outbuf, outlength, 0);
    free(outbuf);
    return res;
}
