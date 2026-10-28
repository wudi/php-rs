#ifndef PHP_COMPAT_EXT_PCRE_H
#define PHP_COMPAT_EXT_PCRE_H

#define PCRE2_CODE_UNIT_WIDTH 8
#include <pcre2.h>

#define PREG_OFFSET_CAPTURE (1<<8)

typedef struct _pcre_cache_entry {
    pcre2_code *re;
} pcre_cache_entry;

pcre_cache_entry *pcre_get_compiled_regex_cache(zend_string *regex);
pcre_cache_entry *pcre_get_compiled_regex_cache_ex(zend_string *regex, int flags);

static inline pcre2_code *php_pcre_pce_re(pcre_cache_entry *pce) {
    return pce ? pce->re : NULL;
}

static inline pcre2_match_data *php_pcre_create_match_data(uint32_t count, pcre2_code *re) {
    (void)count;
    return pcre2_match_data_create_from_pattern(re, NULL);
}

static inline void php_pcre_free_match_data(pcre2_match_data *match_data) {
    if (match_data) pcre2_match_data_free(match_data);
}

static inline pcre2_match_context *php_pcre_mctx(void) {
    return NULL;
}

void php_pcre_match_impl(pcre_cache_entry *pce, zend_string *subject, zval *return_value,
                         zval *subpats, int global, int flags, size_t start_offset);

zend_string *php_pcre_replace_impl(pcre_cache_entry *pce, zend_string *subject_str,
                                  char *subject, size_t subject_len, zend_string *replace_str,
                                  size_t limit, size_t *replace_count);

#endif
