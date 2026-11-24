//! The `BuiltinClass` registrations (methods) and the engine hook entry
//! points ext/dom needs (`dom_object_handlers` in php_dom.c).

use std::cell::Cell;
use std::rc::Rc;

use super::*;
use crate::builtins::{BuiltinClass, this_obj};
use crate::class::ClassEntry;
use crate::func::BuiltinFn;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::methods;

// ---- object creation -----------------------------------------------------------------------

/// Class names whose wrapper is a node, mapped to their `NodeKind`.
pub fn node_kind_for_class(lc: &[u8]) -> Option<NodeKind> {
    use LegacyKind as L;
    use ModernKind as M;
    Some(match lc {
        b"domnode" => NodeKind::Legacy(L::Node),
        b"domdocument" => NodeKind::Legacy(L::Document),
        b"domelement" => NodeKind::Legacy(L::Element),
        b"domattr" => NodeKind::Legacy(L::Attr),
        b"domtext" => NodeKind::Legacy(L::Text),
        b"domcdatasection" => NodeKind::Legacy(L::Cdata),
        b"domcomment" => NodeKind::Legacy(L::Comment),
        b"domcharacterdata" => NodeKind::Legacy(L::CharacterData),
        b"domdocumentfragment" => NodeKind::Legacy(L::DocumentFragment),
        b"domdocumenttype" => NodeKind::Legacy(L::DocumentType),
        b"domentity" => NodeKind::Legacy(L::Entity),
        b"domentityreference" => NodeKind::Legacy(L::EntityRef),
        b"domnotation" => NodeKind::Legacy(L::Notation),
        b"domprocessinginstruction" => NodeKind::Legacy(L::PI),
        b"domnamespacenode" => NodeKind::Legacy(L::NamespaceNode),
        b"dom\\node" => NodeKind::Modern(M::Node),
        b"dom\\document" => NodeKind::Modern(M::Document),
        b"dom\\xmldocument" => NodeKind::Modern(M::XMLDocument),
        b"dom\\htmldocument" => NodeKind::Modern(M::HTMLDocument),
        b"dom\\element" => NodeKind::Modern(M::Element),
        b"dom\\htmlelement" => NodeKind::Modern(M::Element),
        b"dom\\attr" => NodeKind::Modern(M::Attr),
        b"dom\\text" => NodeKind::Modern(M::Text),
        b"dom\\cdatasection" => NodeKind::Modern(M::Cdata),
        b"dom\\comment" => NodeKind::Modern(M::Comment),
        b"dom\\characterdata" => NodeKind::Modern(M::CharacterData),
        b"dom\\documentfragment" => NodeKind::Modern(M::DocumentFragment),
        b"dom\\documenttype" => NodeKind::Modern(M::DocumentType),
        b"dom\\entity" => NodeKind::Modern(M::Entity),
        b"dom\\entityreference" => NodeKind::Modern(M::EntityRef),
        b"dom\\notation" => NodeKind::Modern(M::Notation),
        b"dom\\processinginstruction" => NodeKind::Modern(M::PI),
        _ => return None,
    })
}

fn is_list_class(lc: &[u8]) -> bool {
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

/// The `NodeKind` for a class, walking up: a userland subclass of `DOMDocument`
/// is a document too.
pub fn kind_for_ce(ce: &ClassEntry) -> Option<NodeKind> {
    let mut cur = ce;
    loop {
        if let Some(kind) = node_kind_for_class(cur.lcname.as_bytes()) {
            return Some(kind);
        }
        cur = cur.parent.as_deref()?;
    }
}

fn create(_vm: &mut Vm, ce: &Rc<ClassEntry>) -> Extra {
    let lc = ce.lcname.as_bytes().to_vec();
    if let Some(kind) = kind_for_ce(ce) {
        return Extra::Native(Box::new(NodeData {
            node: Cell::new(std::ptr::null_mut()),
            doc: DocRef::new(std::ptr::null_mut(), kind.is_modern()),
            kind,
            class_list: None,
            children_list: None,
            namespace_owner: None,
        }));
    }
    if is_list_class(&lc) || lc == b"dom\\tokenlist" {
        return super::nodelist::list_create_extra();
    }
    if lc == b"dom\\xpath" || ce.is_subclass_of_name(b"domxpath") {
        return super::xpath::create_extra();
    }
    Extra::None
}

// ---- engine hooks ---------------------------------------------------------------------------

/// `dom_read_property`.
pub fn read_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<Zval> {
    if is_dom_node(o) {
        return node::read_property(vm, o, name.as_bytes());
    }
    if super::nodelist::is_list(o) {
        return match name.as_bytes() {
            b"length" => Some(Zval::Long(super::nodelist::list_length(vm, o))),
            b"value" if super::nodelist::is_token_list(o) => Some(super::nodelist::token_value(o)),
            _ => None,
        };
    }
    super::xpath::read_property(vm, o, name.as_bytes())
}

/// `dom_write_property`: routes the value into `write_dom_property`.
pub fn write_property(vm: &mut Vm, o: &ZObj, name: &ZStr, v: &Zval) -> Option<Option<Zval>> {
    if let Some(result) = super::xpath::write_property(vm, o, name, v) {
        return Some(result);
    }
    if super::nodelist::is_token_list(o) && name.as_bytes() == b"value" {
        return Some(coerce_string_property(vm, o, name, v).and_then(|value| {
            if value.as_bytes().contains(&0) {
                vm.value_error("Value must not contain any null bytes");
                return None;
            }
            let elem = super::nodelist::list_data(o, |d| d.live().0)?;
            if !elem.is_null() {
                super::nodelist::set_token_value(o, elem, value.as_bytes());
            }
            Some(Zval::Str(value))
        }));
    }
    if !is_dom_node(o) {
        return None;
    }
    let kind = kind_of(o);
    let h = node::prop_handler(kind, name.as_bytes())?;
    use node::Handler::*;
    let readonly_content = match (kind, h) {
        (NodeKind::Legacy(LegacyKind::NamespaceNode), NodeValue) => true,
        (NodeKind::Modern(kind), NodeValue) => !matches!(
            kind,
            ModernKind::Attr
                | ModernKind::Text
                | ModernKind::Cdata
                | ModernKind::Comment
                | ModernKind::PI
        ),
        (NodeKind::Modern(kind), TextContent) => !matches!(
            kind,
            ModernKind::Attr
                | ModernKind::Text
                | ModernKind::Cdata
                | ModernKind::Comment
                | ModernKind::PI
                | ModernKind::Element
                | ModernKind::DocumentFragment
        ),
        _ => false,
    };
    // `DOMEntity` registers only readers for these two, and the modern classes
    // register no `prefix` writer
    let entity_readonly = (matches!(kind, NodeKind::Legacy(LegacyKind::Entity))
        && matches!(h, Encoding | Version))
        || (kind.is_modern() && h == Prefix);
    if !node::prop_writable(h) || entity_readonly || readonly_content {
        vm.plain_error(format!(
            "Cannot modify readonly property {}::${}",
            o.class_name().to_string_lossy(),
            name.to_string_lossy()
        ));
        return Some(None);
    }
    // `dom_write_property` verifies the declared type of every property
    // handler before calling it (`zend_verify_property_type`)
    if let Some(info) = o.ce().props.get(name)
        && let Some(ty) = &info.ty
    {
        return Some(vm.coerce_prop_value(info, ty, v.clone()).map(|value| {
            super::write_dom_property(vm, o, h, &value);
            value
        }));
    }
    super::write_dom_property(vm, o, h, v);
    Some(Some(v.clone()))
}

fn coerce_string_property(vm: &mut Vm, o: &ZObj, name: &ZStr, v: &Zval) -> Option<ZStr> {
    let info = o.ce().props.get(name)?;
    let value = vm.coerce_prop_value(info, info.ty.as_ref()?, v.clone())?;
    match value {
        Zval::Str(value) => Some(value),
        _ => None,
    }
}

/// `dom_property_exists`.
pub fn property_exists(o: &ZObj, name: &ZStr) -> Option<bool> {
    if is_dom_node(o) {
        return node::prop_handler(kind_of(o), name.as_bytes()).map(|_| true);
    }
    if super::nodelist::is_list(o) {
        return (name.as_bytes() == b"length"
            || (name.as_bytes() == b"value" && super::nodelist::is_token_list(o)))
        .then_some(true);
    }
    None
}

/// `dom_has_property` (isset/empty).
pub fn has_property(vm: &mut Vm, o: &ZObj, name: &ZStr, check_empty: bool) -> Option<bool> {
    if !is_dom_node(o) && !super::nodelist::is_list(o) {
        return None;
    }
    let v = read_property(vm, o, name)?;
    // `dom_property_exists`: the handler returns the final isset()/empty()
    // answer, so `empty($list->length)` is "the value is falsy"
    Some(if check_empty {
        !crate::vm::ops::truthy(&v)
    } else {
        !v.is_null()
    })
}

/// `dom_unset_property`.
pub fn unset_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> bool {
    if !is_dom_node(o) {
        return false;
    }
    if node::prop_handler(kind_of(o), name.as_bytes()).is_none() {
        return false;
    }
    vm.plain_error(format!(
        "Cannot unset {}::${}",
        o.class_name().to_string_lossy(),
        name.to_string_lossy()
    ));
    true
}

/// `dom_get_property_ptr_ptr`: a handler property has no slot.
pub fn prop_ptr_has_no_slot(o: &ZObj, name: &ZStr) -> bool {
    is_dom_node(o) && node::prop_handler(kind_of(o), name.as_bytes()).is_some()
}

/// Does `debug_props` answer for this object? Checked before snapshotting the
/// std properties, because the handler reads may cache new ones.
pub fn is_debug_target(o: &ZObj) -> bool {
    super::xpath::is_xpath(o) || is_dom_node(o) || super::nodelist::is_list(o)
}

/// `dom_get_debug_info`.
pub fn debug_props(
    vm: &mut Vm,
    o: &ZObj,
) -> Option<Vec<(crate::array::Key, Zval, Option<String>)>> {
    if super::xpath::is_xpath(o) {
        let mut props = Vec::new();
        if matches!(
            super::xpath::read_property(vm, o, b"document"),
            Some(Zval::Obj(_))
        ) {
            props.push((
                crate::array::Key::from("document"),
                Zval::Str(ZStr::from("(object value omitted)")),
                None,
            ));
        }
        if let Some(value) = super::xpath::read_property(vm, o, b"registerNodeNamespaces") {
            props.push((
                crate::array::Key::from("registerNodeNamespaces"),
                value,
                None,
            ));
        }
        return Some(props);
    }
    if is_dom_node(o) {
        let kind = kind_of(o);
        if kind.is_unset() {
            return Some(Vec::new());
        }
        // every node handler fails on an object without a node: the dump ends
        // up empty and the pending Invalid State Error surfaces from var_dump
        if node_of(o).is_none() {
            node::throw_err(vm, o, node::DomErr::InvalidState);
            return Some(Vec::new());
        }
        let names = node::handler_names(kind);
        let mut out = Vec::new();
        for n in names {
            // The ownerDocument reader fails for document-less nodes, so
            // dom_get_debug_info omits that virtual property.
            if n == b"ownerDocument"
                && node_of(o).is_some_and(|node| {
                    !matches!(node_type(node), XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE)
                        && unsafe { ffi::php_dom_shim_node_doc(node) }.is_null()
                })
            {
                continue;
            }
            let v = node::read_property_quiet(vm, o, n).unwrap_or(Zval::Null);
            if vm.exception.is_some() {
                vm.exception = None;
            }
            let v = match v {
                Zval::Obj(_) => Zval::Str(ZStr::from("(object value omitted)")),
                other => other,
            };
            out.push((crate::array::Key::Str(ZStr::from_slice(n)), v, None));
        }
        return Some(out);
    }
    if super::nodelist::is_list(o) {
        let len = super::nodelist::list_length(vm, o);
        let mut props = vec![(
            crate::array::Key::Str(ZStr::from("length")),
            Zval::Long(len),
            None,
        )];
        if super::nodelist::is_token_list(o) {
            props.push((
                crate::array::Key::Str(ZStr::from("value")),
                super::nodelist::token_value(o),
                None,
            ));
        }
        return Some(props);
    }
    None
}

/// `dom_objects_store_clone_obj`, as the engine's `clone_extra` hook: the
/// clone keeps the source's class, so the node kind comes from the class.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    if !is_dom_node(o) {
        return None;
    }
    let nodep = node_of(o)?;
    let kind = kind_for_ce(o.ce())?;
    let doc = docref_of(o)?;
    let t = node_type(nodep);
    let mut namespace_owner = None;
    if matches!(t, XML_ELEMENT_DECL | XML_ATTRIBUTE_DECL | XML_ENTITY_DECL) {
        return Some(create(vm, o.ce()));
    }
    let is_doc = t == XML_DOCUMENT_NODE || t == XML_HTML_DOCUMENT_NODE;
    let cloned: *mut ffi::xmlNode = if kind == NodeKind::Legacy(LegacyKind::NamespaceNode) {
        namespace_owner = o
            .native(|data: &mut NodeData| data.namespace_owner.clone())
            .flatten();
        unsafe { ffi::php_dom_shim_fake_ns_decl(node_ns(nodep), doc.ptr()) }
    } else if is_doc {
        super::copy_document(nodep.cast(), doc.modern.get()).cast()
    } else if t == XML_DTD_NODE {
        // `dom_clone_node`: `xmlDocCopyNode` has no DTD case
        let dtd = unsafe { ffi::xmlCopyDtd(nodep.cast()) };
        if !dtd.is_null() {
            unsafe { ffi::xmlSetTreeDoc(dtd.cast(), doc.ptr()) };
        }
        dtd.cast()
    } else if doc.modern.get() && !doc.ptr().is_null() {
        super::copy_modern_node(nodep, doc.ptr(), true)
    } else {
        unsafe { ffi::xmlDocCopyNode(nodep, doc.ptr(), 1) }
    };
    if cloned.is_null() {
        return None;
    }
    let newdoc = if is_doc {
        // `dom_copy_document_ref`: the clone keeps the document switches
        let nd = DocRef::new(cloned as *mut ffi::xmlDoc, doc.modern.get());
        *nd.props.borrow_mut() = doc.props.borrow().clone();
        nd.classmap.borrow_mut().clone_from(&doc.classmap.borrow());
        nd.class_type.set(doc.class_type.get());
        nd
    } else {
        doc.clone()
    };
    Some(Extra::Native(Box::new(NodeData {
        node: Cell::new(cloned),
        doc: newdoc,
        kind,
        class_list: None,
        children_list: None,
        namespace_owner,
    })))
}

// ---- the classes -----------------------------------------------------------------------------

macro_rules! node_class {
    ($name:literal, $methods:expr) => {
        BuiltinClass {
            name: $name,
            methods: $methods,
            create: Some(create),
            no_new: false,
            no_clone: false,
            inherit_to_implementors: false,
            on_inherit: None,
            ctor_error: None,
        }
    };
}

pub static DOM_NODE: BuiltinClass = node_class!("domnode", NODE_METHODS);

pub const NODE_METHODS: &[(&str, BuiltinFn)] = &[
    ("appendchild", methods::m_append_child),
    ("insertbefore", methods::m_insert_before),
    ("removechild", methods::m_remove_child),
    ("replacechild", methods::m_replace_child),
    ("haschildnodes", methods::m_has_child_nodes),
    ("hasattributes", methods::m_has_attributes),
    ("clonenode", methods::m_clone_node),
    ("getlineno", methods::m_get_line_no),
    ("getnodepath", methods::m_get_node_path),
    ("c14n", methods::m_c14n),
    ("c14nfile", methods::m_c14n_file),
    ("issamenode", methods::m_is_same_node),
    ("isequalnode", methods::m_is_equal_node),
    ("issupported", methods::m_is_supported),
    ("lookupnamespaceuri", methods::m_lookup_namespace_uri),
    ("lookupprefix", methods::m_lookup_prefix),
    ("isdefaultnamespace", methods::m_is_default_namespace),
    ("normalize", methods::m_normalize),
    ("contains", methods::m_contains),
    ("getrootnode", methods::m_get_root_node),
    (
        "comparedocumentposition",
        methods::m_compare_document_position,
    ),
    ("__sleep", methods::m_sleep),
    ("__wakeup", methods::m_wakeup),
];

pub static DOM_DOCUMENT: BuiltinClass = node_class!("domdocument", DOCUMENT_METHODS);

pub const DOCUMENT_METHODS: &[(&str, BuiltinFn)] = &[
    ("__construct", methods::doc_construct),
    ("loadxml", methods::doc_load_xml),
    ("load", methods::doc_load),
    ("savexml", methods::doc_save_xml),
    ("savehtml", methods::doc_save_html),
    ("savehtmlfile", methods::doc_save_html_file),
    ("save", methods::doc_save),
    ("createelement", methods::doc_create_element),
    ("createelementns", methods::doc_create_element_ns),
    ("createtextnode", methods::doc_create_text_node),
    ("createcomment", methods::doc_create_comment),
    ("createcdatasection", methods::doc_create_cdata_section),
    ("createprocessinginstruction", methods::doc_create_pi),
    ("createdocumentfragment", methods::doc_create_fragment),
    ("createattribute", methods::doc_create_attribute),
    ("createattributens", methods::doc_create_attribute_ns),
    (
        "createentityreference",
        methods::doc_create_entity_reference,
    ),
    (
        "getelementsbytagname",
        methods::doc_get_elements_by_tag_name,
    ),
    (
        "getelementsbytagnamens",
        methods::doc_get_elements_by_tag_name_ns,
    ),
    ("getelementbyid", methods::doc_get_element_by_id),
    ("importnode", methods::doc_import_node),
    ("registernodeclass", methods::doc_register_node_class),
    ("validate", methods::doc_validate),
    ("xinclude", methods::doc_xinclude),
    ("adoptnode", methods::doc_adopt_node),
    ("append", methods::doc_append),
    ("prepend", methods::doc_prepend),
    ("replacechildren", methods::doc_replace_children),
    ("loadhtml", methods::doc_load_html),
    ("loadhtmlfile", methods::doc_load_html_file),
    ("normalizedocument", methods::doc_normalize_document),
    ("importlegacynode", methods::doc_import_legacy_node),
    ("schemavalidate", methods::doc_schema_validate),
    ("schemavalidatesource", methods::doc_schema_validate_source),
    ("relaxngvalidate", methods::doc_relaxng_validate),
    (
        "relaxngvalidatesource",
        methods::doc_relaxng_validate_source,
    ),
];

pub static DOM_ELEMENT: BuiltinClass = node_class!("domelement", ELEMENT_METHODS);

pub const ELEMENT_METHODS: &[(&str, BuiltinFn)] = &[
    ("__construct", methods::element_construct),
    ("getattribute", methods::element_get_attribute),
    ("setattribute", methods::element_set_attribute),
    ("removeattribute", methods::element_remove_attribute),
    ("hasattribute", methods::element_has_attribute),
    ("getattributens", methods::element_get_attribute_ns),
    ("setattributens", methods::element_set_attribute_ns),
    ("removeattributens", methods::element_remove_attribute_ns),
    ("hasattributens", methods::element_has_attribute_ns),
    ("getattributenode", methods::element_get_attribute_node),
    ("setattributenode", methods::element_set_attribute_node),
    (
        "removeattributenode",
        methods::element_remove_attribute_node,
    ),
    ("setattributenodens", methods::element_set_attribute_node),
    ("getattributenodens", methods::element_get_attribute_node_ns),
    ("getattributenames", methods::element_get_attribute_names),
    (
        "getelementsbytagname",
        methods::element_get_elements_by_tag_name,
    ),
    (
        "getelementsbytagnamens",
        methods::element_get_elements_by_tag_name_ns,
    ),
    ("queryselector", methods::parent_node_query_selector),
    ("queryselectorall", methods::parent_node_query_selector_all),
    ("matches", methods::element_matches),
    ("closest", methods::element_closest),
    ("toggleattribute", methods::element_toggle_attribute),
    ("setidattribute", methods::element_set_id_attribute),
    ("setidattributens", methods::element_set_id_attribute_ns),
    ("setidattributenode", methods::element_set_id_attribute_node),
    ("remove", methods::child_node_remove),
    ("before", methods::child_node_before),
    ("after", methods::child_node_after),
    ("replacewith", methods::child_node_replace_with),
    ("append", methods::parent_node_append),
    ("prepend", methods::parent_node_prepend),
    ("replacechildren", methods::parent_node_replace_children),
    (
        "insertadjacentelement",
        methods::element_insert_adjacent_element,
    ),
    ("insertadjacenttext", methods::element_insert_adjacent_text),
];

/// The modern `Dom\XMLDocument` / `Dom\HTMLDocument` factories and helpers.
pub static DOM_XML_DOCUMENT: BuiltinClass = BuiltinClass {
    name: "dom\\xmldocument",
    methods: &[
        ("createempty", methods::xml_document_create_empty),
        ("createfromstring", methods::xml_document_create_from_string),
        ("createfromfile", methods::xml_document_create_from_file),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DOM_HTML_DOCUMENT: BuiltinClass = BuiltinClass {
    name: "dom\\htmldocument",
    methods: &[
        ("createempty", methods::html_document_create_empty),
        (
            "createfromstring",
            methods::html_document_create_from_string,
        ),
        ("createfromfile", methods::html_document_create_from_file),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DOM_ELEMENT_MODERN: BuiltinClass = BuiltinClass {
    name: "dom\\element",
    methods: &[
        ("getattribute", methods::element_get_attribute),
        ("setattribute", methods::element_set_attribute),
        ("removeattribute", methods::element_remove_attribute),
        ("hasattribute", methods::element_has_attribute),
        ("getattributens", methods::element_get_attribute_ns),
        ("setattributens", methods::element_set_attribute_ns),
        ("removeattributens", methods::element_remove_attribute_ns),
        ("hasattributens", methods::element_has_attribute_ns),
        ("getattributenode", methods::element_get_attribute_node),
        ("setattributenode", methods::element_set_attribute_node),
        (
            "removeattributenode",
            methods::element_remove_attribute_node,
        ),
        ("setattributenodens", methods::element_set_attribute_node),
        ("getattributenodens", methods::element_get_attribute_node_ns),
        ("getattributenames", methods::element_get_attribute_names),
        (
            "getelementsbytagname",
            methods::element_get_elements_by_tag_name,
        ),
        (
            "getelementsbytagnamens",
            methods::element_get_elements_by_tag_name_ns,
        ),
        (
            "getelementsbyclassname",
            methods::element_get_elements_by_class_name,
        ),
        ("toggleattribute", methods::element_toggle_attribute),
        ("remove", methods::child_node_remove),
        ("before", methods::child_node_before),
        ("after", methods::child_node_after),
        ("replacewith", methods::child_node_replace_with),
        ("append", methods::parent_node_append),
        ("prepend", methods::parent_node_prepend),
        ("replacechildren", methods::parent_node_replace_children),
        (
            "insertadjacentelement",
            methods::element_insert_adjacent_element,
        ),
        ("insertadjacenttext", methods::element_insert_adjacent_text),
        ("insertadjacenthtml", methods::element_insert_adjacent_html),
        ("rename", methods::node_rename),
        (
            "getinscopenamespaces",
            methods::element_get_in_scope_namespaces,
        ),
        (
            "getdescendantnamespaces",
            methods::element_get_descendant_namespaces,
        ),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DOM_HTMLELEMENT: BuiltinClass = BuiltinClass {
    name: "dom\\htmlelement",
    methods: DOM_ELEMENT_MODERN.methods,
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DOM_ATTR: BuiltinClass = node_class!(
    "domattr",
    &[
        ("__construct", methods::attr_construct),
        ("isid", methods::attr_is_id)
    ]
);

pub static DOM_TEXT: BuiltinClass = node_class!("domtext", TEXT_METHODS);

pub const TEXT_METHODS: &[(&str, BuiltinFn)] = &[
    ("__construct", methods::text_construct),
    ("splittext", methods::text_split_text),
    ("iswhitespaceinelementcontent", methods::text_is_whitespace),
    ("iselementcontentwhitespace", methods::text_is_whitespace),
];

pub static DOM_COMMENT: BuiltinClass =
    node_class!("domcomment", &[("__construct", methods::comment_construct)]);

pub static DOM_CDATA: BuiltinClass = node_class!(
    "domcdatasection",
    &[("__construct", methods::cdata_construct)]
);

pub static DOM_CHARACTERDATA: BuiltinClass = node_class!("domcharacterdata", CD_METHODS);

pub const CD_METHODS: &[(&str, BuiltinFn)] = &[
    ("appenddata", methods::cd_append_data),
    ("substringdata", methods::cd_substring_data),
    ("insertdata", methods::cd_insert_data),
    ("deletedata", methods::cd_delete_data),
    ("replacedata", methods::cd_replace_data),
    ("remove", methods::child_node_remove),
    ("before", methods::child_node_before),
    ("after", methods::child_node_after),
    ("replacewith", methods::child_node_replace_with),
];

pub static DOM_FRAGMENT: BuiltinClass = node_class!(
    "domdocumentfragment",
    &[
        ("__construct", methods::fragment_construct),
        ("appendxml", methods::fragment_append_xml),
        ("append", methods::parent_node_append),
        ("prepend", methods::parent_node_prepend),
        ("replacechildren", methods::parent_node_replace_children),
    ]
);

pub static DOM_DOCUMENT_TYPE: BuiltinClass = node_class!("domdocumenttype", &[]);
pub static DOM_ENTITY: BuiltinClass = node_class!("domentity", &[]);
pub static DOM_NOTATION: BuiltinClass = node_class!("domnotation", &[]);
pub static DOM_ENTITY_REF: BuiltinClass = node_class!(
    "domentityreference",
    &[("__construct", methods::entity_ref_construct)]
);
pub static DOM_PI: BuiltinClass = node_class!(
    "domprocessinginstruction",
    &[("__construct", methods::pi_construct)]
);
pub static DOM_NAMESPACE_NODE: BuiltinClass = node_class!(
    "domnamespacenode",
    &[
        ("__sleep", methods::m_sleep),
        ("__wakeup", methods::m_wakeup)
    ]
);

// The modern `Dom\` node classes share the legacy method tables and node
// state; without their own registration a wrapper has no native node at all
// and every property read reports an uninitialised typed property.
pub static DOM_NODE_MODERN: BuiltinClass = node_class!(
    "dom\\node",
    &[("__construct", methods::modern_node_construct)]
);

pub static DOM_DOCUMENT_MODERN: BuiltinClass = node_class!(
    "dom\\document",
    &[("createattribute", methods::doc_create_attribute)]
);

pub static DOM_FRAGMENT_MODERN: BuiltinClass = node_class!(
    "dom\\documentfragment",
    &[
        ("append", methods::parent_node_append),
        ("prepend", methods::parent_node_prepend),
        ("replacechildren", methods::parent_node_replace_children),
    ]
);

pub static DOM_CHARACTERDATA_MODERN: BuiltinClass = node_class!("dom\\characterdata", CD_METHODS);

pub static DOM_TEXT_MODERN: BuiltinClass = node_class!("dom\\text", TEXT_METHODS);

pub static DOM_CDATA_MODERN: BuiltinClass = node_class!("dom\\cdatasection", &[]);

pub static DOM_COMMENT_MODERN: BuiltinClass = node_class!("dom\\comment", &[]);

pub static DOM_PI_MODERN: BuiltinClass = node_class!("dom\\processinginstruction", &[]);

pub static DOM_ATTR_MODERN: BuiltinClass = node_class!(
    "dom\\attr",
    &[
        ("isid", methods::attr_is_id),
        ("rename", methods::node_rename)
    ]
);

pub static DOM_DOCUMENT_TYPE_MODERN: BuiltinClass = node_class!("dom\\documenttype", &[]);

pub static DOM_ENTITY_MODERN: BuiltinClass = node_class!("dom\\entity", &[]);
pub static DOM_ENTITY_REF_MODERN: BuiltinClass = node_class!("dom\\entityreference", &[]);
pub static DOM_NOTATION_MODERN: BuiltinClass = node_class!("dom\\notation", &[]);

// ---- list classes ---------------------------------------------------------------------------

fn list_create_hook(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    super::nodelist::list_create_extra()
}

pub static DOM_NODELIST: BuiltinClass = BuiltinClass {
    name: "domnodelist",
    methods: &[
        ("item", methods::list_item),
        ("count", methods::list_count),
        ("getiterator", methods::list_get_iterator),
    ],
    create: Some(list_create_hook),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

/// The modern list classes: same behaviour, different base names.
macro_rules! list_class {
    ($name:literal, $methods:expr) => {
        list_class!($name, $methods, false)
    };
    ($name:literal, $methods:expr, $no_clone:expr) => {
        BuiltinClass {
            name: $name,
            methods: $methods,
            create: Some(list_create_hook),
            no_new: false,
            no_clone: $no_clone,
            inherit_to_implementors: false,
            on_inherit: None,
            ctor_error: None,
        }
    };
}

pub static DOM_NODELIST_MODERN: BuiltinClass = list_class!(
    "dom\\nodelist",
    &[
        ("item", methods::list_item),
        ("count", methods::list_count),
        ("getiterator", methods::list_get_iterator),
    ],
    true
);

pub static DOM_NAMEDNODEMAP_MODERN: BuiltinClass = list_class!(
    "dom\\namednodemap",
    &[
        ("item", methods::list_item),
        ("count", methods::list_count),
        ("getiterator", methods::list_get_iterator),
        ("getnameditem", methods::map_get_named_item),
        ("getnameditemns", methods::map_get_named_item_ns),
    ],
    true
);

pub static DOM_DTD_NAMEDNODEMAP: BuiltinClass = list_class!(
    "dom\\dtdnamednodemap",
    &[
        ("item", methods::list_item),
        ("count", methods::list_count),
        ("getiterator", methods::list_get_iterator),
        ("getnameditem", methods::map_get_named_item),
        ("getnameditemns", methods::map_get_named_item_ns),
    ],
    true
);

pub static DOM_HTML_COLLECTION: BuiltinClass = list_class!(
    "dom\\htmlcollection",
    &[
        ("item", methods::list_item),
        ("nameditem", methods::collection_named_item),
        ("count", methods::list_count),
        ("getiterator", methods::list_get_iterator),
    ],
    true
);

pub static DOM_TOKEN_LIST: BuiltinClass = list_class!(
    "dom\\tokenlist",
    &[
        ("item", methods::token_list_item),
        ("contains", methods::token_list_contains),
        ("add", methods::token_list_add),
        ("remove", methods::token_list_remove),
        ("toggle", methods::token_list_toggle),
        ("replace", methods::token_list_replace),
        ("supports", methods::token_list_supports),
        ("count", methods::list_count),
        ("getiterator", methods::list_get_iterator),
    ],
    true
);

pub static DOM_NAMESPACE_INFO: BuiltinClass = BuiltinClass {
    name: "dom\\namespaceinfo",
    methods: &[],
    create: None,
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DOM_IMPLEMENTATION_MODERN: BuiltinClass = BuiltinClass {
    name: "dom\\implementation",
    methods: &[
        ("createdocumenttype", methods::impl_create_document_type),
        ("createdocument", methods::impl_create_document),
        ("createhtmldocument", methods::impl_create_html_document),
    ],
    create: None,
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DOM_XPATH_MODERN: BuiltinClass = BuiltinClass {
    name: "dom\\xpath",
    methods: DOM_XPATH.methods,
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DOM_NAMEDNODEMAP: BuiltinClass = BuiltinClass {
    name: "domnamednodemap",
    methods: &[
        ("item", methods::list_item),
        ("count", methods::list_count),
        ("getiterator", methods::list_get_iterator),
        ("getnameditem", methods::map_get_named_item),
        ("getnameditemns", methods::map_get_named_item_ns),
    ],
    create: Some(list_create_hook),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// ---- the InternalIterator a list hands out ---------------------------------------------------

pub static DOM_LIST_ITERATOR: BuiltinClass = BuiltinClass {
    name: "internaliterator_dom",
    methods: &[
        ("current", methods::iter_current),
        ("key", methods::iter_key),
        ("next", methods::iter_next),
        ("valid", methods::iter_valid),
        ("rewind", methods::iter_rewind),
        ("__construct", methods::iter_construct),
    ],
    create: Some(list_create_hook),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// ---- XPath / Implementation / DOMException ---------------------------------------------------

pub static DOM_XPATH: BuiltinClass = BuiltinClass {
    name: "domxpath",
    methods: &[
        ("__construct", methods::xpath_construct),
        ("evaluate", methods::xpath_evaluate),
        ("query", methods::xpath_query),
        ("registernamespace", methods::xpath_register_namespace),
        (
            "registerphpfunctions",
            methods::xpath_register_php_functions,
        ),
        (
            "registerphpfunctionns",
            methods::xpath_register_php_function_ns,
        ),
        ("quote", methods::xpath_quote),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DOM_IMPLEMENTATION: BuiltinClass = BuiltinClass {
    name: "domimplementation",
    methods: &[
        ("hasfeature", methods::impl_has_feature),
        ("createdocumenttype", methods::impl_create_document_type),
        ("createdocument", methods::impl_create_document),
    ],
    create: None,
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DOM_EXCEPTION: BuiltinClass = BuiltinClass {
    name: "domexception",
    methods: &[],
    create: None,
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

/// `DOMNode::__construct` refusals and node constructors that build a
/// standalone node (no document).
pub fn this_node(vm: &mut Vm) -> Option<(ZObj, *mut ffi::xmlNode)> {
    let o = this_obj(vm)?;
    let n = node_of(&o)?;
    Some((o, n))
}
