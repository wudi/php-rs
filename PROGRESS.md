# PROGRESS — Zend/tests failure reduction (worktree agent-aa658d96)

Base: master `44808e8`. Build dir `_t` (never the worktree `target/`).

## Measured

| point | passed | failed | skipped | stale |
|---|---|---|---|---|
| baseline at `44808e8` | 3685 | 1015 | 126 | 585 |
| after batch 4 (`0a72e9a`) | 3734 | 964 | 126 | 587 |

Commits, one per root cause:

1. `f4be9e0` implicit returns vs non-void types (mixed/nullable, closing-brace
   line); closure `__invoke` callables; `ZEND_ATTRIBUTE_FLAGS` is `(1<<8)-1`;
   `Generator::getReturn()` starts the generator.
2. `3251143` assign-by-reference to overloaded/hooked properties;
   `get_class()` deprecation.
3. `a0fe97c` by-ref generator iteration; yield-by-reference notice;
   `callable_name` for closures.
4. `bfd40dd` NaN compared against an array (stack overflow).
5. `94a10a0` `#[\Deprecated]` traits.
6. `dff84d9` magic-method visibility warning.
7. `b41c7c2` constant expressions reading a property of a non-object.
8. `0a72e9a` `(void)` suppresses `#[\NoDiscard]`.
9. `b3dbb5b` a trait's abstract requirement is satisfied by inheritance.
10. `ac31277` `gc_enable()`/`gc_disable()` update `zend.enable_gc`.
11. `6eb7ea7` `class_alias()` aliases internal classes; names the taken kind.
12. `0226ee9` calling a static method on a trait itself is deprecated.

## Deferred (recorded in TODO.md "P0.1")

- flexible heredoc indentation errors (~29) — scanner work in `crates/php-lexer/`,
  owned by another agent.
- lazy objects (~225) — whole subsystem.
- fibers/generators GC cycle teardown (~28) — the collector must own generator
  frames.
- parser `, expecting …` suffix (~69) — the parser agent's.
- property hooks (~46) and `type_declarations` (~46) remain, each a mix of
  narrow behaviours rather than one cluster.
