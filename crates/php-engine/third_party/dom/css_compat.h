/*
 * PHP/Zend compatibility layer for the lexbor selector engine adapted to
 * libxml2 (`css_selectors.c`, taken from ext/dom/lexbor/selectors-adapted).
 * Only the handful of php-src symbols that file needs are provided here.
 */

#ifndef PHP_DOM_CSS_COMPAT_H
#define PHP_DOM_CSS_COMPAT_H

#include <assert.h>
#include <ctype.h>
#include <stdbool.h>
#include <stddef.h>
#include <string.h>

#include <libxml/tree.h>

#include "lexbor/core/str.h"

typedef struct php_dom_ns_magic_token {
    char val[48];
    double align;
} php_dom_ns_magic_token;

extern const php_dom_ns_magic_token *php_dom_ns_is_html_magic_token;
extern const php_dom_ns_magic_token *php_dom_ns_is_mathml_magic_token;
extern const php_dom_ns_magic_token *php_dom_ns_is_svg_magic_token;
extern const php_dom_ns_magic_token *php_dom_ns_is_xlink_magic_token;
extern const php_dom_ns_magic_token *php_dom_ns_is_xml_magic_token;
extern const php_dom_ns_magic_token *php_dom_ns_is_xmlns_magic_token;

#define ZEND_STRL(s) s, (sizeof(s) - 1)
#define ZEND_ASSERT(x) assert(x)
#define zend_always_inline inline __attribute__((always_inline))
#define zend_tolower_ascii(c) tolower((unsigned char) (c))
#define EMPTY_SWITCH_DEFAULT_CASE() \
    default:                        \
        __builtin_unreachable()
#define UNEXPECTED(x) (x)

/* dom_exception_code values used by the selector engine. */
#define NOT_SUPPORTED_ERR 9
#define SYNTAX_ERR 12

/*
 * `:blank` throws from inside selector matching. PHP cannot unwind through the
 * lexbor C frames, so record the pending error instead and let the Rust caller
 * raise the DOMException once the search returns.
 */
typedef struct {
    void *exception;
} php_dom_css_eg_t;

extern php_dom_css_eg_t php_dom_css_eg;
extern bool php_dom_css_blank_error;

#define EG(field) (php_dom_css_eg.field)

static inline void php_dom_throw_error_with_message(int error_code, const char *message, bool strict_error)
{
    (void) error_code;
    (void) message;
    (void) strict_error;
    php_dom_css_eg.exception = (void *) 1;
    php_dom_css_blank_error = true;
}

/* php_dom_ns_is_fast_ex without the `_private` token cache: our trees never
 * carry the mapper's tokens, so the href comparison is the whole check. */
static inline bool php_dom_ns_is_fast(const xmlNode *nodep, const php_dom_ns_magic_token *magic_token)
{
    xmlNsPtr ns = nodep->ns;
    return ns != NULL && ns->href != NULL && xmlStrEqual(ns->href, (const xmlChar *) magic_token);
}

static inline bool php_dom_ns_is_html_and_document_is_html(const xmlNode *nodep)
{
    return nodep->doc != NULL && nodep->doc->type == XML_HTML_DOCUMENT_NODE
        && php_dom_ns_is_fast(nodep, php_dom_ns_is_html_magic_token);
}

xmlChar *php_libxml_attr_value(const xmlAttr *attr, bool *free_flag);
bool dom_compare_value(const xmlAttr *attr, const xmlChar *value);

typedef struct {
    xmlNodePtr *nodes;
    size_t count;
    size_t capacity;
} php_dom_css_nodes;

int php_dom_shim_css_query(xmlNodePtr root, const char *sel, size_t len, int quirks,
                           int mode, php_dom_css_nodes *out, char *errbuf, size_t errlen);
void php_dom_shim_css_nodes_free(php_dom_css_nodes *nodes);

#endif
