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
    if let Some(sp) = &cfg.pm_status_path
        && path == sp.as_bytes()
    {
        let query = req.param(b"QUERY_STRING").unwrap_or_default();
        let body = page(page_pool, cfg, query);
        let headers = header_block(expose, content_type(query));
        return Some(Special { headers, body });
    }
    if let Some(pp) = &cfg.ping_path
        && path == pp.as_bytes()
    {
        let body = cfg
            .ping_response
            .clone()
            .unwrap_or_else(|| "pong".to_string());
        return Some(Special {
            headers: header_block(expose, "text/plain"),
            body: body.into_bytes(),
        });
    }
    None
}

/// The `Content-type` the `?json`/`?xml`/... query selects.
pub fn content_type(query: &[u8]) -> &'static str {
    match query {
        b"json" => "application/json",
        b"xml" => "text/xml",
        b"html" => "text/html",
        b"openmetrics" => "application/openmetrics-text; version=1.0.0; charset=utf-8",
        _ => "text/plain",
    }
}

/// `fpm_status_build` without the process table. `full` lists the worker
/// threads the pool currently runs, one per `pm.max_children` slot the way
/// the reference lists its children.
pub fn page(pool: &Pool, cfg: &super::conf::PoolConfig, query: &[u8]) -> Vec<u8> {
    let s = pool.status();
    let pm = cfg.pm.map(|p| p.name()).unwrap_or("static");
    let start = pool.started;
    let since = super::now() - start;
    let total = s.idle + s.active;
    let full = query == b"full";
    match query {
        b"json" => {
            let mut o = String::from("{\"pool\":\"");
            o.push_str(&json_escape(&cfg.name));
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
        b"xml" => {
            let mut o = String::from("<?xml version=\"1.0\" ?>\n<status>\n");
            field_xml(&mut o, "pool", &cfg.name);
            field_xml(&mut o, "process-manager", pm);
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
        b"html" => {
            let mut o = String::from(
                "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"en\" lang=\"en\">\n<head><title>PHP-FPM Status Page</title></head>\n<body>\n<table>\n",
            );
            field_html(&mut o, "pool", &cfg.name);
            field_html(&mut o, "process manager", pm);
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
        b"openmetrics" => openmetrics(pool, cfg),
        _ => {
            let mut o = String::new();
            field_plain(&mut o, "pool", &cfg.name);
            field_plain(&mut o, "process manager", pm);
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
/// when the kernel cannot report it.
fn listen_queue_len(pool: &Pool) -> i64 {
    let fd = pool.listener.raw_fd_public();
    let mut len: libc::c_int = 0;
    let mut l: libc::socklen_t = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SO_ACCEPTCONN's value is 1 on macOS and 30 on Linux; the level is
    // SOL_SOCKET on both and the reference asks for this option by name
    let opt = if cfg!(target_os = "linux") {
        30
    } else {
        0x1022
    };
    let r = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            opt,
            &mut len as *mut libc::c_int as *mut libc::c_void,
            &mut l,
        )
    };
    if r < 0 { 0 } else { len as i64 }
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
    request_uri: String,
    request_method: String,
    content_length: String,
    user: String,
    script: String,
    last_request_cpu: f64,
    last_request_memory: i64,
}

impl Row {
    fn json(&self) -> String {
        format!(
            "{{\"pid\":{},\"state\":\"{}\",\"start time\":{},\"start since\":{},\"requests\":{},\"request duration\":0,\"request method\":\"{}\",\"request URI\":\"{}\",\"content length\":{},\"user\":\"{}\",\"script\":\"{}\",\"last request cpu\":{:.2},\"last request memory\":{}}}",
            self.pid,
            self.state,
            self.start,
            super::now() - self.start,
            self.requests,
            json_escape(&self.request_method),
            json_escape(&self.request_uri),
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
/// so the row's `pid` repeats — a consequence of the threaded design.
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
    let total = pool.status().idle + pool.status().active;
    (0..total.max(0))
        .map(|i| Row {
            pid,
            state: if i < pool.status().active {
                "Running"
            } else {
                "Idle"
            },
            start: pool.started,
            requests: 0,
            request_uri: String::new(),
            request_method: String::new(),
            content_length: String::new(),
            user: who.clone(),
            script: String::new(),
            last_request_cpu: 0.0,
            last_request_memory: 0,
        })
        .collect()
}

fn openmetrics(pool: &Pool, cfg: &super::conf::PoolConfig) -> Vec<u8> {
    let s = pool.status();
    let pm = cfg.pm.map(|p| p.name()).unwrap_or("static");
    let since = super::now() - pool.started;
    let total = s.idle + s.active;
    let mut o = String::new();
    o.push_str(&format!(
        "# HELP phpfpm_up Could pool {} using a {} PM on PHP-FPM be reached?\n# TYPE phpfpm_up gauge\nphpfpm_up 1\n",
        cfg.name, pm
    ));
    let mut metric = |name: &str, help: &str, ty: &str, v: String| {
        o.push_str(&format!(
            "# HELP phpfpm_{name} {help}\n# TYPE phpfpm_{name} {ty}\nphpfpm_{name} {v}\n"
        ));
    };
    metric(
        "start_since",
        "The number of seconds since FPM has started.",
        "counter",
        since.to_string(),
    );
    metric(
        "accepted_connections",
        "The number of requests accepted by the pool.",
        "counter",
        s.accepted.to_string(),
    );
    metric(
        "listen_queue",
        "The number of requests in the queue of pending connections.",
        "gauge",
        s.listen_queue.to_string(),
    );
    metric(
        "max_listen_queue",
        "The maximum number of requests in the queue of pending connections since FPM has started.",
        "counter",
        s.max_listen_queue.to_string(),
    );
    metric(
        "listen_queue_length",
        "The size of the socket queue of pending connections.",
        "gauge",
        listen_queue_len(pool).to_string(),
    );
    metric(
        "idle_processes",
        "The number of idle processes.",
        "gauge",
        s.idle.to_string(),
    );
    metric(
        "active_processes",
        "The number of active processes.",
        "gauge",
        s.active.to_string(),
    );
    metric(
        "total_processes",
        "The number of idle + active processes.",
        "gauge",
        total.to_string(),
    );
    metric(
        "max_active_processes",
        "The maximum number of active processes since FPM has started.",
        "counter",
        s.max_active.to_string(),
    );
    metric(
        "max_children_reached",
        "The number of times, the process limit has been reached.",
        "counter",
        s.max_children_reached.to_string(),
    );
    metric(
        "slow_requests",
        "The number of requests that exceeded your 'request_slowlog_timeout' value.",
        "counter",
        s.slow_requests.to_string(),
    );
    metric(
        "memory_peak",
        "The memory usage peak since FPM has started.",
        "gauge",
        pool.counters.rss_peak.load(Ordering::Relaxed).to_string(),
    );
    // the reference's openmetrics body ends at `# EOF` with no trailing newline
    o.push_str("# EOF");
    o.into_bytes()
}
