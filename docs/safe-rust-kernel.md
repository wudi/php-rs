# Rust ownership in the interpreter kernel

The kernel uses checked Rust abstractions for request values, writable
locations and compiled plans. Native extension calls, OS interfaces and
foreign handles use scoped ABI adapters. Keep native operations at those
boundaries and give Rust-owned storage an explicit lifetime and owner.

## Ownership contracts

- **Values and references.** `Zval`, `ZObj` and `ZRef` retain their compact
  64-bit-target layouts. A temporary `ReadPin` preserves a read without adding
  a PHP owner or notifying the collector when a non-final pin is released.
  Final release follows normal destruction.
- **Slots and callbacks.** `Arguments` owns stable `ValueSlot`s.
  `vm::location` resolves writable locations through their owning storage and
  identity. Frame and bucket offsets remain meaningful only while their
  backing storage is live. End storage borrows before diagnostics, callbacks
  and displaced-value cleanup.
- **Arrays and GC.** Array owners and weak identities preserve copy-on-write
  and original bucket-offset behavior. Use scoped queries or explicitly owned
  snapshots before reentry. The collector uses weak graph handles and releases
  temporary read owners before counting strong owners.
- **Request memory.** `mem/heap_model.rs` tracks PHP-visible allocations, and
  typed owners retain their charges across transfers until physical release.
  Request epochs keep outstanding owners from charging or debiting a later
  request. Rust-only bookkeeping is separate from PHP heap charges. The
  independent physical allocator observer is used by tests.
- **Fibers and compiled code.** Context switches transfer access to the
  active VM explicitly. The checked JIT uses owned plans and validates
  execution-local inputs. See [JIT](jit.md) for the supported operations and
  fallback behavior.

## Validation

Use optimized builds for ownership and optimizer-sensitive changes. Exercise
direct PHP cases and the upstream suites for references, copy-on-write,
properties, GC, fibers and allocation limits. Reused workers and warm HTTP
caches exercise request lifetimes that one-shot CLI calls cannot cover.

```sh
cargo test --release -p php-engine --lib
tests/run.sh
python3 -I scripts/phpt.py /path/to/php-src/Zend/tests/gc /path/to/php-src/Zend/tests/fibers
python3 tests/bench/source_cache_check.py --reference target/php-reference-8.5.14-dev/sapi/cli/php
```

See [the differential workflow](../AGENTS.md) and
[the Linux test setup](linux-testing.md) for prerequisites.
