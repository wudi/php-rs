//! The status and ping pages (`fpm_status.c`), plus the `full` status listing,
//! which needs a live view of the pool.

use super::server::{FpmRequest, Pool};
use std::sync::atomic::Ordering;

pub struct Special {
    pub headers: Vec<u8>,
    pub body: Vec<u8>,
}

const NO_CACHE: &str = "Expires: Thu, 01 Jan 1970 00:00:00 GMT\r\nCache-Control: no-cache, no-store, must-revalidate, max-age=0\r\n";

/// The header lines every response starts with: `expose_php`'s version
/// header, then the page's own.
fn header_block(expose_php: bool, content_type: &str) -> Vec<u8> {
    let mut h = Vec::new();
    if expose_php {
        h.extend_from_slice(
            format!(
                "X-Powered-By: PHP/{}\r\n",
                php_engine::builtins::constants::PHP_VERSION
            )
            .as_bytes(),
        );
    }
    h.extend_from_slice(NO_CACHE.as_bytes());
    // `sapi_add_header` applies the default charset, and FPM's status page is
    // sent through it, hence the `;charset=` with no space
    let ct = if content_type.starts_with("text/") && !content_type.contains("charset=") {
        format!("{content_type};charset=UTF-8")
    } else {
        content_type.to_string()
    };
    h.extend_from_slice(format!("Content-type: {ct}\r\n").as_bytes());
    h
}

/// Zero-VM handler for `pm.metrics_path`, invoked before constructing a PHP `Vm`.
pub fn handle_metrics(cfg: &super::conf::PoolConfig, req: &FpmRequest) -> Option<Special> {
    let mp = cfg.pm_metrics_path.as_ref()?;
    let uri = req
        .param(b"SCRIPT_NAME")
        .or_else(|| req.param(b"REQUEST_URI"))
        .unwrap_or_default();
    let path = uri.split(|&c| c == b'?').next().unwrap_or_default();
    if path != mp.as_bytes() {
        return None;
    }
    let expose = !cfg
        .php_admin_values
        .iter()
        .chain(cfg.php_values.iter())
        .any(|kv| kv.key.eq_ignore_ascii_case("expose_php"))
        || cfg
            .php_admin_values
            .iter()
            .chain(cfg.php_values.iter())
            .rev()
            .find(|kv| kv.key.eq_ignore_ascii_case("expose_php"))
            .is_none_or(|kv| !matches!(kv.value.as_str(), "0" | "Off" | "off" | "false" | ""));
    let head = req
        .param(b"REQUEST_METHOD")
        .is_some_and(|m| m.eq_ignore_ascii_case(b"HEAD"));
    let query = req.param(b"QUERY_STRING").unwrap_or_default();
    Some(metrics_response(query, head, expose))
}

/// `fpm_status_handle_request`: the status path, then the ping path. The
/// request is handled only when `REQUEST_METHOD` is present, which
/// `fpm_main.c` checks before calling this. Both pages are matched against
/// `SG(request_info).request_uri`, which the CGI layer leaves as
/// `SCRIPT_NAME`'s value from the params (see `server::request_info`).
///
/// `page_pool` is where the counters come from: `pm.status_listen`'s derived
/// pool shows its parent's (`wp->shared`) numbers.
pub fn handle(
    page_pool: &Pool,
    cfg: &super::conf::PoolConfig,
    req: &FpmRequest,
) -> Option<Special> {
    let uri = req
        .param(b"SCRIPT_NAME")
        .or_else(|| req.param(b"REQUEST_URI"))
        .unwrap_or_default();
    let path = uri.split(|&c| c == b'?').next().unwrap_or_default();
    let expose = cfg
        .php_admin_values
        .iter()
        .chain(cfg.php_values.iter())
        .any(|kv| {
            kv.key.eq_ignore_ascii_case("expose_php")
                && matches!(kv.value.as_str(), "1" | "on" | "On" | "yes")
        })
        || !cfg
            .php_admin_values
            .iter()
            .chain(cfg.php_values.iter())
            .any(|kv| kv.key.eq_ignore_ascii_case("expose_php"));
    let head = req
        .param(b"REQUEST_METHOD")
        .is_some_and(|m| m.eq_ignore_ascii_case(b"HEAD"));
    if let Some(sp) = &cfg.pm_status_path
        && path == sp.as_bytes()
    {
        let query = req.param(b"QUERY_STRING").unwrap_or_default();
        // `fpm_status_handle_request` sends the headers and returns before
        // the body when `headers_only` (a HEAD request)
        let body = if head {
            Vec::new()
        } else {
            page(page_pool, cfg, query)
        };
        // `fpm_status.c` returns on `headers_only` before `sapi_add_header`
        // of the page Content-Type, so a HEAD keeps SAPI's default text/html.
        // Ping adds `text/plain` before its own HEAD return.
        let ctype = if head {
            "text/html"
        } else {
            content_type(query)
        };
        let headers = header_block(expose, ctype);
        return Some(Special { headers, body });
    }
    if let Some(mp) = &cfg.pm_metrics_path
        && path == mp.as_bytes()
    {
        let query = req.param(b"QUERY_STRING").unwrap_or_default();
        return Some(metrics_response(query, head, expose));
    }
    if let Some(pp) = &cfg.ping_path
        && path == pp.as_bytes()
    {
        let body = if head {
            Vec::new()
        } else {
            cfg.ping_response
                .clone()
                .unwrap_or_else(|| "pong".to_string())
                .into_bytes()
        };
        return Some(Special {
            headers: header_block(expose, "text/plain"),
            body,
        });
    }
    None
}

/// Whether the query string carries a bare key (`fpm_php_is_key_in_table`):
/// `?full&json` selects both `full` and `json`.
fn has_key(query: &[u8], key: &[u8]) -> bool {
    query.split(|&c| c == b'&' || c == b';').any(|part| {
        let k = part.split(|&c| c == b'=').next().unwrap_or(part);
        k == key
    })
}

/// The `Content-type` the `?json`/`?xml`/... query selects.
pub fn content_type(query: &[u8]) -> &'static str {
    if has_key(query, b"json") {
        "application/json"
    } else if has_key(query, b"xml") {
        "text/xml"
    } else if has_key(query, b"html") {
        "text/html"
    } else if has_key(query, b"openmetrics") {
        "application/openmetrics-text; version=1.0.0; charset=utf-8"
    } else {
        "text/plain"
    }
}

/// Name and process manager a status page prints. `pm.status_listen` serves
/// the parent's scoreboard, so the page names that parent, not the derived
/// `<pool>_status` ondemand pool.
fn report_identity(pool: &Pool, cfg: &super::conf::PoolConfig) -> (String, String) {
    if let Ok(guard) = pool.status_report.lock()
        && let Some((name, pm)) = guard.as_ref()
    {
        return (name.clone(), pm.clone());
    }
    (
        cfg.name.clone(),
        cfg.pm
            .map(|p| p.name().to_string())
            .unwrap_or_else(|| "static".to_string()),
    )
}

/// `fpm_status_build` without the process table. `full` lists the worker
/// threads the pool currently runs, one per `pm.max_children` slot the way
/// the reference lists its children.
pub fn page(pool: &Pool, cfg: &super::conf::PoolConfig, query: &[u8]) -> Vec<u8> {
    let s = pool.status();
    let (name, pm) = report_identity(pool, cfg);
    let start = pool.started;
    let since = super::now() - start;
    let total = s.idle + s.active;
    let full = has_key(query, b"full");
    match content_type(query) {
        "application/json" => {
            let mut o = String::from("{\"pool\":\"");
            o.push_str(&json_escape(&name));
            o.push_str(&format!("\",\"process manager\":\"{}\"", pm));
            o.push_str(&format!(",\"start time\":{}", start));
            o.push_str(&format!(",\"start since\":{}", since));
            o.push_str(&format!(",\"accepted conn\":{}", s.accepted));
            o.push_str(&format!(",\"listen queue\":{}", s.listen_queue));
            o.push_str(&format!(",\"max listen queue\":{}", s.max_listen_queue));
            o.push_str(&format!(",\"listen queue len\":{}", listen_queue_len(pool)));
            o.push_str(&format!(",\"idle processes\":{}", s.idle));
            o.push_str(&format!(",\"active processes\":{}", s.active));
            o.push_str(&format!(",\"total processes\":{}", total));
            o.push_str(&format!(",\"max active processes\":{}", s.max_active));
            o.push_str(&format!(
                ",\"max children reached\":{}",
                s.max_children_reached
            ));
            o.push_str(&format!(",\"slow requests\":{}", s.slow_requests));
            o.push_str(&format!(
                ",\"memory peak\":{}",
                pool.counters.rss_peak.load(Ordering::Relaxed)
            ));
            if !full {
                o.push('}');
                return o.into_bytes();
            }
            // the reference's `full` adds the process table
            o.push_str(",\"processes\":[");
            for (i, p) in process_rows(pool).iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push_str(&p.json());
            }
            o.push_str("]}");
            o.into_bytes()
        }
        "text/xml" => {
            let mut o = String::from("<?xml version=\"1.0\" ?>\n<status>\n");
            field_xml(&mut o, "pool", &name);
            field_xml(&mut o, "process-manager", &pm);
            field_xml(&mut o, "start-time", &start.to_string());
            field_xml(&mut o, "start-since", &since.to_string());
            field_xml(&mut o, "accepted-conn", &s.accepted.to_string());
            field_xml(&mut o, "listen-queue", &s.listen_queue.to_string());
            field_xml(&mut o, "max-listen-queue", &s.max_listen_queue.to_string());
            field_xml(
                &mut o,
                "listen-queue-len",
                &listen_queue_len(pool).to_string(),
            );
            field_xml(&mut o, "idle-processes", &s.idle.to_string());
            field_xml(&mut o, "active-processes", &s.active.to_string());
            field_xml(&mut o, "total-processes", &total.to_string());
            field_xml(&mut o, "max-active-processes", &s.max_active.to_string());
            field_xml(
                &mut o,
                "max-children-reached",
                &s.max_children_reached.to_string(),
            );
            field_xml(&mut o, "slow-requests", &s.slow_requests.to_string());
            field_xml(
                &mut o,
                "memory-peak",
                &pool.counters.rss_peak.load(Ordering::Relaxed).to_string(),
            );
            o.push_str("</status>");
            o.into_bytes()
        }
        "text/html" => {
            let mut o = String::from(
                "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"en\" lang=\"en\">\n<head><title>PHP-FPM Status Page</title></head>\n<body>\n<table>\n",
            );
            field_html(&mut o, "pool", &name);
            field_html(&mut o, "process manager", &pm);
            field_html(&mut o, "start time", &format_start_time(start));
            field_html(&mut o, "start since", &since.to_string());
            field_html(&mut o, "accepted conn", &s.accepted.to_string());
            field_html(&mut o, "listen queue", &s.listen_queue.to_string());
            field_html(&mut o, "max listen queue", &s.max_listen_queue.to_string());
            field_html(
                &mut o,
                "listen queue len",
                &listen_queue_len(pool).to_string(),
            );
            field_html(&mut o, "idle processes", &s.idle.to_string());
            field_html(&mut o, "active processes", &s.active.to_string());
            field_html(&mut o, "total processes", &total.to_string());
            field_html(&mut o, "max active processes", &s.max_active.to_string());
            field_html(
                &mut o,
                "max children reached",
                &s.max_children_reached.to_string(),
            );
            field_html(&mut o, "slow requests", &s.slow_requests.to_string());
            field_html(
                &mut o,
                "memory peak",
                &pool.counters.rss_peak.load(Ordering::Relaxed).to_string(),
            );
            o.push_str("</table>\n</body></html>");
            o.into_bytes()
        }
        _ if has_key(query, b"openmetrics") => openmetrics(pool, cfg),
        _ => {
            let mut o = String::new();
            field_plain(&mut o, "pool", &name);
            field_plain(&mut o, "process manager", &pm);
            field_plain(&mut o, "start time", &format_start_time(start));
            field_plain(&mut o, "start since", &since.to_string());
            field_plain(&mut o, "accepted conn", &s.accepted.to_string());
            field_plain(&mut o, "listen queue", &s.listen_queue.to_string());
            field_plain(&mut o, "max listen queue", &s.max_listen_queue.to_string());
            field_plain(
                &mut o,
                "listen queue len",
                &listen_queue_len(pool).to_string(),
            );
            field_plain(&mut o, "idle processes", &s.idle.to_string());
            field_plain(&mut o, "active processes", &s.active.to_string());
            field_plain(&mut o, "total processes", &total.to_string());
            field_plain(&mut o, "max active processes", &s.max_active.to_string());
            field_plain(
                &mut o,
                "max children reached",
                &s.max_children_reached.to_string(),
            );
            field_plain(&mut o, "slow requests", &s.slow_requests.to_string());
            field_plain(
                &mut o,
                "memory peak",
                &pool.counters.rss_peak.load(Ordering::Relaxed).to_string(),
            );
            o.into_bytes()
        }
    }
}

/// `fpm_socket_get_listening_queue` (fpm_sockets.c): the socket's backlog. The
/// reference reports 0 when `getsockopt` fails, which is what this build does
/// when the kernel cannot report it. Used by both the status page and
/// `fpm_get_status()` — not the configured `listen.backlog`.
pub(crate) fn listen_queue_len(pool: &Pool) -> i64 {
    // `fpm_socket_get_listening_queue`: only AF_INET sockets update
    // `scoreboard->lq_len`, and only when HAVE_FPM_LQ is built. macOS's
    // php-src build returns -1 here, so the scoreboard stays at 0.
    if cfg!(not(target_os = "linux")) {
        let _ = pool;
        return 0;
    }
    let fd = pool.listener.raw_fd_public();
    // Linux: TCP_INFO.tcpi_sacked is the listen backlog limit (lq_len).
    #[cfg(target_os = "linux")]
    {
        let mut info: libc::tcp_info = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of_val(&info) as libc::socklen_t;
        let r = unsafe {
            libc::getsockopt(
                fd,
                libc::IPPROTO_TCP,
                libc::TCP_INFO,
                &mut info as *mut _ as *mut libc::c_void,
                &mut len,
            )
        };
        if r < 0 || info.tcpi_sacked == 0 {
            0
        } else {
            info.tcpi_sacked as i64
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = fd;
        0
    }
}

fn field_plain(o: &mut String, name: &str, v: &str) {
    o.push_str(name);
    o.push_str(": ");
    o.push_str(v);
    o.push('\n');
}

fn field_html(o: &mut String, name: &str, v: &str) {
    o.push_str(&format!(
        "<tr><th>{}</th><td>{}</td></tr>\n",
        escape_html(name),
        escape_html(v)
    ));
}

fn field_xml(o: &mut String, name: &str, v: &str) {
    o.push_str(&format!("<{name}>{}</{name}>\n", escape_html(v)));
}

fn escape_html(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#039;"),
            c => o.push(c),
        }
    }
    o
}

fn json_escape(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '/' => o.push_str("\\/"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

/// `%d/%b/%Y:%H:%M:%S %z`, the status page's `start time`.
pub fn format_start_time(ts: i64) -> String {
    String::from_utf8_lossy(&super::local_time(b"d/M/Y:H:i:s O", ts)).into_owned()
}

struct Row {
    pid: i32,
    state: &'static str,
    start: i64,
    requests: u64,
    request_duration: i64,
    request_uri: String,
    request_method: String,
    query_string: String,
    content_length: String,
    user: String,
    script: String,
    last_request_cpu: f64,
    last_request_memory: i64,
}

impl Row {
    fn json(&self) -> String {
        // `fpm_status.c`'s full json syntax: the URI is request_uri + "?" +
        // the query string when one was sent.
        let uri = if self.query_string.is_empty() {
            json_escape(&self.request_uri)
        } else {
            format!(
                "{}?{}",
                json_escape(&self.request_uri),
                json_escape(&self.query_string)
            )
        };
        format!(
            "{{\"pid\":{},\"state\":\"{}\",\"start time\":{},\"start since\":{},\"requests\":{},\"request duration\":{},\"request method\":\"{}\",\"request uri\":\"{}\",\"content length\":{},\"user\":\"{}\",\"script\":\"{}\",\"last request cpu\":{:.2},\"last request memory\":{}}}",
            self.pid,
            self.state,
            self.start,
            super::now() - self.start,
            self.requests,
            self.request_duration,
            json_escape(&self.request_method),
            uri,
            if self.content_length.is_empty() {
                "0".to_string()
            } else {
                self.content_length.clone()
            },
            json_escape(&self.user),
            json_escape(&self.script),
            self.last_request_cpu,
            self.last_request_memory
        )
    }
}

/// The worker threads as status rows. A thread is one "child" here: same pid,
/// so the row's `pid` repeats — a consequence of the threaded design. The
/// URI/method/script come from the per-worker scoreboard the request handler
/// updates, which is what the reference's `full` status prints.
fn process_rows(pool: &Pool) -> Vec<Row> {
    let pid = std::process::id() as i32;
    let who = unsafe {
        let pw = libc::getpwuid(libc::geteuid());
        if pw.is_null() {
            String::new()
        } else {
            std::ffi::CStr::from_ptr((*pw).pw_name)
                .to_string_lossy()
                .into_owned()
        }
    };
    let s = pool.status();
    let total = (s.idle + s.active).max(0) as usize;
    let now = super::now();
    let mut scores = pool.scoreboard().scores();
    // one row per worker slot; pad with idle placeholders when fewer workers
    // have registered than the pool size
    scores.truncate(total);
    let mut rows: Vec<Row> = scores
        .into_iter()
        .map(|sc| {
            let active = sc.active.is_some();
            Row {
                pid,
                state: if active { "Running" } else { "Idle" },
                start: sc.started,
                requests: sc.requests,
                request_duration: sc
                    .active
                    .map_or(sc.duration, |t| t.elapsed().as_micros() as i64),
                request_uri: String::from_utf8_lossy(&sc.uri).into_owned(),
                request_method: String::from_utf8_lossy(&sc.method).into_owned(),
                content_length: sc.content_length.to_string(),
                user: String::from_utf8_lossy(if sc.user.is_empty() {
                    who.as_bytes()
                } else {
                    &sc.user
                })
                .into_owned(),
                script: String::from_utf8_lossy(&sc.script).into_owned(),
                query_string: String::from_utf8_lossy(&sc.query).into_owned(),
                last_request_cpu: if active { 0.0 } else { sc.cpu },
                last_request_memory: if active { 0 } else { sc.memory },
            }
        })
        .collect();
    while rows.len() < total {
        rows.push(Row {
            pid,
            state: "Idle",
            start: now,
            requests: 0,
            request_duration: 0,
            request_uri: String::new(),
            request_method: "-".to_string(),
            query_string: String::new(),
            content_length: String::new(),
            user: who.clone(),
            script: "-".to_string(),
            last_request_cpu: 0.0,
            last_request_memory: 0,
        });
    }
    rows
}

fn openmetrics(pool: &Pool, cfg: &super::conf::PoolConfig) -> Vec<u8> {
    let s = pool.status();
    let (name, pm) = report_identity(pool, cfg);
    let since = super::now() - pool.started;
    let total = s.idle + s.active;
    let mut o = String::new();
    let metric = |o: &mut String, name: &str, help: &str, ty: &str, v: String| {
        o.push_str(&format!(
            "# HELP phpfpm_{name} {help}\n# TYPE phpfpm_{name} {ty}\nphpfpm_{name} {v}\n"
        ));
    };
    o.push_str(&format!(
        "# HELP phpfpm_up Could pool {} using a {} PM on PHP-FPM be reached?\n# TYPE phpfpm_up gauge\nphpfpm_up 1\n",
        name, pm
    ));
    metric(
        &mut o,
        "start_since",
        "The number of seconds since FPM has started.",
        "counter",
        since.to_string(),
    );
    metric(
        &mut o,
        "accepted_connections",
        "The number of requests accepted by the pool.",
        "counter",
        s.accepted.to_string(),
    );
    metric(
        &mut o,
        "listen_queue",
        "The number of requests in the queue of pending connections.",
        "gauge",
        s.listen_queue.to_string(),
    );
    metric(
        &mut o,
        "max_listen_queue",
        "The maximum number of requests in the queue of pending connections since FPM has started.",
        "counter",
        s.max_listen_queue.to_string(),
    );
    // php-src emits TYPE before HELP for this one metric only (fpm_status.c).
    o.push_str(&format!(
        "# TYPE phpfpm_listen_queue_length gauge\n# HELP phpfpm_listen_queue_length The size of the socket queue of pending connections.\nphpfpm_listen_queue_length {}\n",
        listen_queue_len(pool)
    ));
    metric(
        &mut o,
        "idle_processes",
        "The number of idle processes.",
        "gauge",
        s.idle.to_string(),
    );
    metric(
        &mut o,
        "active_processes",
        "The number of active processes.",
        "gauge",
        s.active.to_string(),
    );
    metric(
        &mut o,
        "total_processes",
        "The number of idle + active processes.",
        "gauge",
        total.to_string(),
    );
    metric(
        &mut o,
        "max_active_processes",
        "The maximum number of active processes since FPM has started.",
        "counter",
        s.max_active.to_string(),
    );
    metric(
        &mut o,
        "max_children_reached",
        "The number of times, the process limit has been reached, when pm tries to start more children (works only for pm 'dynamic' and 'ondemand').",
        "counter",
        s.max_children_reached.to_string(),
    );
    metric(
        &mut o,
        "slow_requests",
        "The number of requests that exceeded your 'request_slowlog_timeout' value.",
        "counter",
        s.slow_requests.to_string(),
    );
    metric(
        &mut o,
        "memory_peak",
        "The memory usage peak since FPM has started.",
        "gauge",
        pool.counters.rss_peak.load(Ordering::Relaxed).to_string(),
    );
    // the reference's openmetrics body ends at `# EOF` with no trailing newline
    o.push_str("# EOF");
    o.into_bytes()
}

fn metrics_response(query: &[u8], head: bool, expose: bool) -> Special {
    let (ctype, body) = if has_key(query, b"json") {
        (
            "application/json",
            if head {
                Vec::new()
            } else {
                php_engine::metrics::snapshot().to_json().into_bytes()
            },
        )
    } else if has_key(query, b"openmetrics") {
        (
            "application/openmetrics-text; version=1.0.0; charset=utf-8",
            if head {
                Vec::new()
            } else {
                let mut o = php_engine::metrics::snapshot().to_openmetrics();
                o.push_str("# EOF");
                o.into_bytes()
            },
        )
    } else {
        (
            "text/plain; version=0.0.4; charset=utf-8",
            if head {
                Vec::new()
            } else {
                php_engine::metrics::snapshot().to_prometheus().into_bytes()
            },
        )
    };
    Special {
        headers: header_block(expose, ctype),
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fpm::conf;
    use crate::fpm::server::FpmRequest;

    fn make_req(path: &[u8], query: &[u8], method: &[u8]) -> FpmRequest {
        FpmRequest {
            params: vec![
                (b"SCRIPT_NAME".to_vec(), path.to_vec()),
                (b"QUERY_STRING".to_vec(), query.to_vec()),
                (b"REQUEST_METHOD".to_vec(), method.to_vec()),
            ],
            body: Vec::new(),
            keep: false,
            id: 1,
        }
    }

    #[test]
    fn pm_metrics_path_config_validation_routing_and_formats() {
        let dir = std::env::temp_dir().join(format!("phprs_fpm_metrics_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let valid_conf = dir.join("valid.conf");
        std::fs::write(
            &valid_conf,
            "[global]\n[www]\nlisten = 127.0.0.1:9000\npm = static\npm.max_children = 1\npm.status_path = /status\npm.metrics_path = /metrics\n",
        )
        .unwrap();
        let loaded = conf::load(valid_conf.to_str(), None, None, None);
        assert!(
            loaded.errors.is_empty(),
            "unexpected {} config errors",
            loaded.errors.len()
        );
        let cfg = &loaded.cfg.pools[0];
        assert_eq!(cfg.pm_status_path.as_deref(), Some("/status"));
        assert_eq!(cfg.pm_metrics_path.as_deref(), Some("/metrics"));

        // Routing check via is_special
        assert!(crate::fpm::server::is_special(
            cfg,
            &make_req(b"/metrics", b"", b"GET")
        ));
        assert!(crate::fpm::server::is_special(
            cfg,
            &make_req(b"/status", b"openmetrics", b"GET")
        ));
        assert!(!crate::fpm::server::is_special(
            cfg,
            &make_req(b"/index.php", b"", b"GET")
        ));

        // Invalid pm.metrics_path (missing leading '/') must fail validation
        let invalid_conf = dir.join("invalid.conf");
        std::fs::write(
            &invalid_conf,
            "[global]\n[www]\nlisten = 127.0.0.1:9000\npm = static\npm.max_children = 1\npm.metrics_path = metrics\n",
        )
        .unwrap();
        let bad = conf::load(invalid_conf.to_str(), None, None, None);
        assert!(!bad.errors.is_empty());

        // Prometheus default
        let sp = metrics_response(b"", false, false);
        assert!(
            String::from_utf8_lossy(&sp.headers)
                .contains("Content-type: text/plain; version=0.0.4; charset=utf-8")
        );
        assert!(String::from_utf8_lossy(&sp.body).contains("phprs_runtime_vm_created_total "));

        // OpenMetrics
        let sp_om = metrics_response(b"openmetrics", false, false);
        assert!(
            String::from_utf8_lossy(&sp_om.headers)
                .contains("application/openmetrics-text; version=1.0.0; charset=utf-8")
        );
        let body_om = String::from_utf8_lossy(&sp_om.body);
        assert!(body_om.contains("phprs_runtime_vm_created_total "));
        assert!(body_om.ends_with("# EOF"));

        // JSON
        let sp_json = metrics_response(b"json", false, false);
        assert!(
            String::from_utf8_lossy(&sp_json.headers).contains("Content-type: application/json")
        );
        let body_json = String::from_utf8_lossy(&sp_json.body);
        assert!(body_json.contains("\"vm\":") && body_json.contains("\"gc\":"));

        // HEAD returns empty body
        let sp_head = metrics_response(b"json", true, false);
        assert!(sp_head.body.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
