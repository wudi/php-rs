//! ext/standard exec.c: program execution functions.

use std::rc::Rc;

use super::arg;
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

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("exec", php_exec),
    ("system", php_system),
    ("passthru", php_passthru),
    ("shell_exec", php_shell_exec),
    ("escapeshellarg", php_escapeshellarg),
    ("escapeshellcmd", php_escapeshellcmd),
    ("proc_nice", php_proc_nice),
];
