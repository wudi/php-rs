p = 'crates/php-engine/third_party/dom/dom_compat.c'
s = open(p).read()


def sub(old, new):
    global s
    assert old in s, old[:80]
    s = s.replace(old, new, 1)


# bare mode: also capture the libxml2 messages that bypass the SAX handlers
# and reach the global generic error function, so one message is assembled
# from every fragment exactly as `LIBXML(error_buffer)` does.
sub('''	if (st->bare) {
		/* No parser context: `php_libxml_internal_error_handler_ex` is called
		 * once per fragment, and every call reports its accumulated text. */
		while (len > 0 && frag[len - 1] == '\\n') {
			len--;
		}
		{
			size_t cap = st->buffer_len + len + 1;
			char *nb = realloc(st->buffer, cap);
			if (nb == NULL) {
				return;
			}
			st->buffer = nb;
			st->buffer_cap = cap;
			memcpy(st->buffer + st->buffer_len, frag, len);
			st->buffer_len += len;
			st->buffer[st->buffer_len] = '\\0';
		}
		st->cb(is_warning, st->buffer, st->line, st->user);
		st->buffer_len = 0;
		return;
	}''', '')

sub('''	memset(st, 0, sizeof(*st));
	st->cb = cb;
	st->user = user;
	st->ctxt = bare ? NULL : ctxt;
	st->bare = bare;''','''	memset(st, 0, sizeof(*st));
	st->cb = cb;
	st->user = user;
	st->ctxt = bare ? NULL : ctxt;
	st->bare = bare;
	if (bare) {
		/* A NULL callback context means libxml2's *global* error function is
		 * what reports the message fragments (ext/libxml installs one). Point
		 * it at this state so every fragment lands in the same buffer. */
		php_dom_shim_saved_global = php_dom_shim_global_state;
		php_dom_shim_global_state = st;
		xmlSetGenericErrorFunc(NULL, php_dom_shim_global_error);
	}''')

sub('''void php_dom_shim_pop_errors(xmlParserCtxtPtr ctxt)
{
	if (php_dom_shim_depth > 0) {
		php_dom_shim_error_state *st = php_dom_shim_stack[--php_dom_shim_depth];
		(void) ctxt;
		free(st->buffer);
		free(st);
	}
}''','''void php_dom_shim_pop_errors(xmlParserCtxtPtr ctxt)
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
}''')

sub('''static void *php_dom_shim_global_state = NULL;''','''static void *php_dom_shim_global_state = NULL;
static void *php_dom_shim_saved_global = NULL;''')

open(p, 'w').write(s)
print("ok")
