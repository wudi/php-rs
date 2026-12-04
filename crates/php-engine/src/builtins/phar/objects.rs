//! The `Phar`, `PharData` and `PharFileInfo` classes (`ext/phar/phar_object.c`).
//!
//! Messages and the order of checks follow phar_object.c verbatim: the phpt
//! suite asserts `PharException` text byte for byte.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::cell::RefCell;
use std::rc::Rc;

use super::stream as pstream;
use super::{
    Archive, Entry, PHAR_ENT_COMPRESSED_BZ2, PHAR_ENT_COMPRESSED_GZ, PHAR_ENT_COMPRESSED_NONE,
    PHAR_ENT_COMPRESSION_MASK, PHAR_FILE_COMPRESSED_BZ2, PHAR_FILE_COMPRESSED_GZ,
    PHAR_FILE_COMPRESSION_MASK, PHAR_FORMAT_PHAR, PHAR_FORMAT_SAME, PHAR_FORMAT_TAR,
    PHAR_FORMAT_ZIP, flush, path_check, path_is_magic_phar, readonly,
};
use crate::builtins::spl_directory::{self, with_fs};
use crate::builtins::{BuiltinClass, arg, has_arg, this_obj};
use crate::func::BuiltinFn;
use crate::object::Extra;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// A `Phar`/`PharData` object's native state: the archive plus the flags the
/// constructor's second argument carried.
fn create(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(spl_directory::FsData::new_info()))
}

/// `PHAR_ARCHIVE_OBJECT()`.
fn archive(vm: &mut Vm) -> Option<Rc<RefCell<Archive>>> {
    pstream::this_archive(vm)
}

fn bytes(vm: &mut Vm, args: &CallArgs, i: usize) -> Vec<u8> {
    match args.get(i) {
        Some(v) => vm.zval_to_bytes_silent(&v.deref()),
        None => Vec::new(),
    }
}

fn sval(v: &[u8]) -> String {
    // PHP error text embeds path bytes as-is (latin1), not U+FFFD replacement
    // (create_path_error.phpt).
    v.iter().map(|&b| char::from(b)).collect()
}

fn e(fname: &[u8]) -> String {
    sval(fname)
}

/// `phar_flush` with the error promoted to a `PharException`.
fn do_flush(vm: &mut Vm, a: &Rc<RefCell<Archive>>) {
    if let Err(msg) = flush(vm, a) {
        vm.throw_error("PharException", msg);
    }
}

fn throw_unexpected(vm: &mut Vm, msg: impl AsRef<str>) {
    vm.throw_error("UnexpectedValueException", msg);
}

fn throw_bad(vm: &mut Vm, msg: impl AsRef<str>) {
    vm.throw_error("BadMethodCallException", msg);
}

fn throw_phar(vm: &mut Vm, msg: impl AsRef<str>) {
    vm.throw_error("PharException", msg);
}

/// Read every live entry's contents under its *current* compression flags.
/// `flush_phar` re-reads an entry through `entry_content`, which decodes with
/// the flags in force at that moment, so a caller that flips the flags
/// (`compressFiles`, `decompressFiles`) must snapshot the data first.
fn cache_contents(ar: &mut Archive, err: &mut Option<String>) {
    let raw = match &ar.deferred_image {
        Some(bytes) => (**bytes).clone(),
        None => match super::archive_image(&ar.fname, ar.compression) {
            Ok(raw) => raw,
            Err(message) => {
                if err.is_none() {
                    *err = Some(message);
                }
                return;
            }
        },
    };
    let fname = ar.fname.clone();
    for e in ar
        .manifest
        .iter_mut()
        .filter(|e| !e.is_deleted && !e.is_dir)
    {
        if e.content.is_none() {
            match super::entry_content(&raw, e, &fname) {
                Ok(c) => e.content = Some(c),
                Err(m) => {
                    if err.is_none() {
                        *err = Some(m);
                    }
                }
            }
        }
    }
}

// ---- construction ------------------------------------------------------------------------

/// `Phar::__construct` / `PharData::__construct`.
fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let is_data = o.ce().is_subclass_of_name(b"phardata");
    let fname = bytes(vm, args, 0);
    let flags = if has_arg(args, 1) {
        Some(crate::vm::ops::to_long(&arg(args, 1)))
    } else {
        None
    };
    // ZPP "p" rejects a NUL byte
    if fname.contains(&0) {
        vm.value_error(
            "Phar::__construct(): Argument #1 ($filename) must not contain any null bytes",
        );
        return Zval::Null;
    }
    let alias = if has_arg(args, 2) && !arg(args, 2).is_null() {
        Some(bytes(vm, args, 2))
    } else {
        None
    };
    let format = if is_data && has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        0
    };
    let already = with_fs(&o, |d| d.phar.is_some()).unwrap_or(false);
    if already {
        throw_bad(vm, "Cannot call constructor twice");
        return Zval::Null;
    }
    // `phar_split_fname`: the archive part, for RecursiveDirectoryIterator.
    // phar_object.c:1152 uses for_create=2 so an existing file still matches.
    vm.ext.phar.cwd = vm.cwd.as_bytes().to_vec();
    let (arch, entry, split) =
        match super::split_fname(&vm.ext.phar, &fname, if is_data { 0 } else { 1 }, 2) {
            Some((a, e)) => (a, e, true),
            None => (fname.clone(), b"/".to_vec(), false),
        };
    // phar_split_fname resolves the archive path itself; when it failed the
    // name is reported exactly as given (a relative or `phar://` string).
    // expand_filepath failure (e.g. PATH_MAX) becomes the empty-message
    // constructor error (bug77396.phpt / phar_object.c:1185).
    let real = if split {
        match crate::builtins::fs::expand_filepath(vm, &arch, None) {
            Some(p) => p,
            None => {
                vm.throw_error(
                    "UnexpectedValueException",
                    "Phar creation or opening failed",
                );
                return Zval::Null;
            }
        }
    } else {
        arch
    };
    let a = match super::open_or_create(vm, &real, alias.as_deref(), is_data, true) {
        Ok(a) => a,
        Err(msg) => {
            if msg.is_empty() {
                vm.throw_error(
                    "UnexpectedValueException",
                    "Phar creation or opening failed",
                );
            } else {
                vm.throw_error("UnexpectedValueException", msg);
            }
            return Zval::Null;
        }
    };
    if is_data && a.borrow().is_tar && a.borrow().is_brandnew && format == PHAR_FORMAT_ZIP {
        a.borrow_mut().is_zip = true;
        a.borrow_mut().is_tar = false;
    }
    let (is_arch_data, is_tar, is_zip) = {
        let ar = a.borrow();
        (ar.is_data, ar.is_tar, ar.is_zip)
    };
    // the executable/data split: a `Phar` only holds .phar archives, a
    // `PharData` only plain tar/zip ones
    let arch_is_data = is_tar || is_zip;
    if is_data && !is_arch_data && !arch_is_data {
        // a plain phar opened through PharData
        let name = a.borrow().fname.clone();
        throw_unexpected(
            vm,
            format!(
                "Cannot open '{}' as a PharData object. Use Phar::__construct() for executable archives",
                e(&name)
            ),
        );
        return Zval::Null;
    }
    if (is_data && !is_arch_data) || (!is_data && is_arch_data) {
        if is_data {
            throw_unexpected(
                vm,
                "PharData class can only be used for non-executable tar and zip archives",
            );
        } else {
            throw_unexpected(
                vm,
                "Phar class can only be used for executable tar and zip archives",
            );
        }
        return Zval::Null;
    }
    // phar_object.c:1223-1228 — when split succeeded, append entry (even "/")
    // so RDI opens `phar://archive/`; a failed split keeps bare `phar://archive`.
    let mut sub = b"phar://".to_vec();
    sub.extend_from_slice(&a.borrow().fname);
    if split {
        sub.extend_from_slice(&entry);
    }
    with_fs(&o, |d| {
        d.phar = Some(a.clone());
    });
    // zend_call_known_instance_method(RecursiveDirectoryIterator::__construct):
    // call the parent Func so warnings say RDI, not Phar::__construct.
    const SKIPDOTS_UNIX: i64 = 0x1000 | 0x2000;
    let flags_val = flags.unwrap_or(SKIPDOTS_UNIX);
    if let Some(ce) = vm.find_class(b"recursivedirectoryiterator")
        && let Some(ctor) = ce.methods.get(b"__construct".as_slice())
    {
        vm.call_method_func(
            o.clone(),
            ctor.clone(),
            vec![Zval::from(sub), Zval::Long(flags_val)],
        );
    } else {
        spl_directory::fs_construct_on(
            vm,
            &o,
            &sub,
            Some(flags_val),
            spl_directory::DIT_CTOR_FLAGS,
        );
    }
    if vm.exception.is_some() {
        return Zval::Null;
    }
    // phar_object.c:1238 — the constructor's is_data wins over the parse
    a.borrow_mut().is_data = is_data;
    with_fs(&o, |d| d.info_class = Rc::from("PharFileInfo"));
    Zval::Null
}

// ---- static methods ----------------------------------------------------------------------

fn api_version(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let _ = vm;
    Zval::from(super::API_VERSION)
}

fn can_compress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let method = if has_arg(args, 0) {
        crate::vm::ops::to_long(&arg(args, 0))
    } else {
        0
    };
    match method {
        x if x == PHAR_ENT_COMPRESSED_GZ as i64 => Zval::Bool(super::zlib_loaded(vm)),
        x if x == PHAR_ENT_COMPRESSED_BZ2 as i64 => Zval::Bool(super::bz2_loaded(vm)),
        _ => Zval::Bool(super::zlib_loaded(vm) || super::bz2_loaded(vm)),
    }
}

fn can_write(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Bool(!readonly(vm))
}

fn get_supported_compression(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut arr = crate::array::ZArray::new();
    if super::zlib_loaded(vm) {
        arr.push(Zval::from("GZ"));
    }
    if super::bz2_loaded(vm) {
        arr.push(Zval::from("BZIP2"));
    }
    Zval::arr(arr)
}

fn get_supported_signatures(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut arr = crate::array::ZArray::new();
    for n in ["MD5", "SHA-1", "SHA-256", "SHA-512"] {
        arr.push(Zval::from(n));
    }
    if super::openssl_loaded(vm) {
        for n in ["OpenSSL", "OpenSSL_SHA256", "OpenSSL_SHA512"] {
            arr.push(Zval::from(n));
        }
    }
    Zval::arr(arr)
}

fn create_default_stub(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let index = if has_arg(args, 0) && !arg(args, 0).is_null() {
        bytes(vm, args, 0)
    } else {
        b"index.php".to_vec()
    };
    let web = if has_arg(args, 1) && !arg(args, 1).is_null() {
        bytes(vm, args, 1)
    } else {
        b"index.php".to_vec()
    };
    if index.len() > 400 {
        throw_phar(
            vm,
            format!(
                "Illegal filename passed in for stub creation, was {} characters long, and only 400 or less is allowed",
                index.len()
            ),
        );
        return Zval::Null;
    }
    if web.len() > 400 {
        throw_phar(
            vm,
            format!(
                "Illegal web filename passed in for stub creation, was {} characters long, and only 400 or less is allowed",
                web.len()
            ),
        );
        return Zval::Null;
    }
    Zval::Str(default_stub(&index, &web))
}

/// `phar_get_stub` (stub.h): the template with the two placeholders filled.
pub fn default_stub(index: &[u8], web: &[u8]) -> ZStr {
    const TEMPLATE: &str = include_str!("stub_template.txt");
    // `newstub_len` in stub.h is 6623, and LEN is the buffer size
    // `name_len + web_len + newstub_len` where both lengths count the NUL
    let len = index.len() + web.len() + 2 + 6623;
    let filled = TEMPLATE
        .replacen("@@WEB@@", &sval(web), 1)
        .replacen("@@INDEX@@", &sval(index), 1)
        .replacen("const LEN = 6641;", &format!("const LEN = {len};"), 1);
    ZStr::new(filled.into_bytes())
}

fn running(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let return_phar = !has_arg(args, 0) || crate::vm::ops::truthy(&arg(args, 0));
    let (file, _) = vm.current_location();
    if file
        .as_bytes()
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"phar://"))
        && let Some((arch, _)) = pstream::split_url(vm, file.as_bytes())
    {
        if return_phar {
            return Zval::Str(ZStr::from_slice(&file.as_bytes()[..arch.len() + 7]));
        }
        return Zval::Str(ZStr::new(arch));
    }
    Zval::Str(ZStr::empty())
}

fn is_valid_phar_filename(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let fname = bytes(vm, args, 0);
    let executable = !has_arg(args, 1) || crate::vm::ops::truthy(&arg(args, 1));
    vm.ext.phar.cwd = vm.cwd.as_bytes().to_vec();
    let info = super::detect_ext(
        &vm.ext.phar,
        &fname,
        if executable { 1 } else { 0 },
        // 2: check the extension only, do not require the file to exist
        2,
        true,
    );
    Zval::Bool(info.ok)
}

fn unlink_archive(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let fname = bytes(vm, args, 0);
    if fname.is_empty() {
        throw_phar(vm, "Unknown phar archive \"\"");
        return Zval::Null;
    }
    vm.ext.phar.cwd = vm.cwd.as_bytes().to_vec();
    let a = match super::open_from_filename(vm, &fname, None) {
        Ok(a) => a,
        Err(msg) => {
            throw_phar(vm, format!("Unknown phar archive \"{}\": {msg}", e(&fname)));
            return Zval::Null;
        }
    };
    let (file, _) = vm.current_location();
    if file.as_bytes().starts_with(b"phar://")
        && let Some((arch, _)) = super::split_fname(&vm.ext.phar, file.as_bytes(), 2, 0)
        && arch == a.borrow().fname
    {
        throw_phar(
            vm,
            format!(
                "phar archive \"{}\" cannot be unlinked from within itself",
                e(&fname)
            ),
        );
        return Zval::Null;
    }
    // open_from_filename clones into `a`; the fname map holds one more. A
    // live Phar/PharFileInfo/stream pushes strong_count above 2 (free_alias).
    if Rc::strong_count(&a) > 2 {
        throw_phar(
            vm,
            format!(
                "phar archive \"{}\" has open file handles or objects.  fclose() all file handles, and unset() all objects prior to calling unlinkArchive()",
                e(&a.borrow().fname)
            ),
        );
        return Zval::Null;
    }
    let real = a.borrow().fname.clone();
    vm.ext.phar.archives.retain(|x| !Rc::ptr_eq(x, &a));
    let _ = std::fs::remove_file(std::ffi::OsStr::new(&sval(&real)));
    Zval::Bool(true)
}

fn load_phar(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let fname = bytes(vm, args, 0);
    let alias = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(bytes(vm, args, 1))
    } else {
        None
    };
    match super::open_from_filename(vm, &fname, alias.as_deref()) {
        Ok(_) => Zval::Bool(true),
        // util.c:1076 — free_alias cleared the diagnostic; report false only
        Err(msg) if msg.is_empty() => Zval::Bool(false),
        Err(msg) => {
            throw_phar(vm, msg);
            Zval::Null
        }
    }
}

/// `Phar::mapPhar`: the running file is the archive.
fn map_phar(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let alias = if has_arg(args, 0) && !arg(args, 0).is_null() {
        Some(bytes(vm, args, 0))
    } else {
        None
    };
    let _ = args;
    let (file, _) = vm.current_location();
    let name = file.as_bytes().to_vec();
    // `phar_open_executed_filename`: a zip/tar opened by `phar_compile_file`
    // is already in the fname map, so the HALT check is skipped. Classic
    // phars still require `__COMPILER_HALT_OFFSET__` before parsing.
    let expanded =
        crate::builtins::fs::expand_filepath(vm, &name, None).unwrap_or_else(|| name.clone());
    if vm.ext.phar.get(&expanded).is_none()
        && !vm.halt_offsets.contains_key(&ZStr::from_slice(&name))
        && !vm.halt_offsets.contains_key(&ZStr::from_slice(&expanded))
    {
        throw_phar(vm, "__HALT_COMPILER(); must be declared in a phar");
        return Zval::Null;
    }
    match super::open_from_filename(vm, &name, alias.as_deref()) {
        Ok(_) => Zval::Bool(true),
        Err(msg) => {
            throw_phar(vm, msg);
            Zval::Null
        }
    }
}

fn intercept_file_funcs(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.ext.phar.intercepted = true;
    Zval::Null
}

fn mount(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    use crate::builtins::{fs, streams};
    use crate::platform::OsStringExt;

    let path = bytes(vm, args, 0);
    let target = bytes(vm, args, 1);
    for (i, value) in [path.as_slice(), target.as_slice()].into_iter().enumerate() {
        if value.contains(&0) {
            vm.arg_value_error(i + 1, "must not contain any null bytes");
            return Zval::Null;
        }
    }
    let (filename, _) = vm.current_location();
    let filename = filename.as_bytes();
    let is_phar = |name: &[u8]| name.starts_with(b"phar://");
    let (arch, member, display) = if is_phar(filename) {
        if is_phar(&path) {
            throw_phar(
                vm,
                format!(
                    "Can only mount internal paths within a phar archive, use a relative path instead of \"{}\"",
                    e(&path)
                ),
            );
            return Zval::Null;
        }
        let Some((arch, _)) = pstream::split_url(vm, filename) else {
            return Zval::Null;
        };
        (
            arch,
            path.strip_prefix(b"/").unwrap_or(&path).to_vec(),
            path,
        )
    } else if vm.ext.phar.get(filename).is_some()
        || (filename.windows(5).any(|p| p == b".phar")
            && vm.halt_offsets.contains_key(&ZStr::from_slice(filename))
            && !fs::check_open_basedir(vm, filename)
            && crate::sandbox::check_fs(vm, filename, false)
            && pstream::archive_for(vm, filename).is_ok())
    {
        (
            filename.to_vec(),
            path.strip_prefix(b"/").unwrap_or(&path).to_vec(),
            path,
        )
    } else if is_phar(&path)
        && let Some((arch, entry)) = pstream::split_url(vm, &path)
    {
        (arch, entry[1..].to_vec(), entry)
    } else {
        throw_phar(
            vm,
            format!("Mounting of {} to {} failed", e(&path), e(&target)),
        );
        return Zval::Null;
    };

    let Some(archive) = vm.ext.phar.get(&arch) else {
        throw_phar(
            vm,
            format!("{} is not a phar archive, cannot mount", e(&arch)),
        );
        return Zval::Null;
    };
    let archive_path = archive.borrow().fname.clone();
    let duplicate = {
        let ar = archive.borrow();
        ar.find(&member).is_some() || ar.mounts.contains_key(&member)
    };
    let host = (|| {
        if member.is_empty()
            || path_check(&member).is_err()
            || path_is_magic_phar(&member)
            || target.is_empty()
            || duplicate
            || fs::check_open_basedir(vm, &archive_path)
            || !crate::sandbox::check_fs(vm, &archive_path, false)
        {
            return None;
        }
        if mounted_entry_stat(vm, &archive, &member).is_some() || vm.exception.is_some() {
            return None;
        }
        let source = if is_phar(&target) {
            let (arch, member) = pstream::split_url(vm, &target)?;
            let cached = vm.ext.phar.get(&arch);
            let source_path = cached.as_ref().map_or_else(
                || fs::abs_path(vm, &arch),
                |archive| archive.borrow().fname.clone(),
            );
            if !pstream::mount_access(vm, &source_path, true) {
                return None;
            }
            let source = pstream::archive_for(vm, &source_path).ok()?;
            let entry = &member[1..];
            let ar = source.borrow();
            ar.mounted_target(entry)
                .unwrap_or_else(|| super::MountTarget::Archive {
                    path: source_path,
                    entry: entry.to_vec(),
                })
        } else if streams::path_scheme(&target).is_none() {
            let host = std::fs::canonicalize(fs::os_path(&fs::abs_path(vm, &target)))
                .ok()?
                .into_os_string()
                .into_vec();
            super::MountTarget::Local(host)
        } else {
            return None;
        };
        let stat = pstream::mounted_stat(vm, &source, true, true)?;
        Some(super::Mount {
            target: source,
            is_dir: stat.mode & 0o170000 == 0o040000,
        })
    })();
    if let Some(host) = host {
        archive.borrow_mut().mounts.insert(member, host);
        vm.ext.stat_cache.clear();
    } else if vm.exception.is_none() {
        throw_phar(
            vm,
            format!(
                "Mounting of {} to {} within phar {} failed",
                e(&display),
                e(&target),
                e(&arch)
            ),
        );
    }
    Zval::Null
}

// ---- instance methods --------------------------------------------------------------------

fn read_only_write_error(vm: &mut Vm, msg: &str) {
    throw_unexpected(vm, msg);
}

fn get_stub(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let ar = a.borrow();
    // Prefer deferred flush image while buffering (phar->fp before disk write).
    let image = match &ar.deferred_image {
        Some(bytes) => Ok((**bytes).clone()),
        None => super::archive_image(&ar.fname, ar.compression),
    };
    if ar.is_tar || ar.is_zip {
        let Some(stub) = ar.find(b".phar/stub.php") else {
            return Zval::Str(ZStr::empty());
        };
        let raw = match image {
            Ok(raw) => raw,
            Err(_) => {
                drop(ar);
                vm.throw_error("RuntimeException", "Unable to read stub");
                return Zval::Null;
            }
        };
        return match super::entry_content(&raw, stub, &ar.fname) {
            Ok(c) => Zval::Str(ZStr::new(c)),
            Err(_) => {
                drop(ar);
                vm.throw_error("RuntimeException", "Unable to read stub");
                Zval::Null
            }
        };
    }
    let raw = match image {
        Ok(raw) => raw,
        Err(_) => {
            drop(ar);
            vm.throw_error("RuntimeException", "Unable to read stub");
            return Zval::Null;
        }
    };
    let halt = ar.halt_offset as usize;
    if halt > raw.len() {
        drop(ar);
        vm.throw_error("RuntimeException", "Unable to read stub");
        return Zval::Null;
    }
    Zval::Str(ZStr::from_slice(&raw[..halt]))
}

fn set_stub(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    if readonly(vm) && !a.borrow().is_data {
        throw_unexpected(vm, "Cannot change stub, phar is read-only");
        return Zval::Null;
    }
    if a.borrow().is_data {
        let msg = if a.borrow().is_tar {
            "A Phar stub cannot be set in a plain tar archive"
        } else {
            "A Phar stub cannot be set in a plain zip archive"
        };
        throw_unexpected(vm, msg);
        return Zval::Null;
    }
    // a resource argument is deprecated and reads the stream; anything else
    // must be a string (phar_object.c:2889 — untyped stub param, ZPP "S").
    let stub = match arg(args, 0).deref() {
        Zval::Resource(_) => {
            vm.deprecated("Calling Phar::setStub(resource $stub, int $length) is deprecated");
            if vm.exception.is_some() {
                return Zval::Null;
            }
            // a length <= 0 means read to EOF
            let len = if has_arg(args, 1) {
                crate::vm::ops::to_long(&arg(args, 1))
            } else {
                -1
            };
            let v = arg(args, 0);
            match crate::builtins::streams::read_stream(vm, &v, (len > 0).then_some(len as usize)) {
                Some(s) => s,
                None => {
                    throw_unexpected(vm, "Cannot change stub, unable to read from input stream");
                    return Zval::Null;
                }
            }
        }
        Zval::Str(s) => s.as_bytes().to_vec(),
        other => {
            vm.arg_type_error(
                1,
                &format!("must be of type string, {} given", other.type_name()),
            );
            return Zval::Null;
        }
    };
    if vm.exception.is_some() {
        return Zval::Null;
    }
    apply_stub(vm, &a, &stub);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Bool(true)
}

/// Write a stub through `phar_flush_ex(user_stub)`.
fn apply_stub(vm: &mut Vm, a: &Rc<RefCell<Archive>>, stub: &[u8]) {
    apply_stub_ex(vm, a, Some(stub), false);
}

/// `phar_flush_ex` with an optional default-stub mark. Tar/zip default stubs
/// are installed verbatim (no trailing ` ?>\r\n`); user stubs still go through
/// the halt-compiler rewrite (tar.c:1082 / zip.c:1316).
fn apply_stub_ex(
    vm: &mut Vm,
    a: &Rc<RefCell<Archive>>,
    stub: Option<&[u8]>,
    is_default_stub: bool,
) {
    // Prefer a deferred in-memory image (startBuffering) over the on-disk
    // file, which may still be empty/stale for a brand-new archive.
    let (fname, compression, deferred) = {
        let ar = a.borrow();
        (ar.fname.clone(), ar.compression, ar.deferred_image.clone())
    };
    let raw = match deferred {
        Some(bytes) => (*bytes).clone(),
        None => match super::archive_image(&fname, compression) {
            Ok(raw) => raw,
            Err(message) => {
                throw_phar(vm, message);
                return;
            }
        },
    };
    let out = {
        let mut ar = a.borrow_mut();
        if ar.is_zip {
            if is_default_stub {
                super::zipfmt::flush_zip_default_stub(&mut ar, &raw)
            } else {
                super::zipfmt::flush_zip_stub(&mut ar, &raw, stub)
            }
        } else if ar.is_tar {
            if is_default_stub {
                super::tar::flush_tar_default_stub(&mut ar, &raw)
            } else {
                super::tar::flush_tar_stub(&mut ar, &raw, stub)
            }
        } else {
            super::flush_phar_stub(&mut ar, &raw, stub)
        }
    };
    let out = match out {
        Ok(o) => o,
        Err(m) => {
            throw_phar(vm, m);
            return;
        }
    };
    // phar_flush: when buffering, keep the uncompressed rebuilt image and skip
    // the disk write.
    if a.borrow().donotflush {
        a.borrow_mut().deferred_image = Some(std::rc::Rc::new(out));
        a.borrow_mut().is_brandnew = false;
        return;
    }
    let out = match super::encode_archive_image(out, compression) {
        Ok(o) => o,
        Err(m) => {
            throw_phar(vm, m);
            return;
        }
    };
    a.borrow_mut().deferred_image = None;
    if let Err(err) = super::write_file(&fname, &out) {
        throw_phar(vm, format!("unable to open new phar for writing: {err}"));
        return;
    }
    // Same post-flush `PHAR_FP` policy as `flush()` (bug13786).
    for entry in a.borrow_mut().manifest.iter_mut() {
        entry.content = None;
    }
    a.borrow_mut().purge_removable_deleted();
}

fn get_signature(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    pstream::signature_array(&a.borrow())
}

fn set_signature_algorithm(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let algo = crate::vm::ops::to_long(&arg(args, 0));
    if readonly(vm) && !a.borrow().is_data {
        throw_unexpected(vm, "Cannot set signature algorithm, phar is read-only");
        return Zval::Null;
    }
    match algo {
        x if x == super::PHAR_SIG_MD5 as i64
            || x == super::PHAR_SIG_SHA1 as i64
            || x == super::PHAR_SIG_SHA256 as i64
            || x == super::PHAR_SIG_SHA512 as i64
            || x == super::PHAR_SIG_OPENSSL as i64
            || x == super::PHAR_SIG_OPENSSL_SHA256 as i64
            || x == super::PHAR_SIG_OPENSSL_SHA512 as i64 =>
        {
            // `PHAR_G(openssl_privatekey)` is updated for every accepted algo,
            // including the hash ones (phar_object.c:3083)
            let key = if has_arg(args, 1) && !arg(args, 1).is_null() {
                Some(bytes(vm, args, 1))
            } else {
                None
            };
            super::set_openssl_privatekey(key);
            a.borrow_mut().sig_flags = algo as u32;
        }
        _ => {
            throw_unexpected(vm, "Unknown signature algorithm specified");
            return Zval::Null;
        }
    }
    a.borrow_mut().is_modified = true;
    do_flush(vm, &a);
    Zval::Null
}

fn get_modified(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    Zval::Bool(a.borrow().is_modified)
}

fn is_file_format(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let t = crate::vm::ops::to_long(&arg(args, 0));
    let ar = a.borrow();
    match t {
        PHAR_FORMAT_TAR => Zval::Bool(ar.is_tar),
        PHAR_FORMAT_ZIP => Zval::Bool(ar.is_zip),
        PHAR_FORMAT_PHAR => Zval::Bool(!ar.is_tar && !ar.is_zip),
        _ => {
            throw_phar(vm, "Unknown file format specified");
            Zval::Null
        }
    }
}

fn is_compressed(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let flags = a.borrow().flags;
    if flags & PHAR_FILE_COMPRESSED_GZ != 0 {
        return Zval::Long(PHAR_ENT_COMPRESSED_GZ as i64);
    }
    if flags & PHAR_FILE_COMPRESSED_BZ2 != 0 {
        return Zval::Long(PHAR_ENT_COMPRESSED_BZ2 as i64);
    }
    Zval::Bool(false)
}

fn is_writable(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let ar = a.borrow();
    if !ar.is_writeable {
        return Zval::Bool(false);
    }
    match std::fs::metadata(std::ffi::OsStr::new(&sval(&ar.fname))) {
        Ok(md) => Zval::Bool(crate::platform::metadata_mode(&md) & 0o222 != 0),
        Err(_) => Zval::Bool(ar.is_brandnew),
    }
}

fn get_alias(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let ar = a.borrow();
    if !ar.alias.is_empty() {
        return Zval::Str(ZStr::from_slice(&ar.alias));
    }
    Zval::Null
}

fn get_path(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let f = a.borrow().fname.clone();
    Zval::Str(ZStr::from_slice(&f))
}

fn get_version(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let v = a.borrow().version.clone();
    Zval::from(v)
}

fn set_alias(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let new_alias = bytes(vm, args, 0);
    if readonly(vm) && !a.borrow().is_data {
        read_only_write_error(vm, "Cannot write out phar archive, phar is read-only");
        return Zval::Null;
    }
    if a.borrow().is_data {
        let msg = if a.borrow().is_tar {
            "A Phar alias cannot be set in a plain tar archive"
        } else {
            "A Phar alias cannot be set in a plain zip archive"
        };
        throw_unexpected(vm, msg);
        return Zval::Null;
    }
    if a.borrow().alias == new_alias {
        return Zval::Bool(true);
    }
    if !pstream::validate_alias(&new_alias) {
        let msg = format!(
            "Invalid alias \"{}\" specified for phar \"{}\"",
            e(&new_alias),
            e(&a.borrow().fname)
        );
        throw_unexpected(vm, msg);
        return Zval::Null;
    }
    if let Some(other) = vm.ext.phar.lookup_alias(&new_alias)
        && !Rc::ptr_eq(&other, &a)
    {
        // phar_object.c:2745 — free an unreferenced owner first; only throw
        // when something still holds the other archive open.
        if !super::free_alias(vm, &other) {
            let msg = format!(
                "alias \"{}\" is already used for archive \"{}\" and cannot be used for other archives",
                e(&new_alias),
                e(&other.borrow().fname)
            );
            throw_phar(vm, msg);
            return Zval::Null;
        }
    }
    a.borrow_mut().alias = new_alias;
    a.borrow_mut().is_temporary_alias = false;
    a.borrow_mut().is_modified = true;
    do_flush(vm, &a);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Bool(true)
}

fn start_buffering(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    a.borrow_mut().donotflush = true;
    Zval::Null
}

fn is_buffering(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    Zval::Bool(a.borrow().donotflush)
}

fn stop_buffering(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    if readonly(vm) && !a.borrow().is_data {
        read_only_write_error(vm, "Cannot write out phar archive, phar is read-only");
        return Zval::Null;
    }
    a.borrow_mut().donotflush = false;
    do_flush(vm, &a);
    Zval::Null
}

fn count(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let ar = a.borrow();
    let n = ar.live_entries().count() + ar.mounts.len();
    Zval::Long(n as i64)
}

fn delete(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let name = bytes(vm, args, 0);
    if readonly(vm) && !a.borrow().is_data {
        read_only_write_error(vm, "Cannot write out phar archive, phar is read-only");
        return Zval::Null;
    }
    {
        let mut ar = a.borrow_mut();
        match ar.find_mut(&name) {
            Some(e) if e.is_deleted => return Zval::Bool(true),
            Some(e) => {
                e.is_deleted = true;
                e.is_modified = true;
                ar.is_modified = true;
            }
            None => {
                drop(ar);
                throw_bad(
                    vm,
                    format!("Entry {} does not exist and cannot be deleted", e(&name)),
                );
                return Zval::Null;
            }
        }
    }
    do_flush(vm, &a);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Bool(true)
}

fn has_metadata(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let ar = a.borrow();
    Zval::Bool(ar.metadata.is_some() || ar.metadata_val.is_some())
}

fn get_metadata(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let opts = metadata_options(vm, args);
    // phar_metadata_tracker_unserialize_or_copy: no options + live val → copy.
    if opts.is_none()
        && let Some(val) = a.borrow().metadata_val.clone()
    {
        return val;
    }
    let raw = a.borrow().metadata.clone();
    let Some(raw) = raw else {
        return Zval::Null;
    };
    let v = crate::builtins::serialize::unserialize_with_options(
        vm,
        raw.as_bytes(),
        opts.as_ref(),
        "Phar::getMetadata",
    );
    if vm.exception.is_none() && matches!(v, Zval::Bool(false)) && !raw.as_bytes().is_empty() {
        return Zval::Bool(false);
    }
    v
}

fn metadata_options(vm: &mut Vm, args: &mut CallArgs) -> Option<ArrayHandle> {
    if has_arg(args, 0) && !arg(args, 0).is_null() {
        let v = arg(args, 0);
        let _ = vm;
        // phar.c: empty options hash is treated as "no options".
        if let Zval::Arr(a) = v
            && !a.is_empty()
        {
            return Some(a);
        }
    }
    None
}

fn set_metadata(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    if readonly(vm) && !a.borrow().is_data {
        throw_bad(
            vm,
            "Write operations disabled by the php.ini setting phar.readonly",
        );
        return Zval::Null;
    }
    let v = arg(args, 0);
    let Some(ser) = crate::builtins::serialize::serialize_value(vm, &v) else {
        return Zval::Null;
    };
    a.borrow_mut().metadata = Some(ser);
    // Keep the live zval so a later getMetadata() with no options skips
    // unserialize/wakeup (phar_metadata_write3.phpt).
    a.borrow_mut().metadata_val = Some(v);
    a.borrow_mut().is_modified = true;
    do_flush(vm, &a);
    Zval::Null
}

fn del_metadata(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    if readonly(vm) && !a.borrow().is_data {
        throw_bad(
            vm,
            "Write operations disabled by the php.ini setting phar.readonly",
        );
        return Zval::Null;
    }
    if a.borrow().metadata.is_none() && a.borrow().metadata_val.is_none() {
        return Zval::Bool(true);
    }
    a.borrow_mut().metadata = None;
    a.borrow_mut().metadata_val = None;
    a.borrow_mut().is_modified = true;
    do_flush(vm, &a);
    Zval::Bool(true)
}

fn offset_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let Some(name) = require_local_name(vm, args) else {
        return Zval::Null;
    };
    // Zend looks up the raw key; a leading `/` does not match a normalized
    // manifest entry (phar_magic_dir_prefix.phpt).
    if mounted_entry_stat(vm, &a, &name).is_some() {
        return Zval::Bool(true);
    }
    let ar = a.borrow();
    match ar.find(&name) {
        Some(e) => {
            let _ = e;
            Zval::Bool(!path_is_magic_phar(&name))
        }
        None => {
            let phar_info =
                with_fs(&this_obj(vm).unwrap(), |d| d.info_class.to_string()).unwrap_or_default();
            Zval::Bool(
                ar.virtual_dirs.contains(&name)
                    && vm
                        .find_class(phar_info.as_bytes())
                        .is_some_and(|ce| ce.is_subclass_of_name(b"pharfileinfo")),
            )
        }
    }
}

fn require_local_name(vm: &mut Vm, args: &mut CallArgs) -> Option<Vec<u8>> {
    // Z_PARAM_PATH coerces int/float/null; only array/object TypeError
    // (badparameters.phpt vs phar_oo_010.phpt / bug13786.phpt).
    match arg(args, 0).deref() {
        Zval::Arr(_) | Zval::Obj(_) => {
            vm.arg_type_error(
                1,
                &format!(
                    "must be of type string, {} given",
                    arg(args, 0).deref().type_name()
                ),
            );
            None
        }
        _ => Some(bytes(vm, args, 0)),
    }
}

fn offset_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let Some(name) = require_local_name(vm, args) else {
        return Zval::Null;
    };
    let entry_name = name.strip_suffix(b"/").unwrap_or(&name);
    let (exists, virt) = {
        let ar = a.borrow();
        (
            ar.find(entry_name).is_some(),
            ar.virtual_dirs.contains(entry_name),
        )
    };
    if !exists && !virt && mounted_entry_stat(vm, &a, entry_name).is_none() {
        if vm.exception.is_some() {
            return Zval::Null;
        }
        throw_bad(vm, format!("Entry {} does not exist", e(&name)));
        return Zval::Null;
    }
    if name == b".phar/stub.php" {
        let f = a.borrow().fname.clone();
        throw_bad(
            vm,
            format!(
                "Cannot get stub \".phar/stub.php\" directly in phar \"{}\", use getStub",
                e(&f)
            ),
        );
        return Zval::Null;
    }
    if name == b".phar/alias.txt" {
        let f = a.borrow().fname.clone();
        throw_bad(
            vm,
            format!(
                "Cannot get alias \".phar/alias.txt\" directly in phar \"{}\", use getAlias",
                e(&f)
            ),
        );
        return Zval::Null;
    }
    if path_is_magic_phar(&name) {
        throw_bad(
            vm,
            "Cannot directly get any files or directories in magic \".phar\" directory",
        );
        return Zval::Null;
    }
    let class = with_fs(&this_obj(vm).unwrap(), |d| d.info_class.to_string()).unwrap_or_default();
    let url = pstream::entry_url(&a.borrow(), &name);
    match vm.find_class(class.as_bytes()) {
        Some(ce) => match vm.instantiate(&ce) {
            Some(o) => {
                vm.call_method_by_name(&Zval::Obj(o.clone()), b"__construct", vec![Zval::Str(url)]);
                if vm.exception.is_some() {
                    return Zval::Null;
                }
                Zval::Obj(o)
            }
            None => Zval::Null,
        },
        None => Zval::Null,
    }
}

fn offset_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let Some(name) = require_local_name(vm, args) else {
        return Zval::Null;
    };
    // Z_PARAM_PATH rejects embedded NULs (create_path_error.phpt).
    if name.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    if readonly(vm) && !a.borrow().is_data {
        throw_bad(
            vm,
            "Write operations disabled by the php.ini setting phar.readonly",
        );
        return Zval::Null;
    }
    if name == b".phar/stub.php" {
        let f = a.borrow().fname.clone();
        throw_bad(
            vm,
            format!(
                "Cannot set stub \".phar/stub.php\" directly in phar \"{}\", use setStub",
                e(&f)
            ),
        );
        return Zval::Null;
    }
    if name == b".phar/alias.txt" {
        let f = a.borrow().fname.clone();
        throw_bad(
            vm,
            format!(
                "Cannot set alias \".phar/alias.txt\" directly in phar \"{}\", use setAlias",
                e(&f)
            ),
        );
        return Zval::Null;
    }
    if path_is_magic_phar(&name) {
        throw_bad(
            vm,
            "Cannot set any files or directories in magic \".phar\" directory",
        );
        return Zval::Null;
    }
    if !validate_add_file(vm, &a, &name) {
        return Zval::Null;
    }
    let value = arg(args, 1).deref();
    let (content, mode) = if let Zval::Resource(resource) = &value {
        let Some((content, mode)) = crate::resource::stream_of_resource(vm, resource)
            .and_then(|mut stream| read_entry_source(vm, &mut stream))
        else {
            if vm.exception.is_none() {
                throw_bad(vm, format!("Entry {} could not be written to", e(&name)));
            }
            return Zval::Null;
        };
        (content, mode)
    } else {
        (vm.zval_to_bytes_silent(&value), None)
    };
    add_file(vm, &a, &name, content, mode);
    Zval::Null
}

fn offset_unset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let Some(name) = require_local_name(vm, args) else {
        return Zval::Null;
    };
    if readonly(vm) && !a.borrow().is_data {
        throw_bad(
            vm,
            "Write operations disabled by the php.ini setting phar.readonly",
        );
        return Zval::Null;
    }
    {
        let mut ar = a.borrow_mut();
        if let Some(e) = ar.find_mut(&name) {
            if e.is_deleted {
                return Zval::Null;
            }
            e.is_modified = false;
            e.is_deleted = true;
            ar.is_modified = true;
        } else {
            return Zval::Null;
        }
    }
    do_flush(vm, &a);
    Zval::Null
}

fn validate_add_file(vm: &mut Vm, a: &Rc<RefCell<Archive>>, name: &[u8]) -> bool {
    if path_is_magic_phar(name) {
        throw_bad(vm, "Cannot create any files in magic \".phar\" directory");
        return false;
    }
    let archive = a.borrow();
    let member = e(name);
    let archive_name = e(&archive.fname);
    let reason = if readonly(vm) && !archive.is_data {
        format!(
            "phar error: file \"{member}\" in phar \"{archive_name}\" cannot be opened for writing, disabled by ini setting"
        )
    } else if name.is_empty() {
        format!("phar error: file \"\" in phar \"{archive_name}\" must not be empty")
    } else if let Err(reason) = path_check(name) {
        format!("phar error: invalid path \"{member}\" contains {reason}")
    } else {
        // Use the query-truncated name for open/find checks.
        let path = super::checked_path(name).unwrap_or(name);
        if archive
            .open_entries
            .get(path)
            .is_some_and(|open| open.strong_count() > 0)
        {
            format!(
                "phar error: file \"{member}\" in phar \"{archive_name}\" cannot be opened for writing, readable file pointers are open"
            )
        } else if archive.find(path).is_some_and(|entry| entry.is_dir) {
            format!("phar error: unable to add new entry \"{member}\" to phar \"{archive_name}\"")
        } else {
            return true;
        }
    };
    drop(archive);
    throw_bad(
        vm,
        format!("Entry {member} does not exist and cannot be created: {reason}"),
    );
    false
}

fn entry_permissions(vm: &Vm, mode: Option<i64>) -> u32 {
    mode.map_or_else(
        || super::PHAR_ENT_PERM_DEF_FILE & !vm.ext.umask,
        |mode| mode as u32 & super::PHAR_ENT_PERM_MASK,
    )
}

/// `phar_add_file`: create or replace the entry and persist the updated archive.
fn add_file(
    vm: &mut Vm,
    a: &Rc<RefCell<Archive>>,
    name: &[u8],
    content: Vec<u8>,
    mode: Option<i64>,
) {
    add_file_quiet(a, name, content, entry_permissions(vm, mode));
    do_flush(vm, a);
}

fn add_empty_dir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let name = bytes(vm, args, 0);
    if path_is_magic_phar(&name) {
        throw_bad(vm, "Cannot create a directory in magic \".phar\" directory");
        return Zval::Null;
    }
    // util.c strips one leading and one trailing slash; `addEmptyDir('/')`
    // therefore inserts a single empty-name directory (bug77322.phpt).
    let entry_name = name.strip_prefix(b"/").unwrap_or(&name);
    let entry_name = entry_name.strip_suffix(b"/").unwrap_or(entry_name);
    {
        let mut ar = a.borrow_mut();
        let error = if readonly(vm) && !ar.is_data {
            Some(format!(
                "phar error: file \"{}\" in phar \"{}\" cannot be opened for writing, disabled by ini setting",
                e(&name),
                e(&ar.fname)
            ))
        } else if name.is_empty() {
            Some(format!(
                "phar error: file \"\" in phar \"{}\" must not be empty",
                e(&ar.fname)
            ))
        } else if let Err(reason) = path_check(entry_name) {
            Some(format!(
                "phar error: invalid path \"{}\" contains {reason}",
                e(entry_name)
            ))
        } else if ar.find(entry_name).is_some_and(|entry| !entry.is_dir) {
            Some(format!(
                "phar error: unable to add new entry \"{}\" to phar \"{}\"",
                e(entry_name),
                e(&ar.fname)
            ))
        } else {
            None
        };
        if let Some(reason) = error {
            throw_bad(
                vm,
                format!(
                    "Directory {} does not exist and cannot be created: {reason}",
                    e(&name)
                ),
            );
            return Zval::Null;
        }
        if ar.find(entry_name).is_some() || ar.virtual_dirs.contains(entry_name) {
            return Zval::Null;
        }
        ar.add_virtual_dirs(entry_name);
        ar.manifest.push(Entry {
            filename: entry_name.to_vec(),
            is_dir: true,
            flags: super::PHAR_ENT_PERM_DEF_DIR,
            is_crc_checked: true,
            is_modified: true,
            timestamp: now_secs(),
            ..Entry::default()
        });
        ar.is_modified = true;
    }
    do_flush(vm, &a);
    Zval::Null
}

fn now_secs() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

fn add_file_php(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    use crate::builtins::{fs, streams};

    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let fname = bytes(vm, args, 0);
    let shown = e(&fname);
    if streams::path_scheme(&fname).is_none() && fs::check_open_basedir(vm, &fname) {
        vm.throw_error(
            "RuntimeException",
            format!("phar error: unable to open file \"{shown}\" to add to phar archive, open_basedir restrictions prevent this"),
        );
        return Zval::Null;
    }
    let Some(stream) = streams::open_read_wrapped_ex(vm, &fname, "Phar::addFile", &None, false)
    else {
        if vm.exception.is_none() {
            vm.throw_error(
                "RuntimeException",
                format!("phar error: unable to open file \"{shown}\" to add to phar archive"),
            );
        }
        return Zval::Null;
    };
    let local = if has_arg(args, 1) && !arg(args, 1).is_null() {
        bytes(vm, args, 1)
    } else {
        fname
    };
    let valid = validate_add_file(vm, &a, &local);
    if let Some((content, mode)) = read_opened_entry(vm, stream, valid) {
        add_file(vm, &a, &local, content, mode);
    }
    Zval::Null
}

fn add_from_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let name = bytes(vm, args, 0);
    // Z_PARAM_PATH rejects embedded NULs before path_check (bug64931.phpt).
    if name.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    if validate_add_file(vm, &a, &name) {
        let content = bytes(vm, args, 1);
        add_file(vm, &a, &name, content, None);
    }
    Zval::Null
}

fn copy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    // Z_PARAM_PATH: array/object TypeError; numbers coerce (badparameters.phpt).
    for (i, _) in [(1usize, 0usize), (2, 1)] {
        match arg(args, i - 1).deref() {
            Zval::Arr(_) | Zval::Obj(_) => {
                vm.arg_type_error(
                    i,
                    &format!(
                        "must be of type string, {} given",
                        arg(args, i - 1).deref().type_name()
                    ),
                );
                return Zval::Null;
            }
            _ => {}
        }
    }
    let from = bytes(vm, args, 0);
    let to = bytes(vm, args, 1);
    if readonly(vm) && !a.borrow().is_data {
        throw_unexpected(
            vm,
            format!(
                "Cannot copy \"{}\" to \"{}\", phar is read-only",
                e(&from),
                e(&to)
            ),
        );
        return Zval::Null;
    }
    if path_is_magic_phar(&from) {
        throw_unexpected(
            vm,
            format!(
                "file \"{}\" cannot be copied to file \"{}\", cannot copy Phar meta-file in {}",
                e(&from),
                e(&to),
                e(&a.borrow().fname)
            ),
        );
        return Zval::Null;
    }
    if path_is_magic_phar(&to) {
        throw_unexpected(
            vm,
            format!(
                "file \"{}\" cannot be copied to file \"{}\", cannot copy to Phar meta-file in {}",
                e(&from),
                e(&to),
                e(&a.borrow().fname)
            ),
        );
        return Zval::Null;
    }
    if let Err(reason) = path_check(&to) {
        throw_unexpected(
            vm,
            format!(
                "file \"{}\" contains invalid characters {reason}, cannot be copied from \"{}\" in phar {}",
                e(&to),
                e(&from),
                e(&a.borrow().fname)
            ),
        );
        return Zval::Null;
    }
    let (old, mount) = {
        let ar = a.borrow();
        (ar.find(&from).cloned(), ar.mounts.get(&from).cloned())
    };
    if old.is_none()
        && let Some(mount) = mount
    {
        // Mounts live outside the manifest; Phar::copy still duplicates them
        // as real entries (gh25092.phpt).
        let content = match mount.target {
            super::MountTarget::Local(path) => {
                std::fs::read(crate::builtins::fs::os_path(&path)).unwrap_or_default()
            }
            super::MountTarget::Archive { path, entry } => {
                let Some(source) = vm.ext.phar.get(&path) else {
                    throw_unexpected(
                        vm,
                        format!(
                            "file \"{}\" cannot be copied to file \"{}\", file does not exist in {}",
                            e(&from),
                            e(&to),
                            e(&a.borrow().fname)
                        ),
                    );
                    return Zval::Null;
                };
                let src = source.borrow();
                let Some(ent) = src.find(&entry) else {
                    throw_unexpected(
                        vm,
                        format!(
                            "file \"{}\" cannot be copied to file \"{}\", file does not exist in {}",
                            e(&from),
                            e(&to),
                            e(&a.borrow().fname)
                        ),
                    );
                    return Zval::Null;
                };
                super::archive_image(&src.fname, src.compression)
                    .and_then(|raw| super::entry_content(&raw, ent, &src.fname))
                    .unwrap_or_default()
            }
        };
        if a.borrow().find(&to).is_some() || a.borrow().mounts.contains_key(&to) {
            throw_unexpected(
                vm,
                format!(
                    "file \"{}\" cannot be copied to file \"{}\", file must not already exist in phar {}",
                    e(&from),
                    e(&to),
                    e(&a.borrow().fname)
                ),
            );
            return Zval::Null;
        }
        add_file(vm, &a, &to, content, None);
        return Zval::Bool(true);
    }
    let Some(old) = old else {
        throw_unexpected(
            vm,
            format!(
                "file \"{}\" cannot be copied to file \"{}\", file does not exist in {}",
                e(&from),
                e(&to),
                e(&a.borrow().fname)
            ),
        );
        return Zval::Null;
    };
    let mut ar = a.borrow_mut();
    if ar.find(&to).is_some() {
        drop(ar);
        throw_unexpected(
            vm,
            format!(
                "file \"{}\" cannot be copied to file \"{}\", file must not already exist in phar {}",
                e(&from),
                e(&to),
                e(&a.borrow().fname)
            ),
        );
        return Zval::Null;
    }
    let mut new = old;
    new.filename = to.clone();
    new.is_modified = true;
    ar.add_virtual_dirs(&to);
    ar.manifest.push(new);
    ar.is_modified = true;
    drop(ar);
    do_flush(vm, &a);
    Zval::Bool(true)
}

fn compression_available(vm: &mut Vm, flags: u32, scope: &str) -> bool {
    let missing = match flags {
        PHAR_ENT_COMPRESSED_GZ | PHAR_FILE_COMPRESSED_GZ if !super::zlib_loaded(vm) => {
            Some(("gzip", "zlib"))
        }
        PHAR_ENT_COMPRESSED_BZ2 | PHAR_FILE_COMPRESSED_BZ2 if !super::bz2_loaded(vm) => {
            Some(("bz2", "bz2"))
        }
        _ => None,
    };
    if let Some((format, extension)) = missing {
        throw_bad(
            vm,
            format!("Cannot compress {scope} with {format}, enable ext/{extension} in php.ini"),
        );
        return false;
    }
    true
}

fn compress_files(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let method = crate::vm::ops::to_long(&arg(args, 0));
    if readonly(vm) && !a.borrow().is_data {
        throw_bad(vm, "Phar is readonly, cannot change compression");
        return Zval::Null;
    }
    let flags = match method {
        x if x == PHAR_ENT_COMPRESSED_GZ as i64 => PHAR_ENT_COMPRESSED_GZ,
        x if x == PHAR_ENT_COMPRESSED_BZ2 as i64 => PHAR_ENT_COMPRESSED_BZ2,
        _ => {
            throw_bad(
                vm,
                "Unknown compression specified, please pass one of Phar::GZ or Phar::BZ2",
            );
            return Zval::Null;
        }
    };
    if !compression_available(vm, flags, "files within archive") {
        return Zval::Null;
    }
    if a.borrow().is_tar {
        throw_bad(
            vm,
            "Cannot compress with Gzip compression, tar archives cannot compress individual files, use compress() to compress the whole archive",
        );
        return Zval::Null;
    }
    // `pharobj_cancompress`: only refuse when an entry's codec cannot be
    // decompressed (the matching extension is missing). Switching GZ↔BZ2 is
    // fine when both ext/zlib and ext/bz2 are loaded.
    let can_decompress = a.borrow().live_entries().all(|e| match e.compression() {
        PHAR_ENT_COMPRESSED_GZ => super::zlib_loaded(vm),
        PHAR_ENT_COMPRESSED_BZ2 => super::bz2_loaded(vm),
        _ => true,
    });
    if !can_decompress {
        let msg = if flags == PHAR_ENT_COMPRESSED_GZ {
            "Cannot compress all files as Gzip, some are compressed as bzip2 and cannot be decompressed"
        } else {
            "Cannot compress all files as Bzip2, some are compressed as gzip and cannot be decompressed"
        };
        throw_bad(vm, msg);
        return Zval::Null;
    }
    let mut err = None;
    {
        let mut ar = a.borrow_mut();
        cache_contents(&mut ar, &mut err);
        if err.is_none() {
            for e in ar
                .manifest
                .iter_mut()
                .filter(|e| !e.is_deleted && !e.is_dir)
            {
                e.flags = (e.flags & !PHAR_ENT_COMPRESSION_MASK) | flags;
                e.is_modified = true;
            }
            ar.is_modified = true;
        }
    }
    if let Some(m) = err {
        throw_phar(vm, m);
        return Zval::Null;
    }
    do_flush(vm, &a);
    Zval::Null
}

fn decompress_files(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    if readonly(vm) && !a.borrow().is_data {
        throw_bad(vm, "Phar is readonly, cannot change compression");
        return Zval::Null;
    }
    if a.borrow().is_tar {
        return Zval::Bool(true);
    }
    let mut err = None;
    {
        let mut ar = a.borrow_mut();
        cache_contents(&mut ar, &mut err);
        if err.is_none() {
            for e in ar
                .manifest
                .iter_mut()
                .filter(|e| !e.is_deleted && !e.is_dir)
            {
                e.flags &= !PHAR_ENT_COMPRESSION_MASK;
                e.is_modified = true;
            }
            ar.is_modified = true;
        }
    }
    if let Some(m) = err {
        throw_phar(vm, m);
        return Zval::Bool(false);
    }
    do_flush(vm, &a);
    Zval::Bool(true)
}

fn compress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    whole_archive_compression(vm, args, true)
}

fn decompress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    whole_archive_compression(vm, args, false)
}

/// `Phar::compress` / `Phar::decompress`, which convert the archive to a
/// companion file and hand back a new object.
fn whole_archive_compression(vm: &mut Vm, args: &mut CallArgs, compress: bool) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    if readonly(vm) && !a.borrow().is_data {
        let msg = if compress {
            "Cannot compress phar archive, phar is read-only"
        } else {
            "Cannot decompress phar archive, phar is read-only"
        };
        throw_unexpected(vm, msg);
        return Zval::Null;
    }
    if a.borrow().is_zip {
        let message = if compress {
            "Cannot compress zip-based archives with whole-archive compression"
        } else {
            "Cannot decompress zip-based archives with whole-archive compression"
        };
        throw_unexpected(vm, message);
        return Zval::Null;
    }
    let mut flags = 0u32;
    if compress {
        let method = crate::vm::ops::to_long(&arg(args, 0));
        flags = match method {
            0 => 0,
            x if x == PHAR_ENT_COMPRESSED_GZ as i64 => PHAR_FILE_COMPRESSED_GZ,
            x if x == PHAR_ENT_COMPRESSED_BZ2 as i64 => PHAR_FILE_COMPRESSED_BZ2,
            _ => {
                throw_bad(
                    vm,
                    "Unknown compression specified, please pass one of Phar::GZ or Phar::BZ2",
                );
                return Zval::Null;
            }
        };
    }
    let extension_arg = usize::from(compress);
    let ext = if has_arg(args, extension_arg) && !arg(args, extension_arg).is_null() {
        Some(bytes(vm, args, extension_arg))
    } else {
        None
    };
    let format = if a.borrow().is_tar {
        PHAR_FORMAT_TAR
    } else {
        PHAR_FORMAT_PHAR
    };
    convert_archive(vm, &a, format, flags, ext.as_deref(), None)
}

/// `phar_convert_to_other`: write a sibling archive with a new compression and
/// return an object for it.
fn convert_archive(
    vm: &mut Vm,
    source: &Rc<RefCell<Archive>>,
    format: i64,
    flags: u32,
    ext: Option<&[u8]>,
    data_override: Option<bool>,
) -> Zval {
    if !compression_available(vm, flags, "entire archive") {
        return Zval::Null;
    }
    let (src_fname, src_explicit_alias, src_meta, src_data, src_comp) = {
        let s = source.borrow();
        (
            s.fname.clone(),
            !s.is_temporary_alias,
            s.metadata.clone(),
            s.is_data,
            s.compression,
        )
    };
    let is_tar = format == PHAR_FORMAT_TAR;
    let is_zip = format == PHAR_FORMAT_ZIP;
    let is_data = if format == PHAR_FORMAT_PHAR {
        false
    } else {
        data_override.unwrap_or(src_data)
    };
    let ext = match ext {
        Some(x) => x.to_vec(),
        None => default_ext(is_zip, is_tar, is_data, flags),
    };
    if super::path_check(&ext).is_err() {
        // phar_object.c prints the extension without a leading '.'
        let shown = ext.strip_prefix(b".").unwrap_or(&ext);
        let msg = if is_data {
            format!(
                "data phar converted from \"{}\" has invalid extension {}",
                e(&src_fname),
                e(shown)
            )
        } else {
            format!(
                "phar converted from \"{}\" has invalid extension {}",
                e(&src_fname),
                e(shown)
            )
        };
        throw_bad(vm, msg);
        return Zval::Null;
    }
    // `phar_rename_archive`: strip a known phar extension from the basename,
    // then append the new one
    let oldname = match src_fname.iter().rposition(|&c| c == b'/') {
        Some(i) => src_fname[i + 1..].to_vec(),
        None => src_fname.clone(),
    };
    const PHAR_EXTS: [&[u8]; 12] = [
        b".phar.tar.bz2",
        b".phar.tar.gz",
        b".phar.php",
        b".phar.bz2",
        b".phar.zip",
        b".phar.tar",
        b".phar.gz",
        b".tar.bz2",
        b".tar.gz",
        b".phar",
        b".tar",
        b".zip",
    ];
    let mut basename = None;
    for x in PHAR_EXTS {
        if oldname.len() > x.len() && oldname.ends_with(x) {
            basename = Some(oldname[..oldname.len() - x.len()].to_vec());
            break;
        }
    }
    let mut basename = basename.unwrap_or_else(|| {
        let mut b = oldname.clone();
        if let Some(i) = b.iter().rposition(|&c| c == b'.') {
            b.truncate(i);
        }
        b
    });
    basename.push(b'.');
    basename.extend_from_slice(ext.strip_prefix(b".").unwrap_or(&ext));
    let mut newpath = src_fname[..src_fname.len() - oldname.len()].to_vec();
    newpath.extend_from_slice(&basename);

    // an archive already registered under the new name can only be this very
    // one, and only when it holds no entries
    let mut reused = false;
    if let Some(pphar) = vm.ext.phar.lookup_fname(&newpath) {
        if std::ptr::eq(Rc::as_ptr(&pphar), Rc::as_ptr(source))
            && source.borrow().manifest.is_empty()
        {
            reused = true;
        } else {
            throw_bad(
                vm,
                format!(
                    "Unable to add newly converted phar \"{}\" to the list of phars, a phar with that name already exists",
                    e(&newpath)
                ),
            );
            return Zval::Null;
        }
    }
    // Always refuse an on-disk target, even when reusing an empty fname-map
    // entry (bug69958.phpt / phar_object.c:2150).
    if super::read_file(&newpath).is_some() {
        throw_bad(
            vm,
            format!(
                "phar \"{}\" exists and must be unlinked prior to conversion",
                e(&newpath)
            ),
        );
        return Zval::Null;
    }
    let _ = reused;
    let info = super::detect_ext(&vm.ext.phar, &newpath, if is_data { 0 } else { 1 }, 1, true);
    if !info.ok {
        // phar_object.c prints the extension without a leading '.'
        let shown = ext.strip_prefix(b".").unwrap_or(&ext);
        let msg = if is_data {
            format!(
                "data phar \"{}\" has invalid extension {}",
                e(&newpath),
                e(shown)
            )
        } else {
            format!(
                "phar \"{}\" has invalid extension {}",
                e(&newpath),
                e(shown)
            )
        };
        throw_bad(vm, msg);
        return Zval::Null;
    }

    let raw = match super::archive_image(&src_fname, src_comp) {
        Ok(raw) => raw,
        Err(message) => {
            throw_bad(vm, message);
            return Zval::Null;
        }
    };
    let mut copy = Archive::new(newpath.clone());
    copy.is_tar = is_tar;
    copy.is_zip = is_zip;
    copy.is_data = is_data;
    copy.flags = flags;
    copy.compression = flags;
    copy.metadata = src_meta;
    copy.metadata_val = None;
    copy.is_modified = true;
    copy.is_writeable = true;
    // no stub comes across: the flush writes the target container's default
    copy.is_brandnew = true;
    copy.ext_len = if info.ext_len > 0 {
        info.ext_len as usize
    } else {
        super::ext_len_of(&newpath)
    };
    // `phar_rename_archive`: a temporary alias is dropped, an explicit one is
    // re-pointed at the new name (and stays temporary, so it is not written)
    copy.alias = if src_explicit_alias && !is_data && !reused {
        newpath.clone()
    } else {
        Vec::new()
    };
    copy.is_temporary_alias = true;
    copy.manifest = source.borrow().manifest.clone();
    copy.mounts = source.borrow().mounts.clone();
    // the magic entries belong to the old container; the flush regenerates
    copy.manifest.retain(|x| {
        x.filename != b".phar/alias.txt" && !(x.filename == b".phar/stub.php" && (is_tar || is_zip))
    });
    let names: Vec<Vec<u8>> = copy.manifest.iter().map(|x| x.filename.clone()).collect();
    for n in &names {
        copy.add_virtual_dirs(n);
    }
    for e in copy.manifest.iter_mut() {
        if e.content.is_none() && !e.is_dir {
            e.content = super::entry_content(&raw, e, &src_fname).ok();
        }
        e.is_modified = true;
        e.header_offset = 0;
        e.is_zip = is_zip;
        e.is_tar = is_tar;
    }
    let body = if is_zip {
        super::zipfmt::flush_zip(&mut copy, &[])
    } else if is_tar {
        super::tar::flush_tar(&mut copy, &[])
    } else {
        super::flush_phar(&mut copy, &[])
    };
    let body = match body.and_then(|image| super::encode_archive_image(image, flags)) {
        Ok(b) => b,
        Err(m) => {
            throw_bad(vm, m);
            return Zval::Null;
        }
    };
    if let Err(err) = super::write_file(&newpath, &body) {
        throw_bad(
            vm,
            format!(
                "unable to open new phar \"{}\" for writing: {err}",
                e(&newpath)
            ),
        );
        return Zval::Null;
    }
    if reused {
        *source.borrow_mut() = copy;
    } else {
        vm.ext.phar.insert(Rc::new(RefCell::new(copy)));
    }
    // the object the caller gets points at the new archive
    let class = if is_data { "PharData" } else { "Phar" };
    let Some(ce) = vm.find_class(class.as_bytes()) else {
        return Zval::Null;
    };
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    vm.call_method_by_name(
        &Zval::Obj(o.clone()),
        b"__construct",
        vec![Zval::Str(ZStr::from_slice(&newpath))],
    );
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Obj(o)
}

/// `phar_rename_archive`'s default extension for the target container.
fn default_ext(is_zip: bool, is_tar: bool, is_data: bool, flags: u32) -> Vec<u8> {
    let comp = flags & PHAR_FILE_COMPRESSION_MASK;
    let s: &[u8] = if is_zip {
        if is_data { b"zip" } else { b"phar.zip" }
    } else if is_tar {
        match comp {
            PHAR_FILE_COMPRESSED_GZ => {
                if is_data {
                    b"tar.gz"
                } else {
                    b"phar.tar.gz"
                }
            }
            PHAR_FILE_COMPRESSED_BZ2 => {
                if is_data {
                    b"tar.bz2"
                } else {
                    b"phar.tar.bz2"
                }
            }
            _ => {
                if is_data {
                    b"tar"
                } else {
                    b"phar.tar"
                }
            }
        }
    } else {
        match comp {
            PHAR_FILE_COMPRESSED_GZ => b"phar.gz",
            PHAR_FILE_COMPRESSED_BZ2 => b"phar.bz2",
            _ => b"phar",
        }
    };
    s.to_vec()
}

fn convert_to_executable(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    convert_format(vm, args, false)
}

fn convert_to_data(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    convert_format(vm, args, true)
}

fn convert_format(vm: &mut Vm, args: &mut CallArgs, to_data: bool) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let format_arg = if has_arg(args, 0) && !arg(args, 0).is_null() {
        crate::vm::ops::to_long(&arg(args, 0))
    } else {
        PHAR_FORMAT_SAME
    };
    let method_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(crate::vm::ops::to_long(&arg(args, 1)))
    } else {
        None
    };
    let ext = if has_arg(args, 2) && !arg(args, 2).is_null() {
        Some(bytes(vm, args, 2))
    } else {
        None
    };
    let (is_tar, is_zip) = {
        let s = a.borrow();
        (s.is_tar, s.is_zip)
    };
    if !to_data && readonly(vm) {
        throw_unexpected(
            vm,
            "Cannot write out executable phar archive, phar is read-only",
        );
        return Zval::Null;
    }
    let format = match format_arg {
        PHAR_FORMAT_SAME | 9021976 => {
            if is_tar {
                PHAR_FORMAT_TAR
            } else if is_zip {
                PHAR_FORMAT_ZIP
            } else if to_data {
                throw_unexpected(
                    vm,
                    "Cannot write out data phar archive, use Phar::TAR or Phar::ZIP",
                );
                return Zval::Null;
            } else {
                PHAR_FORMAT_PHAR
            }
        }
        PHAR_FORMAT_PHAR if to_data => {
            throw_unexpected(
                vm,
                "Cannot write out data phar archive, use Phar::TAR or Phar::ZIP",
            );
            return Zval::Null;
        }
        PHAR_FORMAT_PHAR | PHAR_FORMAT_TAR | PHAR_FORMAT_ZIP => format_arg,
        _ => {
            throw_bad(
                vm,
                if to_data {
                    "Unknown file format specified, please pass one of Phar::TAR or Phar::ZIP"
                } else {
                    "Unknown file format specified, please pass one of Phar::PHAR, Phar::TAR or Phar::ZIP"
                },
            );
            return Zval::Null;
        }
    };
    let carry = a.borrow().flags & PHAR_FILE_COMPRESSION_MASK;
    let flags = match method_arg {
        None | Some(9021976) => carry,
        Some(0) => 0,
        Some(x) if x == PHAR_ENT_COMPRESSED_GZ as i64 => {
            if format == PHAR_FORMAT_ZIP {
                throw_bad(
                    vm,
                    "Cannot compress entire archive with gzip, zip archives do not support whole-archive compression",
                );
                return Zval::Null;
            }
            PHAR_FILE_COMPRESSED_GZ
        }
        Some(x) if x == PHAR_ENT_COMPRESSED_BZ2 as i64 => {
            if format == PHAR_FORMAT_ZIP {
                throw_bad(
                    vm,
                    "Cannot compress entire archive with bz2, zip archives do not support whole-archive compression",
                );
                return Zval::Null;
            }
            PHAR_FILE_COMPRESSED_BZ2
        }
        Some(_) => {
            throw_bad(
                vm,
                "Unknown compression specified, please pass one of Phar::GZ or Phar::BZ2",
            );
            return Zval::Null;
        }
    };
    convert_archive(vm, &a, format, flags, ext.as_deref(), Some(to_data))
}

// ---- buildFromDirectory / buildFromIterator ----------------------------------------------

fn build_from_directory(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let dir = bytes(vm, args, 0);
    if readonly(vm) && !a.borrow().is_data {
        throw_unexpected(
            vm,
            "Cannot write to archive - write operations restricted by INI setting",
        );
        return Zval::Null;
    }
    let pattern = if has_arg(args, 1) {
        bytes(vm, args, 1)
    } else {
        Vec::new()
    };
    // RecursiveDirectoryIterator + RecursiveIteratorIterator, as buildFromDirectory
    let Some(ce) = vm.find_class(b"recursivedirectoryiterator") else {
        return Zval::Null;
    };
    let Some(iter) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    vm.call_method_by_name(
        &Zval::Obj(iter.clone()),
        b"__construct",
        vec![Zval::from(dir.clone()), Zval::Long(0x1000 | 0x2000)],
    );
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(ri_ce) = vm.find_class(b"recursiveiteratoriterator") else {
        return Zval::Null;
    };
    let Some(rii) = vm.instantiate(&ri_ce) else {
        return Zval::Null;
    };
    vm.call_method_by_name(
        &Zval::Obj(rii.clone()),
        b"__construct",
        vec![Zval::Obj(iter.clone())],
    );
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let iter = if pattern.is_empty() {
        rii
    } else {
        let Some(class) = vm.find_class(b"regexiterator") else {
            return Zval::Null;
        };
        let Some(regex) = vm.instantiate(&class) else {
            return Zval::Null;
        };
        vm.call_method_by_name(
            &Zval::Obj(regex.clone()),
            b"__construct",
            vec![Zval::Obj(rii), Zval::from(pattern)],
        );
        if vm.exception.is_some() {
            return Zval::Null;
        }
        regex
    };
    build_with_iterator(vm, &a, &iter, &dir)
}

fn build_from_iterator(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    if readonly(vm) && !a.borrow().is_data {
        throw_unexpected(vm, "Cannot write out phar archive, phar is read-only");
        return Zval::Null;
    }
    let it = arg(args, 0);
    let base = if has_arg(args, 1) && !arg(args, 1).is_null() {
        bytes(vm, args, 1)
    } else {
        Vec::new()
    };
    let Zval::Obj(iter) = it else {
        return Zval::Null;
    };
    build_with_iterator(vm, &a, &iter, &base)
}

fn build_with_iterator(
    vm: &mut Vm,
    archive: &Rc<RefCell<Archive>>,
    iterator: &crate::object::ZObj,
    base: &[u8],
) -> Zval {
    use crate::builtins::{fs, streams};

    let mut entries = crate::array::ZArray::new();
    let class = format!("Iterator {}", iterator.ce().name.to_string_lossy());
    let wants_key = |value: &Zval| match value.deref() {
        Zval::Str(_) => base.is_empty(),
        Zval::Resource(resource) => matches!(
            *resource.kind.borrow(),
            crate::resource::ResourceKind::Stream(_)
        ),
        _ => false,
    };
    vm.iterate_object_with_key(iterator, wants_key, &mut |vm, key, value| {
        let value = value.deref();
        let key = key.deref();
        let key = match &key {
            Zval::Str(name) => Some(name.as_bytes()),
            _ => None,
        };
        let bad_key = |vm: &mut Vm| {
            throw_unexpected(vm, format!("{class} returned an invalid key (must return a string)"));
        };
        let (name, source, content, mode) = if let Zval::Resource(resource) = &value {
            let Some(mut stream) = crate::resource::stream_of_resource(vm, resource) else {
                throw_bad(vm, format!("{class} returned an invalid stream handle"));
                return false;
            };
            let Some(name) = key else {
                bad_key(vm);
                return false;
            };
            if path_is_magic_phar(name) {
                return true;
            }
            let Some((content, mode)) = read_entry_source(vm, &mut stream) else {
                return false;
            };
            (name.to_vec(), b"[stream]".to_vec(), content, mode)
        } else {
            let pathname = match &value {
                Zval::Str(path) => path.to_vec(),
                Zval::Obj(info) if info.ce().is_subclass_of_name(b"splfileinfo") => {
                    if base.is_empty() {
                        throw_bad(vm, format!("{class} returns an SplFileInfo object, so base directory must be specified"));
                        return false;
                    }
                    let Some(path) = with_fs(info, |data| data.file_name()).flatten()
                        .and_then(|path| fs::expand_filepath(vm, path.as_bytes(), None))
                    else {
                        throw_unexpected(vm, "Could not resolve file path");
                        return false;
                    };
                    if info.ce().is_subclass_of_name(b"directoryiterator")
                        && fs::do_stat(vm, &path, 0)
                            .is_some_and(|stat| stat.mode & libc::S_IFMT as i64 == libc::S_IFDIR as i64)
                    {
                        return true;
                    }
                    path
                }
                _ => {
                    throw_unexpected(vm, format!("{class} returned an invalid value (must return a string, a stream, or an SplFileInfo object)"));
                    return false;
                }
            };
            let name = if base.is_empty() {
                let Some(name) = key else {
                    bad_key(vm);
                    return false;
                };
                name
            } else {
                let Some(base) = fs::expand_filepath(vm, base, None) else {
                    throw_unexpected(vm, "Could not resolve file path");
                    return false;
                };
                let prefix = base.strip_suffix(b"/").unwrap_or(&base);
                if pathname == prefix {
                    return true;
                }
                let Some(name) = pathname.strip_prefix(prefix).and_then(|rest| rest.strip_prefix(b"/")) else {
                    throw_unexpected(vm, format!(
                        "{class} returned a path \"{}\" that is not in the base directory \"{}\"",
                        e(&pathname), e(&base),
                    ));
                    return false;
                };
                name
            };
            if fs::check_open_basedir(vm, &pathname) {
                throw_unexpected(vm, format!("{class} returned a path \"{}\" that open_basedir prevents opening", e(&pathname)));
                return false;
            }
            if path_is_magic_phar(name) {
                return true;
            }
            let function = vm.current_function_name();
            let Some(stream) = streams::open_read_wrapped_ex(vm, &pathname, &function, &None, false) else {
                if vm.exception.is_none() {
                    throw_unexpected(vm, format!("{class} returned a file that could not be opened \"{}\"", e(&pathname)));
                }
                return false;
            };
            let content = read_opened_entry(vm, stream, true);
            let Some((content, mode)) = content else {
                return false;
            };
            let source = if streams::path_scheme(&pathname).is_some() {
                pathname.clone()
            } else {
                fs::expand_filepath(vm, &pathname, None).unwrap_or_else(|| pathname.clone())
            };
            (name.to_vec(), source, content, mode)
        };
        if let Err(reason) = path_check(&name) {
            throw_bad(vm, format!("Entry {} cannot be created: {reason}", e(&name)));
            return false;
        }
        add_file_quiet(archive, &name, content, entry_permissions(vm, mode));
        entries.set(Key::Str(ZStr::new(name)), Zval::from(source));
        true
    });
    if vm.exception.is_some() || vm.exiting {
        return Zval::Null;
    }
    do_flush(vm, archive);
    Zval::arr(entries)
}

fn read_opened_entry(
    vm: &mut Vm,
    stream: crate::builtins::streams::OpenedRead,
    read: bool,
) -> Option<(Vec<u8>, Option<i64>)> {
    use crate::builtins::streams::{OpenedRead, close_stream};

    match stream {
        OpenedRead::Plain(mut stream) => read.then(|| read_entry_source(vm, &mut stream)).flatten(),
        OpenedRead::WithResource(resource) => {
            let content = if read {
                crate::resource::stream_of_resource(vm, &resource)
                    .and_then(|mut stream| read_entry_source(vm, &mut stream))
            } else {
                None
            };
            close_stream(vm, &resource, false);
            content
        }
    }
}

fn read_entry_source(
    vm: &mut Vm,
    stream: &mut crate::resource::Stream,
) -> Option<(Vec<u8>, Option<i64>)> {
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.read_exact_up_to(8192, vm) {
        if chunk.is_empty() {
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    if vm.exception.is_some() || vm.exiting {
        return None;
    }
    // phar_add_file keeps the bytes transferred even if the source read fails.
    let mode = crate::builtins::fs::stat_open_stream(vm, stream).map(|stat| stat.mode);
    Some((bytes, mode))
}

use crate::array::Key;

/// `phar_add_file` without the flush (the build path flushes once at the end).
/// Manifest keys never carry a leading `/` (`phar_fix_filepath` then strip).
fn normalize_entry_name(name: &[u8]) -> Vec<u8> {
    let fixed = super::fix_filepath(name, false);
    fixed.strip_prefix(b"/").unwrap_or(&fixed).to_vec()
}

fn add_file_quiet(a: &Rc<RefCell<Archive>>, name: &[u8], content: Vec<u8>, flags: u32) {
    let name = normalize_entry_name(name);
    let mut ar = a.borrow_mut();
    let size = content.len() as u32;
    let crc = crc32fast::hash(&content);
    match ar.find_mut(&name) {
        Some(e) => {
            e.content = Some(content);
            e.uncompressed_filesize = size;
            e.compressed_filesize = size;
            e.crc32 = crc;
            e.is_modified = true;
            e.is_crc_checked = true;
            e.flags = flags;
            e.link = None;
        }
        None => {
            ar.add_virtual_dirs(&name);
            ar.manifest.push(Entry {
                filename: name,
                content: Some(content),
                uncompressed_filesize: size,
                compressed_filesize: size,
                crc32: crc,
                timestamp: now_secs(),
                flags,
                is_crc_checked: true,
                is_modified: true,
                ..Entry::default()
            });
        }
    }
    ar.is_modified = true;
}

// ---- setDefaultStub ----------------------------------------------------------------------

fn set_default_stub(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    if a.borrow().is_data {
        let msg = if a.borrow().is_tar {
            "A Phar stub cannot be set in a plain tar archive"
        } else {
            "A Phar stub cannot be set in a plain zip archive"
        };
        throw_unexpected(vm, msg);
        return Zval::Null;
    }
    let has_index = has_arg(args, 0) && !arg(args, 0).is_null();
    let has_web = has_arg(args, 1) && !arg(args, 1).is_null();
    // tar/zip reject a non-null index/web before the readonly check
    // (phar_object.c:3000)
    if (has_index || has_web) && (a.borrow().is_tar || a.borrow().is_zip) {
        let argno = if has_index { 1 } else { 2 };
        vm.arg_value_error(
            argno,
            "must be null for a tar- or zip-based phar stub, string given",
        );
        return Zval::Null;
    }
    if readonly(vm) && !a.borrow().is_data {
        throw_unexpected(vm, "Cannot change stub: phar.readonly=1");
        return Zval::Null;
    }
    if a.borrow().is_tar || a.borrow().is_zip {
        // phar_flush_ex(..., /* is_default_stub */ true): install the short
        // container stub without the user-stub halt rewrite.
        apply_stub_ex(vm, &a, None, true);
    } else {
        let index = if has_index {
            bytes(vm, args, 0)
        } else {
            b"index.php".to_vec()
        };
        let web = if has_web {
            bytes(vm, args, 1)
        } else {
            b"index.php".to_vec()
        };
        if index.len() > 400 {
            throw_unexpected(
                vm,
                format!(
                    "Illegal filename passed in for stub creation, was {} characters long, and only 400 or less is allowed",
                    index.len()
                ),
            );
            return Zval::Null;
        }
        if web.len() > 400 {
            throw_unexpected(
                vm,
                format!(
                    "Illegal web filename passed in for stub creation, was {} characters long, and only 400 or less is allowed",
                    web.len()
                ),
            );
            return Zval::Null;
        }
        let stub = default_stub(&index, &web);
        apply_stub(vm, &a, stub.as_bytes());
    }
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Bool(true)
}

// ---- extractTo ---------------------------------------------------------------------------

fn extract_to(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    use crate::builtins::fs;
    use std::path::Path;

    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let dest = bytes(vm, args, 0);
    let files = arg(args, 1);
    let overwrite = has_arg(args, 2) && crate::vm::ops::truthy(&arg(args, 2));
    let src = a.borrow().fname.clone();
    if super::open_image(&src).is_none() {
        vm.throw_error(
            "InvalidArgumentException",
            format!("Invalid argument, {} cannot be found", e(&src)),
        );
        return Zval::Null;
    }
    if dest.is_empty() {
        vm.throw_error(
            "InvalidArgumentException",
            "Invalid argument, extraction path must be non-zero length",
        );
        return Zval::Null;
    }
    // phar_object.c:4448 — reject before mkdir when the destination is too long.
    let max_path = crate::platform::PATH_MAX as usize;
    if dest.len() >= max_path {
        let shown = e(&dest[..dest.len().min(50)]);
        vm.throw_error(
            "InvalidArgumentException",
            format!(
                "Cannot extract to \"{shown}...\", destination directory is too long for filesystem"
            ),
        );
        return Zval::Null;
    }
    let absolute = fs::abs_path(vm, &dest);
    let path = Path::new(fs::os_path(&absolute));
    if fs::check_open_basedir(vm, &absolute) {
        vm.throw_error(
            "RuntimeException",
            format!("Unable to create path \"{}\" for extraction", e(&dest)),
        );
        return Zval::Null;
    }
    match std::fs::metadata(path) {
        Ok(md) if md.is_dir() => {}
        Ok(_) => {
            vm.throw_error(
                "RuntimeException",
                format!(
                    "Unable to use path \"{}\" for extraction, it is a file, must be a directory",
                    e(&dest)
                ),
            );
            return Zval::Null;
        }
        Err(_) => {
            if std::fs::create_dir_all(path).is_err() {
                vm.throw_error(
                    "RuntimeException",
                    format!("Unable to create path \"{}\" for extraction", e(&dest)),
                );
                return Zval::Null;
            }
        }
    }
    if matches!(&files, Zval::Arr(entries) if entries.is_empty()) {
        return Zval::Bool(false);
    }
    let root = match path.canonicalize() {
        Ok(root) => root,
        Err(_) => {
            vm.throw_error(
                "RuntimeException",
                format!("Unable to create path \"{}\" for extraction", e(&dest)),
            );
            return Zval::Null;
        }
    };
    let raw = match super::archive_image(&src, a.borrow().compression) {
        Ok(raw) => raw,
        Err(message) => {
            throw_unexpected(vm, message);
            return Zval::Null;
        }
    };
    let (entries, mount_keys): (Vec<Entry>, Vec<Vec<u8>>) = {
        let ar = a.borrow();
        (
            ar.live_entries().cloned().collect(),
            ar.mounts.keys().cloned().collect(),
        )
    };
    let select = |vm: &mut Vm, name: Option<&[u8]>| {
        let mut matched = false;
        for ent in &entries {
            let matches = match name {
                None => true,
                Some(prefix) if prefix.last() == Some(&b'/') => ent.filename.starts_with(prefix),
                Some(name) => ent.filename == name,
            };
            if !matches {
                continue;
            }
            matched = true;
            if let Err(error) = extract_entry(vm, &src, &raw, &root, &dest, ent, overwrite) {
                throw_phar(
                    vm,
                    format!("Extraction from phar \"{}\" failed: {error}", e(&src)),
                );
                return false;
            }
        }
        // Mounts count as found but write nothing (phar_object.c:4215).
        // Extract-all deliberately skips them so they never appear on disk.
        if let Some(name) = name {
            let mount_hit = match name.last() == Some(&b'/') {
                true => mount_keys.iter().any(|m| m.starts_with(name)),
                false => mount_keys.iter().any(|m| m == name),
            };
            if mount_hit {
                matched = true;
            }
        }
        if let Some(name) = name
            && !matched
        {
            throw_phar(
                vm,
                format!(
                    "phar error: attempted to extract non-existent file or directory \"{}\" from phar \"{}\"",
                    e(name),
                    e(&src)
                ),
            );
            return false;
        }
        true
    };
    match files {
        Zval::Arr(requested) => {
            for (_, entry) in requested.iter() {
                let Zval::Str(entry) = entry.deref() else {
                    vm.throw_error(
                        "InvalidArgumentException",
                        "Invalid argument, array of filenames to extract contains non-string value",
                    );
                    return Zval::Null;
                };
                if !select(vm, Some(entry.as_bytes())) {
                    return Zval::Null;
                }
            }
            Zval::Bool(true)
        }
        Zval::Str(name) if select(vm, Some(name.as_bytes())) => Zval::Bool(true),
        Zval::Str(_) => Zval::Null,
        _ if select(vm, None) => Zval::Bool(true),
        _ => Zval::Null,
    }
}

fn extract_entry(
    vm: &mut Vm,
    source: &[u8],
    image: &[u8],
    root: &std::path::Path,
    dest: &[u8],
    entry: &Entry,
    overwrite: bool,
) -> Result<(), String> {
    use crate::builtins::fs;
    use std::io::Write;
    #[cfg(not(target_os = "wasi"))]
    use std::os::unix::ffi::OsStrExt;
    #[cfg(not(target_os = "wasi"))]
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    #[cfg(target_os = "wasi")]
    use std::os::wasi::ffi::OsStrExt;
    use std::path::{Component, Path};

    let name = &entry.filename;
    if path_is_magic_phar(name) {
        return Ok(());
    }
    // virtual_file_ex from cwd="/" collapses ".." and rejects overlong results
    // (phar_object.c:4228). A leading "../" therefore lands inside `dest`.
    let max_path = crate::platform::PATH_MAX as usize;
    let relative = {
        let mut parts: Vec<&[u8]> = Vec::new();
        for part in name.split(|&b| b == b'/') {
            if part.is_empty() || part == b"." {
                continue;
            }
            if part == b".." {
                // virtual_file_ex from cwd="/" stays at root on surplus ".."
                // (bug70019.phpt: "../file.txt" extracts as "file.txt").
                let _ = parts.pop();
                continue;
            }
            parts.push(part);
        }
        if parts.is_empty() {
            return Err(format!("Cannot extract \"{}\", internal error", e(name)));
        }
        parts.join(&b'/')
    };
    let relative_path = Path::new(fs::os_path(&relative));
    if relative_path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(format!("Cannot extract \"{}\", internal error", e(name)));
    }
    let target = root.join(relative_path);
    let display = format!("{}/{}", e(dest), e(&relative));
    // virtual_file_ex rejects path_length >= MAXPATHLEN-1 with EINVAL
    // (zend_virtual_cwd.c:1018, phar_object.c:4228-4231). Message uses the
    // full destination path plus a literal "...", not a 50-byte truncation.
    if name.len() >= max_path.saturating_sub(1) {
        let entry_shown = if name.len() > 50 {
            format!("{}...", e(&name[..50]))
        } else {
            e(name)
        };
        return Err(format!(
            "Cannot extract \"{entry_shown}\" to \"{}...\", extracted filename is too long for filesystem",
            e(dest)
        ));
    }
    // After virtual resolve, spprintf("%s/%s") still rejects len >= MAXPATHLEN
    // and truncates the fullpath to 50 bytes for the error (phar_object.c:4255).
    let full_len = dest.len().saturating_add(1).saturating_add(relative.len());
    if full_len >= max_path {
        let entry_shown = if name.len() > 50 {
            format!("{}...", e(&name[..50]))
        } else {
            e(name)
        };
        let fullpath = format!("{}/{}", e(dest), e(&relative));
        let truncated = &fullpath[..fullpath.len().min(50)];
        return Err(format!(
            "Cannot extract \"{entry_shown}\" to \"{truncated}...\", extracted filename is too long for filesystem"
        ));
    }
    // Resolve the deepest existing ancestor before creating the remaining tree.
    if !target
        .ancestors()
        .find_map(|parent| parent.canonicalize().ok())
        .is_some_and(|parent| parent.starts_with(root))
    {
        return Err(format!(
            "Cannot extract \"{}\" to \"{display}\", internal error",
            e(name)
        ));
    }
    if fs::check_open_basedir(vm, target.as_os_str().as_bytes()) {
        return Err(format!(
            "Cannot extract \"{}\" to \"{display}\", openbasedir/safe mode restrictions in effect",
            e(name)
        ));
    }
    let exists = || {
        format!(
            "Cannot extract \"{}\" to \"{display}\", path already exists",
            e(name)
        )
    };
    if !overwrite && target.exists() {
        return Err(exists());
    }
    let parent = target.parent().unwrap_or(root);
    #[cfg(not(target_os = "wasi"))]
    let mode = entry.flags & super::PHAR_ENT_PERM_MASK;
    #[cfg(not(target_os = "wasi"))]
    let dir_mode = if entry.is_dir { mode } else { 0o777 };
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(not(target_os = "wasi"))]
    builder.mode(dir_mode);
    builder.create(parent).map_err(|_| {
        let directory = name
            .iter()
            .rposition(|&b| b == b'/')
            .map_or(&[][..], |index| &name[..index]);
        let display = if directory.is_empty() {
            e(dest)
        } else {
            format!("{}/{}", e(dest), e(directory))
        };
        format!(
            "Cannot extract \"{}\", could not create directory \"{display}\"",
            e(name)
        )
    })?;
    // The reference creates the containing directory for a standalone entry.
    // For a regular file that directory is followed by a write of the entry.
    if entry.is_dir {
        return Ok(());
    }
    let content = super::entry_content(image, entry, source).map_err(|error| {
        format!(
            "Cannot extract \"{}\" to \"{display}\", unable to open internal file pointer: {error}",
            e(name)
        )
    })?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(overwrite)
        .truncate(overwrite)
        .create_new(!overwrite)
        .open(&target)
        .map_err(|error| {
            if !overwrite && error.kind() == std::io::ErrorKind::AlreadyExists {
                exists()
            } else {
                format!(
                    "Cannot extract \"{}\", could not open for writing \"{display}\"",
                    e(name)
                )
            }
        })?;
    file.write_all(&content).map_err(|_| {
        format!(
            "Cannot extract \"{}\" to \"{display}\", copying contents failed",
            e(name)
        )
    })?;
    #[cfg(not(target_os = "wasi"))]
    file.set_permissions(std::fs::Permissions::from_mode(mode))
        .map_err(|_| {
            format!(
                "Cannot extract \"{}\" to \"{display}\", setting file permissions failed",
                e(name)
            )
        })?;
    Ok(())
}

// ---- PharFileInfo ------------------------------------------------------------------------

fn this_name(vm: &mut Vm) -> Option<Vec<u8>> {
    let o = this_obj(vm)?;
    let n = with_fs(&o, |d| d.file_name()).flatten()?;
    Some(n.as_bytes().to_vec())
}

/// The archive and entry name of the calling `PharFileInfo`.
fn entry_of(vm: &mut Vm) -> Option<(Rc<RefCell<Archive>>, Vec<u8>)> {
    let name = this_name(vm)?;
    let (arch, entry) = pstream::split_url(vm, &name)?;
    vm.ext.phar.cwd = vm.cwd.as_bytes().to_vec();
    let a = vm.ext.phar.get(&arch)?;
    // split_fname keeps the URL's leading slash; manifest keys do not have one
    let entry = entry.strip_prefix(b"/").unwrap_or(&entry).to_vec();
    Some((a, entry))
}

fn mounted_entry_stat(
    vm: &mut Vm,
    a: &Rc<RefCell<Archive>>,
    name: &[u8],
) -> Option<pstream::PharStat> {
    let ar = a.borrow();
    let target = ar.mounted_target(name)?;
    let writable = ar.is_writeable;
    drop(ar);
    pstream::mounted_stat(vm, &target, writable, false)
}

fn entry_raw(vm: &mut Vm, a: &Rc<RefCell<Archive>>, name: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mounted = a.borrow().mounted_target(name);
    if let Some(target) = mounted {
        use crate::resource::StreamData;
        return match pstream::open_mount(vm, &target).map_err(|err| err.to_string())? {
            StreamData::File(mut file) => {
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)
                    .map_err(|err| err.to_string())?;
                Ok(bytes)
            }
            StreamData::Memory { buf, .. } => Ok(buf),
            _ => unreachable!("mounts use file or memory streams"),
        };
    }
    // Prefer deferred/backing image (stream_image) so a buffered flush's
    // updated offsets are visible before stopBuffering writes the path
    // (phar_copy.phpt). `archive_image` alone reads a stale on-disk file.
    let raw = vm.ext.phar.stream_image(&a.borrow())?;
    let ar = a.borrow();
    match ar.find(name) {
        // `PharFileInfo::getContent` follows symlink/hardlink chains
        // (`phar_get_link_source`) before reading entry bytes.
        Some(entry) => {
            let entry = ar.content_entry(entry);
            super::entry_content(&raw, entry, &ar.fname)
        }
        None => Ok(Vec::new()),
    }
}

fn fi_get_content(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    let directory = {
        let ar = a.borrow();
        ar.find(&n)
            .map_or_else(|| ar.virtual_dirs.contains(&n), |entry| entry.is_dir)
    };
    if directory || mounted_entry_stat(vm, &a, &n).is_some_and(|st| st.mode & 0o170000 == 0o040000)
    {
        throw_bad(
            vm,
            format!(
                "phar error: Cannot retrieve contents, \"{}\" in phar \"{}\" is a directory",
                e(&n),
                e(&a.borrow().fname)
            ),
        );
        return Zval::Null;
    }
    match entry_raw(vm, &a, &n) {
        Ok(bytes) => Zval::Str(ZStr::new(bytes)),
        Err(message) => {
            if vm.exception.is_some() {
                return Zval::Null;
            }
            let fname = a.borrow().fname.clone();
            throw_bad(
                vm,
                format!(
                    "phar error: Cannot retrieve contents, \"{}\" in phar \"{}\": {message}",
                    e(&n),
                    e(&fname)
                ),
            );
            Zval::Null
        }
    }
}

fn fi_get_size(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    let size = a.borrow().find(&n).map(|e| e.uncompressed_filesize);
    if let Some(stat) = mounted_entry_stat(vm, &a, &n) {
        return Zval::Long(stat.size);
    }
    match size {
        Some(s) => Zval::Long(s as i64),
        None => match entry_raw(vm, &a, &n) {
            Ok(bytes) => Zval::Long(bytes.len() as i64),
            Err(message) => {
                if vm.exception.is_none() {
                    throw_bad(vm, message);
                }
                Zval::Null
            }
        },
    }
}

fn fi_get_compressed_size(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    let size = a.borrow().find(&n).map(|e| e.compressed_filesize);
    match size {
        Some(s) => Zval::Long(s as i64),
        None => Zval::Bool(false),
    }
}

fn fi_get_crc32(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    let archive = a.borrow();
    let entry = archive.find(&n);
    if entry.map_or_else(|| archive.virtual_dirs.contains(&n), |entry| entry.is_dir) {
        throw_bad(vm, "Phar entry is a directory, does not have a CRC");
        return Zval::Null;
    }
    if let Some(entry) = entry.filter(|entry| entry.is_crc_checked) {
        return Zval::Long(i64::from(entry.crc32));
    }
    throw_bad(vm, "Phar entry was not CRC checked");
    Zval::Null
}

fn fi_is_crc_checked(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    let ok = a.borrow().find(&n).is_some_and(|e| e.is_crc_checked);
    Zval::Bool(ok)
}

fn fi_get_phar_flags(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    // phar_object.c masks out the unix permission bits; only compression /
    // other high flags remain (phar_oo_002.phpt expects 0 for plain files).
    let flags = a
        .borrow()
        .find(&n)
        .map(|e| e.flags & !super::PHAR_ENT_PERM_MASK)
        .unwrap_or(0);
    Zval::Long(flags as i64)
}

fn fi_is_compressed(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    let flags = a.borrow().find(&n).map(|e| e.flags).unwrap_or(0);
    if has_arg(args, 0) && !arg(args, 0).is_null() {
        let method = crate::vm::ops::to_long(&arg(args, 0));
        return match method {
            9021976 => Zval::Bool(flags & PHAR_ENT_COMPRESSION_MASK != 0),
            method if method == i64::from(PHAR_ENT_COMPRESSED_GZ) => {
                Zval::Bool(flags & PHAR_ENT_COMPRESSED_GZ != 0)
            }
            method if method == i64::from(PHAR_ENT_COMPRESSED_BZ2) => {
                Zval::Bool(flags & PHAR_ENT_COMPRESSED_BZ2 != 0)
            }
            _ => {
                throw_bad(vm, "Unknown compression type specified");
                Zval::Null
            }
        };
    }
    Zval::Bool(flags & PHAR_ENT_COMPRESSION_MASK != PHAR_ENT_COMPRESSED_NONE)
}

fn fi_has_metadata(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    let has = a.borrow().find(&n).is_some_and(|e| e.metadata.is_some());
    Zval::Bool(has)
}

fn fi_get_metadata(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    let raw = a.borrow().find(&n).and_then(|e| e.metadata.clone());
    let Some(raw) = raw else {
        return Zval::Null;
    };
    let opts = metadata_options(vm, args);
    crate::builtins::serialize::unserialize_with_options(
        vm,
        raw.as_bytes(),
        opts.as_ref(),
        "PharFileInfo::getMetadata",
    )
}

fn fi_set_metadata(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    if readonly(vm) && !a.borrow().is_data {
        throw_bad(
            vm,
            "Write operations disabled by the php.ini setting phar.readonly",
        );
        return Zval::Null;
    }
    if a.borrow().find(&n).is_none() {
        throw_bad(
            vm,
            "Phar entry is a temporary directory (not an actual entry in the archive), cannot set metadata",
        );
        return Zval::Null;
    }
    let v = arg(args, 0);
    let Some(ser) = crate::builtins::serialize::serialize_value(vm, &v) else {
        return Zval::Null;
    };
    if let Some(e) = a.borrow_mut().find_mut(&n) {
        e.metadata = Some(ser);
        e.is_modified = true;
    }
    a.borrow_mut().is_modified = true;
    do_flush(vm, &a);
    Zval::Null
}

fn fi_del_metadata(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    if readonly(vm) && !a.borrow().is_data {
        throw_bad(
            vm,
            "Write operations disabled by the php.ini setting phar.readonly",
        );
        return Zval::Null;
    }
    {
        let mut archive = a.borrow_mut();
        let Some(entry) = archive.find_mut(&n) else {
            throw_bad(
                vm,
                "Phar entry is a temporary directory (not an actual entry in the archive), cannot delete metadata",
            );
            return Zval::Null;
        };
        if entry.metadata.take().is_none() {
            return Zval::Bool(true);
        }
        entry.is_modified = true;
        archive.is_modified = true;
    }
    do_flush(vm, &a);
    Zval::Bool(true)
}

fn fi_chmod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    let perms = crate::vm::ops::to_long(&arg(args, 0)) as u32;
    if readonly(vm) && !a.borrow().is_data {
        throw_phar(
            vm,
            format!(
                "Cannot modify permissions for file \"{}\" in phar \"{}\", write operations are prohibited",
                String::from_utf8_lossy(&n),
                String::from_utf8_lossy(&a.borrow().fname)
            ),
        );
        return Zval::Null;
    }
    let virtual_dir = {
        let mut ar = a.borrow_mut();
        if let Some(entry) = ar.find_mut(&n) {
            entry.flags =
                (entry.flags & !super::PHAR_ENT_PERM_MASK) | (perms & super::PHAR_ENT_PERM_MASK);
            entry.is_modified = true;
            ar.is_modified = true;
            false
        } else {
            ar.virtual_dirs.contains(&n)
        }
    };
    if virtual_dir {
        throw_phar(
            vm,
            format!(
                "Phar entry \"{}\" is a temporary directory (not an actual entry in the archive), cannot chmod",
                String::from_utf8_lossy(&n)
            ),
        );
        return Zval::Null;
    }
    // phar_object.c:4759 clears BG(CurrentStatFile) so isWritable/isReadable
    // see the new mode (phar_oo_iswriteable / 033*.phpt).
    vm.ext.stat_cache.clear();
    do_flush(vm, &a);
    Zval::Null
}

fn fi_compress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    let method = crate::vm::ops::to_long(&arg(args, 0));
    let current = {
        let archive = a.borrow();
        let entry = archive.find(&n);
        if archive.is_tar && entry.is_some() {
            throw_bad(
                vm,
                "Cannot compress with Gzip compression, not possible with tar-based phar archives",
            );
            return Zval::Null;
        }
        if entry.map_or_else(|| archive.virtual_dirs.contains(&n), |entry| entry.is_dir) {
            throw_bad(vm, "Phar entry is a directory, cannot set compression");
            return Zval::Null;
        }
        if readonly(vm) && !archive.is_data {
            throw_bad(vm, "Phar is readonly, cannot change compression");
            return Zval::Null;
        }
        entry.map_or(0, Entry::compression)
    };
    let flags = match method {
        x if x == PHAR_ENT_COMPRESSED_GZ as i64 => PHAR_ENT_COMPRESSED_GZ,
        x if x == PHAR_ENT_COMPRESSED_BZ2 as i64 => PHAR_ENT_COMPRESSED_BZ2,
        _ => {
            throw_bad(vm, "Unknown compression type specified");
            return Zval::Null;
        }
    };
    if current == flags {
        return Zval::Bool(true);
    }
    let missing = match flags {
        PHAR_ENT_COMPRESSED_GZ if !super::zlib_loaded(vm) => {
            Some("Cannot compress with gzip compression, zlib extension is not enabled")
        }
        PHAR_ENT_COMPRESSED_BZ2 if !super::bz2_loaded(vm) => {
            Some("Cannot compress with bzip2 compression, bz2 extension is not enabled")
        }
        _ => None,
    };
    if let Some(message) = missing {
        throw_bad(vm, message);
        return Zval::Null;
    }
    if let Err(m) = set_entry_compression(vm, &a, &n, Some(flags)) {
        throw_phar(vm, m);
        return Zval::Bool(false);
    }
    do_flush(vm, &a);
    Zval::Bool(true)
}

fn fi_decompress(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((a, n)) = entry_of(vm) else {
        return Zval::Null;
    };
    {
        let archive = a.borrow();
        let entry = archive.find(&n);
        if entry.map_or_else(|| archive.virtual_dirs.contains(&n), |entry| entry.is_dir) {
            throw_bad(vm, "Phar entry is a directory, cannot set compression");
            return Zval::Null;
        }
        let compression = entry.map_or(0, Entry::compression);
        if compression == 0 {
            return Zval::Bool(true);
        }
        if readonly(vm) && !archive.is_data {
            throw_bad(vm, "Phar is readonly, cannot decompress");
            return Zval::Null;
        }
        let unavailable = match compression {
            PHAR_ENT_COMPRESSED_GZ if !super::zlib_loaded(vm) => {
                Some("Cannot decompress Gzip-compressed file, zlib extension is not enabled")
            }
            PHAR_ENT_COMPRESSED_BZ2 if !super::bz2_loaded(vm) => {
                Some("Cannot decompress Bzip2-compressed file, bz2 extension is not enabled")
            }
            _ => None,
        };
        if let Some(message) = unavailable {
            throw_bad(vm, message);
            return Zval::Null;
        }
    }
    if let Err(m) = set_entry_compression(vm, &a, &n, None) {
        throw_phar(vm, m);
        return Zval::Bool(false);
    }
    do_flush(vm, &a);
    Zval::Bool(true)
}

/// `PharFileInfo::compress`/`decompress`: snapshot the entry's contents under
/// its current flags, then flip them (see `cache_contents`).
fn set_entry_compression(
    vm: &mut Vm,
    a: &Rc<RefCell<Archive>>,
    name: &[u8],
    flags: Option<u32>,
) -> Result<(), String> {
    let raw = vm.ext.phar.stream_image(&a.borrow())?;
    let mut ar = a.borrow_mut();
    let fname = ar.fname.clone();
    let Some(e) = ar.find_mut(name) else {
        return Ok(());
    };
    if e.content.is_none() {
        e.content = Some(super::entry_content(&raw, e, &fname)?);
    }
    match flags {
        Some(f) => e.flags = (e.flags & !PHAR_ENT_COMPRESSION_MASK) | f,
        None => e.flags &= !PHAR_ENT_COMPRESSION_MASK,
    }
    e.is_modified = true;
    ar.is_modified = true;
    Ok(())
}

fn fi_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let path = bytes(vm, args, 0);
    if path.contains(&0) {
        vm.value_error(
            "PharFileInfo::__construct(): Argument #1 ($filename) must not contain any null bytes",
        );
        return Zval::Null;
    }
    if this_name(vm).is_some() {
        throw_bad(vm, "Cannot call constructor twice");
        return Zval::Null;
    }
    let parsed = path
        .starts_with(b"phar://")
        .then(|| pstream::split_url(vm, &path))
        .flatten();
    let Some((arch, entry)) = parsed else {
        vm.throw_error(
            "RuntimeException",
            format!(
                "'{}' is not a valid phar archive URL (must have at least phar://filename.phar)",
                e(&path)
            ),
        );
        return Zval::Null;
    };
    let a = match pstream::archive_for(vm, &arch) {
        Ok(a) => a,
        Err(reason) => {
            vm.throw_error(
                "RuntimeException",
                format!("Cannot open phar file '{}': {reason}", e(&path)),
            );
            return Zval::Null;
        }
    };
    let name = entry.strip_prefix(b"/").unwrap_or(&entry);
    if path_is_magic_phar(name) {
        vm.throw_error(
            "RuntimeException",
            format!(
                "Cannot access phar file entry '{}' in archive '{}', phar error: cannot directly access magic \".phar\" directory or files within it",
                e(&entry),
                e(&arch)
            ),
        );
        return Zval::Null;
    }
    let exists = {
        let ar = a.borrow();
        ar.find(name).is_some() || ar.virtual_dirs.contains(name)
    };
    if !exists && mounted_entry_stat(vm, &a, name).is_none() {
        vm.throw_error(
            "RuntimeException",
            format!(
                "Cannot access phar file entry '{}' in archive '{}'",
                e(&entry),
                e(&arch)
            ),
        );
        return Zval::Null;
    }
    spl_directory::info_construct_on(vm, &o, &path);
    // Hold the archive so its alias stays locked (gh20302.phpt). Also bump
    // `fileinfo_lock_count` so a deleted entry survives flush while this
    // PharFileInfo lives (gh17808 / phar_entry_can_remove).
    {
        let mut ar = a.borrow_mut();
        if let Some(entry) = ar.manifest.iter_mut().find(|e| e.filename == name) {
            entry.fileinfo_lock_count = entry.fileinfo_lock_count.saturating_add(1);
        }
    }
    with_fs(&o, |d| {
        d.phar = Some(a);
        d.phar_entry = Some(name.to_vec());
    });
    Zval::Null
}

// ---- registration ------------------------------------------------------------------------

const ARCHIVE_METHODS: &[(&str, BuiltinFn)] = &[
    ("__construct", construct),
    ("__destruct", noop),
    ("addemptydir", add_empty_dir),
    ("addfile", add_file_php),
    ("addfromstring", add_from_string),
    ("buildfromdirectory", build_from_directory),
    ("buildfromiterator", build_from_iterator),
    ("compressfiles", compress_files),
    ("decompressfiles", decompress_files),
    ("compress", compress),
    ("decompress", decompress),
    ("converttoexecutable", convert_to_executable),
    ("converttodata", convert_to_data),
    ("copy", copy),
    ("count", count),
    ("delete", delete),
    ("delmetadata", del_metadata),
    ("extractto", extract_to),
    ("getalias", get_alias),
    ("getpath", get_path),
    ("getmetadata", get_metadata),
    ("getmodified", get_modified),
    ("getsignature", get_signature),
    ("getstub", get_stub),
    ("getversion", get_version),
    ("hasmetadata", has_metadata),
    ("isbuffering", is_buffering),
    ("iscompressed", is_compressed),
    ("isfileformat", is_file_format),
    ("iswritable", is_writable),
    ("offsetexists", offset_exists),
    ("offsetget", offset_get),
    ("offsetset", offset_set),
    ("offsetunset", offset_unset),
    ("setalias", set_alias),
    ("setdefaultstub", set_default_stub),
    ("setmetadata", set_metadata),
    ("setsignaturealgorithm", set_signature_algorithm),
    ("setstub", set_stub),
    ("startbuffering", start_buffering),
    ("stopbuffering", stop_buffering),
    ("apiversion", api_version),
    ("cancompress", can_compress),
    ("canwrite", can_write),
    ("createdefaultstub", create_default_stub),
    ("getsupportedcompression", get_supported_compression),
    ("getsupportedsignatures", get_supported_signatures),
    ("interceptfilefuncs", intercept_file_funcs),
    ("isvalidpharfilename", is_valid_phar_filename),
    ("loadphar", load_phar),
    ("mapphar", map_phar),
    ("running", running),
    ("mount", mount),
    ("mungserver", super::web::mung_server),
    ("unlinkarchive", unlink_archive),
    ("webphar", super::web::web_phar),
];

fn noop(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Null
}

pub static PHAR: BuiltinClass = BuiltinClass {
    name: "phar",
    methods: ARCHIVE_METHODS,
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static PHAR_DATA: BuiltinClass = BuiltinClass {
    name: "phardata",
    methods: ARCHIVE_METHODS,
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

const FILE_INFO_METHODS: &[(&str, BuiltinFn)] = &[
    ("__construct", fi_construct),
    ("__destruct", noop),
    ("chmod", fi_chmod),
    ("compress", fi_compress),
    ("decompress", fi_decompress),
    ("delmetadata", fi_del_metadata),
    ("getcompressedsize", fi_get_compressed_size),
    ("getcrc32", fi_get_crc32),
    ("getcontent", fi_get_content),
    ("getmetadata", fi_get_metadata),
    ("getpharflags", fi_get_phar_flags),
    ("hasmetadata", fi_has_metadata),
    ("iscompressed", fi_is_compressed),
    ("iscrcchecked", fi_is_crc_checked),
    ("setmetadata", fi_set_metadata),
    ("getsize", fi_get_size),
];

pub static PHAR_FILE_INFO: BuiltinClass = BuiltinClass {
    name: "pharfileinfo",
    methods: FILE_INFO_METHODS,
    create: Some(create_info),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

fn create_info(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(spl_directory::FsData::new_info()))
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[];
