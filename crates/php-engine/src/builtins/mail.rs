//! ext/standard/mail.c: `mail()` through `sendmail_path`.

use crate::args::Arguments as CallArgs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;

use super::{arg, has_arg};
use crate::array::Key;
use crate::vm::Vm;
use crate::zval::Zval;

/// The C error messages take the key as a `%s`, so a NUL ends it.
fn shown_name(key: &[u8]) -> String {
    let end = key.iter().position(|&c| c == 0).unwrap_or(key.len());
    String::from_utf8_lossy(&key[..end]).into_owned()
}

/// `php_mail_build_headers_check_field_name`: printable ASCII, no colon.
fn field_name_ok(key: &[u8]) -> bool {
    key.iter().all(|&c| (33..=126).contains(&c) && c != b':')
}

#[derive(PartialEq)]
enum FieldValueError {
    None,
    LfOnly,
    CrOnly,
    CrLf,
    Null,
}

/// `php_mail_build_headers_check_field_value`: CRLF/LF are allowed only when
/// they fold (followed by SP/HTAB).
fn field_value_check(v: &[u8]) -> FieldValueError {
    let mut i = 0;
    while i < v.len() {
        if v[i] == b'\r' {
            if v.get(i + 1) != Some(&b'\n') {
                return FieldValueError::CrOnly;
            }
            if v.len() - i >= 3 && matches!(v[i + 2], b' ' | b'\t') {
                i += 3;
                continue;
            }
            return FieldValueError::CrLf;
        }
        if v[i] == b'\n' {
            if v.len() - i >= 2 && matches!(v[i + 1], b' ' | b'\t') {
                i += 2;
                continue;
            }
            return FieldValueError::LfOnly;
        }
        if v[i] == 0 {
            return FieldValueError::Null;
        }
        i += 1;
    }
    FieldValueError::None
}

/// `php_mail_build_headers_elem`: one `Key: value` line.
fn build_elem(out: &mut Vec<u8>, vm: &mut Vm, key: &[u8], val: &Zval) {
    match val {
        Zval::Str(v) => {
            if !field_name_ok(key) {
                vm.value_error(format!(
                    "Header name \"{}\" contains invalid characters",
                    shown_name(key)
                ));
                return;
            }
            let msg = match field_value_check(v.as_bytes()) {
                FieldValueError::None => None,
                FieldValueError::LfOnly => Some(format!(
                    "Header \"{}\" contains LF character that is not allowed in the header",
                    shown_name(key)
                )),
                FieldValueError::CrOnly => Some(format!(
                    "Header \"{}\" contains CR character that is not allowed in the header",
                    shown_name(key)
                )),
                FieldValueError::CrLf => Some(format!(
                    "Header \"{}\" contains CRLF characters that are used as a line separator and \
                     are not allowed in the header",
                    shown_name(key)
                )),
                FieldValueError::Null => Some(format!(
                    "Header \"{}\" contains NULL character that is not allowed in the header",
                    shown_name(key)
                )),
            };
            if let Some(m) = msg {
                vm.value_error(m);
                return;
            }
            out.extend_from_slice(key);
            out.extend_from_slice(b": ");
            out.extend_from_slice(v.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        Zval::Arr(a) => build_elems(out, vm, key, a),
        other => vm.type_error(format!(
            "Header \"{}\" must be of type array|string, {} given",
            shown_name(key),
            other.value_name()
        )),
    }
}

/// `php_mail_build_headers_elems`: an array of values repeats the key.
fn build_elems(out: &mut Vec<u8>, vm: &mut Vm, key: &[u8], a: &crate::array::ZArray) {
    for (k, v) in a.iter() {
        if let Key::Str(s) = &*k {
            vm.type_error(format!(
                "Header \"{}\" must only contain numeric keys, \"{}\" found",
                shown_name(key),
                s.to_string_lossy()
            ));
            return;
        }
        let v = v.deref();
        if !matches!(v, Zval::Str(_)) {
            vm.type_error(format!(
                "Header \"{}\" must only contain values of type string, {} found",
                shown_name(key),
                v.value_name()
            ));
            return;
        }
        build_elem(out, vm, key, &v);
        if vm.exception.is_some() {
            return;
        }
    }
}

/// `PHP_MAIL_BUILD_HEADER_CHECK`: an array is refused for these headers.
fn build_checked(out: &mut Vec<u8>, vm: &mut Vm, key: &[u8], val: &Zval, target: &str) {
    match val {
        Zval::Str(_) => build_elem(out, vm, key, val),
        Zval::Arr(a) => {
            if key.eq_ignore_ascii_case(target.as_bytes()) {
                vm.type_error(format!(
                    "Header \"{target}\" must be of type string, array given"
                ));
                return;
            }
            build_elems(out, vm, key, a);
        }
        other => vm.type_error(format!(
            "Header \"{}\" must be of type array|string, {} given",
            shown_name(key),
            other.value_name()
        )),
    }
}

/// `php_mail_build_headers` (mail.c:228). Returns None when it threw.
pub(crate) fn build_headers(vm: &mut Vm, headers: &crate::array::ZArray) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for (k, v) in headers.iter() {
        let Key::Str(key) = &*k else {
            let Key::Int(i) = &*k else { unreachable!() };
            vm.type_error(format!("Header name cannot be numeric, {i} given"));
            return None;
        };
        let v = v.deref();
        let lc = key.to_ascii_lowercase();
        match lc.as_bytes() {
            b"orig-date" | b"from" | b"sender" | b"reply-to" | b"cc" | b"bcc" | b"message-id"
            | b"references" | b"in-reply-to" => {
                let t = String::from_utf8_lossy(&lc).into_owned();
                build_checked(&mut out, vm, key.as_bytes(), &v, &t);
            }
            b"to" => {
                vm.value_error("The additional headers cannot contain the \"To\" header");
            }
            b"subject" => {
                vm.value_error("The additional headers cannot contain the \"Subject\" header");
            }
            _ => match &v {
                Zval::Str(_) => build_elem(&mut out, vm, key.as_bytes(), &v),
                Zval::Arr(a) => build_elems(&mut out, vm, key.as_bytes(), a),
                other => vm.type_error(format!(
                    "Header \"{}\" must be of type array|string, {} given",
                    shown_name(key.as_bytes()),
                    other.value_name()
                )),
            },
        }
        if vm.exception.is_some() {
            return None;
        }
    }
    // "Remove the last \r\n": the block keeps no final separator, the caller
    // adds one before the blank line
    if out.ends_with(b"\r\n") {
        out.truncate(out.len() - 2);
    }
    Some(out)
}

/// `php_trim(s, NULL, 0, 2)`: trailing " \t\n\r\v\0".
pub(crate) fn rtrim_ws(s: &[u8]) -> Vec<u8> {
    let mut e = s.len();
    while e > 0 && matches!(s[e - 1], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0) {
        e -= 1;
    }
    s[..e].to_vec()
}

/// `SKIP_LONG_HEADER_SEP` + the control-character replacement mail() applies
/// to To/Subject: CRLF or LF followed by whitespace stays, the rest becomes a
/// space; trailing whitespace is dropped first.
fn scrub_header(s: &[u8]) -> Vec<u8> {
    let mut v = rtrim_ws(s);
    let mut i = 0;
    while i < v.len() {
        let c = v[i];
        if c < 0x20 || c == 0x7f {
            if c == b'\r'
                && v.get(i + 1) == Some(&b'\n')
                && matches!(v.get(i + 2), Some(b' ' | b'\t'))
            {
                i += 2;
                while matches!(v.get(i + 1), Some(b' ' | b'\t')) {
                    i += 1;
                }
                i += 1;
                continue;
            }
            v[i] = b' ';
        }
        i += 1;
    }
    v
}

fn ini_str(vm: &Vm, name: &str) -> Option<Vec<u8>> {
    match vm.ini.get(name.as_bytes()) {
        Some(v) => Some(v.as_bytes().to_vec()),
        None => {
            crate::builtins::errfuncs::ini_default(name.as_bytes()).map(|d| d.as_bytes().to_vec())
        }
    }
}

/// `php_mail_detect_multiple_crlf`.
fn multiple_crlf(hdr: &[u8]) -> bool {
    if hdr.is_empty() {
        return false;
    }
    if !(33..=126).contains(&hdr[0]) || hdr[0] == b':' {
        return true;
    }
    let mut i = 0;
    while i < hdr.len() {
        let c = hdr[i];
        if c == b'\r' {
            match hdr.get(i + 1) {
                None | Some(b'\r') => return true,
                Some(b'\n') => match hdr.get(i + 2) {
                    None | Some(b'\n') | Some(b'\r') => return true,
                    _ => i += 2,
                },
                _ => i += 2,
            }
        } else if c == b'\n' {
            match hdr.get(i + 1) {
                None | Some(b'\r') | Some(b'\n') => return true,
                _ => i += 2,
            }
        } else {
            i += 1;
        }
    }
    false
}

/// Run the sendmail command through `popen(cmd, "w")`: write `body` to its
/// stdin, wait, and report the wait status like `pclose`.
fn run_sendmail(cmd: &[u8], body: &[u8]) -> Option<(i64, libc::c_int)> {
    use std::process::Stdio;
    let mut c = std::process::Command::new("/bin/sh");
    c.arg0("sh");
    c.arg("-c").arg(std::ffi::OsStr::from_bytes(cmd));
    c.stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let mut child = c.spawn().ok()?;
    if let Some(mut pipe) = child.stdin.take() {
        let _ = pipe.write_all(body);
    }
    let st = child.wait().ok()?;
    use std::os::unix::process::ExitStatusExt;
    Some((st.code().map(i64::from).unwrap_or(0), st.into_raw()))
}

pub(crate) fn mail_call(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if has_arg(a, 4) {
        let p = vm.zval_to_bytes_silent(&arg(a, 4));
        if p.contains(&0) {
            vm.value_error(
                "mail(): Argument #5 ($additional_params) must not contain any null bytes",
            );
            return Zval::Null;
        }
    }
    // Z_PARAM_PATH/Z_PARAM_PATH_STR on #1..#3 reject NULs in order
    let raw = [
        vm.zval_to_bytes_silent(&arg(a, 0)),
        vm.zval_to_bytes_silent(&arg(a, 1)),
        vm.zval_to_bytes_silent(&arg(a, 2)),
    ];
    let names = ["to", "subject", "message"];
    for (i, b) in raw.iter().enumerate() {
        if b.contains(&0) {
            let m = format!(
                "mail(): Argument #{} (${}) must not contain any null bytes",
                i + 1,
                names[i]
            );
            vm.value_error(m);
            return Zval::Null;
        }
    }
    let [to, subject, message] = raw;

    let headers = if has_arg(a, 3) {
        match arg(a, 3) {
            Zval::Arr(h) => match build_headers(vm, &h) {
                Some(s) => Some(s),
                None => return Zval::Null,
            },
            Zval::Str(s) => {
                if s.as_bytes().contains(&0) {
                    vm.arg_value_error(4, "must not contain any null bytes");
                    return Zval::Null;
                }
                Some(rtrim_ws(s.as_bytes()))
            }
            _ => None,
        }
    } else {
        None
    };

    let to = scrub_header(&to);
    let subject = scrub_header(&subject);

    let mut extra_cmd = if has_arg(a, 4) {
        Some(vm.zval_to_bytes_silent(&arg(a, 4)))
    } else {
        None
    };
    // php_escape_shell_cmd
    let escape = |vm: &mut Vm, s: &[u8]| -> Vec<u8> {
        let mut a = CallArgs::from([Zval::from(s)]);
        let r = super::exec::php_escapeshellcmd(vm, &mut a);
        vm.zval_to_bytes_silent(&r)
    };
    // OnUpdateStr stores NULL for an empty value, so only a set directive wins
    if let Some(f) = ini_str(vm, "mail.force_extra_parameters").filter(|f| !f.is_empty()) {
        extra_cmd = Some(escape(vm, &f));
    } else if let Some(e) = extra_cmd {
        extra_cmd = Some(escape(vm, &e));
    }

    // mail.log
    if let Some(log) = ini_str(vm, "mail.log").filter(|l| !l.is_empty()) {
        let (file, line) = vm.executed_location();
        let mut logline = format!(
            "mail() on [{}:{}]: To: {} -- Headers: {} -- Subject: {}",
            file.to_string_lossy(),
            line,
            String::from_utf8_lossy(&to),
            headers
                .as_deref()
                .map(|h| String::from_utf8_lossy(h).into_owned())
                .unwrap_or_default(),
            String::from_utf8_lossy(&subject)
        );
        if headers.is_some() {
            logline = logline.replace(['\r', '\n'], " ");
        }
        if log == b"syslog" {
            // php_syslog through the syslog.ident ini
            crate::builtins::netfuncs::syslog_log_notice(vm, &logline);
        } else {
            let ts = crate::builtins::datetime::now_secs();
            let date = crate::builtins::datetime::format_local(
                b"d-M-Y H:i:s e",
                ts,
                &vm.ext.date_timezone,
            );
            let mut entry = format!("[{}] {logline}", String::from_utf8_lossy(&date)).into_bytes();
            entry.push(b'\n');
            // php_stream_open_wrapper(REPORT_ERRORS): an unwritable log file
            // warns through the stream layer, and a handler may throw
            if let Some(mut stream) =
                crate::builtins::streams::open_write(vm, &log, b"a", "mail", &None)
            {
                stream.write(&entry, vm);
            }
        }
    }
    if vm.exception.is_some() {
        return Zval::Bool(false);
    }

    let sep: &[u8] = match ini_str(vm, "mail.cr_lf_mode").as_deref() {
        Some(b"lf") | Some(b"mixed") => b"\n",
        Some(b"os") => b"\n",
        Some(b"crlf") | Some(_) | None => {
            if vm.ini_on(b"mail.mixed_lf_and_crlf") {
                b"\n"
            } else {
                b"\r\n"
            }
        }
    };

    let mut hdr = headers.clone();
    if vm.ini_on(b"mail.add_x_header") {
        let (file, _) = vm.executed_location();
        let base = crate::builtins::fs::php_basename(file.as_bytes(), b"");
        let uid = unsafe { libc::getuid() };
        let mut x = format!(
            "X-PHP-Originating-Script: {uid}:{}",
            String::from_utf8_lossy(&base)
        )
        .into_bytes();
        if let Some(h) = &headers
            && !h.is_empty()
        {
            x.extend_from_slice(sep);
            x.extend_from_slice(h);
        }
        hdr = Some(x);
    }

    if let Some(h) = &hdr
        && multiple_crlf(h)
    {
        vm.warn("mail(): Multiple or malformed newlines found in additional_header");
        return Zval::Bool(false);
    }

    let Some(path) = ini_str(vm, "sendmail_path") else {
        return Zval::Bool(false);
    };
    let mut cmd = path.clone();
    if let Some(e) = &extra_cmd {
        cmd.push(b' ');
        cmd.extend_from_slice(e);
    }

    let mut body = Vec::new();
    body.extend_from_slice(b"To: ");
    body.extend_from_slice(&to);
    body.extend_from_slice(sep);
    body.extend_from_slice(b"Subject: ");
    body.extend_from_slice(&subject);
    body.extend_from_slice(sep);
    // php_mail passes NULL for an empty header block (mail.c:453)
    if let Some(h) = hdr.as_ref().filter(|h| !h.is_empty()) {
        body.extend_from_slice(h);
        body.extend_from_slice(sep);
    }
    body.extend_from_slice(sep);
    if ini_str(vm, "mail.cr_lf_mode").as_deref() == Some(b"lf") {
        // CRLF within the message becomes LF
        let mut i = 0;
        while i < message.len() {
            if message[i] == b'\r' && message.get(i + 1) == Some(&b'\n') {
                body.push(b'\n');
                i += 2;
            } else {
                body.push(message[i]);
                i += 1;
            }
        }
    } else {
        body.extend_from_slice(&message);
    }
    body.extend_from_slice(sep);

    let Some((ret, wstatus)) = run_sendmail(&cmd, &body) else {
        vm.warn(format!(
            "mail(): Could not execute mail delivery program '{}'",
            String::from_utf8_lossy(&path)
        ));
        return Zval::Bool(false);
    };
    let signaled = libc::WIFSIGNALED(wstatus);
    if wstatus == -1 {
        vm.warn("mail(): Sendmail pclose failed");
        return Zval::Bool(false);
    } else if signaled {
        let sig = libc::WTERMSIG(wstatus);
        let desc = unsafe { std::ffi::CStr::from_ptr(libc::strsignal(sig)) }
            .to_string_lossy()
            .into_owned();
        vm.warn(format!("mail(): Sendmail killed by signal {sig} ({desc})"));
        return Zval::Bool(false);
    }
    // EX_TEMPFAIL counts as success (mail.c:669)
    if ret != 0 && ret != 75 {
        vm.warn(format!(
            "mail(): Sendmail exited with non-zero exit code {ret}"
        ));
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", "mail" => mail_call(
        php_param!(to: string),
        php_param!(subject: string),
        php_param!(message: string),
        php_param!(additional_headers: (string|array) = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(additional_params: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> bool),
];
