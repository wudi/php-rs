//! The `DOMNode` / `Dom\Node` property handlers and the tree methods
//! (`ext/dom/node.c`, `php_dom.c`'s `dom_*_read` functions).
//!
//! Property reads on a node go through `read_property`, which dispatches on
//! the wrapper's registration order exactly like the C `dom_prop_handler`
//! tables: the class-specific table first, then the base node table.

use std::rc::Rc;

use super::*;
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

// ---- error codes ---------------------------------------------------------------------------

/// `dom_exception_code` (ext/dom/domexception.h)
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DomErr {
    IndexSize = 1,
    StringSize = 2,
    HierarchyRequest = 3,
    WrongDocument = 4,
    InvalidCharacter = 5,
    NoDataAllowed = 6,
    NoModificationAllowed = 7,
    NotFound = 8,
    NotSupported = 9,
    InuseAttribute = 10,
    InvalidState = 11,
    Syntax = 12,
    InvalidModification = 13,
    Namespace = 14,
    InvalidAccess = 15,
    Validation = 16,
}

impl DomErr {
    /// `php_dom_throw_error`'s message table.
    pub fn message(self) -> &'static str {
        match self {
            DomErr::IndexSize => "Index Size Error",
            DomErr::StringSize => "DOM String Size Error",
            DomErr::HierarchyRequest => "Hierarchy Request Error",
            DomErr::WrongDocument => "Wrong Document Error",
            DomErr::InvalidCharacter => "Invalid Character Error",
            DomErr::NoDataAllowed => "No Data Allowed Error",
            DomErr::NoModificationAllowed => "No Modification Allowed Error",
            DomErr::NotFound => "Not Found Error",
            DomErr::NotSupported => "Not Supported Error",
            DomErr::InuseAttribute => "Inuse Attribute Error",
            DomErr::InvalidState => "Invalid State Error",
            DomErr::Syntax => "Syntax Error",
            DomErr::InvalidModification => "Invalid Modification Error",
            DomErr::Namespace => "Namespace Error",
            DomErr::InvalidAccess => "Invalid Access Error",
            DomErr::Validation => "Validation Error",
        }
    }
    pub fn code(self) -> i64 {
        self as i64
    }
}

/// `php_dom_throw_error`: a DOMException, or a warning when the document has
/// `strictErrorChecking` off.
pub fn throw_dom_err(vm: &mut Vm, err: DomErr, strict: bool) {
    throw_dom_err_msg(vm, err, err.message(), strict)
}

pub fn throw_dom_err_msg(vm: &mut Vm, err: DomErr, msg: &str, strict: bool) {
    if strict {
        vm.throw_error("DOMException", msg);
        if let Some(e) = vm.exception.clone() {
            crate::vm::errors::set_ex_prop(&e, crate::vm::errors::EX_CODE, Zval::Long(err.code()));
        }
    } else {
        // `php_error_docref(NULL, E_WARNING, ...)` names the running method
        let fname = vm.current_function_name();
        vm.docref_warning(&fname, msg.as_bytes());
    }
}

/// `dom_get_strict_error(document)`.
pub fn strict(vm: &Vm, o: &ZObj) -> bool {
    let _ = vm;
    docref_of(o).is_some_and(|d| d.props.borrow().stricterror)
}

pub fn throw_err(vm: &mut Vm, o: &ZObj, err: DomErr) {
    let s = strict(vm, o);
    throw_dom_err(vm, err, s)
}

/// `php_dom_throw_error_with_message`.
pub fn throw_err_msg(vm: &mut Vm, o: &ZObj, err: DomErr, msg: &str) {
    let s = strict(vm, o);
    throw_dom_err_msg(vm, err, msg, s)
}

// ---- wrapper construction ------------------------------------------------------------------

/// The `class` for a node type, matching `php_dom_create_object`'s switch.
pub(crate) fn class_for_node(n: *mut ffi::xmlNode, modern: bool) -> (NodeKind, &'static str) {
    let t = node_type(n);
    if t == XML_NAMESPACE_DECL {
        return (
            NodeKind::Legacy(LegacyKind::NamespaceNode),
            "DOMNameSpaceNode",
        );
    }
    if modern {
        let (k, c) = match t {
            XML_DOCUMENT_NODE => (ModernKind::XMLDocument, "Dom\\XMLDocument"),
            XML_HTML_DOCUMENT_NODE => (ModernKind::HTMLDocument, "Dom\\HTMLDocument"),
            XML_DTD_NODE | XML_DOCUMENT_TYPE_NODE => {
                (ModernKind::DocumentType, "Dom\\DocumentType")
            }
            XML_ELEMENT_NODE => {
                // `dom_get_element_ce`: an element in the XHTML namespace is a
                // Dom\HTMLElement (the reference's `php_dom_ns_is_fast` check)
                if unsafe { ffi::php_dom_shim_ns_is_html(n) } != 0 {
                    (ModernKind::Element, "Dom\\HTMLElement")
                } else {
                    (ModernKind::Element, "Dom\\Element")
                }
            }
            XML_ATTRIBUTE_NODE => (ModernKind::Attr, "Dom\\Attr"),
            XML_TEXT_NODE => (ModernKind::Text, "Dom\\Text"),
            XML_COMMENT_NODE => (ModernKind::Comment, "Dom\\Comment"),
            XML_PI_NODE => (ModernKind::PI, "Dom\\ProcessingInstruction"),
            XML_ENTITY_REF_NODE => (ModernKind::EntityRef, "Dom\\EntityReference"),
            XML_ENTITY_DECL | XML_ELEMENT_DECL => (ModernKind::Entity, "Dom\\Entity"),
            XML_CDATA_SECTION_NODE => (ModernKind::Cdata, "Dom\\CDATASection"),
            XML_DOCUMENT_FRAG_NODE => (ModernKind::DocumentFragment, "Dom\\DocumentFragment"),
            XML_NOTATION_NODE => (ModernKind::Notation, "Dom\\Notation"),
            _ => (ModernKind::Node, "Dom\\Node"),
        };
        (NodeKind::Modern(k), c)
    } else {
        let (k, c) = match t {
            XML_DOCUMENT_NODE => (LegacyKind::Document, "DOMDocument"),
            XML_HTML_DOCUMENT_NODE => (LegacyKind::Document, "DOMDocument"),
            XML_DTD_NODE | XML_DOCUMENT_TYPE_NODE => (LegacyKind::DocumentType, "DOMDocumentType"),
            XML_ELEMENT_NODE => (LegacyKind::Element, "DOMElement"),
            XML_ATTRIBUTE_NODE => (LegacyKind::Attr, "DOMAttr"),
            XML_TEXT_NODE => (LegacyKind::Text, "DOMText"),
            XML_COMMENT_NODE => (LegacyKind::Comment, "DOMComment"),
            XML_PI_NODE => (LegacyKind::PI, "DOMProcessingInstruction"),
            XML_ENTITY_REF_NODE => (LegacyKind::EntityRef, "DOMEntityReference"),
            XML_ENTITY_DECL | XML_ELEMENT_DECL => (LegacyKind::Entity, "DOMEntity"),
            XML_CDATA_SECTION_NODE => (LegacyKind::Cdata, "DOMCdataSection"),
            XML_DOCUMENT_FRAG_NODE => (LegacyKind::DocumentFragment, "DOMDocumentFragment"),
            XML_NOTATION_NODE => (LegacyKind::Notation, "DOMNotation"),
            _ => (LegacyKind::Node, "DOMNode"),
        };
        (NodeKind::Legacy(k), c)
    }
}

/// The class a wrapper for `node` gets: the document's `registerNodeClass`
/// override when one is registered for the base class.
pub fn class_for_node_in_doc(
    vm: &mut Vm,
    node: *mut ffi::xmlNode,
    doc: &Rc<DocRef>,
) -> Option<(NodeKind, Rc<crate::class::ClassEntry>)> {
    let (kind, base) = class_for_node(node, doc.modern.get());
    let lc = base.to_ascii_lowercase();
    let over = doc
        .classmap
        .borrow()
        .iter()
        .rev()
        .find(|(b, _)| b.as_slice() == lc.as_bytes())
        .map(|(_, c)| c.clone());
    let ce = match over {
        Some(name) => vm.find_class(&name)?,
        None => vm.find_class(base.as_bytes())?,
    };
    Some((kind, ce))
}

/// `php_dom_instantiate_object_helper`: a fresh wrapper for `node`.
pub fn wrap_node(
    vm: &mut Vm,
    node: *mut ffi::xmlNode,
    doc: Rc<DocRef>,
    kind: NodeKind,
    ce: &Rc<crate::class::ClassEntry>,
) -> Option<ZObj> {
    let o = vm.instantiate_raw(ce);
    o.native(|d: &mut NodeData| {
        d.node.set(node);
        d.doc = doc.clone();
        d.kind = kind;
    });
    remember_object(node, &o);
    Some(o)
}

/// `php_dom_create_object`: the object for `node`, reusing a live wrapper.
/// Returns `Zval::Null` for a null node (`php_dom_create_nullable_object`).
pub fn create_object_in(vm: &mut Vm, node: *mut ffi::xmlNode, doc: Rc<DocRef>) -> Zval {
    if node.is_null() {
        return Zval::Null;
    }
    if let Some(o) = cached_object(node) {
        return Zval::Obj(o);
    }
    let Some((kind, ce)) = class_for_node_in_doc(vm, node, &doc) else {
        return Zval::Null;
    };
    match wrap_node(vm, node, doc, kind, &ce) {
        Some(o) => Zval::Obj(o),
        None => Zval::Null,
    }
}

pub fn create_xpath_namespace(
    vm: &mut Vm,
    declaration: ffi::xmlNsPtr,
    owner: ffi::xmlNodePtr,
    doc: Rc<DocRef>,
) -> Zval {
    let owner_object = create_object_in(vm, owner, doc.clone());
    create_namespace_node(vm, declaration, owner_object, doc)
}

pub(crate) fn create_namespace_node(
    vm: &mut Vm,
    declaration: ffi::xmlNsPtr,
    owner: Zval,
    doc: Rc<DocRef>,
) -> Zval {
    let node = unsafe { ffi::php_dom_shim_fake_ns_decl(declaration, doc.ptr()) };
    if node.is_null() {
        return Zval::Null;
    }
    let result = create_object_in(vm, node, doc);
    if let Zval::Obj(object) = &result {
        object.native(|data: &mut NodeData| data.namespace_owner = Some(owner));
    } else {
        unsafe { ffi::php_dom_shim_free_fake_ns_decl(node) };
    }
    result
}

pub(super) fn namespace_parent(o: &ZObj) -> Option<ZObj> {
    o.native(|data: &mut NodeData| data.namespace_owner.clone())
        .flatten()
        .and_then(|owner| match owner {
            Zval::Obj(owner) if node_of(&owner).is_some() => Some(owner),
            _ => None,
        })
}

/// The wrapper for any node reachable from `owner`'s document.
pub fn create_related(vm: &mut Vm, node: *mut ffi::xmlNode, owner: &ZObj) -> Zval {
    let Some(doc) = docref_of(owner) else {
        return Zval::Null;
    };
    create_object_in(vm, node, doc)
}

pub fn create_related_opt(vm: &mut Vm, node: *mut ffi::xmlNode, owner: &ZObj) -> Zval {
    if node.is_null() {
        return Zval::Null;
    }
    create_related(vm, node, owner)
}

// ---- the property tables --------------------------------------------------------------------

/// Which property names a wrapper answers, per `DOM_REGISTER_PROP_HANDLER`
/// registration order in `PHP_MINIT_FUNCTION(dom)`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Handler {
    NodeName,
    NodeValue,
    NodeType,
    ParentNode,
    ParentElement,
    ChildNodes,
    FirstChild,
    LastChild,
    PrevSibling,
    NextSibling,
    Attributes,
    IsConnected,
    OwnerDocument,
    NamespaceUri,
    Prefix,
    LocalName,
    BaseUri,
    TextContent,
    // class-specific
    Doctype,
    Implementation,
    DocumentElement,
    ActualEncoding,
    Encoding,
    XmlEncoding,
    Standalone,
    Version,
    StrictErrorChecking,
    DocumentUri,
    Config,
    FormatOutput,
    ValidateOnParse,
    ResolveExternals,
    PreserveWhiteSpace,
    Recover,
    SubstituteEntities,
    FirstElementChild,
    LastElementChild,
    ChildElementCount,
    Children,
    Data,
    Length,
    PrevElementSibling,
    NextElementSibling,
    Name,
    Specified,
    Value,
    OwnerElement,
    SchemaTypeInfo,
    TagName,
    ClassName,
    Id,
    WholeText,
    PublicId,
    SystemId,
    InternalSubset,
    Entities,
    Notations,
    NotationName,
    Target,
    ClassList,
    InnerHtml,
    OuterHtml,
    SubstitutedNodeValue,
    Body,
    Head,
    Title,
}

/// Resolve a property name to its handler for a wrapper kind.
pub fn prop_handler(kind: NodeKind, name: &[u8]) -> Option<Handler> {
    use Handler::*;
    // class-specific tables come first; each then falls back to the base one
    let specific: &[(Handler, &[u8])] = match kind {
        NodeKind::Unset => return None,
        NodeKind::Legacy(l) => match l {
            LegacyKind::Document => &[
                (Doctype, b"doctype"),
                (Implementation, b"implementation"),
                (DocumentElement, b"documentElement"),
                (ActualEncoding, b"actualEncoding"),
                (Encoding, b"encoding"),
                (XmlEncoding, b"xmlEncoding"),
                (Standalone, b"standalone"),
                (Standalone, b"xmlStandalone"),
                (Version, b"version"),
                (Version, b"xmlVersion"),
                (StrictErrorChecking, b"strictErrorChecking"),
                (DocumentUri, b"documentURI"),
                (Config, b"config"),
                (FormatOutput, b"formatOutput"),
                (ValidateOnParse, b"validateOnParse"),
                (ResolveExternals, b"resolveExternals"),
                (PreserveWhiteSpace, b"preserveWhiteSpace"),
                (Recover, b"recover"),
                (SubstituteEntities, b"substituteEntities"),
                (FirstElementChild, b"firstElementChild"),
                (LastElementChild, b"lastElementChild"),
                (ChildElementCount, b"childElementCount"),
            ],
            LegacyKind::DocumentFragment => &[
                (FirstElementChild, b"firstElementChild"),
                (LastElementChild, b"lastElementChild"),
                (ChildElementCount, b"childElementCount"),
            ],
            LegacyKind::Element => &[
                (TagName, b"tagName"),
                (ClassName, b"className"),
                (Id, b"id"),
                (SchemaTypeInfo, b"schemaTypeInfo"),
                (FirstElementChild, b"firstElementChild"),
                (LastElementChild, b"lastElementChild"),
                (ChildElementCount, b"childElementCount"),
                (PrevElementSibling, b"previousElementSibling"),
                (NextElementSibling, b"nextElementSibling"),
            ],
            LegacyKind::Attr => &[
                (Name, b"name"),
                (Specified, b"specified"),
                (Value, b"value"),
                (OwnerElement, b"ownerElement"),
                (SchemaTypeInfo, b"schemaTypeInfo"),
            ],
            LegacyKind::Text | LegacyKind::Cdata => &[
                (WholeText, b"wholeText"),
                (Data, b"data"),
                (Length, b"length"),
                (PrevElementSibling, b"previousElementSibling"),
                (NextElementSibling, b"nextElementSibling"),
            ],
            LegacyKind::CharacterData | LegacyKind::Comment => &[
                (Data, b"data"),
                (Length, b"length"),
                (PrevElementSibling, b"previousElementSibling"),
                (NextElementSibling, b"nextElementSibling"),
            ],
            LegacyKind::DocumentType => &[
                (Name, b"name"),
                (Entities, b"entities"),
                (Notations, b"notations"),
                (PublicId, b"publicId"),
                (SystemId, b"systemId"),
                (InternalSubset, b"internalSubset"),
            ],
            LegacyKind::Notation => &[(PublicId, b"publicId"), (SystemId, b"systemId")],
            LegacyKind::Entity => &[
                (PublicId, b"publicId"),
                (SystemId, b"systemId"),
                (NotationName, b"notationName"),
                (ActualEncoding, b"actualEncoding"),
                (Encoding, b"encoding"),
                (Version, b"version"),
            ],
            LegacyKind::PI => &[(Target, b"target"), (Data, b"data")],
            _ => &[],
        },
        NodeKind::Modern(m) => match m {
            ModernKind::XMLDocument => &[
                // the reference registers the serialisation switches first, so
                // a `var_dump`/`get_properties` walk lists them first
                (XmlEncoding, b"xmlEncoding"),
                (Standalone, b"xmlStandalone"),
                (Version, b"xmlVersion"),
                (FormatOutput, b"formatOutput"),
                (Implementation, b"implementation"),
                (DocumentUri, b"URL"),
                (DocumentUri, b"documentURI"),
                (Encoding, b"characterSet"),
                (Encoding, b"charset"),
                (Encoding, b"inputEncoding"),
                (Doctype, b"doctype"),
                (DocumentElement, b"documentElement"),
                (Children, b"children"),
                (FirstElementChild, b"firstElementChild"),
                (LastElementChild, b"lastElementChild"),
                (ChildElementCount, b"childElementCount"),
                (Body, b"body"),
                (Head, b"head"),
                (Title, b"title"),
            ],
            ModernKind::HTMLDocument => &[
                (Doctype, b"doctype"),
                (Implementation, b"implementation"),
                (DocumentElement, b"documentElement"),
                (DocumentUri, b"URL"),
                (DocumentUri, b"documentURI"),
                (Encoding, b"characterSet"),
                (Encoding, b"charset"),
                (Encoding, b"inputEncoding"),
                (FirstElementChild, b"firstElementChild"),
                (LastElementChild, b"lastElementChild"),
                (ChildElementCount, b"childElementCount"),
                (Children, b"children"),
                (Body, b"body"),
                (Head, b"head"),
                (Title, b"title"),
            ],
            ModernKind::DocumentFragment => &[
                (Children, b"children"),
                (FirstElementChild, b"firstElementChild"),
                (LastElementChild, b"lastElementChild"),
                (ChildElementCount, b"childElementCount"),
            ],
            ModernKind::Element => &[
                (NamespaceUri, b"namespaceURI"),
                (Prefix, b"prefix"),
                (LocalName, b"localName"),
                (TagName, b"tagName"),
                (Id, b"id"),
                (ClassName, b"className"),
                (Children, b"children"),
                (FirstElementChild, b"firstElementChild"),
                (LastElementChild, b"lastElementChild"),
                (ChildElementCount, b"childElementCount"),
                (PrevElementSibling, b"previousElementSibling"),
                (NextElementSibling, b"nextElementSibling"),
                (Attributes, b"attributes"),
                (ClassList, b"classList"),
                (InnerHtml, b"innerHTML"),
                (OuterHtml, b"outerHTML"),
                (SubstitutedNodeValue, b"substitutedNodeValue"),
            ],
            ModernKind::Attr => &[
                (NamespaceUri, b"namespaceURI"),
                (Prefix, b"prefix"),
                (LocalName, b"localName"),
                (Name, b"name"),
                (Value, b"value"),
                (OwnerElement, b"ownerElement"),
                (Specified, b"specified"),
            ],
            ModernKind::Text | ModernKind::Cdata => &[
                (WholeText, b"wholeText"),
                (Data, b"data"),
                (Length, b"length"),
                (PrevElementSibling, b"previousElementSibling"),
                (NextElementSibling, b"nextElementSibling"),
            ],
            ModernKind::CharacterData | ModernKind::Comment => &[
                (Data, b"data"),
                (Length, b"length"),
                (PrevElementSibling, b"previousElementSibling"),
                (NextElementSibling, b"nextElementSibling"),
            ],
            ModernKind::DocumentType => &[
                (Name, b"name"),
                (Entities, b"entities"),
                (Notations, b"notations"),
                (PublicId, b"publicId"),
                (SystemId, b"systemId"),
                (InternalSubset, b"internalSubset"),
            ],
            ModernKind::Notation => &[(PublicId, b"publicId"), (SystemId, b"systemId")],
            ModernKind::Entity => &[
                (PublicId, b"publicId"),
                (SystemId, b"systemId"),
                (NotationName, b"notationName"),
            ],
            ModernKind::PI => &[(Target, b"target"), (Data, b"data")],
            _ => &[],
        },
    };
    if let Some((h, _)) = specific.iter().find(|(_, n)| *n == name) {
        return Some(*h);
    }
    // then the base node table (merged with zend_hash_merge, so it wins only
    // for names the specific table does not declare)
    let base: &[(Handler, &[u8])] = if kind.is_modern() {
        &[
            (NodeType, b"nodeType"),
            (NodeName, b"nodeName"),
            (BaseUri, b"baseURI"),
            (IsConnected, b"isConnected"),
            (OwnerDocument, b"ownerDocument"),
            (ParentNode, b"parentNode"),
            (ParentElement, b"parentElement"),
            (ChildNodes, b"childNodes"),
            (FirstChild, b"firstChild"),
            (LastChild, b"lastChild"),
            (PrevSibling, b"previousSibling"),
            (NextSibling, b"nextSibling"),
            (NodeValue, b"nodeValue"),
            (TextContent, b"textContent"),
        ]
    } else if matches!(kind, NodeKind::Legacy(LegacyKind::NamespaceNode)) {
        &[
            (NodeName, b"nodeName"),
            (NodeValue, b"nodeValue"),
            (NodeType, b"nodeType"),
            (Prefix, b"prefix"),
            (LocalName, b"localName"),
            (NamespaceUri, b"namespaceURI"),
            (IsConnected, b"isConnected"),
            (OwnerDocument, b"ownerDocument"),
            (ParentNode, b"parentNode"),
            (ParentElement, b"parentElement"),
        ]
    } else {
        &[
            (NodeName, b"nodeName"),
            (NodeValue, b"nodeValue"),
            (NodeType, b"nodeType"),
            (ParentNode, b"parentNode"),
            (ParentElement, b"parentElement"),
            (ChildNodes, b"childNodes"),
            (FirstChild, b"firstChild"),
            (LastChild, b"lastChild"),
            (PrevSibling, b"previousSibling"),
            (NextSibling, b"nextSibling"),
            (Attributes, b"attributes"),
            (IsConnected, b"isConnected"),
            (OwnerDocument, b"ownerDocument"),
            (NamespaceUri, b"namespaceURI"),
            (Prefix, b"prefix"),
            (LocalName, b"localName"),
            (BaseUri, b"baseURI"),
            (TextContent, b"textContent"),
        ]
    };
    base.iter().find(|(_, n)| *n == name).map(|(h, _)| *h)
}

/// Which handlers take a write (`dom_prop_handler::write_func` non-NULL).
pub fn prop_writable(h: Handler) -> bool {
    use Handler::*;
    matches!(
        h,
        NodeValue
            | Prefix
            | TextContent
            | Data
            | Value
            | ClassName
            | Id
            | Encoding
            | Standalone
            | Version
            | DocumentUri
            | FormatOutput
            | ValidateOnParse
            | ResolveExternals
            | PreserveWhiteSpace
            | Recover
            | SubstituteEntities
            | StrictErrorChecking
            | InnerHtml
            | OuterHtml
            | SubstitutedNodeValue
            | Title
            | Body
    )
}

// ---- property reads -------------------------------------------------------------------------

/// `dom_read_property`. Returns `None` when the name is not a dom handler
/// property (the std handler then runs).
pub fn read_property(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<Zval> {
    read_property_inner(vm, o, name, true)
}

/// `dom_get_debug_info` sets `DOM_G(suppress_warnings)`, so the dump skips the
/// deprecation notices the handlers would raise.
pub fn read_property_quiet(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<Zval> {
    read_property_inner(vm, o, name, false)
}

fn read_property_inner(vm: &mut Vm, o: &ZObj, name: &[u8], deprecate: bool) -> Option<Zval> {
    let kind = kind_of(o);
    let h = prop_handler(kind, name)?;
    // `dom_read_property`: a handler on an object with no node returns
    // SUCCESS with an uninitialized zval, which Zend reports as a read of an
    // uninitialised typed property. The reference instead throws
    // INVALID_STATE_ERR for every DOMNode subclass, which is what the tests
    // assert.
    if node_of(o).is_none() {
        throw_err(vm, o, DomErr::InvalidState);
        return Some(Zval::Null);
    }
    // `PHP_DOM_DEPRECATED_PROPERTY`
    if deprecate {
        match (kind, name) {
            (NodeKind::Legacy(LegacyKind::Document), b"config") => {
                vm.deprecated("Property DOMDocument::$config is deprecated")
            }
            (NodeKind::Legacy(LegacyKind::Document), b"actualEncoding") => {
                vm.deprecated("Property DOMDocument::$actualEncoding is deprecated")
            }
            (
                NodeKind::Legacy(LegacyKind::Entity),
                b"actualEncoding" | b"encoding" | b"version",
            ) => vm.deprecated(format!(
                "Property DOMEntity::${} is deprecated",
                String::from_utf8_lossy(name)
            )),
            _ => {}
        }
    }
    Some(read_handler(vm, o, kind, h, name))
}

fn read_handler(vm: &mut Vm, o: &ZObj, kind: NodeKind, h: Handler, _name: &[u8]) -> Zval {
    use Handler::*;
    let Some(nodep) = node_of(o) else {
        return Zval::Null;
    };
    // the entity accessors are deprecated and always NULL
    if kind == NodeKind::Legacy(LegacyKind::Entity)
        && matches!(h, ActualEncoding | Encoding | Version)
    {
        return Zval::Null;
    }
    if kind == NodeKind::Legacy(LegacyKind::NamespaceNode)
        && matches!(h, ParentNode | ParentElement | IsConnected)
    {
        // A namespace wrapper owns a copy of the declaration. Its element
        // wrapper can be invalidated by XInclude while the copy stays alive.
        let parent =
            namespace_parent(o).and_then(|owner| node_of(&owner).map(|node| (owner, node)));
        return match (h, parent) {
            (IsConnected, parent) => Zval::Bool(parent.is_some_and(|(_, node)| is_connected(node))),
            (ParentNode, Some((owner, _))) => Zval::Obj(owner),
            (ParentElement, Some((owner, node))) if node_type(node) == XML_ELEMENT_NODE => {
                Zval::Obj(owner)
            }
            _ => Zval::Null,
        };
    }
    match h {
        NodeName => node_name_value(vm, o, nodep, kind),
        NodeType => Zval::Long(i64::from(match node_type(nodep) {
            XML_DTD_NODE => XML_DOCUMENT_TYPE_NODE,
            kind => kind,
        })),
        NodeValue => node_value(vm, o, nodep, kind),
        TextContent => {
            // `dom_entity_reference_text_content_read` refreshes the borrowed
            // declaration but still reads the reference's own content.
            sync_entity_ref(nodep);
            text_content(vm, o, nodep)
        }
        ParentNode => {
            let p = node_parent(nodep);
            if p.is_null() {
                return Zval::Null;
            }
            create_related(vm, p, o)
        }
        ParentElement => {
            let p = node_parent(nodep);
            if p.is_null() || node_type(p) != XML_ELEMENT_NODE {
                return Zval::Null;
            }
            create_related(vm, p, o)
        }
        ChildNodes => {
            // `dom_entity_reference_child_nodes_read` syncs the declaration
            // but lists the reference's own children.
            sync_entity_ref(nodep);
            super::nodelist::new_child_list(vm, o, nodep)
        }
        // `dom_entity_reference_child_read`: the declaration itself is the
        // child; the reference only borrows it.
        FirstChild | LastChild if node_type(nodep) == XML_ENTITY_REF_NODE => {
            create_related_opt(vm, sync_entity_ref(nodep), o)
        }
        FirstChild => {
            if !children_valid(nodep) {
                Zval::Null
            } else {
                create_related_opt(vm, node_children(nodep), o)
            }
        }
        LastChild => {
            if !children_valid(nodep) {
                Zval::Null
            } else {
                create_related_opt(vm, node_last(nodep), o)
            }
        }
        PrevSibling => create_related_opt(vm, node_prev(nodep), o),
        NextSibling => create_related_opt(vm, node_next(nodep), o),
        Attributes => {
            if node_type(nodep) != XML_ELEMENT_NODE {
                return Zval::Null;
            }
            super::nodelist::new_attribute_map(vm, o, nodep)
        }
        IsConnected => Zval::Bool(is_connected(nodep)),
        OwnerDocument => owner_document(vm, o, nodep, kind),
        NamespaceUri => {
            if node_type(nodep) == XML_NAMESPACE_DECL {
                opt_bstr(ns_href(node_ns(nodep)))
            } else {
                opt_bstr(node_ns_href(nodep))
            }
        }
        // the modern reader says NULL, the legacy one an empty string
        Prefix => match opt_bstr(node_prefix(nodep)) {
            Zval::Null if !follows_spec(o) => Zval::Str(ZStr::empty()),
            v => v,
        },
        LocalName => node_local_name(nodep),
        BaseUri => base_uri(vm, o, nodep),
        FirstElementChild => create_related_opt(vm, first_element_child(nodep), o),
        LastElementChild => create_related_opt(vm, last_element_child(nodep), o),
        ChildElementCount => Zval::Long(element_count(nodep) as i64),
        Children => super::nodelist::new_element_list(vm, o, nodep),
        Doctype => {
            let d = docref_of(o)
                .map(|d| d.ptr())
                .unwrap_or(std::ptr::null_mut());
            if d.is_null() {
                return Zval::Null;
            }
            let dtd = unsafe { ffi::php_dom_shim_doc_int_subset(d) };
            if dtd.is_null() {
                return Zval::Null;
            }
            create_related(vm, dtd as *mut ffi::xmlNode, o)
        }
        DocumentElement => {
            if node_type(nodep) == XML_ATTRIBUTE_NODE {
                return create_related_opt(vm, node_parent(nodep), o);
            }
            if node_type(nodep) == XML_DOCUMENT_NODE || node_type(nodep) == XML_HTML_DOCUMENT_NODE {
                let d = docref_of(o)
                    .map(|d| d.ptr())
                    .unwrap_or(std::ptr::null_mut());
                if d.is_null() {
                    return Zval::Null;
                }
                return create_related_opt(vm, unsafe { ffi::xmlDocGetRootElement(d) }, o);
            }
            // the owner document's root
            let d = docref_of(o)
                .map(|d| d.ptr())
                .unwrap_or(std::ptr::null_mut());
            if d.is_null() {
                return Zval::Null;
            }
            create_related_opt(vm, unsafe { ffi::xmlDocGetRootElement(d) }, o)
        }
        Implementation => v_document_implementation(vm, o),
        ActualEncoding | XmlEncoding | Encoding => doc_encoding(o),
        Standalone => doc_standalone(o),
        Version => doc_version(o),
        StrictErrorChecking => Zval::Bool(strict(vm, o)),
        DocumentUri => doc_uri(o),
        Config => Zval::Null,
        FormatOutput => Zval::Bool(doc_prop(o, |p| p.formatoutput)),
        ValidateOnParse => Zval::Bool(doc_prop(o, |p| p.validateonparse)),
        ResolveExternals => Zval::Bool(doc_prop(o, |p| p.resolveexternals)),
        PreserveWhiteSpace => Zval::Bool(doc_prop(o, |p| p.preservewhitespace)),
        Recover => Zval::Bool(doc_prop(o, |p| p.recover)),
        SubstituteEntities => Zval::Bool(doc_prop(o, |p| p.substituteentities)),
        Data => Zval::Str(ZStr::from_slice(&node_content_bytes(nodep))),
        Length => Zval::Long(node_content_bytes(nodep).len() as i64),
        PrevElementSibling => create_related_opt(vm, prev_element_sibling(nodep), o),
        NextElementSibling => create_related_opt(vm, next_element_sibling(nodep), o),
        TagName => {
            let upper = kind.is_modern()
                && unsafe { ffi::php_dom_shim_ns_is_html(nodep) } != 0
                && docref_of(o)
                    .is_some_and(|d| unsafe { ffi::php_dom_shim_is_html_doc(d.ptr()) != 0 });
            bstr(&qualified_name(nodep, upper))
        }
        Name => match node_type(nodep) {
            // `dom_attr_name_read`: legacy returns the local name
            XML_ATTRIBUTE_NODE if !follows_spec(o) => bstr(&node_name_bytes(nodep)),
            XML_ELEMENT_NODE | XML_ATTRIBUTE_NODE => bstr(&qualified_name(nodep, false)),
            _ => bstr(&node_name_bytes(nodep)),
        },
        Specified => Zval::Bool(true),
        Value => {
            // an attribute's value
            let attr = nodep as *mut ffi::xmlAttr;
            let mut free = 0;
            let v = unsafe { ffi::php_dom_shim_attr_value(attr, &mut free) };
            let bytes = xmlbytes(v as *const ffi::xmlChar).unwrap_or_default();
            if free != 0 {
                unsafe { ffi::php_dom_shim_xml_free(v as *mut _) };
            }
            bstr(&bytes)
        }
        OwnerElement => create_related_opt(
            vm,
            unsafe { ffi::php_dom_shim_attr_parent(nodep as *mut ffi::xmlAttr) },
            o,
        ),
        SchemaTypeInfo => Zval::Null,
        ClassName => Zval::Str(ZStr::from_slice(
            &super::nodelist::element_attribute_no_ns(nodep, b"class").unwrap_or_default(),
        )),
        Id => super::nodelist::element_string_attr(nodep, b"id"),
        WholeText => {
            // `dom_text_whole_text_read` concatenates the adjacent text and
            // CDATA run containing this node
            let mut first = nodep;
            loop {
                let prev = unsafe { ffi::php_dom_shim_node_prev(first) };
                if prev.is_null()
                    || !matches!(node_type(prev), XML_TEXT_NODE | XML_CDATA_SECTION_NODE)
                {
                    break;
                }
                first = prev;
            }
            let mut text = Vec::new();
            let mut cur = first;
            while !cur.is_null() && matches!(node_type(cur), XML_TEXT_NODE | XML_CDATA_SECTION_NODE)
            {
                text.extend_from_slice(&node_content_bytes(cur));
                cur = unsafe { ffi::php_dom_shim_node_next(cur) };
            }
            Zval::Str(ZStr::from_slice(&text))
        }
        PublicId => public_id_zval(nodep),
        SystemId => system_id_zval(nodep),
        InternalSubset => internal_subset(vm, o, nodep),
        Entities => super::nodelist::new_dtd_map(vm, o, nodep, true),
        Notations => super::nodelist::new_dtd_map(vm, o, nodep, false),
        NotationName if node_type(nodep) == XML_ENTITY_DECL => {
            let entity = nodep.cast::<ffi::xmlEntity>();
            unsafe {
                if ffi::php_dom_shim_entity_etype(entity)
                    == ffi::XML_EXTERNAL_GENERAL_UNPARSED_ENTITY
                {
                    bstr(&xmlbytes(ffi::php_dom_shim_entity_content(entity)).unwrap_or_default())
                } else {
                    Zval::Null
                }
            }
        }
        NotationName => Zval::Null,
        ClassList => super::nodelist::new_token_list(vm, o, nodep),
        InnerHtml => super::nodelist::inner_html(vm, o, nodep),
        OuterHtml => super::nodelist::outer_html(vm, o, nodep),
        SubstitutedNodeValue => {
            let content = unsafe { ffi::xmlNodeGetContent(nodep) };
            if content.is_null() {
                throw_err(vm, o, DomErr::InvalidState);
                return Zval::Null;
            }
            let bytes = xmlbytes(content).unwrap_or_default();
            unsafe { ffi::php_dom_shim_xml_free(content as *mut _) };
            bstr(&bytes)
        }
        Body => super::nodelist::html_body_head(vm, o, nodep, true),
        Head => super::nodelist::html_body_head(vm, o, nodep, false),
        Title => super::nodelist::html_title(vm, o, nodep),
        Target => {
            if node_type(nodep) == XML_PI_NODE {
                bstr(&node_name_bytes(nodep))
            } else {
                Zval::Null
            }
        }
    }
}

/// `null` stays `null`; a value becomes a string (the `prefix` property is
/// typed `string` but reports "" when there is no prefix).
trait EmptyToStr {
    fn empty_to_str(self) -> Zval;
}
impl EmptyToStr for Zval {
    fn empty_to_str(self) -> Zval {
        match self {
            Zval::Null => Zval::Str(ZStr::empty()),
            v => v,
        }
    }
}

fn node_name_value(vm: &mut Vm, o: &ZObj, nodep: *mut ffi::xmlNode, kind: NodeKind) -> Zval {
    let _ = vm;
    let t = node_type(nodep);
    let upper = kind.is_modern()
        && t == XML_ELEMENT_NODE
        && unsafe { ffi::php_dom_shim_ns_is_html(nodep) } != 0
        && docref_of(o).is_some_and(|d| unsafe { ffi::php_dom_shim_is_html_doc(d.ptr()) != 0 });
    match t {
        XML_ELEMENT_NODE | XML_ATTRIBUTE_NODE => bstr(&qualified_name(nodep, upper)),
        XML_NAMESPACE_DECL => {
            let ns = node_ns(nodep);
            match ns_prefix(ns) {
                Some(p) => {
                    let mut v = b"xmlns".to_vec();
                    v.push(b':');
                    v.extend_from_slice(&p);
                    bstr(&v)
                }
                None => bstr(&node_name_bytes(nodep)),
            }
        }
        XML_DOCUMENT_TYPE_NODE | XML_DTD_NODE => {
            let n = node_name_bytes(nodep);
            if n.is_empty() {
                Zval::Str(ZStr::empty())
            } else {
                bstr(&n)
            }
        }
        XML_PI_NODE | XML_ENTITY_DECL | XML_ENTITY_REF_NODE | XML_NOTATION_NODE
        | XML_ELEMENT_DECL | XML_ATTRIBUTE_DECL => bstr(&node_name_bytes(nodep)),
        XML_CDATA_SECTION_NODE => bstr(b"#cdata-section"),
        XML_TEXT_NODE => bstr(b"#text"),
        XML_COMMENT_NODE => bstr(b"#comment"),
        XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE => bstr(b"#document"),
        XML_DOCUMENT_FRAG_NODE => bstr(b"#document-fragment"),
        _ => Zval::Null,
    }
}

fn node_value(vm: &mut Vm, o: &ZObj, nodep: *mut ffi::xmlNode, kind: NodeKind) -> Zval {
    match node_type(nodep) {
        XML_ATTRIBUTE_NODE => {
            let mut free = 0;
            let v = unsafe { ffi::php_dom_shim_attr_value(nodep as *mut ffi::xmlAttr, &mut free) };
            let bytes = xmlbytes(v as *const ffi::xmlChar).unwrap_or_default();
            if free != 0 {
                unsafe { ffi::php_dom_shim_xml_free(v as *mut _) };
            }
            bstr(&bytes)
        }
        XML_TEXT_NODE | XML_CDATA_SECTION_NODE | XML_COMMENT_NODE | XML_PI_NODE => {
            bstr(&node_content_bytes(nodep))
        }
        XML_ELEMENT_NODE => {
            // legacy: the concatenated text content; modern: the substituted
            // node value (the spec's "node value" of an element is null)
            if kind.is_modern() {
                Zval::Null
            } else {
                text_content(vm, o, nodep)
            }
        }
        XML_NAMESPACE_DECL => match ns_href(node_ns(nodep)) {
            Some(h) => bstr(&h),
            None => Zval::Null,
        },
        _ => Zval::Null,
    }
}

pub(crate) fn node_content_bytes(n: *mut ffi::xmlNode) -> Vec<u8> {
    unsafe { xmlbytes(ffi::php_dom_shim_node_content(n)) }.unwrap_or_default()
}

/// `dom_node_text_content_read`.
fn text_content(_vm: &mut Vm, o: &ZObj, nodep: *mut ffi::xmlNode) -> Zval {
    let kind = node_type(nodep);
    if kind == XML_NOTATION_NODE || (kind == XML_DTD_NODE && doc_of(o).is_null()) {
        return Zval::Str(ZStr::empty());
    }
    if matches!(
        kind,
        XML_TEXT_NODE | XML_CDATA_SECTION_NODE | XML_COMMENT_NODE | XML_PI_NODE
    ) {
        return bstr(&node_content_bytes(nodep));
    }
    if follows_spec(o)
        && !matches!(
            kind,
            XML_DOCUMENT_FRAG_NODE | XML_ELEMENT_NODE | XML_ATTRIBUTE_NODE
        )
    {
        return Zval::Null;
    }
    let content = unsafe { ffi::xmlNodeGetContent(nodep) };
    let bytes = xmlbytes(content).unwrap_or_default();
    if !content.is_null() {
        unsafe { ffi::php_dom_shim_xml_free(content.cast()) };
    }
    bstr(&bytes)
}

fn owner_document(vm: &mut Vm, o: &ZObj, nodep: *mut ffi::xmlNode, kind: NodeKind) -> Zval {
    if matches!(
        node_type(nodep),
        XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE | XML_NOTATION_NODE
    ) {
        return Zval::Null;
    }
    let _ = kind;
    let d = docref_of(o)
        .map(|d| d.ptr())
        .unwrap_or(std::ptr::null_mut());
    if d.is_null() {
        return Zval::Null;
    }
    let doc = docref_of(o).unwrap();
    create_object_in(vm, d as *mut ffi::xmlNode, doc)
}

fn node_local_name(nodep: *mut ffi::xmlNode) -> Zval {
    match node_type(nodep) {
        XML_ELEMENT_NODE | XML_ATTRIBUTE_NODE => bstr(&node_name_bytes(nodep)),
        XML_NAMESPACE_DECL => bstr(&node_name_bytes(nodep)),
        _ => Zval::Null,
    }
}

fn base_uri(vm: &mut Vm, o: &ZObj, nodep: *mut ffi::xmlNode) -> Zval {
    // `dom_node_base_uri_read` / `dom_modern_node_base_uri_read`
    let _ = vm;
    if node_type(nodep) == XML_NOTATION_NODE {
        return if follows_spec(o) {
            bstr(b"about:blank")
        } else {
            Zval::Null
        };
    }
    let d = docref_of(o)
        .map(|d| d.ptr())
        .unwrap_or(std::ptr::null_mut());
    let base = unsafe { ffi::xmlNodeGetBase(d, nodep) };
    if !base.is_null() {
        let v = xmlbytes(base);
        unsafe { ffi::php_dom_shim_xml_free(base as *mut _) };
        return opt_bstr(v);
    }
    if follows_spec(o) {
        // the modern reader falls back to the document URL, then about:blank
        return match xmlbytes(unsafe { ffi::php_dom_shim_doc_url(d) }) {
            Some(u) => bstr(&u),
            None => bstr(b"about:blank"),
        };
    }
    Zval::Null
}

pub fn doc_prop(o: &ZObj, f: impl Fn(&DocProps) -> bool) -> bool {
    docref_of(o).is_some_and(|d| f(&d.props.borrow()))
}

fn doc_encoding(o: &ZObj) -> Zval {
    let d = docref_of(o)
        .map(|d| d.ptr())
        .unwrap_or(std::ptr::null_mut());
    if d.is_null() {
        return Zval::Null;
    }
    opt_bstr(unsafe { xmlbytes(ffi::php_dom_shim_doc_encoding(d)) })
}

fn doc_standalone(o: &ZObj) -> Zval {
    let d = docref_of(o)
        .map(|d| d.ptr())
        .unwrap_or(std::ptr::null_mut());
    if d.is_null() {
        return Zval::Bool(false);
    }
    Zval::Bool(unsafe { ffi::php_dom_shim_doc_standalone(d) } == 1)
}

fn doc_version(o: &ZObj) -> Zval {
    let d = docref_of(o)
        .map(|d| d.ptr())
        .unwrap_or(std::ptr::null_mut());
    if d.is_null() {
        return Zval::Null;
    }
    opt_bstr(unsafe { xmlbytes(ffi::php_dom_shim_doc_version(d)) })
}

fn doc_uri(o: &ZObj) -> Zval {
    let d = docref_of(o)
        .map(|d| d.ptr())
        .unwrap_or(std::ptr::null_mut());
    if d.is_null() {
        return Zval::Null;
    }
    match xmlbytes(unsafe { ffi::php_dom_shim_doc_url(d) }) {
        Some(u) => bstr(&u),
        // `dom_document_document_uri_read`: the spec reader says about:blank
        None if follows_spec(o) => bstr(b"about:blank"),
        None => Zval::Null,
    }
}

fn v_document_implementation(vm: &mut Vm, o: &ZObj) -> Zval {
    let modern = follows_spec(o);
    let name = if modern {
        // the modern reader caches its object on the document
        if let Some(doc) = docref_of(o)
            && let Some(i) = doc.implementation.borrow().clone()
        {
            return Zval::Obj(i);
        }
        b"Dom\\Implementation".as_slice()
    } else {
        b"DOMImplementation".as_slice()
    };
    match vm.find_class(name).and_then(|ce| vm.instantiate(&ce)) {
        Some(i) => {
            if modern && let Some(doc) = docref_of(o) {
                *doc.implementation.borrow_mut() = Some(i.clone());
            }
            Zval::Obj(i)
        }
        None => Zval::Null,
    }
}

/// `dom_documenttype_public_id_read` / `..._notation_...`: an absent
/// identifier reads as the empty string, not null.
fn public_id_zval(n: *mut ffi::xmlNode) -> Zval {
    let t = node_type(n);
    // Entity declarations distinguish a missing identifier from an empty one.
    if t == XML_ENTITY_DECL {
        return opt_bstr(public_id(n));
    }
    Zval::Str(ZStr::from_slice(&public_id(n).unwrap_or_default()))
}

fn system_id_zval(n: *mut ffi::xmlNode) -> Zval {
    let t = node_type(n);
    if t == XML_ENTITY_DECL {
        return opt_bstr(system_id(n));
    }
    Zval::Str(ZStr::from_slice(&system_id(n).unwrap_or_default()))
}

fn public_id(n: *mut ffi::xmlNode) -> Option<Vec<u8>> {
    let t = node_type(n);
    if t == XML_DTD_NODE || t == XML_DOCUMENT_TYPE_NODE {
        return unsafe { xmlbytes(ffi::php_dom_shim_dtd_external_id(n as *mut ffi::xmlDtd)) };
    }
    if t == XML_ENTITY_DECL || t == XML_NOTATION_NODE {
        return unsafe {
            xmlbytes(ffi::php_dom_shim_entity_external_id(
                n as *mut ffi::xmlEntity,
            ))
        };
    }
    None
}

fn system_id(n: *mut ffi::xmlNode) -> Option<Vec<u8>> {
    let t = node_type(n);
    if t == XML_DTD_NODE || t == XML_DOCUMENT_TYPE_NODE {
        return unsafe { xmlbytes(ffi::php_dom_shim_dtd_system_id(n as *mut ffi::xmlDtd)) };
    }
    if t == XML_ENTITY_DECL || t == XML_NOTATION_NODE {
        return unsafe { xmlbytes(ffi::php_dom_shim_entity_system_id(n as *mut ffi::xmlEntity)) };
    }
    None
}

fn internal_subset(vm: &mut Vm, o: &ZObj, nodep: *mut ffi::xmlNode) -> Zval {
    if node_type(nodep) != XML_DTD_NODE && node_type(nodep) != XML_DOCUMENT_TYPE_NODE {
        return Zval::Null;
    }
    // the DTD's own serialisation, without the external part
    let doc = docref_of(o);
    let Some(doc) = doc else { return Zval::Null };
    let Some(out) = super::serialize::internal_subset(doc.ptr(), nodep) else {
        return Zval::Null;
    };
    let _ = vm;
    bstr(&out)
}

/// `dom_node_is_read_only`: a node with no document, or one of the
/// declaration types, cannot be modified.
pub(crate) fn is_read_only(n: *mut ffi::xmlNode) -> bool {
    match node_type(n) {
        XML_ENTITY_REF_NODE
        | XML_ENTITY_NODE
        | XML_DOCUMENT_TYPE_NODE
        | XML_NOTATION_NODE
        | XML_DTD_NODE
        | XML_ELEMENT_DECL
        | XML_ATTRIBUTE_DECL
        | XML_ENTITY_DECL
        | XML_NAMESPACE_DECL => true,
        _ => unsafe { ffi::php_dom_shim_node_doc(n) }.is_null(),
    }
}

/// `dom_node_children_valid`: text, comment, PI, CDATA, notation and DTD
/// nodes have no children to read.
pub fn children_valid(n: *mut ffi::xmlNode) -> bool {
    !matches!(
        node_type(n),
        XML_DOCUMENT_TYPE_NODE
            | XML_DTD_NODE
            | XML_PI_NODE
            | XML_COMMENT_NODE
            | XML_TEXT_NODE
            | XML_CDATA_SECTION_NODE
            | XML_NOTATION_NODE
    )
}

// ---- tree helpers ---------------------------------------------------------------------------

pub fn first_element_child(n: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    let mut c = node_children(n);
    while !c.is_null() {
        if node_type(c) == XML_ELEMENT_NODE {
            return c;
        }
        c = node_next(c);
    }
    std::ptr::null_mut()
}

pub fn last_element_child(n: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    let mut c = node_last(n);
    while !c.is_null() {
        if node_type(c) == XML_ELEMENT_NODE {
            return c;
        }
        c = node_prev(c);
    }
    std::ptr::null_mut()
}

pub fn element_count(n: *mut ffi::xmlNode) -> usize {
    let mut c = node_children(n);
    let mut count = 0;
    while !c.is_null() {
        if node_type(c) == XML_ELEMENT_NODE {
            count += 1;
        }
        c = node_next(c);
    }
    count
}

pub fn prev_element_sibling(n: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    let mut c = node_prev(n);
    while !c.is_null() {
        if node_type(c) == XML_ELEMENT_NODE {
            return c;
        }
        c = node_prev(c);
    }
    std::ptr::null_mut()
}

pub fn next_element_sibling(n: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    let mut c = node_next(n);
    while !c.is_null() {
        if node_type(c) == XML_ELEMENT_NODE {
            return c;
        }
        c = node_next(c);
    }
    std::ptr::null_mut()
}

/// All descendant elements of `base` in document order (excluding `base`).
pub fn descendants(base: *mut ffi::xmlNode) -> Vec<*mut ffi::xmlNode> {
    let mut out = Vec::new();
    let mut cur = node_children(base);
    while !cur.is_null() {
        if node_type(cur) == XML_ELEMENT_NODE {
            out.push(cur);
        }
        cur = next_in_tree_order(cur, base);
    }
    out
}

/// The property names a wrapper answers, in the registration order the C
/// `dom_prop_handler` tables produce: the class-specific table first, then the
/// base node table (`zend_hash_merge` appends it), for `var_dump`.
pub fn handler_names(kind: NodeKind) -> Vec<&'static [u8]> {
    use LegacyKind as L;
    use ModernKind as M;
    // `DOMNameSpaceNode` registers its own table with no class-specific merge
    if matches!(kind, NodeKind::Legacy(L::NamespaceNode)) {
        return vec![
            b"nodeName",
            b"nodeValue",
            b"nodeType",
            b"prefix",
            b"localName",
            b"namespaceURI",
            b"isConnected",
            b"ownerDocument",
            b"parentNode",
            b"parentElement",
        ];
    }
    let spec: &[&'static [u8]] = match kind {
        NodeKind::Unset => &[],
        NodeKind::Legacy(l) => match l {
            L::Document => &[
                b"doctype",
                b"implementation",
                b"documentElement",
                b"actualEncoding",
                b"encoding",
                b"xmlEncoding",
                b"standalone",
                b"xmlStandalone",
                b"version",
                b"xmlVersion",
                b"strictErrorChecking",
                b"documentURI",
                b"config",
                b"formatOutput",
                b"validateOnParse",
                b"resolveExternals",
                b"preserveWhiteSpace",
                b"recover",
                b"substituteEntities",
                b"firstElementChild",
                b"lastElementChild",
                b"childElementCount",
            ],
            L::DocumentFragment => &[
                b"firstElementChild",
                b"lastElementChild",
                b"childElementCount",
            ],
            L::Element => &[
                b"tagName",
                b"className",
                b"id",
                b"schemaTypeInfo",
                b"firstElementChild",
                b"lastElementChild",
                b"childElementCount",
                b"previousElementSibling",
                b"nextElementSibling",
            ],
            L::Attr => &[
                b"name",
                b"specified",
                b"value",
                b"ownerElement",
                b"schemaTypeInfo",
            ],
            L::CharacterData | L::Comment => &[
                b"data",
                b"length",
                b"previousElementSibling",
                b"nextElementSibling",
            ],
            L::Text | L::Cdata => &[
                b"wholeText",
                b"data",
                b"length",
                b"previousElementSibling",
                b"nextElementSibling",
            ],
            L::DocumentType => &[
                b"name",
                b"entities",
                b"notations",
                b"publicId",
                b"systemId",
                b"internalSubset",
            ],
            L::Notation => &[b"publicId", b"systemId"],
            L::Entity => &[
                b"publicId",
                b"systemId",
                b"notationName",
                b"actualEncoding",
                b"encoding",
                b"version",
            ],
            L::PI => &[b"target", b"data"],
            L::Node | L::EntityRef | L::NamespaceNode => &[],
        },
        NodeKind::Modern(m) => match m {
            M::XMLDocument => &[
                b"xmlEncoding",
                b"xmlStandalone",
                b"xmlVersion",
                b"formatOutput",
                b"implementation",
                b"URL",
                b"documentURI",
                b"characterSet",
                b"charset",
                b"inputEncoding",
                b"doctype",
                b"documentElement",
                b"children",
                b"firstElementChild",
                b"lastElementChild",
                b"childElementCount",
                b"body",
                b"head",
                b"title",
            ],
            M::HTMLDocument => &[
                b"implementation",
                b"URL",
                b"documentURI",
                b"characterSet",
                b"charset",
                b"inputEncoding",
                b"doctype",
                b"documentElement",
                b"children",
                b"firstElementChild",
                b"lastElementChild",
                b"childElementCount",
                b"body",
                b"head",
                b"title",
            ],
            M::DocumentFragment => &[
                b"children",
                b"firstElementChild",
                b"lastElementChild",
                b"childElementCount",
            ],
            M::Element => &[
                b"namespaceURI",
                b"prefix",
                b"localName",
                b"tagName",
                b"id",
                b"className",
                b"classList",
                b"attributes",
                b"children",
                b"firstElementChild",
                b"lastElementChild",
                b"childElementCount",
                b"previousElementSibling",
                b"nextElementSibling",
                b"innerHTML",
                b"outerHTML",
                b"substitutedNodeValue",
            ],
            M::Attr => &[
                b"namespaceURI",
                b"prefix",
                b"localName",
                b"name",
                b"value",
                b"ownerElement",
                b"specified",
            ],
            M::CharacterData | M::Comment => &[
                b"data",
                b"length",
                b"previousElementSibling",
                b"nextElementSibling",
            ],
            M::Text | M::Cdata => &[
                b"wholeText",
                b"data",
                b"length",
                b"previousElementSibling",
                b"nextElementSibling",
            ],
            M::DocumentType => &[
                b"name",
                b"entities",
                b"notations",
                b"publicId",
                b"systemId",
                b"internalSubset",
            ],
            M::Notation => &[b"publicId", b"systemId"],
            M::Entity => &[b"publicId", b"systemId", b"notationName"],
            M::PI => &[b"target", b"data"],
            M::Node | M::EntityRef => &[],
            M::Document => &[],
        },
    };
    let base: &[&'static [u8]] = if kind.is_modern() {
        &[
            b"nodeType",
            b"nodeName",
            b"baseURI",
            b"isConnected",
            b"ownerDocument",
            b"parentNode",
            b"parentElement",
            b"childNodes",
            b"firstChild",
            b"lastChild",
            b"previousSibling",
            b"nextSibling",
            b"nodeValue",
            b"textContent",
        ]
    } else {
        &[
            b"nodeName",
            b"nodeValue",
            b"nodeType",
            b"parentNode",
            b"parentElement",
            b"childNodes",
            b"firstChild",
            b"lastChild",
            b"previousSibling",
            b"nextSibling",
            b"attributes",
            b"isConnected",
            b"ownerDocument",
            b"namespaceURI",
            b"prefix",
            b"localName",
            b"baseURI",
            b"textContent",
        ]
    };
    let mut out: Vec<&'static [u8]> = Vec::new();
    for n in spec.iter().chain(base.iter()) {
        if *n == b"ownerDocument" && kind == NodeKind::Modern(M::Notation) {
            continue;
        }
        if !out.contains(n) {
            out.push(n);
        }
    }
    out
}
