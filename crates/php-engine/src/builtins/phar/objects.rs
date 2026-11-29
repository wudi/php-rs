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
    String::from_utf8_lossy(v).into_owned()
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
    let raw = match super::archive_image(&ar.fname, ar.compression) {
        Ok(raw) => raw,
        Err(message) => {
            if err.is_none() {
                *err = Some(message);
            }
            return;
        }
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
    // `phar_split_fname`: the archive part, for RecursiveDirectoryIterator
    vm.ext.phar.cwd = vm.cwd.as_bytes().to_vec();
    let (arch, entry, split) =
        match super::split_fname(&vm.ext.phar, &fname, if is_data { 0 } else { 1 }, 1) {
            Some((a, e)) => (a, e, true),
            None => (fname.clone(), b"/".to_vec(), false),
        };
    // phar_split_fname resolves the archive path itself; when it failed the
    // name is reported exactly as given (a relative or `phar://` string)
    let real = if split {
        crate::builtins::fs::expand_filepath(vm, &arch, None).unwrap_or(arch.clone())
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
    if !is_data && is_arch_data {
        throw_unexpected(
            vm,
            "Phar class can only be used for executable tar and zip archives",
        );
        return Zval::Null;
    }
    let mut sub = b"phar://".to_vec();
    sub.extend_from_slice(&a.borrow().fname);
    if entry != b"/" {
        sub.extend_from_slice(&entry);
    }
    with_fs(&o, |d| {
        d.phar = Some(a.clone());
    });
    // the parent RecursiveDirectoryIterator constructor
    spl_directory::fs_construct_on(vm, &o, &sub, flags, spl_directory::DIT_CTOR_FLAGS);
    if vm.exception.is_some() {
        return Zval::Null;
    }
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
    match pstream::current(vm) {
        Some(a) => {
            let ar = a.borrow();
            if return_phar {
                Zval::Str(ZStr::from_slice(&ar.fname))
            } else {
                let f = ar.fname.clone();
                drop(ar);
                let (file, _) = vm.current_location();
                let name = file.as_bytes()[7..]
                    .strip_prefix(f.as_slice())
                    .unwrap_or(b"")
                    .to_vec();
                Zval::Str(ZStr::from_slice(&name))
            }
        }
        None => Zval::from(""),
    }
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
    // `__COMPILER_HALT_OFFSET__` must be defined in this file
    if vm.halt_offsets.get(&ZStr::from_slice(&name)).is_none() {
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
    // the file functions already route `phar://` through the wrapper, so the
    // interceptor has nothing left to install
    let _ = vm;
    Zval::Null
}

fn mount(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let _ = vm;
    Zval::Null
}

fn mung_server(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let _ = vm;
    Zval::Null
}

fn web_phar(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let _ = vm;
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
    if ar.is_tar || ar.is_zip {
        let Some(stub) = ar.find(b".phar/stub.php") else {
            return Zval::Str(ZStr::empty());
        };
        let image = super::archive_image(&ar.fname, ar.compression);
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
    let image = super::archive_image(&ar.fname, ar.compression);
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
    // a resource argument is deprecated and reads the stream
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
        _ => bytes(vm, args, 0),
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
    let image = super::archive_image(&a.borrow().fname, a.borrow().compression);
    let raw = match image {
        Ok(raw) => raw,
        Err(message) => {
            throw_phar(vm, message);
            return;
        }
    };
    let out = {
        let mut ar = a.borrow_mut();
        if ar.is_zip {
            super::zipfmt::flush_zip_stub(&mut ar, &raw, Some(stub))
        } else if ar.is_tar {
            super::tar::flush_tar_stub(&mut ar, &raw, Some(stub))
        } else {
            super::flush_phar_stub(&mut ar, &raw, Some(stub))
        }
    };
    let out = match out {
        Ok(o) => o,
        Err(m) => {
            throw_phar(vm, m);
            return;
        }
    };
    if let Err(err) = super::write_file(&a.borrow().fname, &out) {
        throw_phar(vm, format!("unable to open new phar for writing: {err}"));
    }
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
            || x == super::PHAR_SIG_SHA512 as i64 =>
        {
            a.borrow_mut().sig_flags = algo as u32;
        }
        x if x == super::PHAR_SIG_OPENSSL as i64
            || x == super::PHAR_SIG_OPENSSL_SHA256 as i64
            || x == super::PHAR_SIG_OPENSSL_SHA512 as i64 =>
        {
            if has_arg(args, 1) && !arg(args, 1).is_null() {
                // the private key would be used by phar_create_signature
                let key = bytes(vm, args, 1);
                if key.is_empty() {
                    throw_unexpected(vm, "Submitted private key is empty");
                    return Zval::Null;
                }
            }
            throw_unexpected(
                vm,
                "OpenSSL signature is not supported by this build of phar",
            );
            return Zval::Null;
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
    Zval::Bool(match t {
        PHAR_FORMAT_TAR => ar.is_tar,
        PHAR_FORMAT_ZIP => ar.is_zip,
        PHAR_FORMAT_PHAR => !ar.is_tar && !ar.is_zip,
        _ => false,
    })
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
        Ok(md) => {
            use std::os::unix::fs::PermissionsExt;
            Zval::Bool(md.permissions().mode() & 0o222 != 0)
        }
        Err(_) => Zval::Bool(ar.is_brandnew),
    }
}

fn get_alias(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let ar = a.borrow();
    if ar.alias_explicit && !ar.alias.is_empty() {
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
    if let Some(other) = vm.ext.phar.lookup_alias(&new_alias)
        && !Rc::ptr_eq(&other, &a)
    {
        let msg = format!(
            "alias \"{}\" is already used for archive \"{}\" and cannot be used for other archives",
            e(&new_alias),
            e(&other.borrow().fname)
        );
        throw_phar(vm, msg);
        return Zval::Null;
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
    a.borrow_mut().alias = new_alias;
    a.borrow_mut().is_temporary_alias = false;
    a.borrow_mut().alias_explicit = true;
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
    let n = a.borrow().live_entries().count();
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
    Zval::Bool(a.borrow().metadata.is_some())
}

fn get_metadata(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let raw = a.borrow().metadata.clone();
    let Some(raw) = raw else {
        return Zval::Null;
    };
    let opts = metadata_options(vm, args);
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
        if let Zval::Arr(a) = v {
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
    if a.borrow().metadata.is_none() {
        return Zval::Bool(true);
    }
    a.borrow_mut().metadata = None;
    a.borrow_mut().is_modified = true;
    do_flush(vm, &a);
    Zval::Bool(true)
}

fn offset_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let name = bytes(vm, args, 0);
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

fn offset_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let name = bytes(vm, args, 0);
    let entry_name = name.strip_suffix(b"/").unwrap_or(&name);
    let (exists, virt) = {
        let ar = a.borrow();
        (
            ar.find(entry_name).is_some(),
            ar.virtual_dirs.contains(entry_name),
        )
    };
    if !exists && !virt {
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
    let name = bytes(vm, args, 0);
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
    // the value is either a stream resource or a string
    let content = match arg(args, 1).deref() {
        Zval::Resource(_) => {
            let v = arg(args, 1);
            match crate::builtins::streams::read_stream(vm, &v, None) {
                Some(c) => c,
                None => {
                    throw_bad(vm, format!("Entry {} could not be written to", e(&name)));
                    return Zval::Null;
                }
            }
        }
        v => vm.zval_to_bytes_silent(&v),
    };
    add_file(vm, &a, &name, &content);
    Zval::Null
}

fn offset_unset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let name = bytes(vm, args, 0);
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

/// `phar_add_file`: create or replace `name` with `content`.
fn add_file(vm: &mut Vm, a: &Rc<RefCell<Archive>>, name: &[u8], content: &[u8]) {
    if path_is_magic_phar(name) {
        throw_bad(vm, "Cannot create any files in magic \".phar\" directory");
        return;
    }
    let mut ar = a.borrow_mut();
    if let Err(err) = path_check(name) {
        drop(ar);
        throw_bad(
            vm,
            format!(
                "Entry {} does not exist and cannot be created: {err}",
                e(name)
            ),
        );
        return;
    }
    let crc = crc32fast::hash(content);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0);
    match ar.find_mut(name) {
        Some(e) => {
            e.content = Some(content.to_vec());
            e.uncompressed_filesize = content.len() as u32;
            e.compressed_filesize = content.len() as u32;
            e.crc32 = crc;
            e.is_modified = true;
            e.is_crc_checked = true;
        }
        None => {
            let flags = super::PHAR_ENT_PERM_DEF_FILE;
            ar.add_virtual_dirs(name);
            ar.manifest.push(Entry {
                filename: name.to_vec(),
                content: Some(content.to_vec()),
                uncompressed_filesize: content.len() as u32,
                compressed_filesize: content.len() as u32,
                crc32: crc,
                timestamp: now,
                flags,
                is_crc_checked: true,
                is_modified: true,
                ..Entry::default()
            });
        }
    }
    ar.is_modified = true;
    drop(ar);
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
        } else if entry_name.is_empty() {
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
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let fname = bytes(vm, args, 0);
    if crate::builtins::fs::check_open_basedir(vm, &fname) {
        throw_bad(
            vm,
            format!(
                "phar error: unable to open file \"{}\" to add to phar archive, open_basedir restrictions prevent this",
                e(&fname)
            ),
        );
        return Zval::Null;
    }
    let Some(content) = crate::builtins::streams::open_for_read(vm, &fname, "Phar::addFile") else {
        throw_bad(
            vm,
            format!(
                "phar error: unable to open file \"{}\" to add to phar archive",
                e(&fname)
            ),
        );
        return Zval::Null;
    };
    let local = if has_arg(args, 1) && !arg(args, 1).is_null() {
        bytes(vm, args, 1)
    } else {
        fname.clone()
    };
    add_file(vm, &a, &local, &content);
    Zval::Null
}

fn add_from_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let name = bytes(vm, args, 0);
    let content = bytes(vm, args, 1);
    add_file(vm, &a, &name, &content);
    Zval::Null
}

fn copy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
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
    if path_is_magic_phar(&from) || path_is_magic_phar(&to) {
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
    let mut ar = a.borrow_mut();
    let Some(old) = ar.find(&from).cloned() else {
        drop(ar);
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
    let mut new = old.clone();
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
    // any entry compressed the other way blocks the rewrite
    let other = if flags == PHAR_ENT_COMPRESSED_GZ {
        PHAR_ENT_COMPRESSED_BZ2
    } else {
        PHAR_ENT_COMPRESSED_GZ
    };
    if a.borrow().live_entries().any(|e| e.compression() == other) {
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
        throw_unexpected(
            vm,
            "Cannot compress zip-based archives with whole-archive compression",
        );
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
    let ext = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(bytes(vm, args, 1))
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
        let msg = if is_data {
            format!(
                "data phar converted from \"{}\" has invalid extension {}",
                e(&src_fname),
                e(&ext)
            )
        } else {
            format!(
                "phar converted from \"{}\" has invalid extension {}",
                e(&src_fname),
                e(&ext)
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
    if !reused && super::read_file(&newpath).is_some() {
        throw_bad(
            vm,
            format!(
                "phar \"{}\" exists and must be unlinked prior to conversion",
                e(&newpath)
            ),
        );
        return Zval::Null;
    }
    let info = super::detect_ext(&vm.ext.phar, &newpath, if is_data { 0 } else { 1 }, 1, true);
    if !info.ok {
        let msg = if is_data {
            format!(
                "data phar \"{}\" has invalid extension {}",
                e(&newpath),
                e(&ext)
            )
        } else {
            format!("phar \"{}\" has invalid extension {}", e(&newpath), e(&ext))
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
    copy.alias_explicit = !copy.alias.is_empty();
    copy.is_temporary_alias = true;
    copy.manifest = source.borrow().manifest.clone();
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
    let mut body = match body {
        Ok(b) => b,
        Err(m) => {
            throw_bad(vm, m);
            return Zval::Null;
        }
    };
    // Whole-archive compression wraps the finished image. Capability checks
    // above reject unavailable providers before mutating the source archive.
    let codec = if flags & PHAR_FILE_COMPRESSED_GZ != 0 {
        Some(super::compression::Codec::Gzip)
    } else if flags & PHAR_FILE_COMPRESSED_BZ2 != 0 {
        Some(super::compression::Codec::Bzip2)
    } else {
        None
    };
    if let Some(codec) = codec {
        body = match super::compression::compress(codec, &body) {
            Ok(body) => body,
            Err(message) => {
                throw_bad(vm, message);
                return Zval::Null;
            }
        };
    }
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
    let mut out = crate::array::ZArray::new();
    build_with_iterator(vm, &a, &Zval::Obj(rii), &dir, &pattern, &mut out);
    Zval::arr(out)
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
    let mut out = crate::array::ZArray::new();
    build_with_iterator(vm, &a, &it, &base, &[], &mut out);
    Zval::arr(out)
}

/// `phar_build` driven by a prepared iterator: every value is added under its
/// key (or under its path relative to `base`).
fn build_with_iterator(
    vm: &mut Vm,
    a: &Rc<RefCell<Archive>>,
    iter: &Zval,
    base: &[u8],
    _pattern: &[u8],
    out: &mut crate::array::ZArray,
) {
    // walk the iterator through the engine's foreach machinery
    let Zval::Obj(io) = iter else {
        return;
    };
    let mut items: Vec<(Key, Zval)> = Vec::new();
    vm.iterate_object(io, &mut |_vm, k, v| {
        let key = match k.deref() {
            Zval::Str(s) => Key::Str(s),
            Zval::Long(i) => Key::Int(i),
            _ => Key::Int(0),
        };
        items.push((key, v));
        true
    });
    if vm.exception.is_some() {
        return;
    }
    let base_abs = if base.is_empty() {
        None
    } else {
        crate::builtins::fs::expand_filepath(vm, base, None)
    };
    for (k, v) in items {
        let v = v.deref();
        let k = k.clone();
        if vm.exception.is_some() {
            return;
        }
        let path = match &v {
            Zval::Str(s) => s.to_vec(),
            Zval::Obj(o) if o.ce().is_subclass_of_name(b"splfileinfo") => {
                let p = with_fs(o, |d| d.file_name()).flatten();
                let Some(p) = p else { continue };
                p.as_bytes().to_vec()
            }
            _ => {
                vm.throw_error(
                    "UnexpectedValueException",
                    "Iterator returned an invalid value (must return a string, a stream, or an SplFileInfo object)",
                );
                return;
            }
        };
        let full = crate::builtins::fs::expand_filepath(vm, &path, None).unwrap_or(path.clone());
        if full != path && !full.is_empty() {
            // the resolved name is what gets read; the key stays whatever the
            // iterator said unless a base directory re-maps it
        }
        let mut name = match (&base_abs, &k) {
            (Some(b), _) => {
                if let Some(rest) = full.strip_prefix(b.as_slice()) {
                    rest.strip_prefix(b"/").unwrap_or(rest).to_vec()
                } else {
                    vm.throw_error(
                        "UnexpectedValueException",
                        format!(
                            "Iterator returned a path \"{}\" that is not in the base directory \"{}\"",
                            e(&full),
                            e(b)
                        ),
                    );
                    return;
                }
            }
            (None, Key::Str(s)) => s.as_bytes().to_vec(),
            (None, Key::Int(i)) => i.to_string().into_bytes(),
        };
        if name.is_empty() {
            continue;
        }
        if path_is_magic_phar(&name) {
            continue;
        }
        if let Ok(md) = std::fs::metadata(std::ffi::OsStr::new(&sval(&full)))
            && md.is_dir()
        {
            continue;
        }
        let Some(content) =
            crate::builtins::streams::open_for_read(vm, &full, "Phar::buildFromIterator")
        else {
            vm.throw_error(
                "UnexpectedValueException",
                format!(
                    "Iterator returned a file that could not be opened \"{}\"",
                    e(&full)
                ),
            );
            return;
        };
        if name.last() == Some(&b'/') {
            name.pop();
        }
        add_file_quiet(a, &name, &content);
        out.push(Zval::Str(ZStr::from_slice(&full)));
    }
    let _ = vm;
    if flush(vm, a).is_err() {
        return;
    }
}

use crate::array::Key;

/// `phar_add_file` without the flush (the build path flushes once at the end).
fn add_file_quiet(a: &Rc<RefCell<Archive>>, name: &[u8], content: &[u8]) {
    let mut ar = a.borrow_mut();
    let crc = crc32fast::hash(content);
    match ar.find_mut(name) {
        Some(e) => {
            e.content = Some(content.to_vec());
            e.uncompressed_filesize = content.len() as u32;
            e.compressed_filesize = content.len() as u32;
            e.crc32 = crc;
            e.is_modified = true;
        }
        None => {
            ar.add_virtual_dirs(name);
            ar.manifest.push(Entry {
                filename: name.to_vec(),
                content: Some(content.to_vec()),
                uncompressed_filesize: content.len() as u32,
                compressed_filesize: content.len() as u32,
                crc32: crc,
                timestamp: now_secs(),
                flags: super::PHAR_ENT_PERM_DEF_FILE,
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
    let stub = default_stub(&index, &web);
    apply_stub(vm, &a, stub.as_bytes());
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Bool(true)
}

// ---- extractTo ---------------------------------------------------------------------------

fn extract_to(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = archive(vm) else {
        return Zval::Null;
    };
    let dest = bytes(vm, args, 0);
    let files_arg = arg(args, 1);
    let overwrite = has_arg(args, 2) && crate::vm::ops::truthy(&arg(args, 2));
    let src = a.borrow().fname.clone();
    if super::read_file(&src).is_none() {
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
    let dest_path = std::ffi::OsStr::new(&sval(&dest)).to_owned();
    match std::fs::metadata(&dest_path) {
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
            if std::fs::create_dir_all(&dest_path).is_err() {
                vm.throw_error(
                    "RuntimeException",
                    format!("Unable to create path \"{}\" for extraction", e(&dest)),
                );
                return Zval::Null;
            }
        }
    }
    // the selection: an array of names, a single name, or everything
    let selected: Option<Vec<Vec<u8>>> = match &files_arg {
        Zval::Null => None,
        Zval::Arr(arr) => Some(
            arr.values()
                .filter_map(|v| {
                    let v = v.deref();
                    match v {
                        Zval::Str(s) => Some(s.as_bytes().to_vec()),
                        _ => None,
                    }
                })
                .collect(),
        ),
        Zval::Str(s) => Some(vec![s.as_bytes().to_vec()]),
        _ => None,
    };
    let image = super::archive_image(&src, a.borrow().compression);
    let raw = match image {
        Ok(raw) => raw,
        Err(message) => {
            throw_unexpected(vm, message);
            return Zval::Null;
        }
    };
    let entries: Vec<Entry> = a.borrow().live_entries().cloned().collect();
    for ent in &entries {
        if let Some(sel) = &selected
            && !sel.iter().any(|n| n == &ent.filename)
        {
            continue;
        }
        let target =
            std::path::Path::new(&dest_path).join(std::ffi::OsStr::new(&sval(&ent.filename)));
        if ent.is_dir {
            let _ = std::fs::create_dir_all(&target);
            continue;
        }
        if !overwrite && target.exists() {
            vm.throw_error(
                "UnexpectedValueException",
                format!(
                    "Could not extract \"{}\" to \"{}\", file exists and overwrite parameter is false",
                    e(&ent.filename),
                    e(&dest)
                ),
            );
            return Zval::Null;
        }
        let content = match super::entry_content(&raw, ent, &src) {
            Ok(c) => c,
            Err(_) => continue,
        };
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(&target, &content).is_err() {
            vm.throw_error(
                "PharException",
                format!(
                    "Could not extract \"{}\" to \"{}\"",
                    e(&ent.filename),
                    e(&dest)
                ),
            );
            return Zval::Null;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = ent.flags & super::PHAR_ENT_PERM_MASK;
            if std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode)).is_err() {
                vm.throw_error(
                    "PharException",
                    format!(
                        "Cannot extract \"{}\" to \"{}\", setting file permissions failed",
                        e(&ent.filename),
                        target.display()
                    ),
                );
                return Zval::Null;
            }
        }
    }
    Zval::Bool(true)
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

fn entry_raw(a: &Rc<RefCell<Archive>>, name: &[u8]) -> Result<Vec<u8>, String> {
    let ar = a.borrow();
    let raw = super::archive_image(&ar.fname, ar.compression)?;
    match ar.find(name) {
        Some(entry) => super::entry_content(&raw, entry, &ar.fname),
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
    if directory {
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
    match entry_raw(&a, &n) {
        Ok(bytes) => Zval::Str(ZStr::new(bytes)),
        Err(message) => {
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
    match size {
        Some(s) => Zval::Long(s as i64),
        None => match entry_raw(&a, &n) {
            Ok(bytes) => Zval::Long(bytes.len() as i64),
            Err(message) => {
                throw_bad(vm, message);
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
    let flags = a.borrow().find(&n).map(|e| e.flags).unwrap_or(0);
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
    if let Some(e) = a.borrow_mut().find_mut(&n) {
        e.flags = (e.flags & !super::PHAR_ENT_PERM_MASK) | (perms & super::PHAR_ENT_PERM_MASK);
        e.is_modified = true;
    }
    a.borrow_mut().is_modified = true;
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
    if let Err(m) = set_entry_compression(&a, &n, Some(flags)) {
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
    if let Err(m) = set_entry_compression(&a, &n, None) {
        throw_phar(vm, m);
        return Zval::Bool(false);
    }
    do_flush(vm, &a);
    Zval::Bool(true)
}

/// `PharFileInfo::compress`/`decompress`: snapshot the entry's contents under
/// its current flags, then flip them (see `cache_contents`).
fn set_entry_compression(
    a: &Rc<RefCell<Archive>>,
    name: &[u8],
    flags: Option<u32>,
) -> Result<(), String> {
    let mut ar = a.borrow_mut();
    let raw = super::archive_image(&ar.fname, ar.compression)?;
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
    if !exists {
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
    ("mungserver", mung_server),
    ("unlinkarchive", unlink_archive),
    ("webphar", web_phar),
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

pub static FUNCS: &[(&str, BuiltinFn)] = &[];
