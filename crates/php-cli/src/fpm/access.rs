//! `access.format` expansion (`fpm_log.c`'s `fpm_log_write`).
//!
//! The format verbs are one character after `%`; unknown verbs are copied
//! through, and `%%` is a literal `%`. The time is `%d/%b/%Y:%H:%M:%S %z` in
//! local time.

use super::server::FpmRequest;

pub fn format(fmt: &str, req: &FpmRequest, code: i64, took: i64) -> String {
    let uri = req.param(b"REQUEST_URI").unwrap_or_default();
    let query_param = req.param(b"QUERY_STRING");
    let (script_from_uri, query_from_uri) = match uri.iter().position(|&c| c == b'?') {
        Some(i) => (&uri[..i], &uri[i + 1..]),
        None => (uri, &b""[..]),
    };
    // `%r` is `SG(request_info).request_uri` (SCRIPT_NAME), and `%q` is
    // QUERY_STRING alone. `%Q` is the `?` that joins them.
    let request_uri = req.param(b"SCRIPT_NAME").unwrap_or(script_from_uri);
    let query = query_param.unwrap_or(query_from_uri);
    let script = request_uri;
    let method = req.param(b"REQUEST_METHOD").unwrap_or_default();
    let remote = req.param(b"REMOTE_ADDR").unwrap_or_default();
    let user = req
        .param(b"REMOTE_USER")
        .or_else(|| req.param(b"HTTP_AUTH_USER"))
        .unwrap_or_default();
    let now = super::now();
    let mut out = String::new();
    let bytes = fmt.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            let c = fmt[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        i += 1;
        let Some(&v) = bytes.get(i) else {
            out.push('%');
            break;
        };
        i += 1;
        match v {
            b'%' => out.push('%'),
            b'a' => out.push_str(&String::from_utf8_lossy(remote)),
            b'A' => out.push_str(&String::from_utf8_lossy(
                req.param(b"SERVER_ADDR").unwrap_or_default(),
            )),
            b'b' => out.push_str(&String::from_utf8_lossy(
                req.param(b"HTTP_USER_AGENT").unwrap_or_default(),
            )),
            b'C' => out.push_str(&String::from_utf8_lossy(
                req.param(b"HTTP_COOKIE").unwrap_or_default(),
            )),
            b'd' => out.push_str(&String::from_utf8_lossy(
                req.param(b"SCRIPT_NAME").unwrap_or_default(),
            )),
            b'e' => out.push_str(&String::from_utf8_lossy(
                req.param(b"PATH_INFO").unwrap_or_default(),
            )),
            b'f' => out.push_str(&String::from_utf8_lossy(
                req.param(b"SCRIPT_FILENAME").unwrap_or_default(),
            )),
            b'h' => out.push_str(&String::from_utf8_lossy(
                req.param(b"SERVER_SOFTWARE").unwrap_or_default(),
            )),
            b'H' => out.push_str(&String::from_utf8_lossy(
                req.param(b"SERVER_PROTOCOL").unwrap_or_default(),
            )),
            b'i' => out.push_str(&String::from_utf8_lossy(
                req.param(b"HTTP_IF_MODIFIED_SINCE").unwrap_or_default(),
            )),
            b'l' => out.push_str(&String::from_utf8_lossy(
                req.param(b"CONTENT_LENGTH").unwrap_or_default(),
            )),
            b'm' => out.push_str(&String::from_utf8_lossy(method)),
            b'M' => out.push_str(&String::from_utf8_lossy(
                req.param(b"HTTP_REFERER").unwrap_or_default(),
            )),
            b'n' => out.push_str(&String::from_utf8_lossy(
                req.param(b"SCRIPT_NAME").unwrap_or_default(),
            )),
            b'o' => out.push_str(&String::from_utf8_lossy(
                req.param(b"HTTP_FROM").unwrap_or_default(),
            )),
            b'p' => out.push_str(&String::from_utf8_lossy(
                req.param(b"SERVER_PORT").unwrap_or_default(),
            )),
            b'P' => out.push_str(&format!("{}", std::process::id())),
            b'q' => out.push_str(&String::from_utf8_lossy(query)),
            b'Q' => {
                if !query.is_empty() {
                    out.push('?');
                }
            }
            b'r' => out.push_str(&String::from_utf8_lossy(request_uri)),
            b'R' => out.push_str(&String::from_utf8_lossy(remote)),
            b's' => out.push_str(&code.to_string()),
            b't' => out.push_str(&String::from_utf8_lossy(&super::local_time(
                b"d/M/Y:H:i:s O",
                now,
            ))),
            b'T' => out.push_str(&took.to_string()),
            b'u' => out.push_str(&String::from_utf8_lossy(user)),
            b'U' => {
                if !script.is_empty() {
                    out.push_str(&String::from_utf8_lossy(script));
                }
            }
            b'v' => out.push_str(&String::from_utf8_lossy(
                req.param(b"SERVER_NAME").unwrap_or_default(),
            )),
            other => {
                out.push('%');
                out.push(other as char);
            }
        }
    }
    out
}
