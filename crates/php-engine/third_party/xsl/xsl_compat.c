/*
 * The parts of ext/xsl that need libxslt/libxml2 struct or varargs access.
 *
 * Everything else calls libxslt directly from Rust. The structs stay opaque
 * there (as in ext/dom's ffi.rs), so field writes and the variadic error
 * handlers live here.
 */

#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libxml/tree.h>
#include <libxml/parser.h>
#include <libxml/globals.h>
#include <libxml/xmlerror.h>
#include <libxml/xpathInternals.h>

#include <libxslt/xslt.h>
#include <libxslt/xsltInternals.h>
#include <libxslt/xsltutils.h>
#include <libxslt/transform.h>
#include <libxslt/security.h>
#include <libxslt/variables.h>
#include <libxslt/extensions.h>

#include <libexslt/exslt.h>

/* `PHP_LIBXML_SANITIZE_GLOBALS(parse)` plus the two settings ext/xsl applies
 * before xsltParseStylesheetDoc (php_libxml.h:237, xsltprocessor.c).
 * s[0..5]: loadsubset, validate, pedantic, substitute, linenrs, blanks. */
void php_xsl_shim_parse_globals_begin(int *s)
{
	s[0] = xmlLoadExtDtdDefaultValue;
	xmlLoadExtDtdDefaultValue = 0;
	s[1] = xmlDoValidityCheckingDefaultValue;
	xmlDoValidityCheckingDefaultValue = 0;
	s[2] = xmlPedanticParserDefault(0);
	s[3] = xmlSubstituteEntitiesDefault(0);
	s[4] = xmlLineNumbersDefault(0);
	s[5] = xmlKeepBlanksDefault(1);

	xmlSubstituteEntitiesDefault(1);
	xmlLoadExtDtdDefaultValue = XML_DETECT_IDS | XML_COMPLETE_ATTRS;
}

void php_xsl_shim_parse_globals_end(int *s)
{
	xmlLoadExtDtdDefaultValue = s[0];
	xmlDoValidityCheckingDefaultValue = s[1];
	(void) xmlPedanticParserDefault(s[2]);
	(void) xmlSubstituteEntitiesDefault(s[3]);
	(void) xmlLineNumbersDefault(s[4]);
	(void) xmlKeepBlanksDefault(s[5]);
}

/* libxml2's `xmlFree` is a function *pointer*, so it needs a call site here. */
void php_xsl_shim_free(void *p)
{
	xmlFree(p);
}

/* profStep: xsltApplyStylesheetUser() writes the profile through a FILE*. */
FILE *php_xsl_shim_open_profile(const char *path)
{
	return fopen(path, "w");
}

void php_xsl_shim_close_profile(FILE *f)
{
	if (f) {
		fclose(f);
	}
}

long php_xsl_shim_max_depth(void) { return xsltMaxDepth; }
long php_xsl_shim_max_vars(void) { return xsltMaxVars; }
int php_xsl_shim_libxslt_version(void) { return xsltLibxsltVersion; }
int php_xsl_shim_libxml_version(void) { return xsltLibxmlVersion; }

xmlDocPtr php_xsl_shim_stylesheet_doc(xsltStylesheetPtr sheet)
{
	return sheet ? sheet->doc : NULL;
}

void php_xsl_shim_set_context(xsltTransformContextPtr ctxt, int xinclude,
	long max_depth, long max_vars, void *priv)
{
	ctxt->xinclude = xinclude;
	ctxt->maxTemplateDepth = max_depth;
	ctxt->maxTemplateVars = max_vars;
	ctxt->_private = priv;
}

int php_xsl_shim_set_secpref(xsltSecurityPrefsPtr prefs, int option)
{
	return xsltSetSecurityPrefs(prefs, (xsltSecurityOption) option, xsltSecurityForbid);
}

const xmlChar *php_xsl_shim_context_function(xmlXPathParserContextPtr ctxt)
{
	return (ctxt && ctxt->context) ? ctxt->context->function : NULL;
}

const xmlChar *php_xsl_shim_context_function_uri(xmlXPathParserContextPtr ctxt)
{
	return (ctxt && ctxt->context) ? ctxt->context->functionURI : NULL;
}

/* `node->_private` of a namespace node in an XPath nodeset: libxml2 stores the
 * element that owns the declaration there. */
xmlNodePtr php_xsl_shim_ns_private(xmlNodePtr n)
{
	return n ? (xmlNodePtr) ((xmlNsPtr) n)->_private : NULL;
}

/* ---- the XPath extension-function trampolines --------------------------------------- */

/* mode: 0 = php:functionString (nodesets become strings),
 *       1 = php:function (nodesets become node arrays),
 *       2 = a registerPHPFunctionNS() namespace (the URI is in the context) */
typedef void (*php_xsl_func_cb)(xmlXPathParserContextPtr ctxt, int nargs, int mode);

static php_xsl_func_cb php_xsl_func_handler = NULL;

static void php_xsl_function_string_trampoline(xmlXPathParserContextPtr ctxt, int nargs)
{
	if (php_xsl_func_handler) {
		php_xsl_func_handler(ctxt, nargs, 0);
	}
}

static void php_xsl_function_object_trampoline(xmlXPathParserContextPtr ctxt, int nargs)
{
	if (php_xsl_func_handler) {
		php_xsl_func_handler(ctxt, nargs, 1);
	}
}

static void php_xsl_custom_trampoline(xmlXPathParserContextPtr ctxt, int nargs)
{
	if (php_xsl_func_handler) {
		php_xsl_func_handler(ctxt, nargs, 2);
	}
}

void php_xsl_shim_set_func_handler(php_xsl_func_cb cb)
{
	php_xsl_func_handler = cb;
}

void php_xsl_shim_register_php_ns(void)
{
	xsltRegisterExtModuleFunction((const xmlChar *) "functionString",
		(const xmlChar *) "http://php.net/xsl", php_xsl_function_string_trampoline);
	xsltRegisterExtModuleFunction((const xmlChar *) "function",
		(const xmlChar *) "http://php.net/xsl", php_xsl_function_object_trampoline);
}

int php_xsl_shim_register_ctxt_function(xsltTransformContextPtr ctxt,
	const xmlChar *name, const xmlChar *ns)
{
	return xsltRegisterExtFunction(ctxt, name, ns, php_xsl_custom_trampoline);
}

void php_xsl_shim_exslt_register_all(void)
{
	exsltRegisterAll();
}

/* ---- the XPath value stack (ext/dom/xpath_callbacks.c keeps this in C too) ----------- */

int php_xsl_shim_xpath_type(xmlXPathObjectPtr o)
{
	return o ? (int) o->type : 0;
}

const xmlChar *php_xsl_shim_xpath_string(xmlXPathObjectPtr o)
{
	return o ? o->stringval : NULL;
}

double php_xsl_shim_xpath_number(xmlXPathObjectPtr o)
{
	return o ? o->floatval : 0;
}

int php_xsl_shim_xpath_bool(xmlXPathObjectPtr o)
{
	return o ? (int) o->boolval : 0;
}

int php_xsl_shim_xpath_nodeset_count(xmlXPathObjectPtr o)
{
	if (o == NULL || o->nodesetval == NULL) {
		return 0;
	}
	return o->nodesetval->nodeNr;
}

xmlNodePtr php_xsl_shim_xpath_nodeset_node(xmlXPathObjectPtr o, int i)
{
	return o->nodesetval->nodeTab[i];
}

xmlXPathObjectPtr php_xsl_shim_value_pop(xmlXPathParserContextPtr ctxt)
{
	return valuePop(ctxt);
}

void php_xsl_shim_value_push(xmlXPathParserContextPtr ctxt, xmlXPathObjectPtr o)
{
	valuePush(ctxt, o);
}

xmlXPathObjectPtr php_xsl_shim_new_string(const xmlChar *s)
{
	return xmlXPathNewString(s);
}

xmlXPathObjectPtr php_xsl_shim_new_boolean(int b)
{
	return xmlXPathNewBoolean(b);
}

xmlXPathObjectPtr php_xsl_shim_new_nodeset(xmlNodePtr n)
{
	return xmlXPathNewNodeSet(n);
}

/* ---- error reporting ----------------------------------------------------------------- */

/* `php_libxml_internal_error_handler_ex`: fragments are accumulated until one
 * ends with a newline, then reported as a single warning. */
/* ext/libxml reports every libxslt fragment as an E_WARNING, so the callback
 * needs neither a level nor a line. */
typedef void (*php_xsl_error_cb)(const char *msg, void *user);

static php_xsl_error_cb php_xsl_error_handler_cb = NULL;
static void *php_xsl_error_handler_user = NULL;
static char *php_xsl_error_buffer = NULL;
static size_t php_xsl_error_buffer_len = 0;
static size_t php_xsl_error_buffer_cap = 0;

static void php_xsl_emit(const char *frag, size_t len)
{
	int output = 0;
	size_t i;

	while (len > 0 && frag[len - 1] == '\n') {
		len--;
		output = 1;
	}
	if (php_xsl_error_buffer_len + len + 1 > php_xsl_error_buffer_cap) {
		size_t cap = (php_xsl_error_buffer_len + len + 1) * 2;
		char *nb = realloc(php_xsl_error_buffer, cap);
		if (nb == NULL) {
			return;
		}
		php_xsl_error_buffer = nb;
		php_xsl_error_buffer_cap = cap;
	}
	for (i = 0; i < len; i++) {
		/* the C code appends `len` bytes of a NUL-terminated fragment, so the
		 * terminator itself ends up in the buffer; harmless for output */
		php_xsl_error_buffer[php_xsl_error_buffer_len + i] = frag[i];
	}
	php_xsl_error_buffer_len += len;
	php_xsl_error_buffer[php_xsl_error_buffer_len] = '\0';

	if (output) {
		if (php_xsl_error_handler_cb != NULL) {
			php_xsl_error_handler_cb(php_xsl_error_buffer, php_xsl_error_handler_user);
		}
		php_xsl_error_buffer_len = 0;
		php_xsl_error_buffer[0] = '\0';
	}
}

/* `xsl_try_output_replaced_error_message`: replace one occurrence. */
static char *php_xsl_replace(const char *msg, size_t len, const char *search,
	const char *replace)
{
	const char *at = strstr(msg, search);
	size_t slen, rlen;
	char *out;

	if (at == NULL) {
		return NULL;
	}
	slen = strlen(search);
	rlen = strlen(replace);
	out = malloc(len - slen + rlen + 1);
	if (out == NULL) {
		return NULL;
	}
	memcpy(out, msg, (size_t) (at - msg));
	memcpy(out + (at - msg), replace, rlen);
	memcpy(out + (at - msg) + rlen, at + slen, len - (size_t) (at - msg) - slen);
	out[len - slen + rlen] = '\0';
	return out;
}

/* `xsl_libxslt_error_handler` (ext/xsl/php_xsl.c): libxslt's generic error.
 * A literal "%s" means libxslt already built the whole message and wants PHP's
 * property names substituted for libxslt's --maxdepth/--maxvars wording. */
static void php_xsl_generic_error(void *ctx, const char *msg, ...)
{
	va_list ap;
	char *buf = NULL;
	int len;

	(void) ctx;
	va_start(ap, msg);
	if (strcmp(msg, "%s") == 0) {
		const char *arg = va_arg(ap, const char *);
		if (arg != NULL) {
			char *rewritten = php_xsl_replace(arg, strlen(arg),
				"xsltMaxDepth (--maxdepth)", "$maxTemplateDepth");
			if (rewritten == NULL) {
				rewritten = php_xsl_replace(arg, strlen(arg),
					"maxTemplateVars (--maxvars)", "$maxTemplateVars");
			}
			php_xsl_emit(rewritten != NULL ? rewritten : arg,
				rewritten != NULL ? strlen(rewritten) : strlen(arg));
			free(rewritten);
		}
	} else {
		va_list ap2;
		va_copy(ap2, ap);
		len = vsnprintf(NULL, 0, msg, ap2);
		va_end(ap2);
		if (len >= 0) {
			buf = malloc((size_t) len + 1);
			if (buf != NULL) {
				vsnprintf(buf, (size_t) len + 1, msg, ap);
				php_xsl_emit(buf, (size_t) len);
				free(buf);
			}
		}
	}
	va_end(ap);
}

/* ext/libxml installs a global handler for libxml2's own messages; libxslt
 * reaches them outside a parser context too. */
static void php_xsl_xml_error(void *ctx, const char *msg, ...)
{
	va_list ap;
	char *buf = NULL;
	int len;

	(void) ctx;
	va_start(ap, msg);
	{
		va_list ap2;
		va_copy(ap2, ap);
		len = vsnprintf(NULL, 0, msg, ap2);
		va_end(ap2);
	}
	if (len >= 0) {
		buf = malloc((size_t) len + 1);
		if (buf != NULL) {
			vsnprintf(buf, (size_t) len + 1, msg, ap);
			php_xsl_emit(buf, (size_t) len);
			free(buf);
		}
	}
	va_end(ap);
}

void php_xsl_shim_install_error_handlers(php_xsl_error_cb cb, void *user)
{
	php_xsl_error_handler_cb = cb;
	php_xsl_error_handler_user = user;
	xsltSetGenericErrorFunc(NULL, php_xsl_generic_error);
	xmlSetGenericErrorFunc(NULL, php_xsl_xml_error);
}

void php_xsl_shim_clear_error_handlers(void)
{
	xsltSetGenericErrorFunc(NULL, NULL);
	xmlSetGenericErrorFunc(NULL, NULL);
	php_xsl_error_handler_cb = NULL;
	php_xsl_error_handler_user = NULL;
	php_xsl_error_buffer_len = 0;
	free(php_xsl_error_buffer);
	php_xsl_error_buffer = NULL;
	php_xsl_error_buffer_cap = 0;
}
