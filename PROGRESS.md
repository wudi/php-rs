# PROGRESS

## Execution-timeout subsystem (max_execution_time / set_time_limit / hard_timeout)

Status: implemented and verified against `/opt/homebrew/bin/php -n`.

- `crates/php-engine/src/timer.rs`: a background timer thread owns the
  deadline; it only writes atomics plus a published `(file, line)`. The
  dispatch loop polls through a local countdown (`POLL_INTERVAL` = 1024), so an
  unarmed request pays no atomic and no lock per opcode.
- `set_time_limit()` is Zend's: it alters `max_execution_time` through
  `ini_set_impl`, so `OnUpdateTimeout` re-arms / disarms. `hard_timeout`
  (default 2, `PHP_INI_SYSTEM`) is declared and wired.
- Shutdown: destructors and shutdown functions still run, under the hard timer
  `zend_timeout_handler` re-arms, so `045.phpt` prints the message twice and
  matches byte for byte; the `N+M seconds exceeded (terminated)` line and
  `_exit(124)` are implemented from the timer thread.
- Verified: 045.phpt, `-d max_execution_time=1 -r 'while(true);'` (fires at
  ~1.05 s wall clock, exit 255), `set_time_limit(0)`, `set_time_limit(-1)`,
  a fast script, sleep past the limit, shutdown loops, `ini_restore`, and
  destructor loops — all byte-identical with exit status to the reference.
- Suites: `cargo test` 107 passed / 1 ignored; `tests/run.sh` 554 -> 558
  passed / 0 failed (four new cases); `Zend/tests` 3648 / 1045 unchanged.

Remaining (`TODO.md` P0.12): only the opcode loop, the return from an internal
call and the sleeping builtins poll the deadline, so a script blocked inside
another long builtin answers a soft timeout through the hard timer's
`(terminated)` message.
