//! ext/zip (`ext/zip/php_zip.c`, `ext/zip/zip_stream.c`).

mod backend;
mod codec;
mod format;

use crate::args::Arguments as CallArgs;
use backend::{Stat, State, c_bytes, message};
use codec::Reader;
use std::cell::{Cell, RefCell};
use std::ffi::CString;
use std::io::Read;
use std::path::Path;
use std::rc::Rc;

use super::{BuiltinClass, arg, this_obj};
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::object::{Extra, ZObj};
use crate::resource::{ResourceKind, StreamData, make_resource};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `MAXPATHLEN` (main/php.h: PATH_MAX).
const MAXPATHLEN: usize = libc::PATH_MAX as usize;

const ZIP_CREATE: i32 = 1;
const ZIP_EXCL: i32 = 2;
const ZIP_CHECKCONS: i32 = 4;
const ZIP_TRUNCATE: i32 = 8;
const ZIP_RDONLY: i32 = 16;

/// php_zip.h's own flag: `addFile` opens the file now instead of at close.
const ZIP_FL_OPEN_FILE_NOW: u32 = 1 << 30;

/// A NUL-terminated copy of a PHP string, as C sees it: an embedded NUL ends it.
fn cstr(b: &[u8]) -> CString {
    CString::new(
        b.iter()
            .copied()
            .take_while(|&c| c != 0)
            .collect::<Vec<u8>>(),
    )
    .unwrap_or_default()
}

struct Archive {
    data: RefCell<State>,
    closing: Cell<bool>,
    closed: Cell<bool>,
    cb: RefCell<Callbacks>,
}

#[derive(Default)]
struct Callbacks {
    rate: f64,
    progress: Option<Zval>,
    cancel: Option<Zval>,
}

impl Callbacks {
    fn proceed(&self, vm: &mut Vm, rate: f64, last: &mut Option<f64>) -> bool {
        if let Some(f) = &self.progress
            && (rate == 1.0 || last.is_none_or(|previous| rate - previous > self.rate))
        {
            *last = Some(rate);
            let _ = vm.call_value(f, vec![Zval::Double(rate)]);
        }
        let Some(f) = &self.cancel else { return true };
        let Some(ret) = vm.call_value(f, Vec::new()) else {
            return false;
        };
        let ret = ret.deref();
        match try_long(&ret) {
            Some(n) => n as i32 == 0,
            None => {
                vm.type_error(format!(
                    "Return value of callback provided to ZipArchive::registerCancelCallback() \
                     must be of type int, {} returned",
                    ret.value_name()
                ));
                false
            }
        }
    }
}

/// `zval_try_get_long`
fn try_long(v: &Zval) -> Option<i64> {
    match v {
        Zval::Long(i) => Some(*i),
        Zval::Null | Zval::Bool(false) => Some(0),
        Zval::Bool(true) => Some(1),
        Zval::Double(d) => Some(*d as i64),
        Zval::Str(s) => crate::vm::ops::is_numeric_str(s.as_bytes(), true).map(|n| match n.num {
            crate::vm::ops::Num::Long(i) => i,
            crate::vm::ops::Num::Double(d) => d as i64,
        }),
        _ => None,
    }
}

impl Archive {
    fn new(data: State) -> Self {
        Self {
            data: RefCell::new(data),
            closing: Cell::new(false),
            closed: Cell::new(false),
            cb: RefCell::default(),
        }
    }

    // Callbacks may read properties, report errors or suspend a fiber. Keep
    // only shared borrows across VM calls and reject mutations until release.
    fn finish(&self, vm: &mut Vm) -> backend::Result<()> {
        self.closing.set(true);
        let mut last = None;
        let result = self
            .data
            .borrow()
            .write(|rate| self.cb.borrow().proceed(vm, rate, &mut last));
        if let Err(err) = result {
            self.data.borrow().error.set(err);
        }
        result
    }

    fn release(&self, vm: &mut Vm) {
        if !self.closed.get() && !self.closing.get() {
            if let Err(err) = self.finish(vm) {
                vm.warn(format!("Cannot destroy the zip context: {}", message(err)));
            }
            self.closed.set(true);
        }
    }
}
impl Drop for Archive {
    fn drop(&mut self) {
        if !self.closed.get() && !self.closing.get() {
            let _ = self.data.get_mut().write(|_| true);
        }
    }
}

/// `ze_zip_object`.
pub struct ZipObj {
    archive: Option<Rc<Archive>>,
    filename: Option<Vec<u8>>,
    last_id: i64,
    err_zip: i32,
    err_sys: i32,
}

fn create(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ZipObj {
        archive: None,
        filename: None,
        last_id: -1,
        err_zip: 0,
        err_sys: 0,
    }))
}

fn with_obj<R>(o: &ZObj, f: impl FnOnce(&mut ZipObj) -> R) -> Option<R> {
    o.native::<ZipObj, R>(f)
}

fn za_or_err(vm: &mut Vm, o: &ZObj) -> Option<Rc<Archive>> {
    let archive = with_obj(o, |d| d.archive.clone())
        .flatten()
        .filter(|a| !a.closed.get());
    if archive.is_none() {
        vm.value_error("Invalid or uninitialized Zip object");
    }
    archive
}
fn za_for_mutation(vm: &mut Vm, o: &ZObj) -> Option<Rc<Archive>> {
    let archive = za_or_err(vm, o)?;
    if archive.closing.get() {
        vm.throw_error("Error", "Already being closed");
        return None;
    }
    Some(archive)
}
fn status(d: &ZipObj) -> backend::Error {
    d.archive
        .as_ref()
        .map_or((d.err_zip, d.err_sys), |a| a.data.borrow().error.get())
}

// ---- virtual property handlers (php_zip.c:790) --------------------------------

/// `php_zip_register_prop_handler` order: lastId, status, statusSys, numFiles,
/// filename, comment. `Some` means the store answered.
pub fn read_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<Zval> {
    let _ = vm;
    let n = name.as_bytes();
    if !o.ce().is_subclass_of_name(b"ziparchive") {
        return None;
    }
    match n {
        b"lastId" | b"status" | b"statusSys" | b"numFiles" => Some(Zval::Long(
            with_obj(o, |d| match n {
                b"lastId" => d.last_id,
                b"status" => status(d).0 as i64,
                b"statusSys" => status(d).1 as i64,
                _ => match &d.archive {
                    Some(a) if !a.closed.get() => a.data.borrow().count(),
                    _ => 0,
                },
            })
            .unwrap_or(0),
        )),
        b"filename" => Some(Zval::Str(ZStr::from_slice(
            &with_obj(o, |d| d.filename.clone().unwrap_or_default()).unwrap_or_default(),
        ))),
        b"comment" => {
            let c = with_obj(o, |d| {
                d.archive.as_ref().map(|a| a.data.borrow().comment(0))
            })
            .flatten()
            .unwrap_or_default();
            Some(Zval::Str(ZStr::from_slice(&c)))
        }
        _ => None,
    }
}

/// A property `php_zip_get_properties` overwrites from its handler on every
/// access, so a value written into the property table never sticks.
pub fn is_handler_prop(o: &ZObj, name: &ZStr) -> bool {
    o.ce().is_subclass_of_name(b"ziparchive")
        && matches!(
            name.as_bytes(),
            b"lastId" | b"status" | b"statusSys" | b"numFiles" | b"filename" | b"comment"
        )
}

/// `php_zip_write_property`: true when `name` is a read-only handler property
/// (the caller turns that into the Error).
pub fn write_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> bool {
    if !o.ce().is_subclass_of_name(b"ziparchive") {
        return false;
    }
    if !matches!(
        name.as_bytes(),
        b"lastId" | b"status" | b"statusSys" | b"numFiles" | b"filename" | b"comment"
    ) {
        return false;
    }
    vm.throw_error(
        "Error",
        format!(
            "Cannot write read-only property {}::${}",
            o.ce().name.to_string_lossy(),
            name.to_string_lossy()
        ),
    );
    true
}

/// `php_zip_has_property` (`type`: 0 = isset, 1 = empty, 2 = property_exists).
pub fn has_property(vm: &mut Vm, o: &ZObj, name: &ZStr, empty: bool) -> Option<bool> {
    if !o.ce().is_subclass_of_name(b"ziparchive") {
        return None;
    }
    if !matches!(
        name.as_bytes(),
        b"lastId" | b"status" | b"statusSys" | b"numFiles" | b"filename" | b"comment"
    ) {
        return None;
    }
    if empty {
        // empty(): truthiness of the value
        let v = read_property(vm, o, name)?;
        return Some(!crate::vm::ops::truthy(&v));
    }
    // isset(): non-null; property_exists: always true
    let v = read_property(vm, o, name)?;
    Some(!v.deref().is_null())
}

/// `php_zip_get_properties`: std props first, then the virtual handlers land
/// in the table `var_dump`/`get_object_vars` read.
pub fn object_properties(vm: &mut Vm, o: &ZObj, _for_debug: bool) -> Option<ZArray> {
    if !o.ce().is_subclass_of_name(b"ziparchive") {
        return None;
    }
    // php_zip_get_properties writes the handler values into the std props
    // table in handler order, so they lead even for a subclass with real
    // properties of its own
    let mut a = ZArray::new();
    for n in [
        "lastId",
        "status",
        "statusSys",
        "numFiles",
        "filename",
        "comment",
    ] {
        if let Some(v) = read_property(vm, o, &ZStr::from(n)) {
            a.set(Key::from(n), v);
        }
    }
    for (k, v) in vm.object_std_props(o, _for_debug).iter() {
        if v.is_undef() {
            // the typed `@readonly` properties are never backed
            continue;
        }
        a.set(k.clone(), v.clone());
    }
    Some(a)
}

// ---- path helpers (php_zip.c:107) --------------------------------------------

fn is_slash(c: u8) -> bool {
    c == b'/'
}

/// `php_zip_make_relative_path`.
fn make_relative_path(path: &[u8]) -> Option<&[u8]> {
    if path.is_empty() {
        return None;
    }
    if path[0] == b'/' {
        return Some(&path[1..]);
    }
    let mut i = path.len();
    loop {
        while i > 0 && !(i < path.len() && is_slash(path[i])) {
            i -= 1;
        }
        if i == 0 {
            return Some(path);
        }
        if i >= 2 && path[i - 1] == b'.' {
            return Some(&path[i + 1..]);
        }
        i -= 1;
    }
}

/// `virtual_file_ex(..., CWD_EXPAND)` with an empty cwd: normalize only, no
/// symlink resolution (`tsrm_realpath_r` with `save == false`).
fn realpath_expand(path: &[u8]) -> Vec<u8> {
    let start = usize::from(path.first() == Some(&b'/'));
    let mut buf = path.to_vec();
    buf.push(0);
    let len = realpath_r(&mut buf, start, path.len());
    buf.truncate(len);
    buf
}

fn realpath_r(path: &mut [u8], start: usize, len: usize) -> usize {
    let mut len = len;
    loop {
        if len <= start {
            return start;
        }
        let mut i = len;
        while i > start && !is_slash(path[i - 1]) {
            i -= 1;
        }
        if i == len || (i + 1 == len && path[i] == b'.') {
            // drop a double slash or a "."
            len = if i > 0 { i - 1 } else { 0 };
            continue;
        }
        if i + 2 == len && path[i] == b'.' && path[i + 1] == b'.' {
            if i <= start + 1 {
                return if start != 0 { start } else { len };
            }
            let mut j = realpath_r(path, start, i - 1);
            if start == 0 && j == 0 {
                path[0] = b'.';
                path[1] = b'.';
                path[2] = b'/';
                return 2;
            }
            if j > start {
                j -= 1;
                while j > start && !is_slash(path[j]) {
                    j -= 1;
                }
                if start == 0 {
                    if j == 0
                        && path[0] == b'.'
                        && path[1] == b'.'
                        && is_slash(path.get(2).copied().unwrap_or(0))
                    {
                        path[3] = b'.';
                        path[4] = b'.';
                        path[5] = b'/';
                        return 5;
                    }
                    if j > 0
                        && path.get(j + 1) == Some(&b'.')
                        && path.get(j + 2) == Some(&b'.')
                        && is_slash(path.get(j + 3).copied().unwrap_or(0))
                    {
                        j += 4;
                        path[j] = b'.';
                        j += 1;
                        path[j] = b'.';
                        j += 1;
                        path[j] = b'/';
                    }
                }
            }
            return j;
        }
        path[len] = 0;
        let tail = path[i..len].to_vec();
        let mut j = if i <= start + 1 {
            start
        } else {
            let j = realpath_r(path, start, i - 1);
            if j > start {
                path[j] = b'/';
                j + 1
            } else {
                j
            }
        };
        path[j..j + tail.len()].copy_from_slice(&tail);
        j += tail.len();
        return j;
    }
}

fn basename(path: &[u8]) -> Vec<u8> {
    let end = path.len();
    let mut s = end;
    while s > 0 && !is_slash(path[s - 1]) {
        s -= 1;
    }
    let mut e = end;
    while e > s && is_slash(path[e - 1]) {
        e -= 1;
    }
    path[s..e].to_vec()
}

fn dirname(path: &[u8]) -> Vec<u8> {
    let end = path.len();
    let mut e = end;
    while e > 0 && is_slash(path[e - 1]) {
        e -= 1;
    }
    let mut s = e;
    while s > 0 && !is_slash(path[s - 1]) {
        s -= 1;
    }
    while s > 1 && is_slash(path[s - 1]) {
        s -= 1;
    }
    if s == 0 {
        b".".to_vec()
    } else {
        path[..s].to_vec()
    }
}

// ---- php_zip.c:149 php_zip_extract_file --------------------------------------

fn extract_file(vm: &mut Vm, za: &Archive, dest: &[u8], file: &[u8], idx: i64) -> bool {
    let mut idx = idx;
    if idx < 0 {
        idx = za.data.borrow().locate(file, 0);
        if idx < 0 {
            return false;
        }
    }
    let expanded = realpath_expand(file);
    // virtual_file_ex keeps a trailing slash (it marks a directory entry);
    // tsrm_realpath_r drops it, so restore it before the is_dir_only test
    let expanded = if file.last() == Some(&b'/') && expanded.last() != Some(&b'/') {
        let mut e = expanded;
        e.push(b'/');
        e
    } else {
        expanded
    };
    let Some(cleaned) = make_relative_path(&expanded).map(|c| c.to_vec()) else {
        return false;
    };
    if cleaned.len() >= MAXPATHLEN {
        return false;
    }
    let Some(sb) = za.data.borrow().stat(idx as u64, 0) else {
        return false;
    };

    let is_dir_only = cleaned.len() > 1 && is_slash(cleaned[cleaned.len() - 1]);

    let (dir_full, file_basename) = if is_dir_only {
        let mut v = dest.to_vec();
        v.push(b'/');
        v.extend_from_slice(&cleaned);
        (v, Vec::new())
    } else {
        let d = dirname(&cleaned);
        (
            if d == b"." {
                dest.to_vec()
            } else {
                let mut v = dest.to_vec();
                v.push(b'/');
                v.extend_from_slice(&d);
                v
            },
            basename(&cleaned),
        )
    };

    if !std::fs::metadata(crate::builtins::fs::os_path(&dir_full)).is_ok()
        && std::fs::create_dir_all(crate::builtins::fs::os_path(&dir_full)).is_err()
    {
        // plain_wrapper.c:1446 reports strerror(errno) alone, not Rust's
        // Display ("Not a directory (os error 20)")
        let text = std::io::Error::last_os_error()
            .raw_os_error()
            .map(super::streams::os_error_text)
            .unwrap_or_default();
        vm.warn(format!("ZipArchive::extractTo(): {text}"));
        return false;
    }
    if is_dir_only {
        return true;
    }

    let mut fullpath = dir_full.clone();
    fullpath.push(b'/');
    fullpath.extend_from_slice(&file_basename);
    if fullpath.len() > MAXPATHLEN {
        vm.warn(format!(
            "ZipArchive::extractTo(): Full extraction path exceed MAXPATHLEN ({MAXPATHLEN})"
        ));
        return false;
    }

    let Some(mut zf) = za.data.borrow().reader(idx as u64, 0) else {
        return false;
    };
    // php_stream_open_wrapper(fullpath, "w+b", REPORT_ERRORS) (php_zip.c:269):
    // a user wrapper's stream_open answers, and only plain files hit the disk
    let ctx = Some(super::context::default_context(vm));
    let opened = match super::streams::open_wrapper_as(
        vm,
        &fullpath,
        b"w+b",
        true,
        true,
        "ZipArchive::extractTo",
        &ctx,
    ) {
        Some(o) => o.into_stream(vm, &fullpath, true, true, "ZipArchive::extractTo"),
        None => {
            return false;
        }
    };
    let Zval::Resource(res) = make_resource(vm, ResourceKind::Stream(opened)) else {
        unreachable!()
    };
    let mut out = match crate::resource::stream_of_resource(vm, &res) {
        Some(s) => s,
        None => {
            return false;
        }
    };
    let mut buf = [0; 8192];
    let result = loop {
        match zf.read(&mut buf) {
            Ok(0) => break Ok(true),
            Ok(n) => {
                if out.write(&buf[..n], vm).is_none() {
                    break Ok(false);
                }
            }
            Err(err) => break Err(err),
        }
    };
    drop(out);
    super::streams::close_stream(vm, &res, false);
    if let Err(err) = &result {
        vm.warn(format!(
            "ZipArchive::extractTo(): Cannot extract \"{}\": \"{err}\"",
            String::from_utf8_lossy(file)
        ));
    }
    // restore the entry's mtime on the extracted file
    let c = cstr(&fullpath);
    let times = [
        libc::timeval {
            tv_sec: sb.mtime,
            tv_usec: 0,
        },
        libc::timeval {
            tv_sec: sb.mtime,
            tv_usec: 0,
        },
    ];
    unsafe { libc::utimes(c.as_ptr(), times.as_ptr()) };
    result.unwrap_or(false)
}

// ---- php_zip.c:335 php_zip_add_file ------------------------------------------

#[allow(
    clippy::too_many_arguments,
    reason = "Keep ZipArchive inputs and operating flags explicit"
)]
fn add_file(
    za: &Archive,
    vm: &mut Vm,
    filename: &[u8],
    entry_name: Option<&[u8]>,
    start: u64,
    len: i64,
    replace: i64,
    flags: u32,
) -> i64 {
    let Some(resolved) = crate::builtins::fs::expand_filepath(vm, filename, None) else {
        vm.warn("ZipArchive::addFile(): No such file or directory");
        return -1;
    };
    if std::fs::metadata(crate::builtins::fs::os_path(&resolved)).is_err() {
        vm.warn("ZipArchive::addFile(): No such file or directory");
        return -1;
    }
    za.data.borrow_mut().add_file(
        Path::new(super::fs::os_path(&resolved)),
        entry_name.unwrap_or_default(),
        start,
        len,
        replace,
        flags,
    )
}

// ---- zip_options (php_zip.c:384) ---------------------------------------------

#[derive(Default, Clone)]
struct ZipOptions {
    remove_all_path: bool,
    remove_path: Option<Vec<u8>>,
    add_path: Option<Vec<u8>>,
    flags: u32,
    comp_method: i32,
    comp_flags: u32,
    enc_method: i32,
    enc_password: Option<Vec<u8>>,
}

/// `php_zip_parse_options`. `Err(())` means an exception was thrown.
fn parse_options(vm: &mut Vm, opts_z: &Zval) -> Result<ZipOptions, ()> {
    let mut o = ZipOptions {
        comp_method: -1,
        enc_method: -1,
        flags: ZIP_FL_OVERWRITE,
        ..Default::default()
    };
    let Zval::Arr(a) = opts_z.deref() else {
        return Ok(o);
    };
    let get = |k: &str| -> Option<Zval> {
        let key = Key::from(k);
        a.iter().find(|(kk, _)| **kk == key).map(|(_, v)| v.deref())
    };
    if let Some(v) = get("remove_all_path") {
        if !matches!(v, Zval::Bool(_)) {
            vm.warn(format!(
                "ZipArchive::addGlob(): Option \"remove_all_path\" must be of type bool, {} given",
                v.value_name()
            ));
        }
        o.remove_all_path = crate::vm::ops::to_long(&v) != 0;
    }
    if let Some(v) = get("comp_method") {
        if !matches!(v, Zval::Long(_)) {
            vm.warn(format!(
                "ZipArchive::addGlob(): Option \"comp_method\" must be of type int, {} given",
                v.value_name()
            ));
        }
        o.comp_method = crate::vm::ops::to_long(&v) as i32;
        if let Some(f) = get("comp_flags") {
            if !matches!(f, Zval::Long(_)) {
                vm.warn(format!(
                    "ZipArchive::addGlob(): Option \"comp_flags\" must be of type int, {} given",
                    f.value_name()
                ));
            }
            o.comp_flags = crate::vm::ops::to_long(&f) as u32;
        }
    }
    if let Some(v) = get("enc_method") {
        if !matches!(v, Zval::Long(_)) {
            vm.warn(format!(
                "ZipArchive::addGlob(): Option \"enc_method\" must be of type int, {} given",
                v.value_name()
            ));
        }
        o.enc_method = crate::vm::ops::to_long(&v) as i32;
        if let Some(p) = get("enc_password") {
            let Zval::Str(s) = p else {
                vm.type_error(format!(
                    "Option \"enc_password\" must be of type string, {} given",
                    p.value_name()
                ));
                return Err(());
            };
            o.enc_password = Some(s.as_bytes().to_vec());
        }
    }
    for (name, slot) in [("remove_path", 0usize), ("add_path", 1usize)] {
        if let Some(v) = get(name) {
            let Zval::Str(s) = v else {
                vm.type_error(format!(
                    "Option \"{name}\" must be of type string, {} given",
                    v.value_name()
                ));
                return Err(());
            };
            let b = s.as_bytes();
            if b.is_empty() {
                vm.value_error(format!("Option \"{name}\" must not be empty"));
                return Err(());
            }
            if b.len() >= MAXPATHLEN {
                vm.value_error(format!(
                    "Option \"{name}\" must be less than {} bytes",
                    MAXPATHLEN - 1
                ));
                return Err(());
            }
            if slot == 0 {
                o.remove_path = Some(b.to_vec());
            } else {
                o.add_path = Some(b.to_vec());
            }
        }
    }
    if let Some(v) = get("flags") {
        let Zval::Long(n) = v else {
            vm.type_error(format!(
                "Option \"flags\" must be of type int, {} given",
                v.value_name()
            ));
            return Err(());
        };
        o.flags = n as u32;
    }
    Ok(o)
}

// ---- RETURN_SB (php_zip.c:511) -----------------------------------------------

fn return_sb(sb: &Stat) -> Zval {
    let mut a = ZArray::new();
    a.set(Key::from("name"), Zval::Str(ZStr::from_slice(&sb.name)));
    a.set(Key::from("index"), Zval::Long(sb.index as i64));
    a.set(Key::from("crc"), Zval::Long(sb.crc as i64));
    a.set(Key::from("size"), Zval::Long(sb.size as i64));
    a.set(Key::from("mtime"), Zval::Long(sb.mtime));
    a.set(Key::from("comp_size"), Zval::Long(sb.comp_size as i64));
    a.set(Key::from("comp_method"), Zval::Long(sb.comp_method as i64));
    a.set(
        Key::from("encryption_method"),
        Zval::Long(sb.encryption_method as i64),
    );
    Zval::arr(a)
}

const ZIP_FL_OVERWRITE: u32 = 8192;

// ---- ZipArchive methods -------------------------------------------------------

fn z_open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let filename = vm.zval_to_bytes_silent(&arg(args, 0));
    let mut flags = crate::vm::ops::to_long(&arg(args, 1)) as i32;
    if filename.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(resolved) = crate::builtins::fs::expand_filepath(vm, &filename, None) else {
        vm.warn("ZipArchive::open(): No such file or directory");
        return Zval::Bool(false);
    };

    // an already-open archive is closed first; it stays attached until the
    // close succeeds, so a callback's close()/open() sees "Already being
    // closed" exactly as php_zip.c:1538 does
    if let Some(a) = with_obj(&o, |d| d.archive.clone()).flatten() {
        if a.closing.get() {
            vm.throw_error("Error", "Already being closed");
            return Zval::Null;
        }
        if a.finish(vm).is_err() {
            a.closing.set(false);
            vm.warn("ZipArchive::open(): Empty string as source");
            return Zval::Bool(false);
        }
        a.closed.set(true);
        with_obj(&o, |d| d.archive = None);
    }
    with_obj(&o, |d| d.filename = None);

    // PHP treats an existing empty file as an archive to overwrite.
    if flags & (ZIP_TRUNCATE | ZIP_RDONLY) == 0
        && let Ok(m) = std::fs::metadata(crate::builtins::fs::os_path(&resolved))
        && m.len() == 0
    {
        vm.deprecated("ZipArchive::open(): Using empty file as ZipArchive is deprecated");
        flags |= ZIP_TRUNCATE;
    }

    let za = match State::open(Path::new(super::fs::os_path(&resolved)), flags) {
        Ok(state) => state,
        Err((err, _)) => return Zval::Long(err as i64),
    };
    with_obj(&o, |d| {
        d.filename = Some(resolved.clone());
        d.archive = Some(Rc::new(Archive::new(za)));
    });
    o.set_flag(crate::object::oflags::NATIVE_DTOR);
    Zval::Bool(true)
}

fn z_set_password(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let pw = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if pw.is_empty() {
        return Zval::Bool(false);
    }
    za.data.borrow_mut().password = Some(c_bytes(&pw).to_vec());
    Zval::Bool(true)
}

fn z_close(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(archive) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(close_archive(vm, &o, &archive, false))
}

fn close_archive(vm: &mut Vm, o: &ZObj, archive: &Archive, destroying: bool) -> bool {
    let result = archive.finish(vm);
    // Keep the guard in place while the error handler can re-enter close().
    let (err_zip, err_sys) = if let Err(err) = result {
        let msg = message(err);
        if destroying {
            vm.warn(format!("Cannot destroy the zip context: {msg}"));
        } else {
            vm.warn(format!("ZipArchive::close(): {msg}"));
        }
        err
    } else {
        (0, 0)
    };
    archive.closed.set(true);
    with_obj(o, |d| {
        d.err_zip = err_zip;
        d.err_sys = err_sys;
        d.archive = None;
        d.filename = None;
    });
    if !destroying {
        vm.ext.stat_cache.clear();
    }
    result.is_ok()
}

fn destroy_object(vm: &mut Vm, o: &ZObj) {
    // Keep the object upgradeable through WeakReference while freeing its
    // archive. At request shutdown, other live objects can still use it.
    if o.refcount() != 1 {
        return;
    }
    if let Some(archive) = with_obj(o, |d| d.archive.clone()).flatten()
        && Rc::strong_count(&archive) == 2
        && !archive.closed.get()
        && !archive.closing.get()
    {
        close_archive(vm, o, &archive, true);
    }
}

fn z_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    let n = za.data.borrow().count();
    Zval::Long(n)
}

fn z_clear_error(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_obj(&o, |d| {
        if let Some(a) = &d.archive {
            a.data.borrow().error.set((0, 0));
        } else {
            d.err_zip = 0;
            d.err_sys = 0;
        }
    });
    Zval::Null
}

fn z_get_status_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let err = with_obj(&o, |d| status(d)).unwrap_or_default();
    Zval::Str(ZStr::from(message(err)))
}

fn z_add_empty_dir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let dirname = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as u32;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if dirname.is_empty() {
        return Zval::Bool(false);
    }
    let mut s = dirname.clone();
    if !is_slash(*s.last().unwrap()) {
        s.push(b'/');
    }
    let id = za.data.borrow_mut().add_bytes(&s, vec![], true, flags);
    with_obj(&o, |d| d.last_id = id);
    Zval::Bool(id >= 0)
}

fn z_add_from_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let content = vm.zval_to_bytes_silent(&arg(args, 1));
    let flags = crate::vm::ops::to_long(&arg(args, 2)) as u32;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let id = za.data.borrow_mut().add_bytes(&name, content, false, flags);
    with_obj(&o, |d| d.last_id = id);
    Zval::Bool(id >= 0)
}

fn z_add_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let filename = vm.zval_to_bytes_silent(&arg(args, 0));
    let entry = vm.zval_to_bytes_silent(&arg(args, 1));
    let start = crate::vm::ops::to_long(&arg(args, 2)) as u64;
    let len = crate::vm::ops::to_long(&arg(args, 3));
    let flags = crate::vm::ops::to_long(&arg(args, 4)) as u32;
    if filename.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let entry = if entry.is_empty() {
        filename.clone()
    } else {
        entry
    };
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let id = add_file(&za, vm, &filename, Some(&entry), start, len, -1, flags);
    with_obj(&o, |d| d.last_id = id);
    Zval::Bool(id >= 0)
}

fn z_replace_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let filename = vm.zval_to_bytes_silent(&arg(args, 0));
    let index = crate::vm::ops::to_long(&arg(args, 1));
    let start = crate::vm::ops::to_long(&arg(args, 2)) as u64;
    let len = crate::vm::ops::to_long(&arg(args, 3));
    let flags = crate::vm::ops::to_long(&arg(args, 4)) as u32;
    if filename.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if index < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(add_file(&za, vm, &filename, None, start, len, index, flags) >= 0)
}

/// `php_zip_glob` (php_zip.c:626).
fn zip_glob(vm: &mut Vm, pattern: &[u8], flags: i64, out: &mut ZArray) -> i64 {
    let _ = vm;
    if pattern.len() >= MAXPATHLEN {
        vm.warn(format!(
            "ZipArchive::addGlob(): Pattern exceeds the maximum allowed length of {MAXPATHLEN} characters"
        ));
        return -1;
    }
    const ONLYDIR: i64 = 1 << 30;
    // PHP_GLOB_AVAILABLE_FLAGS = BRACE|MARK|NOSORT|NOCHECK|NOESCAPE|ERR|ONLYDIR
    const AVAILABLE: i64 = 128 | 8 | 32 | 16 | 4096 | 4 | 1073741824;
    if AVAILABLE & flags != flags {
        vm.warn(
            "ZipArchive::addGlob(): At least one of the passed flags is invalid or not supported on this platform",
        );
        return -1;
    }
    let c = cstr(pattern);
    let Ok(paths) = crate::glob::expand(vm.cwd.as_bytes(), &c, flags as i32) else {
        return 0;
    };
    let Some(first) = paths.first() else {
        return 0;
    };
    // php_zip.c:702: the dirname of the first match decides; -1 makes the
    // caller return false
    if crate::builtins::fs::check_open_basedir(vm, first) {
        return -1;
    }
    let mut n = 0i64;
    for path in &paths {
        let p = path.as_slice();
        if flags & ONLYDIR != 0 {
            match std::fs::metadata(crate::builtins::fs::os_path(
                &crate::builtins::fs::abs_path(vm, p),
            )) {
                Ok(m) if m.is_dir() => {}
                _ => continue,
            }
        }
        out.push(Zval::Str(ZStr::from_slice(p)));
        n += 1;
    }
    n
}

/// `php_zip_pcre` (php_zip.c:717).
fn zip_pcre(vm: &mut Vm, pattern: &[u8], path: &[u8], out: &mut ZArray) -> i64 {
    // php_zip.c:764
    if crate::builtins::fs::check_open_basedir(vm, path) {
        return -1;
    }
    let full = crate::builtins::fs::abs_path(vm, path);
    let mut names: Vec<Vec<u8>> = match std::fs::read_dir(crate::builtins::fs::os_path(&full)) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().as_encoded_bytes().to_vec())
            .collect(),
        Err(_) => return 0,
    };
    if names.is_empty() {
        return 0;
    }
    names.sort();
    let count = names.len() as i64;
    for name in names {
        if name == b"." || name == b".." {
            continue;
        }
        if path.len() + name.len() + 1 >= MAXPATHLEN {
            vm.warn(format!(
                "ZipArchive::addPattern(): add_path string too long (max: {}, {} given)",
                MAXPATHLEN - 1,
                path.len() + name.len() + 1
            ));
            break;
        }
        let Some(pce) = crate::builtins::pcre::get_compiled(vm, pattern) else {
            vm.warn("ZipArchive::addPattern(): Invalid expression");
            return -1;
        };
        if !crate::builtins::pcre::regex_is_match(vm, &pce, &ZStr::from_slice(&name)) {
            continue;
        }
        let mut fullpath = full.clone();
        fullpath.push(b'/');
        fullpath.extend_from_slice(&name);
        match std::fs::metadata(crate::builtins::fs::os_path(&fullpath)) {
            Ok(m) if m.is_dir() => continue,
            Ok(_) => {}
            Err(_) => {
                vm.warn(format!(
                    "ZipArchive::addPattern(): Cannot read <{}>",
                    String::from_utf8_lossy(&fullpath)
                ));
                continue;
            }
        }
        out.push(Zval::Str(ZStr::from_slice(&fullpath)));
    }
    count
}

/// `php_zip_add_from_pattern` (php_zip.c:1816).
fn add_from_pattern(vm: &mut Vm, args: &mut CallArgs, pcre: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let pattern = vm.zval_to_bytes_silent(&arg(args, 0));
    let (path, opts_z) = if pcre {
        (vm.zval_to_bytes_silent(&arg(args, 1)), arg(args, 2))
    } else {
        (b".".to_vec(), arg(args, 2))
    };
    let glob_flags = if pcre {
        0
    } else {
        crate::vm::ops::to_long(&arg(args, 1))
    };
    if pattern.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let opts = if matches!(opts_z.deref(), Zval::Arr(ref a) if !a.is_empty()) {
        match parse_options(vm, &opts_z) {
            Ok(o) => o,
            Err(()) => return Zval::Null,
        }
    } else {
        ZipOptions {
            comp_method: -1,
            enc_method: -1,
            flags: ZIP_FL_OVERWRITE,
            ..Default::default()
        }
    };
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };

    let mut found_arr = ZArray::new();
    let found = if pcre {
        zip_pcre(vm, &pattern, &path, &mut found_arr)
    } else {
        zip_glob(vm, &pattern, glob_flags, &mut found_arr)
    };
    if found <= 0 {
        return if found == 0 {
            Zval::arr(ZArray::new())
        } else {
            Zval::Bool(false)
        };
    }

    let files: Vec<Vec<u8>> = found_arr
        .iter()
        .map(|(_, v)| v.deref())
        .map(|v| match v {
            Zval::Str(s) => s.as_bytes().to_vec(),
            _ => Vec::new(),
        })
        .collect();
    for file in files {
        if file.is_empty() {
            continue;
        }
        let stripped = if opts.remove_all_path {
            basename(&file)
        } else if let Some(rp) = &opts.remove_path {
            if file.len() > rp.len() && file.starts_with(rp) {
                if is_slash(file[rp.len()]) {
                    file[rp.len() + 1..].to_vec()
                } else {
                    file[rp.len()..].to_vec()
                }
            } else {
                file.clone()
            }
        } else {
            file.clone()
        };
        let entry = match &opts.add_path {
            Some(ap) => {
                if ap.len() + stripped.len() > MAXPATHLEN {
                    vm.warn(format!(
                        "ZipArchive::addGlob(): Entry name too long (max: {}, {} given)",
                        MAXPATHLEN - 1,
                        ap.len() + stripped.len()
                    ));
                    return Zval::Bool(false);
                }
                let mut v = ap.clone();
                v.extend_from_slice(&stripped);
                v
            }
            None => stripped,
        };
        let id = add_file(&za, vm, &file, Some(&entry), 0, 0, -1, opts.flags);
        if id < 0 {
            return Zval::Bool(false);
        }
        with_obj(&o, |d| d.last_id = id);
        if opts.comp_method >= 0
            && !za
                .data
                .borrow_mut()
                .set_compression(id as u64, opts.comp_method, opts.comp_flags)
        {
            return Zval::Bool(false);
        }
        if opts.enc_method >= 0
            && !za.data.borrow_mut().set_encryption(
                id as u64,
                opts.enc_method as u16,
                opts.enc_password.clone(),
            )
        {
            return Zval::Bool(false);
        }
    }
    Zval::arr(found_arr)
}

fn z_add_glob(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    add_from_pattern(vm, args, false)
}

fn z_add_pattern(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    add_from_pattern(vm, args, true)
}

fn z_stat_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as u32;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    match za.data.borrow().stat_name(&name, flags) {
        Some(sb) => return_sb(&sb),
        None => Zval::Bool(false),
    }
}

fn z_stat_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as u32;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    match za.data.borrow().stat(index as u64, flags) {
        Some(sb) => return_sb(&sb),
        None => Zval::Bool(false),
    }
}

fn z_locate_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as u32;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    if name.is_empty() {
        return Zval::Bool(false);
    }
    let idx = za.data.borrow().locate(&name, flags);
    if idx >= 0 {
        Zval::Long(idx)
    } else {
        Zval::Bool(false)
    }
}

fn z_get_name_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as u32;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    match za.data.borrow().stat(index as u64, flags) {
        Some(sb) => Zval::Str(ZStr::from_slice(&sb.name)),
        None => Zval::Bool(false),
    }
}

fn z_set_archive_comment(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let comment = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if comment.len() > 0xffff {
        vm.arg_value_error(1, "must be less than 65535 bytes");
        return Zval::Null;
    }
    Zval::Bool(za.data.borrow_mut().set_comment(comment))
}

fn z_get_archive_comment(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let flags = crate::vm::ops::to_long(&arg(args, 0)) as u32;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    Zval::Str(ZStr::from_slice(&za.data.borrow().comment(flags)))
}

fn z_set_archive_flag(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let flag = crate::vm::ops::to_long(&arg(args, 0)) as u32;
    let value = crate::vm::ops::to_long(&arg(args, 1)) as i32;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(za.data.borrow_mut().set_flag(flag, value))
}

fn z_get_archive_flag(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let flag = crate::vm::ops::to_long(&arg(args, 0)) as u32;
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as u32;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    Zval::Long(za.data.borrow().flag(flag, flags) as i64)
}

fn z_set_comment_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let comment = vm.zval_to_bytes_silent(&arg(args, 1));
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if comment.len() > 0xffff {
        vm.arg_value_error(2, "must be less than 65535 bytes");
        return Zval::Null;
    }
    let idx = za.data.borrow().locate(&name, 0);
    if idx < 0 {
        return Zval::Bool(false);
    }
    Zval::Bool(za.data.borrow_mut().set_file_comment(idx as u64, comment))
}

fn z_set_comment_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let comment = vm.zval_to_bytes_silent(&arg(args, 1));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if comment.len() > 0xffff {
        vm.arg_value_error(2, "must be less than 65535 bytes");
        return Zval::Null;
    }
    if za.data.borrow().stat(index as u64, 0).is_none() {
        return Zval::Bool(false);
    }
    Zval::Bool(za.data.borrow_mut().set_file_comment(index as u64, comment))
}

fn z_set_external_attributes_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let opsys = crate::vm::ops::to_long(&arg(args, 1));
    let attr = crate::vm::ops::to_long(&arg(args, 2));
    let flags = crate::vm::ops::to_long(&arg(args, 3)) as u32;
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let idx = za.data.borrow().locate(&name, 0);
    if idx < 0 {
        return Zval::Bool(false);
    }
    Zval::Bool(
        za.data
            .borrow_mut()
            .set_attributes(idx as u64, flags, opsys as u8, attr as u32),
    )
}

fn z_set_external_attributes_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let opsys = crate::vm::ops::to_long(&arg(args, 1));
    let attr = crate::vm::ops::to_long(&arg(args, 2));
    let flags = crate::vm::ops::to_long(&arg(args, 3)) as u32;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if za.data.borrow().stat(index as u64, 0).is_none() {
        return Zval::Bool(false);
    }
    Zval::Bool(
        za.data
            .borrow_mut()
            .set_attributes(index as u64, flags, opsys as u8, attr as u32),
    )
}

fn get_external_attributes(vm: &mut Vm, args: &mut CallArgs, by_name: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let (idx, opsys_i, attr_i, flags_i) = if by_name {
        (0i64, 1usize, 2usize, 3usize)
    } else {
        (crate::vm::ops::to_long(&arg(args, 0)), 1, 2, 3)
    };
    let _ = idx;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    let index = if by_name {
        let name = vm.zval_to_bytes_silent(&arg(args, 0));
        if name.is_empty() {
            vm.arg_value_error(1, "must not be empty");
            return Zval::Null;
        }
        let i = za.data.borrow().locate(&name, 0);
        if i < 0 {
            return Zval::Bool(false);
        }
        i
    } else {
        let i = crate::vm::ops::to_long(&arg(args, 0));
        if za.data.borrow().stat(i as u64, 0).is_none() {
            return Zval::Bool(false);
        }
        i
    };
    let _ = (opsys_i, attr_i, flags_i);
    let flags = crate::vm::ops::to_long(&arg(args, 3)) as u32;
    let Some((opsys, attr)) = za.data.borrow().attributes(index as u64, flags) else {
        return Zval::Bool(false);
    };
    let op = args.get(1).as_deref().cloned();
    let at = args.get(2).as_deref().cloned();
    if let Some(Zval::Ref(r)) = op {
        r.set(Zval::Long(opsys as i64));
    }
    if let Some(Zval::Ref(r)) = at {
        r.set(Zval::Long(attr as i64));
    }
    Zval::Bool(true)
}

fn z_get_external_attributes_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_external_attributes(vm, args, true)
}

fn z_get_external_attributes_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_external_attributes(vm, args, false)
}

fn z_set_encryption_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let method = crate::vm::ops::to_long(&arg(args, 1)) as u16;
    let password = match arg(args, 2).deref() {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    };
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let idx = za.data.borrow().locate(&name, 0);
    if idx < 0 {
        return Zval::Bool(false);
    }
    if !za.data.borrow_mut().set_encryption(idx as u64, 0, None) {
        vm.warn("ZipArchive::setEncryptionName(): password reset failed");
        return Zval::Bool(false);
    }
    Zval::Bool(
        za.data
            .borrow_mut()
            .set_encryption(idx as u64, method, password),
    )
}

fn z_set_encryption_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let method = crate::vm::ops::to_long(&arg(args, 1)) as u16;
    let password = match arg(args, 2).deref() {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    };
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if !za.data.borrow_mut().set_encryption(index as u64, 0, None) {
        vm.warn("ZipArchive::setEncryptionIndex(): password reset failed");
        return Zval::Bool(false);
    }
    Zval::Bool(
        za.data
            .borrow_mut()
            .set_encryption(index as u64, method, password),
    )
}

fn z_get_comment_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as u32;
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    let idx = za.data.borrow().locate(&name, 0);
    if idx < 0 {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::from_slice(
        &za.data.borrow().file_comment(idx as u64, flags),
    ))
}

fn z_get_comment_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as u32;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    if za.data.borrow().stat(index as u64, 0).is_none() {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::from_slice(
        &za.data.borrow().file_comment(index as u64, flags),
    ))
}

fn z_set_compression_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let method = crate::vm::ops::to_long(&arg(args, 1)) as i32;
    let compflags = crate::vm::ops::to_long(&arg(args, 2)) as u32;
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let idx = za.data.borrow().locate(&name, 0);
    if idx < 0 {
        return Zval::Bool(false);
    }
    Zval::Bool(
        za.data
            .borrow_mut()
            .set_compression(idx as u64, method, compflags),
    )
}

fn z_set_compression_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let method = crate::vm::ops::to_long(&arg(args, 1)) as i32;
    let compflags = crate::vm::ops::to_long(&arg(args, 2)) as u32;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(
        za.data
            .borrow_mut()
            .set_compression(index as u64, method, compflags),
    )
}

fn z_set_mtime_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let mtime = crate::vm::ops::to_long(&arg(args, 1));
    let flags = crate::vm::ops::to_long(&arg(args, 2)) as u32;
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let idx = za.data.borrow().locate(&name, 0);
    if idx < 0 {
        return Zval::Bool(false);
    }
    Zval::Bool(za.data.borrow_mut().set_mtime(idx as u64, mtime, flags))
}

fn z_set_mtime_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let mtime = crate::vm::ops::to_long(&arg(args, 1));
    let flags = crate::vm::ops::to_long(&arg(args, 2)) as u32;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(za.data.borrow_mut().set_mtime(index as u64, mtime, flags))
}

fn z_delete_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if index < 0 {
        return Zval::Bool(false);
    }
    Zval::Bool(za.data.borrow_mut().delete(index as u64))
}

fn z_delete_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if name.is_empty() {
        return Zval::Bool(false);
    }
    let Some(sb) = za.data.borrow().stat_name(&name, 0) else {
        return Zval::Bool(false);
    };
    Zval::Bool(za.data.borrow_mut().delete(sb.index))
}

fn z_rename_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let new_name = vm.zval_to_bytes_silent(&arg(args, 1));
    if index < 0 {
        return Zval::Bool(false);
    }
    if new_name.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(za.data.borrow_mut().rename(index as u64, &new_name))
}

fn z_rename_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let new_name = vm.zval_to_bytes_silent(&arg(args, 1));
    if new_name.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let Some(sb) = za.data.borrow().stat_name(&name, 0) else {
        return Zval::Bool(false);
    };
    Zval::Bool(za.data.borrow_mut().rename(sb.index, &new_name))
}

fn z_unchange_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    if index < 0 {
        return Zval::Bool(false);
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(za.data.borrow_mut().undo(index as u64))
}

fn z_unchange_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if name.is_empty() {
        return Zval::Bool(false);
    }
    let Some(sb) = za.data.borrow().stat_name(&name, 0) else {
        return Zval::Bool(false);
    };
    Zval::Bool(za.data.borrow_mut().undo(sb.index))
}

fn z_unchange_all(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(za.data.borrow_mut().undo_all())
}

fn z_unchange_archive(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(za.data.borrow_mut().undo_archive())
}

fn z_extract_to(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let pathto = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    if pathto.is_empty() {
        return Zval::Bool(false);
    }
    if std::fs::metadata(crate::builtins::fs::os_path(&pathto)).is_err()
        && std::fs::create_dir_all(crate::builtins::fs::os_path(&pathto)).is_err()
    {
        // plain_wrapper.c:1446 reports strerror(errno) alone, not Rust's
        // Display ("Not a directory (os error 20)")
        let text = std::io::Error::last_os_error()
            .raw_os_error()
            .map(super::streams::os_error_text)
            .unwrap_or_default();
        vm.warn(format!("ZipArchive::extractTo(): {text}"));
        return Zval::Bool(false);
    }

    let files = arg(args, 1);
    match files.deref() {
        Zval::Str(s) => {
            if !extract_file(vm, &za, &pathto, s.as_bytes(), -1) {
                return Zval::Bool(false);
            }
        }
        Zval::Arr(a) => {
            if a.is_empty() {
                return Zval::Bool(false);
            }
            let list: ArraySnapshot<Zval> = a.map_entries_owned(|_, v| v.deref());
            for v in list {
                if let Zval::Str(s) = v
                    && !extract_file(vm, &za, &pathto, s.as_bytes(), -1)
                {
                    return Zval::Bool(false);
                }
            }
        }
        _ => {
            let filecount = za.data.borrow().count();
            if filecount == -1 {
                vm.warn("ZipArchive::extractTo(): Illegal archive");
                return Zval::Bool(false);
            }
            for i in 0..filecount {
                let Some(sb) = za.data.borrow().stat(i as u64, ZIP_FL_UNCHANGED) else {
                    return Zval::Bool(false);
                };
                let name = sb.name;
                if !extract_file(vm, &za, &pathto, &name, i) {
                    return Zval::Bool(false);
                }
            }
        }
    }
    Zval::Bool(true)
}

const ZIP_FL_UNCHANGED: u32 = 8;

/// `php_zip_get_from` (php_zip.c:3011).
fn get_from(vm: &mut Vm, args: &mut CallArgs, by_name: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let (sb, len_arg, flags_arg) = if by_name {
        (0usize, 1usize, 2usize)
    } else {
        (usize::MAX, 1usize, 2usize)
    };
    let flags = crate::vm::ops::to_long(&arg(args, flags_arg)) as u32;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    let name = if by_name {
        vm.zval_to_bytes_silent(&arg(args, sb))
    } else {
        Vec::new()
    };
    let index = if by_name {
        -1i64
    } else {
        crate::vm::ops::to_long(&arg(args, 0))
    };
    let found = if by_name {
        za.data.borrow().stat_name(&name, flags)
    } else {
        za.data.borrow().stat(index as u64, flags)
    };
    let Some(sb) = found else {
        return Zval::Bool(false);
    };

    let mut len = crate::vm::ops::to_long(&arg(args, len_arg));
    if len < 1 {
        len = sb.size.min(i64::MAX as u64) as i64;
    }
    let Some(mut zf) = za.data.borrow().reader(sb.index, flags) else {
        return Zval::Bool(false);
    };
    let result = zf.read_bytes(len as u64).and_then(|v| {
        if v.len() as u64 == sb.size {
            let _ = zf.read(&mut [0])?;
        }
        Ok(v)
    });
    match result {
        Ok(bytes) => Zval::Str(ZStr::from_slice(&bytes)),
        Err(err) => {
            vm.warn(format!(
                "{}(): Cannot read entry: {err}",
                vm.current_function_name()
            ));
            Zval::Bool(false)
        }
    }
}

fn z_get_from_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_from(vm, args, true)
}

fn z_get_from_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_from(vm, args, false)
}

/// `php_zip_get_stream` (php_zip.c:3060): a fresh archive handle over the same
/// file, so closing the object does not pull the stream out from under a reader.
fn get_stream(vm: &mut Vm, args: &mut CallArgs, by_name: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as u32;
    let (filename, za_opt) = (
        with_obj(&o, |d| d.filename.clone()).flatten(),
        za_for_mutation(vm, &o),
    );
    let Some(za) = za_opt else {
        return Zval::Null;
    };
    let sb = if by_name {
        let name = vm.zval_to_bytes_silent(&arg(args, 0));
        za.data.borrow().stat_name(&name, flags)
    } else {
        let index = crate::vm::ops::to_long(&arg(args, 0));
        za.data.borrow().stat(index as u64, flags)
    };
    let Some(sb) = sb else {
        return Zval::Bool(false);
    };
    let Some(_filename) = filename else {
        return Zval::Bool(false);
    };

    let Some(zf) = za.data.borrow().reader(sb.index, flags) else {
        return Zval::Bool(false);
    };
    let seekable = zf.seekable();
    let name = sb.name;
    let data = StreamData::Zip(Box::new(ZipStream {
        zf,
        archive: Some(za),
        seekable,
    }));
    let mut op = super::streams::Opened::new(data, None, "zip", b"rb");
    op.read_only = true;
    let s = op.into_stream(vm, &name, true, false, "ZipArchive::getStreamName");
    make_resource(vm, ResourceKind::Stream(s))
}

fn z_get_stream_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_stream(vm, args, true)
}

fn z_get_stream_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_stream(vm, args, false)
}

fn z_get_stream_alias(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_stream(vm, args, true)
}

fn z_register_progress_callback(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let rate = vm.to_double_cast(&arg(args, 0));
    let Some(cb) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let mut callbacks = cb.cb.borrow_mut();
    callbacks.rate = rate;
    callbacks.progress = Some(arg(args, 1));
    Zval::Bool(true)
}

fn z_register_cancel_callback(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(cb) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    cb.cb.borrow_mut().cancel = Some(arg(args, 0));
    Zval::Bool(true)
}

pub(super) fn compression_supported(method: i32) -> bool {
    matches!(method, -1 | 0 | 8 | 12 | 14 | 93 | 95)
}
pub(super) fn encryption_supported(method: u16) -> bool {
    matches!(method, 0 | 1 | 257..=259)
}

fn z_is_compression_method_supported(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Bool(compression_supported(
        crate::vm::ops::to_long(&arg(args, 0)) as i32,
    ))
}

fn z_is_encryption_method_supported(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Bool(encryption_supported(
        crate::vm::ops::to_long(&arg(args, 0)) as u16
    ))
}

pub static ZIP_ARCHIVE: BuiltinClass = BuiltinClass {
    name: "ziparchive",
    methods: &[
        ("open", z_open),
        ("setpassword", z_set_password),
        ("close", z_close),
        ("count", z_count),
        ("getstatusstring", z_get_status_string),
        ("clearerror", z_clear_error),
        ("addemptydir", z_add_empty_dir),
        ("addfromstring", z_add_from_string),
        ("addfile", z_add_file),
        ("replacefile", z_replace_file),
        ("addglob", z_add_glob),
        ("addpattern", z_add_pattern),
        ("renameindex", z_rename_index),
        ("renamename", z_rename_name),
        ("setarchivecomment", z_set_archive_comment),
        ("getarchivecomment", z_get_archive_comment),
        ("setarchiveflag", z_set_archive_flag),
        ("getarchiveflag", z_get_archive_flag),
        ("setcommentindex", z_set_comment_index),
        ("setcommentname", z_set_comment_name),
        ("setmtimeindex", z_set_mtime_index),
        ("setmtimename", z_set_mtime_name),
        ("getcommentindex", z_get_comment_index),
        ("getcommentname", z_get_comment_name),
        ("deleteindex", z_delete_index),
        ("deletename", z_delete_name),
        ("statname", z_stat_name),
        ("statindex", z_stat_index),
        ("locatename", z_locate_name),
        ("getnameindex", z_get_name_index),
        ("unchangearchive", z_unchange_archive),
        ("unchangeall", z_unchange_all),
        ("unchangeindex", z_unchange_index),
        ("unchangename", z_unchange_name),
        ("extractto", z_extract_to),
        ("getfromname", z_get_from_name),
        ("getfromindex", z_get_from_index),
        ("getstreamindex", z_get_stream_index),
        ("getstreamname", z_get_stream_name),
        ("getstream", z_get_stream_alias),
        ("setexternalattributesname", z_set_external_attributes_name),
        (
            "setexternalattributesindex",
            z_set_external_attributes_index,
        ),
        ("getexternalattributesname", z_get_external_attributes_name),
        (
            "getexternalattributesindex",
            z_get_external_attributes_index,
        ),
        ("setcompressionname", z_set_compression_name),
        ("setcompressionindex", z_set_compression_index),
        ("setencryptionname", z_set_encryption_name),
        ("setencryptionindex", z_set_encryption_index),
        ("registerprogresscallback", z_register_progress_callback),
        ("registercancelcallback", z_register_cancel_callback),
        (
            "iscompressionmethodsupported",
            z_is_compression_method_supported,
        ),
        (
            "isencryptionmethodsupported",
            z_is_encryption_method_supported,
        ),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// ---- the `zip://` stream (zip_stream.c) --------------------------------------

pub struct ZipStream {
    zf: Reader,
    archive: Option<Rc<Archive>>,
    pub seekable: bool,
}

impl ZipStream {
    pub(crate) fn needs_vm_to_close(&self) -> bool {
        self.archive.as_ref().is_some_and(|a| {
            let cb = a.cb.borrow();
            cb.progress.is_some() || cb.cancel.is_some()
        })
    }
    pub(crate) fn close(&mut self, vm: &mut Vm) {
        if let Some(a) = self.archive.take()
            && let Ok(archive) = Rc::try_unwrap(a)
        {
            archive.release(vm);
        }
    }
    fn closed(&self) -> bool {
        self.archive.as_ref().is_some_and(|a| a.closed.get())
    }

    pub fn read(&mut self, n: usize, vm: &mut Vm) -> Option<Vec<u8>> {
        let result = if self.closed() {
            Err(std::io::Error::other("Containing zip archive was closed"))
        } else {
            self.zf.read_bytes(n as u64)
        };
        match result {
            Ok(bytes) => Some(bytes),
            Err(err) => {
                let fname = vm.current_function_name();
                vm.warn(format!("{fname}(): Zip stream error: {err}"));
                None
            }
        }
    }
    pub fn seek(&mut self, offset: i64, whence: i64) -> bool {
        !self.closed() && self.zf.seek(offset, whence)
    }
    pub fn tell(&self) -> Option<i64> {
        (!self.closed()).then_some(self.zf.pos as i64)
    }

    /// php_zip_ops_stat re-reads the archive: `stream->orig_path` carries the
    /// entry after a `#`.
    pub fn stat(&self, path: &[u8]) -> Option<ZipStat> {
        let hash = path.iter().position(|&c| c == b'#')?;
        let p = if path.len() >= 6 && path[..6].eq_ignore_ascii_case(b"zip://") {
            &path[6..]
        } else {
            path
        };
        // `hash` indexes the original path; p dropped the scheme
        let hash = hash - (path.len() - p.len());
        let fragment = &p[hash + 1..];
        let dir = &p[..hash];
        if dir.len() >= MAXPATHLEN {
            return None;
        }
        let za = State::open(Path::new(super::fs::os_path(dir)), ZIP_RDONLY).ok()?;
        let sb = za.stat_name(fragment, ZIP_FL_NOCASE)?;
        Some(ZipStat {
            size: sb.size,
            mtime: sb.mtime,
            is_dir: p.last() == Some(&b'/'),
        })
    }
}

pub struct ZipStat {
    pub size: u64,
    pub mtime: i64,
    pub is_dir: bool,
}

const ZIP_FL_NOCASE: u32 = 1;

/// `php_stream_zip_opener` (zip_stream.c:288).
pub fn open_zip_url(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    ctx: &Option<Zval>,
) -> Option<super::streams::Opened> {
    let hash = path.iter().position(|&c| c == b'#')?;
    let p = if path.len() >= 6 && path[..6].eq_ignore_ascii_case(b"zip://") {
        &path[6..]
    } else {
        path
    };
    // `hash` indexes the original path; p dropped the scheme
    let hash = hash - (path.len() - p.len());
    let fragment = &p[hash + 1..];
    if fragment.is_empty() || mode.first() != Some(&b'r') || p.len() >= MAXPATHLEN {
        return None;
    }
    let dir = &p[..hash];
    let mut za = State::open(Path::new(super::fs::os_path(dir)), ZIP_RDONLY).ok()?;
    if let Some(pw) = ctx
        .as_ref()
        .and_then(|c| super::context::get_option_deref(c, "zip", "password"))
    {
        match pw.deref() {
            Zval::Str(s) => {
                za.password = Some(c_bytes(s.as_bytes()).to_vec());
            }
            _ => vm.warn("Can't set zip password"),
        }
    }
    let sb = za.stat_name(fragment, 0)?;
    let zf = za.reader(sb.index, 0)?;
    let seekable = zf.seekable();
    let data = StreamData::Zip(Box::new(ZipStream {
        zf,
        archive: None,
        seekable,
    }));
    let mut o = super::streams::Opened::new(data, Some("zip wrapper"), "zip", mode);
    o.read_only = true;
    o.context = ctx.clone();
    Some(o)
}

// ---- procedural API (php_zip.c:1231) -----------------------------------------

/// `zip_rsrc`.
pub struct ZipDir {
    za: State,
    index_current: u64,
    num_files: i64,
}
pub struct ZipEntry {
    zf: RefCell<Reader>,
    sb: Stat,
    zip_rsrc_id: i64,
}

fn res_kind<'a>(
    vm: &mut Vm,
    v: &'a Zval,
    want_dir: bool,
) -> Option<std::cell::Ref<'a, ResourceKind>> {
    // parse_parameters("r") + fetch_resource both throw TypeError
    // (list.c:99); list_close on the wrong kind throws as well
    let name = vm.current_function_name();
    let what = if want_dir {
        "Zip Directory"
    } else {
        "Zip Entry"
    };
    let Zval::Resource(r) = v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.deref().value_name()),
        );
        return None;
    };
    let kind = r.kind.borrow();
    if matches!(&*kind, ResourceKind::ZipDir(_)) != want_dir || r.is_closed() {
        vm.type_error(format!(
            "{name}(): supplied resource is not a valid {what} resource"
        ));
        return None;
    }
    Some(kind)
}

fn zip_open_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let filename = vm.zval_to_bytes_silent(&arg(args, 0));
    if filename.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(resolved) = crate::builtins::fs::expand_filepath(vm, &filename, None) else {
        vm.warn("zip_open(): No such file or directory");
        return Zval::Bool(false);
    };
    let za = match State::open(Path::new(super::fs::os_path(&resolved)), 0) {
        Ok(state) => state,
        Err((err, _)) => return Zval::Long(err as i64),
    };
    let num = za.count();
    make_resource(
        vm,
        ResourceKind::ZipDir(Box::new(ZipDir {
            za,
            index_current: 0,
            num_files: num,
        })),
    )
}

fn zip_close_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(kind) = res_kind(vm, &v, true) else {
        return Zval::Null;
    };
    let dir = matches!(&*kind, ResourceKind::ZipDir(_));
    drop(kind);
    if !dir {
        return Zval::Null;
    }
    let Zval::Resource(r) = &v else {
        return Zval::Null;
    };
    *r.kind.borrow_mut() = ResourceKind::Closed;
    Zval::Null
}

fn zip_read_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(kind) = res_kind(vm, &v, true) else {
        return Zval::Bool(false);
    };
    let ResourceKind::ZipDir(d) = &*kind else {
        return Zval::Bool(false);
    };

    if d.index_current as i64 >= d.num_files {
        return Zval::Bool(false);
    }
    let idx = d.index_current;
    let Some(sb) = d.za.stat(idx, 0) else {
        return Zval::Bool(false);
    };
    let Some(zf) = d.za.reader(idx, 0) else {
        return Zval::Bool(false);
    };
    let Zval::Resource(rr) = &v else {
        return Zval::Bool(false);
    };
    let handle = rr.id;
    drop(kind);

    if let Ok(mut k) = rr.kind.try_borrow_mut()
        && let ResourceKind::ZipDir(d) = &mut *k
    {
        d.index_current += 1;
    }

    make_resource(
        vm,
        ResourceKind::ZipEntry(Box::new(ZipEntry {
            zf: RefCell::new(zf),
            sb,
            zip_rsrc_id: handle,
        })),
    )
}

fn zip_entry_open_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let entry = arg(args, 1);
    let Some(kind) = res_kind(vm, &entry, false) else {
        return Zval::Null;
    };

    drop(kind);
    let zip_v = arg(args, 0);
    if res_kind(vm, &zip_v, true).is_none() {
        return Zval::Null;
    }
    Zval::Bool(true)
}

fn zip_entry_close_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(kind) = res_kind(vm, &v, false) else {
        return Zval::Null;
    };
    drop(kind);
    let Zval::Resource(r) = &v else {
        return Zval::Null;
    };
    *r.kind.borrow_mut() = ResourceKind::Closed;
    Zval::Bool(true)
}

fn zip_entry_read_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let mut len = crate::vm::ops::to_long(&arg(args, 1));
    let Some(kind) = res_kind(vm, &v, false) else {
        return Zval::Null;
    };
    if len <= 0 {
        len = 1024;
    }
    let ResourceKind::ZipEntry(e) = &*kind else {
        return Zval::Null;
    };
    let buf = e.zf.borrow_mut().read_bytes(len as u64).unwrap_or_default();
    Zval::Str(ZStr::from_slice(&buf))
}

fn zip_entry_info(vm: &mut Vm, args: &mut CallArgs, opt: u8) -> Zval {
    let v = arg(args, 0);
    let Some(kind) = res_kind(vm, &v, false) else {
        return Zval::Null;
    };
    let ResourceKind::ZipEntry(e) = &*kind else {
        return Zval::Null;
    };
    // the archive resource must still exist (php_zip_entry_get_info)
    let alive = with_resource_exists(vm, e.zip_rsrc_id);
    if !alive {
        return Zval::Bool(false);
    }
    match opt {
        0 => Zval::Str(ZStr::from_slice(&e.sb.name)),
        1 => Zval::Long(e.sb.comp_size as i64),
        2 => Zval::Long(e.sb.size as i64),
        _ => match e.sb.comp_method {
            0 => Zval::Str(ZStr::from("stored")),
            1 => Zval::Str(ZStr::from("shrunk")),
            2..=5 => Zval::Str(ZStr::from("reduced")),
            6 => Zval::Str(ZStr::from("imploded")),
            7 => Zval::Str(ZStr::from("tokenized")),
            8 => Zval::Str(ZStr::from("deflated")),
            9 => Zval::Str(ZStr::from("deflatedX")),
            10 => Zval::Str(ZStr::from("implodedX")),
            _ => Zval::Bool(false),
        },
    }
}

fn with_resource_exists(vm: &Vm, id: i64) -> bool {
    vm.resources
        .iter()
        .filter_map(|w| w.upgrade())
        .any(|r| r.id == id && !r.is_closed())
}

fn zip_entry_name_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zip_entry_info(vm, args, 0)
}
fn zip_entry_compressedsize_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zip_entry_info(vm, args, 1)
}
fn zip_entry_filesize_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zip_entry_info(vm, args, 2)
}
fn zip_entry_compressionmethod_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zip_entry_info(vm, args, 3)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("zip", "zip_open" => zip_open_fn(
        php_param!(filename: string)
    ) -> none; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::open() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_close" => zip_close_fn(
        php_param!(zip: none)
    ) -> void; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::close() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_read" => zip_read_fn(
        php_param!(zip: none)
    ) -> none; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::statIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_open" => zip_entry_open_fn(
        php_param!(zip_dp: none),
        php_param!(zip_entry: none),
        php_param!(mode: string = ("'rb'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"rb")))))
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_close" => zip_entry_close_fn(
        php_param!(zip_entry: none)
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_read" => zip_entry_read_fn(
        php_param!(zip_entry: none),
        php_param!(len: int = php_default!(1024))
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::getFromIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_name" => zip_entry_name_fn(
        php_param!(zip_entry: none)
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::statIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_compressedsize" => zip_entry_compressedsize_fn(
        php_param!(zip_entry: none)
    ) -> (false|int); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::statIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_filesize" => zip_entry_filesize_fn(
        php_param!(zip_entry: none)
    ) -> (false|int); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::statIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_compressionmethod" => zip_entry_compressionmethod_fn(
        php_param!(zip_entry: none)
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::statIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
];

/// `phpversion("zip")` / `ReflectionExtension::getVersion()`.
pub const VERSION: &str = "1.22.8";

impl crate::object::NativeData for ZipObj {
    fn destructor(&self) -> Option<crate::object::NativeDestructor> {
        Some(destroy_object)
    }

    // ext/zip/php_zip.c: php_zip_get_gc exposes properties only.
    fn gc_trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Some(a) = &self.archive {
            // Streams can independently keep the archive and its callbacks
            // alive. Do not subtract their references as this object's edges.
            if Rc::strong_count(a) == 1 {
                let cb = a.cb.borrow();
                for v in [&cb.progress, &cb.cancel].into_iter().flatten() {
                    visit(v);
                }
            }
        }
    }
}

/// Write a new archive atomically. Leave any existing file intact on failure.
pub fn write_archive<'a>(
    path: &std::path::Path,
    entries: impl IntoIterator<Item = (&'a std::path::Path, Option<(&'a std::path::Path, u32)>)>,
) -> std::io::Result<()> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let mut tmp = builder.tempfile_in(parent)?;
    if let Ok(metadata) = path.metadata() {
        tmp.as_file().set_permissions(metadata.permissions())?;
    }
    crate::zip_writer::write_to(tmp.as_file_mut(), entries)?;
    tmp.persist(path)?;
    Ok(())
}
