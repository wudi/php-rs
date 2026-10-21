//! Output layer (`main/output.c`): buffering levels and the real stdout.

use std::io::Write;

use super::{ObBuffer, Vm};
use crate::zval::{ZStr, Zval};

/// ob handler flags (PHP_OUTPUT_HANDLER_*)
pub const OB_START: i64 = 1;
pub const OB_WRITE: i64 = 0;
pub const OB_FLUSH: i64 = 4;
pub const OB_CLEAN: i64 = 2;
pub const OB_FINAL: i64 = 8;

impl Vm {
    pub fn output_write(&mut self, b: &[u8]) {
        if b.is_empty() {
            return;
        }
        match self.ob.last_mut() {
            // php_output_op drops output produced by a running handler, and
            // reports it instead (main/output.c:990)
            Some(_) if self.ob_running => self.ob_produced_output = true,
            Some(buf) => {
                buf.data.extend_from_slice(b);
                if buf.chunk_size > 0 && buf.data.len() >= buf.chunk_size {
                    let lvl = self.ob.len() - 1;
                    self.ob_flush_level(lvl, OB_WRITE);
                }
            }
            None if self.ob_running => self.ob_produced_output = true,
            None => {
                let _ = self.out.write_all(b);
                // plain_wrapper writes are unbuffered: each output call is
                // visible immediately (stderr/other processes interleave)
                let _ = self.out.flush();
            }
        }
    }

    /// Write directly to the next level down (or stdout).
    fn output_write_below(&mut self, level: usize, b: &[u8]) {
        // the buffer stack may have been torn down by a fatal inside a handler
        match self.ob.get_mut(level.wrapping_sub(1)).filter(|_| level > 0) {
            Some(buf) => buf.data.extend_from_slice(b),
            None => {
                let _ = self.out.write_all(b);
            }
        }
    }

    /// Run a buffer's handler over `data` with mode flags.
    fn ob_apply_handler(&mut self, level: usize, data: Vec<u8>, mode: i64) -> Vec<u8> {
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
        self.ob_running = was_running;
        self.ob.truncate(saved_len.max(level + 1));
        if self.ob_produced_output {
            self.ob_produced_output = false;
            let name = self.ob.get(level).map(|b| b.name.clone());
            if let Some(name) = name {
                self.ob[level].disabled = true;
                self.deprecated(format!(
                    "main(): Producing output from user output handler {} is deprecated",
                    name.to_string_lossy()
                ));
            }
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
        });
    }

    /// Flush every buffer at shutdown (`php_output_end_all`).
    pub fn ob_end_all(&mut self) {
        while !self.ob.is_empty() {
            self.ob_end(true);
        }
        let _ = self.out.flush();
    }
}
