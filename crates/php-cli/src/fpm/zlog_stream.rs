//! `zlog_stream` (sapi/fpm/fpm/zlog.c) — the formatter the master runs over a
//! child's stdout/stderr pipe.
//!
//! The stream builds one line at a time. `append` copies text in, and when the
//! next part would cross `log_limit` it closes the line (quote, suffix,
//! newline) and starts a new one with the same prefix, which is what makes a
//! long message appear as several `WARNING: [pool …] …` lines. `finish`
//! closes whatever is left and adds the final suffix (`", pipe is closed"`),
//! splitting it onto two lines when it does not fit
//! (`zlog_stream_finish_buffer_suffix`).
//!
//! Both of the C paths are here because they differ by one byte at the
//! boundary: the buffered one (`log_buffering = yes`, or an external logger)
//! treats `required == limit` as over the limit, the direct one writes exactly
//! to the limit and continues on the next line. Everything is appended to
//! `out` as a byte stream, so the caller sees the same bytes the child's pipe
//! produced.

/// `struct zlog_stream`'s settings plus the bytes produced so far.
pub struct Stream {
    pub limit: usize,
    /// `[time] LEVEL: `, supplied by the logger
    pub prefix: String,
    /// `[pool X] child PID said into stderr: `
    pub msg_prefix: String,
    /// `zlog_stream_set_msg_quoting`
    pub quote: bool,
    /// `zlog_stream_set_msg_suffix`'s (suffix, final_suffix)
    pub suffix: String,
    pub final_suffix: String,
    /// `log_buffering` (or an external logger, which FPM always installs)
    pub use_buffer: bool,
    /// `zlog_stream_set_msg_quoting` only applies when decorating
    pub decorate: bool,
    pub wrap: bool,
    /// The bytes this stream has produced.
    pub out: Vec<u8>,
    buf: Vec<u8>,
    /// `stream->len`
    len: usize,
    pub full: bool,
    pub over_limit: bool,
    pub finished: bool,
}

impl Stream {
    pub fn new(limit: usize, use_buffer: bool, decorate: bool) -> Stream {
        Stream {
            limit,
            prefix: String::new(),
            msg_prefix: String::new(),
            quote: false,
            suffix: String::new(),
            final_suffix: String::new(),
            use_buffer,
            decorate,
            wrap: true,
            out: Vec::new(),
            buf: Vec::new(),
            len: 0,
            full: false,
            over_limit: false,
            finished: false,
        }
    }

    /// `zlog_stream_start`
    fn start(&mut self) {
        self.finished = false;
        self.len = 0;
        self.buf.clear();
        self.full = false;
        self.over_limit = false;
    }

    /// `zlog_stream_prefix_ex`: the line's fixed head.
    fn prefix_ex(&mut self) {
        if !self.use_buffer && !self.wrap {
            // the direct path writes the prefix itself
            return;
        }
        self.buf.clear();
        self.buf.extend_from_slice(self.prefix.as_bytes());
        if self.decorate {
            self.buf.extend_from_slice(self.msg_prefix.as_bytes());
            if self.quote {
                self.buf.push(b'"');
            }
        }
        self.len = self.buf.len();
    }

    fn reserved_len(&self) -> usize {
        self.len + self.suffix.len() + usize::from(self.quote)
    }

    /// `zlog_stream_str`
    pub fn append(&mut self, text: &str) {
        self.append_bytes(text.as_bytes());
    }

    /// `zlog_stream_str` over raw bytes (a pipe read is not necessarily UTF-8)
    pub fn append_bytes(&mut self, text: &[u8]) {
        if text.is_empty() || self.full {
            return;
        }
        if self.finished {
            self.start();
        }
        if self.use_buffer {
            self.buf_append(text);
        } else {
            self.direct_write(text);
        }
    }

    /// `zlog_stream_buf_append` (zlog.c:481)
    fn buf_append(&mut self, text: &[u8]) {
        if self.len == 0 {
            self.prefix_ex();
        }
        let reserved = self.reserved_len();
        let required = reserved + text.len();
        let over = required >= self.limit;
        let available = if over {
            self.limit.saturating_sub(reserved + 1)
        } else {
            text.len()
        };
        let take = available.min(text.len());
        self.buf.extend_from_slice(&text[..take]);
        self.len = self.buf.len();
        if over {
            self.over_limit = true;
        } else {
            return;
        }
        if self.wrap {
            self.close_line();
            self.buf_flush();
            self.prefix_ex();
            self.buf_append(&text[take..]);
            return;
        }
        // `zlog_truncate_buf(buf, stream->len, 0)`, then full
        let keep = self.limit.saturating_sub(4);
        self.buf.truncate(keep);
        self.buf.extend_from_slice(b"...");
        self.len = self.buf.len();
        self.full = true;
    }

    /// The closing quote and the wrap suffix a decorated line carries before
    /// it is flushed (`zlog_stream_buf_append` / `finish`).
    fn close_line(&mut self) {
        if self.decorate && self.quote {
            self.buf.push(b'"');
        }
        if !self.suffix.is_empty() {
            self.buf.extend_from_slice(self.suffix.as_bytes());
        }
        self.len = self.buf.len();
    }

    /// `zlog_stream_buf_flush`: one finished line plus its newline.
    fn buf_flush(&mut self) {
        self.out.extend_from_slice(&self.buf[..self.len]);
        self.out.push(b'\n');
        self.buf.clear();
        self.len = 0;
    }

    /// `zlog_stream_unbuffered_write` (zlog.c:347): the direct path writes
    /// bytes straight to `out`. The prefix goes out once at the start of the
    /// line (`prefix_ex`); `len` is the running line length, and a later call
    /// on the same line only writes its own text.
    fn direct_write(&mut self, text: &[u8]) {
        if self.len == 0 {
            // prefix_ex (direct form): the prefix itself is written now
            self.out.extend_from_slice(self.prefix.as_bytes());
            let mut plen = self.prefix.len();
            if self.decorate {
                self.out.extend_from_slice(self.msg_prefix.as_bytes());
                plen += self.msg_prefix.len();
                if self.quote {
                    self.out.push(b'"');
                    plen += 1;
                }
            }
            self.len = plen;
        }
        let reserved = self.reserved_len();
        let required = reserved + text.len();
        if required >= self.limit {
            if self.wrap {
                let newline = required > self.limit;
                let available = self.limit.saturating_sub(reserved + 1);
                let take = available.min(text.len());
                self.out.extend_from_slice(&text[..take]);
                if newline {
                    if self.decorate && self.quote {
                        self.out.push(b'"');
                    }
                    if !self.suffix.is_empty() {
                        self.out.extend_from_slice(self.suffix.as_bytes());
                    }
                    self.out.push(b'\n');
                }
                self.len = 0;
                self.buf.clear();
                self.direct_write(&text[take..]);
                return;
            }
            // no wrapping in direct mode: write what fits and stop
            self.full = true;
            if required == self.limit {
                self.out.extend_from_slice(text);
                self.len = 0;
                self.buf.clear();
                return;
            }
            let keep = self.limit.saturating_sub(self.len + 3);
            self.out.extend_from_slice(&text[..keep.min(text.len())]);
            self.out.extend_from_slice(b"...");
            self.len = 0;
            self.buf.clear();
            return;
        }
        self.out.extend_from_slice(text);
        self.len += text.len();
    }

    /// `zlog_stream_finish` (zlog.c:887)
    pub fn finish(&mut self) {
        if self.finished || self.len == 0 {
            return;
        }
        if self.use_buffer {
            if self.decorate {
                self.finish_buffer_suffix();
            }
            self.buf_flush();
        } else if self.decorate {
            self.finish_direct_suffix();
        } else {
            self.out.push(b'\n');
        }
        self.len = 0;
        self.buf.clear();
        self.finished = true;
    }

    /// `zlog_stream_buf_copy_char`/`copy_cstr`: append and keep `len` in sync
    /// (the C helpers advance `stream->len`; a bare `buf.push` would leave
    /// `len` stale and `buf_flush` would truncate the suffix off).
    fn buf_copy(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
        self.len = self.buf.len();
    }

    /// `zlog_stream_finish_buffer_suffix` (zlog.c:819): the closing quote, the
    /// wrap suffix, and the final suffix that may split across the limit.
    fn finish_buffer_suffix(&mut self) {
        if self.quote {
            self.buf_copy(b"\"");
        }
        if !self.suffix.is_empty() {
            let s = self.suffix.clone();
            self.buf_copy(s.as_bytes());
        }
        if !self.final_suffix.is_empty() {
            if self.buf.len() + self.final_suffix.len() >= self.limit {
                let wrap = self.buf.len() + self.final_suffix.len() + 1 - self.limit;
                let keep = self.final_suffix.len().saturating_sub(wrap);
                let fs = self.final_suffix.clone();
                self.buf_copy(&fs.as_bytes()[..keep]);
                self.buf_flush();
                // the continuation carries only the bare prefix, no quote
                self.buf.clear();
                self.buf.extend_from_slice(self.prefix.as_bytes());
                if self.decorate {
                    self.buf.extend_from_slice(self.msg_prefix.as_bytes());
                }
                self.len = self.buf.len();
                self.buf_copy(&fs.as_bytes()[keep..]);
            } else {
                let fs = self.final_suffix.clone();
                self.buf_copy(fs.as_bytes());
            }
        }
    }

    /// `zlog_stream_finish_direct_suffix` (zlog.c:852): the same close, but
    /// straight to `out` because the direct path is unbuffered.
    fn finish_direct_suffix(&mut self) {
        if self.quote {
            self.out.push(b'"');
            // `zlog_stream_finish_direct_suffix` counts the closing quote in
            // `len` before deciding whether the final suffix still fits
            self.len += 1;
        }
        if !self.suffix.is_empty() {
            self.out.extend_from_slice(self.suffix.as_bytes());
            self.len += self.suffix.len();
        }
        if !self.final_suffix.is_empty() {
            if self.len + self.final_suffix.len() >= self.limit {
                let wrap = self.len + self.final_suffix.len() + 1 - self.limit;
                let keep = self.final_suffix.len().saturating_sub(wrap);
                self.out
                    .extend_from_slice(&self.final_suffix.as_bytes()[..keep]);
                self.out.push(b'\n');
                self.out.extend_from_slice(self.prefix.as_bytes());
                if self.decorate {
                    self.out.extend_from_slice(self.msg_prefix.as_bytes());
                }
                self.out
                    .extend_from_slice(&self.final_suffix.as_bytes()[keep..]);
                self.out.push(b'\n');
            } else {
                self.out.extend_from_slice(self.final_suffix.as_bytes());
                self.out.push(b'\n');
            }
        } else {
            self.out.push(b'\n');
        }
    }
}
