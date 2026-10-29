# PROGRESS — Zend/tests failure reduction (worktree agent-aa658d96)

Base: master `44808e8`. Build dir `_t` (never the worktree `target/`).

## Baseline (measured at base, not quoted)

`Zend/tests`: **3685 passed / 1015 failed / 126 skipped / 585 stale**.

## Fixed so far

| cluster | fix | recovered |
|---|---|---|
| implicit return vs. non-void return types | `VERIFY_RETURN_TYPE` now also fires for `mixed` and nullable types (`zend_execute.c:1501`, `zend_compile.c:2705`); the opcode carries the closing brace's line | 19 |
| `is_callable([$closure, "__invoke"])` | `method_callable` consults the object's `get_method` handler before falling back to `__call` (`zend_API.c:4013`) | 4 |
| `#[\Attribute]` flag validation | `ZEND_ATTRIBUTE_FLAGS` is `(1<<8)-1`, not `(1<<7)-1`; `IS_REPEATABLE` was rejected | 7 |
| `Generator::getReturn()` before the first resume | start the generator first (`zend_generators.c:1090`) | 4 |

Counts after this batch: **3702 passed / 997 failed** (from the full re-measure).

## Open clusters (measured, not yet fixed)

- lazy objects — ~225 failures. Whole subsystem (`newLazyGhost`/`newLazyProxy`/`resetAsLazyGhost`); defer.
- parser `, expecting …` suffix — ~69 failures. Another agent owns `crates/php-parser/`.
- property hooks ref semantics — ~14 failures ("Indirect modification ..." vs
  "Cannot assign by reference to overloaded object").
- flexible heredoc indentation errors — ~16 failures; the scanner accepts bodies
  the reference rejects.
- fibers/generators GC teardown — complex; defer (recorded in TODO.md).
