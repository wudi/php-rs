//! SPL file and directory classes (`ext/spl/spl_directory.c`):
//! SplFileInfo, DirectoryIterator, FilesystemIterator, RecursiveDirectoryIterator,
//! GlobIterator, SplFileObject and SplTempFileObject.
//!
//! Zend keeps one `spl_filesystem_object` for all seven classes and switches on
//! `intern->type` (info / dir / file). The same shape is used here: `FsData`
//! holds the path, the lazily-computed current entry name, and the per-type
//! state, so `getFilename()`, `getPath()` and the directory iterator all read
//! the same fields the C code does.

use crate::args::Arguments as CallArgs;
use std::os::unix::ffi::OsStrExt;
use std::rc::Rc;

use super::fs;
use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::{ClassEntry, class_by_id};
use crate::object::{Extra, ZObj};
use crate::resource::{ResourceKind, Stream, StreamData, make_resource};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

// spl_directory.h flags
const SPL_FILE_OBJECT_DROP_NEW_LINE: i64 = 0x1;
const SPL_FILE_OBJECT_READ_AHEAD: i64 = 0x2;
const SPL_FILE_OBJECT_SKIP_EMPTY: i64 = 0x4;
const SPL_FILE_OBJECT_READ_CSV: i64 = 0x8;
const SPL_FILE_OBJECT_MASK: i64 = 0xf;

const SPL_FILE_DIR_CURRENT_AS_FILEINFO: i64 = 0x0;
const SPL_FILE_DIR_CURRENT_AS_SELF: i64 = 0x10;
const SPL_FILE_DIR_CURRENT_AS_PATHNAME: i64 = 0x20;
const SPL_FILE_DIR_CURRENT_MODE_MASK: i64 = 0xf0;
const SPL_FILE_DIR_KEY_AS_PATHNAME: i64 = 0x0;
const SPL_FILE_DIR_KEY_AS_FILENAME: i64 = 0x100;
const SPL_FILE_DIR_KEY_MODE_MASK: i64 = 0xf00;
const SPL_FILE_DIR_SKIPDOTS: i64 = 0x1000;
const SPL_FILE_DIR_UNIXPATHS: i64 = 0x2000;
const SPL_FILE_DIR_FOLLOW_SYMLINKS: i64 = 0x4000;
const SPL_FILE_DIR_OTHERS_MASK: i64 = 0x7000;

pub(crate) const DIT_CTOR_FLAGS: i64 = 0x1;
const DIT_CTOR_GLOB: i64 = 0x2;

#[derive(Clone, Copy, PartialEq)]
enum FsType {
    Info,
    Dir,
    File,
}

pub(crate) struct FsData {
    ty: FsType,
    /// `intern->path`
    path: Option<ZStr>,
    /// `intern->file_name`: the full name of the current entry
    file_name: Option<ZStr>,
    /// `intern->orig_path` (SplFileObject only)
    orig_path: Option<ZStr>,
    flags: i64,
    pub(crate) info_class: Rc<str>,
    file_class: Rc<str>,
    // directory state
    dir_names: Vec<Vec<u8>>,
    /// `intern->u.dir.index`: the key DirectoryIterator reports
    dir_index: usize,
    /// the next `dir_names` slot readdir will hand out
    dir_cursor: usize,
    /// the slot `d_name` currently holds; None is the empty `d_name`
    dir_pos: Option<usize>,
    sub_path: Option<ZStr>,
    glob: bool,
    /// `pglob->path` of a glob stream: the directory of the current match,
    /// freed (None) on rewind and once the list runs out
    glob_path: Option<ZStr>,
    // file state: the open stream resource
    stream: Option<Zval>,
    /// the directory handle's stream resource (spl_filesystem_dir_open's
    /// `dirp`): visible to get_resources(), closed only by the destructor
    dir_stream: Option<Zval>,
    open_mode: ZStr,
    current_line: Option<ZStr>,
    current_zval: Option<Zval>,
    current_line_num: i64,
    max_line_len: i64,
    delimiter: u8,
    enclosure: u8,
    escape: i32,
    is_escape_default: bool,
    /// the `getCurrentLine` override was looked up (cached like `func_getCurr`)
    user_get_current_line: bool,
    /// ext/phar's `phar_archive_object.archive`: set on a Phar/PharData and on
    /// the iterator RecursiveDirectoryIterator they build.
    pub phar: Option<Rc<std::cell::RefCell<crate::builtins::phar::Archive>>>,
    /// Entry filename locked by a `PharFileInfo` (`fileinfo_lock_count`).
    pub phar_entry: Option<Vec<u8>>,
}

impl Drop for FsData {
    fn drop(&mut self) {
        if let Some(archive) = self.phar.take() {
            if let Some(name) = self.phar_entry.take()
                && let Ok(mut ar) = archive.try_borrow_mut()
                && let Some(entry) = ar.manifest.iter_mut().find(|e| e.filename == name)
            {
                entry.fileinfo_lock_count = entry.fileinfo_lock_count.saturating_sub(1);
            }
            super::phar::release_backing_stream(&archive);
        }
    }
}

/// `php_csv_handle_escape_argument`: -1 is "no escape" (PHP_CSV_NO_ESCAPE).
const NO_ESCAPE: i32 = -1;

impl FsData {
    /// An `SplFileInfo`-shaped state, for classes that reuse this storage.
    pub(crate) fn new_info() -> FsData {
        FsData::new(FsType::Info)
    }

    fn new(ty: FsType) -> FsData {
        FsData {
            ty,
            path: None,
            file_name: None,
            orig_path: None,
            flags: 0,
            info_class: Rc::from("SplFileInfo"),
            file_class: Rc::from("SplFileObject"),
            dir_names: Vec::new(),
            dir_index: 0,
            dir_cursor: 0,
            dir_pos: None,
            sub_path: None,
            glob: false,
            glob_path: None,
            stream: None,
            dir_stream: None,
            open_mode: ZStr::from("r"),
            current_line: None,
            current_zval: None,
            current_line_num: 0,
            max_line_len: 0,
            delimiter: b',',
            enclosure: b'"',
            escape: b'\\' as i32,
            is_escape_default: true,
            user_get_current_line: false,
            phar: None,
            phar_entry: None,
        }
    }

    /// `spl_filesystem_object_get_path`: the directory the entry lives in.
    /// For a glob stream it is `pglob->path`, which the wrapper refreshes (and
    /// frees) on every read.
    fn get_path(&self) -> Option<&ZStr> {
        if self.glob {
            // glob_wrapper.c:112: a match with no directory part leaves path NULL
            return self.glob_path.as_ref().filter(|p| !p.is_empty());
        }
        self.path.as_ref()
    }

    /// `spl_filesystem_object_get_file_name`: the full path of the current
    /// entry. Like the C function it caches the computed name in
    /// `intern->file_name`, which is what makes `fileName` appear in the
    /// object dump after any method computed it.
    pub(crate) fn file_name(&mut self) -> Option<ZStr> {
        if let Some(n) = &self.file_name {
            return Some(n.clone());
        }
        match self.ty {
            FsType::Dir => {
                // an exhausted iterator still has d_name == "" (spl_directory.c:240)
                let name = self.entry_name().unwrap_or(b"");
                let slash = if self.flags & SPL_FILE_DIR_UNIXPATHS != 0 {
                    b'/'
                } else {
                    std::path::MAIN_SEPARATOR as u8
                };
                let full = match self.get_path() {
                    Some(p) => join_entry(p, slash, name),
                    None => ZStr::from_slice(name),
                };
                self.file_name = Some(full);
                self.file_name.clone()
            }
            _ => None,
        }
    }

    /// `intern->u.dir.entry.d_name`: the entry the last `dir_read` fetched.
    /// php_glob_stream_read stores the basename of each match, not the match.
    fn entry_name(&self) -> Option<&[u8]> {
        let name = self.dir_pos.and_then(|p| self.dir_names.get(p))?.as_slice();
        if !self.glob {
            return Some(name);
        }
        Some(match name.iter().rposition(|&c| c == b'/') {
            Some(i) => &name[i + 1..],
            None => name,
        })
    }

    /// `spl_filesystem_dir_read`: fetch the next name into `d_name`.
    fn dir_read(&mut self) {
        self.file_name = None;
        if self.dir_cursor < self.dir_names.len() {
            self.dir_pos = Some(self.dir_cursor);
            self.dir_cursor += 1;
        } else {
            self.dir_pos = None;
        }
        if self.glob {
            // php_glob_stream_read refreshes pglob->path per match and frees it
            // once the list runs out
            self.glob_path = self
                .dir_pos
                .map(|p| ZStr::new(glob_path_split(&self.dir_names[p])));
        }
    }

    fn skip_dots(&self) -> bool {
        self.flags & SPL_FILE_DIR_SKIPDOTS != 0
    }

    /// Advance to the next non-dot entry when SKIP_DOTS is set.
    fn dir_read_skipping_dots(&mut self) {
        loop {
            self.dir_read();
            if !self.skip_dots() || !is_dot(self.entry_name().unwrap_or(b"")) {
                break;
            }
        }
    }

    fn is_dot(&self) -> bool {
        is_dot(self.entry_name().unwrap_or(b""))
    }

    fn initialized(&self) -> bool {
        self.path.is_some()
    }
}

fn is_dot(name: &[u8]) -> bool {
    name == b"." || name == b".."
}

fn is_invalid_or_dot(name: &[u8]) -> bool {
    name.is_empty() || is_dot(name)
}

/// `spl_filesystem_is_dot`.
fn create_info(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(FsData::new(FsType::Info)))
}

fn create_dir(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(FsData::new(FsType::Dir)))
}

fn create_file(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(FsData::new(FsType::File)))
}

pub(crate) fn is_fs(o: &ZObj) -> bool {
    o.native::<FsData, ()>(|_| ()).is_some()
}

/// `spl_filesystem_object_destroy_object`, the `dtor_obj` handler: the user
/// `__destruct` runs first, then the stream is closed and NULLed, so a later
/// method call on the object throws "Object not initialized" (bug79710).
pub(crate) fn destroy_object(vm: &mut Vm, o: &ZObj) {
    if let Some(d) = o.ce().magic.dtor.clone() {
        vm.call_destructor(o, &d);
    }
    // `phar_spl_foreign_dtor`: release the archive ref the Phar/PharData
    // object held before the stream/dir handles go away.
    let (archive, entry) = with_fs(o, |d| (d.phar.take(), d.phar_entry.take()))
        .map(|(a, e)| (a, e))
        .unwrap_or((None, None));
    with_fs(o, |d| match d.ty {
        FsType::File => d.stream = None,
        FsType::Dir => d.dir_stream = None,
        FsType::Info => {}
    });
    if let Some(archive) = archive {
        if let Some(name) = entry
            && let Ok(mut ar) = archive.try_borrow_mut()
            && let Some(ent) = ar.manifest.iter_mut().find(|e| e.filename == name)
        {
            ent.fileinfo_lock_count = ent.fileinfo_lock_count.saturating_sub(1);
        }
        super::phar::release_backing_stream(&archive);
        // Drop the object's Rc before free_alias's strong-count check so an
        // unreferenced archive can be reclaimed for its alias (util.c:1004).
        drop(archive);
    }
}

/// `spl_filesystem_object_check_handlers.clone_obj = NULL`.
pub(crate) fn uncloneable(ce: &ClassEntry) -> bool {
    ce.is_subclass_of_name(b"splfileobject") || ce.is_subclass_of_name(b"globiterator")
}

/// `spl_filesystem_object_get_method_check`: SplFileObject and GlobIterator
/// install a handler set that rejects every method call before the standard
/// lookup while the object has neither a directory handle nor an orig_path.
pub(crate) fn get_method_check(vm: &mut Vm, o: &ZObj) -> bool {
    let unset = with_fs(o, |d| {
        d.orig_path.is_none()
            && !d.initialized()
            && (o.ce().is_subclass_of_name(b"splfileobject")
                || o.ce().is_subclass_of_name(b"globiterator"))
    })
    .unwrap_or(false);
    if unset {
        vm.plain_error("The parent constructor was not called: the object is in an invalid state");
    }
    unset
}

pub(crate) fn with_fs<R>(o: &ZObj, f: impl FnOnce(&mut FsData) -> R) -> Option<R> {
    o.native::<FsData, R>(f)
}

fn this_fs(vm: &Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    is_fs(&o).then_some(o)
}

pub(crate) fn clone_data(o: &ZObj) -> Option<Extra> {
    let d = with_fs(o, |d| {
        // A cloned PharFileInfo takes another fileinfo lock (phar_object.c).
        if let (Some(archive), Some(name)) = (&d.phar, &d.phar_entry)
            && let Ok(mut ar) = archive.try_borrow_mut()
            && let Some(entry) = ar.manifest.iter_mut().find(|e| e.filename == *name)
        {
            entry.fileinfo_lock_count = entry.fileinfo_lock_count.saturating_add(1);
        }
        FsData {
            ty: d.ty,
            path: d.path.clone(),
            file_name: d.file_name.clone(),
            orig_path: d.orig_path.clone(),
            flags: d.flags,
            info_class: d.info_class.clone(),
            file_class: d.file_class.clone(),
            dir_names: d.dir_names.clone(),
            dir_index: d.dir_index,
            dir_cursor: d.dir_cursor,
            dir_pos: d.dir_pos,
            sub_path: d.sub_path.clone(),
            glob: d.glob,
            glob_path: d.glob_path.clone(),
            stream: d.stream.clone(),
            dir_stream: d.dir_stream.clone(),
            open_mode: d.open_mode.clone(),
            current_line: d.current_line.clone(),
            current_zval: d.current_zval.clone(),
            current_line_num: d.current_line_num,
            max_line_len: d.max_line_len,
            delimiter: d.delimiter,
            enclosure: d.enclosure,
            escape: d.escape,
            is_escape_default: d.is_escape_default,
            user_get_current_line: d.user_get_current_line,
            phar: d.phar.clone(),
            phar_entry: d.phar_entry.clone(),
        }
    })?;
    Some(Extra::Native(Box::new(d)))
}

// ---- construction ---------------------------------------------------------------------------

/// `spl_filesystem_info_set_filename`.
fn set_info_filename(d: &mut FsData, path: &[u8]) {
    let mut n = path.len();
    if n > 1 && path[n - 1] == b'/' {
        loop {
            n -= 1;
            if n <= 1 || path[n - 1] != b'/' {
                break;
            }
        }
        d.file_name = Some(ZStr::from_slice(&path[..n]));
    } else {
        d.file_name = Some(ZStr::from_slice(path));
    }
    while n > 1 && path[n - 1] != b'/' {
        n -= 1;
    }
    if n > 0 {
        n -= 1;
    }
    d.path = Some(ZStr::from_slice(&path[..n]));
}

/// `spl_filesystem_dir_open`: build the entry list (no I/O stream needed).
fn dir_open(vm: &mut Vm, d: &mut FsData, path: &[u8]) {
    d.ty = FsType::Dir;
    // glob:// is expanded by the glob wrapper; everything else is readdir
    let pattern = path.strip_prefix(b"glob://").unwrap_or(path);
    let names: Result<Vec<Vec<u8>>, String> = if d.glob {
        glob_entries(vm, pattern).ok_or_else(|| "operation failed".to_string())
    } else if path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"phar://") {
        // the phar wrapper's dir_opendir — keep its logged error text so
        // EH_THROW promotes the nostub / unknown-url wording (dirstream.c).
        super::phar::stream::open_dir(vm, path)
    } else {
        fs::dir_entries_burning(vm, path)
            .map_err(|e| super::streams::os_error_text(e.raw_os_error().unwrap_or(0)).to_string())
    };
    if path.len() > 1 && path.ends_with(b"/") {
        d.path = Some(ZStr::from_slice(&path[..path.len() - 1]));
    } else {
        d.path = Some(ZStr::from_slice(path));
    }
    d.dir_index = 0;
    d.dir_cursor = 0;
    d.dir_pos = None;
    d.file_name = None;
    let names = match names {
        Ok(n) => n,
        Err(msg) => {
            d.dir_names.clear();
            // php_stream_opendir(REPORT_ERRORS): the wrapper's warning text is
            // promoted to the exception by EH_THROW. The glob wrapper has no
            // error list, so it reports "operation failed".
            vm.warn(format!(
                "{}({}): Failed to open directory: {msg}",
                vm.current_function_name(),
                String::from_utf8_lossy(path)
            ));
            if vm.exception.is_none() {
                vm.throw_error(
                    "UnexpectedValueException",
                    format!(
                        "Failed to open directory \"{}\"",
                        String::from_utf8_lossy(path)
                    ),
                );
            }
            return;
        }
    };
    d.dir_names = names;
    let z = make_resource(
        vm,
        ResourceKind::Stream(Stream {
            data: StreamData::Memory {
                buf: Vec::new(),
                pos: 0,
                smax: usize::MAX,
                spill: None,
            },
            path: ZStr::from_slice(path),
            mode: ZStr::from("r"),
            readable: true,
            writable: false,
            eof: false,
            position: 0,
            stream_type: "STDIO",
            wrapper_type: None,
            wrapper_data: None,
            rbuf: Vec::new(),
            readbuflen: 0,
            readpos: 0,
            writepos: 0,
            pending_read: None,
            dechunk: None,
            buffered: false,
            context: None,
            persistent: false,
            read_filters: Vec::new(),
            write_filters: Vec::new(),
            chunk_size: crate::resource::CHUNK_SIZE,
        }),
    );
    if let Zval::Resource(r) = &z {
        r.no_fclose.set(true);
    }
    d.dir_stream = Some(z);
    let skip = d.skip_dots();
    loop {
        d.dir_read();
        if !skip || !is_dot(d.entry_name().unwrap_or(b"")) {
            break;
        }
    }
}

/// `php_glob_stream_path_split`: the directory part of one match.
fn glob_path_split(m: &[u8]) -> Vec<u8> {
    match m.iter().rposition(|&c| c == b'/') {
        // the offset after the slash, minus one unless that is the root's
        Some(i) => m[..if i > 0 { i } else { 1 }].to_vec(),
        None => Vec::new(),
    }
}

/// `spl_filesystem_object_construct`.
fn fs_construct(vm: &mut Vm, args: &mut CallArgs, ctor_flags: i64) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = if has_arg(args, 1) {
        Some(crate::vm::ops::to_long(&arg(args, 1)))
    } else {
        None
    };
    fs_construct_on(vm, &o, &path, flags, ctor_flags);
    Zval::Null
}

/// `spl_filesystem_object_construct` for an explicit object: ext/phar's
/// constructor drives the parent's setup with its own path and flags.
pub(crate) fn fs_construct_on(
    vm: &mut Vm,
    o: &ZObj,
    path: &[u8],
    arg_flags: Option<i64>,
    ctor_flags: i64,
) -> Zval {
    // spl_filesystem_object_construct: the defaults come first, then the
    // caller's $flags override only the masked bits
    let mut flags = ctor_flags & !DIT_CTOR_FLAGS;
    if ctor_flags & DIT_CTOR_FLAGS != 0 {
        flags |= SPL_FILE_DIR_KEY_AS_PATHNAME | SPL_FILE_DIR_CURRENT_AS_FILEINFO;
        if let Some(f) = arg_flags {
            // ZPP writes $flags straight into the variable: the defaults are
            // gone, SKIPDOTS included
            flags = f;
        }
    } else {
        flags |= SPL_FILE_DIR_KEY_AS_PATHNAME | SPL_FILE_DIR_CURRENT_AS_SELF;
    }
    // ZPP's "P" rejects NUL bytes before anything else
    if path.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    if path.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let already = with_fs(o, |d| d.path.is_some()).unwrap_or(false);
    if already {
        vm.plain_error("Directory object is already initialized");
        return Zval::Null;
    }
    with_fs(o, |d| d.flags = flags);
    let mut full = path.to_vec();
    if ctor_flags & DIT_CTOR_GLOB != 0 && !path.starts_with(b"glob://") {
        full = b"glob://".to_vec();
        full.extend_from_slice(path);
    }
    with_fs(o, |d| {
        d.glob = full.starts_with(b"glob://");
    });
    // dir_open can warn: EH_THROW(UnexpectedValueException) around it
    let saved = vm.error_throw.replace(b"UnexpectedValueException");
    with_fs(o, |d| dir_open(vm, d, &full));
    vm.error_throw = saved;
    Zval::Null
}

/// Expand a glob pattern to the entry list `php_glob_stream` would produce.
fn glob_entries(vm: &mut Vm, pattern: &[u8]) -> Option<Vec<Vec<u8>>> {
    let c = std::ffi::CString::new(pattern.to_vec()).ok()?;
    let mut out = Vec::new();
    if let Ok(paths) = crate::glob::expand(vm.cwd.as_bytes(), &c, 0) {
        for b in paths {
            // glob_wrapper.c:253: paths outside open_basedir are filtered
            // out silently (warn = 0)
            if fs::check_open_basedir_ex(vm, &b, false) {
                continue;
            }
            out.push(b);
        }
    }
    Some(out)
}

// ---- SplFileInfo ----------------------------------------------------------------------------

/// `FileInfoFunction`: run php_stat and promote its warning to RuntimeException.
fn stat_call(vm: &mut Vm, d: &mut FsData, kind: StatKind) -> Zval {
    let Some(name) = d.file_name() else {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    };
    let path = name.as_bytes();
    // an empty path is refused by every branch of php_stat (filestat.c:752)
    if path.is_empty() {
        return Zval::Bool(false);
    }
    // IS_ABLE_CHECK: access(2) on the plain-files path, never a stat warning
    if let Some(amode) = kind.access_mode() {
        // the phar wrapper answers url_stat: its mode bits decide
        if path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"phar://") {
            return Zval::Bool(fs::able_check(vm, path, amode));
        }
        let full = fs::abs_path(vm, path);
        let c = std::ffi::CString::new(full).unwrap_or_default();
        return Zval::Bool(unsafe { libc::access(c.as_ptr(), amode) } == 0);
    }
    let follow = !matches!(kind, StatKind::IsLink | StatKind::Type);
    let Some(b) = fs::do_stat(vm, path, if follow { 0 } else { 1 }) else {
        // IS_EXISTS_CHECK suppresses the warning entirely
        if !kind.is_exists_check() {
            let fname = vm.current_function_name();
            let l = if kind.is_link_operation() { "L" } else { "" };
            vm.throw_error(
                "RuntimeException",
                format!("{fname}(): {l}stat failed for {}", name.to_string_lossy()),
            );
        }
        return Zval::Bool(false);
    };
    const S_IFMT: i64 = 0o170000;
    match kind {
        StatKind::Perms => Zval::Long(b.mode),
        StatKind::Inode => Zval::Long(b.ino),
        StatKind::Size => Zval::Long(b.size),
        StatKind::Owner => Zval::Long(b.uid),
        StatKind::Group => Zval::Long(b.gid),
        StatKind::ATime => Zval::Long(b.atime),
        StatKind::MTime => Zval::Long(b.mtime),
        StatKind::CTime => Zval::Long(b.ctime),
        StatKind::Type => Zval::Str(ZStr::from(file_type_name(b.mode))),
        StatKind::IsW | StatKind::IsR | StatKind::IsX => unreachable!("access check above"),
        StatKind::IsFile => Zval::Bool(b.mode & S_IFMT == 0o100000),
        StatKind::IsDir => Zval::Bool(b.mode & S_IFMT == 0o040000),
        StatKind::IsLink => Zval::Bool(b.mode & S_IFMT == 0o120000),
    }
}

#[derive(Clone, Copy)]
enum StatKind {
    Perms,
    Inode,
    Size,
    Owner,
    Group,
    ATime,
    MTime,
    CTime,
    Type,
    IsW,
    IsR,
    IsX,
    IsFile,
    IsDir,
    IsLink,
}

impl StatKind {
    /// IS_ABLE_CHECK: the R/W/X check runs access(2) instead of stat.
    fn access_mode(self) -> Option<i32> {
        match self {
            StatKind::IsR => Some(libc::R_OK),
            StatKind::IsW => Some(libc::W_OK),
            StatKind::IsX => Some(libc::X_OK),
            _ => None,
        }
    }
    fn is_exists_check(self) -> bool {
        matches!(
            self,
            StatKind::IsW
                | StatKind::IsR
                | StatKind::IsX
                | StatKind::IsFile
                | StatKind::IsDir
                | StatKind::IsLink
        )
    }
    fn is_link_operation(self) -> bool {
        matches!(self, StatKind::Type | StatKind::IsLink)
    }
}

/// `php_stat`'s FS_TYPE branch.
fn file_type_name(mode: i64) -> &'static str {
    const S_IFMT: i64 = 0o170000;
    if mode & S_IFMT == 0o120000 {
        return "link";
    }
    match mode & S_IFMT {
        0o010000 => "fifo",
        0o020000 => "char",
        0o040000 => "dir",
        0o060000 => "block",
        0o100000 => "file",
        0o140000 => "socket",
        _ => "unknown",
    }
}

fn info_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    if path.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    with_fs(&o, |d| set_info_filename(d, &path));
    Zval::Null
}

/// `spl_filesystem_info_construct` on an explicit object (PharFileInfo).
pub(crate) fn info_construct_on(vm: &mut Vm, o: &ZObj, path: &[u8]) {
    let _ = vm;
    with_fs(o, |d| set_info_filename(d, path));
}

/// The basename of the current file name, after stripping `path`.
fn entry_basename(d: &mut FsData) -> Vec<u8> {
    let Some(full) = &d.file_name else {
        return Vec::new();
    };
    match d.get_path() {
        Some(p) if !p.is_empty() && p.len() < full.len() => full.as_bytes()[p.len() + 1..].to_vec(),
        _ => full.to_vec(),
    }
}

fn get_path(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| match d.get_path() {
        Some(p) => Zval::Str(p.clone()),
        None => Zval::empty_str(),
    })
    .unwrap_or(Zval::Null)
}

fn get_filename(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        if d.ty == FsType::Dir {
            return match d.entry_name() {
                Some(n) => Zval::Str(ZStr::from_slice(n)),
                None => Zval::empty_str(),
            };
        }
        if d.file_name.is_none() {
            vm.plain_error("Object not initialized");
            return Zval::Null;
        }
        Zval::Str(ZStr::new(entry_basename(d)))
    })
    .unwrap_or(Zval::Null)
}

fn get_basename(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let suffix = if has_arg(args, 0) {
        vm.zval_to_bytes_silent(&arg(args, 0))
    } else {
        Vec::new()
    };
    with_fs(&o, |d| {
        let name = if d.ty == FsType::Dir {
            match d.entry_name() {
                Some(n) => n.to_vec(),
                None => Vec::new(),
            }
        } else {
            if d.file_name.is_none() {
                vm.plain_error("Object not initialized");
                return Zval::Null;
            }
            entry_basename(d)
        };
        Zval::Str(ZStr::new(fs::php_basename(&name, &suffix)))
    })
    .unwrap_or(Zval::Null)
}

fn get_extension(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        let name = if d.ty == FsType::Dir {
            match d.entry_name() {
                Some(n) => n.to_vec(),
                None => Vec::new(),
            }
        } else {
            if d.file_name.is_none() {
                vm.plain_error("Object not initialized");
                return Zval::Null;
            }
            entry_basename(d)
        };
        let base = fs::php_basename(&name, &[]);
        match base.iter().rposition(|&c| c == b'.') {
            Some(i) => Zval::Str(ZStr::from_slice(&base[i + 1..])),
            None => Zval::empty_str(),
        }
    })
    .unwrap_or(Zval::Null)
}

fn get_pathname(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        if d.ty == FsType::Dir && d.entry_name().is_none() {
            return Zval::empty_str();
        }
        match d.file_name() {
            Some(n) => Zval::Str(n),
            None => Zval::empty_str(),
        }
    })
    .unwrap_or(Zval::Null)
}

fn stat_method(vm: &mut Vm, kind: StatKind) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| stat_call(vm, d, kind)).unwrap_or(Zval::Null)
}

macro_rules! stat_fns {
    ($($name:ident => $kind:ident),* $(,)?) => {
        $(fn $name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
            stat_method(vm, StatKind::$kind)
        })*
    };
}

stat_fns! {
    get_perms => Perms,
    get_inode => Inode,
    get_size => Size,
    get_owner => Owner,
    get_group => Group,
    get_atime => ATime,
    get_mtime => MTime,
    get_ctime => CTime,
    get_type => Type,
    is_writable => IsW,
    is_readable => IsR,
    is_executable => IsX,
    is_file => IsFile,
    is_dir => IsDir,
    is_link => IsLink,
}

fn get_link_target(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let Some(name) = with_fs(&o, |d| d.file_name()) else {
        return Zval::Null;
    };
    let name = match name {
        Some(n) => n,
        None => {
            vm.plain_error("Object not initialized");
            return Zval::Null;
        }
    };
    // expand_filepath("") fails, which only warns
    if name.is_empty() {
        let f = vm.current_function_name();
        vm.warn(format!("{f}(): No such file or directory"));
        return Zval::Bool(false);
    }
    let full = fs::abs_path(vm, name.as_bytes());
    match std::fs::read_link(std::ffi::OsStr::from_bytes(&full)) {
        Ok(t) => Zval::Str(ZStr::new(
            std::os::unix::ffi::OsStrExt::as_bytes(t.as_os_str()).to_vec(),
        )),
        Err(e) => {
            let code = e.raw_os_error().unwrap_or(0);
            vm.throw_error(
                "RuntimeException",
                format!(
                    "Unable to read link {}, error: {}",
                    name.to_string_lossy(),
                    super::streams::os_error_text(code)
                ),
            );
            Zval::Bool(false)
        }
    }
}

fn get_real_path(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    // spl_directory.c:1275-1285: an exhausted directory iterator still has a
    // (empty) file_name, and only a file stream ever sets orig_path
    let name = with_fs(&o, |d| {
        if d.ty == FsType::Dir
            && d.file_name.is_none()
            && d.entry_name().is_some_and(|n| !n.is_empty())
        {
            d.file_name()
        } else {
            d.orig_path.clone().or_else(|| d.file_name())
        }
    });
    let Some(Some(name)) = name else {
        return Zval::Bool(false);
    };
    // VCWD_REALPATH resolves "" as the cwd (zend_virtual_cwd.c:virtual_realpath)
    let full = match name.is_empty() {
        true => vm.cwd.as_bytes().to_vec(),
        false => fs::abs_path(vm, name.as_bytes()),
    };
    match std::fs::canonicalize(std::ffi::OsStr::from_bytes(&full)) {
        Ok(p) => Zval::Str(ZStr::new(
            std::os::unix::ffi::OsStrExt::as_bytes(p.as_os_str()).to_vec(),
        )),
        Err(_) => Zval::Bool(false),
    }
}

fn to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    get_pathname(vm, _args)
}

/// `zend_parse_arg_class` for the "|C" of setFileClass/setInfoClass.
fn parse_class_arg(vm: &mut Vm, args: &CallArgs, base: &str, default: &str) -> Option<Rc<str>> {
    if !has_arg(args, 0) {
        return Some(Rc::from(default));
    }
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let base_lc = base.to_ascii_lowercase();
    let ce = vm.find_class(&name);
    if !ce
        .as_ref()
        .is_some_and(|ce| ce.is_subclass_of_name(base_lc.as_bytes()))
    {
        vm.arg_type_error(
            1,
            &format!(
                "must be a class name derived from {}, {} given",
                base,
                String::from_utf8_lossy(&name)
            ),
        );
        return None;
    }
    Some(Rc::from(
        String::from_utf8_lossy(ce.unwrap().name.as_bytes()).into_owned(),
    ))
}

fn set_file_class(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    if let Some(class) = parse_class_arg(vm, args, "SplFileObject", "SplFileObject") {
        with_fs(&o, |d| d.file_class = class);
    }
    Zval::Null
}

fn set_info_class(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    if let Some(class) = parse_class_arg(vm, args, "SplFileInfo", "SplFileInfo") {
        with_fs(&o, |d| d.info_class = class);
    }
    Zval::Null
}

/// `spl_filesystem_object_create_info`: build a new SplFileInfo (or subclass).
fn create_info_of(vm: &mut Vm, path: &[u8], class: &str) -> Option<Zval> {
    let ce = vm.find_class(class.as_bytes())?;
    let o = vm.instantiate(&ce)?;
    let is_plain = ce.lcname.as_bytes() == b"splfileinfo";
    if is_plain {
        with_fs(&o, |d| set_info_filename(d, path));
    } else {
        vm.call_method_by_name(
            &Zval::Obj(o.clone()),
            b"__construct",
            vec![Zval::Str(ZStr::from_slice(path))],
        );
    }
    Some(Zval::Obj(o))
}

fn get_file_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let Some(class) = info_class_arg(vm, args, &o) else {
        return Zval::Null;
    };
    let name = with_fs(&o, |d| d.file_name());
    let Some(Some(name)) = name else {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    };
    create_info_of(vm, name.as_bytes(), &class).unwrap_or(Zval::Null)
}

/// The "|C!" of getFileInfo/getPathInfo.
fn info_class_arg(vm: &mut Vm, args: &mut CallArgs, o: &ZObj) -> Option<String> {
    if !has_arg(args, 0) || matches!(arg(args, 0), Zval::Null) {
        return with_fs(o, |d| d.info_class.to_string());
    }
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let ce = vm.find_class(&name);
    if !ce
        .as_ref()
        .is_some_and(|ce| ce.is_subclass_of_name(b"splfileinfo"))
    {
        vm.arg_type_error(
            1,
            &format!(
                "must be a class name derived from SplFileInfo or null, {} given",
                String::from_utf8_lossy(&name)
            ),
        );
        return None;
    }
    Some(String::from_utf8_lossy(ce.unwrap().name.as_bytes()).into_owned())
}

fn get_path_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let Some(class) = info_class_arg(vm, args, &o) else {
        return Zval::Null;
    };
    let name = with_fs(&o, |d| d.file_name());
    let Some(Some(name)) = name else {
        return Zval::Null;
    };
    let mut dir = name.to_vec();
    fs::zend_dirname(&mut dir);
    if dir.is_empty() {
        return Zval::Null;
    }
    create_info_of(vm, &dir, &class).unwrap_or(Zval::Null)
}

fn debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let mut a = ZArray::new();
    let (path_name, file_name, is_dir, sub_path, glob, is_file, open_mode, delim, encl) =
        with_fs(&o, |d| {
            // spl_directory.c:582: get_pathname() is NULL (and leaves
            // file_name alone) once d_name is empty
            let pn = if d.ty == FsType::Dir && d.entry_name().is_none_or(|n| n.is_empty()) {
                None
            } else {
                // get_pathname() fills intern->file_name as a side effect,
                // which is what makes the fileName property show up
                let n = d.file_name();
                if d.file_name.is_none() {
                    d.file_name = n.clone();
                }
                n
            };
            let fnm = d.file_name.as_ref().map(|full| match d.get_path() {
                Some(p) if !p.is_empty() && p.len() < full.len() => {
                    full.as_bytes()[p.len() + 1..].to_vec()
                }
                _ => full.to_vec(),
            });
            (
                pn,
                fnm,
                d.ty == FsType::Dir,
                d.sub_path.clone(),
                d.glob,
                d.ty == FsType::File,
                d.open_mode.clone(),
                d.delimiter,
                d.enclosure,
            )
        })
        .unwrap_or((
            None,
            None,
            false,
            None,
            false,
            false,
            ZStr::empty(),
            b',',
            b'"',
        ));
    // private properties use the declaring class's mangled name
    let p = |name: &str, cls: &str| Key::Str(ZStr::new(mangle(name, cls)));
    a.set(
        p("pathName", "SplFileInfo"),
        match path_name {
            Some(n) => Zval::Str(n),
            None => Zval::empty_str(),
        },
    );
    if let Some(n) = file_name {
        a.set(p("fileName", "SplFileInfo"), Zval::Str(ZStr::new(n)));
    }
    if is_dir {
        a.set(
            p("glob", "DirectoryIterator"),
            if glob {
                // intern->path, i.e. the "glob://..." string
                with_fs(&o, |d| match d.path.clone() {
                    Some(p) => Zval::Str(p),
                    None => Zval::empty_str(),
                })
                .unwrap_or(Zval::Bool(false))
            } else {
                Zval::Bool(false)
            },
        );
        a.set(
            p("subPathName", "RecursiveDirectoryIterator"),
            match sub_path {
                Some(s) => Zval::Str(s),
                None => Zval::empty_str(),
            },
        );
    }
    if is_file {
        a.set(p("openMode", "SplFileObject"), Zval::Str(open_mode));
        a.set(
            p("delimiter", "SplFileObject"),
            Zval::Str(ZStr::from(vec![delim])),
        );
        a.set(
            p("enclosure", "SplFileObject"),
            Zval::Str(ZStr::from(vec![encl])),
        );
    }
    Zval::arr(a)
}

fn mangle(name: &str, class: &str) -> Vec<u8> {
    format!("\0{class}\0{name}").into_bytes()
}

fn bad_state_ex(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    vm.plain_error("The parent constructor was not called: the object is in an invalid state");
    Zval::Null
}

// ---- DirectoryIterator ----------------------------------------------------------------------

fn dir_rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        if !d.initialized() {
            vm.plain_error("Object not initialized");
            return;
        }
        d.dir_index = 0;
        d.dir_cursor = 0;
        d.dir_pos = None;
        let skip = d.skip_dots();
        loop {
            d.dir_read();
            if !skip || !is_dot(d.entry_name().unwrap_or(b"")) {
                break;
            }
        }
    });
    Zval::Null
}

fn dir_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        if !d.initialized() {
            vm.plain_error("Object not initialized");
            return;
        }
        d.dir_index += 1;
        d.dir_read_skipping_dots();
    });
    Zval::Null
}

fn dir_valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        if !d.initialized() {
            vm.plain_error("Object not initialized");
            return Zval::Null;
        }
        Zval::Bool(d.entry_name().is_some())
    })
    .unwrap_or(Zval::Null)
}

fn dir_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        if !d.initialized() {
            vm.plain_error("Object not initialized");
            return Zval::Null;
        }
        Zval::Long(d.dir_index as i64)
    })
    .unwrap_or(Zval::Null)
}

fn dir_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    if !with_fs(&o, |d| d.initialized()).unwrap_or(false) {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    }
    Zval::Obj(o)
}

fn dir_is_dot(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        if !d.initialized() {
            vm.plain_error("Object not initialized");
            return Zval::Null;
        }
        Zval::Bool(d.is_dot())
    })
    .unwrap_or(Zval::Null)
}

fn dir_seek(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let pos = crate::vm::ops::to_long(&arg(args, 0));
    with_fs(&o, |d| {
        if !d.initialized() {
            vm.plain_error("Object not initialized");
            return;
        }
        // DirectoryIterator::seek: rewind only when going backwards
        if (d.dir_index as i64) > pos {
            d.dir_index = 0;
            d.dir_cursor = 0;
            d.dir_pos = None;
            let skip = d.skip_dots();
            loop {
                d.dir_read();
                if !skip || !is_dot(d.entry_name().unwrap_or(b"")) {
                    break;
                }
            }
        }
        while (d.dir_index as i64) < pos {
            if d.entry_name().is_none() {
                vm.throw_error(
                    "OutOfBoundsException",
                    format!("Seek position {pos} is out of range"),
                );
                return;
            }
            d.dir_index += 1;
            d.dir_read_skipping_dots();
        }
    });
    Zval::Null
}

fn dir_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        if !d.initialized() {
            vm.plain_error("Object not initialized");
            return Zval::Null;
        }
        match d.entry_name() {
            Some(n) => Zval::Str(ZStr::from_slice(n)),
            None => Zval::empty_str(),
        }
    })
    .unwrap_or(Zval::Null)
}

// ---- FilesystemIterator ---------------------------------------------------------------------

fn fs_dir_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fs_construct(vm, args, DIT_CTOR_FLAGS | SPL_FILE_DIR_SKIPDOTS)
}

fn fs_get_flags(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        Zval::Long(
            d.flags
                & (SPL_FILE_DIR_KEY_MODE_MASK
                    | SPL_FILE_DIR_CURRENT_MODE_MASK
                    | SPL_FILE_DIR_OTHERS_MASK),
        )
    })
    .unwrap_or(Zval::Null)
}

fn fs_set_flags(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let flags = crate::vm::ops::to_long(&arg(args, 0));
    with_fs(&o, |d| {
        d.flags &= !(SPL_FILE_DIR_KEY_MODE_MASK
            | SPL_FILE_DIR_CURRENT_MODE_MASK
            | SPL_FILE_DIR_OTHERS_MASK);
        d.flags |= (SPL_FILE_DIR_KEY_MODE_MASK
            | SPL_FILE_DIR_CURRENT_MODE_MASK
            | SPL_FILE_DIR_OTHERS_MASK)
            & flags;
    });
    Zval::Null
}

fn fs_dir_rewind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dir_rewind(vm, args)
}

fn fs_dir_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        if d.flags & SPL_FILE_DIR_KEY_MODE_MASK == SPL_FILE_DIR_KEY_AS_FILENAME {
            return match d.entry_name() {
                Some(n) => Zval::Str(ZStr::from_slice(n)),
                None => Zval::empty_str(),
            };
        }
        match d.file_name() {
            Some(n) => Zval::Str(n),
            None => Zval::Null,
        }
    })
    .unwrap_or(Zval::Null)
}

fn fs_dir_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let mode = with_fs(&o, |d| d.flags & SPL_FILE_DIR_CURRENT_MODE_MASK).unwrap_or(0);
    if mode == SPL_FILE_DIR_CURRENT_AS_PATHNAME {
        return with_fs(&o, |d| match d.file_name() {
            Some(n) => Zval::Str(n),
            None => Zval::Null,
        })
        .unwrap_or(Zval::Null);
    }
    if mode == SPL_FILE_DIR_CURRENT_AS_SELF & 0 {
        // unreachable: CURRENT_AS_SELF is 0x10 and handled below
    }
    if mode == SPL_FILE_DIR_CURRENT_AS_SELF {
        return Zval::Obj(o);
    }
    // CURRENT_AS_FILEINFO (0)
    let name = with_fs(&o, |d| d.file_name());
    let Some(Some(name)) = name else {
        return Zval::Null;
    };
    let class = with_fs(&o, |d| d.info_class.to_string()).unwrap_or_default();
    create_info_of(vm, name.as_bytes(), &class).unwrap_or(Zval::Null)
}

// ---- RecursiveDirectoryIterator -------------------------------------------------------------

fn rdi_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fs_construct(vm, args, DIT_CTOR_FLAGS)
}

fn rdi_has_children(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let allow_links = has_arg(args, 0) && crate::vm::ops::truthy(&arg(args, 0));
    with_fs(&o, |d| {
        if is_invalid_or_dot(d.entry_name().unwrap_or(b"")) {
            return Zval::Bool(false);
        }
        let Some(full) = d.file_name() else {
            return Zval::Bool(false);
        };
        let Some(st) = fs::do_stat(vm, full.as_bytes(), 1) else {
            return Zval::Bool(false);
        };
        const S_IFMT: i64 = 0o170000;
        if st.mode & S_IFMT == 0o120000 {
            if !allow_links && d.flags & SPL_FILE_DIR_FOLLOW_SYMLINKS == 0 {
                return Zval::Bool(false);
            }
            return match fs::do_stat(vm, full.as_bytes(), 0) {
                Some(t) => Zval::Bool(t.mode & S_IFMT == 0o040000),
                None => Zval::Bool(false),
            };
        }
        Zval::Bool(st.mode & S_IFMT == 0o040000)
    })
    .unwrap_or(Zval::Null)
}

fn rdi_get_children(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let info = with_fs(&o, |d| {
        (
            d.file_name(),
            d.entry_name().map(|n| n.to_vec()),
            d.flags,
            d.sub_path.clone(),
            d.info_class.clone(),
            d.file_class.clone(),
        )
    });
    let Some((Some(full), Some(entry), flags, sub_path, info_class, file_class)) = info else {
        return Zval::Null;
    };
    let ce = o.ce().clone();
    let Some(sub) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    let ctor = Zval::Str(full.clone());
    vm.call_method_by_name(
        &Zval::Obj(sub.clone()),
        b"__construct",
        vec![ctor, Zval::Long(flags)],
    );
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let slash = if flags & SPL_FILE_DIR_UNIXPATHS != 0 {
        b'/'
    } else {
        std::path::MAIN_SEPARATOR as u8
    };
    let new_sub = match sub_path {
        Some(sp) if !sp.is_empty() => join_entry(&sp, slash, &entry),
        _ => ZStr::from_slice(&entry),
    };
    with_fs(&sub, |d| {
        d.sub_path = Some(new_sub);
        d.info_class = info_class;
        d.file_class = file_class;
    });
    Zval::Obj(sub)
}

fn rdi_get_sub_path(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| match &d.sub_path {
        Some(s) => Zval::Str(s.clone()),
        None => Zval::empty_str(),
    })
    .unwrap_or(Zval::Null)
}

fn rdi_get_sub_pathname(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        let slash = if d.flags & SPL_FILE_DIR_UNIXPATHS != 0 {
            b'/'
        } else {
            std::path::MAIN_SEPARATOR as u8
        };
        let entry = d.entry_name().unwrap_or(b"");
        Zval::Str(match &d.sub_path {
            Some(sp) => join_entry(sp, slash, entry),
            None => ZStr::from_slice(entry),
        })
    })
    .unwrap_or(Zval::Null)
}

fn join_entry(directory: &[u8], separator: u8, name: &[u8]) -> ZStr {
    let mut path = Vec::with_capacity(directory.len() + 1 + name.len());
    path.extend_from_slice(directory);
    path.push(separator);
    path.extend_from_slice(name);
    ZStr::new(path)
}

// ---- GlobIterator ---------------------------------------------------------------------------

fn glob_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fs_construct(vm, args, DIT_CTOR_FLAGS | DIT_CTOR_GLOB)
}

fn glob_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        if !d.glob {
            vm.plain_error("GlobIterator is not initialized");
            return Zval::Null;
        }
        Zval::Long(d.dir_names.len() as i64)
    })
    .unwrap_or(Zval::Null)
}

// ---- SplFileObject --------------------------------------------------------------------------

/// `spl_filesystem_file_free_line`.
fn free_line(d: &mut FsData) {
    d.current_line = None;
    d.current_zval = None;
}

fn cannot_read(vm: &mut Vm, d: &FsData) -> Zval {
    let name = d
        .file_name
        .as_ref()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    vm.throw_error("RuntimeException", format!("Cannot read from file {name}"));
    Zval::Null
}

/// The open stream, or the "Object not initialized" error.
fn stream_mut<'a>(vm: &mut Vm, d: &'a FsData) -> Option<std::cell::RefMut<'a, Stream>> {
    let Some(Zval::Resource(r)) = &d.stream else {
        vm.plain_error("Object not initialized");
        return None;
    };
    Some(std::cell::RefMut::map(r.kind.borrow_mut(), |k| match k {
        ResourceKind::Stream(s) => s,
        _ => unreachable!(),
    }))
}

/// `spl_filesystem_file_read_ex`: read one line into `current_line`.
fn read_ex(vm: &mut Vm, d: &mut FsData, silent: bool, line_add: i64, csv: bool) -> bool {
    free_line(d);
    let eof = {
        let Some(s) = stream_mut(vm, d) else {
            return false;
        };
        s.at_eof()
    };
    if eof {
        if !silent {
            cannot_read(vm, d);
        }
        return false;
    }
    let maxlen = d.max_line_len;
    let buf = {
        let Some(mut s) = stream_mut(vm, d) else {
            return false;
        };
        if maxlen > 0 {
            s.get_line(maxlen as usize + 1, vm)
        } else {
            // grow mode: no cap (streams.c:1030 reads chunk_size at a time)
            s.get_line(usize::MAX, vm)
        }
    };
    match buf {
        None => d.current_line = Some(ZStr::empty()),
        Some(mut b) => {
            if !csv && d.flags & SPL_FILE_OBJECT_DROP_NEW_LINE != 0 {
                if b.last() == Some(&b'\n') {
                    b.pop();
                    if b.last() == Some(&b'\r') {
                        b.pop();
                    }
                }
            }
            d.current_line = Some(ZStr::new(b));
        }
    }
    d.current_line_num += line_add;
    true
}

fn is_line_empty(d: &FsData) -> bool {
    let line = d.current_line.as_ref().map(|s| s.as_bytes()).unwrap_or(b"");
    line.is_empty()
        || (d.flags & SPL_FILE_OBJECT_READ_CSV != 0
            && d.flags & SPL_FILE_OBJECT_DROP_NEW_LINE != 0
            && (line == b"\n" || line == b"\r\n"))
}

fn read_line_ex(vm: &mut Vm, o: &ZObj, silent: bool) -> bool {
    let csv = with_fs(o, |d| d.flags & SPL_FILE_OBJECT_READ_CSV != 0).unwrap_or(false);
    if csv {
        let (delim, encl, esc) = with_fs(o, |d| (d.delimiter, d.enclosure, d.escape)).unwrap();
        return read_csv(vm, o, delim, encl, esc, silent);
    }
    // a subclass overriding getCurrentLine() drives the read
    let overridden = with_fs(o, |d| {
        if !d.user_get_current_line {
            d.user_get_current_line = true;
        }
        o.ce()
            .methods
            .get(b"getcurrentline".as_slice())
            .and_then(|f| f.scope)
            .is_some_and(|id| class_by_id(id).lcname.as_bytes() != b"splfileobject")
    })
    .unwrap_or(false);
    if overridden {
        let eof = with_fs(o, |d| {
            free_line(d);
            d.stream.is_some() && {
                let s = stream_mut(vm, d);
                s.as_ref().map(|s| s.at_eof()).unwrap_or(true)
            }
        })
        .unwrap_or(true);
        if eof {
            if !silent {
                with_fs(o, |d| cannot_read(vm, d));
            }
            return false;
        }
        let r = vm.call_method_by_name(&Zval::Obj(o.clone()), b"getcurrentline", vec![]);
        let Some(v) = r else {
            return false;
        };
        let line = match v {
            Zval::Str(s) => s,
            other => {
                vm.type_error(format!(
                    "{}::getCurrentLine(): Return value must be of type string, {} returned",
                    o.class_name().c_str(),
                    other.value_name()
                ));
                return false;
            }
        };
        with_fs(o, |d| {
            if d.current_line.is_some() || d.current_zval.is_some() {
                d.current_line_num += 1;
            }
            free_line(d);
            d.current_line = Some(line);
        });
        return true;
    }
    let d_line_add = with_fs(o, |d| if d.current_line.is_some() { 1 } else { 0 }).unwrap_or(0);
    with_fs(o, |d| read_ex(vm, d, silent, d_line_add, false)).unwrap_or(false)
}

fn read_line(vm: &mut Vm, o: &ZObj, silent: bool) -> bool {
    let mut ret = read_line_ex(vm, o, silent);
    loop {
        let skip = with_fs(o, |d| {
            d.flags & SPL_FILE_OBJECT_SKIP_EMPTY != 0 && is_line_empty(d)
        })
        .unwrap_or(false);
        if !skip || !ret {
            break;
        }
        with_fs(o, |d| free_line(d));
        ret = read_line_ex(vm, o, silent);
    }
    ret
}

/// `spl_filesystem_file_read_csv`.
fn read_csv(vm: &mut Vm, o: &ZObj, delim: u8, encl: u8, esc: i32, silent: bool) -> bool {
    loop {
        // spl_filesystem_file_read: the line counter only advances once a line
        // was already read, so rewind + READ_AHEAD keeps key() at 0
        let ok = with_fs(o, |d| {
            let add = if d.current_line.is_some() { 1 } else { 0 };
            read_ex(vm, d, silent, add, true)
        })
        .unwrap_or(false);
        if !ok {
            return false;
        }
        let skip = with_fs(o, |d| {
            is_line_empty(d) && d.flags & SPL_FILE_OBJECT_SKIP_EMPTY != 0
        })
        .unwrap_or(false);
        if !skip {
            break;
        }
    }
    let line = with_fs(o, |d| d.current_line.clone())
        .flatten()
        .unwrap_or_default();
    let values = with_fs(o, |d| {
        let Some(mut s) = stream_mut(vm, d) else {
            return None;
        };
        super::csv::php_fgetcsv(vm, &mut Some(&mut s), delim, encl, esc, line.to_vec())
    })
    .flatten();
    let values = values.map_or_else(super::csv::php_bc_fgetcsv_empty_line, Zval::arr);
    with_fs(o, |d| {
        d.current_zval = Some(values);
    });
    true
}

fn file_rewind(vm: &mut Vm, o: &ZObj) -> bool {
    let ok = with_fs(o, |d| {
        let Some(mut s) = stream_mut(vm, d) else {
            return None;
        };
        Some(s.seek(0, 0, vm))
    })
    .flatten();
    let Some(ok) = ok else {
        return false;
    };
    if !ok {
        let name = with_fs(o, |d| d.file_name.as_ref().map(|n| n.to_string_lossy()))
            .flatten()
            .unwrap_or_default();
        vm.throw_error("RuntimeException", format!("Cannot rewind file {name}"));
        return false;
    }
    with_fs(o, |d| {
        free_line(d);
        d.current_line_num = 0;
    });
    if with_fs(o, |d| d.flags & SPL_FILE_OBJECT_READ_AHEAD != 0).unwrap_or(false) {
        read_line(vm, o, true);
    }
    true
}

/// `spl_filesystem_file_open`.
fn file_open(vm: &mut Vm, d: &mut FsData, use_include_path: bool) -> bool {
    d.ty = FsType::File;
    let name = d.file_name.clone().unwrap_or_default();
    // directories are refused before the open (php_stat("") is false)
    if !name.is_empty()
        && fs::do_stat(vm, name.as_bytes(), 0).is_some_and(|b| b.mode & 0o170000 == 0o040000)
    {
        d.open_mode = ZStr::empty();
        d.file_name = None;
        vm.throw_error(
            "LogicException",
            "Cannot use SplFileObject with directories",
        );
        return false;
    }
    let mode = d.open_mode.clone();
    // spl_filesystem_file_open runs under EH_THROW(RuntimeException): every
    // warning the stream layer raises becomes that exception instead.
    let saved = vm.error_throw.replace(b"RuntimeException");
    let z = open_stream(vm, &name, mode.as_bytes(), use_include_path);
    vm.error_throw = saved;
    let Some((z, orig)) = z else {
        if vm.exception.is_none() {
            vm.throw_error(
                "RuntimeException",
                format!("Cannot open file '{}'", name.to_string_lossy()),
            );
        }
        d.open_mode = ZStr::empty();
        d.file_name = None;
        return false;
    };
    d.stream = Some(z);
    d.orig_path = Some(orig.clone());
    if name.len() > 1 && name.ends_with(b"/") {
        d.file_name = Some(ZStr::from_slice(&name[..name.len() - 1]));
    }
    let mut p = orig.to_vec();
    // the path is the directory part of the stream's orig_path
    if p.len() > 1 && p.ends_with(b"/") {
        p.pop();
    }
    while p.len() > 1 && !p.ends_with(b"/") {
        p.pop();
    }
    if !p.is_empty() {
        p.pop();
    }
    d.path = Some(ZStr::new(p));
    true
}

/// `php_stream_open_wrapper_ex` for `SplFileObject::__construct`: the wrapper
/// machinery builds the stream, this wraps it in a resource of our own so the
/// object does not leak a user-visible handle.
fn open_stream(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    use_include_path: bool,
) -> Option<(Zval, ZStr)> {
    if path.is_empty() {
        vm.value_error("Path must not be empty");
        return None;
    }
    // the caption is zend_error_docref1(NULL), i.e. the running method
    let fname = vm.current_function_name();
    let (r, w) = match super::streams::stream_mode_of(path, mode) {
        Some(m) => m,
        None => {
            // plain_wrapper.c:1161 logs this into the wrapper error list
            vm.warn(format!(
                "{fname}({}): Failed to open stream: `{}' is not a valid mode for fopen",
                String::from_utf8_lossy(path),
                String::from_utf8_lossy(mode)
            ));
            return None;
        }
    };
    let ctx = Some(super::context::default_context(vm));
    // USE_PATH: `php_resolve_path` picks the include_path entry and the stream
    // opens that path, which is also what `orig_path` reports
    let mut resolved = None;
    if use_include_path {
        use std::os::unix::ffi::OsStrExt;
        if let Some(p) = vm.resolve_include_path(vm.caller_frame_idx(), path) {
            resolved = Some(p.as_os_str().as_bytes().to_vec());
        }
    }
    let opened = resolved.as_deref().unwrap_or(path);
    let o = super::streams::open_wrapper_as(vm, opened, mode, r, w, &fname, &ctx)?;
    let z = make_resource(
        vm,
        ResourceKind::Stream(Stream {
            data: o.data,
            path: ZStr::from_slice(opened),
            mode: o.mode,
            readable: r,
            writable: w,
            eof: false,
            position: 0,
            stream_type: o.stream_type,
            wrapper_type: o.wrapper_type,
            wrapper_data: o.wrapper_data,
            rbuf: Vec::new(),
            readbuflen: 0,
            readpos: 0,
            writepos: 0,
            pending_read: None,
            dechunk: None,
            buffered: false,
            context: None,
            persistent: false,
            read_filters: Vec::new(),
            write_filters: Vec::new(),
            chunk_size: crate::resource::CHUNK_SIZE,
        }),
    );
    // spl_filesystem_file_open: the object owns the stream
    if let Zval::Resource(r) = &z {
        r.no_fclose.set(true);
    }
    Some((z, ZStr::from_slice(opened)))
}

fn file_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    if name.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    let mode = if has_arg(args, 1) {
        vm.zval_to_bytes_silent(&arg(args, 1))
    } else {
        b"r".to_vec()
    };
    let already = with_fs(&o, |d| d.stream.is_some()).unwrap_or(false);
    if already {
        vm.plain_error("Cannot call constructor twice");
        return Zval::Null;
    }
    with_fs(&o, |d| {
        d.open_mode = ZStr::from_slice(&mode);
        d.file_name = Some(ZStr::from_slice(&name));
    });
    let use_include_path = has_arg(args, 2) && crate::vm::ops::truthy(&arg(args, 2));
    let ok = with_fs(&o, |d| file_open(vm, d, use_include_path)).unwrap_or(false);
    let _ = ok;
    Zval::Null
}

fn temp_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    // ZEND_NUM_ARGS, not has_arg: the args vec is default-filled to nparams
    // (spl_directory.c:2077, 2085, 2087)
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let max_memory = if nargs > 0 {
        crate::vm::ops::to_long(&arg(args, 0))
    } else {
        2 * 1024 * 1024
    };
    let already = with_fs(&o, |d| d.stream.is_some()).unwrap_or(false);
    if already {
        vm.plain_error("Cannot call constructor twice");
        return Zval::Null;
    }
    let name: Vec<u8> = if max_memory < 0 {
        b"php://memory".to_vec()
    } else if nargs > 0 {
        format!("php://temp/maxmemory:{max_memory}").into_bytes()
    } else {
        b"php://temp".to_vec()
    };
    with_fs(&o, |d| {
        d.file_name = Some(ZStr::from_slice(&name));
        d.open_mode = ZStr::from("wb");
    });
    let ok = with_fs(&o, |d| file_open(vm, d, false)).unwrap_or(false);
    if ok {
        with_fs(&o, |d| d.path = Some(ZStr::empty()));
    }
    Zval::Null
}

fn file_rewind_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    file_rewind(vm, &o);
    Zval::Null
}

fn file_eof(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        let Some(s) = stream_mut(vm, d) else {
            return Zval::Null;
        };
        Zval::Bool(s.at_eof())
    })
    .unwrap_or(Zval::Null)
}

fn file_valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    if with_fs(&o, |d| d.flags & SPL_FILE_OBJECT_READ_AHEAD != 0).unwrap_or(false) {
        return with_fs(&o, |d| {
            Zval::Bool(d.current_line.is_some() || d.current_zval.is_some())
        })
        .unwrap_or(Zval::Null);
    }
    with_fs(&o, |d| {
        if d.stream.is_none() {
            return Zval::Bool(false);
        }
        let Some(s) = stream_mut(vm, d) else {
            return Zval::Null;
        };
        Zval::Bool(!s.at_eof())
    })
    .unwrap_or(Zval::Null)
}

fn file_fgets(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    if with_fs(&o, |d| d.stream.is_none()).unwrap_or(true) {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    }
    let ok = with_fs(&o, |d| read_ex(vm, d, false, 1, false)).unwrap_or(false);
    if !ok {
        return Zval::Null;
    }
    with_fs(&o, |d| match &d.current_line {
        Some(s) => Zval::Str(s.clone()),
        None => Zval::empty_str(),
    })
    .unwrap_or(Zval::Null)
}

fn file_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    if with_fs(&o, |d| d.stream.is_none()).unwrap_or(true) {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    }
    let none =
        with_fs(&o, |d| d.current_line.is_none() && d.current_zval.is_none()).unwrap_or(true);
    if none {
        read_line(vm, &o, true);
    }
    with_fs(&o, |d| {
        let csv = d.flags & SPL_FILE_OBJECT_READ_CSV != 0;
        if d.current_line.is_some() && (!csv || d.current_zval.is_none()) {
            Zval::Str(d.current_line.clone().unwrap())
        } else if let Some(z) = &d.current_zval {
            z.clone()
        } else {
            Zval::Bool(false)
        }
    })
    .unwrap_or(Zval::Null)
}

fn file_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| Zval::Long(d.current_line_num)).unwrap_or(Zval::Null)
}

fn file_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    if with_fs(&o, |d| d.stream.is_none()).unwrap_or(true) {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    }
    let read_ahead = with_fs(&o, |d| {
        free_line(d);
        d.flags & SPL_FILE_OBJECT_READ_AHEAD != 0
    })
    .unwrap_or(false);
    if read_ahead {
        read_line(vm, &o, true);
    }
    with_fs(&o, |d| d.current_line_num += 1);
    Zval::Null
}

fn file_set_flags(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let f = crate::vm::ops::to_long(&arg(args, 0));
    with_fs(&o, |d| d.flags = f);
    Zval::Null
}

fn file_get_flags(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| Zval::Long(d.flags & SPL_FILE_OBJECT_MASK)).unwrap_or(Zval::Null)
}

fn file_set_max_line_len(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let n = crate::vm::ops::to_long(&arg(args, 0));
    if n < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    with_fs(&o, |d| d.max_line_len = n);
    Zval::Null
}

fn file_get_max_line_len(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| Zval::Long(d.max_line_len)).unwrap_or(Zval::Null)
}

fn file_has_children(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let _ = vm;
    Zval::Bool(false)
}

fn file_get_children(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let _ = vm;
    Zval::Null
}

/// `spl_csv_enclosure_param_handling` / `php_csv_handle_escape_argument`.
fn csv_escape(vm: &mut Vm, v: Option<Zval>, argno: usize, d: &FsData) -> Option<i32> {
    match v {
        None => {
            if d.is_escape_default {
                let (file, line) = vm.current_location();
                let f = vm.current_function_name();
                vm.error_at(
                    crate::vm::E::DEPRECATED,
                    &format!("{f}(): the $escape parameter must be provided, as its default value will change, either explicitly or via SplFileObject::setCsvControl()"),
                    file,
                    line,
                );
                if vm.exception.is_some() {
                    return None;
                }
            }
            Some(d.escape)
        }
        Some(v) => {
            let e = super::csv::handle_escape(vm, Some(v), argno);
            (e != -2).then_some(e)
        }
    }
}

/// `SplFileObject::fscanf`: read the next line, then `php_sscanf_internal`
/// over it (spl_directory.c:2574).
fn file_fscanf(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    if with_fs(&o, |d| d.stream.is_none()).unwrap_or(true) {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    }
    if !with_fs(&o, |d| read_ex(vm, d, false, 0, false)).unwrap_or(false) {
        return Zval::Null;
    }
    let Some(line) = with_fs(&o, |d| d.current_line.clone()).flatten() else {
        return Zval::Null;
    };
    let fmt = vm.zval_to_bytes_silent(&arg(args, 0));
    let vars = if args.len() > 1 {
        Some(&args.slice(1..))
    } else {
        None
    };
    super::scanf::scan_internal(vm, &line, &fmt, vars)
}

fn file_fgetcsv(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    // ZEND_NUM_ARGS: the args vec is default-filled to nparams
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let (mut delim, mut encl, _esc) =
        with_fs(&o, |d| (d.delimiter, d.enclosure, d.escape)).unwrap();
    if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        let b = vm.zval_to_bytes_silent(&arg(args, 0));
        if b.len() != 1 {
            vm.arg_value_error(1, "must be a single character");
            return Zval::Null;
        }
        delim = b[0];
    }
    if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let b = vm.zval_to_bytes_silent(&arg(args, 1));
        if b.len() != 1 {
            vm.arg_value_error(2, "must be a single character");
            return Zval::Null;
        }
        encl = b[0];
    }
    let esc = {
        let d = with_fs(&o, |d| (d.escape, d.is_escape_default)).unwrap();
        let mut tmp = FsData::new(FsType::File);
        tmp.escape = d.0;
        tmp.is_escape_default = d.1;
        // ZEND_NUM_ARGS: the vec is default-filled, so has_arg is always true
        let given = nargs > 2;
        match csv_escape(vm, given.then(|| arg(args, 2)), 3, &tmp) {
            Some(e) => e,
            None => return Zval::Null,
        }
    };
    let _ = esc;
    if with_fs(&o, |d| d.stream.is_none()).unwrap_or(true) {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    }
    if !read_csv(vm, &o, delim, encl, esc, true) {
        return Zval::Bool(false);
    }
    with_fs(&o, |d| d.current_zval.clone())
        .flatten()
        .unwrap_or(Zval::Bool(false))
}

fn file_fputcsv(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    // ZEND_NUM_ARGS: the args vec is default-filled to nparams
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    // CHECK_SPL_FILE_OBJECT_IS_INITIALIZED runs before the escape parameter is
    // even looked at (spl_directory.c:2367)
    if with_fs(&o, |d| d.stream.is_none()).unwrap_or(true) {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    }
    let Some(fields) = arg(args, 0).as_arr().cloned() else {
        vm.arg_type_error(1, "must be of type array");
        return Zval::Null;
    };
    let (mut delim, mut encl) = with_fs(&o, |d| (d.delimiter, d.enclosure)).unwrap();
    if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let b = vm.zval_to_bytes_silent(&arg(args, 1));
        if b.len() != 1 {
            vm.arg_value_error(2, "must be a single character");
            return Zval::Null;
        }
        delim = b[0];
    }
    if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
        let b = vm.zval_to_bytes_silent(&arg(args, 2));
        if b.len() != 1 {
            vm.arg_value_error(3, "must be a single character");
            return Zval::Null;
        }
        encl = b[0];
    }
    let (esc_def, esc_val) = with_fs(&o, |d| (d.is_escape_default, d.escape)).unwrap();
    let mut tmp = FsData::new(FsType::File);
    tmp.escape = esc_val;
    tmp.is_escape_default = esc_def;
    let esc = match csv_escape(vm, (nargs > 3).then(|| arg(args, 3)), 4, &tmp) {
        Some(e) => e,
        None => return Zval::Null,
    };
    let eol = if has_arg(args, 4) && !matches!(arg(args, 4), Zval::Null) {
        vm.zval_to_bytes_silent(&arg(args, 4))
    } else {
        b"\n".to_vec()
    };
    let line = super::csv::build_csv_line(vm, &fields, delim, encl, esc, &eol);
    with_fs(&o, |d| {
        let Some(mut s) = stream_mut(vm, d) else {
            return Zval::Null;
        };
        match s.write(&line, vm) {
            Some(n) => Zval::Long(n as i64),
            None => Zval::Bool(false),
        }
    })
    .unwrap_or(Zval::Null)
}

fn file_set_csv_control(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let mut delim = b',';
    let mut encl = b'"';
    if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        let b = vm.zval_to_bytes_silent(&arg(args, 0));
        if b.len() != 1 {
            vm.arg_value_error(1, "must be a single character");
            return Zval::Null;
        }
        delim = b[0];
    }
    if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let b = vm.zval_to_bytes_silent(&arg(args, 1));
        if b.len() != 1 {
            vm.arg_value_error(2, "must be a single character");
            return Zval::Null;
        }
        encl = b[0];
    }
    // ZEND_NUM_ARGS: the args vec is default-filled, so an omitted escape
    // still reaches handle_escape and its deprecation (spl_directory.c:2423)
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let explicit = nargs > 2;
    let esc = super::csv::handle_escape(vm, explicit.then(|| arg(args, 2)), 3);
    if esc == -2 {
        return Zval::Null;
    }
    with_fs(&o, |d| {
        if explicit {
            d.is_escape_default = false;
        }
        d.delimiter = delim;
        d.enclosure = encl;
        d.escape = esc;
    });
    Zval::Null
}

fn file_get_csv_control(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        let mut a = ZArray::new();
        a.set(Key::Int(0), Zval::Str(ZStr::from(vec![d.delimiter])));
        a.set(Key::Int(1), Zval::Str(ZStr::from(vec![d.enclosure])));
        a.set(
            Key::Int(2),
            Zval::Str(ZStr::from(if d.escape == NO_ESCAPE {
                Vec::new()
            } else {
                vec![d.escape as u8]
            })),
        );
        Zval::arr(a)
    })
    .unwrap_or(Zval::Null)
}

fn file_flock(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let op = crate::vm::ops::to_long(&arg(args, 0));
    if with_fs(&o, |d| d.stream.is_none()).unwrap_or(true) {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    }
    // php_flock_common (file.c:185)
    let act = op & 3;
    if !(1..=3).contains(&act) {
        vm.arg_value_error(1, "must be one of LOCK_SH, LOCK_EX, or LOCK_UN");
        return Zval::Null;
    }
    let wouldblock = has_arg(args, 1).then(|| arg(args, 1));
    if let Some(Zval::Ref(r)) = &wouldblock {
        *r.0.val.borrow_mut() = Zval::Long(0);
    }
    let mut mode = match act {
        1 => libc::LOCK_SH,
        2 => libc::LOCK_EX,
        _ => libc::LOCK_UN,
    };
    if op & 4 != 0 {
        mode |= libc::LOCK_NB;
    }
    let rc = with_fs(&o, |d| {
        let Some(s) = stream_mut(vm, d) else {
            return None;
        };
        // a memory stream has no set_option handler: NOTIMPL fails the lock
        let StreamData::File(f) = &s.data else {
            return Some(-1);
        };
        use std::os::unix::io::AsRawFd;
        Some(unsafe { libc::flock(f.as_raw_fd(), mode) })
    })
    .flatten();
    match rc {
        Some(0) => Zval::Bool(true),
        _ => {
            if op != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK)
            {
                if let Some(Zval::Ref(r)) = &wouldblock {
                    *r.0.val.borrow_mut() = Zval::Long(1);
                }
            }
            Zval::Bool(false)
        }
    }
}

fn file_fflush(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        let Some(mut s) = stream_mut(vm, d) else {
            return Zval::Null;
        };
        Zval::Bool(s.flush(vm))
    })
    .unwrap_or(Zval::Null)
}

fn file_ftell(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        let Some(mut s) = stream_mut(vm, d) else {
            return Zval::Null;
        };
        match s.tell() {
            Some(p) => Zval::Long(p as i64),
            None => Zval::Bool(false),
        }
    })
    .unwrap_or(Zval::Null)
}

fn file_fseek(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let pos = crate::vm::ops::to_long(&arg(args, 0));
    let whence = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    with_fs(&o, |d| {
        free_line(d);
        let Some(mut s) = stream_mut(vm, d) else {
            return Zval::Null;
        };
        Zval::Long(if s.seek(pos, whence, vm) { 0 } else { -1 })
    })
    .unwrap_or(Zval::Null)
}

fn file_fgetc(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        free_line(d);
        let Some(mut s) = stream_mut(vm, d) else {
            return Zval::Null;
        };
        match s.read_some(1, vm) {
            Some(b) if b.is_empty() => Zval::Bool(false),
            Some(b) => {
                let newline = b[0] == b'\n';
                drop(s);
                if newline {
                    d.current_line_num += 1;
                }
                Zval::Str(ZStr::new(b))
            }
            None => Zval::Bool(false),
        }
    })
    .unwrap_or(Zval::Null)
}

fn file_fpassthru(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let mut out = Vec::new();
    with_fs(&o, |d| {
        let Some(mut s) = stream_mut(vm, d) else {
            return;
        };
        loop {
            match s.read_some(8192, vm) {
                Some(b) if b.is_empty() => break,
                Some(b) => out.extend_from_slice(&b),
                None => break,
            }
        }
    });
    let n = out.len();
    vm.output_write(&out);
    Zval::Long(n as i64)
}

fn file_fwrite(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let mut data = vm.zval_to_bytes_silent(&arg(args, 0));
    if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let l = crate::vm::ops::to_long(&arg(args, 1));
        data.truncate(if l < 0 { 0 } else { l as usize });
    }
    if data.is_empty() {
        return Zval::Long(0);
    }
    with_fs(&o, |d| {
        let Some(mut s) = stream_mut(vm, d) else {
            return Zval::Null;
        };
        match s.write(&data, vm) {
            Some(n) => Zval::Long(n as i64),
            None => Zval::Bool(false),
        }
    })
    .unwrap_or(Zval::Null)
}

fn file_fread(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let len = crate::vm::ops::to_long(&arg(args, 0));
    if len <= 0 {
        vm.arg_value_error(1, "must be greater than 0");
        return Zval::Null;
    }
    with_fs(&o, |d| {
        let Some(mut s) = stream_mut(vm, d) else {
            return Zval::Null;
        };
        match s.read_some(len as usize, vm) {
            Some(b) => Zval::Str(ZStr::new(b)),
            None => Zval::Bool(false),
        }
    })
    .unwrap_or(Zval::Null)
}

fn file_fstat(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    with_fs(&o, |d| {
        let Some(s) = stream_mut(vm, d) else {
            return Zval::Null;
        };
        match fs::stream_stat(&s) {
            Some(b) => Zval::arr(b.to_array()),
            None => {
                vm.warn("fstat(): stat failed");
                Zval::Bool(false)
            }
        }
    })
    .unwrap_or(Zval::Null)
}

fn file_ftruncate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let size = crate::vm::ops::to_long(&arg(args, 0));
    if size < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    with_fs(&o, |d| {
        let name = d
            .file_name
            .as_ref()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        let Some(mut s) = stream_mut(vm, d) else {
            return Zval::Null;
        };
        if !s.truncate_supported() {
            vm.throw_error("LogicException", format!("Can't truncate file {name}"));
            return Zval::Null;
        }
        Zval::Bool(s.truncate(size as u64))
    })
    .unwrap_or(Zval::Null)
}

fn file_seek(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let line_pos = crate::vm::ops::to_long(&arg(args, 0));
    if line_pos < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if with_fs(&o, |d| d.stream.is_none()).unwrap_or(true) {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    }
    if !file_rewind(vm, &o) {
        return Zval::Null;
    }
    let mut i = 0;
    while i < line_pos {
        if !read_line(vm, &o, true) {
            return Zval::Null;
        }
        i += 1;
    }
    if line_pos > 0 && with_fs(&o, |d| d.flags & SPL_FILE_OBJECT_READ_AHEAD == 0).unwrap_or(false) {
        with_fs(&o, |d| {
            d.current_line_num += 1;
            free_line(d);
        });
    }
    Zval::Null
}

fn file_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    if with_fs(&o, |d| d.stream.is_none()).unwrap_or(true) {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    }
    if with_fs(&o, |d| d.current_line.is_none()).unwrap_or(false) {
        if !read_line(vm, &o, false) {
            return Zval::Null;
        }
    }
    with_fs(&o, |d| match &d.current_line {
        Some(s) => Zval::Str(s.clone()),
        None => Zval::empty_str(),
    })
    .unwrap_or(Zval::Null)
}

// ---- class tables ---------------------------------------------------------------------------

const INFO_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", info_construct),
    ("getpath", get_path),
    ("getfilename", get_filename),
    ("getbasename", get_basename),
    ("getextension", get_extension),
    ("getpathname", get_pathname),
    ("getperms", get_perms),
    ("getinode", get_inode),
    ("getsize", get_size),
    ("getowner", get_owner),
    ("getgroup", get_group),
    ("getatime", get_atime),
    ("getmtime", get_mtime),
    ("getctime", get_ctime),
    ("gettype", get_type),
    ("iswritable", is_writable),
    ("isreadable", is_readable),
    ("isexecutable", is_executable),
    ("isfile", is_file),
    ("isdir", is_dir),
    ("islink", is_link),
    ("getlinktarget", get_link_target),
    ("getrealpath", get_real_path),
    ("getfileinfo", get_file_info),
    ("getpathinfo", get_path_info),
    ("openfile", open_file),
    ("setfileclass", set_file_class),
    ("setinfoclass", set_info_class),
    ("__tostring", to_string),
    ("__debuginfo", debug_info),
    ("_bad_state_ex", bad_state_ex),
];

fn open_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fs(vm) else {
        return Zval::Null;
    };
    let mode = if has_arg(args, 0) {
        vm.zval_to_bytes_silent(&arg(args, 0))
    } else {
        b"r".to_vec()
    };
    // create_type's "|Sbr!": the context is a resource or null
    if has_arg(args, 2) {
        match &arg(args, 2) {
            Zval::Resource(_) | Zval::Null => {}
            v => {
                vm.arg_type_error(
                    3,
                    &format!("must be of type resource or null, {} given", v.value_name()),
                );
                return Zval::Null;
            }
        }
    }
    let name = with_fs(&o, |d| d.file_name());
    let class = with_fs(&o, |d| d.file_class.to_string()).unwrap_or_default();
    let Some(Some(name)) = name else {
        vm.plain_error("Object not initialized");
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(class.as_bytes()) else {
        return Zval::Null;
    };
    let Some(n) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    if ce.lcname.as_bytes() == b"splfileobject" {
        with_fs(&n, |d| {
            d.file_name = Some(name.clone());
            d.open_mode = ZStr::from_slice(&mode);
        });
        with_fs(&n, |d| file_open(vm, d, false));
    } else {
        vm.call_method_by_name(
            &Zval::Obj(n.clone()),
            b"__construct",
            vec![Zval::Str(name), Zval::Str(ZStr::from_slice(&mode))],
        );
    }
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Obj(n)
}

const DIR_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", dir_construct),
    ("getfilename", get_filename),
    ("getextension", get_extension),
    ("getbasename", get_basename),
    ("isdot", dir_is_dot),
    ("rewind", dir_rewind),
    ("valid", dir_valid),
    ("key", dir_key),
    ("current", dir_current),
    ("next", dir_next),
    ("seek", dir_seek),
    ("__tostring", dir_to_string),
];

fn dir_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fs_construct(vm, args, 0)
}

const FS_ITER_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", fs_dir_construct),
    ("rewind", fs_dir_rewind),
    ("key", fs_dir_key),
    ("current", fs_dir_current),
    ("getflags", fs_get_flags),
    ("setflags", fs_set_flags),
];

const RDI_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", rdi_construct),
    ("haschildren", rdi_has_children),
    ("getchildren", rdi_get_children),
    ("getsubpath", rdi_get_sub_path),
    ("getsubpathname", rdi_get_sub_pathname),
];

const GLOB_METHODS: &[(&str, crate::func::BuiltinFn)] =
    &[("__construct", glob_construct), ("count", glob_count)];

const FILE_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", file_construct),
    ("rewind", file_rewind_m),
    ("eof", file_eof),
    ("valid", file_valid),
    ("fgets", file_fgets),
    ("fread", file_fread),
    ("fgetcsv", file_fgetcsv),
    ("fscanf", file_fscanf),
    ("fputcsv", file_fputcsv),
    ("setcsvcontrol", file_set_csv_control),
    ("getcsvcontrol", file_get_csv_control),
    ("flock", file_flock),
    ("fflush", file_fflush),
    ("ftell", file_ftell),
    ("fseek", file_fseek),
    ("fgetc", file_fgetc),
    ("fpassthru", file_fpassthru),
    ("fwrite", file_fwrite),
    ("fstat", file_fstat),
    ("ftruncate", file_ftruncate),
    ("current", file_current),
    ("key", file_key),
    ("next", file_next),
    ("setflags", file_set_flags),
    ("getflags", file_get_flags),
    ("setmaxlinelen", file_set_max_line_len),
    ("getmaxlinelen", file_get_max_line_len),
    ("haschildren", file_has_children),
    ("getchildren", file_get_children),
    ("seek", file_seek),
    ("getcurrentline", file_fgets),
    ("__tostring", file_to_string),
];

const TEMP_METHODS: &[(&str, crate::func::BuiltinFn)] = &[("__construct", temp_construct)];

macro_rules! fs_class {
    ($name:literal, $methods:ident, $create:ident) => {
        BuiltinClass {
            name: $name,
            methods: $methods,
            create: Some($create),
            no_new: false,
            no_clone: false,
            inherit_to_implementors: false,
            on_inherit: None,
            ctor_error: None,
        }
    };
}

pub static SPL_FILE_INFO: BuiltinClass = fs_class!("splfileinfo", INFO_METHODS, create_info);
pub static DIRECTORY_ITERATOR: BuiltinClass =
    fs_class!("directoryiterator", DIR_METHODS, create_dir);
pub static FILESYSTEM_ITERATOR: BuiltinClass =
    fs_class!("filesystemiterator", FS_ITER_METHODS, create_dir);
pub static RECURSIVE_DIRECTORY_ITERATOR: BuiltinClass =
    fs_class!("recursivedirectoryiterator", RDI_METHODS, create_dir);
pub static GLOB_ITERATOR: BuiltinClass = fs_class!("globiterator", GLOB_METHODS, create_dir);
pub static SPL_FILE_OBJECT: BuiltinClass = fs_class!("splfileobject", FILE_METHODS, create_file);
pub static SPL_TEMP_FILE_OBJECT: BuiltinClass =
    fs_class!("spltempfileobject", TEMP_METHODS, create_file);

impl crate::object::NativeData for FsData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        for v in [&self.stream, &self.dir_stream, &self.current_zval]
            .into_iter()
            .flatten()
        {
            visit(v);
        }
        // Phar metadata is serialized bytes, not an object graph.
    }
}
