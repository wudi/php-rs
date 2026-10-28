# Core-language conformance from Zend/tests

Oracle: `/Users/eagle/Sourcecode/php-src/Zend/tests` (5331 .phpt files), always
compared against `/opt/homebrew/bin/php -n` with `scripts/phpt.py`.

Baseline measured on this worktree at master @ 2f9678a:

| verdict | count |
|---|---|
| passed | 3433 |
| failed | 1233 |
| skipped | 120 |
| stale | 545 |

## Slice 1 — fiber stack limit is only installed on first entry

`Fiber::suspend()` + `Fiber::resume()` runs the fiber again with the *resumer's*
`EG(stack_limit)` still in effect, because the fiber entry closure sets the
fiber stack limit once, on first entry. Any call after the resume then compares
the fiber's native stack pointer against the main thread's limit and reports

    Maximum call stack size of N bytes (zend.max_allowed_stack_size - zend.reserved_stack_size) reached. Infinite recursion?

Zend saves `EG(stack_base)`/`EG(stack_limit)` in `zend_fiber_save_vm_state` and
restores them on every context switch (`zend_fibers.c:135`, `:152`). Store the
limit on `FiberData` after each resume and re-install it before the next one.

Cases: 24 of `Zend/tests/fibers` (52 -> 28 failures there), plus
`generators/gh15275-002.phpt`, `gh19326.phpt`. 26 total.

Running total: failed 1233 -> (measure after this commit).
