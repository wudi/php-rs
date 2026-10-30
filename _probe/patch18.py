p = 'crates/php-engine/third_party/dom/dom_compat.c'
s = open(p).read()


def sub(old, new):
    global s
    assert old in s, old[:80]
    s = s.replace(old, new, 1)


sub('''/* Push a parse context's error state on the stack; pop with
 * `php_dom_shim_pop_errors`. */
void php_dom_shim_push_errors(xmlParserCtxtPtr ctxt, php_dom_shim_error_cb cb, void *user)
{''','''/* Push a parse context's error state on the stack; pop with
 * `php_dom_shim_pop_errors`.
 *
 * `bare` reproduces a NULL callback ctx, which is what ext/libxml installs for
 * `xmlReadMemory`/`xmlReadFile` (SimpleXML): libxml2 then calls the handler
 * once per fragment, so `php_libxml_internal_error_handler_ex` reports each
 * piece separately instead of waiting for the trailing newline. A *parser*
 * context (ext/dom) buffers as before. */
void php_dom_shim_push_errors_ex(xmlParserCtxtPtr ctxt, php_dom_shim_error_cb cb, void *user, int bare)
{''')

sub('''	memset(st, 0, sizeof(*st));
	st->cb = cb;
	st->user = user;
	st->ctxt = ctxt;''','''	memset(st, 0, sizeof(*st));
	st->cb = cb;
	st->user = user;
	st->ctxt = bare ? NULL : ctxt;''')

open(p, 'w').write(s)
print("ok")
