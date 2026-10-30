p = 'crates/php-engine/third_party/dom/dom_compat.c'
s = open(p).read()


def sub(old, new):
    global s
    assert old in s, old[:80]
    s = s.replace(old, new, 1)


sub('''	int line;
	xmlParserCtxtPtr ctxt;
} php_dom_shim_error_state;''','''	int line;
	xmlParserCtxtPtr ctxt;
	/* report every fragment immediately (a NULL libxml2 callback ctx) */
	int bare;
} php_dom_shim_error_state;''')

sub('''static void php_dom_shim_emit(php_dom_shim_error_state *st, int is_warning, const char *frag, size_t len)
{
	int output = 0;

	if (st == NULL) {
		return;
	}''','''static void php_dom_shim_emit(php_dom_shim_error_state *st, int is_warning, const char *frag, size_t len)
{
	int output = 0;

	if (st == NULL) {
		return;
	}
	if (st->bare) {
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
	}''')

sub('''	memset(st, 0, sizeof(*st));
	st->cb = cb;
	st->user = user;
	st->ctxt = bare ? NULL : ctxt;''','''	memset(st, 0, sizeof(*st));
	st->cb = cb;
	st->user = user;
	st->ctxt = bare ? NULL : ctxt;
	st->bare = bare;''')

open(p, 'w').write(s)
print("ok")
