# PROGRESS

## Execution-timeout subsystem (max_execution_time / set_time_limit / hard_timeout)

Status: implemented and verified against /opt/homebrew/bin/php -n.

- `crates/php-engine/src/timer.rs`: background timer thread + atomics; the
  dispatch loop polls every 1024 ops through a local countdown.
- `set_time_limit()` now alters `max_execution_time` through `ini_set_impl`,
  so `OnUpdateTimeout` re-arms.
- Shutdown: destructors and shutdown functions run under the hard timer; the
  second `045.phpt` message and `_exit(124)` both match the reference.
- Suites: cargo test 107/1 passed, tests/run.sh 558/0 with the four new cases
  (554/0 on master), Zend/tests 3648/1044 unchanged.
