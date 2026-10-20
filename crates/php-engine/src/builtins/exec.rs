//! ext/standard exec.c: program execution functions.

use std::rc::Rc;

use super::{arg, has_arg};
use crate::array::ZArray;
use crate::func::BuiltinFn;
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
    fn __error() -> *mut libc::c_int;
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
fn run_shell(cmd: &[u8]) -> Option<(i64, Vec<u8>)> {
    use std::io::Read;

    let mut c = std::process::Command::new("/bin/sh");
    c.arg("-c").arg(std::ffi::OsStr::from_bytes(cmd));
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

fn cmd_bytes(vm: &mut Vm, a: &mut [Zval], fname: &str) -> Option<Vec<u8>> {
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

fn set_code(args: &[Zval], i: usize, code: i64) {
    if let Some(v) = args.get(i) {
        if matches!(v, Zval::Ref(_)) {
            set_ref(v, Zval::Long(code));
        }
    }
}

fn set_ref(v: &Zval, val: Zval) {
    if let Zval::Ref(r) = v {
        r.set(val);
    }
}

/// exec/system/passthru share php_exec_ex (exec.c:120). mode: 0 exec,
/// 1 system, 3 passthru.
fn php_exec_ex(vm: &mut Vm, args: &mut [Zval], mode: u8, fname: &str) -> Zval {
    let Some(cmd) = cmd_bytes(vm, args, fname) else {
        return Zval::Bool(false);
    };
    // exec's $output: present non-array -> replaced with a fresh array
    // (zend_try_array_init); present array -> appended to.
    if let Some(Zval::Ref(r)) = args.get(1) {
        if !matches!(&*r.borrow(), Zval::Arr(_)) {
            r.set(Zval::Arr(Rc::new(ZArray::new())));
        }
    }
    let Some((status, out)) = run_shell(&cmd) else {
        vm.warn(format!(
            "{fname}(): Unable to fork [{}]",
            String::from_utf8_lossy(&cmd)
        ));
        if let Some(Zval::Ref(r)) = args.get(1) {
            if !matches!(&*r.borrow(), Zval::Arr(_)) {
                r.set(Zval::Arr(Rc::new(ZArray::new())));
            }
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
            if let Some(Zval::Ref(r)) = args.get(1) {
                if let Zval::Arr(a) = &mut *r.borrow_mut() {
                    let a = Rc::make_mut(a);
                    for l in &lines {
                        a.push(Zval::Str(ZStr::new(strip_trailing_ws(l).to_vec())));
                    }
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

fn php_exec(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    php_exec_ex(vm, args, 0, "exec")
}
fn php_system(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    php_exec_ex(vm, args, 1, "system")
}
fn php_passthru(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    php_exec_ex(vm, args, 3, "passthru")
}

fn php_shell_exec(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(cmd) = cmd_bytes(vm, args, "shell_exec") else {
        return Zval::Bool(false);
    };
    let Some((_, out)) = run_shell(&cmd) else {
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

fn php_escapeshellarg(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let b = vm.zval_to_bytes_silent(&arg(args, 0));
    if b.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    escape_shell_arg(vm, &b)
}

fn php_escapeshellcmd(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn php_proc_nice(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let pri = crate::vm::ops::to_long(&arg(args, 0)) as libc::c_int;
    unsafe {
        *__error() = 0;
        let r = libc::nice(pri);
        if r == -1 && *__error() != 0 {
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
use crate::resource::{ProcessData, Resource, ResourceKind, Stream, StreamData, make_resource};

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

fn proc_open(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
    if let Zval::Str(_) = arg(args, 0) {
        if command.contains(&0) {
            // "must not contain any null bytes" never fires: ZPP rejects the
            // NUL byte in strings before the function body runs.
        }
    }

    // descspec: fd => ["pipe", "r"|"w"] | ["file", path, mode]
    let Some(desc) = arg(args, 1).as_arr().cloned() else {
        vm.arg_type_error(1, "must be of type array, null given");
        return Zval::Bool(false);
    };
    let mut specs: Vec<(usize, ProcDesc)> = Vec::new();
    for (k, v) in desc.iter() {
        let Key::Int(fd) = k else {
            vm.arg_value_error(2, "must be an integer indexed array");
            return Zval::Bool(false);
        };
        let v = v.deref();
        let Some(a) = v.as_arr().cloned() else {
            vm.arg_value_error(2, "must only contain arrays and streams");
            return Zval::Bool(false);
        };
        let t = vm.zval_to_bytes_silent(&a.get_int(0).cloned().unwrap_or(Zval::Null));
        let d = match t.as_slice() {
            b"pipe" => {
                let mode = vm.zval_to_bytes_silent(&a.get_int(1).cloned().unwrap_or(Zval::Null));
                // proc_open.c:546 mode not starting with 'w' means child reads
                let child_reads = !mode.starts_with(b"w");
                ProcDesc::Pipe(child_reads)
            }
            b"file" => {
                let path = vm.zval_to_bytes_silent(&a.get_int(1).cloned().unwrap_or(Zval::Null));
                let mode = vm.zval_to_bytes_silent(&a.get_int(2).cloned().unwrap_or(Zval::Null));
                let (readable, writable, opts) = match crate::builtins::streams::parse_mode(&mode) {
                    Some(x) => x,
                    None => {
                        vm.warn(format!(
                            "proc_open({}): failed to open stream: `{mode}' is not a valid mode",
                            String::from_utf8_lossy(&path),
                            mode = String::from_utf8_lossy(&mode)
                        ));
                        return Zval::Bool(false);
                    }
                };
                let _ = (readable, writable);
                match opts.open(std::ffi::OsStr::from_bytes(&path)) {
                    Ok(f) => ProcDesc::File(f),
                    Err(e) => {
                        vm.warn(format!(
                            "proc_open({}): failed to open stream: {e}",
                            String::from_utf8_lossy(&path)
                        ));
                        return Zval::Bool(false);
                    }
                }
            }
            other => {
                vm.warn(format!(
                    "{} is not a valid descriptor spec/mode",
                    String::from_utf8_lossy(other)
                ));
                return Zval::Bool(false);
            }
        };
        specs.push(((*fd as i64) as usize, d));
    }

    let cwd = match arg(args, 3) {
        Zval::Null | Zval::Undef => None,
        v => Some(vm.zval_to_bytes_silent(&v)),
    };
    let env = match arg(args, 4) {
        Zval::Null | Zval::Undef => None,
        v => v.as_arr().cloned(),
    };

    let mut c = match &argv {
        // direct argv (first element is the program)
        Some(a) => std::process::Command::new(std::ffi::OsStr::from_bytes(&a[0])),
        None => {
            let mut c = std::process::Command::new("/bin/sh");
            c.arg("-c").arg(std::ffi::OsStr::from_bytes(&command));
            c
        }
    };
    if let Some(a) = &argv {
        for part in &a[1..] {
            c.arg(std::ffi::OsStr::from_bytes(part));
        }
    }
    for (fd, d) in &specs {
        match d {
            ProcDesc::Pipe(child_reads) => {
                if *child_reads {
                    c.stdin(std::process::Stdio::piped());
                } else {
                    let fdfds = *fd;
                    if fdfds == 1 {
                        c.stdout(std::process::Stdio::piped());
                    } else if fdfds == 2 {
                        c.stderr(std::process::Stdio::piped());
                    }
                }
            }
            ProcDesc::File(f) => {
                let inheritable = file_try_clone(f);
                if *fd == 0 {
                    c.stdin(inheritable);
                } else if *fd == 1 {
                    c.stdout(inheritable);
                } else if *fd == 2 {
                    c.stderr(inheritable);
                }
            }
        }
    }
    if let Some(cwd) = &cwd {
        c.current_dir(std::ffi::OsStr::from_bytes(cwd));
    }
    if let Some(env) = &env {
        // php_array_to_envp replaces the entire environment
        c.env_clear();
        for (k, v) in env.iter() {
            let key = match k {
                Key::Int(i) => i.to_string().into_bytes(),
                Key::Str(s) => s.to_vec(),
            };
            c.env(
                std::ffi::OsStr::from_bytes(&key),
                std::ffi::OsStr::from_bytes(&vm.zval_to_bytes_silent(&v.deref())),
            );
        }
    }

    let Ok(mut child) = c.spawn() else {
        vm.warn("posix_spawn() failed: No such file or directory");
        return Zval::Bool(false);
    };

    // take the parent pipe ends out of the Child; they live on as streams
    let mut pipe_ends: Vec<(usize, Zval)> = Vec::new();
    for (fd, d) in specs {
        let zval = match d {
            ProcDesc::Pipe(child_reads) => {
                let data = if child_reads {
                    child
                        .stdin
                        .take()
                        .map(|p| StreamData::PipeWrite(Box::new(p)))
                } else if fd == 1 {
                    child
                        .stdout
                        .take()
                        .map(|p| StreamData::PipeRead(Box::new(p)))
                } else if fd == 2 {
                    child
                        .stderr
                        .take()
                        .map(|p| StreamData::PipeRead(Box::new(p)))
                } else {
                    None
                };
                match data {
                    Some(data) => make_resource(
                        vm,
                        ResourceKind::Stream(Stream {
                            data,
                            path: ZStr::empty(),
                            mode: ZStr::from(if child_reads { "w" } else { "r" }),
                            readable: !child_reads,
                            writable: child_reads,
                            eof: false,
                        }),
                    ),
                    None => continue,
                }
            }
            ProcDesc::File(_) => continue,
        };
        pipe_ends.push((fd, zval));
    }

    // $pipes is by-ref; fresh arrays replace non-arrays like exec's $output
    if let Some(Zval::Ref(r)) = args.get(2) {
        let mut pipes = ZArray::new();
        for (fd, z) in pipe_ends {
            pipes.set(Key::Int(fd as i64), z);
        }
        r.set(Zval::Arr(Rc::new(pipes)));
    }

    make_resource(
        vm,
        ResourceKind::Process(ProcessData {
            child,
            command,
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

enum ProcDesc {
    /// true: the child reads (we hold the write end)
    Pipe(bool),
    File(std::fs::File),
}

fn file_try_clone(f: &std::fs::File) -> std::process::Stdio {
    match f.try_clone() {
        Ok(f) => f.into(),
        Err(_) => std::process::Stdio::null(),
    }
}

fn proc_get_status(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
        match p.child.try_wait() {
            Ok(Some(st)) => {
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
            _ => {}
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

fn proc_terminate(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn proc_close(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(r) = process_arg(vm, &arg(args, 0)) else {
        return Zval::Long(-1);
    };
    let prev = std::mem::replace(&mut *r.kind.borrow_mut(), ResourceKind::Closed);
    let ResourceKind::Process(mut p) = prev else {
        return Zval::Long(-1);
    };
    // close our child-side pipe ends to avoid deadlock, then reap
    drop(p.child.stdin.take());
    drop(p.child.stdout.take());
    drop(p.child.stderr.take());
    match p.child.wait() {
        Ok(st) => {
            use std::os::unix::process::ExitStatusExt;
            let raw = st.into_raw() as libc::c_int;
            if libc::WIFEXITED(raw) {
                Zval::Long(libc::WEXITSTATUS(raw) as i64)
            } else if libc::WIFSIGNALED(raw) {
                Zval::Long(-1)
            } else {
                Zval::Long(raw as i64)
            }
        }
        Err(_) => Zval::Long(-1),
    }
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("exec", php_exec),
    ("system", php_system),
    ("passthru", php_passthru),
    ("shell_exec", php_shell_exec),
    ("escapeshellarg", php_escapeshellarg),
    ("escapeshellcmd", php_escapeshellcmd),
    ("proc_nice", php_proc_nice),
    ("proc_open", proc_open),
    ("proc_get_status", proc_get_status),
    ("proc_terminate", proc_terminate),
    ("proc_close", proc_close),
];
