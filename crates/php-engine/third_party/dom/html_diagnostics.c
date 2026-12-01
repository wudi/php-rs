/* Lexbor observations for the modern HTML API.
 *
 * php-src parses HTML with lexbor directly, so its tokenizer/tree errors and
 * per-node source lines come from lexbor. The Rust tree is built with
 * xmloxide, so this pass runs lexbor once and reports what the materializer
 * cannot observe. Message strings are lexbor's own; php-src prints them with
 * spaces replaced by dashes.
 */

#include <limits.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <lexbor/dom/dom.h>
#include <lexbor/html/html.h>
#include <lexbor/html/interfaces/template_element.h>
#include <lexbor/html/tokenizer/error.h>
#include <lexbor/html/tree/error.h>

#include "html_diagnostics.h"

/* `dom_find_line_and_column_using_cache`: for UTF-8 input it skips
 * continuation bytes; for decoded input it counts the decoded buffer one
 * column per entry while the offset is a UTF-8 byte position, which counts
 * every byte. */
static void
php_dom_shim_html_line_col(const char *input, size_t length, size_t *scan,
                           size_t *line, size_t *column, size_t target,
                           int utf8_input)
{
    if (target > length) {
        target = length;
    }
    while (*scan < target) {
        unsigned char c = (unsigned char) input[*scan];
        if (c == '\n') {
            (*line)++;
            *column = 1;
        } else if (!utf8_input || (c & 0xc0) != 0x80) {
            (*column)++;
        }
        (*scan)++;
    }
}

static int
php_dom_shim_html_push(lxb_dom_node_t ***stack, size_t *capacity,
                       size_t *length, lxb_dom_node_t *node)
{
    if (*length == *capacity) {
        size_t next = *capacity ? *capacity * 2 : 64;
        lxb_dom_node_t **grown = realloc(*stack, next * sizeof(*grown));
        if (grown == NULL) {
            return 0;
        }
        *stack = grown;
        *capacity = next;
    }
    (*stack)[(*length)++] = node;
    return 1;
}

static lxb_dom_node_t *
php_dom_shim_html_children_last(lxb_dom_node_t *node)
{
    if (node->type == LXB_DOM_NODE_TYPE_ELEMENT
        && node->local_name == LXB_TAG_TEMPLATE && node->ns == LXB_NS_HTML)
    {
        lxb_html_template_element_t *template = lxb_html_interface_template(node);
        return template->content ? template->content->node.last_child : NULL;
    }
    return node->last_child;
}

/* Document-order walk like `lexbor_libxml2_bridge_convert`, but recording the
 * node kind and source line instead of creating libxml2 nodes. */
static size_t
php_dom_shim_html_walk(lxb_html_document_t *document,
                       php_dom_html_node_line *out)
{
    lxb_dom_node_t *root = lxb_dom_interface_node(document);
    lxb_dom_node_t **stack = NULL;
    size_t capacity = 0, length = 0, used = 0;

    for (lxb_dom_node_t *child = root->last_child; child; child = child->prev) {
        if (!php_dom_shim_html_push(&stack, &capacity, &length, child)) {
            free(stack);
            return 0;
        }
    }
    while (length) {
        lxb_dom_node_t *node = stack[--length];
        if (out) {
            out[used].kind = node->type;
            out[used].line = node->line;
        }
        used++;
        for (lxb_dom_node_t *child = php_dom_shim_html_children_last(node);
             child; child = child->prev)
        {
            if (!php_dom_shim_html_push(&stack, &capacity, &length, child)) {
                free(stack);
                return 0;
            }
        }
    }
    free(stack);
    return used;
}

int
php_dom_shim_html_diagnostics(const char *html, size_t length, int no_implied,
                              int utf8_input,
                              php_dom_html_error **errors_out,
                              size_t *error_count_out,
                              php_dom_html_node_line **lines_out,
                              size_t *line_count_out,
                              void **document_out)
{
    *errors_out = NULL;
    *lines_out = NULL;
    *error_count_out = 0;
    *line_count_out = 0;
    if (document_out) {
        *document_out = NULL;
    }

    lxb_html_document_t *document = lxb_html_document_create();
    if (document == NULL) {
        return 0;
    }
    if (lxb_html_document_parse_chunk_begin(document) != LXB_STATUS_OK) {
        lxb_html_document_destroy(document);
        return 0;
    }
    if (length > 0
        && lxb_html_document_parse_chunk(document, (const lxb_char_t *) html,
                                         length) != LXB_STATUS_OK)
    {
        lxb_html_document_destroy(document);
        return 0;
    }

    /* php-src reports errors after each parse chunk but never after
     * `lxb_html_document_parse_chunk_end`, so EOF tokens stay quiet. */
    lxb_html_parser_t *parser = document->dom_document.parser;
    lexbor_array_obj_t *tokenizer_errors =
        lxb_html_parser_tokenizer(parser)->parse_errors;
    lexbor_array_obj_t *tree_errors = lxb_html_parser_tree(parser)->parse_errors;
    size_t tokenizer_count = lexbor_array_obj_length(tokenizer_errors);
    size_t tree_count = lexbor_array_obj_length(tree_errors);

    if (lxb_html_document_parse_chunk_end(document) != LXB_STATUS_OK) {
        lxb_html_document_destroy(document);
        return 0;
    }

    php_dom_html_error *errors = NULL;
    if (tokenizer_count + tree_count > 0) {
        errors = malloc((tokenizer_count + tree_count) * sizeof(*errors));
        if (errors == NULL) {
            lxb_html_document_destroy(document);
            return 0;
        }
    }

    size_t count = 0, scan = 0, line = 1, column = 1;
    for (size_t i = 0; i < tokenizer_count; i++) {
        lxb_html_tokenizer_error_t *error =
            lexbor_array_obj_get(tokenizer_errors, i);
        if (error == NULL) {
            continue;
        }
        ptrdiff_t offset = error->pos - (const lxb_char_t *) html;
        if (offset < 0) {
            offset = 0;
        }
        php_dom_shim_html_line_col(html, length, &scan, &line, &column,
                                   (size_t) offset, utf8_input);
        errors[count].code =
            (const char *) lxb_html_tokenizer_error_to_string(error->id, NULL);
        errors[count].tree = 0;
        errors[count].line = line;
        errors[count].column = column;
        errors[count].length = 0;
        count++;
    }

    for (size_t i = 0; i < tree_count; i++) {
        lxb_html_tree_error_t *error = lexbor_array_obj_get(tree_errors, i);
        if (error == NULL) {
            continue;
        }
        size_t error_line = error->line + 1;
        if (no_implied && error_line == 1
            && error->id == LXB_HTML_RULES_ERROR_UNTOININMO)
        {
            /* `Dom\HTML_NO_IMPLIED` mimics libxml's missing-doctype quiet. */
            continue;
        }
        errors[count].code =
            (const char *) lxb_html_tree_error_to_string(error->id, NULL);
        errors[count].tree = 1;
        errors[count].line = error_line;
        errors[count].column = error->column + 1;
        errors[count].length = error->length;
        count++;
    }

    size_t node_count = php_dom_shim_html_walk(document, NULL);
    php_dom_html_node_line *lines =
        node_count ? malloc(node_count * sizeof(*lines)) : NULL;
    if (node_count && lines == NULL) {
        free(errors);
        lxb_html_document_destroy(document);
        return 0;
    }
    if (node_count) {
        php_dom_shim_html_walk(document, lines);
    }

    /* Keep the document alive: php-src's convert_document stacks lexbor and
     * libxml charges. Destroying here left peak at max(lexbor, libxml). */
    if (document_out) {
        *document_out = document;
    } else {
        lxb_html_document_destroy(document);
    }
    *errors_out = errors;
    *error_count_out = count;
    *lines_out = lines;
    *line_count_out = node_count;
    return 1;
}

void
php_dom_shim_html_diagnostics_free(php_dom_html_error *errors,
                                   php_dom_html_node_line *lines)
{
    free(errors);
    free(lines);
}

void
php_dom_shim_html_document_destroy(void *document)
{
    if (document) {
        lxb_html_document_destroy(document);
    }
}

/* `html5_parser.c` line assignment: elements/comments saturate at USHRT_MAX,
 * text nodes above it keep the real number in `psvi` because libxml2's
 * xmlGetLineNo() reads it from there. */
void
php_dom_shim_node_set_source_line(xmlNodePtr node, size_t line)
{
    if (node == NULL) {
        return;
    }
    if (node->type == XML_TEXT_NODE) {
        if (line >= USHRT_MAX) {
            node->line = USHRT_MAX;
            node->psvi = (void *) (ptrdiff_t) line;
        } else {
            node->line = (unsigned short) line;
        }
    } else {
        node->line = line > USHRT_MAX ? USHRT_MAX : (unsigned short) line;
    }
}
