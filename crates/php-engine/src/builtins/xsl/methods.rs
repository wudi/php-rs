//! The `XSLTProcessor` methods (`ext/xsl/xsltprocessor.c`).

use std::os::raw::{c_char, c_int, c_void};
use std::rc::Rc;

use super::{callbacks, ffi, is_xsl, with};
use crate::builtins::dom::{self, DocRef, ffi as domffi};
use crate::builtins::{arg, this_obj};
use crate::class::ClassEntry;
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

const XSLT_NAMESPACE: &[u8] = b"http://www.w3.org/1999/XSL/Transform";
const PHP_NAMESPACE: &[u8] = b"http://php.net/xsl";

/// `php_libxml_import_node`: the libxml2 node behind a DOM or SimpleXML object.
fn import_node(vm: &mut Vm, v: &Zval) -> Option<*mut domffi::xmlNode> {
    let Zval::Obj(o) = v.deref() else {
        return None;
    };
    if dom::is_dom_node(&o) {
        return dom::node_of(&o);
    }
    if crate::builtins::simplexml::is_sxe(&o) {
        return crate::builtins::simplexml::get_node(vm, &o);
    }
    None
}

/// `php_libxml_node_object->document`: the wrapper's document reference.
fn docref_of_zval(v: &Zval) -> Option<Rc<DocRef>> {
    let Zval::Obj(o) = v.deref() else {
        return None;
    };
    dom::docref_of(&o).or_else(|| crate::builtins::simplexml::docref_of(&o))
}

fn is_document(n: *mut domffi::xmlNode) -> bool {
    matches!(
        dom::node_type(n),
        dom::XML_DOCUMENT_NODE | dom::XML_HTML_DOCUMENT_NODE
    )
}

/// `Z_PARAM_PATH_STR`: unlike a plain string argument, NUL bytes are rejected.
fn path_bytes(vm: &mut Vm, argno: usize, v: &Zval) -> Option<Vec<u8>> {
    let s = vm.to_zstr(v)?;
    if s.as_bytes().contains(&0) {
        vm.arg_value_error(argno, "must not contain any null bytes");
        return None;
    }
    Some(s.as_bytes().to_vec())
}

/// `xsl_create_parameter_key`: clark notation unless the namespace is empty.
fn parameter_key(vm: &mut Vm, argno: usize, ns: &[u8], name: &[u8]) -> Option<Vec<u8>> {
    if ns.is_empty() {
        return Some(name.to_vec());
    }
    // Clark notation already carries the namespace and cannot be nested
    if name.first() == Some(&b'{') {
        vm.arg_value_error(
            argno,
            "must not use clark notation when argument #1 ($namespace) is not empty",
        );
        return None;
    }
    // a QName would make libxslt resolve the prefix in the document
    if name.first() != Some(&b':') && name.contains(&b':') {
        vm.arg_value_error(
            argno,
            "must not be a QName when argument #1 ($namespace) is not empty",
        );
        return None;
    }
    let mut key = Vec::with_capacity(name.len() + ns.len() + 2);
    key.push(b'{');
    key.extend_from_slice(ns);
    key.push(b'}');
    key.extend_from_slice(name);
    Some(key)
}

fn param_set(o: &ZObj, key: Vec<u8>, value: ZStr) {
    with(o, |d| {
        let mut params = d.parameters.borrow_mut();
        // zend_hash_update keeps the position of an existing key
        match params.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => params.push((key, value)),
        }
    });
}

fn param_get(o: &ZObj, key: &[u8]) -> Option<ZStr> {
    with(o, |d| {
        d.parameters
            .borrow()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    })
    .flatten()
}

fn param_remove(o: &ZObj, key: &[u8]) -> bool {
    with(o, |d| {
        let mut params = d.parameters.borrow_mut();
        match params.iter().position(|(k, _)| k == key) {
            Some(i) => {
                params.remove(i);
                true
            }
            None => false,
        }
    })
    .unwrap_or(false)
}

// ---- importStylesheet ----------------------------------------------------------------------

/// `xsl_free_sheet` runs before the new stylesheet is stored.
fn store_sheet(o: &ZObj, sheet: ffi::xsltStylesheetPtr, has_keys: bool) {
    with(o, |d| {
        d.free_sheet();
        d.ptr.set(sheet);
        d.has_keys.set(has_keys);
        d.native = None;
        d.fallback_doc = None;
    });
}

/// `PHP_METHOD(XSLTProcessor, importStylesheet)`.
pub fn import_stylesheet(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    if with(&this, |d| d.transform_depth.get()).unwrap_or(0) > 0 {
        vm.plain_error(
            "Cannot call XSLTProcessor::importStylesheet() while a transformation is in progress",
        );
        return Zval::Null;
    }
    let docp = arg(a, 0);
    let Some(node) = import_node(vm, &docp) else {
        vm.arg_type_error(1, "must be a valid XML node");
        return Zval::Null;
    };
    // a non-document node's owner document is what gets cloned: libxslt may
    // free nodes of the stylesheet document while parsing it
    let docp = if is_document(node) {
        docp
    } else {
        let doc = unsafe { domffi::php_dom_shim_node_doc(node) };
        if doc.is_null() {
            vm.arg_value_error(1, "must be part of a document");
            return Zval::Null;
        }
        match docref_of_zval(&docp) {
            Some(docref) => dom::node::create_object_in(vm, doc as *mut domffi::xmlNode, docref),
            None => Zval::Null,
        }
    };
    let Zval::Obj(doc_obj) = docp.deref() else {
        vm.arg_type_error(1, "must be a valid XML node");
        return Zval::Null;
    };
    let Some(clone) = vm.clone_object(&doc_obj) else {
        return Zval::Null;
    };
    let clone_node = dom::node_of(&clone).unwrap_or(std::ptr::null_mut());
    let newdoc = if clone_node.is_null() {
        std::ptr::null_mut()
    } else {
        unsafe { domffi::php_dom_shim_node_doc(clone_node) }
    };
    let Some(clone_docref) = dom::docref_of(&clone) else {
        vm.arg_type_error(1, "must be a valid XML node");
        return Zval::Null;
    };
    if newdoc.is_null() {
        vm.arg_type_error(1, "must be a valid XML node");
        return Zval::Null;
    }
    // our own reference is the second one; anything more means __clone() kept
    // the clone or a wrapper over its document
    if clone.refcount() > 1 || Rc::strong_count(&clone_docref) > 2 {
        vm.arg_value_error(1, "must not have its clone retained by __clone()");
        return Zval::Null;
    }

    let clone_document =
        crate::vm::ops::truthy(&vm.read_property(&this, &ZStr::from("cloneDocument"), None, false));
    if let Some(native) = super::native::Stylesheet::compile(vm, newdoc) {
        with(&this, |d| {
            d.free_sheet();
            d.native = Some(Rc::new(native));
            d.fallback_doc = Some(clone_docref);
            d.has_keys.set(clone_document);
        });
        return Zval::Bool(true);
    }
    let _errors = super::errors_begin(vm);
    if clone_docref.modern.get() {
        add_namespace_definitions(newdoc);
    }
    let sheet = parse_legacy_sheet(newdoc);
    if sheet.is_null() {
        return Zval::Bool(false);
    }
    clone_docref.detach();
    store_sheet(&this, sheet, clone_document || uses_xsl_key(sheet));
    Zval::Bool(true)
}

// Modern DOM stores namespace declarations as attributes. libxslt resolves
// XPath prefixes using the element's libxml namespace definition list.
fn add_namespace_definitions(doc: domffi::xmlDocPtr) {
    let top = doc.cast();
    let mut node = dom::node_children(top);
    while !node.is_null() {
        if dom::node_type(node) == dom::XML_ELEMENT_NODE {
            let mut attr = unsafe { domffi::php_dom_shim_node_properties(node) };
            while !attr.is_null() {
                if dom::node_ns_href(attr).as_deref() == Some(b"http://www.w3.org/2000/xmlns/") {
                    let name =
                        dom::node_prefix(attr).map(|_| dom::cstr(&dom::node_name_bytes(attr)));
                    let prefix = name.as_ref().map_or(std::ptr::null(), |name| name.as_ptr());
                    unsafe {
                        let mut free = 0;
                        let href = domffi::php_dom_shim_attr_value(attr.cast(), &mut free);
                        let ns = domffi::xmlNewNs(std::ptr::null_mut(), href, prefix);
                        if free != 0 {
                            domffi::php_dom_shim_xml_free(href.cast());
                        }
                        if !ns.is_null() {
                            domffi::php_dom_shim_ns_set_next(
                                ns,
                                domffi::php_dom_shim_node_ns_def(node),
                            );
                            domffi::php_dom_shim_node_set_ns_def(node, ns);
                        }
                    }
                }
                attr = dom::node_next(attr);
            }
        }
        node = dom::next_in_tree_order(node, top);
    }
}

fn parse_legacy_sheet(doc: domffi::xmlDocPtr) -> ffi::xsltStylesheetPtr {
    let mut saved = [0 as c_int; 6];
    unsafe {
        ffi::php_xsl_shim_parse_globals_begin(saved.as_mut_ptr());
        let s = ffi::xsltParseStylesheetDoc(doc);
        ffi::php_xsl_shim_parse_globals_end(saved.as_mut_ptr());
        s
    }
}

/// The `xsl:key` scan `importStylesheet()` runs unless `cloneDocument` is set.
fn uses_xsl_key(sheet: ffi::xsltStylesheetPtr) -> bool {
    let doc = unsafe { ffi::php_xsl_shim_stylesheet_doc(sheet) };
    if doc.is_null() {
        return false;
    }
    let root = unsafe { domffi::xmlDocGetRootElement(doc) };
    let mut n = dom::node_children(root);
    while !n.is_null() {
        if dom::node_type(n) == dom::XML_ELEMENT_NODE
            && dom::node_name_bytes(n) == b"key"
            && dom::node_ns_href(n).as_deref() == Some(XSLT_NAMESPACE)
        {
            return true;
        }
        n = dom::node_next(n);
    }
    false
}

// ---- transformation ------------------------------------------------------------------------

/// `intern->transform_depth++`, undone on the way out.
struct DepthGuard<'a> {
    o: &'a ZObj,
}

impl DepthGuard<'_> {
    fn enter(o: &ZObj) -> DepthGuard<'_> {
        with(o, |d| d.transform_depth.set(d.transform_depth.get() + 1));
        DepthGuard { o }
    }
}

impl Drop for DepthGuard<'_> {
    fn drop(&mut self) {
        with(self.o, |d| {
            d.transform_depth
                .set(d.transform_depth.get().saturating_sub(1))
        });
    }
}

/// `php_xsl_apply_stylesheet`: the result document, or None when the
/// transformation did not run (the caller returns false).
fn apply_stylesheet(vm: &mut Vm, this: &ZObj, docp: &Zval) -> Option<*mut domffi::xmlDoc> {
    let node = import_node(vm, docp);
    let mut doc = match node {
        Some(n) => unsafe { domffi::php_dom_shim_node_doc(n) },
        None => std::ptr::null_mut(),
    };
    if doc.is_null() {
        vm.arg_type_error(1, "must be a valid XML node");
        return None;
    }
    let (mut sheet, fallback_doc) = with(this, |d| (d.sheet(), d.fallback_doc.clone()))?;
    if sheet.is_null() && fallback_doc.is_none() {
        let name = vm.current_function_name();
        vm.plain_error(format!(
            "{name}() can only be called after a stylesheet has been imported"
        ));
        return None;
    }
    let _depth = DepthGuard::enter(this);
    if sheet.is_null() {
        let source = fallback_doc?;
        // Retain the original snapshot if compilation fails or reports an error.
        let copy = dom::copy_document(source.ptr(), source.modern.get());
        if copy.is_null() {
            return None;
        }
        if source.modern.get() {
            add_namespace_definitions(copy);
        }
        sheet = parse_legacy_sheet(copy);
        if sheet.is_null() {
            unsafe { domffi::xmlFreeDoc(copy) };
            return None;
        }
        with(this, |d| {
            d.ptr.set(sheet);
            d.fallback_doc = None;
        });
    }
    let (has_keys, prefs, profiling, cbs) = with(this, |d| {
        (
            d.has_keys.get(),
            d.security_prefs.get(),
            d.profiling.borrow().clone(),
            d.callbacks.clone(),
        )
    })
    .unwrap();

    // with xsl:key the tree is transformed from a copy (xsl:key caches nodes)
    let docref = if has_keys {
        let copy = unsafe { domffi::xmlCopyDoc(doc, 1) };
        if copy.is_null() {
            return None;
        }
        doc = copy;
        DocRef::new(copy, false)
    } else {
        docref_of_zval(docp)?
    };

    let file = match &profiling {
        Some(p) => unsafe {
            ffi::php_xsl_shim_open_profile(dom::cstr(p.as_bytes()).as_ptr() as *const c_char)
        },
        None => std::ptr::null_mut(),
    };
    let ctxt = unsafe { ffi::xsltNewTransformContext(sheet, doc) };
    if ctxt.is_null() {
        unsafe { ffi::php_xsl_shim_close_profile(file) };
        return None;
    }

    let mut sec_prefs = std::ptr::null_mut();
    let mut sec_error = false;
    unsafe { ffi::php_xsl_shim_set_context(ctxt, 0, 0, 0, std::ptr::null_mut()) };

    let params = with(this, |d| d.parameters.borrow().clone()).unwrap_or_default();
    for (key, value) in params {
        let k = dom::cstr(&key);
        let v = dom::cstr(value.as_bytes());
        if unsafe { ffi::xsltQuoteOneUserParam(ctxt, k.as_ptr(), v.as_ptr()) } < 0 {
            let name = vm.current_function_name();
            let mut msg = b"Could not apply parameter \"".to_vec();
            msg.extend_from_slice(&key);
            msg.push(b'"');
            vm.docref_warning(&name, &msg);
            break;
        }
    }

    let xinclude =
        crate::vm::ops::truthy(&vm.read_property(this, &ZStr::from("doXInclude"), None, false));
    let max_depth = read_limit(vm, this, "maxTemplateDepth");
    let max_vars = read_limit(vm, this, "maxTemplateVars");
    unsafe {
        ffi::php_xsl_shim_set_context(
            ctxt,
            xinclude as c_int,
            max_depth,
            max_vars,
            std::ptr::null_mut(),
        )
    };

    if prefs != 0 {
        sec_prefs = unsafe { ffi::xsltNewSecurityPrefs() };
        for (bit, option) in [
            (super::SECPREF_READ_FILE, ffi::XSLT_SECPREF_READ_FILE),
            (super::SECPREF_WRITE_FILE, ffi::XSLT_SECPREF_WRITE_FILE),
            (
                super::SECPREF_CREATE_DIRECTORY,
                ffi::XSLT_SECPREF_CREATE_DIRECTORY,
            ),
            (super::SECPREF_READ_NETWORK, ffi::XSLT_SECPREF_READ_NETWORK),
            (
                super::SECPREF_WRITE_NETWORK,
                ffi::XSLT_SECPREF_WRITE_NETWORK,
            ),
        ] {
            if prefs & bit != 0 && unsafe { ffi::php_xsl_shim_set_secpref(sec_prefs, option) } != 0
            {
                sec_error = true;
            }
        }
        if unsafe { ffi::xsltSetCtxtSecurityPrefs(sec_prefs, ctxt) } != 0 {
            sec_error = true;
        }
    }

    callbacks::delayed_lib_registration(ctxt, &cbs.borrow());
    let mut callback_scope = None;
    let result = if sec_error {
        let name = vm.current_function_name();
        vm.docref_warning(
            &name,
            b"Can't set libxslt security properties, not doing transformation for security reasons",
        );
        std::ptr::null_mut()
    } else {
        callback_scope = Some(callbacks::enter_transform(cbs.clone(), docref.clone()));
        unsafe {
            ffi::xsltApplyStylesheetUser(
                sheet,
                doc,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                file,
                ctxt,
            )
        }
    };
    unsafe {
        if !sec_prefs.is_null() {
            ffi::xsltFreeSecurityPrefs(sec_prefs);
        }
        ffi::xsltFreeTransformContext(ctxt);
        ffi::php_xsl_shim_close_profile(file);
    }
    if callback_scope.is_some() {
        // Release the callback node list while reentrant stylesheet import
        // is still guarded, and after libxslt is done with its node pointers.
        drop(callback_scope);
        vm.run_dtors_keep_exception();
    }
    if result.is_null() { None } else { Some(result) }
}

fn native_transform<T>(
    vm: &mut Vm,
    this: &ZObj,
    input: &Zval,
    transform: impl FnOnce(
        &super::native::Stylesheet,
        &mut Vm,
        domffi::xmlDocPtr,
        &[super::native::Parameter],
    ) -> Option<T>,
) -> Option<T> {
    if this.ce().lcname.as_bytes() != b"xsltprocessor" {
        return None;
    }
    let (sheet, parameters) = with(this, |d| {
        let sheet = d.native.clone()?;
        if d.profiling.borrow().is_some() || !sheet.permits_document_reads(d.security_prefs.get()) {
            None
        } else {
            Some((sheet, d.parameters.borrow().clone()))
        }
    })
    .flatten()?;
    if crate::vm::ops::truthy(&vm.read_property(this, &ZStr::from("doXInclude"), None, false))
        || read_limit(vm, this, "maxTemplateDepth") != unsafe { ffi::php_xsl_shim_max_depth() }
        || read_limit(vm, this, "maxTemplateVars") != unsafe { ffi::php_xsl_shim_max_vars() }
    {
        return None;
    }
    let node = import_node(vm, input)?;
    let doc = unsafe { domffi::php_dom_shim_node_doc(node) };
    transform(&sheet, vm, doc, &parameters)
}

/// `xsl_prop_max_template_depth` / `_vars`: the declared slot, never a bool.
fn read_limit(vm: &mut Vm, this: &ZObj, name: &str) -> std::os::raw::c_long {
    match vm.read_property(this, &ZStr::from(name), None, false) {
        Zval::Long(n) => n as std::os::raw::c_long,
        _ => 0,
    }
}

/// `php_dom_create_object` for the result document: always the legacy family
/// (the document ref libxslt hands back has no class type).
fn result_document(vm: &mut Vm, doc: *mut domffi::xmlDoc) -> Zval {
    let docref = DocRef::new(doc, false);
    dom::node::create_object_in(vm, doc as *mut domffi::xmlNode, docref)
}

/// The root class of `ce`, which a `$returnClass` must be compatible with.
fn root_class(ce: &Rc<ClassEntry>) -> Rc<ClassEntry> {
    let mut cur = ce.clone();
    while let Some(p) = cur.parent.clone() {
        cur = p;
    }
    cur
}

pub fn transform_to_doc(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let docp = arg(a, 0);
    let ret_class = match arg(a, 1) {
        Zval::Null => None,
        other => {
            let Some(name) = vm.to_zstr(&other) else {
                return Zval::Null;
            };
            match vm.find_class(name.as_bytes()) {
                Some(ce) => Some(ce),
                None => {
                    // `Z_PARAM_CLASS_EX(..., check_null)` wording
                    vm.arg_type_error(
                        2,
                        &format!(
                            "must be a valid class name or null, {} given",
                            name.to_string_lossy()
                        ),
                    );
                    return Zval::Null;
                }
            }
        }
    };
    let _errors = super::errors_begin(vm);
    let Some(newdoc) = native_transform(vm, &this, &docp, super::native::Stylesheet::transform_doc)
        .or_else(|| apply_stylesheet(vm, &this, &docp))
    else {
        return Zval::Bool(false);
    };
    let Some(ce) = ret_class else {
        return result_document(vm, newdoc);
    };
    let input_ce = match docp.deref() {
        Zval::Obj(o) => o.ce().clone(),
        _ => return Zval::Bool(false),
    };
    if !ce.instance_of(&root_class(&input_ce)) {
        unsafe { domffi::xmlFreeDoc(newdoc) };
        vm.arg_type_error(
            2,
            &format!(
                "must be a class name compatible with {}, {} given",
                input_ce.name.c_str(),
                ce.name.c_str()
            ),
        );
        return Zval::Null;
    }
    // object_init_ex(ret_class) over the document node: SimpleXML's handlers
    // read it like any other node (getName() on it is "")
    if root_class(&input_ce).lcname.as_bytes() == b"simplexmlelement" {
        let o = crate::builtins::simplexml::wrap_doc(
            vm,
            newdoc,
            newdoc as *mut domffi::xmlNode,
            &ce,
            b"",
            false,
        );
        return Zval::Obj(o);
    }
    let docref = DocRef::new(newdoc, false);
    let Some(kind) = dom::registry::kind_for_ce(&ce) else {
        return result_document(vm, newdoc);
    };
    match dom::node::wrap_node(vm, newdoc as *mut domffi::xmlNode, docref, kind, &ce) {
        Some(o) => Zval::Obj(o),
        None => Zval::Bool(false),
    }
}

pub fn transform_to_uri(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Long(-1);
    };
    let Some(uri) = path_bytes(vm, 2, &arg(a, 1)) else {
        return Zval::Null;
    };
    let docp = arg(a, 0);
    let _errors = super::errors_begin(vm);
    if let Some(xml) = native_transform(
        vm,
        &this,
        &docp,
        super::native::Stylesheet::transform_output,
    ) {
        return write_result(vm, &uri, &xml);
    }
    let Some(newdoc) = apply_stylesheet(vm, &this, &docp) else {
        return Zval::Long(-1);
    };
    let sheet = with(&this, |d| d.sheet()).unwrap_or(std::ptr::null_mut());
    // shortcut: xsltSaveResultToFilename writes through libxml2's output
    // callbacks, which PHP maps onto its streams (php://output); php-rs has no
    // libxml2<->PHP stream bridge, so serialize and let file_put_contents
    // write. Upgrade when the bridge lands (it also fixes xsl:include of
    // compress.*:// URIs).
    let mut txt: *mut domffi::xmlChar = std::ptr::null_mut();
    let mut len: c_int = 0;
    let ret = unsafe { ffi::xsltSaveResultToString(&mut txt, &mut len, newdoc, sheet) };
    unsafe { domffi::xmlFreeDoc(newdoc) };
    if ret < 0 || txt.is_null() {
        return Zval::Long(-1);
    }
    let bytes = unsafe { std::slice::from_raw_parts(txt, len as usize) }.to_vec();
    unsafe { ffi::php_xsl_shim_free(txt as *mut c_void) };
    write_result(vm, &uri, &bytes)
}

fn write_result(vm: &mut Vm, uri: &[u8], bytes: &[u8]) -> Zval {
    let args = vec![
        Zval::Str(ZStr::from_slice(uri)),
        Zval::Str(ZStr::from_slice(bytes)),
    ];
    match vm.call_value(&Zval::Str(ZStr::from_slice(b"file_put_contents")), args) {
        Some(Zval::Long(n)) => Zval::Long(n),
        // xsltSaveResultToFilename's -1 on a failed open
        _ => Zval::Long(-1),
    }
}

pub fn transform_to_xml(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let docp = arg(a, 0);
    let _errors = super::errors_begin(vm);
    if let Some(xml) = native_transform(
        vm,
        &this,
        &docp,
        super::native::Stylesheet::transform_output,
    ) {
        return if xml.is_empty() {
            Zval::Null
        } else {
            Zval::Str(ZStr::new(xml))
        };
    }
    let Some(newdoc) = apply_stylesheet(vm, &this, &docp) else {
        return Zval::Bool(false);
    };
    let sheet = with(&this, |d| d.sheet()).unwrap_or(std::ptr::null_mut());
    let mut txt: *mut domffi::xmlChar = std::ptr::null_mut();
    let mut len: c_int = 0;
    let ret = unsafe { ffi::xsltSaveResultToString(&mut txt, &mut len, newdoc, sheet) };
    let mut out = Zval::Null;
    if !txt.is_null() && len > 0 {
        let bytes = unsafe { std::slice::from_raw_parts(txt, len as usize) }.to_vec();
        unsafe { ffi::php_xsl_shim_free(txt as *mut c_void) };
        out = Zval::Str(ZStr::from_slice(&bytes));
    }
    unsafe { domffi::xmlFreeDoc(newdoc) };
    if ret < 0 { Zval::Bool(false) } else { out }
}

// ---- parameters ----------------------------------------------------------------------------

/// `PHP_METHOD(XSLTProcessor, setParameter)`.
pub fn set_parameter(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(ns) = path_bytes(vm, 1, &arg(a, 0)) else {
        return Zval::Null;
    };
    let name = arg(a, 1);
    let value = arg(a, 2);
    // `Z_PARAM_PATH_STR_OR_NULL`: a path is validated during parsing, before
    // the array/string branch below
    let value = if matches!(value, Zval::Null) {
        None
    } else {
        match path_bytes(vm, 3, &value) {
            Some(v) => Some(v),
            None => return Zval::Null,
        }
    };

    if let Zval::Arr(ht) = &name {
        if value.is_some() {
            vm.arg_value_error(3, "must be null when argument #2 ($name) is an array");
            return Zval::Null;
        }
        for (key, entry) in ht.iter() {
            let key = match key {
                crate::array::Key::Str(k) => k.as_bytes().to_vec(),
                crate::array::Key::Int(_) => {
                    vm.arg_type_error(2, "must contain only string keys");
                    return Zval::Null;
                }
            };
            if key.contains(&0) {
                // php-src reports the key's NUL against argument 3
                vm.arg_value_error(3, "must not contain keys with any null bytes");
                return Zval::Null;
            }
            let Some(key) = parameter_key(vm, 2, &ns, &key) else {
                return Zval::Null;
            };
            let Some(str) = vm.to_zstr(entry) else {
                return Zval::Null;
            };
            if str.as_bytes().contains(&0) {
                vm.arg_value_error(3, "must not contain values with any null bytes");
                return Zval::Null;
            }
            param_set(&this, key, str);
        }
        return Zval::Bool(true);
    }

    let Some(value) = value else {
        vm.arg_value_error(3, "cannot be null when argument #2 ($name) is a string");
        return Zval::Null;
    };
    let Some(name) = vm.to_zstr(&name) else {
        return Zval::Null;
    };
    if name.as_bytes().contains(&0) {
        vm.arg_value_error(2, "must not contain any null bytes");
        return Zval::Null;
    }
    let Some(key) = parameter_key(vm, 2, &ns, name.as_bytes()) else {
        return Zval::Null;
    };
    param_set(&this, key, ZStr::from_slice(&value));
    Zval::Bool(true)
}

pub fn get_parameter(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let Some(ns) = path_bytes(vm, 1, &arg(a, 0)) else {
        return Zval::Null;
    };
    let Some(name) = path_bytes(vm, 2, &arg(a, 1)) else {
        return Zval::Null;
    };
    let Some(key) = parameter_key(vm, 2, &ns, &name) else {
        return Zval::Null;
    };
    match param_get(&this, &key) {
        Some(v) => Zval::Str(v),
        None => Zval::Bool(false),
    }
}

pub fn remove_parameter(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let Some(ns) = path_bytes(vm, 1, &arg(a, 0)) else {
        return Zval::Null;
    };
    let Some(name) = path_bytes(vm, 2, &arg(a, 1)) else {
        return Zval::Null;
    };
    let Some(key) = parameter_key(vm, 2, &ns, &name) else {
        return Zval::Null;
    };
    Zval::Bool(param_remove(&this, &key))
}

// ---- callbacks and settings ----------------------------------------------------------------

pub fn has_exslt_support(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let _ = vm;
    Zval::Bool(true)
}

/// `PHP_METHOD(XSLTProcessor, registerPHPFunctions)`.
pub fn register_php_functions(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    let ht = match arg(a, 0) {
        Zval::Arr(ht) => Some(ht),
        _ => None,
    };
    let name = match arg(a, 0) {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    };
    if !is_xsl(&this) {
        return Zval::Null;
    }
    let cbs = with(&this, |d| d.callbacks.clone()).unwrap();
    let mut cbs = cbs.borrow_mut();
    callbacks::update_handler(
        vm,
        &mut cbs,
        None,
        name.as_deref(),
        ht.as_deref(),
        callbacks::Validate::Nulls,
    );
    Zval::Null
}

/// `PHP_METHOD(XSLTProcessor, registerPHPFunctionNS)`.
pub fn register_php_function_ns(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(ns) = path_bytes(vm, 1, &arg(a, 0)) else {
        return Zval::Null;
    };
    let Some(name) = path_bytes(vm, 2, &arg(a, 1)) else {
        return Zval::Null;
    };
    let cb = arg(a, 2);
    if ns == PHP_NAMESPACE {
        vm.arg_value_error(
            1,
            "must not be \"http://php.net/xsl\" because it is reserved by PHP",
        );
        return Zval::Null;
    }
    let cbs = with(&this, |d| d.callbacks.clone()).unwrap();
    let mut cbs = cbs.borrow_mut();
    callbacks::update_single(vm, &mut cbs, &ns, &name, cb, callbacks::Validate::NcName);
    Zval::Null
}

pub fn set_profiling(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let name = match arg(a, 0) {
        Zval::Null => None,
        value => match path_bytes(vm, 1, &value) {
            Some(v) => Some(ZStr::from_slice(&v)),
            None => return Zval::Null,
        },
    };
    with(&this, |d| *d.profiling.borrow_mut() = name);
    Zval::Bool(true)
}

pub fn set_security_prefs(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let Zval::Long(new) = arg(a, 0) else {
        return Zval::Null;
    };
    let old = with(&this, |d| {
        let old = d.security_prefs.get();
        d.security_prefs.set(new);
        old
    })
    .unwrap_or(0);
    Zval::Long(old)
}

pub fn get_security_prefs(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    Zval::Long(with(&this, |d| d.security_prefs.get()).unwrap_or(0))
}
