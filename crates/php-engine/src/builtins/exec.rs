//! ext/standard exec.c: program execution functions.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::rc::Rc;

use std::os::fd::FromRawFd;
use std::os::unix::io::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;

use super::{arg, has_arg};
use crate::array::ZArray;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// exec.c:82 strip_trailing_whitespace — strips isspace() chars from the end.
fn strip_trailing_ws(b: &[u8]) -> &[u8] {
    let l = b
        .iter()
        .rposition(|c| !c.is_ascii_whitespace())
        .map_or(0, |p| p + 1);
    &b[..l]
}

// libc 0.2 does not expose mblen on apple; declare it like php-src uses it.
unsafe extern "C" {
    fn mblen(s: *const libc::c_char, n: libc::size_t) -> libc::c_int;
}

/// exec.c:293 php_mblen — length of the MB char at str[x..], per LC_CTYPE
/// (the VM sets C.UTF-8/C at startup like php-src's main.c).
fn mb_len(str: &[u8], x: usize) -> i32 {
    if str[x] == 0 {
        return 1;
    }
    let ptr = str[x..].as_ptr();
    unsafe { mblen(ptr.cast::<libc::c_char>(), str.len() - x) }
}

/// exec.c:380 php_escape_shell_arg (non-Windows).
fn escape_shell_arg(vm: &mut Vm, cmd: &[u8]) -> Zval {
    // cmd_max_len = sysconf(_SC_ARG_MAX); php-src: len + 1024 must fit.
    let max_len = unsafe { libc::sysconf(libc::_SC_ARG_MAX) } as usize;
    let mut out: Vec<u8> = Vec::with_capacity(cmd.len() + 2);
    out.push(b'\'');
    let mut x = 0;
    while x < cmd.len() {
        let mbl = mb_len(cmd, x);
        if mbl < 0 {
            x += 1;
            continue;
        }
        if mbl > 1 {
            out.extend_from_slice(&cmd[x..(x + mbl as usize).min(cmd.len())]);
            x += mbl as usize;
            continue;
        }
        match cmd[x] {
            b'\'' => out.extend_from_slice(b"'\\''"),
            b => out.push(b),
        }
        x += 1;
        if out.len() > max_len.saturating_sub(1024) {
            vm.value_error(format!(
                "Argument exceeds the allowed length of {max_len} bytes"
            ));
            return Zval::Str(ZStr::empty());
        }
    }
    out.push(b'\'');
    Zval::Str(ZStr::new(out))
}

/// exec.c:270 php_escape_shell_cmd (non-Windows).
fn escape_shell_cmd(vm: &mut Vm, cmd: &[u8]) -> Zval {
    const CMD_META_CHARS: &[u8] = b"#&;`|*?~<>^()[]{}$\\\n\xFF";
    let max_len = unsafe { libc::sysconf(libc::_SC_ARG_MAX) } as usize;
    let mut out: Vec<u8> = Vec::with_capacity(cmd.len());
    // pending quote char, exec.c:299
    let mut p: Option<u8> = None;
    let mut x = 0;
    while x < cmd.len() {
        let c = cmd[x];
        let mbl = mb_len(cmd, x);
        if mbl < 0 {
            x += 1;
            continue;
        }
        if mbl > 1 {
            out.extend_from_slice(&cmd[x..(x + mbl as usize).min(cmd.len())]);
            x += mbl as usize;
            continue;
        }
        if CMD_META_CHARS.contains(&c) {
            out.push(b'\\');
            out.push(c);
        } else if c == b'"' || c == b'\'' {
            // exec.c:303-311 quote pairing: a quote with a matching partner
            // later in the string passes through unescaped.
            if p.is_none() {
                let q = c;
                if cmd[x + 1..].contains(&q) {
                    out.push(q);
                } else {
                    out.push(b'\\');
                    out.push(q);
                }
                p = Some(q);
            } else if p == Some(c) {
                out.push(c);
                p = None;
            } else {
                out.push(b'\\');
                out.push(c);
            }
        } else {
            out.push(c);
        }
        x += 1;
        if out.len() > max_len.saturating_sub(1024) {
            vm.value_error(format!(
                "Command exceeds the allowed length of {max_len} bytes"
            ));
            return Zval::Str(ZStr::empty());
        }
    }
    Zval::Str(ZStr::new(out))
}

/// Wait status -> php's result code (main/streams/plain_wrapper.c:535):
/// WEXITSTATUS if exited, else the raw wait status.
fn exit_code(st: std::process::ExitStatus) -> i64 {
    use std::os::unix::process::ExitStatusExt;
    let raw = st.into_raw() as libc::c_int;
    if libc::WIFEXITED(raw) {
        libc::WEXITSTATUS(raw) as i64
    } else {
        raw as i64
    }
}

/// Run cmd via /bin/sh -c, capturing stdout. Returns None when popen would
/// fail (sh itself cannot be executed). The child inherits stderr/stdin so
/// sh's own diagnostics reach php's stderr exactly like popen("r").
fn run_shell(cmd: &[u8], cwd: &[u8]) -> Option<(i64, Vec<u8>)> {
    use std::io::Read;

    let mut c = std::process::Command::new("/bin/sh");
    // popen() runs `execl("/bin/sh", "sh", "-c", ...)`: the shell's own
    // diagnostics name it "sh"
    c.arg0("sh");
    c.arg("-c").arg(std::ffi::OsStr::from_bytes(cmd));
    if !cwd.is_empty() {
        c.current_dir(std::ffi::OsStr::from_bytes(cwd));
    }
    let Ok(mut child) = c.stdout(std::process::Stdio::piped()).spawn() else {
        return None;
    };
    let mut out = Vec::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_end(&mut out);
    }
    match child.wait() {
        Ok(st) => Some((exit_code(st), out)),
        Err(_) => None,
    }
}

use std::os::unix::ffi::OsStrExt;

fn cmd_bytes(vm: &mut Vm, a: &mut CallArgs, fname: &str) -> Option<Vec<u8>> {
    let b = vm.zval_to_bytes_silent(&arg(a, 0));
    if b.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return None;
    }
    if b.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return None;
    }
    let _ = fname;
    Some(b)
}

fn set_code(args: &CallArgs, i: usize, code: i64) {
    if let Some(v) = args.get(i)
        && matches!(&*v, Zval::Ref(_))
    {
        set_ref(&v, Zval::Long(code));
    }
}

fn set_ref(v: &Zval, val: Zval) {
    if let Zval::Ref(r) = v {
        r.set(val);
    }
}

/// exec/system/passthru share php_exec_ex (exec.c:120). mode: 0 exec,
/// 1 system, 3 passthru.
fn php_exec_ex(vm: &mut Vm, args: &mut CallArgs, mode: u8, fname: &str) -> Zval {
    let Some(cmd) = cmd_bytes(vm, args, fname) else {
        return Zval::Bool(false);
    };
    // exec's $output: present non-array -> replaced with a fresh array
    // (try_array_init); present array -> appended to.
    if let Some(Zval::Ref(r)) = args.get(1).as_deref()
        && !matches!(&*r.borrow(), Zval::Arr(_))
    {
        r.set(Zval::Arr(ArrayHandle::new(ZArray::new())));
    }
    let Some((status, out)) = run_shell(&cmd, vm.cwd.as_bytes()) else {
        vm.warn(format!(
            "{fname}(): Unable to fork [{}]",
            String::from_utf8_lossy(&cmd)
        ));
        if let Some(Zval::Ref(r)) = args.get(1).as_deref()
            && !matches!(&*r.borrow(), Zval::Arr(_))
        {
            r.set(Zval::Arr(ArrayHandle::new(ZArray::new())));
        }
        return Zval::Bool(false);
    };
    match mode {
        0 => {
            // Split on \n; each complete line and a trailing partial become
            // one element with trailing whitespace stripped (exec.c:107).
            let mut lines: Vec<&[u8]> = Vec::new();
            let mut start = 0;
            for (i, &b) in out.iter().enumerate() {
                if b == b'\n' {
                    lines.push(&out[start..i]);
                    start = i + 1;
                }
            }
            if start < out.len() {
                lines.push(&out[start..]);
            }
            let last = lines
                .last()
                .map(|l| strip_trailing_ws(l).to_vec())
                .unwrap_or_default();
            if let Some(Zval::Ref(r)) = args.get(1).as_deref()
                && let Zval::Arr(a) = &mut *r.borrow_mut()
            {
                let a = ArrayHandle::make_mut(a);
                for l in &lines {
                    a.push(Zval::Str(ZStr::new(strip_trailing_ws(l).to_vec())));
                }
            }
            set_code(args, 2, status);
            Zval::Str(ZStr::new(last))
        }
        1 => {
            // system: echo each line including its \n as read; a final
            // partial line (no trailing \n) is written as-is. The trailing
            // empty segment after the last \n does not reset the return
            // value (php_exec_ex stops at EOF).
            let mut last: Vec<u8> = Vec::new();
            let mut start = 0;
            for i in 0..out.len() {
                if out[i] == b'\n' {
                    vm.output_write(&out[start..=i]);
                    last = strip_trailing_ws(&out[start..i]).to_vec();
                    start = i + 1;
                }
            }
            if start < out.len() {
                vm.output_write(&out[start..]);
                last = strip_trailing_ws(&out[start..]).to_vec();
            }
            set_code(args, 1, status);
            Zval::Str(ZStr::new(last))
        }
        _ => {
            vm.output_write(&out);
            set_code(args, 1, status);
            Zval::Null
        }
    }
}

fn php_exec(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the popen read that fetches the output clears the stat cache
    vm.ext.stat_cache.clear();
    php_exec_ex(vm, args, 0, "exec")
}
fn php_system(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    vm.ext.stat_cache.clear();
    php_exec_ex(vm, args, 1, "system")
}
fn php_passthru(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    vm.ext.stat_cache.clear();
    php_exec_ex(vm, args, 3, "passthru")
}

fn php_shell_exec(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    vm.ext.stat_cache.clear();
    let Some(cmd) = cmd_bytes(vm, args, "shell_exec") else {
        return Zval::Bool(false);
    };
    let Some((_, out)) = run_shell(&cmd, vm.cwd.as_bytes()) else {
        vm.warn(format!(
            "shell_exec(): Unable to execute '{}'",
            String::from_utf8_lossy(&cmd)
        ));
        return Zval::Bool(false);
    };
    if out.is_empty() {
        return Zval::Null;
    }
    Zval::Str(ZStr::new(out))
}

fn php_escapeshellarg(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let b = vm.zval_to_bytes_silent(&arg(args, 0));
    if b.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    escape_shell_arg(vm, &b)
}

pub(crate) fn php_escapeshellcmd(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let b = vm.zval_to_bytes_silent(&arg(args, 0));
    if b.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    if b.is_empty() {
        return Zval::Str(ZStr::empty());
    }
    escape_shell_cmd(vm, &b)
}

fn php_proc_nice(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let pri = crate::vm::ops::to_long(&arg(args, 0)) as libc::c_int;
    unsafe {
        errno::set_errno(errno::Errno(0));
        let r = libc::nice(pri);
        if r == -1 && errno::errno().0 != 0 {
            vm.warn(
                "proc_nice(): Only a super user may attempt to increase the priority of a process",
            );
            return Zval::Bool(false);
        }
    }
    Zval::Bool(true)
}

// ---- proc_open ------------------------------------------------------------------------------

use crate::array::Key;
use crate::resource::{
    PopenFp, ProcessData, Resource, ResourceKind, Stream, StreamData, make_resource, stream_of,
};

/// The process resource of a proc_open call, or the TypeError was raised.
fn process_arg(vm: &mut Vm, v: &Zval) -> Option<std::rc::Rc<Resource>> {
    let Zval::Resource(r) = v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return None;
    };
    if !matches!(*r.kind.borrow(), ResourceKind::Process(_)) {
        vm.plain_error(format!(
            "{}(): supplied resource is not a valid process resource",
            vm.current_function_name()
        ));
        return None;
    }
    Some(r.clone())
}

fn proc_open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // command: string -> /bin/sh -c; array -> direct argv
    let mut argv: Option<Vec<Vec<u8>>> = None;
    let command: Vec<u8> = match arg(args, 0) {
        Zval::Str(s) => s.to_vec(),
        Zval::Arr(a) => {
            let mut v: Vec<Vec<u8>> = Vec::new();
            for (i, (_, item)) in a.iter().enumerate() {
                let item = item.deref();
                let b = vm.zval_to_bytes_silent(&item);
                if b.contains(&0) {
                    vm.value_error(format!(
                        "Command array element {} contains a null byte",
                        i + 1
                    ));
                    return Zval::Bool(false);
                }
                if i == 0 && b.is_empty() {
                    vm.value_error("First element must contain a non-empty program name");
                    return Zval::Bool(false);
                }
                v.push(b);
            }
            if v.is_empty() {
                vm.arg_value_error(1, "must not be empty");
                return Zval::Bool(false);
            }
            argv = Some(v.clone());
            v[0].clone()
        }
        v => {
            vm.arg_type_error(
                1,
                &format!("must be of type array|string, {} given", v.value_name()),
            );
            return Zval::Bool(false);
        }
    };
    if let Zval::Str(_) = arg(args, 0)
        && command.contains(&0)
    {
        // "must not contain any null bytes" never fires: ZPP rejects the
        // NUL byte in strings before the function body runs.
    }

    // descspec: fd => ["pipe", "r"|"w"] | ["file", path, mode] | ["redirect", fd]
    let Some(desc) = arg(args, 1).as_arr().cloned() else {
        vm.arg_type_error(1, "must be of type array, null given");
        return Zval::Bool(false);
    };
    // two passes like proc_open.c: resolve each spec's childend fd first
    // (redirect can reference any other descriptor), then dup2 them onto
    // their index fds in the child at spawn time.
    let mut entries: Vec<(usize, ProcDesc)> = Vec::new();
    // (fd, parent pipe end) kept for $pipes; (fd, target) resolved after
    let mut parent_ends: Vec<(usize, OwnedFd)> = Vec::new();
    // parent ends that are bidirectional (socketpair, pty master): the $pipes
    // stream is readable AND writable (proc_open.c mode_flags O_RDWR -> "r+")
    let mut duplex: Vec<(usize, OwnedFd)> = Vec::new();
    let mut redirects: Vec<(usize, i32)> = Vec::new();
    // proc_open.c:1247: one pty per call, shared by every "pty" descriptor
    let mut pty: Option<(OwnedFd, OwnedFd)> = None;
    for (k, v) in desc.iter() {
        let Key::Int(fd) = &*k else {
            vm.arg_value_error(2, "must be an integer indexed array");
            return Zval::Bool(false);
        };
        let fd = *fd as usize;
        let v = v.deref();
        let Some(a) = v.as_arr().cloned() else {
            // proc_open.c:1315: a stream is dup'd onto the child's fd
            if !matches!(v, Zval::Resource(_)) {
                vm.arg_value_error(2, "must only contain arrays and streams");
                return Zval::Bool(false);
            }
            // php_stream_from_zval: a resource of the wrong kind is a TypeError
            let Zval::Resource(r) = &v else {
                unreachable!()
            };
            if !matches!(*r.kind.borrow(), crate::resource::ResourceKind::Stream(_)) {
                vm.throw_error(
                    "TypeError",
                    "proc_open(): supplied resource is not a valid stream resource",
                );
                return Zval::Bool(false);
            }
            let is_user = matches!(
                &*r.kind.borrow(),
                crate::resource::ResourceKind::Stream(s)
                    if matches!(s.data, crate::resource::StreamData::User(_))
            );
            let raw = if is_user {
                let prev_no_fclose = r.no_fclose.replace(true);
                let fd = if let Some(mut s) = crate::resource::stream_of(vm, &v) {
                    s.flush(vm);
                    if vm.exception.is_none()
                        && let crate::resource::StreamData::User(us) = &mut s.data
                    {
                        us.cast(vm, 0)
                    } else {
                        None
                    }
                } else {
                    None
                };
                r.no_fclose.set(prev_no_fclose);
                if fd.is_none() && vm.exception.is_none() {
                    vm.warn(
                        "proc_open(): Cannot represent a stream of type user-space as a File Descriptor",
                    );
                }
                fd
            } else if matches!(
                &*r.kind.borrow(),
                crate::resource::ResourceKind::Stream(s) if s.is_select_only()
            ) {
                let label = crate::resource::stream_of(vm, &v).map_or("", |s| s.stream_type);
                vm.warn(format!(
                    "proc_open(): Cannot represent a stream of type {label} as a File Descriptor"
                ));
                return Zval::Bool(false);
            } else {
                crate::resource::stream_of(vm, &v).and_then(|s| s.as_raw_fd())
            };
            // cast.c:333: the buffered bytes are lost to the child
            if let Some(unread) = crate::resource::stream_of(vm, &v)
                .map(|s| s.unread_bytes())
                .filter(|n| *n > 0)
            {
                vm.warn(format!(
                    "proc_open(): {unread} bytes of buffered data lost during stream conversion!"
                ));
            }
            match raw.and_then(|raw| dup_fd(vm, raw, fd)) {
                Some(f) => {
                    entries.push((fd, ProcDesc::Raw(f)));
                    continue;
                }
                None => return Zval::Bool(false),
            }
        };
        // proc_open.c:832 get_string_parameter
        let Some(t) = a.get_int(0).map(|z| vm.zval_to_bytes_silent(&z.deref())) else {
            vm.value_error("Missing handle qualifier");
            return Zval::Bool(false);
        };
        let d = match t.as_slice() {
            b"pipe" => {
                let Some(mode) = a.get_int(1).map(|z| vm.zval_to_bytes_silent(&z.deref())) else {
                    vm.value_error("Missing mode parameter for 'pipe'");
                    return Zval::Bool(false);
                };
                // proc_open.c:546 mode not starting with 'w' means child reads
                let child_reads = !mode.starts_with(b"w");
                let Some((r, w)) = make_pipe(vm) else {
                    return Zval::Bool(false);
                };
                let (childend, parentend) = if child_reads { (r, w) } else { (w, r) };
                entries.push((fd, ProcDesc::Pipe(childend, child_reads)));
                parent_ends.push((fd, parentend));
                continue;
            }
            b"file" => {
                let Some(path) = a.get_int(1).map(|z| vm.zval_to_bytes_silent(&z.deref())) else {
                    vm.value_error("Missing file name parameter for 'file'");
                    return Zval::Bool(false);
                };
                let Some(mode) = a.get_int(2).map(|z| vm.zval_to_bytes_silent(&z.deref())) else {
                    vm.value_error("Missing mode parameter for 'file'");
                    return Zval::Bool(false);
                };
                let (_readable, _writable, flags) = match crate::builtins::streams::parse_mode(
                    &mode,
                ) {
                    Some(x) => x,
                    None => {
                        vm.warn(format!(
                            "proc_open({path}): Failed to open stream: `{mode}' is not a valid mode for fopen",
                            path = String::from_utf8_lossy(&path),
                            mode = String::from_utf8_lossy(&mode)
                        ));
                        return Zval::Bool(false);
                    }
                };
                match crate::builtins::streams::open_flags(&path, flags) {
                    Ok(f) => ProcDesc::Raw(f.into()),
                    Err(e) => {
                        vm.warn(format!(
                            "proc_open({}): failed to open stream: {e}",
                            String::from_utf8_lossy(&path)
                        ));
                        return Zval::Bool(false);
                    }
                }
            }
            b"null" => {
                // proc_open.c:1005 set_proc_descriptor_to_blackhole: /dev/null
                // stays type STD, so the parent gets no $pipes entry
                match std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open("/dev/null")
                {
                    Ok(f) => ProcDesc::Raw(f.into()),
                    Err(e) => {
                        vm.warn(format!("proc_open(): Failed to open /dev/null: {e}"));
                        return Zval::Bool(false);
                    }
                }
            }
            b"socket" => {
                // proc_open.c:963 set_proc_descriptor_to_socket: one socketpair
                // per descriptor; parent end is readable and writable
                let Some((parentend, childend)) = make_socketpair(vm) else {
                    return Zval::Bool(false);
                };
                entries.push((fd, ProcDesc::Raw(childend)));
                duplex.push((fd, parentend));
                continue;
            }
            b"pty" => {
                // proc_open.c:861 set_proc_descriptor_to_pty: the first "pty"
                // spec opens the pty; every spec dup's the same slave/master
                let (master, slave) = match &pty {
                    Some((m, s)) => (m.as_raw_fd(), s.as_raw_fd()),
                    None => {
                        let Some((m, s)) = open_pty(vm) else {
                            return Zval::Bool(false);
                        };
                        pty = Some((m, s));
                        let (m, s) = pty.as_ref().unwrap();
                        (m.as_raw_fd(), s.as_raw_fd())
                    }
                };
                let Some(childend) = dup_fd(vm, slave, fd) else {
                    return Zval::Bool(false);
                };
                let Some(parentend) = dup_fd(vm, master, fd) else {
                    return Zval::Bool(false);
                };
                entries.push((fd, ProcDesc::Raw(childend)));
                duplex.push((fd, parentend));
                continue;
            }
            b"redirect" => {
                // proc_open.c:1077: target must be an int, checked later so it
                // can reference descriptors parsed after this one.
                let Some(z) = a.get_int(1).map(|z| z.deref()) else {
                    vm.value_error("Missing redirection target");
                    return Zval::Bool(false);
                };
                let Zval::Long(target) = z else {
                    vm.value_error(format!(
                        "Redirection target must be of type int, {} given",
                        z.value_name()
                    ));
                    return Zval::Bool(false);
                };
                redirects.push((fd, target as i32));
                continue;
            }
            other => {
                vm.warn(format!(
                    "proc_open(): {} is not a valid descriptor spec/mode",
                    String::from_utf8_lossy(other)
                ));
                return Zval::Bool(false);
            }
        };
        entries.push((fd, d));
    }

    let cwd = match arg(args, 3) {
        Zval::Null | Zval::Undef => (!vm.cwd.is_empty()).then(|| vm.cwd.to_vec()),
        v => Some(vm.zval_to_bytes_silent(&v)),
    };
    let env = match arg(args, 4) {
        Zval::Null | Zval::Undef => None,
        v => v.as_arr().cloned(),
    };

    // resolve redirects: proc_open.c:1010 redirect_proc_descriptor
    for (fd, target) in redirects {
        // dup of the target spec's childend, when one exists
        if let Some((_, d)) = entries.iter().find(|(f, _)| *f == target as usize) {
            let Some(from) = raw_fd(d) else {
                continue;
            };
            match dup_fd(vm, from, fd) {
                Some(f) => entries.push((fd, ProcDesc::Raw(f))),
                None => return Zval::Bool(false),
            }
            continue;
        }
        if !(0..=2).contains(&target) {
            vm.warn(format!(
                "proc_open(): Redirection target {target} not found"
            ));
            return Zval::Bool(false);
        }
        // parent stdio fallback: target fd 0-2 not overridden by a spec
        // (proc_open.c:1033 `redirect_to = target`)
        match dup_fd(vm, target, fd) {
            Some(f) => entries.push((fd, ProcDesc::Raw(f))),
            None => return Zval::Bool(false),
        }
    }

    // proc_open.c:1160 close_parentends_of_pipes (fork path): dup2 every
    // childend onto its index fd in the child, close the originals.
    let mut child_fds: Vec<(libc::c_int, libc::c_int)> = Vec::new();
    for (fd, d) in &entries {
        if let Some(raw) = raw_fd(d) {
            child_fds.push((raw, *fd as libc::c_int));
        }
    }
    let mut c = match &argv {
        // direct argv (first element is the program)
        Some(a) => std::process::Command::new(std::ffi::OsStr::from_bytes(&a[0])),
        None => {
            let mut c = std::process::Command::new("/bin/sh");
            // popen(), like proc_open.c's fork path: argv[0] is "sh"
            c.arg0("sh");
            c.arg("-c").arg(std::ffi::OsStr::from_bytes(&command));
            c
        }
    };
    if let Some(a) = &argv {
        for part in &a[1..] {
            c.arg(std::ffi::OsStr::from_bytes(part));
        }
    }
    // unspecified descriptors (e.g. stdout when only fd 2 is given) are
    // inherited from the parent: php never closes fd 0-2 on its own
    c.stdin(std::process::Stdio::inherit());
    c.stdout(std::process::Stdio::inherit());
    c.stderr(std::process::Stdio::inherit());
    if let Some(cwd) = &cwd {
        c.current_dir(std::ffi::OsStr::from_bytes(cwd));
    }
    // `php_array_to_envp` replaces the environment and keeps the array's
    // order. `Command::env` stores a BTreeMap, which would sort the keys.
    let mut child_env: Option<OrderedEnv> = None;
    if let Some(env) = &env {
        let mut block = Vec::new();
        for (k, v) in env.iter() {
            // Numeric and empty keys supply a complete NAME=value entry.
            // Convert first, as PHP omits values that stringify to empty.
            let Some(val) = vm.to_zstr(&v.deref()) else {
                return Zval::Bool(false);
            };
            if val.is_empty() {
                continue;
            }
            let (key, value) = match &*k {
                Key::Str(key) if !key.is_empty() => (key.as_bytes(), val.as_bytes()),
                _ => {
                    let Some(separator) = val.as_bytes().iter().position(|&b| b == b'=') else {
                        continue;
                    };
                    (
                        &val.as_bytes()[..separator],
                        &val.as_bytes()[separator + 1..],
                    )
                }
            };
            let mut line = key.to_vec();
            line.push(b'=');
            line.extend_from_slice(value);
            match std::ffi::CString::new(line) {
                Ok(entry) => block.push(entry),
                Err(_) => {
                    vm.warn("proc_open(): environment entry contains a null byte");
                    return Zval::Bool(false);
                }
            }
        }
        let mut ptrs: Vec<usize> = block.iter().map(|e| e.as_ptr() as usize).collect();
        ptrs.push(0);
        child_env = Some(OrderedEnv {
            _owned: block,
            ptrs,
        });
    }

    // apply the fd map in the child before exec (proc_open.c:1160 dup2 loop)
    {
        let actions = child_fds.clone();
        unsafe {
            c.pre_exec(move || {
                for (from, to) in &actions {
                    if libc::dup2(*from, *to) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                if let Some(env) = &child_env {
                    // the pointer block was built in the parent; assigning it
                    // here does not allocate. execvp then reads this environ.
                    #[cfg(target_vendor = "apple")]
                    {
                        *libc::_NSGetEnviron() = env.ptrs.as_ptr() as *mut _;
                    }
                    #[cfg(not(target_vendor = "apple"))]
                    {
                        unsafe extern "C" {
                            static mut environ: *mut *mut libc::c_char;
                        }
                        environ = env.ptrs.as_ptr() as *mut _;
                    }
                }
                Ok(())
            });
        }
    }

    let Ok(child) = c.spawn() else {
        vm.warn("posix_spawn() failed: No such file or directory");
        return Zval::Bool(false);
    };

    // proc_open.c:1501: the parent closes the childends it still holds, or a
    // pipe never sees EOF once the child exits
    let parent_ends: Vec<(usize, OwnedFd, bool)> = parent_ends
        .into_iter()
        .map(|(fd, end)| {
            let child_reads = entries
                .iter()
                .any(|(f, d)| *f == fd && matches!(d, ProcDesc::Pipe(_, true)));
            (fd, end, child_reads)
        })
        .collect();
    entries.clear();

    // the parent pipe ends live on as stream resources
    let mut pipe_ends: Vec<(usize, Zval)> = Vec::new();
    let mut pipe_res: Vec<Rc<Resource>> = Vec::new();
    for (fd, end, child_reads) in parent_ends {
        let data = if child_reads {
            StreamData::PipeWrite(std::fs::File::from(end))
        } else {
            StreamData::PipeRead(std::fs::File::from(end))
        };
        let z = make_resource(
            vm,
            ResourceKind::Stream(Stream {
                data,
                path: ZStr::empty(),
                mode: ZStr::from(if child_reads { "w" } else { "r" }),
                readable: !child_reads,
                writable: child_reads,
                eof: false,
                position: 0,
                stream_type: "STDIO",
                wrapper_type: None,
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
        if let Zval::Resource(r) = &z {
            pipe_res.push(r.clone());
        }
        pipe_ends.push((fd, z));
    }
    // socketpair parent ends and pty masters: mode "r+" (proc_open.c:1506)
    for (fd, end) in duplex {
        let z = make_resource(
            vm,
            ResourceKind::Stream(Stream {
                data: StreamData::Duplex(std::fs::File::from(end)),
                path: ZStr::empty(),
                mode: ZStr::from("r+"),
                readable: true,
                writable: true,
                eof: false,
                position: 0,
                stream_type: "STDIO",
                wrapper_type: None,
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
        if let Zval::Resource(r) = &z {
            pipe_res.push(r.clone());
        }
        pipe_ends.push((fd, z));
    }
    // the original pty ends are dropped here, like proc_open.c:1573 closes
    // pty_master_fd/pty_slave_fd after the per-descriptor dups are taken
    drop(pty);

    // $pipes is by-ref; fresh arrays replace non-arrays like exec's $output
    if let Some(Zval::Ref(r)) = args.get(2).as_deref() {
        let mut pipes = ZArray::new();
        for (fd, z) in pipe_ends {
            pipes.set(Key::Int(fd as i64), z);
        }
        r.set(Zval::Arr(ArrayHandle::new(pipes)));
    }

    make_resource(
        vm,
        ResourceKind::Process(ProcessData {
            child,
            command,
            pipes: pipe_res,
            cached: false,
            running: true,
            signaled: false,
            stopped: false,
            exitcode: -1,
            termsig: -1,
            stopsig: -1,
        }),
    )
}

/// `NAME=value` entries in PHP array order. The pointer words are addresses
/// into `_owned`; the vec is not mutated after it is built, so sharing the
/// closure across the fork is sound. `Command::pre_exec` requires Sync, and
/// a `Vec<*const c_char>` is not.
struct OrderedEnv {
    _owned: Vec<std::ffi::CString>,
    ptrs: Vec<usize>,
}

unsafe impl Send for OrderedEnv {}
unsafe impl Sync for OrderedEnv {}

/// One `$descriptorspec` entry, resolved to a raw fd (proc_open.c:515).
enum ProcDesc {
    /// the child's pipe end; bool: true if the child reads it
    Pipe(OwnedFd, bool),
    /// raw fd for the child's end (file/redirect)
    Raw(OwnedFd),
}

/// The raw childend fd of an entry.
fn raw_fd(d: &ProcDesc) -> Option<libc::c_int> {
    match d {
        ProcDesc::Pipe(f, _) => Some(f.as_raw_fd()),
        ProcDesc::Raw(f) => Some(f.as_raw_fd()),
    }
}

/// proc_open.c:990 dup_proc_descriptor: dup `from` or warn.
fn dup_fd(vm: &mut Vm, from: libc::c_int, nindex: usize) -> Option<std::os::unix::io::OwnedFd> {
    let fd = unsafe { libc::dup(from) };
    if fd < 0 {
        vm.warn(format!(
            "Failed to dup() for descriptor {nindex}: {}",
            std::io::Error::last_os_error()
        ));
        return None;
    }
    // proc_open.c:897 make_descriptor_cloexec
    unsafe {
        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
    }
    Some(unsafe { std::os::unix::io::OwnedFd::from_raw_fd(fd) })
}

/// proc_open.c:963 set_proc_descriptor_to_socket. (parent end, child end)
fn make_socketpair(vm: &mut Vm) -> Option<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) } != 0 {
        vm.warn(format!(
            "proc_open(): Unable to create socket pair: {}",
            std::io::Error::last_os_error()
        ));
        return None;
    }
    // only the parent end is cloexec (proc_open.c:975)
    unsafe { libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC) };
    let [parent, child] = fds;
    Some(unsafe { (OwnedFd::from_raw_fd(parent), OwnedFd::from_raw_fd(child)) })
}

// proc_open.c:75 openpty: macOS exports it from libSystem, so a plain extern
// resolves it. NULL termios/winsize gives the defaults (ECHO and ONLCR on),
// which is what php-src relies on ("hi" comes back as "hi\r\n").
unsafe extern "C" {
    fn openpty(
        amaster: *mut libc::c_int,
        aslave: *mut libc::c_int,
        name: *mut libc::c_char,
        termp: *const libc::c_void,
        winp: *const libc::c_void,
    ) -> libc::c_int;
}

/// proc_open.c:861 set_proc_descriptor_to_pty. (master, slave)
fn open_pty(vm: &mut Vm) -> Option<(OwnedFd, OwnedFd)> {
    let mut master = 0 as libc::c_int;
    let mut slave = 0 as libc::c_int;
    if unsafe {
        openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
        )
    } != 0
    {
        vm.warn(format!(
            "proc_open(): Could not open PTY (pseudoterminal): {}",
            std::io::Error::last_os_error()
        ));
        return None;
    }
    Some(unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) })
}

/// proc_open.c:900 set_proc_descriptor_to_pipe.
fn make_pipe(vm: &mut Vm) -> Option<(std::os::unix::io::OwnedFd, std::os::unix::io::OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        vm.warn(format!(
            "Unable to create pipe: {}",
            std::io::Error::last_os_error()
        ));
        return None;
    }
    for fd in fds {
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    let [r, w] = fds;
    Some(unsafe {
        use std::os::unix::io::OwnedFd;
        (OwnedFd::from_raw_fd(r), OwnedFd::from_raw_fd(w))
    })
}

fn proc_get_status(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(r) = process_arg(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let mut kind = r.kind.borrow_mut();
    let ResourceKind::Process(p) = &mut *kind else {
        unreachable!()
    };
    if !p.cached {
        // waitpid(WNOHANG|WUNTRACED): non-blocking reap, cache when exited
        use std::os::unix::process::ExitStatusExt;
        if let Ok(Some(st)) = p.child.try_wait() {
            let raw = st.into_raw() as libc::c_int;
            if libc::WIFEXITED(raw) {
                p.running = false;
                p.exitcode = libc::WEXITSTATUS(raw) as i64;
            }
            if libc::WIFSIGNALED(raw) {
                p.running = false;
                p.signaled = true;
                p.termsig = libc::WTERMSIG(raw) as i64;
                p.exitcode = -1;
            }
            if libc::WIFSTOPPED(raw) {
                p.stopped = true;
                p.stopsig = libc::WSTOPSIG(raw) as i64;
            }
            p.cached = libc::WIFEXITED(raw) as libc::c_int == 1;
        }
    }
    let mut a = ZArray::new();
    a.set(
        Key::from("command"),
        Zval::Str(ZStr::new(p.command.clone())),
    );
    a.set(Key::from("pid"), Zval::Long(p.child.id() as i64));
    a.set(Key::from("cached"), Zval::Bool(p.cached));
    a.set(Key::from("running"), Zval::Bool(p.running));
    a.set(Key::from("signaled"), Zval::Bool(p.signaled));
    a.set(Key::from("stopped"), Zval::Bool(p.stopped));
    a.set(Key::from("exitcode"), Zval::Long(p.exitcode));
    a.set(
        Key::from("termsig"),
        Zval::Long(if p.signaled { p.termsig } else { 0 }),
    );
    a.set(
        Key::from("stopsig"),
        Zval::Long(if p.stopped { p.stopsig } else { 0 }),
    );
    Zval::arr(a)
}

fn proc_terminate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(r) = process_arg(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let sig = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        15
    };
    let kind = r.kind.borrow_mut();
    let ResourceKind::Process(p) = &*kind else {
        unreachable!()
    };
    let pid = p.child.id() as libc::pid_t;
    drop(kind);
    Zval::Bool(unsafe { libc::kill(pid, sig as libc::c_int) == 0 })
}

fn proc_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(r) = process_arg(vm, &arg(args, 0)) else {
        return Zval::Long(-1);
    };
    let pipe_busy = match &*r.kind.borrow() {
        ResourceKind::Process(p) => p.pipes.iter().any(|pipe| {
            !pipe.is_closed() && (pipe.no_fclose.get() || pipe.kind.try_borrow().is_err())
        }),
        _ => return Zval::Long(-1),
    };
    if pipe_busy {
        vm.warn(
            "proc_close(): Cannot close the process, as one of its pipes must not be manually closed",
        );
        return Zval::Long(-1);
    }
    let prev = std::mem::replace(&mut *r.kind.borrow_mut(), ResourceKind::Closed);
    let ResourceKind::Process(p) = prev else {
        return Zval::Long(-1);
    };
    close_process(vm, p)
}

pub(crate) fn close_process(vm: &mut Vm, mut p: crate::resource::ProcessData) -> Zval {
    // close our child-side pipe ends to avoid deadlock, then reap
    drop(p.child.stdin.take());
    drop(p.child.stdout.take());
    drop(p.child.stderr.take());
    let mut kept_pipe = false;
    for r in std::mem::take(&mut p.pipes) {
        if !r.is_closed() {
            if r.no_fclose.get() || r.kind.try_borrow().is_err() {
                kept_pipe = true;
            } else {
                crate::builtins::streams::close_stream(vm, &r, false);
            }
        }
    }
    if kept_pipe {
        return Zval::Long(-1);
    }
    // proc_open.c waitpid_cached stores the status only for a clean exit.
    // A signaled status seen by proc_get_status is not cached, so the waitpid
    // here gets ECHILD and pclose_ret is -1.
    if p.cached {
        return Zval::Long(p.exitcode);
    }
    if p.signaled {
        return Zval::Long(-1);
    }
    match p.child.wait() {
        Ok(st) => {
            use std::os::unix::process::ExitStatusExt;
            let raw = st.into_raw() as libc::c_int;
            // proc_open.c:329: WIFEXITED collapses to the exit code, anything
            // else (a signal) is the raw wait status
            if libc::WIFEXITED(raw) {
                Zval::Long(libc::WEXITSTATUS(raw) as i64)
            } else {
                Zval::Long(raw as i64)
            }
        }
        Err(_) => Zval::Long(-1),
    }
}

// ---- popen / pclose (file.c:774) ------------------------------------------------------------

fn popen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let command = vm.zval_to_bytes_silent(&arg(args, 0));
    let mode = vm.zval_to_bytes_silent(&arg(args, 1));
    if command.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    // file.c:786: the C library gets the mode with its first 'b' removed
    let mut posix = mode.clone();
    if let Some(i) = posix.iter().position(|&b| b == b'b') {
        posix.remove(i);
    }
    // file.c:800: anything else is rejected before popen() is reached
    let p = posix.as_slice();
    if p.len() > 2
        || (p.len() == 1 && p[0] != b'r' && p[0] != b'w')
        || (p.len() == 2 && p != b"rb" && p != b"wb")
    {
        vm.arg_value_error(2, "must be one of \"r\", \"rb\", \"w\", or \"wb\"");
        return Zval::Bool(false);
    }
    let cmd = std::ffi::CString::new(command.clone()).unwrap();
    let cmode = std::ffi::CString::new(posix.clone()).unwrap();
    let warned = |vm: &mut Vm, error: std::io::Error| {
        vm.warn(format!(
            "popen({},{}): {}",
            String::from_utf8_lossy(&command),
            String::from_utf8_lossy(&posix),
            super::streams::os_error_text(error.raw_os_error().unwrap_or(0))
        ));
        Zval::Bool(false)
    };
    // libc popen() rejects modes it does not know ("rb" on macOS, "").
    let fp = match PopenFp::open(&cmd, &cmode) {
        Ok(fp) => fp,
        Err(error) => return warned(vm, error),
    };
    // The stream uses its own descriptor. The retained FILE closes and reaps
    // the process when the stream is closed.
    let file = match fp.duplicate_file() {
        Ok(file) => file,
        Err(error) => return warned(vm, error),
    };
    make_resource(
        vm,
        ResourceKind::Stream(Stream {
            data: StreamData::Popen { file, fp },
            path: ZStr::empty(),
            // php_stream_fopen_from_pipe(fp, mode) keeps the caller's mode
            mode: ZStr::new(mode.clone()),
            readable: mode.contains(&b'r'),
            writable: mode.contains(&b'w'),
            eof: false,
            position: 0,
            stream_type: "STDIO",
            wrapper_type: None,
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
    )
}

fn pclose(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    // A filter callback still borrows the stream. Reject closing before
    // fetching it, as fclose does, rather than panicking or freeing it in use.
    if let Zval::Resource(r) = &v
        && r.no_fclose.get()
    {
        vm.warn("pclose(): cannot close the provided stream, as it must not be manually closed");
        return Zval::Long(-1);
    }
    // PHP_Z_PARAM_STREAM: non-resources, closed resources and process
    // resources all fail with the same TypeError.
    if stream_of(vm, &v).is_none() {
        return Zval::Long(-1);
    }
    let Zval::Resource(r) = &v else {
        unreachable!()
    };
    super::streams::flush_stream_on_close(vm, r, false);
    let prev = std::mem::replace(&mut *r.kind.borrow_mut(), ResourceKind::Closed);
    let ResourceKind::Stream(s) = prev else {
        return Zval::Long(0);
    };
    // close our pipe end first so the child sees EOF, then reap it
    match s.data {
        StreamData::Popen { file, mut fp } => {
            drop(file);
            Zval::Long(fp.close())
        }
        // a plain stream's fclose() result is 0 (FG(pclose_ret))
        _ => Zval::Long(0),
    }
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", "exec" => php_exec(
        php_param!(command: string),
        php_param!(&output: none = php_default!(null)),
        php_param!(&result_code: none = php_default!(null))
    ) -> (false|string)),
    php_function!("standard", "system" => php_system(
        php_param!(command: string),
        php_param!(&result_code: none = php_default!(null))
    ) -> (false|string)),
    php_function!("standard", "passthru" => php_passthru(
        php_param!(command: string),
        php_param!(&result_code: none = php_default!(null))
    ) -> (null|false)),
    php_function!("standard", "shell_exec" => php_shell_exec(php_param!(command: string)) -> (null|false|string)),
    php_function!("standard", "escapeshellarg" => php_escapeshellarg(php_param!(arg: string)) -> string),
    php_function!("standard", "escapeshellcmd" => php_escapeshellcmd(php_param!(command: string)) -> string),
    php_function!("standard", "proc_nice" => php_proc_nice(php_param!(priority: int)) -> bool),
    php_function!("standard", proc_open(
        php_param!(command: (string|array)),
        php_param!(descriptor_spec: array),
        php_param!(&pipes: none),
        php_param!(cwd: (null|string) = php_default!(null)),
        php_param!(env_vars: (null|array) = php_default!(null)),
        php_param!(options: (null|array) = php_default!(null))
    ) -> none),
    php_function!("standard", proc_get_status(php_param!(process: none)) -> array),
    php_function!("standard", proc_terminate(
        php_param!(process: none),
        php_param!(signal: int = php_default!(15))
    ) -> bool),
    php_function!("standard", proc_close(php_param!(process: none)) -> int),
    php_function!("standard", popen(php_param!(command: string), php_param!(mode: string)) -> none),
    php_function!("standard", pclose(php_param!(handle: none)) -> int),
];
