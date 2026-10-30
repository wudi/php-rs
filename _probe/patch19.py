p = 'crates/php-engine/third_party/dom/dom_compat.c'
s = open(p).read()
old = '''/* `php_libxml_attr_value`: the fast path for a single text child. */'''
new = '''void php_dom_shim_push_errors(xmlParserCtxtPtr ctxt, php_dom_shim_error_cb cb, void *user)
{
	php_dom_shim_push_errors_ex(ctxt, cb, user, 0);
}

/* `php_libxml_attr_value`: the fast path for a single text child. */'''
assert old in s
s = s.replace(old, new, 1)
open(p, 'w').write(s)

p = 'crates/php-engine/src/builtins/dom/ffi.rs'
s = open(p).read()
old = '''    pub fn php_dom_shim_push_errors(ctxt: xmlParserCtxtPtr, cb: Option<ErrorCb>, user: *mut c_void);'''
new = '''    pub fn php_dom_shim_push_errors(ctxt: xmlParserCtxtPtr, cb: Option<ErrorCb>, user: *mut c_void);
    /// The same, with a NULL callback context (libxml2 calls back per
    /// fragment, as ext/libxml's `xmlReadMemory` path sees it).
    pub fn php_dom_shim_push_errors_ex(
        ctxt: xmlParserCtxtPtr,
        cb: Option<ErrorCb>,
        user: *mut c_void,
        bare: c_int,
    );'''
assert old in s
s = s.replace(old, new, 1)
open(p, 'w').write(s)

p = 'crates/php-engine/src/builtins/dom/document.rs'
s = open(p).read()
old = '''pub fn parse(
    vm: &mut Vm,
    props: &DocProps,
    mode: LoadMode,
    source: &[u8],
    options: i64,
    modern: bool,
    as_html: bool,
) -> (Option<*mut ffi::xmlDoc>, ParseErrors) {'''
new = '''pub fn parse(
    vm: &mut Vm,
    props: &DocProps,
    mode: LoadMode,
    source: &[u8],
    options: i64,
    modern: bool,
    as_html: bool,
) -> (Option<*mut ffi::xmlDoc>, ParseErrors) {
    parse_ex(vm, props, mode, source, options, modern, as_html, false)
}

/// `parse` with the error-callback shape selected. `bare` mirrors a NULL
/// context, which reports every libxml2 fragment separately (SimpleXML).
#[allow(clippy::too_many_arguments)]
pub fn parse_ex(
    vm: &mut Vm,
    props: &DocProps,
    mode: LoadMode,
    source: &[u8],
    options: i64,
    modern: bool,
    as_html: bool,
    bare: bool,
) -> (Option<*mut ffi::xmlDoc>, ParseErrors) {'''
assert old in s
s = s.replace(old, new, 1)
old = '''        ffi::php_dom_shim_push_errors(
            ctxt,
            Some(parse_error_cb),
            &mut errors as *mut _ as *mut c_void,
        );
        // the memory parser's base directory, as dom_document_parser sets it'''
new = '''        ffi::php_dom_shim_push_errors_ex(
            ctxt,
            Some(parse_error_cb),
            &mut errors as *mut _ as *mut c_void,
            bare as std::os::raw::c_int,
        );
        // the memory parser's base directory, as dom_document_parser sets it'''
assert old in s
s = s.replace(old, new, 1)
open(p, 'w').write(s)
print("ok")
