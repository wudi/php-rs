//! ext/xml (`ext/xml/xml.c`) on top of php-src's expat-compatibility layer.
//!
//! The SAX engine is libxml2 through `third_party/xml/compat.c` (a verbatim
//! copy of php-src's `ext/xml/compat.c`), so element/attribute ordering,
//! namespace qualification, entity handling and the default-handler byte
//! ranges are the reference's own code. This module ports `xml.c`: the
//! XMLParser object, its handler table, the `XML_OPTION_*` state and the
//! `xml_parse_into_struct()` value/index arrays.

// the SAX trampolines are `extern "C"` and unsafe by construction; C hands us
// the parser state, so every body is an unsafe block already in spirit
#![allow(unsafe_op_in_unsafe_fn)]

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::ffi::c_void;
use std::os::raw::{c_char, c_int, c_long};
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::object::{Extra, ZObj, object_by_handle};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `XML_MAXLEVEL` (xml.c): deeper documents stop filling the value array.
const XML_MAXLEVEL: i32 = 255;

// ---- libxml2 / compat.c bindings -------------------------------------------

#[allow(non_camel_case_types)]
type XML_Parser = *mut c_void;

type StartElementFn = unsafe extern "C" fn(*mut c_void, *const u8, *const *const u8);
type EndElementFn = unsafe extern "C" fn(*mut c_void, *const u8);
type CharacterDataFn = unsafe extern "C" fn(*mut c_void, *const u8, c_int);
type ProcessingInstructionFn = unsafe extern "C" fn(*mut c_void, *const u8, *const u8);
type DefaultFn = unsafe extern "C" fn(*mut c_void, *const u8, c_int);
type UnparsedEntityDeclFn =
    unsafe extern "C" fn(*mut c_void, *const u8, *const u8, *const u8, *const u8, *const u8);
type NotationDeclFn = unsafe extern "C" fn(*mut c_void, *const u8, *const u8, *const u8, *const u8);
type ExternalEntityRefFn =
    unsafe extern "C" fn(XML_Parser, *const u8, *const u8, *const u8, *const u8) -> c_int;
type StartNamespaceDeclFn = unsafe extern "C" fn(*mut c_void, *const u8, *const u8);
type EndNamespaceDeclFn = unsafe extern "C" fn(*mut c_void, *const u8);

unsafe extern "C" {
    fn XML_ParserCreate_MM(
        encoding: *const c_char,
        memsuite: *const c_void,
        sep: *const c_char,
    ) -> XML_Parser;
    fn XML_ParserFree(parser: XML_Parser);
    fn XML_SetUserData(parser: XML_Parser, user: *mut c_void);
    fn XML_GetUserData(parser: XML_Parser) -> *mut c_void;
    fn XML_SetElementHandler(
        parser: XML_Parser,
        start: Option<StartElementFn>,
        end: Option<EndElementFn>,
    );
    fn XML_SetCharacterDataHandler(parser: XML_Parser, cdata: Option<CharacterDataFn>);
    fn XML_SetProcessingInstructionHandler(parser: XML_Parser, pi: Option<ProcessingInstructionFn>);
    fn XML_SetDefaultHandler(parser: XML_Parser, d: Option<DefaultFn>);
    fn XML_SetUnparsedEntityDeclHandler(parser: XML_Parser, h: Option<UnparsedEntityDeclFn>);
    fn XML_SetNotationDeclHandler(parser: XML_Parser, h: Option<NotationDeclFn>);
    fn XML_SetExternalEntityRefHandler(parser: XML_Parser, h: Option<ExternalEntityRefFn>);
    fn XML_SetStartNamespaceDeclHandler(parser: XML_Parser, h: Option<StartNamespaceDeclFn>);
    fn XML_SetEndNamespaceDeclHandler(parser: XML_Parser, h: Option<EndNamespaceDeclFn>);
    fn XML_Parse(parser: XML_Parser, data: *const c_char, len: c_int, is_final: c_int) -> c_int;
    fn XML_GetErrorCode(parser: XML_Parser) -> c_int;
    fn XML_ErrorString(code: c_int) -> *const c_char;
    fn XML_GetCurrentLineNumber(parser: XML_Parser) -> c_int;
    fn XML_GetCurrentColumnNumber(parser: XML_Parser) -> c_int;
    fn XML_GetCurrentByteIndex(parser: XML_Parser) -> c_long;
    fn php_xml_shim_set_parse_huge(parser: XML_Parser, huge: c_int);
    pub(super) fn php_xml_shim_libxml_dotted_version() -> *const c_char;
    fn php_xml_shim_libxml_version() -> c_int;
    fn php_xml_shim_libxml_loaded_version() -> *const c_char;
}

// ---- XMLParser object state -------------------------------------------------

/// One of the three source encodings `xml_parser_create()` accepts; the same
/// name is the default target encoding, exactly like `xml_encodings[]`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Latin1,
    Ascii,
}

impl Encoding {
    fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Latin1 => "ISO-8859-1",
            Encoding::Ascii => "US-ASCII",
        }
    }

    /// `xml_get_encoding()`: case-insensitive match on the three names.
    fn from_name(n: &[u8]) -> Option<Encoding> {
        if n.eq_ignore_ascii_case(b"ISO-8859-1") {
            Some(Encoding::Latin1)
        } else if n.eq_ignore_ascii_case(b"UTF-8") {
            Some(Encoding::Utf8)
        } else if n.eq_ignore_ascii_case(b"US-ASCII") {
            Some(Encoding::Ascii)
        } else {
            None
        }
    }
}

const UTF8_NAME: &[u8] = b"UTF-8\0";
const LATIN1_NAME: &[u8] = b"ISO-8859-1\0";
const ASCII_NAME: &[u8] = b"US-ASCII\0";

/// A PHP-level handler. `Method` is the `calling_scope == NULL` "string
/// method" form of `php_xml_check_string_method_arg()`, which
/// `xml_set_object()` can re-point at a new object.
#[derive(Clone)]
pub enum Handler {
    Callable(Zval),
    /// a method name resolved against the parser's `object`
    Method(ZStr),
}

pub struct XmlData {
    parser: XML_Parser,
    start: Option<Handler>,
    end: Option<Handler>,
    cdata: Option<Handler>,
    pi: Option<Handler>,
    default: Option<Handler>,
    unparsed: Option<Handler>,
    notation: Option<Handler>,
    external: Option<Handler>,
    start_ns: Option<Handler>,
    end_ns: Option<Handler>,
    /// `xml_set_object()`
    object: Option<ZObj>,
    /// the by-reference `$values` / `$index` arrays (a `Zval::Ref`)
    data: Zval,
    info: Zval,
    level: i32,
    toffset: i32,
    curtag: i32,
    ctag_index: i64,
    ltags: Vec<Option<ZStr>>,
    lastwasopen: bool,
    skipwhite: bool,
    isparsing: bool,
    parsehuge: bool,
    case_folding: bool,
    target: Encoding,
    /// the parser object, for the callbacks' first argument (not owned)
    self_handle: u32,
    /// set while `XML_Parse` runs, so C callbacks can reach the interpreter
    vm: *mut c_void,
}

impl XmlData {
    pub(crate) fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        for h in [
            &self.start,
            &self.end,
            &self.cdata,
            &self.pi,
            &self.default,
            &self.unparsed,
            &self.notation,
            &self.external,
            &self.start_ns,
            &self.end_ns,
        ] {
            if let Some(Handler::Callable(v)) = h {
                f(v);
            }
        }
        if let Some(o) = &self.object {
            f(&Zval::Obj(o.clone()));
        }
        f(&self.data);
        f(&self.info);
    }
}

impl Drop for XmlData {
    fn drop(&mut self) {
        if !self.parser.is_null() {
            unsafe { XML_ParserFree(self.parser) };
            self.parser = std::ptr::null_mut();
        }
    }
}

fn create(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(XmlData {
        parser: std::ptr::null_mut(),
        start: None,
        end: None,
        cdata: None,
        pi: None,
        default: None,
        unparsed: None,
        notation: None,
        external: None,
        start_ns: None,
        end_ns: None,
        object: None,
        data: Zval::Undef,
        info: Zval::Undef,
        level: 0,
        toffset: 0,
        curtag: 0,
        ctag_index: 0,
        ltags: Vec::new(),
        lastwasopen: false,
        skipwhite: false,
        isparsing: false,
        parsehuge: false,
        case_folding: true,
        target: Encoding::Utf8,
        self_handle: 0,
        vm: std::ptr::null_mut(),
    }))
}

fn with_data<R>(o: &ZObj, f: impl FnOnce(&mut XmlData) -> R) -> Option<R> {
    o.native::<XmlData, R>(f)
}

/// A stable pointer to the parser state. The `RefCell` borrow must be released
/// before libxml runs user code, because a handler may call back into
/// `xml_set_object()`/`xml_set_*_handler()` on the same parser.
fn data_ptr(o: &ZObj) -> Option<*mut XmlData> {
    o.native::<XmlData, *mut XmlData>(|d| d as *mut XmlData)
}

// ---- encoding helpers -------------------------------------------------------

/// `php_next_utf8_char()` from ext/standard/html.c: returns the code point and
/// advances `pos` past the bytes a malformed sequence consumes (UTR #36
/// strategy 2). The byte count, not just the code point, decides the length of
/// `xml_utf8_decode()` output, so both are reproduced.
fn next_utf8(s: &[u8], pos: &mut usize) -> Option<u32> {
    let n = s.len();
    let p = *pos;
    let lead = |c: u8| c < 0x80 || (0xc2..=0xf4).contains(&c);
    let trail = |c: u8| (0x80..=0xbf).contains(&c);
    let fail = |pos: &mut usize, advance: usize| -> Option<u32> {
        *pos = p + advance;
        None
    };
    if p >= n {
        return fail(pos, 1);
    }
    let c = s[p];
    if c < 0x80 {
        *pos = p + 1;
        return Some(c as u32);
    }
    if c < 0xc2 {
        return fail(pos, 1);
    }
    if c < 0xe0 {
        if n - p < 2 {
            return fail(pos, 1);
        }
        if !trail(s[p + 1]) {
            return fail(pos, if lead(s[p + 1]) { 1 } else { 2 });
        }
        let ch = ((c as u32 & 0x1f) << 6) | (s[p + 1] as u32 & 0x3f);
        if ch < 0x80 {
            return fail(pos, 2);
        }
        *pos = p + 2;
        return Some(ch);
    }
    if c < 0xf0 {
        let avail = n - p;
        if avail < 3 || !trail(s[p + 1]) || !trail(s[p + 2]) {
            if avail < 2 || lead(s[p + 1]) {
                return fail(pos, 1);
            } else if avail < 3 || lead(s[p + 2]) {
                return fail(pos, 2);
            } else {
                return fail(pos, 3);
            }
        }
        let ch =
            ((c as u32 & 0x0f) << 12) | ((s[p + 1] as u32 & 0x3f) << 6) | (s[p + 2] as u32 & 0x3f);
        if ch < 0x800 || (0xd800..=0xdfff).contains(&ch) {
            return fail(pos, 3);
        }
        *pos = p + 3;
        return Some(ch);
    }
    if c < 0xf5 {
        let avail = n - p;
        if avail < 4 || !trail(s[p + 1]) || !trail(s[p + 2]) || !trail(s[p + 3]) {
            if avail < 2 || lead(s[p + 1]) {
                return fail(pos, 1);
            } else if avail < 3 || lead(s[p + 2]) {
                return fail(pos, 2);
            } else if avail < 4 || lead(s[p + 3]) {
                return fail(pos, 3);
            } else {
                return fail(pos, 4);
            }
        }
        let ch = ((c as u32 & 0x07) << 18)
            | ((s[p + 1] as u32 & 0x3f) << 12)
            | ((s[p + 2] as u32 & 0x3f) << 6)
            | (s[p + 3] as u32 & 0x3f);
        if !(0x10000..=0x10ffff).contains(&ch) {
            return fail(pos, 4);
        }
        *pos = p + 4;
        return Some(ch);
    }
    fail(pos, 1)
}

/// `xml_utf8_decode()`: convert the UTF-8 input to the target encoding. With
/// UTF-8 as the target there is no decoder and the bytes pass through
/// untouched, which is why this is not a general transcoder.
fn utf8_decode(s: &[u8], target: Encoding) -> Vec<u8> {
    match target {
        Encoding::Utf8 => s.to_vec(),
        Encoding::Latin1 | Encoding::Ascii => {
            // decode then `xml_decode_iso_8859_1`/`xml_decode_us_ascii`
            let limit = match target {
                Encoding::Latin1 => 0xff,
                _ => 0x7f,
            };
            let mut out = Vec::with_capacity(s.len());
            let mut pos = 0;
            while pos < s.len() {
                let c = match next_utf8(s, &mut pos) {
                    Some(c) if c <= limit => c,
                    _ => b'?' as u32,
                };
                out.push(c as u8);
            }
            out
        }
    }
}

/// `str_toupper` (ASCII only).
fn ascii_upper(s: &mut [u8]) {
    for c in s.iter_mut() {
        c.make_ascii_uppercase();
    }
}

// ---- C string helpers -------------------------------------------------------

/// `xml_xmlchar_zval()`: a NULL C string becomes `false`, not "".
fn xmlchar_zval(p: *const u8, target: Encoding) -> Zval {
    if p.is_null() {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(utf8_decode(unsafe { cstr_bytes(p) }, target)))
}

unsafe fn cstr_bytes<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    std::ffi::CStr::from_ptr(p as *const c_char).to_bytes()
}

/// `php_error_docref(NULL, ...)`: the message starts with the function name.
fn docref(vm: &Vm, msg: impl std::fmt::Display) -> String {
    format!("{}(): {}", vm.current_function_name(), msg)
}

// ---- SAX trampolines --------------------------------------------------------

unsafe fn ctx<'a>(user: *mut c_void) -> &'a mut XmlData {
    &mut *(user as *mut XmlData)
}

/// C reads `vm`/`isparsing` from inside `XML_Parse`, while Rust still holds the
/// `&mut XmlData` that wrote them. Volatile keeps the store from being sunk
/// past the call (the `noalias` on that `&mut` otherwise allows it).
fn set_vm(d: &mut XmlData, p: *mut c_void) {
    unsafe { std::ptr::write_volatile(std::ptr::addr_of_mut!(d.vm), p) }
}

fn set_isparsing(d: &mut XmlData, v: bool) {
    unsafe { std::ptr::write_volatile(std::ptr::addr_of_mut!(d.isparsing), v) }
}

fn get_isparsing(d: &XmlData) -> bool {
    unsafe { std::ptr::read_volatile(std::ptr::addr_of!(d.isparsing)) }
}

unsafe fn vm_mut<'a>(d: &XmlData) -> Option<&'a mut Vm<'a>> {
    std::ptr::read_volatile(std::ptr::addr_of!(d.vm))
        .cast::<Vm<'_>>()
        .as_mut()
}

/// `xml_decode_tag()`.
fn decode_tag(d: &XmlData, tag: &[u8]) -> ZStr {
    let mut b = utf8_decode(tag, d.target);
    if d.case_folding {
        ascii_upper(&mut b);
    }
    ZStr::from_slice(&b)
}

/// `xml_stripped_tag()`.
fn stripped_tag(tag: &ZStr, offset: i32) -> ZStr {
    if offset == 0 {
        tag.clone()
    } else if offset as usize >= tag.len() {
        ZStr::empty()
    } else {
        ZStr::from_slice(&tag.as_bytes()[offset as usize..])
    }
}

/// `ZVAL_COPY(&args[0], &parser->index)`.
fn first_arg(d: &XmlData) -> Zval {
    object_by_handle(d.self_handle).map_or(Zval::Null, Zval::Obj)
}

unsafe fn call_handler(vm: &mut Vm, d: &XmlData, h: &Handler, args: Vec<Zval>) -> Option<Zval> {
    match h {
        Handler::Callable(v) => vm.call_value(v, args),
        Handler::Method(name) => {
            let o = d.object.clone()?;
            let lc = name.to_ascii_lowercase();
            vm.call_method_by_name(&Zval::Obj(o), lc.as_bytes(), args)
        }
    }
}

/// `xml_add_to_info()`.
fn add_to_info(d: &mut XmlData, name: &ZStr) {
    if d.info.is_undef() {
        return;
    }
    let Zval::Ref(r) = &d.info else { return };
    let mut slot = r.borrow_mut();
    let Zval::Arr(a) = &mut *slot else { return };
    let arr = ArrayHandle::make_mut(a);
    let key = Key::from_zstr(name);
    let curtag = d.curtag;
    let appended = arr
        .update(&key, |slot| {
            if let Zval::Arr(inner) = slot {
                ArrayHandle::make_mut(inner).push(Zval::Long(curtag as i64));
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if !appended {
        let mut v = ZArray::new();
        v.push(Zval::Long(curtag as i64));
        arr.set(key, Zval::arr(v));
    }
    d.curtag = curtag.wrapping_add(1);
}

/// `xml_get_separated_data()`: run `f` on the by-reference value array when it
/// currently holds an array.
fn with_value_arr<R>(data: &Zval, f: impl FnOnce(&mut ZArray) -> R) -> Option<R> {
    let Zval::Ref(r) = data else { return None };
    let mut slot = r.borrow_mut();
    match &mut *slot {
        Zval::Arr(a) => Some(f(ArrayHandle::make_mut(a))),
        _ => None,
    }
}

/// `xml_get_ctag()`: run `f` on the array the open tag occupies.
fn with_ctag<R>(data: &Zval, idx: i64, f: impl FnOnce(&mut ZArray) -> R) -> Option<R> {
    with_value_arr(data, |arr| {
        arr.update(&Key::Int(idx), |slot| match slot {
            Zval::Arr(inner) => Some(f(ArrayHandle::make_mut(inner))),
            _ => None,
        })
        .flatten()
    })
    .flatten()
}

unsafe extern "C" fn on_start(user: *mut c_void, name: *const u8, attributes: *const *const u8) {
    let d = ctx(user);
    let Some(vm) = vm_mut(d) else { return };
    d.level += 1;
    let tag_name = decode_tag(d, cstr_bytes(name));

    // the user handler runs first, on the untouched parser state
    if let Some(h) = d.start.clone() {
        let self_arg = first_arg(d);
        let mut attrs = ZArray::new();
        let mut p = attributes;
        while !p.is_null() && !(*p).is_null() {
            if crate::mem::overflow_pending() {
                return;
            }
            let att = decode_tag(d, cstr_bytes(*p));
            let val = ZStr::from_slice(&utf8_decode(cstr_bytes(*p.add(1)), d.target));
            attrs.set(Key::from_zstr(&att), Zval::Str(val));
            p = p.add(2);
        }
        let args = vec![
            self_arg,
            Zval::Str(stripped_tag(&tag_name, d.toffset)),
            Zval::arr(attrs),
        ];
        call_handler(vm, d, &h, args);
    }

    if !d.data.is_undef() && vm.exception.is_none() {
        if d.level <= XML_MAXLEVEL {
            let stripped = stripped_tag(&tag_name, d.toffset);
            add_to_info(d, &stripped);

            let mut tag = ZArray::new();
            tag.set(Key::from("tag"), Zval::Str(stripped));
            tag.set(Key::from("type"), Zval::str("open"));
            tag.set(Key::from("level"), Zval::Long(d.level as i64));

            if d.ltags.len() < XML_MAXLEVEL as usize {
                d.ltags.resize(XML_MAXLEVEL as usize, None);
            }
            d.ltags[(d.level - 1) as usize] = Some(tag_name.clone());
            d.lastwasopen = true;

            let mut atr = ZArray::new();
            let mut p = attributes;
            let mut atcnt = 0;
            while !p.is_null() && !(*p).is_null() {
                if crate::mem::overflow_pending() {
                    return;
                }
                let att = decode_tag(d, cstr_bytes(*p));
                let val = ZStr::from_slice(&utf8_decode(cstr_bytes(*p.add(1)), d.target));
                atr.set(Key::from_zstr(&att), Zval::Str(val));
                atcnt += 1;
                p = p.add(2);
            }
            if atcnt > 0 {
                tag.set(Key::from("attributes"), Zval::arr(atr));
            }

            let data = d.data.clone();
            let next = with_value_arr(&data, |arr| {
                arr.push(Zval::arr(tag));
                arr.next_index()
            });
            if let Some(n) = next {
                d.ctag_index = n - 1;
            }
        } else if d.level == XML_MAXLEVEL + 1 {
            let msg = docref(vm, "Maximum depth exceeded - Results truncated");
            vm.warn(msg);
        }
    }
}

unsafe extern "C" fn on_end(user: *mut c_void, name: *const u8) {
    let d = ctx(user);
    let Some(vm) = vm_mut(d) else { return };
    let tag_name = decode_tag(d, cstr_bytes(name));

    if let Some(h) = d.end.clone() {
        let self_arg = first_arg(d);
        let args = vec![self_arg, Zval::Str(stripped_tag(&tag_name, d.toffset))];
        call_handler(vm, d, &h, args);
    }

    if !d.data.is_undef() && vm.exception.is_none() && d.level > 0 {
        if d.lastwasopen {
            let data = d.data.clone();
            let idx = d.ctag_index;
            with_ctag(&data, idx, |ctag| {
                ctag.set(Key::from("type"), Zval::str("complete"));
            });
        } else {
            let stripped = stripped_tag(&tag_name, d.toffset);
            add_to_info(d, &stripped);
            let data = d.data.clone();
            let mut tag = ZArray::new();
            tag.set(Key::from("tag"), Zval::Str(stripped));
            tag.set(Key::from("type"), Zval::str("close"));
            tag.set(Key::from("level"), Zval::Long(d.level as i64));
            with_value_arr(&data, |arr| {
                arr.push(Zval::arr(tag));
            });
        }
        d.lastwasopen = false;
    }

    if d.level <= XML_MAXLEVEL && d.level >= 1 {
        let i = (d.level - 1) as usize;
        if let Some(slot) = d.ltags.get_mut(i) {
            *slot = None;
        }
    }
    if d.level > 0 {
        d.level -= 1;
    }
}

unsafe extern "C" fn on_cdata(user: *mut c_void, s: *const u8, len: c_int) {
    let d = ctx(user);
    let Some(vm) = vm_mut(d) else { return };
    // xml_xmlchar_zval(): len 0 means C string length
    let bytes = if s.is_null() {
        &[][..]
    } else if len <= 0 {
        cstr_bytes(s)
    } else {
        std::slice::from_raw_parts(s, len as usize)
    };

    if let Some(h) = d.cdata.clone() {
        let self_arg = first_arg(d);
        let args = vec![self_arg, Zval::Str(ZStr::new(utf8_decode(bytes, d.target)))];
        call_handler(vm, d, &h, args);
    }

    if d.data.is_undef() || vm.exception.is_some() {
        return;
    }
    let decoded = ZStr::new(utf8_decode(bytes, d.target));
    let doprint = !d.skipwhite
        || decoded
            .as_bytes()
            .iter()
            .any(|&c| !matches!(c, b' ' | b'\t' | b'\n'));

    if d.lastwasopen {
        let data = d.data.clone();
        let idx = d.ctag_index;
        with_ctag(&data, idx, |ctag| {
            let appended = ctag
                .update_str(b"value", |slot| {
                    if let Zval::Str(v) = slot {
                        let mut b = v.as_bytes().to_vec();
                        b.extend_from_slice(decoded.as_bytes());
                        *v = ZStr::new(b);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !appended && doprint {
                ctag.set(Key::from("value"), Zval::Str(decoded));
            }
        });
        return;
    }

    // a preceding "cdata" entry for the same tag absorbs the text
    let data = d.data.clone();
    let absorbed = with_value_arr(&data, |arr| {
        let n = arr.len();
        if n == 0 {
            return false;
        }
        arr.update_at(n - 1, |slot| {
            let Zval::Arr(tag) = slot else { return false };
            let tag = ArrayHandle::make_mut(tag);
            let is_cdata = tag
                .query_str(
                    b"type",
                    |v| matches!(v, Zval::Str(t) if t.as_bytes() == b"cdata"),
                )
                .unwrap_or(false);
            if !is_cdata {
                return false;
            }
            tag.update_str(b"value", |slot| {
                if let Zval::Str(v) = slot {
                    let mut b = v.as_bytes().to_vec();
                    b.extend_from_slice(decoded.as_bytes());
                    *v = ZStr::new(b);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false)
        })
    })
    .unwrap_or(false);
    if absorbed {
        return;
    }

    if d.level <= XML_MAXLEVEL && d.level > 0 && doprint {
        if d.ltags.len() < XML_MAXLEVEL as usize {
            d.ltags.resize(XML_MAXLEVEL as usize, None);
        }
        let parent = d.ltags[(d.level - 1) as usize]
            .clone()
            .unwrap_or_else(ZStr::empty);
        let stripped = stripped_tag(&parent, d.toffset);
        add_to_info(d, &stripped);
        let mut tag = ZArray::new();
        tag.set(Key::from("tag"), Zval::Str(stripped));
        tag.set(Key::from("value"), Zval::Str(decoded));
        tag.set(Key::from("type"), Zval::str("cdata"));
        tag.set(Key::from("level"), Zval::Long(d.level as i64));
        with_value_arr(&data, |arr| {
            arr.push(Zval::arr(tag));
        });
    } else if d.level == XML_MAXLEVEL + 1 {
        let msg = docref(vm, "Maximum depth exceeded - Results truncated");
        vm.warn(msg);
    }
}

unsafe extern "C" fn on_pi(user: *mut c_void, target: *const u8, data: *const u8) {
    let d = ctx(user);
    let Some(vm) = vm_mut(d) else { return };
    let Some(h) = d.pi.clone() else { return };
    let self_arg = first_arg(d);
    let args = vec![
        self_arg,
        xmlchar_zval(target, d.target),
        xmlchar_zval(data, d.target),
    ];
    call_handler(vm, d, &h, args);
}

unsafe extern "C" fn on_default(user: *mut c_void, s: *const u8, len: c_int) {
    let d = ctx(user);
    let Some(vm) = vm_mut(d) else { return };
    let Some(h) = d.default.clone() else { return };
    let self_arg = first_arg(d);
    if s.is_null() {
        call_handler(vm, d, &h, vec![self_arg, Zval::Bool(false)]);
        return;
    }
    let bytes = if len <= 0 {
        cstr_bytes(s)
    } else {
        std::slice::from_raw_parts(s, len as usize)
    };
    let args = vec![self_arg, Zval::Str(ZStr::new(utf8_decode(bytes, d.target)))];
    call_handler(vm, d, &h, args);
}

unsafe extern "C" fn on_unparsed(
    user: *mut c_void,
    entity: *const u8,
    base: *const u8,
    system_id: *const u8,
    public_id: *const u8,
    notation: *const u8,
) {
    let d = ctx(user);
    let Some(vm) = vm_mut(d) else { return };
    let Some(h) = d.unparsed.clone() else { return };
    let self_arg = first_arg(d);
    let dec = |p: *const u8| xmlchar_zval(p, d.target);
    let args = vec![
        self_arg,
        dec(entity),
        dec(base),
        dec(system_id),
        dec(public_id),
        dec(notation),
    ];
    call_handler(vm, d, &h, args);
}

unsafe extern "C" fn on_notation(
    user: *mut c_void,
    name: *const u8,
    base: *const u8,
    system_id: *const u8,
    public_id: *const u8,
) {
    let d = ctx(user);
    let Some(vm) = vm_mut(d) else { return };
    let Some(h) = d.notation.clone() else { return };
    let self_arg = first_arg(d);
    let dec = |p: *const u8| xmlchar_zval(p, d.target);
    let args = vec![
        self_arg,
        dec(name),
        dec(base),
        dec(system_id),
        dec(public_id),
    ];
    call_handler(vm, d, &h, args);
}

unsafe extern "C" fn on_external(
    parser: XML_Parser,
    names: *const u8,
    base: *const u8,
    system_id: *const u8,
    public_id: *const u8,
) -> c_int {
    let d = XML_GetUserData(parser) as *mut XmlData;
    if d.is_null() {
        return 0;
    }
    let d = &mut *d;
    let Some(vm) = vm_mut(d) else { return 0 };
    let Some(h) = d.external.clone() else {
        return 0;
    };
    let self_arg = first_arg(d);
    let dec = |p: *const u8| xmlchar_zval(p, d.target);
    let args = vec![
        self_arg,
        dec(names),
        dec(base),
        dec(system_id),
        dec(public_id),
    ];
    match call_handler(vm, d, &h, args) {
        Some(v) => crate::vm::ops::to_long(&v) as c_int,
        None => 0,
    }
}

unsafe extern "C" fn on_start_ns(user: *mut c_void, prefix: *const u8, uri: *const u8) {
    let d = ctx(user);
    let Some(vm) = vm_mut(d) else { return };
    let Some(h) = d.start_ns.clone() else { return };
    let self_arg = first_arg(d);
    let args = vec![
        self_arg,
        xmlchar_zval(prefix, d.target),
        xmlchar_zval(uri, d.target),
    ];
    call_handler(vm, d, &h, args);
}

unsafe extern "C" fn on_end_ns(user: *mut c_void, prefix: *const u8) {
    let d = ctx(user);
    let Some(vm) = vm_mut(d) else { return };
    let Some(h) = d.end_ns.clone() else { return };
    let self_arg = first_arg(d);
    let args = vec![self_arg, xmlchar_zval(prefix, d.target)];
    call_handler(vm, d, &h, args);
}

// ---- parser construction ----------------------------------------------------

fn parser_create(vm: &mut Vm, ns_support: bool, a: &CallArgs) -> Zval {
    // ZPP: xml_parser_create(?string $encoding = null)
    //      xml_parser_create_ns(?string $encoding = null, string $separator = ":")
    let encoding_param = has_arg(a, 0).then(|| arg(a, 0));
    let mut auto_detect = false;
    let encoding = match &encoding_param {
        None | Some(Zval::Null) | Some(Zval::Undef) => Encoding::Utf8,
        Some(v) => {
            let s = vm.zval_to_bytes_silent(v);
            if s.is_empty() {
                auto_detect = true;
                Encoding::Utf8
            } else {
                match Encoding::from_name(&s) {
                    Some(e) => e,
                    None => {
                        vm.arg_value_error(1, "is not a supported source encoding");
                        return Zval::Null;
                    }
                }
            }
        }
    };
    let sep: Option<Vec<u8>> = if ns_support {
        let s = if has_arg(a, 1) {
            vm.zval_to_bytes_silent(&arg(a, 1))
        } else {
            b":".to_vec()
        };
        Some(s)
    } else {
        None
    };

    let ce = match vm.find_class_noload(b"xmlparser") {
        Some(ce) => ce,
        None => {
            vm.plain_error("Class \"XMLParser\" not found");
            return Zval::Null;
        }
    };
    let obj = vm.instantiate_raw(&ce);

    let enc_ptr: *const c_char = if auto_detect {
        std::ptr::null()
    } else {
        match encoding {
            Encoding::Utf8 => UTF8_NAME.as_ptr() as *const c_char,
            Encoding::Latin1 => LATIN1_NAME.as_ptr() as *const c_char,
            Encoding::Ascii => ASCII_NAME.as_ptr() as *const c_char,
        }
    };
    let sep_c = sep
        .as_ref()
        .map(|s| std::ffi::CString::new(s.clone()).unwrap());
    let parser = unsafe {
        XML_ParserCreate_MM(
            enc_ptr,
            std::ptr::null(),
            sep_c
                .as_ref()
                .map_or(std::ptr::null(), |c| c.as_ptr() as *const c_char),
        )
    };
    if parser.is_null() {
        vm.plain_error("Unable to create XML parser");
        return Zval::Null;
    }
    let self_handle = obj.handle();
    obj.native::<XmlData, ()>(|d| {
        d.parser = parser;
        d.target = encoding;
        d.case_folding = true;
        d.isparsing = false;
        d.parsehuge = false;
        d.self_handle = self_handle;
        unsafe { XML_SetUserData(parser, d as *mut XmlData as *mut c_void) };
    });
    Zval::Obj(obj)
}

fn xml_parser_create(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    parser_create(vm, false, a)
}

fn xml_parser_create_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    parser_create(vm, true, a)
}

// ---- handler installation ---------------------------------------------------

/// `php_xml_check_string_method_arg`: resolve a string method name against
/// `parser->object`. An empty name unsets the handler.
fn check_method_arg(
    vm: &mut Vm,
    d: &XmlData,
    argno: usize,
    name: &ZStr,
) -> Result<Option<Handler>, ()> {
    if name.is_empty() {
        return Ok(None);
    }
    let Some(obj) = d.object.clone() else {
        vm.arg_value_error(
            argno,
            "an object must be set via xml_set_object() to be able to lookup method",
        );
        return Err(());
    };
    let lc = name.to_ascii_lowercase();
    if obj.ce().methods.get(lc.as_bytes()).is_none() {
        vm.arg_value_error(
            argno,
            &format!(
                "method {}::{}() does not exist",
                obj.class_name().c_str(),
                name.c_str()
            ),
        );
        return Err(());
    }
    Ok(Some(Handler::Method(name.clone())))
}

/// One handler argument as ZPP's `"OF!"` / `"OS"` cascade classifies it.
enum HArg {
    /// null: unset the handler
    Clear,
    Callable(Zval),
    /// a string ZPP's "OS" accepts, resolving the method at set time
    Str(ZStr),
    /// neither callable nor (weakly) a string
    Invalid,
}

fn classify_handler(vm: &mut Vm, v: &Zval, strict: bool) -> HArg {
    let d = v.deref();
    if matches!(d, Zval::Null | Zval::Undef) {
        return HArg::Clear;
    }
    if let Zval::Str(s) = d {
        return if vm.is_callable(&Zval::Str(s.clone()), None) {
            HArg::Callable(v.clone())
        } else {
            HArg::Str(s.clone())
        };
    }
    // ZPP "OS" weakly coerces scalars to string ("1" for true)
    // shortcut: an object with __toString() is not coerced
    if !strict && matches!(d, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_)) {
        return match vm.to_zstr(v) {
            Some(s) => HArg::Str(s),
            None => HArg::Invalid,
        };
    }
    if vm.is_callable(v, None) {
        HArg::Callable(v.clone())
    } else {
        HArg::Invalid
    }
}

/// The 8.4 deprecation for a non-callable string handler; false when a user
/// error handler threw.
fn deprecate_string_handler(vm: &mut Vm) -> bool {
    let msg = docref(vm, "Passing non-callable strings is deprecated since 8.4");
    vm.deprecated(msg);
    vm.exception.is_none()
}

/// `php_xml_set_handler_parse_callable`: ZPP "OF!" then the "OS" fallback
/// with the 8.4 deprecation, then the "Oz" type error.
fn parse_handler_arg(
    vm: &mut Vm,
    d: &XmlData,
    argno: usize,
    v: &Zval,
) -> Result<Option<Handler>, ()> {
    let strict = vm.frame_strict(vm.frames.len() - 1);
    match classify_handler(vm, v, strict) {
        HArg::Clear => Ok(None),
        HArg::Callable(c) => Ok(Some(Handler::Callable(c))),
        HArg::Str(s) => {
            if !deprecate_string_handler(vm) {
                return Err(());
            }
            check_method_arg(vm, d, argno, &s)
        }
        HArg::Invalid => {
            vm.arg_type_error(argno, "must be of type callable|string|null");
            Err(())
        }
    }
}

/// Install one compat-layer SAX handler, like the `XML_SET_HANDLER_PHP_FUNCTION`
/// macro (0 = element pair, 1 = cdata, 2 = PI, 3 = default, 4 = unparsed,
/// 5 = notation, 6 = external entity, 7 = start ns, 8 = end ns). compat.c only
/// falls back to the default handler when the specific one is unset, so
/// installing the whole set up front changes what the parser reports.
fn install_handler(d: &XmlData, which: u8) {
    let p = d.parser;
    if p.is_null() {
        return;
    }
    unsafe {
        match which {
            0 => XML_SetElementHandler(p, Some(on_start), Some(on_end)),
            1 => XML_SetCharacterDataHandler(p, Some(on_cdata)),
            2 => XML_SetProcessingInstructionHandler(p, Some(on_pi)),
            3 => XML_SetDefaultHandler(p, Some(on_default)),
            4 => XML_SetUnparsedEntityDeclHandler(p, Some(on_unparsed)),
            5 => XML_SetNotationDeclHandler(p, Some(on_notation)),
            6 => XML_SetExternalEntityRefHandler(p, Some(on_external)),
            7 => XML_SetStartNamespaceDeclHandler(p, Some(on_start_ns)),
            _ => XML_SetEndNamespaceDeclHandler(p, Some(on_end_ns)),
        }
    }
}

// A handler set while `XML_Parse` is on the stack is an Error, after the
// arguments have been parsed (xml.c's `set_handlers:` label and the
// `XML_SET_HANDLER_PHP_FUNCTION` macro both check `parser->isparsing` late).

fn xml_set_element_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let start_v = arg(a, 1);
    let end_v = arg(a, 2);
    let strict = vm.frame_strict(vm.frames.len() - 1);
    let s = classify_handler(vm, &start_v, strict);
    let e = classify_handler(vm, &end_v, strict);
    let mut start = None;
    let mut end = None;
    let mut failed = false;
    with_data(&obj, |d| {
        // the ZPP cascade of four QUIET parses: "OF!F!", "OF!S", "OSF!", "OSS"
        let pick = |h: &HArg| match h {
            HArg::Clear => None,
            HArg::Callable(c) => Some(Handler::Callable(c.clone())),
            _ => unreachable!(),
        };
        match (&s, &e) {
            (HArg::Clear | HArg::Callable(_), HArg::Clear | HArg::Callable(_)) => {
                start = pick(&s);
                end = pick(&e);
            }
            (HArg::Clear | HArg::Callable(_), HArg::Str(es)) => {
                if !deprecate_string_handler(vm) {
                    failed = true;
                    return;
                }
                end = match check_method_arg(vm, d, 3, es) {
                    Ok(h) => h,
                    Err(()) => {
                        failed = true;
                        return;
                    }
                };
                start = pick(&s);
            }
            (HArg::Str(ss), HArg::Clear | HArg::Callable(_)) => {
                if !deprecate_string_handler(vm) {
                    failed = true;
                    return;
                }
                start = match check_method_arg(vm, d, 2, ss) {
                    Ok(h) => h,
                    Err(()) => {
                        failed = true;
                        return;
                    }
                };
                end = pick(&e);
            }
            (HArg::Str(ss), HArg::Str(es)) => {
                if !deprecate_string_handler(vm) {
                    failed = true;
                    return;
                }
                start = match check_method_arg(vm, d, 2, ss) {
                    Ok(h) => h,
                    Err(()) => {
                        failed = true;
                        return;
                    }
                };
                end = match check_method_arg(vm, d, 3, es) {
                    Ok(h) => h,
                    Err(()) => {
                        failed = true;
                        return;
                    }
                };
            }
            // neither parse matched: "Ozz", then the first invalid argument
            // names the type error
            _ => {
                let argno = match s {
                    HArg::Clear | HArg::Callable(_) | HArg::Str(_) => 3,
                    _ => 2,
                };
                vm.arg_type_error(argno, "must be of type callable|string|null");
                failed = true;
                return;
            }
        }
        if get_isparsing(d) {
            vm.throw_error("Error", "Cannot change handlers while parsing");
            failed = true;
            return;
        }
        d.start = start.take();
        d.end = end.take();
        install_handler(d, 0);
    });
    if failed { Zval::Null } else { Zval::Bool(true) }
}

/// `XML_SET_HANDLER_PHP_FUNCTION`: the eight single-handler setters.
fn set_single_handler(vm: &mut Vm, a: &mut CallArgs, which: u8) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let hv = arg(a, 1);
    let mut failed = false;
    with_data(&obj, |d| {
        let h = match parse_handler_arg(vm, d, 2, &hv) {
            Ok(h) => h,
            Err(()) => {
                failed = true;
                return;
            }
        };
        if get_isparsing(d) {
            vm.throw_error("Error", "Cannot change handlers while parsing");
            failed = true;
            return;
        }
        match which {
            1 => d.cdata = h,
            2 => d.pi = h,
            3 => d.default = h,
            4 => d.unparsed = h,
            5 => d.notation = h,
            6 => d.external = h,
            7 => d.start_ns = h,
            _ => d.end_ns = h,
        }
        install_handler(d, which);
    });
    if failed { Zval::Null } else { Zval::Bool(true) }
}

fn xml_set_character_data_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_single_handler(vm, a, 1)
}
fn xml_set_processing_instruction_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_single_handler(vm, a, 2)
}
fn xml_set_default_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_single_handler(vm, a, 3)
}
fn xml_set_unparsed_entity_decl_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_single_handler(vm, a, 4)
}
fn xml_set_notation_decl_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_single_handler(vm, a, 5)
}
fn xml_set_external_entity_ref_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_single_handler(vm, a, 6)
}
fn xml_set_start_namespace_decl_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_single_handler(vm, a, 7)
}
fn xml_set_end_namespace_decl_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_single_handler(vm, a, 8)
}

/// `xml_set_object()`: re-point every "method string" handler at the new
/// object, after checking the methods exist there.
fn xml_set_object(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let Zval::Obj(new_this) = arg(a, 1) else {
        return Zval::Null;
    };
    let mut failed = false;
    with_data(&obj, |d| {
        if d.object.is_some() {
            let handlers: [(&Option<Handler>, &str); 10] = [
                (&d.start, "xml_set_element_handler()"),
                (&d.end, "xml_set_element_handler()"),
                (&d.cdata, "xml_set_character_data_handler()"),
                (&d.pi, "xml_set_processing_instruction_handler()"),
                (&d.default, "xml_set_default_handler()"),
                (&d.unparsed, "xml_set_unparsed_entity_decl_handler()"),
                (&d.notation, "xml_set_notation_decl_handler()"),
                (&d.external, "xml_set_external_entity_ref_handler()"),
                (&d.start_ns, "xml_set_start_namespace_decl_handler()"),
                (&d.end_ns, "xml_set_end_namespace_decl_handler()"),
            ];
            for (slot, via) in handlers {
                let Some(Handler::Method(name)) = slot else {
                    continue;
                };
                let lc = name.to_ascii_lowercase();
                if new_this.ce().methods.get(lc.as_bytes()).is_none() {
                    vm.arg_value_error(
                        2,
                        &format!(
                            "cannot safely swap to object of class {} as method \"{}\" does not exist, which was set via {}",
                            new_this.class_name().c_str(),
                            name.c_str(),
                            via
                        ),
                    );
                    failed = true;
                    return;
                }
            }
        }
        d.object = Some(new_this.clone());
    });
    if failed { Zval::Null } else { Zval::Bool(true) }
}

// ---- parsing ----------------------------------------------------------------

/// `xml_parse_helper()`: apply XML_OPTION_PARSE_HUGE, run libxml, clear the
/// recursion flag.
fn parse_helper(vm: &mut Vm, d: &mut XmlData, data: &[u8], is_final: bool) -> i64 {
    unsafe { php_xml_shim_set_parse_huge(d.parser, d.parsehuge as c_int) };
    set_isparsing(d, true);
    set_vm(d, std::ptr::from_mut(vm).cast());
    let ret = unsafe {
        XML_Parse(
            d.parser,
            data.as_ptr() as *const c_char,
            data.len() as c_int,
            is_final as c_int,
        )
    };
    set_vm(d, std::ptr::null_mut());
    set_isparsing(d, false);
    ret as i64
}

fn xml_parse(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let data = vm.zval_to_bytes_silent(&arg(a, 1));
    let is_final = has_arg(a, 2) && vm.is_true(&arg(a, 2));
    let Some(d) = data_ptr(&obj).map(|p| unsafe { &mut *p }) else {
        return Zval::Null;
    };
    let mut recursive = false;
    let ret = if get_isparsing(d) {
        recursive = true;
        0
    } else {
        parse_helper(vm, d, &data, is_final)
    };
    if recursive {
        vm.plain_error("Parser must not be called recursively");
        return Zval::Null;
    }
    Zval::Long(ret)
}

/// `try_array_init` on a by-reference argument.
fn array_init_arg(v: &Zval) -> bool {
    if let Zval::Ref(r) = v {
        let mut slot = r.borrow_mut();
        *slot = Zval::arr(ZArray::new());
        true
    } else {
        false
    }
}

fn xml_parse_into_struct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let data = vm.zval_to_bytes_silent(&arg(a, 1));
    let values = a.get(2).as_deref().cloned().unwrap_or(Zval::Undef);
    let index = if has_arg(a, 3) {
        Some((*a.at(3)).clone())
    } else {
        None
    };

    let Some(d) = data_ptr(&obj).map(|p| unsafe { &mut *p }) else {
        return Zval::Null;
    };
    let mut recursive = false;
    let ret = if get_isparsing(d) {
        recursive = true;
        0
    } else {
        if let Some(info) = &index {
            array_init_arg(info);
        }
        array_init_arg(&values);
        d.data = values.clone();
        if let Some(info) = index.clone() {
            d.info = info;
        }
        d.level = 0;
        d.ltags = vec![None; XML_MAXLEVEL as usize];
        // xml.c installs only the element and character data handlers here
        install_handler(d, 0);
        install_handler(d, 1);
        parse_helper(vm, d, &data, true)
    };
    if recursive {
        let msg = docref(vm, "Parser must not be called recursively");
        vm.warn(msg);
        return Zval::Bool(false);
    }
    Zval::Long(ret)
}

fn xml_get_error_code(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let code = with_data(&obj, |d| unsafe { XML_GetErrorCode(d.parser) }).unwrap_or(0);
    Zval::Long(code as i64)
}

fn xml_error_string(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let code = crate::vm::ops::to_long(&arg(a, 0));
    let p = unsafe { XML_ErrorString(code as c_int) };
    if p.is_null() {
        return Zval::Null;
    }
    Zval::Str(ZStr::from_slice(unsafe { cstr_bytes(p.cast::<u8>()) }))
}

fn xml_get_current_line_number(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let n = with_data(&obj, |d| unsafe { XML_GetCurrentLineNumber(d.parser) }).unwrap_or(0);
    Zval::Long(n as i64)
}

fn xml_get_current_column_number(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let n = with_data(&obj, |d| unsafe { XML_GetCurrentColumnNumber(d.parser) }).unwrap_or(0);
    Zval::Long(n as i64)
}

fn xml_get_current_byte_index(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let n = with_data(&obj, |d| unsafe { XML_GetCurrentByteIndex(d.parser) }).unwrap_or(0);
    Zval::Long(n)
}

fn xml_parser_free(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let parsing = with_data(&obj, |d| get_isparsing(d)).unwrap_or(false);
    if parsing {
        let msg = docref(vm, "Parser cannot be freed while it is parsing");
        vm.warn(msg);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn xml_parser_set_option(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let opt = crate::vm::ops::to_long(&arg(a, 1));
    let value = arg(a, 2);
    if !matches!(
        value.deref().ty(),
        crate::zval::Ty::True
            | crate::zval::Ty::False
            | crate::zval::Ty::Long
            | crate::zval::Ty::String
    ) {
        let msg = docref(
            vm,
            format!(
                "Argument #3 ($value) must be of type string|int|bool, {} given",
                value.value_name()
            ),
        );
        vm.warn(msg);
    }
    // PHP_XML_OPTION_CASE_FOLDING = 1, PHP_XML_OPTION_TARGET_ENCODING = 2,
    // PHP_XML_OPTION_SKIP_TAGSTART = 3, PHP_XML_OPTION_SKIP_WHITE = 4,
    // PHP_XML_OPTION_PARSE_HUGE = 5
    match opt {
        1 | 4 => {
            let t = vm.is_true(&value);
            with_data(&obj, |d| {
                if opt == 1 {
                    d.case_folding = t;
                } else {
                    d.skipwhite = t;
                }
            });
            Zval::Bool(true)
        }
        5 => {
            let t = vm.is_true(&value);
            let mut parsing = false;
            with_data(&obj, |d| {
                if get_isparsing(d) {
                    parsing = true;
                    return;
                }
                d.parsehuge = t;
            });
            if parsing {
                vm.plain_error("Cannot change option XML_OPTION_PARSE_HUGE while parsing");
                return Zval::Null;
            }
            Zval::Bool(true)
        }
        3 => {
            let n = vm.to_long_cast(&value);
            if vm.exception.is_some() {
                return Zval::Null;
            }
            if !(0..=i32::MAX as i64).contains(&n) {
                let msg = docref(
                    vm,
                    "Argument #3 ($value) must be between 0 and 2147483647 for option XML_OPTION_SKIP_TAGSTART",
                );
                vm.warn(msg);
                return Zval::Bool(false);
            }
            with_data(&obj, |d| d.toffset = n as i32);
            Zval::Bool(true)
        }
        2 => {
            let Some(s) = vm.to_zstr(&value) else {
                return Zval::Null;
            };
            match Encoding::from_name(s.as_bytes()) {
                Some(e) => {
                    with_data(&obj, |d| d.target = e);
                    Zval::Bool(true)
                }
                None => {
                    vm.arg_value_error(3, "is not a supported target encoding");
                    Zval::Null
                }
            }
        }
        _ => {
            vm.arg_value_error(2, "must be a XML_OPTION_* constant");
            Zval::Null
        }
    }
}

fn xml_parser_get_option(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let opt = crate::vm::ops::to_long(&arg(a, 1));
    let v = with_data(&obj, |d| match opt {
        1 => Zval::Bool(d.case_folding),
        2 => Zval::str(d.target.name()),
        3 => Zval::Long(d.toffset as i64),
        4 => Zval::Bool(d.skipwhite),
        5 => Zval::Bool(d.parsehuge),
        _ => Zval::Undef,
    });
    match v {
        Some(Zval::Undef) | None => {
            vm.arg_value_error(2, "must be a XML_OPTION_* constant");
            Zval::Null
        }
        Some(v) => v,
    }
}

// ---- registration -----------------------------------------------------------

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("xml", xml_parser_create(
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
    php_function!("xml", xml_parser_create_ns(
        php_param!(encoding: (null|string) = php_default!(null)),
        php_param!(separator: string = ("':'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b":")))))
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
    php_function!("xml", xml_set_object(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(object: object)
    ) -> true; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.4")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"provide a proper method callable to xml_set_*_handler() functions"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("xml", xml_set_element_handler(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(start_handler: (null|string|callable)),
        php_param!(end_handler: (null|string|callable))
    ) -> true),
    php_function!("xml", xml_set_character_data_handler(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(handler: (null|string|callable))
    ) -> true),
    php_function!("xml", xml_set_processing_instruction_handler(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(handler: (null|string|callable))
    ) -> true),
    php_function!("xml", xml_set_default_handler(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(handler: (null|string|callable))
    ) -> true),
    php_function!("xml", xml_set_unparsed_entity_decl_handler(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(handler: (null|string|callable))
    ) -> true),
    php_function!("xml", xml_set_notation_decl_handler(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(handler: (null|string|callable))
    ) -> true),
    php_function!("xml", xml_set_external_entity_ref_handler(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(handler: (null|string|callable))
    ) -> true),
    php_function!("xml", xml_set_start_namespace_decl_handler(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(handler: (null|string|callable))
    ) -> true),
    php_function!("xml", xml_set_end_namespace_decl_handler(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(handler: (null|string|callable))
    ) -> true),
    php_function!("xml", xml_parse(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(data: string),
        php_param!(is_final: bool = php_default!(false))
    ) -> int),
    php_function!("xml", xml_parse_into_struct(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(data: string),
        php_param!(&values: none),
        php_param!(&index: none = php_default!(null))
    ) -> (false|int)),
    php_function!("xml", xml_get_error_code(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }])
    ) -> int),
    php_function!("xml", xml_error_string(php_param!(error_code: int)) -> (null|string)),
    php_function!("xml", xml_get_current_line_number(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }])
    ) -> int),
    php_function!("xml", xml_get_current_column_number(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }])
    ) -> int),
    php_function!("xml", xml_get_current_byte_index(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }])
    ) -> int),
    php_function!("xml", xml_parser_free(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }])
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.5")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"as it has no effect since PHP 8.0"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("xml", xml_parser_set_option(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(option: int),
        php_param!(value: none)
    ) -> bool),
    php_function!("xml", xml_parser_get_option(
        php_param!(parser: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLParser"))] }]),
        php_param!(option: int)
    ) -> (bool|int|string)),
];

pub(crate) fn libxml_version() -> i32 {
    // SAFETY: the shim returns the version number from the libxml headers.
    unsafe { php_xml_shim_libxml_version() }
}

/// The generated table fixes registration order, but its build may have
/// used different headers and a different shared library.
pub(super) fn version_constant(name: &str) -> Option<Zval> {
    let ptr = match name {
        "LIBXML_VERSION" => return Some(Zval::Long(libxml_version().into())),
        // SAFETY: both functions return NUL-terminated library-owned strings.
        "LIBXML_DOTTED_VERSION" => unsafe { php_xml_shim_libxml_dotted_version() },
        "LIBXML_LOADED_VERSION" => unsafe { php_xml_shim_libxml_loaded_version() },
        _ => return None,
    };
    // SAFETY: copy the static version string into a request-owned value.
    Some(Zval::Str(ZStr::from_slice(unsafe {
        cstr_bytes(ptr.cast())
    })))
}

pub static XML_PARSER: BuiltinClass = BuiltinClass {
    name: "xmlparser",
    methods: &[],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some(
        "Cannot directly construct XMLParser, use xml_parser_create() or xml_parser_create_ns() instead",
    ),
};

impl crate::object::NativeData for XmlData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.for_each_zval(visit);
    }
}
