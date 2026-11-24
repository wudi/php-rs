#ifndef PHP_DOM_HTML_DIAGNOSTICS_H
#define PHP_DOM_HTML_DIAGNOSTICS_H

#include <stddef.h>

#include <libxml/tree.h>

typedef struct {
	const char *code;
	int tree;
	size_t line;
	size_t column;
	size_t length;
} php_dom_html_error;

typedef struct {
	int kind;
	size_t line;
} php_dom_html_node_line;

int php_dom_shim_html_diagnostics(const char *html, size_t length, int no_implied,
                                  int utf8_input,
                                  php_dom_html_error **errors_out,
                                  size_t *error_count_out,
                                  php_dom_html_node_line **lines_out,
                                  size_t *line_count_out);
void php_dom_shim_html_diagnostics_free(php_dom_html_error *errors,
                                        php_dom_html_node_line *lines);
void php_dom_shim_node_set_source_line(xmlNodePtr node, size_t line);

#endif /* PHP_DOM_HTML_DIAGNOSTICS_H */
