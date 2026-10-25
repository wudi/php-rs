//! Output layer (`main/output.c`): buffering levels and the real stdout.

use std::io::Write;

use super::{ObBuffer, Vm};
use crate::zval::{ZStr, Zval};

/// Where `Vm::out` writes: the process stdout, or a buffer a worker thread
/// hands back as the request's output.
pub enum Out {
    Stdout(std::io::Stdout),
    Capture(Vec<u8>),
}

impl Write for Out {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Out::Stdout(s) => s.write(b),
            Out::Capture(v) => {
                v.extend_from_slice(b);
                Ok(b.len())
            }
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Out::Stdout(s) => s.flush(),
            Out::Capture(_) => Ok(()),
        }
    }
}

/// ob handler flags (PHP_OUTPUT_HANDLER_*)
pub const OB_START: i64 = 1;
pub const OB_WRITE: i64 = 0;
pub const OB_FLUSH: i64 = 4;
pub const OB_CLEAN: i64 = 2;
pub const OB_FINAL: i64 = 8;

thread_local! {
    // The current request's stderr when a worker thread owns it. Set by
    // `capture_stderr`, cleared by `take_stderr`. Thread-local because the
    // engine's stderr writes (`error_log`, "Could not open input file") are
    // not routed through the `Vm`.
    //
    // shortcut: an embedded null in error_log()'s message is written as-is,
    // where the reference's %s stops at it; upgrade if a test needs it.
    static STDERR: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

/// Write to the request's stderr: the capture buffer when one is installed,
/// otherwise the process stderr (the CLI's `--run`, which writes straight
/// through as the reference does).
pub fn stderr_write(b: &[u8]) {
    STDERR.with(|s| match &mut *s.borrow_mut() {
        Some(v) => v.extend_from_slice(b),
        None => {
            let _ = std::io::stderr().write_all(b);
        }
    });
}

impl Vm {
    /// Collect this request's output in memory instead of writing stdout.
    /// Used by worker threads, which run several Vms in one process.
    pub fn capture_output(&mut self) {
        self.out = std::io::BufWriter::new(Out::Capture(Vec::new()));
    }

    /// Route this thread's stderr writes into a buffer instead of the process
    /// stderr. One worker thread runs one request at a time, so the buffer is
    /// the request's.
    pub fn capture_stderr() {
        STDERR.with(|s| *s.borrow_mut() = Some(Vec::new()));
    }

    /// Stop capturing and return the bytes written since `capture_stderr`.
    pub fn take_stderr() -> Vec<u8> {
        STDERR.with(|s| s.borrow_mut().take()).unwrap_or_default()
    }

    /// `eprintln!` for the engine: goes to the request's stderr.
    pub fn stderr_write(&self, b: &[u8]) {
        stderr_write(b);
    }

    /// Drop the stderr buffer a previous request left installed on this
    /// thread (called by `reset_thread_state`).
    pub fn reset_stderr() {
        STDERR.with(|s| *s.borrow_mut() = None);
    }

    /// Flush and return what `capture_output` collected.
    pub fn take_output(&mut self) -> Vec<u8> {
        let _ = self.out.flush();
        match std::mem::replace(self.out.get_mut(), Out::Stdout(std::io::stdout())) {
            Out::Capture(v) => v,
            Out::Stdout(_) => Vec::new(),
        }
    }

    pub fn output_write(&mut self, b: &[u8]) {
        if b.is_empty() {
            return;
        }
        // inside a handler a disabled top buffer passes data straight to the
        // SAPI, otherwise the write is dropped and reported (main/output.c:946)
        if self.ob_running {
            if self.ob.last().is_some_and(|buf| buf.disabled) {
                self.sapi_write(b);
            } else {
                self.ob_produced_output = true;
            }
            return;
        }
        match self.ob.last_mut() {
            Some(buf) => {
                buf.data.extend_from_slice(b);
                if buf.chunk_size > 0 && buf.data.len() >= buf.chunk_size {
                    let lvl = self.ob.len() - 1;
                    self.ob_flush_level(lvl, OB_WRITE);
                }
            }
            None => self.sapi_write(b),
        }
    }

    /// The real SAPI write: records where output started, then writes.
    fn sapi_write(&mut self, b: &[u8]) {
        if !self.headers_sent {
            if self.output_start.is_none() {
                self.output_start = Some(self.current_location());
            }
            self.headers_sent = true;
        }
        let _ = self.out.write_all(b);
        // plain_wrapper writes are unbuffered: each output call is
        // visible immediately (stderr/other processes interleave)
        let _ = self.out.flush();
    }

    /// Write directly to the next level down (or stdout).
    fn output_write_below(&mut self, level: usize, b: &[u8]) {
        // a fatal inside the handler may have torn the whole stack down
        match level.checked_sub(1).and_then(|i| self.ob.get_mut(i)) {
            Some(buf) => buf.data.extend_from_slice(b),
            None => self.sapi_write(b),
        }
    }

    /// `sapi_header_op` for the CLI: validate the line and keep the
    /// Content-Type side effect. The CLI's header handler returns 0, so the
    /// line is dropped and `headers_list()` stays empty.
    pub fn header_op(&mut self, line: &[u8]) -> bool {
        if self.headers_sent {
            let msg = match &self.output_start {
                Some((f, l)) => format!(
                    "Cannot modify header information - headers already sent by \
                     (output started at {}:{l})",
                    f.to_string_lossy()
                ),
                None => "Cannot modify header information - headers already sent".to_string(),
            };
            self.warn(msg);
            return false;
        }
        // cut off trailing spaces, linefeeds and carriage-returns
        let mut n = line.len();
        while n > 0 && matches!(line[n - 1], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
            n -= 1;
        }
        if n == 0 {
            return false;
        }
        let line = &line[..n];
        // RFC 7230 ch. 3.2.4 deprecates folding support
        if line.iter().any(|&c| c == b'\n' || c == b'\r') {
            self.warn("Header may not contain more than a single header, new line detected");
            return false;
        }
        if line.contains(&0) {
            self.warn("Header may not contain NUL bytes");
            return false;
        }
        if line.len() >= 5 && line[..5].eq_ignore_ascii_case(b"HTTP/") {
            // sapi_extract_response_code: the first space followed by non-space
            self.response_code = line
                .windows(2)
                .position(|w| w[0] == b' ' && w[1] != b' ')
                .map_or(200, |i| {
                    let d: Vec<u8> = line[i + 1..]
                        .iter()
                        .copied()
                        .take_while(u8::is_ascii_digit)
                        .collect();
                    String::from_utf8_lossy(&d).parse().unwrap_or(0)
                });
            return true;
        }
        if let Some(colon) = line.iter().position(|&c| c == b':')
            && line[..colon].eq_ignore_ascii_case(b"Content-Type")
        {
            let mimetype = line[colon + 1..]
                .iter()
                .position(|&c| c != b' ')
                .map_or(&b""[..], |i| &line[colon + 1 + i..]);
            if self.mimetype.is_none() {
                self.mimetype = Some(ZStr::from_slice(mimetype));
            }
            self.send_default_content_type = false;
        }
        true
    }

    /// Run a buffer's handler over `data` with mode flags.
    fn ob_apply_handler(&mut self, level: usize, data: Vec<u8>, mode: i64) -> Vec<u8> {
        // the internal iconv handler converts internal -> output encoding
        if self.ob[level].name.as_bytes() == b"ob_iconv_handler" {
            return crate::builtins::iconv::ob_handler(self, &data);
        }
        // "zlib output compression" / the ob_gzhandler alias (zlib.c:294)
        if self.ob[level].name.as_bytes() == b"zlib output compression"
            || self.ob[level].name.as_bytes() == b"ob_gzhandler"
        {
            let mut flags = mode;
            if self.ob[level].flags & 0x100 == 0 {
                flags |= OB_START;
                self.ob[level].flags |= 0x100;
            }
            let name = self.ob[level].name.clone();
            let mut out = crate::builtins::zlib_ob::stack_handler(self, level, &data, flags);
            // an internal handler is a compat wrapper: PHP_OUTPUT_HANDLER_FAILURE
            // passes its buffer through, otherwise the emitted bytes replace it
            if self.ob[level].flags & 0x2000 != 0 {
                self.ob[level].flags &= !0x2000;
                out = data;
            }
            let _ = name;
            return out;
        }
        let Some(cb) = self.ob[level].callback.clone() else {
            return data;
        };
        if self.ob[level].disabled {
            return data;
        }
        let mut flags = mode;
        if self.ob[level].flags & 0x100 == 0 {
            flags |= OB_START;
            self.ob[level].flags |= 0x100;
        }
        // output from the handler itself is discarded (it runs "inside" the
        // buffer) and the handler is disabled afterwards (main/output.c:982)
        let saved_len = self.ob.len();
        let was_running = std::mem::replace(&mut self.ob_running, true);
        let r = self.call_value(
            &cb,
            vec![Zval::Str(ZStr::new(data.clone())), Zval::Long(flags)],
        );
        // A handler that produced output is disabled before the deprecation is
        // raised, so the message itself passes straight through it
        // (main/output.c:982)
        let produced = std::mem::take(&mut self.ob_produced_output);
        let name = self.ob.get(level).map(|b| b.name.clone());
        if produced && let Some(name) = name {
            self.ob[level].disabled = true;
            let msg = format!(
                "Producing output from user output handler {} is deprecated",
                name.to_string_lossy()
            );
            // php_error_docref names the running function; at shutdown there is
            // no execute data, so it says "PHP Request Shutdown" (main.c:1126)
            if self.in_shutdown
                && self
                    .frames
                    .last()
                    .is_none_or(|f| f.flags & crate::vm::fflags::MAIN != 0)
            {
                self.error_at(
                    crate::vm::errors::E::DEPRECATED,
                    &format!("PHP Request Shutdown: {msg}"),
                    ZStr::empty(),
                    0,
                );
            } else {
                let who = crate::builtins::serialize::active_function_name(self);
                self.deprecated(format!("{who}(): {msg}"));
            }
        }
        // Zend clears OG(running) here, then reports and disables
        self.ob_running = was_running;
        self.ob.truncate(saved_len.max(level + 1));
        // Zend clears DISABLED again once the handler returns (it is still on
        // the stack), so the next flush runs it once more (main/output.c:986)
        if let Some(b) = self.ob.get_mut(level) {
            b.disabled = false;
        }
        // a handler that threw is disabled (main/output.c: FAILURE) and its
        // buffer content passes through untouched
        if self.exception.is_some() {
            if let Some(b) = self.ob.get_mut(level) {
                b.disabled = true;
            }
            return data;
        }
        match r {
            Some(Zval::Bool(false)) => data,
            Some(v) => self.zval_to_bytes_silent(&v),
            None => Vec::new(),
        }
    }

    pub fn ob_flush_level(&mut self, level: usize, mode: i64) {
        let data = std::mem::take(&mut self.ob[level].data);
        let out = self.ob_apply_handler(level, data, mode);
        self.output_write_below(level, &out);
    }

    /// Discard a buffer after notifying its handler of a clean operation.
    pub fn ob_clean_level(&mut self, level: usize) {
        let data = std::mem::take(&mut self.ob[level].data);
        self.ob_apply_handler(level, data, OB_CLEAN);
    }

    /// Pop the top buffer, optionally flushing its contents down.
    pub fn ob_end(&mut self, flush: bool) -> Option<Vec<u8>> {
        let level = self.ob.len().checked_sub(1)?;
        let data = std::mem::take(&mut self.ob[level].data);
        let out = self.ob_apply_handler(
            level,
            data.clone(),
            OB_FINAL | if flush { 0 } else { OB_CLEAN },
        );
        self.ob.pop();
        if flush {
            self.output_write_below(level, &out);
        }
        Some(data)
    }

    pub fn ob_start(&mut self, callback: Option<Zval>, chunk_size: usize, flags: i64, name: ZStr) {
        self.ob.push(ObBuffer {
            data: Vec::new(),
            callback,
            chunk_size,
            flags,
            name,
            disabled: false,
            gz_ctx: None,
        });
    }

    /// Flush every buffer at shutdown (`php_output_end_all`).
    pub fn ob_end_all(&mut self) {
        while let Some(level) = self.ob.len().checked_sub(1) {
            let data = std::mem::take(&mut self.ob[level].data);
            let out = self.ob_apply_handler(level, data, OB_FINAL);
            // a handler that throws here has no execute data, so Zend reports
            // the exception as uncaught and bails out. The report is written
            // while the throwing handler is still active, so it lands in that
            // handler's buffer and is dropped with it (main.c:1987)
            if self.exception.is_some() {
                self.uncaught_exception();
                self.ob.clear();
                break;
            }
            self.ob.pop();
            self.output_write_below(level, &out);
        }
        let _ = self.out.flush();
    }

    /// `php_output_discard_all`: a memory_limit bailout throws the buffers
    /// away instead of flushing them (main.c:1406).
    pub fn ob_discard_all(&mut self) {
        self.ob.clear();
    }
}
