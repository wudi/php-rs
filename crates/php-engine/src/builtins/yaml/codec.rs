//! Own LibYAML's parser, emitter and events at the API boundary. The rest of
//! the extension works with owned Rust values and never sees raw pointers.
use std::cell::UnsafeCell;
use std::ffi::{CStr, CString, c_int, c_void};
use std::fs::File;
use std::io::{self, Read};
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::{ptr, slice};

use libyaml_rs::*;

#[derive(Clone, Copy)]
pub(super) struct Mark(yaml_mark_t);

impl std::fmt::Display for Mark {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "line {}, column {}",
            self.0.line + 1,
            self.0.column + 1
        )
    }
}

pub(super) struct Scalar {
    pub value: Vec<u8>,
    pub tag: Option<Vec<u8>>,
    pub anchor: Option<Vec<u8>>,
    pub plain_implicit: bool,
    pub quoted_implicit: bool,
    pub style: yaml_scalar_style_t,
}

pub(super) enum Event {
    StreamStart,
    StreamEnd,
    DocumentStart,
    DocumentEnd,
    Scalar(Scalar),
    Collection {
        mapping: bool,
        tag: Option<Vec<u8>>,
        anchor: Option<Vec<u8>>,
    },
    SequenceEnd,
    MappingEnd,
    Alias(Vec<u8>),
}

/// The leading fields of libyaml-rs 0.3.0's repr(C) yaml_parser_t, through
/// the scanner cursor. PECL reports that cursor for semantic warnings, since
/// scanning may run ahead of the current event. Keep this layout and the exact
/// version pin together until libyaml-rs exposes a cursor accessor.
#[repr(C)]
struct ParserCursor {
    error: yaml_error_type_t,
    problem: *const std::ffi::c_char,
    problem_offset: u64,
    problem_value: c_int,
    problem_mark: yaml_mark_t,
    context: *const std::ffi::c_char,
    context_mark: yaml_mark_t,
    read_handler: Option<yaml_read_handler_t>,
    read_handler_data: *mut c_void,
    input: [*const u8; 3],
    eof: bool,
    buffer: [*mut u8; 4],
    unread: u64,
    raw_buffer: [*mut u8; 4],
    encoding: yaml_encoding_t,
    offset: u64,
    mark: yaml_mark_t,
}

const _: () = {
    assert!(std::mem::size_of::<ParserCursor>() <= std::mem::size_of::<yaml_parser_t>());
    assert!(std::mem::align_of::<ParserCursor>() == std::mem::align_of::<yaml_parser_t>());
};

pub(super) struct Parser<'input> {
    raw: ptr::NonNull<yaml_parser_t>,
    _input: PhantomData<&'input mut File>,
}

impl<'input> Parser<'input> {
    pub fn new(input: &'input [u8]) -> Option<Self> {
        let parser = Self::initialize()?;
        // The parser borrows input for its lifetime and stores a self-pointer.
        unsafe {
            yaml_parser_set_input_string(parser.raw.as_ptr(), input.as_ptr(), input.len() as u64);
        }
        Some(parser)
    }

    pub fn from_file(file: &'input mut File) -> Option<Self> {
        let parser = Self::initialize()?;
        // The borrowed File stays valid and exclusively borrowed until the
        // parser is dropped. LibYAML calls read_file synchronously.
        unsafe {
            yaml_parser_set_input(parser.raw.as_ptr(), read_file, ptr::from_mut(file).cast());
        }
        Some(parser)
    }

    fn initialize() -> Option<Self> {
        let mut storage = Box::new_uninit();
        // LibYAML initializes its parser on success. Keep the allocation at
        // a fixed address until Drop, even after setting self-referential input.
        unsafe {
            if yaml_parser_initialize(storage.as_mut_ptr()).fail {
                return None;
            }
            let raw = ptr::NonNull::from(Box::leak(storage.assume_init()));
            Some(Self {
                raw,
                _input: PhantomData,
            })
        }
    }

    pub fn next(&mut self) -> Result<(Event, Mark), String> {
        let mut raw_event = MaybeUninit::uninit();
        // LibYAML initializes the event on success. Each union member is
        // selected by the event type and is only read before deleting it.
        unsafe {
            if yaml_parser_parse(self.raw.as_ptr(), raw_event.as_mut_ptr()).fail {
                return Err(self.error());
            }
            let mut raw_event = raw_event.assume_init();
            // ParserCursor mirrors the release-pinned leading repr(C) fields.
            // Copy the initialized mark without borrowing the rest of the layout.
            let mark = Mark(ptr::addr_of!((*self.raw.cast::<ParserCursor>().as_ptr()).mark).read());
            let event = match raw_event.type_ {
                YAML_STREAM_START_EVENT => Event::StreamStart,
                YAML_STREAM_END_EVENT => Event::StreamEnd,
                YAML_DOCUMENT_START_EVENT => Event::DocumentStart,
                YAML_DOCUMENT_END_EVENT => Event::DocumentEnd,
                YAML_SEQUENCE_END_EVENT => Event::SequenceEnd,
                YAML_MAPPING_END_EVENT => Event::MappingEnd,
                YAML_ALIAS_EVENT => {
                    Event::Alias(event_string(raw_event.data.alias.anchor).unwrap_or_default())
                }
                YAML_SCALAR_EVENT => {
                    let scalar = raw_event.data.scalar;
                    Event::Scalar(Scalar {
                        value: slice::from_raw_parts(scalar.value, scalar.length as usize).to_vec(),
                        tag: event_string(scalar.tag),
                        anchor: event_string(scalar.anchor),
                        plain_implicit: scalar.plain_implicit,
                        quoted_implicit: scalar.quoted_implicit,
                        style: scalar.style,
                    })
                }
                YAML_SEQUENCE_START_EVENT => {
                    let collection = raw_event.data.sequence_start;
                    Event::Collection {
                        mapping: false,
                        tag: event_string(collection.tag),
                        anchor: event_string(collection.anchor),
                    }
                }
                YAML_MAPPING_START_EVENT => {
                    let collection = raw_event.data.mapping_start;
                    Event::Collection {
                        mapping: true,
                        tag: event_string(collection.tag),
                        anchor: event_string(collection.anchor),
                    }
                }
                _ => {
                    let message =
                        format!("Unexpected event type {} ({mark})", raw_event.type_ as u32);
                    yaml_event_delete(&mut raw_event);
                    return Err(message);
                }
            };
            yaml_event_delete(&mut raw_event);
            Ok((event, mark))
        }
    }

    fn error(&self) -> String {
        // The initialized parser is live and not being mutated during this read.
        let parser = unsafe { self.raw.as_ref() };
        let kind = match parser.error {
            YAML_MEMORY_ERROR => "memory allocation",
            YAML_READER_ERROR => "reading",
            YAML_SCANNER_ERROR => "scanning",
            YAML_PARSER_ERROR => "parsing",
            _ => "unknown",
        };
        let Some(problem) = error_string(parser.problem) else {
            return format!("{kind} error encountred during parsing");
        };
        let mut message = format!(
            "{kind} error encountered during parsing: {problem} ({})",
            Mark(parser.problem_mark)
        );
        if let Some(context) = error_string(parser.context) {
            message.push_str(&format!(
                ", context {context} ({})",
                Mark(parser.context_mark)
            ));
        }
        message
    }
}

impl Drop for Parser<'_> {
    fn drop(&mut self) {
        // This instance owns the parser initialized in new().
        unsafe {
            yaml_parser_delete(self.raw.as_ptr());
            drop(Box::from_raw(self.raw.as_ptr()));
        }
    }
}

unsafe fn read_file(data: *mut c_void, buffer: *mut u8, size: u64, count: *mut u64) -> c_int {
    // from_file lends its File and LibYAML provides a writable buffer and count.
    let (file, mut remaining, count) = unsafe {
        // std::io::Read takes an initialized slice, unlike the raw callback.
        ptr::write_bytes(buffer, 0, size as usize);
        count.write(0);
        (
            &mut *data.cast::<File>(),
            slice::from_raw_parts_mut(buffer, size as usize),
            &mut *count,
        )
    };
    while !remaining.is_empty() {
        match file.read(remaining) {
            Ok(0) => break,
            Ok(read) => {
                *count += read as u64;
                remaining = &mut remaining[read..];
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return 0,
        }
    }
    1
}

// LibYAML supplies NUL-terminated strings, or a null pointer when absent.
unsafe fn event_string(raw: *const u8) -> Option<Vec<u8>> {
    (!raw.is_null()).then(|| unsafe { CStr::from_ptr(raw.cast()).to_bytes().to_vec() })
}

// libyaml-rs represents these C string pointers using signed bytes.
fn error_string(raw: *const i8) -> Option<String> {
    // Only used on LibYAML's static error strings, which are NUL-terminated.
    (!raw.is_null()).then(|| unsafe { CStr::from_ptr(raw.cast()).to_string_lossy().into_owned() })
}

pub(super) struct Emitter {
    raw: Box<yaml_emitter_t>,
    output: Box<UnsafeCell<Vec<u8>>>,
}

unsafe fn write_output(data: *mut c_void, bytes: *mut u8, len: u64) -> c_int {
    // The emitter owns the boxed output and passes this pointer only during
    // emit/flush, with temporary readable bytes owned by LibYAML.
    unsafe {
        (*data.cast::<Vec<u8>>()).extend_from_slice(slice::from_raw_parts(bytes, len as usize))
    };
    1
}

pub(super) fn encoding(value: i64) -> yaml_encoding_t {
    match value as i32 {
        0 => YAML_ANY_ENCODING,
        1 => YAML_UTF8_ENCODING,
        2 => YAML_UTF16LE_ENCODING,
        // LibYAML's writer treats every other non-UTF8 value as big endian.
        _ => YAML_UTF16BE_ENCODING,
    }
}

fn line_break(value: i64) -> yaml_break_t {
    match value as i32 {
        1 => YAML_CR_BREAK,
        2 => YAML_LN_BREAK,
        3 => YAML_CRLN_BREAK,
        _ => YAML_ANY_BREAK,
    }
}

impl Emitter {
    pub fn new(
        encoding: yaml_encoding_t,
        breaks: i64,
        canonical: bool,
        indent: i64,
        width: i64,
    ) -> Option<Self> {
        let mut storage = Box::new_uninit();
        let output = Box::new(UnsafeCell::new(Vec::new()));
        // The emitter keeps a pointer to the stable boxed output throughout
        // the lifetime of this instance.
        unsafe {
            if yaml_emitter_initialize(storage.as_mut_ptr()).fail {
                return None;
            }
            let mut raw = storage.assume_init();
            yaml_emitter_set_output(&mut *raw, write_output, output.get().cast());
            yaml_emitter_set_encoding(&mut *raw, encoding);
            yaml_emitter_set_break(&mut *raw, line_break(breaks));
            yaml_emitter_set_canonical(&mut *raw, canonical);
            yaml_emitter_set_indent(&mut *raw, indent as c_int);
            yaml_emitter_set_width(&mut *raw, width as c_int);
            yaml_emitter_set_unicode(&mut *raw, encoding != YAML_ANY_ENCODING);
            Some(Self { raw, output })
        }
    }

    fn send(&mut self, init: impl FnOnce(*mut yaml_event_t) -> bool) -> Result<(), String> {
        let mut event = MaybeUninit::uninit();
        if !init(event.as_mut_ptr()) {
            return Err("Memory error: Not enough memory for creating an event (libyaml)".into());
        }
        // The initializer above wrote a valid event. LibYAML consumes it
        // even when emitting fails, so the caller never deletes it.
        if unsafe { yaml_emitter_emit(&mut *self.raw, event.as_mut_ptr()).ok } {
            Ok(())
        } else {
            Err(self.error())
        }
    }

    pub fn start(&mut self, encoding: yaml_encoding_t) -> Result<(), String> {
        // LibYAML copies event parameters and accepts null for absent directives.
        unsafe {
            self.send(|event| yaml_stream_start_event_initialize(event, encoding).ok)?;
            self.send(|event| {
                yaml_document_start_event_initialize(
                    event,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    false,
                )
                .ok
            })
        }
    }

    pub fn end(&mut self) -> Result<(), String> {
        unsafe {
            self.send(|event| yaml_document_end_event_initialize(event, false).ok)?;
            self.send(|event| yaml_stream_end_event_initialize(event).ok)?;
            if yaml_emitter_flush(&mut *self.raw).fail {
                return Err(self.error());
            }
        }
        Ok(())
    }

    pub fn scalar(
        &mut self,
        value: &[u8],
        tag: &[u8],
        implicit: bool,
        style: yaml_scalar_style_t,
    ) -> Result<(), String> {
        let tag = cstring(tag);
        let length = c_int::try_from(value.len()).map_err(|_| {
            "Memory error: Not enough memory for creating an event (libyaml)".to_owned()
        })?;
        // The scalar initializer takes a byte length and copies both buffers.
        self.send(|event| unsafe {
            yaml_scalar_event_initialize(
                event,
                ptr::null(),
                tag.as_ptr().cast(),
                value.as_ptr(),
                length,
                implicit,
                implicit,
                style,
            )
            .ok
        })
    }

    pub fn collection(
        &mut self,
        mapping: bool,
        tag: &[u8],
        implicit: bool,
        anchor: Option<&str>,
    ) -> Result<(), String> {
        let tag = cstring(tag);
        let anchor = anchor.map(|name| cstring(name.as_bytes()));
        let anchor = anchor.as_ref().map_or(ptr::null(), |s| s.as_ptr().cast());
        self.send(|event| unsafe {
            if mapping {
                yaml_mapping_start_event_initialize(
                    event,
                    anchor,
                    tag.as_ptr().cast(),
                    implicit,
                    YAML_ANY_MAPPING_STYLE,
                )
                .ok
            } else {
                yaml_sequence_start_event_initialize(
                    event,
                    anchor,
                    tag.as_ptr().cast(),
                    implicit,
                    YAML_ANY_SEQUENCE_STYLE,
                )
                .ok
            }
        })
    }

    pub fn collection_end(&mut self, mapping: bool) -> Result<(), String> {
        self.send(|event| unsafe {
            if mapping {
                yaml_mapping_end_event_initialize(event).ok
            } else {
                yaml_sequence_end_event_initialize(event).ok
            }
        })
    }

    pub fn alias(&mut self, anchor: &str) -> Result<(), String> {
        let anchor = cstring(anchor.as_bytes());
        self.send(|event| unsafe { yaml_alias_event_initialize(event, anchor.as_ptr().cast()).ok })
    }

    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(self.output.get_mut())
    }

    fn error(&self) -> String {
        let problem = error_string(self.raw.problem).unwrap_or_default();
        match self.raw.error {
            YAML_MEMORY_ERROR => "Memory error: Not enough memory for emitting".into(),
            YAML_WRITER_ERROR => format!("Writer error: {problem}"),
            YAML_EMITTER_ERROR => format!("Emitter error: {problem}"),
            _ => "Internal error".into(),
        }
    }
}

impl Drop for Emitter {
    fn drop(&mut self) {
        // Free the emitter before dropping the output used by its write handler.
        unsafe { yaml_emitter_delete(&mut *self.raw) };
    }
}

fn cstring(bytes: &[u8]) -> CString {
    CString::new(super::c_string_prefix(bytes)).expect("NUL-free prefix")
}
