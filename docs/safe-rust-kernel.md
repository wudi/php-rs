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
- **Property references.** A type source belongs to a property declaration.
  When an instance drops, a property is unset or a reference is rebound,
  another instance can retain that source only through the same declaration
  and reference. An untyped alias carries no constraint of its own.
  Installing an existing reference in a typed slot must go through
  `ZRef::bind_property_source`. Copying a whole property table or installing
  a hook's reference also marks possible sharing. The marker is conservative
  and stays set for the reference's lifetime. Taking another alias to an
  existing slot does not create a new property owner. Only potentially
  shared declarations need to search the object store on release.
- **Slots and callbacks.** `Arguments` owns stable `ValueSlot`s.
  `vm::location` resolves writable locations through their owning storage and
  identity. Frame and bucket offsets remain meaningful only while their
  backing storage is live. End storage borrows before diagnostics, callbacks
  and displaced-value cleanup.
- **Pending calls.** Each eligible positional call owns its argument buffer
  until the frame takes it. A pending or suspended call keeps exclusive
  ownership across reentry. On frame exit, the request-local pool retains
  only empty heap allocations with capacity for 4 to 128 values, up to 64
  per size class. Stack slots return directly to the VM stack.
- **Argument unpacking.** A list can populate the pending call under a
  single array borrow when all destinations accept values. This operation
  only copies dereferenced values and grows argument storage. For a
  writable array, resolve each saved key against the current array after
  separation. Deleted buckets leave gaps between live entries. Temporary
  arrays keep existing reference wrappers until the destination parameter
  determines whether the call needs the alias or a copy of its value.
- **Adjacent user calls.** After validation, `push_fused_frame` fills the
  final parameter slots before growing the frame vector. It copies locals
  and literals into fresh undefined slots, writing each destination once.
  Constructors use the same slot initializer. Temporary arguments keep
  their ordinary send instructions. The caller borrow ends before the
  callee reserves frame space. The frame owns its
  receiver, late static binding scope and closure through return or unwind.
  Dynamic string calls may reuse a resolved global user function after
  comparing its name with the current local on every call. The per-op
  cache retains the function for the request and never borrows the local.
  After a site resolves a second target, the op array allocates a table
  of displaced functions indexed by the same instruction position. The
  displaced name must also match. Clear both entries on request teardown
  and leave both empty when instantiating compiled code. Frames for string
  and closure calls carry the dynamic flag. A compiled string target can
  bypass frame creation only when its body cannot observe the frame.
- **Buffer capacity.** A kernel vector tracks the requested element capacity.
  The slab bin determines the physical allocation size at release. Growth
  within that bin can use the remaining space in place. Zero-sized elements
  use the full logical index range without allocating a slab. Full array
  snapshots reserve for the live entry count before projecting the values.
- **Strings.** A borrowed slice is copied directly into the final string
  allocation. Its source can be released immediately. Only operations with
  short-string interning semantics use `from_slice_fast`. An ASCII case
  conversion that changes no bytes can retain the original handle. Mutating
  a payload requires unique ownership and clears the hash and view flags.
  `ZStr::with_capacity` reserves an empty result and exposes only initialized
  bytes as the caller appends spans. HTML escaping returns a distinct owner
  for nonempty unchanged input. Entity decoding can retain the input when
  it contains no ampersands.
- **Arrays and GC.** Array owners and weak identities preserve copy-on-write
  and original bucket-offset behavior. Use scoped queries or explicitly owned
  snapshots before reentry. The collector uses weak graph handles and releases
  temporary read owners before counting strong owners.
- **Request memory.** `mem/heap_model.rs` tracks PHP-visible allocations, and
  typed owners retain their charges across transfers until physical release.
  Request epochs keep outstanding owners from charging or debiting a later
  request. Rust-only bookkeeping is separate from PHP heap charges. The
  independent physical allocator observer is used by tests. The initial
  model and a reset worker both start with one chunk of available pages,
  so setting a limit before the first allocation cannot charge it twice.
- **Generators and iterators.** A full resume walks the delegation chain.
  The first `lifted` parents own frames on the VM stack. Later parents keep
  their frames in the generator until execution or diagnostics require the
  complete stack. Before resuming PHP, restore all pending frames in caller
  order so fibers and stack traces see the same chain. Only normal iteration
  rewinds the leaf to `YIELD_FROM`. An injected exception must see that
  instruction at `ip - 1` for catch lookup and destructor line numbers.
- **Suspended foreach.** A request may retain one weak root and leaf pair
  after a yield once all parent frames have been restored to their owners.
  A full resume, promotion or generator destructor
  invalidates it. The leaf owns the actual cursor, key and value. A by-value
  fetch may advance a simple array loop in place after validating the
  complete instruction sequence, destinations and next element. All guards
  precede cursor changes. References and callbacks use normal assignment
  and dispatch. During reentry the active fetch owns the cursor and
  `FeIter::Fetching` reserves the iterator slot.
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
