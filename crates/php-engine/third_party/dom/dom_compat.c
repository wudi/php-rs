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
#include <sys/param.h>

#include <libxml/c14n.h>
#include <libxml/dict.h>
#include <libxml/entities.h>
#include <libxml/parser.h>
#include <libxml/parserInternals.h>
#include <libxml/tree.h>
#include <libxml/xmlerror.h>
#include <libxml/xmlsave.h>
#include <libxml/globals.h>
#include <libxml/hash.h>
#include <libxml/HTMLtree.h>
#include <libxml/uri.h>
#include <libxml/HTMLparser.h>
#include <libxml/HTMLtree.h>
#include <libxml/xmlschemas.h>
#include <libxml/xpath.h>
#include <libxml/relaxng.h>

/* ---- node field accessors ---------------------------------------------------------------- */

int php_dom_shim_node_type(const xmlNode *n) { return n ? (int) n->type : 0; }
int php_dom_shim_is_predefined_entity(const xmlNode *n)
{
	return n && n->type == XML_ENTITY_DECL
		&& ((const xmlEntity *) n)->etype == XML_INTERNAL_PREDEFINED_ENTITY;
}
void php_dom_shim_set_node_type(xmlNodePtr n, int t) { if (n) n->type = (xmlElementType) t; }
const xmlChar *php_dom_shim_node_name(const xmlNode *n) { return n ? n->name : NULL; }
xmlNodePtr php_dom_shim_node_children(const xmlNode *n) { return n ? n->children : NULL; }
void php_dom_shim_clear_node_children(xmlNodePtr n)
{
	xmlFreeNodeList(n->children);
	n->children = n->last = NULL;
}
void php_dom_shim_retain_node_namespaces(xmlNodePtr n)
{
	xmlDocPtr doc = n->doc;
	if (doc == NULL || n->nsDef == NULL) {
		return;
	}
	if (doc->oldNs == NULL) {
		/* Keep libxml's predefined xml declaration at the head. */
		xmlSearchNs(doc, n, BAD_CAST "xml");
		if (doc->oldNs == NULL) {
			return;
		}
	}
	xmlNsPtr tail = n->nsDef;
	while (tail->next != NULL) {
		tail = tail->next;
	}
	tail->next = doc->oldNs->next;
	doc->oldNs->next = n->nsDef;
	n->nsDef = NULL;
}
/* Modern namespace bindings live on the destination document, including
 * bindings inherited from an ancestor outside the adopted subtree. */
static xmlNsPtr php_dom_adopt_namespace(xmlDocPtr target, xmlNodePtr node, xmlNsPtr source)
{
	if (source == NULL) {
		return NULL;
	}
	xmlNsPtr head = xmlSearchNs(target, node, BAD_CAST "xml");
	if (head == NULL) {
		return NULL;
	}
	for (xmlNsPtr ns = head; ns != NULL; ns = ns->next) {
		if (xmlStrEqual(ns->prefix, source->prefix) && xmlStrEqual(ns->href, source->href)) {
			return ns;
		}
	}
	xmlNsPtr ns = xmlNewNs(NULL, source->href, source->prefix);
	if (ns != NULL) {
		ns->next = head->next;
		head->next = ns;
	}
	return ns;
}

void php_dom_shim_fix_adopted_node(xmlDocPtr source, xmlDocPtr target, xmlNodePtr node, int modern)
{
	if (modern && (node->type == XML_ELEMENT_NODE || node->type == XML_ATTRIBUTE_NODE)) {
		node->ns = php_dom_adopt_namespace(target, node, node->ns);
	}
#if LIBXML_VERSION < 21300
	if (modern && node->type == XML_ENTITY_REF_NODE) {
		/* References borrow the declaration's children and content. */
		node->children = node->last = NULL;
		node->content = NULL;
	}
	if (source != NULL && source->dict != NULL && source->dict != target->dict) {
		if (node->name != NULL && xmlDictOwns(source->dict, node->name) == 1) {
			node->name = target->dict != NULL
				? xmlDictLookup(target->dict, node->name, -1)
				: xmlStrdup(node->name);
		}
		if (node->type != XML_ATTRIBUTE_NODE && node->type != XML_ENTITY_REF_NODE
			&& node->content != NULL && xmlDictOwns(source->dict, node->content) == 1) {
			node->content = xmlStrdup(node->content);
		}
	}
#endif
}
xmlNodePtr php_dom_shim_node_last(const xmlNode *n) { return n ? n->last : NULL; }
xmlNodePtr php_dom_shim_node_parent(const xmlNode *n) { return n ? n->parent : NULL; }
void php_dom_shim_node_set_parent(xmlNodePtr n, xmlNodePtr parent) { if (n) n->parent = parent; }
xmlNodePtr php_dom_shim_node_next(const xmlNode *n) { return n ? n->next : NULL; }
xmlNodePtr php_dom_shim_node_prev(const xmlNode *n) { return n ? n->prev : NULL; }
/* `dom_html_document_title_write`: insert a created node as the first child. */
void php_dom_shim_insert_first_child(xmlNodePtr parent, xmlNodePtr child)
{
	if (parent == NULL || child == NULL) return;
	child->parent = parent;
	if (parent->children == NULL) {
		parent->last = child;
	} else {
		child->next = parent->children;
		parent->children->prev = child;
	}
	parent->children = child;
}
xmlDocPtr php_dom_shim_node_doc(const xmlNode *n) { return n ? n->doc : NULL; }
/* Only the common prefix through `doc` is shared by all node structures.
 * In particular, a DTD's hash tables overlap these xmlNode-only fields. */
xmlChar *php_dom_shim_node_content(const xmlNode *n)
{
	if (n == NULL) return NULL;
	switch (n->type) {
		case XML_TEXT_NODE:
		case XML_CDATA_SECTION_NODE:
		case XML_COMMENT_NODE:
		case XML_PI_NODE:
		case XML_ENTITY_REF_NODE:
			return n->content;
		case XML_ENTITY_DECL:
			return ((const xmlEntity *) n)->content;
		default:
			return NULL;
	}
}
xmlNodePtr php_dom_shim_node_properties(const xmlNode *n)
{
	return n && n->type == XML_ELEMENT_NODE ? (xmlNodePtr) n->properties : NULL;
}
void php_dom_shim_restore_property(xmlNodePtr node, xmlAttrPtr attr, xmlAttrPtr previous)
{
	xmlAttrPtr next = previous ? previous->next : node->properties;
	attr->parent = node;
	attr->prev = previous;
	attr->next = next;
	if (next) next->prev = attr;
	if (previous) previous->next = attr;
	else node->properties = attr;
}
/* `xmlGetLineNo`: with XML_PARSE_BIG_LINES the number can exceed the
 * `unsigned short line` field. */
int php_dom_shim_node_line(const xmlNode *n) { return n ? (int) xmlGetLineNo(n) : 0; }
void php_dom_shim_node_set_first_line(xmlNodePtr n) { n->line = 1; }
void php_dom_shim_node_set_line(xmlNodePtr n, unsigned short line) { n->line = line; }
xmlNsPtr php_dom_shim_node_ns(const xmlNode *n)
{
	return n && (n->type == XML_ELEMENT_NODE || n->type == XML_ATTRIBUTE_NODE
		|| n->type == XML_NAMESPACE_DECL) ? n->ns : NULL;
}
xmlNsPtr php_dom_shim_node_ns_def(const xmlNode *n)
{
	return n && n->type == XML_ELEMENT_NODE ? n->nsDef : NULL;
}
void php_dom_shim_node_set_ns_def(xmlNodePtr n, xmlNsPtr ns) { if (n) n->nsDef = ns; }
void php_dom_shim_node_set_ns(xmlNodePtr n, xmlNsPtr ns) { if (n) n->ns = ns; }
void php_dom_shim_node_set_name(xmlNodePtr n, const xmlChar *name) { if (n) n->name = name; }
void php_dom_shim_node_set_content(xmlNodePtr n, xmlChar *content) { if (n) n->content = content; }
void *php_dom_shim_node_private(const xmlNode *n) { return n ? n->_private : NULL; }
void php_dom_shim_node_set_private(xmlNodePtr n, void *p) { if (n) n->_private = p; }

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

/* A declaration synthesized for libxml's consumers is not a DOM attribute. */
static char php_dom_implicit_ns_marker;
void php_dom_shim_ns_mark_implicit(xmlNsPtr ns) { ns->_private = &php_dom_implicit_ns_marker; }
int php_dom_shim_ns_is_implicit(const xmlNs *ns) { return ns->_private == &php_dom_implicit_ns_marker; }

/* `php_dom_create_fake_namespace_decl`: a namespace declaration that libxml2
 * does not keep on the element (an `xmlns:*` created via setAttributeNS) is
 * materialised as a stand-alone XML_NAMESPACE_DECL node whose `ns` is a copy. */
xmlNodePtr php_dom_shim_fake_ns_decl(xmlNsPtr orig, xmlDocPtr doc)
{
	xmlNodePtr node = xmlNewNode(NULL, orig->prefix != NULL ? orig->prefix : BAD_CAST "xmlns");
	if (node == NULL) {
		return NULL;
	}
	xmlNsPtr ns = xmlNewNs(NULL, orig->href, orig->prefix);
	if (ns == NULL && xmlStrEqual(orig->prefix, BAD_CAST "xml")) {
		/* libxml refuses to create an explicit declaration for its
		 * predefined prefix, but PHP still exposes it on the XPath axis. */
		ns = xmlMalloc(sizeof(*ns));
		if (ns != NULL) {
			memset(ns, 0, sizeof(*ns));
			ns->type = XML_LOCAL_NAMESPACE;
			ns->href = xmlStrdup(orig->href);
			ns->prefix = xmlStrdup(orig->prefix);
			if (ns->href == NULL || ns->prefix == NULL) {
				xmlFreeNs(ns);
				ns = NULL;
			}
		}
	}
	if (ns == NULL) {
		xmlFreeNode(node);
		return NULL;
	}
	node->type = XML_NAMESPACE_DECL;
	node->ns = ns;
	node->doc = doc;
	return node;
}

void php_dom_shim_free_fake_ns_decl(xmlNodePtr node)
{
	xmlFreeNs(node->ns);
	node->ns = NULL;
	node->parent = NULL;
	node->type = XML_ELEMENT_NODE;
	xmlFreeNode(node);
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
void php_dom_shim_attr_set_atype(xmlAttrPtr a, int value) { a->atype = (xmlAttributeType) value; }

/* `dom_compare_value` (ext/dom/attr.c): the attribute's value equals `value`. */
xmlChar *php_dom_shim_attr_value(const xmlAttr *attr, int *should_free);
int php_dom_shim_attr_value_eq(const xmlAttr *a, const xmlChar *value)
{
	int should_free = 0;
	xmlChar *attr_value;
	int same;

	if (a == NULL) {
		return 0;
	}
	attr_value = php_dom_shim_attr_value(a, &should_free);
	same = xmlStrEqual(attr_value, value);
	if (should_free) {
		xmlFree(attr_value);
	}
	return same;
}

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

/* `DOMDocument::validate`: a fresh validity context whose error callbacks are
 * `php_libxml_error_handler`, so the messages reach PHP's accumulators (and
 * the external subset is loaded through the entity loader). */
static void php_dom_shim_schema_error(void *ctx, const char *msg, ...);

int php_dom_shim_validate_document(xmlDocPtr doc)
{
	xmlValidCtxtPtr cvp;
	int ok;

	if (doc == NULL) {
		return 0;
	}
	cvp = xmlNewValidCtxt();
	if (cvp == NULL) {
		return 0;
	}
	cvp->userData = NULL;
	cvp->error = (xmlValidityErrorFunc) php_dom_shim_schema_error;
	cvp->warning = (xmlValidityErrorFunc) php_dom_shim_schema_error;
	ok = xmlValidateDocument(cvp, doc);
	xmlFreeValidCtxt(cvp);
	return ok;
}

/* `php_libxml_sanitize_parse_ctxt_options` (ext/libxml/php_libxml.h). */
/* ---- external entity loader ------------------------------------------------------------- */

/* ext/libxml installs `php_libxml_pre_ext_ent_loader` and dispatches to PHP's
 * callback when one is set; everything else falls through to libxml2's own
 * loader. The Rust side owns the callback (it needs the VM), so the default
 * loader is captured once here. */
typedef void *(*php_dom_shim_entity_loader_cb)(const char *url, const char *id,
	xmlParserCtxtPtr ctxt);

static php_dom_shim_entity_loader_cb php_dom_shim_entity_handler = NULL;
static xmlExternalEntityLoader php_dom_shim_default_entity_loader = NULL;

static xmlParserInputPtr php_dom_shim_entity_loader(const char *URL, const char *ID,
	xmlParserCtxtPtr ctxt)
{
	if (php_dom_shim_entity_handler != NULL) {
		return (xmlParserInputPtr) php_dom_shim_entity_handler(URL, ID, ctxt);
	}
	return php_dom_shim_default_entity_loader(URL, ID, ctxt);
}

void php_dom_shim_set_entity_loader(php_dom_shim_entity_loader_cb cb)
{
	if (php_dom_shim_default_entity_loader == NULL) {
		php_dom_shim_default_entity_loader = xmlGetExternalEntityLoader();
		xmlSetExternalEntityLoader(php_dom_shim_entity_loader);
	}
	php_dom_shim_entity_handler = cb;
}

/* `php_libxml_default_entity_loader`: the trampoline stays installed after
 * `libxml_set_external_entity_loader(NULL)`, so the Rust side delegates. */
xmlParserInputPtr php_dom_shim_call_default_entity_loader(const char *url, const char *id,
	xmlParserCtxtPtr ctxt)
{
	if (php_dom_shim_default_entity_loader == NULL) {
		return NULL;
	}
	return php_dom_shim_default_entity_loader(url, id, ctxt);
}

/* `php_libxml_streams_IO_read`: a resolver's stream is served from memory.
 * libxml2 2.9 has no xmlNewInputFromMemory, and a memory buffer would alias
 * the caller's bytes, so the copy is owned by the input and freed on close. */
typedef struct {
	char *data;
	size_t len;
	size_t pos;
} php_dom_shim_mem_input;

static int php_dom_shim_mem_read(void *context, char *buffer, int len);
static int php_dom_shim_mem_close(void *context);

/* ---- PHP streams behind libxml's file I/O ------------------------------------------------ */

/* `php_libxml_input_buffer_create_filename` (ext/libxml/libxml.c): every file
 * libxml2 opens -- documents, DTDs, entities -- goes through PHP's streams,
 * which is what makes stream wrappers, the stream context and open_basedir
 * apply. The Rust side reads the whole resource and hands back an owned copy;
 * returning 0 means "not handled", -1 means "failed". */
typedef int (*php_dom_shim_io_read_cb)(const char *url, char **data, int *len, char **charset);

static _Thread_local php_dom_shim_io_read_cb php_dom_shim_io_reader = NULL;
static _Thread_local xmlParserInputBufferPtr (*php_dom_shim_orig_ib_create)(const char *,
	xmlCharEncoding) = NULL;

static xmlParserInputBufferPtr php_dom_shim_ib_create(const char *URI, xmlCharEncoding enc)
{
	php_dom_shim_mem_input *in;
	xmlParserInputBufferPtr pib;
	char *data = NULL;
	char *charset = NULL;
	int len = 0;
	int rc;

	if (php_dom_shim_io_reader == NULL) {
		return php_dom_shim_orig_ib_create(URI, enc);
	}
	rc = php_dom_shim_io_reader(URI, &data, &len, &charset);
	if (rc == 0) {
		free(charset);
		/* not a URL PHP should serve: libxml2's own file loader */
		return php_dom_shim_orig_ib_create(URI, enc);
	}
	if (rc < 0) {
		free(charset);
		/* ext/libxml returns NULL here too; xmlNewInputFromFile then raises
		 * the "failed to load external entity" error. Falling back to
		 * libxml2's loader would read the file without PHP's streams, which
		 * is exactly the open_basedir and entity-loader bypass PHP blocks. */
		return NULL;
	}
	if (enc == XML_CHAR_ENCODING_NONE && charset != NULL) {
		enc = xmlParseCharEncoding(charset);
		if (enc <= XML_CHAR_ENCODING_NONE) {
			enc = XML_CHAR_ENCODING_NONE;
		}
	}
	free(charset);
	in = malloc(sizeof(*in));
	if (in == NULL) {
		free(data);
		return NULL;
	}
	in->data = data;
	in->len = (size_t) len;
	in->pos = 0;
	pib = xmlParserInputBufferCreateIO(php_dom_shim_mem_read, php_dom_shim_mem_close,
		in, enc);
	if (pib == NULL) {
		php_dom_shim_mem_close(in);
	}
	return pib;
}

void php_dom_shim_set_io_reader(php_dom_shim_io_read_cb cb)
{
	if (php_dom_shim_orig_ib_create == NULL) {
		php_dom_shim_orig_ib_create = xmlParserInputBufferCreateFilenameDefault(
			php_dom_shim_ib_create);
	}
	php_dom_shim_io_reader = cb;
}

/* `php_libxml_output_buffer_create_filename`: the write side of the same
 * hook. Returns 0 when PHP should not serve the URL, -1 on failure. */
typedef int (*php_dom_shim_io_write_cb)(const char *url, const char *data, int len);

static _Thread_local php_dom_shim_io_write_cb php_dom_shim_io_writer = NULL;
static _Thread_local xmlOutputBufferPtr (*php_dom_shim_orig_ob_create)(const char *,
	xmlCharEncodingHandlerPtr, int) = NULL;

typedef struct {
	char *data;
	size_t len;
	char *url;
} php_dom_shim_mem_output;

static int php_dom_shim_out_write(void *context, const char *buffer, int len)
{
	php_dom_shim_mem_output *out = (php_dom_shim_mem_output *) context;
	char *nb;

	if (out == NULL || len < 0) {
		return -1;
	}
	nb = realloc(out->data, out->len + (size_t) len + 1);
	if (nb == NULL) {
		return -1;
	}
	out->data = nb;
	memcpy(out->data + out->len, buffer, (size_t) len);
	out->len += (size_t) len;
	out->data[out->len] = '\0';
	return len;
}

static int php_dom_shim_out_close(void *context)
{
	php_dom_shim_mem_output *out = (php_dom_shim_mem_output *) context;
	int rc = 0;

	if (out == NULL) {
		return 0;
	}
	/* `php_libxml_streams_IO_close`: the collected bytes go to PHP's streams */
	if (php_dom_shim_io_writer != NULL) {
		rc = php_dom_shim_io_writer(out->url, out->data != NULL ? out->data : "",
			(int) out->len) < 0 ? -1 : 0;
	}
	free(out->data);
	free(out->url);
	free(out);
	return rc;
}

static xmlOutputBufferPtr php_dom_shim_ob_create(const char *URI,
	xmlCharEncodingHandlerPtr encoder, int compression)
{
	php_dom_shim_mem_output *out;

	if (php_dom_shim_io_writer == NULL) {
		return php_dom_shim_orig_ob_create(URI, encoder, compression);
	}
	out = malloc(sizeof(*out));
	if (out == NULL) {
		return NULL;
	}
	out->data = NULL;
	out->len = 0;
	out->url = URI != NULL ? strdup(URI) : strdup("");
	if (out->url == NULL) {
		free(out);
		return NULL;
	}
	return xmlOutputBufferCreateIO(php_dom_shim_out_write, php_dom_shim_out_close,
		out, encoder);
}

void php_dom_shim_set_io_writer(php_dom_shim_io_write_cb cb)
{
	if (php_dom_shim_orig_ob_create == NULL) {
		php_dom_shim_orig_ob_create = xmlOutputBufferCreateFilenameDefault(
			php_dom_shim_ob_create);
	}
	php_dom_shim_io_writer = cb;
}

/* `xmlURIUnescapeString` for a `file:` URL, which php_libxml_streams_IO_open_wrapper
 * resolves before opening. Owned result; free with `php_dom_shim_free`. */
char *php_dom_shim_unescape_uri(const char *uri)
{
	return (char *) xmlURIUnescapeString(uri, 0, NULL);
}

/* `xmlFree` is a global function pointer, not a function: Rust cannot call it
 * through `extern "C"`. */
void php_dom_shim_free(void *p)
{
	xmlFree(p);
}

static int php_dom_shim_mem_read(void *context, char *buffer, int len)
{
	php_dom_shim_mem_input *in = (php_dom_shim_mem_input *) context;
	size_t n;
	if (in == NULL || len <= 0 || in->pos >= in->len) {
		return 0;
	}
	n = in->len - in->pos;
	if (n > (size_t) len) {
		n = (size_t) len;
	}
	memcpy(buffer, in->data + in->pos, n);
	in->pos += n;
	return (int) n;
}

static int php_dom_shim_mem_close(void *context)
{
	php_dom_shim_mem_input *in = (php_dom_shim_mem_input *) context;
	if (in != NULL) {
		free(in->data);
		free(in);
	}
	return 0;
}

/* Takes ownership of `data` (a malloc'd copy) on success. */
void *php_dom_shim_new_input_from_bytes(xmlParserCtxtPtr ctxt, char *data, int size){
	php_dom_shim_mem_input *in;
	xmlParserInputBufferPtr pib;
	xmlParserInputPtr ret;

	if (size < 0 || (data == NULL && size > 0)) {
		free(data);
		return NULL;
	}
	in = malloc(sizeof(*in));
	if (in == NULL) {
		free(data);
		return NULL;
	}
	in->data = data;
	in->len = (size_t) size;
	in->pos = 0;
	pib = xmlParserInputBufferCreateIO(php_dom_shim_mem_read, php_dom_shim_mem_close,
		in, XML_CHAR_ENCODING_NONE);
	if (pib == NULL) {
		php_dom_shim_mem_close(in);
		return NULL;
	}
	ret = xmlNewIOInputStream(ctxt, pib, XML_CHAR_ENCODING_NONE);
	if (ret == NULL) {
		xmlFreeParserInputBuffer(pib);
	}
	return ret;
}

/* `xmlParserCtxt`'s subset names, which the resolver callback receives
 * (`ADD_NULL_OR_STRING_KEY` in php_libxml_external_entity_loader). */
void php_dom_shim_ctxt_subset_names(xmlParserCtxtPtr ctxt, const char **directory,
	const char **intSubName, const char **extSubURI, const char **extSubSystem)
{
	*directory = ctxt != NULL ? ctxt->directory : NULL;
	*intSubName = ctxt != NULL ? ctxt->intSubName : NULL;
	*extSubURI = ctxt != NULL ? ctxt->extSubURI : NULL;
	*extSubSystem = ctxt != NULL ? ctxt->extSubSystem : NULL;
}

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

/* `php_libxml_ctx_error_level`: append " in <file>, line: N" when the context
 * has an input, else " in Entity, line: N"; no context at all means the bare
 * message. The caller owns the returned buffer. */
char *php_dom_shim_ctx_suffix(xmlParserCtxtPtr ctxt, const char *msg, int line)
{
	char *out;
	int len;
	const char *filename;

	if (ctxt == NULL || ctxt->input == NULL) {
		return strdup(msg);
	}
	filename = ctxt->input->filename;
	len = snprintf(NULL, 0, "%s in %s, line: %d", msg,
		filename != NULL ? filename : "Entity", line);
	if (len < 0) {
		return NULL;
	}
	out = malloc((size_t) len + 1);
	if (out == NULL) {
		return NULL;
	}
	snprintf(out, (size_t) len + 1, "%s in %s, line: %d", msg,
		filename != NULL ? filename : "Entity", line);
	return out;
}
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
	/* Previous generic handler state belongs to this scope, including nested parses. */
	void *previous_global;
} php_dom_shim_error_state;

#define PHP_DOM_SHIM_MAX_DEPTH 16
static _Thread_local php_dom_shim_error_state *php_dom_shim_stack[PHP_DOM_SHIM_MAX_DEPTH];
static _Thread_local int php_dom_shim_depth = 0;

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

static _Thread_local void *php_dom_shim_global_state = NULL;
static void php_dom_shim_install_global_error(void);
static void php_dom_shim_global_error(void *ctx, const char *msg, ...);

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
		/* Entity expansion creates a child parser with the parent's SAX
		 * handler and its own context, but no separate accumulator. */
		st = php_dom_shim_top();
	}
	if (st == NULL) {
		return;
	}
	va_start(ap, msg);
	php_dom_shim_vreport(st, 1, ctx != NULL ? php_dom_shim_ctxt_line((xmlParserCtxtPtr) ctx) : 0, msg, ap);
	va_end(ap);
}

/* ext/libxml keeps `php_libxml_error_handler` installed for the whole request,
 * so a message libxml2 raises outside any parse context still reaches PHP.
 * libxml2 reports in fragments; the shared state buffers until the newline,
 * exactly as `php_libxml_internal_error_handler_ex` does. */
static _Thread_local php_dom_shim_error_cb php_dom_shim_fallback_cb = NULL;
static _Thread_local void *php_dom_shim_fallback_user = NULL;
static _Thread_local php_dom_shim_error_state php_dom_shim_fallback_state;

static void php_dom_shim_install_global_error(void)
{
	if (php_dom_shim_global_state != NULL || php_dom_shim_fallback_cb != NULL) {
		xmlSetGenericErrorFunc(NULL, php_dom_shim_global_error);
	} else {
		xmlSetGenericErrorFunc(NULL, NULL);
	}
}

static void php_dom_shim_global_error(void *ctx, const char *msg, ...)
{
	php_dom_shim_error_state *st = (php_dom_shim_error_state *) php_dom_shim_global_state;
	va_list ap;
	(void) ctx;
	if (st == NULL) {
		if (php_dom_shim_fallback_cb == NULL) {
			return;
		}
		st = &php_dom_shim_fallback_state;
		st->cb = php_dom_shim_fallback_cb;
		st->user = php_dom_shim_fallback_user;
	}
	va_start(ap, msg);
	php_dom_shim_vreport(st, 0, 0, msg, ap);
	va_end(ap);
}

void php_dom_shim_set_fallback_error(php_dom_shim_error_cb cb, void *user)
{
	php_dom_shim_fallback_cb = cb;
	php_dom_shim_fallback_user = user;
	php_dom_shim_install_global_error();
}

/* Request-owned fragment storage must not survive a reusable worker request. */
void php_dom_shim_reset_request_error_buffer(void)
{
	free(php_dom_shim_fallback_state.buffer);
	memset(&php_dom_shim_fallback_state, 0, sizeof(php_dom_shim_fallback_state));
}

static _Thread_local php_dom_shim_error_state php_dom_shim_global_scopes[PHP_DOM_SHIM_MAX_DEPTH];
static _Thread_local unsigned int php_dom_shim_global_depth = 0;
static _Thread_local unsigned int php_dom_shim_skipped_global_scopes = 0;

void php_dom_shim_set_global_error_handler(php_dom_shim_error_cb cb, void *user)
{
	php_dom_shim_error_state *st;
	if (php_dom_shim_skipped_global_scopes != 0 || php_dom_shim_global_depth == PHP_DOM_SHIM_MAX_DEPTH) {
		php_dom_shim_skipped_global_scopes++;
		return;
	}
	st = &php_dom_shim_global_scopes[php_dom_shim_global_depth++];
	memset(st, 0, sizeof(*st));
	st->cb = cb;
	st->user = user;
	st->previous_global = php_dom_shim_global_state;
	php_dom_shim_global_state = st;
	xmlSetGenericErrorFunc(NULL, php_dom_shim_global_error);
}

void php_dom_shim_clear_global_error_handler(void)
{
	php_dom_shim_error_state *st;
	if (php_dom_shim_skipped_global_scopes != 0) {
		php_dom_shim_skipped_global_scopes--;
		return;
	}
	if (php_dom_shim_global_depth == 0) {
		return;
	}
	st = &php_dom_shim_global_scopes[--php_dom_shim_global_depth];
	php_dom_shim_global_state = st->previous_global;
	free(st->buffer);
	memset(st, 0, sizeof(*st));
	php_dom_shim_install_global_error();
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
		php_dom_shim_install_global_error();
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
		st->previous_global = php_dom_shim_global_state;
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
			php_dom_shim_global_state = st->previous_global;
			php_dom_shim_install_global_error();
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

static _Thread_local php_dom_shim_structured_cb php_dom_shim_structured_handler = NULL;
static _Thread_local void *php_dom_shim_structured_user = NULL;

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
char *php_dom_shim_dump_doc(xmlDocPtr doc, int options, int modern, const char *encoding, size_t *out_len)
{
	php_dom_shim_buf b = {NULL, 0, 0};
	xmlSaveCtxtPtr ctxt = xmlSaveToIO(php_dom_shim_write, NULL, &b, encoding, options);
	long status;

	if (ctxt == NULL) {
		return NULL;
	}
	if (modern) {
		/* The modern serializer writes the declaration, then each child
		 * without the separators that xmlSaveDoc adds around the children. */
		xmlDoc declaration = *doc;
		declaration.children = declaration.last = NULL;
		status = xmlSaveDoc(ctxt, &declaration);
		for (xmlNodePtr child = doc->children; status >= 0 && child; child = child->next) {
			status = xmlSaveTree(ctxt, child);
			if (status >= 0 && child->type == XML_DTD_NODE) {
				xmlNodePtr newline = xmlNewText(BAD_CAST "\n");
				status = newline == NULL ? -1 : xmlSaveTree(ctxt, newline);
				xmlFreeNode(newline);
			}
		}
	} else {
		status = xmlSaveDoc(ctxt, doc);
	}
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

/* libxml supplies the owning element as parent for namespace nodes. */
static int php_dom_shim_c14n_visible(void *context, xmlNodePtr node, xmlNodePtr parent)
{
	if (node == context) {
		return 1;
	}
	for (node = parent; node != NULL; node = node->parent) {
		if (node == context) {
			return 1;
		}
	}
	return 0;
}

char *php_dom_shim_c14n(xmlDocPtr doc, xmlNodePtr subtree, xmlNodeSetPtr nodes,
	int mode, xmlChar **prefixes, int comments, size_t *out_len)
{
	php_dom_shim_buf buffer = {NULL, 0, 0};
	xmlOutputBufferPtr output = xmlOutputBufferCreateIO(php_dom_shim_write, NULL, &buffer, NULL);
	if (output == NULL) {
		return NULL;
	}
	int result = subtree
		? xmlC14NExecute(doc, php_dom_shim_c14n_visible, subtree, mode, prefixes, comments, output)
		: xmlC14NDocSaveTo(doc, nodes, mode, prefixes, comments, output);
	int closed = xmlOutputBufferClose(output);
	if (result < 0 || closed < 0) {
		free(buffer.data);
		return NULL;
	}
	*out_len = buffer.len;
	return buffer.data ? buffer.data : calloc(1, 1);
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

/* A declaration not attached to a tree, like the namespace mapper's entries.
 * `xmlNewNs` refuses the reserved `xml` prefix, which the modern API allows. */
xmlNsPtr php_dom_shim_new_detached_ns(const xmlChar *href, const xmlChar *prefix)
{
	xmlNsPtr ns = xmlMalloc(sizeof(xmlNs));
	if (ns == NULL) {
		return NULL;
	}
	memset(ns, 0, sizeof(xmlNs));
	ns->type = XML_LOCAL_NAMESPACE;
	ns->prefix = prefix == NULL ? NULL : xmlStrdup(prefix);
	ns->href = xmlStrdup(href);
	return ns;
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

/* `php_libxml_set_old_ns`: hand a detached declaration to the document so the
 * memory survives and is released with the document. */
static void php_dom_shim_set_old_ns(xmlDocPtr doc, xmlNsPtr ns)
{
	if (doc == NULL) {
		return;
	}
	if (doc->oldNs == NULL) {
		doc->oldNs = xmlMalloc(sizeof(xmlNs));
		if (doc->oldNs == NULL) {
			return;
		}
		memset(doc->oldNs, 0, sizeof(xmlNs));
		doc->oldNs->type = XML_LOCAL_NAMESPACE;
		doc->oldNs->href = xmlStrdup(BAD_CAST "http://www.w3.org/XML/1998/namespace");
		doc->oldNs->prefix = xmlStrdup(BAD_CAST "xml");
	}
	ns->next = doc->oldNs->next;
	doc->oldNs->next = ns;
}

/* `dom_deep_ns_redef`: a removed declaration used by this subtree has to be
 * declared again on the highest element that still refers to it. */
static void php_dom_shim_deep_ns_redef(xmlNodePtr node, xmlNsPtr ns_to_redefine)
{
	typedef struct {
		xmlNodePtr node;
		xmlNsPtr defined;
	} item;
	size_t cap = 128, size = 1;
	item *work = malloc(sizeof(item) * cap);
	if (work == NULL) {
		return;
	}
	work[0].node = node;
	work[0].defined = NULL;
	while (size > 0) {
		item *it = &work[--size];
		xmlNsPtr defined = it->defined;
		if (it->node->ns == ns_to_redefine) {
			if (defined == NULL) {
				defined = xmlNewNs(it->node, ns_to_redefine->href, ns_to_redefine->prefix);
			}
			it->node->ns = defined;
		}
		for (xmlAttrPtr attr = it->node->properties; attr != NULL; attr = attr->next) {
			if (attr->ns == ns_to_redefine) {
				if (defined == NULL) {
					defined = xmlNewNs(it->node, ns_to_redefine->href, ns_to_redefine->prefix);
				}
				attr->ns = defined;
			}
		}
		for (xmlNodePtr child = it->node->children; child != NULL; child = child->next) {
			if (child->type != XML_ELEMENT_NODE) {
				continue;
			}
			if (size == cap) {
				item *grown = realloc(work, sizeof(item) * (cap * 3 / 2));
				if (grown == NULL) {
					free(work);
					return;
				}
				work = grown;
				cap = cap * 3 / 2;
			}
			work[size].node = child;
			work[size].defined = defined;
			size++;
		}
	}
	free(work);
}

/* `dom_remove_attribute` for an XML_NAMESPACE_DECL: unlink it, then re-declare
 * it deep enough that nodes still referring to it keep working. */
void php_dom_shim_remove_ns_decl_node(xmlNodePtr thisp, xmlNsPtr ns)
{
	bool found = false;
	if (thisp->nsDef == ns) {
		thisp->nsDef = ns->next;
		found = true;
	} else {
		xmlNsPtr prev = thisp->nsDef;
		while (prev != NULL && prev->next != ns) {
			prev = prev->next;
		}
		if (prev != NULL) {
			prev->next = ns->next;
			found = true;
		}
	}
	if (!found) {
		return;
	}
	ns->next = NULL;
	php_dom_shim_set_old_ns(thisp->doc, ns);
	php_dom_shim_deep_ns_redef(thisp, ns);
}

static void php_dom_shim_strip_eliminated_ns(xmlNodePtr node, xmlNsPtr eliminated)
{
	for (xmlAttrPtr attr = node->properties; attr != NULL; attr = attr->next) {
		if (attr->ns == eliminated) {
			attr->ns = NULL;
		}
	}
	if (node->ns == eliminated) {
		node->ns = NULL;
	}
}

static void php_dom_shim_strip_eliminated_ns_subtree(xmlNodePtr node, xmlNsPtr eliminated)
{
	for (xmlNodePtr cur = node; cur != NULL; cur = cur->next) {
		if (cur->type == XML_ELEMENT_NODE) {
			php_dom_shim_strip_eliminated_ns(cur, eliminated);
			php_dom_shim_strip_eliminated_ns_subtree(cur->children, eliminated);
		}
	}
}

/* `Dom\Element::rename` / `Dom\Attr::rename`: replace the local name with a
 * dict-owned copy (libxml2 frees a non-dict name with xmlFree). */
void php_dom_shim_rename_local(xmlNodePtr node, const xmlChar *local)
{
	if (node == NULL || local == NULL) {
		return;
	}
	xmlDictPtr dict = node->doc != NULL ? node->doc->dict : NULL;
	const xmlChar *copy = dict != NULL ? xmlDictLookup(dict, local, -1) : NULL;
	if (copy == NULL) {
		copy = xmlStrdup(local);
		if (copy == NULL) {
			return;
		}
	}
	if (node->name != NULL && (dict == NULL || xmlDictOwns(dict, node->name) != 1)) {
		xmlFree((xmlChar *) node->name);
	}
	node->name = copy;
}

/* `dom_eliminate_ns`: forget a declaration entirely and clear every reference
 * to it, so the serialized tree no longer carries the namespace. */
void php_dom_shim_eliminate_ns(xmlNodePtr nodep, xmlNsPtr nsptr)
{
	if (nsptr->href != NULL) {
		xmlFree((char *) nsptr->href);
		nsptr->href = NULL;
	}
	if (nsptr->prefix != NULL) {
		xmlFree((char *) nsptr->prefix);
		nsptr->prefix = NULL;
	}

	xmlNsPtr current_ns = nodep->nsDef;
	if (current_ns == nsptr) {
		nodep->nsDef = nsptr->next;
	} else {
		do {
			if (current_ns->next == nsptr) {
				current_ns->next = nsptr->next;
				break;
			}
			current_ns = current_ns->next;
		} while (current_ns != NULL);
	}
	nsptr->next = NULL;
	php_dom_shim_set_old_ns(nodep->doc, nsptr);

	php_dom_shim_strip_eliminated_ns(nodep, nsptr);
	php_dom_shim_strip_eliminated_ns_subtree(nodep->children, nsptr);
}

/* `dom_get_attribute_or_nsdecl` for the legacy API: the name may address
 * either an attribute or an `xmlns`/`xmlns:*` namespace declaration. */
xmlNodePtr php_dom_shim_get_attribute_or_nsdecl(xmlNodePtr elem, const xmlChar *name)
{
	int len;
	const xmlChar *local = xmlSplitQName3(name, &len);
	if (local != NULL) {
		if (strncmp((const char *) name, "xmlns:", (size_t) len + 1) == 0) {
			for (xmlNsPtr ns = elem->nsDef; ns != NULL; ns = ns->next) {
				if (xmlStrEqual(ns->prefix, local)) {
					return (xmlNodePtr) ns;
				}
			}
			return NULL;
		}
		xmlChar *prefix = xmlStrndup(name, len);
		xmlNsPtr ns = xmlSearchNs(elem->doc, elem, prefix);
		xmlFree(prefix);
		if (ns != NULL) {
			return (xmlNodePtr) xmlHasNsProp(elem, local, ns->href);
		}
	} else if (xmlStrEqual(name, BAD_CAST "xmlns")) {
		for (xmlNsPtr ns = elem->nsDef; ns != NULL; ns = ns->next) {
			if (ns->prefix == NULL) {
				return (xmlNodePtr) ns;
			}
		}
		return NULL;
	}
	return (xmlNodePtr) xmlHasNsProp(elem, name, NULL);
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

	xmlBufferPtr buf = xmlBufferCreate();
	if (buf == NULL) {
		return NULL;
	}
	out = xmlOutputBufferCreateBuffer(buf, NULL);
	if (out == NULL) {
		xmlBufferFree(buf);
		return NULL;
	}
	if (node->type == XML_DOCUMENT_FRAG_NODE) {
		xmlNodePtr cur;
		for (cur = node->children; cur != NULL; cur = cur->next) {
			htmlNodeDumpFormatOutput(out, doc, cur, NULL, format);
		}
	} else {
		htmlNodeDumpFormatOutput(out, doc, node, NULL, format);
	}
	xmlOutputBufferFlush(out);
	{
		/* an empty fragment still yields "" (the buffer is allocated) */
		const xmlChar *mem = xmlBufferContent(buf);
		size_t size = (size_t) xmlBufferLength(buf);
		if (mem != NULL) {
			b.data = malloc(size + 1);
			if (b.data != NULL) {
				memcpy(b.data, mem, size);
				b.data[size] = '\0';
				b.len = size;
			}
		}
	}
	xmlOutputBufferClose(out);
	xmlBufferFree(buf);
	*out_len = b.len;
	return b.data;
}

/* `DOMImplementation::createDocument`: the doctype must precede the root. */
void php_dom_shim_doc_attach_dtd(xmlDocPtr d, xmlDtdPtr dtd)
{
	if (d == NULL || dtd == NULL) {
		return;
	}
	d->intSubset = dtd;
	dtd->parent = d;
	dtd->doc = d;
	d->children = (xmlNodePtr) dtd;
	d->last = (xmlNodePtr) dtd;
}

int php_dom_shim_html_save_file(const char *filename, xmlDocPtr doc, int format)
{
	const char *encoding = (const char *) htmlGetMetaEncoding(doc);
	return htmlSaveFileFormat(filename, doc, encoding, format);
}

xmlNodePtr php_dom_shim_text_entity(xmlDocPtr doc, const xmlChar *name)
{
	xmlEntityPtr entity = xmlGetDocEntity(doc, name);
	if (entity == NULL || entity->etype != XML_INTERNAL_GENERAL_ENTITY) {
		return NULL;
	}
	entity->owner = 1;
	return (xmlNodePtr) entity;
}

int php_dom_shim_add_dtd_entity(xmlDocPtr doc, xmlDtdPtr dtd, const xmlChar *name, int kind,
		const xmlChar *content, const xmlChar *original, const xmlChar *public_id, const xmlChar *system_id)
{
	xmlEntityPtr entity = dtd == doc->extSubset
		? xmlAddDtdEntity(doc, name, kind, public_id, system_id, content)
		: xmlAddDocEntity(doc, name, kind, public_id, system_id, content);
	if (entity == NULL) {
		return 0;
	}
	if (original != NULL) {
		entity->orig = xmlStrdup(original);
		return entity->orig != NULL;
	}
	if (system_id != NULL) {
		entity->URI = xmlBuildURI(system_id, doc->URL);
	}
	return 1;
}

int php_dom_shim_dtd_add_simple_element(xmlDtdPtr dtd, const xmlChar *name, int empty)
{
	return xmlAddElementDecl(NULL, dtd, name,
		empty ? XML_ELEMENT_TYPE_EMPTY : XML_ELEMENT_TYPE_ANY, NULL) != NULL;
}

xmlElementContentPtr php_dom_shim_dtd_new_particle(xmlDtdPtr dtd, int kind,
		const xmlChar *name, xmlElementContentPtr left, xmlElementContentPtr right, int occurrence)
{
	xmlElementContentPtr node = xmlNewDocElementContent(dtd->doc, name, kind);
	if (node == NULL) {
		return NULL;
	}
	node->ocur = occurrence;
	node->c1 = left;
	node->c2 = right;
	if (left != NULL) {
		left->parent = node;
	}
	if (right != NULL) {
		right->parent = node;
	}
	return node;
}

void php_dom_shim_dtd_free_particle(xmlDtdPtr dtd, xmlElementContentPtr node)
{
	xmlFreeDocElementContent(dtd->doc, node);
}

int php_dom_shim_dtd_add_element_content(xmlDtdPtr dtd, const xmlChar *name,
		int mixed, xmlElementContentPtr content)
{
	/* libxml 2.9's content copier loses parent links along the right
	 * branch. Register with a leaf, then install the complete tree. */
	xmlElementContent placeholder = {
		.type = XML_ELEMENT_CONTENT_PCDATA,
		.ocur = XML_ELEMENT_CONTENT_ONCE,
	};
	xmlElementPtr element = xmlAddElementDecl(NULL, dtd, name,
		mixed ? XML_ELEMENT_TYPE_MIXED : XML_ELEMENT_TYPE_ELEMENT, &placeholder);
	if (element == NULL) {
		return 0;
	}
	xmlFreeDocElementContent(dtd->doc, element->content);
	element->content = content;
	return 1;
}

const xmlElementContent *php_dom_shim_dtd_element_content(const xmlElement *element)
{
	return element->content;
}

const char *php_dom_shim_dtd_simple_element_model(const xmlElement *element)
{
	switch (element->etype) {
		case XML_ELEMENT_TYPE_EMPTY: return "EMPTY";
		case XML_ELEMENT_TYPE_ANY: return "ANY";
		default: return NULL;
	}
}

const xmlChar *php_dom_shim_dtd_element_prefix(const xmlElement *element)
{
	return element->prefix;
}

int php_dom_shim_dtd_add_attribute(xmlDtdPtr dtd, const xmlChar *element,
		const xmlChar *name, const xmlChar *prefix, int kind, int default_kind,
		const xmlChar *default_value,
		const xmlChar *const *values, size_t value_count)
{
	xmlEnumerationPtr tree = NULL;
	for (size_t i = value_count; i > 0; i--) {
		xmlEnumerationPtr entry = xmlCreateEnumeration(values[i - 1]);
		if (entry == NULL || entry->name == NULL) {
			xmlFreeEnumeration(entry);
			xmlFreeEnumeration(tree);
			return 0;
		}
		entry->next = tree;
		tree = entry;
	}
	return xmlAddAttributeDecl(NULL, dtd, element, name, prefix, kind,
		default_kind, default_value, tree) != NULL;
}

const xmlEnumeration *php_dom_shim_dtd_attribute_values(const xmlAttribute *attribute)
{
	return attribute->tree;
}

const xmlEnumeration *php_dom_shim_dtd_enumeration_next(const xmlEnumeration *entry,
		const xmlChar **name)
{
	*name = entry->name;
	return entry->next;
}

int php_dom_shim_dtd_attribute(const xmlAttribute *attribute,
		const xmlChar **element, const xmlChar **prefix, int *default_kind,
		const xmlChar **default_value)
{
	*element = attribute->elem;
	*prefix = attribute->prefix;
	*default_kind = attribute->def;
	*default_value = attribute->defaultValue;
	return attribute->atype;
}

int php_dom_shim_dtd_attribute_type(xmlDocPtr doc, const xmlChar *element,
		const xmlChar *name, const xmlChar *prefix, const xmlChar **default_value)
{
	xmlAttributePtr decl = xmlGetDtdQAttrDesc(doc->intSubset, element, name, prefix);
	if (decl == NULL) {
		decl = xmlGetDtdQAttrDesc(doc->extSubset, element, name, prefix);
	}
	*default_value = decl == NULL ? NULL : decl->defaultValue;
	return decl == NULL ? 0 : decl->atype;
}

int php_dom_shim_dtd_has_declaration_tables(const xmlDtd *dtd)
{
	return dtd->elements || dtd->attributes || dtd->entities ||
		dtd->pentities || dtd->notations;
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
			/* document.c:1350 falls back to expand_filepath, so a missing
			 * file still reaches libxml2 and raises error 1549 */
			char cwd[4096];
			size_t slen = strlen(src);
			/* virtual_file_ex rejects a path that would not fit MAXPATHLEN-1 */
			if (slen >= MAXPATHLEN - 1
				|| (src[0] != '/' && getcwd(cwd, sizeof(cwd)) != NULL
					&& slen + strlen(cwd) + 1 >= MAXPATHLEN - 1)) {
				xmlFreeURI(uri);
				return NULL;
			}
			if (src[0] == '/') {
				file_dest = strdup(src);
			} else if (getcwd(cwd, sizeof(cwd)) == NULL) {
				xmlFreeURI(uri);
				return NULL;
			} else {
				size_t n = strlen(cwd) + 1 + strlen(src) + 1;
				file_dest = malloc(n);
				if (file_dest != NULL) {
					snprintf(file_dest, n, "%s/%s", cwd, src);
				}
			}
			if (file_dest == NULL) {
				xmlFreeURI(uri);
				return NULL;
			}
		} else {
			file_dest = strdup(resolved);
		}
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

/* `php_libxml_unlink_entity_decl`: libxml2 only unlinks an entity from its DTD
 * when the DTD is attached to a document, so the removal is done here. */
void php_dom_shim_unlink_entity_decl(xmlEntityPtr entity)
{
	xmlDtdPtr dtd = (xmlDtdPtr) entity->parent;
	if (dtd == NULL) {
		return;
	}
	if (xmlHashLookup(dtd->entities, entity->name) == entity) {
		xmlHashRemoveEntry(dtd->entities, entity->name, NULL);
	}
	if (xmlHashLookup(dtd->pentities, entity->name) == entity) {
		xmlHashRemoveEntry(dtd->pentities, entity->name, NULL);
	}
}

/* `php_libxml_node_free`'s ENTITY_DECL arm. */
void php_dom_shim_free_entity(xmlNodePtr node)
{
	xmlEntityPtr entity = (xmlEntityPtr) node;
	php_dom_shim_unlink_entity_decl(entity);
#if LIBXML_VERSION >= 21200
	xmlFreeEntity(entity);
#else
	if (entity->children != NULL && entity->owner && entity == (xmlEntityPtr) entity->children->parent) {
		xmlFreeNodeList(entity->children);
	}
	xmlDictPtr dict = entity->doc != NULL ? entity->doc->dict : NULL;
	if (dict == NULL || !xmlDictOwns(dict, entity->name)) {
		xmlFree((xmlChar *) entity->name);
	}
	if (dict == NULL || !xmlDictOwns(dict, entity->ExternalID)) {
		xmlFree((xmlChar *) entity->ExternalID);
	}
	if (dict == NULL || !xmlDictOwns(dict, entity->SystemID)) {
		xmlFree((xmlChar *) entity->SystemID);
	}
	if (dict == NULL || !xmlDictOwns(dict, entity->URI)) {
		xmlFree((xmlChar *) entity->URI);
	}
	if (dict == NULL || !xmlDictOwns(dict, entity->content)) {
		xmlFree((xmlChar *) entity->content);
	}
	if (dict == NULL || !xmlDictOwns(dict, entity->orig)) {
		xmlFree((xmlChar *) entity->orig);
	}
	xmlFree(entity);
#endif
}

/* `php_libxml_node_free`'s DTD arm: declarations a userland wrapper still
 * points at are detached from the hash so `xmlFreeDtd` leaves them alive. */
static void php_dom_shim_unlink_wrapped_entity(void *payload, void *table, const xmlChar *name)
{
	xmlEntityPtr entity = payload;
	if (entity->_private != NULL) {
		xmlHashRemoveEntry((xmlHashTablePtr) table, name, NULL);
	}
}

static void php_dom_shim_sync_entity_references(xmlDocPtr doc)
{
	xmlNodePtr node = doc->children;

	while (node != NULL) {
		if (node->type == XML_ENTITY_REF_NODE) {
			xmlEntityPtr entity = xmlGetDocEntity(doc, node->name);
			node->children = (xmlNodePtr) entity;
			node->last = (xmlNodePtr) entity;
			node->content = entity ? entity->content : NULL;
		} else if (node->type == XML_ELEMENT_NODE) {
			for (xmlAttrPtr attr = node->properties; attr != NULL; attr = attr->next) {
				for (xmlNodePtr child = attr->children; child != NULL; child = child->next) {
					if (child->type == XML_ENTITY_REF_NODE) {
						xmlEntityPtr entity = xmlGetDocEntity(doc, child->name);
						child->children = (xmlNodePtr) entity;
						child->last = (xmlNodePtr) entity;
						child->content = entity ? entity->content : NULL;
					}
				}
			}
			if (node->children != NULL) {
				node = node->children;
				continue;
			}
		}

		while (node->next == NULL) {
			node = node->parent;
			if (node == NULL || node == (xmlNodePtr) doc) {
				return;
			}
		}
		node = node->next;
	}
}

void php_dom_shim_dtd_unlink_entities(xmlDtdPtr dtd)
{
	if (dtd->doc != NULL) {
		php_dom_shim_sync_entity_references(dtd->doc);
	}
	if (dtd->entities != NULL) {
		xmlHashScan(dtd->entities, php_dom_shim_unlink_wrapped_entity, dtd->entities);
	}
	if (dtd->pentities != NULL) {
		xmlHashScan(dtd->pentities, php_dom_shim_unlink_wrapped_entity, dtd->pentities);
	}
}

/* `dom_entity_reference_fetch_and_sync_declaration`: an entity reference points
 * at the DTD's declaration without owning it, so every read re-resolves it. */
xmlNodePtr php_dom_shim_sync_entity_ref(xmlNodePtr reference)
{
	xmlEntityPtr entity = xmlGetDocEntity(reference->doc, reference->name);
	reference->children = (xmlNodePtr) entity;
	reference->last = (xmlNodePtr) entity;
	reference->content = entity ? entity->content : NULL;
	return (xmlNodePtr) entity;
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

/* The schema parser can call a PHP entity loader. Present the declarations
 * only during validation, after those callbacks have finished. */
typedef void (*php_dom_shim_validation_begin)(xmlDocPtr doc, void *user);

/* `DOMDocument::schemaValidate[Source]`. */
int php_dom_shim_schema_validate(xmlDocPtr doc, const char *source, int is_file, int flags,
	php_dom_shim_validation_begin begin, void *user)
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
	if (begin != NULL) {
		begin(doc, user);
	}
	is_valid = xmlSchemaValidateDoc(vptr, doc);
	xmlSchemaFree(sptr);
	xmlSchemaFreeValidCtxt(vptr);
	return is_valid;
}

/* `DOMDocument::relaxNGValidate[Source]`. */
int php_dom_shim_relaxng_validate(xmlDocPtr doc, const char *source, int is_file,
	php_dom_shim_validation_begin begin, void *user)
{
	xmlRelaxNGParserCtxtPtr parser;
	xmlRelaxNGPtr sptr;
	xmlRelaxNGValidCtxtPtr vptr;
	int is_valid;

	if (is_file) {
		parser = xmlRelaxNGNewParserCtxt(source);
	} else {
		parser = xmlRelaxNGNewMemParserCtxt(source, (int) strlen(source));
	}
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
	if (begin != NULL) {
		begin(doc, user);
	}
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

/* `dom_get_ns_unchecked` (php_dom.c): declare `uri` on `nodep`, falling back
 * to a generated `defaultN` prefix when `prefix` is already taken. */
xmlNsPtr php_dom_shim_dom_get_ns_unchecked(xmlNodePtr nodep, const xmlChar *uri, const xmlChar *prefix)
{
	xmlNsPtr nsptr = xmlNewNs(nodep, uri, prefix);
	if (nsptr != NULL) {
		return nsptr;
	}
	if (nodep == NULL || nodep->doc == NULL) {
		return NULL;
	}
	char generated[50];
	int counter = 1;
	snprintf(generated, sizeof(generated), "default");
	nsptr = xmlSearchNs(nodep->doc, nodep, BAD_CAST generated);
	while (nsptr != NULL) {
		if (counter > 1000) {
			return NULL;
		}
		snprintf(generated, sizeof(generated), "default%d", counter++);
		nsptr = xmlSearchNs(nodep->doc, nodep, BAD_CAST generated);
	}
	return xmlNewNs(nodep, uri, BAD_CAST generated);
}

/* `php_dom_reconcile_attribute_namespace_after_insertion`: link a just-attached
 * attribute to an existing declaration, otherwise let libxml2 rename prefixes
 * that conflict with the element's. */
void php_dom_shim_reconcile_attribute_ns_after_insertion(xmlAttrPtr attrp)
{
	xmlNodePtr nodep;
	xmlNsPtr matching_ns;

	if (attrp == NULL || attrp->ns == NULL) {
		return;
	}
	nodep = attrp->parent;
	matching_ns = xmlSearchNs(nodep->doc, nodep, attrp->ns->prefix);
	if (matching_ns != NULL && xmlStrEqual(matching_ns->href, attrp->ns->href)) {
		attrp->ns = matching_ns;
	} else if (attrp->ns->prefix != NULL) {
		xmlReconciliateNs(nodep->doc, nodep);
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

/* `dom_reconcile_ns_list_internal`: walk a just-inserted range. */
static void php_dom_shim_reconcile_ns_list_internal(xmlDocPtr doc, xmlNodePtr node, xmlNodePtr last,
	xmlNodePtr search_parent)
{
	for (;;) {
		if (node->type == XML_ELEMENT_NODE) {
			php_dom_shim_reconcile_ns_internal(doc, node, search_parent);
			if (node->children != NULL) {
				php_dom_shim_reconcile_ns_list_internal(doc, node->children, node->last, search_parent);
			}
		}
		if (node == last) {
			break;
		}
		node = node->next;
	}
}

void php_dom_shim_reconcile_ns_list(xmlDocPtr doc, xmlNodePtr node, xmlNodePtr last)
{
	if (doc == NULL || node == NULL) {
		return;
	}
	php_dom_shim_reconcile_ns_list_internal(doc, node, last, node->parent);
	xmlReconciliateNs(doc, node);
}

/* `php_dom_pre_insert_helper` (ext/dom/parentnode/tree.c): splice `newchild`
 * .. `last` into `parent` before `insertion_point` (NULL = append) without
 * libxml2's adjacent-text merging. The merging helpers free the absorbed
 * node, which would leave a live PHP wrapper pointing at freed storage. */
static void php_dom_shim_splice(xmlNodePtr insertion_point, xmlNodePtr parent,
	xmlNodePtr newchild, xmlNodePtr last)
{
	if (insertion_point == NULL) {
		if (parent->children != NULL) {
			newchild->prev = parent->last;
			parent->last->next = newchild;
		} else {
			parent->children = newchild;
		}
		parent->last = last;
	} else {
		last->next = insertion_point;
		if (insertion_point->prev != NULL) {
			insertion_point->prev->next = newchild;
			newchild->prev = insertion_point->prev;
		}
		insertion_point->prev = last;
		if (parent->children == insertion_point) {
			parent->children = newchild;
		}
	}
}

/* `dom_insert_node_list_unchecked` (ext/dom/parentnode/tree.c): insert
 * `node` into `parent` before `insertion_point` (NULL = append), unpacking a
 * fragment and reconciling namespaces. libxml2's own add/insert helpers merge
 * adjacent text nodes and free the absorbed one, which leaves a live PHP
 * wrapper pointing at freed storage, so the links are made by hand here.
 * The caller has already run the validity checks. */
xmlNodePtr php_dom_shim_pre_insert(xmlNodePtr parent, xmlNodePtr node, xmlNodePtr insertion_point, int modern)
{
	xmlNodePtr inserted = node;
	bool has_doc = parent->doc != NULL;
	/* Modern DOM preserves the node's prefix and resolves conflicts during
	 * serialization. Legacy DOM reconciles namespaces on insertion. */
	bool reconcile = has_doc && !modern;

	if (node->type == XML_DOCUMENT_FRAG_NODE) {
		xmlNodePtr newchild = node->children;

		if (newchild != NULL) {
			xmlNodePtr last = node->last;
			xmlNodePtr cur;

			php_dom_shim_splice(insertion_point, parent, newchild, last);
			for (cur = newchild; ; cur = cur->next) {
				cur->parent = parent;
				if (cur == last) {
					break;
				}
			}
			if (reconcile) {
				php_dom_shim_reconcile_ns_list(parent->doc, newchild, last);
			}
			if (has_doc && newchild->type == XML_DTD_NODE) {
				parent->doc->intSubset = (xmlDtdPtr) newchild;
				newchild->parent = (xmlNodePtr) parent->doc;
			}
		}
		/* the fragment shell stays allocated: a PHP wrapper may hold it */
		node->children = NULL;
		node->last = NULL;
		inserted = newchild;
	} else {
		if (insertion_point == node) {
			insertion_point = node->next;
		}
		xmlUnlinkNode(node);
		php_dom_shim_splice(insertion_point, parent, node, node);
		node->parent = parent;
		if (has_doc && node->type == XML_DTD_NODE) {
			parent->doc->intSubset = (xmlDtdPtr) node;
			node->parent = (xmlNodePtr) parent->doc;
		} else if (reconcile) {
			php_dom_shim_reconcile_ns(parent->doc, node);
		}
	}

	return inserted;
}

/* `dom_insert_node_list_cleanup` (ext/dom/parentnode/tree.c): a temporary
 * document fragment built by `dom_zvals_to_single_node` is freed once its
 * children have been spliced elsewhere. A caller-provided node is left alone.
 *
 * `_private != NULL` means "a live wrapper wraps this node", the same test
 * php_libxml_node_ptr answers with: a caller-provided node reaches this call
 * as an object argument, so its wrapper is alive, while the fragment
 * `dom_zvals_to_single_node` builds never gets one. Rust keeps that identity
 * in `_private` (see OBJECT_CACHE), so the test still says the right thing. */
void php_dom_shim_free_temp_fragment(xmlNodePtr node)
{
	if (node == NULL || node->type != XML_DOCUMENT_FRAG_NODE || node->_private != NULL) {
		return;
	}
	node->children = NULL;
	node->last = NULL;
	xmlFreeNode(node);
}

int php_dom_shim_doc_is_html(xmlDocPtr doc) { return doc ? doc->type == XML_HTML_DOCUMENT_NODE : 0; }

/* The existing property `setAttributeNode` replaces. `use_ns` is
 * `setAttributeNodeNS`: match the namespace too. Without it, a namespaced
 * attribute replaces any attribute with the same local name. */
xmlAttrPtr php_dom_shim_find_existing_attr(xmlNodePtr elem, xmlNodePtr attr, int use_ns)
{
	xmlAttrPtr a = (xmlAttrPtr) attr;

	if (use_ns && a->ns != NULL) {
		return xmlHasNsProp(elem, a->name, a->ns->href);
	}
	if (a->ns == NULL) {
		return xmlHasNsProp(elem, a->name, NULL);
	}
	return xmlHasProp(elem, a->name);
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

/* `dom_get_ns_resolve_prefix_conflict`: a fresh `default[N]` prefix for a URI
 * that cannot reuse an existing declaration. */
static xmlNsPtr php_dom_shim_resolve_prefix_conflict(xmlNodePtr tree, const xmlChar *uri)
{
	if (tree->doc == NULL) {
		return NULL;
	}
	char prefix[50];
	int counter = 1;
	snprintf(prefix, sizeof(prefix), "default");
	xmlNsPtr nsptr = xmlSearchNs(tree->doc, tree, BAD_CAST prefix);
	while (nsptr != NULL) {
		if (counter > 1000) {
			return NULL;
		}
		snprintf(prefix, sizeof(prefix), "default%d", counter++);
		nsptr = xmlSearchNs(tree->doc, tree, BAD_CAST prefix);
	}
	return xmlNewNs(tree, uri, BAD_CAST prefix);
}

/* `dom_get_ns_unchecked`: libxml2's failure means a prefix conflict, which the
 * legacy API resolves instead of reporting. */
static xmlNsPtr php_dom_shim_get_ns(xmlNodePtr nodep, const xmlChar *uri, const xmlChar *prefix)
{
	xmlNsPtr nsptr = xmlNewNs(nodep, uri, prefix);
	if (nsptr == NULL) {
		nsptr = php_dom_shim_resolve_prefix_conflict(nodep, uri);
	}
	return nsptr;
}

/* `setAttributeNS` for the legacy API: a `xmlns`/`xmlns:*` name with the
 * xmlns namespace URI declares a namespace, not an attribute. Returns 0 on
 * success, NAMESPACE_ERR (14) when the declaration cannot be made. */
int php_dom_shim_set_attribute_ns_legacy(
	xmlNodePtr elem, const xmlChar *uri, const xmlChar *prefix,
	const xmlChar *local_name, const xmlChar *value, void (*preserve_children)(xmlAttrPtr))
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
	preserve_children(xmlHasNsProp(elem, local_name, uri));
	if (is_xmlns) {
		nsptr = php_dom_shim_get_nsdecl(elem, prefix == NULL ? NULL : local_name);
		if (nsptr == NULL) {
			xmlNewNs(elem, value, prefix == NULL ? NULL : local_name);
			if (elem->doc != NULL) {
				xmlReconciliateNs(elem->doc, elem);
			}
		} else if (nsptr->href != NULL) {
			xmlFree(BAD_CAST nsptr->href);
			nsptr->href = xmlStrdup(value);
		}
		return 0;
	}
	/* A default declaration for another URI cannot carry this attribute, so a
	 * prefixed sibling with the same href is preferred, else a fresh prefix. */
	nsptr = xmlSearchNsByHref(elem->doc, elem, uri);
	if (nsptr != NULL && nsptr->prefix == NULL) {
		xmlNsPtr tmp = nsptr->next;
		while (tmp != NULL) {
			if (tmp->prefix != NULL && tmp->href != NULL && xmlStrEqual(tmp->href, uri)) {
				nsptr = tmp;
				break;
			}
			tmp = tmp->next;
		}
		if (tmp == NULL) {
			nsptr = php_dom_shim_resolve_prefix_conflict(elem, nsptr->href);
		}
	}
	if (nsptr == NULL) {
		if ((prefix != NULL && xmlStrEqual(prefix, BAD_CAST "xml")
				&& !xmlStrEqual(uri, BAD_CAST "http://www.w3.org/XML/1998/namespace"))
			|| (prefix != NULL && xmlStrEqual(prefix, BAD_CAST "xmlns")
				&& !xmlStrEqual(uri, BAD_CAST "http://www.w3.org/2000/xmlns/"))
			|| (prefix != NULL && xmlStrEqual(uri, BAD_CAST "http://www.w3.org/2000/xmlns/")
				&& !xmlStrEqual(prefix, BAD_CAST "xmlns"))) {
			return 14;
		}
		nsptr = php_dom_shim_get_ns(elem, uri, prefix);
		if (elem->doc != NULL) {
			xmlReconciliateNs(elem->doc, elem);
		}
	}
	if (nsptr == NULL) {
		return 14;
	}
	if (xmlSetNsProp(elem, nsptr, local_name, value) == NULL) {
		return 14;
	}
	return 0;
}

/* ---- misc ----------------------------------------------------------------------------- */

void php_dom_shim_init(void)
{
	xmlInitParser();
}

/* The DOM object cache is keyed by `xmlNodePtr` (php_libxml_node_ptr), just as
 * ext/libxml keys it through `node->_private`. libxml2 recycles a freed node's
 * address at once, so the last owner of an entry has to drop it here or the
 * next allocation looks live. The callback gets node storage after the node's
 * own fields are freed, but - unlike the node types that always go through
 * xmlFreeNodeInternal - it also fires for a document freed by xmlFreeDoc
 * (xmlFreeDocInternal), which is why the hook lives on libxml2's deregister
 * path and not in our own free wrappers. Must be the only user of
 * xmlDeregisterNodeDefault. */
typedef void (*php_dom_shim_node_free_cb)(xmlNodePtr node);
/* xmlDeregisterNodeDefault is process-wide. Installed once by the Rust host;
 * its callback dispatches to Rust's current thread-local node cache. */
static xmlDeregisterNodeFunc php_dom_shim_dereg_prev = NULL;
static php_dom_shim_node_free_cb php_dom_shim_dereg_cb = NULL;

static void php_dom_shim_deregister_node(xmlNodePtr node)
{
	if (php_dom_shim_dereg_cb != NULL) {
		php_dom_shim_dereg_cb(node);
	}
	if (php_dom_shim_dereg_prev != NULL) {
		php_dom_shim_dereg_prev(node);
	}
}

void php_dom_shim_set_deregister_hook(php_dom_shim_node_free_cb cb)
{
	xmlDeregisterNodeFunc previous;
	php_dom_shim_dereg_cb = cb;
	previous = xmlDeregisterNodeDefault(php_dom_shim_deregister_node);
	/* Reinstalling our hook must not chain it to itself on the next free. */
	if (previous != php_dom_shim_deregister_node) {
		php_dom_shim_dereg_prev = previous;
	}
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
	if (attr->type == XML_ATTRIBUTE_DECL) {
		const xmlChar *value = ((const xmlAttribute *) attr)->defaultValue;
		return (xmlChar *) (value != NULL ? value : BAD_CAST "");
	}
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

void php_dom_shim_xpath_set_errors(xmlXPathContextPtr ctxt, void *user, xmlStructuredErrorFunc callback)
{
	ctxt->userData = user;
	ctxt->error = callback;
}

const xmlChar *php_dom_shim_xpath_error_message(const xmlError *error)
{
	if (error == NULL || error->message != NULL) {
		return error ? BAD_CAST error->message : NULL;
	}
	/* Some libxml versions report the code only to a context handler. */
	static const char *const xpath_errors[] = {
		"Ok", "Number encoding", "Unfinished literal", "Start of literal",
		"Expected $ for variable reference", "Undefined variable",
		"Invalid predicate", "Invalid expression", "Unclosed curly brace",
		"Unregistered function", "Invalid operand", "Invalid type",
		"Invalid number of arguments", "Invalid context size",
		"Invalid context position", "Memory allocation error", "Syntax error",
		"Resource error", "Sub resource error", "Undefined namespace prefix",
		"Encoding error", "Char out of XML range",
	};
	int index = error->code - XML_XPATH_EXPRESSION_OK;
	if (index >= 0 && (size_t) index < sizeof(xpath_errors) / sizeof(*xpath_errors)) {
		return BAD_CAST xpath_errors[index];
	}
	return NULL;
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
