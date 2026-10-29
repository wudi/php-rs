# tests/lang drive — agent-a6f46936cbbf8aa79

Baseline on master (measured, `--set-timeout 10`): 275 passed / 6 failed / 13 skipped.

| Test | Cause | State |
|------|-------|-------|
| `foreachLoop.006.phpt` | `foreach ($a as &$k => $v)`: key-by-ref was dropped by the parser | **fixed** |
| `bug20175.phpt` | `$x =& f()` with a by-value return rebound the slot instead of assigning through it | **fixed** |
| `bug21820.phpt` | parser message lacks bison's `, expecting ...` clause | pending |
| `bug28213.phpt` | backtrace omits the `include()` pseudo frame for a nested/internal caller | pending |
| `bug35176.phpt` | `html_errors` docref link for `require_once`; quotes escaped in the fatal | pending |
| `045.phpt` | no `max_execution_time` subsystem | deferred to TODO.md |

Gate counts after the first two fixes: cargo test 106 passed / 1 ignored,
tests/run.sh 550 passed / 0 failed, cargo build 0 warnings.
