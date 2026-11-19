//! `DOMNodeList`, `DOMNamedNodeMap`, `Dom\HTMLCollection`, `Dom\DtdNamedNodeMap`
//! and the `InternalIterator` they hand out (`ext/dom/nodelist.c`,
//! `namednodemap.c`, `obj_map.c`).
//!
//! The C objects keep a cursor and a `cache_tag` so a live list notices tree
//! changes; here the items are computed on every call from the base node,
//! which gives the same answers for `length`/`item()`/`count()`.
//! shortcut: the iterator snapshots the node pointers when it is created, so
//! appending to the tree *during* `foreach` is not observed; upgrade if a test
//! depends on that (Zend re-walks when `cache_tag` changes).

use super::node::{create_object_in, create_related};
use super::*;
use crate::object::Extra;
use crate::vm::Vm;
use crate::zval::Zval;

/// What a list enumerates.
#[derive(Clone)]
pub enum ListKind {
    /// `childNodes`
    Children,
    /// element children only (`children`, HTMLCollection)
    ElementChildren,
    /// `getElementsByTagName`: descendants with this qualified name
    TagName(Vec<u8>),
    /// `getElementsByTagNameNS`
    TagNameNs(Option<Vec<u8>>, Vec<u8>),
    /// `getElementsByClassName`
    ClassName(Vec<u8>),
    /// an element's `attributes`
    Attributes,
    /// the DTD's entity or notation hash
    DtdEntities,
    DtdNotations,
    /// an explicit node list (an XPath result)
    Nodes(Vec<Zval>),
    /// `Dom\TokenList`: the element's class attribute split on whitespace
    ClassTokens(Rc<RefCell<TokenSet>>),
}

pub struct ListData {
    pub base: Cell<*mut ffi::xmlNode>,
    pub doc: Rc<DocRef>,
    /// A document-less DTD is owned by its wrapper, not by DocRef.
    owner: Option<Zval>,
    pub kind: ListKind,
    /// `dom_nnodemap_object::cached_length`, only for the debug dump
    pub cached_length: Cell<i64>,
}

impl ListData {
    pub fn items(&self, vm: &mut Vm, _owner: &ZObj) -> Vec<Zval> {
        let base = self.base.get();
        // an explicit node list (an XPath result) has no base node
        if base.is_null() && !matches!(self.kind, ListKind::Nodes(_)) {
            return Vec::new();
        }
        let mut out = Vec::new();
        match &self.kind {
            ListKind::Children => {
                let mut c = node_children(base);
                while !c.is_null() {
                    out.push(create_object_in(vm, c, self.doc.clone()));
                    c = node_next(c);
                }
            }
            ListKind::ElementChildren => {
                let mut c = node_children(base);
                while !c.is_null() {
                    if node_type(c) == XML_ELEMENT_NODE {
                        out.push(create_object_in(vm, c, self.doc.clone()));
                    }
                    c = node_next(c);
                }
            }
            ListKind::TagName(want) => {
                for c in node::descendants(base) {
                    if qname_eq(c, want) {
                        out.push(create_object_in(vm, c, self.doc.clone()));
                    }
                }
            }
            ListKind::TagNameNs(ns, local) => {
                for c in node::descendants(base) {
                    if local_name_eq(c, local) && ns_eq(c, ns.as_deref()) {
                        out.push(create_object_in(vm, c, self.doc.clone()));
                    }
                }
            }
            ListKind::ClassName(want) => {
                let classes = split_classes(want);
                for c in node::descendants(base) {
                    if !classes.is_empty() && element_has_classes(c, &classes) {
                        out.push(create_object_in(vm, c, self.doc.clone()));
                    }
                }
            }
            ListKind::Attributes => {
                let mut a = unsafe { ffi::php_dom_shim_node_properties(base) } as *mut ffi::xmlAttr;
                while !a.is_null() {
                    out.push(create_object_in(
                        vm,
                        a as *mut ffi::xmlNode,
                        self.doc.clone(),
                    ));
                    a = unsafe { ffi::php_dom_shim_attr_next(a) };
                }
            }
            ListKind::DtdEntities => {
                let dtd = base as *mut ffi::xmlDtd;
                let ht = unsafe { ffi::php_dom_shim_dtd_entities(dtd) };
                for n in hash_nodes(ht) {
                    out.push(create_object_in(vm, n, self.doc.clone()));
                }
            }
            ListKind::DtdNotations => {
                // `dom_map_get_notation_item`: each entry is materialised as a
                // stand-alone XML_NOTATION_DECL node (`create_notation`)
                let dtd = base as *mut ffi::xmlDtd;
                let ht = unsafe { ffi::php_dom_shim_dtd_notations(dtd) };
                for n in hash_nodes(ht) {
                    let notation = unsafe {
                        ffi::php_dom_shim_create_notation(
                            ffi::php_dom_shim_notation_name(n as *const _),
                            ffi::php_dom_shim_notation_public_id(n as *const _),
                            ffi::php_dom_shim_notation_system_id(n as *const _),
                        )
                    };
                    if !notation.is_null() {
                        out.push(create_object_in(vm, notation, self.doc.clone()));
                    }
                }
            }
            ListKind::ClassTokens(tokens) => {
                let mut tokens = tokens.borrow_mut();
                tokens.refresh(base);
                out.extend(tokens.slots.iter().flatten().cloned().map(Zval::Str));
            }
            ListKind::Nodes(nodes) => out.extend(nodes.iter().cloned()),
        }
        out
    }
}

/// `xmlHashScan` order for entity/notation declarations. libxml2's hash is
/// insertion-ordered per bucket; `xmlHashScan` walks buckets in table order,
/// which is what `php_dom_libxml_hash_iter` reproduces by index.
fn hash_nodes(ht: *mut std::os::raw::c_void) -> Vec<*mut ffi::xmlNode> {
    if ht.is_null() {
        return Vec::new();
    }
    let n = unsafe { ffi::xmlHashSize(ht as ffi::xmlHashTablePtr) };
    let mut out = Vec::with_capacity(n.max(0) as usize);
    for i in 0..n.max(0) {
        let p = unsafe { ffi::php_dom_shim_hash_iter(ht, i) };
        if !p.is_null() {
            out.push(p);
        }
    }
    out
}

pub fn qname_eq(n: *mut ffi::xmlNode, want: &[u8]) -> bool {
    if want == b"*" {
        return true;
    }
    // a qualified name matches either name or prefix:name
    let q = qualified_name(n, false);
    if q == want {
        return true;
    }
    // the C code compares local name + prefix separately; an unprefixed
    // element matches its local name
    node_name_bytes(n) == want && node_prefix(n).is_none()
}

fn local_name_eq(n: *mut ffi::xmlNode, local: &[u8]) -> bool {
    if local == b"*" {
        return true;
    }
    node_name_bytes(n) == local
}

fn ns_eq(n: *mut ffi::xmlNode, ns: Option<&[u8]>) -> bool {
    match ns {
        None => true,
        // an empty string matches "no namespace", as `dom_get_elements_by_tag_name_ns_raw`
        Some(want) if want.is_empty() => node_ns_href(n).is_none_or(|h| h.is_empty()),
        Some(want) if want == b"*" => true,
        Some(want) => node_ns_href(n).as_deref() == Some(want),
    }
}

/// An attribute read as a string (`dom_element_class_name_read` /
/// `dom_element_id_read`): "" when absent.
pub fn element_string_attr(n: *mut ffi::xmlNode, name: &[u8]) -> crate::zval::Zval {
    match element_attribute(n, name) {
        Some(v) => crate::zval::Zval::Str(crate::zval::ZStr::from_slice(&v)),
        None => crate::zval::Zval::Str(crate::zval::ZStr::empty()),
    }
}

/// The token set keeps bucket positions across mutations for live iterators.
#[derive(Default)]
pub struct TokenSet {
    value: Option<Vec<u8>>,
    slots: Vec<Option<crate::zval::ZStr>>,
}

impl TokenSet {
    fn refresh(&mut self, elem: *mut ffi::xmlNode) {
        let value = (!elem.is_null())
            .then(|| element_attribute_no_ns(elem, b"class"))
            .flatten();
        if self.value == value {
            return;
        }
        self.slots.clear();
        if let Some(value) = &value {
            let mut seen = std::collections::HashSet::new();
            for token in value
                .split(|&c| is_class_whitespace(c))
                .filter(|s| !s.is_empty())
            {
                if seen.insert(token) {
                    self.slots.push(Some(crate::zval::ZStr::from_slice(token)));
                }
            }
        }
        self.value = value;
    }

    pub(super) fn position(&self, token: &[u8]) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|s| s.as_bytes() == token))
    }

    pub(super) fn append(&mut self, token: crate::zval::ZStr) {
        if self.position(token.as_bytes()).is_none() {
            self.slots.push(Some(token));
        }
    }

    pub(super) fn remove_at(&mut self, position: usize) {
        self.slots[position] = None;
        while self.slots.last().is_some_and(Option::is_none) {
            self.slots.pop();
        }
    }

    pub(super) fn replace_at(&mut self, position: usize, token: crate::zval::ZStr) {
        match self.position(token.as_bytes()) {
            Some(existing) if existing != position => self.remove_at(position),
            _ => self.slots[position] = Some(token),
        }
    }

    fn valid_position(&self, position: usize) -> usize {
        self.slots
            .iter()
            .enumerate()
            .skip(position)
            .find(|(_, slot)| slot.is_some())
            .map_or(self.slots.len(), |(index, _)| index)
    }
}

pub(super) fn with_tokens<R>(o: &ZObj, f: impl FnOnce(&TokenSet) -> R) -> Option<R> {
    list_data(o, |data| {
        let ListKind::ClassTokens(tokens) = &data.kind else {
            return None;
        };
        let mut tokens = tokens.borrow_mut();
        tokens.refresh(data.base.get());
        Some(f(&tokens))
    })
    .flatten()
}

pub(super) fn update_tokens<R>(o: &ZObj, f: impl FnOnce(&mut TokenSet) -> (R, bool)) -> Option<R> {
    let (elem, tokens) = list_data(o, |data| {
        let ListKind::ClassTokens(tokens) = &data.kind else {
            return None;
        };
        Some((data.base.get(), tokens.clone()))
    })
    .flatten()?;
    let mut tokens = tokens.borrow_mut();
    tokens.refresh(elem);
    let (result, update) = f(&mut tokens);
    if update && (!tokens.slots.is_empty() || tokens.value.is_some()) {
        let value = tokens
            .slots
            .iter()
            .flatten()
            .map(|token| token.as_bytes())
            .collect::<Vec<_>>()
            .join(&b" "[..]);
        set_token_value(o, elem, &value);
        tokens.value = Some(value);
    }
    Some(result)
}

pub(super) fn is_class_whitespace(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

fn split_classes(v: &[u8]) -> Vec<Vec<u8>> {
    v.split(|&c| is_class_whitespace(c))
        .filter(|s| !s.is_empty())
        .map(|s| s.to_vec())
        .collect()
}

fn element_has_classes(n: *mut ffi::xmlNode, want: &[Vec<u8>]) -> bool {
    let Some(v) = element_attribute(n, b"class") else {
        return false;
    };
    let have = split_classes(&v);
    want.iter().all(|w| have.iter().any(|h| h == w))
}

pub fn element_attribute(n: *mut ffi::xmlNode, name: &[u8]) -> Option<Vec<u8>> {
    // `php_libxml_attr_value`'s fast path over `xmlHasProp`
    let c = cstr(name);
    let attr = unsafe { ffi::xmlHasProp(n, c.as_ptr()) };
    if attr.is_null() {
        return None;
    }
    attr_value(attr)
}

/// The value of the element's `name` attribute in **no** namespace:
/// `xmlHasNsProp(..., NULL)`, which unlike `xmlHasProp` does not match
/// `prefix:name` or a `name` in some other namespace.
pub fn element_attribute_no_ns(n: *mut ffi::xmlNode, name: &[u8]) -> Option<Vec<u8>> {
    let c = cstr(name);
    let attr = unsafe { ffi::xmlHasNsProp(n, c.as_ptr(), std::ptr::null()) };
    if attr.is_null() {
        return None;
    }
    attr_value(attr)
}

pub(super) fn attr_value(attr: *mut ffi::xmlAttr) -> Option<Vec<u8>> {
    let mut free = 0;
    let p = unsafe { ffi::php_dom_shim_attr_value(attr, &mut free) };
    let v = xmlbytes(p as *const ffi::xmlChar);
    if free != 0 {
        unsafe { ffi::php_dom_shim_xml_free(p as *mut _) };
    }
    v
}

// ---- construction --------------------------------------------------------------------------

fn list_create(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ListData {
        base: Cell::new(std::ptr::null_mut()),
        doc: DocRef::new(std::ptr::null_mut(), false),
        owner: None,
        kind: ListKind::Children,
        cached_length: Cell::new(-1),
    }))
}

fn new_list_object(
    vm: &mut Vm,
    class: &[u8],
    owner: &ZObj,
    base: *mut ffi::xmlNode,
    kind: ListKind,
) -> Zval {
    let Some(doc) = docref_of(owner) else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(class) else {
        return Zval::Null;
    };
    let o = vm.instantiate_raw(&ce);
    let _ = list_create; // the create hook fills the default state
    o.native(|d: &mut ListData| {
        d.base.set(base);
        d.doc = doc.clone();
        d.kind = kind.clone();
        if doc.ptr().is_null() && node_of(owner).is_some_and(|n| node_type(n) == XML_DTD_NODE) {
            d.owner = Some(Zval::Obj(owner.clone()));
        }
    });
    Zval::Obj(o)
}

/// `dom_node_child_nodes_read`.
pub fn new_child_list(vm: &mut Vm, owner: &ZObj, base: *mut ffi::xmlNode) -> Zval {
    if !super::node::children_valid(base) && node_type(base) != XML_DTD_NODE {
        // an empty list, as `dom_node_child_nodes_read`'s NULL base gives
        let class = if follows_spec(owner) {
            b"Dom\\NodeList".as_slice()
        } else {
            b"DOMNodeList".as_slice()
        };
        return new_list_object(vm, class, owner, std::ptr::null_mut(), ListKind::Children);
    }
    let class = if follows_spec(owner) {
        b"Dom\\NodeList".as_slice()
    } else {
        b"DOMNodeList".as_slice()
    };
    new_list_object(vm, class, owner, base, ListKind::Children)
}

/// `dom_parent_node_children_read`: an HTMLCollection of element children.
pub fn new_element_list(vm: &mut Vm, owner: &ZObj, base: *mut ffi::xmlNode) -> Zval {
    if follows_spec(owner) {
        new_list_object(
            vm,
            b"Dom\\HTMLCollection",
            owner,
            base,
            ListKind::ElementChildren,
        )
    } else {
        let class = b"DOMNodeList";
        new_list_object(vm, class, owner, base, ListKind::ElementChildren)
    }
}

/// `dom_node_attributes_read`.
pub fn new_attribute_map(vm: &mut Vm, owner: &ZObj, base: *mut ffi::xmlNode) -> Zval {
    let class = if follows_spec(owner) {
        b"Dom\\NamedNodeMap".as_slice()
    } else {
        b"DOMNamedNodeMap".as_slice()
    };
    new_list_object(vm, class, owner, base, ListKind::Attributes)
}

/// `getElementsByTagName` / `getElementsByTagNameNS` / `getElementsByClassName`.
pub fn new_query_list(vm: &mut Vm, owner: &ZObj, base: *mut ffi::xmlNode, kind: ListKind) -> Zval {
    let class = if follows_spec(owner) {
        b"Dom\\NodeList".as_slice()
    } else {
        b"DOMNodeList".as_slice()
    };
    new_list_object(vm, class, owner, base, kind)
}

/// `getElementsByClassName`'s live collection: the modern classes hand back
/// an `HTMLCollection` (so `namedItem` exists), the legacy one a `DOMNodeList`.
pub fn new_collection_list(
    vm: &mut Vm,
    owner: &ZObj,
    base: *mut ffi::xmlNode,
    kind: ListKind,
) -> Zval {
    let class = if follows_spec(owner) {
        b"Dom\\HTMLCollection".as_slice()
    } else {
        b"DOMNodeList".as_slice()
    };
    new_list_object(vm, class, owner, base, kind)
}

/// `DOMDocumentType::$entities` / `$notations`: `Dom\DtdNamedNodeMap` for the
/// modern API, `DOMNamedNodeMap` for the legacy one.
pub fn new_dtd_map(vm: &mut Vm, owner: &ZObj, base: *mut ffi::xmlNode, entities: bool) -> Zval {
    let kind = if entities {
        ListKind::DtdEntities
    } else {
        ListKind::DtdNotations
    };
    let class = if follows_spec(owner) {
        b"Dom\\DtdNamedNodeMap".as_slice()
    } else {
        b"DOMNamedNodeMap".as_slice()
    };
    new_list_object(vm, class, owner, base, kind)
}

/// A list over an explicit node set (XPath results).
pub fn new_nodeset_list(vm: &mut Vm, doc: &Rc<DocRef>, nodes: Vec<Zval>) -> Zval {
    let class = if doc.modern.get() {
        b"Dom\\NodeList".as_slice()
    } else {
        b"DOMNodeList".as_slice()
    };
    let Some(ce) = vm.find_class(class) else {
        return Zval::Null;
    };
    let o = vm.instantiate_raw(&ce);
    o.native(|d: &mut ListData| {
        d.doc = doc.clone();
        d.kind = ListKind::Nodes(nodes);
    });
    Zval::Obj(o)
}

#[derive(Clone, Copy)]
pub struct NodesMarker;

pub fn is_list_class(lc: &[u8]) -> bool {
    matches!(
        lc,
        b"domnodelist"
            | b"domnamednodemap"
            | b"dom\\nodelist"
            | b"dom\\namednodemap"
            | b"dom\\dtdnamednodemap"
            | b"dom\\htmlcollection"
    )
}

pub fn list_create_extra() -> crate::object::Extra {
    crate::object::Extra::Native(Box::new(ListData {
        base: Cell::new(std::ptr::null_mut()),
        doc: DocRef::new(std::ptr::null_mut(), false),
        owner: None,
        kind: ListKind::Children,
        cached_length: Cell::new(-1),
    }))
}

pub fn iter_create_extra() -> crate::object::Extra {
    crate::object::Extra::Native(Box::new(ListIterData {
        list: None,
        index: 0,
        _wrapper: Some(crate::object::IterHandle::take()),
    }))
}

// ---- runtime access ------------------------------------------------------------------------

pub fn list_data<R>(o: &ZObj, f: impl FnOnce(&mut ListData) -> R) -> Option<R> {
    o.native::<ListData, R>(f)
}

pub fn is_list(o: &ZObj) -> bool {
    list_data(o, |_| ()).is_some()
}

pub(crate) fn is_token_list(o: &ZObj) -> bool {
    o.ce().lcname.as_bytes() == b"dom\\tokenlist"
}

pub(crate) fn token_offset(vm: &mut Vm, o: &ZObj, offset: &Zval, quiet: bool) -> Option<i64> {
    let offset = offset.deref();
    match &offset {
        Zval::Long(value) => return Some(*value),
        Zval::Bool(value) => return Some(i64::from(*value)),
        Zval::Double(value) => return Some(vm.dval_to_lval_safe(*value)),
        Zval::Resource(resource) => {
            let id = resource.id;
            vm.warn(format!(
                "Resource ID#{id} used as offset, casting to integer ({id})"
            ));
            return Some(id);
        }
        Zval::Str(value) => {
            if let crate::array::Key::Int(index) = crate::array::Key::from_zstr(value) {
                return Some(index);
            }
        }
        _ => {}
    }
    let ty = match &offset {
        Zval::Obj(object) => object.class_name().c_str(),
        _ => offset.type_name().to_owned(),
    };
    let context = if quiet {
        "in isset or empty".to_owned()
    } else {
        format!("on {}", o.class_name().c_str())
    };
    vm.throw_error(
        "TypeError",
        format!("Cannot access offset of type {ty} {context}"),
    );
    None
}

pub(super) fn token_value(o: &ZObj) -> Zval {
    let elem = list_data(o, |d| d.base.get()).unwrap_or(std::ptr::null_mut());
    let value = if elem.is_null() {
        Vec::new()
    } else {
        element_attribute_no_ns(elem, b"class").unwrap_or_default()
    };
    bstr(&value)
}

pub(super) fn set_token_value(o: &ZObj, elem: *mut ffi::xmlNode, value: &[u8]) {
    if elem.is_null() {
        return;
    }
    let name = cstr(b"class");
    let value = cstr(value);
    unsafe {
        preserve_attribute_children(ffi::xmlHasNsProp(elem, name.as_ptr(), std::ptr::null()));
        ffi::xmlSetNsProp(elem, std::ptr::null_mut(), name.as_ptr(), value.as_ptr());
    }
    list_data(o, |d| d.doc.bump());
}

/// `Dom\HTMLCollection`, whose dimension read also accepts a name.
pub fn is_html_collection(o: &ZObj) -> bool {
    o.ce().lcname.as_bytes() == b"dom\\htmlcollection"
}

pub fn is_modern_named_map(o: &ZObj) -> bool {
    matches!(
        o.ce().lcname.as_bytes(),
        b"dom\\namednodemap" | b"dom\\dtdnamednodemap"
    )
}

/// `php_dom_get_nodelist_length` / `php_dom_get_namednodemap_length`.
pub fn list_length(vm: &mut Vm, o: &ZObj) -> i64 {
    let items = list_items(vm, o);
    items.len() as i64
}

pub fn list_items(vm: &mut Vm, o: &ZObj) -> Vec<Zval> {
    let base_and_kind = list_data(o, |d| (d.base.get(), d.kind.clone(), d.doc.clone()));
    let Some((base, kind, doc)) = base_and_kind else {
        return Vec::new();
    };
    let probe = ListProbe { base, doc, kind };
    probe.items(vm, o)
}

struct ListProbe {
    base: *mut ffi::xmlNode,
    doc: Rc<DocRef>,
    kind: ListKind,
}

impl ListProbe {
    fn items(&self, vm: &mut Vm, owner: &ZObj) -> Vec<Zval> {
        let data = ListData {
            base: Cell::new(self.base),
            doc: self.doc.clone(),
            owner: None,
            kind: self.kind.clone(),
            cached_length: Cell::new(-1),
        };
        data.items(vm, owner)
    }
}

pub fn list_item(vm: &mut Vm, o: &ZObj, index: i64) -> Zval {
    if index < 0 {
        return Zval::Null;
    }
    let items = list_items(vm, o);
    items.get(index as usize).cloned().unwrap_or(Zval::Null)
}

/// `getNamedItem` / `getNamedItemNS` on an attribute map or DTD map.
pub fn named_item(vm: &mut Vm, o: &ZObj, name: &[u8], ns: Option<&[u8]>) -> Zval {
    if let Some((base, doc, entities)) = list_data(o, |data| {
        let entities = match &data.kind {
            ListKind::DtdEntities => true,
            ListKind::DtdNotations => false,
            _ => return None,
        };
        Some((
            data.base.get().cast::<ffi::xmlDtd>(),
            data.doc.clone(),
            entities,
        ))
    })
    .flatten()
    {
        if base.is_null() || name.contains(&0) {
            return Zval::Null;
        }
        let node = unsafe {
            let table = if entities {
                ffi::php_dom_shim_dtd_entities(base)
            } else {
                ffi::php_dom_shim_dtd_notations(base)
            };
            let entry = ffi::xmlHashLookup(table.cast(), cstr(name).as_ptr());
            if entities || entry.is_null() {
                entry.cast()
            } else {
                ffi::php_dom_shim_create_notation(
                    ffi::php_dom_shim_notation_name(entry.cast()),
                    ffi::php_dom_shim_notation_public_id(entry.cast()),
                    ffi::php_dom_shim_notation_system_id(entry.cast()),
                )
            }
        };
        return create_object_in(vm, node, doc);
    }
    let items = list_items(vm, o);
    for it in &items {
        let Zval::Obj(n) = it else { continue };
        let Some(np) = node_of(n) else { continue };
        match node_type(np) {
            XML_ATTRIBUTE_NODE => {
                let local = node_name_bytes(np);
                let q = qualified_name(np, false);
                let name_ok = q == name || local == name;
                if !name_ok {
                    continue;
                }
                if let Some(want) = ns {
                    let have = node_ns_href(np);
                    let matches = if want.is_empty() {
                        have.is_none()
                    } else {
                        have.as_deref() == Some(want)
                    };
                    if !matches {
                        continue;
                    }
                }
                return it.clone();
            }
            _ => {
                // entity / notation declaration: matched on the declared name
                if node_name_bytes(np) == name {
                    return it.clone();
                }
            }
        }
    }
    Zval::Null
}

// ---- iteration -----------------------------------------------------------------------------

/// State of the `InternalIterator` handed out by `getIterator()`.
pub struct ListIterData {
    pub list: Option<ZObj>,
    pub index: i64,
    /// `zend_iterator_init` takes a store handle for the C wrapper
    pub _wrapper: Option<crate::object::IterHandle>,
}

pub fn iter_create(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ListIterData {
        list: None,
        index: 0,
        _wrapper: Some(crate::object::IterHandle::take()),
    }))
}

pub fn is_list_iter(o: &ZObj) -> bool {
    o.native::<ListIterData, ()>(|_| ()).is_some()
}

fn item_count(vm: &mut Vm, it: &ZObj) -> i64 {
    let Some(list) = it.native(|d: &mut ListIterData| d.list.clone()).flatten() else {
        return 0;
    };
    list_items(vm, &list).len() as i64
}

fn current_item(vm: &mut Vm, it: &ZObj) -> Option<Zval> {
    let (list, index) = it.native(|d: &mut ListIterData| (d.list.clone(), d.index))?;
    let Some(list) = list else { return None };
    let items = list_items(vm, &list);
    items.get(index.max(0) as usize).cloned()
}

pub fn iter_rewind(_vm: &mut Vm, o: &ZObj) -> bool {
    o.native(|d: &mut ListIterData| d.index = 0).is_some()
}

fn token_iterator<R>(o: &ZObj, f: impl FnOnce(&TokenSet, &mut i64) -> R) -> Option<R> {
    o.native(|d: &mut ListIterData| {
        let list = d.list.as_ref()?;
        with_tokens(list, |tokens| f(tokens, &mut d.index))
    })
    .flatten()
}

pub fn iter_valid(vm: &mut Vm, o: &ZObj) -> bool {
    if let Some(valid) = token_iterator(o, |tokens, index| {
        *index = tokens.valid_position(*index as usize) as i64;
        (*index as usize) < tokens.slots.len()
    }) {
        return valid;
    }
    let index = o.native(|d: &mut ListIterData| d.index).unwrap_or(0);
    index < item_count(vm, o)
}

pub fn iter_next(_vm: &mut Vm, o: &ZObj) {
    if token_iterator(o, |tokens, index| {
        let current = *index as usize;
        let valid = tokens.valid_position(current);
        *index = if valid == current {
            tokens.valid_position(current.saturating_add(1)) as i64
        } else {
            valid as i64
        };
    })
    .is_none()
    {
        o.native(|d: &mut ListIterData| d.index += 1);
    }
}

pub fn iter_key(o: &ZObj) -> Zval {
    if let Some(key) = token_iterator(o, |tokens, index| {
        tokens.slots.iter().take(*index as usize).flatten().count() as i64
    }) {
        return Zval::Long(key);
    }
    Zval::Long(o.native(|d: &mut ListIterData| d.index).unwrap_or(0))
}

pub fn iter_current(vm: &mut Vm, o: &ZObj) -> Zval {
    if let Some(item) = token_iterator(o, |tokens, index| {
        tokens
            .slots
            .get(tokens.valid_position(*index as usize))
            .and_then(Option::as_ref)
            .cloned()
    }) {
        return item.map_or(Zval::Null, Zval::Str);
    }
    if !iter_valid(vm, o) {
        return Zval::Null;
    }
    current_item(vm, o).unwrap_or(Zval::Null)
}

/// Human-readable list for `var_dump` (the `(object value omitted)` entries).
pub fn debug_length(vm: &mut Vm, o: &ZObj) -> i64 {
    list_length(vm, o)
}
// ---- the modern Dom\* element extras ---------------------------------------------------------

/// `Dom\Element::$classList`: a live `Dom\TokenList` over the class attribute.
pub fn new_token_list(vm: &mut Vm, owner: &ZObj, elem: *mut ffi::xmlNode) -> Zval {
    if let Some(value) = owner
        .native(|d: &mut NodeData| d.class_list.clone())
        .flatten()
    {
        return value;
    }
    let Some(doc) = docref_of(owner) else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(b"Dom\\TokenList") else {
        return Zval::Null;
    };
    let o = vm.instantiate_raw(&ce);
    o.native(|d: &mut ListData| {
        d.base.set(elem);
        d.doc = doc.clone();
        d.kind = ListKind::ClassTokens(Rc::default());
    });
    let value = Zval::Obj(o);
    owner.native(|d: &mut NodeData| d.class_list = Some(value.clone()));
    value
}

/// `Dom\Element::$innerHTML`: the serialised children.
pub fn inner_html(vm: &mut Vm, owner: &ZObj, elem: *mut ffi::xmlNode) -> Zval {
    let docp = doc_of(owner);
    if docp.is_null() {
        return Zval::Str(crate::zval::ZStr::empty());
    }
    if node_type(docp.cast()) == XML_HTML_DOCUMENT_NODE {
        return Zval::from(super::html5::serialize::fragment(elem, true));
    }
    let mut out = Vec::new();
    let mut c = node_children(elem);
    while !c.is_null() {
        let Some(bytes) = xml_fragment_node(vm, docp, c) else {
            return Zval::Null;
        };
        out.extend_from_slice(&bytes);
        c = node_next(c);
    }
    Zval::Str(crate::zval::ZStr::from_slice(&out))
}

/// `Dom\Element::$outerHTML`: the element itself.
pub fn outer_html(vm: &mut Vm, owner: &ZObj, elem: *mut ffi::xmlNode) -> Zval {
    if node_type(elem) == XML_DOCUMENT_NODE || node_type(elem) == XML_HTML_DOCUMENT_NODE {
        return Zval::Null;
    }
    let docp = doc_of(owner);
    if docp.is_null() {
        return Zval::Str(crate::zval::ZStr::empty());
    }
    if node_type(docp.cast()) == XML_HTML_DOCUMENT_NODE {
        return Zval::from(super::html5::serialize::fragment(elem, false));
    }
    match xml_fragment_node(vm, docp, elem) {
        Some(b) => Zval::Str(crate::zval::ZStr::from_slice(&b)),
        None => Zval::Null,
    }
}

fn xml_fragment_node(vm: &mut Vm, doc: ffi::xmlDocPtr, root: ffi::xmlNodePtr) -> Option<Vec<u8>> {
    if !super::serialize::check_xml_stack(vm, root) {
        return None;
    }
    if !super::html5::xml::fragment_is_well_formed(root) {
        node::throw_dom_err_msg(
            vm,
            node::DomErr::Syntax,
            "The resulting XML serialization is not well-formed",
            true,
        );
        return None;
    }
    super::html5::xml::fragment(doc, root)
        .or_else(|| super::serialize::dump_node(doc, root, false, None))
}

pub fn find_child_element(n: *mut ffi::xmlNode, name: &[u8]) -> *mut ffi::xmlNode {
    let mut c = node_children(n);
    while !c.is_null() {
        if node_type(c) == XML_ELEMENT_NODE && node_name_bytes(c).eq_ignore_ascii_case(name) {
            return c;
        }
        c = node_next(c);
    }
    std::ptr::null_mut()
}

/// `Dom\HTMLDocument::$body` / `$head`.
pub fn html_body_head(vm: &mut Vm, owner: &ZObj, _doc_node: *mut ffi::xmlNode, body: bool) -> Zval {
    let docp = doc_of(owner);
    if docp.is_null() {
        return Zval::Null;
    }
    let root = unsafe { ffi::xmlDocGetRootElement(docp) };
    if root.is_null()
        || node_name_bytes(root) != b"html"
        || unsafe { ffi::php_dom_shim_ns_is_html(root) } == 0
    {
        return Zval::Null;
    }
    let mut child = node_children(root);
    while !child.is_null() {
        if node_type(child) == XML_ELEMENT_NODE
            && unsafe { ffi::php_dom_shim_ns_is_html(child) } != 0
        {
            let name = node_name_bytes(child);
            if (body && matches!(name.as_slice(), b"body" | b"frameset"))
                || (!body && name == b"head")
            {
                return create_related(vm, child, owner);
            }
        }
        child = node_next(child);
    }
    Zval::Null
}

/// `Dom\HTMLDocument::$title`: the text of the first `<title>` under `<head>`.
pub fn html_title(vm: &mut Vm, owner: &ZObj, doc_node: *mut ffi::xmlNode) -> Zval {
    let _ = (vm, doc_node);
    let docp = doc_of(owner);
    if docp.is_null() {
        return Zval::Str(crate::zval::ZStr::empty());
    }
    let root = unsafe { ffi::xmlDocGetRootElement(docp) };
    if root.is_null() {
        return Zval::Str(crate::zval::ZStr::empty());
    }
    let head = find_child_element(root, b"head");
    if head.is_null() {
        return Zval::Str(crate::zval::ZStr::empty());
    }
    let title = find_child_element(head, b"title");
    if title.is_null() {
        return Zval::Str(crate::zval::ZStr::empty());
    }
    Zval::Str(crate::zval::ZStr::from_slice(&node::node_content_bytes(
        title,
    )))
}

impl crate::object::NativeData for ListData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Some(owner) = &self.owner {
            visit(owner);
        }
        if let ListKind::Nodes(nodes) = &self.kind {
            for node in nodes {
                visit(node);
            }
        }
    }
}

impl crate::object::NativeData for ListIterData {
    // ext/dom/dom_iterators.c: iterator get_gc is NULL.
    fn gc_trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Some(o) = &self.list {
            visit(&Zval::Obj(o.clone()));
        }
    }
}
