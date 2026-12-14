//! `DOMDocument` and `Dom\Document` methods (`ext/dom/document.c`,
//! `xml_document.c`, `html_document.c`).
//!
//! Parsing goes through `dom_document_parser`'s sequence: create the libxml2
//! context, install php's error accumulator, apply the document's
//! `validateOnParse`/`resolveExternals`/`preserveWhiteSpace`/`substituteEntities`
//! switches as parser options, parse, then take `ctxt->myDoc`.

use crate::args::Arguments as CallArgs;
use std::os::raw::{c_char, c_int, c_void};

use super::node::*;
use super::*;
use crate::builtins::arg;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

// ---- parser ---------------------------------------------------------------------------------

/// The error messages a parse produced, as `(is_warning, message)`.
#[derive(Default)]
pub struct ParseErrors {
    pub entries: Vec<(bool, Vec<u8>)>,
}

/// The validation error callbacks (`php_libxml_error_handler`) report through
/// the same accumulator as a parse; the messages are collected here and turned
/// into the method's warnings.
extern "C" fn validation_error_cb(
    _is_warning: c_int,
    msg: *const c_char,
    _line: c_int,
    user: *mut c_void,
) {
    if user.is_null() {
        return;
    }
    let state = unsafe { &mut *(user as *mut ParseErrors) };
    let bytes = if msg.is_null() {
        Vec::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(msg) }.to_bytes().to_vec()
    };
    state.entries.push((false, bytes));
}

/// `validation_error_cb` for `libxml_use_internal_errors(true)`: the same
/// message goes into `LIBXML(error_list)`.
extern "C" fn internal_error_cb(
    _is_warning: c_int,
    msg: *const c_char,
    _line: c_int,
    user: *mut c_void,
) {
    if user.is_null() {
        return;
    }
    let vm = unsafe { &mut *user.cast::<Vm<'_>>() };
    let bytes = if msg.is_null() {
        Vec::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(msg) }.to_bytes().to_vec()
    };
    super::libxml::issue_generic_error(vm, &bytes);
}

/// Install the global accumulator for schema/RelaxNG validation, which emits
/// errors outside any parser context.
pub fn with_validation_errors<T>(vm: &mut Vm, f: impl FnOnce() -> T) -> (T, ParseErrors) {
    let mut errors = ParseErrors::default();
    unsafe {
        if vm.ext.libxml.internal {
            ffi::php_dom_shim_set_global_error_handler(
                Some(internal_error_cb),
                std::ptr::from_mut(vm).cast(),
            );
        } else {
            ffi::php_dom_shim_set_global_error_handler(
                Some(validation_error_cb),
                &mut errors as *mut _ as *mut c_void,
            );
        }
    }
    let r = f();
    unsafe { ffi::php_dom_shim_clear_global_error_handler() };
    (r, errors)
}

extern "C" fn parse_error_cb(
    is_warning: c_int,
    msg: *const c_char,
    line: c_int,
    user: *mut c_void,
) {
    if user.is_null() {
        return;
    }
    let state = unsafe { &mut *(user as *mut ParseErrors) };
    let bytes = if msg.is_null() {
        Vec::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(msg) }.to_bytes().to_vec()
    };
    let _ = line;
    state.entries.push((is_warning != 0, bytes));
}

/// Which `dom_load_mode` a parse uses.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LoadMode {
    File,
    String,
}

/// `dom_document_parser`. Returns the parsed document, or `None` when the
/// input was not well formed (the caller reports the errors).
pub fn parse(
    vm: &mut Vm,
    props: &DocProps,
    mode: LoadMode,
    source: &[u8],
    options: i64,
    as_html: bool,
) -> (Option<*mut ffi::xmlDoc>, ParseErrors) {
    parse_ex(vm, props, mode, source, options, as_html, false)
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
    as_html: bool,
    bare: bool,
) -> (Option<*mut ffi::xmlDoc>, ParseErrors) {
    parse_memory(vm, props, mode, source, options, as_html, bare, None)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn parse_memory(
    vm: &mut Vm,
    props: &DocProps,
    mode: LoadMode,
    source: &[u8],
    options: i64,
    as_html: bool,
    bare: bool,
    encoding: Option<*mut c_void>,
) -> (Option<*mut ffi::xmlDoc>, ParseErrors) {
    let mut errors = ParseErrors::default();
    let validate = props.validateonparse;
    let resolve_externals = props.resolveexternals;
    let keep_blanks = props.preservewhitespace;
    let substitute_ent = props.substituteentities;
    let recover =
        props.recover || (options as c_int & ffi::XML_PARSE_RECOVER) == ffi::XML_PARSE_RECOVER;

    let mut opts = options as c_int;
    if validate {
        opts |= ffi::XML_PARSE_DTDVALID;
    }
    if resolve_externals {
        opts |= ffi::XML_PARSE_DTDATTR;
    }
    if substitute_ent {
        opts |= ffi::XML_PARSE_NOENT;
    }
    if !keep_blanks {
        opts |= ffi::XML_PARSE_NOBLANKS;
    }
    if recover {
        opts |= ffi::XML_PARSE_RECOVER;
    }
    if as_html {
        // `dom_load_html`: htmlCreate*ParserCtxt, then the same error bridge.
        // The full length is passed: an embedded NUL is data, not a terminator
        // (libxml2's HTML parser turns it into a space).
        let ctxt = unsafe {
            ffi::php_dom_shim_html_create_ctxt(
                source.as_ptr() as *const c_char,
                source.len() as c_int,
                std::ptr::null(),
            )
        };
        if ctxt.is_null() {
            return (None, errors);
        }
        unsafe {
            ffi::php_dom_shim_push_errors_ex(
                ctxt,
                Some(parse_error_cb),
                &mut errors as *mut _ as *mut c_void,
                0,
            );
            ffi::php_dom_shim_html_parse(ctxt, opts);
        }
        let doc = unsafe { ffi::php_dom_shim_html_take_doc(ctxt) };
        unsafe { ffi::php_dom_shim_pop_errors(ctxt) };
        unsafe { ffi::php_dom_shim_html_free_ctxt(ctxt) };
        return (if doc.is_null() { None } else { Some(doc) }, errors);
    }

    let ctxt = unsafe {
        ffi::xmlCreateMemoryParserCtxt(
            source.as_ptr() as *const std::os::raw::c_char,
            source.len() as c_int,
        )
    };
    if ctxt.is_null() {
        return (None, errors);
    }
    unsafe {
        ffi::php_dom_shim_push_errors_ex(
            ctxt,
            Some(parse_error_cb),
            &mut errors as *mut _ as *mut c_void,
            bare as std::os::raw::c_int,
        );
        // the memory parser's base directory, as dom_document_parser sets it;
        // SimpleXML calls xmlReadMemory directly (bare) and leaves it NULL
        if mode == LoadMode::String && !bare {
            let cwd = cstr(vm.cwd.as_bytes());
            ffi::php_dom_shim_ctxt_set_directory(ctxt, cwd.as_ptr().cast());
        }
        ffi::php_dom_shim_sanitize_parse_ctxt(ctxt);
        if let Some(handler) = encoding {
            ffi::xmlSwitchToEncoding(ctxt, handler);
            opts |= ffi::XML_PARSE_IGNORE_ENC;
        }
        ffi::xmlCtxtUseOptions(ctxt, opts);
        ffi::xmlParseDocument(ctxt);
    }
    let well_formed = unsafe { ffi::php_dom_shim_ctxt_well_formed(ctxt) } != 0;
    let mydoc = unsafe { ffi::php_dom_shim_ctxt_my_doc(ctxt) };
    unsafe { ffi::php_dom_shim_pop_errors(ctxt) };
    let ret = if well_formed || recover {
        // a memory-parsed document's base URI is the parser directory
        unsafe { ffi::php_dom_shim_doc_inherit_url(mydoc, ctxt) };
        Some(mydoc)
    } else {
        if !mydoc.is_null() {
            unsafe { ffi::xmlFreeDoc(mydoc) };
            unsafe { ffi::php_dom_shim_ctxt_set_my_doc(ctxt, std::ptr::null_mut()) };
        }
        None
    };
    unsafe { ffi::xmlFreeParserCtxt(ctxt) };
    (ret, errors)
}

/// `dom_document_parser`'s file branch.
pub fn parse_file(
    vm: &mut Vm,
    props: &DocProps,
    source: &[u8],
    options: i64,
) -> (Option<*mut ffi::xmlDoc>, ParseErrors) {
    let (doc, errors, _) = parse_file_with_encoding(vm, props, source, options, None, false);
    (doc, errors)
}

pub fn parse_simplexml_file(
    vm: &mut Vm,
    source: &[u8],
    options: i64,
) -> (Option<*mut ffi::xmlDoc>, ParseErrors) {
    let (doc, errors, _) =
        parse_file_with_encoding(vm, &DocProps::default(), source, options, None, true);
    (doc, errors)
}

pub(super) fn parse_file_with_encoding(
    vm: &mut Vm,
    props: &DocProps,
    source: &[u8],
    options: i64,
    encoding: Option<*mut c_void>,
    simplexml: bool,
) -> (Option<*mut ffi::xmlDoc>, ParseErrors, bool) {
    // the third field distinguishes a malformed document (`DOM_DOCUMENT_MALFORMED`)
    // from one that could not be opened at all
    let mut errors = ParseErrors::default();
    let validate = props.validateonparse;
    let resolve_externals = props.resolveexternals;
    let keep_blanks = props.preservewhitespace;
    let substitute_ent = props.substituteentities;
    let recover =
        props.recover || (options as c_int & ffi::XML_PARSE_RECOVER) == ffi::XML_PARSE_RECOVER;

    let mut opts = options as c_int;
    if validate {
        opts |= ffi::XML_PARSE_DTDVALID;
    }
    if resolve_externals {
        opts |= ffi::XML_PARSE_DTDATTR;
    }
    if substitute_ent {
        opts |= ffi::XML_PARSE_NOENT;
    }
    if !keep_blanks {
        opts |= ffi::XML_PARSE_NOBLANKS;
    }
    if recover {
        opts |= ffi::XML_PARSE_RECOVER;
    }
    let scheme = super::super::streams::path_scheme(source);
    let file_uri = source.strip_prefix(b"file://").and_then(|path| {
        let path = path.strip_prefix(b"localhost").unwrap_or(path);
        path.starts_with(b"/").then_some(path)
    });
    let input = if let Some(path) = file_uri {
        let decoded = crate::builtins::string::url_decode(path, false);
        if decoded.contains(&0) {
            return (None, errors, false);
        }
        decoded
    } else if scheme.is_none() {
        super::super::fs::abs_path_from(vm.cwd.as_bytes(), source)
    } else {
        source.to_vec()
    };
    let src = cstr(&input);
    let resolved = unsafe { ffi::php_dom_shim_valid_file_path(src.as_ptr().cast()) };
    if resolved.is_null() {
        return (None, errors, false);
    }
    let url = if simplexml {
        let uri = unsafe { ffi::xmlCanonicPath(cstr(source).as_ptr()) };
        let url = xmlbytes(uri);
        unsafe { ffi::php_dom_shim_free(uri.cast()) };
        url
    } else if file_uri.is_some_and(|path| path != input) {
        file_uri.map(<[u8]>::to_vec)
    } else {
        None
    };
    // libxml's own HTTP loader does not use PHP stream contexts or transports.
    // Keep a filename on the memory input so relative entities and diagnostics
    // resolve against the requested URL, just as on the file-parser path.
    let network = source.starts_with(b"http://") || source.starts_with(b"https://");
    let (bytes, sniffed_charset) = if network {
        match super::super::streams::open_for_read_meta(vm, source, "DOMDocument::load") {
            Some((b, wd)) => {
                let cs = super::methods::sniff_charset(wd.as_deref().map(|w| &**w));
                (Some(b), cs)
            }
            None => (None, None),
        }
    } else {
        (None, None)
    };
    let ctxt = if network {
        bytes
            .as_ref()
            .map(|b| unsafe { ffi::xmlCreateMemoryParserCtxt(b.as_ptr().cast(), b.len() as c_int) })
            .unwrap_or(std::ptr::null_mut())
    } else {
        unsafe { ffi::xmlCreateFileParserCtxt(resolved) }
    };
    if network && !ctxt.is_null() {
        unsafe {
            ffi::php_dom_shim_ctxt_set_filename(ctxt, resolved);
        }
    }
    unsafe { libc::free(resolved as *mut _) };
    if ctxt.is_null() {
        return (None, errors, false);
    }
    unsafe {
        ffi::php_dom_shim_push_errors(
            ctxt,
            Some(parse_error_cb),
            &mut errors as *mut _ as *mut c_void,
        );
        ffi::php_dom_shim_sanitize_parse_ctxt(ctxt);
        if let Some(handler) = encoding {
            ffi::xmlSwitchToEncoding(ctxt, handler);
            opts |= ffi::XML_PARSE_IGNORE_ENC;
        } else if let Some(cs) = sniffed_charset {
            let handler = ffi::xmlFindCharEncodingHandler(cstr(&cs).as_ptr().cast());
            if !handler.is_null() {
                ffi::xmlSwitchToEncoding(ctxt, handler);
            }
        }
        ffi::xmlCtxtUseOptions(ctxt, opts);
        ffi::xmlParseDocument(ctxt);
    }
    let well_formed = unsafe { ffi::php_dom_shim_ctxt_well_formed(ctxt) } != 0;
    let mydoc = unsafe { ffi::php_dom_shim_ctxt_my_doc(ctxt) };
    if !mydoc.is_null()
        && let Some(url) = url
    {
        unsafe {
            let replacement = ffi::php_dom_shim_xml_strdup(cstr(&url).as_ptr());
            if !replacement.is_null() {
                ffi::php_dom_shim_free(ffi::php_dom_shim_doc_url(mydoc).cast_mut().cast());
                ffi::php_dom_shim_doc_set_url(mydoc, replacement);
            }
        }
    }
    unsafe { ffi::php_dom_shim_pop_errors(ctxt) };
    let ret = if well_formed || recover {
        Some(mydoc)
    } else {
        if !mydoc.is_null() {
            unsafe { ffi::xmlFreeDoc(mydoc) };
            unsafe { ffi::php_dom_shim_ctxt_set_my_doc(ctxt, std::ptr::null_mut()) };
        }
        None
    };
    unsafe { ffi::xmlFreeParserCtxt(ctxt) };
    (ret, errors, !well_formed && !recover)
}

/// `dom_load_html`'s file branch: `htmlCreateFileParserCtxt` plus the shared
/// error bridge.
pub fn parse_html_file(
    vm: &mut Vm,
    props: &DocProps,
    source: &[u8],
    options: i64,
) -> (Option<*mut ffi::xmlDoc>, ParseErrors) {
    let mut errors = ParseErrors::default();
    let mut opts = options as c_int;
    if props.validateonparse {
        opts |= ffi::XML_PARSE_DTDVALID;
    }
    if !props.preservewhitespace {
        opts |= ffi::XML_PARSE_NOBLANKS;
    }
    let _ = vm;
    let src = cstr(source);
    let ctxt = unsafe {
        ffi::php_dom_shim_html_create_ctxt(std::ptr::null(), 0, src.as_ptr() as *const c_char)
    };
    if ctxt.is_null() {
        return (None, errors);
    }
    unsafe {
        ffi::php_dom_shim_push_errors_ex(
            ctxt,
            Some(parse_error_cb),
            &mut errors as *mut _ as *mut c_void,
            0,
        );
        ffi::php_dom_shim_html_parse(ctxt, opts);
    }
    let doc = unsafe { ffi::php_dom_shim_html_take_doc(ctxt) };
    unsafe { ffi::php_dom_shim_pop_errors(ctxt) };
    unsafe { ffi::php_dom_shim_html_free_ctxt(ctxt) };
    (if doc.is_null() { None } else { Some(doc) }, errors)
}

/// Report the accumulated parse errors as warnings, as `php_libxml_ctx_error`
/// does: `<func>(): <msg> in Entity, line: N`.
pub fn emit_parse_errors(vm: &mut Vm, func: &str, errors: &ParseErrors) {
    // `php_libxml_internal_error_handler_ex`: no warning when an exception is
    // already pending (the resolver's failure has been thrown); `die()` in a
    // resolver bails out of the parse entirely
    if vm.exception.is_some() || vm.exiting || vm.bailout {
        return;
    }
    for (is_warning, msg) in &errors.entries {
        let level = if *is_warning {
            crate::vm::errors::E::NOTICE
        } else {
            crate::vm::errors::E::WARNING
        };
        let mut m = func.as_bytes().to_vec();
        m.extend_from_slice(b"(): ");
        m.extend_from_slice(msg);
        let (file, line) = vm.current_location();
        vm.error_at_bytes(level, &m, file, line);
    }
}

// ---- document constructors ------------------------------------------------------------------

/// `DOMDocument::__construct` / `Dom\XMLDocument::createEmpty` shared core:
/// install a fresh empty `xmlDoc`.
pub fn install_doc(o: &ZObj, doc: *mut ffi::xmlDoc) {
    // The wrapper stops answering for the old document node: that node belongs
    // to the old tree from here on, and a live wrapper over it (say the one a
    // `$root` of the old tree reaches) must get its own document wrapper, as
    // `php_dom_finish_loading_document`'s `docp->_private = NULL` arranges.
    let old = node_of(o).unwrap_or(std::ptr::null_mut());
    if !old.is_null() && old != doc as *mut ffi::xmlNode {
        forget_object(old);
    }
    o.native(|d: &mut NodeData| {
        // the old document, if any, is released with its own DocRef
        d.doc = DocRef::new(doc, d.kind.is_modern());
        d.node.set(doc as *mut ffi::xmlNode);
    });
}

/// Give a document wrapper an empty `xmlDoc` (`xmlNewDoc("1.0")`), the way
/// `DOMDocument::__construct` does.
pub fn ensure_doc(vm: &mut Vm, o: &ZObj) -> *mut ffi::xmlDoc {
    if let Some(d) = docref_of(o) {
        let p = d.ptr();
        if !p.is_null() {
            return p;
        }
    }
    let v = cstr(b"1.0");
    let doc = unsafe { ffi::xmlNewDoc(v.as_ptr()) };
    install_doc(o, doc);
    remember_object(doc as *mut ffi::xmlNode, o);
    let _ = vm;
    doc
}

pub fn arg_v(vm: &mut Vm, a: &CallArgs, i: usize) -> Vec<u8> {
    zstr_bytes(vm, &arg(a, i))
}

// ---- save helpers ---------------------------------------------------------------------------

/// `dom_document_save_xml`'s shared body; returns the string or `false`.
pub fn save_xml_call(vm: &mut Vm, o: &ZObj) -> Zval {
    let Some(doc) = docref_of(o) else {
        return Zval::Bool(false);
    };
    let docp = doc.ptr();
    if docp.is_null() {
        return Zval::Bool(false);
    }
    let props = doc.props.borrow().clone();
    match super::serialize::save_xml(vm, docp, &props, None, 0, doc.modern.get()) {
        Some(b) => Zval::Str(ZStr::from_slice(&b)),
        None => {
            if vm.exception.is_none() {
                vm.docref_warning("DOMDocument::saveXML", b"Could not save document");
            }
            Zval::Bool(false)
        }
    }
}

/// `DOMDocument::saveHTML`.
pub fn save_html_call(_vm: &mut Vm, o: &ZObj, node: Option<*mut ffi::xmlNode>) -> Zval {
    let Some(doc) = docref_of(o) else {
        return Zval::Bool(false);
    };
    let docp = doc.ptr();
    if docp.is_null() {
        return Zval::Bool(false);
    }
    let props = doc.props.borrow().clone();
    match super::serialize::save_html(docp, &props, node) {
        Some(b) => Zval::Str(ZStr::from_slice(&b)),
        None => Zval::Bool(false),
    }
}

// ---- node creation --------------------------------------------------------------------------

/// `DOM_RET_OBJ`: wrap a node created in `o`'s document.
pub fn ret_obj(vm: &mut Vm, o: &ZObj, node: *mut ffi::xmlNode) -> Zval {
    if node.is_null() {
        throw_err(vm, o, DomErr::InvalidState);
        return Zval::Null;
    }
    create_related(vm, node, o)
}

/// `xmlValidateName`: the production `Name`, which (unlike an NCName) permits
/// colons — that is what `createElement`/`setAttribute` check, so `foo:bar` is
/// accepted and resolved later through the namespace logic.
pub fn valid_name(name: &[u8]) -> bool {
    crate::builtins::xml_names::name(name)
}

/// `dom_check_qname` (php_dom.c): split the qualified name and reject the two
/// namespace errors Zend checks. The other rules (the `xml`/`xmlns` prefixes,
/// a reserved URI) live in `dom_get_ns`'s caller.
pub fn check_qname(qname: &[u8], uri: Option<&[u8]>) -> Result<(Option<Vec<u8>>, Vec<u8>), DomErr> {
    let uri_len = uri.map(|u| u.len()).unwrap_or(0);
    if qname.is_empty() {
        return Err(DomErr::Namespace);
    }
    let qname = crate::zval::prefix_nul(qname);
    let colon = qname.iter().position(|&b| b == b':').filter(|&i| i != 0);
    let (prefix, local) = match colon {
        Some(i) => (Some(qname[..i].to_vec()), qname[i + 1..].to_vec()),
        None => (None, qname.to_vec()),
    };
    // `xmlSplitQName2` failed: no prefix and no namespace is always usable
    if colon.is_none() && prefix.is_none() && uri_len == 0 {
        return Ok((prefix, local));
    }
    if !crate::builtins::xml_names::qname(qname) {
        return Err(DomErr::Namespace);
    }
    // a prefix without a namespace
    if prefix.is_some() && uri_len == 0 {
        return Err(DomErr::Namespace);
    }
    Ok((prefix, local))
}

/// `dom_validate_and_extract`: the WHATWG qualified-name rules of the modern
/// API. A malformed name is an Invalid Character Error here, and the reserved
/// `xml`/`xmlns` prefixes are rejected up front.
pub fn validate_and_extract(
    qname: &[u8],
    uri: Option<&[u8]>,
) -> Result<(Option<Vec<u8>>, Vec<u8>), DomErr> {
    let uri = uri.unwrap_or(b"");
    let qname = crate::zval::prefix_nul(qname);
    if !crate::builtins::xml_names::qname(qname) {
        return Err(DomErr::InvalidCharacter);
    }
    let (prefix, local) = match qname.iter().position(|&b| b == b':') {
        Some(i) => (Some(qname[..i].to_vec()), qname[i + 1..].to_vec()),
        None => (None, qname.to_vec()),
    };
    if prefix.is_some() && uri.is_empty() {
        return Err(DomErr::Namespace);
    }
    if uri != b"http://www.w3.org/XML/1998/namespace" && prefix.as_deref() == Some(b"xml") {
        return Err(DomErr::Namespace);
    }
    let xmlns_uri = b"http://www.w3.org/2000/xmlns/";
    if (qname == b"xmlns" || prefix.as_deref() == Some(b"xmlns")) && uri != xmlns_uri {
        return Err(DomErr::Namespace);
    }
    if uri == xmlns_uri && qname != b"xmlns" && prefix.as_deref() != Some(b"xmlns") {
        return Err(DomErr::Namespace);
    }
    Ok((prefix, local))
}

/// `dom_get_ns`: find or create a namespace declaration for `href` with
/// `prefix` in `node`'s scope.
pub(crate) fn get_ns(
    node: *mut ffi::xmlNode,
    href: &[u8],
    prefix: Option<&[u8]>,
    follow_spec: bool,
) -> *mut ffi::xmlNs {
    if node.is_null() {
        return std::ptr::null_mut();
    }
    let docp = unsafe { ffi::php_dom_shim_node_doc(node) };
    let h = cstr(href);
    let p = prefix.map(cstr);
    let pp = p.as_ref().map_or(std::ptr::null(), |c| {
        c.as_ptr() as *const std::os::raw::c_char
    });
    // reuse an existing declaration
    let found = unsafe { ffi::xmlSearchNsByHref(docp, node, h.as_ptr()) };
    if !found.is_null() {
        let have_prefix = ns_prefix(found);
        let want = prefix.map(|p| p.to_vec());
        if have_prefix == want {
            return found;
        }
    }
    // `dom_get_ns` rejects the reserved prefixes unless the URI matches; the
    // modern namespace mapper has no such rule (validate_and_extract already
    // enforced the spec's reserved-prefix rules).
    const XML_NS: &[u8] = b"http://www.w3.org/XML/1998/namespace";
    const XMLNS_NS: &[u8] = b"http://www.w3.org/2000/xmlns/";
    if !follow_spec
        && ((prefix == Some(b"xml".as_slice()) && href != XML_NS)
            || (prefix == Some(b"xmlns".as_slice()) && href != XMLNS_NS)
            || (href == XMLNS_NS && prefix != Some(b"xmlns".as_slice())))
    {
        return std::ptr::null_mut();
    }
    unsafe { ffi::php_dom_shim_new_ns(node, h.as_ptr(), pp.cast::<u8>()) }
}

// ---- import / adopt -------------------------------------------------------------------------

/// `php_dom_adopt_node`: move a node into another document.
pub(crate) fn adopt(
    vm: &mut Vm,
    node: *mut ffi::xmlNode,
    newdoc: *mut ffi::xmlDoc,
) -> *mut ffi::xmlNode {
    let _ = vm;
    if node.is_null() || newdoc.is_null() {
        return std::ptr::null_mut();
    }
    let doc = unsafe { ffi::php_dom_shim_node_doc(node) };
    if doc == newdoc {
        return node;
    }

    unsafe { ffi::xmlDocCopyNode(node, newdoc, 1) }
}

/// `DOMDocument::importNode`: a deep copy from another document.
pub(crate) fn import_node(
    vm: &mut Vm,
    node: *mut ffi::xmlNode,
    newdoc: *mut ffi::xmlDoc,
    deep: bool,
) -> *mut ffi::xmlNode {
    let _ = vm;
    if node.is_null() || newdoc.is_null() {
        return std::ptr::null_mut();
    }
    unsafe { ffi::xmlDocCopyNode(node, newdoc, deep as c_int) }
}
