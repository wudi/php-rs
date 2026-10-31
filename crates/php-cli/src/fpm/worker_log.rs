//! `fpm_stdio_child_said`'s decorator, applied to a worker's stderr when
//! `catch_workers_output = yes`.
//!
//! The reference reads the worker's stderr pipe and turns every newline-
//! terminated chunk into a WARNING line, prefixed
//! `[pool <name>] child <pid> said into stderr: ` and quoted, with a
//! `, pipe is closed` final suffix on the line still open when the pipe ends.
//! Because the "children" are threads here, the pid is the process pid.
//!
//! shortcut: the log_limit truncation and the wrapped-message splitting
//! (`zlog_stream`) are not modelled; lines are logged whole. Upgrade when a
//! `log-*-limit-*` test needs the exact split.

use super::conf::level;
use super::server::Pool;

pub fn emit(pool: &Pool, cfg: &super::conf::PoolConfig, err: &[u8]) {
    let pid = std::process::id();
    if !cfg.decorate_workers_output {
        // `zlog_stream_set_decorating(0)`: the worker's stderr passes through
        // as it is, one finished stream per line
        for line in err.split_inclusive(|&b| b == b'\n') {
            let text = String::from_utf8_lossy(line);
            let text = text.strip_suffix('\n').unwrap_or(&text);
            if !text.is_empty() {
                pool.shared.log.raw(text);
            }
        }
        return;
    }
    let mut lines: Vec<&[u8]> = err.split_inclusive(|&b| b == b'\n').collect();
    let ends_nl = err.ends_with(b"\n");
    if ends_nl {
        lines.pop();
    }
    let last = lines.len().saturating_sub(1);
    for (i, line) in lines.iter().enumerate() {
        let text = String::from_utf8_lossy(line);
        let text = text.strip_suffix('\n').unwrap_or(&text);
        let mut msg = format!(
            "[pool {}] child {} said into stderr: \"{}\"",
            cfg.name, pid, text
        );
        if i == last && !ends_nl {
            msg.push_str(", pipe is closed");
        }
        pool.shared.log.log(level::WARNING, &msg);
    }
    // nothing to log, but the pipe closed: the reference's empty-stream case
    if lines.is_empty() && !ends_nl {
        pool.shared.log.log(
            level::WARNING,
            &format!(
                "[pool {}] child {} said into stderr: \"\", pipe is closed",
                cfg.name, pid
            ),
        );
    }
}
