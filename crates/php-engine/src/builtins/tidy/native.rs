//! Minimal ownership-safe LibTidy bindings.
use std::{
    ffi::{CStr, CString},
    os::raw::{c_char, c_int, c_uint, c_ulong, c_void},
    ptr::NonNull,
    slice,
};
#[repr(C)]
struct TidyBuffer {
    allocator: *mut c_void,
    bp: *mut u8,
    size: c_uint,
    allocated: c_uint,
    next: c_uint,
}
#[repr(C)]
struct _TidyDoc {
    _opaque: [u8; 0],
}
#[repr(C)]
struct _TidyOption {
    _opaque: [u8; 0],
}
#[repr(C)]
struct _TidyNode {
    _opaque: [u8; 0],
}
#[repr(C)]
struct _TidyAttr {
    _opaque: [u8; 0],
}
type TidyDoc = *mut _TidyDoc;
type TidyOption = *mut _TidyOption;
type TidyNode = *mut _TidyNode;
type TidyAttr = *mut _TidyAttr;
type TidyIterator = *mut c_void;
unsafe extern "C" {
    fn tidyCreate() -> TidyDoc;
    fn tidyRelease(_: TidyDoc);
    fn tidyBufInit(_: *mut TidyBuffer);
    fn tidyBufFree(_: *mut TidyBuffer);
    fn tidyBufAttach(_: *mut TidyBuffer, _: *mut u8, _: c_uint);
    fn tidyBufDetach(_: *mut TidyBuffer);
    fn tidyParseBuffer(_: TidyDoc, _: *mut TidyBuffer) -> c_int;
    fn tidyCleanAndRepair(_: TidyDoc) -> c_int;
    fn tidyRunDiagnostics(_: TidyDoc) -> c_int;
    fn tidyReleaseDate() -> *const c_char;
    fn tidyLibraryVersion() -> *const c_char;
    fn tidyDetectedHtmlVersion(_: TidyDoc) -> c_int;
    fn tidyDetectedXhtml(_: TidyDoc) -> c_int;
    fn tidyDetectedGenericXml(_: TidyDoc) -> c_int;
    fn tidyStatus(_: TidyDoc) -> c_int;
    fn tidyErrorCount(_: TidyDoc) -> c_uint;
    fn tidyWarningCount(_: TidyDoc) -> c_uint;
    fn tidyAccessWarningCount(_: TidyDoc) -> c_uint;
    fn tidyConfigErrorCount(_: TidyDoc) -> c_uint;
    fn tidySaveBuffer(_: TidyDoc, _: *mut TidyBuffer) -> c_int;
    fn tidySetErrorBuffer(_: TidyDoc, _: *mut TidyBuffer) -> c_int;
    fn tidyLoadConfig(_: TidyDoc, _: *const c_char) -> c_int;
    fn tidySetCharEncoding(_: TidyDoc, _: *const c_char) -> c_int;
    fn tidyGetOptionList(_: TidyDoc) -> TidyIterator;
    fn tidyGetNextOption(_: TidyDoc, _: *mut TidyIterator) -> TidyOption;
    fn tidyOptGetType(_: TidyOption) -> c_int;
    fn tidyOptIsReadOnly(_: TidyOption) -> c_int;
    fn tidyOptGetDoc(_: TidyDoc, _: TidyOption) -> *const c_char;
    fn tidyOptGetName(_: TidyOption) -> *const c_char;
    fn tidyOptGetId(_: TidyOption) -> c_int;
    fn tidyGetOptionByName(_: TidyDoc, _: *const c_char) -> TidyOption;
    fn tidyOptGetValue(_: TidyDoc, _: c_int) -> *const c_char;
    fn tidyOptSetValue(_: TidyDoc, _: c_int, _: *const c_char) -> c_int;
    fn tidyOptGetInt(_: TidyDoc, _: c_int) -> c_ulong;
    fn tidyOptSetInt(_: TidyDoc, _: c_int, _: c_ulong) -> c_int;
    fn tidyOptGetBool(_: TidyDoc, _: c_int) -> c_int;
    fn tidyOptSetBool(_: TidyDoc, _: c_int, _: c_int) -> c_int;
    fn tidyGetRoot(_: TidyDoc) -> TidyNode;
    fn tidyGetHtml(_: TidyDoc) -> TidyNode;
    fn tidyGetHead(_: TidyDoc) -> TidyNode;
    fn tidyGetBody(_: TidyDoc) -> TidyNode;
    fn tidyGetParent(_: TidyNode) -> TidyNode;
    fn tidyGetPrev(_: TidyNode) -> TidyNode;
    fn tidyGetNext(_: TidyNode) -> TidyNode;
    fn tidyGetChild(_: TidyNode) -> TidyNode;
    fn tidyNodeGetText(_: TidyDoc, _: TidyNode, _: *mut TidyBuffer) -> c_int;
    fn tidyNodeGetType(_: TidyNode) -> c_int;
    fn tidyNodeGetId(_: TidyNode) -> c_int;
    fn tidyNodeGetName(_: TidyNode) -> *const c_char;
    fn tidyNodeLine(_: TidyNode) -> c_uint;
    fn tidyNodeColumn(_: TidyNode) -> c_uint;
    fn tidyNodeIsProp(_: TidyDoc, _: TidyNode) -> c_int;
    fn tidyAttrFirst(_: TidyNode) -> TidyAttr;
    fn tidyAttrNext(_: TidyAttr) -> TidyAttr;
    fn tidyAttrName(_: TidyAttr) -> *const c_char;
    fn tidyAttrValue(_: TidyAttr) -> *const c_char;
}
fn text(p: *const c_char) -> Option<Vec<u8>> {
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_bytes().to_vec())
}

fn c_string(bytes: &[u8]) -> CString {
    CString::new(bytes.split(|byte| *byte == 0).next().unwrap_or_default()).unwrap()
}

struct Buffer {
    raw: TidyBuffer,
}
impl Buffer {
    pub fn new() -> Self {
        let mut x = std::mem::MaybeUninit::zeroed();
        unsafe {
            tidyBufInit(x.as_mut_ptr());
            Self {
                raw: x.assume_init(),
            }
        }
    }
    fn as_bytes(&self) -> &[u8] {
        if self.raw.bp.is_null() {
            &[]
        } else {
            unsafe { slice::from_raw_parts(self.raw.bp, self.raw.size.saturating_sub(1) as usize) }
        }
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe { tidyBufFree(&mut self.raw) }
    }
}
pub struct Document {
    raw: NonNull<_TidyDoc>,
    errors: Box<Buffer>,
}
impl Document {
    pub fn new() -> Option<Self> {
        let raw = NonNull::new(unsafe { tidyCreate() })?;
        // LibTidy retains the TidyBuffer address until tidyRelease.
        let mut document = Self {
            raw,
            errors: Box::new(Buffer::new()),
        };
        if unsafe { tidySetErrorBuffer(document.p(), &mut document.errors.raw) } != 0 {
            return None;
        }
        document.option(b"force-output").set_bool(true);
        document.option(b"tidy-mark").set_bool(false);
        Some(document)
    }

    fn p(&self) -> TidyDoc {
        self.raw.as_ptr()
    }

    pub fn parse(&mut self, input: &[u8]) -> i32 {
        let Ok(size) = c_uint::try_from(input.len()) else {
            return -libc::EOVERFLOW;
        };
        let mut input = input.to_vec();
        let mut buffer = Buffer::new();
        // LibTidy's pushback may write to the attached input buffer.
        // Detach it before Buffer::drop because the Vec owns the bytes.
        unsafe {
            tidyBufAttach(&mut buffer.raw, input.as_mut_ptr(), size);
            let status = tidyParseBuffer(self.p(), &mut buffer.raw);
            tidyBufDetach(&mut buffer.raw);
            status
        }
    }

    pub fn release_date() -> Vec<u8> {
        text(unsafe { tidyReleaseDate() }).unwrap_or_default()
    }

    pub fn library_version() -> Vec<u8> {
        text(unsafe { tidyLibraryVersion() }).unwrap_or_default()
    }

    pub fn html_version(&self) -> i32 {
        unsafe { tidyDetectedHtmlVersion(self.p()) }
    }

    pub fn is_xhtml(&self) -> bool {
        unsafe { tidyDetectedXhtml(self.p()) != 0 }
    }

    pub fn is_xml(&self) -> bool {
        unsafe { tidyDetectedGenericXml(self.p()) != 0 }
    }

    pub fn clean_repair(&mut self) -> i32 {
        unsafe { tidyCleanAndRepair(self.p()) }
    }
    pub fn diagnose(&mut self) -> i32 {
        unsafe { tidyRunDiagnostics(self.p()) }
    }
    pub fn status(&self) -> i32 {
        unsafe { tidyStatus(self.p()) }
    }
    pub fn errors(&self) -> u32 {
        unsafe { tidyErrorCount(self.p()) }
    }
    pub fn warnings(&self) -> u32 {
        unsafe { tidyWarningCount(self.p()) }
    }
    pub fn access_warnings(&self) -> u32 {
        unsafe { tidyAccessWarningCount(self.p()) }
    }
    pub fn config_errors(&self) -> u32 {
        unsafe { tidyConfigErrorCount(self.p()) }
    }
    pub fn output(&mut self) -> Vec<u8> {
        let mut buffer = Buffer::new();
        unsafe { tidySaveBuffer(self.p(), &mut buffer.raw) };
        buffer.as_bytes().to_vec()
    }

    pub fn error_bytes(&self) -> Option<&[u8]> {
        (!self.errors.raw.bp.is_null()).then(|| self.errors.as_bytes())
    }

    pub fn set_encoding(&mut self, name: &[u8]) -> i32 {
        let name = c_string(name);
        unsafe { tidySetCharEncoding(self.p(), name.as_ptr()) }
    }

    pub fn load_config(&mut self, path: &[u8]) -> i32 {
        let path = c_string(path);
        unsafe { tidyLoadConfig(self.p(), path.as_ptr()) }
    }

    pub fn option(&mut self, name: &[u8]) -> OptionMeta<'_> {
        let name = c_string(name);
        let option = unsafe { tidyGetOptionByName(self.p(), name.as_ptr()) };
        OptionMeta { doc: self, option }
    }

    pub fn options(&self) -> Vec<Vec<u8>> {
        let mut i = unsafe { tidyGetOptionList(self.p()) };
        let mut v = vec![];
        while !i.is_null() {
            let o = unsafe { tidyGetNextOption(self.p(), &mut i) };
            if o.is_null() {
                break;
            }
            if let Some(s) = text(unsafe { tidyOptGetName(o) }) {
                v.push(s)
            }
        }
        v
    }
}
impl Drop for Document {
    fn drop(&mut self) {
        unsafe { tidyRelease(self.p()) };
    }
}

pub enum OptionKind {
    String,
    Integer,
    Boolean,
}

pub struct OptionMeta<'a> {
    doc: &'a mut Document,
    option: TidyOption,
}

impl OptionMeta<'_> {
    fn id(&self) -> c_int {
        if self.option.is_null() {
            0
        } else {
            unsafe { tidyOptGetId(self.option) }
        }
    }

    pub fn kind(&self) -> Option<OptionKind> {
        if self.option.is_null() {
            return None;
        }
        match unsafe { tidyOptGetType(self.option) } {
            0 => Some(OptionKind::String),
            1 => Some(OptionKind::Integer),
            2 => Some(OptionKind::Boolean),
            _ => None,
        }
    }

    pub fn is_read_only(&self) -> bool {
        !self.option.is_null() && unsafe { tidyOptIsReadOnly(self.option) != 0 }
    }

    pub fn doc(&self) -> Option<Vec<u8>> {
        if self.option.is_null() {
            return None;
        }
        text(unsafe { tidyOptGetDoc(self.doc.p(), self.option) })
    }

    pub fn value(&self) -> Option<Vec<u8>> {
        text(unsafe { tidyOptGetValue(self.doc.p(), self.id()) })
    }

    pub fn set_value(&mut self, value: &[u8]) -> bool {
        let value = c_string(value);
        unsafe { tidyOptSetValue(self.doc.p(), self.id(), value.as_ptr()) != 0 }
    }

    pub fn int(&self) -> u64 {
        unsafe { tidyOptGetInt(self.doc.p(), self.id()) as u64 }
    }

    pub fn set_int(&mut self, value: u64) -> bool {
        unsafe { tidyOptSetInt(self.doc.p(), self.id(), value as c_ulong) != 0 }
    }

    pub fn bool(&self) -> bool {
        unsafe { tidyOptGetBool(self.doc.p(), self.id()) != 0 }
    }

    pub fn set_bool(&mut self, value: bool) -> bool {
        unsafe { tidyOptSetBool(self.doc.p(), self.id(), value as c_int) != 0 }
    }
}

#[derive(Clone, Copy)]
pub enum Section {
    Root,
    Html,
    Head,
    Body,
}

/// An address used only as a comparison key. Nodes can be removed by native
/// repair code. Access always resolves the key through the live tree.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NodeId(usize);

#[derive(Clone, Copy)]
pub struct Node<'a> {
    doc: &'a Document,
    raw: NonNull<_TidyNode>,
}

impl Document {
    pub fn section(&self, section: Section) -> Option<Node<'_>> {
        let getter = match section {
            Section::Root => tidyGetRoot,
            Section::Html => tidyGetHtml,
            Section::Head => tidyGetHead,
            Section::Body => tidyGetBody,
        };
        Node::new(self, unsafe { getter(self.p()) })
    }

    pub fn node(&self, id: NodeId) -> Option<Node<'_>> {
        let mut node = self.section(Section::Root)?;
        loop {
            if node.id() == id {
                return Some(node);
            }
            if let Some(child) = node.child() {
                node = child;
                continue;
            }
            loop {
                if let Some(sibling) = node.next() {
                    node = sibling;
                    break;
                }
                node = node.parent()?;
            }
        }
    }
}

impl<'a> Node<'a> {
    fn new(doc: &'a Document, raw: TidyNode) -> Option<Self> {
        Some(Self {
            doc,
            raw: NonNull::new(raw)?,
        })
    }

    pub fn id(self) -> NodeId {
        NodeId(self.raw.as_ptr().addr())
    }

    fn related(self, getter: unsafe extern "C" fn(TidyNode) -> TidyNode) -> Option<Self> {
        Self::new(self.doc, unsafe { getter(self.raw.as_ptr()) })
    }

    pub fn parent(self) -> Option<Self> {
        self.related(tidyGetParent)
    }

    pub fn previous(self) -> Option<Self> {
        self.related(tidyGetPrev)
    }

    pub fn next(self) -> Option<Self> {
        self.related(tidyGetNext)
    }

    pub fn child(self) -> Option<Self> {
        self.related(tidyGetChild)
    }

    pub fn kind(self) -> i32 {
        unsafe { tidyNodeGetType(self.raw.as_ptr()) }
    }

    pub fn value(self) -> Vec<u8> {
        let mut buffer = Buffer::new();
        unsafe { tidyNodeGetText(self.doc.p(), self.raw.as_ptr(), &mut buffer.raw) };
        buffer.as_bytes().to_vec()
    }

    pub fn name(self) -> Vec<u8> {
        text(unsafe { tidyNodeGetName(self.raw.as_ptr()) }).unwrap_or_default()
    }

    pub fn line(self) -> u32 {
        unsafe { tidyNodeLine(self.raw.as_ptr()) }
    }

    pub fn column(self) -> u32 {
        unsafe { tidyNodeColumn(self.raw.as_ptr()) }
    }

    pub fn proprietary(self) -> bool {
        unsafe { tidyNodeIsProp(self.doc.p(), self.raw.as_ptr()) != 0 }
    }

    pub fn tag(self) -> Option<i32> {
        (!matches!(self.kind(), 0 | 1 | 2 | 4)).then(|| unsafe { tidyNodeGetId(self.raw.as_ptr()) })
    }

    pub fn attributes(self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut values = Vec::new();
        let mut attr = unsafe { tidyAttrFirst(self.raw.as_ptr()) };
        while !attr.is_null() {
            if let Some(name) = text(unsafe { tidyAttrName(attr) }) {
                let value = text(unsafe { tidyAttrValue(attr) }).unwrap_or_default();
                values.push((name, value));
            }
            attr = unsafe { tidyAttrNext(attr) };
        }
        values
    }
}
