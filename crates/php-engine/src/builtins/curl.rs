//! The curl extension (`ext/curl/interface.c`, `multi.c`, `share.c`,
//! `curl_file.c`).
//!
//! One `curl::easy::Easy2` lives in the `CurlHandle` object's `Extra::Native`.
//! Options the curl crate models go through it; everything else falls through
//! to `curl_easy_setopt` by the option's type tag, which is how libcurl itself
//! dispatches. Callbacks and `CURLOPT_FILE` are installed on the handle and run
//! live during `perform`: libcurl aborts the transfer the moment a callback
//! returns the wrong length, so replaying buffered chunks afterwards cannot
//! match PHP.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_int, c_long, c_void};
use std::rc::Rc;

use curl::easy::{Easy2, Handler};

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::resource::ResourceKind;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

mod consts {
    include!("curl_consts.rs");
}

/// libcurl's mime API: curl-sys 0.4.91 does not declare it, and PHP's
/// multipart uploads go through `curl_mime_*` (interface.c:1396).
#[allow(non_camel_case_types)]
type curl_mime = c_void;
#[allow(non_camel_case_types)]
type curl_mimepart = c_void;

/// curl-sys stops before these; the values are curl.h's.
const CURLMOPT_PUSHFUNCTION: i64 = 20014;
const CURLSHOPT_SHARE: i64 = 1;
const CURLSHOPT_UNSHARE: i64 = 2;

unsafe extern "C" {
    fn curl_easy_upkeep(handle: *mut curl_sys::CURL) -> curl_sys::CURLcode;
    fn curl_mime_init(easy: *mut curl_sys::CURL) -> *mut curl_mime;
    fn curl_mime_free(mime: *mut curl_mime);
    fn curl_mime_addpart(mime: *mut curl_mime) -> *mut curl_mimepart;
    fn curl_mime_name(part: *mut curl_mimepart, name: *const c_char) -> curl_sys::CURLcode;
    fn curl_mime_data(
        part: *mut curl_mimepart,
        data: *const c_char,
        datasize: usize,
    ) -> curl_sys::CURLcode;
    fn curl_mime_filename(part: *mut curl_mimepart, name: *const c_char) -> curl_sys::CURLcode;
    fn curl_mime_type(part: *mut curl_mimepart, mimetype: *const c_char) -> curl_sys::CURLcode;
}

/// curl-sys stops at `CURLINFO_LOCAL_PORT`; the rest are libcurl's own values
/// (curl.h), verified against the reference PHP.
const CURLINFO_HTTP_VERSION: curl_sys::CURLINFO = 2_097_198;
const CURLINFO_PROXY_SSL_VERIFYRESULT: curl_sys::CURLINFO = 2_097_199;
const CURLINFO_PROTOCOL: curl_sys::CURLINFO = 2_097_200;
const CURLINFO_SCHEME: curl_sys::CURLINFO = 1_048_625;
const CURLINFO_TOTAL_TIME_T: curl_sys::CURLINFO = 6_291_506;
const CURLINFO_NAMELOOKUP_TIME_T: curl_sys::CURLINFO = 6_291_507;
const CURLINFO_CONNECT_TIME_T: curl_sys::CURLINFO = 6_291_508;
const CURLINFO_PRETRANSFER_TIME_T: curl_sys::CURLINFO = 6_291_509;
const CURLINFO_STARTTRANSFER_TIME_T: curl_sys::CURLINFO = 6_291_510;
const CURLINFO_REDIRECT_TIME_T: curl_sys::CURLINFO = 6_291_511;
const CURLINFO_APPCONNECT_TIME_T: curl_sys::CURLINFO = 6_291_512;
const CURLINFO_CONN_ID: curl_sys::CURLINFO = 6_291_520;
const CURLINFO_QUEUE_TIME_T: curl_sys::CURLINFO = 6_291_521;
const CURLINFO_POSTTRANSFER_TIME_T: curl_sys::CURLINFO = 6_291_523;
const CURLINFO_EFFECTIVE_METHOD: curl_sys::CURLINFO = 1_048_634;
const CURLINFO_CAINFO: curl_sys::CURLINFO = 1_048_637;
const CURLINFO_CAPATH: curl_sys::CURLINFO = 1_048_638;
const CURLINFO_USED_PROXY: curl_sys::CURLINFO = 2_097_218;
const CURLINFO_HTTPAUTH_USED: curl_sys::CURLINFO = 2_097_221;
const CURLINFO_PROXYAUTH_USED: curl_sys::CURLINFO = 2_097_222;
const CURLINFO_OFF_T: i64 = 0x600000;

/// PHP-only options (ext/curl/curl_arginfo.h).
const OPT_RETURNTRANSFER: i64 = 19913;
const OPT_SAFE_UPLOAD: i64 = -1;
const OPT_URL: i64 = 10002;
const OPT_HTTPHEADER: i64 = 10023;
const OPT_WRITEFUNCTION: i64 = 20011;
const OPT_HEADERFUNCTION: i64 = 20079;
const OPT_PROGRESSFUNCTION: i64 = 20056;

const OPT_READFUNCTION: i64 = 20012;
const OPT_DEBUGFUNCTION: i64 = 20094;
const OPT_FNMATCH_FUNCTION: i64 = 20200;
const OPT_XFERINFOFUNCTION: i64 = 20219;
/// CURLOPT_XFERINFODATA (10057) / CURLOPT_PROGRESSDATA
const OPT_XFERINFODATA: i64 = 10057;

const OPT_FNMATCH_DATA: i64 = 10202;
const OPT_PREREQDATA: i64 = 10313;
const OPT_SSH_HOSTKEYDATA: i64 = 10317;
const OPT_PREREQFUNCTION: i64 = 20312;
const OPT_SSH_HOSTKEYFUNCTION: i64 = 20316;
const OPT_FILE: i64 = 10001;
const OPT_INFILE: i64 = 10009;
const OPT_STDERR: i64 = 10037;
const OPT_WRITEHEADER: i64 = 10029;
const OPT_POSTFIELDS: i64 = 10015;
const OPT_TIMEOUT: i64 = 13;
const OPT_CONNECTTIMEOUT: i64 = 78;
const OPT_SSL_VERIFYHOST: i64 = 81;
const OPT_HEADER: i64 = 42;
const OPT_PRIVATE: i64 = 10103;
const OPT_SHARE: i64 = 10100;
const OPT_PROTOCOLS: i64 = 181;
const OPT_REDIR_PROTOCOLS: i64 = 182;
const OPT_PROTOCOLS_STR: i64 = 10318;
const OPT_REDIR_PROTOCOLS_STR: i64 = 10319;
/// `CURLINFO_HEADER_OUT` doubles as a curl_setopt pseudo-option (value 2).
const OPT_INFO_HEADER_OUT: i64 = 2;
const OPT_MIMEPOST: i64 = 10269;
const OPT_COOKIEFILE: i64 = 10031;
const OPT_COOKIEJAR: i64 = 10082;
const OPT_RANDOM_FILE: i64 = 10076;
const OPT_SSLCERT: i64 = 10025;
const OPT_NETRC_FILE: i64 = 10118;
const OPT_SSH_PRIVATE_KEYFILE: i64 = 10153;
const OPT_SSH_PUBLIC_KEYFILE: i64 = 10152;
const OPT_CRLFILE: i64 = 10169;
const OPT_ISSUERCERT: i64 = 10170;
const OPT_SSH_KNOWNHOSTS: i64 = 10183;
const OPT_POSTREDIR: i64 = 161;
const OPT_INFILESIZE_LARGE: i64 = 30115;
const OPT_MAX_RECV_SPEED_LARGE: i64 = 30146;
const OPT_MAX_SEND_SPEED_LARGE: i64 = 30145;
const OPT_MAXFILESIZE_LARGE: i64 = 30117;
const OPT_TIMEVALUE_LARGE: i64 = 30270;
const OPT_BINARYTRANSFER: i64 = 19914;
const OPT_DNS_USE_GLOBAL_CACHE: i64 = 91;

/// libcurl option type tags (curl.h): the low bits are the option index.
const TYPE_LONG: i64 = 0;
const TYPE_STRING: i64 = 10_000;
const TYPE_FUNCTION: i64 = 20_000;
const TYPE_OFF_T: i64 = 30_000;
const TYPE_BLOB: i64 = 40_000;

/// `ch->handlers.write->buf` for `CURLOPT_RETURNTRANSFER`.
///
/// Growth mirrors `smart_str_fappendl_ex(..., fallible=true)` in
/// `ext/curl/interface.c`: page-aligned huge deltas so a soft trip near
/// `memory_limit` reports a page (`16384` on Apple Silicon), matching
/// `oom_curl_exec` / `oom_curl_multi_exec`.
struct ReturnBuf {
    bytes: Vec<u8>,
    /// Logical smart_str capacity (`str->a`).
    charged: usize,
}

impl ReturnBuf {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            charged: 0,
        }
    }

    fn clear(&mut self) {
        self.release_charge();
        let _pause = crate::mem::pause();
        self.bytes.clear();
        self.bytes.shrink_to_fit();
    }

    fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    /// `smart_str_fappendl_ex` with fallible=true. Returns false on OOM.
    fn append(&mut self, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        let need = self.bytes.len().saturating_add(data.len());
        if need > self.charged && !self.grow_to(need) {
            return false;
        }
        let _pause = crate::mem::pause();
        self.bytes.extend_from_slice(data);
        true
    }

    /// `i_smart_str_erealloc` + fallible huge page charging.
    fn grow_to(&mut self, need: usize) -> bool {
        // zend_smart_str.c: SMART_STR_OVERHEAD / START_SIZE / PAGE
        const OVERHEAD: usize = 25;
        const START_LEN: usize = 256 - OVERHEAD;
        const PAGE: usize = 4096;
        let new_cap = if self.charged == 0 && need <= START_LEN {
            START_LEN
        } else {
            need.saturating_add(OVERHEAD).div_ceil(PAGE) * PAGE - OVERHEAD
        };
        if new_cap <= self.charged {
            return true;
        }
        if crate::mem::overflow_pending() {
            return false;
        }
        let delta = return_buf_grow_delta(self.charged, new_cap);
        if delta > 0 && crate::mem::note_huge_bytes(delta) {
            return false;
        }
        {
            let _pause = crate::mem::pause();
            if self.bytes.capacity() < new_cap {
                self.bytes
                    .reserve_exact(new_cap.saturating_sub(self.bytes.capacity()));
            }
        }
        self.charged = new_cap;
        !crate::mem::overflow_pending()
    }

    fn release_charge(&mut self) {
        if self.charged == 0 {
            return;
        }
        crate::mem::release_huge_bytes(return_buf_mapped(self.charged));
        self.charged = 0;
    }
}

impl Drop for ReturnBuf {
    fn drop(&mut self) {
        self.release_charge();
    }
}

fn return_buf_align_page(n: usize) -> usize {
    let page = crate::mem::real_page();
    n.saturating_add(page - 1) & !(page - 1)
}

fn return_buf_mapped(charged: usize) -> usize {
    if charged == 0 {
        0
    } else {
        return_buf_align_page(charged.saturating_add(25))
    }
}

fn return_buf_grow_delta(charged: usize, new_cap: usize) -> usize {
    if new_cap <= charged {
        return 0;
    }
    let old_mapped = if charged == 0 {
        0
    } else {
        return_buf_align_page(charged.saturating_add(25))
    };
    return_buf_align_page(new_cap.saturating_add(25)).saturating_sub(old_mapped)
}

/// Where response body bytes go (`php_curl_write`).
#[derive(Clone)]
enum WriteMode {
    /// `CURLOPT_RETURNTRANSFER`: kept for curl_exec's return value
    Return(Rc<RefCell<ReturnBuf>>),
    /// `CURLOPT_WRITEFUNCTION`: `(handle, chunk)` callback
    Callback(Zval),
    /// `CURLOPT_FILE` or libcurl's default (stdout), which PHP tracks apart
    /// from the mode, so CURLOPT_RETURNTRANSFER does not forget the stream
    Stream,
}

/// Where response header bytes go.
#[derive(Clone)]
enum HeaderMode {
    /// `CURLOPT_HEADERFUNCTION`
    Callback(Zval),
    /// `CURLOPT_WRITEHEADER` or libcurl's default (ignore)
    Stream,
}

/// Where upload bytes come from (`php_curl_read`).
#[derive(Clone)]
enum ReadMode {
    /// `CURLOPT_INFILE`: a PHP stream
    File(Rc<crate::resource::Resource>),
    /// `CURLOPT_READFUNCTION`
    Callback(Zval),
    /// libcurl's default: no data
    Direct,
}

struct MimeData {
    mime: *mut curl_mime,
}

impl Drop for MimeData {
    fn drop(&mut self) {
        unsafe { curl_mime_free(self.mime) };
    }
}

/// The `Easy2` handler. Callbacks run on it with `&mut self`, so it can
/// reach back into the VM; `vm` is only set while `perform` runs.
struct CurlData {
    write: WriteMode,
    header: HeaderMode,
    read: ReadMode,
    /// `ch->handlers.read->stream` (CURLOPT_INFILE), independent of the
    /// read *method*: a callback gets this stream as its `$fp` argument
    infile: Option<Rc<crate::resource::Resource>>,
    /// `ch->handlers.write->stream` (CURLOPT_FILE)
    write_file_stream: Option<Rc<crate::resource::Resource>>,
    /// `ch->handlers.write_header->stream` (CURLOPT_WRITEHEADER)
    header_file: Option<Rc<crate::resource::Resource>>,
    /// `CURLOPT_HEADER`: the header bytes are prepended to the body
    header_in_body: bool,
    /// last transfer's error (`ch->err.no`)
    errno: i32,
    /// libcurl's error buffer (`CURLOPT_ERRORBUFFER`, `CURL_ERROR_SIZE + 1`)
    errbuf: Box<[u8; 257]>,
    vm: *mut c_void,
    /// the `CurlHandle` zval passed to callbacks (`ch->std`)
    handle: Option<ZObj>,
    /// a callback threw or returned the wrong length
    failed: bool,
    /// handle the `Easy2` was moved out of for the transfer, so `with_easy`
    /// on that object can still reach it (curl_multi_exec drives transfers
    /// while the caller keeps using the handle)
    slot_obj: Option<*const crate::object::ZObject>,
    /// `CURLOPT_HTTPHEADER` list; libcurl keeps the pointer, freed with the handle
    headers: *mut curl_sys::curl_slist,
    /// the lines the current `headers` list holds, so a copy can rebuild its
    /// own list (`curl_easy_duphandle` leaves the copy pointing at the source's)
    header_lines: Vec<Vec<u8>>,
    /// raw handle, so a multi handle can find this one back in its message queue
    raw: *mut curl_sys::CURL,
    /// `ch->private_data` (`CURLOPT_PRIVATE` / `CURLINFO_PRIVATE`)
    private: Option<Zval>,
    /// `ch->postfields`: the array a multipart body was built from, kept for
    /// curl_copy_handle/clone
    postfields: Option<Zval>,
    /// `ch->header.str`: the request headers `CURLINFO_HEADER_OUT` returns
    header_str: Option<Zval>,
    /// `CURLINFO_HEADER_OUT` was set: `curl_debug` is the debug function
    header_out: bool,
    /// the multipart body built from a `CURLOPT_POSTFIELDS` array
    mime: Option<Box<MimeData>>,
    /// `ch->in_callback`: curl_reset/curl_close refuse while set
    in_callback: bool,
    /// `CURLOPT_PROGRESSFUNCTION` / `CURLOPT_XFERINFOFUNCTION`
    progress: Option<Zval>,
    xferinfo: Option<Zval>,
    /// `CURLOPT_DEBUGFUNCTION`
    debug: Option<Zval>,
    /// `CURLOPT_FNMATCH_FUNCTION`
    fnmatch: Option<Zval>,
    /// `CURLOPT_PREREQFUNCTION`
    prereq: Option<Zval>,
    /// `CURLOPT_SSH_HOSTKEYFUNCTION`
    ssh_hostkey: Option<Zval>,
    /// `CURLOPT_STDERR`: verbose output goes to this PHP stream
    stderr: Option<Rc<crate::resource::Resource>>,
    /// the stream's descriptor as a stdio FILE (`php_stream_cast` AS_STDIO);
    /// null when verbose output uses the default stderr
    stderr_fp: *mut libc::FILE,
    share: Option<Rc<SharedCurl>>,
    /// Last URL configured via `CURLOPT_URL` (used for sandbox enforcement).
    target_url: Option<Vec<u8>>,
}

impl Drop for CurlData {
    fn drop(&mut self) {
        unsafe { curl_sys::curl_slist_free_all(self.headers) };
        self.set_stderr_fp(std::ptr::null_mut());
    }
}

impl CurlData {
    /// The CurlHandle object as callbacks receive it (`ch->std`).
    fn handle_zval(&self) -> Zval {
        match &self.handle {
            Some(o) => Zval::Obj(o.clone()),
            None => Zval::Null,
        }
    }

    /// Replace the CURLOPT_STDERR FILE, closing the previous dup.
    fn set_stderr_fp(&mut self, fp: *mut libc::FILE) {
        if !self.stderr_fp.is_null() {
            unsafe { libc::fclose(self.stderr_fp) };
        }
        self.stderr_fp = fp;
    }
}

/// Point libcurl's verbose output at `res` (or back at stderr when None).
fn set_stderr(e: &mut Easy2<CurlData>, res: Option<Rc<crate::resource::Resource>>) {
    let fd = res.as_ref().and_then(|r| match &mut *r.kind.borrow_mut() {
        ResourceKind::Stream(s) => s.stdio_fd(),
        _ => None,
    });
    let fp = match fd {
        Some(fd) => unsafe {
            let d = libc::dup(fd);
            if d < 0 {
                std::ptr::null_mut()
            } else {
                let fp = libc::fdopen(d, c"w".as_ptr());
                if fp.is_null() {
                    libc::close(d);
                }
                fp
            }
        },
        None => std::ptr::null_mut(),
    };
    let target = if fp.is_null() {
        unsafe { stderr_file() }
    } else {
        fp
    };
    unsafe { curl_sys::curl_easy_setopt(e.raw(), curl_sys::CURLOPT_STDERR, target) };
    let d = e.get_mut();
    d.set_stderr_fp(fp);
    d.stderr = res;
}

/// The C library's `stderr` FILE.
unsafe fn stderr_file() -> *mut libc::FILE {
    unsafe extern "C" {
        #[cfg_attr(target_os = "macos", link_name = "__stderrp")]
        #[cfg_attr(not(target_os = "macos"), link_name = "stderr")]
        static STDERR: *mut libc::FILE;
    }
    unsafe { STDERR }
}

impl Handler for CurlData {
    fn write(&mut self, data: &[u8]) -> Result<usize, curl::easy::WriteError> {
        if self.failed {
            return Ok(0);
        }
        Ok(self.deliver(data, true))
    }

    fn read(&mut self, data: &mut [u8]) -> Result<usize, curl::easy::ReadError> {
        if self.failed {
            return Ok(0);
        }
        Ok(self.fill_read(data))
    }
}

impl CurlData {
    /// Deliver one body chunk. Returns the number of bytes accepted.
    fn deliver(&mut self, data: &[u8], body: bool) -> usize {
        if self.failed {
            return 0;
        }
        if !body {
            if self.header_in_body {
                return self.deliver(data, true);
            }
            return match &self.header {
                HeaderMode::Stream => self.write_file(&self.header_file.clone(), data),
                HeaderMode::Callback(_) => self.deliver_header(data),
            };
        }
        let vm = unsafe { &mut *self.vm.cast::<Vm<'_>>() };
        match &self.write {
            WriteMode::Return(buf) => {
                // PHP_CURL_RETURN: smart_str_fappendl_ex fallible — OOM
                // returns CURL_WRITEFUNC_ERROR / 0 and aborts the transfer.
                if buf.borrow_mut().append(data) {
                    data.len()
                } else {
                    self.failed = true;
                    0
                }
            }
            WriteMode::Callback(cb) => self.write_callback(cb.clone(), data),
            WriteMode::Stream => {
                let res = self.write_file_stream.clone();
                if res.is_some() {
                    self.write_file(&res, data)
                } else {
                    vm.output_write(data);
                    data.len()
                }
            }
        }
    }

    fn deliver_header(&mut self, data: &[u8]) -> usize {
        match &self.header {
            HeaderMode::Callback(cb) => self.write_callback(cb.clone(), data),
            _ => data.len(),
        }
    }

    fn write_file(&mut self, res: &Option<Rc<crate::resource::Resource>>, data: &[u8]) -> usize {
        let Some(res) = res else {
            return data.len();
        };
        let vm = unsafe { &mut *self.vm.cast::<Vm<'_>>() };
        if write_to(res, data, vm) {
            data.len()
        } else {
            self.failed = true;
            0
        }
    }

    fn write_callback(&mut self, cb: Zval, data: &[u8]) -> usize {
        // the callback may re-enter curl_setopt on this same handle, which
        // borrows the detached `Easy2` again: hold only a `CurlData` pointer
        let d = self as *mut CurlData;
        let (handle, vm, was) = unsafe { ((*d).handle_zval(), (*d).vm, (*d).in_callback) };
        let vm = unsafe { &mut *vm.cast::<Vm<'_>>() };
        // `php_curl_call_callback`: in_callback is set around the call, so
        // curl_reset/curl_close refuse even from a destructor it runs
        unsafe { (*d).in_callback = true };
        let ret = vm.call_value(&cb, vec![handle, Zval::from(data.to_vec())]);
        drop(cb);
        vm.run_dtors();
        unsafe { (*d).in_callback = was };
        if vm.exception.is_some() {
            unsafe { (*d).failed = true };
            return 0;
        }
        // `_php_curl_verify_handlers` right after the callback: it may have
        // closed the stream the body is written to
        verify_handlers_data(vm, unsafe { &mut *d }, true);
        let n = ret.map(|v| vm.to_long_cast(&v)).unwrap_or(0);
        // CURL_WRITEFUNC_PAUSE / _ERROR are libcurl control values, not lengths
        if n == 0x1000_0001 || n == 0xffff_ffff {
            return n as u32 as usize;
        }
        if n != data.len() as i64 {
            unsafe { (*d).failed = true };
        }
        n.max(0) as usize
    }

    /// `curl_read` (interface.c:813): a PHP stream or a callback fills the
    /// upload buffer.
    fn fill_read(&mut self, data: &mut [u8]) -> usize {
        let n = data.len();
        // same re-entrancy rule as write_callback: no `&mut self` across the
        // callback (it may re-enter curl_setopt on this handle)
        let d = self as *mut CurlData;
        if let ReadMode::Callback(cb) = &self.read {
            let cb = cb.clone();
            let d = self as *mut CurlData;
            let (arg1, vm) = unsafe { ((*d).read_stream_zval(), (*d).vm) };
            let vm = unsafe { &mut *vm.cast::<Vm<'_>>() };
            let handle = unsafe { (*d).handle_zval() };
            let ret = vm.call_value(&cb, vec![handle, arg1, Zval::Long(n as i64)]);
            if vm.exception.is_some() {
                unsafe { (*d).failed = true };
                return 0;
            }
            return match ret.map(|v| v.deref()) {
                Some(Zval::Str(s)) => {
                    let k = n.min(s.len());
                    data[..k].copy_from_slice(&s[..k]);
                    k
                }
                Some(v) => {
                    let l = vm.to_long_cast(&v);
                    // CURL_READFUNC_ABORT / _PAUSE pass straight through
                    if l < 0 || l == 0x1000_0000 || l == 0x1000_0001 {
                        l as usize
                    } else {
                        (l as usize).min(n)
                    }
                }
                None => 0,
            };
        }
        let vm = unsafe { &mut *(*d).vm.cast::<Vm<'_>>() };
        match &self.read {
            ReadMode::File(res) => {
                let mut kind = res.kind.borrow_mut();
                match &mut *kind {
                    ResourceKind::Stream(s) => match s.read_exact_up_to(n, vm) {
                        Some(b) => {
                            let k = b.len().min(n);
                            data[..k].copy_from_slice(&b[..k]);
                            k
                        }
                        None => {
                            self.failed = true;
                            0
                        }
                    },
                    _ => 0,
                }
            }
            ReadMode::Callback(_) | ReadMode::Direct => 0,
        }
    }

    /// The `$fp` argument of a read callback: the `CURLOPT_INFILE` stream.
    fn read_stream_zval(&self) -> Zval {
        match &self.infile {
            Some(res) => Zval::Resource(res.clone()),
            None => Zval::Null,
        }
    }
}
fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(Easy2::new(CurlData {
        write: WriteMode::Stream,
        header: HeaderMode::Stream,
        read: ReadMode::Direct,
        infile: None,
        write_file_stream: None,
        header_file: None,
        header_in_body: false,
        errno: 0,
        errbuf: Box::new([0; 257]),
        vm: std::ptr::null_mut(),
        handle: None,
        failed: false,
        slot_obj: None,
        headers: std::ptr::null_mut(),
        header_lines: Vec::new(),
        raw: std::ptr::null_mut(),
        private: None,
        postfields: None,
        header_str: None,
        header_out: false,
        mime: None,
        in_callback: false,
        progress: None,
        xferinfo: None,
        debug: None,
        fnmatch: None,
        prereq: None,
        ssh_hostkey: None,
        stderr: None,
        stderr_fp: std::ptr::null_mut(),
        share: None,
        target_url: None,
    })))
}

fn with_easy<R>(o: &ZObj, f: impl FnOnce(&mut Easy2<CurlData>) -> R) -> Option<R> {
    if let Extra::Native(b) = &mut *o.extra.borrow_mut()
        && let Some(e) = b.downcast_mut::<Easy2<CurlData>>()
    {
        return Some(f(e));
    }
    // the handle is detached for a transfer (curl_exec / curl_multi_exec);
    // callbacks may still ask about the same CurlHandle. The pointer is the
    // transfer's own `Easy2`, which is what PHP's `ch` pointer allows too.
    let ptr = DETACHED.with(|d| d.borrow().get(&(o.as_ptr() as usize)).copied())?;
    let e = unsafe { &mut *(ptr as *mut Easy2<CurlData>) };
    Some(f(e))
}

thread_local! {
    /// CurlHandle pointer -> the `Easy2` currently moved out of it
    static DETACHED: RefCell<std::collections::HashMap<usize, usize>> =
        RefCell::new(std::collections::HashMap::new());
}

fn is_curl(o: &ZObj) -> bool {
    if matches!(&*o.extra.borrow(), Extra::Native(b) if b.is::<Easy2<CurlData>>()) {
        return true;
    }
    DETACHED.with(|d| d.borrow().contains_key(&(o.as_ptr() as usize)))
}

/// Argument `n` as a CurlHandle, or the engine's type error.
fn handle_arg(vm: &mut Vm, args: &CallArgs, n: usize) -> Option<ZObj> {
    match arg(args, n - 1) {
        Zval::Obj(o) if is_curl(&o) => Some(o),
        other => {
            vm.arg_type_error(
                n,
                &format!("must be of type CurlHandle, {} given", other.value_name()),
            );
            None
        }
    }
}

/// Detach `o`'s `Easy2` for a transfer. The caller must call
/// `register_detached` once the value sits in its own local, so callbacks can
/// find it again.
fn detach_easy(o: &ZObj) -> Option<Easy2<CurlData>> {
    let mut easy = match std::mem::replace(&mut *o.extra.borrow_mut(), Extra::None) {
        Extra::Native(b) => match b.downcast::<Easy2<CurlData>>() {
            Ok(e) => *e,
            Err(b) => {
                *o.extra.borrow_mut() = Extra::Native(b);
                return None;
            }
        },
        other => {
            *o.extra.borrow_mut() = other;
            return None;
        }
    };
    easy.get_mut().slot_obj = Some(o.as_ptr());
    Some(easy)
}

/// Record where the detached `Easy2` lives (a caller local, valid until the
/// transfer ends).
fn register_detached(o: &ZObj, easy: &mut Easy2<CurlData>) {
    let addr = easy as *mut Easy2<CurlData> as usize;
    DETACHED.with(|d| d.borrow_mut().insert(o.as_ptr() as usize, addr));
}

/// Put a detached handle back (the transfer is over).
fn attach_easy(o: &ZObj, mut easy: Easy2<CurlData>) {
    DETACHED.with(|d| d.borrow_mut().remove(&(o.as_ptr() as usize)));
    easy.get_mut().slot_obj = None;
    *o.extra.borrow_mut() = Extra::Native(Box::new(easy));
}

fn new_handle(vm: &mut Vm) -> Option<ZObj> {
    let ce = vm.find_class(b"CurlHandle")?;
    Some(vm.instantiate_raw(&ce))
}

fn setopt_long(
    easy: &mut Easy2<CurlData>,
    opt: curl_sys::CURLoption,
    v: i64,
) -> curl_sys::CURLcode {
    unsafe { curl_sys::curl_easy_setopt(easy.raw(), opt, v as c_long) }
}

fn setopt_str(
    easy: &mut Easy2<CurlData>,
    opt: curl_sys::CURLoption,
    v: &CStr,
) -> curl_sys::CURLcode {
    unsafe { curl_sys::curl_easy_setopt(easy.raw(), opt, v.as_ptr()) }
}

fn setopt_ptr(
    easy: &mut Easy2<CurlData>,
    opt: curl_sys::CURLoption,
    v: *const c_void,
) -> curl_sys::CURLcode {
    unsafe { curl_sys::curl_easy_setopt(easy.raw(), opt, v) }
}

fn setopt_off(easy: &mut Easy2<CurlData>, opt: curl_sys::CURLoption, v: i64) -> curl_sys::CURLcode {
    unsafe { curl_sys::curl_easy_setopt(easy.raw(), opt, v) }
}

/// `php_curl_option_str`: strings may not contain NUL.
fn c_string(vm: &mut Vm, bytes: &[u8]) -> Option<CString> {
    match CString::new(bytes.to_vec()) {
        Ok(s) => Some(s),
        Err(_) => {
            vm.value_error(format!(
                "{}(): cURL option must not contain any null bytes",
                vm.current_function_name()
            ));
            None
        }
    }
}

/// A stream resource that can be written, with PHP's own error text.
fn writable_stream(vm: &mut Vm, v: &Zval) -> Option<Rc<crate::resource::Resource>> {
    let Zval::Resource(r) = v else {
        vm.type_error(format!(
            "{}(): supplied argument is not a valid File-Handle resource",
            vm.current_function_name()
        ));
        return None;
    };
    let ok = match &*r.kind.borrow() {
        ResourceKind::Stream(s) => s.writable,
        _ => false,
    };
    if !ok {
        vm.value_error(format!(
            "{}(): The provided file handle must be writable",
            vm.current_function_name()
        ));
        return None;
    }
    Some(r.clone())
}

fn write_to(res: &Rc<crate::resource::Resource>, data: &[u8], vm: &mut Vm) -> bool {
    let mut kind = res.kind.borrow_mut();
    match &mut *kind {
        ResourceKind::Stream(s) => s.write(data, vm).is_some(),
        _ => false,
    }
}

/// `_php_curl_verify_handlers`: a stream that was closed while it was still
/// installed is dropped and the handler falls back to libcurl's default.
fn verify_handlers(vm: &mut Vm, e: &mut Easy2<CurlData>, reporterror: bool) {
    verify_handlers_data(vm, e.get_mut(), reporterror)
}

/// The handler half: a stream closed during the transfer (a callback may
/// `fclose` it) falls back to libcurl's default, with PHP's warning.
fn verify_handlers_data(vm: &mut Vm, d: &mut CurlData, reporterror: bool) {
    let gone = |res: &Rc<crate::resource::Resource>| res.is_closed();
    let warn = |vm: &mut Vm, msg: &str| {
        if reporterror {
            vm.warn(format!("{}(): {msg}", vm.current_function_name()));
        }
    };
    if d.write_file_stream.as_ref().is_some_and(gone) {
        warn(
            vm,
            "CURLOPT_FILE resource has gone away, resetting to default",
        );
        d.write_file_stream = None;
        // PHP resets the write *method* to STDOUT as well
        d.write = WriteMode::Stream;
    }
    if d.header_file.as_ref().is_some_and(gone) {
        warn(
            vm,
            "CURLOPT_WRITEHEADER resource has gone away, resetting to default",
        );
        d.header_file = None;
    }
    let infile_gone = d.infile.as_ref().is_some_and(gone);
    if infile_gone {
        warn(
            vm,
            "CURLOPT_INFILE resource has gone away, resetting to default",
        );
        d.infile = None;
        d.read = ReadMode::Direct;
    }
    let stderr_gone = d.stderr.as_ref().is_some_and(gone);
    if stderr_gone {
        warn(
            vm,
            "CURLOPT_STDERR resource has gone away, resetting to stderr",
        );
        d.set_stderr_fp(std::ptr::null_mut());
        d.stderr = None;
        unsafe {
            curl_sys::curl_easy_setopt(d.raw, curl_sys::CURLOPT_STDERR, stderr_file());
        }
    }
}

/// `curl_exec`'s post-transfer `php_stream_flush` of CURLOPT_STDERR: libcurl
/// writes through a dup of the stream's descriptor, so PHP's buffer would
/// otherwise miss the verbose log.
fn flush_stderr(e: &mut Easy2<CurlData>) {
    let fp = e.get_ref().stderr_fp;
    if !fp.is_null() {
        unsafe { libc::fflush(fp) };
    }
}

/// Apply one option. Returns false when it raised or libcurl rejected it.
fn apply_option(
    vm: &mut Vm,
    e: &mut Easy2<CurlData>,
    option: i64,
    value: &Zval,
    from_array: bool,
) -> bool {
    let value = value.deref();
    // PHP handles these itself; libcurl never sees them.
    match option {
        OPT_SAFE_UPLOAD => {
            if !vm.is_true(&value) {
                vm.value_error(format!(
                    "{}(): Disabling safe uploads is no longer supported",
                    vm.current_function_name()
                ));
                return false;
            }
            return true;
        }
        OPT_RETURNTRANSFER => {
            e.get_mut().write = if vm.is_true(&value) {
                WriteMode::Return(Rc::new(RefCell::new(ReturnBuf::new())))
            } else {
                WriteMode::Stream
            };
            return true;
        }
        OPT_PRIVATE => {
            e.get_mut().private = Some(value.clone());
            return true;
        }
        _ => {}
    }
    let known = option_known(option);
    if !known {
        let msg = if from_array {
            "must contain only valid cURL options"
        } else {
            "is not a valid cURL option"
        };
        vm.arg_value_error(2, msg);
        return false;
    }
    let opt = option as curl_sys::CURLoption;
    let code = match option {
        o if o == OPT_URL => {
            // `php_curl_option_url`: with open_basedir set, file:// is off
            if open_basedir_set(vm) {
                let _ = setopt_long(e, curl_sys::CURLOPT_PROTOCOLS, !CURLPROTO_FILE);
            }
            let Some(s) = vm.to_zstr(&value) else {
                return false;
            };
            let Some(cs) = c_string(vm, &s) else {
                return false;
            };
            e.get_mut().target_url = Some(s.as_bytes().to_vec());
            setopt_str(e, opt, &cs)
        }
        o if o == OPT_PROTOCOLS || o == OPT_REDIR_PROTOCOLS => {
            let l = vm.to_long_cast(&value);
            if open_basedir_set(vm) && (l & CURLPROTO_FILE) != 0 {
                vm.warn(format!(
                    "{}(): CURLPROTO_FILE cannot be activated when an open_basedir is set",
                    vm.current_function_name()
                ));
                return false;
            }
            setopt_long(e, opt, l)
        }
        o if o == OPT_HTTPHEADER => {
            let Some(arr) = value.as_arr() else {
                vm.type_error(format!(
                    "{}(): The CURLOPT_HTTPHEADER option must have an array value",
                    vm.current_function_name()
                ));
                return false;
            };
            let mut raw: *mut curl_sys::curl_slist = std::ptr::null_mut();
            let mut lines = Vec::new();
            for (_, v) in arr.iter() {
                let s = vm.to_zstr(&v.deref()).unwrap_or_else(ZStr::empty);
                let Some(cs) = c_string(vm, &s) else {
                    unsafe { curl_sys::curl_slist_free_all(raw) };
                    return false;
                };
                raw = unsafe { curl_sys::curl_slist_append(raw, cs.as_ptr()) };
                lines.push(s.to_vec());
            }
            let d = e.get_mut();
            unsafe { curl_sys::curl_slist_free_all(d.headers) };
            d.headers = raw;
            d.header_lines = lines;
            setopt_ptr(e, opt, raw as *const c_void)
        }
        o if o == OPT_WRITEFUNCTION => {
            if !set_callable(vm, from_array, o, &value, "CURLOPT_WRITEFUNCTION") {
                return false;
            }
            e.get_mut().write = if value.is_null() {
                WriteMode::Stream
            } else {
                WriteMode::Callback(value.clone())
            };
            0
        }
        o if o == OPT_HEADERFUNCTION => {
            if !set_callable(vm, from_array, o, &value, "CURLOPT_HEADERFUNCTION") {
                return false;
            }
            e.get_mut().header = if value.is_null() {
                HeaderMode::Stream
            } else {
                HeaderMode::Callback(value.clone())
            };
            0
        }
        o if o == OPT_READFUNCTION => {
            if !set_callable(vm, from_array, o, &value, "CURLOPT_READFUNCTION") {
                return false;
            }
            e.get_mut().read = if value.is_null() {
                ReadMode::Direct
            } else {
                ReadMode::Callback(value.clone())
            };
            0
        }
        o if o == OPT_DEBUGFUNCTION => {
            return apply_debugfunction(vm, e, o, &value, from_array);
        }
        o if o == OPT_PROGRESSFUNCTION
            || o == OPT_XFERINFOFUNCTION
            || o == OPT_FNMATCH_FUNCTION
            || o == OPT_PREREQFUNCTION
            || o == OPT_SSH_HOSTKEYFUNCTION =>
        {
            let name = option_name(o);
            if !set_callable(vm, from_array, o, &value, &name) {
                return false;
            }
            let cb = if value.is_null() {
                None
            } else {
                Some(value.clone())
            };
            let d = e.get_mut();
            match o {
                OPT_PROGRESSFUNCTION => d.progress = cb,
                OPT_XFERINFOFUNCTION => d.xferinfo = cb,
                OPT_FNMATCH_FUNCTION => d.fnmatch = cb,
                OPT_PREREQFUNCTION => d.prereq = cb,
                _ => d.ssh_hostkey = cb,
            }
            0
        }
        o if o == OPT_FILE || o == OPT_WRITEHEADER || o == OPT_INFILE || o == OPT_STDERR => {
            if value.is_null() {
                if o == OPT_STDERR {
                    set_stderr(e, None);
                    return true;
                }
                let d = e.get_mut();
                match o {
                    OPT_FILE => d.write_file_stream = None,
                    OPT_WRITEHEADER => d.header_file = None,
                    _ => {
                        d.read = ReadMode::Direct;
                        d.infile = None;
                    }
                }
                return true;
            }
            // INFILE only has to be a stream; the others must be writable
            let res = if o == OPT_INFILE {
                match &value {
                    Zval::Resource(r) if matches!(&*r.kind.borrow(), ResourceKind::Stream(_)) => {
                        r.clone()
                    }
                    _ => {
                        vm.type_error(format!(
                            "{}(): supplied argument is not a valid File-Handle resource",
                            vm.current_function_name()
                        ));
                        return false;
                    }
                }
            } else {
                let Some(res) = writable_stream(vm, &value) else {
                    return false;
                };
                res
            };
            if o == OPT_STDERR {
                set_stderr(e, Some(res));
                return true;
            }
            let d = e.get_mut();
            match o {
                OPT_FILE => d.write_file_stream = Some(res),
                OPT_WRITEHEADER => d.header_file = Some(res),
                _ => {
                    // PHP keeps the stream whatever the read method is
                    d.infile = Some(res.clone());
                    if matches!(d.read, ReadMode::Direct) {
                        d.read = ReadMode::File(res);
                    }
                }
            }
            0
        }
        o if o == OPT_POSTFIELDS => {
            if let Some(arr) = value.as_arr() {
                if arr.is_empty() {
                    // no mime for an empty array (curl/curl#6455): an empty body
                    e.get_mut().mime = None;
                    let _ = setopt_ptr(
                        e,
                        curl_sys::CURLOPT_POSTFIELDS,
                        c"".as_ptr() as *const c_void,
                    );
                    setopt_long(e, curl_sys::CURLOPT_POSTFIELDSIZE, 0)
                } else {
                    return build_mime(e, vm, &value, arr);
                }
            } else {
                let s = vm.to_zstr(&value).unwrap_or_else(ZStr::empty);
                e.get_mut().mime = None;
                // CURLOPT_POSTFIELDSIZE before CURLOPT_POSTFIELDS makes libcurl copy
                let _ = setopt_off(e, curl_sys::CURLOPT_COPYPOSTFIELDS, 0);
                let _ = setopt_off(e, curl_sys::CURLOPT_POSTFIELDSIZE, s.len() as i64);
                let ptr = if s.is_empty() {
                    std::ptr::null()
                } else {
                    s.as_ptr() as *const c_void
                };
                setopt_ptr(e, curl_sys::CURLOPT_COPYPOSTFIELDS, ptr)
            }
        }
        o if o == OPT_TIMEOUT || o == OPT_CONNECTTIMEOUT => {
            setopt_long(e, opt, vm.to_long_cast(&value).max(0))
        }
        o if o == OPT_SSL_VERIFYHOST => {
            let mut l = vm.to_long_cast(&value);
            if l == 1 {
                vm.notice(
                    "curl_setopt(): CURLOPT_SSL_VERIFYHOST no longer accepts the value 1, value 2 will be used instead",
                );
                l = 2;
            }
            setopt_long(e, opt, l)
        }
        o if o == OPT_HEADER => {
            // CURLOPT_HEADER prepends the headers to the body (SAPI
            // `curl_write_header` in PHP_CURL_BODY mode)
            e.get_mut().header_in_body = vm.is_true(&value);
            0
        }
        o if o == OPT_INFO_HEADER_OUT => {
            // CURLINFO_HEADER_OUT as a setopt: curl_debug captures the request
            // headers; refused while a user debug callback is installed
            if e.get_ref().debug.is_some() {
                vm.value_error(
                    "CURLINFO_HEADER_OUT option must not be set when the CURLOPT_DEBUGFUNCTION option is set",
                );
                return false;
            }
            let on = vm.is_true(&value);
            e.get_mut().header_out = on;
            let _ = setopt_long(e, curl_sys::CURLOPT_VERBOSE, on as i64);
            0
        }
        o if o == OPT_SHARE => set_option_share(e, &value),
        o if o == OPT_PROTOCOLS_STR || o == OPT_REDIR_PROTOCOLS_STR => {
            let s = vm.to_zstr(&value).unwrap_or_else(ZStr::empty);
            // php_memnistr: a case-insensitive "file" or "all" anywhere
            let lc = s.to_ascii_lowercase();
            if open_basedir_set(vm) && (contains_bytes(&lc, b"file") || contains_bytes(&lc, b"all"))
            {
                vm.warn(format!(
                    "{}(): The FILE protocol cannot be activated when an open_basedir is set",
                    vm.current_function_name()
                ));
                return false;
            }
            let Some(cs) = c_string(vm, &s) else {
                return false;
            };
            setopt_str(e, opt, &cs)
        }
        o if o == OPT_COOKIEFILE
            || o == OPT_COOKIEJAR
            || o == OPT_RANDOM_FILE
            || o == OPT_SSLCERT
            || o == OPT_NETRC_FILE
            || o == OPT_SSH_PRIVATE_KEYFILE
            || o == OPT_SSH_PUBLIC_KEYFILE
            || o == OPT_CRLFILE
            || o == OPT_ISSUERCERT
            || o == OPT_SSH_KNOWNHOSTS =>
        {
            let s = vm.to_zstr(&value).unwrap_or_else(ZStr::empty);
            if !s.is_empty() && crate::builtins::fs::check_open_basedir(vm, &s) {
                return false;
            }
            let Some(cs) = c_string(vm, &s) else {
                return false;
            };
            setopt_str(e, opt, &cs)
        }
        o if o == OPT_INFILESIZE_LARGE
            || o == OPT_MAX_RECV_SPEED_LARGE
            || o == OPT_MAX_SEND_SPEED_LARGE
            || o == OPT_MAXFILESIZE_LARGE
            || o == OPT_TIMEVALUE_LARGE =>
        {
            setopt_off(e, opt, vm.to_long_cast(&value))
        }
        o if o == OPT_POSTREDIR => setopt_long(e, opt, vm.to_long_cast(&value) & 0x7),
        o if o == OPT_BINARYTRANSFER || o == OPT_DNS_USE_GLOBAL_CACHE => 0,
        _ => dispatch_by_type(vm, e, option, opt, &value),
    };
    code == 0
}

fn contains_bytes(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// `PG(open_basedir) && *PG(open_basedir)`.
fn open_basedir_set(vm: &Vm) -> bool {
    vm.ini
        .get(b"open_basedir".as_slice())
        .is_some_and(|v| !v.is_empty())
}

/// curl.h `CURLPROTO_FILE`.
const CURLPROTO_FILE: i64 = 1 << 10;

/// `CURLOPT_DEBUGFUNCTION`: install `curl_debug` (verbose on) and remember the
/// user callback, or turn debugging off entirely when the value is null.
fn apply_debugfunction(
    vm: &mut Vm,
    e: &mut Easy2<CurlData>,
    _o: i64,
    value: &Zval,
    from_array: bool,
) -> bool {
    if !set_callable(
        vm,
        from_array,
        OPT_DEBUGFUNCTION,
        value,
        "CURLOPT_DEBUGFUNCTION",
    ) {
        return false;
    }
    let inner = inner_ptr(e) as *const c_void;
    if value.is_null() {
        let d = e.get_mut();
        d.debug = None;
        if !d.header_out {
            setopt_cb(e, curl_sys::CURLOPT_DEBUGFUNCTION, std::ptr::null());
        }
        return true;
    }
    e.get_mut().debug = Some(value.clone());
    setopt_cb(
        e,
        curl_sys::CURLOPT_DEBUGFUNCTION,
        debug_cb as *const c_void,
    );
    setopt_ptr(e, curl_sys::CURLOPT_DEBUGDATA, inner);
    true
}

/// `php_curl_set_callable_handler`: validate and remember a callback option.
fn set_callable(vm: &mut Vm, from_array: bool, _option: i64, value: &Zval, name: &str) -> bool {
    if value.is_null() {
        return true;
    }
    if vm.is_callable(value, None) {
        return true;
    }
    let argno = 2 + !from_array as usize;
    let what = match value {
        Zval::Str(s) => format!(
            "function \"{}\" not found or invalid function name",
            s.to_string_lossy()
        ),
        Zval::Arr(_) => "array is not a valid callback".to_string(),
        Zval::Obj(_) => "no array or string given".to_string(),
        _ => "no array or string given".to_string(),
    };
    vm.arg_type_error(
        argno,
        &format!("must be a valid callback for option {name}, {what}"),
    );
    false
}

fn option_name(o: i64) -> String {
    consts::CURL_CONSTANTS
        .iter()
        .find(|(_, v)| *v == o)
        .map(|(n, _)| (*n).to_string())
        .unwrap_or_else(|| o.to_string())
}

/// Keep the share alive for as long as libcurl references it.
fn set_option_share(e: &mut Easy2<CurlData>, value: &Zval) -> curl_sys::CURLcode {
    let Zval::Obj(o) = value else {
        return 0;
    };
    let Some(share) = with_share(o, |d| d.share.clone()) else {
        return 0;
    };
    let code = unsafe { curl_sys::curl_easy_setopt(e.raw(), curl_sys::CURLOPT_SHARE, share.0) };
    if code == curl_sys::CURLE_OK {
        e.get_mut().share = Some(share);
    }
    code
}

fn build_mime(e: &mut Easy2<CurlData>, vm: &mut Vm, value: &Zval, arr: &ArrayHandle) -> bool {
    let _ = value;
    let mime = unsafe { curl_mime_init(e.raw()) };
    if mime.is_null() {
        return false;
    }
    let ok = fill_mime(vm, mime, arr);
    if !ok {
        unsafe { curl_mime_free(mime) };
        return false;
    }
    let code = unsafe {
        curl_sys::curl_easy_setopt(
            e.raw(),
            OPT_MIMEPOST as curl_sys::CURLoption,
            mime as *const c_void,
        )
    };
    if code != 0 {
        unsafe { curl_mime_free(mime) };
        return false;
    }
    e.get_mut().mime = Some(Box::new(MimeData { mime }));
    e.get_mut().postfields = Some(value.clone());
    true
}

fn fill_mime(vm: &mut Vm, mime: *mut curl_mime, arr: &ArrayHandle) -> bool {
    for (k, v) in arr.iter() {
        let name = match &*k {
            Key::Int(i) => i.to_string(),
            Key::Str(s) => s.to_string_lossy(),
        };
        let v = v.deref();
        if let Zval::Obj(o) = &v {
            let lc = o.ce().lcname.as_bytes().to_vec();
            if lc == b"curlfile" {
                if !add_curlfile_part(vm, mime, &name, o) {
                    return false;
                }
                continue;
            }
            if lc == b"curlstringfile" {
                if !add_curlstringfile_part(vm, mime, &name, o) {
                    return false;
                }
                continue;
            }
        }
        if let Zval::Arr(inner) = &v {
            for (_, item) in inner.iter() {
                if !add_simple_field(vm, mime, &name, &item.deref()) {
                    return false;
                }
            }
            continue;
        }
        if !add_simple_field(vm, mime, &name, &v) {
            return false;
        }
    }
    true
}

/// `ZSTR_VAL` handed to a C API: everything up to the first NUL.
fn zcstr(b: &[u8]) -> CString {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    CString::new(&b[..end]).unwrap_or_default()
}

fn add_simple_field(vm: &mut Vm, mime: *mut curl_mime, name: &str, value: &Zval) -> bool {
    let cname = zcstr(name.as_bytes());
    let s = vm.to_zstr(value).unwrap_or_else(ZStr::empty);
    let part = unsafe { curl_mime_addpart(mime) };
    if part.is_null() {
        return false;
    }
    unsafe {
        if curl_mime_name(part, cname.as_ptr()) != 0 {
            return false;
        }
        if curl_mime_data(part, s.as_ptr() as *const c_char, s.len()) != 0 {
            return false;
        }
    }
    true
}

/// Read the `name`/`mime`/`postname` property of a CURLFile as a string.
fn curlfile_prop(vm: &mut Vm, o: &ZObj, name: &str) -> Option<ZStr> {
    let scope = vm.find_class(b"CURLFile");
    let v = vm.read_property(o, &ZStr::from(name), scope.as_ref(), false);
    match v.deref() {
        Zval::Str(s) => Some(s),
        _ => None,
    }
}

fn add_curlfile_part(vm: &mut Vm, mime: *mut curl_mime, name: &str, o: &ZObj) -> bool {
    let Some(filename) = curlfile_prop(vm, o, "name") else {
        vm.warn(format!(
            "{}(): Invalid filename for key {name}",
            vm.current_function_name()
        ));
        return true;
    };
    if crate::builtins::fs::check_open_basedir(vm, &filename) {
        return false;
    }
    let mime_type = curlfile_prop(vm, o, "mime")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ZStr::from("application/octet-stream"));
    let postname = curlfile_prop(vm, o, "postname").filter(|s| !s.is_empty());
    // `php_stream_open_wrapper(path, "rb", STREAM_MUST_SEEK)`: a missing file
    // leaves the part as a plain string field
    let opened = crate::builtins::streams::open_wrapper_as(
        vm,
        &filename,
        b"rb",
        true,
        false,
        "curl_mime_data_cb",
        &None,
    );
    let cname = zcstr(name.as_bytes());
    let part = unsafe { curl_mime_addpart(mime) };
    if part.is_null() {
        return false;
    }
    let shown = postname
        .as_ref()
        .map(|s| s.to_vec())
        .unwrap_or(filename.to_vec());
    let cfile = zcstr(&shown);
    let ctype = zcstr(&mime_type);
    match opened {
        Some(o) => {
            let mut stream = o.into_stream(vm, &filename, true, false, "curl_mime_data_cb");
            let _size = stream_size(&stream).unwrap_or(-1);
            // libcurl's read callback cannot reach the VM, so the part reads
            // from a buffer filled up front (PHP streams it lazily instead)
            let mut data = Vec::new();
            loop {
                match stream.read_exact_up_to(8192, vm) {
                    Some(b) if b.is_empty() => break,
                    Some(b) => data.extend_from_slice(&b),
                    None => break,
                }
            }
            unsafe {
                if curl_mime_name(part, cname.as_ptr()) != 0
                    || curl_mime_data(part, data.as_ptr() as *const c_char, data.len()) != 0
                    || curl_mime_filename(part, cfile.as_ptr()) != 0
                    || curl_mime_type(part, ctype.as_ptr()) != 0
                {
                    return false;
                }
            }
        }
        None => {
            // no stream: the part is the file name string itself
            unsafe {
                if curl_mime_name(part, cname.as_ptr()) != 0
                    || curl_mime_data(part, filename.as_ptr() as *const c_char, filename.len()) != 0
                    || curl_mime_filename(part, cfile.as_ptr()) != 0
                    || curl_mime_type(part, ctype.as_ptr()) != 0
                {
                    return false;
                }
            }
        }
    }
    true
}

fn stream_size(s: &crate::resource::Stream) -> Option<i64> {
    match &s.data {
        crate::resource::StreamData::File(f) => f.metadata().ok().map(|m| m.len() as i64),
        crate::resource::StreamData::Memory { buf, .. } => Some(buf.len() as i64),
        _ => None,
    }
}

fn add_curlstringfile_part(vm: &mut Vm, mime: *mut curl_mime, name: &str, o: &ZObj) -> bool {
    let scope = vm.find_class(b"CURLStringFile");
    let read = |vm: &mut Vm, prop: &str| {
        let v = vm.read_property(o, &ZStr::from(prop), scope.as_ref(), false);
        match v.deref() {
            Zval::Str(s) => Some(s),
            _ => None,
        }
    };
    let Some(data) = read(vm, "data") else {
        return false;
    };
    let Some(postname) = read(vm, "postname") else {
        return false;
    };
    let mime_type = read(vm, "mime").unwrap_or_else(|| ZStr::from("application/octet-stream"));
    let (cname, cfile, ctype) = (zcstr(name.as_bytes()), zcstr(&postname), zcstr(&mime_type));
    let part = unsafe { curl_mime_addpart(mime) };
    if part.is_null() {
        return false;
    }
    unsafe {
        curl_mime_name(part, cname.as_ptr()) == 0
            && curl_mime_data(part, data.as_ptr() as *const c_char, data.len()) == 0
            && curl_mime_filename(part, cfile.as_ptr()) == 0
            && curl_mime_type(part, ctype.as_ptr()) == 0
    }
}

fn option_known(option: i64) -> bool {
    // CURLINFO_HEADER_OUT is also a setopt option (interface.c:2260)
    option == OPT_INFO_HEADER_OUT
        || consts::CURL_CONSTANTS
            .iter()
            .any(|(n, v)| n.starts_with("CURLOPT_") && *v == option)
}

/// Generic fallback: libcurl's type tag says whether the value is a long, a
/// string or an off_t. Options that need a list, a blob or a callback are not
/// handled here.
fn dispatch_by_type(
    vm: &mut Vm,
    e: &mut Easy2<CurlData>,
    option: i64,
    opt: curl_sys::CURLoption,
    value: &Zval,
) -> curl_sys::CURLcode {
    let base = option - (option % 10_000);
    match base {
        TYPE_LONG => setopt_long(e, opt, vm.to_long_cast(value)),
        TYPE_STRING => {
            if value.is_null() {
                return setopt_ptr(e, opt, std::ptr::null());
            }
            let s = vm.to_zstr(value).unwrap_or_else(ZStr::empty);
            let Some(cs) = c_string(vm, &s) else {
                return curl_sys::CURLE_BAD_FUNCTION_ARGUMENT;
            };
            setopt_str(e, opt, &cs)
        }
        TYPE_OFF_T => setopt_off(e, opt, vm.to_long_cast(value)),
        TYPE_BLOB => {
            #[repr(C)]
            struct CurlBlob {
                data: *const c_void,
                len: usize,
                flags: std::ffi::c_uint,
            }
            const CURL_BLOB_COPY: std::ffi::c_uint = 1;
            if value.is_null() {
                unsafe { curl_sys::curl_easy_setopt(e.raw(), opt, std::ptr::null::<c_void>()) }
            } else {
                let Some(bytes) = vm.to_zstr(value) else {
                    return curl_sys::CURLE_BAD_FUNCTION_ARGUMENT;
                };
                let blob = CurlBlob {
                    data: bytes.as_bytes().as_ptr().cast(),
                    len: bytes.as_bytes().len(),
                    flags: CURL_BLOB_COPY,
                };
                unsafe { curl_sys::curl_easy_setopt(e.raw(), opt, &blob as *const CurlBlob) }
            }
        }
        TYPE_FUNCTION => {
            // shortcut: callback options beyond those handled above are not implemented
            curl_sys::CURLE_UNKNOWN_OPTION
        }
        _ => curl_sys::CURLE_UNKNOWN_OPTION,
    }
}

/// The curl crate keeps `Easy2`'s raw handle in a private field, and
/// `curl_easy_duphandle` is the only way a copy keeps the options libcurl
/// stored itself. This mirrors `curl::easy::handler::Inner` (curl 0.4.51) so
/// the duplicated handle can replace the fresh one.
/// shortcut: field layout is the crate's private struct for curl 0.4.51 only;
/// if curl is bumped and Inner changes, this misreads silently (memory
/// corruption, no compile error) — re-verify against the crate source.
#[allow(dead_code)] // the fields exist to match the layout, not to be read
struct EasyInner {
    handle: *mut curl_sys::CURL,
    header_list: Option<curl::easy::List>,
    resolve_list: Option<curl::easy::List>,
    connect_to_list: Option<curl::easy::List>,
    proxy_header_list: Option<curl::easy::List>,
    form: Option<curl::easy::Form>,
    error_buf: Box<std::cell::UnsafeCell<[u8]>>,
    handler: CurlData,
}

fn inner_ptr(e: &mut Easy2<CurlData>) -> *mut EasyInner {
    // Easy2 is { inner: Box<Inner> }, so the first word is the box pointer
    unsafe { *(e as *mut Easy2<CurlData> as *mut *mut EasyInner) }
}

/// Hand `easy` the duplicated raw handle and throw away the fresh one it came
/// with. The fresh handle's callbacks point into its own memory, so cleaning it
/// up now would free that memory while the duplicate still references it; the
/// duplicate's own callbacks are reinstalled afterwards.
fn adopt_dup(mut easy: Easy2<CurlData>, dup: *mut curl_sys::CURL) -> Easy2<CurlData> {
    let old = std::mem::replace(&mut unsafe { &mut *inner_ptr(&mut easy) }.handle, dup);
    unsafe { curl_sys::curl_easy_cleanup(old) };
    easy.get_mut().raw = dup;
    easy.get_mut().headers = std::ptr::null_mut();
    install_callbacks(&mut easy);
    // duphandle copies the crate's callback data pointers, which still point at
    // the source handle's Inner; repoint them all at this one
    let inner = inner_ptr(&mut easy) as *const c_void;
    for opt in [
        curl_sys::CURLOPT_WRITEDATA,
        curl_sys::CURLOPT_READDATA,
        curl_sys::CURLOPT_SEEKDATA,
        curl_sys::CURLOPT_PROGRESSDATA,
        curl_sys::CURLOPT_DEBUGDATA,
        curl_sys::CURLOPT_SSL_CTX_DATA,
        curl_sys::CURLOPT_OPENSOCKETDATA,
    ] {
        setopt_ptr(&mut easy, opt, inner);
    }
    easy
}

/// `CURLOPT_HEADERFUNCTION`. The curl crate's own only accepts or rejects a
/// header, so a short callback return would be reported as a wrapped length.
/// This one returns the byte count, which is what libcurl checks.
extern "C" fn header_cb(
    buffer: *mut c_char,
    size: usize,
    nitems: usize,
    user: *mut c_void,
) -> usize {
    let len = size * nitems;
    let data = unsafe { std::slice::from_raw_parts(buffer as *const u8, len) };
    let d = unsafe { &mut (*(user as *mut EasyInner)).handler };
    d.deliver(data, false)
}

/// Point libcurl at the handle's error buffer (`CURLOPT_ERRORBUFFER`) and at
/// the header callback that reports the real byte count.
fn install_callbacks(e: &mut Easy2<CurlData>) {
    let p = e.get_mut().errbuf.as_mut_ptr();
    setopt_ptr(e, curl_sys::CURLOPT_ERRORBUFFER, p as *const c_void);
    let inner = inner_ptr(e) as *const c_void;
    setopt_ptr(
        e,
        curl_sys::CURLOPT_HEADERFUNCTION,
        header_cb as *const c_void,
    );
    setopt_ptr(e, curl_sys::CURLOPT_HEADERDATA, inner);
}

fn curl_init(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = new_handle(vm) else {
        return Zval::Bool(false);
    };
    with_easy(&o, |e| {
        e.get_mut().raw = e.raw();
        install_callbacks(e);
        // libcurl's default is unlimited; PHP caps it, and the cap changes the
        // error text for a missing URL ("No URL set" vs the generic message)
        setopt_long(e, curl_sys::CURLOPT_MAXREDIRS, 20);
    });
    if has_arg(args, 0) && !arg(args, 0).is_null() {
        let url = arg(args, 0);
        let failed = with_easy(&o, |e| {
            let opt = OPT_URL;
            !apply_option(vm, e, opt, &url, false)
        })
        .unwrap_or(true);
        if failed {
            return Zval::Bool(false);
        }
    }
    Zval::Obj(o)
}

/// `curl_copy_handle`: libcurl copies the options (`curl_easy_duphandle`), PHP
/// copies the write and header handlers. The curl crate's callbacks stay with
/// the fresh handle, so they keep delivering into the copy's own handler.
fn curl_copy_handle(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(src) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let Some(o) = new_handle(vm) else {
        return Zval::Bool(false);
    };
    copy_into(vm, &src, &o);
    Zval::Obj(o)
}

/// Clone/copy: duplicate the raw handle and copy PHP's own handler state.
fn copy_into(vm: &mut Vm, src: &ZObj, dst: &ZObj) {
    let dup = with_easy(src, |e| unsafe { curl_sys::curl_easy_duphandle(e.raw()) });
    let Some(dup) = dup.filter(|p| !p.is_null()) else {
        vm.warn("Cannot duplicate cURL handle");
        return;
    };
    // lift the handle out so the duplicated raw handle can replace the fresh one
    let extra = std::mem::replace(&mut *dst.extra.borrow_mut(), Extra::None);
    let Extra::Native(b) = extra else {
        unsafe { curl_sys::curl_easy_cleanup(dup) };
        return;
    };
    let Some(easy) = b.downcast::<Easy2<CurlData>>().ok() else {
        unsafe { curl_sys::curl_easy_cleanup(dup) };
        return;
    };
    *dst.extra.borrow_mut() = Extra::Native(Box::new(adopt_dup(*easy, dup)));
    copy_handlers(vm, src, dst);
}

fn copy_handlers(vm: &mut Vm, src: &ZObj, dst: &ZObj) {
    // `curl_easy_duphandle` shares the HTTPHEADER slist with the source, which
    // frees it; give the copy its own list from the recorded lines
    let lines = with_easy(src, |e| e.get_ref().header_lines.clone()).unwrap_or_default();
    if !lines.is_empty() {
        with_easy(dst, |e| {
            let mut raw: *mut curl_sys::curl_slist = std::ptr::null_mut();
            for l in &lines {
                raw = unsafe { curl_sys::curl_slist_append(raw, zcstr(l).as_ptr()) };
            }
            let d = e.get_mut();
            unsafe { curl_sys::curl_slist_free_all(d.headers) };
            d.headers = raw;
            d.header_lines = lines.clone();
            setopt_ptr(e, curl_sys::CURLOPT_HTTPHEADER, raw as *const c_void);
        });
    }
    let stderr = with_easy(src, |e| e.get_ref().stderr.clone()).flatten();
    with_easy(dst, |e| {
        set_stderr(e, stderr);
    });
    // `_php_setup_easy_copy_handlers`: the PHP-side handlers and callbacks
    let state = with_easy(src, |e| {
        let d = e.get_ref();
        (
            d.write.clone(),
            d.header.clone(),
            d.read.clone(),
            d.private.clone(),
            d.postfields.clone(),
            [
                d.progress.clone(),
                d.xferinfo.clone(),
                d.debug.clone(),
                d.fnmatch.clone(),
                d.prereq.clone(),
                d.ssh_hostkey.clone(),
            ],
            d.header_out,
            d.write_file_stream.clone(),
            d.header_file.clone(),
            d.header_in_body,
            d.infile.clone(),
        )
    });
    if let Some((write, header, read_, private, postfields, cbs, header_out, wf, hf, hib, infile)) =
        state
    {
        with_easy(dst, |e| {
            let d = e.get_mut();
            // RETURNTRANSFER keeps its mode but not the source's buffer
            d.write = match write {
                WriteMode::Return(_) => WriteMode::Return(Rc::new(RefCell::new(ReturnBuf::new()))),
                w => w,
            };
            d.header = header;
            d.read = read_;
            d.infile = infile;
            d.private = private;
            d.postfields = postfields.clone();
            let [progress, xferinfo, debug, fnmatch, prereq, ssh_hostkey] = cbs;
            d.progress = progress;
            d.xferinfo = xferinfo;
            d.debug = debug;
            d.fnmatch = fnmatch;
            d.prereq = prereq;
            d.ssh_hostkey = ssh_hostkey;
            d.header_out = header_out;
            d.write_file_stream = wf;
            d.header_file = hf;
            d.header_in_body = hib;
        });
        // a POSTFIELDS array becomes a fresh mime structure on the copy
        if let Some(Zval::Arr(arr)) = postfields {
            let arr = arr.clone();
            with_easy(dst, |e| {
                build_mime(e, vm, &Zval::arr((*arr).clone()), &arr);
            });
        }
        // the C callbacks point at the new handle's own Inner
        with_easy(dst, install_transfer_callbacks);
    }
}

fn curl_setopt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let option = vm.to_long_cast(&arg(args, 1));
    let value = arg(args, 2);
    let ok = with_easy(&o, |e| apply_option(vm, e, option, &value, false)).unwrap_or(false);
    Zval::Bool(ok && vm.exception.is_none())
}

fn curl_setopt_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let Some(arr) = arg(args, 1).as_arr().cloned() else {
        vm.arg_type_error(2, "must be of type array");
        return Zval::Bool(false);
    };
    for (k, v) in arr.iter() {
        let option = match &*k {
            Key::Int(i) => *i,
            Key::Str(_) => {
                vm.arg_value_error(2, "contains an invalid cURL option");
                return Zval::Bool(false);
            }
        };
        let value = v.clone();
        let ok = with_easy(&o, |e| apply_option(vm, e, option, &value, true)).unwrap_or(false);
        if !ok || vm.exception.is_some() {
            return Zval::Bool(false);
        }
    }
    Zval::Bool(true)
}

fn curl_exec(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    if vm.sandbox.is_some() {
        let url = with_easy(&o, |e| e.get_ref().target_url.clone()).flatten();
        let ok = match url {
            Some(u) if u.len() >= 7 && u[..7].eq_ignore_ascii_case(b"file://") => {
                crate::sandbox::check_fs(vm, &u[7..], false)
            }
            Some(u) => {
                let host = crate::sandbox::extract_url_host(&u);
                crate::sandbox::check_net(vm, &host)
            }
            None => crate::sandbox::check_net(vm, b""),
        };
        if !ok {
            return Zval::Bool(false);
        }
    }
    with_easy(&o, |e| verify_handlers(vm, e, true));
    // Lift the handle out of the object for the transfer: callbacks fire with
    // `&mut self` and PHP lets them call back into the same handle, which would
    // double-borrow the slot's RefCell if the Easy2 stayed in it.
    let Some(mut easy) = detach_easy(&o) else {
        return Zval::Bool(false);
    };
    register_detached(&o, &mut easy);
    {
        let d = easy.get_mut();
        if let WriteMode::Return(buf) = &d.write {
            // smart_str_free at the start of curl_exec
            buf.borrow_mut().clear();
        }
        d.errno = 0;
        d.errbuf.fill(0);
        d.failed = false;
        d.header_str = None;
        d.vm = std::ptr::from_mut(vm).cast();
        d.handle = Some(o.clone());
    }
    install_transfer_callbacks(&mut easy);
    let result = easy.perform();
    flush_stderr(&mut easy);
    let failed = {
        let d = easy.get_mut();
        d.vm = std::ptr::null_mut();
        d.handle = None;
        d.failed
    };
    attach_easy(&o, easy);
    match result {
        Ok(()) if !failed => {
            let buf = with_easy(&o, |e| match &e.get_ref().write {
                WriteMode::Return(b) => Some(b.borrow().as_slice().to_vec()),
                _ => None,
            });
            match buf.flatten() {
                Some(b) => Zval::from(b),
                None => Zval::Bool(true),
            }
        }
        Err(err) => {
            with_easy(&o, |e| e.get_mut().errno = err.code() as i32);
            Zval::Bool(false)
        }
        // a callback rejected the data: libcurl reports success, PHP false
        Ok(()) => Zval::Bool(false),
    }
}

/// Install the C-level transfer callbacks the curl crate does not model
/// (progress, xferinfo, debug, ...). They all receive the `Easy2`'s `Inner`
/// as `userdata`, the same pointer the write/header hooks use.
fn install_transfer_callbacks(e: &mut Easy2<CurlData>) {
    // the userdata is the `Easy2` this transfer drives (`handler_of`)
    let inner = e as *mut Easy2<CurlData> as *const c_void;
    let d = e.get_mut();
    let (progress, xferinfo, debug, fnmatch, prereq, hostkey) = (
        d.progress.is_some(),
        d.xferinfo.is_some(),
        d.debug.is_some() || d.header_out,
        d.fnmatch.is_some(),
        d.prereq.is_some(),
        d.ssh_hostkey.is_some(),
    );
    if xferinfo {
        setopt_cb(
            e,
            OPT_XFERINFOFUNCTION as curl_sys::CURLoption,
            xferinfo_cb as *const c_void,
        );
        setopt_ptr(e, OPT_XFERINFODATA as curl_sys::CURLoption, inner);
    } else if progress {
        setopt_cb(
            e,
            OPT_PROGRESSFUNCTION as curl_sys::CURLoption,
            progress_cb as *const c_void,
        );
        setopt_ptr(e, OPT_XFERINFODATA as curl_sys::CURLoption, inner);
    }
    if debug {
        setopt_cb(
            e,
            curl_sys::CURLOPT_DEBUGFUNCTION,
            debug_cb as *const c_void,
        );
        setopt_ptr(e, curl_sys::CURLOPT_DEBUGDATA, inner);
    } else {
        setopt_cb(e, curl_sys::CURLOPT_DEBUGFUNCTION, std::ptr::null());
    }
    if fnmatch {
        setopt_cb(
            e,
            OPT_FNMATCH_FUNCTION as curl_sys::CURLoption,
            fnmatch_cb as *const c_void,
        );
        setopt_data(e, OPT_FNMATCH_DATA as curl_sys::CURLoption, inner);
    }
    if prereq {
        let cb: unsafe extern "C" fn(*mut c_void, *mut c_char, *mut c_char, c_int, c_int) -> c_int =
            prereq_cb;
        setopt_cb(
            e,
            OPT_PREREQFUNCTION as curl_sys::CURLoption,
            cb as *const c_void,
        );
        setopt_data(e, OPT_PREREQDATA as curl_sys::CURLoption, inner);
    }
    if hostkey {
        setopt_cb(
            e,
            OPT_SSH_HOSTKEYFUNCTION as curl_sys::CURLoption,
            ssh_hostkey_cb as *const c_void,
        );
        setopt_data(e, OPT_SSH_HOSTKEYDATA as curl_sys::CURLoption, inner);
    }
}

/// `curl_easy_setopt` for a variadic function-pointer option. libcurl reads
/// the argument as a `void *`, so the function pointer goes through a
/// `*const c_void` the same way the crate's own setters pass it.
fn setopt_cb(e: &mut Easy2<CurlData>, opt: curl_sys::CURLoption, p: *const c_void) {
    let raw = unsafe { &*inner_ptr(e) }.handle;
    unsafe {
        let _: curl_sys::CURLcode = curl_sys::curl_easy_setopt(raw, opt, p);
    }
}

/// `curl_easy_setopt` with a value that is not a pointer, used for the
/// callback-data options so no vararg promotion can widen it.
fn setopt_data(e: &mut Easy2<CurlData>, opt: curl_sys::CURLoption, p: *const c_void) {
    let raw = unsafe { &*inner_ptr(e) }.handle;
    unsafe {
        let _: curl_sys::CURLcode = curl_sys::curl_easy_setopt(raw, opt, p);
    }
}

/// The transfer callbacks receive the address of the detached `Easy2` local
/// (`Inner` is its first word); `Easy2::get_mut` is the safe way back.
fn handler_of<'a>(user: *mut c_void) -> &'a mut CurlData {
    let easy = unsafe { &mut *(user as *mut Easy2<CurlData>) };
    easy.get_mut()
}
extern "C" fn xferinfo_cb(
    user: *mut c_void,
    dltotal: i64,
    dlnow: i64,
    ultotal: i64,
    ulnow: i64,
) -> c_int {
    let d = handler_of(user);
    let Some(cb) = d.xferinfo.clone() else {
        return 0;
    };
    let vm = unsafe { &mut *d.vm.cast::<Vm<'_>>() };
    let was = d.in_callback;
    d.in_callback = true;
    let ret = vm.call_value(
        &cb,
        vec![
            d.handle_zval(),
            Zval::Long(dltotal),
            Zval::Long(dlnow),
            Zval::Long(ultotal),
            Zval::Long(ulnow),
        ],
    );
    handler_of(user).in_callback = was;
    if vm.exception.is_some() {
        handler_of(user).failed = true;
        return 0;
    }
    match ret.map(|v| vm.to_long_cast(&v)) {
        Some(n) if n != 0 => 1,
        _ => 0,
    }
}

extern "C" fn progress_cb(
    user: *mut c_void,
    dltotal: f64,
    dlnow: f64,
    ultotal: f64,
    ulnow: f64,
) -> c_int {
    let d = handler_of(user);
    let Some(cb) = d.progress.clone() else {
        return 0;
    };
    let vm = unsafe { &mut *d.vm.cast::<Vm<'_>>() };
    let was = d.in_callback;
    d.in_callback = true;
    let ret = vm.call_value(
        &cb,
        vec![
            d.handle_zval(),
            Zval::Long(dltotal as i64),
            Zval::Long(dlnow as i64),
            Zval::Long(ultotal as i64),
            Zval::Long(ulnow as i64),
        ],
    );
    handler_of(user).in_callback = was;
    if vm.exception.is_some() {
        handler_of(user).failed = true;
        return 0;
    }
    match ret.map(|v| vm.to_long_cast(&v)) {
        Some(n) if n != 0 => 1,
        _ => 0,
    }
}

extern "C" fn debug_cb(
    _handle: *mut curl_sys::CURL,
    kind: c_int,
    data: *mut c_char,
    size: usize,
    user: *mut c_void,
) -> c_int {
    let d = handler_of(user);
    let bytes = if data.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(data as *const u8, size) }.to_vec()
    };
    // `curl_debug` implicitly stores the outgoing request headers
    if kind == 2 {
        d.header_str = Some(Zval::from(bytes.clone()));
    }
    let Some(cb) = d.debug.clone() else {
        return 0;
    };
    let vm = unsafe { &mut *d.vm.cast::<Vm<'_>>() };
    let was = d.in_callback;
    d.in_callback = true;
    vm.call_value(
        &cb,
        vec![d.handle_zval(), Zval::Long(kind as i64), Zval::from(bytes)],
    );
    handler_of(user).in_callback = was;
    if vm.exception.is_some() {
        handler_of(user).failed = true;
    }
    0
}

extern "C" fn fnmatch_cb(
    user: *mut c_void,
    pattern: *const c_char,
    string: *const c_char,
) -> c_int {
    let d = handler_of(user);
    let Some(cb) = d.fnmatch.clone() else {
        return -1;
    };
    let vm = unsafe { &mut *d.vm.cast::<Vm<'_>>() };
    let p = unsafe { CStr::from_ptr(pattern) }.to_bytes().to_vec();
    let s = unsafe { CStr::from_ptr(string) }.to_bytes().to_vec();
    let ret = vm.call_value(&cb, vec![d.handle_zval(), Zval::from(p), Zval::from(s)]);
    if vm.exception.is_some() {
        handler_of(user).failed = true;
        return -1;
    }
    ret.map(|v| vm.to_long_cast(&v) as c_int).unwrap_or(-1)
}

extern "C" fn prereq_cb(
    user: *mut c_void,
    primary_ip: *mut c_char,
    local_ip: *mut c_char,
    primary_port: c_int,
    local_port: c_int,
) -> c_int {
    let d = handler_of(user);
    let Some(cb) = d.prereq.clone() else {
        return 0;
    };
    let vm = unsafe { &mut *d.vm.cast::<Vm<'_>>() };
    let ip = |p: *mut c_char| {
        if p.is_null() {
            Vec::new()
        } else {
            unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
        }
    };
    let ret = vm.call_value(
        &cb,
        vec![
            d.handle_zval(),
            Zval::from(ip(primary_ip)),
            Zval::from(ip(local_ip)),
            Zval::Long(primary_port as i64),
            Zval::Long(local_port as i64),
        ],
    );
    if vm.exception.is_some() {
        handler_of(user).failed = true;
        return 0;
    }
    match ret.map(|v| v.deref()) {
        Some(Zval::Long(n)) if n == 0 || n == 1 => n as c_int,
        Some(Zval::Long(_)) => {
            vm.value_error(
                "The CURLOPT_PREREQFUNCTION callback must return either CURL_PREREQFUNC_OK or CURL_PREREQFUNC_ABORT",
            );
            0
        }
        _ => {
            vm.type_error(
                "The CURLOPT_PREREQFUNCTION callback must return either CURL_PREREQFUNC_OK or CURL_PREREQFUNC_ABORT",
            );
            0
        }
    }
}

extern "C" fn ssh_hostkey_cb(
    user: *mut c_void,
    keytype: c_int,
    key: *const c_char,
    keylen: usize,
) -> c_int {
    let d = handler_of(user);
    let Some(cb) = d.ssh_hostkey.clone() else {
        return 1;
    };
    let vm = unsafe { &mut *d.vm.cast::<Vm<'_>>() };
    let bytes = if key.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(key.cast::<u8>(), keylen) }.to_vec()
    };
    let ret = vm.call_value(
        &cb,
        vec![
            d.handle_zval(),
            Zval::Long(keytype as i64),
            Zval::from(bytes),
            Zval::Long(keylen as i64),
        ],
    );
    if vm.exception.is_some() {
        handler_of(user).failed = true;
        return 1;
    }
    match ret.map(|v| v.deref()) {
        Some(Zval::Long(n)) if n == 0 || n == 1 => n as c_int,
        _ => {
            vm.plain_error(
                "The CURLOPT_SSH_HOSTKEYFUNCTION callback must return either CURLKHMATCH_OK or CURLKHMATCH_MISMATCH",
            );
            1
        }
    }
}

fn getinfo_string(easy: &Easy2<CurlData>, info: curl_sys::CURLINFO) -> Option<Option<String>> {
    unsafe {
        let mut p: *mut c_char = std::ptr::null_mut();
        if curl_sys::curl_easy_getinfo(easy.raw(), info, &mut p) != 0 {
            return None;
        }
        if p.is_null() {
            Some(None)
        } else {
            Some(Some(CStr::from_ptr(p).to_string_lossy().into_owned()))
        }
    }
}

fn getinfo_long(easy: &Easy2<CurlData>, info: curl_sys::CURLINFO) -> Option<i64> {
    unsafe {
        let mut v: c_long = 0;
        if curl_sys::curl_easy_getinfo(easy.raw(), info, &mut v) != 0 {
            return None;
        }
        Some(v as i64)
    }
}

fn getinfo_double(easy: &Easy2<CurlData>, info: curl_sys::CURLINFO) -> Option<f64> {
    unsafe {
        let mut v: c_double = 0.0;
        if curl_sys::curl_easy_getinfo(easy.raw(), info, &mut v) != 0 {
            return None;
        }
        Some(v)
    }
}

fn getinfo_off(easy: &Easy2<CurlData>, info: curl_sys::CURLINFO) -> Option<i64> {
    unsafe {
        let mut v: i64 = 0;
        if curl_sys::curl_easy_getinfo(easy.raw(), info, &mut v) != 0 {
            return None;
        }
        Some(v)
    }
}

/// `curl_getinfo` with no option: the fixed key list (interface.c:2483).
fn getinfo_all(easy: &Easy2<CurlData>) -> ZArray {
    let mut a = ZArray::new();
    // CAAS (interface.c): a NULL libcurl string becomes "", not null
    let s = |a: &mut ZArray, k: &str, info| {
        if let Some(v) = getinfo_string(easy, info) {
            a.set(Key::from(k), Zval::from(v.unwrap_or_default()));
        }
    };
    let l = |a: &mut ZArray, k: &str, info| {
        if let Some(v) = getinfo_long(easy, info) {
            a.set(Key::from(k), Zval::Long(v));
        }
    };
    let d = |a: &mut ZArray, k: &str, info| {
        if let Some(v) = getinfo_double(easy, info) {
            a.set(Key::from(k), Zval::Double(v));
        }
    };
    let o = |a: &mut ZArray, k: &str, info| {
        if let Some(v) = getinfo_off(easy, info) {
            a.set(Key::from(k), Zval::Long(v));
        }
    };
    s(&mut a, "url", curl_sys::CURLINFO_EFFECTIVE_URL);
    // content_type is null when libcurl has none, unlike the other strings
    if let Some(v) = getinfo_string(easy, curl_sys::CURLINFO_CONTENT_TYPE) {
        a.set(
            Key::from("content_type"),
            v.map(Zval::from).unwrap_or(Zval::Null),
        );
    }
    l(&mut a, "http_code", curl_sys::CURLINFO_RESPONSE_CODE);
    l(&mut a, "header_size", curl_sys::CURLINFO_HEADER_SIZE);
    l(&mut a, "request_size", curl_sys::CURLINFO_REQUEST_SIZE);
    l(&mut a, "filetime", curl_sys::CURLINFO_FILETIME);
    l(
        &mut a,
        "ssl_verify_result",
        curl_sys::CURLINFO_SSL_VERIFYRESULT,
    );
    l(&mut a, "redirect_count", curl_sys::CURLINFO_REDIRECT_COUNT);
    d(&mut a, "total_time", curl_sys::CURLINFO_TOTAL_TIME);
    d(
        &mut a,
        "namelookup_time",
        curl_sys::CURLINFO_NAMELOOKUP_TIME,
    );
    d(&mut a, "connect_time", curl_sys::CURLINFO_CONNECT_TIME);
    d(
        &mut a,
        "pretransfer_time",
        curl_sys::CURLINFO_PRETRANSFER_TIME,
    );
    d(&mut a, "size_upload", curl_sys::CURLINFO_SIZE_UPLOAD);
    d(&mut a, "size_download", curl_sys::CURLINFO_SIZE_DOWNLOAD);
    d(&mut a, "speed_download", curl_sys::CURLINFO_SPEED_DOWNLOAD);
    d(&mut a, "speed_upload", curl_sys::CURLINFO_SPEED_UPLOAD);
    d(
        &mut a,
        "download_content_length",
        curl_sys::CURLINFO_CONTENT_LENGTH_DOWNLOAD,
    );
    d(
        &mut a,
        "upload_content_length",
        curl_sys::CURLINFO_CONTENT_LENGTH_UPLOAD,
    );
    d(
        &mut a,
        "starttransfer_time",
        curl_sys::CURLINFO_STARTTRANSFER_TIME,
    );
    d(&mut a, "redirect_time", curl_sys::CURLINFO_REDIRECT_TIME);
    s(&mut a, "redirect_url", curl_sys::CURLINFO_REDIRECT_URL);
    s(&mut a, "primary_ip", curl_sys::CURLINFO_PRIMARY_IP);
    if let Some(certs) = certinfo(easy) {
        a.set(Key::from("certinfo"), certs);
    }
    l(&mut a, "primary_port", curl_sys::CURLINFO_PRIMARY_PORT);
    s(&mut a, "local_ip", curl_sys::CURLINFO_LOCAL_IP);
    l(&mut a, "local_port", curl_sys::CURLINFO_LOCAL_PORT);
    l(&mut a, "http_version", CURLINFO_HTTP_VERSION);
    l(&mut a, "protocol", CURLINFO_PROTOCOL);
    l(&mut a, "ssl_verifyresult", CURLINFO_PROXY_SSL_VERIFYRESULT);
    s(&mut a, "scheme", CURLINFO_SCHEME);
    o(&mut a, "appconnect_time_us", CURLINFO_APPCONNECT_TIME_T);
    o(&mut a, "queue_time_us", CURLINFO_QUEUE_TIME_T);
    o(&mut a, "connect_time_us", CURLINFO_CONNECT_TIME_T);
    o(&mut a, "namelookup_time_us", CURLINFO_NAMELOOKUP_TIME_T);
    o(&mut a, "pretransfer_time_us", CURLINFO_PRETRANSFER_TIME_T);
    o(&mut a, "redirect_time_us", CURLINFO_REDIRECT_TIME_T);
    o(
        &mut a,
        "starttransfer_time_us",
        CURLINFO_STARTTRANSFER_TIME_T,
    );
    o(&mut a, "posttransfer_time_us", CURLINFO_POSTTRANSFER_TIME_T);
    o(&mut a, "total_time_us", CURLINFO_TOTAL_TIME_T);
    if let Some(Zval::Str(h)) = &easy.get_ref().header_str {
        a.set(Key::from("request_header"), Zval::Str(h.clone()));
    }
    s(&mut a, "effective_method", CURLINFO_EFFECTIVE_METHOD);
    s(&mut a, "capath", CURLINFO_CAPATH);
    s(&mut a, "cainfo", CURLINFO_CAINFO);
    l(&mut a, "used_proxy", CURLINFO_USED_PROXY);
    l(&mut a, "httpauth_used", CURLINFO_HTTPAUTH_USED);
    l(&mut a, "proxyauth_used", CURLINFO_PROXYAUTH_USED);
    o(&mut a, "conn_id", CURLINFO_CONN_ID);
    a
}

fn curl_getinfo(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    if !has_arg(args, 1) || arg(args, 1).is_null() {
        return with_easy(&o, |e| Zval::arr(getinfo_all(e))).unwrap_or(Zval::Bool(false));
    }
    let option = vm.to_long_cast(&arg(args, 1));
    with_easy(&o, |e| getinfo_one(e, option)).unwrap_or(Zval::Bool(false))
}

fn getinfo_one(easy: &Easy2<CurlData>, option: i64) -> Zval {
    let d = easy.get_ref();
    match option {
        x if x == curl_sys::CURLINFO_CERTINFO as i64 => {
            return certinfo(easy).unwrap_or(Zval::Bool(false));
        }
        OPT_INFO_HEADER_OUT => {
            return match &d.header_str {
                Some(Zval::Str(s)) => Zval::Str(s.clone()),
                Some(v) => v.clone(),
                None => Zval::Bool(false),
            };
        }
        // CURLINFO_PRIVATE (CURLINFO_STRING + 21), not the setopt option
        1_048_597 => return d.private.clone().unwrap_or(Zval::Bool(false)),
        _ => {}
    }
    let info = option as curl_sys::CURLINFO;
    match option & 0xf00000 {
        // a NULL libcurl string is false here; only the no-option array turns it into ""
        x if x == curl_sys::CURLINFO_STRING as i64 => getinfo_string(easy, info)
            .and_then(|s| s.map(Zval::from))
            .unwrap_or(Zval::Bool(false)),
        x if x == curl_sys::CURLINFO_LONG as i64 => getinfo_long(easy, info)
            .map(Zval::Long)
            .unwrap_or(Zval::Bool(false)),
        x if x == curl_sys::CURLINFO_DOUBLE as i64 => getinfo_double(easy, info)
            .map(Zval::Double)
            .unwrap_or(Zval::Bool(false)),
        x if x == curl_sys::CURLINFO_SLIST as i64 => slist_info(easy, info),
        CURLINFO_OFF_T => getinfo_off(easy, info)
            .map(Zval::Long)
            .unwrap_or(Zval::Bool(false)),
        _ => Zval::Bool(false),
    }
}

// libcurl owns the certificate array and its lists until the next transfer
// or handle cleanup. Copy the values into PHP arrays while the handle is live.
fn certinfo(easy: &Easy2<CurlData>) -> Option<Zval> {
    let mut info: *mut curl_sys::curl_certinfo = std::ptr::null_mut();
    if unsafe { curl_sys::curl_easy_getinfo(easy.raw(), curl_sys::CURLINFO_CERTINFO, &mut info) }
        != curl_sys::CURLE_OK
    {
        return None;
    }
    let mut result = ZArray::new();
    if let Some(info) = unsafe { info.as_ref() } {
        for index in 0..info.num_of_certs {
            let mut cert = ZArray::new();
            let mut field = unsafe { *info.certinfo.add(index as usize) };
            while let Some(entry) = unsafe { field.as_ref() } {
                let bytes = unsafe { CStr::from_ptr(entry.data) }.to_bytes();
                if let Some(end) = bytes.iter().take(63).position(|byte| *byte == b':') {
                    cert.set(
                        Key::from_bytes(&bytes[..end]),
                        Zval::from(bytes[end + 1..].to_vec()),
                    );
                }
                field = entry.next;
            }
            result.push(Zval::arr(cert));
        }
    }
    Some(Zval::arr(result))
}

/// `CURLINFO_SLIST`: COOKIELIST and SSL_ENGINES become a packed array.
fn slist_info(easy: &Easy2<CurlData>, info: curl_sys::CURLINFO) -> Zval {
    let mut head: *mut curl_sys::curl_slist = std::ptr::null_mut();
    if unsafe { curl_sys::curl_easy_getinfo(easy.raw(), info, &mut head) } != 0 {
        return Zval::Bool(false);
    }
    let mut a = ZArray::new();
    let mut cur = head;
    while !cur.is_null() {
        let data = unsafe { (*cur).data };
        if !data.is_null() {
            a.push(Zval::from(
                unsafe { CStr::from_ptr(data) }.to_bytes().to_vec(),
            ));
        }
        cur = unsafe { (*cur).next };
    }
    // libcurl hands ownership of the list to the caller
    unsafe { curl_sys::curl_slist_free_all(head) };
    Zval::arr(a)
}

fn curl_errno(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Long(0);
    };
    Zval::Long(with_easy(&o, |e| e.get_ref().errno as i64).unwrap_or(0))
}

fn curl_error(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::from("");
    };
    // PHP returns the error buffer, falling back to curl_easy_strerror
    Zval::from(
        with_easy(&o, |e| {
            let d = e.get_ref();
            if d.errno == 0 {
                return String::new();
            }
            let end = d
                .errbuf
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(d.errbuf.len());
            if end > 0 {
                String::from_utf8_lossy(&d.errbuf[..end]).into_owned()
            } else {
                let p = unsafe { curl_sys::curl_easy_strerror(d.errno as curl_sys::CURLcode) };
                if p.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
                }
            }
        })
        .unwrap_or_default(),
    )
}

fn curl_strerror(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let code = vm.to_long_cast(&arg(args, 0)) as curl_sys::CURLcode;
    let p = unsafe { curl_sys::curl_easy_strerror(code) };
    if p.is_null() {
        return Zval::Null;
    }
    Zval::from(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

fn curl_reset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if with_easy(&o, |e| e.get_ref().in_callback).unwrap_or(false) {
        vm.plain_error(format!(
            "{}(): Attempt to reset cURL handle from a callback",
            vm.current_function_name()
        ));
        return Zval::Null;
    }
    with_easy(&o, |e| {
        e.reset();
        set_stderr(e, None);
        e.get_mut().share = None;
        // reset() reinstalls the curl crate's own error buffer
        install_callbacks(e);
        let d = e.get_mut();
        d.write = WriteMode::Stream;
        d.header = HeaderMode::Stream;
        d.read = ReadMode::Direct;
        d.infile = None;
        d.write_file_stream = None;
        d.header_file = None;
        d.header_in_body = false;
        unsafe { curl_sys::curl_slist_free_all(d.headers) };
        d.headers = std::ptr::null_mut();
        d.header_lines = Vec::new();
        d.errno = 0;
        d.errbuf.fill(0);
        d.private = None;
        d.postfields = None;
        d.header_str = None;
        d.header_out = false;
        d.mime = None;
        d.progress = None;
        d.xferinfo = None;
        d.debug = None;
        d.fnmatch = None;
        d.prereq = None;
        d.ssh_hostkey = None;
        let _ = setopt_long(e, curl_sys::CURLOPT_MAXREDIRS, 20);
    });
    Zval::Null
}

fn curl_escape(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let s = vm.to_zstr(&arg(args, 1)).unwrap_or_else(ZStr::empty);
    Zval::from(with_easy(&o, |e| e.url_encode(&s)).unwrap_or_default())
}

fn curl_unescape(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let s = vm.to_zstr(&arg(args, 1)).unwrap_or_else(ZStr::empty);
    let text = String::from_utf8_lossy(&s);
    Zval::from(with_easy(&o, |e| e.url_decode(&text)).unwrap_or_default())
}

fn curl_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if with_easy(&o, |e| e.get_ref().in_callback).unwrap_or(false) {
        vm.plain_error(format!(
            "{}(): Attempt to close cURL handle from a callback",
            vm.current_function_name()
        ));
    }
    // no-op since PHP 8.0; the registered `#[\Deprecated]` emits the warning
    Zval::Null
}

/// `curl_clone_obj` (interface.c:405): clone and copy_handle share the
/// duplicated raw handle and PHP-side handlers (`CURLOPT_FILE` reset to null
/// in the source, a copy still references it, so `_php_curl_verify_handlers`
/// clears it on the next exec).
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    if !is_curl(o) {
        return None;
    }
    let ce = vm.find_class(b"CurlHandle")?;
    let dst = vm.instantiate_raw(&ce);
    copy_into(vm, o, &dst);
    Some(std::mem::replace(&mut *dst.extra.borrow_mut(), Extra::None))
}

/// `curl_cast_object` (interface.c:502): `(int)` is the object handle.
pub fn cast_object(o: &ZObj) -> Option<i64> {
    if !is_curl(o) && !is_multi(o) {
        return None;
    }
    Some(o.handle() as i64)
}

fn c_str<'a>(p: *const c_char) -> &'a str {
    if p.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(p) }.to_str().unwrap_or("")
    }
}

fn curl_version(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let d = unsafe { curl_sys::curl_version_info(curl_sys::CURLVERSION_NOW) };
    if d.is_null() {
        return Zval::Bool(false);
    }
    let d = unsafe { &*d };
    let mut a = ZArray::new();
    a.set(
        Key::from("version_number"),
        Zval::Long(d.version_num as i64),
    );
    a.set(Key::from("age"), Zval::Long(d.age as i64));
    a.set(Key::from("features"), Zval::Long(d.features as i64));
    // feature_list order matches ext/curl/interface.c:1003
    let feats = [
        ("AsynchDNS", curl_sys::CURL_VERSION_ASYNCHDNS),
        ("CharConv", curl_sys::CURL_VERSION_CONV),
        ("Debug", curl_sys::CURL_VERSION_DEBUG),
        ("GSS-Negotiate", curl_sys::CURL_VERSION_GSSNEGOTIATE),
        ("IDN", curl_sys::CURL_VERSION_IDN),
        ("IPv6", curl_sys::CURL_VERSION_IPV6),
        ("krb4", curl_sys::CURL_VERSION_KERBEROS4),
        ("Largefile", curl_sys::CURL_VERSION_LARGEFILE),
        ("libz", curl_sys::CURL_VERSION_LIBZ),
        ("NTLM", curl_sys::CURL_VERSION_NTLM),
        ("NTLMWB", curl_sys::CURL_VERSION_NTLM_WB),
        ("SPNEGO", curl_sys::CURL_VERSION_SPNEGO),
        ("SSL", curl_sys::CURL_VERSION_SSL),
        ("SSPI", curl_sys::CURL_VERSION_SSPI),
        ("TLS-SRP", curl_sys::CURL_VERSION_TLSAUTH_SRP),
        ("HTTP2", curl_sys::CURL_VERSION_HTTP2),
        ("GSSAPI", 1 << 17),
        ("KERBEROS5", 1 << 18),
        ("UNIX_SOCKETS", curl_sys::CURL_VERSION_UNIX_SOCKETS),
        ("PSL", 1 << 20),
        ("HTTPS_PROXY", curl_sys::CURL_VERSION_HTTPS_PROXY),
        ("MULTI_SSL", 1 << 22),
        ("BROTLI", curl_sys::CURL_VERSION_BROTLI),
        ("ALTSVC", curl_sys::CURL_VERSION_ALTSVC),
        ("HTTP3", curl_sys::CURL_VERSION_HTTP3),
        ("UNICODE", curl_sys::CURL_VERSION_UNICODE),
        ("ZSTD", curl_sys::CURL_VERSION_ZSTD),
        ("HSTS", curl_sys::CURL_VERSION_HSTS),
        ("GSASL", curl_sys::CURL_VERSION_GSASL),
    ];
    let mut fl = ZArray::new();
    for (name, bit) in feats {
        fl.set(Key::from(name), Zval::Bool(d.features & bit != 0));
    }
    a.set(Key::from("feature_list"), Zval::arr(fl));
    a.set(
        Key::from("ssl_version_number"),
        Zval::Long(d.ssl_version_num as i64),
    );
    a.set(Key::from("version"), Zval::from(c_str(d.version)));
    a.set(Key::from("host"), Zval::from(c_str(d.host)));
    a.set(Key::from("ssl_version"), Zval::from(c_str(d.ssl_version)));
    a.set(Key::from("libz_version"), Zval::from(c_str(d.libz_version)));
    let mut protocols = ZArray::new();
    if !d.protocols.is_null() {
        let mut p = d.protocols;
        while !unsafe { *p }.is_null() {
            protocols.push(Zval::from(c_str(unsafe { *p })));
            p = unsafe { p.add(1) };
        }
    }
    a.set(Key::from("protocols"), Zval::arr(protocols));
    a.set(Key::from("ares"), Zval::from(c_str(d.ares)));
    a.set(Key::from("ares_num"), Zval::Long(d.ares_num as i64));
    a.set(Key::from("libidn"), Zval::from(c_str(d.libidn)));
    a.set(
        Key::from("iconv_ver_num"),
        Zval::Long(d.iconv_ver_num as i64),
    );
    a.set(
        Key::from("libssh_version"),
        Zval::from(c_str(d.libssh_version)),
    );
    a.set(
        Key::from("brotli_ver_num"),
        Zval::Long(d.brotli_ver_num as i64),
    );
    a.set(
        Key::from("brotli_version"),
        Zval::from(c_str(d.brotli_version)),
    );
    Zval::arr(a)
}

// ---- multi ------------------------------------------------------------------------------------

/// A `CurlMultiHandle`: the raw multi plus the easy handles added to it, in
/// add order (`php_curlm.easyh`).
struct MultiData {
    multi: *mut curl_sys::CURLM,
    handles: Vec<ZObj>,
    errno: i32,
    /// `CURLMOPT_PUSHFUNCTION`
    push: Zval,
    performing: bool,
}

impl Drop for MultiData {
    fn drop(&mut self) {
        unsafe { curl_sys::curl_multi_cleanup(self.multi) };
    }
}

fn create_multi(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(MultiData {
        multi: unsafe { curl_sys::curl_multi_init() },
        handles: Vec::new(),
        errno: 0,
        push: Zval::Null,
        performing: false,
    }))
}

fn with_multi<R>(o: &ZObj, f: impl FnOnce(&mut MultiData) -> R) -> Option<R> {
    match &mut *o.extra.borrow_mut() {
        Extra::Native(b) => b.downcast_mut::<MultiData>().map(f),
        _ => None,
    }
}

fn is_multi(o: &ZObj) -> bool {
    matches!(&*o.extra.borrow(), Extra::Native(b) if b.is::<MultiData>())
}

fn multi_arg(vm: &mut Vm, args: &CallArgs, n: usize) -> Option<ZObj> {
    match arg(args, n - 1) {
        Zval::Obj(o) if is_multi(&o) => Some(o),
        other => {
            vm.arg_type_error(
                n,
                &format!(
                    "must be of type CurlMultiHandle, {} given",
                    other.value_name()
                ),
            );
            None
        }
    }
}

fn curl_multi_init(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(ce) = vm.find_class(b"CurlMultiHandle") else {
        return Zval::Bool(false);
    };
    Zval::Obj(vm.instantiate_raw(&ce))
}

fn curl_multi_add_handle(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let (Some(m), Some(h)) = (multi_arg(vm, args, 1), handle_arg(vm, args, 2)) else {
        return Zval::Long(0);
    };
    let raw = with_easy(&h, |e| {
        verify_handlers(vm, e, true);
        e.get_ref().raw
    })
    .unwrap_or(std::ptr::null_mut());
    let code = with_multi(&m, |d| {
        let code = unsafe { curl_sys::curl_multi_add_handle(d.multi, raw) };
        d.errno = code as i32;
        if code == curl_sys::CURLM_OK {
            d.handles.push(h);
        }
        code as i64
    })
    .unwrap_or(0);
    Zval::Long(code)
}

fn curl_multi_remove_handle(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let (Some(m), Some(h)) = (multi_arg(vm, args, 1), handle_arg(vm, args, 2)) else {
        return Zval::Long(0);
    };
    let raw = with_easy(&h, |e| e.get_ref().raw).unwrap_or(std::ptr::null_mut());
    let code = with_multi(&m, |d| {
        let code = unsafe { curl_sys::curl_multi_remove_handle(d.multi, raw) };
        d.errno = code as i32;
        if code == curl_sys::CURLM_OK {
            d.handles.retain(|x| !ZObj::ptr_eq(x, &h));
        }
        code as i64
    })
    .unwrap_or(0);
    Zval::Long(code)
}

struct PushContext {
    vm: *mut c_void,
    multi: ZObj,
    // Boxes keep the detached addresses stable as new pushes are accepted.
    accepted: Vec<(ZObj, Box<Easy2<CurlData>>)>,
}

unsafe extern "C" {
    fn curl_pushheader_bynum(headers: *mut c_void, index: usize) -> *mut c_char;
}

extern "C" fn server_push(
    parent: *mut curl_sys::CURL,
    pushed: *mut curl_sys::CURL,
    count: usize,
    headers: *mut c_void,
    user: *mut c_void,
) -> c_int {
    const DENY: c_int = 1;
    if user.is_null() {
        return DENY;
    }
    let ctx = unsafe { &mut *user.cast::<PushContext>() };
    let vm = unsafe { &mut *ctx.vm.cast::<Vm<'_>>() };
    let Some((callback, parent)) = with_multi(&ctx.multi, |d| {
        let parent = d
            .handles
            .iter()
            .find(|h| with_easy(h, |e| e.raw()) == Some(parent));
        parent.map(|h| (d.push.clone(), h.clone()))
    })
    .flatten() else {
        return DENY;
    };
    let Some(obj) = new_handle(vm) else {
        return DENY;
    };
    let Some(fresh) = detach_easy(&obj) else {
        return DENY;
    };
    let mut easy = Box::new(adopt_dup(fresh, pushed));
    register_detached(&obj, &mut easy);
    copy_handlers(vm, &parent, &obj);
    let mut values = ZArray::new();
    for index in 0..count {
        let header = unsafe { curl_pushheader_bynum(headers, index) };
        if !header.is_null() {
            values.push(Zval::from(
                unsafe { CStr::from_ptr(header) }.to_bytes().to_vec(),
            ));
        }
    }
    let result = vm.call_value(
        &callback,
        vec![Zval::Obj(parent), Zval::Obj(obj.clone()), Zval::arr(values)],
    );
    if vm.exception.is_some() || result.is_none_or(|v| vm.to_long_cast(&v) == i64::from(DENY)) {
        // libcurl owns the refused handle and will clean it up.
        unsafe { (*inner_ptr(&mut easy)).handle = std::ptr::null_mut() };
        DETACHED.with(|d| d.borrow_mut().remove(&(obj.as_ptr() as usize)));
        return DENY;
    }
    easy.get_mut().vm = ctx.vm;
    easy.get_mut().handle = Some(obj.clone());
    install_transfer_callbacks(&mut easy);
    with_multi(&ctx.multi, |d| d.handles.push(obj.clone()));
    ctx.accepted.push((obj, easy));
    0
}

fn curl_multi_exec(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::Long(0);
    };
    let Some((multi, active)) = with_multi(&m, |d| (d.multi, d.performing)) else {
        return Zval::Long(0);
    };
    if active {
        // CURLM_RECURSIVE_API_CALL
        return Zval::Long(8);
    }
    // `_php_curl_verify_handlers` for every attached handle first
    let handles = with_multi(&m, |d| d.handles.clone()).unwrap_or_default();
    for h in &handles {
        with_easy(h, |e| verify_handlers(vm, e, true));
    }
    let mut running = if let Some(Zval::Ref(r)) = args.get(1).as_deref() {
        vm.to_long_cast(&r.borrow()) as i32
    } else {
        0
    };
    // libcurl calls the handles' callbacks during perform; detach them like
    // curl_exec does so a callback can use its own CurlHandle
    let mut detached: Vec<(ZObj, Easy2<CurlData>)> = Vec::new();
    for h in &handles {
        if let Some(mut easy) = detach_easy(h) {
            let d = easy.get_mut();
            d.vm = std::ptr::from_mut(vm).cast();
            d.handle = Some(h.clone());
            d.failed = false;
            detached.push((h.clone(), easy));
        }
    }
    // the vector is stable while perform runs, so record its element
    // addresses now (a push into a grown vector would not be)
    for (h, easy) in detached.iter_mut() {
        register_detached(h, easy);
        install_transfer_callbacks(easy);
    }
    let mut ctx = PushContext {
        vm: std::ptr::from_mut(vm).cast(),
        multi: m.clone(),
        accepted: Vec::new(),
    };
    with_multi(&m, |d| d.performing = true);
    let code = unsafe {
        curl_sys::curl_multi_setopt(
            multi,
            curl_sys::CURLMOPT_PUSHDATA,
            &mut ctx as *mut PushContext,
        );
        let code = curl_sys::curl_multi_perform(multi, &mut running);
        curl_sys::curl_multi_setopt(
            multi,
            curl_sys::CURLMOPT_PUSHDATA,
            std::ptr::null_mut::<c_void>(),
        );
        code as i64
    };
    with_multi(&m, |d| {
        d.performing = false;
        d.errno = code as i32;
    });
    for (h, mut easy) in detached
        .into_iter()
        .chain(ctx.accepted.into_iter().map(|(obj, easy)| (obj, *easy)))
    {
        let d = easy.get_mut();
        d.vm = std::ptr::null_mut();
        d.handle = None;
        attach_easy(&h, easy);
    }
    if let Some(Zval::Ref(r)) = args.get(1).as_deref() {
        r.set(Zval::Long(running as i64));
    }
    Zval::Long(code)
}

fn curl_multi_select(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::Long(-1);
    };
    let timeout = if has_arg(args, 1) {
        vm.to_double_cast(&arg(args, 1))
    } else {
        1.0
    };
    let max = i32::MAX as f64 / 1000.0;
    if !(0.0..=max).contains(&timeout) {
        // zend_argument_value_error(..., "%f", INT_MAX / 1000.0)
        vm.arg_value_error(2, &format!("must be between 0 and {max:.6}"));
        return Zval::Null;
    }
    let mut numfds: i32 = 0;
    let code = with_multi(&m, |d| unsafe {
        curl_sys::curl_multi_wait(
            d.multi,
            std::ptr::null_mut(),
            0,
            (timeout * 1000.0) as i32,
            &mut numfds,
        )
    })
    .unwrap_or(curl_sys::CURLM_OK);
    if code != curl_sys::CURLM_OK {
        with_multi(&m, |d| d.errno = code);
        return Zval::Long(-1);
    }
    Zval::Long(numfds as i64)
}

fn curl_multi_getcontent(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(h) = handle_arg(vm, args, 1) else {
        return Zval::Null;
    };
    with_easy(&h, |e| match &e.get_ref().write {
        WriteMode::Return(b) => Zval::from(b.borrow().as_slice()),
        _ => Zval::Null,
    })
    .unwrap_or(Zval::Null)
}

fn curl_multi_info_read(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let mut queued: i32 = 0;
    let (msg, easy, result) = {
        let got = with_multi(&m, |d| {
            let msg = unsafe { curl_sys::curl_multi_info_read(d.multi, &mut queued) };
            if msg.is_null() {
                return None;
            }
            let msg = unsafe { &*msg };
            // curl-sys types `data` as a pointer, but it is a union and the
            // CURLcode occupies its first word
            let result = msg.data as usize as i64;
            Some((msg.msg as i64, msg.easy_handle, result))
        });
        match got {
            Some(Some(x)) => x,
            _ => return Zval::Bool(false),
        }
    };
    if let Some(Zval::Ref(r)) = args.get(1).as_deref() {
        r.set(Zval::Long(queued as i64));
    }
    let handle = with_multi(&m, |d| {
        d.handles
            .iter()
            .find(|h| with_easy(h, |e| e.get_ref().raw) == Some(easy))
            .cloned()
    });
    if let Some(Some(h)) = &handle {
        // PHP stores the result so curl_errno/curl_error work after a multi transfer
        with_easy(h, |e| e.get_mut().errno = result as i32);
    }
    let mut a = ZArray::new();
    a.set(Key::from("msg"), Zval::Long(msg));
    a.set(Key::from("result"), Zval::Long(result));
    if let Some(Some(h)) = handle {
        a.set(Key::from("handle"), Zval::Obj(h));
    }
    Zval::arr(a)
}

fn curl_multi_errno(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::Long(0);
    };
    Zval::Long(with_multi(&m, |d| d.errno as i64).unwrap_or(0))
}

fn curl_multi_strerror(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let code = vm.to_long_cast(&arg(args, 0)) as curl_sys::CURLMcode;
    let p = unsafe { curl_sys::curl_multi_strerror(code) };
    if p.is_null() {
        return Zval::Null;
    }
    Zval::from(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

fn curl_multi_setopt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let option = vm.to_long_cast(&arg(args, 1));
    let value = arg(args, 2);
    let known = consts::CURL_CONSTANTS
        .iter()
        .any(|(n, v)| n.starts_with("CURLMOPT_") && *v == option);
    if !known {
        // SAVE_CURLM_ERROR runs even though the argument error throws
        with_multi(&m, |d| d.errno = 6);
        vm.arg_value_error(2, "is not a valid cURL multi option");
        return Zval::Bool(false);
    }
    if option == CURLMOPT_PUSHFUNCTION {
        if !value.is_null() && !vm.is_callable(&value, None) {
            let what = match &value {
                Zval::Str(s) => format!(
                    "function \"{}\" not found or invalid function name",
                    s.to_string_lossy()
                ),
                _ => "no array or string given".to_string(),
            };
            vm.arg_type_error(
                3,
                &format!("must be a valid callback for option CURLMOPT_PUSHFUNCTION, {what}"),
            );
            return Zval::Bool(false);
        }
        return Zval::Bool(
            with_multi(&m, |d| {
                let cb = if value.is_null() {
                    std::ptr::null()
                } else {
                    server_push as *const c_void
                };
                let code = unsafe {
                    curl_sys::curl_multi_setopt(d.multi, curl_sys::CURLMOPT_PUSHFUNCTION, cb)
                };
                d.errno = code as i32;
                if code == curl_sys::CURLM_OK {
                    d.push = value;
                }
                code == curl_sys::CURLM_OK
            })
            .unwrap_or(false),
        );
    }
    let l = vm.to_long_cast(&value);
    let code = with_multi(&m, |d| unsafe {
        curl_sys::curl_multi_setopt(d.multi, option as curl_sys::CURLMoption, l as c_long)
    })
    .unwrap_or(curl_sys::CURLM_OK);
    with_multi(&m, |d| d.errno = code);
    Zval::Bool(code == curl_sys::CURLM_OK)
}

fn curl_multi_get_handles(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::new_arr();
    };
    let handles = with_multi(&m, |d| d.handles.clone()).unwrap_or_default();
    let mut a = ZArray::new();
    for h in handles {
        a.push(Zval::Obj(h));
    }
    Zval::arr(a)
}

fn curl_multi_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::Null;
    };
    with_multi(&m, |d| {
        for h in d.handles.drain(..) {
            if let Some(raw) = with_easy(&h, |e| e.get_ref().raw) {
                unsafe { curl_sys::curl_multi_remove_handle(d.multi, raw) };
            }
        }
    });
    Zval::Null
}

// ---- share ------------------------------------------------------------------------------------

/// A `CurlShareHandle` / `CurlSharePersistentHandle`.
struct ShareData {
    share: Rc<SharedCurl>,
    errno: i32,
    persistent: bool,
}

struct SharedCurl(*mut curl_sys::CURLSH);

impl Drop for SharedCurl {
    fn drop(&mut self) {
        unsafe { curl_sys::curl_share_cleanup(self.0) };
    }
}

thread_local! {
    static PERSISTENT_SHARES: RefCell<std::collections::HashMap<Vec<i64>, Rc<SharedCurl>>> =
        RefCell::new(std::collections::HashMap::new());
}

fn create_share(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(ShareData {
        share: Rc::new(SharedCurl(unsafe { curl_sys::curl_share_init() })),
        errno: 0,
        persistent: false,
    }))
}

fn with_share<R>(o: &ZObj, f: impl FnOnce(&mut ShareData) -> R) -> Option<R> {
    match &mut *o.extra.borrow_mut() {
        Extra::Native(b) => b.downcast_mut::<ShareData>().map(f),
        _ => None,
    }
}

fn is_share(o: &ZObj) -> bool {
    matches!(&*o.extra.borrow(), Extra::Native(b) if b.is::<ShareData>())
}

fn share_arg(vm: &mut Vm, args: &CallArgs, n: usize) -> Option<ZObj> {
    match arg(args, n - 1) {
        Zval::Obj(o) if is_share(&o) && !is_persistent_share(&o) => Some(o),
        other => {
            vm.arg_type_error(
                n,
                &format!(
                    "must be of type CurlShareHandle, {} given",
                    other.value_name()
                ),
            );
            None
        }
    }
}

fn is_persistent_share(o: &ZObj) -> bool {
    with_share(o, |d| d.persistent).unwrap_or(false)
}

fn curl_share_init(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(ce) = vm.find_class(b"CurlShareHandle") else {
        return Zval::Bool(false);
    };
    Zval::Obj(vm.instantiate_raw(&ce))
}

fn curl_share_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(_o) = share_arg(vm, args, 1) else {
        return Zval::Null;
    };
    Zval::Null
}

fn curl_share_setopt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(sh) = share_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let option = vm.to_long_cast(&arg(args, 1));
    let value = vm.to_long_cast(&arg(args, 2));
    if option != CURLSHOPT_SHARE && option != CURLSHOPT_UNSHARE {
        vm.arg_value_error(2, "is not a valid cURL share option");
        with_share(&sh, |d| d.errno = 1);
        return Zval::Bool(false);
    }
    let code = with_share(&sh, |d| unsafe {
        curl_sys::curl_share_setopt(d.share.0, option as curl_sys::CURLSHoption, value as c_long)
    })
    .unwrap_or(curl_sys::CURLSHE_BAD_OPTION);
    with_share(&sh, |d| d.errno = code as i32);
    Zval::Bool(code == curl_sys::CURLSHE_OK)
}

fn curl_share_errno(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(sh) = share_arg(vm, args, 1) else {
        return Zval::Long(0);
    };
    Zval::Long(with_share(&sh, |d| d.errno as i64).unwrap_or(0))
}

fn curl_share_strerror(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let code = vm.to_long_cast(&arg(args, 0)) as curl_sys::CURLSHcode;
    let p = unsafe { curl_sys::curl_share_strerror(code) };
    if p.is_null() {
        return Zval::Null;
    }
    Zval::from(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

fn curl_share_init_persistent(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(arr) = arg(args, 0).as_arr().cloned() else {
        vm.arg_type_error(1, "must be of type array");
        return Zval::Null;
    };
    if arr.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let mut opts = Vec::new();
    for (_, v) in arr.iter() {
        let l = match v.deref() {
            Zval::Long(l) => l,
            other => {
                vm.arg_type_error(
                    1,
                    &format!("must contain only int values, {} given", other.value_name()),
                );
                return Zval::Null;
            }
        };
        match l {
            3..=6 => {}
            2 => {
                vm.arg_value_error(
                    1,
                    "must not contain CURL_LOCK_DATA_COOKIE because sharing cookies across PHP requests is unsafe",
                );
                return Zval::Null;
            }
            _ => {
                vm.arg_value_error(1, "must contain only CURL_LOCK_DATA_* constants");
                return Zval::Null;
            }
        }
        if !opts.contains(&l) {
            opts.push(l);
        }
    }
    opts.sort_unstable();
    let Some(ce) = vm.find_class(b"CurlSharePersistentHandle") else {
        return Zval::Null;
    };
    let o = vm.instantiate_raw(&ce);
    let mut prop = ZArray::new();
    for l in &opts {
        prop.push(Zval::Long(*l));
    }
    // the property is readonly and protected(set); internal code writes the slot
    let set_slot = |name: &str, v: Zval| {
        if let Some(info) = ce.props.get(&ZStr::from(name))
            && let Some(slot) = o.props.borrow_mut().get_mut(info.slot as usize)
        {
            *slot = v;
        }
    };
    set_slot("options", Zval::arr(prop));
    with_share(&o, |d| {
        d.share = PERSISTENT_SHARES.with(|cache| {
            cache
                .borrow_mut()
                .entry(opts)
                .or_insert_with_key(|opts| {
                    for &option in opts {
                        unsafe {
                            curl_sys::curl_share_setopt(
                                d.share.0,
                                curl_sys::CURLSHOPT_SHARE,
                                option as c_long,
                            );
                        }
                    }
                    d.share.clone()
                })
                .clone()
        });
        d.persistent = true;
    });
    Zval::Obj(o)
}

// ---- file upload objects ----------------------------------------------------------------------

fn curl_file_create(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = vm.find_class(b"CURLFile") else {
        return Zval::Bool(false);
    };
    let o = vm.instantiate_raw(&ce);
    curlfile_init(vm, &o, args);
    Zval::Obj(o)
}

/// `curlfile_ctor`: name always, mime/postname only when given.
fn curlfile_init(vm: &mut Vm, o: &ZObj, args: &CallArgs) {
    let scope = vm.find_class(b"CURLFile");
    let scope = scope.as_ref();
    let name = vm.to_zstr(&arg(args, 0)).unwrap_or_else(ZStr::empty);
    vm.write_property_scoped(o, &ZStr::from("name"), Zval::from(name), scope, false);
    if has_arg(args, 1) && !arg(args, 1).is_null() {
        let m = vm.to_zstr(&arg(args, 1)).unwrap_or_else(ZStr::empty);
        vm.write_property_scoped(o, &ZStr::from("mime"), Zval::from(m), scope, false);
    }
    if has_arg(args, 2) && !arg(args, 2).is_null() {
        let p = vm.to_zstr(&arg(args, 2)).unwrap_or_else(ZStr::empty);
        vm.write_property_scoped(o, &ZStr::from("postname"), Zval::from(p), scope, false);
    }
}

fn curlfile_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    curlfile_init(vm, &o, args);
    Zval::Null
}

fn curlfile_get_prop(vm: &mut Vm, name: &str) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let scope = vm.find_class(b"CURLFile");
    vm.read_property(&o, &ZStr::from(name), scope.as_ref(), false)
}

fn curlfile_get_filename(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    curlfile_get_prop(vm, "name")
}
fn curlfile_get_mimetype(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    curlfile_get_prop(vm, "mime")
}
fn curlfile_get_postfilename(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    curlfile_get_prop(vm, "postname")
}

fn curlfile_set_prop(vm: &mut Vm, args: &mut CallArgs, name: &str) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let scope = vm.find_class(b"CURLFile");
    let v = vm.to_zstr(&arg(args, 0)).unwrap_or_else(ZStr::empty);
    vm.write_property_scoped(&o, &ZStr::from(name), Zval::from(v), scope.as_ref(), false);
    Zval::Null
}

fn curlfile_set_mimetype(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    curlfile_set_prop(vm, args, "mime")
}
fn curlfile_set_postfilename(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    curlfile_set_prop(vm, args, "postname")
}

fn curlstringfile_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let scope = vm.find_class(b"CURLStringFile");
    let scope = scope.as_ref();
    let data = vm.to_zstr(&arg(args, 0)).unwrap_or_else(ZStr::empty);
    vm.write_property_scoped(&o, &ZStr::from("data"), Zval::from(data), scope, false);
    let post = vm.to_zstr(&arg(args, 1)).unwrap_or_else(ZStr::empty);
    vm.write_property_scoped(&o, &ZStr::from("postname"), Zval::from(post), scope, false);
    let mime = if has_arg(args, 2) {
        vm.to_zstr(&arg(args, 2)).unwrap_or_else(ZStr::empty)
    } else {
        ZStr::from("application/octet-stream")
    };
    vm.write_property_scoped(&o, &ZStr::from("mime"), Zval::from(mime), scope, false);
    Zval::Null
}

fn curl_upkeep(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(h) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let code = with_easy(&h, |e| unsafe { curl_easy_upkeep(e.get_ref().raw) })
        .unwrap_or(curl_sys::CURLE_FAILED_INIT);
    with_easy(&h, |e| e.get_mut().errno = code as i32);
    Zval::Bool(code == 0)
}

fn curl_pause(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(h) = handle_arg(vm, args, 1) else {
        return Zval::Long(-1);
    };
    let flags = vm.to_long_cast(&arg(args, 1)) as c_int;
    // `RETURN_LONG(curl_easy_pause(...))`: the CURLcode is returned as is
    let code = with_easy(&h, |e| unsafe {
        curl_sys::curl_easy_pause(e.get_ref().raw, flags)
    })
    .unwrap_or(curl_sys::CURLE_FAILED_INIT);
    Zval::Long(code as i64)
}

pub static CURL_HANDLE: BuiltinClass = BuiltinClass {
    name: "curlhandle",
    methods: &[],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct CurlHandle, use curl_init() instead"),
};

pub static CURL_MULTI_HANDLE: BuiltinClass = BuiltinClass {
    name: "curlmultihandle",
    methods: &[],
    create: Some(create_multi),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct CurlMultiHandle, use curl_multi_init() instead"),
};

pub static CURL_SHARE_HANDLE: BuiltinClass = BuiltinClass {
    name: "curlsharehandle",
    methods: &[],
    create: Some(create_share),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct CurlShareHandle, use curl_share_init() instead"),
};

pub static CURL_SHARE_PERSISTENT_HANDLE: BuiltinClass = BuiltinClass {
    name: "curlsharepersistenthandle",
    methods: &[],
    create: Some(create_share),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some(
        "Cannot directly construct CurlSharePersistentHandle, use curl_share_init_persistent() instead",
    ),
};

pub static CURLFILE: BuiltinClass = BuiltinClass {
    name: "curlfile",
    methods: &[
        ("__construct", curlfile_construct),
        ("getfilename", curlfile_get_filename),
        ("getmimetype", curlfile_get_mimetype),
        ("getpostfilename", curlfile_get_postfilename),
        ("setmimetype", curlfile_set_mimetype),
        ("setpostfilename", curlfile_set_postfilename),
    ],
    create: None,
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static CURLSTRINGFILE: BuiltinClass = BuiltinClass {
    name: "curlstringfile",
    methods: &[("__construct", curlstringfile_construct)],
    create: None,
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("curl", curl_init(
        php_param!(url: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }]),
    php_function!("curl", curl_setopt(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }]),
        php_param!(option: int),
        php_param!(value: mixed)
    ) -> bool),
    php_function!("curl", curl_setopt_array(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }]),
        php_param!(options: array)
    ) -> bool),
    php_function!("curl", curl_exec(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }])
    ) -> (bool|string)),
    php_function!("curl", curl_getinfo(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }]),
        php_param!(option: (null|int) = php_default!(null))
    ) -> mixed),
    php_function!("curl", curl_errno(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }])
    ) -> int),
    php_function!("curl", curl_error(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }])
    ) -> string),
    php_function!("curl", curl_strerror(php_param!(error_code: int)) -> (null|string)),
    php_function!("curl", curl_reset(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }])
    ) -> void),
    php_function!("curl", curl_escape(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }]),
        php_param!(string: string)
    ) -> (false|string)),
    php_function!("curl", curl_unescape(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }]),
        php_param!(string: string)
    ) -> (false|string)),
    php_function!("curl", curl_version() -> (false|array)),
    php_function!("curl", curl_close(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }])
    ) -> void; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.5")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"as it has no effect since PHP 8.0"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("curl", curl_copy_handle(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }]),
    php_function!("curl", curl_upkeep(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }])
    ) -> bool),
    php_function!("curl", curl_pause(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }]),
        php_param!(flags: int)
    ) -> int),
    php_function!("curl", curl_file_create(
        php_param!(filename: string),
        php_param!(mime_type: (null|string) = php_default!(null)),
        php_param!(posted_filename: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CURLFile"))] }]),
    php_function!("curl", curl_share_init() -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlShareHandle"))] }]),
    php_function!("curl", curl_share_close(
        php_param!(share_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlShareHandle"))] }])
    ) -> void; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.5")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"as it has no effect since PHP 8.0"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("curl", curl_share_setopt(
        php_param!(share_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlShareHandle"))] }]),
        php_param!(option: int),
        php_param!(value: mixed)
    ) -> bool),
    php_function!("curl", curl_share_errno(
        php_param!(share_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlShareHandle"))] }])
    ) -> int),
    php_function!("curl", curl_share_strerror(php_param!(error_code: int)) -> (null|string)),
    php_function!("curl", curl_share_init_persistent(
        php_param!(share_options: array)
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlSharePersistentHandle"))] }]),
    php_function!("curl", curl_multi_init() -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlMultiHandle"))] }]),
    php_function!("curl", curl_multi_close(
        php_param!(multi_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlMultiHandle"))] }])
    ) -> void),
    php_function!("curl", curl_multi_add_handle(
        php_param!(multi_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlMultiHandle"))] }]),
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }])
    ) -> int),
    php_function!("curl", curl_multi_remove_handle(
        php_param!(multi_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlMultiHandle"))] }]),
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }])
    ) -> int),
    php_function!("curl", curl_multi_exec(
        php_param!(multi_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlMultiHandle"))] }]),
        php_param!(&still_running: none)
    ) -> int),
    php_function!("curl", curl_multi_select(
        php_param!(multi_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlMultiHandle"))] }]),
        php_param!(timeout: float = ("1.0", crate::constexpr::CExpr::Lit(crate::zval::Zval::Double(f64::from_bits(4607182418800017408)))))
    ) -> int),
    php_function!("curl", curl_multi_getcontent(
        php_param!(handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlHandle"))] }])
    ) -> (null|string)),
    php_function!("curl", curl_multi_info_read(
        php_param!(multi_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlMultiHandle"))] }]),
        php_param!(&queued_messages: none = php_default!(null))
    ) -> (false|array)),
    php_function!("curl", curl_multi_errno(
        php_param!(multi_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlMultiHandle"))] }])
    ) -> int),
    php_function!("curl", curl_multi_strerror(php_param!(error_code: int)) -> (null|string)),
    php_function!("curl", curl_multi_setopt(
        php_param!(multi_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlMultiHandle"))] }]),
        php_param!(option: int),
        php_param!(value: mixed)
    ) -> bool),
    php_function!("curl", curl_multi_get_handles(
        php_param!(multi_handle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"CurlMultiHandle"))] }])
    ) -> array),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    ShareData,
    ShareData {
        share: _,
        errno: _,
        persistent: _
    }
);

impl crate::object::NativeData for Easy2<CurlData> {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        let d = self.get_ref();
        if let WriteMode::Callback(v) = &d.write {
            visit(v);
        }
        if let HeaderMode::Callback(v) = &d.header {
            visit(v);
        }
        if let ReadMode::Callback(v) = &d.read {
            visit(v);
        }
        for v in [
            &d.private,
            &d.postfields,
            &d.header_str,
            &d.progress,
            &d.xferinfo,
            &d.debug,
            &d.fnmatch,
            &d.prereq,
            &d.ssh_hostkey,
        ]
        .into_iter()
        .flatten()
        {
            visit(v);
        }
        if let Some(o) = &d.handle {
            visit(&Zval::Obj(o.clone()));
        }
    }
}

impl crate::object::NativeData for MultiData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        for o in &self.handles {
            visit(&Zval::Obj(o.clone()));
        }
        visit(&self.push);
    }
}
