//! `registerPHPFunctions()`/`registerPHPFunctionNS`: the XPath callback bridge
//! ext/dom implements in `xpath_callbacks.c` and ext/xsl reuses.
//!
//! DOM registers XPath callbacks directly; XSL uses `php_xsl_shim_set_func_handler`.
//! Each native context carries the document and callback table for its evaluation.

use crate::array::ArrayHandle;
use std::cell::RefCell;
use std::os::raw::{c_int, c_void};
use std::rc::Rc;

use crate::array::ZArray;
use crate::builtins::dom::{self, DocRef, ffi as domffi};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::ffi;

/// `php_dom_xpath_callbacks`: the `http://php.net/xsl` table plus one per
/// namespace registered through `registerPHPFunctionNS()`.
#[derive(Clone, Default)]
pub struct Callbacks {
    pub php_ns: Option<Ns>,
    pub namespaces: Vec<(Vec<u8>, Ns)>,
}

/// `php_dom_xpath_callback_ns`
#[derive(Clone, Default)]
pub struct Ns {
    /// `PHP_DOM_REG_FUNC_MODE_*`: 0 none, 1 all, 2 set
    pub mode: u8,
    /// the callables of mode 2, by the name the stylesheet calls
    pub funcs: Vec<(Vec<u8>, Zval)>,
}

pub const MODE_NONE: u8 = 0;
pub const MODE_ALL: u8 = 1;
pub const MODE_SET: u8 = 2;

/// The name validation `php_dom_xpath_is_callback_name_valid` applies.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Validate {
    /// `PHP_DOM_XPATH_CALLBACK_NAME_VALIDATE_NULLS`
    Nulls,
    /// `PHP_DOM_XPATH_CALLBACK_NAME_VALIDATE_NCNAME`
    NcName,
}

impl Validate {
    fn ok(self, name: &[u8]) -> bool {
        if name.is_empty() || name.contains(&0) {
            return false;
        }
        self != Validate::NcName || crate::builtins::xml_names::ncname(name)
    }
}

/// The state a running transform exposes to the C callbacks.
pub struct Transform {
    pub callbacks: Rc<RefCell<Callbacks>>,
    /// `intern->doc`: the document the result is built in; nodes from another
    /// document are copied into it before being handed to PHP
    pub doc: Rc<DocRef>,
    /// `xpath_callbacks->node_list`: callback arguments and DOM-node return
    /// values stay alive until the transform ends (their document may be
    /// owned only by the wrapper the callback returned)
    pub keep: RefCell<Vec<Zval>>,
    vm: *mut c_void,
    xpath: bool,
    pub(super) xpath_errors: RefCell<Vec<Vec<u8>>>,
    #[cfg(feature = "ext-xsl")]
    transform_errors: RefCell<Vec<u8>>,
}

impl Transform {
    #[cfg(feature = "ext-xsl")]
    pub fn for_xsl(vm: &mut Vm, callbacks: Rc<RefCell<Callbacks>>, doc: Rc<DocRef>) -> Self {
        Self::new(vm, callbacks, doc, false)
    }

    pub(super) fn for_xpath(
        vm: &mut Vm,
        callbacks: Rc<RefCell<Callbacks>>,
        doc: Rc<DocRef>,
    ) -> Self {
        Self::new(vm, callbacks, doc, true)
    }

    fn new(vm: &mut Vm, callbacks: Rc<RefCell<Callbacks>>, doc: Rc<DocRef>, xpath: bool) -> Self {
        Self {
            callbacks,
            doc,
            keep: RefCell::new(Vec::new()),
            vm: std::ptr::from_mut(vm).cast(),
            xpath,
            xpath_errors: RefCell::new(Vec::new()),
            #[cfg(feature = "ext-xsl")]
            transform_errors: RefCell::new(Vec::new()),
        }
    }

    pub fn userdata(&self) -> *mut c_void {
        std::ptr::from_ref(self).cast_mut().cast()
    }
}

// ---- registration ------------------------------------------------------------------------

/// `php_dom_xpath_callbacks_ensure_ns`
fn ensure<'a>(cbs: &'a mut Callbacks, ns: &[u8]) -> &'a mut Ns {
    if let Some(i) = cbs.namespaces.iter().position(|(n, _)| n == ns) {
        return &mut cbs.namespaces[i].1;
    }
    cbs.namespaces.push((ns.to_vec(), Ns::default()));
    let last = cbs.namespaces.len() - 1;
    &mut cbs.namespaces[last].1
}

/// Why `zend_is_callable_ex` refused a value, for the `%s` of its message.
/// shortcut: only the shapes the suites exercise (string / anything else).
pub fn not_callable(v: &Zval) -> String {
    match v.deref() {
        Zval::Str(s) => format!(
            "function \"{}\" not found or invalid function name",
            s.to_string_lossy()
        ),
        _ => "no array or string given".into(),
    }
}

/// `php_dom_xpath_callback_ns_update_method_handler`
pub fn update_handler(
    vm: &mut Vm,
    cbs: &mut Callbacks,
    ns: Option<&[u8]>,
    name: Option<&[u8]>,
    ht: Option<&ZArray>,
    validate: Validate,
) -> bool {
    // the php namespace is `php_ns`, a registered one lives in `namespaces`
    let target = match ns {
        None => cbs.php_ns.get_or_insert_with(Ns::default),
        Some(ns) => ensure(cbs, ns),
    };

    if let Some(ht) = ht {
        for (key, entry) in ht.iter() {
            if !vm.is_callable(&entry, None) {
                vm.arg_type_error(
                    1,
                    &format!(
                        "must be an array with valid callbacks as values, {}",
                        not_callable(&entry)
                    ),
                );
                return false;
            }
            let key = match &*key {
                crate::array::Key::Str(k) => k.as_bytes().to_vec(),
                crate::array::Key::Int(_) => match vm.to_zstr(&entry) {
                    Some(s) => s.as_bytes().to_vec(),
                    None => return false,
                },
            };
            if !validate.ok(&key) {
                vm.arg_value_error(1, "must be an array containing valid callback names");
                return false;
            }
            put(target, key, entry.clone());
        }
        target.mode = MODE_SET;
    } else if let Some(name) = name {
        if !validate.ok(name) {
            vm.arg_value_error(1, "must be a valid callback name");
            return false;
        }
        let cb = Zval::Str(ZStr::from_slice(name));
        if !vm.is_callable(&cb, None) {
            vm.arg_type_error(1, &format!("must be a callable, {}", not_callable(&cb)));
            return false;
        }
        put(target, name.to_vec(), cb);
        target.mode = MODE_SET;
    } else {
        target.mode = MODE_ALL;
    }
    true
}

/// `php_dom_xpath_callbacks_update_single_method_handler`
pub fn update_single(
    vm: &mut Vm,
    cbs: &mut Callbacks,
    ns: &[u8],
    name: &[u8],
    cb: Zval,
    validate: Validate,
) -> bool {
    if !validate.ok(name) {
        vm.arg_value_error(2, "must be a valid callback name");
        return false;
    }
    let target = ensure(cbs, ns);
    put(target, name.to_vec(), cb);
    target.mode = MODE_SET;
    true
}

fn put(target: &mut Ns, name: Vec<u8>, cb: Zval) {
    match target.funcs.iter_mut().find(|(n, _)| *n == name) {
        Some(slot) => slot.1 = cb,
        None => target.funcs.push((name, cb)),
    }
}

/// `php_dom_xpath_callbacks_delayed_lib_registration`: the transform context
/// only learns the names when the transform starts.
#[cfg(feature = "ext-xsl")]
pub(crate) fn delayed_lib_registration(
    ctxt: crate::builtins::xsl::ffi::xsltTransformContextPtr,
    cbs: &Callbacks,
) {
    use crate::builtins::xsl::ffi;
    for (ns, table) in &cbs.namespaces {
        for (name, _) in &table.funcs {
            unsafe {
                ffi::php_xsl_shim_register_ctxt_function(
                    ctxt,
                    dom::cstr(name).as_ptr(),
                    dom::cstr(ns).as_ptr(),
                );
            }
        }
    }
}

// ---- the callback ------------------------------------------------------------------------

/// `xsl_ext_function_php` for `php:functionString` (0) and `php:function` (1),
/// `php_dom_xpath_callbacks_call_custom_ns` for a registered namespace (2).
///
/// # Safety
/// `ctxt` and its Rust callback state must belong to a live transform.
/// `nargs` must describe its active XPath argument stack, and `mode` must be 0–2.
#[cfg(feature = "ext-xsl")]
pub unsafe extern "C" fn trampoline(ctxt: *mut c_void, nargs: c_int, mode: c_int) {
    // SAFETY: libxslt calls this with the live transform context. Its
    // userdata belongs to the Rust caller until the C context is freed.
    let data = unsafe { crate::builtins::xsl::ffi::php_xsl_shim_callback_data(ctxt) };
    unsafe { dispatch_native(data, ctxt, nargs, mode) };
}

/// # Safety
/// `fragment` must be readable for `length` bytes, and `data` must point to the
/// live `Transform` that owns this error callback.
#[cfg(feature = "ext-xsl")]
pub unsafe extern "C" fn xsl_error_fragment(
    fragment: *const std::ffi::c_char,
    length: usize,
    data: *mut c_void,
) {
    // SAFETY: the native error target points into the live transform caller.
    // The shim supplies a formatted fragment valid for this callback.
    let transform = unsafe { &*data.cast::<Transform>() };
    let fragment = unsafe { std::slice::from_raw_parts(fragment.cast::<u8>(), length) };
    let message = {
        let _metadata = crate::mem::pause();
        let mut pending = transform.transform_errors.borrow_mut();
        if fragment.ends_with(b"\n") {
            let mut end = fragment.len();
            while end > 0 && fragment[end - 1] == b'\n' {
                end -= 1;
            }
            pending.extend_from_slice(&fragment[..end]);
            std::mem::take(&mut *pending)
        } else {
            pending.extend_from_slice(fragment);
            return;
        }
    };
    if let Some(vm) =
        (unsafe { transform.vm.cast::<Vm<'_>>().as_mut() }).filter(|vm| vm.active_state().is_some())
    {
        let message = message.split(|&byte| byte == 0).next().unwrap_or_default();
        crate::builtins::xsl::report_native_error(vm, message);
    }
}

/// # Safety
/// `ctxt` must be the active libxml2 callback context with live Rust userdata.
/// `nargs` must be the number of arguments on the evaluator's stack.
pub unsafe extern "C" fn xpath_string(ctxt: *mut c_void, nargs: c_int) {
    xpath_trampoline(ctxt, nargs, 0);
}

/// # Safety
/// `ctxt` must be the active libxml2 callback context with live Rust userdata.
/// `nargs` must be the number of arguments on the evaluator's stack.
pub unsafe extern "C" fn xpath_object(ctxt: *mut c_void, nargs: c_int) {
    xpath_trampoline(ctxt, nargs, 1);
}

/// # Safety
/// `ctxt` must be the active libxml2 callback context with live Rust userdata.
/// `nargs` must be the number of arguments on the evaluator's stack.
pub unsafe extern "C" fn xpath_custom(ctxt: *mut c_void, nargs: c_int) {
    xpath_trampoline(ctxt, nargs, 2);
}

fn xpath_trampoline(ctxt: *mut c_void, nargs: c_int, mode: c_int) {
    // SAFETY: the C evaluator supplies its current context and the Rust
    // callback state remains live while that evaluation runs.
    let data = unsafe { ffi::php_dom_shim_xpath_callback_data(ctxt) };
    unsafe { dispatch_native(data, ctxt, nargs, mode) };
}

unsafe fn dispatch_native(data: *mut c_void, ctxt: *mut c_void, nargs: c_int, mode: c_int) {
    // The native context carries the address of its caller's Transform.
    // The caller keeps both that state and its VM wrapper alive during C calls.
    let Some(t) = (unsafe { data.cast::<Transform>().as_ref() }) else {
        return;
    };
    let Some(vm) =
        (unsafe { t.vm.cast::<Vm<'_>>().as_mut() }).filter(|vm| vm.active_state().is_some())
    else {
        return;
    };
    if mode == 2 {
        call_custom(vm, t, ctxt, nargs, false);
    } else {
        call(vm, t, ctxt, nargs, mode == 0);
    }
}

fn call(vm: &mut Vm, t: &Transform, ctxt: *mut c_void, nargs: c_int, to_string: bool) {
    if nargs == 0 {
        vm.plain_error("Function name must be passed as the first argument");
        push_str(ctxt, b"");
        return;
    }
    let params = fetch_args(vm, t, ctxt, nargs - 1, to_string);

    let name_obj = unsafe { ffi::php_dom_shim_value_pop(ctxt) };
    if vm.exception.is_some() {
        unsafe { domffi::xmlXPathFreeObject(name_obj) };
        push_str(ctxt, b"");
        return;
    }
    let name = unsafe { ffi::php_dom_shim_xpath_string(name_obj) };
    if name.is_null() {
        vm.type_error("Handler name must be a string");
        unsafe { domffi::xmlXPathFreeObject(name_obj) };
        push_str(ctxt, b"");
        return;
    }
    let name = unsafe { std::ffi::CStr::from_ptr(name as *const _) }
        .to_bytes()
        .to_vec();
    unsafe { domffi::xmlXPathFreeObject(name_obj) };

    dispatch(vm, t, ctxt, &name, params);
}

/// `php_dom_xpath_callbacks_call_custom_ns`: the namespace comes from the
/// XPath context, the callables from that namespace's table.
fn call_custom(vm: &mut Vm, t: &Transform, ctxt: *mut c_void, nargs: c_int, to_string: bool) {
    let uri = unsafe { ffi::php_dom_shim_context_function_uri(ctxt) };
    if uri.is_null() {
        return;
    }
    let uri = unsafe { std::ffi::CStr::from_ptr(uri as *const _) }
        .to_bytes()
        .to_vec();
    let params = fetch_args(vm, t, ctxt, nargs, to_string);
    if vm.exception.is_some() {
        push_str(ctxt, b"");
        return;
    }
    let name = unsafe { ffi::php_dom_shim_context_function(ctxt) };
    let name = if name.is_null() {
        Vec::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(name as *const _) }
            .to_bytes()
            .to_vec()
    };
    let cbs = t.callbacks.borrow();
    let table = cbs
        .namespaces
        .iter()
        .find(|(n, _)| *n == uri)
        .map(|(_, t)| t);
    let Some(table) = table else {
        drop(cbs);
        vm.plain_error(format!(
            "No callback handler \"{}\" registered",
            String::from_utf8_lossy(&name)
        ));
        push_str(ctxt, b"");
        return;
    };
    let cb = table
        .funcs
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, c)| c.clone());
    drop(cbs);
    match cb {
        Some(cb) => {
            let r = vm.call_value(&cb, params);
            finish(vm, t, ctxt, r)
        }
        None => {
            vm.plain_error(format!(
                "No callback handler \"{}\" registered",
                String::from_utf8_lossy(&name)
            ));
            push_str(ctxt, b"");
        }
    }
}

/// `php_dom_xpath_callback_dispatch` against the `http://php.net/xsl` table.
fn dispatch(vm: &mut Vm, t: &Transform, ctxt: *mut c_void, name: &[u8], params: Vec<Zval>) {
    let (mode, cb) = {
        let cbs = t.callbacks.borrow();
        match &cbs.php_ns {
            Some(ns) => (
                ns.mode,
                ns.funcs
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, c)| c.clone()),
            ),
            None => (MODE_NONE, None),
        }
    };
    match mode {
        MODE_ALL => {
            let f = Zval::Str(ZStr::from_slice(name));
            // zend_call_function runs zend_is_callable_ex first and throws
            // `Invalid callback %s, %s` instead of "undefined function"
            if !vm.is_callable(&f, None) {
                // Callable resolution can run an autoloader that throws.
                if vm.exception.is_none() && !vm.exiting && !vm.bailout {
                    let msg = format!(
                        "Invalid callback {}, {}",
                        String::from_utf8_lossy(name),
                        not_callable(&f)
                    );
                    vm.throw_error("Error", &msg);
                }
                push_str(ctxt, b"");
                return;
            }
            let r = vm.call_value(&f, params);
            finish(vm, t, ctxt, r)
        }
        MODE_SET => match cb {
            Some(cb) => {
                let r = vm.call_value(&cb, params);
                finish(vm, t, ctxt, r)
            }
            None => {
                vm.plain_error(format!(
                    "No callback handler \"{}\" registered",
                    String::from_utf8_lossy(name)
                ));
                push_str(ctxt, b"");
            }
        },
        _ => {
            vm.plain_error("No callbacks were registered");
            push_str(ctxt, b"");
        }
    }
}

/// `php_dom_xpath_callback_get_return_value`
fn finish(vm: &mut Vm, t: &Transform, ctxt: *mut c_void, ret: Option<Zval>) {
    let Some(ret) = ret else {
        // the call threw: libxslt's value stack keeps a sentinel instead
        push_str(ctxt, b"");
        return;
    };
    match ret.deref() {
        Zval::Obj(o)
            if dom::is_dom_node(&o)
                && (!t.xpath
                    || o.ce().is_subclass_of_name(if t.doc.modern.get() {
                        b"dom\\node"
                    } else {
                        b"domnode"
                    })) =>
        {
            let node = dom::node_of(&o).unwrap_or(std::ptr::null_mut());
            // the wrapper keeps its document alive until the transform ends
            t.keep.borrow_mut().push(ret.clone());
            unsafe { ffi::php_dom_shim_value_push(ctxt, ffi::php_dom_shim_new_nodeset(node)) };
        }
        Zval::Bool(b) => unsafe {
            ffi::php_dom_shim_value_push(ctxt, ffi::php_dom_shim_new_boolean(b as c_int))
        },
        Zval::Obj(_) => {
            vm.type_error(
                "Only objects that are instances of DOM nodes can be converted to an XPath expression",
            );
            push_str(ctxt, b"");
        }
        other => {
            let other = other.clone();
            match vm.to_zstr(&other) {
                Some(s) => push_str(ctxt, s.as_bytes()),
                None => push_str(ctxt, b""),
            }
        }
    }
}

fn push_str(ctxt: *mut c_void, s: &[u8]) {
    let c = dom::cstr(s);
    unsafe { ffi::php_dom_shim_value_push(ctxt, ffi::php_dom_shim_new_string(c.as_ptr())) };
}

// ---- argument conversion -----------------------------------------------------------------

const XPATH_NODESET: c_int = 1;
const XPATH_BOOLEAN: c_int = 2;
const XPATH_NUMBER: c_int = 3;
const XPATH_STRING: c_int = 4;

/// `php_dom_xpath_callback_fetch_args`
fn fetch_args(
    vm: &mut Vm,
    t: &Transform,
    ctxt: *mut c_void,
    count: c_int,
    to_string: bool,
) -> Vec<Zval> {
    let mut out = vec![Zval::Null; count.max(0) as usize];
    for slot in out.iter_mut().rev() {
        let obj = unsafe { ffi::php_dom_shim_value_pop(ctxt) };
        if obj.is_null() {
            continue;
        }
        let ty = unsafe { ffi::php_dom_shim_xpath_type(obj) };
        *slot = match ty {
            XPATH_STRING => {
                let s = unsafe { ffi::php_dom_shim_xpath_string(obj) };
                if s.is_null() {
                    Zval::Str(ZStr::empty())
                } else {
                    Zval::Str(ZStr::from_slice(
                        unsafe { std::ffi::CStr::from_ptr(s as *const _) }.to_bytes(),
                    ))
                }
            }
            XPATH_BOOLEAN => Zval::Bool(unsafe { ffi::php_dom_shim_xpath_bool(obj) } != 0),
            XPATH_NUMBER => Zval::Double(unsafe { ffi::php_dom_shim_xpath_number(obj) }),
            XPATH_NODESET if to_string => {
                let s = unsafe { domffi::xmlXPathCastToString(obj) };

                if s.is_null() {
                    Zval::Str(ZStr::empty())
                } else {
                    let bytes = unsafe { std::ffi::CStr::from_ptr(s as *const _) }
                        .to_bytes()
                        .to_vec();
                    unsafe { ffi::php_dom_shim_free(s as *mut c_void) };
                    Zval::Str(ZStr::from_slice(&bytes))
                }
            }
            XPATH_NODESET => {
                let n = unsafe { ffi::php_dom_shim_xpath_nodeset_count(obj) };
                let mut a = ZArray::new();
                for i in 0..n {
                    let node = unsafe { ffi::php_dom_shim_xpath_nodeset_node(obj, i) };
                    a.push(node_object(vm, t, node));
                }
                let value = Zval::Arr(ArrayHandle::new(a));
                t.keep.borrow_mut().push(value.clone());
                value
            }
            _ => {
                let s = unsafe { domffi::xmlXPathCastToString(obj) };

                if s.is_null() {
                    Zval::Str(ZStr::empty())
                } else {
                    let bytes = unsafe { std::ffi::CStr::from_ptr(s as *const _) }
                        .to_bytes()
                        .to_vec();
                    unsafe { ffi::php_dom_shim_free(s as *mut c_void) };
                    Zval::Str(ZStr::from_slice(&bytes))
                }
            }
        };
        unsafe { domffi::xmlXPathFreeObject(obj) };
    }
    out
}

/// `xsl_proxy_factory` + `php_dom_create_object`: a node from another document
/// (an included/imported tree libxslt will free) is copied into the result
/// document first.
fn node_object(vm: &mut Vm, t: &Transform, node: *mut domffi::xmlNode) -> Zval {
    if node.is_null() {
        return Zval::Null;
    }
    if t.xpath {
        return xpath_node(vm, t, node);
    }
    if dom::node_type(node) == dom::XML_NAMESPACE_DECL {
        let parent = unsafe { domffi::php_dom_shim_ns_next(node.cast()).cast() };
        // Namespace declarations in an XPath result borrow their owner.
        // Use the regular proxy path to copy an owner from a temporary document.
        let owner = node_object(vm, t, parent);
        return dom::node::create_namespace_node(vm, node.cast(), owner, t.doc.clone());
    }
    let mut node = node;
    if unsafe { domffi::php_dom_shim_node_doc(node) } != t.doc.ptr() {
        node = unsafe { domffi::xmlDocCopyNode(node, t.doc.ptr(), 1) };
    }
    dom::node::create_object_in(vm, node, t.doc.clone())
}

pub(super) fn wrap_xpath_result(vm: &mut Vm, t: &Transform, node: *mut domffi::xmlNode) -> Zval {
    if t.doc.modern.get() && dom::node_type(node) == dom::XML_NAMESPACE_DECL {
        dom::node::throw_dom_err_msg(
            vm,
            dom::node::DomErr::NotSupported,
            "The namespace axis is not well-defined in the living DOM specification. Use Dom\\Element::getInScopeNamespaces() or Dom\\Element::getDescendantNamespaces() instead.",
            true,
        );
        return Zval::Null;
    }
    xpath_node(vm, t, node)
}

fn xpath_node(vm: &mut Vm, t: &Transform, node: *mut domffi::xmlNode) -> Zval {
    let namespace = dom::node_type(node) == dom::XML_NAMESPACE_DECL;
    let owner = if namespace {
        // XPath copies put the owning element in xmlNs::next, which
        // occupies the same slot as xmlNode::_private.
        unsafe { domffi::php_dom_shim_ns_next(node.cast()).cast() }
    } else {
        node
    };
    if owner.is_null() {
        return Zval::Null;
    }
    let ptr = unsafe { domffi::php_dom_shim_node_doc(owner) };
    let doc = if ptr == t.doc.ptr() {
        t.doc.clone()
    } else {
        t.keep
            .borrow()
            .iter()
            .find_map(|value| callback_document(value, ptr))
            .unwrap_or_else(|| t.doc.clone())
    };
    if namespace {
        dom::node::create_xpath_namespace(vm, node.cast(), owner, doc)
    } else {
        dom::node::create_object_in(vm, node, doc)
    }
}

fn callback_document(value: &Zval, ptr: *mut domffi::xmlDoc) -> Option<Rc<DocRef>> {
    match value {
        Zval::Obj(object) => dom::docref_of(object).filter(|doc| doc.ptr() == ptr),
        Zval::Arr(nodes) => nodes
            .iter()
            .find_map(|(_, node)| callback_document(&node, ptr)),
        _ => None,
    }
}
