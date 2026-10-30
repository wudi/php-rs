p = 'crates/php-engine/src/builtins/dom/ffi.rs'
s = open(p).read()
old = '''    pub fn xmlNodeGetContent(cur: *const xmlNode) -> *mut xmlChar;'''
new = '''    pub fn xmlNodeGetContent(cur: *const xmlNode) -> *mut xmlChar;
    /// `sxe_xmlNodeListGetString`: the text/CDATA/entity run of a sibling
    /// list, without descending into element children.
    pub fn xmlNodeListGetString(
        doc: *const xmlDoc,
        list: *const xmlNode,
        in_line: c_int,
    ) -> *mut xmlChar;'''
assert old in s
s = s.replace(old, new, 1)
open(p, 'w').write(s)

p = 'crates/php-engine/src/builtins/simplexml/mod.rs'
s = open(p).read()
old = '''/// Text content of a node via `xmlNodeListGetString` (`sxe_xmlNodeListGetString`).
pub fn node_list_string(doc: *mut ffi::xmlDoc, list: *mut ffi::xmlNode) -> Vec<u8> {
    let p = unsafe { ffi::xmlNodeGetContent(list) };
    if p.is_null() {
        return Vec::new();
    }
    let out = dom::xmlbytes(p).unwrap_or_default();
    unsafe { ffi::php_dom_shim_xml_free(p as *mut _) };
    let _ = doc;
    out
}'''
new = '''/// `sxe_xmlNodeListGetString`: the sibling run's text, no element descent.
pub fn node_list_string(doc: *mut ffi::xmlDoc, list: *mut ffi::xmlNode) -> Vec<u8> {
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
}'''
assert old in s
s = s.replace(old, new, 1)
open(p, 'w').write(s)
print("ok")
