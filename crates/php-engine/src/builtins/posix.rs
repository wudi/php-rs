//! ext/posix (posix.c): a thin wrapper over libc.

use crate::args::Arguments as CallArgs;
use std::os::fd::RawFd;

use crate::array::{Key, ZArray};
use crate::resource::{ResourceKind, Stream, StreamData};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::arg;

fn zl(v: i64) -> Zval {
    Zval::Long(v)
}

// libc on macOS lacks ctermid; declare it like unistd.h does
unsafe extern "C" {
    #[link_name = "ctermid"]
    fn c_ctermid(buf: *mut libc::c_char) -> *mut libc::c_char;
}

fn zs(v: Vec<u8>) -> Zval {
    Zval::Str(ZStr::new(v))
}

fn cstring(b: &[u8]) -> std::ffi::CString {
    std::ffi::CString::new(
        b.iter()
            .copied()
            .take_while(|&c| c != 0)
            .collect::<Vec<u8>>(),
    )
    .unwrap_or_default()
}

fn errno() -> i32 {
    errno::errno().0
}

fn last_error(vm: &mut Vm, e: i32) {
    vm.ext.posix_last_error = e;
}

/// `PHP_POSIX_CHECK_PID`: ValueErrors name POSIX_PID_MIN/POSIX_PID_MAX
/// (INT_MIN/INT_MAX on this platform).
fn check_pid(vm: &mut Vm, pid: i64, argno: usize, lower: i64, upper: i64) -> bool {
    if pid < lower || pid > upper {
        // posix.c passes the bounds through LONG_FMT ("%lld"): the
        // optimized arm64 build zero-extends the int argument into the
        // vararg slot, so a negative INT_MIN lower bound is printed as 2^31
        let shown = if lower < 0 && upper == libc::c_int::MAX as i64 {
            lower as u32 as i64
        } else {
            lower
        };
        vm.arg_value_error(argno, &format!("must be between {shown} and {upper}"));
        return false;
    }
    true
}

fn long_arg(vm: &mut Vm, a: &CallArgs, i: usize) -> Option<i64> {
    match a.get(i) {
        Some(v) => Some(crate::vm::ops::to_long(&v)),
        None => {
            vm.throw_error(
                "ArgumentCountError",
                format!("posix_*() expects {} arguments, {} given", i + 1, a.len()),
            );
            None
        }
    }
}

// ---- trivial long getters -------------------------------------------------

fn getpid(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    zl(unsafe { libc::getpid() } as i64)
}
fn getppid(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    zl(unsafe { libc::getppid() } as i64)
}
fn getuid(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    zl(unsafe { libc::getuid() } as i64)
}
fn geteuid(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    zl(unsafe { libc::geteuid() } as i64)
}
fn getgid(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    zl(unsafe { libc::getgid() } as i64)
}
fn getegid(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    zl(unsafe { libc::getegid() } as i64)
}
fn getpgrp(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    zl(unsafe { libc::getpgrp() } as i64)
}
fn setsid(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    zl(unsafe { libc::setsid() } as i64)
}

/// `PHP_POSIX_SINGLE_ARG_FUNC`: < 0 records errno and returns false.
fn single_arg(vm: &mut Vm, a: &CallArgs, f: unsafe fn(libc::uid_t) -> libc::c_int) -> Zval {
    let Some(v) = long_arg(vm, a, 0) else {
        return Zval::Null;
    };
    let r = unsafe { f(v as libc::uid_t) };
    if r < 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn setuid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    single_arg(vm, a, |v| unsafe { libc::setuid(v) })
}
fn seteuid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    single_arg(vm, a, |v| unsafe { libc::seteuid(v) })
}
fn setgid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    single_arg(vm, a, |v| unsafe { libc::setgid(v) })
}
fn setegid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    single_arg(vm, a, |v| unsafe { libc::setegid(v) })
}

fn kill(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(pid) = long_arg(vm, a, 0) else {
        return Zval::Null;
    };
    let Some(sig) = long_arg(vm, a, 1) else {
        return Zval::Null;
    };
    if !check_pid(vm, pid, 1, libc::c_int::MIN as i64, libc::c_int::MAX as i64) {
        return Zval::Null;
    }
    if unsafe { libc::kill(pid as libc::pid_t, sig as libc::c_int) } < 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn setpgid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(pid) = long_arg(vm, a, 0) else {
        return Zval::Null;
    };
    let Some(pgid) = long_arg(vm, a, 1) else {
        return Zval::Null;
    };
    if !check_pid(vm, pid, 1, 0, libc::c_int::MAX as i64)
        || !check_pid(vm, pgid, 2, 0, libc::c_int::MAX as i64)
    {
        return Zval::Null;
    }
    if unsafe { libc::setpgid(pid as libc::pid_t, pgid as libc::pid_t) } < 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn getpgid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(v) = long_arg(vm, a, 0) else {
        return Zval::Null;
    };
    let r = unsafe { libc::getpgid(v as libc::pid_t) };
    if r < 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    zl(r as i64)
}

fn getsid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(v) = long_arg(vm, a, 0) else {
        return Zval::Null;
    };
    if !check_pid(vm, v, 1, 0, libc::c_int::MAX as i64) {
        return Zval::Null;
    }
    let r = unsafe { libc::getsid(v as libc::pid_t) };
    if r < 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    zl(r as i64)
}

// ---- groups / login --------------------------------------------------------

fn getgroups(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let n = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
    if n < 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    let mut list = vec![0 as libc::gid_t; n.max(0) as usize];
    let n2 = unsafe { libc::getgroups(n, list.as_mut_ptr()) };
    if n2 < 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::arr(list[..n2 as usize].iter().map(|&g| zl(g as i64)).collect())
}

fn getlogin(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let p = unsafe { libc::getlogin() };
    if p.is_null() {
        return Zval::Bool(false);
    }
    zs(unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec())
}

fn initgroups(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(gid) = long_arg(vm, a, 1) else {
        return Zval::Null;
    };
    if name.is_empty() {
        return Zval::Bool(false);
    }
    let c = cstring(&name);
    Zval::Bool(unsafe { libc::initgroups(c.as_ptr(), gid as _) } == 0)
}

// ---- uname / times ---------------------------------------------------------

fn uname(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut u: libc::utsname = unsafe { std::mem::zeroed() };
    if unsafe { libc::uname(&mut u) } < 0 {
        return Zval::Bool(false);
    }
    let s = |f: &[libc::c_char]| -> Zval {
        let bytes: Vec<u8> = f
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c.to_ne_bytes()[0])
            .collect();
        zs(bytes)
    };
    let mut out = ZArray::new();
    out.set(Key::from_bytes(b"sysname"), s(&u.sysname));
    out.set(Key::from_bytes(b"nodename"), s(&u.nodename));
    out.set(Key::from_bytes(b"release"), s(&u.release));
    out.set(Key::from_bytes(b"version"), s(&u.version));
    out.set(Key::from_bytes(b"machine"), s(&u.machine));
    Zval::arr(out)
}

fn times(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut t: libc::tms = unsafe { std::mem::zeroed() };
    let ticks = unsafe { libc::times(&mut t) };
    if ticks == libc::clock_t::MAX {
        return Zval::Bool(false);
    }
    let mut out = ZArray::new();
    out.set(Key::from_bytes(b"ticks"), zl(ticks as i64));
    out.set(Key::from_bytes(b"utime"), zl(t.tms_utime as i64));
    out.set(Key::from_bytes(b"stime"), zl(t.tms_stime as i64));
    out.set(Key::from_bytes(b"cutime"), zl(t.tms_cutime as i64));
    out.set(Key::from_bytes(b"cstime"), zl(t.tms_cstime as i64));
    Zval::arr(out)
}

// ---- tty -------------------------------------------------------------------

/// The fd behind `$file_descriptor` (a stream resource casts, anything else
/// follows posix.c's manual ZPP: warn with the value name, coerce, and for
/// ttyname also apply zval_get_long with its object warning).
/// `Err(())` means a warning/error was emitted and the caller returns false.
fn fd_arg(vm: &mut Vm, v: &Zval, func: &str, want_coerce: bool) -> Result<Option<RawFd>, ()> {
    let Zval::Resource(r) = v else {
        // the manual ZPP: parse_arg_long (weak coercion), then on failure
        // the value-name warning; ttyname continues with zval_get_long
        let coerced = match v.deref() {
            Zval::Long(l) => Some(l),
            Zval::Ref(_) | Zval::Double(_) | Zval::Str(_) | Zval::Bool(_) | Zval::Null => {
                match vm.parse_arg_long_weak(v) {
                    Some(Some(l)) => Some(l),
                    Some(None) | None => None,
                }
            }
            _ => None,
        };
        if coerced.is_none() {
            if matches!(v.deref(), Zval::Null) {
                // parse_arg_long_weak: IS_NULL -> null_arg_deprecated
                vm.deprecated(format!(
                    "{func}(): Passing null to parameter #1 ($file_descriptor) of type int is deprecated"
                ));
                if !want_coerce {
                    return Ok(None);
                }
            } else {
                vm.warn(format!(
                    "{func}(): Argument #1 ($file_descriptor) must be of type int|resource, {} given",
                    v.deref().value_name()
                ));
            }
            if !want_coerce {
                return Ok(None);
            }
            // ttyname falls back to zval_get_long, whose object warning fires
            let fd = vm.to_long_cast(v);
            if !(0..=libc::c_int::MAX as i64).contains(&fd) {
                vm.warn(format!(
                    "{func}(): Argument #1 ($file_descriptor) must be between 0 and {}",
                    libc::c_int::MAX
                ));
                last_error(vm, libc::EBADF);
                return Err(());
            }
            return Ok(Some(fd as RawFd));
        }
        let fd = coerced.unwrap();
        if !(0..=libc::c_int::MAX as i64).contains(&fd) {
            vm.warn(format!(
                "{func}(): Argument #1 ($file_descriptor) must be between 0 and {}",
                libc::c_int::MAX
            ));
            last_error(vm, libc::EBADF);
            return Err(());
        }
        return Ok(Some(fd as RawFd));
    };
    let mut k = match r.kind.try_borrow_mut() {
        Ok(k) => k,
        Err(_) => return Ok(None),
    };
    let ResourceKind::Stream(s) = &mut *k else {
        vm.throw_error(
            "TypeError",
            format!("{func}(): supplied resource is not a valid stream resource"),
        );
        return Err(());
    };
    let label = s.wrapper_type.unwrap_or(s.stream_type);
    let fd = match &mut s.data {
        StreamData::User(us) => {
            // a user-space stream with no stream_cast warns through the
            // wrapper; one returning false is a silent no-fd
            us.cast(vm, 3)
        }
        _ => cast_fd(s),
    };
    match fd {
        Some(fd) if fd >= 0 => Ok(Some(fd)),
        _ => {
            vm.warn(format!("{func}(): Could not use stream of type '{label}'"));
            Err(())
        }
    }
}

/// `php_stream_cast(PHP_STREAM_AS_FD_FOR_SELECT)` on a non-user stream.
fn cast_fd(s: &mut Stream) -> Option<RawFd> {
    match &mut s.data {
        // php://memory's cast always fails; php://temp and data:// convert
        // their memory backing to a tmpfile (memory.c:460)
        StreamData::Memory { .. } => match s.stream_type {
            "MEMORY" => None,
            _ => s.spill_for_select().map(|fd| fd as RawFd),
        },
        StreamData::Net(n) => Some(n.raw_fd()),
        _ => s.as_raw_fd(),
    }
}

fn isatty(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let v = arg(a, 0).clone();
    let Some(Some(fd)) = fd_arg(vm, &v, "posix_isatty", false).ok() else {
        return Zval::Bool(false);
    };
    if unsafe { libc::isatty(fd) } == 1 {
        return Zval::Bool(true);
    }
    last_error(vm, errno());
    Zval::Bool(false)
}

fn ttyname(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let v = arg(a, 0).clone();
    let Some(Some(fd)) = fd_arg(vm, &v, "posix_ttyname", true).ok() else {
        return Zval::Bool(false);
    };
    let p = unsafe { libc::ttyname(fd) };
    if p.is_null() {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    zs(unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec())
}

// ---- cwd / fifo / mknod / access -------------------------------------------

fn getcwd(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    match super::errfuncs::current_working_directory(vm) {
        Ok(cwd) => Zval::Str(cwd),
        Err(error) => {
            last_error(vm, error.raw_os_error().unwrap_or(libc::EIO));
            Zval::Bool(false)
        }
    }
}

fn mkfifo(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(mode) = long_arg(vm, a, 1) else {
        return Zval::Null;
    };
    let c = cstring(&path);
    if unsafe { libc::mkfifo(c.as_ptr(), mode as libc::mode_t) } < 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn mknod(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(mode) = long_arg(vm, a, 1) else {
        return Zval::Null;
    };
    let major = a
        .get(2)
        .as_deref()
        .map(crate::vm::ops::to_long)
        .unwrap_or(0);
    let minor = a
        .get(3)
        .as_deref()
        .map(crate::vm::ops::to_long)
        .unwrap_or(0);
    if ((mode & libc::S_IFCHR as i64) != 0 || (mode & libc::S_IFBLK as i64) != 0) && major == 0 {
        vm.arg_value_error(
            3,
            "cannot be 0 for the POSIX_S_IFCHR and POSIX_S_IFBLK modes",
        );
        return Zval::Null;
    }
    // makedev on macOS sits behind a deprecated macro; the raw bit layout is
    // major<<24 | minor (BSD), matching sys/sysmacros.h on Linux glibc
    let dev: libc::dev_t = ((major as u32 as libc::dev_t) << 24) | (minor as u32 as libc::dev_t);
    let c = cstring(&path);
    if unsafe { libc::mknod(c.as_ptr(), mode as libc::mode_t, dev) } < 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn access_impl(vm: &mut Vm, a: &CallArgs, eaccess: bool) -> Zval {
    let path = vm.zval_to_bytes_silent(a.first().as_deref().unwrap_or(&Zval::Null));
    if path.is_empty() || path.len() >= libc::PATH_MAX as usize {
        // expand_filepath failed. Only posix_eaccess raises an argument error.
        if eaccess {
            vm.arg_value_error(1, "must not be empty");
            return Zval::Null;
        }
        last_error(vm, libc::EIO);
        return Zval::Bool(false);
    }
    let mode = a
        .get(1)
        .as_deref()
        .map(crate::vm::ops::to_long)
        .unwrap_or(0);
    let c = cstring(&path);
    let r = if eaccess {
        // libc lacks eaccess(); effective-ids equal real-ids here anyway, so
        // access() answers the same (shortcut: wrong under a setid binary)
        unsafe { libc::access(c.as_ptr(), mode as libc::c_int) }
    } else {
        unsafe { libc::access(c.as_ptr(), mode as libc::c_int) }
    };
    if r != 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn access(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    access_impl(vm, a, false)
}
// same gate as the FUNCS entry below (macOS libc lacks eaccess)
#[cfg(not(target_os = "macos"))]
fn eaccess(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    access_impl(vm, a, true)
}

// ---- group / passwd databases ----------------------------------------------

fn cstr_opt(p: *const libc::c_char) -> Zval {
    if p.is_null() {
        Zval::Null
    } else {
        zs(unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec())
    }
}

fn group_to_array(g: &libc::group) -> ZArray {
    let mut members = ZArray::new();
    if !g.gr_mem.is_null() {
        let mut i = 0;
        loop {
            let p = unsafe { *g.gr_mem.add(i) };
            if p.is_null() {
                break;
            }
            members.push(zs(unsafe { std::ffi::CStr::from_ptr(p) }
                .to_bytes()
                .to_vec()));
            i += 1;
        }
    }
    let mut out = ZArray::new();
    out.set(Key::from_bytes(b"name"), cstr_opt(g.gr_name));
    out.set(Key::from_bytes(b"passwd"), cstr_opt(g.gr_passwd));
    out.set(Key::from_bytes(b"members"), Zval::arr(members));
    out.set(Key::from_bytes(b"gid"), zl(g.gr_gid as i64));
    out
}

fn getgrnam(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    let c = cstring(&name);
    let g = unsafe { libc::getgrnam(c.as_ptr()) };
    if g.is_null() {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::arr(group_to_array(unsafe { &*g }))
}

fn getgrgid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(gid) = long_arg(vm, a, 0) else {
        return Zval::Null;
    };
    let g = unsafe { libc::getgrgid(gid as libc::gid_t) };
    if g.is_null() {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::arr(group_to_array(unsafe { &*g }))
}

fn passwd_to_array(pw: &libc::passwd) -> ZArray {
    let mut out = ZArray::new();
    out.set(Key::from_bytes(b"name"), cstr_opt(pw.pw_name));
    out.set(Key::from_bytes(b"passwd"), cstr_opt(pw.pw_passwd));
    out.set(Key::from_bytes(b"uid"), zl(pw.pw_uid as i64));
    out.set(Key::from_bytes(b"gid"), zl(pw.pw_gid as i64));
    out.set(Key::from_bytes(b"gecos"), cstr_opt(pw.pw_gecos));
    out.set(Key::from_bytes(b"dir"), cstr_opt(pw.pw_dir));
    out.set(Key::from_bytes(b"shell"), cstr_opt(pw.pw_shell));
    out
}

fn getpwnam(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    let c = cstring(&name);
    let pw = unsafe { libc::getpwnam(c.as_ptr()) };
    if pw.is_null() {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::arr(passwd_to_array(unsafe { &*pw }))
}

fn getpwuid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(uid) = long_arg(vm, a, 0) else {
        return Zval::Null;
    };
    let pw = unsafe { libc::getpwuid(uid as libc::uid_t) };
    if pw.is_null() {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::arr(passwd_to_array(unsafe { &*pw }))
}

// ---- rlimit ----------------------------------------------------------------

const UNLIMITED: &[u8] = b"unlimited";

#[cfg(all(target_os = "linux", target_env = "gnu"))]
type RlimitResource = libc::__rlimit_resource_t;
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
type RlimitResource = libc::c_int;

#[cfg(target_os = "linux")]
const ADDRESS_SPACE_LIMIT: RlimitResource = libc::RLIMIT_AS;
#[cfg(not(target_os = "linux"))]
const ADDRESS_SPACE_LIMIT: RlimitResource = 5;

/// The limits[] table posix.c compiles in on this platform. The reference
/// build defines RLIMIT_AS (as "totalmem") even on macOS, so the list is the
/// same everywhere: no RLIMIT_VMEM/RLIMIT_OFILE/RLIMIT_KQUEUES/RLIMIT_NPTS.
fn rlimit_list() -> &'static [(RlimitResource, &'static [u8])] {
    &[
        (libc::RLIMIT_CORE, b"core"),
        (libc::RLIMIT_DATA, b"data"),
        (libc::RLIMIT_STACK, b"stack"),
        (ADDRESS_SPACE_LIMIT, b"totalmem"),
        (libc::RLIMIT_RSS, b"rss"),
        (libc::RLIMIT_NPROC, b"maxproc"),
        (libc::RLIMIT_MEMLOCK, b"memlock"),
        (libc::RLIMIT_CPU, b"cpu"),
        (libc::RLIMIT_FSIZE, b"filesize"),
        (libc::RLIMIT_NOFILE, b"openfiles"),
    ]
}

fn lim_val(v: libc::rlim_t) -> Zval {
    if v == libc::RLIM_INFINITY {
        zs(UNLIMITED.to_vec())
    } else {
        zl(v as i64)
    }
}

fn getrlimit(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if let Some(v) = a.first()
        && !matches!(v.deref(), Zval::Null)
    {
        let res = crate::vm::ops::to_long(&v);
        let mut rl: libc::rlimit = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrlimit(res as RlimitResource, &mut rl) } < 0 {
            last_error(vm, errno());
            return Zval::Bool(false);
        }
        let mut out = ZArray::new();
        out.push(lim_val(rl.rlim_cur));
        out.push(lim_val(rl.rlim_max));
        return Zval::arr(out);
    }
    let mut out = ZArray::new();
    for (limit, name) in rlimit_list() {
        let mut rl: libc::rlimit = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrlimit(*limit, &mut rl) } < 0 {
            last_error(vm, errno());
            return Zval::Bool(false);
        }
        let mut soft: Vec<u8> = b"soft ".to_vec();
        soft.extend_from_slice(name);
        let mut hard: Vec<u8> = b"hard ".to_vec();
        hard.extend_from_slice(name);
        out.set(Key::from_bytes(&soft), lim_val(rl.rlim_cur));
        out.set(Key::from_bytes(&hard), lim_val(rl.rlim_max));
    }
    Zval::arr(out)
}

fn setrlimit(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(res) = long_arg(vm, a, 0) else {
        return Zval::Null;
    };
    let Some(cur) = long_arg(vm, a, 1) else {
        return Zval::Null;
    };
    let Some(max) = long_arg(vm, a, 2) else {
        return Zval::Null;
    };
    if cur < -1 {
        vm.arg_value_error(2, "must be greater or equal to -1");
        return Zval::Null;
    }
    if max < -1 {
        vm.arg_value_error(3, "must be greater or equal to -1");
        return Zval::Null;
    }
    if max > -1 && cur > max {
        vm.arg_value_error(2, &format!("must be lower or equal to {max}"));
        return Zval::Null;
    }
    let rl = libc::rlimit {
        rlim_cur: cur as libc::rlim_t,
        rlim_max: max as libc::rlim_t,
    };
    if unsafe { libc::setrlimit(res as RlimitResource, &rl) } == -1 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

// ---- errors / sysconf / pathconf -------------------------------------------

fn posix_get_last_error(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Long(vm.ext.posix_last_error as i64)
}

fn strerror(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let e = crate::vm::ops::to_long(&arg(a, 0)) as libc::c_int;
    let p = unsafe { libc::strerror(e) };
    zs(unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec())
}

fn sysconf(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let id = crate::vm::ops::to_long(&arg(a, 0));
    zl(unsafe { libc::sysconf(id as libc::c_int) } as i64)
}

fn pathconf(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(name) = long_arg(vm, a, 1) else {
        return Zval::Null;
    };
    if path.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let c = cstring(&path);
    let r = unsafe { libc::pathconf(c.as_ptr(), name as libc::c_int) };
    if r < 0 && errno() != 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    zl(r as i64)
}

/// `posix_fpathconf`'s arg parsing (posix.c: argument_type_error, not the
/// manual-ZPP warning path ttyname/isatty take).
fn fd_arg_fpathconf(vm: &mut Vm, v: &Zval) -> Result<Option<RawFd>, ()> {
    let Zval::Resource(r) = v else {
        if !matches!(v.deref(), Zval::Long(_)) {
            vm.arg_type_error(
                1,
                &format!(
                    "must be of type int|resource, {} given",
                    v.deref().value_name()
                ),
            );
            return Err(());
        }
        let fd = crate::vm::ops::to_long(v);
        if !(0..=libc::c_int::MAX as i64).contains(&fd) {
            vm.warn(format!(
                "posix_fpathconf(): Argument #1 ($file_descriptor) must be between 0 and {}",
                libc::c_int::MAX
            ));
            last_error(vm, libc::EBADF);
            return Err(());
        }
        return Ok(Some(fd as RawFd));
    };
    let mut k = match r.kind.try_borrow_mut() {
        Ok(k) => k,
        Err(_) => return Ok(None),
    };
    let ResourceKind::Stream(s) = &mut *k else {
        vm.throw_error(
            "TypeError",
            "posix_fpathconf(): supplied resource is not a valid stream resource",
        );
        return Err(());
    };
    let label = s.wrapper_type.unwrap_or(s.stream_type);
    let fd = match &mut s.data {
        StreamData::User(us) => us.cast(vm, 3),
        _ => cast_fd(s),
    };
    match fd {
        Some(fd) if fd >= 0 => Ok(Some(fd)),
        _ => {
            vm.warn(format!(
                "posix_fpathconf(): Could not use stream of type '{label}'"
            ));
            Err(())
        }
    }
}

fn fpathconf(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let v = arg(a, 0).clone();
    let Some(name) = long_arg(vm, a, 1) else {
        return Zval::Null;
    };
    let fd = match fd_arg_fpathconf(vm, &v) {
        Ok(Some(fd)) => fd,
        _ => return Zval::Bool(false),
    };
    let r = unsafe { libc::fpathconf(fd, name as libc::c_int) };
    if r < 0 && errno() != 0 {
        last_error(vm, errno());
        return Zval::Bool(false);
    }
    zl(r as i64)
}

// ---- ctermid ----------------------------------------------------------------

fn ctermid(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut buf = vec![0 as libc::c_char; 1024]; // L_ctermid
    let p = unsafe { c_ctermid(buf.as_mut_ptr()) };
    if p.is_null() {
        return Zval::Bool(false);
    }
    zs(unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec())
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("posix", "posix_kill" => kill(php_param!(process_id: int), php_param!(signal: int)) -> bool),
    php_function!("posix", "posix_getpid" => getpid() -> int),
    php_function!("posix", "posix_getppid" => getppid() -> int),
    php_function!("posix", "posix_getuid" => getuid() -> int),
    php_function!("posix", "posix_setuid" => setuid(php_param!(user_id: int)) -> bool),
    php_function!("posix", "posix_geteuid" => geteuid() -> int),
    php_function!("posix", "posix_seteuid" => seteuid(php_param!(user_id: int)) -> bool),
    php_function!("posix", "posix_getgid" => getgid() -> int),
    php_function!("posix", "posix_setgid" => setgid(php_param!(group_id: int)) -> bool),
    php_function!("posix", "posix_getegid" => getegid() -> int),
    php_function!("posix", "posix_setegid" => setegid(php_param!(group_id: int)) -> bool),
    php_function!("posix", "posix_getgroups" => getgroups() -> (false|array)),
    php_function!("posix", "posix_getlogin" => getlogin() -> (false|string)),
    php_function!("posix", "posix_getpgrp" => getpgrp() -> int),
    php_function!("posix", "posix_setsid" => setsid() -> int),
    php_function!("posix", "posix_setpgid" => setpgid(
        php_param!(process_id: int),
        php_param!(process_group_id: int)
    ) -> bool),
    php_function!("posix", "posix_getpgid" => getpgid(php_param!(process_id: int)) -> (false|int)),
    php_function!("posix", "posix_getsid" => getsid(php_param!(process_id: int)) -> (false|int)),
    php_function!("posix", "posix_uname" => uname() -> (false|array)),
    php_function!("posix", "posix_times" => times() -> (false|array)),
    php_function!("posix", "posix_ctermid" => ctermid() -> (false|string)),
    php_function!("posix", "posix_ttyname" => ttyname(php_param!(file_descriptor: none)) -> (false|string)),
    php_function!("posix", "posix_isatty" => isatty(php_param!(file_descriptor: none)) -> bool),
    php_function!("posix", "posix_getcwd" => getcwd() -> (false|string)),
    php_function!("posix", "posix_mkfifo" => mkfifo(php_param!(filename: string), php_param!(permissions: int)) -> bool),
    php_function!("posix", "posix_mknod" => mknod(
        php_param!(filename: string),
        php_param!(flags: int),
        php_param!(major: int = php_default!(0)),
        php_param!(minor: int = php_default!(0))
    ) -> bool),
    php_function!("posix", "posix_access" => access(
        php_param!(filename: string),
        php_param!(flags: int = php_default!(0))
    ) -> bool),
    // macOS libc has no eaccess() (config.m4's AC_CHECK_FUNCS failed on the
    // reference build), so posix_eaccess does not exist there
    #[cfg(not(target_os = "macos"))]
    php_function!("posix", "posix_eaccess" => eaccess(
        php_param!(filename: string),
        php_param!(flags: int = php_default!(0))
    ) -> bool),
    php_function!("posix", "posix_getgrnam" => getgrnam(php_param!(name: string)) -> (false|array)),
    php_function!("posix", "posix_getgrgid" => getgrgid(php_param!(group_id: int)) -> (false|array)),
    php_function!("posix", "posix_getpwnam" => getpwnam(php_param!(username: string)) -> (false|array)),
    php_function!("posix", "posix_getpwuid" => getpwuid(php_param!(user_id: int)) -> (false|array)),
    php_function!("posix", "posix_getrlimit" => getrlimit(
        php_param!(resource: (null|int) = php_default!(null))
    ) -> (false|array)),
    php_function!("posix", "posix_setrlimit" => setrlimit(
        php_param!(resource: int),
        php_param!(soft_limit: int),
        php_param!(hard_limit: int)
    ) -> bool),
    php_function!("posix", posix_get_last_error() -> int),
    php_function!("posix", "posix_errno" => posix_get_last_error() -> int),
    php_function!("posix", "posix_strerror" => strerror(php_param!(error_code: int)) -> string),
    php_function!("posix", "posix_initgroups" => initgroups(
        php_param!(username: string),
        php_param!(group_id: int)
    ) -> bool),
    php_function!("posix", "posix_sysconf" => sysconf(php_param!(conf_id: int)) -> int),
    php_function!("posix", "posix_pathconf" => pathconf(php_param!(path: string), php_param!(name: int)) -> (false|int)),
    php_function!("posix", "posix_fpathconf" => fpathconf(
        php_param!(file_descriptor: none),
        php_param!(name: int)
    ) -> (false|int)),
];
