//! `libxml2` bindings used by ext/dom, plus the `third_party/dom` shim.
//!
//! Only the functions ext/dom calls are declared. Structs are opaque: field
//! access goes through `third_party/dom/dom_compat.c` so a libxml2 update
//! cannot shift a field under us.

#![allow(non_camel_case_types, dead_code)]

use std::os::raw::{c_char, c_int, c_long, c_void};

pub type xmlChar = u8;

#[repr(C)]
pub struct xmlDoc {
    _p: [u8; 0],
}
pub type xmlDocPtr = *mut xmlDoc;

#[repr(C)]
pub struct xmlNode {
    _p: [u8; 0],
}
pub type xmlNodePtr = *mut xmlNode;

#[repr(C)]
pub struct xmlAttr {
    _p: [u8; 0],
}
pub type xmlAttrPtr = *mut xmlAttr;

/// One lexbor parse error (`html_diagnostics.h`). `code` is lexbor's static
/// message with spaces; `length` is 0 for tokenizer errors.
#[repr(C)]
pub struct PhpDomHtmlError {
    pub code: *const c_char,
    pub tree: c_int,
    pub line: usize,
    pub column: usize,
    pub length: usize,
}

/// One lexbor node in document order, with its 0-based source line.
#[repr(C)]
pub struct PhpDomHtmlNodeLine {
    pub kind: c_int,
    pub line: usize,
}

#[repr(C)]
pub struct xmlNs {
    _p: [u8; 0],
}
pub type xmlNsPtr = *mut xmlNs;

/// `php_dom_css_nodes` in `third_party/dom/css_compat.h`.
#[repr(C)]
pub struct php_dom_css_nodes {
    pub nodes: *mut xmlNodePtr,
    pub count: usize,
    pub capacity: usize,
}

#[repr(C)]
pub struct xmlEnumeration {
    _p: [u8; 0],
}

#[repr(C)]
pub struct xmlElementContent {
    pub kind: c_int,
    pub occurrence: c_int,
    pub name: *const xmlChar,
    pub left: *mut xmlElementContent,
    pub right: *mut xmlElementContent,
    _parent: *const xmlElementContent,
    pub prefix: *const xmlChar,
}

pub const XML_CONTENT_PCDATA: c_int = 1;
pub const XML_CONTENT_ELEMENT: c_int = 2;
pub const XML_CONTENT_SEQUENCE: c_int = 3;
pub const XML_CONTENT_CHOICE: c_int = 4;

pub const XML_CONTENT_ONCE: c_int = 1;
pub const XML_CONTENT_OPTIONAL: c_int = 2;
pub const XML_CONTENT_MULTIPLE: c_int = 3;
pub const XML_CONTENT_PLUS: c_int = 4;

#[repr(C)]
pub struct xmlDtd {
    _p: [u8; 0],
}
pub type xmlDtdPtr = *mut xmlDtd;

#[repr(C)]
pub struct xmlEntity {
    _p: [u8; 0],
}
pub type xmlEntityPtr = *mut xmlEntity;

#[repr(C)]
pub struct xmlParserCtxt {
    _p: [u8; 0],
}
pub type xmlParserCtxtPtr = *mut xmlParserCtxt;

#[repr(C)]
pub struct xmlBuffer {
    _p: [u8; 0],
}
pub type xmlBufferPtr = *mut xmlBuffer;

#[repr(C)]
pub struct xmlNodeSet {
    pub nodeNr: c_int,
    pub nodeMax: c_int,
    pub nodeTab: *mut xmlNodePtr,
}

#[repr(C)]
pub struct xmlXPathObject {
    pub type_: c_int,
    pub nodesetval: *mut xmlNodeSet,
    pub boolval: c_int,
    pub floatval: f64,
    pub stringval: *mut xmlChar,
    pub user: *mut c_void,
    pub index: c_int,
    pub user2: *mut c_void,
    pub index2: c_int,
}
pub type xmlXPathObjectPtr = *mut xmlXPathObject;

/// Only the leading fields the port touches (`xpath.h:302`); everything past
/// `node` stays opaque.
#[repr(C)]
pub struct xmlXPathContext {
    pub doc: xmlDocPtr,
    pub node: xmlNodePtr,
}
pub type xmlXPathContextPtr = *mut xmlXPathContext;

pub type xmlHashTablePtr = *mut c_void;

#[repr(C)]
pub struct xmlTextReader {
    _p: [u8; 0],
}
pub type xmlTextReaderPtr = *mut xmlTextReader;

#[repr(C)]
pub struct xmlTextWriter {
    _p: [u8; 0],
}
pub type xmlTextWriterPtr = *mut xmlTextWriter;

#[repr(C)]
pub struct xmlRelaxNG {
    _p: [u8; 0],
}
pub type xmlRelaxNGPtr = *mut xmlRelaxNG;

#[repr(C)]
pub struct xmlRelaxNGParserCtxt {
    _p: [u8; 0],
}
pub type xmlRelaxNGParserCtxtPtr = *mut xmlRelaxNGParserCtxt;

#[repr(C)]
pub struct xmlParserInputBuffer {
    _p: [u8; 0],
}
pub type xmlParserInputBufferPtr = *mut xmlParserInputBuffer;

#[repr(C)]
pub struct xmlOutputBuffer {
    _p: [u8; 0],
}
pub type xmlOutputBufferPtr = *mut xmlOutputBuffer;

#[repr(C)]
pub struct xmlURI {
    _p: [u8; 0],
}
pub type xmlURIPtr = *mut xmlURI;

pub type xmlInputReadCallback = unsafe extern "C" fn(*mut c_void, *mut c_char, c_int) -> c_int;
pub type xmlInputCloseCallback = unsafe extern "C" fn(*mut c_void) -> c_int;
pub type xmlOutputWriteCallback = unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_int;
pub type xmlOutputCloseCallback = unsafe extern "C" fn(*mut c_void) -> c_int;

/// `xmlCharEncoding`
pub const XML_CHAR_ENCODING_NONE: c_int = 0;

/// `xmlXPathObjectType`
pub const XPATH_UNDEFINED: c_int = 0;
pub const XPATH_NODESET: c_int = 1;
pub const XPATH_BOOLEAN: c_int = 2;
pub const XPATH_NUMBER: c_int = 3;
pub const XPATH_STRING: c_int = 4;

// `xmlParserOption`
pub const XML_PARSE_RECOVER: c_int = 1 << 0;
pub const XML_PARSE_NOENT: c_int = 1 << 1;
pub const XML_PARSE_DTDLOAD: c_int = 1 << 2;
pub const XML_PARSE_DTDATTR: c_int = 1 << 3;
pub const XML_PARSE_DTDVALID: c_int = 1 << 4;
pub const XML_PARSE_NOERROR: c_int = 1 << 5;
pub const XML_PARSE_NOWARNING: c_int = 1 << 6;
pub const XML_PARSE_PEDANTIC: c_int = 1 << 7;
pub const XML_PARSE_NOBLANKS: c_int = 1 << 8;
pub const XML_PARSE_XINCLUDE: c_int = 1 << 10;
pub const XML_PARSE_NONET: c_int = 1 << 11;
pub const XML_PARSE_NSCLEAN: c_int = 1 << 13;
pub const XML_PARSE_NOCDATA: c_int = 1 << 14;
pub const XML_PARSE_NOXINCNODE: c_int = 1 << 15;
pub const XML_PARSE_COMPACT: c_int = 1 << 16;
pub const XML_PARSE_HUGE: c_int = 1 << 19;
pub const XML_PARSE_IGNORE_ENC: c_int = 1 << 21;
pub const XML_PARSE_BIG_LINES: c_int = 1 << 22;

// `xmlSaveOption`
pub const XML_SAVE_FORMAT: c_int = 1 << 0;
pub const XML_SAVE_NO_DECL: c_int = 1 << 1;
pub const XML_SAVE_NO_EMPTY: c_int = 1 << 2;
pub const XML_SAVE_NO_XHTML: c_int = 1 << 3;
pub const XML_SAVE_XHTML: c_int = 1 << 4;
pub const XML_SAVE_AS_XML: c_int = 1 << 5;
pub const XML_SAVE_AS_HTML: c_int = 1 << 6;
pub const XML_SAVE_WSNONSIG: c_int = 1 << 7;

pub const XML_C14N_1_0: c_int = 0;
pub const XML_C14N_EXCLUSIVE_1_0: c_int = 1;
pub const XML_C14N_1_1: c_int = 2;
pub const XML_WITH_HTML: c_int = 12;
pub const XML_WITH_XPATH: c_int = 16;
pub const XML_WITH_XPTR: c_int = 17;
pub const XML_WITH_SCHEMAS: c_int = 25;

/// `xmlAttributeType`
pub const XML_ATTRIBUTE_CDATA: c_int = 1;
pub const XML_ATTRIBUTE_ID: c_int = 2;
pub const XML_ATTRIBUTE_IDREF: c_int = 3;
pub const XML_ATTRIBUTE_IDREFS: c_int = 4;
pub const XML_ATTRIBUTE_ENTITY: c_int = 5;
pub const XML_ATTRIBUTE_ENTITIES: c_int = 6;
pub const XML_ATTRIBUTE_NMTOKEN: c_int = 7;
pub const XML_ATTRIBUTE_NMTOKENS: c_int = 8;
pub const XML_ATTRIBUTE_ENUMERATION: c_int = 9;
pub const XML_ATTRIBUTE_NOTATION: c_int = 10;

pub const XML_ATTRIBUTE_NONE: c_int = 1;
pub const XML_ATTRIBUTE_REQUIRED: c_int = 2;
pub const XML_ATTRIBUTE_IMPLIED: c_int = 3;
pub const XML_ATTRIBUTE_FIXED: c_int = 4;

/// `xmlEntityType`
pub const XML_INTERNAL_GENERAL_ENTITY: c_int = 1;
pub const XML_EXTERNAL_GENERAL_PARSED_ENTITY: c_int = 2;
pub const XML_EXTERNAL_GENERAL_UNPARSED_ENTITY: c_int = 3;
pub const XML_INTERNAL_PARAMETER_ENTITY: c_int = 4;
pub const XML_EXTERNAL_PARAMETER_ENTITY: c_int = 5;
pub const XML_INTERNAL_PREDEFINED_ENTITY: c_int = 6;

pub type ErrorCb = unsafe extern "C" fn(c_int, *const c_char, c_int, *mut c_void);

/// `php_libxml_structured_error_handler`: the fields of one `xmlError`.
pub type StructuredErrorCb =
    unsafe extern "C" fn(c_int, c_int, c_int, *const c_char, *const c_char, c_int, *mut c_void);

/// `xmlExternalEntityLoader`: returns an `xmlParserInputPtr` (NULL = failure).
pub type EntityLoaderCb = unsafe extern "C" fn(
    url: *const c_char,
    id: *const c_char,
    ctxt: xmlParserCtxtPtr,
) -> *mut c_void;

/// `php_dom_shim_io_read_cb`: 0 = not handled, -1 = failed, 1 = filled in.
pub type IoReadCb = unsafe extern "C" fn(
    url: *const c_char,
    data: *mut *mut c_char,
    len: *mut c_int,
    charset: *mut *mut c_char,
) -> c_int;

/// `php_dom_shim_io_write_cb`: 0 = done, -1 = failed.
pub type IoWriteCb =
    unsafe extern "C" fn(url: *const c_char, data: *const c_char, len: c_int) -> c_int;

unsafe extern "C" {
    // ---- tree ----
    pub fn xmlInitParser();
    pub fn xmlNewDoc(version: *const xmlChar) -> xmlDocPtr;
    pub fn xmlFreeDoc(doc: xmlDocPtr);
    pub fn xmlDocCopyNode(node: xmlNodePtr, doc: xmlDocPtr, extended: c_int) -> xmlNodePtr;
    pub fn xmlDocCopyNodeList(doc: xmlDocPtr, node: xmlNodePtr) -> xmlNodePtr;
    pub fn xmlCopyNode(node: xmlNodePtr, extended: c_int) -> xmlNodePtr;
    pub fn xmlCopyDtd(dtd: xmlDtdPtr) -> xmlDtdPtr;
    pub fn xmlNewNode(ns: xmlNsPtr, name: *const xmlChar) -> xmlNodePtr;
    pub fn xmlNewDocNode(
        doc: xmlDocPtr,
        ns: xmlNsPtr,
        name: *const xmlChar,
        content: *const xmlChar,
    ) -> xmlNodePtr;
    pub fn xmlNewDocText(doc: *const xmlDoc, content: *const xmlChar) -> xmlNodePtr;
    pub fn xmlNewDocTextLen(doc: xmlDocPtr, content: *const xmlChar, len: c_int) -> xmlNodePtr;
    pub fn xmlNewDocComment(doc: xmlDocPtr, content: *const xmlChar) -> xmlNodePtr;
    pub fn xmlNewDocPI(doc: xmlDocPtr, name: *const xmlChar, content: *const xmlChar)
    -> xmlNodePtr;
    pub fn xmlNewCDataBlock(doc: xmlDocPtr, content: *const xmlChar, len: c_int) -> xmlNodePtr;
    pub fn xmlNewDocFragment(doc: xmlDocPtr) -> xmlNodePtr;
    pub fn xmlNewChild(
        parent: xmlNodePtr,
        ns: xmlNsPtr,
        name: *const xmlChar,
        content: *const xmlChar,
    ) -> xmlNodePtr;
    pub fn xmlNewReference(doc: *const xmlDoc, name: *const xmlChar) -> xmlNodePtr;
    pub fn xmlNewTextChild(
        parent: xmlNodePtr,
        ns: xmlNsPtr,
        name: *const xmlChar,
        content: *const xmlChar,
    ) -> xmlNodePtr;
    pub fn xmlNewProp(node: xmlNodePtr, name: *const xmlChar, value: *const xmlChar) -> xmlAttrPtr;
    pub fn xmlNewNsProp(
        node: xmlNodePtr,
        ns: xmlNsPtr,
        name: *const xmlChar,
        value: *const xmlChar,
    ) -> xmlAttrPtr;
    pub fn xmlSetProp(node: xmlNodePtr, name: *const xmlChar, value: *const xmlChar) -> xmlAttrPtr;
    pub fn xmlSetNsProp(
        node: xmlNodePtr,
        ns: xmlNsPtr,
        name: *const xmlChar,
        value: *const xmlChar,
    ) -> xmlAttrPtr;
    pub fn xmlUnsetProp(node: xmlNodePtr, name: *const xmlChar) -> c_int;
    pub fn xmlUnsetNsProp(node: xmlNodePtr, ns: xmlNsPtr, name: *const xmlChar) -> c_int;
    pub fn xmlAddChild(parent: xmlNodePtr, cur: xmlNodePtr) -> xmlNodePtr;
    pub fn xmlSetTreeDoc(cur: xmlNodePtr, doc: xmlDocPtr);
    pub fn xmlAddChildList(parent: xmlNodePtr, cur: xmlNodePtr) -> xmlNodePtr;
    pub fn xmlAddSibling(cur: xmlNodePtr, elem: xmlNodePtr) -> xmlNodePtr;
    pub fn xmlAddNextSibling(cur: xmlNodePtr, elem: xmlNodePtr) -> xmlNodePtr;
    pub fn xmlAddPrevSibling(cur: xmlNodePtr, elem: xmlNodePtr) -> xmlNodePtr;
    pub fn xmlUnlinkNode(cur: xmlNodePtr);
    pub fn xmlDOMWrapAdoptNode(
        ctxt: *mut c_void,
        source_doc: xmlDocPtr,
        node: xmlNodePtr,
        dest_doc: xmlDocPtr,
        dest_parent: xmlNodePtr,
        options: c_int,
    ) -> c_int;
    pub fn xmlFreeNode(cur: xmlNodePtr);
    pub fn xmlFreeProp(cur: xmlAttrPtr);
    pub fn xmlFreeNodeList(cur: xmlNodePtr);
    pub fn xmlReplaceNode(old: xmlNodePtr, cur: xmlNodePtr) -> xmlNodePtr;
    pub fn xmlDocSetRootElement(doc: xmlDocPtr, root: xmlNodePtr) -> xmlNodePtr;
    pub fn xmlDocGetRootElement(doc: *const xmlDoc) -> xmlNodePtr;
    pub fn xmlNodeGetContent(cur: *const xmlNode) -> *mut xmlChar;
    /// `sxe_xmlNodeListGetString`: the text/CDATA/entity run of a sibling
    /// list, without descending into element children.
    pub fn xmlNodeListGetString(
        doc: *const xmlDoc,
        list: *const xmlNode,
        in_line: c_int,
    ) -> *mut xmlChar;
    pub fn xmlNodeSetContent(cur: xmlNodePtr, content: *const xmlChar);
    pub fn xmlNodeSetContentLen(cur: xmlNodePtr, content: *const xmlChar, len: c_int);
    pub fn xmlNodeSetName(cur: xmlNodePtr, name: *const xmlChar);
    pub fn xmlNodeGetLang(cur: *const xmlNode) -> *mut xmlChar;
    pub fn xmlNodeSetLang(cur: xmlNodePtr, lang: *const xmlChar);
    pub fn xmlTextConcat(node: xmlNodePtr, content: *const xmlChar, len: c_int) -> c_int;
    pub fn xmlTextMerge(first: xmlNodePtr, second: xmlNodePtr) -> xmlNodePtr;
    pub fn xmlNodeAddContent(cur: xmlNodePtr, content: *const xmlChar);
    pub fn xmlNodeAddContentLen(cur: xmlNodePtr, content: *const xmlChar, len: c_int);
    pub fn xmlHasProp(node: xmlNodePtr, name: *const xmlChar) -> xmlAttrPtr;
    pub fn xmlHasNsProp(node: xmlNodePtr, name: *const xmlChar, ns: *const xmlChar) -> xmlAttrPtr;
    pub fn xmlGetProp(node: xmlNodePtr, name: *const xmlChar) -> *mut xmlChar;
    pub fn xmlGetNsProp(node: xmlNodePtr, name: *const xmlChar, ns: *const xmlChar)
    -> *mut xmlChar;
    pub fn xmlGetNsList(doc: *const xmlDoc, node: *const xmlNode) -> *mut xmlNsPtr;
    pub fn xmlNewNs(node: xmlNodePtr, href: *const xmlChar, prefix: *const xmlChar) -> xmlNsPtr;
    pub fn xmlFreeNs(ns: xmlNsPtr);
    pub fn xmlSearchNs(doc: xmlDocPtr, node: xmlNodePtr, ns_prefix: *const xmlChar) -> xmlNsPtr;
    pub fn xmlSearchNsByHref(doc: xmlDocPtr, node: xmlNodePtr, href: *const xmlChar) -> xmlNsPtr;
    pub fn xmlSetNs(node: xmlNodePtr, ns: xmlNsPtr);
    pub fn xmlReconciliateNs(doc: xmlDocPtr, tree: xmlNodePtr) -> c_int;
    pub fn xmlGetNodePath(node: *const xmlNode) -> *mut xmlChar;
    pub fn xmlGetLineNo(node: *const xmlNode) -> c_long;
    pub fn xmlIsBlankNode(node: *const xmlNode) -> c_int;
    pub fn xmlBufferCreate() -> *mut xmlBuffer;
    pub fn xmlBufferAdd(buf: *mut xmlBuffer, data: *const xmlChar, len: c_int) -> c_int;
    pub fn xmlBufferFree(buf: *mut xmlBuffer);
    pub fn xmlBufferContent(buf: *const xmlBuffer) -> *const xmlChar;
    pub fn xmlBufferLength(buf: *const xmlBuffer) -> c_int;
    pub fn xmlStrEqual(a: *const xmlChar, b: *const xmlChar) -> c_int;
    pub fn xmlSaveNoEmptyTagsSet(v: c_int);
    pub fn xmlDocDumpMemory(doc: xmlDocPtr, mem: *mut *mut xmlChar, size: *mut c_int);
    pub fn xmlFreeDtd(cur: xmlDtdPtr);
    pub fn xmlGetIntSubset(doc: *const xmlDoc) -> xmlDtdPtr;
    pub fn xmlValidateDocument(ctxt: *mut c_void, doc: xmlDocPtr) -> c_int;
    pub fn xmlValidateDtd(vctxt: *mut c_void, doc: xmlDocPtr, dtd: xmlDtdPtr) -> c_int;
    pub fn php_dom_shim_text_entity(doc: xmlDocPtr, name: *const xmlChar) -> xmlNodePtr;
    pub fn php_dom_shim_add_dtd_entity(
        doc: xmlDocPtr,
        dtd: xmlDtdPtr,
        name: *const xmlChar,
        kind: c_int,
        content: *const xmlChar,
        original: *const xmlChar,
        public: *const xmlChar,
        system: *const xmlChar,
    ) -> c_int;
    pub fn xmlAddNotationDecl(
        context: *mut c_void,
        dtd: xmlDtdPtr,
        name: *const xmlChar,
        public_id: *const xmlChar,
        system_id: *const xmlChar,
    ) -> *mut c_void;
    pub fn xmlHashScan(
        table: xmlHashTablePtr,
        callback: unsafe extern "C" fn(*mut c_void, *mut c_void, *const xmlChar),
        data: *mut c_void,
    );
    pub fn xmlHashSize(ht: xmlHashTablePtr) -> c_int;
    pub fn xmlHashLookup(ht: xmlHashTablePtr, name: *const xmlChar) -> *mut c_void;
    pub fn xmlHasFeature(feature: c_int) -> c_int;
    pub fn xmlC14NDocDumpMemory(
        doc: xmlDocPtr,
        nodes: *mut xmlNodeSet,
        mode: c_int,
        inclusive_ns_prefixes: *mut *mut xmlChar,
        with_comments: c_int,
        doc_txt_ptr: *mut *mut xmlChar,
    ) -> c_int;
    pub fn xmlC14NDocSaveTo(
        doc: xmlDocPtr,
        nodes: *mut xmlNodeSet,
        mode: c_int,
        inclusive_ns_prefixes: *mut *mut xmlChar,
        with_comments: c_int,
        buf: *mut c_void,
    ) -> c_int;
    pub fn xmlXPathOrderDocElems(doc: xmlDocPtr) -> c_long;
    pub fn xmlValidateNMToken(value: *const xmlChar, space: c_int) -> c_int;
    pub fn xmlNewDocProp(doc: xmlDocPtr, name: *const xmlChar, value: *const xmlChar)
    -> xmlAttrPtr;
    pub fn xmlNodeGetBase(doc: xmlDocPtr, cur: xmlNodePtr) -> *mut xmlChar;
    pub fn xmlRemoveID(doc: xmlDocPtr, attr: xmlAttrPtr) -> c_int;
    pub fn xmlCreateIntSubset(
        doc: xmlDocPtr,
        name: *const xmlChar,
        external_id: *const xmlChar,
        system_id: *const xmlChar,
    ) -> xmlDtdPtr;
    pub fn xmlNewDtd(
        doc: xmlDocPtr,
        name: *const xmlChar,
        external_id: *const xmlChar,
        system_id: *const xmlChar,
    ) -> xmlDtdPtr;
    pub fn xmlXIncludeProcessFlags(doc: xmlDocPtr, flags: c_int) -> c_int;
    pub fn xmlCopyDoc(doc: xmlDocPtr, recursive: c_int) -> xmlDocPtr;
    pub fn xmlNewText(content: *const xmlChar) -> xmlNodePtr;
    pub fn xmlNewComment(content: *const xmlChar) -> xmlNodePtr;
    pub fn xmlNewPI(name: *const xmlChar, content: *const xmlChar) -> xmlNodePtr;
    pub fn xmlSetPropAlt(
        node: xmlNodePtr,
        ns: xmlNsPtr,
        name: *const xmlChar,
        value: *const xmlChar,
    ) -> xmlAttrPtr;

    // ---- parser ----
    pub fn xmlCreateMemoryParserCtxt(buffer: *const c_char, size: c_int) -> xmlParserCtxtPtr;
    pub fn xmlCreateFileParserCtxt(filename: *const c_char) -> xmlParserCtxtPtr;
    pub fn xmlParseDocument(ctxt: xmlParserCtxtPtr);
    pub fn xmlFreeParserCtxt(ctxt: xmlParserCtxtPtr);
    pub fn xmlCtxtUseOptions(ctxt: xmlParserCtxtPtr, options: c_int) -> c_int;
    pub fn xmlFindCharEncodingHandler(name: *const c_char) -> *mut c_void;
    pub fn xmlSwitchToEncoding(ctxt: *mut xmlParserCtxt, handler: *mut c_void) -> c_int;
    pub fn xmlCharEncCloseFunc(handler: *mut c_void) -> c_int;
    pub fn xmlCharEncInFunc(
        handler: *mut c_void,
        out: *mut xmlBuffer,
        input: *mut xmlBuffer,
    ) -> c_int;
    pub fn xmlCharEncOutFunc(
        handler: *mut c_void,
        out: *mut xmlBuffer,
        input: *mut xmlBuffer,
    ) -> c_int;
    pub fn xmlCanonicPath(path: *const xmlChar) -> *mut xmlChar;
    pub fn htmlNewDoc(uri: *const xmlChar, external_id: *const xmlChar) -> xmlDocPtr;
    pub fn htmlCtxtUseOptions(ctxt: xmlParserCtxtPtr, options: c_int) -> c_int;
    pub fn xmlReadMemory(
        buffer: *const c_char,
        size: c_int,
        url: *const c_char,
        encoding: *const c_char,
        options: c_int,
    ) -> xmlDocPtr;
    pub fn xmlReadFile(
        filename: *const c_char,
        encoding: *const c_char,
        options: c_int,
    ) -> xmlDocPtr;
    pub fn htmlReadMemory(
        buffer: *const c_char,
        size: c_int,
        url: *const c_char,
        encoding: *const c_char,
        options: c_int,
    ) -> xmlDocPtr;
    pub fn htmlReadFile(
        filename: *const c_char,
        encoding: *const c_char,
        options: c_int,
    ) -> xmlDocPtr;

    // ---- xmlreader ----
    pub fn xmlReaderForFile(
        filename: *const c_char,
        encoding: *const c_char,
        options: c_int,
    ) -> xmlTextReaderPtr;
    pub fn xmlNewTextReader(input: xmlParserInputBufferPtr, uri: *const c_char)
    -> xmlTextReaderPtr;
    pub fn xmlTextReaderSetup(
        reader: xmlTextReaderPtr,
        input: xmlParserInputBufferPtr,
        url: *const c_char,
        encoding: *const c_char,
        options: c_int,
    ) -> c_int;
    pub fn xmlTextReaderRead(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderNext(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderNodeType(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderConstName(reader: xmlTextReaderPtr) -> *const xmlChar;
    pub fn xmlTextReaderConstLocalName(reader: xmlTextReaderPtr) -> *const xmlChar;
    pub fn xmlTextReaderConstValue(reader: xmlTextReaderPtr) -> *const xmlChar;
    pub fn xmlTextReaderConstBaseUri(reader: xmlTextReaderPtr) -> *const xmlChar;
    pub fn xmlTextReaderConstNamespaceUri(reader: xmlTextReaderPtr) -> *const xmlChar;
    pub fn xmlTextReaderConstPrefix(reader: xmlTextReaderPtr) -> *const xmlChar;
    pub fn xmlTextReaderConstXmlLang(reader: xmlTextReaderPtr) -> *const xmlChar;
    pub fn xmlTextReaderAttributeCount(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderHasAttributes(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderHasValue(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderIsDefault(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderIsEmptyElement(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderDepth(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderIsValid(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderGetAttribute(
        reader: xmlTextReaderPtr,
        name: *const xmlChar,
    ) -> *mut xmlChar;
    pub fn xmlTextReaderGetAttributeNo(reader: xmlTextReaderPtr, no: c_int) -> *mut xmlChar;
    pub fn xmlTextReaderGetAttributeNs(
        reader: xmlTextReaderPtr,
        local_name: *const xmlChar,
        namespace_uri: *const xmlChar,
    ) -> *mut xmlChar;
    pub fn xmlTextReaderMoveToAttribute(reader: xmlTextReaderPtr, name: *const xmlChar) -> c_int;
    pub fn xmlTextReaderMoveToAttributeNo(reader: xmlTextReaderPtr, no: c_int) -> c_int;
    pub fn xmlTextReaderMoveToAttributeNs(
        reader: xmlTextReaderPtr,
        local_name: *const xmlChar,
        namespace_uri: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextReaderMoveToElement(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderMoveToFirstAttribute(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderMoveToNextAttribute(reader: xmlTextReaderPtr) -> c_int;
    pub fn xmlTextReaderLookupNamespace(
        reader: xmlTextReaderPtr,
        prefix: *const xmlChar,
    ) -> *mut xmlChar;
    pub fn xmlTextReaderGetParserProp(reader: xmlTextReaderPtr, prop: c_int) -> c_int;
    pub fn xmlTextReaderSetParserProp(reader: xmlTextReaderPtr, prop: c_int, value: c_int)
    -> c_int;
    pub fn xmlTextReaderReadInnerXml(reader: xmlTextReaderPtr) -> *mut xmlChar;
    pub fn xmlTextReaderReadOuterXml(reader: xmlTextReaderPtr) -> *mut xmlChar;
    pub fn xmlTextReaderReadString(reader: xmlTextReaderPtr) -> *mut xmlChar;
    pub fn xmlTextReaderExpand(reader: xmlTextReaderPtr) -> xmlNodePtr;
    pub fn xmlTextReaderSchemaValidate(reader: xmlTextReaderPtr, xsd: *const c_char) -> c_int;
    pub fn xmlReaderForIO(
        ioread: Option<xmlInputReadCallback>,
        ioclose: Option<xmlInputCloseCallback>,
        ioctx: *mut c_void,
        url: *const c_char,
        encoding: *const c_char,
        options: c_int,
    ) -> xmlTextReaderPtr;
    pub fn xmlFreeTextReader(reader: xmlTextReaderPtr);
    pub fn xmlParserInputBufferCreateMem(
        mem: *const c_char,
        size: c_int,
        enc: c_int,
    ) -> xmlParserInputBufferPtr;
    pub fn xmlFreeParserInputBuffer(input: xmlParserInputBufferPtr);

    // ---- relaxng ----
    pub fn xmlRelaxNGNewParserCtxt(url: *const c_char) -> xmlRelaxNGParserCtxtPtr;
    pub fn xmlRelaxNGNewMemParserCtxt(
        buffer: *const c_char,
        size: c_int,
    ) -> xmlRelaxNGParserCtxtPtr;
    pub fn xmlRelaxNGParse(ctxt: xmlRelaxNGParserCtxtPtr) -> xmlRelaxNGPtr;
    pub fn xmlRelaxNGFreeParserCtxt(ctxt: xmlRelaxNGParserCtxtPtr);
    pub fn xmlRelaxNGFree(schema: xmlRelaxNGPtr);
    pub fn xmlTextReaderRelaxNGSetSchema(reader: xmlTextReaderPtr, schema: xmlRelaxNGPtr) -> c_int;

    // ---- xmlwriter ----
    pub fn xmlNewTextWriter(out: xmlOutputBufferPtr) -> xmlTextWriterPtr;
    pub fn xmlNewTextWriterMemory(buf: xmlBufferPtr, compression: c_int) -> xmlTextWriterPtr;
    pub fn xmlNewTextWriterFilename(uri: *const c_char, compression: c_int) -> xmlTextWriterPtr;
    pub fn xmlTextWriterFlush(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlFreeTextWriter(writer: xmlTextWriterPtr);
    pub fn xmlTextWriterSetIndent(writer: xmlTextWriterPtr, indent: c_int) -> c_int;
    pub fn xmlTextWriterSetIndentString(writer: xmlTextWriterPtr, s: *const xmlChar) -> c_int;
    pub fn xmlTextWriterStartDocument(
        writer: xmlTextWriterPtr,
        version: *const c_char,
        encoding: *const c_char,
        standalone: *const c_char,
    ) -> c_int;
    pub fn xmlTextWriterEndDocument(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterStartComment(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterEndComment(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterWriteComment(writer: xmlTextWriterPtr, content: *const xmlChar) -> c_int;
    pub fn xmlTextWriterStartAttribute(writer: xmlTextWriterPtr, name: *const xmlChar) -> c_int;
    pub fn xmlTextWriterStartAttributeNS(
        writer: xmlTextWriterPtr,
        prefix: *const xmlChar,
        name: *const xmlChar,
        namespace_uri: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterEndAttribute(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterWriteAttribute(
        writer: xmlTextWriterPtr,
        name: *const xmlChar,
        content: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterWriteAttributeNS(
        writer: xmlTextWriterPtr,
        prefix: *const xmlChar,
        name: *const xmlChar,
        namespace_uri: *const xmlChar,
        content: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterStartElement(writer: xmlTextWriterPtr, name: *const xmlChar) -> c_int;
    pub fn xmlTextWriterStartElementNS(
        writer: xmlTextWriterPtr,
        prefix: *const xmlChar,
        name: *const xmlChar,
        namespace_uri: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterEndElement(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterFullEndElement(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterWriteElement(
        writer: xmlTextWriterPtr,
        name: *const xmlChar,
        content: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterWriteElementNS(
        writer: xmlTextWriterPtr,
        prefix: *const xmlChar,
        name: *const xmlChar,
        namespace_uri: *const xmlChar,
        content: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterStartPI(writer: xmlTextWriterPtr, target: *const xmlChar) -> c_int;
    pub fn xmlTextWriterEndPI(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterWritePI(
        writer: xmlTextWriterPtr,
        target: *const xmlChar,
        content: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterStartCDATA(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterEndCDATA(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterWriteCDATA(writer: xmlTextWriterPtr, content: *const xmlChar) -> c_int;
    pub fn xmlTextWriterWriteRaw(writer: xmlTextWriterPtr, content: *const xmlChar) -> c_int;
    pub fn xmlTextWriterWriteString(writer: xmlTextWriterPtr, content: *const xmlChar) -> c_int;
    pub fn xmlTextWriterStartDTD(
        writer: xmlTextWriterPtr,
        name: *const xmlChar,
        pubid: *const xmlChar,
        sysid: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterEndDTD(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterWriteDTD(
        writer: xmlTextWriterPtr,
        name: *const xmlChar,
        pubid: *const xmlChar,
        sysid: *const xmlChar,
        subset: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterStartDTDElement(writer: xmlTextWriterPtr, name: *const xmlChar) -> c_int;
    pub fn xmlTextWriterEndDTDElement(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterWriteDTDElement(
        writer: xmlTextWriterPtr,
        name: *const xmlChar,
        content: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterStartDTDAttlist(writer: xmlTextWriterPtr, name: *const xmlChar) -> c_int;
    pub fn xmlTextWriterEndDTDAttlist(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterWriteDTDAttlist(
        writer: xmlTextWriterPtr,
        name: *const xmlChar,
        content: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterStartDTDEntity(
        writer: xmlTextWriterPtr,
        pe: c_int,
        name: *const xmlChar,
    ) -> c_int;
    pub fn xmlTextWriterEndDTDEntity(writer: xmlTextWriterPtr) -> c_int;
    pub fn xmlTextWriterWriteDTDEntity(
        writer: xmlTextWriterPtr,
        pe: c_int,
        name: *const xmlChar,
        pubid: *const xmlChar,
        sysid: *const xmlChar,
        ndataid: *const xmlChar,
        content: *const xmlChar,
    ) -> c_int;

    // ---- output buffers / uri ----
    pub fn xmlOutputBufferCreateIO(
        iowrite: Option<xmlOutputWriteCallback>,
        ioclose: Option<xmlOutputCloseCallback>,
        ioctx: *mut c_void,
        encoder: *mut c_void,
    ) -> xmlOutputBufferPtr;
    pub fn xmlOutputBufferClose(out: xmlOutputBufferPtr) -> c_int;
    pub fn xmlCreateURI() -> xmlURIPtr;
    pub fn xmlParseURIReference(uri: xmlURIPtr, s: *const c_char) -> c_int;
    pub fn xmlFreeURI(uri: xmlURIPtr);
    pub fn xmlURIEscapeStr(s: *const xmlChar, list: *const xmlChar) -> *mut xmlChar;

    // ---- xpath ----
    pub fn xmlXPathNewContext(doc: xmlDocPtr) -> xmlXPathContextPtr;
    pub fn xmlXPathFreeContext(ctxt: xmlXPathContextPtr);
    pub fn xmlXPathEvalExpression(
        expr: *const xmlChar,
        ctxt: xmlXPathContextPtr,
    ) -> xmlXPathObjectPtr;
    pub fn xmlXPathFreeObject(obj: xmlXPathObjectPtr);
    pub fn xmlXPathRegisterNs(
        ctxt: xmlXPathContextPtr,
        prefix: *const xmlChar,
        ns_uri: *const xmlChar,
    ) -> c_int;
    pub fn xmlXPathRegisterFuncNS(
        ctxt: xmlXPathContextPtr,
        name: *const xmlChar,
        namespace: *const xmlChar,
        function: unsafe extern "C" fn(*mut c_void, c_int),
    ) -> c_int;
    pub fn xmlXPathCastToString(val: xmlXPathObjectPtr) -> *mut xmlChar;
    pub fn xmlXPathCompiledEval(comp: *mut c_void, ctx: xmlXPathContextPtr) -> xmlXPathObjectPtr;

    // ---- lexbor diagnostics (third_party/dom/html_diagnostics.c) ----
    pub fn php_dom_shim_html_diagnostics(
        html: *const c_char,
        length: usize,
        no_implied: c_int,
        utf8_input: c_int,
        errors: *mut *mut PhpDomHtmlError,
        error_count: *mut usize,
        lines: *mut *mut PhpDomHtmlNodeLine,
        line_count: *mut usize,
        document: *mut *mut c_void,
    ) -> c_int;
    pub fn php_dom_shim_html_diagnostics_free(
        errors: *mut PhpDomHtmlError,
        lines: *mut PhpDomHtmlNodeLine,
    );
    pub fn php_dom_shim_html_document_destroy(document: *mut c_void);
    pub fn php_dom_shim_node_set_source_line(node: xmlNodePtr, line: usize);

    // ---- the shim (third_party/dom/dom_compat.c) ----
    pub fn php_dom_shim_set_deregister_hook(cb: Option<unsafe extern "C" fn(xmlNodePtr)>);
    pub fn php_dom_shim_node_type(n: *const xmlNode) -> c_int;
    pub fn php_dom_shim_is_predefined_entity(n: *const xmlNode) -> c_int;
    pub fn php_dom_shim_node_name(n: *const xmlNode) -> *const xmlChar;
    pub fn php_dom_shim_node_children(n: *const xmlNode) -> xmlNodePtr;
    pub fn php_dom_shim_fix_adopted_node(
        source: xmlDocPtr,
        target: xmlDocPtr,
        node: xmlNodePtr,
        modern: c_int,
    );
    pub fn php_dom_shim_clear_node_children(n: xmlNodePtr);
    pub fn php_dom_shim_retain_node_namespaces(n: xmlNodePtr);
    pub fn php_dom_shim_node_last(n: *const xmlNode) -> xmlNodePtr;
    pub fn php_dom_shim_node_parent(n: *const xmlNode) -> xmlNodePtr;
    pub fn php_dom_shim_node_set_parent(n: xmlNodePtr, parent: xmlNodePtr);
    pub fn php_dom_shim_node_next(n: *const xmlNode) -> xmlNodePtr;
    pub fn php_dom_shim_reconcile_docless(node: xmlNodePtr);
    pub fn php_dom_shim_node_prev(n: *const xmlNode) -> xmlNodePtr;
    pub fn php_dom_shim_insert_first_child(parent: xmlNodePtr, child: xmlNodePtr);
    pub fn php_dom_shim_node_doc(n: *const xmlNode) -> xmlDocPtr;
    pub fn php_dom_shim_node_content(n: *const xmlNode) -> *mut xmlChar;
    pub fn php_dom_shim_node_properties(n: *const xmlNode) -> xmlNodePtr;
    pub fn php_dom_shim_restore_property(node: xmlNodePtr, attr: xmlAttrPtr, previous: xmlAttrPtr);
    pub fn php_dom_shim_node_line(n: *const xmlNode) -> c_int;
    pub fn php_dom_shim_node_set_first_line(n: xmlNodePtr);
    pub fn php_dom_shim_node_set_line(n: xmlNodePtr, line: u16);
    pub fn php_dom_shim_node_ns(n: *const xmlNode) -> xmlNsPtr;
    pub fn php_dom_shim_node_ns_def(n: *const xmlNode) -> xmlNsPtr;
    pub fn php_dom_shim_node_set_ns_def(n: xmlNodePtr, ns: xmlNsPtr);
    pub fn php_dom_shim_set_node_type(n: xmlNodePtr, t: c_int);
    pub fn php_dom_shim_node_set_ns(n: xmlNodePtr, ns: xmlNsPtr);
    pub fn php_dom_shim_node_set_name(n: xmlNodePtr, name: *const xmlChar);
    pub fn php_dom_shim_node_set_content(n: xmlNodePtr, content: *mut xmlChar);
    pub fn php_dom_shim_node_private(n: *const xmlNode) -> *mut c_void;
    pub fn php_dom_shim_node_set_private(n: xmlNodePtr, p: *mut c_void);

    pub fn php_dom_shim_doc_version(d: *const xmlDoc) -> *const xmlChar;
    pub fn php_dom_shim_doc_set_version(d: xmlDocPtr, v: *mut xmlChar);
    pub fn php_dom_shim_doc_encoding(d: *const xmlDoc) -> *const xmlChar;
    pub fn php_dom_shim_doc_set_encoding(d: xmlDocPtr, e: *mut xmlChar);
    pub fn php_dom_shim_doc_standalone(d: *const xmlDoc) -> c_int;
    pub fn php_dom_shim_doc_set_standalone(d: xmlDocPtr, s: c_int);
    pub fn php_dom_shim_doc_url(d: *const xmlDoc) -> *const xmlChar;
    pub fn php_dom_shim_doc_set_url(d: xmlDocPtr, u: *mut xmlChar);
    pub fn php_dom_shim_doc_children(d: *const xmlDoc) -> xmlNodePtr;
    pub fn php_dom_shim_doc_int_subset(d: *const xmlDoc) -> xmlDtdPtr;
    pub fn php_dom_shim_dtd_add_attribute(
        dtd: xmlDtdPtr,
        element: *const xmlChar,
        name: *const xmlChar,
        prefix: *const xmlChar,
        kind: c_int,
        default_kind: c_int,
        default: *const xmlChar,
        values: *const *const xmlChar,
        value_count: usize,
    ) -> c_int;
    pub fn php_dom_shim_dtd_attribute_values(node: *const xmlNode) -> *const xmlEnumeration;
    pub fn php_dom_shim_dtd_enumeration_next(
        entry: *const xmlEnumeration,
        name: *mut *const xmlChar,
    ) -> *const xmlEnumeration;
    pub fn php_dom_shim_dtd_attribute(
        node: *const xmlNode,
        element: *mut *const xmlChar,
        prefix: *mut *const xmlChar,
        default_kind: *mut c_int,
        default: *mut *const xmlChar,
    ) -> c_int;
    pub fn php_dom_shim_dtd_attribute_type(
        doc: xmlDocPtr,
        element: *const xmlChar,
        name: *const xmlChar,
        prefix: *const xmlChar,
        default: *mut *const xmlChar,
    ) -> c_int;
    pub fn xmlAddID(
        context: *mut c_void,
        doc: xmlDocPtr,
        value: *const xmlChar,
        attribute: xmlAttrPtr,
    ) -> *mut c_void;
    pub fn xmlGetID(doc: xmlDocPtr, value: *const xmlChar) -> xmlAttrPtr;
    pub fn xmlValidateAttributeValue(kind: c_int, value: *const xmlChar) -> c_int;
    pub fn php_dom_shim_dtd_add_simple_element(
        dtd: xmlDtdPtr,
        name: *const xmlChar,
        empty: c_int,
    ) -> c_int;
    pub fn php_dom_shim_dtd_new_particle(
        dtd: xmlDtdPtr,
        kind: c_int,
        name: *const xmlChar,
        left: *mut xmlElementContent,
        right: *mut xmlElementContent,
        occurrence: c_int,
    ) -> *mut xmlElementContent;
    pub fn php_dom_shim_dtd_free_particle(dtd: xmlDtdPtr, node: *mut xmlElementContent);
    pub fn php_dom_shim_dtd_add_element_content(
        dtd: xmlDtdPtr,
        name: *const xmlChar,
        mixed: c_int,
        content: *mut xmlElementContent,
    ) -> c_int;
    pub fn php_dom_shim_dtd_element_content(node: *const xmlNode) -> *const xmlElementContent;
    pub fn php_dom_shim_dtd_simple_element_model(node: *const xmlNode) -> *const xmlChar;
    pub fn php_dom_shim_dtd_element_prefix(node: *const xmlNode) -> *const xmlChar;
    pub fn php_dom_shim_dtd_has_declaration_tables(dtd: *const xmlDtd) -> c_int;
    pub fn php_dom_shim_doc_ext_subset(d: *const xmlDoc) -> xmlDtdPtr;
    pub fn php_dom_shim_doc_set_int_subset(d: xmlDocPtr, dtd: xmlDtdPtr);
    pub fn php_dom_shim_doc_type(d: *const xmlDoc) -> c_int;
    pub fn php_dom_shim_doc_set_type(d: xmlDocPtr, t: c_int);

    pub fn php_dom_shim_ns_href(ns: *const xmlNs) -> *const xmlChar;
    pub fn php_dom_shim_ns_prefix(ns: *const xmlNs) -> *const xmlChar;
    pub fn php_dom_shim_ns_next(ns: *const xmlNs) -> xmlNsPtr;
    pub fn php_dom_shim_ns_mark_implicit(ns: xmlNsPtr);
    pub fn php_dom_shim_ns_is_implicit(ns: *const xmlNs) -> c_int;
    pub fn php_dom_shim_ns_set_next(ns: xmlNsPtr, next: xmlNsPtr);
    pub fn php_dom_shim_ns_context(ns: *const xmlNs) -> xmlDocPtr;
    pub fn php_dom_shim_fake_ns_decl(orig: xmlNsPtr, doc: xmlDocPtr) -> xmlNodePtr;
    pub fn php_dom_shim_free_fake_ns_decl(node: xmlNodePtr);

    pub fn php_dom_shim_attr_next(a: *const xmlAttr) -> xmlAttrPtr;
    pub fn php_dom_shim_attr_prev(a: *const xmlAttr) -> xmlAttrPtr;
    pub fn php_dom_shim_attr_name(a: *const xmlAttr) -> *const xmlChar;
    pub fn php_dom_shim_attr_children(a: *const xmlAttr) -> xmlNodePtr;
    pub fn php_dom_shim_attr_ns(a: *const xmlAttr) -> xmlNsPtr;
    pub fn php_dom_shim_attr_parent(a: *const xmlAttr) -> xmlNodePtr;
    pub fn php_dom_shim_attr_value_eq(a: *const xmlAttr, value: *const xmlChar) -> c_int;
    pub fn php_dom_shim_attr_atype(a: *const xmlAttr) -> c_int;
    pub fn php_dom_shim_attr_set_atype(a: xmlAttrPtr, value: c_int);
    pub fn php_dom_shim_xml_free(p: *mut c_void);
    pub fn php_dom_shim_xml_strdup(s: *const xmlChar) -> *mut xmlChar;
    pub fn php_dom_shim_attr_value(a: *const xmlAttr, should_free: *mut c_int) -> *mut xmlChar;
    pub fn php_dom_shim_attr_set_ns(a: xmlAttrPtr, ns: xmlNsPtr);

    pub fn php_dom_shim_dtd_name(d: *const xmlDtd) -> *const xmlChar;
    pub fn php_dom_shim_dtd_external_id(d: *const xmlDtd) -> *const xmlChar;
    pub fn php_dom_shim_dtd_system_id(d: *const xmlDtd) -> *const xmlChar;
    pub fn php_dom_shim_dtd_entities(d: *const xmlDtd) -> *mut c_void;
    pub fn php_dom_shim_dtd_pentities(d: *const xmlDtd) -> *mut c_void;
    pub fn php_dom_shim_dtd_notations(d: *const xmlDtd) -> *mut c_void;

    pub fn php_dom_shim_entity_name(e: *const xmlEntity) -> *const xmlChar;
    pub fn php_dom_shim_notation_name(n: *const c_void) -> *const xmlChar;
    pub fn php_dom_shim_notation_public_id(n: *const c_void) -> *const xmlChar;
    pub fn php_dom_shim_notation_system_id(n: *const c_void) -> *const xmlChar;
    pub fn php_dom_shim_entity_orig(e: *const xmlEntity) -> *const xmlChar;
    pub fn php_dom_shim_entity_content(e: *const xmlEntity) -> *const xmlChar;
    pub fn php_dom_shim_entity_external_id(e: *const xmlEntity) -> *const xmlChar;
    pub fn php_dom_shim_entity_system_id(e: *const xmlEntity) -> *const xmlChar;
    pub fn php_dom_shim_entity_etype(e: *const xmlEntity) -> c_int;

    pub fn php_dom_shim_sanitize_parse_ctxt(ctxt: xmlParserCtxtPtr);
    pub fn php_dom_shim_ctxt_set_directory(ctxt: xmlParserCtxtPtr, dir: *const c_char);
    pub fn php_dom_shim_ctxt_directory(ctxt: xmlParserCtxtPtr) -> *const c_char;
    pub fn php_dom_shim_doc_inherit_url(doc: xmlDocPtr, ctxt: xmlParserCtxtPtr);
    pub fn php_dom_shim_ctxt_set_filename(ctxt: xmlParserCtxtPtr, filename: *const c_char);
    pub fn php_dom_shim_ctxt_line(ctxt: xmlParserCtxtPtr) -> c_int;
    pub fn php_dom_shim_ctxt_col(ctxt: xmlParserCtxtPtr) -> c_int;
    pub fn php_dom_shim_ctxt_input_filename(ctxt: xmlParserCtxtPtr) -> *const c_char;
    /// `php_libxml_ctx_error_level`'s suffix: owned, free with `libc::free`.
    pub fn php_dom_shim_ctx_suffix(
        ctxt: xmlParserCtxtPtr,
        msg: *const c_char,
        line: c_int,
    ) -> *mut c_char;
    pub fn php_dom_shim_ctxt_well_formed(ctxt: xmlParserCtxtPtr) -> c_int;
    pub fn php_dom_shim_ctxt_my_doc(ctxt: xmlParserCtxtPtr) -> xmlDocPtr;
    pub fn php_dom_shim_ctxt_set_my_doc(ctxt: xmlParserCtxtPtr, doc: xmlDocPtr);

    pub fn php_dom_shim_set_global_error_handler(cb: Option<ErrorCb>, user: *mut c_void);
    /// The always-installed handler for messages outside a parse context.
    pub fn php_dom_shim_set_fallback_error(cb: Option<ErrorCb>, user: *mut c_void);
    pub fn php_dom_shim_clear_global_error_handler();
    pub fn php_dom_shim_reset_request_error_buffer();
    pub fn php_dom_shim_push_errors(ctxt: xmlParserCtxtPtr, cb: Option<ErrorCb>, user: *mut c_void);
    /// The same, with a NULL callback context (libxml2 calls back per
    /// fragment, as ext/libxml's `xmlReadMemory` path sees it).
    pub fn php_dom_shim_push_errors_ex(
        ctxt: xmlParserCtxtPtr,
        cb: Option<ErrorCb>,
        user: *mut c_void,
        bare: c_int,
    );
    pub fn php_dom_shim_pop_errors(ctxt: xmlParserCtxtPtr);
    pub fn php_dom_shim_set_structured_errors(cb: Option<StructuredErrorCb>, user: *mut c_void);
    pub fn php_dom_shim_html_create_ctxt(
        source: *const c_char,
        len: c_int,
        file: *const c_char,
    ) -> xmlParserCtxtPtr;
    pub fn php_dom_shim_html_parse(ctxt: xmlParserCtxtPtr, options: c_int);
    pub fn php_dom_shim_html_take_doc(ctxt: xmlParserCtxtPtr) -> xmlDocPtr;
    pub fn php_dom_shim_html_free_ctxt(ctxt: xmlParserCtxtPtr);
    pub fn php_dom_shim_get_last_error(
        level: *mut c_int,
        code: *mut c_int,
        column: *mut c_int,
        message: *mut *const c_char,
        file: *mut *const c_char,
        line: *mut c_int,
    ) -> c_int;
    pub fn xmlResetLastError();

    // ---- external entity loader ----
    pub fn php_dom_shim_validate_document(doc: xmlDocPtr) -> c_int;
    pub fn php_dom_shim_set_entity_loader(cb: Option<EntityLoaderCb>);
    pub fn php_dom_shim_call_default_entity_loader(
        url: *const c_char,
        id: *const c_char,
        ctxt: xmlParserCtxtPtr,
    ) -> *mut c_void;
    pub fn php_dom_shim_set_io_reader(cb: Option<IoReadCb>);
    pub fn php_dom_shim_set_io_writer(cb: Option<IoWriteCb>);
    /// `xmlURIUnescapeString`: owned, free with `php_dom_shim_free`.
    pub fn php_dom_shim_unescape_uri(uri: *const c_char) -> *mut c_char;
    /// Wraps libxml2's `xmlFree` pointer, which Rust cannot call directly.
    pub fn php_dom_shim_free(p: *mut c_void);
    pub fn xmlNewInputFromFile(ctxt: xmlParserCtxtPtr, filename: *const c_char) -> *mut c_void;
    /// Takes ownership of `data` (a malloc'd copy) on success.
    pub fn php_dom_shim_new_input_from_bytes(
        ctxt: xmlParserCtxtPtr,
        data: *mut c_char,
        size: c_int,
    ) -> *mut c_void;
    pub fn php_dom_shim_ctxt_subset_names(
        ctxt: xmlParserCtxtPtr,
        directory: *mut *const c_char,
        int_sub_name: *mut *const c_char,
        ext_sub_uri: *mut *const c_char,
        ext_sub_system: *mut *const c_char,
    );

    pub fn php_dom_shim_dump_node(
        doc: xmlDocPtr,
        node: xmlNodePtr,
        format: c_int,
        encoding: *const c_char,
        out_len: *mut usize,
    ) -> *mut c_char;
    pub fn php_dom_shim_c14n(
        doc: xmlDocPtr,
        subtree: xmlNodePtr,
        nodes: *mut xmlNodeSet,
        mode: c_int,
        prefixes: *mut *mut xmlChar,
        comments: c_int,
        out_len: *mut usize,
    ) -> *mut c_char;
    pub fn php_dom_shim_dump_doc(
        doc: xmlDocPtr,
        options: c_int,
        modern: c_int,
        encoding: *const c_char,
        out_len: *mut usize,
    ) -> *mut c_char;
    pub fn php_dom_shim_dump_node_to_file(
        filename: *const c_char,
        doc: xmlDocPtr,
        node: xmlNodePtr,
        format: c_int,
        encoding: *const c_char,
    ) -> c_int;
    pub fn php_dom_shim_dump_doc_to_file(
        filename: *const c_char,
        doc: xmlDocPtr,
        format: c_int,
        encoding: *const c_char,
    ) -> c_int;
    pub fn php_dom_shim_set_save_no_empty_tags(v: c_int);
    pub fn php_dom_shim_get_save_no_empty_tags() -> c_int;

    pub fn php_dom_shim_doc_old_ns(d: *const xmlDoc) -> xmlNsPtr;
    pub fn php_dom_shim_doc_set_old_ns(d: xmlDocPtr, ns: xmlNsPtr);
    pub fn php_dom_shim_new_ns(
        node: xmlNodePtr,
        href: *const xmlChar,
        prefix: *const xmlChar,
    ) -> xmlNsPtr;
    pub fn php_dom_shim_new_detached_ns(href: *const xmlChar, prefix: *const xmlChar) -> xmlNsPtr;
    pub fn php_dom_shim_remove_ns_decl(
        node: xmlNodePtr,
        href: *const xmlChar,
        prefix: *const xmlChar,
    );
    pub fn php_dom_shim_remove_ns_decl_node(thisp: xmlNodePtr, ns: xmlNsPtr);
    pub fn php_dom_shim_eliminate_ns(thisp: xmlNodePtr, ns: xmlNsPtr);
    pub fn php_dom_shim_rename_local(n: xmlNodePtr, local: *const xmlChar);
    pub fn php_dom_shim_get_attribute_or_nsdecl(
        elem: xmlNodePtr,
        name: *const xmlChar,
    ) -> xmlNodePtr;

    pub fn php_dom_shim_is_html_doc(d: *const xmlDoc) -> c_int;
    pub fn php_dom_shim_init();
    pub fn php_dom_shim_ns_is_html(n: *const xmlNode) -> c_int;
    pub fn php_dom_shim_reconcile_ns(doc: xmlDocPtr, node: xmlNodePtr);
    pub fn php_dom_shim_reconcile_attribute_ns_after_insertion(attr: xmlAttrPtr);
    pub fn php_dom_shim_reconcile_ns_list(doc: xmlDocPtr, node: xmlNodePtr, last: xmlNodePtr);
    pub fn php_dom_shim_pre_insert(
        parent: xmlNodePtr,
        node: xmlNodePtr,
        insertion_point: xmlNodePtr,
        modern: c_int,
    ) -> xmlNodePtr;
    pub fn php_dom_shim_free_temp_fragment(node: xmlNodePtr);
    pub fn php_dom_shim_get_nsdecl(node: xmlNodePtr, local_name: *const xmlChar) -> xmlNsPtr;
    pub fn php_dom_shim_doc_is_html(doc: xmlDocPtr) -> c_int;
    pub fn php_dom_shim_find_existing_attr(
        elem: xmlNodePtr,
        attr: xmlNodePtr,
        use_ns: c_int,
    ) -> xmlAttrPtr;
    pub fn php_dom_shim_dom_get_ns_unchecked(
        node: xmlNodePtr,
        uri: *const xmlChar,
        prefix: *const xmlChar,
    ) -> xmlNsPtr;
    pub fn php_dom_shim_css_query(
        root: xmlNodePtr,
        sel: *const c_char,
        len: usize,
        quirks: c_int,
        mode: c_int,
        out: *mut php_dom_css_nodes,
        errbuf: *mut c_char,
        errlen: usize,
    ) -> c_int;
    pub fn php_dom_shim_css_nodes_free(nodes: *mut php_dom_css_nodes);
    pub fn php_dom_shim_set_attribute_ns_legacy(
        elem: xmlNodePtr,
        uri: *const xmlChar,
        prefix: *const xmlChar,
        local_name: *const xmlChar,
        value: *const xmlChar,
        preserve_children: unsafe extern "C" fn(xmlAttrPtr),
    ) -> c_int;
    pub fn php_dom_shim_schema_validate(
        doc: xmlDocPtr,
        source: *const c_char,
        is_file: c_int,
        flags: c_int,
        begin: Option<extern "C" fn(xmlDocPtr, *mut c_void)>,
        user: *mut c_void,
    ) -> c_int;
    pub fn php_dom_shim_relaxng_validate(
        doc: xmlDocPtr,
        source: *const c_char,
        is_file: c_int,
        begin: Option<extern "C" fn(xmlDocPtr, *mut c_void)>,
        user: *mut c_void,
    ) -> c_int;
    pub fn php_dom_shim_save_html(
        doc: xmlDocPtr,
        node: xmlNodePtr,
        format: c_int,
        out_len: *mut usize,
    ) -> *mut c_char;
    pub fn php_dom_shim_html_save_file(
        filename: *const c_char,
        doc: xmlDocPtr,
        format: c_int,
    ) -> c_int;
    pub fn php_dom_shim_doc_attach_dtd(doc: xmlDocPtr, dtd: xmlDtdPtr);
    pub fn php_dom_shim_dtd_internal_subset(
        doc: xmlDocPtr,
        dtd: xmlDtdPtr,
        out_len: *mut usize,
    ) -> *mut c_char;
    pub fn php_dom_shim_valid_file_path(source: *const c_char) -> *mut c_char;
    pub fn php_dom_shim_getcwd() -> *mut c_char;
    /// `xmlParseURIReference` says whether `source` names a URL scheme.
    pub fn php_xmlrw_uri_has_scheme(source: *const c_char) -> c_int;
    /// Silence libxml's generic error output (XMLWriter's I/O errors).
    pub fn php_xmlrw_quiet_errors(quiet: c_int);
    pub fn php_dom_shim_xpath_set_namespaces(
        ctxt: xmlXPathContextPtr,
        ns: *mut xmlNsPtr,
        nr: c_int,
    );
    pub fn php_dom_shim_xpath_set_errors(
        ctx: xmlXPathContextPtr,
        user: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, *const c_void),
    );
    pub fn php_dom_shim_xpath_error_message(error: *const c_void) -> *const xmlChar;
    pub fn php_dom_shim_hash_iter(ht: *mut c_void, index: c_int) -> xmlNodePtr;
    pub fn php_dom_shim_create_notation(
        name: *const xmlChar,
        external_id: *const xmlChar,
        system_id: *const xmlChar,
    ) -> xmlNodePtr;
    pub fn php_dom_shim_free_notation(node: xmlNodePtr);
    pub fn php_dom_shim_unlink_entity_decl(entity: xmlEntityPtr);
    pub fn php_dom_shim_free_entity(node: xmlNodePtr);
    pub fn php_dom_shim_dtd_unlink_entities(dtd: xmlDtdPtr);
    pub fn php_dom_shim_sync_entity_ref(reference: xmlNodePtr) -> xmlNodePtr;
}

// Shared XPath value-stack bridge (third_party/dom/xpath_compat.c).
unsafe extern "C" {
    pub fn php_dom_shim_xpath_callback_data(ctxt: *mut c_void) -> *mut c_void;
    pub fn php_dom_shim_context_function(ctxt: *mut c_void) -> *const xmlChar;
    pub fn php_dom_shim_context_function_uri(ctxt: *mut c_void) -> *const xmlChar;
    pub fn php_dom_shim_xpath_type(o: xmlXPathObjectPtr) -> c_int;
    pub fn php_dom_shim_xpath_string(o: xmlXPathObjectPtr) -> *const xmlChar;
    pub fn php_dom_shim_xpath_number(o: xmlXPathObjectPtr) -> f64;
    pub fn php_dom_shim_xpath_bool(o: xmlXPathObjectPtr) -> c_int;
    pub fn php_dom_shim_xpath_nodeset_count(o: xmlXPathObjectPtr) -> c_int;
    pub fn php_dom_shim_xpath_nodeset_node(o: xmlXPathObjectPtr, i: c_int) -> xmlNodePtr;
    pub fn php_dom_shim_value_pop(ctxt: *mut c_void) -> xmlXPathObjectPtr;
    pub fn php_dom_shim_value_push(ctxt: *mut c_void, o: xmlXPathObjectPtr);
    pub fn php_dom_shim_new_string(s: *const xmlChar) -> xmlXPathObjectPtr;
    pub fn php_dom_shim_new_boolean(b: c_int) -> xmlXPathObjectPtr;
    pub fn php_dom_shim_new_nodeset(n: xmlNodePtr) -> xmlXPathObjectPtr;
}
