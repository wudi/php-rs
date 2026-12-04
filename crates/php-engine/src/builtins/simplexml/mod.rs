//! ext/simplexml (`ext/simplexml/simplexml.c`).
//!
//! ## Ownership: SimpleXML is a *view* over a libxml2 node
//!
//! Zend's `php_sxe_object` holds `node` (a `php_libxml_node_ptr`) plus a
//! reference to the document's `php_libxml_ref_obj`; it never owns a tree.
//! Two `SimpleXMLElement`s for the same node are therefore two *views*, and a
//! `DOMElement` for the same node wraps the identical `xmlNodePtr`, which is
//! what makes `simplexml_import_dom`/`dom_import_simplexml` interop work: a
//! mutation through one side is immediately visible through the other.
//!
//! This port keeps exactly that shape:
//!
//! * `SxeData.node` is a raw, non-owning `xmlNodePtr`.
//! * `SxeData.doc` is the *same* `Rc<DocRef>` ext/dom hands out
//!   (`dom::DocRef`), so the document is freed only when the last dom wrapper
//!   *and* the last SimpleXML view are gone.
//!
//! `simplexml_import_dom` clones the argument's `Rc<DocRef>`; the reverse
//! (`dom_import_simplexml`) builds a dom wrapper around `SxeData.node` through
//! `dom::node::wrap_node`. See `crates/php-engine/src/builtins/simplexml/mod.rs`
//! tests for the probe that pins the aliasing down.

#![allow(non_camel_case_types, dead_code)]

use crate::args::Arguments as CallArgs;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::dom::{self, CStr8, DocProps, DocRef, ffi};

pub mod methods;
pub mod properties;

/// `SXE_ITER` (`php_simplexml.h:46`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IterType {
    None,
    Element,
    Child,
    AttrList,
}

/// `php_sxe_object` minus the zend_object: the view state.
pub struct SxeData {
    /// the viewed node; NULL for an object the constructor never initialised
    pub node: Cell<*mut ffi::xmlNode>,
    /// the node's document; `None` until the object is initialised
    pub doc: RefCell<Option<Rc<DocRef>>>,
    pub iter_type: Cell<IterType>,
    /// `iter.name`: the element name an ELEMENT iterator filters on
    pub iter_name: RefCell<Option<Vec<u8>>>,
    /// `iter.nsprefix`
    pub iter_nsprefix: RefCell<Option<Vec<u8>>>,
    pub iter_isprefix: Cell<bool>,
    /// `iter.data`: the view handed out by current()/getChildren()
    pub iter_data: RefCell<Zval>,
    /// the per-object XPath context (`sxe->xpath`), created lazily
    pub xpath: Cell<*mut ffi::xmlXPathContext>,
    /// `sxe->properties`: the table `get_properties` (array cast, json,
    /// var_export) built. Zend allocates it once and reuses it, so the views in
    /// it live as long as the object does; the store free list and therefore
    /// every later `var_dump` handle depend on that.
    pub properties: RefCell<Option<crate::array::ZArray>>,
}

impl Default for SxeData {
    fn default() -> Self {
        Self::new()
    }
}

impl SxeData {
    pub fn new() -> SxeData {
        SxeData {
            node: Cell::new(std::ptr::null_mut()),
            doc: RefCell::new(None),
            iter_type: Cell::new(IterType::None),
            iter_name: RefCell::new(None),
            iter_nsprefix: RefCell::new(None),
            iter_isprefix: Cell::new(false),
            iter_data: RefCell::new(Zval::Undef),
            xpath: Cell::new(std::ptr::null_mut()),
            properties: RefCell::new(None),
        }
    }
}

impl Drop for SxeData {
    fn drop(&mut self) {
        // free the views still held in iter_data, then the xpath context
        let _ = self.iter_data.get_mut();
        let x = self.xpath.get();
        if !x.is_null() {
            unsafe { ffi::xmlXPathFreeContext(x) };
            self.xpath.set(std::ptr::null_mut());
        }
    }
}

/// The `Extra` a `SimpleXMLElement` object carries.
pub fn create_extra(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(SxeData::new()))
}

thread_local! {
    /// Views `var_dump()` materialised, held until the outermost dump returns.
    /// Zend keeps these alive in `sxe->properties`, and the engine prints the
    /// object handle (`#3`), so the views must not be freed while the dump
    /// runs or the next object would reuse their handle.
    static DUMP_VIEWS: RefCell<Vec<Zval>> = const { RefCell::new(Vec::new()) };
}

thread_local! {
    /// Non-zero while a `var_dump()` is running.
    static DUMP_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Every view built while a `var_dump()` runs is held: Zend stores them in
/// `sxe->properties` and the dump prints object handles, so a view that died
/// early would let the next one reuse its `#n`.
pub fn dump_begin() {
    DUMP_DEPTH.with(|d| d.set(d.get() + 1));
}

pub fn dump_end() {
    DUMP_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    if DUMP_DEPTH.with(|d| d.get()) == 0 {
        DUMP_VIEWS.with(|v| drop(std::mem::take(&mut *v.borrow_mut())));
    }
}

/// Mark the dump's view list; `dump_release_to` frees what was added since.
///
/// Zend keeps the views in the object's `sxe->properties` table, so they die
/// when `var_dump` releases that table at the end of the object's own dump --
/// bottom-up, one level at a time, buckets forward. The store's LIFO free list
/// makes that order visible in the handles the remaining output prints.
pub fn dump_mark() -> usize {
    DUMP_VIEWS.with(|v| v.borrow().len())
}

pub fn dump_release_to(mark: usize) {
    DUMP_VIEWS.with(|v| {
        let mut views = v.borrow_mut();
        if mark < views.len() {
            let tail: Vec<Zval> = views.drain(mark..).collect();
            drop(tail);
        }
    });
}

fn keep_if_dumping(o: &ZObj) {
    if DUMP_DEPTH.with(|d| d.get()) > 0 {
        DUMP_VIEWS.with(|v| v.borrow_mut().push(Zval::Obj(o.clone())));
    }
}

pub fn is_sxe(o: &ZObj) -> bool {
    o.native(|_d: &mut SxeData| ()).is_some()
}

/// `php_sxe_fetch_object` for a `ZObj`.
pub fn with<T>(o: &ZObj, f: impl FnOnce(&mut SxeData) -> T) -> Option<T> {
    o.native(f)
}

/// `GET_NODE`: the viewed node, or the "not properly initialized" Error.
pub fn get_node(vm: &mut Vm, o: &ZObj) -> Option<*mut ffi::xmlNode> {
    let n = with(o, |d| d.node.get())?;
    if !n.is_null() {
        return Some(n);
    }
    vm.plain_error("SimpleXMLElement is not properly initialized");
    None
}

/// `GET_NODE` without the error (internal uses that only need the pointer).
pub fn node_of(o: &ZObj) -> *mut ffi::xmlNode {
    with(o, |d| d.node.get()).unwrap_or(std::ptr::null_mut())
}

/// `GET_NODE` without the error message: does the view hold a node?
pub fn has_node(o: &ZObj) -> bool {
    with(o, |d| !d.node.get().is_null()).unwrap_or(false)
}

/// `sxe->iter.data`: the node view the iterator is positioned on.
pub fn iter_view(o: &ZObj) -> Option<ZObj> {
    match with(o, |d| d.iter_data.borrow().clone()) {
        Some(Zval::Obj(cur)) => Some(cur),
        _ => None,
    }
}

pub fn docref_of(o: &ZObj) -> Option<Rc<DocRef>> {
    with(o, |d| d.doc.borrow().clone()).flatten()
}

pub fn doc_of(o: &ZObj) -> *mut ffi::xmlDoc {
    docref_of(o)
        .map(|d| d.ptr())
        .unwrap_or(std::ptr::null_mut())
}

// ---- the module's public surface --------------------------------------------------------------

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("SimpleXML", "simplexml_load_file" => load_file(
        php_param!(filename: string),
        php_param!(class_name: (null|string) = ("SimpleXMLElement::class", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"SimpleXMLElement"))))),
        php_param!(options: int = php_default!(0)),
        php_param!(namespace_or_prefix: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(is_prefix: bool = php_default!(false))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SimpleXMLElement"))] }]),
    php_function!("SimpleXML", "simplexml_load_string" => load_string(
        php_param!(data: string),
        php_param!(class_name: (null|string) = ("SimpleXMLElement::class", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"SimpleXMLElement"))))),
        php_param!(options: int = php_default!(0)),
        php_param!(namespace_or_prefix: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(is_prefix: bool = php_default!(false))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SimpleXMLElement"))] }]),
    php_function!("SimpleXML", "simplexml_import_dom" => import_dom(
        php_param!(node: object),
        php_param!(class_name: (null|string) = ("SimpleXMLElement::class", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"SimpleXMLElement")))))
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SimpleXMLElement"))] }]),
];

/// `phpversion("simplexml")`: the module registers `PHP_SIMPLEXML_VERSION`,
/// which is `PHP_VERSION`.
pub const VERSION: &str = crate::builtins::constants::PHP_VERSION;

// ---- parse -----------------------------------------------------------------------------------

/// `PHP_LIBXML_SANITIZE_GLOBALS` / `RESTORE_GLOBALS`: php-rs keeps no global
/// libxml2 parser switches, so the pair is a no-op here. `xmlReadMemory`.
pub fn read_memory(src: &[u8], options: i64) -> *mut ffi::xmlDoc {
    let b = crate::zval::prefix_nul(src).to_vec();
    unsafe {
        ffi::xmlReadMemory(
            b.as_ptr() as *const std::os::raw::c_char,
            b.len() as std::os::raw::c_int,
            std::ptr::null(),
            std::ptr::null(),
            options as std::os::raw::c_int,
        )
    }
}

pub fn read_file(name: &[u8], options: i64) -> *mut ffi::xmlDoc {
    let b = crate::zval::prefix_nul(name).to_vec();
    unsafe {
        ffi::xmlReadFile(
            b.as_ptr() as *const std::os::raw::c_char,
            std::ptr::null(),
            options as std::os::raw::c_int,
        )
    }
}

/// The parse warnings a failed parse reports. SimpleXML parses outside a
/// `DOMDocument` context, so libxml2's callback is the global one and the
/// reference's `php_libxml_internal_error_handler_ex` falls to its `default`
/// arm: `php_error_docref(NULL, E_WARNING, "%s", msg)`, i.e. the message with
/// no `in Entity, line: N` suffix (see `ext/simplexml/tests/gh14638.phpt`).
pub fn emit_parse_errors(vm: &mut Vm, func: &str, errors: &dom::document::ParseErrors) {
    use crate::vm::errors::E;
    for (is_warning, msg) in &errors.entries {
        if msg.is_empty() {
            continue;
        }
        let level = if *is_warning { E::NOTICE } else { E::WARNING };
        let mut m = func.as_bytes().to_vec();
        m.extend_from_slice(b"(): ");
        m.extend_from_slice(msg);
        let (file, line) = vm.current_location();
        vm.error_at_bytes(level, &m, file, line);
    }
}

/// `php_libxml_streams_IO_open_wrapper`: PHP's file loader refuses a
/// percent-encoded NUL before opening anything.
pub fn has_percent_nul(src: &[u8]) -> bool {
    src.windows(3).any(|w| w == b"%00")
}

/// libxml2's report when PHP's IO callback could not open the document, for
/// the cases where no error reached the shared list.
pub fn io_warning(vm: &mut Vm, func: &str, src: &[u8]) {
    if vm.ext.libxml.internal && !vm.ext.libxml.errors.is_empty() {
        return;
    }
    let name = String::from_utf8_lossy(src);
    vm.docref_warning(
        func,
        format!("I/O warning : failed to load external entity \"{name}\"").as_bytes(),
    );
}

/// Parse `src` (string or file) the way `simplexml_load_*` does and wrap the
/// root element. `None` when the parse failed (the errors are already emitted).
#[allow(
    clippy::too_many_arguments,
    reason = "The wrapper shares parser options across SimpleXML entry points"
)]
pub fn load_and_wrap(
    vm: &mut Vm,
    func: &str,
    src: &[u8],
    is_file: bool,
    ce: &Rc<crate::class::ClassEntry>,
    options: i64,
    ns: &[u8],
    is_prefix: bool,
) -> Option<Zval> {
    let (docp, errors) = if is_file {
        let (d, e) = dom::document::parse_simplexml_file(vm, src, options);
        (d, e)
    } else {
        // SimpleXML parses with a NULL error context: libxml2 reports each
        // message fragment separately, as the reference does
        let (d, e) = dom::document::parse_ex(
            vm,
            &DocProps::default(),
            dom::document::LoadMode::String,
            src,
            options,
            false,
            true,
        );
        (d, e)
    };
    emit_parse_errors(vm, func, &errors);
    if docp.is_none() && is_file && errors.entries.is_empty() {
        // nothing was parsed and libxml2 never got as far as reporting why
        io_warning(vm, func, src);
    }
    let docp = docp?;
    let root = unsafe { ffi::xmlDocGetRootElement(docp) };
    let o = wrap_doc(vm, docp, root, ce, ns, is_prefix);
    Some(Zval::Obj(o))
}

/// `php_sxe_object_new` + `php_libxml_increment_doc_ref` + `increment_node_ptr`.
pub fn wrap_doc(
    vm: &mut Vm,
    docp: *mut ffi::xmlDoc,
    node: *mut ffi::xmlNode,
    ce: &Rc<crate::class::ClassEntry>,
    ns: &[u8],
    is_prefix: bool,
) -> ZObj {
    let docref = DocRef::new(docp, false);
    let o = vm.instantiate_raw(ce);
    with(&o, |d| {
        d.node.set(node);
        *d.doc.borrow_mut() = Some(docref);
        d.iter_nsprefix.replace(if ns.is_empty() {
            None
        } else {
            Some(ns.to_vec())
        });
        d.iter_isprefix.set(is_prefix);
    });
    o
}

// ---- the functions ---------------------------------------------------------------------------

use crate::builtins::arg;

fn arg_class(vm: &mut Vm, a: &CallArgs) -> Option<Rc<crate::class::ClassEntry>> {
    let ce = match arg(a, 1) {
        Zval::Null => vm.find_class(b"SimpleXMLElement")?,
        Zval::Obj(o) => o.ce().clone(),
        Zval::Str(s) => {
            let name = s.as_bytes().to_vec();
            match vm.find_class(&name) {
                Some(c) => c,
                None => {
                    let n = String::from_utf8_lossy(&name).into_owned();
                    vm.plain_error(format!("Class \"{n}\" not found"));
                    return None;
                }
            }
        }
        _ => {
            vm.arg_type_error(2, "must be of type ?string");
            return None;
        }
    };
    if !vm.update_class_constants(&ce) {
        return None;
    }
    Some(ce)
}

pub fn load_string(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let data = dom::zstr_bytes(vm, &arg(a, 0));
    if data.len() > std::os::raw::c_int::MAX as usize {
        vm.arg_value_error(1, "is too long");
        return Zval::Null;
    }
    let ns = dom::zstr_bytes(vm, &arg(a, 3));
    if ns.len() > std::os::raw::c_int::MAX as usize {
        vm.arg_value_error(4, "is too long");
        return Zval::Null;
    }
    let options = crate::vm::ops::to_long(&arg(a, 2));
    if options > std::os::raw::c_int::MAX as i64 {
        vm.arg_value_error(3, "is too large");
        return Zval::Null;
    }
    let is_prefix = crate::vm::ops::truthy(&arg(a, 4));
    let Some(ce) = arg_class(vm, a) else {
        return Zval::Null;
    };
    match load_and_wrap(
        vm,
        "simplexml_load_string",
        &data,
        false,
        &ce,
        options,
        &ns,
        is_prefix,
    ) {
        Some(v) => v,
        None => Zval::Bool(false),
    }
}

pub fn load_file(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = dom::zstr_bytes(vm, &arg(a, 0));
    let ns = dom::zstr_bytes(vm, &arg(a, 3));
    let options = crate::vm::ops::to_long(&arg(a, 2));
    if options > std::os::raw::c_int::MAX as i64 {
        vm.arg_value_error(3, "is too large");
        return Zval::Null;
    }
    let is_prefix = crate::vm::ops::truthy(&arg(a, 4));
    let Some(ce) = arg_class(vm, a) else {
        return Zval::Null;
    };
    if has_percent_nul(&name) {
        vm.docref_warning(
            "simplexml_load_file",
            b"URI must not contain percent-encoded NUL bytes",
        );
        io_warning(vm, "simplexml_load_file", &name);
        return Zval::Bool(false);
    }
    match load_and_wrap(
        vm,
        "simplexml_load_file",
        &name,
        true,
        &ce,
        options,
        &ns,
        is_prefix,
    ) {
        Some(v) => v,
        None => Zval::Bool(false),
    }
}

/// `simplexml_import_dom`: wrap the *same* `xmlNodePtr` the dom object holds.
pub fn import_dom(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let v = arg(a, 0);
    let Zval::Obj(obj) = &v else {
        vm.arg_type_error(1, "must be of type object");
        return Zval::Null;
    };
    let Some(mut nodep) = dom::node_of(obj) else {
        vm.arg_type_error(1, "must be a valid XML node");
        return Zval::Null;
    };
    let Some(docref) = dom::docref_of(obj) else {
        vm.arg_type_error(1, "must be a valid XML node");
        return Zval::Null;
    };
    if (unsafe { dom::ffi::php_dom_shim_node_doc(nodep) }).is_null() {
        vm.docref_warning(
            "simplexml_import_dom",
            b"Imported Node must have associated Document",
        );
        return Zval::Null;
    }
    let t = dom::node_type(nodep);
    if t == dom::XML_DOCUMENT_NODE || t == dom::XML_HTML_DOCUMENT_NODE {
        nodep = unsafe { ffi::xmlDocGetRootElement(nodep as *mut ffi::xmlDoc) };
    }
    if nodep.is_null() || dom::node_type(nodep) != dom::XML_ELEMENT_NODE {
        vm.docref_warning("simplexml_import_dom", b"Invalid Nodetype to import");
        return Zval::Null;
    }
    let Some(ce) = arg_class(vm, a) else {
        return Zval::Null;
    };
    // SimpleXML takes the same document reference; the tree is shared, never
    // copied (`sxe->document` keeps the dom layer's refcount).
    let o = vm.instantiate_raw(&ce);
    with(&o, |d| {
        d.node.set(nodep);
        *d.doc.borrow_mut() = Some(docref);
    });
    Zval::Obj(o)
}

// ---- helpers shared by the property machinery ------------------------------------------------

/// `match_ns`: does the node's namespace match the iterator's prefix/href?
pub fn match_ns(node: *const ffi::xmlNode, name: Option<&[u8]>, is_prefix: bool) -> bool {
    let ns = dom::node_ns(node);
    if name.is_none() {
        if ns.is_null() {
            return true;
        }
        return dom::ns_prefix(ns).is_none();
    }
    if ns.is_null() {
        return false;
    }
    let want = name.unwrap();
    let got = if is_prefix {
        dom::ns_prefix(ns)
    } else {
        dom::ns_href(ns)
    };
    got.as_deref() == Some(want)
}

/// `node_as_zval`: a new view for `node` inheriting this view's class and
/// namespace filter.
pub fn node_as_view(
    vm: &mut Vm,
    parent: &ZObj,
    node: *mut ffi::xmlNode,
    itertype: IterType,
    name: Option<&[u8]>,
    nsprefix: Option<&[u8]>,
    isprefix: bool,
) -> Zval {
    if node.is_null() {
        return Zval::Null;
    }
    let ce = parent.ce().clone();
    let doc = docref_of(parent);
    let o = vm.instantiate_raw(&ce);
    keep_if_dumping(&o);
    with(&o, |d| {
        d.node.set(node);
        *d.doc.borrow_mut() = doc;
        d.iter_type.set(itertype);
        d.iter_name.replace(name.map(|n| n.to_vec()));
        if let Some(p) = nsprefix
            && !p.is_empty()
        {
            d.iter_nsprefix.replace(Some(p.to_vec()));
            d.iter_isprefix.set(isprefix);
        }
    });
    Zval::Obj(o)
}

/// `php_sxe_get_first_node_non_destructive`.
pub fn first_node(vm: &mut Vm, o: &ZObj, node: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    if it == IterType::None {
        return node;
    }
    reset_iter_no_clear(vm, o, false)
}

pub fn iter_name(o: &ZObj) -> Option<Vec<u8>> {
    with(o, |d| d.iter_name.borrow().clone()).flatten()
}

pub fn iter_ns(o: &ZObj) -> (Option<Vec<u8>>, bool) {
    with(o, |d| {
        (d.iter_nsprefix.borrow().clone(), d.iter_isprefix.get())
    })
    .unwrap_or((None, false))
}

/// `php_sxe_iterator_fetch`.
pub fn iter_fetch(o: &ZObj, mut node: *mut ffi::xmlNode, _use_data: bool) -> *mut ffi::xmlNode {
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let name = iter_name(o);
    let (ns, is_prefix) = iter_ns(o);
    let nsr = ns.as_deref();
    match it {
        IterType::AttrList => {
            if let Some(n) = name.as_deref() {
                while !node.is_null() {
                    if dom::node_type(node) == dom::XML_ATTRIBUTE_NODE
                        && dom::node_name_bytes(node) == n
                        && match_ns(node, nsr, is_prefix)
                    {
                        break;
                    }
                    node = dom::node_next(node);
                }
            } else {
                while !node.is_null() {
                    if dom::node_type(node) == dom::XML_ATTRIBUTE_NODE
                        && match_ns(node, nsr, is_prefix)
                    {
                        break;
                    }
                    node = dom::node_next(node);
                }
            }
        }
        IterType::Element if name.is_some() => {
            let n = name.as_deref().unwrap();
            while !node.is_null() {
                if dom::node_type(node) == dom::XML_ELEMENT_NODE
                    && dom::node_name_bytes(node) == n
                    && match_ns(node, nsr, is_prefix)
                {
                    break;
                }
                node = dom::node_next(node);
            }
        }
        _ => {
            while !node.is_null() {
                if dom::node_type(node) == dom::XML_ELEMENT_NODE && match_ns(node, nsr, is_prefix) {
                    break;
                }
                node = dom::node_next(node);
            }
        }
    }
    node
}

/// `php_sxe_reset_iterator_no_clear_iter_data`.
pub fn reset_iter_no_clear(vm: &mut Vm, o: &ZObj, use_data: bool) -> *mut ffi::xmlNode {
    let node = node_of(o);
    if node.is_null() {
        return std::ptr::null_mut();
    }
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let start = if it == IterType::AttrList {
        // `node->properties` for an element, or the attribute itself
        if dom::node_type(node) == dom::XML_ATTRIBUTE_NODE {
            node
        } else {
            unsafe { ffi::php_dom_shim_node_properties(node) }
        }
    } else {
        dom::node_children(node)
    };
    let found = iter_fetch(o, start, false);
    if use_data {
        set_iter_data(vm, o, found);
    }
    found
}

/// The `node_as_zval(..., &sxe->iter.data, ...)` step shared by the iterator.
pub fn set_iter_data(vm: &mut Vm, o: &ZObj, node: *mut ffi::xmlNode) {
    let v = if node.is_null() {
        Zval::Undef
    } else {
        let (ns, is_prefix) = iter_ns(o);
        node_as_view(vm, o, node, IterType::None, None, ns.as_deref(), is_prefix)
    };
    with(o, |d| *d.iter_data.borrow_mut() = v);
}

/// The DOM-document class of a `SimpleXMLElement`'s document, for
/// `getDocNamespaces`' `include_xmlns_attributes` switch.
pub fn is_modern_doc(o: &ZObj) -> bool {
    docref_of(o).is_some_and(|d| d.modern.get())
}

/// `sxe_xmlNodeListGetString`: the sibling run's text, no element descent.
pub(crate) fn node_list_string(doc: *mut ffi::xmlDoc, list: *mut ffi::xmlNode) -> Vec<u8> {
    if list.is_null() {
        return Vec::new();
    }
    let p = unsafe { ffi::xmlNodeListGetString(doc, list, 1) };
    if p.is_null() {
        return Vec::new();
    }
    let out = dom::xmlbytes(p).unwrap_or_default();
    unsafe { ffi::php_dom_shim_xml_free(p as *mut _) };
    out
}

pub fn zstr_bytes(vm: &mut Vm, v: &Zval) -> Vec<u8> {
    dom::zstr_bytes(vm, v)
}

pub fn bstr(b: &[u8]) -> Zval {
    Zval::Str(ZStr::from_slice(b))
}

pub fn cstr(s: &[u8]) -> CStr8 {
    dom::cstr(s)
}

impl crate::object::NativeData for SxeData {
    // ext/simplexml/simplexml.c: sxe_get_gc returns only sxe->properties.
    fn gc_trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Some(a) = self.properties.borrow().as_ref() {
            for (_, v) in a.iter() {
                visit(&v);
            }
        }
    }

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        visit(&self.iter_data.borrow());
        if let Some(a) = self.properties.borrow().as_ref() {
            for (_, v) in a.iter() {
                visit(&v);
            }
        }
    }
}
