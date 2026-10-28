/*
 * The expat-compatibility layer of php-src's ext/xml (compat.c) compiled
 * against libxml2 directly instead of through the Zend engine.
 *
 * `compat.c` is a verbatim copy of php-src's ext/xml/compat.c; this header
 * supplies the handful of Zend helpers it uses (allocation, string building,
 * assertions) and the `expat_compat.h` types. Keeping the file verbatim is
 * deliberate: the namespace qualification order, the default-handler byte
 * ranges and the entity handling are exactly what the phpt suite asserts.
 */
#ifndef PHP_XML_COMPAT_SHIM_H
#define PHP_XML_COMPAT_SHIM_H

#include <assert.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libxml/parser.h>
#include <libxml/parserInternals.h>
#include <libxml/tree.h>
#include <libxml/hash.h>

#define LIBXML_EXPAT_COMPAT 1

#define ZEND_ASSERT assert
#define ZEND_DIAGNOSTIC_IGNORED_START(x)
#define ZEND_DIAGNOSTIC_IGNORED_END

#define PHP_XML_API

static inline void *emalloc(size_t n)
{
	void *p = malloc(n ? n : 1);
	if (!p) {
		abort();
	}
	return p;
}

static inline void efree(void *p) { free(p); }

static inline void *safe_emalloc(size_t nmemb, size_t size, size_t offset)
{
	if (size != 0 && nmemb > (size_t)-1 / size) {
		abort();
	}
	return emalloc(nmemb * size + offset);
}

static inline char *estrndup(const char *s, size_t n)
{
	char *r = emalloc(n + 1);
	memcpy(r, s, n);
	r[n] = '\0';
	return r;
}

/* `spprintf`: snprintf into a fresh buffer, returning the length. */
static inline int spprintf(char **buf, size_t max_len, const char *format, ...)
{
	va_list args;
	va_start(args, format);
	int len = vsnprintf(NULL, 0, format, args);
	va_end(args);
	(void)max_len;
	*buf = emalloc((size_t)len + 1);
	va_start(args, format);
	vsnprintf(*buf, (size_t)len + 1, format, args);
	va_end(args);
	return len;
}

/* php_libxml.h's inline, applied right after xmlCreatePushParserCtxt. */
static inline void php_libxml_sanitize_parse_ctxt_options(xmlParserCtxtPtr ctxt)
{
	ctxt->loadsubset = 0;
	ctxt->validate = 0;
	ctxt->pedantic = 0;
	ctxt->replaceEntities = 0;
	ctxt->linenumbers = 0;
	ctxt->keepBlanks = 1;
	ctxt->options = 0;
}

typedef xmlChar XML_Char;

typedef struct XML_Parser_Struct *XML_Parser;

typedef void (*XML_StartElementHandler)(void *, const XML_Char *, const XML_Char **);
typedef void (*XML_EndElementHandler)(void *, const XML_Char *);
typedef void (*XML_CharacterDataHandler)(void *, const XML_Char *, int);
typedef void (*XML_ProcessingInstructionHandler)(void *, const XML_Char *, const XML_Char *);
typedef void (*XML_CommentHandler)(void *, const XML_Char *);
typedef void (*XML_DefaultHandler)(void *, const XML_Char *, int);
typedef void (*XML_UnparsedEntityDeclHandler)(void *, const XML_Char *, const XML_Char *, const XML_Char *, const XML_Char *, const XML_Char *);
typedef void (*XML_NotationDeclHandler)(void *, const XML_Char *, const XML_Char *, const XML_Char *, const XML_Char *);
typedef int (*XML_ExternalEntityRefHandler)(XML_Parser, const XML_Char *, const XML_Char *, const XML_Char *, const XML_Char *);
typedef void (*XML_StartNamespaceDeclHandler)(void *, const XML_Char *, const XML_Char *);
typedef void (*XML_EndNamespaceDeclHandler)(void *, const XML_Char *);

typedef struct XML_Memory_Handling_Suite {
	void *(*malloc_fcn)(size_t size);
	void *(*realloc_fcn)(void *ptr, size_t size);
	void (*free_fcn)(void *ptr);
} XML_Memory_Handling_Suite;

struct XML_Parser_Struct {
	int use_namespace;

	xmlChar *_ns_separator;

	void *user;
	xmlParserCtxtPtr parser;

	XML_StartElementHandler h_start_element;
	XML_EndElementHandler h_end_element;
	XML_CharacterDataHandler h_cdata;
	XML_ProcessingInstructionHandler h_pi;
	XML_CommentHandler h_comment;
	XML_DefaultHandler h_default;
	XML_UnparsedEntityDeclHandler h_unparsed_entity_decl;
	XML_NotationDeclHandler h_notation_decl;
	XML_ExternalEntityRefHandler h_external_entity_ref;
	XML_StartNamespaceDeclHandler h_start_ns;
	XML_EndNamespaceDeclHandler h_end_ns;
};

enum XML_Error {
	XML_ERROR_NONE,
	XML_ERROR_NO_MEMORY,
	XML_ERROR_SYNTAX,
	XML_ERROR_NO_ELEMENTS,
	XML_ERROR_INVALID_TOKEN,
	XML_ERROR_UNCLOSED_TOKEN,
	XML_ERROR_PARTIAL_CHAR,
	XML_ERROR_TAG_MISMATCH,
	XML_ERROR_DUPLICATE_ATTRIBUTE,
	XML_ERROR_JUNK_AFTER_DOC_ELEMENT,
	XML_ERROR_PARAM_ENTITY_REF,
	XML_ERROR_UNDEFINED_ENTITY,
	XML_ERROR_RECURSIVE_ENTITY_REF,
	XML_ERROR_ASYNC_ENTITY,
	XML_ERROR_BAD_CHAR_REF,
	XML_ERROR_BINARY_ENTITY_REF,
	XML_ERROR_ATTRIBUTE_EXTERNAL_ENTITY_REF,
	XML_ERROR_MISPLACED_XML_PI,
	XML_ERROR_UNKNOWN_ENCODING,
	XML_ERROR_INCORRECT_ENCODING,
	XML_ERROR_UNCLOSED_CDATA_SECTION,
	XML_ERROR_EXTERNAL_ENTITY_HANDLING,
	XML_ERROR_NOT_STANDALONE,
	XML_ERROR_UNEXPECTED_STATE,
	XML_ERROR_ENTITY_DECLARED_IN_PE,
	XML_ERROR_FEATURE_REQUIRES_XML_DTD,
	XML_ERROR_CANT_CHANGE_FEATURE_ONCE_PARSING
};

XML_Parser XML_ParserCreate(const XML_Char *);
XML_Parser XML_ParserCreateNS(const XML_Char *, XML_Char);
XML_Parser XML_ParserCreate_MM(const XML_Char *, const XML_Memory_Handling_Suite *, const XML_Char *);
void XML_SetUserData(XML_Parser, void *);
void *XML_GetUserData(XML_Parser);
void XML_SetElementHandler(XML_Parser, XML_StartElementHandler, XML_EndElementHandler);
void XML_SetCharacterDataHandler(XML_Parser, XML_CharacterDataHandler);
void XML_SetProcessingInstructionHandler(XML_Parser, XML_ProcessingInstructionHandler);
void XML_SetDefaultHandler(XML_Parser, XML_DefaultHandler);
void XML_SetUnparsedEntityDeclHandler(XML_Parser, XML_UnparsedEntityDeclHandler);
void XML_SetNotationDeclHandler(XML_Parser, XML_NotationDeclHandler);
void XML_SetExternalEntityRefHandler(XML_Parser, XML_ExternalEntityRefHandler);
void XML_SetStartNamespaceDeclHandler(XML_Parser, XML_StartNamespaceDeclHandler);
void XML_SetEndNamespaceDeclHandler(XML_Parser, XML_EndNamespaceDeclHandler);
int XML_Parse(XML_Parser, const XML_Char *, int data_len, int is_final);
int XML_GetErrorCode(XML_Parser);
const XML_Char *XML_ErrorString(int);
int XML_GetCurrentLineNumber(XML_Parser);
int XML_GetCurrentColumnNumber(XML_Parser);
long XML_GetCurrentByteIndex(XML_Parser);
int XML_GetCurrentByteCount(XML_Parser);
const XML_Char *XML_ExpatVersion(void);
void XML_ParserFree(XML_Parser);

/* xml_parse_helper's XML_PARSE_HUGE toggle (xml.c pokes the ctxt directly). */
void php_xml_shim_set_parse_huge(XML_Parser parser, int huge);

/* the LIBXML_* version constants ext/libxml reports */
const char *php_xml_shim_libxml_dotted_version(void);
int php_xml_shim_libxml_version(void);
const char *php_xml_shim_libxml_loaded_version(void);

#endif
