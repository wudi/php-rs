/*
 * The libxml2 struct-level helpers ext/dom needs, compiled against the same
 * system headers the linked dylib describes.
 *
 * php-src's ext/dom reaches into `xmlNode`, `xmlDoc`, `xmlNs` and
 * `xmlParserCtxt` directly. Doing that from Rust would hard-code a struct
 * layout; this shim keeps the accessors next to the headers so a dylib/header
 * update cannot silently shift a field. Everything else (tree editing, XPath,
 * C14N, saving) stays a plain libxml2 call in Rust.
 *
 * The error bridge mirrors `php_libxml_error_handler_va` +
 * `php_libxml_internal_error_handler_ex` (ext/libxml/libxml.c): libxml2 emits
 * a message in printf fragments, php strips the trailing newline and only
 * reports when a complete message has arrived.
 */
#include <stdarg.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <strings.h>

#include <libxml/parser.h>
#include <libxml/parserInternals.h>
#include <libxml/tree.h>
#include <libxml/xmlerror.h>
#include <libxml/xmlsave.h>
#include <libxml/globals.h>
#include <libxml/hash.h>
#include <libxml/uri.h>
#include <libxml/HTMLparser.h>
#include <libxml/HTMLtree.h>
#include <libxml/xmlschemas.h>
#include <libxml/xpath.h>
#include <libxml/relaxng.h>

/* ---- node field accessors ---------------------------------------------------------------- */

int php_dom_shim_node_type(const xmlNode *n) { return n ? (int) n->type : 0; }
const xmlChar *php_dom_shim_node_name(const xmlNode *n) { return n ? n->name : NULL; }
xmlNodePtr php_dom_shim_node_children(const xmlNode *n) { return n ? n->children : NULL; }
xmlNodePtr php_dom_shim_node_last(const xmlNode *n) { return n ? n->last : NULL; }
xmlNodePtr php_dom_shim_node_parent(const xmlNode *n) { return n ? n->parent : NULL; }
xmlNodePtr php_dom_shim_node_next(const xmlNode *n) { return n ? n->next : NULL; }
xmlNodePtr php_dom_shim_node_prev(const xmlNode *n) { return n ? n->prev : NULL; }
xmlDocPtr php_dom_shim_node_doc(const xmlNode *n) { return n ? n->doc : NULL; }
xmlChar *php_dom_shim_node_content(const xmlNode *n) { return n ? n->content : NULL; }
xmlNodePtr php_dom_shim_node_properties(const xmlNode *n) { return n ? (xmlNodePtr) n->properties : NULL; }
/* `xmlGetLineNo`: with XML_PARSE_BIG_LINES the number can exceed the
 * `unsigned short line` field. */
int php_dom_shim_node_line(const xmlNode *n) { return n ? (int) xmlGetLineNo(n) : 0; }
xmlNsPtr php_dom_shim_node_ns(const xmlNode *n) { return n ? n->ns : NULL; }
xmlNsPtr php_dom_shim_node_ns_def(const xmlNode *n) { return n ? n->nsDef : NULL; }
void php_dom_shim_node_set_ns_def(xmlNodePtr n, xmlNsPtr ns) { if (n) n->nsDef = ns; }
void php_dom_shim_node_set_ns(xmlNodePtr n, xmlNsPtr ns) { if (n) n->ns = ns; }
void php_dom_shim_node_set_name(xmlNodePtr n, const xmlChar *name) { if (n) n->name = name; }
void php_dom_shim_node_set_content(xmlNodePtr n, xmlChar *content) { if (n) n->content = content; }
void *php_dom_shim_node_private(const xmlNode *n) { return n ? n->_private : NULL; }
void php_dom_shim_node_set_private(xmlNodePtr n, void *p) { if (n) n->_private = p; }

/* `php_dom_next_in_tree_order`: the next node in document order, staying
 * inside `base`'s subtree. */
xmlNodePtr php_dom_shim_next_in_tree_order(xmlNodePtr current, const xmlNode *base)
{
	if (current == NULL) {
		return NULL;
	}
	if (current->children != NULL) {
		return current->children;
	}
	while (current != NULL && current != base) {
		if (current->next != NULL) {
			return current->next;
		}
		current = current->parent;
	}
	return NULL;
}

/* ---- document --------------------------------------------------------------------------- */

const xmlChar *php_dom_shim_doc_version(const xmlDoc *d) { return d ? d->version : NULL; }
void php_dom_shim_doc_set_version(xmlDocPtr d, xmlChar *v) { if (d) d->version = v; }
const xmlChar *php_dom_shim_doc_encoding(const xmlDoc *d) { return d ? d->encoding : NULL; }
void php_dom_shim_doc_set_encoding(xmlDocPtr d, xmlChar *e) { if (d) d->encoding = e; }
int php_dom_shim_doc_standalone(const xmlDoc *d) { return d ? d->standalone : 0; }
void php_dom_shim_doc_set_standalone(xmlDocPtr d, int s) { if (d) d->standalone = s; }
const xmlChar *php_dom_shim_doc_url(const xmlDoc *d) { return d ? d->URL : NULL; }
void php_dom_shim_doc_set_url(xmlDocPtr d, xmlChar *u) { if (d) d->URL = u; }
xmlNodePtr php_dom_shim_doc_children(const xmlDoc *d) { return d ? d->children : NULL; }
xmlDtdPtr php_dom_shim_doc_int_subset(const xmlDoc *d) { return d ? d->intSubset : NULL; }
xmlDtdPtr php_dom_shim_doc_ext_subset(const xmlDoc *d) { return d ? d->extSubset : NULL; }
void php_dom_shim_doc_set_int_subset(xmlDocPtr d, xmlDtdPtr dtd) { if (d) d->intSubset = dtd; }
int php_dom_shim_doc_type(const xmlDoc *d) { return d ? (int) d->type : 0; }
void php_dom_shim_doc_set_type(xmlDocPtr d, int t) { if (d) d->type = (xmlElementType) t; }

/* ---- namespace ------------------------------------------------------------------------- */

const xmlChar *php_dom_shim_ns_href(const xmlNs *ns) { return ns ? ns->href : NULL; }
const xmlChar *php_dom_shim_ns_prefix(const xmlNs *ns) { return ns ? ns->prefix : NULL; }
xmlNsPtr php_dom_shim_ns_next(const xmlNs *ns) { return ns ? ns->next : NULL; }
void php_dom_shim_ns_set_next(xmlNsPtr ns, xmlNsPtr next) { if (ns) ns->next = next; }
xmlDocPtr php_dom_shim_ns_context(const xmlNs *ns) { return ns ? ns->context : NULL; }

/* `php_dom_create_fake_namespace_decl`: a namespace declaration that libxml2
 * does not keep on the element (an `xmlns:*` created via setAttributeNS) is
 * materialised as a stand-alone XML_NAMESPACE_DECL node whose `ns` is a copy. */
xmlNodePtr php_dom_shim_fake_ns_decl_owner(xmlNsPtr orig, xmlNodePtr owner);

xmlNodePtr php_dom_shim_fake_ns_decl(xmlNsPtr orig)
{
	return php_dom_shim_fake_ns_decl_owner(orig, NULL);
}

xmlNodePtr php_dom_shim_fake_ns_decl_owner(xmlNsPtr orig, xmlNodePtr owner)
{
	xmlNodePtr node = xmlNewNode(NULL, orig->prefix != NULL ? orig->prefix : BAD_CAST "xmlns");
	if (node == NULL) {
		return NULL;
	}
	xmlNsPtr ns = xmlNewNs(NULL, orig->href, orig->prefix);
	if (ns == NULL) {
		xmlFreeNode(node);
		return NULL;
	}
	node->type = XML_NAMESPACE_DECL;
	node->ns = ns;
	node->doc = orig->context;
	/* the declaration stands in for a child of the element that owns it, so
	 * `parentNode` and `isConnected` answer from that element */
	node->parent = owner;
	return node;
}

xmlNodePtr php_dom_shim_ns_decl_node(xmlNsPtr ns)
{
	return ns ? (xmlNodePtr) ns : NULL;
}

/* ---- attributes ------------------------------------------------------------------------ */

xmlAttrPtr php_dom_shim_attr_next(const xmlAttr *a) { return a ? a->next : NULL; }
void php_dom_shim_attr_set_ns(xmlAttrPtr a, xmlNsPtr ns) { if (a) a->ns = ns; }
xmlAttrPtr php_dom_shim_attr_prev(const xmlAttr *a) { return a ? a->prev : NULL; }
const xmlChar *php_dom_shim_attr_name(const xmlAttr *a) { return a ? a->name : NULL; }
xmlNodePtr php_dom_shim_attr_children(const xmlAttr *a) { return a ? a->children : NULL; }
xmlNsPtr php_dom_shim_attr_ns(const xmlAttr *a) { return a ? a->ns : NULL; }
xmlNodePtr php_dom_shim_attr_parent(const xmlAttr *a) { return a ? a->parent : NULL; }
int php_dom_shim_attr_atype(const xmlAttr *a) { return a ? (int) a->atype : 0; }

/* ---- DTD / entity ---------------------------------------------------------------------- */

const xmlChar *php_dom_shim_dtd_name(const xmlDtd *d) { return d ? d->name : NULL; }
const xmlChar *php_dom_shim_dtd_external_id(const xmlDtd *d) { return d ? d->ExternalID : NULL; }
const xmlChar *php_dom_shim_dtd_system_id(const xmlDtd *d) { return d ? d->SystemID : NULL; }
void *php_dom_shim_dtd_entities(const xmlDtd *d) { return d ? d->entities : NULL; }
void *php_dom_shim_dtd_pentities(const xmlDtd *d) { return d ? d->pentities : NULL; }
void *php_dom_shim_dtd_notations(const xmlDtd *d) { return d ? d->notations : NULL; }

const xmlChar *php_dom_shim_entity_name(const xmlEntity *e) { return e ? e->name : NULL; }
const xmlChar *php_dom_shim_notation_name(const xmlNotation *n) { return n ? n->name : NULL; }
const xmlChar *php_dom_shim_notation_public_id(const xmlNotation *n) { return n ? n->PublicID : NULL; }
const xmlChar *php_dom_shim_notation_system_id(const xmlNotation *n) { return n ? n->SystemID : NULL; }
const xmlChar *php_dom_shim_entity_orig(const xmlEntity *e) { return e ? e->orig : NULL; }
const xmlChar *php_dom_shim_entity_content(const xmlEntity *e) { return e ? e->content : NULL; }
const xmlChar *php_dom_shim_entity_external_id(const xmlEntity *e) { return e ? e->ExternalID : NULL; }
const xmlChar *php_dom_shim_entity_system_id(const xmlEntity *e) { return e ? e->SystemID : NULL; }
int php_dom_shim_entity_etype(const xmlEntity *e) { return e ? (int) e->etype : 0; }

/* ---- parser context -------------------------------------------------------------------- */

void php_dom_shim_sanitize_parse_ctxt(xmlParserCtxtPtr ctxt);

/* `dom_load_html`: htmlCreate*ParserCtxt + the shared error bridge, exactly
 * like the XML branch (htmlReadMemory installs its own handlers, so the
 * messages would bypass PHP's accumulators). */
xmlParserCtxtPtr php_dom_shim_html_create_ctxt(const char *source, int len, const char *file)
{
	htmlParserCtxtPtr ctxt = (file != NULL)
		? htmlCreateFileParserCtxt(file, NULL)
		: htmlCreateMemoryParserCtxt(source, len);
	return (xmlParserCtxtPtr) ctxt;
}

void php_dom_shim_html_parse(xmlParserCtxtPtr ctxt, int options)
{
	php_dom_shim_sanitize_parse_ctxt(ctxt);
	if (options != 0) {
		htmlCtxtUseOptions(ctxt, options);
	}
	htmlParseDocument((htmlParserCtxtPtr) ctxt);
}

/* `php_dom_finish_loading_document` takes the context's document, so it must
 * be detached before htmlFreeParserCtxt. */
xmlDocPtr php_dom_shim_html_take_doc(xmlParserCtxtPtr ctxt)
{
	xmlDocPtr doc = ctxt != NULL ? ctxt->myDoc : NULL;
	if (ctxt != NULL) {
		ctxt->myDoc = NULL;
	}
	return doc;
}

void php_dom_shim_html_free_ctxt(xmlParserCtxtPtr ctxt)
{
	if (ctxt != NULL) {
		htmlFreeParserCtxt((htmlParserCtxtPtr) ctxt);
	}
}

/* `php_libxml_sanitize_parse_ctxt_options` (ext/libxml/php_libxml.h). */
void php_dom_shim_sanitize_parse_ctxt(xmlParserCtxtPtr ctxt)
{
	ctxt->loadsubset = 0;
	ctxt->validate = 0;
	ctxt->pedantic = 0;
	ctxt->replaceEntities = 0;
	ctxt->linenumbers = 0;
	ctxt->keepBlanks = 1;
	ctxt->options = 0;
}

/* dom_document_parser: a memory parse's base directory keeps its trailing
 * slash, so libxslt reports `file <dir>/ line N`. */
void php_dom_shim_ctxt_set_directory(xmlParserCtxtPtr ctxt, const char *dir)
{
	size_t n = strlen(dir);
	char *with_slash = xmlMalloc(n + 2);
	if (with_slash == NULL) {
		return;
	}
	memcpy(with_slash, dir, n);
	if (n == 0 || dir[n - 1] != '/') {
		with_slash[n++] = '/';
	}
	with_slash[n] = '\0';
	if (ctxt->directory != NULL) {
		xmlFree((char *) ctxt->directory);
	}
	ctxt->directory = (char *) xmlCanonicPath((const xmlChar *) with_slash);
	xmlFree(with_slash);
}

const char *php_dom_shim_ctxt_directory(const xmlParserCtxtPtr ctxt)
{
	return ctxt ? ctxt->directory : NULL;
}

/* dom_document_parser: a memory-parsed document takes the parser's
 * directory as its base URI, which is what libxslt reports as the file. */
void php_dom_shim_doc_inherit_url(xmlDocPtr doc, const xmlParserCtxtPtr ctxt)
{
	if (doc != NULL && doc->URL == NULL && ctxt != NULL && ctxt->directory != NULL) {
		doc->URL = xmlStrdup((const xmlChar *) ctxt->directory);
	}
}

void php_dom_shim_ctxt_set_filename(xmlParserCtxtPtr ctxt, const char *filename)
{
	if (ctxt->input != NULL) {
		if (ctxt->input->filename != NULL) {
			xmlFree((char *) ctxt->input->filename);
		}
		ctxt->input->filename = filename ? xmlStrdup((const xmlChar *) filename) : NULL;
	}
}

/* `php_libxml_ctx_line` and friends read `ctxt->input`, which htmlParserCtxt
 * shares with xmlParserCtxt. */
int php_dom_shim_ctxt_line(const xmlParserCtxtPtr ctxt)
{
	return (ctxt != NULL && ctxt->input != NULL) ? ctxt->input->line : 0;
}

int php_dom_shim_ctxt_col(const xmlParserCtxtPtr ctxt)
{
	return (ctxt != NULL && ctxt->input != NULL) ? ctxt->input->col : 0;
}

const char *php_dom_shim_ctxt_input_filename(const xmlParserCtxtPtr ctxt)
{
	return (ctxt != NULL && ctxt->input != NULL) ? ctxt->input->filename : NULL;
}

int php_dom_shim_ctxt_well_formed(const xmlParserCtxtPtr ctxt) { return ctxt ? ctxt->wellFormed : 0; }
xmlDocPtr php_dom_shim_ctxt_my_doc(const xmlParserCtxtPtr ctxt) { return ctxt ? ctxt->myDoc : NULL; }
void php_dom_shim_ctxt_set_my_doc(xmlParserCtxtPtr ctxt, xmlDocPtr doc) { if (ctxt) ctxt->myDoc = doc; }

/* The SAX error/warning the parser reports go through php's accumulator.
 *
 * `php_libxml_internal_error_handler_ex` buffers printf fragments until a
 * trailing newline arrives, then reports one message. libxml2 hands the SAX
 * callback `ctxt->userData` (which `xmlNewParserCtxt` sets to the context
 * itself); a small stack of active parses keeps the state reachable without
 * trusting that pointer. */
typedef void (*php_dom_shim_error_cb)(int is_warning, const char *msg, int line, void *user);

typedef struct {
	php_dom_shim_error_cb cb;
	void *user;
	char *buffer;
	size_t buffer_len;
	size_t buffer_cap;
	int line;
	xmlParserCtxtPtr ctxt;
	/* report every fragment immediately (a NULL libxml2 callback ctx) */
	int bare;
	/* the callback ctx is a parser with an input: PHP appends
	 * " in Entity, line: N" / " in <file>, line: N" (`php_libxml_ctx_error_level`) */
	int ctx_line;
} php_dom_shim_error_state;

#define PHP_DOM_SHIM_MAX_DEPTH 16
static php_dom_shim_error_state *php_dom_shim_stack[PHP_DOM_SHIM_MAX_DEPTH];
static int php_dom_shim_depth = 0;

static php_dom_shim_error_state *php_dom_shim_top(void)
{
	return php_dom_shim_depth > 0 ? php_dom_shim_stack[php_dom_shim_depth - 1] : NULL;
}

static php_dom_shim_error_state *php_dom_shim_for_ctx(void *ctx)
{
	php_dom_shim_error_state *st = php_dom_shim_top();
	if (st == NULL) {
		return NULL;
	}
	/* compare only: the callback's ctx is the parser context when libxml
	 * passes `userData`, and NULL for document-level errors */
	if (ctx != NULL && st->ctxt != NULL && (xmlParserCtxtPtr) ctx != st->ctxt) {
		int i;
		for (i = php_dom_shim_depth - 1; i >= 0; i--) {
			if (php_dom_shim_stack[i]->ctxt == (xmlParserCtxtPtr) ctx) {
				return php_dom_shim_stack[i];
			}
		}
		return NULL;
	}
	return st;
}

static void php_dom_shim_emit(php_dom_shim_error_state *st, int is_warning, const char *frag, size_t len)
{
	int output = 0;

	if (st == NULL) {
		return;
	}

	/* remove any trailing '\n'; a complete message ends with one */
	while (len > 0 && frag[len - 1] == '\n') {
		len--;
		output = 1;
	}
	if (st->buffer_len + len + 1 > st->buffer_cap) {
		size_t cap = (st->buffer_len + len + 1) * 2;
		char *nb = realloc(st->buffer, cap);
		if (nb == NULL) {
			return;
		}
		st->buffer = nb;
		st->buffer_cap = cap;
	}
	memcpy(st->buffer + st->buffer_len, frag, len);
	st->buffer_len += len;
	st->buffer[st->buffer_len] = '\0';

	if (output) {
		/* `php_libxml_ctx_error_level`: a parser context's message carries
		 * " in Entity, line: N", or " in <file>, line: N" when it has one. The
		 * other accumulators (schema, RelaxNG) report the bare message. */
		if (st->ctx_line) {
			const char *filename = php_dom_shim_ctxt_input_filename(st->ctxt);
			const char *where = filename != NULL ? filename : "Entity";
			char *loc = NULL;
			int loc_len = snprintf(NULL, 0, "%s in %s, line: %d",
				st->buffer, where, st->line);
			if (loc_len >= 0) {
				loc = malloc((size_t) loc_len + 1);
				if (loc == NULL) {
					return;
				}
				snprintf(loc, (size_t) loc_len + 1, "%s in %s, line: %d",
					st->buffer, where, st->line);
				st->cb(is_warning, loc, st->line, st->user);
				free(loc);
			}
		} else {
			st->cb(is_warning, st->buffer, st->line, st->user);
		}
		st->buffer_len = 0;
		if (st->buffer != NULL) {
			st->buffer[0] = '\0';
		}
	}
}

static void php_dom_shim_vreport(php_dom_shim_error_state *st, int is_warning, int line, const char *msg, va_list ap)
{
	char *buf = NULL;
	int len = vsnprintf(NULL, 0, msg, ap);
	if (len < 0) {
		return;
	}
	buf = malloc((size_t) len + 1);
	if (buf == NULL) {
		return;
	}
	{
		va_list ap2;
		va_copy(ap2, ap);
		vsnprintf(buf, (size_t) len + 1, msg, ap2);
		va_end(ap2);
	}
	st->line = line;
	php_dom_shim_emit(st, is_warning, buf, (size_t) len);
	free(buf);
}

static void *php_dom_shim_global_state = NULL;
static void *php_dom_shim_saved_global = NULL;

/* `php_libxml_ctx_error` / `php_libxml_ctx_warning`. Outside a parse context
 * (a document-level error), fall back to the global state installed by
 * `php_dom_shim_set_global_error_handler`. */
static void php_dom_shim_ctx_error(void *ctx, const char *msg, ...)
{
	php_dom_shim_error_state *st = php_dom_shim_for_ctx(ctx);
	va_list ap;
	if (st == NULL) {
		st = (php_dom_shim_error_state *) php_dom_shim_global_state;
	}
	if (st == NULL) {
		return;
	}
	va_start(ap, msg);
	php_dom_shim_vreport(st, 0, st->ctxt != NULL ? php_dom_shim_ctxt_line(st->ctxt) : 0, msg, ap);
	va_end(ap);
}

static void php_dom_shim_ctx_warning(void *ctx, const char *msg, ...)
{
	php_dom_shim_error_state *st = php_dom_shim_for_ctx(ctx);
	va_list ap;
	if (st == NULL) {
		st = (php_dom_shim_error_state *) php_dom_shim_global_state;
	}
	if (st == NULL) {
		return;
	}
	va_start(ap, msg);
	php_dom_shim_vreport(st, 1, st->ctxt != NULL ? php_dom_shim_ctxt_line(st->ctxt) : 0, msg, ap);
	va_end(ap);
}

static void php_dom_shim_global_error(void *ctx, const char *msg, ...)
{
	php_dom_shim_error_state *st = (php_dom_shim_error_state *) php_dom_shim_global_state;
	va_list ap;
	(void) ctx;
	if (st == NULL) {
		return;
	}
	va_start(ap, msg);
	php_dom_shim_vreport(st, 0, 0, msg, ap);
	va_end(ap);
}

void php_dom_shim_set_global_error_handler(php_dom_shim_error_cb cb, void *user)
{
	static php_dom_shim_error_state st;
	memset(&st, 0, sizeof(st));
	st.cb = cb;
	st.user = user;
	php_dom_shim_global_state = &st;
	xmlSetGenericErrorFunc(NULL, php_dom_shim_global_error);
}

void php_dom_shim_clear_global_error_handler(void)
{
	php_dom_shim_global_state = NULL;
	xmlSetGenericErrorFunc(NULL, NULL);
}

static void php_xmlrw_quiet(void *ctx, const char *msg, ...)
{
	(void) ctx;
	(void) msg;
}

/* ext/xmlwriter writes through `xmlOutputBufferCreateIO`; libxml 2.14+ reports
 * a failed write callback through the generic error handler ("I/O error :
 * flush error"), which the reference build's libxml 2.9 does not do. Silence
 * it for the duration of one writer call. */
void php_xmlrw_quiet_errors(int quiet)
{
	if (quiet) {
		xmlSetGenericErrorFunc(NULL, php_xmlrw_quiet);
	} else {
		xmlSetGenericErrorFunc(NULL, php_dom_shim_global_state != NULL ? php_dom_shim_global_error : NULL);
	}
}

/* Push a parse context's error state on the stack; pop with
 * `php_dom_shim_pop_errors`.
 *
 * `bare` reproduces a NULL callback ctx, which is what ext/libxml installs for
 * `xmlReadMemory`/`xmlReadFile` (SimpleXML): libxml2 then calls the handler
 * once per fragment, so `php_libxml_internal_error_handler_ex` reports each
 * piece separately instead of waiting for the trailing newline. A *parser*
 * context (ext/dom) buffers as before. */
void php_dom_shim_push_errors_ex(xmlParserCtxtPtr ctxt, php_dom_shim_error_cb cb, void *user, int bare)
{
	php_dom_shim_error_state *st;
	if (ctxt == NULL || php_dom_shim_depth >= PHP_DOM_SHIM_MAX_DEPTH) {
		return;
	}
	st = malloc(sizeof(php_dom_shim_error_state));
	if (st == NULL) {
		return;
	}
	memset(st, 0, sizeof(*st));
	st->cb = cb;
	st->user = user;
	st->ctxt = bare ? NULL : ctxt;
	st->bare = bare;
	/* `php_libxml_ctx_error_level` only appends a location when the context
	 * has an input; the schema/RelaxNG accumulators have no context at all,
	 * and a bare parse reports through the default arm (no suffix) */
	st->ctx_line = (!bare && ctxt != NULL && ctxt->input != NULL);
	if (bare) {
		/* A NULL callback context means libxml2's *global* error function is
		 * what reports the message fragments (ext/libxml installs one). Point
		 * it at this state so every fragment lands in the same buffer. */
		php_dom_shim_saved_global = php_dom_shim_global_state;
		php_dom_shim_global_state = st;
		xmlSetGenericErrorFunc(NULL, php_dom_shim_global_error);
	}
	php_dom_shim_stack[php_dom_shim_depth++] = st;

	/* A bare context reports through the global handler only (see above), so
	 * the SAX handlers keep their defaults. */
	if (bare) {
		return;
	}
	/* ctxt->vctxt.error/warning carry a separate userData (the validation
	 * context), which libxml2 passes as the callback ctx. */
	ctxt->vctxt.userData = ctxt;
	if (ctxt->vctxt.error != NULL) {
		ctxt->vctxt.error = php_dom_shim_ctx_error;
		ctxt->vctxt.warning = php_dom_shim_ctx_warning;
	}
	if (ctxt->sax != NULL) {
		ctxt->sax->error = php_dom_shim_ctx_error;
		ctxt->sax->warning = php_dom_shim_ctx_warning;
	}
}

void php_dom_shim_pop_errors(xmlParserCtxtPtr ctxt)
{
	if (php_dom_shim_depth > 0) {
		php_dom_shim_error_state *st = php_dom_shim_stack[--php_dom_shim_depth];
		(void) ctxt;
		if (st->bare) {
			php_dom_shim_global_state = php_dom_shim_saved_global;
			xmlSetGenericErrorFunc(NULL, php_dom_shim_global_state != NULL ? php_dom_shim_global_error : NULL);
		}
		free(st->buffer);
		free(st);
	}
}

/* ---- structured errors (libxml_use_internal_errors) ------------------------------------- */

/* `php_libxml_structured_error_handler` (ext/libxml/libxml.c): with internal
 * errors on, ext/libxml installs this as libxml2's global structured handler.
 * libxml2 prefers it over a parser context's `sax->error`, which is how the
 * warning path is silenced and the rich error (level/code/column) is kept. */
typedef void (*php_dom_shim_structured_cb)(int level, int code, int column,
	const char *message, const char *file, int line, void *user);

static php_dom_shim_structured_cb php_dom_shim_structured_handler = NULL;
static void *php_dom_shim_structured_user = NULL;

#if LIBXML_VERSION >= 21200
static void php_dom_shim_structured(void *user, const xmlError *error)
#else
static void php_dom_shim_structured(void *user, xmlErrorPtr error)
#endif
{
	if (php_dom_shim_structured_handler == NULL || error == NULL) {
		return;
	}
	php_dom_shim_structured_handler(error->level, error->code, error->int2,
		error->message, error->file, error->line, user);
}

/* NULL installs, NULL clears (`xmlSetStructuredErrorFunc(NULL, NULL)`). */
void php_dom_shim_set_structured_errors(php_dom_shim_structured_cb cb, void *user)
{
	php_dom_shim_structured_handler = cb;
	php_dom_shim_structured_user = user;
	xmlSetStructuredErrorFunc(cb != NULL ? user : NULL,
		cb != NULL ? php_dom_shim_structured : NULL);
}

/* `xmlGetLastError`: the error `libxml_get_last_error()` reports when the
 * internal list is not in use. Returns 0 when there is none. */
int php_dom_shim_get_last_error(int *level, int *code, int *column,
	const char **message, const char **file, int *line)
{
	const xmlError *error = xmlGetLastError();

	if (error == NULL) {
		return 0;
	}
	if (level != NULL) *level = error->level;
	if (code != NULL) *code = error->code;
	if (column != NULL) *column = error->int2;
	if (message != NULL) *message = error->message;
	if (file != NULL) *file = error->file;
	if (line != NULL) *line = error->line;
	return 1;
}

/* ---- serialisation -------------------------------------------------------------------- */

typedef struct {
	char *data;
	size_t len;
	size_t cap;
} php_dom_shim_buf;

static int php_dom_shim_write(void *context, const char *buffer, int len)
{
	php_dom_shim_buf *b = (php_dom_shim_buf *) context;
	if (len <= 0) {
		return 0;
	}
	if (b->len + (size_t) len + 1 > b->cap) {
		size_t cap = (b->len + (size_t) len + 1) * 2;
		char *nb = realloc(b->data, cap);
		if (nb == NULL) {
			return -1;
		}
		b->data = nb;
		b->cap = cap;
	}
	memcpy(b->data + b->len, buffer, (size_t) len);
	b->len += (size_t) len;
	b->data[b->len] = '\0';
	return len;
}

/* `php_libxml_default_dump_node_to_str`. */
char *php_dom_shim_dump_node(xmlDocPtr doc, xmlNodePtr node, int format, const char *encoding, size_t *out_len)
{
	php_dom_shim_buf b = {NULL, 0, 0};
	xmlOutputBufferPtr buf = xmlOutputBufferCreateIO(php_dom_shim_write, NULL, &b, NULL);
	int status;

	if (buf == NULL) {
		return NULL;
	}
	xmlNodeDumpOutput(buf, doc, node, 0, format, encoding);
	status = xmlOutputBufferFlush(buf);
	xmlOutputBufferClose(buf);
	if (status < 0) {
		free(b.data);
		return NULL;
	}
	if (b.data == NULL) {
		b.data = malloc(1);
		if (b.data == NULL) {
			return NULL;
		}
		b.data[0] = '\0';
	}
	*out_len = b.len;
	return b.data;
}

/* `php_libxml_default_dump_doc_to_str`. */
char *php_dom_shim_dump_doc(xmlDocPtr doc, int options, const char *encoding, size_t *out_len)
{
	php_dom_shim_buf b = {NULL, 0, 0};
	xmlSaveCtxtPtr ctxt = xmlSaveToIO(php_dom_shim_write, NULL, &b, encoding, options);
	long status;

	if (ctxt == NULL) {
		return NULL;
	}
	status = xmlSaveDoc(ctxt, doc);
	status |= xmlSaveClose(ctxt);
	if (status < 0) {
		free(b.data);
		return NULL;
	}
	if (b.data == NULL) {
		b.data = malloc(1);
		if (b.data == NULL) {
			return NULL;
		}
		b.data[0] = '\0';
	}
	*out_len = b.len;
	return b.data;
}

/* `xmlSaveNoEmptyTags` is a global the DOM methods flip around a save. */
void php_dom_shim_set_save_no_empty_tags(int v) { xmlSaveNoEmptyTags = v; }
int php_dom_shim_get_save_no_empty_tags(void) { return xmlSaveNoEmptyTags; }

/* `xmlNodeDumpOutput` for `save()`/`saveXMLFile()` targets. */
int php_dom_shim_dump_node_to_file(const char *filename, xmlDocPtr doc, xmlNodePtr node, int format, const char *encoding)
{
	xmlOutputBufferPtr out = xmlOutputBufferCreateFilename(filename, NULL, 0);
	if (out == NULL) {
		return -1;
	}
	xmlNodeDumpOutput(out, doc, node, 0, format, encoding);
	return xmlOutputBufferClose(out);
}

/* ---- HTML ----------------------------------------------------------------------------- */

int php_dom_shim_is_html_doc(const xmlDoc *d)
{
	return d != NULL && d->type == XML_HTML_DOCUMENT_NODE;
}

/* ---- namespaces bookkeeping --------------------------------------------------------------- */

/* `xmlNewNs` on a node stores the declaration, but for a namespace created for
 * an attribute libxml2 may keep it only on the doc's `oldNs` list. These
 * helpers expose that list so the declarations PHP created survive. */
xmlNsPtr php_dom_shim_doc_old_ns(const xmlDoc *d) { return d ? d->oldNs : NULL; }
void php_dom_shim_doc_set_old_ns(xmlDocPtr d, xmlNsPtr ns) { if (d) d->oldNs = ns; }

xmlNsPtr php_dom_shim_new_ns(xmlNodePtr node, const xmlChar *href, const xmlChar *prefix)
{
	return xmlNewNs(node, href, prefix);
}

/* Remove the first namespace with this href+prefix from an element's nsDef
 * (used when an `xmlns:*` attribute is removed again). */
void php_dom_shim_remove_ns_decl(xmlNodePtr node, const xmlChar *href, const xmlChar *prefix)
{
	xmlNsPtr ns, prev = NULL;
	if (node == NULL) {
		return;
	}
	for (ns = node->nsDef; ns != NULL; ns = ns->next) {
		if (xmlStrEqual(ns->href, href) && xmlStrEqual(ns->prefix, prefix)) {
			if (prev == NULL) {
				node->nsDef = ns->next;
			} else {
				prev->next = ns->next;
			}
			ns->next = NULL;
			xmlFreeNs(ns);
			return;
		}
		prev = ns;
	}
}

/* `DOMDocument::saveHTML()`: libxml2's HTML dumper into a PHP buffer.
 * `node` NULL dumps the whole document (`htmlDocDumpMemoryFormat`). */
char *php_dom_shim_save_html(xmlDocPtr doc, xmlNodePtr node, int format, size_t *out_len)
{
	php_dom_shim_buf b = {NULL, 0, 0};
	xmlOutputBufferPtr out;

	if (node == NULL) {
		xmlChar *mem = NULL;
		int size = 0;
		htmlDocDumpMemoryFormat(doc, &mem, &size, format);
		if (size <= 0 || mem == NULL) {
			if (mem != NULL) {
				xmlFree(mem);
			}
			return NULL;
		}
		*out_len = (size_t) size;
		return (char *) mem;
	}

	{
		xmlBufferPtr buf = xmlBufferCreate();
		if (buf == NULL) {
			return NULL;
		}
		out = xmlOutputBufferCreateBuffer(buf, NULL);
		if (out == NULL) {
			xmlBufferFree(buf);
			return NULL;
		}
	}
	if (node->type == XML_DOCUMENT_FRAG_NODE) {
		xmlNodePtr cur;
		for (cur = node->children; cur != NULL; cur = cur->next) {
			htmlNodeDumpFormatOutput(out, doc, cur, NULL, format);
		}
	} else {
		htmlNodeDumpFormatOutput(out, doc, node, NULL, format);
	}
	{
		const xmlChar *mem = xmlOutputBufferGetContent(out);
		size_t size = xmlOutputBufferGetSize(out);
		if (mem == NULL || size == 0) {
			xmlOutputBufferClose(out);
			return NULL;
		}
		b.data = malloc(size + 1);
		if (b.data != NULL) {
			memcpy(b.data, mem, size);
			b.data[size] = '\0';
			b.len = size;
		}
	}
	xmlOutputBufferClose(out);
	*out_len = b.len;
	return b.data;
}

/* The DTD's `[ ... ]` internal subset, for
 * `DOMDocumentType::$internalSubset` (php_dom.c's
 * `dom_documenttype_internal_subset_read`). */
char *php_dom_shim_dtd_internal_subset(xmlDocPtr doc, xmlDtdPtr dtd, size_t *out_len)
{
	php_dom_shim_buf b = {NULL, 0, 0};
	xmlBufferPtr buf;
	xmlOutputBufferPtr out;
	const xmlChar *mem;
	size_t size;

	(void) doc;
	buf = xmlBufferCreate();
	if (buf == NULL) {
		return NULL;
	}
	out = xmlOutputBufferCreateBuffer(buf, NULL);
	if (out == NULL) {
		xmlBufferFree(buf);
		return NULL;
	}
	/* `dom_documenttype_internal_subset_read`: every child of the DTD's
	 * internal subset, concatenated */
	{
		xmlNodePtr cur = ((xmlNodePtr) dtd)->children;
		while (cur != NULL) {
			xmlNodeDumpOutput(out, NULL, cur, 0, 0, NULL);
			cur = cur->next;
		}
	}
	mem = xmlOutputBufferGetContent(out);
	size = xmlOutputBufferGetSize(out);
	if (mem != NULL && size != 0) {
		b.data = malloc(size + 1);
		if (b.data != NULL) {
			memcpy(b.data, mem, size);
			b.data[size] = '\0';
			b.len = size;
		}
	}
	xmlOutputBufferClose(out);
	*out_len = b.len;
	return b.data;
}

/* `dom_get_valid_file_path` (document.c): resolve a URI/filename the way the
 * reference does before handing it to libxml2's file parser. */
char *php_dom_shim_valid_file_path(const char *source)
{
	xmlURI *uri;
	xmlChar *escsource;
	char *file_dest = NULL;
	int isFileUri = 0;
	const char *src = source;

	uri = xmlCreateURI();
	if (uri == NULL) {
		return NULL;
	}
	escsource = xmlURIEscapeStr(BAD_CAST source, BAD_CAST ":");
	xmlParseURIReference(uri, (char *) escsource);
	xmlFree(escsource);

	if (uri->scheme != NULL) {
		if (strncasecmp(source, "file:///", 8) == 0) {
			isFileUri = 1;
			src += 7;
		} else if (strncasecmp(source, "file://localhost/", 17) == 0) {
			isFileUri = 1;
			src += 16;
		}
	}

	file_dest = (char *) src;
	if (uri->scheme == NULL || isFileUri) {
		char resolved[4096];
		if (realpath(src, resolved) == NULL) {
			xmlFreeURI(uri);
			return NULL;
		}
		file_dest = strdup(resolved);
	} else {
		file_dest = strdup(src);
	}

	xmlFreeURI(uri);
	return file_dest;
}

/* `uri->scheme != NULL` after parsing `source` as ext/xmlreader and
 * ext/xmlwriter do before resolving a path. */
int php_xmlrw_uri_has_scheme(const char *source)
{
	xmlURI *uri;
	xmlChar *escsource;
	int has_scheme;

	uri = xmlCreateURI();
	if (uri == NULL) {
		return 0;
	}
	escsource = xmlURIEscapeStr(BAD_CAST source, BAD_CAST ":");
	if (escsource != NULL) {
		xmlParseURIReference(uri, (char *) escsource);
		xmlFree(escsource);
	}
	has_scheme = uri->scheme != NULL;
	xmlFreeURI(uri);
	return has_scheme;
}

/* `VCWD_GETCWD` for the memory-parser's base directory. */
char *php_dom_shim_getcwd(void)
{
	char buf[4096];
	return getcwd(buf, sizeof(buf)) != NULL ? strdup(buf) : NULL;
}

/* `php_dom_libxml_hash_iter` (ext/dom/dom_iterators.c): the index-th entry of
 * a libxml2 hash table, in `xmlHashScan` order. */
typedef struct {
	int index;
	int cur;
	xmlNodePtr node;
} php_dom_shim_hash_iter_state;

static void php_dom_shim_hash_scan_cb(void *payload, void *data, const xmlChar *name)
{
	php_dom_shim_hash_iter_state *st = (php_dom_shim_hash_iter_state *) data;
	(void) name;
	if (st->node != NULL) {
		return;
	}
	if (st->cur == st->index) {
		st->node = (xmlNodePtr) payload;
	} else {
		st->cur++;
	}
}

xmlNodePtr php_dom_shim_hash_iter(void *ht, int index)
{
	php_dom_shim_hash_iter_state st;
	int htsize;

	if (ht == NULL) {
		return NULL;
	}
	htsize = xmlHashSize((xmlHashTablePtr) ht);
	if (htsize <= 0 || index < 0 || index >= htsize) {
		return NULL;
	}
	st.cur = 0;
	st.index = index;
	st.node = NULL;
	xmlHashScan((xmlHashTablePtr) ht, php_dom_shim_hash_scan_cb, &st);
	return st.node;
}

/* `create_notation` (dom_iterators.c): notations are entities in disguise. */
xmlNodePtr php_dom_shim_create_notation(
	const xmlChar *name, const xmlChar *external_id, const xmlChar *system_id)
{
	xmlEntityPtr ret = xmlMalloc(sizeof(xmlEntity));
	if (ret == NULL) {
		return NULL;
	}
	memset(ret, 0, sizeof(xmlEntity));
	ret->type = XML_NOTATION_NODE;
	ret->name = xmlStrdup(name);
	ret->ExternalID = external_id != NULL ? xmlStrdup(external_id) : NULL;
	ret->SystemID = system_id != NULL ? xmlStrdup(system_id) : NULL;
	return (xmlNodePtr) ret;
}

/* `node_list_unlink` (php_dom.c): unlink every userland-referenced node in a
 * list before it is freed with its parent. */
void php_dom_shim_free_notation(xmlNodePtr node)
{
	xmlEntityPtr entity = (xmlEntityPtr) node;
	if (entity->name != NULL) {
		xmlFree((char *) entity->name);
	}
	if (entity->ExternalID != NULL) {
		xmlFree((char *) entity->ExternalID);
	}
	if (entity->SystemID != NULL) {
		xmlFree((char *) entity->SystemID);
	}
	xmlFree(node);
}

/* `/usr/include/libxml2/libxml/globals.h` defines xmlFree, xmlMalloc and
 * xmlRealloc as macros over function-pointer globals. Binding those names from
 * Rust gives the *address of the pointer*, so every allocation helper goes
 * through these wrappers instead. */
void php_dom_shim_xml_free(void *p)
{
	if (p != NULL) {
		xmlFree(p);
	}
}

xmlChar *php_dom_shim_xml_strdup(const xmlChar *s)
{
	return s != NULL ? xmlStrdup(s) : NULL;
}

/* ---- schema / RelaxNG validation ------------------------------------------------------ */

static void php_dom_shim_schema_error(void *ctx, const char *msg, ...)
{
	va_list ap;
	(void) ctx;
	va_start(ap, msg);
	{
		php_dom_shim_error_state *st = (php_dom_shim_error_state *) php_dom_shim_global_state;
		if (st != NULL) {
			php_dom_shim_vreport(st, 0, 0, msg, ap);
		}
	}
	va_end(ap);
}

/* `DOMDocument::schemaValidate[Source]`. */
int php_dom_shim_schema_validate(xmlDocPtr doc, const char *source, int is_file, int flags)
{
	xmlSchemaParserCtxtPtr parser;
	xmlSchemaPtr sptr;
	xmlSchemaValidCtxtPtr vptr;
	int is_valid;

	if (is_file) {
		parser = xmlSchemaNewParserCtxt(source);
	} else {
		parser = xmlSchemaNewMemParserCtxt(source, (int) strlen(source));
	}
	if (parser == NULL) {
		return -1;
	}
	xmlSchemaSetParserErrors(parser,
		(xmlSchemaValidityErrorFunc) php_dom_shim_schema_error,
		(xmlSchemaValidityWarningFunc) php_dom_shim_schema_error,
		parser);
	sptr = xmlSchemaParse(parser);
	xmlSchemaFreeParserCtxt(parser);
	if (sptr == NULL) {
		return -1;
	}
	vptr = xmlSchemaNewValidCtxt(sptr);
	if (vptr == NULL) {
		xmlSchemaFree(sptr);
		return -1;
	}
	if (flags & XML_SCHEMA_VAL_VC_I_CREATE) {
		xmlSchemaSetValidOptions(vptr, XML_SCHEMA_VAL_VC_I_CREATE);
	}
	xmlSchemaSetValidErrors(vptr,
		(xmlSchemaValidityErrorFunc) php_dom_shim_schema_error,
		(xmlSchemaValidityWarningFunc) php_dom_shim_schema_error,
		vptr);
	is_valid = xmlSchemaValidateDoc(vptr, doc);
	xmlSchemaFree(sptr);
	xmlSchemaFreeValidCtxt(vptr);
	return is_valid;
}

/* `DOMDocument::relaxNGValidate[Source]`. */
int php_dom_shim_relaxng_validate(xmlDocPtr doc, const char *source)
{
	xmlRelaxNGParserCtxtPtr parser;
	xmlRelaxNGPtr sptr;
	xmlRelaxNGValidCtxtPtr vptr;
	int is_valid;

	parser = xmlRelaxNGNewMemParserCtxt(source, (int) strlen(source));
	if (parser == NULL) {
		return -1;
	}
	xmlRelaxNGSetParserErrors(parser,
		(xmlRelaxNGValidityErrorFunc) php_dom_shim_schema_error,
		(xmlRelaxNGValidityWarningFunc) php_dom_shim_schema_error,
		parser);
	sptr = xmlRelaxNGParse(parser);
	xmlRelaxNGFreeParserCtxt(parser);
	if (sptr == NULL) {
		return -1;
	}
	vptr = xmlRelaxNGNewValidCtxt(sptr);
	if (vptr == NULL) {
		xmlRelaxNGFree(sptr);
		return -1;
	}
	xmlRelaxNGSetValidErrors(vptr,
		(xmlRelaxNGValidityErrorFunc) php_dom_shim_schema_error,
		(xmlRelaxNGValidityWarningFunc) php_dom_shim_schema_error,
		vptr);
	is_valid = xmlRelaxNGValidateDoc(vptr, doc);
	xmlRelaxNGFree(sptr);
	xmlRelaxNGFreeValidCtxt(vptr);
	return is_valid;
}

/* `dom_reconcile_ns_internal` (php_dom.c): drop a namespace declaration the
 * new node carries when an ancestor already declares it, so
 * `createElementNS` on a detached node does not re-declare it at append time.
 * The removed declaration moves to the document's oldNs list, which is why
 * `xmlFreeNs` is not called here. */
static void php_dom_shim_reconcile_ns_internal(xmlDocPtr doc, xmlNodePtr node, xmlNodePtr search_parent)
{
	xmlNsPtr cur, next, prev = NULL;

	if (node->nsDef == NULL || search_parent == NULL) {
		return;
	}
	for (cur = node->nsDef; cur != NULL; cur = next) {
		next = cur->next;
		if (cur->href != NULL) {
			xmlNsPtr found = xmlSearchNsByHref(doc, search_parent, cur->href);
			if (found != NULL
				&& (cur->prefix == NULL || xmlStrEqual(found->prefix, cur->prefix))) {
				cur->next = NULL;
				if (prev == NULL) {
					node->nsDef = next;
				} else {
					prev->next = next;
				}
				/* keep the declaration alive: it may still be referenced */
				cur->next = doc->oldNs;
				doc->oldNs = cur;
				cur = prev;
			}
		}
		prev = cur;
	}
}

/* `dom_reconcile_ns`: reconcile one element's declarations, then libxml2's
 * own fixup for the subtree. */
void php_dom_shim_reconcile_ns(xmlDocPtr doc, xmlNodePtr node)
{
	if (doc == NULL || node == NULL) {
		return;
	}
	if (node->type == XML_ELEMENT_NODE) {
		php_dom_shim_reconcile_ns_internal(doc, node, node->parent);
		xmlReconciliateNs(doc, node);
	}
}

/* `dom_reconcile_ns_list`: walk a just-inserted range. */
void php_dom_shim_reconcile_ns_list(xmlDocPtr doc, xmlNodePtr node, xmlNodePtr last)
{
	xmlNodePtr search_parent;

	if (doc == NULL || node == NULL) {
		return;
	}
	search_parent = node->parent;
	for (;;) {
		if (node->type == XML_ELEMENT_NODE) {
			php_dom_shim_reconcile_ns_internal(doc, node, search_parent);
			if (node->children != NULL) {
				xmlNodePtr c = node->children;
				xmlNodePtr stop = node->last;
				for (;;) {
					if (c->type == XML_ELEMENT_NODE) {
						php_dom_shim_reconcile_ns_internal(doc, c, search_parent);
					}
					if (c == stop) {
						break;
					}
					c = c->next;
				}
			}
		}
		if (node == last) {
			break;
		}
		node = node->next;
	}
	xmlReconciliateNs(doc, node == NULL ? last : node);
}

/* `dom_get_nsdecl` (php_dom.c): the element's `xmlns` declaration with this
 * prefix (NULL/empty = the default one). */
xmlNsPtr php_dom_shim_get_nsdecl(xmlNodePtr node, const xmlChar *local_name)
{
	xmlNsPtr cur;
	if (node == NULL) {
		return NULL;
	}
	for (cur = node->nsDef; cur != NULL; cur = cur->next) {
		if (local_name == NULL || local_name[0] == '\0') {
			if (cur->prefix == NULL && cur->href != NULL) {
				return cur;
			}
		} else if (cur->prefix != NULL && xmlStrEqual(local_name, cur->prefix)) {
			return cur;
		}
	}
	return NULL;
}

/* `setAttributeNS` for the legacy API: a `xmlns`/`xmlns:*` name with the
 * xmlns namespace URI declares a namespace, not an attribute. Returns 0 on
 * success, NAMESPACE_ERR (14) when the declaration cannot be made. */
int php_dom_shim_set_attribute_ns_legacy(
	xmlNodePtr elem, const xmlChar *uri, const xmlChar *prefix,
	const xmlChar *local_name, const xmlChar *value)
{
	int is_xmlns = 0;
	xmlNsPtr nsptr;

	if (xmlStrEqual(prefix, BAD_CAST "xmlns")
		|| (prefix == NULL && xmlStrEqual(local_name, BAD_CAST "xmlns"))) {
		if (!xmlStrEqual(uri, BAD_CAST "http://www.w3.org/2000/xmlns/")) {
			return 14;
		}
		is_xmlns = 1;
	}
	if (is_xmlns) {
		nsptr = php_dom_shim_get_nsdecl(elem, prefix == NULL ? NULL : local_name);
		if (nsptr == NULL) {
			xmlNewNs(elem, value, prefix == NULL ? NULL : local_name);
		} else if (nsptr->href != NULL) {
			xmlFree(BAD_CAST nsptr->href);
			nsptr->href = xmlStrdup(value);
		}
		if (elem->doc != NULL) {
			xmlReconciliateNs(elem->doc, elem);
		}
		return 0;
	}
	nsptr = xmlSearchNsByHref(elem->doc, elem, uri);
	if (nsptr == NULL) {
		nsptr = xmlNewNs(elem, uri, prefix);
	}
	if (nsptr == NULL) {
		return 14;
	}
	if (xmlSetNsProp(elem, nsptr, local_name, value) == NULL) {
		return 14;
	}
	if (elem->doc != NULL) {
		xmlReconciliateNs(elem->doc, elem);
	}
	return 0;
}

/* ---- misc ----------------------------------------------------------------------------- */

void php_dom_shim_init(void)
{
	xmlInitParser();
}

/* Is this namespace the XHTML namespace? (`php_dom_ns_is_html_and_document_is_html`) */
int php_dom_shim_ns_is_html(const xmlNode *n)
{
	return n != NULL && n->ns != NULL && n->ns->href != NULL
		&& xmlStrEqual(n->ns->href, BAD_CAST "http://www.w3.org/1999/xhtml");
}

void php_dom_shim_push_errors(xmlParserCtxtPtr ctxt, php_dom_shim_error_cb cb, void *user)
{
	php_dom_shim_push_errors_ex(ctxt, cb, user, 0);
}

/* `php_libxml_attr_value`: the fast path for a single text child. */
xmlChar *php_dom_shim_attr_value(const xmlAttr *attr, int *should_free)
{
	*should_free = 0;
	if (attr->children == NULL) {
		return BAD_CAST "";
	}
	if (attr->children->type == XML_TEXT_NODE && attr->children->next == NULL) {
		if (attr->children->content == NULL) {
			return BAD_CAST "";
		}
		return attr->children->content;
	}
	{
		xmlChar *value = xmlNodeGetContent((const xmlNode *) attr);
		if (value == NULL) {
			return BAD_CAST "";
		}
		*should_free = 1;
		return value;
	}
}

/* `sxe->xpath->namespaces` / `nsNr` (xpath.h: xmlXPathContext). SimpleXML
 * installs the node's in-scope namespaces around a single evaluation, then
 * clears them; ext/dom never touches these fields, so the accessor lives here
 * beside the other struct accessors. */
void php_dom_shim_xpath_set_namespaces(xmlXPathContextPtr ctxt, xmlNsPtr *ns, int nr)
{
	if (ctxt == NULL) {
		return;
	}
	ctxt->namespaces = ns;
	ctxt->nsNr = nr;
}

/* `php_libxml_default_dump_doc_to_file`: the whole document to a file, with
 * libxml2's format switch. SimpleXML's `asXML($filename)` uses it. */
int php_dom_shim_dump_doc_to_file(const char *filename, xmlDocPtr doc, int format, const char *encoding)
{
	return (int) xmlSaveFormatFileEnc(filename, doc, encoding, format);
}

/* `php_libxml_node_free_list`'s doc-less child arm (ext/libxml/libxml.c): the
 * node survives through a userland wrapper, so it is unlinked from the parent
 * and its namespaces are re-declared on itself before the parent is freed.
 * libxml2 < 2.13 needs the dummy document because xmlReconciliateNs() creates
 * the declarations through the document; the resulting oldNs are moved to
 * the node's own nsDef. */
void php_dom_shim_reconcile_docless(xmlNodePtr node)
{
	xmlDoc dummy;

	memset(&dummy, 0, sizeof(dummy));
	dummy.type = XML_DOCUMENT_NODE;
	node->doc = &dummy;
	xmlReconciliateNs(&dummy, node);
	node->doc = NULL;
	if (dummy.oldNs != NULL) {
		xmlNsPtr last = dummy.oldNs;
		while (last->next != NULL) {
			last = last->next;
		}
		last->next = node->nsDef;
		node->nsDef = dummy.oldNs;
	}
}
