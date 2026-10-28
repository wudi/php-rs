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

Running total: failed 1233 -> 1206.

## Slice 2 — a suspended frame's GC edges were incomplete

`frame_children` scanned CV slots, `args`, `this`, `closure` and `sym`, but not
the two other things a suspended frame can own:

* `frame.calls` — a call whose argument list is still being evaluated. A `yield`
  inside an argument list (`f($gen, yield)`) suspends the frame with the partly
  built `Call` still holding evaluated arguments, one of which can be the
  generator itself. That edge was invisible to the collector, so the node kept
  an unexplained reference (`rc > 0`), stayed black, and the generator was never
  collected: its destructor ran at shutdown instead of at `gc_collect_cycles()`.
* `frame.iters` — an in-progress `foreach` (`FeIter`) holds the iterated array
  or object.

Zend's `zend_generator_get_gc` walks the whole `execute_data` (including the
call frame's arguments), so both edges are visible there.

Cases: 38 total (10 of `Zend/tests/generators` — `gh9750-00x`, `gh15330-00x` —,
`fibers/gh9735-00x`, `fibers/gh10340-003`, and the rest in `gc`, `exceptions`,
`magic_methods`, `try` and the Zend root).

Running total: failed 1206 -> 1195.

## Slice 3 — `clone` of a non-object must be a TypeError

Zend's `ZEND_CLONE` rejects a non-object operand with
`clone(): Argument #1 ($object) must be of type object, %s given`
(`zend_vm_def.h:6034`), a TypeError. php-rs raised
`Error: __clone method called on non-object`, so `$e::class` and the message
both differed. 5 of `Zend/tests/clone`.

## Slice 4 — `get_class_vars()` property order and unknown class

`add_class_vars` in `zend_builtin_functions.c:762` walks `properties_info`
twice: non-static properties first, then static ones, skipping virtual
properties. php-rs walked the table once, so static and non-static properties
interleaved in declaration order (`["aa"]` before `["a"]` in
`get_class_vars_001`). An unknown class must also throw the `Z_PARAM_CLASS`
TypeError rather than return `false`.

Cases: `Zend/tests/get_class_vars` (5).

Running total: failed 1195 -> (measure after these commits).
