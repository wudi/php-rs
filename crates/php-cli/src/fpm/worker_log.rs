//! `fpm_stdio_child_said` (sapi/fpm/fpm/fpm_stdio.c): the master reads a
//! child's stdout/stderr pipe and turns it into log lines.
//!
//! A newline finishes the current line. The flush command
//! `"\0fscf"` (stdout/stderr are pipes, so a `fflush` on either becomes this
//! marker) also finishes the line and is consumed. Everything else is copied
//! into a [`Stream`], which adds the prefix to every line it starts and
//! applies `log_limit`.
//!
//! The reference reads 1023 bytes at a time into a stack buffer and keeps the
//! command's position across reads (`cmd_pos`); the buffer size is what decides
//! where a long message splits, and some tests are written around that split,
//! so the reads are modeled as the same fixed-size chunks.

use super::conf::PoolConfig;
use super::logger::Log;
use super::server::Pool;
use super::zlog_stream::Stream;

/// `FPM_STDIO_CMD_FLUSH` including its trailing NUL
const CMD_FLUSH: &[u8] = b"\0fscf\0";
/// `char buf[1024]`, read with `sizeof(buf) - 1`
const READ_SIZE: usize = 1023;

/// Feed one worker's stderr (or stdout) through the pipe reader.
pub fn emit(pool: &Pool, cfg: &PoolConfig, is_stdout: bool, data: &[u8], pipe_closed: bool) {
    let s = child_said(&pool.shared.log, cfg, data, is_stdout, pipe_closed);
    if cfg.decorate_workers_output {
        // The decorated lines already carry the timestamp and level the
        // stream added, so they go through the log verbatim (no extra prefix).
        pool.shared.log.raw_lines(&s.out);
    } else {
        for line in s.out.split_inclusive(|&b| b == b'\n') {
            let text = String::from_utf8_lossy(line);
            let text = text.strip_suffix('\n').unwrap_or(&text);
            if !text.is_empty() {
                pool.shared.log.raw(text);
            }
        }
    }
}

/// The event handler over `data`, appending finished lines to `out`.
fn child_said(
    log: &Log,
    cfg: &PoolConfig,
    data: &[u8],
    is_stdout: bool,
    pipe_closed: bool,
) -> Stream {
    let limit = log.limit() as usize;
    let decorate = cfg.decorate_workers_output;
    let mut s = Stream::new(
        limit,
        log.buffering.load(std::sync::atomic::Ordering::Relaxed),
        decorate,
    );
    // a child's line is already prefixed by the child itself (`NOTICE: ...`
    // for error_log); the master adds only the time and the level
    s.prefix = if decorate {
        format!("{}WARNING: ", crate::fpm::logger::timestamp(false))
    } else {
        String::new()
    };
    // `zlog_stream_set_msg_prefix` snprintfs into a 512-byte buffer and then
    // keeps `min(written, min(511, log_limit/2))` bytes. A 600-byte pool name
    // therefore stops at 511 (`[pool ` + 505 p's) before the opening quote.
    let which = if is_stdout { "stdout" } else { "stderr" };
    let full = format!(
        "[pool {}] child {} said into {which}: ",
        cfg.name,
        std::process::id()
    );
    let cap = (512usize - 1).min(limit / 2);
    let n = full.len().min(cap);
    s.msg_prefix = String::from_utf8_lossy(&full.as_bytes()[..n]).into_owned();
    s.quote = decorate;
    // The `, pipe is closed` suffix is attached only when the pipe hits EOF,
    // after newlines and the flush marker have already closed their lines.
    s.final_suffix = String::new();
    let mut cmd_pos = 0usize;
    for chunk in data.chunks(READ_SIZE) {
        let mut start = 0usize;
        if cmd_pos > 0 {
            let rest = &CMD_FLUSH[cmd_pos..];
            if rest.len() <= chunk.len() && chunk.starts_with(rest) {
                s.finish();
                start = rest.len();
            } else {
                s.append_bytes(&CMD_FLUSH[..cmd_pos]);
            }
            cmd_pos = 0;
        }
        let mut pos = start;
        while pos < chunk.len() {
            match chunk[pos] {
                b'\n' => {
                    s.append_bytes(&chunk[start..pos]);
                    s.finish();
                    start = pos + 1;
                }
                0 => {
                    if pos + CMD_FLUSH.len() <= chunk.len() {
                        if &chunk[pos..pos + CMD_FLUSH.len()] == CMD_FLUSH {
                            s.append_bytes(&chunk[start..pos]);
                            s.finish();
                            start = pos + CMD_FLUSH.len();
                            pos = start - 1;
                        }
                    } else if chunk[pos..] == CMD_FLUSH[..chunk.len() - pos] {
                        // the command straddles two reads; `goto stdio_read`
                        // skips the trailing copy, so `start` moves past it
                        cmd_pos = chunk.len() - pos;
                        s.append_bytes(&chunk[start..pos]);
                        start = chunk.len();
                        break;
                    }
                }
                _ => {}
            }
            pos += 1;
        }
        if start < pos {
            s.append_bytes(&chunk[start..pos]);
        }
    }
    if pipe_closed {
        s.final_suffix = ", pipe is closed".to_string();
    }
    // a stream switch (stdout then stderr) and EOF both close a line that
    // never saw a newline. The suffix is set only for the real close.
    s.finish();
    s
}
