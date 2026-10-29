# tests/lang drive — agent-a6f46936cbbf8aa79

Baseline on master (measured, `--set-timeout 10 -P tests/lang/`): 275 passed / 6 failed / 13 skipped.

| Test | Cause | State |
|------|-------|-------|
| `foreachLoop.006.phpt` | `foreach ($a as &$k => $v)`: the parser dropped the ampersand on the key | **fixed** |
| `bug20175.phpt` | `$x =& f()` with a by-value return rebound the slot instead of assigning through it | **fixed** |
| `bug28213.phpt` | backtrace omitted the `include()` pseudo frame for a top-level (nested) call on an include op | **fixed** |
| `bug35176.phpt` | `html_errors`: missing docref link, wrong visible text, and `&#039;` in fatals | **fixed** |
| `bug21820.phpt` | parser message lacks bison's `, expecting ...` clause | open — see TODO |
| `045.phpt` | no `max_execution_time` subsystem | deferred — see TODO |

Nesting diagnostics moved from a parser-side bracket sweep into the scanner
(`report_bad_nesting` / `check_nesting_at_end`), which is where Zend raises them.

## Gate counts (final)

- `cargo build --release`: 0 warnings
- `cargo test`: 106 passed / 1 ignored
- `tests/run.sh`: 553 passed / 0 failed
- `Zend/tests`: 3646 passed / 1046 failed (baseline 3608 / 1061)
- `tests/lang`: 279 passed / 2 failed / 13 skipped
