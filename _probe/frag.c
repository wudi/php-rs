#include <stdio.h>
#include <libxml/parser.h>
#include <libxml/xmlerror.h>

static void cb(void *c, const char *m, ...)
{
	(void)c;
	printf("FRAG[%s]\n", m);
}

int main(void)
{
	xmlSetGenericErrorFunc(NULL, (xmlGenericErrorFunc)cb);
	xmlDocPtr d = xmlReadMemory("<a><b></a>", 9, NULL, NULL, 0);
	printf("doc=%p\n", (void *)d);
	return 0;
}
