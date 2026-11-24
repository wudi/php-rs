/*
 * CSS selector driver and PHP/Zend compatibility layer for the adapted
 * lexbor selector engine (`css_selectors.c`).
 *
 * Mirrors php-src's ext/dom/parentnode/css_selectors.c: parse with the lexbor
 * CSS parser, walk with the libxml2-adapted selector matcher, and report the
 * parser's first log message as the "Invalid selector (...)" text.
 */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libxml/tree.h>
#include <libxml/xmlstring.h>

#include "css_compat.h"
#include "css_selectors.h"
#include "lexbor/core/array_obj.h"
#include "lexbor/css/parser.h"

#define DECLARE_NS_TOKEN(name, uri)                    \
    static const struct {                              \
        char val[sizeof(uri)];                         \
        double align;                                  \
    } decl_##name = { uri, 0.0 };                      \
    const php_dom_ns_magic_token *(name) =             \
        (const php_dom_ns_magic_token *) &decl_##name;

DECLARE_NS_TOKEN(php_dom_ns_is_html_magic_token, "http://www.w3.org/1999/xhtml")
DECLARE_NS_TOKEN(php_dom_ns_is_mathml_magic_token, "http://www.w3.org/1998/Math/MathML")
DECLARE_NS_TOKEN(php_dom_ns_is_svg_magic_token, "http://www.w3.org/2000/svg")
DECLARE_NS_TOKEN(php_dom_ns_is_xlink_magic_token, "http://www.w3.org/1999/xlink")
DECLARE_NS_TOKEN(php_dom_ns_is_xml_magic_token, "http://www.w3.org/XML/1998/namespace")
DECLARE_NS_TOKEN(php_dom_ns_is_xmlns_magic_token, "http://www.w3.org/2000/xmlns/")

php_dom_css_eg_t php_dom_css_eg;
bool php_dom_css_blank_error;

/* ext/libxml/libxml.c:php_libxml_attr_value */
xmlChar *php_libxml_attr_value(const xmlAttr *attr, bool *free_flag)
{
    *free_flag = false;

    if (attr->children == NULL) {
        return BAD_CAST "";
    }
    if (attr->children->type == XML_TEXT_NODE && attr->children->next == NULL) {
        return attr->children->content != NULL ? attr->children->content : BAD_CAST "";
    }

    xmlChar *value = xmlNodeGetContent((const xmlNode *) attr);
    if (value == NULL) {
        return BAD_CAST "";
    }
    *free_flag = true;
    return value;
}

/* ext/dom/attr.c:dom_compare_value */
bool dom_compare_value(const xmlAttr *attr, const xmlChar *value)
{
    bool should_free;
    xmlChar *attr_value = php_libxml_attr_value(attr, &should_free);
    bool result = xmlStrEqual(attr_value, value);
    if (should_free) {
        xmlFree(attr_value);
    }
    return result;
}

void php_dom_shim_css_nodes_free(php_dom_css_nodes *nodes)
{
    free(nodes->nodes);
    nodes->nodes = NULL;
    nodes->count = 0;
    nodes->capacity = 0;
}

static int css_nodes_push(php_dom_css_nodes *out, xmlNodePtr node)
{
    if (out->count == out->capacity) {
        size_t cap = out->capacity == 0 ? 16 : out->capacity * 2;
        xmlNodePtr *p = realloc(out->nodes, cap * sizeof(*p));
        if (p == NULL) {
            return 0;
        }
        out->nodes = p;
        out->capacity = cap;
    }
    out->nodes[out->count++] = node;
    return 1;
}

typedef struct {
    php_dom_css_nodes *nodes;
    const xmlNode *reference;
    bool matches;
} css_ctx_t;

static lxb_status_t css_collect_all(const xmlNode *node,
                                    lxb_css_selector_specificity_t spec, void *ctx)
{
    (void) spec;
    css_ctx_t *c = ctx;
    if (!css_nodes_push(c->nodes, (xmlNodePtr) node)) {
        return LXB_STATUS_ERROR_MEMORY_ALLOCATION;
    }
    return LXB_STATUS_OK;
}

static lxb_status_t css_collect_first(const xmlNode *node,
                                      lxb_css_selector_specificity_t spec, void *ctx)
{
    (void) spec;
    css_ctx_t *c = ctx;
    if (!css_nodes_push(c->nodes, (xmlNodePtr) node)) {
        return LXB_STATUS_ERROR_MEMORY_ALLOCATION;
    }
    return LXB_STATUS_STOP;
}

static lxb_status_t css_match_cb(const xmlNode *node,
                                 lxb_css_selector_specificity_t spec, void *ctx)
{
    (void) spec;
    css_ctx_t *c = ctx;
    if (node == c->reference) {
        c->matches = true;
        return LXB_STATUS_STOP;
    }
    return LXB_STATUS_OK;
}

/* php-src's dom_parse_selector; returns NULL and fills errbuf on a parse error. */
static lxb_css_selector_list_t *css_parse_selector(lxb_css_parser_t *parser,
                                                   lxb_selectors_t *selectors,
                                                   const char *str, size_t len,
                                                   lxb_selectors_opt_t options,
                                                   char *errbuf, size_t errlen)
{
    memset(parser, 0, sizeof(*parser));
    if (lxb_css_parser_init(parser, NULL) != LXB_STATUS_OK) {
        return NULL;
    }
    memset(selectors, 0, sizeof(*selectors));
    if (lxb_selectors_init(selectors) != LXB_STATUS_OK) {
        return NULL;
    }
    lxb_selectors_opt_set(selectors, options);

    lxb_css_selector_list_t *list =
        lxb_css_selectors_parse(parser, (const lxb_char_t *) str, len);
    if (list == NULL) {
        size_t nr = lexbor_array_obj_length(&parser->log->messages);
        if (nr > 0) {
            lxb_css_log_message_t *msg = lexbor_array_obj_get(&parser->log->messages, 0);
            snprintf(errbuf, errlen, "Invalid selector (%.*s)", (int) msg->text.length,
                     (const char *) msg->text.data);
        } else {
            snprintf(errbuf, errlen, "Invalid selector");
        }
    }
    return list;
}

/*
 * mode: 0 = querySelectorAll, 1 = querySelector, 2 = matches, 3 = closest.
 *
 * Returns 0 on success, 1 for an invalid selector (errbuf has the message),
 * 2 for an unsupported selector, 3 when :blank raised its DOMException.
 * Matches are appended to `out` and released with php_dom_shim_css_nodes_free.
 */
int php_dom_shim_css_query(xmlNodePtr root, const char *sel, size_t len, int quirks,
                           int mode, php_dom_css_nodes *out, char *errbuf, size_t errlen)
{
    lxb_selectors_opt_t options;
    switch (mode) {
        case 0:
            options = LXB_SELECTORS_OPT_DEFAULT;
            break;
        case 1:
        case 2:
        case 3:
            options = LXB_SELECTORS_OPT_MATCH_FIRST;
            break;
        default:
            return 2;
    }
    if (quirks) {
        options |= LXB_SELECTORS_OPT_QUIRKS_MODE;
    }

    php_dom_css_eg.exception = NULL;
    php_dom_css_blank_error = false;

    lxb_css_parser_t parser;
    lxb_selectors_t selectors;
    lxb_css_selector_list_t *list =
        css_parse_selector(&parser, &selectors, sel, len, options, errbuf, errlen);

    int result = 0;
    if (list == NULL) {
        result = 1;
    } else {
        css_ctx_t ctx = { out, root, false };
        lxb_status_t status;

        if (mode == 2) {
            status = lxb_selectors_match_node(&selectors, root, list, css_match_cb, &ctx);
            if (ctx.matches) {
                css_nodes_push(out, root);
            }
        } else if (mode == 3) {
            const xmlNode *current = root;
            status = LXB_STATUS_OK;
            while (current != NULL) {
                ctx.reference = current;
                ctx.matches = false;
                status = lxb_selectors_match_node(&selectors, current, list, css_match_cb,
                                                  &ctx);
                if (status != LXB_STATUS_OK && status != LXB_STATUS_STOP) {
                    break;
                }
                if (ctx.matches) {
                    css_nodes_push(out, (xmlNodePtr) current);
                    break;
                }
                current = current->parent;
            }
        } else {
            status = lxb_selectors_find(&selectors, root, list,
                                        mode == 0 ? css_collect_all : css_collect_first, &ctx);
        }

        if (php_dom_css_blank_error) {
            result = 3;
        } else if (status != LXB_STATUS_OK && status != LXB_STATUS_STOP) {
            result = 2;
        }
    }

    lxb_css_parser_destroy(&parser, false);
    lxb_selectors_destroy(&selectors);
    lxb_css_selector_list_destroy_memory(list);
    return result;
}
