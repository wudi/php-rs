# Rust ownership in the interpreter kernel

The kernel uses checked Rust abstractions for request values, writable
locations and bytecode. Native extension calls, OS interfaces and
foreign handles use scoped ABI adapters. Keep native operations at those
boundaries and give Rust-owned storage an explicit lifetime and owner.

## Ownership contracts

- **Bytecode dispatch.** All targets execute the same Rust `Op` slice in
  `Vm::run_ops`. Keep fast paths in the VM, where they can match `Zval`
  variants and borrow slots directly. Check guards before consuming operands.
  On a miss, resume at the first unconsumed instruction and end frame borrows
  before calling a handler that can reenter PHP. Keep resolved targets in the
  request-local caches on `OpArray`.
- **Values and references.** `Zval`, `ZObj` and `ZRef` retain their compact
  64-bit-target layouts. A temporary `ReadPin` preserves a read without adding
  a PHP owner or notifying the collector when a non-final pin is released.
  A non-final object read consumes exactly one strong count in
  `release_object_read`. This leaves any existing GC entry and all weak
  handles intact. Final release follows normal destruction.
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
- **Pending calls.** The first positional send can reserve the final frame
  on the VM stack. The reservation covers every slot, but only the supplied
  arguments contribute to the buffer length. The pending call owns the
  entire reservation across reentry and suspension until the frame takes it.
  Growth moves the live prefix to the heap. Release resets the full stack
  range to `Undef`, including slots vacated by a split or a move. Only the
  live prefix owns values to drop. Short frames can reset leading scalars
  directly. Start guarded cleanup at the first owning value so an unwind
  still clears every remaining slot in order. Heap buffers use the same
  guard, but can skip leading scalars because growth initializes each
  slot before exposing it. Never scan spare heap capacity. The request-local
  pool retains only empty heap allocations with capacity for 4 to 128 values,
  up to 64 per size class.
- **Frame retirement.** Truncation removes the suffix from the live
  length before running any destructor. A single returning frame drops
  in place. For multiple frames, slice drop glue also retires the rest
  of the suffix if a destructor unwinds.
- **Frame control buffers.** A new buffer reads as an empty slice. Its
  first push initializes an inline vector. Popping the last entry or
  clearing the buffer preserves its capacity. Fiber switches must transfer
  that capacity even when the vector contains no entries. A backtrace
  snapshot clones only the live entries.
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
  callee reserves frame space. The frame keeps its receiver, late static
  binding scope and closure alive through return or unwind.
  Dynamic string calls may reuse a resolved global user function after
  comparing its name with the current local on every call. The per-op
  cache retains the function for the request and never borrows the local.
  After a site resolves a second target, the op array allocates a table
  of displaced functions indexed by the same instruction position. The
  displaced name must also match. Clear both entries on request teardown
  and leave both empty when instantiating compiled code. Frames for string
  and closure calls carry the dynamic flag.
- **Method receivers.** A synchronous user method invoked on implicit
  `$this` holds a Rust handle to the caller's receiver. Release this handle
  as a read on both return and unwind. A generator can outlive its caller
  and keeps an owning receiver. Calls through a local variable release a
  PHP owner, even if the local aliases `$this`. A method that runs without
  a frame must still notify the collector for that local. A temporary
  transfers its existing handle to the call.
  A frameless VM entry keeps the handle with its stack slot address.
  Materialization moves it into the matching frame once. Nested native
  calls use distinct slot ranges even if they have the same receiver.
  The packed call information carries the implicit receiver flag through
  side exits, so both return paths use the same release convention.
  Object dumps exclude handles borrowed from a caller or bound closure,
  including pending calls that are still evaluating their arguments.
- **Type checks.** Exact builtin types can match one member of a union
  before looking up class names. References, missing arguments and
  conversions still require their usual handling. Only cache object
  matches that are independent of the declaring and called scopes.
- **Object construction.** A class entry records whether its immutable
  declaration permits ordinary allocation. Check the request's default
  and static property initialization flags on each use. Copy each default
  into an independent slot and mark any shared reference sources during
  the copy. The caller's `NEW` result and the constructor frame each hold
  one receiver. Failure handling borrows the frame's `this` when `CTOR`
  is set. A discarded return temporary is released while the frame is
  visible to its destructor. If the destructor throws, finish leaving
  the frame and let the caller clean up its live `NEW` result.
- **Buffer capacity.** A kernel vector tracks the requested element capacity.
  The slab bin determines the physical allocation size at release. Growth
  within that bin can use the remaining space in place. Zero-sized elements
  use the full logical index range without allocating a slab. Full array
  snapshots reserve for the live entry count before projecting the values.
- **Strings.** A borrowed slice is copied directly into the final string
  allocation. Its source can be released immediately. A transferred byte
  buffer keeps its allocation, capacity and request ownership. A unique
  handle can return that buffer directly. A shared handle copies only the
  live bytes. Writes reuse an exclusive buffer or detach shared bytes into
  inline string storage. Only operations with
  short-string interning semantics use `from_slice_fast`. An ASCII case
  conversion that changes no bytes can retain the original handle. Mutating
  a payload requires unique ownership and clears the hash and view flags.
  `ZStr::with_capacity` reserves an empty result and exposes only initialized
  bytes as the caller appends spans. HTML escaping returns a distinct owner
  for nonempty unchanged input. Entity decoding can retain the input when
  it contains no ampersands. String increment reserves the carry byte
  only when every input byte rolls over. It writes the suffix through
  `unique_bytes_mut` on the result, leaving shared inputs and their cached
  hashes intact.
- **Arrays and GC.** Array owners and weak identities preserve copy-on-write
  and original bucket-offset behavior. Use scoped queries or explicitly owned
  snapshots before reentry. The collector uses weak graph handles and releases
  temporary read owners before counting strong owners. Clearing a local or
  temporary in the dispatch loop requires another strong owner for an array.
  A shared object also needs an existing GC root entry. References, final
  releases and unsets in shared symbol tables use the general handlers.
- **Weak handles.** The last `KernelRc` sets the strong count to zero before
  dropping the payload. A `KernelWeak` guard takes over the implicit weak
  count until destruction finishes or unwinds. Weak operations access the
  counts independently of the payload, which may already have been dropped.
- **Request memory.** `mem/heap_model.rs` tracks PHP-visible allocations, and
  typed owners retain their charges across transfers until physical release.
  Request epochs keep outstanding owners from charging or debiting a later
  request. Rust-only bookkeeping is separate from PHP heap charges. The
  independent physical allocator observer is used by tests. The initial
  model and a reset worker both start with one chunk of available pages,
  so setting a limit before the first allocation cannot charge it twice.
- **Generators and iterators.** On a normal descent the first `lifted`
  parents own frames on the VM stack. Later parents keep their frames in
  the generator until the VM needs the complete stack. On the main stack,
  a validated cached chain can enter the leaf directly. The resume owns
  the root and leaf, and strong delegate links keep every parent alive.
  Track the insertion point separately from the suspended foreach cache.
  Traces and leaf cleanup with pending destructors temporarily move the
  actual parent frames into caller order, following the root's forward
  links even for a shared leaf. Restore the frames before resuming dispatch.
  Return, exception propagation and new generator delegation rejoin normal
  descent. Resumes inside fibers and nested active delegations retain physical
  caller frames. Only normal iteration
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
- **Fibers.** Only the running stack may access the active VM. Restore
  the transferred request state before resuming bytecode dispatch.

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
