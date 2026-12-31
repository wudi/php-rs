//! ext/dom: the libxml2 tree layer and the `DOM*` / `Dom\*` class surface.
//!
//! All parsing, XPath, canonicalisation and serialisation is libxml2's; this
//! module ports php-src `ext/dom`'s behaviour (warnings, error codes, node
//! classes) on top of it.
//!
//! ## Ownership
//!
//! PHP keeps one `php_libxml_node_ptr` per `xmlNode` (reached through
//! `node->_private`) so two PHP wrappers for the same node are the *same*
//! object, and refcounts the `xmlDoc` separately (`php_libxml_ref_obj`). This
//! port keeps the same invariants with Rust types:
//!
//! * `DocRef` owns the `xmlDocPtr` and calls `xmlFreeDoc` in `Drop`. Every
//!   node wrapper holds an `Rc<DocRef>`, so a document outlives its wrappers —
//!   `$el->ownerDocument` stays valid after `unset($doc)`.
//! * `NodeData` holds a raw, non-owning `xmlNodePtr` plus that `Rc<DocRef>`.
//! * `node->_private` answers "which wrapper is this node?" (`cached_object`),
//!   exactly as in `php_libxml_node_ptr`. That is per-node, so a recycled
//!   address cannot alias the previous occupant. The cache is keyed by
//!   `xmlNodePtr` only while a wrapper lives: libxml2 recycles a freed node's
//!   address at once, so the entry has to go when the node is freed, not when
//!   the wrapper is. `php_dom_shim_set_deregister_hook` is the one hook every
//!   node free goes through (documents included, via `xmlFreeDoc`).
//!
//! Nodes removed from the tree are *not* freed individually (shortcut: only
//! `xmlFreeDoc` releases node storage, so a detached subtree leaks until the
//! document dies; upgrade if a long-running process edits large trees), so a
//! stale `xmlNodePtr` only arises where a wrapper outlives its document.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use crate::args::Arguments as CallArgs;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_int;
use std::rc::Rc;

use crate::heap_allocation::FixedHeader;
use crate::object::{WeakZObj, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};
use node::class_for_node_in_doc;

pub mod document;
#[cfg(feature = "ext-soap")]
pub(crate) mod encoding;
pub mod ffi;
mod html5;
pub mod libxml;
pub mod methods;
pub mod node;
pub mod nodelist;
pub mod registry;
pub mod serialize;
pub mod xpath;
pub mod xpath_callbacks;

pub use ffi::*;

/// `xmlElementType`
pub const XML_ELEMENT_NODE: c_int = 1;
pub const XML_ATTRIBUTE_NODE: c_int = 2;
pub const XML_TEXT_NODE: c_int = 3;
pub const XML_CDATA_SECTION_NODE: c_int = 4;
pub const XML_ENTITY_REF_NODE: c_int = 5;
pub const XML_ENTITY_NODE: c_int = 6;
pub const XML_PI_NODE: c_int = 7;
pub const XML_COMMENT_NODE: c_int = 8;
pub const XML_DOCUMENT_NODE: c_int = 9;
pub const XML_DOCUMENT_TYPE_NODE: c_int = 10;
pub const XML_DOCUMENT_FRAG_NODE: c_int = 11;
pub const XML_NOTATION_NODE: c_int = 12;
pub const XML_HTML_DOCUMENT_NODE: c_int = 13;
pub const XML_DTD_NODE: c_int = 14;
pub const XML_ELEMENT_DECL: c_int = 15;
pub const XML_ATTRIBUTE_DECL: c_int = 16;
pub const XML_ENTITY_DECL: c_int = 17;
pub const XML_NAMESPACE_DECL: c_int = 18;

// ---- document ownership ---------------------------------------------------------------------

const DOC_REF_REQUEST: usize = 104;

/// One document's `xmlDocPtr`. `xmlFreeDoc` runs from `Drop`, i.e. when the
/// last wrapper pointing into the document goes away
/// (`php_libxml_decrement_doc_ref_directly`).
pub struct DocRef {
    doc: Cell<*mut ffi::xmlDoc>,
    /// `php_libxml_ref_obj::doc_props` — the document's parsing/output switches
    pub props: RefCell<DocProps>,
    /// `php_libxml_ref_obj::class_type`: legacy `DOM*` or the modern `Dom\*`
    pub modern: Cell<bool>,
    /// `php_libxml_ref_obj::class_type` as the tri-state the
    /// `*_import_simplexml` lock checks: 0 = unset, 1 = legacy, 2 = modern.
    /// A document keeps whichever family first claimed it through an import.
    pub class_type: Cell<u8>,
    /// `dom_document_register_node_class()`: base class lname -> class name
    pub classmap: RefCell<Vec<(Vec<u8>, Vec<u8>)>>,
    /// `cache_tag.modification_nr`, bumped by every tree change
    pub modification_nr: Cell<u64>,
    /// `php_libxml_ref_obj::quirks_mode`: only CSS selectors observe it
    pub quirks: Cell<bool>,
    /// the modern document's cached `$implementation` object
    pub implementation: RefCell<Option<crate::object::ZObj>>,
    _allocation: FixedHeader<DOC_REF_REQUEST>,
}

impl DocRef {
    pub fn new(doc: *mut ffi::xmlDoc, modern: bool) -> Rc<DocRef> {
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        Rc::new(DocRef {
            doc: Cell::new(doc),
            props: RefCell::new(DocProps::default()),
            modern: Cell::new(modern),
            class_type: Cell::new(if modern { 2 } else { 0 }),
            classmap: RefCell::new(Vec::new()),
            modification_nr: Cell::new(1),
            quirks: Cell::new(false),
            implementation: RefCell::new(None),
            _allocation: allocation,
        })
    }
    pub fn ptr(&self) -> *mut ffi::xmlDoc {
        self.doc.get()
    }
    pub fn bump(&self) {
        self.modification_nr.set(self.modification_nr.get() + 1);
    }
    /// `php_libxml_node_object->document->ptr = NULL`: the document now belongs
    /// to someone else (libxslt, after `importStylesheet()`), so this reference
    /// must not free it.
    pub fn detach(&self) {
        self.doc.set(std::ptr::null_mut());
    }
}

impl Drop for DocRef {
    fn drop(&mut self) {
        let d = self.doc.get();
        if !d.is_null() {
            unsafe { ffi::xmlFreeDoc(d) };
            self.doc.set(std::ptr::null_mut());
        }
    }
}

/// `libxml_doc_props` (ext/dom/php_dom.h): the document-level switches.
#[derive(Clone)]
pub struct DocProps {
    pub formatoutput: bool,
    pub validateonparse: bool,
    pub resolveexternals: bool,
    pub preservewhitespace: bool,
    pub substituteentities: bool,
    pub stricterror: bool,
    pub recover: bool,
}

impl Default for DocProps {
    fn default() -> Self {
        DocProps {
            formatoutput: false,
            validateonparse: false,
            resolveexternals: false,
            preservewhitespace: true,
            substituteentities: false,
            stricterror: true,
            recover: false,
        }
    }
}

// ---- node wrapper ---------------------------------------------------------------------------

const NODE_DATA_REQUEST: usize = 72;

/// A PHP node wrapper's native state (`dom_object`).
pub struct NodeData {
    /// the wrapped node; `null` for an uninitialised object
    pub node: Cell<*mut ffi::xmlNode>,
    pub doc: Rc<DocRef>,
    /// which `dom_prop_handlers` table the object answers from
    pub kind: NodeKind,
    class_list: Option<Zval>,
    children_list: Option<Zval>,
    pub(super) namespace_owner: Option<Zval>,
    _allocation: FixedHeader<NODE_DATA_REQUEST>,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    // Keep the existing model requests for the Rust-owned payloads. Only
    // the accounting lease is new; libxml independently owns its C bytes.
    assert!(size_of::<DocRef>() + 2 * size_of::<usize>() == DOC_REF_REQUEST + size_of::<u64>());
    assert!(size_of::<NodeData>() == NODE_DATA_REQUEST + size_of::<u64>());
};

impl NodeData {
    fn boxed(
        node: ffi::xmlNodePtr,
        doc: Rc<DocRef>,
        kind: NodeKind,
        namespace_owner: Option<Zval>,
    ) -> Box<Self> {
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        Box::new(Self {
            node: Cell::new(node),
            doc,
            kind,
            class_list: None,
            children_list: None,
            namespace_owner,
            _allocation: allocation,
        })
    }

    fn set_doc(&mut self, doc: Rc<DocRef>) {
        for list in [&self.class_list, &self.children_list]
            .into_iter()
            .flatten()
        {
            if let Zval::Obj(list) = list {
                nodelist::list_data(list, |data| data.doc = doc.clone());
            }
        }
        self.doc = doc;
    }
}

impl Drop for NodeData {
    fn drop(&mut self) {
        let n = self.node.get();
        if !n.is_null() && self.kind == NodeKind::Legacy(LegacyKind::NamespaceNode) {
            forget_object(n);
            unsafe { ffi::php_dom_shim_free_fake_ns_decl(n) };
            return;
        }
        if n.is_null() {
            return;
        }
        unsafe {
            if !ffi::php_dom_shim_node_doc(n).is_null() {
                // `php_libxml_node_free_resource`: a node still attached to its
                // tree belongs to the document; a detached one is owned by this
                // wrapper and dies with it. Documents free their tree in
                // `DocRef::drop`.
                let kind = ffi::php_dom_shim_node_type(n);
                if ffi::php_dom_shim_node_parent(n).is_null()
                    && kind != XML_DOCUMENT_NODE
                    && kind != XML_HTML_DOCUMENT_NODE
                {
                    free_detached(n, kind);
                } else {
                    forget_object(n);
                }
                return;
            }
            if ffi::php_dom_shim_is_predefined_entity(n) != 0 {
                // libxml owns predefined declarations even without a document.
                forget_object(n);
                return;
            }
            if ffi::php_dom_shim_node_parent(n).is_null() {
                free_detached(n, ffi::php_dom_shim_node_type(n));
            } else {
                forget_object(n);
            }
        }
    }
}

/// The last wrapper of an unlinked node owns its subtree; a child that another
/// wrapper still points at is unlinked instead of freed.
unsafe fn free_detached(n: *mut ffi::xmlNode, kind: c_int) {
    unsafe {
        // Entity reference children point to shared declarations, including
        // libxml's static predefined entities.
        if kind != XML_ENTITY_REF_NODE {
            free_node_list(ffi::php_dom_shim_node_children(n));
        }
        if kind == XML_ELEMENT_NODE {
            free_node_list(ffi::php_dom_shim_node_properties(n));
        }
        forget_object(n);
        free_node(n, kind);
    }
}

/// `php_libxml_node_free_list`: a child with a live wrapper is unlinked
/// instead of freed, and its namespaces are re-declared on itself.
unsafe fn free_node_list(mut cur: *mut ffi::xmlNode) {
    while !cur.is_null() {
        unsafe {
            let next = ffi::php_dom_shim_node_next(cur);
            if let Some(wrapper) = cached_object(cur) {
                ffi::xmlUnlinkNode(cur);
                // Only legacy documents need the declarations on the node
                // itself; modern bindings live on the namespace mapper.
                if ffi::php_dom_shim_node_type(cur) == XML_ELEMENT_NODE
                    && !wrapper
                        .native(|d: &mut NodeData| d.doc.modern.get())
                        .unwrap_or(false)
                {
                    let doc = ffi::php_dom_shim_node_doc(cur);
                    if doc.is_null() {
                        ffi::php_dom_shim_reconcile_docless(cur);
                    } else {
                        ffi::xmlReconciliateNs(doc, cur);
                    }
                }
            } else {
                match ffi::php_dom_shim_node_type(cur) {
                    // Entity reference children belong to the shared declaration.
                    XML_ENTITY_REF_NODE | XML_NOTATION_NODE => {}
                    // `php_libxml_unlink_entity_decl` must run before
                    // `xmlUnlinkNode` clears `entity->parent`; otherwise the
                    // DTD hash still holds the pointer and `xmlFreeDtd`
                    // double-frees it.
                    XML_ENTITY_DECL => {
                        ffi::php_dom_shim_unlink_entity_decl(cur.cast());
                    }
                    XML_ATTRIBUTE_NODE
                    | XML_ATTRIBUTE_DECL
                    | XML_DTD_NODE
                    | XML_DOCUMENT_TYPE_NODE
                    | XML_NAMESPACE_DECL
                    | XML_TEXT_NODE => free_node_list(ffi::php_dom_shim_node_children(cur)),
                    _ => {
                        free_node_list(ffi::php_dom_shim_node_children(cur));
                        free_node_list(ffi::php_dom_shim_node_properties(cur));
                    }
                }
                forget_object(cur);
                ffi::xmlUnlinkNode(cur);
                free_node(cur, ffi::php_dom_shim_node_type(cur));
            }
            cur = next;
        }
    }
}

/// `php_libxml_node_free`: release one already-unlinked node.
unsafe fn free_node(n: *mut ffi::xmlNode, kind: c_int) {
    unsafe {
        match kind {
            XML_ATTRIBUTE_NODE => ffi::xmlFreeProp(n as ffi::xmlAttrPtr),
            XML_ENTITY_DECL => {
                // Predefined declarations belong to libxml itself.
                if ffi::php_dom_shim_is_predefined_entity(n) == 0 {
                    ffi::php_dom_shim_free_entity(n);
                }
            }
            // Owned by the DTD's declaration hash tables.
            XML_ELEMENT_DECL | XML_ATTRIBUTE_DECL => {}
            // The declarations must outlive the element for wrapper safety.
            XML_ELEMENT_NODE => {
                ffi::php_dom_shim_retain_node_namespaces(n);
                ffi::xmlFreeNode(n);
            }
            XML_DTD_NODE => {
                ffi::php_dom_shim_dtd_unlink_entities(n.cast());
                ffi::xmlFreeDtd(n.cast());
            }
            XML_NOTATION_NODE => ffi::php_dom_shim_free_notation(n),
            _ => ffi::xmlFreeNode(n),
        }
    }
}

/// The node class family a wrapper answers properties from; the C
/// `prop_handler` chain selects these per registered class.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    /// uninitialised (`new DOMNode` throws; `new DOMDocument` does not)
    Unset,
    Legacy(LegacyKind),
    Modern(ModernKind),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LegacyKind {
    Node,
    Document,
    Element,
    Attr,
    Text,
    Cdata,
    Comment,
    CharacterData,
    DocumentFragment,
    DocumentType,
    Entity,
    EntityRef,
    Notation,
    PI,
    NamespaceNode,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ModernKind {
    Node,
    Document,
    XMLDocument,
    HTMLDocument,
    Element,
    Attr,
    Text,
    Cdata,
    Comment,
    CharacterData,
    DocumentFragment,
    DocumentType,
    Entity,
    EntityRef,
    Notation,
    PI,
}

impl NodeKind {
    pub fn is_modern(self) -> bool {
        matches!(self, NodeKind::Modern(_))
    }
    pub fn is_unset(self) -> bool {
        matches!(self, NodeKind::Unset)
    }
}

// ---- the node -> object cache ---------------------------------------------------------------

thread_local! {
    /// `xmlNodePtr -> live wrapper`. PHP reaches the same map through
    /// `node->_private`; `_private` here holds the wrapper's `Rc` address, so
    /// the map only has to translate that back to the object. A node that is
    /// freed is purged by `forget_freed_node`, which libxml2 calls before the
    /// freed memory is reusable.
    static OBJECT_CACHE: RefCell<HashMap<usize, WeakZObj>> =
        RefCell::new(HashMap::new());
}

/// The live wrapper for `node`, if there is one.
pub(crate) fn cached_object(node: *mut ffi::xmlNode) -> Option<ZObj> {
    if node.is_null() {
        return None;
    }
    let owner = unsafe { ffi::php_dom_shim_node_private(node) } as usize;
    if owner == 0 {
        return None;
    }
    OBJECT_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let w = c.get(&(node as usize))?;
        // a node reused after its free never carries the old owner address
        if w.as_ptr() as usize != owner {
            c.remove(&(node as usize));
            return None;
        }
        match w.upgrade() {
            Some(o) => Some(ZObj::from_rc(o)),
            None => {
                c.remove(&(node as usize));
                None
            }
        }
    })
}

pub(crate) fn remember_object(node: *mut ffi::xmlNode, o: &ZObj) {
    if node.is_null() {
        return;
    }
    let owner = o.as_ptr() as usize;
    unsafe { ffi::php_dom_shim_node_set_private(node, owner as *mut std::os::raw::c_void) };
    OBJECT_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let old_capacity = c.capacity();
        c.insert(node as usize, o.downgrade());
        // Scan when the table grows. A live XPath result can keep every
        // wrapper alive, so scanning on every insertion is quadratic.
        if c.len() >= 8192 && c.capacity() > old_capacity {
            c.retain(|_, w| w.strong_count() > 0);
        }
    });
}

/// Forget a node's wrapper (a document swap or an unlinked namespace node).
pub(crate) fn forget_object(node: *mut ffi::xmlNode) {
    if node.is_null() {
        return;
    }
    unsafe { ffi::php_dom_shim_node_set_private(node, std::ptr::null_mut()) };
    OBJECT_CACHE.with(|c| c.borrow_mut().remove(&(node as usize)));
}

fn invalidate_node_wrapper(node: *mut ffi::xmlNode) {
    if let Some(o) = cached_object(node) {
        o.native(|d: &mut NodeData| {
            d.node.set(std::ptr::null_mut());
            for list in [&d.class_list, &d.children_list].into_iter().flatten() {
                if let Zval::Obj(list) = list {
                    nodelist::list_data(list, |data| data.base.set(std::ptr::null_mut()));
                }
            }
        });
        forget_object(node);
    }
}

/// Keep the PHP-visible children alive before libxml replaces or frees an
/// attribute value. Entity reference children belong to the shared DTD.
unsafe extern "C" fn preserve_attribute_children(attr: ffi::xmlAttrPtr) {
    if attr.is_null() || node_type(attr.cast()) != XML_ATTRIBUTE_NODE {
        return;
    }
    let mut child = node_children(attr.cast());
    while !child.is_null() {
        let next = node_next(child);
        if cached_object(child).is_some() {
            unsafe { ffi::xmlUnlinkNode(child) };
        }
        child = next;
    }
}

/// `xmlDeregisterNodeDefault`: the node is about to be freed, so nothing may
/// answer for its address afterwards. libxml2 clears `_private` itself, but
/// the map entry must go now — before the allocator hands the block out again.
unsafe extern "C" fn forget_freed_node(node: *mut ffi::xmlNode) {
    if node.is_null() {
        return;
    }
    OBJECT_CACHE.with(|c| {
        // the map is thread-local; a node freed on another thread is absent
        if let Ok(mut c) = c.try_borrow_mut() {
            c.remove(&(node as usize));
        }
    });
    // `php_dom_libxml_private_data_ns_hook`: a template's detached content
    // dies with the template element. The borrow must be released first,
    // because freeing the fragment re-enters this hook for its children.
    let content = TEMPLATE_FRAGMENTS.with(|m| {
        m.try_borrow_mut()
            .ok()
            .and_then(|mut m| m.remove(&(node as usize)))
    });
    if let Some(content) = content {
        unsafe { ffi::xmlFreeNode(content) };
    }
}

// ---- helpers --------------------------------------------------------------------------------

/// A `*const xmlChar` that may be NULL, as a byte vector.
pub fn xmlbytes(p: *const ffi::xmlChar) -> Option<Vec<u8>> {
    if p.is_null() {
        return None;
    }
    Some(unsafe { CStr::from_ptr(p as *const _) }.to_bytes().to_vec())
}

/// A NUL-terminated libxml2 name/content argument.
///
/// `as_ptr()` yields `*const u8` (libxml2's `xmlChar`), so call sites do not
/// need a cast. An embedded NUL truncates, as PHP's `ZSTR_VAL` does for these
/// arguments.
pub struct CStr8(CString);

impl CStr8 {
    pub fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr().cast::<u8>()
    }
}

pub fn cstr(s: &[u8]) -> CStr8 {
    CStr8(CString::new(crate::zval::prefix_nul(s)).unwrap_or_default())
}

pub(crate) fn node_type(n: *const ffi::xmlNode) -> c_int {
    if n.is_null() {
        0
    } else {
        unsafe { ffi::php_dom_shim_node_type(n) }
    }
}

pub(crate) fn node_parent(n: *const ffi::xmlNode) -> *mut ffi::xmlNode {
    unsafe { ffi::php_dom_shim_node_parent(n) }
}

pub(crate) fn node_children(n: *const ffi::xmlNode) -> *mut ffi::xmlNode {
    unsafe { ffi::php_dom_shim_node_children(n) }
}

pub(crate) fn node_last(n: *const ffi::xmlNode) -> *mut ffi::xmlNode {
    unsafe { ffi::php_dom_shim_node_last(n) }
}

pub(crate) fn node_next(n: *const ffi::xmlNode) -> *mut ffi::xmlNode {
    unsafe { ffi::php_dom_shim_node_next(n) }
}

/// `dom_entity_reference_fetch_and_sync_declaration`: entity references borrow
/// the DTD's declaration, so it is re-resolved on every read and the node's
/// children/children last/content are refreshed from it.
pub(crate) fn sync_entity_ref(n: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    if node_type(n) != XML_ENTITY_REF_NODE {
        return n;
    }
    unsafe { ffi::php_dom_shim_sync_entity_ref(n) }
}

/// Advance in document order without leaving the subtree or following entity
/// references into the shared DTD.
pub(super) fn next_in_tree_order(
    mut current: ffi::xmlNodePtr,
    base: *const ffi::xmlNode,
) -> ffi::xmlNodePtr {
    if node_type(current) == XML_ELEMENT_NODE {
        let child = node_children(current);
        if !child.is_null() {
            return child;
        }
    }
    while !current.is_null() && current.cast_const() != base {
        let sibling = node_next(current);
        if !sibling.is_null() {
            return sibling;
        }
        current = node_parent(current);
    }
    std::ptr::null_mut()
}

pub(crate) fn node_prev(n: *const ffi::xmlNode) -> *mut ffi::xmlNode {
    unsafe { ffi::php_dom_shim_node_prev(n) }
}

pub(crate) fn node_name_bytes(n: *const ffi::xmlNode) -> Vec<u8> {
    unsafe { xmlbytes(ffi::php_dom_shim_node_name(n)) }.unwrap_or_default()
}

/// `node->ns->prefix`
pub(crate) fn ns_prefix(n: *mut ffi::xmlNs) -> Option<Vec<u8>> {
    if n.is_null() {
        return None;
    }
    unsafe { xmlbytes(ffi::php_dom_shim_ns_prefix(n)) }
}

/// `node->ns->href`
pub(crate) fn ns_href(n: *mut ffi::xmlNs) -> Option<Vec<u8>> {
    if n.is_null() {
        return None;
    }
    unsafe { xmlbytes(ffi::php_dom_shim_ns_href(n)) }
}

/// Compare the live URI before unlinking any attributes. Only the XMLNS
/// namespace identifies declarations, even on attributes with a prefix.
fn is_xmlns_namespace(ns: ffi::xmlNsPtr) -> bool {
    // The shim accepts a null namespace. A non-null href belongs to the
    // namespace and remains valid throughout this comparison.
    let href = unsafe { ffi::php_dom_shim_ns_href(ns) };
    !href.is_null() && unsafe { CStr::from_ptr(href.cast()) } == c"http://www.w3.org/2000/xmlns/"
}

pub(crate) fn node_ns(n: *const ffi::xmlNode) -> *mut ffi::xmlNs {
    unsafe { ffi::php_dom_shim_node_ns(n) }
}

/// The namespace href of an element or attribute's `ns`.
pub fn node_ns_href(n: *const ffi::xmlNode) -> Option<Vec<u8>> {
    ns_href(node_ns(n))
}

/// The prefix a node's `ns` carries.
pub fn node_prefix(n: *const ffi::xmlNode) -> Option<Vec<u8>> {
    ns_prefix(node_ns(n))
}

thread_local! {
    /// `php_dom_private_data.template_fragments`: an HTML `<template>`'s
    /// children live in a detached fragment so the tree never sees them.
    /// Keyed by the template element; entries are removed by the libxml free
    /// hook, which is the one path every freed node goes through.
    static TEMPLATE_FRAGMENTS: RefCell<HashMap<usize, *mut ffi::xmlNode>> =
        RefCell::new(HashMap::new());
}

/// `php_dom_ns_is_fast(node, php_dom_ns_is_html_magic_token) &&
/// xmlStrEqual(node->name, "template")`.
pub(crate) fn is_html_template(n: *const ffi::xmlNode) -> bool {
    node_type(n) == XML_ELEMENT_NODE
        && unsafe { ffi::php_dom_shim_ns_is_html(n) } != 0
        && node_name_bytes(n) == b"template"
}

/// `php_dom_retrieve_templated_content`: the detached content fragment.
pub fn templated_content(n: *const ffi::xmlNode) -> *mut ffi::xmlNode {
    TEMPLATE_FRAGMENTS.with(|m| {
        m.borrow()
            .get(&(n as usize))
            .copied()
            .unwrap_or(std::ptr::null_mut())
    })
}

/// `php_dom_ensure_templated_content`.
pub(crate) fn ensure_templated_content(n: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    let existing = templated_content(n);
    if !existing.is_null() {
        return existing;
    }
    let fragment = unsafe { ffi::xmlNewDocFragment(ffi::php_dom_shim_node_doc(n)) };
    if fragment.is_null() {
        return fragment;
    }
    unsafe { ffi::php_dom_shim_node_set_parent(fragment, n) };
    TEMPLATE_FRAGMENTS.with(|m| m.borrow_mut().insert(n as usize, fragment));
    fragment
}

/// The children serialized for a template element, or null when it has no
/// content fragment. Direct children are *not* a fallback: php-src's HTML
/// walker overwrites `node->children` with the retrieved fragment.
pub fn templated_children(n: *const ffi::xmlNode) -> *mut ffi::xmlNode {
    let content = templated_content(n);
    if content.is_null() {
        content
    } else {
        node_children(content)
    }
}

/// `php_dom_is_node_connected`: is the node inside a document?
pub fn is_connected(n: *const ffi::xmlNode) -> bool {
    let mut cur = n;
    while !cur.is_null() {
        let t = node_type(cur);
        if t == XML_DOCUMENT_NODE || t == XML_HTML_DOCUMENT_NODE {
            return true;
        }
        cur = node_parent(cur);
    }
    false
}

/// `dom_node_get_node_name_attribute_or_element`.
pub fn qualified_name(n: *const ffi::xmlNode, uppercase: bool) -> Vec<u8> {
    let mut name = node_name_bytes(n);
    if let Some(p) = node_prefix(n)
        && !p.is_empty()
    {
        let mut q = p;
        q.push(b':');
        q.extend_from_slice(&name);
        name = q;
    }
    if uppercase {
        name.make_ascii_uppercase();
    }
    name
}

/// `dom_objects_free_storage` / `php_dom_obj_from_obj`: is this a dom node?
pub fn is_dom_node(o: &ZObj) -> bool {
    o.native(|d: &mut NodeData| d.kind).is_some()
}

pub fn node_of(o: &ZObj) -> Option<*mut ffi::xmlNode> {
    o.native(|d: &mut NodeData| d.node.get())
        .filter(|p| !p.is_null())
}

pub fn docref_of(o: &ZObj) -> Option<Rc<DocRef>> {
    o.native(|d: &mut NodeData| d.doc.clone())
}

/// Visit owned tree nodes, including attributes and their value nodes.
fn walk_owned_subtree(root: ffi::xmlNodePtr, mut visit: impl FnMut(ffi::xmlNodePtr)) {
    if root.is_null() {
        return;
    }
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        visit(node);
        let kind = node_type(node);
        if matches!(
            kind,
            XML_ELEMENT_NODE | XML_ATTRIBUTE_NODE | XML_DOCUMENT_FRAG_NODE
        ) {
            let mut child = node_children(node);
            while !child.is_null() {
                pending.push(child);
                child = node_next(child);
            }
        }
        if kind == XML_ELEMENT_NODE {
            let mut attribute = unsafe { ffi::php_dom_shim_node_properties(node) };
            while !attribute.is_null() {
                pending.push(attribute);
                attribute = node_next(attribute);
            }
        }
    }
}

/// Give wrappers on a previously documentless subtree a document reference.
pub fn adopt_docref(node: ffi::xmlNodePtr, doc: &Rc<DocRef>) {
    walk_owned_subtree(node, |node| {
        if let Some(object) = cached_object(node)
            && docref_of(&object).is_some_and(|current| current.ptr().is_null())
        {
            object.native(|data: &mut NodeData| data.set_doc(doc.clone()));
        }
    });
}

fn transfer_docref(root: ffi::xmlNodePtr, source: &Rc<DocRef>, target: &Rc<DocRef>) {
    walk_owned_subtree(root, |node| {
        unsafe {
            ffi::php_dom_shim_fix_adopted_node(
                source.ptr(),
                target.ptr(),
                node,
                target.modern.get().into(),
            );
        }
        if let Some(object) = cached_object(node) {
            object.native(|data: &mut NodeData| data.set_doc(target.clone()));
        }
    });
}

pub fn kind_of(o: &ZObj) -> NodeKind {
    o.native(|d: &mut NodeData| d.kind)
        .unwrap_or(NodeKind::Unset)
}

/// `php_dom_follow_spec_intern`: the object's document uses the modern spec.
pub fn follows_spec(o: &ZObj) -> bool {
    docref_of(o).is_some_and(|d| d.modern.get())
}

/// The `xmlDocPtr` behind any wrapper (the node's own document).
pub fn doc_of(o: &ZObj) -> *mut ffi::xmlDoc {
    docref_of(o)
        .map(|d| d.ptr())
        .unwrap_or(std::ptr::null_mut())
}

/// Strings for a libxml2 argument: a string value keeps its bytes, everything
/// else goes through the engine's silent conversion (the ZPP `p`/`s` path).
pub fn zstr_bytes(vm: &crate::vm::Vm, v: &Zval) -> Vec<u8> {
    match v.deref() {
        Zval::Str(s) => s.as_bytes().to_vec(),
        Zval::Null | Zval::Undef => Vec::new(),
        other => vm.zval_to_bytes_silent(&other),
    }
}

/// ZPP string conversion for a write: an object goes through `__toString`, and
/// a throwing `__toString` aborts the write instead of applying a partial one.
fn zstr_bytes_try(vm: &mut Vm, v: &Zval) -> Option<Vec<u8>> {
    match v.deref() {
        Zval::Obj(_) => vm.to_zstr(v).map(|s| s.as_bytes().to_vec()),
        _ => Some(zstr_bytes(vm, v)),
    }
}

pub fn bstr(b: &[u8]) -> Zval {
    Zval::Str(ZStr::from_slice(b))
}

pub fn opt_bstr(b: Option<Vec<u8>>) -> Zval {
    match b {
        Some(v) => Zval::Str(ZStr::from_slice(&v)),
        None => Zval::Null,
    }
}

// ---- shared method helpers used from several modules ------------------------------------------

/// `DOMNode::cloneNode(bool $deep)`.
pub(crate) fn clone_node_value(vm: &mut Vm, o: &ZObj, n: *mut ffi::xmlNode, deep: bool) -> Zval {
    let Some(doc) = docref_of(o) else {
        return Zval::Bool(false);
    };
    let t = node_type(n);
    if matches!(t, XML_ELEMENT_DECL | XML_ATTRIBUTE_DECL | XML_ENTITY_DECL) {
        node::throw_dom_err(vm, node::DomErr::InvalidState, true);
        return Zval::Null;
    }
    let is_doc = t == XML_DOCUMENT_NODE || t == XML_HTML_DOCUMENT_NODE;
    let cloned: *mut ffi::xmlNode = if is_doc {
        if deep {
            copy_document(n.cast(), doc.modern.get()).cast()
        } else {
            // `xmlCopyDoc(doc, 0)` keeps the version, encoding and URL of a shallow clone
            unsafe { ffi::xmlCopyDoc(n.cast(), 0) }.cast()
        }
    } else if t == XML_DTD_NODE {
        // `dom_clone_node`: a DTD copy is not a normal tree copy
        let dtd = unsafe { ffi::xmlCopyDtd(n.cast()) };
        if !dtd.is_null() {
            unsafe { ffi::xmlSetTreeDoc(dtd.cast(), doc.ptr()) };
        }
        dtd.cast()
    } else if doc.modern.get() && !doc.ptr().is_null() {
        copy_modern_node(n, doc.ptr(), deep)
    } else {
        // `dom_clone_node`: a shallow element clone still keeps its attributes
        let extended = if deep || t != XML_ELEMENT_NODE {
            deep as i32
        } else {
            2
        };
        unsafe { ffi::xmlDocCopyNode(n, doc.ptr(), extended) }
    };
    if cloned.is_null() {
        return Zval::Bool(false);
    }
    let newdoc = if is_doc {
        let d = DocRef::new(cloned as *mut ffi::xmlDoc, doc.modern.get());
        // `dom_copy_document_ref`: the clone keeps the document's switches
        *d.props.borrow_mut() = doc.props.borrow().clone();
        *d.classmap.borrow_mut() = doc.classmap.borrow().clone();
        d
    } else {
        doc.clone()
    };
    let Some((kind, ce)) = class_for_node_in_doc(vm, cloned, &newdoc) else {
        return Zval::Bool(false);
    };
    match node::wrap_node(vm, cloned, newdoc, kind, &ce) {
        Some(c) => Zval::Obj(c),
        None => Zval::Bool(false),
    }
}

pub(super) fn copy_document(source: ffi::xmlDocPtr, modern: bool) -> ffi::xmlDocPtr {
    let copy = unsafe { ffi::xmlCopyDoc(source, if modern { 0 } else { 1 }) };
    if !modern || copy.is_null() {
        return copy;
    }
    // `dom_clone_helper`: libxml2's recursive copy cannot resolve the modern
    // document-owned namespaces and reconciles the HTML root into a
    // `default` prefix, so the tree is cloned node by node instead.
    let dtd = unsafe { ffi::php_dom_shim_doc_int_subset(source) };
    if !dtd.is_null() {
        let cloned = unsafe { ffi::xmlCopyDtd(dtd) };
        if cloned.is_null() {
            unsafe { ffi::xmlFreeDoc(copy) };
            return std::ptr::null_mut();
        }
        unsafe {
            ffi::xmlSetTreeDoc(cloned.cast(), copy);
            ffi::php_dom_shim_doc_attach_dtd(copy, cloned);
        }
    }
    let mut child = node_children(source.cast());
    while !child.is_null() {
        if node_type(child) != XML_DTD_NODE {
            let cloned = copy_modern_node(child, copy, true);
            if !cloned.is_null() {
                unsafe {
                    ffi::php_dom_shim_pre_insert(copy.cast(), cloned, std::ptr::null_mut(), 1)
                };
            }
        }
        child = node_next(child);
    }
    copy
}

/// Copy the tree without letting libxml reconcile conflicting prefixes.
fn copy_modern_node(source: ffi::xmlNodePtr, doc: ffi::xmlDocPtr, deep: bool) -> ffi::xmlNodePtr {
    let root = copy_modern_node_shallow(source, doc);
    if root.is_null() || !deep {
        return root;
    }
    let mut pending = vec![(source, root)];
    while let Some((source, target)) = pending.pop() {
        if !matches!(node_type(source), XML_ELEMENT_NODE | XML_DOCUMENT_FRAG_NODE) {
            continue;
        }
        let mut child = node_children(source);
        while !child.is_null() {
            let copy = copy_modern_node_shallow(child, doc);
            if copy.is_null() {
                unsafe { ffi::xmlFreeNode(root) };
                return copy;
            }
            unsafe { ffi::php_dom_shim_pre_insert(target, copy, std::ptr::null_mut(), 1) };
            pending.push((child, copy));
            child = node_next(child);
        }
    }
    root
}

fn copy_modern_node_shallow(source: ffi::xmlNodePtr, doc: ffi::xmlDocPtr) -> ffi::xmlNodePtr {
    let kind = node_type(source);
    let container = matches!(kind, XML_ELEMENT_NODE | XML_DOCUMENT_FRAG_NODE);
    let copy = unsafe { ffi::xmlDocCopyNode(source, doc, i32::from(!container)) };
    if copy.is_null() {
        return copy;
    }
    if matches!(kind, XML_ELEMENT_NODE | XML_ATTRIBUTE_NODE) {
        copy_modern_namespace(source, copy, doc);
    }
    if kind != XML_ELEMENT_NODE {
        return copy;
    }
    let mut ns = unsafe { ffi::php_dom_shim_node_ns_def(source) };
    while !ns.is_null() {
        if unsafe { ffi::php_dom_shim_ns_is_implicit(ns) } != 0 {
            ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
            continue;
        }
        let prefix = ns_prefix(ns);
        let (local, prefix) = match prefix.as_deref() {
            Some(local) => (cstr(local), Some("xmlns")),
            None => (cstr(b"xmlns"), None),
        };
        let xmlns = html5::document_namespace(doc, "http://www.w3.org/2000/xmlns/", prefix);
        let value = cstr(&ns_href(ns).unwrap_or_default());
        if xmlns.is_null()
            || unsafe { ffi::xmlNewNsProp(copy, xmlns, local.as_ptr(), value.as_ptr()) }.is_null()
        {
            unsafe { ffi::xmlFreeNode(copy) };
            return std::ptr::null_mut();
        }
        ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
    }
    let mut attr = unsafe { ffi::php_dom_shim_node_properties(source) };
    while !attr.is_null() {
        let cloned = copy_modern_node_shallow(attr, doc);
        if cloned.is_null() {
            unsafe { ffi::xmlFreeNode(copy) };
            return cloned;
        }
        unsafe { ffi::xmlAddChild(copy, cloned) };
        attr = node_next(attr);
    }
    copy
}

fn copy_modern_namespace(source: ffi::xmlNodePtr, copy: ffi::xmlNodePtr, doc: ffi::xmlDocPtr) {
    let ns = node_ns_href(source).map_or(std::ptr::null_mut(), |uri| {
        let prefix = node_prefix(source);
        let prefix = prefix.as_deref().map(String::from_utf8_lossy);
        html5::document_namespace(doc, &String::from_utf8_lossy(&uri), prefix.as_deref())
    });
    if node_type(source) == XML_ATTRIBUTE_NODE {
        unsafe { ffi::php_dom_shim_attr_set_ns(copy.cast(), ns) };
    } else {
        unsafe { ffi::php_dom_shim_node_set_ns(copy, ns) };
    }
}

/// `DOMDocument::saveHTML()`'s shared body (also used by `saveHTMLFile`).
pub fn save_html_value(vm: &mut Vm, o: &ZObj, node: Option<*mut ffi::xmlNode>) -> Zval {
    let Some(doc) = docref_of(o) else {
        return Zval::Bool(false);
    };
    let docp = doc.ptr();
    if docp.is_null() {
        return Zval::Bool(false);
    }
    if doc.modern.get() {
        return Zval::from(html5::serialize::save(docp, node.unwrap_or(docp.cast())));
    }
    let props = doc.props.borrow().clone();
    let _ = vm;
    match serialize::save_html(docp, &props, node) {
        Some(b) => Zval::Str(ZStr::from_slice(&b)),
        None => Zval::Bool(false),
    }
}

/// `dom_write_property` for the properties with a `write_func`.
pub fn write_dom_property(vm: &mut Vm, o: &ZObj, h: node::Handler, v: &Zval) {
    let Some(nodep) = node_of(o) else {
        // a wrapper without a node: the read side and every write handler throw
        node::throw_err(vm, o, node::DomErr::InvalidState);
        return;
    };
    use node::Handler::*;
    match h {
        // `dom_modern_element_substituted_node_value_write`: the value is
        // parsed like `$nodeValue` but entity references are substituted
        SubstitutedNodeValue => {
            let Some(bytes) = zstr_bytes_try(vm, v) else {
                return;
            };
            clear_node_children(nodep);
            set_node_content_len(nodep, &bytes);
            if let Some(doc) = docref_of(o) {
                doc.bump();
            }
        }
        NodeValue | Value => {
            let Some(bytes) = zstr_bytes_try(vm, v) else {
                return;
            };
            match node_type(nodep) {
                XML_ATTRIBUTE_NODE if follows_spec(o) => replace_node_children(nodep, &bytes),
                XML_ATTRIBUTE_NODE | XML_ELEMENT_NODE => {
                    clear_node_children(nodep);
                    set_node_content_len(nodep, &bytes);
                }
                XML_TEXT_NODE | XML_CDATA_SECTION_NODE | XML_COMMENT_NODE | XML_PI_NODE => {
                    set_node_content_len(nodep, &bytes);
                }
                _ => {}
            }
            if let Some(doc) = docref_of(o) {
                doc.bump();
            }
        }
        Data => {
            let Some(bytes) = zstr_bytes_try(vm, v) else {
                return;
            };
            set_node_content_len(nodep, &bytes);
            if let Some(doc) = docref_of(o) {
                doc.bump();
            }
        }
        TextContent => {
            let Some(bytes) = zstr_bytes_try(vm, v) else {
                return;
            };
            match node_type(nodep) {
                XML_DOCUMENT_FRAG_NODE | XML_ELEMENT_NODE | XML_ATTRIBUTE_NODE => {
                    replace_node_children(nodep, &bytes);
                }
                XML_TEXT_NODE | XML_CDATA_SECTION_NODE | XML_COMMENT_NODE | XML_PI_NODE => {
                    let c = cstr(&bytes);
                    unsafe { ffi::xmlNodeSetContent(nodep, c.as_ptr()) };
                }
                _ => {}
            }
            if let Some(doc) = docref_of(o) {
                doc.bump();
            }
        }
        Prefix => {
            // `dom_node_prefix_write`: re-point the node at the declaration
            // carrying the requested prefix, creating it on the element when
            // no matching one is in scope.
            let Some(bytes) = zstr_bytes_try(vm, v) else {
                return;
            };
            let is_attr = node_type(nodep) == XML_ATTRIBUTE_NODE;
            let nsnode = match node_type(nodep) {
                XML_ELEMENT_NODE => nodep,
                XML_ATTRIBUTE_NODE => {
                    let p = node_parent(nodep);
                    if p.is_null() {
                        let docp = doc_of(o);
                        if docp.is_null() {
                            std::ptr::null_mut()
                        } else {
                            unsafe { ffi::xmlDocGetRootElement(docp) }
                        }
                    } else {
                        p
                    }
                }
                _ => return,
            };
            let curns = unsafe { ffi::php_dom_shim_node_ns(nodep) };
            if nsnode.is_null() || curns.is_null() {
                return;
            }
            // `*prefix == '\0'` in C: only the first byte decides; keep the
            // C string alive for the duration of the arm
            let pcstr = cstr(&bytes);
            let prefix = if bytes.first().is_none_or(|b| *b == 0) {
                std::ptr::null()
            } else {
                pcstr.as_ptr()
            };
            if unsafe { ffi::xmlStrEqual(ffi::php_dom_shim_ns_prefix(curns), prefix) } != 0 {
                return;
            }
            let href = unsafe { ffi::php_dom_shim_ns_href(curns) };
            let eq = |s: &[u8], p: *const u8| {
                !p.is_null() && unsafe { ffi::xmlStrEqual(p, cstr(s).as_ptr()) } != 0
            };
            if href.is_null()
                || (eq(b"xml", prefix) && !eq(b"http://www.w3.org/XML/1998/namespace", href))
                || (is_attr && eq(b"xmlns", prefix) && !eq(b"http://www.w3.org/2000/xmlns/", href))
                || (is_attr && eq(b"xmlns", unsafe { ffi::php_dom_shim_node_name(nodep) }))
            {
                node::throw_err(vm, o, node::DomErr::Namespace);
                return;
            }
            let mut ns = std::ptr::null_mut();
            let mut c = unsafe { ffi::php_dom_shim_node_ns_def(nsnode) };
            while !c.is_null() {
                if unsafe { ffi::xmlStrEqual(prefix, ffi::php_dom_shim_ns_prefix(c)) } != 0
                    && unsafe { ffi::xmlStrEqual(href, ffi::php_dom_shim_ns_href(c)) } != 0
                {
                    ns = c;
                    break;
                }
                c = unsafe { ffi::php_dom_shim_ns_next(c) };
            }
            if ns.is_null() {
                ns = unsafe { ffi::xmlNewNs(nsnode, href, prefix) };
                if ns.is_null() {
                    node::throw_dom_err(vm, node::DomErr::Namespace, true);
                    return;
                }
            }
            unsafe { ffi::xmlSetNs(nodep, ns) };
        }
        Encoding => {
            // `dom_document_encoding_write`: only a known libxml encoding can
            // be assigned, and the property is nullable but null is rejected
            if matches!(v.deref(), Zval::Null | Zval::Undef) {
                vm.value_error("Invalid document encoding");
                return;
            }
            let Some(bytes) = zstr_bytes_try(vm, v) else {
                return;
            };
            // the modern classes use `dom_html_document_encoding_write`, which
            // stores lexbor's canonical WHATWG name for the label
            let canonical = if follows_spec(o) {
                match encoding_rs::Encoding::for_label(&bytes) {
                    Some(enc) => Some(enc.name().as_bytes().to_vec()),
                    None => {
                        vm.value_error("Invalid document encoding");
                        return;
                    }
                }
            } else {
                let c = cstr(&bytes);
                let handler = unsafe { ffi::xmlFindCharEncodingHandler(c.as_ptr().cast()) };
                if handler.is_null() {
                    vm.value_error("Invalid document encoding");
                    return;
                }
                unsafe { ffi::xmlCharEncCloseFunc(handler) };
                None
            };
            let bytes = canonical.as_deref().unwrap_or(&bytes);
            let c = cstr(bytes);
            let docp = doc_of(o);
            if !docp.is_null() {
                unsafe {
                    let old = ffi::php_dom_shim_doc_encoding(docp);
                    if !old.is_null() {
                        ffi::php_dom_shim_xml_free(old as *mut _);
                    }
                    ffi::php_dom_shim_doc_set_encoding(
                        docp,
                        ffi::php_dom_shim_xml_strdup(c.as_ptr() as *const _),
                    );
                }
            }
        }
        Standalone => {
            let docp = doc_of(o);
            if !docp.is_null() {
                let b = crate::vm::ops::truthy(v);
                unsafe { ffi::php_dom_shim_doc_set_standalone(docp, if b { 1 } else { 0 }) };
            }
        }
        Version => {
            let Some(bytes) = zstr_bytes_try(vm, v) else {
                return;
            };
            // `dom_document_version_write`: the spec API only accepts 1.0/1.1
            if follows_spec(o) && bytes != b"1.0" && bytes != b"1.1" {
                vm.throw_error("ValueError", "Invalid XML version");
                return;
            }
            let docp = doc_of(o);
            if !docp.is_null() {
                unsafe {
                    let old = ffi::php_dom_shim_doc_version(docp);
                    if !old.is_null() {
                        ffi::php_dom_shim_xml_free(old as *mut _);
                    }
                    let c = cstr(&bytes);
                    ffi::php_dom_shim_doc_set_version(
                        docp,
                        ffi::php_dom_shim_xml_strdup(c.as_ptr() as *const _),
                    );
                }
            }
        }
        DocumentUri => {
            let Some(bytes) = zstr_bytes_try(vm, v) else {
                return;
            };
            let docp = doc_of(o);
            if !docp.is_null() {
                unsafe {
                    let old = ffi::php_dom_shim_doc_url(docp);
                    if !old.is_null() {
                        ffi::php_dom_shim_xml_free(old as *mut _);
                    }
                    let c = cstr(&bytes);
                    ffi::php_dom_shim_doc_set_url(
                        docp,
                        ffi::php_dom_shim_xml_strdup(c.as_ptr() as *const _),
                    );
                }
            }
        }
        FormatOutput | ValidateOnParse | ResolveExternals | PreserveWhiteSpace | Recover
        | SubstituteEntities | StrictErrorChecking => {
            let b = crate::vm::ops::truthy(v);
            if let Some(d) = docref_of(o) {
                let mut p = d.props.borrow_mut();
                match h {
                    FormatOutput => p.formatoutput = b,
                    ValidateOnParse => p.validateonparse = b,
                    ResolveExternals => p.resolveexternals = b,
                    PreserveWhiteSpace => p.preservewhitespace = b,
                    Recover => p.recover = b,
                    SubstituteEntities => p.substituteentities = b,
                    StrictErrorChecking => p.stricterror = b,
                    _ => {}
                }
            }
        }
        InnerHtml | OuterHtml => {
            let doc = doc_of(o);
            let outer = matches!(h, OuterHtml);
            if node_type(doc.cast()) == XML_HTML_DOCUMENT_NODE {
                replace_html_fragment(vm, o, doc, nodep, v, outer);
            } else {
                replace_xml_fragment(vm, o, doc, nodep, v, outer);
            }
        }
        Title => {
            // `Dom\Document::$title` setter (ext/dom/html_document.c)
            let Some(bytes) = zstr_bytes_try(vm, v) else {
                return;
            };
            let docp = doc_of(o);
            if docp.is_null() {
                return;
            }
            let root = unsafe { ffi::xmlDocGetRootElement(docp) };
            if root.is_null() {
                return;
            }
            let element =
                if node_name_bytes(root) == b"svg" && nodelist::in_ns(root, nodelist::SVG_NS) {
                    let title = nodelist::svg_title_element(root);
                    if title.is_null() {
                        let ns = node_ns(root);
                        let ns = if !ns.is_null() && ns_prefix(ns).is_some() {
                            detached_ns(nodelist::SVG_NS)
                        } else {
                            ns
                        };
                        let name = cstr(b"title");
                        let title = unsafe {
                            ffi::xmlNewDocNode(docp, ns, name.as_ptr().cast(), std::ptr::null())
                        };
                        unsafe { ffi::php_dom_shim_insert_first_child(root, title) };
                        title
                    } else {
                        title
                    }
                } else if nodelist::in_ns(root, nodelist::XHTML_NS) {
                    let title = nodelist::first_title_element(docp);
                    let head = nodelist::find_child_element(root, b"head");
                    if title.is_null() && head.is_null() {
                        return;
                    }
                    if !title.is_null() {
                        title
                    } else {
                        let ns = document::get_ns(head, nodelist::XHTML_NS, None, false);
                        let name = cstr(b"title");
                        let title = unsafe {
                            ffi::xmlNewDocNode(docp, ns, name.as_ptr().cast(), std::ptr::null())
                        };
                        unsafe { ffi::xmlAddChild(head, title) };
                        title
                    }
                } else {
                    return;
                };
            // `dom_string_replace_all`
            clear_node_children(element);
            let c = cstr(&bytes);
            let text = unsafe { ffi::xmlNewDocText(docp, c.as_ptr().cast()) };
            unsafe { ffi::xmlAddChild(element, text) };
        }
        Body => {
            // `dom_html_document_body_write`
            let docp = doc_of(o);
            if docp.is_null() {
                return;
            }
            let new_node = match v.deref() {
                Zval::Obj(x) => node_of(&x).unwrap_or(std::ptr::null_mut()),
                _ => std::ptr::null_mut(),
            };
            // the property type already guarantees the HTML namespace
            let accepted = !new_node.is_null() && {
                let name = node_name_bytes(new_node);
                name == b"body" || name == b"frameset"
            };
            if !accepted {
                node::throw_dom_err_msg(
                    vm,
                    node::DomErr::HierarchyRequest,
                    "The new body must either be a body or a frameset tag",
                    true,
                );
                return;
            }
            let root = unsafe { ffi::xmlDocGetRootElement(docp) };
            let mut current = std::ptr::null_mut();
            if !root.is_null()
                && node_name_bytes(root) == b"html"
                && unsafe { ffi::php_dom_shim_ns_is_html(root) } != 0
            {
                let mut c = node_children(root);
                while !c.is_null() {
                    if node_type(c) == XML_ELEMENT_NODE
                        && unsafe { ffi::php_dom_shim_ns_is_html(c) } != 0
                    {
                        let name = node_name_bytes(c);
                        if name == b"body" || name == b"frameset" {
                            current = c;
                            break;
                        }
                    }
                    c = node_next(c);
                }
            }
            if current == new_node {
                return;
            }
            if !current.is_null() {
                unsafe { ffi::xmlReplaceNode(current, new_node) };
                return;
            }
            if root.is_null() {
                node::throw_dom_err_msg(
                    vm,
                    node::DomErr::HierarchyRequest,
                    "A body can only be set if there is a document element",
                    true,
                );
                return;
            }
            unsafe { ffi::xmlAddChild(root, new_node) };
        }
        ClassName | Id => {
            // `className` / `id` write the class / id attribute
            let Some(bytes) = zstr_bytes_try(vm, v) else {
                return;
            };
            let attr = if matches!(h, ClassName) {
                b"class".to_vec()
            } else {
                b"id".to_vec()
            };
            let an = cstr(&attr);
            let av = cstr(&bytes);
            let attribute = unsafe {
                preserve_attribute_children(ffi::xmlHasNsProp(
                    nodep,
                    an.as_ptr(),
                    std::ptr::null(),
                ));
                ffi::xmlSetNsProp(nodep, std::ptr::null_mut(), an.as_ptr(), av.as_ptr())
            };
            if matches!(h, Id) && !attribute.is_null() {
                methods::mark_attribute_id(o, attribute, true);
            } else if let Some(doc) = docref_of(o) {
                doc.bump();
            }
        }
        _ => {}
    }
}

fn replace_xml_fragment(
    vm: &mut Vm,
    owner: &ZObj,
    doc: ffi::xmlDocPtr,
    node: ffi::xmlNodePtr,
    value: &Zval,
    outer: bool,
) {
    let parent = if outer { node_parent(node) } else { node };
    if doc.is_null() || parent.is_null() {
        return;
    }
    if node_type(parent) == XML_DOCUMENT_NODE {
        node::throw_err(vm, owner, node::DomErr::InvalidModification);
        return;
    }
    let Some(bytes) = zstr_bytes_try(vm, value) else {
        return;
    };
    let Some(fragment) = parse_xml_fragment(doc, parent, &bytes) else {
        node::throw_err_msg(
            vm,
            owner,
            node::DomErr::Syntax,
            "XML fragment is not well-formed",
        );
        return;
    };
    let before = if outer { node } else { std::ptr::null_mut() };
    if !outer {
        clear_node_children(node);
    }
    unsafe {
        ffi::php_dom_shim_pre_insert(parent, fragment, before, 1);
        if outer {
            ffi::xmlUnlinkNode(node);
        }
        ffi::xmlFreeNode(fragment);
    }
    if let Some(doc) = docref_of(owner) {
        doc.bump();
    }
}

fn parse_xml_fragment(
    doc: ffi::xmlDocPtr,
    context: ffi::xmlNodePtr,
    bytes: &[u8],
) -> Option<ffi::xmlNodePtr> {
    let mut wrapped = b"<php-rs-fragment".to_vec();
    for (prefix, uri) in xml_fragment_bindings(context) {
        if prefix == b"xml" || prefix == b"xmlns" {
            continue;
        }
        wrapped.extend_from_slice(b" xmlns");
        if !prefix.is_empty() {
            wrapped.push(b':');
            wrapped.extend_from_slice(&prefix);
        }
        wrapped.extend_from_slice(b"=\"");
        html5::xml::escape(&mut wrapped, &uri, true);
        wrapped.push(b'"');
    }
    wrapped.push(b'>');
    wrapped.extend_from_slice(bytes);
    wrapped.extend_from_slice(b"</php-rs-fragment>");
    let source = std::str::from_utf8(&wrapped).ok()?;
    let parsed = xmloxide::parser::parse_str(source).ok()?;
    let mut children = parsed.children(parsed.root());
    let root = children.next()?;
    if Some(root) != parsed.root_element() || children.next().is_some() {
        return None;
    }
    html5::materialize_xml_fragment(doc, &parsed, root)
}

fn xml_fragment_bindings(context: ffi::xmlNodePtr) -> std::collections::BTreeMap<Vec<u8>, Vec<u8>> {
    let mut bindings = std::collections::BTreeMap::new();
    if node_type(context) == XML_DOCUMENT_FRAG_NODE {
        bindings.insert(Vec::new(), b"http://www.w3.org/1999/xhtml".to_vec());
    }
    let mut element = context;
    while node_type(element) == XML_ELEMENT_NODE {
        if let Some(uri) = node_ns_href(element) {
            bindings
                .entry(node_prefix(element).unwrap_or_default())
                .or_insert(uri);
        }
        let mut attr = unsafe { ffi::php_dom_shim_node_properties(element) };
        while !attr.is_null() {
            if node_ns_href(attr).as_deref() == Some(b"http://www.w3.org/2000/xmlns/") {
                let prefix = if node_prefix(attr).is_some() {
                    node_name_bytes(attr)
                } else {
                    Vec::new()
                };
                bindings
                    .entry(prefix)
                    .or_insert_with(|| nodelist::attr_value(attr.cast()).unwrap_or_default());
            }
            attr = node_next(attr);
        }
        let mut ns = unsafe { ffi::php_dom_shim_node_ns_def(element) };
        while !ns.is_null() {
            bindings
                .entry(ns_prefix(ns).unwrap_or_default())
                .or_insert_with(|| ns_href(ns).unwrap_or_default());
            ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
        }
        element = node_parent(element);
    }
    bindings
}

fn replace_html_fragment(
    vm: &mut Vm,
    owner: &ZObj,
    doc: ffi::xmlDocPtr,
    node: ffi::xmlNodePtr,
    value: &Zval,
    outer: bool,
) {
    let parent = if outer { node_parent(node) } else { node };
    if parent.is_null() {
        return;
    }
    if outer
        && matches!(
            node_type(parent),
            XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE
        )
    {
        node::throw_err(vm, owner, node::DomErr::InvalidModification);
        return;
    }
    let Some(bytes) = zstr_bytes_try(vm, value) else {
        return;
    };
    let in_template = !outer && is_html_template(node);
    let Some(fragment) = html5::parse_fragment(doc, parent, &bytes, in_template) else {
        node::throw_err(vm, owner, node::DomErr::InvalidState);
        return;
    };
    // `dom_element_inner_html_write` step 4: a template's new children belong
    // to its templated content, not the element.
    let target = if in_template {
        let content = ensure_templated_content(node);
        if content.is_null() {
            unsafe { ffi::xmlFreeNode(fragment) };
            return;
        }
        content
    } else {
        parent
    };
    let before = if outer {
        node_next(node)
    } else {
        std::ptr::null_mut()
    };
    if outer {
        unsafe { ffi::xmlUnlinkNode(node) };
    } else {
        clear_node_children(target);
    }
    unsafe {
        ffi::php_dom_shim_pre_insert(target, fragment, before, 1);
        ffi::xmlFreeNode(fragment);
    }
    if let Some(doc) = docref_of(owner) {
        doc.bump();
    }
}

/// A prefixless namespace for a created element, not declared in the tree.
fn detached_ns(href: &[u8]) -> *mut ffi::xmlNs {
    let h = cstr(href);
    // shortcut: one small allocation per created node, not freed with the document
    unsafe { ffi::xmlNewNs(std::ptr::null_mut(), h.as_ptr().cast(), std::ptr::null()) }
}

/// Detach wrapped descendants before libxml frees the remaining child list.
fn clear_node_children(node: *mut ffi::xmlNode) {
    let mut pending = Vec::new();
    let mut child = node_children(node);
    loop {
        if child.is_null() {
            let Some(next) = pending.pop() else { break };
            child = next;
            continue;
        }
        let next = node_next(child);
        let kind = node_type(child);
        if cached_object(child).is_some() {
            unsafe { ffi::xmlUnlinkNode(child) };
            if kind == XML_ELEMENT_NODE && unsafe { ffi::php_dom_shim_node_doc(child) }.is_null() {
                unsafe { ffi::php_dom_shim_reconcile_docless(child) };
            }
        } else {
            if matches!(
                kind,
                XML_ELEMENT_NODE | XML_ATTRIBUTE_NODE | XML_DOCUMENT_FRAG_NODE
            ) {
                let descendant = node_children(child);
                let attributes = if kind == XML_ELEMENT_NODE {
                    unsafe { ffi::php_dom_shim_retain_node_namespaces(child) };
                    unsafe { ffi::php_dom_shim_node_properties(child) }
                } else {
                    std::ptr::null_mut()
                };
                if !descendant.is_null() || !attributes.is_null() {
                    if !next.is_null() {
                        pending.push(next);
                    }
                    if !attributes.is_null() {
                        pending.push(attributes);
                    }
                    child = descendant;
                    continue;
                }
            }
        }
        child = next;
    }
    unsafe { ffi::php_dom_shim_clear_node_children(node) };
}

fn set_node_content_len(node: *mut ffi::xmlNode, bytes: &[u8]) {
    if let Ok(len) = i32::try_from(bytes.len()) {
        let mut content = bytes.to_vec();
        content.push(0);
        unsafe { ffi::xmlNodeSetContentLen(node, content.as_ptr(), len) };
    }
}

fn replace_node_children(node: *mut ffi::xmlNode, bytes: &[u8]) {
    let Ok(len) = i32::try_from(bytes.len()) else {
        return;
    };
    let mut content = bytes.to_vec();
    content.push(0);
    let doc = unsafe { ffi::php_dom_shim_node_doc(node) };
    let text = unsafe { ffi::xmlNewDocTextLen(doc, content.as_ptr(), len) };
    if !text.is_null() {
        clear_node_children(node);
        unsafe { ffi::xmlAddChild(node, text) };
    }
}

/// The `Rc<DocRef>` behind a `DOMXPath` object's document.
pub fn xpath_docref(o: &ZObj) -> Option<Rc<DocRef>> {
    xpath::xpath_docref(o)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("dom", dom_import_simplexml(
        php_param!(node: object)
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DOMAttr")), crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DOMElement"))] }]),
    php_function!("dom", "Dom\\import_simplexml" => dom_import_simplexml_modern(
        php_param!(node: object)
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Dom\x5cAttr")), crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Dom\x5cElement"))] }]; line_start: 2, line_end: 2),
];

pub(crate) fn dom_import_simplexml(vm: &mut crate::vm::Vm, a: &mut CallArgs) -> Zval {
    import_simplexml_common(vm, a, false)
}

pub(crate) fn dom_import_simplexml_modern(vm: &mut crate::vm::Vm, a: &mut CallArgs) -> Zval {
    import_simplexml_common(vm, a, true)
}

/// `dom_import_simplexml_common`: validate the SimpleXML view, claim the
/// document for this node family, then wrap the node that was already there.
fn import_simplexml_common(vm: &mut crate::vm::Vm, a: &mut CallArgs, modern: bool) -> Zval {
    use crate::builtins::arg;
    let v = arg(a, 0);
    let Zval::Obj(o) = &v else {
        vm.arg_type_error(1, "must be of type object");
        return Zval::Null;
    };
    if !crate::builtins::simplexml::is_sxe(o) {
        vm.arg_type_error(1, "is not a valid node type");
        return Zval::Null;
    }
    let raw = crate::builtins::simplexml::node_of(o);
    if raw.is_null() {
        vm.arg_type_error(1, "is not a valid node type");
        return Zval::Null;
    }
    // `simplexml_export_node`: the first node of the current iteration
    let node = crate::builtins::simplexml::first_node(vm, o, raw);
    let Some(doc) = crate::builtins::simplexml::docref_of(o) else {
        vm.arg_type_error(1, "is not a valid node type");
        return Zval::Null;
    };
    let t = node_type(node);
    if node.is_null() || (t != XML_ELEMENT_NODE && t != XML_ATTRIBUTE_NODE) {
        vm.arg_type_error(1, "is not a valid node type");
        return Zval::Null;
    }
    // Lock the node class type so one document is never represented by both
    // families at once.
    let old = doc.class_type.get();
    let new = if modern { 2 } else { 1 };
    if old != 0 && old != new {
        let msg = if modern {
            "must not be already imported as a DOMNode"
        } else {
            "must not be already imported as a Dom\\Node"
        };
        vm.arg_type_error(1, msg);
        return Zval::Null;
    }
    doc.class_type.set(new);
    if new == 2 {
        // `dom_document_convert_to_modern`: later wrappers use the modern API
        if old == 0 {
            expose_namespace_attributes(doc.ptr());
        }
        doc.modern.set(true);
    }
    node::create_object_in(vm, node, doc)
}

/// Move legacy declarations to document ownership while exposing them as
/// attributes. Existing DOM and SimpleXML nodes retain their namespace pointers.
fn expose_namespace_attributes(doc: ffi::xmlDocPtr) {
    let top = doc.cast();
    let mut node = node_children(top);
    while !node.is_null() {
        if node_type(node) == XML_ELEMENT_NODE {
            let mut ns = unsafe { ffi::php_dom_shim_node_ns_def(node) };
            let mut previous = std::ptr::null_mut();
            while !ns.is_null() {
                let next = unsafe { ffi::php_dom_shim_ns_next(ns) };
                let prefix = ns_prefix(ns);
                let name = cstr(prefix.as_deref().unwrap_or(b"xmlns"));
                let value = cstr(&ns_href(ns).unwrap_or_default());
                let xmlns = html5::document_namespace(
                    doc,
                    "http://www.w3.org/2000/xmlns/",
                    prefix.as_ref().map(|_| "xmlns"),
                );
                if !xmlns.is_null() {
                    let attr =
                        unsafe { ffi::xmlNewNsProp(node, xmlns, name.as_ptr(), value.as_ptr()) };
                    if !attr.is_null() {
                        unsafe {
                            ffi::xmlUnlinkNode(attr.cast());
                            ffi::php_dom_shim_restore_property(node, attr, previous);
                        }
                        previous = attr;
                    }
                }
                unsafe {
                    let head = ffi::php_dom_shim_doc_old_ns(doc);
                    if !head.is_null() {
                        ffi::php_dom_shim_ns_set_next(ns, ffi::php_dom_shim_ns_next(head));
                        ffi::php_dom_shim_ns_set_next(head, ns);
                    } else {
                        ffi::php_dom_shim_ns_set_next(ns, std::ptr::null_mut());
                        ffi::php_dom_shim_doc_set_old_ns(doc, ns);
                    }
                }
                ns = next;
            }
            unsafe { ffi::php_dom_shim_node_set_ns_def(node, std::ptr::null_mut()) };
        }
        node = next_in_tree_order(node, top);
    }
}

impl crate::object::NativeData for NodeData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Some(list) = &self.class_list {
            visit(list);
        }
        if let Some(list) = &self.children_list {
            visit(list);
        }
        if let Some(owner) = &self.namespace_owner {
            visit(owner);
        }
    }
}
