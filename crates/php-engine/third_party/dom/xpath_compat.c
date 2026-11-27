/* Shared DOM/XSL XPath callbacks: only libxml2 is needed. */
#include <libxml/xpathInternals.h>

void *php_dom_shim_xpath_callback_data(xmlXPathParserContextPtr ctxt)
{
	return (ctxt && ctxt->context) ? ctxt->context->userData : NULL;
}

const xmlChar *php_dom_shim_context_function(xmlXPathParserContextPtr ctxt)
{
	return (ctxt && ctxt->context) ? ctxt->context->function : NULL;
}

const xmlChar *php_dom_shim_context_function_uri(xmlXPathParserContextPtr ctxt)
{
	return (ctxt && ctxt->context) ? ctxt->context->functionURI : NULL;
}

/* ---- the XPath value stack (ext/dom/xpath_callbacks.c keeps this in C too) ----------- */

int php_dom_shim_xpath_type(xmlXPathObjectPtr o)
{
	return o ? (int) o->type : 0;
}

const xmlChar *php_dom_shim_xpath_string(xmlXPathObjectPtr o)
{
	return o ? o->stringval : NULL;
}

double php_dom_shim_xpath_number(xmlXPathObjectPtr o)
{
	return o ? o->floatval : 0;
}

int php_dom_shim_xpath_bool(xmlXPathObjectPtr o)
{
	return o ? (int) o->boolval : 0;
}

int php_dom_shim_xpath_nodeset_count(xmlXPathObjectPtr o)
{
	if (o == NULL || o->nodesetval == NULL) {
		return 0;
	}
	return o->nodesetval->nodeNr;
}

xmlNodePtr php_dom_shim_xpath_nodeset_node(xmlXPathObjectPtr o, int i)
{
	return o->nodesetval->nodeTab[i];
}

xmlXPathObjectPtr php_dom_shim_value_pop(xmlXPathParserContextPtr ctxt)
{
	return valuePop(ctxt);
}

void php_dom_shim_value_push(xmlXPathParserContextPtr ctxt, xmlXPathObjectPtr o)
{
	valuePush(ctxt, o);
}

xmlXPathObjectPtr php_dom_shim_new_string(const xmlChar *s)
{
	return xmlXPathNewString(s);
}

xmlXPathObjectPtr php_dom_shim_new_boolean(int b)
{
	return xmlXPathNewBoolean(b);
}

xmlXPathObjectPtr php_dom_shim_new_nodeset(xmlNodePtr n)
{
	return xmlXPathNewNodeSet(n);
}
