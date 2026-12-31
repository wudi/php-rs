//! Output layer (`main/output.c`): buffering levels and the real stdout.

#![forbid(unsafe_code)]

use std::io::Write;

use super::{ObBuffer, Vm};
use crate::byte_buffer::ByteBuffer;
use crate::zval::{ZStr, Zval};

/// Where `Vm::out` writes: the process stdout, or a buffer a worker thread
/// hands back as the request's output.
pub enum Out {
    Stdout(std::io::Stdout),
    Capture(Vec<u8>),
    /// The test request's stdout and stderr share one thread-local buffer.
    #[cfg(test)]
    Merged,
}

impl Write for Out {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Out::Stdout(s) => s.write(b),
            #[cfg(test)]
            Out::Merged => {
                stderr_write(b);
                Ok(b.len())
            }
            Out::Capture(v) => {
                v.extend_from_slice(b);
                Ok(b.len())
            }
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Out::Stdout(s) => s.flush(),
            #[cfg(test)]
            Out::Merged => Ok(()),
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

impl Vm<'_> {
    /// Collect this request's output in memory instead of writing stdout.
    /// Used by worker threads, which run several Vms in one process.
    pub fn capture_output(&mut self) {
        self.out = std::io::BufWriter::with_capacity(0, Out::Capture(Vec::with_capacity(1024)));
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
            #[cfg(test)]
            Out::Merged => Self::take_stderr(),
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
                // a disabled handler passes the write down to the next buffer
                // (php_output_stack_apply_op), not straight to the SAPI
                let above = self.ob.len() - 1;
                self.output_write_below(above, b);
            } else {
                self.ob_produced_output = true;
            }
            return;
        }
        match self.ob.last() {
            Some(_) => {
                let lvl = self.ob.len() - 1;
                self.ob_append(lvl, b);
                if self.ob[lvl].chunk_size > 0 && self.ob[lvl].data.len() >= self.ob[lvl].chunk_size
                {
                    self.ob_write_down(lvl);
                }
            }
            None => self.sapi_write(b),
        }
    }

    /// `php_output_handler_append`'s store step (main/output.c:882): the
    /// buffer grows by whole `PHP_OUTPUT_HANDLER_INITBUF_SIZE` steps, so the
    /// allocation `memory_limit` sees is neither this engine's Vec doubling
    /// nor an exact fit (bug45392).
    fn ob_append(&mut self, level: usize, b: &[u8]) {
        fn initbuf(s: usize) -> usize {
            const ALIGN: usize = 0x1000;
            if s > 0 {
                s.div_ceil(ALIGN) * ALIGN
            } else {
                0x4000
            }
        }
        let buf = &mut self.ob[level];
        let size = buf.data.capacity();
        let used = buf.data.len();
        debug_assert!(size >= used);
        let free = size - used;
        if free <= b.len() {
            let grow = initbuf(buf.chunk_size).max(initbuf(b.len() - free));
            // this is `safe_erealloc` of a raw buffer, not a string
            // A moved/cleaned buffer has no allocation yet. Reallocation of
            // an existing buffer retains its raw kind.
            if size == 0 {
                buf.data = ByteBuffer::with_raw_capacity(grow);
            } else {
                buf.data.reserve_exact(size + grow - used);
            }
        }
        buf.data.extend_from_slice(b);
    }

    /// `sapi_send_headers`: the header callback runs before the flag is set,
    /// and its own output re-enters the SAPI (SAPI.c:895).
    pub fn send_headers(&mut self) {
        if self.headers_sent {
            return;
        }
        if self.output_start.is_none() {
            self.output_start = Some(self.current_location());
        }
        self.send_default_content_type();
        if let Some(cb) = self.header_callback.take() {
            self.call_value(&cb, Vec::new());
        }
        // The CLI server writes headers to the client here. A reset peer
        // makes that send fail, so the flag stays clear and the script
        // continues only when `ignore_user_abort` is on.
        #[cfg(not(target_os = "wasi"))]
        if self.cli_client.is_some_and(super::output_fd::client_reset) {
            self.abort_stdout();
            return;
        }
        self.headers_sent = true;
    }

    /// `php_output_write_unbuffered` (main/output.c:230): a stream's own fd
    /// write bypasses every output buffer and calls the SAPI directly.
    pub fn sapi_write_unbuffered(&mut self, b: &[u8]) {
        self.sapi_write(b);
    }

    /// `fclose(STDOUT)` closed fd 1: the reference's later write(2) calls fail
    /// and the bytes never reach the terminal.
    pub fn stdout_is_closed(&self) -> bool {
        super::output_fd::stdout_is_closed()
    }

    /// The real SAPI write: records where output started, then writes.
    fn sapi_write(&mut self, b: &[u8]) {
        if b.is_empty() {
            return;
        }
        // sapi_cli_ub_write's two shell callbacks: `readline_shell_ub_write`
        // remembers the last byte, `cli_shell_write` also appends to
        // `CLIR_G(prompt_str)` (and the bytes still reach stdout)
        self.sapi_last_char = b[b.len() - 1];
        if let Some(cap) = &mut self.sapi_capture {
            cap.extend_from_slice(b);
        } else if self.sapi_shell
            && self
                .ini
                .get(b"cli.pager".as_slice())
                .is_some_and(|v| !v.as_bytes().is_empty())
        {
            // `popen(cli.pager, "w")`, buffered until the snippet ends
            self.sapi_pager
                .get_or_insert_with(Vec::new)
                .extend_from_slice(b);
        }
        // Startup writes precede header activation (main/output.c:230).
        if self.output_activated {
            self.send_headers();
        }
        // CLI server and FastCGI responses go to the client. Closing the
        // process's stdout cannot close the request's response buffer.
        let response =
            self.server_request.is_some() && matches!(self.out.get_ref(), Out::Capture(_));
        if (!response && self.stdout_is_closed())
            || self.out.write_all(b).is_err()
            || self.out.flush().is_err()
        {
            self.abort_stdout();
        }
    }

    /// `sapi_cli_ub_write`: a failed stdout write sets exit status 255 and,
    /// unless `ignore_user_abort` is on, bails out (`php_handle_aborted_connection`).
    fn abort_stdout(&mut self) {
        self.exit_status = 255;
        if !self.ini_on(b"ignore_user_abort") {
            self.bailout = true;
        }
    }

    /// `pclose(pager_pipe)`: run `cli.pager` under the shell, hand it what the
    /// snippet wrote, and wait for it.
    #[cfg(target_os = "wasi")]
    pub fn sapi_pager_flush(&mut self) {
        self.sapi_pager = None;
    }

    #[cfg(not(target_os = "wasi"))]
    pub fn sapi_pager_flush(&mut self) {
        let Some(buf) = self.sapi_pager.take() else {
            return;
        };
        let Some(pager) = self.ini.get(b"cli.pager".as_slice()).cloned() else {
            return;
        };
        use std::io::Write;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::process::CommandExt;
        let mut child = match std::process::Command::new("/bin/sh")
            // popen() runs `execl("/bin/sh", "sh", "-c", ...)`: the shell's
            // own diagnostics name it "sh"
            .arg0("sh")
            .arg("-c")
            .arg(std::ffi::OsStr::from_bytes(pager.as_bytes()))
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => return,
        };
        if let Some(mut w) = child.stdin.take() {
            let _ = w.write_all(&buf);
        }
        let _ = child.wait();
    }

    /// Write into buffer `above - 1`, or to stdout when that buffer is gone.
    /// A flushed handler's output is written like any other: the receiving
    /// buffer runs its own chunk check (main/output.c:php_output_op).
    fn output_write_below(&mut self, above: usize, b: &[u8]) {
        let Some(level) = above.checked_sub(1).filter(|_| !self.ob.is_empty()) else {
            self.sapi_write(b);
            return;
        };
        let level = level.min(self.ob.len() - 1);
        self.ob_append(level, b);
        if self.ob[level].chunk_size > 0 && self.ob[level].data.len() >= self.ob[level].chunk_size {
            self.ob_flush_level(level, OB_WRITE);
        }
    }

    /// Run one handler over its buffer and pass the result down
    /// (`php_output_op`'s PHP_OUTPUT_HANDLER_WRITE pass, main/output.c:1118).
    fn ob_write_down(&mut self, level: usize) {
        let data = std::mem::take(&mut self.ob[level].data);
        let out = self.ob_apply_handler(level, &data, OB_WRITE);
        self.output_write_below(level, out.as_deref().unwrap_or(&data));
    }

    /// `sapi_header_op` for the CLI: validate the line and keep the
    /// Content-Type side effect. The CLI's header handler returns 0, so the
    /// line is dropped and `headers_list()` stays empty. The cli-server SAPI's
    /// handler keeps every line (`sapi_header_add_op`), so the same call
    /// records it in `headers` for that mode.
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
        let keep = self.sapi_header_keep;
        let replace = self.sapi_header_replace;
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
            // SG(sapi_headers).http_status_line: the line replaces the status
            self.status_line = Some(line.to_vec());
            return true;
        }
        let mut stored = line.to_vec();
        if let Some(colon) = line.iter().position(|&c| c == b':') {
            let name = &line[..colon];
            if name.eq_ignore_ascii_case(b"Content-Type") {
                let mimetype = line[colon + 1..]
                    .iter()
                    .position(|&c| c != b' ')
                    .map_or(&b""[..], |i| &line[colon + 1 + i..]);
                if self.mimetype.is_none() {
                    self.mimetype = Some(ZStr::from_slice(mimetype));
                }
                self.send_default_content_type = false;
            } else if name.eq_ignore_ascii_case(b"Location") {
                // sapi_header_op: a redirect status if none is set yet
                if !(300..=399).contains(&self.response_code) && self.response_code != 201 {
                    self.response_code = if self.proto_num > 1000
                        && self.request_method != b"HEAD"
                        && self.request_method != b"GET"
                    {
                        303
                    } else {
                        302
                    };
                }
            } else if name.eq_ignore_ascii_case(b"WWW-Authenticate") {
                self.response_code = 401;
            } else if name.eq_ignore_ascii_case(b"Content-Length") {
                // req #44164: the script cannot know the compressed size, so a
                // runtime ini change disables zlib output compression
                #[cfg(feature = "ext-zlib")]
                if self.extension_registry().builtin_enabled(b"zlib") {
                    self.ext.output_compression_default = 0;
                    self.ext.output_compression = 0;
                    self.ini
                        .insert(ZStr::from("zlib.output_compression"), ZStr::from("0"));
                }
            }
        }
        #[cfg(feature = "ext-xdebug")]
        let observe = self.ext.xdebug.is_some();
        #[cfg(not(feature = "ext-xdebug"))]
        let observe = false;
        if keep || observe {
            // sapi_header_op: a Content-Type that gains the default charset is
            // rebuilt as "Content-type: <mimetype>"; otherwise it is kept as is
            if let Some(colon) = stored.iter().position(|&c| c == b':')
                && stored[..colon].eq_ignore_ascii_case(b"Content-Type")
            {
                let value = stored[colon + 1..].to_vec();
                if let Some(v) = self.content_type_with_charset(&value) {
                    stored = [b"Content-type: ".as_slice(), &v].concat();
                }
            }
            #[cfg(feature = "ext-xdebug")]
            if let Some(state) = self.ext.xdebug.as_mut() {
                if replace {
                    state.headers.retain(|h| !same_header_name(h, &stored));
                }
                state.headers.push(stored.clone());
            }
            if keep {
                // SAPI_HEADER_REPLACE removes prior lines of the same name.
                if replace {
                    self.headers.retain(|h| !same_header_name(h, &stored));
                }
                self.headers.push(stored);
            }
        }
        true
    }

    /// `sapi_apply_default_charset`: `text/*` without a `charset=` gets the
    /// default charset appended.
    /// `sapi_apply_default_charset`: the mimetype with `;charset=` appended,
    /// or None when it is left alone (not text/, already has a charset).
    fn content_type_with_charset(&mut self, value: &[u8]) -> Option<Vec<u8>> {
        let charset = self
            .ini
            .get(b"default_charset".as_slice())
            .map(|v| v.to_vec())
            .unwrap_or_else(|| b"UTF-8".to_vec());
        let value = &value[value.iter().take_while(|&&c| c == b' ').count()..];
        if charset.is_empty() || !value.starts_with(b"text/") || find_sub(value, b"charset=") {
            return None;
        }
        let mut out = value.to_vec();
        out.extend_from_slice(b";charset=");
        out.extend_from_slice(&charset);
        Some(out)
    }

    /// `sapi_send_headers`: the default Content-type is added to the header
    /// list at send time, so `apache_response_headers()` sees it afterwards.
    pub fn send_default_content_type(&mut self) {
        #[cfg(feature = "ext-xdebug")]
        let observe = self.ext.xdebug.is_some();
        #[cfg(not(feature = "ext-xdebug"))]
        let observe = false;
        if !self.send_default_content_type {
            return;
        }
        self.send_default_content_type = false;
        let charset = self
            .ini
            .get(b"default_charset".as_slice())
            .map_or(&b"UTF-8"[..], |v| v.as_bytes());
        let mimetype = self
            .ini
            .get(b"default_mimetype".as_slice())
            .map_or(&b"text/html"[..], |v| v.as_bytes());
        if mimetype.is_empty() {
            return;
        }
        // SAPI.c retains the type until request shutdown, even when the
        // CLI discards the outgoing header list.
        let mut value = mimetype.to_vec();
        if !charset.is_empty()
            && mimetype
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"text/"))
        {
            value.extend_from_slice(b"; charset=");
            value.extend_from_slice(charset);
        }
        if self.sapi_header_keep || observe {
            let mut ct = b"Content-type: ".to_vec();
            ct.extend_from_slice(&value);
            #[cfg(feature = "ext-xdebug")]
            if let Some(state) = self.ext.xdebug.as_mut() {
                state.headers.push(ct.clone());
            }
            if self.sapi_header_keep {
                self.headers.push(ct);
            }
        }
        self.mimetype = Some(ZStr::new(value));
    }

    /// `header_remove($name)` for the cli-server: drop every line of that name.
    pub fn header_remove_named(&mut self, name: &[u8]) {
        self.headers.retain(|h| !same_header_name(h, name));
    }

    /// Run a buffer's handler over `data` with mode flags.
    /// Returns the handler's output, or `None` when the buffer passes through
    /// unchanged (so the caller keeps its own copy instead of paying for one).
    fn ob_apply_handler(&mut self, level: usize, data: &[u8], mode: i64) -> Option<Vec<u8>> {
        // "URL-Rewriter" is ob_start()'s name for the URL rewriter, which is
        // an internal handler (url_scanner_ex.re)
        if self.ob[level].name.as_bytes() == b"URL-Rewriter" {
            let is_session = self.ob[level].flags & 0x10000 != 0;
            let flush = mode & (OB_FINAL | OB_FLUSH) != 0;
            return Some(crate::builtins::url_scanner::handler(
                data, flush, self, is_session,
            ));
        }
        // the internal iconv handler converts internal -> output encoding
        if self.ob[level].name.as_bytes() == b"ob_iconv_handler" {
            return Some(crate::builtins::iconv::ob_handler(self, data));
        }
        #[cfg(feature = "ext-tidy")]
        if self.ob[level].name.as_bytes() == b"ob_tidyhandler" {
            let first = self.ob[level].flags & 0x100 == 0;
            self.ob[level].flags |= 0x100;
            return if first && mode & OB_FINAL != 0 && self.ext.tidy_clean_output {
                crate::builtins::tidy::output_handler(self, data)
            } else {
                None
            };
        }
        // "zlib output compression" / the ob_gzhandler alias (zlib.c:294)
        #[cfg(feature = "ext-zlib")]
        if self.ob[level].name.as_bytes() == b"zlib output compression"
            || self.ob[level].name.as_bytes() == b"ob_gzhandler"
        {
            let mut flags = mode;
            if self.ob[level].flags & 0x100 == 0 {
                flags |= OB_START;
                self.ob[level].flags |= 0x100;
            }
            let name = self.ob[level].name.clone();
            let mut out = crate::builtins::zlib_ob::stack_handler(self, level, data, flags);
            // an internal handler is a compat wrapper: PHP_OUTPUT_HANDLER_FAILURE
            // passes its buffer through, otherwise the emitted bytes replace it
            if self.ob[level].flags & 0x2000 != 0 {
                self.ob[level].flags &= !0x2000;
                out = data.to_vec();
            }
            let _ = name;
            return Some(out);
        }
        let cb = self.ob[level].callback.clone()?;
        if self.ob[level].disabled {
            return None;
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
        // The handler frame is the one call_value is about to push. A lock
        // error inside it runs with that frame below the builtin's frame, so
        // remember it: freeing the handler drops this closure, not the top
        // frame's `$this` (gh20906).
        let handler_base = self.frames.len();
        let prev_handler = self.ob_handler_frame.replace(handler_base);
        let r = self.call_value(
            &cb,
            vec![Zval::Str(ZStr::new(data.to_vec())), Zval::Long(flags)],
        );
        // only an exception from the handler itself takes the FAILURE path;
        // one raised by the deprecation below still uses the handler's return
        // value (main/output.c:986 keeps `retval`)
        let threw = r.is_none();
        self.ob_handler_frame = prev_handler;
        if self.bailout {
            // a fatal in the handler deactivates output (php_output_deactivate
            // runs before the error): its input never reaches the SAPI
            self.ob_running = was_running;
            self.ob_produced_output = false;
            return Some(Vec::new());
        }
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
        // PHP clears OG(running) here, then reports and disables
        self.ob_running = was_running;
        self.ob.truncate(saved_len.max(level + 1));
        // PHP clears DISABLED again once the handler returns (it is still on
        // the stack), so the next flush runs it once more (main/output.c:986)
        if let Some(b) = self.ob.get_mut(level) {
            b.disabled = false;
        }
        // a handler that threw is disabled (main/output.c: FAILURE): its
        // buffer, plus whatever the exception handler echoed into it, becomes
        // the output. With no execute data (shutdown) that handler runs here,
        // inside call_function's tail (GH-10695)
        if threw {
            if let Some(b) = self.ob.get_mut(level) {
                b.disabled = true;
            }
            if self.in_shutdown {
                let has_handler = !self.exception_handler.is_undef();
                self.uncaught_exception();
                if !has_handler {
                    // exception_error prints the report into the buffer
                    // that is still active, then bails out: the buffer is
                    // dropped, report included (main.c:1987)
                    self.ob.clear();
                    return Some(Vec::new());
                }
            }
            let mut out = data.to_vec();
            if let Some(b) = self.ob.get_mut(level) {
                out.extend_from_slice(&std::mem::take(&mut b.data));
            }
            return Some(out);
        }
        if self.bailout || self.delayed_oom.is_some() {
            if let Some(b) = self.ob.get_mut(level) {
                b.disabled = true;
            }
            let mut out = data.to_vec();
            if let Some(b) = self.ob.get_mut(level) {
                out.extend_from_slice(&std::mem::take(&mut b.data));
            }
            return Some(out);
        }
        match r {
            Some(Zval::Bool(false)) => None,
            Some(v) => Some(self.zval_to_bytes_silent(&v)),
            None => Some(Vec::new()),
        }
    }

    pub fn ob_flush_level(&mut self, level: usize, mode: i64) {
        let data = std::mem::take(&mut self.ob[level].data);
        let out = self.ob_apply_handler(level, &data, mode);
        self.output_write_below(level, out.as_deref().unwrap_or(&data));
    }

    /// Discard a buffer after notifying its handler of a clean operation.
    pub fn ob_clean_level(&mut self, level: usize) {
        let data = std::mem::take(&mut self.ob[level].data);
        self.ob_apply_handler(level, &data, OB_CLEAN);
    }

    /// Pop the top buffer, optionally flushing its contents down.
    pub fn ob_end(&mut self, flush: bool) -> Option<ByteBuffer> {
        let level = self.ob.len().checked_sub(1)?;
        let data = std::mem::take(&mut self.ob[level].data);
        let out = self.ob_apply_handler(level, &data, OB_FINAL | if flush { 0 } else { OB_CLEAN });
        self.ob.pop();
        if flush {
            self.output_write_below(level, out.as_deref().unwrap_or(&data));
        }
        Some(data)
    }

    pub fn ob_start(&mut self, callback: Option<Zval>, chunk_size: usize, flags: i64, name: ZStr) {
        // php_output_handler_init allocates PHP_OUTPUT_HANDLER_INITBUF_SIZE
        // (chunk_size) up front, which the memory_limit count includes
        let init = if chunk_size > 0 {
            chunk_size.div_ceil(0x1000) * 0x1000
        } else {
            0x4000
        };
        // `php_output_handler_init`: a raw `emalloc`, no string header
        self.ob.push(ObBuffer {
            data: ByteBuffer::with_raw_capacity(init),
            callback,
            chunk_size,
            flags: flags as i32,
            name,
            disabled: false,
            #[cfg(feature = "ext-zlib")]
            gz_ctx: None,
        });
    }

    /// `php_output_end_all` (main/output.c:326).
    pub fn ob_end_all(&mut self) {
        while let Some(level) = self.ob.len().checked_sub(1) {
            let data = std::mem::take(&mut self.ob[level].data);
            let out = self.ob_apply_handler(level, &data, OB_FINAL);
            // an exception nobody consumed bailed out of
            // `php_output_stack_pop`, dropping every remaining buffer, the one
            // that holds the report included (main.c:1987)
            if self.exception.is_some() || self.bailout {
                self.ob.clear();
                break;
            }
            self.ob.pop();
            self.output_write_below(level, out.as_deref().unwrap_or(&data));
        }
        let _ = self.out.flush();
    }

    /// `php_output_discard_all`: a memory_limit bailout throws the buffers
    /// away instead of flushing them (main.c:1406).
    pub fn ob_discard_all(&mut self) {
        self.ob.clear();
    }

    /// Discard output buffers only when no output handler is currently running
    /// (`OG(running) == NULL`). An active handler flushes its pending buffer
    /// together with the OOM diagnostic on unwind (GH-25304).
    pub fn ob_discard_unlocked(&mut self) {
        if !self.ob_running {
            self.ob_discard_all();
        }
    }
}

/// `sapi_remove_header`'s name test: `Name:` matches case-insensitively.
fn same_header_name(a: &[u8], b: &[u8]) -> bool {
    let name = |h: &[u8]| match h.iter().position(|&c| c == b':') {
        Some(i) => h[..i].to_vec(),
        None => h.to_vec(),
    };
    name(a).eq_ignore_ascii_case(&name(b))
}

fn find_sub(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod output_buffer_tests {
    use super::*;

    #[test]
    fn raw_buffer_growth_does_not_reclassify_the_next_string_header() {
        let mut vm = Vm::new();
        vm.ob_start(None, 0, 112, ZStr::from("default output handler"));
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let ordinary = ZStr::new(Vec::new());
        let ordinary_charge = crate::mem::usage_now() - before;
        drop(ordinary);
        vm.output_write(&[b'x'; 17000]);
        assert_eq!(vm.ob[0].data.capacity(), 32768);
        let before = crate::mem::usage_now();
        let following = ZStr::new(Vec::new());
        assert_eq!(crate::mem::usage_now() - before, ordinary_charge);
        drop(following);
        vm.ob_discard_all();
    }

    #[test]
    fn returned_output_payload_cannot_debit_a_later_request() {
        let mut vm = Vm::new();
        vm.ob_start(None, 0, 112, ZStr::from("default output handler"));
        vm.output_write(b"retained output");
        let old = vm.ob_end(false).unwrap();
        let capacity = old.capacity();
        drop(vm);
        crate::mem::reset_request();
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        crate::mem::raw_next();
        let current = crate::byte_buffer::ByteBuffer::with_capacity(capacity);
        let live = crate::mem::usage_now();
        assert!(live > before);
        assert_eq!(&old[..], b"retained output");
        drop(old);
        assert_eq!(crate::mem::usage_now(), live);
        drop(current);
        assert_eq!(crate::mem::usage_now(), before);
    }
}
