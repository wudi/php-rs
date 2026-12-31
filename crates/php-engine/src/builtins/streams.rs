//! ext/standard/file.c: the minimal stream layer (plain files and stdio).

use crate::args::{ArgumentValues, Arguments as CallArgs};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::byte_buffer::{ByteBuffer, ByteOutput};
use crate::resource::{
    ResourceKind, Stream, StreamBorrow, StreamData, WrapperData, make_resource, stream_of,
    stream_of_resource,
};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

#[cfg(feature = "ext-zlib")]
use libz_sys as z;

/// `strerror` text, which is what PHP prints (Rust's adds "(os error N)").
/// Uses the thread-safe `strerror_r`: `strerror` returns a shared static
/// buffer, so two worker threads formatting a warning could tear it.
pub(crate) fn os_error_text(code: i32) -> String {
    // macOS's strerror_r is the POSIX-int variant (returns 0 or an errno and
    // always fills `buf`); libc models the GNU pointer variant, so call it
    // directly and ignore the return value.
    let mut buf = [0 as libc::c_char; 256];
    unsafe {
        libc::strerror_r(code, buf.as_mut_ptr(), buf.len());
        std::ffi::CStr::from_ptr(buf.as_ptr())
            .to_string_lossy()
            .into_owned()
    }
}

/// fopen mode -> (readable, writable, open(2) flags). None = bad mode.
pub fn parse_mode(mode: &[u8]) -> Option<(bool, bool, u32)> {
    // php_stream_parse_fopen_modes (plain_wrapper.c:82): mode[0] picks the
    // base flags and '+' switches to read+write.
    // Raw flags, because OpenOptions::append() seeks before every write where
    // O_APPEND alone would not.
    let mut flags: i32 = match mode.first()? {
        b'r' => 0,
        b'w' => libc::O_TRUNC | libc::O_CREAT,
        b'a' => libc::O_CREAT | libc::O_APPEND,
        b'x' => libc::O_CREAT | libc::O_EXCL,
        b'c' => libc::O_CREAT,
        _ => return None,
    };
    let plus = mode.contains(&b'+');
    flags |= if plus {
        libc::O_RDWR
    } else if flags != 0 {
        libc::O_WRONLY
    } else {
        libc::O_RDONLY
    };
    let writable = plus || flags & libc::O_WRONLY != 0;
    #[cfg(not(target_os = "wasi"))]
    if mode.contains(&b'e') {
        flags |= libc::O_CLOEXEC;
    }
    Some((!writable, writable, flags as u32))
}

/// Open a plain path with the flags `php_stream_parse_fopen_modes` produced.
pub fn open_flags(path: &[u8], flags: u32) -> std::io::Result<std::fs::File> {
    use std::os::fd::FromRawFd;
    let c = std::ffi::CString::new(path)
        .map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    // fopen's 0666, filtered by umask
    let fd = unsafe { libc::open(c.as_ptr(), flags as i32, 0o666) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// php_stream_mode_from_str (main/streams/memory.c:271): 'a' append,
/// 'w' or '+' writable, otherwise read-only.
/// Readability/writability of `mode` for `path`: URL wrappers interpret the
/// mode themselves and never reject it, plain files use fopen mode parsing.
pub(crate) fn stream_mode_of(path: &[u8], mode: &[u8]) -> Option<(bool, bool)> {
    let lower = path.to_ascii_lowercase();
    if lower.starts_with(b"php://") {
        // php_stream_mode_from_str (memory.c:271)
        return Some(temp_mode(mode));
    }
    if lower.starts_with(b"data:") {
        // memory.c:602: the RFC2397 ops have no write at all
        return Some((true, false));
    }
    if lower.starts_with(b"http://") || lower.starts_with(b"https://") {
        // the http wrapper rejects "awx+" itself and opens read-only
        return Some((true, false));
    }
    parse_mode(mode).map(|(r, w, _)| (r, w))
}

fn temp_mode(mode: &[u8]) -> (bool, bool) {
    let w = mode.contains(&b'a') || mode.contains(&b'w') || mode.contains(&b'+');
    let r = !mode.contains(&b'w') || mode.contains(&b'+');
    (r, w)
}

/// `data://` RFC2397: [mediatype][;base64],<data> (php_fopen_wrapper.c:641).
fn data_url_decode(path: &[u8]) -> Result<Vec<u8>, String> {
    // path is what follows "data:"; "//" is optional (memory.c:631)
    let path = path.strip_prefix(b"//").unwrap_or(path);
    let Some(comma) = path.iter().position(|&b| b == b',') else {
        return Err("rfc2397: no comma in URL".into());
    };
    let (meta, data) = (&path[..comma], &path[comma + 1..]);
    // parameters are only allowed after a mediatype (memory.c:668)
    if !meta.is_empty() && !meta.contains(&b';') && !meta.contains(&b'/') {
        return Err("rfc2397: illegal media type".into());
    }
    if meta.starts_with(b";") && !meta.starts_with(b";base64,") && meta != b";base64" {
        return Err("rfc2397: illegal media type".into());
    }
    let base64 = meta.ends_with(b";base64");
    if base64 {
        let mut out = Vec::new();
        // php_base64_decode_ex with strict=1: [A-Za-z0-9+/]*={0,2}
        let b64 = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 255,
        };
        let vals: Vec<u8> = data
            .iter()
            .filter(|&&c| b64(c) != 255)
            .map(|&c| b64(c))
            .collect();
        let pad = data.iter().rev().take_while(|&&c| c == b'=').count().min(2);
        if (!vals.len().is_multiple_of(4) || pad > vals.len() % 4)
            && (data.iter().any(|&c| c != b'=' && b64(c) == 255) || data.ends_with(b"==="))
        {
            return Err("rfc2397: unable to decode".into());
        }
        let mut i = 0;
        while i + 4 <= vals.len() {
            out.extend_from_slice(&[
                (vals[i] << 2) | (vals[i + 1] >> 4),
                (vals[i + 1] << 4) | (vals[i + 2] >> 2),
                (vals[i + 2] << 6) | vals[i + 3],
            ]);
            i += 4;
        }
        let rem = vals.len() - i;
        if rem == 2 {
            out.push((vals[i] << 2) | (vals[i + 1] >> 4));
        } else if rem == 3 {
            out.push((vals[i] << 2) | (vals[i + 1] >> 4));
            out.push((vals[i + 1] << 4) | (vals[i + 2] >> 2));
        }
        return Ok(out);
    }
    // php_url_decode
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'%' if i + 2 < data.len() => {
                let hex = |c: u8| (c as char).to_digit(16).map(|v| v as u8).ok_or(());
                match (hex(data[i + 1]), hex(data[i + 2])) {
                    (Ok(a), Ok(b)) => {
                        out.push(a * 16 + b);
                        i += 3;
                    }
                    _ => {
                        out.push(data[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    Ok(out)
}

fn fopen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    let mode = vm.zval_to_bytes_silent(&arg(args, 1));
    // php_stream_context_from_zval(..., 0): no context creates the default one
    let ctx = Some(super::context::resolve(vm, args, 3, false));
    let shown = String::from_utf8_lossy(&path);
    // URL wrappers (php://, data://) interpret the mode themselves and never
    // reject it (php_fopen_wrapper.c); plain files use fopen mode parsing.
    let lower = path.to_ascii_lowercase();
    let url_wrap = lower.starts_with(b"php://")
        || lower.starts_with(b"data:")
        || lower.starts_with(b"http://")
        || lower.starts_with(b"https://");
    // A mode only the plain-files wrapper rejects: every URL wrapper
    // (userspace, php://, data://, http) takes any mode string, so the bad
    // mode is reported by the wrapper that ends up opening the path
    // (plain_wrapper.c:1160), after the unknown-scheme warning.
    let (readable, writable) = if url_wrap {
        // data:// stays read-only for "r" (php_fopen_wrapper.c:731); php://
        // memory/temp use php_stream_mode_from_str (memory.c:271).
        if lower.starts_with(b"data:") {
            // memory.c:602: the RFC2397 ops have no write at all
            (true, false)
        } else if lower.starts_with(b"http") {
            // the http wrapper rejects "awx+" itself and opens read-only
            (true, false)
        } else {
            temp_mode(&mode)
        }
    } else {
        // user wrappers get the mode verbatim
        let user = path_scheme(&path).and_then(|s| user_wrapper_for(vm, s));
        if user.is_some() {
            (true, true)
        } else {
            let Some((r, w, _)) = parse_mode(&mode) else {
                vm.warn(format!(
                    "fopen({shown}): Failed to open stream: `{mode}' is not a valid mode for fopen",
                    mode = String::from_utf8_lossy(&mode)
                ));
                return Zval::Bool(false);
            };
            (r, w)
        }
    };
    let use_include_path = has_arg(args, 2) && crate::vm::ops::truthy(&arg(args, 2));
    let intercepted = super::phar::stream::intercepted_file(vm, &path, use_include_path);
    let resolved = if intercepted.is_none() && use_include_path {
        resolve_include_path(vm, &path)
    } else {
        None
    };
    let path = intercepted.as_deref().unwrap_or(&path);
    let open_path = resolved.as_deref().unwrap_or(path);
    match open_wrapper(vm, open_path, &mode, readable, writable, &ctx) {
        Some(o) => {
            let s = o.into_stream(vm, path, readable, writable, "fopen");
            let temp = matches!(s.stream_type, "TEMP" | "RFC2397");
            let z = make_resource(vm, ResourceKind::Stream(s));
            // php_stream_temp_create_ex encloses a memory stream, which
            // registers a resource id of its own (memory.c:567)
            if temp {
                vm.next_resource_id += 1;
            }
            attach_user_res(&z);
            // filter->chain->stream: the resource a filter's $this->stream sees
            if let Zval::Resource(r) = &z
                && let ResourceKind::Stream(s) = &mut *r.kind.borrow_mut()
            {
                for f in s.read_filters.iter().chain(s.write_filters.iter()) {
                    f.borrow_mut().stream = Some(Rc::downgrade(r));
                }
            }
            z
        }
        None => Zval::Bool(false),
    }
}

/// `php_stream_apply_filter_list` (php_fopen_wrapper.c:145): create and append
/// each filter of a `php://filter` URL, warning when one cannot be made.
fn attach_filters(
    vm: &mut Vm,
    s: &mut Stream,
    filters: &[(String, super::filters::Chain)],
    _fname: &str,
) {
    // php_error_docref names the active function, not the wrapper: an
    // include() reports "main()" (object_init_failure_2)
    let fname = vm.current_function_name();
    for (name, chain) in filters {
        let Some(factory) = super::filters::match_factory(vm, name) else {
            vm.warn(format!("{fname}(): Unable to locate filter \"{name}\""));
            vm.warn(format!("{fname}(): Unable to create filter ({name})"));
            continue;
        };
        // filter.c:257: a factory that exists but fails to build warns
        // "Unable to create or locate"; the php:// wrapper then adds its own.
        // The URL syntax has no way to pass filterparams, so `filterparams` is
        // a NULL pointer: Undef, not an explicit Null (filters.c:1564)
        let Some(filter) = super::filters::create(vm, name, &factory, &Zval::Undef, *chain) else {
            vm.warn(format!(
                "{fname}(): Unable to create or locate filter \"{name}\""
            ));
            vm.warn(format!("{fname}(): Unable to create filter ({name})"));
            continue;
        };
        let filter = Rc::new(RefCell::new(filter));
        match chain {
            super::filters::Chain::Read => s.read_filters.push(filter),
            super::filters::Chain::Write => s.write_filters.push(filter),
        }
    }
}

/// Wrapper dispatch (fopen_wrappers.c:php_stream_locate_url_wrapper).
/// Returns Some(StreamData) on success; on None all warnings have been raised.
fn open_wrapper(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
    ctx: &Option<Zval>,
) -> Option<Opened> {
    open_wrapper_as(vm, path, mode, readable, writable, "fopen", ctx)
}

/// What a wrapper opener hands back: the stream itself plus the metadata
/// stream_get_meta_data reads (stream->wrapper, stream->ops->label, mode).
pub struct Opened {
    pub data: StreamData,
    pub wrapper_type: Option<&'static str>,
    pub stream_type: &'static str,
    pub mode: ZStr,
    pub wrapper_data: Option<WrapperData>,
    /// read-ahead a wrapper left in the stream's buffer (the http response
    /// body that arrived together with the headers)
    pub rbuf: Vec<u8>,
    /// the `dechunk` read filter a chunked http response appended
    pub dechunk: Option<super::http::Dechunk>,
    /// `stream->ctx`: only transports and the http/ftp wrappers set it
    pub context: Option<Zval>,
    /// the filters a `php://filter` URL names, in attach order
    pub filters: Vec<(String, super::filters::Chain)>,
    /// memory.c:743: data:// is always TEMP_STREAM_READONLY (only "r+"
    /// clears it), and the rfc2397 ops have no write op at all, so the
    /// stream never writes however fopen was called
    pub read_only: bool,
    /// php://stdio and php://fd take neither their flags nor their mode from
    /// fopen (php_fopen_wrapper.c:394): both ops are always there
    pub ignore_mode: bool,
}

impl Opened {
    pub(crate) fn new(
        data: StreamData,
        wrapper: Option<&'static str>,
        stream_type: &'static str,
        mode: &[u8],
    ) -> Opened {
        Opened {
            data,
            wrapper_type: wrapper,
            stream_type,
            mode: ZStr::from_slice(mode),
            wrapper_data: None,
            rbuf: Vec::new(),
            dechunk: None,
            context: None,
            filters: Vec::new(),
            read_only: false,
            ignore_mode: false,
        }
    }

    /// The Stream a wrapper's Opened turns into (streams.c's stream fields).
    /// php://stdio and php://fd ignore the fopen mode (and its read/write
    /// flags): the stdio ops are always both (php_fopen_wrapper.c:394).
    fn mode_ignored(mut self) -> Opened {
        self.ignore_mode = true;
        self
    }

    pub fn into_stream(
        self,
        vm: &mut Vm,
        path: &[u8],
        readable: bool,
        writable: bool,
        fname: &str,
    ) -> Stream {
        let filters = self.filters.clone();
        let writepos = self.rbuf.len();
        // a user-space stream's ops exist whatever the fopen mode said
        // (userspace.c:286); only the wrapper's callback decides
        let user = matches!(self.data, StreamData::User(_) | StreamData::UserDir(_));
        // a read-only wrapper (data://) has no write op no matter the mode
        let writable = writable && !self.read_only;
        let (readable, writable) = (readable || self.ignore_mode, writable || self.ignore_mode);
        let mut s = Stream {
            data: self.data,
            path: ZStr::from_slice(path),
            mode: self.mode,
            readable: readable || user,
            writable: writable || user,
            eof: false,
            position: 0,
            stream_type: self.stream_type,
            wrapper_type: self.wrapper_type,
            wrapper_data: self.wrapper_data,
            rbuf: self.rbuf,
            readbuflen: 0,
            readpos: 0,
            writepos,
            pending_read: None,
            buffered: false,
            dechunk: self.dechunk,
            context: self.context,
            persistent: false,
            read_filters: Vec::new(),
            write_filters: Vec::new(),
            chunk_size: crate::resource::CHUNK_SIZE,
            temporary_path: None,
        };
        // a php://filter URL names filters to attach to the fresh stream
        attach_filters(vm, &mut s, &filters, fname);
        s
    }
}

pub(crate) enum StreamContents<B = Vec<u8>> {
    Owned(B),
    Archive(Rc<Vec<u8>>, Range<usize>),
}

impl StreamContents {
    fn into_vec(self) -> Vec<u8> {
        match self {
            Self::Owned(bytes) => bytes,
            Self::Archive(image, range) => image[range].to_vec(),
        }
    }
}

impl<B: std::ops::Deref<Target = [u8]>> AsRef<[u8]> for StreamContents<B> {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Owned(bytes) => bytes,
            Self::Archive(image, range) => &image[range.clone()],
        }
    }
}

/// `php_stream_open_wrapper_ex` as `file_get_contents` and friends use it.
pub fn open_for_read(vm: &mut Vm, path: &[u8], fname: &str) -> Option<Vec<u8>> {
    read_all(vm, path, fname, ReadPurpose::Contents).map(|(c, _)| c.into_vec())
}

/// Collect a complete stream into an explicitly owned buffer when its
/// consumer can keep that ownership. Native PHAR slices remain borrowed from
/// the archive image.
pub(crate) fn open_for_read_owned(
    vm: &mut Vm,
    path: &[u8],
    fname: &str,
) -> Option<StreamContents<ByteBuffer>> {
    read_all(vm, path, fname, ReadPurpose::Contents).map(|(contents, _)| contents)
}

/// `open_for_read` plus the opened stream's `wrapperdata`, which the HTML
/// loader sniffs for the HTTP Content-Type charset.
#[cfg(feature = "ext-libxml")]
pub(crate) fn open_for_read_meta(
    vm: &mut Vm,
    path: &[u8],
    fname: &str,
) -> Option<(Vec<u8>, Option<WrapperData>)> {
    read_all(vm, path, fname, ReadPurpose::Contents).map(|(c, w)| (c.into_vec(), w))
}

/// `sha1_file`/`md5_file` fail when the read stops before EOF (a wrapper's
/// `stream_read` returning "" with `stream_eof` false), which the copy
/// helpers below do not care about.
pub(crate) fn open_for_hash(vm: &mut Vm, path: &[u8], fname: &str) -> Option<Vec<u8>> {
    read_all(vm, path, fname, ReadPurpose::Hash).map(|(c, _)| c.into_vec())
}

/// The same open with `STREAM_OPEN_FOR_INCLUDE` set, which is what makes a
/// URL wrapper need allow_url_include (streams.c:2161).
pub(crate) fn open_for_read_include(
    vm: &mut Vm,
    path: &[u8],
    fname: &str,
) -> Option<StreamContents<ByteBuffer>> {
    read_all(vm, path, fname, ReadPurpose::Include).map(|(c, _)| c)
}

/// `php_stream_copy_to_mem(PHP_STREAM_COPY_ALL)`, including the wrapper's
/// stat call and distinguishing an empty stream from an empty PHP string.
#[cfg(feature = "ext-yaml")]
pub(super) fn yaml_read_url(vm: &mut Vm, path: &[u8], fname: &str) -> Option<Vec<u8>> {
    let (contents, _) = read_all(vm, path, fname, ReadPurpose::CopyToMemory)?;
    let bytes = contents.into_vec();
    (!bytes.is_empty()).then_some(bytes)
}

#[derive(Clone, Copy)]
enum ReadPurpose {
    Contents,
    Hash,
    Include,
    #[cfg(feature = "ext-yaml")]
    CopyToMemory,
}

fn read_all<B: ByteOutput + Default + From<Vec<u8>>>(
    vm: &mut Vm,
    path: &[u8],
    fname: &str,
    purpose: ReadPurpose,
) -> Option<(StreamContents<B>, Option<WrapperData>)> {
    let for_include = matches!(purpose, ReadPurpose::Include);
    let o = open_wrapper_ex(
        vm,
        path,
        b"rb",
        true,
        false,
        fname,
        &None,
        true,
        for_include,
    )?;
    let mut s = o.into_stream(vm, path, true, false, fname);
    if for_include && s.wrapper_type == Some("phar") {
        super::phar::stream::note_include(vm, path);
    }
    let wrapper_data = s.wrapper_data.clone();
    let has_user_filter = s
        .read_filters
        .iter()
        .any(|f| matches!(f.borrow().kind, super::filters::Kind::User { .. }));
    let user_stream = matches!(s.data, StreamData::User(_));
    if !has_user_filter && !user_stream {
        burn_stream_id(vm, &s);
    }
    // The fresh native PHAR stream has no wrapper callbacks. Read the entry
    // directly after spending its stream id, but keep filtered reads on the
    // normal path so filter callbacks and byte transformations still run.
    if let StreamData::Phar(phar) = &mut s.data
        && s.read_filters.is_empty()
        && s.dechunk.is_none()
        && s.rbuf.is_empty()
        && path_scheme(path).is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"phar"))
    {
        let contents = match phar.take_contents() {
            StreamContents::Owned(bytes) => StreamContents::Owned(B::from(bytes)),
            StreamContents::Archive(image, range) => StreamContents::Archive(image, range),
        };
        return Some((contents, wrapper_data));
    }
    if for_include && let StreamData::User(user) = &mut s.data {
        // stream_fixup() disables read buffering and probes the stream
        // size before reading an include. Userspace wrappers observe both
        // protocol calls, including through __call().
        let _ = user.set_option(vm, 2, 0, Some(8192));
        if vm.exception.is_some() {
            return None;
        }
        let _ = user.stat(vm);
        if vm.exception.is_some() {
            return None;
        }
    }
    if has_user_filter || user_stream {
        // `$this->stream` in a user filter is the real stream resource, and a
        // user wrapper's stream is a resource in EG(regular_list): wrap it for
        // the duration of the read and point the filter chain back at it.
        let Zval::Resource(resource) = make_resource(vm, ResourceKind::Stream(s)) else {
            unreachable!()
        };
        if let ResourceKind::Stream(s) = &*resource.kind.borrow() {
            for filter in s.read_filters.iter().chain(&s.write_filters) {
                filter.borrow_mut().stream = Some(Rc::downgrade(&resource));
            }
        }
        if user_stream {
            // destroy_file_handle closes this when the include finishes;
            // a read that bails leaves it for the executor's resource list
            vm.include_streams.push(resource.clone());
        }
        let out = {
            let mut s = stream_of_resource(vm, &resource)?;
            collect_stream(vm, &mut s, purpose)
        };
        // the bailout path keeps the stream open: close_rsrc_list runs
        // its stream_close at shutdown instead
        if !vm.bailout && vm.exception.is_none() {
            vm.include_streams.retain(|r| !Rc::ptr_eq(r, &resource));
            close_stream(vm, &resource, false);
        } else if vm.exception.is_some() {
            // destroy_file_handle closes the handle while the exception
            // unwinds, and the VM dispatches no user call then, so the
            // wrapper's stream_close is skipped
            vm.include_streams.retain(|r| !Rc::ptr_eq(r, &resource));
            *resource.kind.borrow_mut() = ResourceKind::Closed;
        }
        return out.map(|out| (StreamContents::Owned(out), wrapper_data));
    }
    let out = collect_stream(vm, &mut s, purpose)?;
    Some((StreamContents::Owned(out), wrapper_data))
}

fn collect_stream<B: ByteOutput + Default>(
    vm: &mut Vm,
    stream: &mut Stream,
    purpose: ReadPurpose,
) -> Option<B> {
    let mut out = B::default();
    #[cfg(feature = "ext-yaml")]
    if matches!(purpose, ReadPurpose::CopyToMemory) {
        let size = match &mut stream.data {
            StreamData::File(file) => file.metadata().ok().map(|stat| stat.len() as usize),
            StreamData::User(user) => user.stat(vm).and_then(|stat| {
                stat.iter()
                    .find(|(name, _)| name == "size")
                    .and_then(|(_, size)| usize::try_from(*size).ok())
            }),
            _ => None,
        };
        let mut capacity = size
            .unwrap_or(0)
            .saturating_add(crate::resource::CHUNK_SIZE);
        let mut used = 0;
        while vm.exception.is_none() && !vm.bailout {
            let Some(bytes) = stream.read_some(capacity - used, vm) else {
                break;
            };
            if bytes.is_empty() {
                break;
            }
            used += bytes.len();
            out.extend_from_slice(&bytes);
            if capacity - used <= crate::resource::CHUNK_SIZE / 4 {
                capacity = capacity.saturating_add(crate::resource::CHUNK_SIZE);
            }
        }
        return Some(out);
    }

    loop {
        match stream.read_exact_up_to(8192, vm) {
            Some(bytes) if bytes.is_empty() => {
                // sha1_file(): `n < 0 || !php_stream_eof(stream)`
                return (!matches!(purpose, ReadPurpose::Hash) || stream.eof(vm)).then_some(out);
            }
            Some(bytes) => out.extend_from_slice(&bytes),
            None => return None,
        }
    }
}

/// `stream_fixup` -> `php_stream_open_wrapper_ex` as the highlight and
/// strip builtins use it: same wrappers and warnings, but the message names
/// the caller. A URL wrapper needs allow_url_include (STREAM_OPEN_FOR_INCLUDE).
pub fn open_for_scanning(vm: &mut Vm, path: &[u8], fname: &str) -> Option<Vec<u8>> {
    let lower = path.to_ascii_lowercase();
    let shown = String::from_utf8_lossy(path);
    if lower.starts_with(b"data:") {
        if !ini_on(vm, "allow_url_include") {
            vm.warn(format!(
                "{fname}(): data:// wrapper is disabled in the server configuration by allow_url_include=0"
            ));
            vm.warn(format!(
                "{fname}({shown}): Failed to open stream: no suitable wrapper could be found"
            ));
            return None;
        }
        return match data_url_decode(&path[5..]) {
            // no id is spent: stream_fixup reads data:// without
            // registering a stream
            Ok(buf) => Some(buf),
            Err(msg) => {
                vm.warn(format!("{fname}({shown}): Failed to open stream: {msg}"));
                None
            }
        };
    }
    open_for_read(vm, path, fname)
}

/// Read a stream resource to EOF (`php_stream_copy_to_mem(PHP_STREAM_COPY_ALL)`),
/// or at most `limit` bytes.
pub(crate) fn read_stream(vm: &mut Vm, v: &Zval, limit: Option<usize>) -> Option<Vec<u8>> {
    let mut s = crate::resource::stream_of(vm, v)?;
    read_stream_bytes(vm, &mut s, limit)
}

pub(crate) fn read_stream_bytes(
    vm: &mut Vm,
    s: &mut Stream,
    limit: Option<usize>,
) -> Option<Vec<u8>> {
    let max = limit.unwrap_or(usize::MAX);
    let mut out = Vec::new();
    while out.len() < max {
        match s.read_exact_up_to((max - out.len()).min(8192), vm) {
            Some(b) if b.is_empty() => break,
            Some(b) => out.extend_from_slice(&b),
            None => return None,
        }
    }
    Some(out)
}

/// `php_stream_open_wrapper_ex(path, "rb", REPORT_ERRORS, NULL, context)`.
/// The Stream is handed back directly: these callers read it to the end and
/// drop it, so no resource reaches PHP -- but the id it registered is still
/// spent, as in PHP (list.c:36).
pub(crate) fn open_read(
    vm: &mut Vm,
    path: &[u8],
    fname: &str,
    ctx: &Option<Zval>,
) -> Option<Stream> {
    let o = open_wrapper_as(vm, path, b"rb", true, false, fname, ctx)?;
    let s = o.into_stream(vm, path, true, false, fname);
    burn_stream_id(vm, &s);
    Some(s)
}

/// `open_read`, but a user filter needs `$this->stream`: PHP's stream carries
/// `stream->res` from allocation, so even an internal read hands the filter a
/// live resource. The caller owns it and closes it like `php_stream_close`.
#[allow(
    clippy::large_enum_variant,
    reason = "The plain stream path owns its stream directly"
)]
pub(crate) enum OpenedRead {
    Plain(Stream),
    WithResource(std::rc::Rc<crate::resource::Resource>),
}

pub(crate) fn open_read_wrapped(
    vm: &mut Vm,
    path: &[u8],
    fname: &str,
    ctx: &Option<Zval>,
) -> Option<OpenedRead> {
    open_read_wrapped_ex(vm, path, fname, ctx, true)
}

pub(crate) fn open_read_wrapped_ex(
    vm: &mut Vm,
    path: &[u8],
    fname: &str,
    ctx: &Option<Zval>,
    report_errors: bool,
) -> Option<OpenedRead> {
    let o = open_wrapper_ex(
        vm,
        path,
        b"rb",
        true,
        false,
        fname,
        ctx,
        report_errors,
        false,
    )?;
    let s = o.into_stream(vm, path, true, false, fname);
    let user_filter = s
        .read_filters
        .iter()
        .chain(&s.write_filters)
        .any(|f| matches!(f.borrow().kind, super::filters::Kind::User { .. }));
    if !user_filter {
        burn_stream_id(vm, &s);
        return Some(OpenedRead::Plain(s));
    }
    let Zval::Resource(r) = make_resource(vm, ResourceKind::Stream(s)) else {
        unreachable!()
    };
    if let ResourceKind::Stream(s) = &*r.kind.borrow() {
        for filter in s.read_filters.iter().chain(&s.write_filters) {
            filter.borrow_mut().stream = Some(Rc::downgrade(&r));
        }
    }
    Some(OpenedRead::WithResource(r))
}

/// The same, opened for writing.
pub(crate) fn open_write(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    fname: &str,
    ctx: &Option<Zval>,
) -> Option<Stream> {
    let o = open_wrapper_as(vm, path, mode, false, true, fname, ctx)?;
    let s = o.into_stream(vm, path, false, true, fname);
    burn_stream_id(vm, &s);
    Some(s)
}

pub(crate) fn close_owned_stream(vm: &mut Vm, mut stream: Stream) {
    if let StreamData::Phar(phar) = &mut stream.data {
        phar.flush(vm);
    }
    #[cfg(all(
        not(target_os = "wasi"),
        any(feature = "ext-zstd", feature = "ext-brotli")
    ))]
    if matches!(stream.data, StreamData::Comp(_)) {
        super::compression::close_write(vm, &mut stream);
    }
}

/// Spend the ids an internal open registers and then drops: one for the
/// stream itself, and one more for the memory stream a TEMP or RFC2397 stream
/// encloses (memory.c:567).
pub(crate) fn burn_stream_id(vm: &mut Vm, s: &Stream) {
    crate::resource::burn_resource_id(vm);
    if matches!(s.stream_type, "TEMP" | "RFC2397") {
        crate::resource::burn_resource_id(vm);
    }
}

/// `php_stream_gzopen`'s inner half (zlib_fopen_wrapper.c:193): open the path
/// under the wrapper machinery with STREAM_MUST_SEEK|STREAM_WILL_CAST, cast it
/// to a descriptor and hand that to `gzdopen`.
#[cfg(feature = "ext-zlib")]
#[allow(
    clippy::too_many_arguments,
    reason = "The function mirrors the PHP stream wrapper arguments"
)]
pub(crate) fn open_gz(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
    use_include_path: bool,
    fname: &str,
    ctx: &Option<Zval>,
) -> Option<Opened> {
    // zlib_fopen_wrapper strips its own scheme before opening the inner stream
    let path = if path.starts_with(b"compress.zlib://") {
        &path[16..]
    } else if path.starts_with(b"zlib:") {
        &path[5..]
    } else {
        path
    };
    let shown = String::from_utf8_lossy(path);
    // USE_PATH: php_resolve_path tries the include_path entries, then the
    // calling script's directory (fopen_wrappers.c:508)
    let resolved = if use_include_path {
        resolve_include_path(vm, path)
    } else {
        None
    };
    let open_path = resolved.clone().unwrap_or_else(|| path.to_vec());
    // the plain-files wrapper rejects a bad mode after the include_path
    // resolution and before opening (plain_wrapper.c:1160)
    if is_plain_path(&open_path) && parse_mode(mode).is_none() {
        vm.warn(format!(
            "{fname}({shown}): Failed to open stream: `{}' is not a valid mode for fopen",
            String::from_utf8_lossy(mode)
        ));
        return None;
    }
    // REPORT_ERRORS: the inner wrapper reports its own failures
    let o = open_wrapper_as(vm, &open_path, mode, readable, writable, fname, ctx)?;
    // php_stream_alloc registers the inner stream before the gzip one, so the
    // handle's own id is the second (streams.c:335)
    vm.next_resource_id += 1;
    let mut s = o.into_stream(vm, &open_path, readable, writable, fname);
    // STREAM_MUST_SEEK: a stream without a seek op is copied into a tmpfile
    // (cast.c:373, PREFER_STDIO because of WILL_CAST). A temp stream can turn
    // its memory backing into one.
    if !is_seekable(&s) {
        match &s.data {
            StreamData::Memory { .. } => {
                let _ = s.spill_for_select();
            }
            // a network stream reads to the end into an unlinked temp file
            #[cfg(not(target_os = "wasi"))]
            StreamData::Net(_) => {
                let mut tmp = crate::resource::tempfile_in()?;
                loop {
                    let chunk = s.read_some(8192, vm)?;
                    if chunk.is_empty() {
                        break;
                    }
                    use std::io::Write;
                    if tmp.write_all(&chunk).is_err() {
                        return None;
                    }
                }
                use std::io::Seek;
                if tmp.seek(std::io::SeekFrom::Start(0)).is_err() {
                    return None;
                }
                s.data = StreamData::File(tmp);
            }
            _ => {
                vm.warn(format!(
                    "{fname}({shown}): could not make seekable - {shown}"
                ));
                return None;
            }
        }
    }
    // php_stream_cast(PHP_STREAM_AS_FD, REPORT_ERRORS)
    let Some(fd) = s.as_raw_fd() else {
        vm.warn(format!(
            "{fname}(): Cannot represent a stream of type {} as a File Descriptor",
            s.stream_type
        ));
        return None;
    };
    let gz = unsafe { z::gzdopen(libc::dup(fd), cstring(mode).as_ptr()) };
    if gz.is_null() {
        vm.warn(format!("{fname}(): gzopen failed"));
        return None;
    }
    // the context's ["zlib"]["level"] option (zlib_fopen_wrapper.c:204)
    if let Some(lvl) = ctx
        .as_ref()
        .and_then(|c| super::context::get_option_deref(c, "zlib", "level"))
    {
        let level = crate::vm::ops::to_long(&lvl.deref()) as i32;
        if unsafe { z::gzsetparams(gz, level, z::Z_DEFAULT_STRATEGY) } != z::Z_OK {
            vm.warn("failed setting compression level");
        }
    }
    let handle = super::zlib::GzHandle::new(gz, s);
    // only php_stream_gzopen through the wrapper sets stream->wrapper; gzopen()
    // calls it with a NULL wrapper, so no wrapper_type in the meta array
    let mut o = Opened::new(StreamData::Gz(Box::new(handle)), None, "ZLIB", mode);
    o.context = ctx.clone();
    let _ = writable;
    Some(o)
}

/// Whether a path reaches the plain-files wrapper (no scheme, or `file://`).
#[cfg(feature = "ext-zlib")]
fn is_plain_path(path: &[u8]) -> bool {
    if !super::fs::is_stream_path(path) {
        return true;
    }
    path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"file://")
}

#[cfg(feature = "ext-zlib")]
fn cstring(b: &[u8]) -> std::ffi::CString {
    std::ffi::CString::new(
        b.iter()
            .copied()
            .take_while(|&c| c != 0)
            .collect::<Vec<u8>>(),
    )
    .unwrap_or_default()
}

/// `php_resolve_path` (fopen_wrappers.c:508): a plain relative name is tried
/// under each include_path entry, then next to the running script.
fn resolve_include_path(vm: &mut Vm, path: &[u8]) -> Option<Vec<u8>> {
    // tsrm_realpath works on absolute names; relative ones hang off the cwd
    let realpath = |vm: &Vm, p: &[u8]| -> Option<Vec<u8>> {
        let full = if p.starts_with(b"/") {
            p.to_vec()
        } else {
            let mut f = vm.cwd.as_bytes().to_vec();
            if !f.ends_with(b"/") {
                f.push(b'/');
            }
            f.extend_from_slice(p);
            f
        };
        super::fs::tsrm_realpath(&full)
    };
    // a path with a protocol is only resolved by the plain-files wrapper
    if super::fs::is_stream_path(path) {
        let lower = path.to_ascii_lowercase();
        if lower.starts_with(b"file:///") {
            return realpath(vm, &path[7..]);
        }
        return None;
    }
    // dot-relative and absolute names go straight to realpath
    if path.starts_with(b"./")
        || path.starts_with(b"../")
        || path.starts_with(b"/")
        || path.starts_with(b".") && (path.len() == 1 || path.get(1) == Some(&b'/'))
    {
        return realpath(vm, path);
    }
    // Prefer the VM resolver: it understands `phar://` include_path entries
    // and the running phar entry directory (util.c:phar_find_in_include_path).
    if let Some(found) = vm.resolve_include_path(vm.caller_frame_idx(), path) {
        use crate::platform::OsStrExt;
        return Some(found.as_os_str().as_bytes().to_vec());
    }
    let list = vm.include_path.clone();
    if list.is_empty() {
        return realpath(vm, path);
    }
    for dir in list.as_bytes().split(|&c| c == b':') {
        // fopen_wrappers.c:583 always writes the separator, so an empty entry
        // means the filesystem root and "." means the cwd
        if super::fs::is_stream_path(dir) {
            continue;
        }
        let mut try_path = dir.to_vec();
        try_path.push(b'/');
        try_path.extend_from_slice(path);
        // the first include_path entry that exists wins, even when it is the
        // cwd entry the fallback would find too (fopen_wrappers.c:588)
        if let Some(p) = realpath(vm, &try_path) {
            return Some(p);
        }
    }
    // the calling script's directory is the last fallback
    let (file, _) = vm.executed_location();
    let abs = if file.as_bytes().starts_with(b"/") {
        file.to_vec()
    } else {
        let mut f = vm.cwd.as_bytes().to_vec();
        f.push(b'/');
        f.extend_from_slice(file.as_bytes());
        f
    };
    if let Some(i) = abs.iter().rposition(|&c| c == b'/')
        && i > 0
    {
        let mut try_path = abs[..=i].to_vec();
        try_path.extend_from_slice(path);
        // a miss leaves the name unresolved, so the caller opens it relative
        // to the cwd (fopen_wrappers.c:647)
        return realpath(vm, &try_path);
    }
    None
}

/// `php_strip_url_passwd` (fopen_wrappers.c:742): mask up to three userinfo
/// characters in the path a warning names.
#[cfg(not(target_os = "wasi"))]
pub(crate) fn strip_url_passwd(url: &str) -> String {
    let Some(i) = url.find("://") else {
        return url.to_string();
    };
    let start = i + 3;
    let b = url.as_bytes();
    let mut p = start;
    while p < b.len() {
        if b[p] == b'@' {
            let mut out = b[..p].to_vec();
            for k in 0..3 {
                if start + k < p {
                    out[start + k] = b'.';
                }
            }
            out.extend_from_slice(&b[p..]);
            return String::from_utf8_lossy(&out).into_owned();
        }
        p += 1;
    }
    url.to_string()
}

fn ini_on(vm: &Vm, name: &str) -> bool {
    vm.ini_on(name.as_bytes())
}

/// `report_errors` is `REPORT_ERRORS` in the open options: without it the
/// wrapper's logged errors stay in the list and no "Failed to open stream"
/// caption is printed (exif passes no REPORT_ERRORS).
pub(crate) fn open_wrapper_as(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
    fname: &str,
    ctx: &Option<Zval>,
) -> Option<Opened> {
    open_wrapper_ex(vm, path, mode, readable, writable, fname, ctx, true, false)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_wrapper_ex(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
    fname: &str,
    ctx: &Option<Zval>,
    report_errors: bool,
    for_include: bool,
) -> Option<Opened> {
    open_wrapper_with_options(
        vm,
        path,
        mode,
        readable,
        writable,
        fname,
        ctx,
        report_errors,
        for_include,
        false,
    )
}

#[cfg(feature = "ext-yaml")]
pub(super) fn yaml_open_file(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    fname: &str,
) -> Option<std::fs::File> {
    let read = mode == b"rb";
    let opened =
        open_wrapper_with_options(vm, path, mode, read, !read, fname, &None, true, false, true)?;
    let StreamData::File(file) = opened.data else {
        return None;
    };
    crate::resource::burn_resource_id(vm);
    Some(file)
}

#[allow(clippy::too_many_arguments)]
fn open_wrapper_with_options(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
    fname: &str,
    ctx: &Option<Zval>,
    report_errors: bool,
    for_include: bool,
    ignore_url: bool,
) -> Option<Opened> {
    // streams.c:2247: an empty path is a ValueError, before any wrapper runs
    if path.is_empty() {
        vm.throw_error("ValueError", "Path must not be empty");
        return None;
    }
    let lower = path.to_ascii_lowercase();
    let shown = String::from_utf8_lossy(path);
    let log = |vm: &mut Vm, msg: String| {
        if report_errors {
            vm.warn(msg);
        }
    };
    // IGNORE_URL selects the plain files wrapper before scheme dispatch.
    let scheme = path_scheme(path);
    let registered = !ignore_url
        && scheme.is_none_or(|scheme| {
            vm.ext
                .wrappers
                .iter()
                .any(|wrapper| wrapper.as_bytes().eq_ignore_ascii_case(scheme))
                && user_wrapper_entry(vm, scheme).is_none()
        });
    if registered && lower.starts_with(b"php://") {
        return open_php(
            vm,
            path,
            &lower[6..],
            &path[6..],
            mode,
            fname,
            ctx,
            readable,
            writable,
        );
    }
    // streams.c:2026 also recognises "data:" with no slashes
    if registered && wrapper_available(vm, "data") && lower.starts_with(b"data:") {
        return match open_data(vm, path, mode) {
            // the rfc2397 op set has no write op (memory.c:602) and the data
            // is TEMP_STREAM_READONLY unless the mode is "r+": streams.c:1338
            // reports "Stream is not writable" on the first write
            Ok(mut o) => {
                if !(mode.contains(&b'r') && mode.contains(&b'+')) {
                    o.read_only = true;
                }
                Some(o)
            }
            Err(msg) => {
                // php_stream_wrapper_log_error -> wrapper error list -> caption
                log(
                    vm,
                    format!("{fname}({shown}): Failed to open stream: {msg}"),
                );
                None
            }
        };
    }
    // streams.c:2119: a URL wrapper needs allow_url_fopen (or, for an include,
    // allow_url_include)
    #[cfg(not(target_os = "wasi"))]
    if registered && (lower.starts_with(b"http://") || lower.starts_with(b"https://")) && readable {
        if vm.sandbox.is_some() {
            let host = crate::sandbox::extract_url_host(path);
            if !crate::sandbox::check_net(vm, &host) {
                return None;
            }
        }
        if !vm.ini_on(b"allow_url_fopen") {
            log(
                vm,
                format!(
                    "{fname}(): {}:// wrapper is disabled in the server configuration by allow_url_fopen=0",
                    if lower.starts_with(b"https://") {
                        "https"
                    } else {
                        "http"
                    }
                ),
            );
            log(
                vm,
                format!(
                    "{fname}({shown}): Failed to open stream: no suitable wrapper could be found"
                ),
            );
            return None;
        }
        return match super::http::open_http(vm, path, mode, ctx, fname) {
            Ok(o) => Some(o),
            Err(errors) => {
                // php_stream_display_wrapper_errors reports nothing once the
                // wrapper threw (streams.c:179): the exception is the result
                if vm.exception.is_some() {
                    return None;
                }
                // join the logged errors, or "operation failed" when the
                // wrapper logged none
                let msg = if errors.is_empty() {
                    "operation failed".to_string()
                } else {
                    errors.join("\n")
                };
                log(
                    vm,
                    format!(
                        "{fname}({}): Failed to open stream: {msg}",
                        strip_url_passwd(&shown)
                    ),
                );
                None
            }
        };
    }
    // the ftp:// and ftps:// wrappers (ext/standard/ftp_fopen_wrapper.c);
    // they read only, so the write modes carry no branch
    #[cfg(not(target_os = "wasi"))]
    if registered && (lower.starts_with(b"ftp://") || lower.starts_with(b"ftps://")) {
        if readable && !vm.ini_on(b"allow_url_fopen") {
            log(
                vm,
                format!(
                    "{fname}(): {}:// wrapper is disabled in the server configuration by allow_url_fopen=0",
                    String::from_utf8_lossy(
                        &lower[..lower.iter().position(|&c| c == b':').unwrap_or(0)]
                    )
                ),
            );
            log(
                vm,
                format!(
                    "{fname}({shown}): Failed to open stream: no suitable wrapper could be found"
                ),
            );
            return None;
        }
        return match super::ftp_wrapper::open(vm, path, mode, ctx) {
            Ok(o) => Some(o),
            Err(errors) => {
                let msg = if errors.is_empty() {
                    "operation failed".to_string()
                } else {
                    errors.join("\n")
                };
                log(
                    vm,
                    format!(
                        "{fname}({}): Failed to open stream: {msg}",
                        strip_url_passwd(&shown)
                    ),
                );
                None
            }
        };
    }
    // the compress.bzip2 wrapper (bz2.c:281, php_stream_bzip2_wrapper)
    #[cfg(feature = "ext-bz2")]
    if registered && lower.starts_with(b"compress.bzip2://") {
        // The wrapper opener runs without REPORT_ERRORS and returns NULL on
        // failure without logging, so the display layer reports "operation failed".
        let opened = (!super::bz2::bz2_mode_rejected(mode))
            .then(|| {
                super::bz2::bz_open(
                    vm,
                    path,
                    mode,
                    mode.first() == Some(&b'r'),
                    mode.first() == Some(&b'w'),
                    fname,
                    ctx,
                    false,
                )
            })
            .flatten();
        if let Some(mut o) = opened {
            o.wrapper_type = Some("BZip2");
            return Some(o);
        }
        if report_errors {
            vm.warn(format!(
                "{fname}({shown}): Failed to open stream: operation failed"
            ));
        }
        return None;
    }
    // the compress.zlib wrapper (zlib_fopen_wrapper.c:281)
    #[cfg(feature = "ext-zlib")]
    if registered && lower.starts_with(b"compress.zlib://") {
        let Some((r, w, _)) = parse_mode(mode) else {
            // the wrapper logs "operation failed" and fopen reports that
            log(
                vm,
                format!("{fname}({shown}): Failed to open stream: operation failed"),
            );
            return None;
        };
        return open_gz(vm, path, mode, r, w, false, fname, ctx).map(|mut o| {
            o.wrapper_type = Some("ZLIB");
            o
        });
    }
    #[cfg(all(not(target_os = "wasi"), feature = "ext-zstd"))]
    if registered && lower.starts_with(b"compress.zstd://") {
        return super::compression::open_wrapper(
            vm, "zstd", path, mode, readable, writable, fname, ctx,
        );
    }
    #[cfg(all(not(target_os = "wasi"), feature = "ext-brotli"))]
    if registered && lower.starts_with(b"compress.brotli://") {
        return super::compression::open_wrapper(
            vm, "brotli", path, mode, readable, writable, fname, ctx,
        );
    }
    // Embedded `.prx` read-only virtual bundle wrapper (active only when a bundle is mounted)
    if !ignore_url
        && lower.starts_with(b"prx://")
        && let Some(bundle) = vm.prx_bundle.clone()
    {
        if writable {
            log(
                vm,
                format!("{fname}({shown}): Failed to open stream: prx:// bundle is read-only"),
            );
            return None;
        }
        let Some(bytes) = bundle.lookup_asset(path) else {
            log(
                vm,
                format!("{fname}({shown}): Failed to open stream: No such file or directory"),
            );
            return None;
        };
        let mut opened = Opened::new(
            StreamData::Memory {
                buf: bytes.to_vec(),
                pos: 0,
                smax: usize::MAX,
                spill: None,
            },
            Some("PRX"),
            "MEMORY",
            mode,
        );
        opened.read_only = true;
        return Some(opened);
    }
    // the phar wrapper (ext/phar/stream.c)
    if registered && lower.starts_with(b"phar://") {
        return super::phar::stream::open_ex(
            vm,
            path,
            mode,
            readable,
            writable,
            fname,
            ctx.as_ref(),
            for_include,
        );
    }
    // the zip wrapper (zip_stream.c:php_stream_zip_opener): no '#' means the
    // wrapper logs nothing and the caller reports "operation failed"
    #[cfg(feature = "ext-zip")]
    if registered && lower.starts_with(b"zip://") {
        return super::zip::open_zip_url(vm, path, mode, ctx).or_else(|| {
            if vm.exception.is_none() {
                vm.warn(format!(
                    "{fname}({shown}): Failed to open stream: operation failed"
                ));
            }
            None
        });
    }
    let file_path = if !ignore_url && lower.starts_with(b"file://") {
        // streams.c:2043, 2108: an unregistered (or disabled) file wrapper
        if !super::fs::wrapper_known(vm, path) {
            log(
                vm,
                format!(
                    "{fname}(): Unable to find the wrapper \"file\" - did you forget to enable it when you configured PHP?"
                ),
            );
            log(
                vm,
                format!("{fname}(): file:// wrapper is disabled in the server configuration"),
            );
            log(
                vm,
                format!(
                    "{fname}({shown}): Failed to open stream: no suitable wrapper could be found"
                ),
            );
            return None;
        }
        // file:// requires an absolute path; the wrapper rejects the rest
        // (plain_wrapper.c:php_plain_files_url_opener).
        let rest = &path[7..];
        if !rest.starts_with(b"/") {
            log(
                vm,
                format!("{fname}(): Remote host file access not supported, {shown}"),
            );
            log(
                vm,
                format!(
                    "{fname}({shown}): Failed to open stream: no suitable wrapper could be found"
                ),
            );
            return None;
        }
        Some(rest)
    } else {
        None
    };
    if !ignore_url
        && file_path.is_none()
        && let Some(scheme) = scheme
    {
        // stream_wrapper_register()'s class: userspace.c:user_wrapper_opener.
        // A URL wrapper is gated like http/ftp: allow_url_fopen, and
        // allow_url_include when an include opens it (streams.c:2161)
        if let Some((_, class, is_url)) = user_wrapper_entry(vm, scheme) {
            if is_url && readable {
                let bad = if !vm.ini_on(b"allow_url_fopen") {
                    Some("allow_url_fopen")
                } else if (for_include || vm.ext.in_user_include)
                    && !ini_on(vm, "allow_url_include")
                {
                    Some("allow_url_include")
                } else {
                    None
                };
                if let Some(opt) = bad {
                    log(
                        vm,
                        format!(
                            "{fname}(): {}:// wrapper is disabled in the server configuration by {opt}=0",
                            String::from_utf8_lossy(scheme)
                        ),
                    );
                    log(
                        vm,
                        format!(
                            "{fname}({shown}): Failed to open stream: no suitable wrapper could be found"
                        ),
                    );
                    return None;
                }
            }
            return open_user(
                vm,
                path,
                mode,
                &class,
                readable,
                writable,
                fname,
                ctx,
                for_include,
            );
        }
    }
    if !ignore_url && file_path.is_none() && lower.windows(3).any(|w| w == b"://") {
        // streams.c:2043: warns, then falls through to the plain files
        // wrapper, which expands the whole URL against the cwd (bug76857)
        super::fs::warn_unknown_wrapper(vm, fname, path);
    }
    // `php_stream_locate_url_wrapper` hands the opener the path as written
    // (only a file:// prefix is stripped), and that is what the basedir
    // warning quotes (fopen_wrappers.c:331)
    let given = file_path.unwrap_or(path);
    if vm.sandbox.is_some() && !crate::sandbox::check_fs(vm, given, writable) {
        return None;
    }
    // php_plain_files_stream_opener checks open_basedir before opening and
    // leaves errno at EPERM (plain_wrapper.c:1265, fopen_wrappers.c:338)
    if super::fs::check_open_basedir(vm, given) {
        log(
            vm,
            format!("{fname}({shown}): Failed to open stream: Operation not permitted"),
        );
        return None;
    }
    let flags = match parse_mode(mode) {
        Some((_, _, flags)) => flags,
        None if file_path.is_some() => return None,
        None => 0,
    };
    // Let the kernel resolve ordinary absolute read paths in one operation.
    // Dot components, restricted paths and failed opens still need PHP's
    // virtual cwd expansion and its error handling.
    let direct = if mode == b"rb"
        && given.starts_with(b"/")
        && given.len() < crate::platform::PATH_MAX as usize - 1
        && vm.open_basedir_expanded.is_none()
        && vm
            .ini
            .get(b"open_basedir".as_slice())
            .is_none_or(|value| value.is_empty())
        && !given.split(|&b| b == b'/').any(|c| c == b"." || c == b"..")
    {
        open_flags(given, flags).ok()
    } else {
        None
    };
    let opened = match direct {
        Some(file) => Ok(file),
        None => {
            // PHP collapses `a/../` lexically even when `a` is missing.
            let plain = super::fs::unknown_wrapper_path(vm, given);
            let plain = super::fs::expand_filepath(vm, &plain, None).unwrap_or(plain);
            open_flags(&plain, flags)
        }
    };
    match opened {
        Ok(f) => {
            // plain_wrapper.c:415: mtime/ctime may have changed
            vm.ext.stat_cache.clear();
            Some(Opened::new(
                StreamData::File(f),
                Some("plainfile"),
                "STDIO",
                mode,
            ))
        }
        Err(e) => {
            let text = if given.len() >= crate::platform::PATH_MAX as usize - 1 {
                // virtual_file_ex rejects MAXPATHLEN-1 with EINVAL (virtual_cwd.c:1018);
                // shorter over-long paths reach open(2) and report its errno
                os_error_text(libc::EINVAL)
            } else {
                e.raw_os_error().map(os_error_text).unwrap_or(e.to_string())
            };
            log(
                vm,
                format!("{fname}({shown}): Failed to open stream: {text}"),
            );
            None
        }
    }
}

/// `user_wrapper_opener` (userspace.c:258): instantiate the wrapper class, run
/// its `stream_open`, and hand back a stream whose every op calls back into it.
#[allow(clippy::too_many_arguments)]
fn open_user(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    class: &ZStr,
    readable: bool,
    writable: bool,
    fname: &str,
    ctx: &Option<Zval>,
    for_include: bool,
) -> Option<Opened> {
    let shown = String::from_utf8_lossy(path);
    let Some(mut us) = super::userstream::new_wrapper(vm, class, ctx) else {
        // an interface/trait/abstract wrapper, or the constructor threw
        if vm.exception.is_none() {
            vm.warn(format!(
                "{fname}({shown}): Failed to open stream: operation failed"
            ));
        }
        return None;
    };
    // userspace.c:307: a local wrapper opened by an include sets
    // PG(in_user_include) while stream_open runs, so a URL it opens inside is
    // held to the allow_url_include rule too
    let is_url =
        user_wrapper_entry(vm, path_scheme(path).unwrap_or(b"")).is_some_and(|(_, _, u)| u);
    let saved = vm.ext.in_user_include;
    if !is_url && for_include && !ini_on(vm, "allow_url_include") {
        vm.ext.in_user_include = true;
    }
    let opened = super::userstream::stream_open(&mut us, vm, path, mode, 0);
    vm.ext.in_user_include = saved;
    match opened {
        Ok(()) => {}
        Err(why) => {
            if vm.exception.is_none() {
                let msg = if why.is_empty() {
                    "operation failed".to_string()
                } else {
                    format!(
                        "\"{class}::stream_open\" {why}",
                        class = class.to_string_lossy()
                    )
                };
                vm.warn(format!("{fname}({shown}): Failed to open stream: {msg}"));
            }
            return None;
        }
    }
    let mut o = Opened::new(
        StreamData::User(Box::new(us)),
        Some("user-space"),
        "user-space",
        mode,
    );
    o.context = ctx.clone();
    let _ = readable;
    let _ = writable;
    Some(o)
}

/// `user_wrapper_opendir` (userspace.c:383): the wrapper's `dir_opendir`, with
/// the stream that opendir() then lists through.
pub fn open_user_dir(vm: &mut Vm, path: &[u8], class: &ZStr, fname: &str) -> Zval {
    let shown = String::from_utf8_lossy(path);
    // php_stream_context_get_default: no context argument still hands the
    // wrapper the default one (php_stream_context.h:32)
    let ctx = Some(super::context::default_context(vm));
    let Some(mut us) = super::userstream::new_wrapper(vm, class, &ctx) else {
        if vm.exception.is_none() {
            vm.warn(format!(
                "{fname}({shown}): Failed to open directory: operation failed"
            ));
        }
        return Zval::Bool(false);
    };
    match super::userstream::dir_opendir(&mut us, vm, path, 0) {
        Ok(()) => {}
        Err(why) => {
            if vm.exception.is_none() {
                let msg = if why.is_empty() {
                    "operation failed".to_string()
                } else {
                    format!(
                        "\"{class}::dir_opendir\" {why}",
                        class = class.to_string_lossy()
                    )
                };
                vm.warn(format!("{fname}({shown}): Failed to open directory: {msg}"));
            }
            return Zval::Bool(false);
        }
    }
    let o = Opened::new(
        StreamData::UserDir(Box::new(us)),
        Some("user-space"),
        "user-space-dir",
        b"r",
    );
    let stream = o.into_stream(vm, path, true, false, fname);
    let z = make_resource(vm, ResourceKind::Stream(stream));
    attach_user_res(&z);
    z
}

/// userspace.c:569: the user stream keeps its resource so a wrapper method
/// that closes it can be refused (PHP_STREAM_FLAG_NO_FCLOSE).
fn attach_user_res(z: &Zval) {
    let Zval::Resource(r) = z else { return };
    if let ResourceKind::Stream(s) = &mut *r.kind.borrow_mut()
        && let StreamData::User(us) = &mut s.data
    {
        us.res = std::rc::Rc::downgrade(r);
    }
}

/// The scheme a path names, with its length, or None when the path is not a
/// URL. Mirrors the scan at streams.c:2022: alnum/`+`/`-`/`.` then `://`.
pub(crate) fn path_scheme(path: &[u8]) -> Option<&[u8]> {
    let n = path
        .iter()
        .position(|&b| !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')))?;
    (n > 1 && path[n..].starts_with(b"://")).then(|| &path[..n])
}

/// A registered user wrapper's class for `path`. `php_stream_locate_url_wrapper`
/// looks the scheme up verbatim, then lowercased (streams.c:2035), so a
/// `stream_wrapper_register("SPLtest", ...)` is found only by that exact case.
pub fn user_wrapper_class(vm: &Vm, path: &[u8]) -> Option<ZStr> {
    user_wrapper_for(vm, path_scheme(path)?)
}

/// The class registered for `scheme`, exact match first, then lowercased.
pub(crate) fn user_wrapper_for(vm: &Vm, scheme: &[u8]) -> Option<ZStr> {
    user_wrapper_entry(vm, scheme).map(|(_, c, _)| c)
}

/// The whole registration for `scheme`: protocol, class and `is_url`.
pub(crate) fn user_wrapper_entry(vm: &Vm, scheme: &[u8]) -> Option<(ZStr, ZStr, bool)> {
    let lower = scheme.to_ascii_lowercase();
    vm.ext
        .user_wrappers
        .iter()
        .find(|(p, _, _)| p.as_bytes() == scheme)
        .or_else(|| {
            vm.ext
                .user_wrappers
                .iter()
                .find(|(p, _, _)| p.as_bytes() == lower.as_slice())
        })
        .cloned()
}

/// `php_stream_url_wrap_rfc2397` (memory.c:612): decode the payload and keep
/// the parsed metadata for stream_get_meta_data's `wrapper_data`.
fn open_data(vm: &mut Vm, path: &[u8], mode: &[u8]) -> Result<Opened, String> {
    let _ = vm;
    let rest = path[5..].strip_prefix(b"//").unwrap_or(&path[5..]);
    let Some(comma) = rest.iter().position(|&b| b == b',') else {
        return Err("rfc2397: no comma in URL".into());
    };
    let mut meta: Vec<(ZStr, Zval)> = Vec::new();
    if comma > 0 {
        // meta info: mediatype, then ';'-separated parameters, then ;base64
        let head = &rest[..comma];
        let semi = head.iter().position(|&b| b == b';');
        let sep = head.iter().position(|&b| b == b'/');
        if semi.is_none() && sep.is_none() {
            return Err("rfc2397: illegal media type".into());
        }
        let mut pos = 0;
        match (semi, sep) {
            (None, _) => {
                meta.push((ZStr::from("mediatype"), Zval::Str(ZStr::from_slice(head))));
                pos = head.len();
            }
            (Some(s), Some(sl)) if sl < s => {
                meta.push((
                    ZStr::from("mediatype"),
                    Zval::Str(ZStr::from_slice(&head[..s])),
                ));
                pos = s;
            }
            (Some(s), _) if s != 0 || head != b";base64" => {
                return Err("rfc2397: illegal media type".into());
            }
            _ => {}
        }
        let mut base64 = false;
        while pos < head.len() && head[pos] == b';' {
            let p = &head[pos + 1..];
            let semi = p.iter().position(|&b| b == b';');
            let eq = p.iter().position(|&b| b == b'=');
            match eq {
                Some(e) if semi.is_none() || semi.unwrap() > e => {
                    let vlen = semi.map(|s| s - e - 1).unwrap_or(p.len() - e - 1);
                    // memory.c:693: a second "mediatype" parameter is dropped
                    if &p[..e] != b"mediatype" {
                        meta.push((
                            ZStr::from_slice(&p[..e]),
                            Zval::Str(ZStr::from_slice(&p[e + 1..e + 1 + vlen])),
                        ));
                    }
                    pos += e + 1 + vlen + 1;
                }
                _ => {
                    if p != b"base64" {
                        return Err("rfc2397: illegal parameter".into());
                    }
                    base64 = true;
                    pos += 7;
                    break;
                }
            }
        }
        if pos != head.len() {
            return Err("rfc2397: illegal URL".into());
        }
        meta.push((ZStr::from("base64"), Zval::Bool(base64)));
        let data = &rest[comma + 1..];
        let buf = if base64 {
            data_url_decode(&[b";base64,".as_slice(), data].concat())
                .map_err(|_| "rfc2397: unable to decode".to_string())?
        } else {
            data_url_decode(&[b",".as_slice(), data].concat())?
        };
        let mut o = Opened::new(
            StreamData::Memory {
                buf,
                pos: 0,
                smax: usize::MAX,
                spill: None,
            },
            Some("RFC2397"),
            "RFC2397",
            mode,
        );
        o.wrapper_data = Some(std::rc::Rc::new(meta));
        return Ok(o);
    }
    meta.push((ZStr::from("base64"), Zval::Bool(false)));
    let buf = data_url_decode(&rest[comma..])?;
    let mut o = Opened::new(
        StreamData::Memory {
            buf,
            pos: 0,
            smax: usize::MAX,
            spill: None,
        },
        Some("RFC2397"),
        "RFC2397",
        mode,
    );
    o.wrapper_data = Some(std::rc::Rc::new(meta));
    Ok(o)
}

/// `_php_stream_mode_to_str` (memory.c:283): the memory/temp streams keep a
/// normalized mode, not the caller's.
fn memory_mode(mode: &[u8]) -> &'static [u8] {
    if mode.contains(&b'a') {
        b"a+b"
    } else if mode.iter().any(|c| b"w+".contains(c)) {
        b"w+b"
    } else {
        b"rb"
    }
}

/// php:// sub-wrappers (ext/standard/php_fopen_wrapper.c:158).
/// `lower`/`orig` are the URL part after `php://` (lowercased / original).
#[allow(
    clippy::too_many_arguments,
    reason = "The function mirrors the PHP stream wrapper arguments"
)]
fn open_php(
    vm: &mut Vm,
    path: &[u8],
    lower: &[u8],
    orig: &[u8],
    mode: &[u8],
    fname: &str,
    ctx: &Option<Zval>,
    readable: bool,
    writable: bool,
) -> Option<Opened> {
    let shown = String::from_utf8_lossy(path);
    let fail = |vm: &mut Vm, msg: &str| {
        // wrapper log error + the generic caption (streams.c:2367)
        vm.warn(format!("{fname}(): {msg}"));
        vm.warn(format!(
            "{fname}({shown}): Failed to open stream: operation failed"
        ));
    };
    if lower.starts_with(b"temp") {
        // default spill threshold is 2MB (php_memory_streams.h:22)
        let mut smax = 2 * 1024 * 1024usize;
        if lower.starts_with(b"temp/maxmemory:") {
            smax = match strtol(&orig[b"temp/maxmemory:".len()..]) {
                Some(n) if n >= 0 => n as usize,
                Some(_) => {
                    vm.arg_value_error(2, "must be greater than or equal to 0");
                    return None;
                }
                None => 0,
            };
        }
        return Some(Opened::new(
            StreamData::Memory {
                buf: Vec::new(),
                pos: 0,
                smax,
                spill: None,
            },
            Some("PHP"),
            "TEMP",
            memory_mode(mode),
        ));
    }
    if lower == b"memory" {
        return Some(Opened::new(
            StreamData::Memory {
                buf: Vec::new(),
                pos: 0,
                smax: usize::MAX,
                spill: None,
            },
            Some("PHP"),
            "MEMORY",
            memory_mode(mode),
        ));
    }
    match lower {
        // php://output is the "Output" op set (php_fopen_wrapper.c:214): it
        // can only write, and reading it just sets eof
        b"output" => {
            return Some(Opened::new(
                StreamData::Output,
                Some("PHP"),
                "Output",
                b"wb",
            ));
        }
        // php://stdin/stdout/stderr and php://fd/N are the plain STDIO ops:
        // their write is write(2) on the fd, and php_stream_write only gates
        // on `ops->write == NULL` -- not on the fopen mode string
        // (php_fopen_wrapper.c:408 php_stream_fopen_from_fd)
        #[cfg(target_os = "wasi")]
        b"stdin" | b"fd/0" | b"stdout" | b"fd/1" | b"stderr" | b"fd/2" => {
            let data = match lower {
                b"stderr" | b"fd/2" => StreamData::Stderr,
                b"stdout" | b"fd/1" => StreamData::Stdout,
                _ => StreamData::Stdin,
            };
            return Some(Opened::new(data, Some("PHP"), "STDIO", mode).mode_ignored());
        }
        #[cfg(not(target_os = "wasi"))]
        b"stdin" | b"fd/0" | b"stdout" | b"fd/1" | b"stderr" | b"fd/2" => {
            // Under FPM the child's stdout/stderr are the pipes its master
            // reads and decorates (`fpm_stdio_child_use_pipes`), so the
            // FpmPipe-backed Stdout/Stderr streams carry the bytes there; a
            // real `dup(2)` would bypass the pipe decorator entirely.
            if vm.fpm_pipe.is_some() {
                let data = match lower {
                    b"stderr" | b"fd/2" => StreamData::Stderr,
                    b"stdout" | b"fd/1" => StreamData::Stdout,
                    _ => StreamData::File(unsafe {
                        use std::os::fd::FromRawFd;
                        std::fs::File::from_raw_fd(libc::dup(0))
                    }),
                };
                return Some(Opened::new(data, Some("PHP"), "STDIO", mode).mode_ignored());
            }
            // php_cli.c:534-536 opened the STDIN/STDOUT/STDERR constants on
            // the real descriptors at startup, so every later php://std* (and
            // php://fd/0..2) is "fd = dup(fd)" (php_fopen_wrapper.c:245-288).
            // Closing the constant then leaves this handle working (gh8827).
            let fd = match lower {
                b"stderr" | b"fd/2" => 2,
                b"stdout" | b"fd/1" => 1,
                _ => 0,
            };
            let dup = unsafe { libc::dup(fd) };
            if dup < 0 {
                vm.warn(format!(
                    "{fname}({shown}): Failed to open stream: operation failed"
                ));
                return None;
            }
            // php_fopen_wrapper.c: a socket fd becomes a socket stream, so a
            // listener dup'd onto stdin can still stream_socket_accept.
            match crate::net::adopt_listening_socket(dup) {
                Ok(sock) => {
                    let label = sock.label();
                    return Some(
                        Opened::new(
                            StreamData::Net(crate::net::NetSocket::new(sock)),
                            Some("PHP"),
                            label,
                            b"r+",
                        )
                        .mode_ignored(),
                    );
                }
                Err(dup) if dup >= 0 => {
                    use std::os::fd::FromRawFd;
                    // SAFETY: dup is a fresh descriptor we now own
                    return Some(
                        Opened::new(
                            StreamData::File(unsafe { std::fs::File::from_raw_fd(dup) }),
                            Some("PHP"),
                            "STDIO",
                            mode,
                        )
                        .mode_ignored(),
                    );
                }
                Err(_) => {
                    vm.warn(format!(
                        "{fname}({shown}): Failed to open stream: operation failed"
                    ));
                    return None;
                }
            }
        }
        // php://input is its own "Input" op set over a temp stream; the
        // cli-server SAPI seeds it with the request body
        b"input" => {
            // A worker creates its request body lazily on the first open.
            #[cfg(feature = "ext-parallel")]
            if let Some(opened) = &mut vm.parallel_input_opened
                && !std::mem::replace(opened, true)
            {
                vm.next_resource_id += 2;
            }
            let buf = vm
                .server_request
                .as_ref()
                .map(|r| r.body.clone())
                .unwrap_or_default();
            return Some(Opened::new(
                StreamData::Memory {
                    buf,
                    pos: 0,
                    smax: 2 * 1024 * 1024,
                    spill: None,
                },
                Some("PHP"),
                "Input",
                b"rb",
            ));
        }
        // php://memory/temp in "r" mode still expose a write op; memory.c:50
        // rejects the write itself, which streams.c:1339 never sees
        _ => {}
    }
    #[cfg(not(target_os = "wasi"))]
    if lower.starts_with(b"fd/") {
        let rest = &orig[3..];
        // STRTOL(start, &end, 10) with *end == '\0': the number has to
        // span the whole rest
        let Some(n) = std::str::from_utf8(rest)
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
        else {
            vm.warn(format!(
                "{fname}({shown}): Failed to open stream: php://fd/ stream must be specified in the form php://fd/<orig fd>"
            ));
            return None;
        };
        let dtablesize = unsafe { libc::getdtablesize() };
        if n < 0 || n >= dtablesize as i64 {
            vm.warn(format!(
                "{fname}({shown}): Failed to open stream: The file descriptors must be non-negative numbers smaller than {dtablesize}"
            ));
            return None;
        }
        let fd = unsafe { libc::dup(n as libc::c_int) };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            vm.warn(format!(
                "{fname}({shown}): Failed to open stream: Error duping file descriptor {n}; possibly it doesn't exist: [{}]: {}",
                err.raw_os_error().unwrap_or(0),
                os_error_text(err.raw_os_error().unwrap_or(0))
            ));
            return None;
        }
        use std::os::fd::FromRawFd;
        // SAFETY: fd is a fresh dup() we now own.
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        #[cfg(feature = "ext-parallel")]
        if let Some(family) = crate::net::listener_family(&file) {
            let socket = match crate::net::adopt_listener(file, family) {
                Ok(socket) => socket,
                Err(error) => {
                    vm.warn(format!("{fname}({shown}): Failed to open stream: {error}"));
                    return None;
                }
            };
            let label = socket.label();
            return Some(
                Opened::new(
                    StreamData::Net(crate::net::NetSocket::new(socket)),
                    Some("PHP"),
                    label,
                    mode,
                )
                .mode_ignored(),
            );
        }
        return Some(
            Opened::new(StreamData::File(file), Some("PHP"), "STDIO", mode).mode_ignored(),
        );
    }
    if lower.starts_with(b"filter/") {
        return open_php_filter(
            vm,
            &orig[b"filter/".len()..],
            mode,
            fname,
            ctx,
            readable,
            writable,
        );
    }
    fail(vm, "Invalid php:// URL specified");
    None
}

/// The `php://filter/.../resource=...` branch (php_fopen_wrapper.c:330): the
/// resource is opened with the same mode and context first, then each
/// `read=`/`write=`/bare segment names filters to append.
fn open_php_filter(
    vm: &mut Vm,
    spec: &[u8],
    mode: &[u8],
    fname: &str,
    ctx: &Option<Zval>,
    readable: bool,
    writable: bool,
) -> Option<Opened> {
    // the C code strdup's from the '/' of "filter/" on, so the resource marker
    // is found as "/resource=" and the segment list is what precedes it
    let full = [b"/".as_slice(), spec].concat();
    let spec = &full[..];
    let Some(at) = find(spec, b"/resource=") else {
        vm.throw_error("Error", "No URL resource specified");
        return None;
    };
    let resource = &spec[at + b"/resource=".len()..];
    let resolved;
    let open_target = if matches!(
        fname,
        "include" | "include_once" | "require" | "require_once"
    ) && !resource.starts_with(b"/")
        && find(resource, b"://").is_none()
        && let Some(fi) = vm.frames.len().checked_sub(1)
        && let Some(p) = vm.resolve_include_path(fi, resource)
    {
        resolved = p;
        resolved.as_os_str().as_encoded_bytes()
    } else {
        resource
    };
    let mut o = open_wrapper_as(vm, open_target, mode, readable, writable, fname, ctx)?;
    // streams.c:2304: the outer open overwrites stream->wrapper with the php://
    // wrapper, so stream_get_meta_data reports wrapper_type "PHP"
    o.wrapper_type = Some("PHP");
    // a bare segment goes to the chains the mode selects (php_fopen_wrapper.c:334)
    let chain_r = mode.contains(&b'r') || mode.contains(&b'+');
    let chain_w = mode.contains(&b'w') || mode.contains(&b'+') || mode.contains(&b'a');
    // the marker's '/' is NUL'd, so the segments end there -- unless it is the
    // very first byte, and then the tokenizer runs to the end of the string
    let segs = if at == 0 { &spec[1..] } else { &spec[1..at] };
    for seg in segs.split(|&b| b == b'/').filter(|s| !s.is_empty()) {
        let (read_chain, write_chain, list) =
            if seg.len() >= 5 && seg[..5].eq_ignore_ascii_case(b"read=") {
                (true, false, &seg[5..])
            } else if seg.len() >= 6 && seg[..6].eq_ignore_ascii_case(b"write=") {
                (false, true, &seg[6..])
            } else {
                (chain_r, chain_w, seg)
            };
        for name in list.split(|&b| b == b'|') {
            let name = String::from_utf8_lossy(&super::string::url_decode(name, true)).into_owned();
            if read_chain {
                o.filters.push((name.clone(), super::filters::Chain::Read));
            }
            if write_chain {
                o.filters.push((name, super::filters::Chain::Write));
            }
        }
    }
    if vm.exception.is_some() {
        return None;
    }
    Some(o)
}

/// Byte search, like `strstr`.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// `STRTOL`-style decimal parse (leading whitespace, optional sign);
/// junk after digits is ignored like strtol.
fn strtol(s: &[u8]) -> Option<i64> {
    let s = s
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|i| &s[i..])
        .unwrap_or(s);
    let (neg, s) = match s.first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let digits: &[u8] = &s[..s.iter().take_while(|b| b.is_ascii_digit()).count()];
    if digits.is_empty() {
        return Some(0);
    }
    let n: i64 = std::str::from_utf8(digits).ok()?.parse().ok()?;
    Some(if neg { -n } else { n })
}

pub(crate) fn fread(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let len = crate::vm::ops::to_long(&arg(args, 1));
    if len <= 0 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Bool(false);
    }
    // php_stream_read_to_str fallocs the whole requested length up front
    // (streams.c:840), but only the huge mapping path checks the limit: a
    // large run's own allocation reports its page run later.
    if len as usize > 2 * 1024 * 1024 - 4096 && crate::mem::demand_raw(len as usize + 32) {
        return Zval::Bool(false);
    }
    // `fread` never checks the mode itself: an unreadable stream fails inside
    // the read op, which logs the 8192-byte chunk it asked for
    // (plain_wrapper.c:475) and returns -1.
    match s.read_some(len as usize, vm) {
        Some(b) => Zval::Str(ZStr::new(b)),
        None => Zval::Bool(false),
    }
}

pub(crate) fn fgetc(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    match s.read_some(1, vm) {
        Some(b) if b.is_empty() => Zval::Bool(false),
        Some(b) => Zval::Str(ZStr::new(b)),
        None => Zval::Bool(false),
    }
}

pub(crate) fn fgets(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    // no length means grow mode (file.c:877): read to EOL with no cap;
    // $length defaults to null, so a filled default must read as "no cap"
    let len = if has_arg(args, 1) && !arg(args, 1).is_null() {
        let l = crate::vm::ops::to_long(&arg(args, 1));
        if l <= 0 {
            vm.arg_value_error(2, "must be greater than 0");
            return Zval::Bool(false);
        }
        l as usize
    } else {
        usize::MAX
    };
    match s.get_line(len, vm) {
        Some(b) => Zval::Str(ZStr::new(b)),
        None => Zval::Bool(false),
    }
}

/// `stream_get_line` (streamsfuncs.c:1324): up to `$length` bytes, stopping
/// before `$ending` (which is consumed but not returned).
fn stream_get_line(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let mut maxlen = crate::vm::ops::to_long(&arg(args, 1));
    if maxlen < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Bool(false);
    }
    // 0 means PHP_SOCK_CHUNK_SIZE
    if maxlen == 0 {
        maxlen = 8192;
    }
    let delim = if has_arg(args, 2) {
        vm.zval_to_bytes_silent(&arg(args, 2))
    } else {
        Vec::new()
    };
    match s.get_record(maxlen as usize, &delim, vm) {
        Some(b) => Zval::Str(ZStr::new(b)),
        None => Zval::Bool(false),
    }
}

/// `php_stream_write` (streams.c:1330) on an already-open stream: the
/// not-writable notices and the op's own result.
pub(crate) fn write_stream(vm: &mut Vm, s: &mut Stream, data: &[u8], fname: &str) -> Option<usize> {
    if !s.writable {
        // a mode that never opened the fd for writing fails at the write op
        // with EBADF (plain_wrapper.c:397). The memory/temp and Input ops
        // return -1 silently (memory.c:50, php_fopen_wrapper.c:70); only
        // RFC2397 has no write op at all, which streams.c:1340 notices. The
        // Input op returns -1 silently (php_fopen_wrapper.c:70).
        if s.stream_type == "RFC2397" {
            // _php_stream_write: the rfc2397 op set has no write op at all
            vm.notice(format!("{fname}(): Stream is not writable"));
        } else if s.stream_type == "ZLIB" {
            // gzwrite on a read-only gzFile takes no bytes and leaves no errno
            // (gzwrite.c returns 0), so the write op reports nothing
            return Some(0);
        } else if s.stream_type == "BZip2" {
            // php_bz2iop_write runs BZ2_bzwrite even on a read handle: the
            // SEQUENCE_ERROR it sets in the bzFile is what bzerror reports,
            // and the write op itself reports nothing
            #[cfg(feature = "ext-bz2")]
            if let StreamData::Bz(b) = &mut s.data {
                let _ = b.write(data);
            }
            return None;
        } else if !matches!(
            s.stream_type,
            "Input" | "MEMORY" | "TEMP" | "dir" | "phar_dir"
        ) {
            // plain/phar dirstream write ops return -1 with no notice (027.phpt).
            vm.notice(format!(
                "{fname}(): Write of {} bytes failed with errno=9 Bad file descriptor",
                data.len()
            ));
        }
        return None;
    }
    if matches!(s.data, StreamData::Stdout) && s.write_filters.is_empty() {
        // php://stdout and the STDOUT constant write to fd 1. Under FPM that
        // fd is the master's pipe (fpm_stdio_child_use_pipes), not the
        // FastCGI response. They bypass every ob_start() level.
        if let Some(pipe) = &vm.fpm_pipe {
            super::errfuncs::fpm_pipe_stdout(pipe, data);
            return Some(data.len());
        }
        vm.sapi_write_unbuffered(data);
        return Some(data.len());
    }
    s.write(data, vm)
}

/// Shared body of `fwrite()`/`fprintf()`.
pub(crate) fn stream_write(vm: &mut Vm, v: &Zval, data: &[u8], n: usize, fname: &str) -> Zval {
    let Some(mut s) = stream_of(vm, v) else {
        return Zval::Bool(false);
    };
    match write_stream(vm, &mut s, &data[..n], fname) {
        Some(k) => Zval::Long(k as i64),
        None => Zval::Bool(false),
    }
}

#[cfg(all(target_os = "linux", feature = "ext-ev"))]
pub(crate) enum FileCopy {
    Complete(i64),
    Buffered(i64),
    Failed,
}

#[cfg(all(target_os = "linux", feature = "ext-ev"))]
pub(crate) enum FileCopyTarget<'a> {
    Local(&'a mut Stream),
    Resource(&'a crate::resource::Resource),
}

#[cfg(all(target_os = "linux", feature = "ext-ev"))]
impl FileCopyTarget<'_> {
    fn with_stream<T>(&mut self, operation: impl FnOnce(&mut Stream) -> T) -> Option<T> {
        match self {
            Self::Local(stream) => Some(operation(stream)),
            Self::Resource(resource) => {
                let mut stream = resource.borrow_stream()?;
                Some(operation(&mut stream))
            }
        }
    }
}

#[cfg(all(target_os = "linux", feature = "ext-ev"))]
fn stdio_fd_for_copy(vm: &mut Vm, stream: &mut Stream) -> Option<i32> {
    if stream.is_select_only() {
        return None;
    }
    stream.synchronize_stdio_cast(vm);
    if !stream.read_filters.is_empty() || !stream.write_filters.is_empty() {
        return None;
    }
    stream.as_raw_fd()
}

/// Linux's stdio copy path attempts real descriptor casts before buffering.
#[cfg(all(target_os = "linux", feature = "ext-ev"))]
pub(crate) fn copy_ev_file_range(
    vm: &mut Vm,
    source: &crate::resource::Resource,
    mut destination: FileCopyTarget<'_>,
    max_len: i64,
) -> FileCopy {
    if max_len == 0 {
        return FileCopy::Complete(0);
    }
    let Some((src_is_ev, src_is_stdio, src_is_buffered)) = source.borrow_stream().map(|s| {
        (
            s.is_ev_descriptor(),
            s.stream_type == "STDIO",
            s.unread_bytes() != 0,
        )
    }) else {
        return FileCopy::Failed;
    };
    let Some((dst_is_ev, dst_is_stdio)) =
        destination.with_stream(|s| (s.is_ev_descriptor(), s.stream_type == "STDIO"))
    else {
        return FileCopy::Failed;
    };
    if !(src_is_ev || dst_is_ev) || !src_is_stdio || !dst_is_stdio || src_is_buffered {
        return FileCopy::Buffered(0);
    }
    // A descriptor cast can run user filters while it flushes. Leave each
    // endpoint accessible while the other one runs its callbacks.
    let Some(src_fd) = source
        .borrow_stream()
        .and_then(|mut s| stdio_fd_for_copy(vm, &mut s))
    else {
        return FileCopy::Buffered(0);
    };
    let Some(Some(dst_fd)) = destination.with_stream(|s| {
        let fd = stdio_fd_for_copy(vm, s)?;
        (!s.mode.as_bytes().starts_with(b"a")).then_some(fd)
    }) else {
        return FileCopy::Buffered(0);
    };

    let limit = usize::try_from(max_len)
        .unwrap_or(usize::MAX)
        .min(isize::MAX as usize);
    // SAFETY: the endpoints are live resources or local streams. Null offset
    // pointers tell the kernel to use and advance their current offsets.
    let count = unsafe {
        libc::copy_file_range(
            src_fd,
            std::ptr::null_mut(),
            dst_fd,
            std::ptr::null_mut(),
            limit,
            0,
        )
    } as i64;
    if count > 0 {
        let Some(mut stream) = source.borrow_stream() else {
            return FileCopy::Failed;
        };
        stream.position = stream.position.saturating_add(count);
        drop(stream);
        if destination
            .with_stream(|s| s.position = s.position.saturating_add(count))
            .is_none()
        {
            return FileCopy::Failed;
        }
        if count == max_len || source.borrow_stream().is_some_and(|mut s| s.eof(vm)) {
            FileCopy::Complete(count)
        } else {
            FileCopy::Buffered(count)
        }
    } else if count == 0 {
        FileCopy::Complete(0)
    } else {
        match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::EINVAL | libc::EXDEV | libc::ENOSYS | libc::EIO) => FileCopy::Buffered(0),
            _ => FileCopy::Failed,
        }
    }
}

fn fprintf(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let f = match arg(args, 1) {
        Zval::Str(s) => s.clone(),
        _ => ZStr::empty(),
    };
    match super::string::php_sprintf(vm, &f, &args.slice(2..), 2) {
        // formatted_print.c:883 ignores the write result and returns the
        // formatted length
        Some(o) => {
            let n = o.len();
            stream_write(vm, &v, &o, n, "fprintf");
            Zval::Long(n as i64)
        }
        None => Zval::Null,
    }
}

fn vfprintf(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let f = match arg(args, 1) {
        Zval::Str(s) => s.clone(),
        _ => ZStr::empty(),
    };
    let a: ArgumentValues = match arg(args, 2) {
        Zval::Arr(a) => a.map_entries_owned(|_, value| value.clone()),
        _ => ArgumentValues::default(),
    };
    match super::string::php_sprintf(vm, &f, &CallArgs::from(a), -1) {
        Some(o) => {
            let n = o.len();
            stream_write(vm, &v, &o, n, "vfprintf");
            Zval::Long(n as i64)
        }
        None => Zval::Null,
    }
}

pub(crate) fn fwrite(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    // $length defaults to null (= whole data); Z_PARAM_LONG_OR_NULL (file.c:984)
    let n = if has_arg(args, 2) && !arg(args, 2).is_null() {
        let l = crate::vm::ops::to_long(&arg(args, 2));
        if l < 0 {
            0
        } else {
            (l as usize).min(data.len())
        }
    } else {
        data.len()
    };
    if n == 0 {
        return Zval::Long(0); // file.c:995 returns before touching the stream
    }
    stream_write(vm, &v, &data, n, "fwrite")
}

pub(crate) fn feof(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    // inside a filter callback the stream is borrowed by the running read
    if let Zval::Resource(r) = &v
        && r.kind.try_borrow().is_err()
    {
        if let Some(mut stream) = r.borrow_stream() {
            return Zval::Bool(stream.eof(vm));
        }
        return Zval::Bool(r.nested_eof.get());
    }
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    Zval::Bool(s.eof(vm))
}

pub(crate) fn fclose(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    // PHP_Z_PARAM_STREAM: anything that is not a resource fails ZPP itself
    // with the generic message; a wrong resource is "not an open stream"
    let Zval::Resource(r) = &v else {
        let m = format!("must be of type resource, {} given", v.value_name());
        vm.arg_type_error(1, &m);
        return Zval::Bool(false);
    };
    // userspace.c:569: a wrapper method that closes its own stream only warns;
    // SPL objects set the same flag to keep the stream they own. Checked
    // first: the stream is borrowed by the call that is running.
    if r.no_fclose.get() {
        vm.warn("fclose(): cannot close the provided stream, as it must not be manually closed");
        return Zval::Bool(false);
    }
    let is_stream = match r.kind.try_borrow() {
        Ok(k) => matches!(*k, ResourceKind::Stream(_)),
        Err(_) => true,
    };
    if !is_stream {
        vm.arg_type_error(1, "must be an open stream resource");
        return Zval::Bool(false);
    }
    // the stream is busy in a callback that does not set NO_FCLOSE
    // (stream_flush, stream_close): the C code frees it under us, so close
    // once the op returns (see fflush)
    if r.kind.try_borrow().is_err() {
        r.pending_close.set(true);
        return Zval::Bool(true);
    }
    close_stream(vm, r, false);
    Zval::Bool(true)
}

pub(crate) fn flush_stream_on_close(
    vm: &mut Vm,
    r: &std::rc::Rc<crate::resource::Resource>,
    from_list: bool,
) {
    // streams.c:469: a stream with a write chain is flushed with FLUSH_CLOSE
    // first, so a filter's tail (and a callback's closing flush) reaches it
    let need_flush = match &*r.kind.borrow() {
        // WAS_WRITTEN: a written zlib handle is flushed with Z_SYNC_FLUSH
        ResourceKind::Stream(s) => {
            #[cfg(not(feature = "ext-zlib"))]
            let written = false;
            #[cfg(feature = "ext-zlib")]
            let written = matches!(&s.data, StreamData::Gz(g) if g.written);
            !s.write_filters.is_empty() || written
        }
        _ => return,
    };
    // the resource-list destructor frees an already detached resource, so its
    // callbacks see `$this->stream === null` (list.c:66)
    if need_flush && from_list {
        set_stream_gone(r);
    }
    if need_flush {
        let filters = match &*r.kind.borrow() {
            ResourceKind::Stream(s) => s.write_filters.clone(),
            _ => return,
        };
        let _guard = super::filters::lock_chain(&filters);
        let out =
            super::filters::flush_chain(vm, &filters, super::filters::PSFS_FLAG_FLUSH_CLOSE, false);
        if let Some(out) = out
            && let Some(mut s) = crate::resource::stream_of_resource(vm, r)
        {
            s.absorb_flush(super::filters::Chain::Write, &out, vm);
        }
        if let Some(mut s) = crate::resource::stream_of_resource(vm, r) {
            match &mut s.data {
                StreamData::User(us) => {
                    us.flush(vm);
                }
                // _php_stream_flush calls ops->flush even with no chain
                #[cfg(feature = "ext-zlib")]
                StreamData::Gz(g) if g.written => {
                    g.flush();
                }
                _ => {}
            }
        }
    }
}

/// The free half of `fclose`. `from_list` is the resource-list destructor,
/// where `resource_dtor` already set `res->type = -1` (list.c:66),
/// so a filter callback of the closing flush sees `$this->stream === null`.
pub(crate) fn close_stream(
    vm: &mut Vm,
    r: &std::rc::Rc<crate::resource::Resource>,
    from_list: bool,
) {
    flush_stream_on_close(vm, r, from_list);
    // a user-space stream runs the wrapper's stream_close first
    // (userspace.c:694); dropping the File closes the fd
    let mut kind = r.kind.borrow_mut();
    if let ResourceKind::Stream(s) = &mut *kind {
        // php://stdin|stdout|stderr and php://fd/0|1|2 are the process's own
        // descriptors: fclose() really closes them (gh8827). The resource-list
        // destructor does not: the CLI marks them PHP_STREAM_FLAG_NO_RSCR_DTOR_CLOSE
        // so extensions can still write during module shutdown (php_cli.c:542).
        #[cfg(not(target_os = "wasi"))]
        if !from_list {
            match s.data {
                StreamData::Stdin => {
                    unsafe { libc::close(0) };
                }
                StreamData::Stdout => {
                    unsafe { libc::close(1) };
                }
                StreamData::Stderr => {
                    unsafe { libc::close(2) };
                }
                _ => {}
            }
        }
        // the chains' user filters die with the stream (filter.c:369)
        let read = std::mem::take(&mut s.read_filters);
        let write = std::mem::take(&mut s.write_filters);
        for f in read.iter().chain(write.iter()) {
            f.borrow_mut().stream_gone.set(true);
        }
        for f in read.iter().chain(write.iter()) {
            // streams.c:511: the filter resources the stream owns close with
            // it, so stream_filter_remove() reports an invalid resource then
            if let Some(res) = f.borrow().res.as_ref().and_then(|w| w.upgrade()) {
                *res.kind.borrow_mut() = ResourceKind::Closed;
            }
        }
        super::filters::close_chain(vm, &write);
        super::filters::close_chain(vm, &read);
        match &mut s.data {
            // xp_ssl.c's close op sends close_notify on an active session
            #[cfg(not(target_os = "wasi"))]
            StreamData::Net(n) => n.close_tls(),
            StreamData::Phar(phar) => phar.flush(vm),
            #[cfg(all(
                not(target_os = "wasi"),
                any(feature = "ext-zstd", feature = "ext-brotli")
            ))]
            StreamData::Comp(_) => {
                super::compression::close_write(vm, s);
            }
            StreamData::User(us) => us.close(vm),
            // userspace.c:691: a dir stream closes with dir_closedir
            StreamData::UserDir(us) => us.closedir(vm),
            #[cfg(feature = "ext-zip")]
            StreamData::Zip(zip) => zip.close(vm),
            // php_bz2iop_close frees the inner stream the handle was opened
            // on (bz2.c:117); the Drop on BzHandle does the bookkeeping
            #[cfg(feature = "ext-bz2")]
            StreamData::Bz(b) => {
                let inner = b.inner.take();
                drop(kind);
                if let Some(inner) = inner {
                    close_stream(vm, &inner, false);
                }
                // re-borrow to set Closed below
                kind = r.kind.borrow_mut();
            }
            _ => {}
        }
    }
    *kind = ResourceKind::Closed;
}

/// Mark a stream's filters as detached from their resource.
fn set_stream_gone(r: &std::rc::Rc<crate::resource::Resource>) {
    if let ResourceKind::Stream(s) = &*r.kind.borrow() {
        for f in s.read_filters.iter().chain(s.write_filters.iter()) {
            f.borrow_mut().stream_gone.set(true);
        }
    }
}

pub(crate) fn ftell(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    if let Some(pos) = super::fs::dir_stream_tell(&v) {
        return Zval::Long(pos);
    }
    if let Zval::Resource(resource) = &v
        && let Some(position) = resource.filter_callback_position()
    {
        return if position < 0 {
            Zval::Bool(false)
        } else {
            Zval::Long(position)
        };
    }
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    match s.tell() {
        Some(p) => Zval::Long(p as i64),
        None => Zval::Bool(false),
    }
}

pub(crate) fn fseek(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let offset = crate::vm::ops::to_long(&arg(args, 1));
    let whence = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    if let Some((ok, _)) = super::fs::dir_stream_seek(&v, offset, whence) {
        return Zval::Long(if ok { 0 } else { -1 });
    }
    if super::fs::dir_stream_rewind(&v) {
        return Zval::Long(0);
    }
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Long(-1);
    };
    let warn_on_failed_seek = !plain_stdio_seek(&s) && no_seek(&s);
    let result = s.seek_with_status(offset, whence, vm);
    drop(s);
    if result.is_none() || (result == Some(false) && warn_on_failed_seek) {
        vm.warn("fseek(): Stream does not support seeking");
    }
    Zval::Long(if result == Some(true) { 0 } else { -1 })
}

/// Plain descriptor streams that can carry `PHP_STREAM_FLAG_NO_SEEK`.
pub(crate) fn plain_stdio_seek(s: &Stream) -> bool {
    #[cfg(all(unix, feature = "ext-ev"))]
    if matches!(s.data, StreamData::EvFd { .. }) {
        return true;
    }
    s.stream_type == "STDIO" && s.wrapper_type == Some("PHP")
}

/// Streams whose ops either lack seek or carry PHP_STREAM_FLAG_NO_SEEK: the
/// socket/BZip2/zip ops (xp_socket.c, bz2.c) and php://stdout/stderr on a pipe
/// (plain_wrapper.c:310).
pub(crate) fn no_seek(s: &crate::resource::Stream) -> bool {
    let pipe = |fd: i32| unsafe { libc::lseek(fd, 0, libc::SEEK_CUR) } < 0;
    if s.stream_type == "STDIO" && s.wrapper_type == Some("PHP") {
        // php://stdin|stdout|stderr and php://fd/N (dup'd from the stdio
        // fds): detect_is_seekable marks a FIFO/chardev non-seekable
        return match s.as_raw_fd() {
            Some(fd) => !fd_is_seekable(fd),
            None => true,
        };
    }
    match s.data {
        #[cfg(all(unix, feature = "ext-ev"))]
        StreamData::EvFd { seekable, .. } => !seekable,
        #[cfg(not(target_os = "wasi"))]
        StreamData::Net(_) => true,
        #[cfg(feature = "ext-bz2")]
        StreamData::Bz(_) => true,
        #[cfg(all(
            not(target_os = "wasi"),
            any(feature = "ext-zstd", feature = "ext-brotli")
        ))]
        StreamData::Comp(_) => true,
        #[cfg(feature = "ext-zip")]
        StreamData::Zip(_) => true,
        StreamData::Stdout => pipe(libc::STDOUT_FILENO),
        StreamData::Stderr => pipe(libc::STDERR_FILENO),
        _ => false,
    }
}

pub(crate) fn rewind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    if super::fs::dir_stream_rewind(&v) {
        return Zval::Bool(true);
    }
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let warn_on_failed_seek = !plain_stdio_seek(&s) && no_seek(&s);
    let result = s.seek_with_status(0, 0, vm);
    drop(s);
    if result.is_none() || (result == Some(false) && warn_on_failed_seek) {
        vm.warn("rewind(): Stream does not support seeking");
    }
    Zval::Bool(result == Some(true))
}

pub(crate) fn fflush(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let ok = s.flush(vm);
    drop(s);
    if let Zval::Resource(r) = &v
        && r.pending_close.replace(false)
    {
        close_stream(vm, r, false);
    }
    Zval::Bool(ok)
}

fn ftruncate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let size = crate::vm::ops::to_long(&arg(args, 1));
    if size < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Bool(false);
    }
    if let StreamData::User(us) = &mut s.data {
        // userspace.c:943: the support test is just whether stream_truncate
        // exists, so a missing method gets ftruncate's own warning
        if !us.has_method("stream_truncate") {
            drop(s);
            vm.warn("ftruncate(): Can't truncate this stream!");
            return Zval::Bool(false);
        }
        return Zval::Bool(us.set_truncation(vm, size));
    }
    // only the plain and userspace wrappers implement TRUNCATE_API
    if s.data.is_network() || s.data.is_gzip() || s.data.is_bzip2() {
        drop(s);
        vm.warn("ftruncate(): Can't truncate this stream!");
        return Zval::Bool(false);
    }
    // memory.c:256: a growing php://temp is one fallible string_frealloc
    // of the whole new string, checked before Rust's Vec tries to allocate it.
    if matches!(s.data, StreamData::Memory { spill: None, .. })
        && crate::mem::demand((size as usize).saturating_add(32))
    {
        return Zval::Bool(false);
    }
    Zval::Bool(s.truncate(size as u64))
}

fn select_cast_fd(vm: &mut Vm, mut stream: StreamBorrow<'_>) -> Option<i32> {
    if !stream.read_filters.is_empty() || !stream.write_filters.is_empty() {
        drop(stream);
        vm.warn("stream_select(): Cannot cast a filtered stream on this system");
        return None;
    }
    let label = stream.stream_type;
    let fd = match &mut stream.data {
        // A user-space stream casts through its own stream_cast.
        StreamData::User(us) => us.cast(vm, 3),
        _ => stream.descriptor_for_cast(vm, true, true),
    };
    drop(stream);
    if fd.is_none() {
        vm.warn(format!(
            "stream_select(): Cannot represent a stream of type {label} as a select()able descriptor"
        ));
    }
    fd
}

/// `stream_array_to_fd_set` (streamsfuncs.c:601): the fds of one array plus
/// whether it contributed any.  A non-stream entry throws a TypeError and is
/// skipped, like `php_stream_from_zval_no_verify`.
fn select_fds(vm: &mut Vm, v: &Zval) -> (Vec<i32>, bool) {
    let Zval::Arr(a) = v.deref() else {
        return (Vec::new(), false);
    };
    let mut fds = Vec::new();
    for e in a.values() {
        let e = e.deref();
        let Zval::Resource(r) = &e else {
            vm.throw_error(
                "TypeError",
                "stream_select(): supplied argument is not a valid stream resource",
            );
            continue;
        };
        let Some(stream) = r.borrow_stream() else {
            vm.throw_error(
                "TypeError",
                "stream_select(): supplied resource is not a valid stream resource",
            );
            continue;
        };
        if let Some(fd) = select_cast_fd(vm, stream)
            && fd >= 0
        {
            fds.push(fd);
        }
    }
    let any = !fds.is_empty();
    (fds, any)
}

/// Rebuild a by-ref array from the fds that selected, keeping each entry's
/// key and value (`stream_array_from_fd_set`, streamsfuncs.c:636).
fn select_ready(vm: &mut Vm, v: &Zval, ready: &[i32]) {
    let Zval::Ref(r) = v else { return };
    let mut out = ZArray::new();
    let Zval::Arr(a) = r.get().deref() else {
        return;
    };
    for (k, e) in a.iter() {
        let val = e.deref();
        let Zval::Resource(res) = &val else { continue };
        let fd = res
            .borrow_stream()
            .and_then(|stream| select_cast_fd(vm, stream));
        if fd.is_some_and(|fd| ready.contains(&fd)) {
            out.set(k.clone(), val);
        }
    }
    r.set(Zval::arr(out));
}

/// `stream_array_emulate_read_fd_set` (streamsfuncs.c:682): a stream with
/// data already in its read buffer counts as ready without a syscall.
fn select_emulated(v: &Zval) -> Vec<(Key, Zval)> {
    let Zval::Arr(a) = v.deref() else {
        return Vec::new();
    };
    a.iter()
        .filter(|(_, e)| match e.deref() {
            Zval::Resource(r) => r.borrow_stream().is_some_and(|s| s.unread_bytes() > 0),
            _ => false,
        })
        .map(|(k, e)| (k.clone(), e.deref()))
        .collect()
}

/// `stream_select` (streamsfuncs.c:730).
fn stream_select(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the three arrays are by-ref: keep the Zval::Ref itself so the rewrite
    // lands in the caller's variable
    let raw = |i: usize| args.get(i).as_deref().cloned().unwrap_or(Zval::Null);
    let rv = raw(0);
    let wv = raw(1);
    let ev = raw(2);
    let secs = arg(args, 3);
    let usecs = arg(args, 4);
    let sec_null = !matches!(secs, Zval::Long(_));
    let usec_null = !has_arg(args, 4) || !matches!(usecs, Zval::Long(_));

    let mut sets = 0;
    let mut r = Vec::new();
    let mut w = Vec::new();
    let mut e = Vec::new();
    for (v, out) in [(&rv, &mut r), (&wv, &mut w), (&ev, &mut e)] {
        if matches!(v, Zval::Null) {
            continue;
        }
        let (fds, any) = select_fds(vm, v);
        if any {
            sets += 1;
        }
        *out = fds;
    }
    if sets == 0 {
        // value_error does not check EG(exception), so a TypeError from a
        // bad entry survives as this ValueError's previous
        vm.value_error("No stream arrays were passed");
        return Zval::Bool(false);
    }
    let max_fd = r.iter().chain(&w).chain(&e).copied().max().unwrap_or(0);
    if max_fd >= libc::FD_SETSIZE as i32 {
        vm.warn(format!(
            "stream_select(): You MUST recompile PHP with a larger value of FD_SETSIZE.\n\
             It is set to {}, but you have descriptors numbered at least as high as {max_fd}.\n \
             --enable-fd-setsize={} is recommended, but you may want to set it\n\
             to equal the maximum number of open files supported by your system,\n\
             in order to avoid seeing this error again at a later date.",
            libc::FD_SETSIZE,
            (max_fd + 1024) & !1023
        ));
        return Zval::Bool(false);
    }
    // argument_value_error returns early while a TypeError from a bad
    // entry is pending; the select still runs and rewrites the arrays, only
    // its return value is dropped
    let pending = vm.exception.is_some();
    if sec_null && !usec_null && crate::vm::ops::to_long(&usecs) != 0 {
        if !pending {
            vm.arg_value_error(5, "must be null when argument #4 ($seconds) is null");
        }
        return Zval::Bool(false);
    }
    let mut tv: Option<libc::timeval> = None;
    if !sec_null {
        let sec = crate::vm::ops::to_long(&secs);
        let usec = if usec_null {
            0
        } else {
            crate::vm::ops::to_long(&usecs)
        };
        if sec < 0 {
            if !pending {
                vm.arg_value_error(4, "must be greater than or equal to 0");
            }
            return Zval::Bool(false);
        }
        if usec < 0 {
            if !pending {
                vm.arg_value_error(5, "must be greater than or equal to 0");
            }
            return Zval::Bool(false);
        }
        tv = Some(libc::timeval {
            tv_sec: (sec + usec / 1_000_000) as libc::time_t,
            tv_usec: (usec % 1_000_000) as libc::suseconds_t,
        });
    }

    // buffered data short-circuits the syscall: only the readable set is
    // rewritten and the write/except arrays become empty (streamsfuncs.c:808)
    if !matches!(rv, Zval::Null) {
        let ready = select_emulated(&rv);
        if !ready.is_empty() {
            if let Zval::Ref(r) = &rv {
                let mut a = ZArray::new();
                for (k, v) in &ready {
                    a.set(k.clone(), v.clone());
                }
                r.set(Zval::arr(a));
            }
            for v in [&wv, &ev] {
                if let Zval::Ref(r) = v {
                    r.set(Zval::new_arr());
                }
            }
            return Zval::Long(ready.len() as i64);
        }
    }

    let (n, rfds, wfds, efds) = match select_syscall(&r, &w, &e, tv) {
        Ok(x) => x,
        Err(code) => {
            vm.warn(format!(
                "stream_select(): Unable to select [{code}]: {} (max_fd={max_fd})",
                os_error_text(code)
            ));
            return Zval::Bool(false);
        }
    };
    select_ready(vm, &rv, &rfds);
    select_ready(vm, &wv, &wfds);
    select_ready(vm, &ev, &efds);
    Zval::Long(n)
}

type ReadyDescriptors = (i64, Vec<i32>, Vec<i32>, Vec<i32>);

/// `select(2)` over the three fd lists: the ready count and the fds that came
/// back set.  A `None` timeout waits forever (PHP's `$seconds = null`).
fn select_syscall(
    r: &[i32],
    w: &[i32],
    e: &[i32],
    tv: Option<libc::timeval>,
) -> Result<ReadyDescriptors, i32> {
    let max = r.iter().chain(w).chain(e).copied().max().unwrap_or(0);
    let mut rfds: libc::fd_set = unsafe { std::mem::zeroed() };
    let mut wfds: libc::fd_set = unsafe { std::mem::zeroed() };
    let mut efds: libc::fd_set = unsafe { std::mem::zeroed() };
    unsafe {
        libc::FD_ZERO(&mut rfds);
        libc::FD_ZERO(&mut wfds);
        libc::FD_ZERO(&mut efds);
        for fd in r {
            libc::FD_SET(*fd, &mut rfds);
        }
        for fd in w {
            libc::FD_SET(*fd, &mut wfds);
        }
        for fd in e {
            libc::FD_SET(*fd, &mut efds);
        }
    }
    let mut timeout = tv;
    let n = unsafe {
        libc::select(
            max + 1,
            if r.is_empty() {
                std::ptr::null_mut()
            } else {
                &mut rfds
            },
            if w.is_empty() {
                std::ptr::null_mut()
            } else {
                &mut wfds
            },
            if e.is_empty() {
                std::ptr::null_mut()
            } else {
                &mut efds
            },
            match &mut timeout {
                Some(t) => t,
                None => std::ptr::null_mut(),
            },
        )
    };
    if n < 0 {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0));
    }
    let set = |fds: &libc::fd_set, list: &[i32]| -> Vec<i32> {
        list.iter()
            .copied()
            .filter(|fd| unsafe { libc::FD_ISSET(*fd, fds) })
            .collect()
    };
    Ok((n as i64, set(&rfds, r), set(&wfds, w), set(&efds, e)))
}

/// `stream_get_meta_data` (streamsfuncs.c:514): the ops' meta array (only
/// TEMP streams have one), then wrapper_data, wrapper/stream type, mode,
/// unread_bytes, seekable and the original path.
fn stream_get_meta_data(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(s) = stream_of(vm, &v) else {
        return Zval::Null;
    };
    #[cfg(all(unix, feature = "ext-ev"))]
    if let StreamData::EvFd { fd, seekable, .. } = &s.data {
        return ev_descriptor_metadata(fd, *seekable, s.eof, s.unread_bytes());
    }
    let mut a = ZArray::new();
    // the 3 defaults appear only when the ops' set_option does not implement
    // META_DATA_API: MEMORY, Input and Output. TEMP and RFC2397 answer OK
    // (memory.c:526), so they start straight from their meta array.
    let ssl_meta: Option<ZArray> = None;
    #[cfg(feature = "native-openssl")]
    let mut ssl_meta = ssl_meta;
    #[cfg(not(target_os = "wasi"))]
    if let StreamData::Net(n) = &s.data {
        // xp_socket.c's META_DATA_API says the 3 defaults are present, and the
        // ssl ops' own META_DATA_API adds the capture/crypto entries first.
        a.set(Key::from("timed_out"), Zval::Bool(n.timed_out));
        a.set(Key::from("blocked"), Zval::Bool(n.blocked));
        a.set(Key::from("eof"), Zval::Bool(s.eof));
        #[cfg(feature = "native-openssl")]
        if let crate::net::Sock::Tls(t) = &n.sock {
            let mut m = ZArray::new();
            #[cfg(feature = "ext-openssl")]
            if let Some(pem) = &n.peer_cert
                && let Some(c) = crate::builtins::openssl::cert_object_in(vm, pem)
            {
                m.set(Key::from("peer_certificate"), c);
            }
            #[cfg(feature = "ext-openssl")]
            if let Some(chain) = &n.peer_chain {
                let mut arr = ZArray::new();
                for pem in chain {
                    if let Some(c) = crate::builtins::openssl::cert_object_in(vm, pem) {
                        arr.push(c);
                    }
                }
                m.set(Key::from("peer_certificate_chain"), Zval::arr(arr));
            }
            let mut crypto = ZArray::new();
            for (k, v) in t.crypto_meta() {
                crypto.set(Key::from(k), v);
            }
            m.set(Key::from("crypto"), Zval::arr(crypto));
            ssl_meta = Some(m);
        }
    } else if !matches!(s.stream_type, "TEMP" | "RFC2397") {
        // plain_wrapper.c:1034 reads O_NONBLOCK off the descriptor
        let blocked = !matches!(s.as_raw_fd(), Some(fd) if unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_NONBLOCK != 0);
        a.set(Key::from("timed_out"), Zval::Bool(false));
        a.set(Key::from("blocked"), Zval::Bool(blocked));
        a.set(Key::from("eof"), Zval::Bool(s.eof));
    }
    if let Some(wd) = &s.wrapper_data {
        for (k, val) in wd.iter() {
            a.set(Key::from_zstr(k), val.clone());
        }
    }
    if let Some(m) = ssl_meta {
        for (k, val) in m.iter() {
            a.set(k.clone(), val.clone());
        }
    }
    // userspace.c:360: a user wrapper's stream carries the wrapper object
    if let StreamData::User(us) | StreamData::UserDir(us) = &s.data
        && let Some(o) = us.obj.borrow().clone()
    {
        a.set(Key::from("wrapper_data"), Zval::Obj(o));
    }
    if let Some(w) = s.wrapper_type {
        a.set(Key::from("wrapper_type"), Zval::Str(ZStr::from(w)));
    }
    a.set(
        Key::from("stream_type"),
        Zval::Str(ZStr::from(s.stream_type)),
    );
    a.set(Key::from("mode"), Zval::Str(s.mode.clone()));
    a.set(Key::from("unread_bytes"), Zval::Long(s.unread_bytes()));
    a.set(Key::from("seekable"), Zval::Bool(is_seekable(&s)));
    if !s.path.is_empty() {
        a.set(Key::from("uri"), Zval::Str(s.path.clone()));
    }
    Zval::arr(a)
}

#[cfg(all(unix, feature = "ext-ev"))]
fn ev_descriptor_metadata(
    fd: &super::ev::fd::WatcherFd,
    seekable: bool,
    eof: bool,
    unread_bytes: i64,
) -> Zval {
    use super::ev::fd::WatcherFd;

    Zval::arr(ZArray::from_entries(vec![
        (Key::from("timed_out"), Zval::Bool(false)),
        (Key::from("blocked"), Zval::Bool(fd.blocked())),
        (Key::from("eof"), Zval::Bool(eof)),
        (
            Key::from("stream_type"),
            Zval::Str(ZStr::from(WatcherFd::STREAM_TYPE)),
        ),
        (
            Key::from("mode"),
            Zval::Str(ZStr::from_slice(WatcherFd::STREAM_MODE)),
        ),
        (Key::from("unread_bytes"), Zval::Long(unread_bytes)),
        (Key::from("seekable"), Zval::Bool(seekable)),
    ]))
}

/// `stream->ops->seek && !(stream->flags & PHP_STREAM_FLAG_NO_SEEK)`
/// (streamsfuncs.c:558). plain_wrapper.c's detect_is_seekable clears the flag
/// for FIFOs and character devices, which is why a piped STDOUT is unseekable.
fn is_seekable(s: &Stream) -> bool {
    match &s.data {
        // the socket ops have no seek at all (xp_socket.c: `NULL, /* seek */`)
        #[cfg(not(target_os = "wasi"))]
        StreamData::Net(_) => false,
        #[cfg(all(unix, feature = "ext-ev"))]
        StreamData::EvFd { seekable, .. } => *seekable,
        // userspace.c: the ops always have a seek, but a wrapper without
        // stream_seek clears PHP_STREAM_FLAG_NO_SEEK on first use
        StreamData::User(us) => !us.no_seek,
        StreamData::UserDir(_) => false,
        // php_stream_gzio_ops has php_gziop_seek; zip_stream.c picks the seek
        // ops when zip_file_is_seekable said so
        #[cfg(feature = "ext-zlib")]
        StreamData::Gz(_) => true,
        #[cfg(feature = "ext-zip")]
        StreamData::Zip(z) => z.seekable,
        // the BZip2 op set has no seek (bz2.c)
        #[cfg(feature = "ext-bz2")]
        StreamData::Bz(_) => false,
        #[cfg(all(
            not(target_os = "wasi"),
            any(feature = "ext-zstd", feature = "ext-brotli")
        ))]
        StreamData::Comp(_) => false,
        StreamData::PipeRead(_) | StreamData::PipeWrite(_) | StreamData::Duplex(_) => false,
        #[cfg(not(target_os = "wasi"))]
        StreamData::Popen { .. } => false,
        // php_fopen_wrapper.c's Output ops have no seek
        StreamData::Output => false,
        // php://stdin|stdout|stderr and php://fd/N: whatever descriptor the
        // wrapper opened, detect_is_seekable stat()s it (plain_wrapper.c:262)
        StreamData::Stdin | StreamData::Stdout | StreamData::Stderr => match s.as_raw_fd() {
            Some(fd) => fd_is_seekable(fd),
            None => true,
        },
        // the dup'd php://std* handles are plain STDIO streams over a raw fd
        StreamData::File(_) if s.stream_type == "STDIO" && s.wrapper_type == Some("PHP") => {
            match s.as_raw_fd() {
                Some(fd) => fd_is_seekable(fd),
                None => true,
            }
        }
        _ => true,
    }
}

/// `detect_is_seekable`: FIFOs and most character devices cannot seek.
pub(super) fn fd_is_seekable(fd: i32) -> bool {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return true;
    }
    let kind = st.st_mode & libc::S_IFMT;
    #[cfg(target_os = "linux")]
    if kind == libc::S_IFCHR {
        return libc::major(st.st_rdev) == 1 && matches!(libc::minor(st.st_rdev), 1..=5 | 7);
    }
    kind != libc::S_IFIFO && kind != libc::S_IFCHR
}

/// `stream_resolve_include_path` (streamsfuncs.c:1290): `php_resolve_path`
/// with the current include_path. A path with a protocol resolves only when
/// that wrapper can stat it; a plain one is tried under each include_path
/// entry, then next to the running script.
fn stream_resolve_include_path(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let file = vm.zval_to_bytes_silent(&arg(args, 0));
    // an empty filename realpaths to the cwd (php_resolve_path -> realpath)
    let has_proto = |p: &[u8]| {
        let mut i = 0;
        while i < p.len() && (p[i].is_ascii_alphanumeric() || matches!(p[i], b'+' | b'-' | b'.')) {
            i += 1;
        }
        i > 1
            && p.get(i) == Some(&b':')
            && p.get(i + 1) == Some(&b'/')
            && p.get(i + 2) == Some(&b'/')
    };
    let resolve = |vm: &mut Vm, p: &[u8]| -> Option<Vec<u8>> {
        let full = if p.starts_with(b"/") {
            p.to_vec()
        } else {
            let mut f = vm.cwd.as_bytes().to_vec();
            if !f.ends_with(b"/") {
                f.push(b'/');
            }
            f.extend_from_slice(p);
            f
        };
        super::fs::tsrm_realpath(&full)
    };
    if has_proto(&file) {
        // only a plain file:// wrapper resolves through realpath; another
        // wrapper answers with the URL when its url_stat succeeds
        let Some(rest) = file.iter().position(|&c| c == b':') else {
            return Zval::Bool(false);
        };
        let scheme = file[..rest].to_ascii_lowercase();
        if scheme == b"file" {
            return match resolve(vm, &file[rest + 3..]) {
                Some(p) => Zval::Str(ZStr::new(p)),
                None => Zval::Bool(false),
            };
        }
        // a wrapper that can stat the URL wins; a non-file wrapper never
        // resolves through realpath
        return Zval::Bool(false);
    }
    // an absolute path, or one that already starts with . or .., is only
    // realpath'd (fopen_wrappers.c:php_resolve_path)
    if file.starts_with(b"/") || file.starts_with(b"./") || file.starts_with(b"../") {
        return match resolve(vm, &file) {
            Some(p) => Zval::Str(ZStr::new(p)),
            None => Zval::Bool(false),
        };
    }
    let path = vm.include_path.clone();
    if path.is_empty() {
        return match resolve(vm, &file) {
            Some(p) => Zval::Str(ZStr::new(p)),
            None => Zval::Bool(false),
        };
    }
    for dir in path.as_bytes().split(|&c| c == b':') {
        let mut tryp = dir.to_vec();
        tryp.push(b'/');
        tryp.extend_from_slice(&file);
        if let Some(p) = resolve(vm, &tryp) {
            return Zval::Str(ZStr::new(p));
        }
    }
    // the running script's directory is the fallback (fopen_wrappers.c:607)
    let (name, _) = vm.executed_location();
    let abs = if name.as_bytes().starts_with(b"/") {
        name.to_vec()
    } else {
        let mut f = vm.cwd.as_bytes().to_vec();
        f.push(b'/');
        f.extend_from_slice(name.as_bytes());
        f
    };
    if let Some(slash) = abs.iter().rposition(|&c| c == b'/') {
        let mut tryp = abs[..=slash].to_vec();
        tryp.extend_from_slice(&file);
        return match resolve(vm, &tryp) {
            Some(p) => Zval::Str(ZStr::new(p)),
            None => Zval::Bool(false),
        };
    }
    Zval::Bool(false)
}

/// `stream_is_local` (streamsfuncs.c:1563): a resource answers from its
/// wrapper; anything else goes through wrapper lookup on the string.
fn stream_is_local(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    if let Zval::Resource(r) = &v {
        let Some(stream) = r.borrow_stream() else {
            // php_stream_from_zval's TypeError (streams.c:102): the function
            // name comes from the running builtin, like throw_error
            let fname = vm.current_function_name();
            vm.throw_error(
                "TypeError",
                format!("{fname}(): supplied resource is not a valid stream resource"),
            );
            return Zval::Bool(false);
        };
        return Zval::Bool(matches!(
            stream.wrapper_type,
            Some("plainfile" | "PHP" | "glob" | "phar" | "zip")
        ));
    }
    let path = vm.zval_to_bytes_silent(&v);
    let lower = path.to_ascii_lowercase();
    // streams.c:2026: a scheme needs "//" (or is exactly "data:")
    let n = lower
        .iter()
        .position(|c| !(c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.')))
        .unwrap_or(lower.len());
    let scheme = (n > 1
        && lower.get(n) == Some(&b':')
        && (lower[n + 1..].starts_with(b"//") || &lower[..=n] == b"data:"))
        .then(|| &lower[..n]);
    Zval::Bool(match scheme {
        // local wrappers have is_url == 0; data/ftp/http/https do not
        // data/ftp/http/https are URLs, the rest are registered local wrappers
        None => true,
        Some(
            b"file" | b"php" | b"glob" | b"phar" | b"compress.zlib" | b"compress.bzip2" | b"zip",
        ) => true,
        #[cfg(all(not(target_os = "wasi"), feature = "ext-zstd"))]
        Some(b"compress.zstd") => true,
        #[cfg(all(not(target_os = "wasi"), feature = "ext-brotli"))]
        Some(b"compress.brotli") => true,
        Some(b"data" | b"http" | b"https" | b"ftp" | b"ftps") => false,
        Some(name) => {
            // an unknown scheme warns, then falls back to the plain-files
            // wrapper, which is local (streams.c:2043, 2052)
            vm.warn(format!(
                "stream_is_local(): Unable to find the wrapper \"{}\" - did you forget to enable it when you configured PHP?",
                String::from_utf8_lossy(name)
            ));
            true
        }
    })
}

/// `stream_get_contents`: read to EOF from the current position.
pub fn stream_get_contents(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let max = if has_arg(args, 1) && !arg(args, 1).is_null() {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        -1
    };
    if max < 0 && max != -1 {
        vm.arg_value_error(2, "must be greater than or equal to -1");
        return Zval::Bool(false);
    }
    if has_arg(args, 2) {
        let off = crate::vm::ops::to_long(&arg(args, 2));
        let position = s.position;
        if off >= 0 && position >= 0 && off != position {
            let result = if off > position {
                s.seek_with_status(off - position, 1, vm)
            } else {
                s.seek_with_status(off, 0, vm)
            };
            if result != Some(true) {
                drop(s);
                if result.is_none() {
                    vm.warn("stream_get_contents(): Stream does not support seeking");
                }
                vm.warn(format!(
                    "stream_get_contents(): Failed to seek to position {off} in the stream"
                ));
                return Zval::Bool(false);
            }
        }
    }
    // `_php_stream_copy_to_mem`: a stat-able stream gets one falloc of
    // (size - position + CHUNK_SIZE), then grows by CHUNK_SIZE. PHP charges
    // the whole request to the allocator before reading a byte.
    let buflen = if max < 0 {
        let size = super::fs::stream_stat(&s)
            .map(|st| (st.size - s.position).max(0) as usize)
            .unwrap_or(0);
        size.saturating_add(8192).max(8192)
    } else {
        // streams.c:1616: a bounded read shorter than 4 * CHUNK_SIZE fallocs
        // maxlen up front; longer ones take the size-based path below
        if max as usize + 25 < 8192 * 4 {
            max as usize + 25
        } else {
            8192
        }
    };
    if crate::mem::demand_raw(buflen.max(1)) {
        return Zval::Bool(false);
    }
    // the fallible falloc is a raw allocation, not a string
    let mut out = crate::byte_buffer::ByteBuffer::with_raw_capacity(buflen);
    loop {
        if max >= 0 && out.len() >= max as usize {
            break;
        }
        let n = if max >= 0 {
            (max as usize - out.len()).min(8192)
        } else {
            8192
        };
        match s.read_some(n, vm) {
            Some(b) if b.is_empty() => break,
            Some(b) => out.extend_from_slice(&b),
            None => break, // copy_to_mem treats a failed read as end of data
        }
        if out.capacity() - out.len() < 2048
            && crate::mem::demand_raw(out.len().saturating_add(8192 + 25))
        {
            return Zval::Bool(false);
        }
        out.reserve(8192);
    }
    Zval::Str(ZStr::from_buffer(out))
}

// ---------------------------------------------------------------------------
// stream filters (ext/standard/streamsfuncs.c:1205, user_filters.c)
// ---------------------------------------------------------------------------

/// `apply_filter_to_stream` (streamsfuncs.c:1205): attach one filter to the
/// read and/or write chain the mode selects.
fn apply_filter(vm: &mut Vm, args: &mut CallArgs, append: bool, fname: &str) -> Zval {
    let v = arg(args, 0);
    let name = match arg(args, 1) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    let mut rw = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    let params = if has_arg(args, 3) {
        arg(args, 3)
    } else {
        // no 4th argument: `filterparams` is a NULL pointer in C, so the
        // "must be an array" check in strfilter_convert_create is skipped
        Zval::Undef
    };
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    if rw & 3 == 0 {
        // no chain named: the mode decides
        let mode = s.mode.as_bytes().to_vec();
        if mode.contains(&b'r') || mode.contains(&b'+') {
            rw |= 1;
        }
        if mode.contains(&b'w') || mode.contains(&b'a') || mode.contains(&b'+') {
            rw |= 2;
        }
    }
    let shown = String::from_utf8_lossy(name.as_bytes()).into_owned();
    // php_stream_filter_create: no factory at all is "Unable to locate"
    let Some(factory) = super::filters::match_factory(vm, &shown) else {
        drop(s);
        vm.warn(format!("{fname}(): Unable to locate filter \"{shown}\""));
        return Zval::Bool(false);
    };
    let mut last: Option<Rc<RefCell<super::filters::Filter>>> = None;
    for (bit, chain) in [
        (1i64, super::filters::Chain::Read),
        (2, super::filters::Chain::Write),
    ] {
        if rw & bit == 0 {
            continue;
        }
        let Some(filter) = super::filters::create(vm, &shown, &factory, &params, chain) else {
            drop(s);
            vm.warn(format!(
                "{fname}(): Unable to create or locate filter \"{shown}\""
            ));
            return Zval::Bool(false);
        };
        let filter = Rc::new(RefCell::new(filter));
        // streams.c: append_ex winds buffered data through a new read filter
        let buf = if append && chain == super::filters::Chain::Read {
            let (rp, wp) = (s.readpos, s.writepos);
            let raw = s.rbuf[rp..wp].to_vec();
            s.rbuf.truncate(rp);
            s.writepos = rp;
            raw
        } else {
            Vec::new()
        };
        match chain {
            super::filters::Chain::Read => s.read_filters.push(filter.clone()),
            super::filters::Chain::Write => s.write_filters.push(filter.clone()),
        }
        if let Zval::Resource(res) = &v {
            filter.borrow_mut().stream = Some(Rc::downgrade(res));
        }
        drop(s);
        if !buf.is_empty() {
            // filter.c:334: a FATAL from the pre-buffered round undoes the
            // append (the filter is unlinked) and fails the call
            match super::filters::run_chain_status(
                vm,
                std::slice::from_ref(&filter),
                buf,
                super::filters::PSFS_FLAG_NORMAL,
            ) {
                None => {
                    super::filters::unlink(&filter);
                    vm.warn(format!(
                        "{fname}(): Filter failed to process pre-buffered data"
                    ));
                    return Zval::Bool(false);
                }
                Some((out, _)) => {
                    if let Some(mut s2) = stream_of(vm, &v) {
                        s2.rbuf.extend_from_slice(&out);
                        s2.writepos = s2.rbuf.len();
                    }
                }
            }
        }
        last = Some(filter);
        s = stream_of(vm, &v).unwrap();
    }
    match last {
        Some(f) => {
            let z = make_resource(vm, ResourceKind::Filter(f.clone()));
            // filter->res: streams.c:511 closes it when the stream dies, so a
            // later stream_filter_remove() sees an already closed resource
            if let Zval::Resource(r) = &z {
                f.borrow_mut().res = Some(Rc::downgrade(r));
            }
            z
        }
        None => Zval::Bool(false),
    }
}

fn stream_filter_append(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    apply_filter(vm, args, true, "stream_filter_append")
}

fn stream_filter_prepend(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    apply_filter(vm, args, false, "stream_filter_prepend")
}

/// `stream_filter_remove` (streamsfuncs.c:1298): flush the filter, then
/// unlink it from its chain.
fn stream_filter_remove(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Zval::Resource(r) = &v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return Zval::Bool(false);
    };
    let filter = {
        let k = r.kind.borrow();
        match &*k {
            ResourceKind::Filter(f) => f.clone(),
            _ => {
                drop(k);
                vm.throw_error(
                    "TypeError",
                    "stream_filter_remove(): supplied resource is not a valid stream filter resource",
                );
                return Zval::Bool(false);
            }
        }
    };
    if super::filters::removal_locked(&filter) {
        vm.warn("stream_filter_remove(): Cannot remove filter while it is being applied");
        return Zval::Bool(false);
    }
    // streamsfuncs.c:1316 flushes with finish=1 (PSFS_FLAG_FLUSH_CLOSE); the
    // bytes it emits go to the read buffer or the stream
    let rest = super::filters::downstream(&filter);
    let guard = super::filters::lock_chain(&rest);
    let Some(out) =
        super::filters::flush_chain(vm, &rest, super::filters::PSFS_FLAG_FLUSH_CLOSE, true)
    else {
        vm.warn("stream_filter_remove(): Unable to flush filter, not removing");
        return Zval::Bool(false);
    };
    if !out.is_empty() {
        let chain = filter.borrow().chain;
        let res = filter.borrow().stream.as_ref().and_then(|w| w.upgrade());
        if let Some(mut s) = res
            .as_ref()
            .and_then(|r| crate::resource::stream_of_resource(vm, r))
        {
            s.absorb_flush(chain, &out, vm);
        }
    }
    drop(guard);
    super::filters::unlink(&filter);
    *r.kind.borrow_mut() = ResourceKind::Closed;
    super::filters::close_user(vm, &filter);
    Zval::Bool(true)
}

/// `stream_filter_register` (user_filters.c:526).
fn stream_filter_register(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    let class = match arg(args, 1) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    if name.is_empty() {
        vm.arg_value_error(1, "must be a non-empty string");
        return Zval::Bool(false);
    }
    if class.is_empty() {
        vm.arg_value_error(2, "must be a non-empty string");
        return Zval::Bool(false);
    }
    Zval::Bool(super::filters::register_filter(vm, &name, &class))
}

/// `stream_get_filters` (user_filters.c:487).
fn stream_get_filters(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::arr(super::filters::filter_list(vm))
}

/// `stream_bucket_make_writeable` (user_filters.c:363).
fn stream_bucket_make_writeable(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Zval::Resource(r) = &v else {
        return Zval::Null;
    };
    let b = {
        let k = r.kind.borrow();
        match &*k {
            ResourceKind::Brigade(b) => b.clone(),
            _ => return Zval::Null,
        }
    };
    let first = b.borrow_mut().buckets.first().cloned();
    let Some(first) = first else {
        return Zval::Null;
    };
    b.borrow_mut().buckets.remove(0);
    let buf = first.borrow().buf.clone();
    bucket_object(vm, buf)
}

/// `stream_bucket_new` (user_filters.c:487).
fn stream_bucket_new(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    // the filter callback runs while its own stream is borrowed, so only
    // validate the resource: a borrowed one is the stream we are reading
    let Zval::Resource(r) = &v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return Zval::Null;
    };
    if !r
        .kind
        .try_borrow()
        .map_or(true, |k| matches!(*k, ResourceKind::Stream(_)))
    {
        vm.arg_type_error(1, "must be an open stream resource");
        return Zval::Null;
    }
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    bucket_object(vm, data)
}

/// `php_stream_bucket_attach` (user_filters.c:400): push a StreamBucket onto a
/// brigade, prepended or appended.
fn stream_bucket_attach(vm: &mut Vm, args: &mut CallArgs, append: bool) -> Zval {
    let v = arg(args, 0);
    let Zval::Resource(r) = &v else {
        return Zval::Null;
    };
    let brigade = {
        let k = r.kind.borrow();
        match &*k {
            ResourceKind::Brigade(b) => b.clone(),
            _ => return Zval::Null,
        }
    };
    let Zval::Obj(o) = arg(args, 1) else {
        return Zval::Null;
    };
    let bucket = super::filters::bucket_of(vm, &o);
    let Some(bucket) = bucket else {
        return Zval::Null;
    };
    super::filters::sync_bucket_data(vm, &o);
    let mut br = brigade.borrow_mut();
    if append {
        br.append(bucket);
    } else {
        br.prepend(bucket);
    }
    Zval::Null
}

fn stream_bucket_append(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stream_bucket_attach(vm, args, true)
}

fn stream_bucket_prepend(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stream_bucket_attach(vm, args, false)
}

/// A `StreamBucket` object wrapping `buf` (user_filters.c:383).
fn bucket_object(vm: &mut Vm, buf: Vec<u8>) -> Zval {
    let bucket = Rc::new(RefCell::new(super::filters::Bucket { buf: buf.clone() }));
    let res = make_resource(vm, ResourceKind::Bucket(bucket));
    let ce = vm
        .find_class(b"streambucket")
        .expect("StreamBucket is a core class");
    let o = vm.instantiate_raw(&ce);
    let n = buf.len() as i64;
    let scope = Some(ce.clone());
    for (k, v) in [
        ("bucket", res),
        ("data", Zval::Str(ZStr::new(buf))),
        ("datalen", Zval::Long(n)),
        ("dataLength", Zval::Long(n)),
    ] {
        vm.write_property_scoped(&o, &ZStr::from(k), v, scope.as_ref(), false);
    }
    Zval::Obj(o)
}

/// The three stdio constants, allocated as stream resources 1, 2, 3.
pub fn register_stdio(vm: &mut Vm) {
    // CLI registers its descriptor constants outside general request startup.
    #[cfg(feature = "ext-parallel")]
    if vm.parallel_input_opened.is_some() {
        return;
    }
    let stdio = [
        ("STDIN", StreamData::Stdin, true, false, "php://stdin"),
        ("STDOUT", StreamData::Stdout, false, true, "php://stdout"),
        ("STDERR", StreamData::Stderr, false, true, "php://stderr"),
    ];
    for (name, data, readable, writable, path) in stdio {
        let r = make_resource(
            vm,
            ResourceKind::Stream(Stream {
                data,
                path: ZStr::from(path),
                // php_cli.c:534 opens the three as "rb"/"wb"
                mode: ZStr::from(if readable { "rb" } else { "wb" }),
                readable,
                writable,
                eof: false,
                position: 0,
                stream_type: "STDIO",
                wrapper_type: Some("PHP"),
                wrapper_data: None,
                rbuf: Vec::new(),
                readbuflen: 0,
                dechunk: None,
                readpos: 0,
                writepos: 0,
                pending_read: None,
                buffered: false,
                context: None,
                persistent: false,
                read_filters: Vec::new(),
                write_filters: Vec::new(),
                chunk_size: crate::resource::CHUNK_SIZE,
                temporary_path: None,
            }),
        );
        vm.define_constant(ZStr::from(name), r, true);
    }
}

/// The global wrapper hash in registration order (`url_stream_wrappers_hash`).
pub const BUILTIN_WRAPPERS: &[&str] = &[
    #[cfg(not(target_os = "wasi"))]
    "https",
    #[cfg(not(target_os = "wasi"))]
    "ftps",
    "compress.zlib",
    "compress.bzip2",
    #[cfg(all(not(target_os = "wasi"), feature = "ext-zstd"))]
    "compress.zstd",
    #[cfg(all(not(target_os = "wasi"), feature = "ext-brotli"))]
    "compress.brotli",
    "php",
    "file",
    "glob",
    "data",
    #[cfg(not(target_os = "wasi"))]
    "http",
    #[cfg(not(target_os = "wasi"))]
    "ftp",
    "phar",
    "zip",
];

/// The extension that registers each native wrapper. FTP's fopen wrapper
/// belongs to standard; TLS wrappers are contributed by OpenSSL.
pub(crate) fn wrapper_available(vm: &Vm, scheme: &str) -> bool {
    let owner = match scheme {
        "https" | "ftps" => "openssl",
        "compress.zlib" => "zlib",
        "compress.bzip2" => "bz2",
        #[cfg(all(not(target_os = "wasi"), feature = "ext-zstd"))]
        "compress.zstd" => return vm.extension_registry().in_tree_enabled(b"zstd"),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-brotli"))]
        "compress.brotli" => return vm.extension_registry().in_tree_enabled(b"brotli"),
        "phar" => "Phar",
        "zip" => "zip",
        _ => "standard",
    };
    vm.extension_registry().builtin_enabled(owner.as_bytes())
}

/// `stream_get_wrappers`: the volatile wrapper hash in registration order.
fn stream_get_wrappers(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut arr = ZArray::new();
    for w in &vm.ext.wrappers {
        arr.push(Zval::Str(w.clone()));
    }
    Zval::arr(arr)
}

/// `stream_set_chunk_size` (streamsfuncs.c:1424): the previous chunk size.
fn stream_set_chunk_size(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    if let Zval::Resource(r) = &v
        && let Some(old) = r.filter_chunk_size.get()
    {
        let size = crate::vm::ops::to_long(&arg(args, 1));
        if size <= 0 {
            vm.arg_value_error(2, "must be greater than 0");
            return Zval::Bool(false);
        }
        if size > i32::MAX as i64 {
            vm.arg_value_error(2, "is too large");
            return Zval::Bool(false);
        }
        r.filter_chunk_size.set(Some(size as usize));
        return Zval::Long(old as i64);
    }
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let size = crate::vm::ops::to_long(&arg(args, 1));
    if size <= 0 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Bool(false);
    }
    if size > i32::MAX as i64 {
        vm.arg_value_error(2, "is too large");
        return Zval::Bool(false);
    }
    let old = s.chunk_size;
    s.chunk_size = size as usize;
    Zval::Long(old as i64)
}

/// `stream_supports_lock`: `_php_stream_set_option(LOCKING, SUPPORTED) == 0`.
/// Only the plain-files ops and the user-space ops answer the query.
fn stream_supports_lock(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let user = s.stream_type == "user-space";
    let dir = s.stream_type == "dir";
    Zval::Bool(!user && (dir || matches!(s.data, StreamData::File(_)) || s.stream_type == "STDIO"))
}

/// `stream_isatty`: `isatty(fd)` on the stream's castable descriptor; a
/// stream that cannot cast to a fd (memory, temp, user-space) is not a tty.
fn stream_isatty(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let fd = match &s.data {
        StreamData::File(f) => {
            use std::os::fd::AsRawFd;
            f.as_raw_fd()
        }
        #[cfg(all(unix, feature = "ext-ev"))]
        // A filter chain prevents casting the PHP stream to a file descriptor.
        StreamData::EvFd { fd, .. } if s.read_filters.is_empty() && s.write_filters.is_empty() => {
            fd.number()
        }
        StreamData::Stdin => 0,
        StreamData::Stdout => 1,
        StreamData::Stderr => 2,
        _ => return Zval::Bool(false),
    };
    Zval::Bool(unsafe { libc::isatty(fd) } == 1)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", fopen(
        php_param!(filename: string),
        php_param!(mode: string),
        php_param!(use_include_path: bool = php_default!(false)),
        php_param!(context: none = php_default!(null))
    ) -> none),
    php_function!("standard", fread(php_param!(stream: none), php_param!(length: int)) -> (false|string)),
    php_function!("standard", fgetc(php_param!(stream: none)) -> (false|string)),
    php_function!("standard", fgets(
        php_param!(stream: none),
        php_param!(length: (null|int) = php_default!(null))
    ) -> (false|string)),
    php_function!("standard", fwrite(
        php_param!(stream: none),
        php_param!(data: string),
        php_param!(length: (null|int) = php_default!(null))
    ) -> (false|int)),
    php_function!("standard", fprintf(
        php_param!(stream: none),
        php_param!(format: string),
        php_param!(...values: mixed)
    ) -> int),
    php_function!("standard", vfprintf(
        php_param!(stream: none),
        php_param!(format: string),
        php_param!(values: array)
    ) -> int),
    php_function!("standard", feof(php_param!(stream: none)) -> bool),
    php_function!("standard", fclose(php_param!(stream: none)) -> bool),
    php_function!("standard", ftell(php_param!(stream: none)) -> (false|int)),
    php_function!("standard", fseek(
        php_param!(stream: none),
        php_param!(offset: int),
        php_param!(whence: int = php_constant_default!(SEEK_SET))
    ) -> int),
    php_function!("standard", rewind(php_param!(stream: none)) -> bool),
    php_function!("standard", fflush(php_param!(stream: none)) -> bool),
    php_function!("standard", ftruncate(php_param!(stream: none), php_param!(size: int)) -> bool),
    php_function!("standard", stream_get_contents(
        php_param!(stream: none),
        php_param!(length: (null|int) = php_default!(null)),
        php_param!(offset: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|string)),
    php_function!("standard", stream_get_meta_data(php_param!(stream: none)) -> array),
    php_function!("standard", stream_select(
        php_param!(&read: (null|array)),
        php_param!(&write: (null|array)),
        php_param!(&except: (null|array)),
        php_param!(seconds: (null|int)),
        php_param!(microseconds: (null|int) = php_default!(null))
    ) -> (false|int)),
    php_function!("standard", stream_get_line(
        php_param!(stream: none),
        php_param!(length: int),
        php_param!(ending: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|string)),
    // basic_functions_arginfo.h: a raw fentry alias of stream_get_meta_data
    php_function!("standard", "socket_get_status" => stream_get_meta_data(php_param!(stream: none)) -> array),
    php_function!("standard", stream_is_local(php_param!(stream: none)) -> bool),
    php_function!("standard", stream_resolve_include_path(php_param!(filename: string)) -> (false|string)),
    php_function!("standard", stream_filter_append(
        php_param!(stream: none),
        php_param!(filter_name: string),
        php_param!(mode: int = php_default!(0)),
        php_param!(params: mixed = php_constant_default!(UNKNOWN))
    ) -> none),
    php_function!("standard", stream_filter_prepend(
        php_param!(stream: none),
        php_param!(filter_name: string),
        php_param!(mode: int = php_default!(0)),
        php_param!(params: mixed = php_constant_default!(UNKNOWN))
    ) -> none),
    php_function!("standard", stream_filter_remove(php_param!(stream_filter: none)) -> bool),
    php_function!("standard", stream_filter_register(
        php_param!(filter_name: string),
        php_param!(class: string)
    ) -> bool),
    php_function!("standard", stream_get_filters() -> array),
    php_function!("standard", stream_bucket_make_writeable(
        php_param!(brigade: none)
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"StreamBucket"))] }]),
    php_function!("standard", stream_bucket_new(
        php_param!(stream: none),
        php_param!(buffer: string)
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"StreamBucket"))] }]),
    php_function!("standard", stream_bucket_append(
        php_param!(brigade: none),
        php_param!(bucket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"StreamBucket"))] }])
    ) -> void),
    php_function!("standard", stream_bucket_prepend(
        php_param!(brigade: none),
        php_param!(bucket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"StreamBucket"))] }])
    ) -> void),
    php_function!("standard", stream_get_wrappers() -> array),
    php_function!("standard", stream_set_chunk_size(php_param!(stream: none), php_param!(size: int)) -> int),
    php_function!("standard", stream_supports_lock(php_param!(stream: none)) -> bool),
    php_function!("standard", stream_isatty(php_param!(stream: none)) -> bool),
    // basic_functions_arginfo.h: fputs is a raw fentry alias of fwrite
    php_function!("standard", "fputs" => fwrite(
        php_param!(stream: none),
        php_param!(data: string),
        php_param!(length: (null|int) = php_default!(null))
    ) -> (false|int)),
];
