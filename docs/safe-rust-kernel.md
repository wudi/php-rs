# Safe Rust kernel migration

The migration is complete on the branch rebased onto master `3408712d`.
The interpreter and compiled hot paths use checked Rust.

## Objective and scope

Remove first-party Rust `unsafe` from the interpreter kernel while retaining
byte-identical output and exit status against PHP 8.5.14-dev, commit
`50207d1f5ad`, invoked with `-n`. Redesign is allowed. Merely moving internal
unsafe to another file, wrapper crate, generated file, or C shim does not meet
the objective.

The exception is genuine C/OS interoperation: declarations, calls, callbacks,
native handles and buffers whose validity depends on an external ABI. Native
extension loading and its C ABI are included in that exception. A Rust-owned
slot pointer inside an otherwise FFI-heavy builtin is not exempt. Allocation
headers and VM pointers passed between Rust coroutine stacks are not exempt.

This is a first-party source guarantee. Standard-library and existing dependency
implementations may contain unsafe; this is not a claim that the whole dependency
graph is unsafe-free. Do not add a dependency whose purpose is to conceal our
current unsafe implementation. Remove first-party stack-switch ownership unsafe
even if an established coroutine backend remains a dependency.

## Acceptance criteria

1. Compiler-enforced `deny(unsafe_code)` throughout first-party runtime code,
   with narrowly scoped exceptions for documented external ABI adapters only.
   Entire mixed builtin files must not become permanent exceptions.
2. No internal unsafe blocks/functions/impls, unchecked indexing, raw-pointer
   dereferences, raw Rc reconstruction, or manually moved Drop fields remain.
   Opaque pointer identity without dereferencing is allowed where safe Rust
   supports it; it must not be used to reconstruct ownership.
3. PHP references, array copy-on-write, property hooks, callback reentry,
   destructor order, WeakMap behavior, GC counters, debug refcounts, fibers,
   memory limits and request teardown retain their supported behavior.
4. Default and supported reduced-provider builds compile with zero warnings;
   formatting and Rust tests pass. Differential results do not regress relative
   to a measured baseline using the same harness and reference.
5. Warm HTTP-cache and reused-worker requests are verified, not just CLI.
   Run Linux checks for changed platform paths using docs/linux-testing.md.
6. Report remaining exception sites and their ABI justification. Report measured
   performance and memory changes, including an empty opcode loop, calls,
   property/array writes, GC churn, and fiber switches. Do not assume costs.

## Final rebase results

The tested source is `7a37b2ae`. The AST, lexer, parser, checked executor,
and core runtime ownership modules enforce the unsafe-code lint. PDO
implementation errors receive an explicit VM borrow, including through driver
helpers. The regression case covers a warning handler that reenters PDO and
suspends and resumes a Fiber, followed by the exception path.

Remaining production unsafe operations implement external C and OS interfaces,
including native extension loading, foreign handles and buffers, callback
context, process controls, and descriptor calls. The physical allocator observer
is compiled only for tests. The checked executor shares owned plans and has no
Cranelift dependency.

The macOS release matches all 1,178 local CLI cases against PHP 8.5.14-dev
at `50207d1f5ad`. On both macOS and Linux, 62 focused cases match in both
execution modes, two pinned PHPT cases pass, and 284 reused-worker HTTP
responses match. Each platform passes 391 optimized heap-accounting tests
and 21 integration tests covering shared compilation, native extensions,
PDO pooling, preloading, and the symbol index. The release builds and macOS
reduced-provider check emit no warnings.

The full Zend suite reports 5,270 passed, 32 failed, and 130 skipped before
and after the rebase. Repeated checks isolate the four verdict changes to
three cases with random outputs and the allocation-sensitive shutdown OOM
case `bug76846.phpt`, which matches after the rebase. PDO, PDO SQLite,
PDO DB-Library, and PDO MySQL have identical per-test verdicts before and
after removing the diagnostic pointer. Together they report 372 passed,
5 failed, and 51 skipped. The MySQL comparison uses the local test database.

Seven interleaved macOS samples with matching reference checksums give
medians of 5.592 ms with the earlier native backend, 6.131 ms with the
rebased checked executor, and 256.656 ms with the interpreter for the
five-million-iteration branching loop. The corresponding Fibonacci(24)
medians are 0.319 ms, 5.216 ms, and 34.791 ms.

## Starting evidence

At `dd577bce` the largest internal mechanisms are:

| Mechanism | Source | Current contract |
| --- | --- | --- |
| Writable locations | `vm/paths.rs`, `vm/objects.rs` | `Loc::Ptr(*mut Zval)` plus `Keep` container pins |
| Cycle collection | `vm/gc.rs` | Address keys, raw Rc recovery, shared-array dismantling |
| Temporary ownership | `zval.rs`, `object.rs` | `ManuallyDrop`/`ptr::read` suppress possible-root notifications |
| Builtin arguments | `vm/calls.rs` | Mutable frame argument slice aliases mutable VM |
| Static binding | `vm/closure.rs` | Raw statics pointer survives releasing a closure read pin |
| Fast paths | `vm/execute.rs`, `vm/ops.rs` | Unchecked indexing and an unnecessary unsafe truthiness helper |
| Request accounting | `mem.rs` | Global allocator headers intercept Rust allocations |
| Fibers | `builtins/fiber.rs` | Raw VM and yielder pointers cross native-stack switches |

External ABI usage also exists in CLI, networking, resources, process control,
native extensions and many bundled extensions. Audit these for Rust ownership
workarounds as well as ABI calls; directory names alone are insufficient evidence.
Examples requiring narrow adapters include `builtins/mod.rs`'s umask round-trip,
`builtins/errfuncs.rs`'s passwd lookup, chroot and process environment mutation,
`builtins/session.rs`'s file-descriptor storage, and `builtins/string.rs`'s memcmp.
For memcmp, PHP can expose the returned magnitude as well as its sign; replacing
it with Rust's three-way ordering without reference probes is not sufficient.
Process environment mutation must document synchronization with foreign users;
an adapter alone does not establish that synchronization.

## Sequence and implementation decisions

### 0. Establish reproducible evidence

- Rebase on master; record the commit and clean/dirty state.
- Locate or build the pinned reference. Build the unchanged release executable
  before differential comparisons. Keep logs in this worktree's `target/`.
- Record `cargo test`, `tests/run.sh`, relevant PHPT suites and warm-cache checks.
  Use the repository runners; do not introduce another PHPT implementation.
- Classify remaining unsafe by operation and external contract. Use compiler
  prohibition in migrated modules immediately; progressively narrow exceptions.

### 1. Remove unnecessary unsafe without changing ownership

- Replace unchecked VM slot indexing with checked indexing. Preserve operand
  consumption, undefined-variable diagnostics and overflow fallback behavior.
- Make truthiness a safe function; its VM pointer is unused.
- Own the statics Rc while binding a static instead of borrowing through a raw
  address. Check recursive initialization and closure collection order.
- Replace manual extraction from Drop wrappers with an explicit safe release
  policy. Ordinary clones remain PHP owning handles; temporary read/pin release
  suppresses possible-root notification only while another owner survives.
  Last-owner destruction must still queue destructors and release GC entries.
- Replace ordinary Rust-buffer initialization through raw writes where safe
  I/O/container APIs express the same semantics.

### 2. Separate builtin argument ownership from VM borrowing

The handler must not receive `&mut Vm` together with a mutable reference into
that VM. Introduce independently owned call-argument storage and scoped access.
Keep backtrace/func_get_args visibility and by-reference argument updates while
callbacks execute. Do not simply take the Vec out of the frame without replacing
the introspection contract. No borrow guard may survive PHP reentry or suspension.
Verify native extension callbacks, named/unpacked arguments, exceptions, argument
destruction order and suspended native calls.

The implementation uses shared argument-slot storage with short mutation
operations. Slots initially store Zval inline; an escaping read promotes the
value to an `Rc<Zval>` and clones that outer Rc into an owned read view, rather
than cloning the PHP value or retaining a RefCell guard. Scalar queries and
owned PHP copies read inline storage without promotion.
Replacing/taking a slot returns its previous value outside the borrow. This lets
the handler and frame observe the same replacements without aliasing `&mut Vm`.
Keep `arg()` returning an owned dereferenced PHP value as today; provide explicit
read, replace, take, iteration, range and snapshot operations for other uses.

Account for the existing frame argument Vec capacity while this representation
is active, and exclude new Rust-only slot bookkeeping from request allocation
charges. The stage-1 layout regression demonstrates why replacing a Vec with
several tracked Rc allocations without such accounting is unacceptable. Frame
cloning for reflection must take a value snapshot; execution sharing must be an
explicit different operation. Trace/GC/failed-constructor cleanup must all read
the active slots. Audit Fiber's consuming callable argument, array_walk's lazy
proxy replacement, and EXIF/LDAP output arguments before switching the handler
ABI. Do not use a stale clone of the input Vec as the frame's trace view.
The external native ABI currently identifies an executing native frame using
the argument-buffer address. Preserve that stable allocation during migration
or replace it with an explicit frame identity; a VM frame's current Vec index
cannot identify a suspended native callback resumed out of nesting order.

### 3. Replace raw writable locations

Introduce a typed location descriptor with stable ownership and identity:

- frame slot identity (including the owning frame, not only its current index);
- reference/cell owner;
- object owner plus declared-property index or dynamic bucket storage/offset;
- array owner plus the address lifetime required by the particular operation;
- owned temporary and explicit Stop/Err variants.

Reference-owned locations use a Weak handle to Rust-only `ReferenceOwner`
metadata; its existing Keep entry alone owns the ReadPin. Sharing strong pins
between the location and Keep could delay release when their drop order differs.
Weak metadata preserves the keeper's release point and cannot retain the PHP
payload or its charged allocation header. Scoped `read`/`update` closures borrow
Reference.val safely for the duration of the operation; their results cannot
borrow from the slot. The closure must neither invoke PHP nor destroy displaced
PHP values. Diagnostics and cleanup run after it returns. Clone-on-read is not
an equivalent substitute because it changes observable PHP ownership. The
existing temporary-reference path uses an ordinary owning ReferenceOwner mode,
so its final release still performs the original possible-root notification.
Replace/take return the displaced value after the storage guard ends, including
false-to-array promotion after diagnostic callbacks.

Descriptors expose short read/replace/update operations. Never return a Rust
reference that survives a callback, diagnostic, destructor or fiber switch.
Resolve callbacks first, release borrows, then reacquire the intended location.
Pin the actual container when Zend retains an old container after owner-variable
replacement; blindly resolving the current variable would change behavior.

Declared-property slots have stable indices even when their vector reallocates.
They use Weak ObjectOwner metadata promoted from an existing Keep::Obj read pin
in place. A fetch that precedes its caller's original pin carries only a pending
opaque identity and index; it cannot be read or written until bound. The caller
retains its borrowed object until adding and binding that keeper, so identity
cannot be reused in that interval. Binding must occur at the original pin point,
not before hooks or diagnostics. Lazy forwarding resolves the actual instance's
existing keeper. Direct declared assignments borrow the live caller object and
use pure read/replace closures around common typed-reference assignment logic;
they must not manufacture a new PHP owner. Drop replaced values and rejected
validation values after the property borrow ends. Dynamic properties now use
the same object keeper with a weak bucket-buffer identity and offset. This is
not a key identity: native in-place compaction or tail reuse can put a different
key at that offset. Growth retires the buffer identity. A retired location reads
as undefined and rejects writes, releasing the rejected value after all table
borrows end. Existing reference-valued buckets follow the reference owner.

Array COW must distinguish PHP ownership from internal pins. A cloned Rc used as
a location pin must not cause an extra observable separation/refcount. Stable
location semantics must be checked per fetch path. Native bucket addresses do
not survive buffer growth, but can address a newly inserted key when its offset
is reused without growth. A stable key or insertion identity is not equivalent.
Use weak storage identities and offsets for those paths, and owner/version
identities where the native operation retains a reference or frame instead.
Append stores the allocated key/identity once; resolving it again must not append
another element. Arrays need safe interior mutation for collector dismantling;
do not cast a shared Rc payload to mutable storage.

Source confirmation: `zend_undefined_index_write` and `slow_index_convert_w`
(`Zend/zend_execute.c`, pinned revision, around lines 2527 and 2716) explicitly
increment the HashTable refcount around diagnostics and require the decremented
count to be exactly one. These diagnostic pins are part of Zend's contract and
must affect COW/validity checks. Rust-only read views must not add another PHP
owner. The existing `array_offset_capture.php` and
`offset_float_handler_destroys.php` cases cover capture/replacement during these
callbacks. Re-lookup after diagnostics is required; never reuse an earlier bucket
address after deletion/reinsertion.

The promotable slot representation has three states: `Inline(Zval)` for
ordinary values, an immutable read version when a read escapes, and a stable
shared cell when a writable location escapes. `slot::ValueSlot` now implements
these states and is integrated into Arguments and EXIF output writes. Compile
assertions require its size/alignment to match Zval on 64-bit targets; the
macOS build confirms 16 bytes with 8-byte alignment. This is not yet array
integration or a Linux build result. The earlier plan to make every escaping
array write retain one entry cell needs revision: dynamic-property probes show
that native offset reuse is observable. ValueSlot can implement short access or
retained value versions, but cannot by itself define bucket address semantics.
Inline reads may borrow the immutable table;
promoted reads retain immutable value versions, as Arguments does. COW copies
must copy the value into a fresh slot, including `dup_bucket_val`'s reference
unwrapping rule, rather than sharing the writable cell. Retired value-version
handles must not resurrect deleted buckets. A native bucket location instead
resolves its original buffer and offset, including native in-place reuse.

Next migrate array storage/read/mutation APIs with these distinct contracts. Ordinary short
mutable access must not leak a RefCell guard across PHP callbacks. Escaping
writes retain the required container pin and a buffer/offset descriptor where
the native contract addresses a bucket. Use SlotHandle only where the contract
retains a particular value slot. Removing such a value slot retires its handle
and clears its value before cleanup can reenter; extracting the owning slot
also retires it. Taking only its current value leaves that slot identity live.
Native bucket offset reuse remains a separate operation.

The current slot requires mutable access to its inline representation, obtained
through Arguments' short storage borrow. Before migrating arrays to shared
interior mutation, prove safe detachment of inline values through shared array
owners for GC. A Cell-backed
representation with an owned, unwind-restoring state guard is a candidate;
it is not yet implemented. Array read APIs must use owned reads or constrained
queries rather than returning references into mutable interior storage. Verify
panic restoration as well as COW and callback behavior before adopting it.

Another candidate reuses RefCell around the entire array body. A compile-only
layout probe measures current ZArray at 160 bytes and RefCell<ZArray> at 168;
Option<usize> is 16 bytes versus 8 for Option<NonZeroUsize>. The private copy_src
field is either None or the nonzero source address recorded at copy time, so a nonzero encoding
may recover the borrow flag's space. Prove the actual split-body layout before
adopting this alternative. It would permit an atomic body replacement in GC,
preserving the existing payload/buffer release order with the standard library's
borrow handling. Exported reads and key/value iterators still need owned stable
views, not borrow guards across callbacks. Cloning must use the outer ZArray's
identity, not the address of its inner body.

The dynamic-property migration has now used the copy_src niche for bucket
identity metadata. A new layout model instead splits `next_free: Option<i64>`
into an i64 and presence bool, preserving every existing state, including
`Some(i64::MIN)`. Using the current remaining field types, rustc measures the
old model at 160 bytes, the split model at 152, and `RefCell<SplitBody>` at 160.
The model uses the actual hashbrown type and matches the checked current
ZArray size; actual body integration still requires its own size assertion,
ownership/Drop validation and accounting gates. No extra body allocation is
needed in this candidate. Clone must still use the outer array identity.

Read API migration has started with scoped `query`, `query_int`, `query_str`.
Their result type cannot borrow the inspected bucket (a compile-fail doctest
enforces this); callbacks and displaced-value cleanup belong after the query.
The first 13 consumers cover context options/callbacks, include-symbol cleanup,
backtrace metadata and request user-agent snapshots. They retain their previous
explicit PHP copies or scalar queries, without new read-owner allocations.
Borrow-returning APIs remain temporarily available for the other consumers;
the array body and GC detachment are not migrated yet.

The next read-boundary batch adds `map_entries`, whose projections collect
owned results in the existing table order. It replaces 31 already-owned
snapshots without adding PHP copies or another intermediate Vec. Another
63 scalar/owned lookups use the constrained queries, and one presence check
uses `contains_key`: 95 external bucket-borrow sites migrated in this batch.
The snapshot API has a compile-fail test for both key and value escapes.
Actual rustc diagnostics confirm that returning either input borrow is rejected.

Array buckets now use a dedicated `ArraySlot<T>` for both keys and values.
Unlike stable writable cells, these slots only distinguish inline payloads
from immutable read versions; native buffer/offset locations remain separate.
Promotion moves a payload into uncharged Rust `Rc<T>` metadata and shares that
outer owner without cloning the PHP payload. COW duplication still copies keys
and values into fresh inline slots, using the existing `dup_bucket_val` rule.
Ordinary queries do not promote storage. The actual integrated bucket remains
32 bytes, each key/value slot 16 bytes, and the array header 160 bytes on 64-bit
targets, enforced by compile-time assertions.

The versioned-bucket checkpoint's transitional `read_entry_at` required
`&mut ZArray` to install metadata.
Its `EntryRead` binds both immutable versions to that containing owner, and
compile-fail examples prevent dropping or modifying the owner while reading.
Private metadata handles alone are not additional PHP GC roots. This API does
not yet enable reads through shared array owners or across their mutations.
Exclusive mutation requires a uniquely held version; extracting an unaliased
version moves its payload. A shared extraction would explicitly copy the
payload. The next body/API migration must preserve owner lifetimes, detach
storage before callback cleanup, and resolve native bucket positions anew;
this representation change alone does not remove GC's shared-array unsafe.

### Shared-body array checkpoint

`ArrayBody` is private, while `array_api.rs` exports owner-bound ArrayRead and
EntryRead views. Pure queries/visitors retain short storage borrows and export
owned results. Escaping reads promote immutable key/value versions without an
extra PHP owner; Drop checking keeps the containing owner alive even when a
read is only dropped. Public mutable element references and iterators have
been removed. Short updates return displaced ownership, and recursive private
result editors restore values during unwinding without holding a body borrow
through recursion or PHP callbacks. Their filter/mbstring/unserialize callers
were independently checked for unpublished-result ownership.

An inline RefCell body is promoted once through a OnceCell into a shared Rust
body only when a location escapes. BucketToken remains a weak buffer identity
plus offset; its weak body source can be rebound across a genuine same-buffer
rebuild. It never weakens or pins the PHP array header, preserving Rc COW and
ArrayFetch's existing optional PHP pin. Slot::Array now addresses escaping
main dimension fetches, dynamic frame symbols and SPL array dimensions through
the original buffer, including after COW changes the parent variable. Growth,
representation changes, header destruction and GC detach retire the buffer.
Compaction/offset reuse can expose a different live value at the same position.
Live temporary UNDEF slots are distinct from deleted buckets and packed gaps.

Immediate ASSIGN_DIM already owns its separated header and RHS. Its short
assignment helper captures an existing PHP reference before coercion, or
replaces the element immediately; neither path needs a descriptor/shared-body
allocation. Self-reference assignment likewise replaces immediately. This is
important: an initial implementation promoted ordinary stores too, raising RSS
for 200,000 one-element arrays from about 110 MB to 159 MB. The direct path
removes that cost, with zero-allocation and cleanup-reentry regressions.

Whole-slot replacement/removal moves the existing version into the shared
16-byte DisplacedValue instead of copying a PHP payload merely to destroy it.
Array/dynamic Slot replacement uses that path. Tests verify zero allocation,
unchanged PHP owners and no false GC possible-root notification while an old
reader remains. The collector visits arrays with pure closures and exchanges
ownership before cleanup; `vm/gc.rs` now forbids unsafe code. Array storage,
API and cursor modules also enforce `forbid(unsafe_code)`.

Actual 64-bit layouts remain: body 136 bytes, storage 152, PHP header 160,
bucket 32 and key/value slots 16 each. CursorMap boxes only its Vec wrapper
under mem::pause; the original buffer stays charged and preserves Vec capacity
and clone_from behavior. Its regression caught the different minimum capacities
of Vec::clone and Vec::clone_from. Header reserve is eight bytes. The next-free
value/presence split preserves an explicit i64::MIN. Native initialization is
tracked separately from Rust Vec reservation in the unused high storage-flags
bit. Empty COW copies reset data/index, initialization, internal pointer and
capacity to the native minimum, preserving next-free and iterator linkage;
a test checks growth retirement after eight subsequent inserts.

Native rules were checked against php-src 50207d1f5ad:

- SPL offset writes/unsets/appends/reference fetches mutate their actual backing
  table. They no longer COW due to a temporary Rust Store Rc. getArrayCopy and
  exchangeArray explicitly duplicate; __serialize shares its storage zval and
  observes native writes. Constructor/exchange inputs duplicate when shared.
  Replaced native-store cleanup occurs after the native-data borrow.
- array_shift preserves its buffer: packed tables compact, mixed numeric-key
  changes rehash, and string-only mixed tables retain holes. Cursor adjustment
  occurs only when compaction moves positions. Deleted string keys release
  immediately even if their bucket remains a hole. Focused probes caught and
  fixed a repeated foreach element and an extra string-key owner.
  array_unshift rebuilds and retires its original buffer.
- Sort foreach identity and buffer identity are independent. Native value
  sorts unpack an initialized packed buffer before comparisons. Non-renumbering
  mixed sorts rebind the surviving buffer; renumbering and user sorts install
  fresh storage. Empty/single-element key sorts return without conversion or
  pointer reset; single-element native keep-key value sorts convert then return.
  The focused pointer probe also fixes six pre-existing single-element results.

Callbacks require native observation points, not arbitrary frozen payloads.
Map/filter/reduce, PCRE subject/pattern loops, dump/export recursion, trace and
named-argument diagnostics, list formatting and UConverter recursive results
use cursors and explicit existing PHP copies. Encoding-list conversion moves
a projected object directly into the method's existing this pin. The Fiber
filter probe verifies an old callback argument but a post-callback selected
value after another pending write completes. Array find retains a separate
pre-existing gap: pinned C returns its pre-call args snapshot, while saved
stage14 and this cursor path return the current bucket. It remains archived
under stage15-fiber-find-*; it is not counted as a new pass or nondeterminism.
Implementing its native argument-snapshot ownership contract remains separate.

Validation on the final source:

- 824 workspace Rust tests pass, 2 ignored; nine array compile-fail doctests
  enforce owner/escape constraints. This includes 31 array-storage tests.
- Default/reduced-provider checks and optimized builds have zero warnings;
  all 17 optimized native ABI tests pass. Formatting and diff checks are clean.
- All 1066 local cases match reference output and exit status. All 119 warm
  cross-request HTTP status/body pairs match on each of macOS and Linux.
- Linux rustc 1.100.0 passes all 31 optimized array tests and 8 location tests,
  including actual integrated layouts and allocation accounting. Its eight
  focused probes match complete reference output/exit 0. Temporary test
  container removed; isolated Cargo/target volumes and saved binaries retained.
- PHPT uses the same runner, 4 jobs and 60-second timeout for baseline/candidate.
  Standard array (852): 826/17/9/0 to 827/16/9/0; only array_rand changes.
  Zend (5436): 5268/35/130/3 to 5270/33/130/3; only the known random deprecated
  class-constant and non-representable-float extra1 cases change. SPL (803)
  stays 795/5/2/1. Linux sockets (122) stays 92/6/23/1. Counts are
  pass/fail/skip/stale. No new deterministic suite failure was found.

A final local run exposed a pre-existing OpenSSL test flake: random EC
components can encode to 31 rather than 32 bytes. The captured pair differed
only in scalar length, both exit 0. Over 2048 generated keys each, reference
and saved stage14 both produce 31/32-byte components. Random generation still
checks deterministic metadata; length assertions use a synthetic fixed P-256
fixture with a 31-byte private scalar, preserving the encoding check. Reference,
saved stage14 and candidate each reproduce identical output in three repeats.

Same-path best-of-five CPU samples, stage14 to this checkpoint, ns/iteration:
empty loop 16.90 to 17.62; calls 148.20 to 144.75; array reads 53.37 to 51.71;
array writes 73.62 to 70.79; reference-array writes 111.84 to 112.58; property
reads 55.08 to 53.62; property writes 68.27 to 67.92; property-dimension writes
172.03 to 169.25; dynamic writes 91.18 to 93.62; static writes 115.54 to
115.88; object-cycle GC 2807.00 to 2805.60; array-cycle GC 1434.05 to 1502.00.
A second pair gives empty loop 16.83 to 16.04, array reads 53.53 to 52.16,
array writes 72.82 to 70.88, dynamic writes 90.27 to 94.42, object GC 2743.70
to 2754.70, and array GC 1402.30 to 1476.85. Dynamic writes and array GC retain
roughly 3–5% regressions; the control loop changes direction on repeat, with
no established cause. These samples do not establish performance neutrality.

For the 200,000-array workload, all six runs report identical PHP live/peak
usage (45,694,780 / 45,694,792 bytes). RSS samples are 110.23–110.28 MB baseline
and 110.07–110.25 MB candidate. This workload does not establish general memory
bounds. Measurements use the same executable path with candidate restoration
hash-verified. Logs/binaries are under target/safe-kernel/stage16-*.

### Native declared-property locations

SPL object-backed dimension reference fetches now return a NativeDeclared
location: ObjectIdentity plus declared-property index, replacing the escaped
property-table pointer. The original SPL backing-object ownership remains
unchanged. This matters because the fetch keeper holds the ArrayObject, whose
backing object may differ and may later be exchanged.

ObjectIdentity records the existing store handle and a globally unique u64
serial. Capturing it first checks that the existing store Weak points to the
original object. Serials are assigned lazily, outside PHP allocation accounting,
and cannot wrap. Ordinary object allocation only clears an existing serial;
it does not allocate identity metadata or perform an atomic increment. Resolving
validates the serial before temporarily upgrading the store's existing Weak
into a ReadPin. The descriptor adds neither a PHP owner nor a Weak retaining
the charged object allocation. ZObject and PHP store-buffer layouts are unchanged.

Read/update operations reborrow the original object's current property table
by index. Missing objects/slots retire the location; handle reuse and request
reset cannot redirect it to another object. Update closure cleanup and displaced
PHP value cleanup happen after the property borrow and temporary pin end.
Slot remains 32 bytes. The uncharged serial table grows to the highest handle
that has needed an identity (8 bytes per logical slot, plus Vec spare capacity);
this is additional Rust memory and does not establish an RSS bound. Repeated
captures reuse the serial without entering the accounting pause. Tests exercise
property-buffer relocation, unchanged charged usage and strong/weak counts,
handle reuse, an old object surviving request reset, and
rejected writes after retirement. A differential case exercises declared
reference assignment, unset/recreation and nested ArrayObjects.

Checkpoint validation: 827 workspace Rust tests passed (2 ignored), all 1067
local differential cases matched, and all 17 optimized native ABI tests passed.
Default/reduced-provider macOS checks and Linux release compilation have zero
warnings. All 119 warm cross-request HTTP responses matched on each platform.
Linux's 11 object and 11 location tests passed; the new focused case matched
output and exit status on each platform. All 803 SPL per-test verdicts are
identical to stage16: 795 passed, 5 failed, 2 skipped, 1 stale.

CPU measurements retain an unresolved regression. Same-path best-of-five
samples (stage16 to stage17, ns/iteration) give empty loop 16.12 to 16.86,
object GC 2790.25 to 2775.40, and native declared reference assignment 161.41
to 180.19. A reversed-order best-of-seven repeat gives empty loop 16.09 to
18.17, object GC 2762.95 to 2747.35, and native reference assignment 160.18
to 179.15. Three interleaved best-of-nine pairs consistently give empty loop
15.68–15.75 to 17.65–17.71 (about 12–13% slower) and native reference assignment
156.05–159.42 to 173.77–174.32 (about 9–11% slower). This confirms a regression
in these workloads; its cause has not been established. It remains an explicit
optimization target, not noise or a performance-neutrality claim.

A 100,000-object workload captures a native declared location only after
creating the objects, exercising a high-index serial-table allocation. All
six runs have identical PHP usage before capture / after reference assignment /
after cleanup: 18,170,208 / 18,170,264 / 2,087,332 bytes. RSS samples are
58.72–58.75 MB baseline and 58.38–58.43 MB candidate; these samples do not
establish an RSS bound or attribute the difference to this change. Benchmarks
and memory probes use the same executable path, with candidate restoration
hash-verified. Logs and saved macOS/Linux binaries are under
target/safe-kernel/stage17-*.

### Safe VM locations and owner-bound WeakMap storage

Slot::Legacy and its raw-pointer / mutable-reference conversion escape hatches
are removed. The remaining foreach CV write uses frame identity and slot index.
All Slot read/update/replace helpers and reference following are safe Rust APIs.
The location, execution, path, object-handler and foreach modules, plus classobj,
now forbid unsafe code; so do the new WeakMap storage and reference-identity
modules. Callback-sensitive queries still require short borrows, with diagnostics
and displaced-value cleanup afterward. Compiler-checked ownership replaces the
former address-validity obligations.

WeakMapData keeps its original 24-byte native payload, and each charged Vec row
remains 24 bytes. Its entries Vec moves into an uncharged Rc<RefCell<WeakMapBody>>;
weak tokens retain only that metadata header, never the charged Vec or values
after their original owner is released. Normal insertion keeps the original Vec
capacity rules, and cloning still uses entries.clone(), preserving its original
len-based allocation behavior and PHP value owners. Clones get independent bodies.
Purge and replacement release values after both native and body borrows end.
GC ephemeron edges continue to use the existing weak-key traversal.

Tokens follow native bucket offsets rather than entry identities. Pinned
zend_hash.c:1518-1542 compacts in place when used > elements + (elements >> 5),
otherwise allocates a doubled buffer and rehashes. Deletion only backtracks used
when removing the physical tail (zend_hash.c:1695-1705). The body tracks that
logical capacity, used extent and generation separately from Rust Vec movement.
A position vector is allocated only when non-tail deletion introduces holes;
otherwise native offsets are already dense. Same-buffer reuse and compaction
preserve the original offset, while actual native growth retires old tokens.
WeakMap cloning inserts live rows into a fresh native table (zend_weakrefs.c:616
and zend_hash.c:2462). Metadata allocations are uncharged; this is additional Rust
memory, not an RSS-neutrality claim.

This distinction is observable: a warning handler can delete/reinsert or compact
entries during string increment. A simple delete-retires-entry scheme produced
the wrong result despite passing ordinary cases. The final offset model matches
the pinned reference in both warning probes, including a sole-owner reference
case where stage17 segfaulted. The sole-owner cell is moved out and unwrapped
without cloning its PHP payload; its sources and metadata are released after the
map borrow ends, following zend_execute.c:2983-2987. Shared references continue
to address their original cell even after a map entry is replaced.

ReferenceIdentity is an owner-free (registry index, unique u64 serial) descriptor.
A lazy Cell<u32> index fills Reference's existing tail padding: the original and
new Reference are both 64 bytes, ZRef stays 8 bytes, and Slot stays 32 bytes.
Registry entries hold Weak<Reference>; Reference::drop removes that Weak before
the Rc releases its implicit weak owner. Surviving descriptors therefore cannot
retain the charged allocation after its cell drops. Pure accesses briefly lease the
underlying Rc directly, avoiding an owning ZRef Drop hook and false GC root
notifications without a suppression scope. The registry survives request
reset for host-held references; reused indices require a fresh serial. There is
no extra persistent PHP owner. Layout, header release, index reuse, request
lifetime, buffer movement/holes/reuse/compaction/growth and cleanup reentry are
covered by focused tests; all 147 engine unit tests pass at this implementation
checkpoint.

Final gates: 839 workspace Rust tests passed (2 ignored), all 1072 local
differential cases matched, and all 17 optimized native ABI tests passed.
Default/reduced-provider checks and release builds have zero warnings. All 119
warm cross-request responses matched on each platform; Linux's full 147 engine
unit tests and six focused differential cases passed, including real layout and
heap-accounting assertions. Weakrefs has 35/0/0/0 on both saved stage17 and
stage18 binaries. Zend has 5270/33/130/3 on both (5436 tests); the only changed
verdicts are the known random_int() deprecated class-constant/message tests.
All 803 SPL verdicts are identical: 795/5/2/1 (pass/fail/skip/stale).

Performance is still a cost of this checkpoint. The first native-reference
implementation wrapped temporary Rc leases in ZRef/ReadPin, triggering a GC
suppression scope on release. Direct Rc leases preserve the same Reference::drop
last-owner behavior without the owning ZRef Drop hook. Same-path best-of-seven
samples reduce referenced WeakMap writes from 202.85 to 164.35 ns/iteration;
stage17 is 139.44. A focused test checks no false GC roots from repeated leases.

Three interleaved macOS best-of-seven pairs give the following ranges
(ns/iteration; rows are paired measurements, not a general performance bound):

| workload | stage16 | stage17 | stage18 |
| --- | ---: | ---: | ---: |
| empty loop | 15.52–15.65 | 16.32–17.32 | 17.96–18.13 |
| WeakMap access | 113.32–113.95 | 117.58–118.16 | 121.64–125.31 |
| referenced WeakMap write | 131.16–132.25 | 134.46–136.04 | 157.16–162.23 |

The new referenced-write path is about 15–21% slower than stage17; empty loop
is about 4–10% slower, and about 16% slower than stage16. These are retained
regressions, not noise or neutrality claims. Linux same-path best-of-seven
stage17 to stage18 samples give empty loop 16.52 to 16.60, object GC 2527.75 to
2545.46, WeakMap access 116.92 to 127.56, referenced WeakMap write 125.94 to
150.42, and native declared reference assignment 166.23 to 167.83. Thus the
referenced-write cost is present on both platforms, while the empty-loop
regression is not established on Linux. Static symbol checks do not support
an outlined Slot::frame or growth in the execute wrapper as its cause; run_ops
still needs targeted profiling. No blind inlining change was made.

A 10,000-map workload creates aliases, then captures referenced locations by
incrementing each entry. All six runs have identical PHP usage before aliases /
after aliases / after location capture / after cleanup:
5,359,312 / 6,447,848 / 6,447,848 / 2,277,552 bytes. RSS samples are
37.13–39.57 MB baseline and 38.60–40.80 MB candidate. The body and registry add
Rust metadata; these samples do not establish a general RSS bound or attribute
all variation to this change. Measurements use the same executable path;
macOS and Linux candidate restoration is hash-verified. Logs and saved binaries
are under target/safe-kernel/stage18-*; the final macOS binary SHA256 is
d311350fe642f921022a7a4e930dfedc93783829bee766934c858b1971afb290.

Remaining work is active: explicit memory accounting, safe suspension ownership,
C-style Rust ports including fileinfo, and narrowing external-ABI exceptions.
The identity registries bridge the current allocator's charged Rc-header
lifetime. Owner-level PHP accounting should let future weak locations retain
only Rust metadata without registry lookups; that requires fresh proof and
measurement, rather than treating current costs as solved. This checkpoint
does not establish an unsafe-free kernel.

Displaced inline values now move out without allocating a new
immutable-read Rc merely to destroy them. `args::DisplacedValue` is a separate
16-byte return value; `ValueRead` remains 8 bytes and ValueSlot remains 16.
`Arguments::replace` returns `Option<DisplacedValue>` rather than an Argument
read view. Drop it after the storage borrow, or consume it with `into_value()`;
promoted values retain their existing version and consumption only copies a
PHP value when another reader still holds that version. SlotHandle's already
version-backed replacement API is unchanged.

The allocation regression uses the existing `mem::measure_untracked` with its
returned old value retained until after measurement. Before the change it
detects 48 bytes of new metadata for an inline replacement on macOS; after the
change it detects zero, for both inline and previously read values. It also
checks PHP reference ownership and aliased-reader consumption. A separate native
payload test verifies that replacement is visible before cleanup, and cleanup
can read and replace the same argument storage after the borrow has ended.

Array read versions also need an owner-lifetime contract. The collector relies
on PHP strong counts and internal graph edges; sharing a ValueRead's outer Rc
does not add a PHP root. Do not export an unbounded metadata read from an array
and assume that it roots the containing table. A lifetime-bounded read wrapper
can associate the version with the operation's existing real container owner/pin
without retaining a RefCell guard or cloning another PHP owner. Its constructor
must bind the output lifetime to that owner, not manufacture an independent
lifetime with PhantomData. Collector-internal garbage holds are not external
roots; generator/fiber suspension, logical detachment and callback COW still
need explicit validation before adopting this representation.

Frame and declared-property locations can initially use checked owner identity
plus slot index, with short VM-owned read/update operations. This may preserve
their hot Vec storage instead of putting every CV/property in a separate Rc.
Reacquire the location after each callback, and retain exact backing owners where
Zend does. The prototype must demonstrate the diagnostic guards and dynamic
property deletion/reinsertion behavior before this choice is adopted. If layout
cannot be preserved, introduce explicit allocation tickets for changed owners;
do not waive the OOM/usage gates.

Migrate basic frame/reference locations, array writes, object/static properties,
then assignment/compound/incdec/unset consumers. Remove `Loc::Ptr`, `follow` raw
pointer APIs and `Keep` manual drops only after every consumer has migrated.
Check typed-reference sources, magic access, deferred diagnostics and error
handlers that replace containers at each step.

### 4. Make collector ownership explicit

Preserve the collector algorithm and ordering first; change its representation.
Root-buffer entries should use weak typed handles so buffering itself does not
keep a value alive. Graph traversal upgrades these to explicit temporary strong
holds. Identity may use stable IDs or safe opaque Rc identity; never recover an
Rc from an address. Distinguish graph holds and real PHP owners in trial counts.
Strong root-buffer entries without compensating ownership rules would leak and
change destructor timing, so are not the default design.

Use the safe mutable array representation from stage 3 to detach child values.
Dismantle nodes in two phases: detach children/payloads under short borrows, then
drop detached values outside those borrows in the established free order. Preserve
resurrection, destructor fibers, WeakMap ephemerons, overflow buffering and object
handle reuse. Request reset must reject stale handles from previous requests.

The graph registry now stores typed weak object/array/reference handles. Key
addresses are opaque identities only. Strong counts come from Weak::strong_count;
short upgraded owners protect graph reads, and typed upgrades create garbage
holds. Drop those read owners before sampling trial counts. First-party trace
callbacks were audited: they do not enter PHP, mutate arrays, or inspect the
owning object's Rc count (Zip's count check concerns a separate archive handle).

Weak handles themselves have observable effects: Rc::make_mut relocates a unique
array with weak observers, and expired weak handles retain allocation headers.
Clear the registry before destructor callbacks and rebuild only from retained
garbage holds afterwards for ranking. Clear it again before releasing payloads;
final destruction resolves identities through indexed typed holds. The one
shared-array mutation block remains internal migration debt, not an ABI exception.

### 5. Replace allocator interception with explicit request accounting

Keep the pure safe Zend heap-model arithmetic. Introduce owner-bound accounting
tickets for PHP allocations, with capacity/kind, growth and release recorded once.
Inventory strings, arrays, object properties, references, frame/argument storage,
output/stream buffers, extension payloads and retained roots. Internal GC/compiler
bookkeeping is separate from PHP-visible allocations.

Run explicit accounting in shadow mode while the current allocator remains the
authoritative source. Compare usage/peak/OOM outcomes and investigate every
discrepancy. Replace calibration based on observed Rust allocator traffic with an
explicit initialization model. Preserve preflight checks, checked arithmetic,
pending OOM reporting and shutdown behavior. Remove `Counting`, allocation tags,
pointer headers and `#[global_allocator]` only after coverage is complete.

At checkpoint 19, the first migrated family was `Reference`. A move-only four-byte owner ticket
occupies its former location-registry field, preserving the 64-byte Reference,
8-byte ZRef and 16-byte Zval layouts. The ticket records request epoch, allocation
kind and initially an odd logical identity in an uncharged ledger. It releases the charge
after the value and typed-property sources are destroyed. The reference
allocation's ticket from a retired request cannot debit the new request's heap. This epoch
guarantee does not yet cover its string/array payloads, which still use Counting.
The transitional request is 80 bytes: the previous Rust Reference plus Rc header, rather than a
new claim about Zend's actual structure size. Changing the accounting source and
retuning that compatibility amount are separate steps.

The physical Rc allocation is marked owner-accounted while other allocation
families still use Counting. Weak reference locations can consequently hold
`Weak<Reference>` directly: the Rust header may survive the last strong owner,
but it no longer retains a PHP heap charge. This removes the serial/index
location registry and its lookup on each access. The owner ledger remains
transitional allocation metadata, not a location resolver.

The optional `heap-accounting-shadow` feature independently feeds the previous
physical allocation events into a second counter bank using the same safe model
arithmetic. `mem/heap_model.rs` enforces `forbid(unsafe_code)` and takes an
explicit model state; each lane owns a separate state value. No operation swaps
or temporarily replaces the production counter bank. It mirrors calibration,
preserved request allocations, limits, preflights, peak reset and soft/hard OOM
consumption, and exposes paired Rust
diagnostic snapshots. Normal builds compile out this observer. Compare each
family before promoting it; references are the first ownership-authoritative
family. A Weak-only retained header intentionally differs until the Weak expires;
an old-request owner intentionally cannot subtract from the new request. These
are explicit lifetime distinctions, not unexplained accounting drift. Compiler
exclusion and one-shot raw allocation kinds retain their existing contracts.

This step does not remove Counting or its unsafe headers. Strings, arrays,
properties, frames, buffers and extension payloads still require migration,
followed by explicit startup calibration and removal of allocator interception.

The independent-state requirement is backed by an optimized Linux regression:
the initial ambient-bank-switching prototype produced a self-branching INI test
entry and impossible comparisons in unrelated tests under Rust 1.100.0 / LLVM
23.1.5. Debug tests and an extracted standalone model did not reproduce it.
With explicit independent model states, all 156 optimized engine tests pass with
the original test inputs and assertions. The prototype was rejected; the
underlying optimizer interaction was not independently diagnosed, so this is
not a claim of an identified upstream compiler defect.

Checkpoint 19 macOS validation: 843 workspace Rust tests passed, two ignored;
156 engine tests passed with the shadow feature; all 1072 local differential
cases and 17 optimized native ABI tests passed. Default/reduced builds have zero
warnings and formatting is clean. All 119 warm-cache cross-request responses
matched. A hand-run reference/callback/cycle probe matched the checkpoint-18
binary and pinned PHP, including exit status. The same PHPT harness, four jobs
and a 60-second timeout measured both versions: WeakRefs 35/0/0/0, Zend
5270/33/130/3 and SPL 795/5/2/1 (pass/fail/skip/stale). SPL and WeakRefs have no
verdict changes; two Zend flips involve the documented random-value tests.

Two interleaved baseline/candidate pairs, best of five per benchmark, measured
the following CPU nanoseconds per iteration. These are observations, including
code-generation effects, rather than causal claims about individual functions.

| Benchmark | Checkpoint 18 | Checkpoint 19 |
| --- | ---: | ---: |
| Empty loop | 19.09 | 17.86 |
| Function call | 147.84–147.99 | 151.77–153.04 |
| Array access | 56.59–56.77 | 55.81–55.90 |
| Array write | 77.34–77.98 | 74.54–77.07 |
| Reference array write | 116.34–117.26 | 118.27–118.73 |
| Property access | 57.67–57.88 | 56.78–57.00 |
| Property write | 70.28–70.76 | 69.05–73.29 |
| Property dimension write | 174.96–176.44 | 177.28–180.02 |
| Dynamic property write | 96.76–97.54 | 100.01–100.98 |
| Static property write | 115.67–116.76 | 121.92–122.83 |
| Object cycle GC | 2799.20–2808.90 | 2834.50–2838.90 |
| Array cycle GC | 1501.75–1502.85 | 1534.10–1534.50 |
| Native declared reference | 180.94–182.12 | 181.52–183.56 |
| WeakMap access | 129.37–130.26 | 131.81–133.01 |
| WeakMap reference write | 165.74–166.11 | 153.32–154.38 |
| Reference creation/release | 81.41–81.59 | 83.27–84.46 |

Function calls and reference creation/release are approximately 3% slower,
and static-property writes approximately 5% slower; these remain measured costs
to track. WeakMap shared-reference writes are approximately 7% faster. In three
runs per version, the 10,000-map workload reported identical PHP usage at its
four snapshots: 5359312/6447848/6447848/2277552 bytes. Baseline RSS was
36.72–38.88 MiB and candidate RSS 36.44–39.09 MiB. Those overlapping samples establish neither
a general RSS bound nor zero metadata cost. Saved executable replacement during
benchmarks was followed by candidate restoration and hash verification.

Linux final validation also passed: 156 optimized engine tests with the shadow
feature, 119 warm-cache responses and all 29 focused WeakMap/memory/SPL cases
matched the pinned reference, including OOM output and exit status. The unchanged
INI runtime probe matched all three executables (checkpoint 18, checkpoint 19,
reference) on both macOS and Linux, 532 bytes each. Linux release/test builds
reported zero warnings.

One Linux baseline/candidate pair, best of seven per case, measured CPU
nanoseconds per iteration:

| Benchmark | Checkpoint 18 | Checkpoint 19 |
| --- | ---: | ---: |
| Empty loop | 16.91 | 16.95 |
| Object cycle GC | 2650.58 | 2681.93 |
| WeakMap access | 128.57 | 129.33 |
| WeakMap reference write | 152.51 | 150.48 |
| Reference creation/release | 61.85 | 69.19 |

Reference creation/release is approximately 12% slower on this Linux rig, a
larger relative cost than on macOS. Keep this distinction when evaluating the
owner ledger; the independent model arithmetic is safe, but allocation-owner
metadata and request bookkeeping still have a measured cost.

Saved checkpoint-19 executable SHA-256 values: macOS
`2733ae761db30248973222e0ec69037f513de3d10d2f8af19e491e48591cf42b`, Linux
`f7d240a4af59cbc84fdd6a51539d30b559223ecb216218964a71a82ced995a93`.

Checkpoint 20 extends ownership accounting to the existing 40-byte
`Rc<Vec<u8>>` string header. The byte Vec's allocation, capacity and growth
remain on the transitional allocator; this is not full string-buffer accounting.

`ZStr` wraps an opaque `StringHandle`, both still 16 bytes. `rc()` exports that
handle instead of a raw Rc, so callers cannot retain an unaccounted strong owner
or introduce a Weak observer. Handles preserve Rc identity and counts for
interning and compiler bindings. Thaw shares handles and restores per-view flags.
At checkpoint 22 its wider temporary handle vector was allocator-observed, not
generally under a compiler pause. Checkpoint 23 below separates its added Rust
metadata from PHP accounting. Cache lookup/freeze pause scopes do not cover
runtime template instantiation.

Each string handle carries an eight-byte inline ticket: a checked, non-reused
56-bit request epoch and a flag byte. Sixteen typed flag states encode UTF8,
interning, raw allocation kind and armed release. Invalid flag discriminants
retain the niche needed by the 16-byte Zval enum; an unrestricted byte/word would
lose that layout. Compile-time assertions guard ZStr/StringHandle/Zval sizes.

Construction starts with an armed reservation, allocates the original Rc header
and then disarms the completed handle. Clones copy an unarmed descriptor without
updating any table. The last Rc owner arms release in StringHandle::drop; field
order drops its Rc/bytes before the accounting ticket. Exclusive into_vec takes
the Rc safely through Option, moves the original Vec and arms the retired header;
a shared transfer clones exact length while the surviving owner retains the
charge. Shared mutation uses Rc::new_cyclic with an unused, non-escaping Weak to
allocate the header before Vec::clone, preserving the former Rc::make_mut order
without unsafe initialization or an extra empty-Vec assignment.

Fixed-size reference and string headers are small-bin allocations, so they need
no tail identity. The per-allocation atomic ID is removed. Reference ledger rows
shrink from 40 to 16 bytes (nonzero epoch plus raw kind), while strings have no
ledger rows at all. The initial per-string shared-ledger prototype preserved
behavior but added substantial concat/COW overhead; it was replaced by these
inline descriptors. String-header epoch protection does not cover its byte Vec,
which must still be migrated before Counting and allocator headers can disappear.

Checkpoint 20 macOS validation: 852 workspace Rust tests passed, two ignored;
167 engine tests passed with the shadow feature; all 1073 local differential
cases, 17 optimized native ABI tests and 122 warm-cache cross-request responses
passed. Default and reduced builds have zero warnings. The new binary-string,
COW, shared binding and buffer-transfer probe matched checkpoint 19 and pinned
PHP byte for byte, including exit status.

The same PHPT harness, four jobs and a 60-second timeout measured checkpoint 19
and checkpoint 20 respectively: WeakRefs 35/0/0/0 for both; Zend
5269/34/130/3 versus 5270/33/130/3; SPL 795/5/2/1 for both; standard strings
693/8/55/0 versus 692/9/55/0. The only verdict changes were the documented
random_int test `attributes/deprecated/message_004.phpt` and unseeded
`str_shuffle.phpt`. Both compare independently randomized output; there were
no deterministic verdict changes.

Two interleaved baseline/candidate pairs, best of five, measured CPU nanoseconds
per iteration below. These include code-generation effects across the binary.

| Benchmark | Checkpoint 19 | Checkpoint 20 |
| --- | ---: | ---: |
| Empty loop | 17.85–17.88 | 16.14–16.31 |
| Function call | 151.14–153.34 | 148.49–149.03 |
| Array access | 55.85–55.87 | 53.57–53.96 |
| Array write | 75.08–75.78 | 75.22–75.66 |
| Reference array write | 116.65–119.35 | 118.42–120.38 |
| Property access | 57.51–57.67 | 54.25–54.46 |
| Property write | 69.48–71.09 | 71.87–72.86 |
| Property dimension write | 179.24–179.84 | 185.40–186.68 |
| Dynamic property write | 98.04–98.63 | 100.59–102.02 |
| Static property write | 121.84–124.53 | 129.24–129.67 |
| Object cycle GC | 2825.10–2851.05 | 2881.35–2891.80 |
| Array cycle GC | 1530.40–1532.75 | 1541.25–1543.50 |
| Native declared reference | 181.62–183.10 | 190.61–192.22 |
| WeakMap access | 129.59–133.65 | 136.88–137.09 |
| WeakMap reference write | 152.09–154.68 | 156.46–157.49 |
| Reference creation/release | 84.07–84.52 | 76.24–77.45 |
| String concatenation | 118.06–118.39 | 128.13–128.77 |
| String creation/release | 259.68–259.94 | 269.85–272.49 |
| Shared string clone/release | 31.73 | 29.48–29.54 |
| String COW | 157.75–158.92 | 164.52–166.43 |

Concatenation costs approximately 9% more, string creation/release 4–5% and COW
4–5%; shared clones are approximately 7% faster. Property, native-reference and
WeakMap costs also remain visible above. A 100,000-string workload plus 100,000
shared copies reported identical PHP usage at all three snapshots:
11100452/15311436/489852 bytes. Three baseline RSS samples were
55394304–55607296 bytes; candidate samples were 55918592–55984128 bytes.
These samples do not establish a general RSS bound. All final benchmarks used
saved executable paths and verified that the canonical candidate stayed unchanged.

Linux validation passed all 167 optimized engine tests with the shadow feature,
122 warm-cache responses and 31 focused WeakMap/memory/SPL/string cases against
the pinned reference, including OOM bytes and exit status. Default release and
optimized engine builds have zero warnings. A best-of-seven CPU sample measured:

| Benchmark | Checkpoint 19 | Checkpoint 20 |
| --- | ---: | ---: |
| Empty loop | 17.10 | 17.14 |
| Object cycle GC | 2687.66 | 2716.32 |
| WeakMap access | 129.30 | 136.72 |
| WeakMap reference write | 150.57 | 152.98 |
| Reference creation/release | 68.99 | 66.05 |
| String concatenation | 99.16 | 108.39 |
| String creation/release | 239.58 | 248.33 |
| Shared string clone/release | 30.09 | 31.31 |
| String COW | 141.43 | 143.10 |

Linux shared-clone performance differs from macOS: approximately 4% slower in
this sample. Concatenation remains approximately 9% slower on both platforms.
Saved checkpoint-20 executable SHA-256 values: macOS
`82d1745932f14cab703a5286266b88af3c45fe3c8c66f5a95bbb910db0952e15`, Linux
`13db1e6caaffaba01cad0d950020cba085e22d067893d3fcd220a384d26cc82d`.

Checkpoint 21 introduces `byte_buffer::ByteBuffer` with a private Vec and an
eight-byte provenance descriptor. The module forbids unsafe code. Allocation
size is capacity, and pointer values are opaque tail identities only. Exact
copies, individual Vec growth operations and final release feed the production
model explicitly; a scope marks their physical allocations owner-accounted.
An unwind guard records any completed capacity change. Slice mutation cannot
change the Vec allocation, and no API exports a mutable Vec or drops its ticket
while exporting the allocation.

The initial reservation wrapper exposed a concrete panic-provenance bug: a
capacity-overflow panic could consume the next-allocation marker, missing 48
bytes of panic usage/peak in a shadow regression. Operations within spare
capacity now execute directly; impossible capacities reach Vec's own panic
before setting a marker. Existing-buffer reallocations retain their original
tag without setting a new-allocation marker. The regression checks empty and
nonempty buffers while the panic payload is still alive, as well as after drop.

Copies from slices and shared string COW now allocate owned byte buffers.
`ZStr::into_buffer` moves the original buffer with its descriptor, preserving
capacity and provenance through temporary concatenation and sodium's native
byte mutations. Shared transfer copies exact length. Existing arbitrary Vec
inputs remain explicitly legacy: no header inspection, retrospective charge or
unsafe adoption is added. Their producers still need migration before allocator
interception can be removed. Empty Vecs acquire provenance on their first actual
growth; compiler-excluded buffers remain excluded on later reallocations. An old
owned buffer cannot debit a new request, even after transfer and further growth.

The eight-byte descriptor increases the physical Rc allocation from 40 to 48
bytes, while the PHP header compatibility request stays 40. ZStr, StringHandle
and Zval remain 16 bytes. In shadow builds only, the allocator tag retains the
original 40-byte header request alongside kind/owned bits. The observer still
gets header lifetime and kind from physical alloc/free events independently of
owner release. Payload sizes remain independently observed actual capacities.
Normal builds have no request-projection bits or observer scope state. Measure
the added physical metadata rather than claiming layout preservation for the
Rc allocation itself.

Checkpoint 21 final macOS validation: all 1074 local differential cases, 855
workspace Rust tests (two ignored), 173 engine tests with shadow accounting and
17 optimized native ABI tests passed. All 125 warm-cache cross-request responses
matched. Default workspace release and reduced-provider builds have zero warnings.
New tests cover capacity-preserving moves, exact-length clones, failed reservation
and its live panic payload, raw/excluded provenance, large-tail and huge growth,
and old-request growth/transfer/drop. The new PHP growth probe matched the
reference's complete 846 output bytes and exit status across empty, small, large
and greater-than-2-MiB strings.

Final PHPT comparison used the same harness, four jobs and 60-second timeout for
checkpoint 20 and checkpoint 21. WeakRefs stayed 35/0/0/0, SPL 795/5/2/1,
standard strings 692/9/55/0 and sodium 28/3/0/0 (pass/fail/skip/stale). Zend
changed from 5271/32/130/3 to 5268/35/130/3. The three changed verdicts are
`attributes/deprecated/{class_constants,constants}/value_unknown_at_compile_time_001.phpt`
and `attributes/deprecated/message_004.phpt`; each prints an independently chosen
`random_int(1, 2)` suffix. Their source was checked directly. There were no
deterministic verdict changes.

Two interleaved pairs, best of five runs, measured elapsed nanoseconds per
iteration with `hrtime`. These include scheduling and binary code-generation
effects; they are not isolated CPU-cycle measurements or causal attribution.

| Benchmark | Checkpoint 20 | Checkpoint 21 |
| --- | ---: | ---: |
| Empty loop | 16.18–16.31 | 16.15–16.17 |
| Function call | 148.34–149.31 | 148.22–148.97 |
| Array access | 53.58–53.89 | 54.28–55.29 |
| Array write | 74.68–76.32 | 74.24–76.42 |
| Reference array write | 119.03–119.85 | 119.17–120.36 |
| Property access | 53.67–55.74 | 55.28–55.92 |
| Property write | 72.29–72.32 | 72.50–72.73 |
| Property dimension write | 185.29–186.22 | 185.68–187.27 |
| Dynamic property write | 99.09–100.49 | 98.17–99.86 |
| Static property write | 128.11–129.91 | 129.53–129.66 |
| Object cycle GC | 2882.40–2889.80 | 2868.50–2877.00 |
| Array cycle GC | 1541.60–1543.55 | 1537.15–1545.55 |
| Native declared reference | 190.26–193.41 | 192.41–192.51 |
| WeakMap access | 136.76–138.56 | 140.31–141.50 |
| WeakMap reference write | 157.11–157.84 | 156.92–157.24 |
| Reference creation/release | 77.57–78.77 | 78.66–79.91 |
| String concatenation | 127.87–128.03 | 129.51–130.23 |
| String creation/release | 269.42–271.82 | 267.26–270.64 |
| Shared string clone/release | 29.50–29.56 | 29.49–32.91 |
| String COW | 167.10–167.42 | 181.70–185.70 |
| Fiber resume/suspend round trip | 575.45–579.85 | 574.97–575.92 |

String COW costs approximately 9–11% more and concatenation 1–2% more than
checkpoint 20. WeakMap access is also approximately 2–3% slower. Shared-copy
samples vary from parity to approximately 12% slower; retain both pairs rather
than claiming no change. Empty loops, calls and Fiber switches are approximately
flat. All final samples used saved executable paths and verified the canonical
candidate hash afterwards.

Three macOS samples of 100,000 strings plus 100,000 shared copies reported
identical PHP usage at all three snapshots: 11100452/15311436/489852 bytes.
Baseline peak RSS was 55951360–56016896 bytes; candidate RSS was
56016896–56115200 bytes. These overlapping samples do not establish zero metadata
cost or a general RSS bound.

Linux final validation (Rust 1.100.0, versus macOS Rust 1.97.1) passed all 173
optimized engine tests with shadow accounting, 125 warm-cache responses and 32
focused WeakMap/memory/SPL/string cases against the pinned reference, including
OOM output and exit status. Default release and optimized tests have zero warnings.
One baseline/candidate pair, best of seven, measured elapsed ns/iteration:

| Benchmark | Checkpoint 20 | Checkpoint 21 |
| --- | ---: | ---: |
| Empty loop | 16.61 | 17.51 |
| Object cycle GC | 2709.04 | 2714.31 |
| WeakMap access | 139.24 | 141.23 |
| WeakMap reference write | 153.80 | 161.97 |
| Reference creation/release | 64.60 | 65.27 |
| String concatenation | 108.90 | 110.96 |
| String creation/release | 248.31 | 248.29 |
| Shared string clone/release | 31.05 | 32.82 |
| String COW | 144.89 | 162.72 |
| Fiber resume/suspend round trip | 575.01 | 571.28 |

Linux COW costs approximately 12% more; concatenation 2% more. Empty loops,
WeakMap reference writes and shared copies cost approximately 5–6% more in this
sample, unlike the flat macOS empty-loop result. Fiber switches remain flat.
Do not infer a portable slowdown bound from one Linux pair.

Three Linux memory samples reported identical PHP snapshots within that platform:
11087996/15286692/489684 bytes. Baseline peak RSS was 68964352–68993024 bytes;
candidate RSS was 70139904–70201344 bytes, approximately 1.1–1.2 MiB higher.
Each sample used a fresh Python helper with one PHP child; RSS is that child's
`getrusage(RUSAGE_CHILDREN).ru_maxrss`, converted from Linux KiB to bytes.
This is a measured workload cost, not a general per-string RSS formula.

Saved checkpoint-21 executable SHA-256 values: macOS
`5726467c0a13e7603a923a72b1662e00079079856ef1fc1ea06bdcef8fcda487`, Linux
`28746998b62089ba36955bcb3510651e85663b2cddbf044c82d9cb489424844d`.

Next migrate the exact-capacity concat producers in `vm/ops.rs`, the checked
`str_repeat` producer and compiler-template owned copies. Reuse the standard
library's bulk-copy operations; do not turn repetition into one append per
repetition. Template bound strings must continue sharing their validated current
request handles. Later string transforms need capacity/growth audits rather than
mechanical replacement: copying then appending is not equivalent to reserving
the final exact length. Third-party Vec results also remain a producer-boundary
problem; copying solely to hide legacy provenance would change peak usage.

Checkpoint 22 migrates both exact-capacity concat producers in `vm/ops.rs`,
`str_repeat`, the five ASCII case builtins, `ZStr::to_ascii_lowercase` and owned
compiler-template copies to ByteBuffer allocations. Ordinary Vec inputs elsewhere
remain transitional. No retrospective adoption or extra payload copy is added.

`ByteBuffer::with_capacity` uses exact reservation. `ByteBuffer::repeat` checks
the capacity domain before setting its physical-allocation marker, then calls the
standard library's single-allocation bulk-copy repetition implementation. The
installed Rust 1.97.1 source was checked directly: its exact reservation precedes
the initial copy and subsequent doubling/remainder copies. Empty input and zero
count allocate no payload. The builtin retains its PHP integer-overflow and huge
request preflight before construction; the Rust helper retains std's panic path
outside the marker for impossible capacities. Shadow tests compare size, kind,
peak and panic-payload events with independent allocator observations.

ASCII transforms copy exact length and mutate the byte slice in place. Source
ownership is retained through result-header construction in strtolower/strtoupper;
ucfirst/lcfirst/ucwords keep their existing earlier temporary release points.
A standalone Rust drop-order probe confirmed the former expression temporary and
the new source local both release after constructing the result header. Unchanged
lowercase ZStr values still return a shared owner. Empty/UTF8/interned metadata
rules remain unchanged. The ucwords delimiter copy also owns its allocation.

Template owned strings now copy into an owner-accounted buffer before allocating
their Rc header. Bound strings still share current-request handles, and per-buffer
thaw caching and per-view flags are unchanged. Runtime template instantiation is
charged; only explicit cache lookup/freeze scopes are paused. Buffer provenance
captures that actual caller state without adding a blanket thaw pause. The
temporary handle vector's Rust metadata still needs separate accounting, as noted
above. These producers use
the existing 32-byte buffer and 16-byte ZStr/StringHandle/Zval layouts, adding no
new per-string metadata beyond checkpoint 21.

Checkpoint 22 macOS validation: all 1075 local differential cases, 856 workspace
Rust tests (two ignored), 175 engine tests with shadow accounting and 17 optimized
native ABI tests passed. All 128 warm-cache cross-request responses matched.
Default workspace release and reduced-provider builds have zero warnings.
The focused producer probe matched the reference's 1447 output bytes, the repeat
overflow fatal matched all 352 bytes and exit 255, and the temporary concat memory
probe matched all 153 bytes and exit 0. The new ASCII-pair benchmark accompanies
the existing empty-loop/call/array/property/GC/string/Fiber baseline comparisons.

PHPT comparison used the same harness, four jobs and 60-second timeout for
checkpoint 21 and checkpoint 22. Every verdict was unchanged: WeakRefs
35/0/0/0, Zend 5270/33/130/3, SPL 795/5/2/1, standard strings 692/9/55/0 and
sodium 28/3/0/0 (pass/fail/skip/stale). These are the measured results of this
pair, including existing failures and the enabled randomized tests.

Two interleaved pairs, best of five runs, measured elapsed ns/iteration with
`hrtime`, including scheduling and whole-binary code-generation effects:

| Benchmark | Checkpoint 21 | Checkpoint 22 |
| --- | ---: | ---: |
| Empty loop | 16.28–16.30 | 16.27–16.37 |
| Function call | 148.55–149.65 | 150.45–151.63 |
| Array access | 54.23–54.30 | 54.10–54.41 |
| Array write | 74.84–75.68 | 77.23–78.11 |
| Reference array write | 117.57–119.81 | 119.34–119.35 |
| Property access | 53.93–56.99 | 52.95–53.01 |
| Property write | 71.65–72.28 | 72.17–72.29 |
| Property dimension write | 186.29–186.41 | 187.35–187.46 |
| Dynamic property write | 99.99–100.36 | 100.02–100.19 |
| Static property write | 129.94–131.42 | 130.41–131.17 |
| Object cycle GC | 2863.65–2879.10 | 2875.45–2896.30 |
| Array cycle GC | 1541.55–1544.00 | 1542.25–1543.35 |
| Native declared reference | 192.04–192.68 | 192.06–194.40 |
| WeakMap access | 140.03–141.69 | 141.62–143.32 |
| WeakMap reference write | 157.62–158.25 | 156.86–158.66 |
| Reference creation/release | 77.77–80.42 | 79.82–80.37 |
| String concatenation | 129.13–130.39 | 138.84–142.84 |
| String creation/release | 274.00–274.56 | 273.48–276.12 |
| Shared string clone/release | 29.71–31.75 | 29.16–31.91 |
| String COW | 185.26–190.55 | 185.01–187.04 |
| Fiber resume/suspend round trip | 577.77–579.64 | 578.64–580.37 |
| ASCII lowercase/uppercase pair | 477.91–481.47 | 476.56–478.47 |

Concat costs approximately 6–11% more than checkpoint 21. Array writes cost
approximately 3% more and function calls 0.5–2% more. Repetition-driven string
creation, ASCII pairs, COW and Fiber switches have similar ranges; shared-copy
samples vary between pairs. These observations do not identify a cause for each
whole-binary change. All samples used saved executables and verified the canonical
candidate hash afterwards.

Three macOS samples of 100,000 strings plus 100,000 shared copies reported
identical PHP usage snapshots: 11100452/15311436/489852 bytes. Baseline peak RSS
was 56049664–56098816 bytes; candidate RSS was 55672832–55787520 bytes. This
workload's lower samples are not a general memory-saving claim; the physical
per-string metadata layout is unchanged from checkpoint 21.

Linux final validation passed 175 optimized engine tests with shadow accounting,
128 warm-cache responses and 34 focused WeakMap/memory/SPL/string cases against
the pinned reference, including repeat overflow, OOM bytes and exit status.
Default release and optimized tests have zero warnings. One pair, best of seven,
measured elapsed ns/iteration:

| Benchmark | Checkpoint 21 | Checkpoint 22 |
| --- | ---: | ---: |
| Empty loop | 17.38 | 16.75 |
| Object cycle GC | 2717.28 | 2708.19 |
| WeakMap access | 141.04 | 141.41 |
| WeakMap reference write | 163.23 | 164.70 |
| Reference creation/release | 66.52 | 66.53 |
| String concatenation | 113.68 | 124.08 |
| String creation/release | 248.28 | 253.11 |
| Shared string clone/release | 31.36 | 32.42 |
| String COW | 160.85 | 169.08 |
| Fiber resume/suspend round trip | 571.28 | 572.94 |
| ASCII lowercase/uppercase pair | 399.70 | 416.16 |

Linux concat costs approximately 9% more, string creation 2%, shared copies 3%,
COW 5% and ASCII pairs 4% more in this sample. Empty loops are approximately 4%
faster; Fiber switches are flat. Preserve the platform distinction rather than
extrapolating the flat macOS ASCII/COW ranges to Linux.

Three Linux memory samples reported identical PHP snapshots within that platform:
11087996/15286692/489684 bytes. Baseline peak RSS was 70189056–70238208 bytes;
candidate RSS was 70520832–70537216 bytes, approximately 0.3 MiB higher. Each
sample used a fresh helper with one PHP child and Linux `ru_maxrss` converted
from KiB to bytes. The opposing macOS/Linux RSS deltas do not establish a portable
per-string change.

Saved checkpoint-22 executable SHA-256 values: macOS
`29442e7cbc50c89cdcec5539c0b8bd907d64c2b0e04179200cc3acd51d217018`, Linux
`1bb9c28450aa68df63e1598215af9c65cb70bd6fd10f057ad776a9410b9581a6`.

Before allocator removal, separately audit the transient Thaw vectors using the
actual caller scopes and cold/warm compilation-limit probes. Compare their added
Rust metadata with the original pointer-sized handle storage; a general compiler
pause cannot be assumed. Additional Vec-producing string/formatting/stream paths
and other allocation families still require ownership migration.

Checkpoint 23 addresses the widened transient string-cache table, not the
long-lived template byte data. An initial same-root/same-port HTTP probe used
saved checkpoints 19, 20 and 22 plus pinned PHP. Each version started a fresh
process, primed the driver, then included the same payload cold and warm, with
unlimited/2M/4M request limits. Cold peaks and retained usage were unchanged across
the three Rust versions. At 1024 distinct payload strings, warm peak rose from
613988 to 622180 bytes after checkpoint 20; at 4096 it rose from 953956 to 986724.
That is 8 KiB and 32 KiB of additional peak from the widened cache slots.
Pinned PHP's corresponding peaks were 604816 and 1071760 bytes, with different
startup/retained usage. This probe therefore exposes an existing compilation
model gap; restoring the earlier slot footprint is not full PHP heap parity.

`zval::StringTable` now keeps pointer-sized `Option<Rc<ByteBuffer>>` slots and an
excluded ticket sidecar, each eight bytes per slot on 64-bit targets. The slot Vec
has explicit BufferAllocation ownership, including capacity, kind, pointer identity
and request epoch. The sidecar alone is initialized under pause, before the charged
buffer, so no fallible metadata construction follows a charged allocation.
Capacity validation precedes the allocation marker. No blanket pause surrounds
thaw or its payload/header initialization, and no new shadow size projection is
needed: the physical accounted slots themselves have the original pointer stride.

The private table transfers a complete live handle into its two fields using
safe Option::take and mem::replace with an inert ticket. It returns complete
opaque handles, preserving Rc identity, strong counts and per-view flags. No raw
Rc owner escapes. Initialization is lazy and retryable after panic; checked
indexing rejects an invalid index before invoking its initializer. Drop rebuilds
ordinary handles in slot order and drops them through their existing final-owner
policy, then frees the slot Vec and releases its charge. The excluded sidecar
drops afterwards. Four regressions check original slot footprint, escaped ownership
and flags, failure/retry/index behavior, and retired-request release; the shadow
regression also covers raw/excluded/zero-length and live panic-payload events.

Physical slot payload remains 16 bytes total per entry (two vectors instead of
one); the split adds one Vec allocation header and stack metadata, not another
per-string payload copy. External ZStr/StringHandle/Zval layouts remain 16 bytes.
`tests/bench/thaw_accounting.py` records cold/warm/limited HTTP responses and request
latencies for explicitly supplied binaries without assuming model equivalence.
Confirmed hard server exits are recorded; live-server network failures still fail.

Checkpoint 23 macOS validation passed all 1075 local differential cases, 860
workspace Rust tests (two ignored), 180 engine tests with shadow accounting and
17 optimized native ABI tests. All 128 warm-cache responses matched. Default
workspace release and reduced-provider builds have zero warnings.

The committed probe measured four string counts with five warm requests per
process. All 36 checkpoint-23 response status/body pairs, including cold, warm,
2M/4M limits and priming, exactly matched saved checkpoint 19. Cold peaks and
retained usage remained equal to checkpoint 22. Warm peaks were:

| Distinct payload strings | Checkpoint 19 | Checkpoint 22 | Checkpoint 23 |
| --- | ---: | ---: | ---: |
| 0 | 491248 | 491248 | 491248 |
| 128 | 507936 | 508456 | 507936 |
| 1024 | 613988 | 622180 | 613988 |
| 4096 | 953956 | 986724 | 953956 |

Best warm HTTP request times from these five samples, including request/VM and
network overhead, were 1.716/1.825/1.811/2.146 ms for checkpoint 22 versus
2.138/1.835/1.774/2.072 ms for checkpoint 23 in the same count order. The empty
payload sample was slower, while larger payload samples were close or faster.
This single process pair does not establish a compilation-only timing bound.

An additional limit probe at 8192/12288/16384 strings, with two warm requests
per process, restored all 18 checkpoint-19 responses and observed no server exit.
The 12288-string case is consequential: checkpoint 22's warm peak was 1953380
bytes with a 4 MiB real peak and a fatal at a 2 MiB limit. Checkpoints 19 and 23
instead report 1855076 bytes, a 2 MiB real peak and complete that request. Pinned
PHP still raises a 2 MiB compile OOM there. At 16384 strings, all Rust versions
raise the limited-request fatal, with an extra trace absent from PHP. These are
deterministic pre-existing compilation-model differences, not stale expectations
or evidence of complete limit parity. The changes restore the original storage
budget while making its ownership explicit.

Three additional interleaved server runs per version measured the affected warm
path with a fresh Python helper owning exactly one PHP child. macOS child
`ru_maxrss` is reported in bytes. With 4096 strings, checkpoint-22 peak RSS was
30982144–31129600 bytes versus 31162368–31375360 for checkpoint 23. Best-of-five
warm request times were 2.101/2.143/2.113 ms versus 2.455/2.332/2.171 ms: roughly
3–17% slower in these pairs. With an empty payload, RSS was 25575424–25591808
versus 25624576–26099712 bytes, and request times 1.801/1.906/1.818 versus
1.782/1.884/1.909 ms. The initial empty-payload timing difference did not persist
uniformly. These whole-request samples include VM startup, networking and cache
restoration; they do not establish a portable overhead bound.

Two interleaved baseline/candidate pairs, best of five, measured elapsed
ns/iteration with hrtime. Whole-binary code generation and scheduling contribute:

| Benchmark | Checkpoint 22 | Checkpoint 23 |
| --- | ---: | ---: |
| Empty loop | 16.54–16.94 | 16.70–16.75 |
| Function call | 150.79–152.80 | 150.59–150.88 |
| Array access | 55.40–55.80 | 54.81–55.47 |
| Array write | 77.72–79.00 | 74.94–75.41 |
| Reference array write | 121.71–123.28 | 120.52–121.49 |
| Property access | 55.81–56.10 | 55.81–55.94 |
| Property write | 73.72–73.79 | 74.52–74.92 |
| Property dimension write | 190.22–191.74 | 189.98–190.04 |
| Dynamic property write | 101.10–101.57 | 102.59–102.95 |
| Static property write | 132.56–133.47 | 130.60–131.25 |
| Object cycle GC | 2937.90–2961.70 | 2939.30–2959.05 |
| Array cycle GC | 1562.85–1566.95 | 1563.75–1604.45 |
| Native declared reference | 196.35–199.54 | 192.52–196.57 |
| WeakMap access | 143.34–145.50 | 142.16–142.24 |
| WeakMap reference write | 158.33–160.78 | 159.22–160.69 |
| Reference creation/release | 79.78–80.39 | 81.64–81.70 |
| String concatenation | 141.91–142.06 | 141.62–142.55 |
| String creation/release | 274.90–281.04 | 276.19–278.77 |
| Shared string clone/release | 29.66–30.93 | 31.23–31.45 |
| String COW | 187.19–187.48 | 182.93–183.75 |
| Fiber resume/suspend round trip | 583.25–590.98 | 585.98–588.57 |
| ASCII lowercase/uppercase pair | 484.68–485.02 | 474.29–480.87 |

Shared clones cost roughly 2–5% more and reference creation/release 2% more
in these pairs; property and dynamic-property writes also have small increases.
Other ranges vary in both directions. These CLI workloads do not enable compiled
caching, so they mainly observe whole-binary effects rather than the new table.
Saved paths were used and the canonical candidate hash stayed unchanged.

Three CLI string-workload RSS samples were 55820288–56918016 bytes for checkpoint
22 versus 55754752–55967744 for checkpoint 23; PHP usage snapshots were identical
at 11100452/15311436/489852 bytes. This workload does not exercise warm thaw.

The same PHPT harness (four jobs, 60-second timeout) compared checkpoints 22/23:
WeakRefs stayed 35/0/0/0, Zend 5269/34/130/3, SPL 795/5/2/1 and sodium 28/3/0/0.
Standard strings changed from 692/9/55/0 to 693/8/55/0 solely because the unseeded
`str_shuffle.phpt` printed matching random output in the latter run. Its source
was checked directly; no deterministic verdict changed.

Linux passed all 180 optimized engine tests with shadow accounting, 128 warm-cache
responses and 34 focused WeakMap/memory/SPL/string cases against pinned PHP,
including OOM bytes and exit codes. Default release and optimized tests have zero
warnings. One best-of-seven CLI pair measured elapsed ns/iteration:

| Benchmark | Checkpoint 22 | Checkpoint 23 |
| --- | ---: | ---: |
| Empty loop | 17.42 | 17.19 |
| Object cycle GC | 2772.83 | 2767.01 |
| WeakMap access | 144.08 | 145.33 |
| WeakMap reference write | 167.04 | 157.11 |
| Reference creation/release | 68.78 | 66.42 |
| String concatenation | 126.76 | 128.40 |
| String creation/release | 258.40 | 259.27 |
| Shared string clone/release | 32.32 | 33.72 |
| String COW | 171.64 | 156.56 |
| Fiber resume/suspend round trip | 579.50 | 583.18 |
| ASCII lowercase/uppercase pair | 424.19 | 428.26 |

Shared-copy cost increased about 4%; COW fell about 9%, WeakMap reference writes
6% and reference churn 3% in this pair. Other changes are about 1% or smaller.
These CLI measurements also do not execute the new warm-cache table. Three CLI
RSS samples were 70299648–70352896 bytes versus 70021120–70082560; PHP snapshots
were identical within Linux at 11087996/15286692/489684 bytes. The affected server
path's physical cost is measured separately above rather than inferred from CLI.

Saved checkpoint-23 executable SHA-256 values: macOS
`af449c423fc5a8b29d5dad528bdc15851e77162073e1190d1d88580b27ec2566`, Linux
`472c5ec2c6a5cc51364fcbc81d07b3f3de347936537673df112a7cdd74b1e3bf`.

Checkpoint 24 migrates the raw payload stored by every `ObBuffer` to
`ByteBuffer`, including allocation, growth, cleanup, handler moves and the bytes
returned by `ob_end`. The output layer now forbids unsafe code. Its sole native
`fcntl(F_GETFD)` query lives in `vm/output_fd.rs`, whose only exception is that
OS ABI call; it accepts a descriptor integer and accesses no Rust-owned memory.
This removes no allocator-header unsafe by itself: it removes another payload
family's dependence on those headers.

The owner ticket adds eight bytes to the payload wrapper. Zend stores output
handler flags as C `int` (`main/php_output.h`); using `i32` for the stored field
recovers padding, preserving the existing 88-byte default-provider / 80-byte
reduced-provider `ObBuffer` stride on 64-bit targets. Compile-time assertions
protect both layouts. The PHP-facing input remains `i64` and truncates into the
stored flags as the reference's C call does. Existing status flag masking is
unchanged. Allocation sizes and the 4 KiB/16 KiB growth policy remain unchanged.

Two regression tests failed on checkpoint 23 before this change and pass with
owned buffers. First, calling `raw_next()` before an existing Vec reallocation
left a marker for an unrelated later allocation: a following ordinary string
header was charged 20 bytes rather than its normal 36. Existing buffers now
retain raw provenance through their owner ticket; only a zero-capacity buffer
arms the marker. Second, dropping returned output bytes after a request reset
incorrectly debited the next request by the old capacity. The returned
`ByteBuffer` retains its request epoch and cannot charge or debit a later heap.

`owned_buffer_lifecycle.php` compares binary snapshots, nested buffers, chunked
callbacks, cleanup and returned raw content with pinned PHP. The same case is
included in the repeated HTTP source-cache corpus. Callback-produced Vecs,
`Out::Capture`, stderr and SAPI capture buffers still use transitional accounting;
they are separate remaining families. The global allocator and cross-stack fiber
ownership also remain unfinished.

Checkpoint 24 macOS validation passed all 1076 local differential cases,
862 workspace tests (two ignored), 182 engine tests with shadow accounting,
17 optimized native-extension ABI tests and 131 cross-request HTTP responses.
Default release, tests and reduced-provider checks compiled without warnings.
Using the same PHPT harness and corpus, checkpoint 23 and 24 both report output
75/0/20/0 and zlib 141/3/18/0 (passed/failed/skipped/stale); every per-test verdict
is unchanged. The three zlib failures are existing baseline discrepancies.

Two sequential macOS best-of-five benchmark pairs measured ns/iteration below.
`output_buffer` repeatedly appends eight bytes to one growing raw buffer and checks
its returned length. No builds or suites ran during these measurements.

| Benchmark | Checkpoint 23, first / repeat | Checkpoint 24, first / repeat |
| --- | ---: | ---: |
| empty_loop | 16.61 / 17.05 | 16.79 / 16.60 |
| func_call | 151.48 / 150.42 | 152.45 / 149.57 |
| array_access | 56.45 / 55.51 | 55.50 / 54.63 |
| array_write | 76.89 / 76.60 | 76.15 / 75.94 |
| reference_array_write | 122.55 / 121.00 | 122.87 / 121.11 |
| prop_access | 54.98 / 55.69 | 53.64 / 54.09 |
| prop_write | 74.79 / 75.27 | 73.95 / 75.65 |
| prop_dimension_write | 190.21 / 189.54 | 188.93 / 187.80 |
| dynamic_prop_write | 103.90 / 103.25 | 101.99 / 100.90 |
| static_prop_write | 131.69 / 132.79 | 133.07 / 131.84 |
| gc_cycles | 2951.40 / 2907.00 | 2960.40 / 2899.70 |
| array_gc_cycles | 1584.10 / 1547.50 | 1572.30 / 1556.60 |
| native_declared_reference | 196.25 / 196.19 | 198.04 / 197.16 |
| weakmap_access | 144.91 / 141.66 | 143.43 / 140.94 |
| weakmap_reference_write | 160.75 / 161.06 | 160.25 / 158.76 |
| reference_churn | 81.75 / 80.65 | 80.24 / 80.03 |
| string_concat | 142.40 / 143.28 | 143.50 / 141.96 |
| string_churn | 281.44 / 280.85 | 278.67 / 275.55 |
| string_copy | 30.18 / 29.62 | 30.33 / 32.60 |
| string_cow | 183.38 / 183.27 | 185.03 / 183.65 |
| fiber_switch | 590.28 / 586.04 | 588.83 / 593.20 |
| string_ascii | 487.05 / 478.43 | 476.21 / 477.96 |
| output_buffer | 33.63 / 34.75 | 33.19 / 33.23 |

The affected append benchmark is about 1–4% faster in these pairs; these samples
establish no general speedup. Shared string copy varies from roughly unchanged
to 10% slower in the repeat, while the output migration does not change its
implementation. Other differences are mostly a few percent or smaller.

Three CLI RSS samples of the same 80,000-byte output workload were
24772608–24821760 bytes before and 24641536–24788992 after. Modeled live-buffer
usage above the starting point changes from 82156 to 82172 bytes, consistent with
the corrected 16-byte raw-marker classification difference; holding the returned
PHP string is 82148 bytes in both, and the final retained delta is 192 in both.
Pinned PHP reports 82176/82048/128 bytes for those three deltas. These are
within-engine comparisons, not a claim of exact Zend heap parity.

Linux checkpoint 24 passed 182 optimized engine tests with shadow accounting,
131 cross-request responses and 46 focused output/memory/WeakMap/SPL/string
cases, including fatal bytes and exit codes. Release and optimized tests compiled
without warnings. One sequential best-of-seven pair measured ns/iteration:

| Benchmark | Checkpoint 23 | Checkpoint 24 |
| --- | ---: | ---: |
| empty_loop | 17.14 | 17.39 |
| gc_cycles | 2703.11 | 2751.61 |
| weakmap_access | 141.41 | 141.69 |
| weakmap_reference_write | 154.45 | 157.65 |
| reference_churn | 65.70 | 66.97 |
| string_concat | 125.85 | 127.46 |
| string_churn | 257.92 | 259.49 |
| string_copy | 32.28 | 32.27 |
| string_cow | 158.21 | 152.93 |
| fiber_switch | 583.34 | 579.16 |
| string_ascii | 428.51 | 428.57 |
| output_buffer | 41.68 | 42.39 |

Output appends are about 1.7% slower in this Linux pair. Other differences are
roughly 0–3%; these single pairs do not establish a durable trend. Three Linux
per-child peak RSS samples (getrusage, converted from KiB) were
40624128–40628224 bytes before and 40558592–40574976 after. Modeled deltas match
the macOS measurements, including the corrected 16-byte live-buffer difference.

Saved checkpoint-24 executable SHA-256 values: macOS
`52fc2a719efc08c44b64944199eb74b3632c31a68aff37c08de7a31467032998`, Linux
`1181432d005f2bfd22541694db717f4b0c7751da93b3fb9c8c4a771e09a82e07`.

#### Operator-producer checkpoint 35: implementation and verification plan

The remaining array family cannot be migrated by adding a ticket to ArrayBody:
that changes its inline parent/header allocation and leaves direct Rc::make_mut,
GC Weak owners and Box<ZArray> allocations outside the boundary. Nor can a
header ticket live in a replaceable ZArray payload: extracting that payload
would detach the ticket from the allocation. Array header, boxed owner, weak
identity, COW and iterative bucket teardown must be designed together before
changing their layouts. This family remains allocator-observed.

The independently movable next producer group is string operators. The plan is:

1. VM `&`, `|`, `^` and compiler constant folding share a typed byte-operation
   helper returning ByteBuffer. Copy exactly the required output length and
   mutate a bounded slice; do not adopt an already allocated Vec.
2. VM `~` and Perl-style string increment construct ByteBuffer at their original
   allocation points. Preserve increment's intermediate/carry allocation and
   release order. Builtin str_increment has a different allocation algorithm
   and remains a separate producer.
3. Integer-to-PHP-string and integer-key stringification render with the existing
   itoa dependency's stack buffer, then copy directly into an owned ByteBuffer.
   Preserve i64::to_string's 19-byte nonnegative/20-byte negative capacity even
   for shorter output: the intermediate formatting allocation affects
   observable peak charges.
   Internal APIs that require Vec retain their existing `long_to_bytes` path;
   this checkpoint does not claim those allocations are migrated.
4. Verify raw/ordinary allocation kinds, excluded compiler buffers, capacities,
   peaks, transfers, final drop and old-request release against the independent
   physical observer. Run literal/runtime binary operator, increment and integer
   boundary cases against the pinned PHP, including cold/warm HTTP requests.
5. Run workspace/shadow tests, zero-warning default/reduced checks, full local
   differential cases and focused php-src operator suites. Record remaining
   global allocator and Fiber unsafe explicitly; they are not ABI exemptions.

Checkpoint 35 implementation now uses this producer boundary. Integer buffers
intentionally retain spare capacity: a direct exact-length implementation
reduced the memory probe's transient peak by eight bytes despite identical
text output. A legacy-capacity comparison also caught that nonnegative values
reserve 19 rather than 20 bytes. Final tests compare both bytes and capacities
against long_to_bytes, including raw allocations; shorter output is not a
reason to change the allocation request. Intermediate logs/binaries are kept
separately in `stage35-pre-integer-capacity-fix` and
`stage35-pre-sign-capacity-fix`, outside the final evidence.

Final macOS validation: release and default/reduced-provider checks have zero
warnings, 233 shadow-enabled engine tests pass, 919 workspace tests pass with
two ignored, all 1092 local differential cases match, and all 179 cold/warm
HTTP responses match. The new binary-byte/operator/increment/integer case
matches all 5197 bytes and exit 0. Both versions have identical per-test
php-src verdicts: tests/lang/operators 58/0/6/0 and Zend/tests/in-de-crement
35/0/4/0 (pass/fail/skip/stale).

Two sequential macOS best-of-five pairs, ns/iteration:

| Benchmark | Checkpoint 34, pairs 1 / 2 | Checkpoint 35, pairs 1 / 2 |
| --- | ---: | ---: |
| empty_loop | 16.33 / 17.09 | 16.09 / 15.92 |
| func_call | 150.67 / 149.93 | 150.43 / 148.91 |
| array_write | 76.27 / 76.08 | 75.88 / 75.22 |
| prop_write | 72.65 / 72.72 | 73.06 / 73.52 |
| gc_cycles | 2856.80 / 2856.70 | 2844.35 / 2839.85 |
| fiber_switch | 577.48 / 576.82 | 577.53 / 582.42 |
| string_bitwise | 382.19 / 377.27 | 399.06 / 390.25 |
| string_increment | 234.01 / 233.54 | 256.44 / 251.68 |
| integer_string | 78.11 / 78.29 | 86.72 / 85.90 |

The targeted workloads regress about 3–4%, 8–10%, and 10–11% respectively.
Control measurements do not show a broad interpreter slowdown, but these
samples do not establish performance neutrality or a general bound.

The six modeled memory tuples are identical before/after, over three runs:

| Producer | Live delta | Peak delta | After-release delta |
| --- | ---: | ---: | ---: |
| OR | 855320 | 855332 | 48 |
| AND | 743272 | 743284 | 0 |
| XOR | 743272 | 743284 | 0 |
| NOT | 855272 | 855284 | 0 |
| increment | 343372 | 343384 | 100 |
| integer | 375272 | 375284 | 0 |

Every real peak is 2097152 bytes. Nonzero after-release deltas are retained in
the comparison, not normalized away. Per-child macOS peak RSS spans
27770880–27836416 bytes before and 27934720–27983872 after, about 0.1–0.2 MiB
higher in these samples. This is process RSS, distinct from PHP modeled usage.
Saved macOS executable SHA-256:
`9d45ac83b37cf0d667124f4fede4eda42d7ceebda084b383d17a6b904b6db5aa`.

Linux release/shadow-test builds also have zero warnings; all 233 optimized
engine tests and 179 cross-request responses pass. Of 91 focused string/operator,
output, WeakMap and memory comparisons, 90 match the pinned Linux PHP reference;
strcmp_sprintf_scanf.php retains its byte-identical baseline discrepancy
(strcmp magnitude 32 instead of the reference's 1).
The six modeled memory tuples are identical to the Linux baseline over three
runs (Linux OR has 855272 live / 855284 peak / 0 after-release; other rows
match the macOS table). Linux peak RSS spans 42418176–42426368 bytes before
and 42229760–42270720 after; the platform samples do not establish a universal
process-memory improvement.

One sequential Linux best-of-five pair, ns/iteration:

| Benchmark | Checkpoint 34 | Checkpoint 35 |
| --- | ---: | ---: |
| empty_loop | 17.14 | 17.86 |
| func_call | 148.42 | 146.05 |
| array_write | 88.38 | 79.94 |
| prop_write | 73.17 | 73.37 |
| gc_cycles | 2681.22 | 2707.12 |
| fiber_switch | 566.98 | 581.02 |
| string_bitwise | 346.10 | 357.94 |
| string_increment | 220.41 | 225.61 |
| integer_string | 66.29 | 78.98 |

The Linux integer conversion workload is about 19% slower; the other two
targeted workloads regress about 3% and 2%. This is a measured migration cost,
not evidence of performance neutrality. Saved Linux executable SHA-256:
`c6fdf3dc527ddf8d2dbe014c6b0dc727f954abf0a2cc061913ce5b415d4d9e73`.
Logs and probes are under `target/safe-kernel/stage35-*`; the temporary Linux
container is removed after verification, preserving the isolated build caches.

Global allocator interception, unmigrated Vec producers, arrays/objects/frames
and Fiber cross-stack ownership remain active work. This checkpoint adds no
unsafe exception and does not establish an unsafe-free allocator or kernel.

#### Array-header checkpoint 36: implementation and validation

The implementation changes the earlier layout proposal after finding bare
ZArray fields in resources, PDO, PCRE results, filter options and other native
states. Shrinking that inline type would change unrelated containing allocations.
Keep bare ZArray at 160 bytes. Private `#[repr(C)] ArrayData` contains that table
first and an eight-byte fixed-header allocation ticket second. ArrayHandle and
BoxArray remain pointer-sized and Zval remains 16 bytes. Rc requests physically
grow from 176 to 184 bytes and Box requests from 160 to 168. PHP header requests
remain 176/160. The independent shadow observer projects only this extra Rust
metadata, as it already does for string headers; it still independently observes
allocation kinds/lifetimes and all buffer events. Bare/inline array layouts and
untracked compiler-template storage remain unchanged. Mutable table access cannot
extract the enclosing header ticket. Actual process-memory cost must be measured.

The private descriptor's Clone copies the table with an unowned header ticket:
a standalone descriptor has no allocated header. The opaque COW operation
reserves a new header ticket and arms the physical observer scope *before*
calling Rc::make_mut. It installs that prepared ticket before returning mutable
table access. Thus strong-owner COW keeps the original allocation/charge order,
including header-before-bucket cloning. The temporarily unowned descriptor must
never escape the operation. Panic unwinding releases the prepared ticket; it
must not claim panic formatting allocations. No raw Rc or mutable descriptor
is exposed to callers.

Weak-only disassociation also allocates a new physical header. Give it a new
ticket capturing the current epoch/raw kind, and retire the moved old ticket
after the move. Keeping the old ticket unchanged would incorrectly assign the
new physical header to the old request or raw kind. The independent observer
still retains the old physical header until its Weak expires: explicitly test
that intentional lifetime difference. The strong=1, weak=0 path uses get_mut
and creates no ticket/allocation. Single-threaded count checks and ticket setup
must invoke no PHP callback.

Normal descriptor field destruction drops the table before the header ticket.
Successful try_unwrap/Box extraction retires the header when its physical
allocation ends and returns the bare table with its bucket ownership intact.
Audit recursive ArrayBody destruction and every into_body/detach extraction;
transferred bucket iterators must keep their eventual storage tickets until
the last bucket/allocation is released.

GC uses an opaque WeakArray over Weak<ArrayData>. Array addresses remain
identity-only values; a first-field cast may preserve existing keys without
dereferencing a raw pointer. Verify ArrayBody::copy's recursive-reference
comparison against the original table address. Preserve Graph::clear before
callbacks/COW. Migrate every Rc/Weak/Box array owner and constructor together;
only then may array-body storage acquire tickets without exposing incidental
inline Rust-layout changes to legacy accounting.

Required targeted verification includes shared and weak-only COW, self-reference
copy, exact header/bucket event order, raw/excluded/retired requests, header
extraction, deep iterative teardown, GC callback reentry and cold/warm cache
loads. Opaque shared/weak/boxed owners and fixed-header tickets are implemented.
Bucket/index/iterator storage is still allocator-observed. This is not permission
to remove Counting yet.

Final macOS gates: zero-warning release/default/reduced-provider checks; 239
shadow-enabled engine tests; 923 workspace tests with two ignored; 1093 matching
local differential cases; 182 byte-identical cold/warm HTTP responses. The new
array lifecycle case matches all 1138 output bytes and exit 0. New Rust tests
cover replaceable/extracted payloads, weak-only moves without unwrapping bucket
references, COW/Box clone panic rollback, raw/excluded/retired epochs, independent
header/bucket observations and explicit weak-header lifetime differences. Panic
tests compare independent accounting rather than assuming the test harness
retains no panic-output allocation. Retired-header tests leave an anchor to
observe the full legacy debit above the model's calibrated floor.

Per-test PHPT comparisons against the saved checkpoint-35 executable:

| Suite | Checkpoint 35 pass/fail/skip/stale | Checkpoint 36 pass/fail/skip/stale |
| --- | ---: | ---: |
| standard array | 827/16/9/0 | 827/16/9/0 |
| SPL | 795/5/2/1 | 795/5/2/1 |
| Zend | 5269/34/130/3 | 5271/32/130/3 |

SPL's 803 verdicts are identical. Array's only changes are array_rand.phpt and
array_rand_variation5.phpt, which sample keys independently in each interpreter.
Zend's only changes are the known random_int deprecated-attribute cases
attributes/deprecated/class_constants/value_unknown_at_compile_time_001.phpt
and attributes/deprecated/message_004.phpt. No deterministic new failure was
found in these 7091 per-suite comparisons.

Two sequential macOS best-of-five CPU pairs, ns/iteration:

| Benchmark | Checkpoint 35, pairs 1 / 2 | Checkpoint 36, pairs 1 / 2 |
| --- | ---: | ---: |
| empty_loop | 16.01 / 16.13 | 16.22 / 16.13 |
| func_call | 147.69 / 148.75 | 150.87 / 150.44 |
| array_access | 53.92 / 53.33 | 53.61 / 53.65 |
| array_write | 75.59 / 75.01 | 76.21 / 74.75 |
| reference_array_write | 120.11 / 118.99 | 121.34 / 119.98 |
| prop_access | 54.26 / 55.25 | 55.48 / 54.28 |
| prop_write | 73.66 / 73.24 | 73.61 / 73.51 |
| prop_dimension_write | 185.82 / 185.11 | 185.59 / 187.17 |
| dynamic_prop_write | 99.09 / 98.99 | 101.18 / 100.77 |
| gc_cycles | 2866.70 / 2855.15 | 2873.00 / 2883.15 |
| array_gc_cycles | 1527.00 / 1537.40 | 1565.45 / 1572.55 |
| fiber_switch | 583.62 / 577.47 | 576.50 / 579.14 |
| string_bitwise | 396.96 / 395.75 | 404.25 / 403.21 |
| integer_string | 84.89 / 86.52 | 86.94 / 87.43 |

Array GC is about 2–3% slower; most other samples differ by about 0–2% in
either direction. These finite samples do not establish performance neutrality.
Three memory-probe runs preserve every modeled tuple before/after:

| Workload (10000 retained entries) | Live delta | Peak delta | Real peak | After-release delta |
| --- | ---: | ---: | ---: | ---: |
| empty arrays | 1568536 | 1568548 | 4194304 | 48 |
| nested arrays | 4808488 | 4808500 | 6291456 | 0 |
| COW arrays | 5728488 | 5728500 | 8388608 | 0 |
| dynamic-property objects | 4268196 | 4268392 | 8388608 | 209340 |

After-release residuals are compared without normalization. Actual macOS peak
RSS increases from 39714816–39845888 bytes to 42647552–42729472, roughly
2.7–2.9 MiB or 7%. Preserving PHP modeled usage does not make the Rust metadata
free in the process heap. Saved macOS executable SHA-256:
`25975c9dad4e3103d2eb1dfa65f161f4a311fadc42ea3f59b783ce98f168e55a`.

All 17 optimized native-extension ABI tests pass. Linux release and optimized
shadow builds have zero warnings; all 239 engine tests and 182 cold/warm HTTP
responses pass. Of 131 focused comparisons, 130 match the pinned Linux PHP;
strcmp_sprintf_scanf.php keeps the byte-identical checkpoint-35 discrepancy
(strcmp magnitude 32 versus 1). The new array lifecycle case also matches on
Linux. Strengthened tests independently assert the known legacy header request
plus 32 bytes per copied bucket, in addition to comparing the observer lane.
This detects a next-allocation marker selecting bucket storage instead of the
header; a shared layout projection alone would not prove that. Both platforms
pass the strengthened assertions, and their default release executables remain
byte-identical after this test-only change.

Six harness rechecks per version confirm the random deprecated-attribute tests
can both pass and fail. Array rechecks show sampled keys as the first difference
(for example 303 versus 2748 on checkpoint 35, 1 versus 10 on checkpoint 36);
array_rand.phpt also passes on some checkpoint-36 reruns. These are independently
drawn values, not deterministic header regressions. Logs retain every verdict and
the verbose first differences.

One sequential Linux best-of-five CPU pair, ns/iteration:

| Benchmark | Checkpoint 35 | Checkpoint 36 |
| --- | ---: | ---: |
| empty_loop | 17.22 | 16.77 |
| func_call | 147.33 | 143.99 |
| array_access | 54.52 | 60.33 |
| array_write | 80.84 | 78.83 |
| reference_array_write | 116.38 | 116.46 |
| prop_access | 56.68 | 55.28 |
| prop_write | 73.44 | 72.28 |
| prop_dimension_write | 183.60 | 185.28 |
| dynamic_prop_write | 95.41 | 95.07 |
| gc_cycles | 2710.42 | 2701.94 |
| array_gc_cycles | 1532.66 | 1531.94 |
| fiber_switch | 581.18 | 568.09 |
| string_bitwise | 359.72 | 357.47 |
| integer_string | 78.15 | 78.77 |

The initial Linux array-read sample is 11% slower. Two targeted best-of-seven
pairs give 53.89/52.99 before and 56.27/56.37 after, about 4–6% slower. Their
empty-loop controls are 16.89/16.53 before and 16.40/16.78 after; array-write
controls are 76.94/78.01 before and 78.29/77.46 after. The read regression remains
a measured cost; the first 11% sample is not a stable bound.

Linux's four modeled tuples are identical before/after across three runs.
Empty arrays report 1568488 live / 1568500 peak / 4194304 real peak / 0 after
release; the other rows match the macOS table. Linux peak RSS ranges overlap:
52150272–52166656 bytes before and 52076544–52154368 after. This does not erase
the separate macOS process-memory increase. Saved Linux executable SHA-256:
`9660e336cd4509f00033f6b05a4434587114cd30d2f03bbc6676541deaa72542`.
Evidence is under `target/safe-kernel/stage36-*`. The temporary test container is
removed after validation, retaining its isolated build caches. Array bucket,
index and frame/object storage still require explicit ownership before Counting
can be removed; Fiber VM/yielder ownership and the final ABI audit remain open.

#### Bucket-buffer checkpoint 37: implementation and verification plan

Replace ArrayBody's Vec<Bucket> with a 32-byte OwnedVec (Vec plus an eight-byte
epoch/kind descriptor). ArrayBody becomes 144 bytes and ArrayStorage 160; removing
the old eight-byte ZArray reserve preserves ZArray=160 and ArrayData=168. Other
inline parents and the checkpoint-36 physical/logical header requests stay intact.
New allocations, push growth and compaction construct owned buffers directly;
arbitrary incoming Vec values are never retrospectively claimed or retagged.

Consuming iteration carries a move-only lease with the original pointer/byte
capacity. Physical Vec/IntoIter destruction precedes lease retirement, including
Rust unwinding. The iterative array destructor keeps the old std IntoIter stride
in an owned stack; a parallel excluded Vec holds only lease metadata. This keeps
the stack's historical PHP requests and forward/subtree cleanup order while
retaining each bucket charge through its exact original pop.

Extraction cannot simply wrap the iterator: std's old filter/map/collect reuses
the bucket allocation for entries, and shuffle reuses it again for smaller Zvals.
OwnedVec applies the same standard-library in-place collection to its controlled
Vec and transfers the existing descriptor. Equal alignment, divisible nonzero
element sizes, pointer identity and byte capacity are checked explicitly. A future
std that stops reusing the allocation must fail these guards/tests instead of
silently changing provenance. No first-party unsafe SourceIter implementation or
raw-vector reconstruction is introduced. ArrayEntries is the opaque public
extraction result; ordinary external Vec snapshots remain separate producers.

Validation includes independent observations for raw/ordinary growth, large
capacity changes, mixed tables, compaction, COW, entry extraction and 50000-level
iterative teardown. Dedicated tests verify charge retention after iterator
exhaustion, same-allocation transformations (including all-filtered empty output),
payload/producer panic cleanup, excluded/retired-request growth, and DFS pop order.
Run the full local, workspace, warm-cache and relevant PHPT gates on the optimized
binary, plus Linux optimized tests and measured CPU/model/RSS comparisons against
checkpoint 36. Hash-index/cursor/other allocation families, the global hook,
Fiber ownership and the ABI audit remain open; this checkpoint is not completion.

The initial per-item builder passed compatibility gates but a 1024-bucket COW
benchmark exposed 24% macOS / 59% Linux regressions. The builder now reserves its
buffer before callbacks and uses std Vec::extend under the allocation-update
unwind guard, retaining the standard bulk/TrustedLen path. Empty/ZST sources
keep the push path to avoid arming a marker without a real buffer allocation.
Initial logs/binaries are archived separately under stage37-pre-bulk-extend-fix;
final evidence is regenerated after this correction.

Final macOS gates pass: zero-warning release/default/reduced-provider checks;
246 shadow-enabled engine tests, 928 workspace tests with two ignored, 1094
matching local differential cases and 185 byte-identical cold/warm HTTP responses.
The new PHP lifecycle case matches all 3249
bytes and exit 0. The default release executable SHA-256 is
`5f8b10904acc77bf8785071ec198db6da4ec99ca4610cdeb73248f2b82bcb8e5`.

Per-test PHPT comparisons against the saved checkpoint-36 executable:

| Suite | Checkpoint 36 pass/fail/skip/stale | Checkpoint 37 pass/fail/skip/stale |
| --- | ---: | ---: |
| standard array | 826/17/9/0 | 827/16/9/0 |
| SPL | 795/5/2/1 | 795/5/2/1 |
| Zend | 5271/32/130/3 | 5270/33/130/3 |

SPL's 803 verdicts are identical. The only array change is random array_rand.phpt.
Zend's only changes are the known random-output tests
attributes/deprecated/constants/value_unknown_at_compile_time_001.phpt,
attributes/deprecated/message_004.phpt and
type_coercion/float_to_int/non-rep-float-as-int-extra1.phpt (rand(40,42) in its
diagnostic string). No deterministic new failure was found across 7091 cases.

Two sequential macOS best-of-five CPU pairs, ns/iteration:

| Benchmark | Checkpoint 36, pairs 1 / 2 | Checkpoint 37, pairs 1 / 2 |
| --- | ---: | ---: |
| empty_loop | 16.20 / 16.86 | 16.11 / 16.14 |
| func_call | 150.02 / 148.53 | 147.72 / 149.98 |
| array_access | 53.94 / 53.90 | 54.86 / 56.21 |
| array_write | 75.88 / 76.33 | 77.29 / 76.87 |
| reference_array_write | 121.32 / 120.83 | 122.44 / 122.98 |
| prop_access | 56.37 / 55.83 | 55.75 / 55.80 |
| prop_write | 73.24 / 72.16 | 73.77 / 72.91 |
| prop_dimension_write | 185.83 / 186.49 | 188.74 / 187.79 |
| dynamic_prop_write | 100.45 / 101.28 | 101.33 / 103.07 |
| gc_cycles | 2884.90 / 2888.60 | 2885.25 / 2888.95 |
| array_gc_cycles | 1566.25 / 1558.15 | 1576.80 / 1580.05 |
| fiber_switch | 576.89 / 577.52 | 583.19 / 582.17 |
| string_bitwise | 400.87 / 398.71 | 404.50 / 410.64 |
| integer_string | 85.95 / 86.00 | 86.69 / 86.82 |

Most targeted/control differences are about 0–2%; the second array-read pair is
about 4% slower. These finite samples do not establish performance neutrality.
The separate pre-gate 1024-bucket COW check after the bulk-extension correction
is 6236.90/6297.20 before versus 6239.10/6236.80 after, with empty-loop controls
16.11/16.11 versus 16.15/16.10. The initial 24% macOS regression is no longer
present in those samples.

Three ordinary memory-probe runs preserve every checkpoint-36 modeled tuple
(four rows of live/peak/real-peak/after-release values listed above). macOS RSS
ranges overlap: 42516480–42680320 bytes before, 42483712–42614784 after. A
separate 50000-level teardown probe preserves `9200000:48:9202576:12599296`
(live delta, released delta, peak delta, real peak), but RSS increases from
47562752–47710208 to 50167808–50511872 bytes, about 2.3–2.8 MiB. Excluding lease
bookkeeping from PHP usage does not remove its actual process-memory cost.

Final Linux release and optimized shadow builds have zero warnings. All 246
engine tests and 185 cold/warm HTTP responses pass. Of 132 focused comparisons,
131 match the pinned Linux PHP; strcmp_sprintf_scanf.php retains its byte-identical
checkpoint-36 discrepancy (strcmp magnitude 32 versus 1). All 17 optimized native
ABI tests also pass on macOS. Six repeat harness checks per version reproduce
pass/fail changes in all four random PHPT cases; verbose first differences are
sampled keys, Prefix-a/b, value-a/b and exponent 40/41/42, respectively.

One sequential Linux best-of-five CPU pair, ns/iteration:

| Benchmark | Checkpoint 36 | Checkpoint 37 |
| --- | ---: | ---: |
| empty_loop | 17.85 | 18.02 |
| func_call | 147.95 | 148.12 |
| array_access | 57.44 | 56.54 |
| array_write | 81.11 | 81.11 |
| reference_array_write | 120.25 | 119.41 |
| prop_access | 53.79 | 56.81 |
| prop_write | 74.09 | 74.52 |
| prop_dimension_write | 185.82 | 192.18 |
| dynamic_prop_write | 96.80 | 96.19 |
| gc_cycles | 2765.71 | 2784.12 |
| array_gc_cycles | 1586.81 | 1568.62 |
| fiber_switch | 584.95 | 586.43 |
| string_bitwise | 369.96 | 371.11 |
| integer_string | 79.48 | 81.54 |

The post-gate 1024-bucket COW pairs are macOS 6393.60/6428.70 before versus
6335.30/6336.60 after (empty-loop controls 16.82/16.42 versus 17.30/17.53).
Linux is 4852.31/4893.19 before versus 5715.06/5482.76 after (controls
17.75/17.81 versus 17.75/17.55). Thus std bulk extension recovers the macOS
regression; Linux remains about 12–18% slower on this large-COW workload instead
of the initial 59%. That residual cost is not hidden by the small-array probes.
These samples are not a general performance bound.

Linux's four ordinary modeled memory tuples match before/after over three runs,
including the platform's empty-array row 1568488/1568500/4194304/0. Peak RSS
ranges are 51904512–51920896 bytes before and 51949568–51998720 after. The deep
probe's tuple also remains identical (`9200000:0:9202528:12587008`); its RSS ranges
overlap at 59097088–59117568 before and 59097088–59113472 after. This does not
negate the separate macOS deep-teardown RSS increase. Saved Linux executable
SHA-256: `16dac86912a7d6223e65a58cfda23f38879a837f3e121dfa2595608ce7b8aa11`.
Logs, probes, old/new bulk measurements and the archived pre-fix binary are in
`target/safe-kernel/stage37-*`. The temporary test container is removed after
verification, retaining the isolated build caches. The full goal remains active:
hash-index/cursor and other allocation families, Fiber ownership, and the final
ABI exception audit still need implementation and verification.

#### Hash-index checkpoint 38: implementation and verification plan

Own the opaque hashbrown buffer through a private HashIndex. Hashbrown 0.17.1
exposes safe allocation_size() and capacity() but no public allocation base;
use these APIs rather than private-layout inspection or a custom allocator.
AllocationIdentity separates physical NonZeroUsize addresses from logical
NonZeroU64 identities. The model only compares identities, never dereferences or
performs arithmetic on them; equal numeric values in different domains cannot
clear or grow one another's page-run tail. Reset clears the typed tail.

HashIndex holds an excluded Box<HashTable<u32>> descriptor (eight bytes) and a
move-only OpaqueAllocation lease (24 bytes). Both HashIndex and its Option stay
32 bytes, retaining ArrayBody=144, ArrayStorage=160, ZArray=160, ArrayData=168 and
all inline parent sizes. The tradeoff is one lookup indirection and an excluded
32-byte descriptor allocation per mixed table. This isolates ownership from
CursorMap clone/clone_from/clear/take semantics and avoids splitting a live
index's ownership between unrelated cursor operations. The lease cannot escape
its table; declaration-order drop releases the physical table before its lease.
Measure this tradeoff rather than assuming it is free.

Construction and clone capture current epoch/pause/raw provenance before the
hashbrown allocation. Growth captures a fresh current context, marks just the
controlled physical allocation, reads allocation_size after mutation, charges
the new logical allocation BEFORE retiring the old lease, preserving the old
new-then-free peak. Hashbrown 0.17.1's reserve_rehash_inner either rehashes in
place or allocates a strictly larger table; equal sizes preserve the lease.
The no-growth path (len < public capacity) bypasses allocation scopes entirely.
Index hash callbacks only read keys: no PHP callback, allocation or unwinding is
permitted inside the controlled scope. A Rust panic inside hashbrown's resize
callback could create and free an unobservable temporary buffer; such callbacks
are outside this private API's contract. Existing callers satisfy the contract.

Verify domain-collision isolation, physical/logical arithmetic trace parity,
independent real-allocation observations across growth/COW/deletion/drop,
tombstone-only rehash, ordinary/raw changes, compiler-excluded provenance and
retired-request replacement. Add a deterministic PHP lifecycle case plus warm
HTTP coverage; manually compare the pinned reference as well as saved checkpoint
37. Run release/default/reduced-provider, workspace, full local differential,
standard array/SPL/Zend PHPT, native ABI and Linux optimized gates. Record CPU,
modeled heap and RSS costs against checkpoint 37 before retaining the design.
Cursor buffers and other producers, GlobalAlloc removal, Fiber ownership and
the final ABI audit remain subsequent work.

Checkpoint-38 macOS release/default/reduced-provider checks have zero warnings.
All 251 shadow-enabled engine tests, 933 workspace tests (two ignored), 1095
local differential cases and 188 cross-request HTTP responses pass. The new
index lifecycle case matches all 477 bytes and exit 0 against the pinned
reference and checkpoint 37. The release executable SHA-256 is
`5a94743f4215c6576ae0955c256e30aa64f5ab0a3953f77b5c45bedced9a36e3`.
The standard-array 852 verdicts are identical (826/17/9/0); SPL's 803 verdicts
are also identical (795/5/2/1) against the freshly remeasured checkpoint 37.

All 17 optimized native ABI tests pass, including native callbacks across
Fiber suspension/resumption. The complete 7091-case PHPT comparison found no new deterministic failure.
Zend reports 5270/33/130/3 before and 5272/31/130/3 after; only the known random
attributes/deprecated/message_004.phpt and
non-rep-float-as-int-extra1.phpt change (both fail to pass). Array and SPL retain
every individual verdict, not just matching totals.

Two sequential macOS best-of-five CPU pairs, ns/iteration:

| Benchmark | Checkpoint 37, pairs 1 / 2 | Checkpoint 38, pairs 1 / 2 |
| --- | ---: | ---: |
| empty_loop | 16.55 / 16.17 | 16.76 / 16.25 |
| func_call | 155.71 / 152.33 | 153.33 / 151.61 |
| array_access | 57.47 / 56.12 | 56.97 / 54.83 |
| array_write | 78.29 / 76.39 | 78.14 / 79.53 |
| reference_array_write | 125.24 / 125.20 | 124.28 / 122.15 |
| prop_access | 56.47 / 57.00 | 59.14 / 55.74 |
| prop_write | 73.86 / 73.88 | 73.14 / 73.47 |
| prop_dimension_write | 191.57 / 189.16 | 192.10 / 190.55 |
| dynamic_prop_write | 103.40 / 103.67 | 100.70 / 101.75 |
| gc_cycles | 2927.15 / 2913.20 | 2912.75 / 2928.45 |
| array_gc_cycles | 1603.05 / 1605.45 | 1609.45 / 1619.30 |
| fiber_switch | 583.33 / 585.99 | 587.99 / 588.86 |
| string_bitwise | 409.11 / 411.90 | 416.50 / 431.67 |
| integer_string | 89.01 / 91.12 | 90.84 / 88.22 |
| array_hash_access | 56.12 / 54.85 | 55.03 / 56.23 |
| array_hash_cow | 7798.00 / 7958.60 | 7952.60 / 7936.70 |
| array_hash_create | 293.03 / 292.67 | 316.42 / 319.09 |
| array_bucket_cow | 6289.80 / 6286.40 | 6442.00 / 6451.30 |

The mixed-index read samples vary about -2% to +3%, and large mixed COW is
about -0.3% to +2%. Small mixed-table creation is consistently 8–9% slower;
packed 1024-bucket COW is about 2.4–2.6% slower. This change also widens the
copied model state from 112 to 120 bytes on these 64-bit platforms. Neither
these finite samples nor the control variations prove performance neutrality
or attribute every difference specifically to the boxed index.

Three macOS ordinary memory probes preserve all four checkpoint-37 modeled
usage/peak/real-peak/after-release tuples. RSS ranges overlap at
42582016–42844160 bytes before versus 42467328–42647552 after. The packed deep
probe preserves `9200000:48:9202576:12599296` and measures RSS
50118656–50233344 before versus 49643520–49758208 after. A new 50000-level MIXED
probe preserves `12200000:48:12200060:16793600` (live, released, peak deltas and
real peak) but increases RSS from 55885824–56131584 to 57688064–57982976 bytes,
about 1.5–2 MiB. The excluded per-table descriptor has a real memory cost.

Final Linux release and optimized shadow builds have zero warnings; all 251
engine tests and 188 cross-request HTTP responses pass. Of 133 focused
comparisons, 132 match the pinned reference; strcmp_sprintf_scanf.php retains
the byte-identical checkpoint-37 discrepancy (strcmp magnitude 32 versus 1).
The saved Linux release executable matches the tested container executable:
SHA-256 `941cca6dae4a30c23d07f78aefa764da485c505c50f56f8d8627b6118661d165`.

One sequential Linux best-of-five CPU pair, ns/iteration:

| Benchmark | Checkpoint 37 | Checkpoint 38 |
| --- | ---: | ---: |
| empty_loop | 16.91 | 16.84 |
| func_call | 145.82 | 146.85 |
| array_access | 53.34 | 54.65 |
| array_write | 78.39 | 79.50 |
| reference_array_write | 116.35 | 116.22 |
| prop_access | 52.10 | 52.50 |
| prop_write | 72.12 | 76.33 |
| prop_dimension_write | 190.04 | 186.42 |
| dynamic_prop_write | 94.63 | 94.82 |
| gc_cycles | 2702.43 | 2715.65 |
| array_gc_cycles | 1533.47 | 1596.53 |
| fiber_switch | 575.15 | 580.14 |
| string_bitwise | 360.50 | 355.39 |
| integer_string | 79.93 | 75.89 |
| array_hash_access | 54.15 | 53.17 |
| array_hash_cow | 7831.12 | 7808.84 |
| array_hash_create | 277.81 | 296.41 |
| array_bucket_cow | 5511.89 | 5530.99 |

Mixed-table creation is about 6.7% slower in this sample; mixed reads are about
1.8% faster and large mixed COW about 0.3% faster. The existing packed-COW
Linux cost from checkpoint 37 remains: this comparison is another 0.3% slower,
not a recovery of that earlier 12–18% regression. These are finite workload
measurements, not a general performance bound.

All modeled Linux memory tuples match checkpoint 37 over three runs. Ordinary
RSS is 52195328–52207616 bytes before versus 51875840 after; packed deep RSS is
59330560–59338752 before versus 58875904–58970112 after, with unchanged tuple
`9200000:0:9202528:12587008`. Mixed deep retains
`12200000:0:12200012:16781312` but RSS increases from 64925696–64933888 to
67661824–67674112 bytes (about 2.6 MiB). There is no universal RSS improvement.

Repeated harness checks reproduce both pass and fail for each of the two
random Zend tests on EACH saved binary. First differences are value-a/value-b
and exponents 40/41/42, confirming the random verdict changes. All final logs,
per-test verdicts, probes and saved executables are under
`target/safe-kernel/stage38-*`. The isolated test container is removed after
verification, retaining its build caches. This checkpoint migrates the hash
index, not CursorMap or other producers. GlobalAlloc interception, Fiber
VM/yielder ownership and final ABI exception enforcement still remain active.

#### Cursor-buffer checkpoint 39: implementation and verification plan

Replace CursorMap's Option<Box<Vec<u32>>> with Option<Box<OwnedVec<u32>>>.
The map stays eight bytes and all array/header/inline-parent layouts stay
unchanged; only its excluded Rust descriptor grows from 24 to 32 bytes. Migrate
the producer itself: splice_cursor_map builds an owned buffer with n+1 exact
capacity, and the opaque public CursorPositions result moves through ZArray's
forwarders, array_splice's tuple and note_splice. There is no arbitrary Vec
adoption, hidden-header inspection or changed cursor/destructor ordering.

Use narrow u32-only copy operations. Vec::clone allocates source LENGTH, not
source capacity, while Vec::clone_from preserves destination capacity and uses
amortized growth (including its minimum initial capacity). Call the actual std
operations under the existing buffer owner: fresh copy captures current
epoch/pause/raw kind before allocation; copy_from retains the destination's
original provenance on reallocation. Empty/clear copies retain the old buffer
where std does, and perform no stray allocation/marker consumption. Fixed u32
payloads cannot run user Clone/Drop callbacks inside a physical allocation scope.
CursorMap still boxes only metadata under pause, and take_entries moves the map
across body replacement without retiring its lease.

Validate ordinary clone versus clone_from, large growth, empty-but-reserved
buffers, raw/excluded/retired provenance, pointer/capacity retention, independent
physical observations, and map transfer across extraction/rebuild. Add a
focused PHP by-reference-foreach/splice/reentry case and warm-request coverage;
compare manually to the pinned reference and saved checkpoint 38. Run release,
workspace/reduced-provider, full local differential, relevant PHPT and native ABI
gates, plus Linux optimized tests/HTTP/focused comparisons. Measure splice/COW
CPU and retained cursor-map model/RSS costs before committing. Bucket and hash
index ownership already migrated; other producers, GlobalAlloc interception,
Fiber ownership and final ABI enforcement remain open.

The initial bulk Range.map/Vec.extend producer passed all functional gates,
but the Linux splice/COW/prepend benchmark regressed about 60–65%, reproduced
in two additional pairs with stable empty-loop controls. macOS's same workload
was approximately unchanged. A separate empty-table retained-map COW benchmark
confirmed that it really clones the 129-u32 map and measured about 4–8% macOS /
5–7% Linux overhead; map cloning alone does not explain the combined regression.
The initial executable, full gate results, per-test verdicts, memory probes and
provisional documentation are archived in stage39-pre-bulk-loop-fix. A controlled
Linux prototype restores the explicit preallocated push loop: two best-of-five
pairs recover to approximately 28–29 microseconds, close to checkpoint 38, while
isolated map-COW is about 1–6% slower across the two pairs. The explicit loop is retained; all
final gates/evidence are regenerated for it rather than copied from the bulk
variant. This establishes the workload recovery, not a compiler-independent
explanation of the bulk code-generation difference.

Retained-loop macOS release/default/reduced-provider checks have zero warnings.
All 256 shadow-enabled engine tests, 937 workspace tests (two ignored), 1096
local differential cases and 191 cross-request HTTP responses pass. The new
cursor lifecycle case matches all 402 bytes and exit 0 against checkpoint 38
and the pinned reference; old foreach/destructor-reentry cases match 74/202
bytes as well. The tested default release executable SHA-256 is
`7b6663724c7cfc1cfe438cc83e4bdca37d1f2f11e946e00e643b94aa5b87160e`.
Fresh u32 copying calls std Vec::clone; copy_from calls std Vec::clone_from.
Tests compare real Vec capacities/charges (including empty-but-reserved source,
minimum initial capacity, large growth and clear retention) and verify that
only a first allocation consumes raw_next; realloc/no-growth leaves that marker
for the next independent allocation. Retired/excluded destination provenance
survives growth, while fresh copy captures the current request. Independent
observations cover map creation, COW, rebuild and extraction transfer.

The retained-loop PHPT comparison covers 7091 tests. All 852 standard-array
and 803 SPL verdicts remain identical (826/17/9/0 and 795/5/2/1). Zend totals
are identical at 5270/33/130/3 over 5436 tests, but per-test comparison finds two
opposite random flips: class_constants/value_unknown_at_compile_time_001.phpt
changes pass to fail, constants/value_unknown_at_compile_time_001.phpt changes
fail to pass, both under attributes/deprecated. Their sources independently choose
suffix a/b with random_int; final repeat first-difference checks are recorded
below. No deterministic new failure was found.

Retained-loop macOS sequential best-of-five CPU pairs, ns/iteration:

| Benchmark | Checkpoint 38, pairs 1 / 2 | Checkpoint 39, pairs 1 / 2 |
| --- | ---: | ---: |
| empty_loop | 16.12 / 15.96 | 17.10 / 16.39 |
| func_call | 150.68 / 150.16 | 149.37 / 150.18 |
| array_access | 55.52 / 55.86 | 54.60 / 55.53 |
| array_write | 78.50 / 76.54 | 74.50 / 75.59 |
| reference_array_write | 120.97 / 122.42 | 122.57 / 120.50 |
| prop_access | 56.23 / 55.13 | 58.44 / 57.72 |
| prop_write | 71.93 / 74.17 | 71.74 / 72.62 |
| prop_dimension_write | 188.20 / 189.40 | 188.46 / 191.43 |
| dynamic_prop_write | 99.71 / 101.61 | 101.30 / 100.35 |
| gc_cycles | 2889.25 / 2877.00 | 2890.95 / 2899.40 |
| array_gc_cycles | 1603.05 / 1604.50 | 1609.30 / 1610.20 |
| fiber_switch | 580.37 / 586.94 | 586.68 / 583.76 |
| string_bitwise | 418.56 / 416.71 | 419.18 / 422.95 |
| integer_string | 91.74 / 89.03 | 87.77 / 89.34 |
| array_hash_access | 55.45 / 55.90 | 55.33 / 55.95 |
| array_hash_cow | 7867.20 / 7954.80 | 7796.80 / 7821.30 |
| array_hash_create | 317.82 / 317.91 | 308.14 / 310.90 |
| array_bucket_cow | 6391.60 / 6405.80 | 6324.80 / 6403.80 |
| array_cursor_splice | 51173.70 / 51236.20 | 51208.30 / 51127.60 |

Combined splice/COW/prepend is +0.07% / -0.21% in these samples, while property
reads are about 4–5% slower. Empty-loop controls also vary (including +6% in the
first pair); the table records the costs rather than asserting overall CPU
neutrality or attributing all code-generation differences to cursor ownership.
The separate empty-table retained-map COW probe is recorded below after both
platforms complete, to isolate copying from splice position computation.

All six outputs (three per executable) match for EVERY final macOS memory
probe: ordinary four-row tuples, packed deep
`9200000:48:9202576:12599296`, mixed deep
`12200000:48:12200060:16793600`, and all retained-map rows below. RSS ranges in
bytes are ordinary 42385408–42516480 before / 42680320–42844160 after; packed
deep 49610752–49872896 / 49872896–50003968; mixed deep 57704448–57917440 /
57950208–57999360; retained maps 82280448–82411520 / 82362368–82575360.
These are small increases or overlapping ranges, not an RSS improvement claim.

The retained-map workload keeps two arrays per iteration: unique splice, COW,
then prepend (map clone_from). Sizes/counts are 0/10000, 3/10000, 129/2000;
identical tuples are live delta, peak delta, real peak and after-release delta:

| Original size | Checkpoint 38 and 39 tuple |
| --- | --- |
| 0 | 4732768:4732912:6291456:-8 |
| 3 | 5212776:5213000:6291456:0 |
| 129 | 50807272:50815576:52428800:0 |

Final retained-loop native ABI tests pass all 17 cases. Linux default release
and optimized shadow builds have zero warnings; all 256 engine tests and 191
cross-request HTTP responses pass. Of 134 focused comparisons, 133 match the
pinned reference; strcmp_sprintf_scanf.php retains its byte-identical
checkpoint-38 discrepancy (strcmp magnitude 32 versus 1). The saved Linux
executable matches the tested container binary, SHA-256
`ca8edb61f6d9a2ad6292cafe3ac466788780dd8a4db9825bad38229eacb0c9a9`.

Retained-loop Linux sequential best-of-five CPU pair, ns/iteration:

| Benchmark | Checkpoint 38 | Checkpoint 39 |
| --- | ---: | ---: |
| empty_loop | 16.84 | 16.82 |
| func_call | 146.07 | 145.72 |
| array_access | 54.71 | 56.01 |
| array_write | 77.97 | 79.49 |
| reference_array_write | 115.82 | 113.75 |
| prop_access | 52.83 | 53.58 |
| prop_write | 75.98 | 76.65 |
| prop_dimension_write | 186.56 | 188.80 |
| dynamic_prop_write | 95.47 | 94.87 |
| gc_cycles | 2717.63 | 2720.74 |
| array_gc_cycles | 1588.20 | 1586.72 |
| fiber_switch | 581.25 | 576.77 |
| string_bitwise | 357.43 | 354.14 |
| integer_string | 75.03 | 74.79 |
| array_hash_access | 54.10 | 51.75 |
| array_hash_cow | 7659.65 | 7767.29 |
| array_hash_create | 297.74 | 307.15 |
| array_bucket_cow | 5462.98 | 5418.83 |
| array_cursor_splice | 28497.98 | 29308.16 |

Linux combined splice/COW/prepend is about 2.8% slower in this final pair,
rather than the bulk variant's 60–65% regression; the earlier two explicit-loop
prototype pairs are -0.8% / +1.9%. These finite samples show recovery, not an
exact neutrality guarantee or a proven compiler root cause. Earlier costs from
checkpoints 37/38 are not claimed to be reversed by this cursor migration.

Final separate retained-map empty-table COW measurements, two sequential
best-of-five pairs (ns/iteration):

| Platform / benchmark | Checkpoint 38, pairs 1 / 2 | Checkpoint 39, pairs 1 / 2 |
| --- | ---: | ---: |
| macOS empty_loop | 16.14 / 16.28 | 16.87 / 16.84 |
| macOS cursor COW | 196.04 / 202.79 | 205.00 / 204.07 |
| Linux empty_loop | 16.87 / 16.89 | 16.71 / 16.75 |
| Linux cursor COW | 173.33 / 171.46 | 178.19 / 176.60 |

The isolated COW path is about 0.6–4.6% slower on macOS and 2.8–3.0% on Linux.
It retains a 129-u32 remap after splicing the source empty, then copies that
map on each append-induced COW. Code-path review verifies no empty-array
canonicalization skips the map clone. Controls and non-target differences are
reported; the benchmark still includes header/bucket creation and is not a
measurement of memcpy alone.

All six outputs for EVERY Linux memory probe match checkpoint 38: ordinary
four-row tuples, packed deep `9200000:0:9202528:12587008`, mixed deep
`12200000:0:12200012:16781312` and the retained-map rows. The size-zero Linux
cursor row is `4732720:4732912:6291456:-56`; the size-3 and size-129 rows match
the macOS tuples above. RSS ranges (bytes) are ordinary 51724288–51732480 before
/ 51654656–51666944 after; packed deep 58716160–58736640 / 58793984–58814464;
mixed deep 67510272–67522560 / 67567616–67584000; retained maps
76865536–76873728 / 76935168–76967936. These small shifts are not a universal
process-memory improvement.

Six repeat harness checks per changed random test on EACH saved executable
reproduce both pass and fail. Verbose first differences are Clazz-a/Clazz-b
and Prefix-a/Prefix-b, confirming the two per-test PHPT flips. Default macOS
and Linux executable hashes remain unchanged through all final gates. Format,
diff and eight current compiler-log warning checks pass. The initial bulk
results are separate from final retained-loop evidence; logs/probes/binaries
remain under `target/safe-kernel/stage39-*`, with the rejected version in
stage39-pre-bulk-loop-fix. The owned test container is removed after validation,
retaining isolated Cargo/target caches.

This checkpoint migrates persistent cursor-position storage. Per-position
splice liveness scratch still uses Vec<bool>; other array snapshots/input
producers and other allocation families still depend on Counting. They are
not exemptions from the goal. Global allocator interception, Fiber VM/yielder
ownership and final ABI exception enforcement remain active subsequent work.

#### Splice scratch checkpoint 40: implementation and verification plan

Migrate splice_map_one's per-position Vec<bool> producer to explicit owned
storage. First test the model equivalence of repeated scratch allocation/free
versus one held allocation: full counters, tail identity, usage/peaks, first
soft overflow and infallible hard decisions, with small/large/huge sizes,
raw/ordinary kind, calibrated state, constrained free pages and limits. In the
large branch a first insufficient-page allocation leaves CHUNK_PAGES-pages free;
its release restores CHUNK_PAGES, so later equal-sized large requests fit. Do
not infer repeated chunk growth merely from insufficient INITIAL free pages.

If the arithmetic proof/tests hold, preallocate the output positions exactly
as before, then allocate one OwnedVec<bool> working buffer with exact n bytes.
Initialize it from val.is_undef (not the slot's distinct hole metadata); reset
all flags from immutable input before every later cursor. splice_map_one accepts
a mutable bool slice and retains its integer algorithm. There is no second
liveness template allocation. Empty input still maps its one-past-end cursor.

Holding scratch across positions is allowed only because n+1 output slots are
already reserved, all n+1 writes contain plain u32, and no callback, other
allocation, epoch/raw change or observable model read occurs between positions.
The first scratch birth stays after output allocation, and scratch release stays
before returning to the caller's clone/extraction/destructor work. Test the reset
against independent fresh working buffers, including all-hole flags, packed/hash,
used/unused return and one-past-end. Compare physical events independently, then
compare pinned PHP and saved checkpoint 39 behavior, modeled memory/limits and
CPU/RSS; shadow agreement alone does not prove equivalence to the old eventstream.

Run optimized/default/reduced-provider, workspace/full local differential,
array/SPL/Zend PHPT, native ABI and Linux optimized/HTTP/focused gates. Preserve
all array/header layouts; this is local scratch ownership. Other snapshot/input
and string/frame/object producers, global allocator removal, Fiber ownership
and the final ABI audit remain subsequent work.

The model fixed-point test passes 2912 configurations (raw/kind, infallible,
calibration, 13 request sizes, seven free-page cases including the exact
request boundary, and four limits), checking eight cycles each. Every cycle
matches the held-buffer final values, tail identity and usage/peaks. A separate
fresh-buffer oracle enumerates every hole mask through six positions, both
packed/hash and used-return modes, offsets/lengths/replacements and every cursor,
verifying full scratch reset. Physical-observer tests cover bool buffers at bin,
page and huge boundaries plus a retired source/current request/compiler pause.
The native signal handler only queues atomics; PHP signal dispatch occurs at VM
safepoints, outside this pure block (`pcntl.rs` signal_handler/dispatch_interrupt).

Current macOS release/default/reduced-provider checks have zero warnings. All
260 shadow-enabled engine tests, 939 workspace tests (two ignored), 1097 local
PHP differential cases and 194 cross-request HTTP responses pass. The new
scratch lifecycle case matches 909 bytes and exit 0 against saved checkpoint 39
and the pinned reference, then again on the new executable. Its SHA-256 is
`2742bab42af15794f84708850a0ab4e075c3eb2a9d3b61115c4b15b9826767cc`.
An early best-of-five splice probe measures 49025.60 to 46359.40 ns/iteration,
with empty controls 17.11 to 15.66; final repeated measurements follow below.

The first 48 saved-baseline limit probes cover sizes 128/3073/8193/16385,
2M/4M/8M limits, packed/hash and used/unused return. All merged output and exit
codes match: 36 successful runs preserve every reported usage/peak value, and
12 OOM runs preserve their exact fatal diagnostics. Those failures occur during
source construction; additional source-first tight-limit probes are required
before using them as evidence about failure inside splice itself.

All 17 optimized native ABI tests pass. The complete 7091-case PHPT comparison
finds only three known random-output flips. Standard array is 827/16/9/0 before
versus 826/17/9/0 after (only array_rand.phpt pass to fail); SPL's 803 verdicts
are identical at 795/5/2/1. Zend is 5268/35/130/3 before versus 5270/33/130/3
after over 5436 tests: only attributes/deprecated/class_constants/
value_unknown_at_compile_time_001.phpt and attributes/deprecated/message_004.phpt
change, both fail to pass. Their sources select random keys, Clazz-a/b and
value-a/b. Final verbose repeat checks are recorded below; no new deterministic
failure was found.

Two sequential macOS best-of-five CPU pairs, ns/iteration:

| Benchmark | Checkpoint 39, pairs 1 / 2 | Checkpoint 40, pairs 1 / 2 |
| --- | ---: | ---: |
| empty_loop | 16.37 / 16.41 | 15.74 / 16.12 |
| func_call | 149.85 / 149.75 | 147.47 / 148.05 |
| array_access | 55.78 / 55.98 | 53.80 / 53.60 |
| array_write | 74.39 / 75.71 | 76.64 / 77.03 |
| reference_array_write | 122.46 / 121.50 | 122.54 / 122.53 |
| prop_access | 58.14 / 58.16 | 53.61 / 52.99 |
| prop_write | 72.08 / 72.50 | 69.33 / 71.34 |
| prop_dimension_write | 188.56 / 189.90 | 187.14 / 188.70 |
| dynamic_prop_write | 101.11 / 101.69 | 99.15 / 99.13 |
| gc_cycles | 2873.45 / 2883.50 | 2897.30 / 2898.85 |
| array_gc_cycles | 1607.45 / 1598.50 | 1601.15 / 1610.45 |
| fiber_switch | 587.78 / 587.59 | 584.43 / 575.10 |
| string_bitwise | 420.19 / 416.63 | 416.73 / 420.94 |
| integer_string | 87.90 / 89.49 | 90.73 / 89.02 |
| array_hash_access | 56.42 / 54.78 | 54.16 / 54.09 |
| array_hash_cow | 7763.50 / 7776.90 | 7675.00 / 7801.40 |
| array_hash_create | 311.19 / 312.37 | 308.85 / 311.20 |
| array_bucket_cow | 6404.70 / 6418.10 | 6145.60 / 6171.90 |
| array_cursor_splice | 51147.00 / 51243.80 | 48918.30 / 48872.00 |

The combined splice/COW/prepend workload is about 4.4–4.6% faster in these
samples; empty-loop controls are about 1.8–3.8% faster too. Other workloads vary
as the table records. These finite measurements do not establish a general
performance gain or attribute every code-generation change to scratch reuse.

Every output from all three runs per binary matches checkpoint 39 for EACH
macOS memory probe: the ordinary four-row report, packed deep
`9200000:48:9202576:12599296`, mixed deep
`12200000:48:12200060:16793600` and all three retained-cursor rows documented in
checkpoint 39. RSS ranges in bytes are ordinary 42647552–42827776 before /
42352640–42450944 after; packed deep 49954816–50003968 / 49627136–49692672;
mixed deep 57950208–57982976 / 57638912–57720832; retained cursors
82444288–82477056 / 82034688–82165760. Small differences also occur in probes
that do not splice, so these are not proof of universal process-memory savings
caused by scratch reuse.

Final source-first tight-limit probes resolve the initial probe limitation:
12 cases construct input before setting memory_limit to the current real heap.
Sizes 3073/8193/32769 cross used/unused return and packed/hash modes. All full
outputs/exit codes match checkpoint 39. Eight succeed with identical modeled
usage/peaks; four at 32769 fail INSIDE array_splice, preserving exact fatal text,
allocation request (2097152 bytes), line and stack trace. There are 60 total
limit probes across the two groups, 16 matching fatal exits and 44 successes;
only the four source-first failures are evidence about OOM during splice.

Final Linux release and optimized shadow builds have zero warnings. All 260
engine tests and 194 cross-request HTTP responses pass. Of 135 focused
comparisons, 134 match the pinned reference; strcmp_sprintf_scanf.php retains
its byte-identical checkpoint-39 discrepancy (strcmp magnitude 32 versus 1).
The saved default Linux executable matches the tested container binary:
SHA-256 `7b5e351017fe1ad4400a6856a8d1ead28317c02c2fbece948c2a850a7b686b1f`.

One sequential Linux best-of-five CPU pair, ns/iteration:

| Benchmark | Checkpoint 39 | Checkpoint 40 |
| --- | ---: | ---: |
| empty_loop | 16.84 | 16.76 |
| func_call | 145.55 | 146.11 |
| array_access | 53.50 | 53.48 |
| array_write | 79.43 | 75.99 |
| reference_array_write | 115.21 | 108.43 |
| prop_access | 52.89 | 52.28 |
| prop_write | 75.58 | 75.32 |
| prop_dimension_write | 187.79 | 183.08 |
| dynamic_prop_write | 94.79 | 95.26 |
| gc_cycles | 2724.44 | 2719.65 |
| array_gc_cycles | 1583.39 | 1581.80 |
| fiber_switch | 579.07 | 580.19 |
| string_bitwise | 357.58 | 356.00 |
| integer_string | 75.23 | 75.03 |
| array_hash_access | 51.97 | 55.47 |
| array_hash_cow | 7793.13 | 7651.57 |
| array_hash_create | 307.56 | 294.53 |
| array_bucket_cow | 5541.13 | 5394.31 |
| array_cursor_splice | 28993.79 | 27666.39 |

Linux combined splice/COW/prepend is about 4.6% faster in this sample, with
nearly unchanged empty-loop controls. Hash reads are about 6.7% slower while
other controls vary; these results do not establish general CPU neutrality.
A separate retained-map empty-table COW probe does no position computation in
its timed loop; two sequential best-of-five pairs are:

| Platform / benchmark | Checkpoint 39, pairs 1 / 2 | Checkpoint 40, pairs 1 / 2 |
| --- | ---: | ---: |
| macOS empty_loop | 16.53 / 15.98 | 15.70 / 15.63 |
| macOS cursor COW | 206.49 / 207.26 | 210.17 / 210.19 |
| Linux empty_loop | 16.74 / 16.75 | 16.77 / 16.70 |
| Linux cursor COW | 181.74 / 181.12 | 181.53 / 178.58 |

That COW sample is 1.4–1.8% slower on macOS and 0.1–1.4% faster on Linux;
control changes and unrelated code generation limit causal attribution.

Every output from all six Linux memory runs per probe matches checkpoint 39:
ordinary four-row report, packed deep `9200000:0:9202528:12587008`, mixed deep
`12200000:0:12200012:16781312` and all three retained-cursor rows. RSS ranges
(bytes) are ordinary 51539968–51589120 before / 51425280–51441664 after; packed
deep 58687488–58736640 / 58568704–58576896; mixed deep 67477504–67510272 /
67350528–67358720; retained cursors 76865536–76886016 / 76783616–76890112.
These small/overlapping shifts are not claimed as universal memory savings.

Final verbose harness repeats reproduce BOTH pass and fail for each of the
three changed random tests on EACH saved executable. Checks take six attempts
per case except candidate array_rand, which takes ten; first differences are
sampled keys, Clazz-a/Clazz-b and value-a/value-b. No new deterministic PHPT
failure remains unexplained. Default macOS/Linux binary identities remain
unchanged through all gates. Seven compiler-log warning checks, formatting and
diff checks pass. Logs, comparison verdicts, limit scripts/output, saved binaries
and CPU/RSS measurements remain under `target/safe-kernel/stage40-*`. The owned
test container is removed after verification, retaining isolated build caches.

Splice scratch now has explicit ownership and reuse. This is progress toward
removing the global hook, not completion: other snapshot/input producers,
string/frame/object storage, raw-next consumption still coupled to Counting,
Fiber VM/yielder ownership and final ABI exception enforcement remain open.

#### Filtered snapshot checkpoint 41: implementation and verification plan

Add an opaque ArraySnapshot<R> backed by OwnedVec<R> and a parallel
map_entries_owned API. Keep the borrowed-slice live filter: its lower size hint
is zero, so std Vec::collect first obtains/project the next element, then grows
from std's minimum capacity and doubles as needed. Implement this narrowly at
the array producer as per-item owned push; do not preallocate n_live, wrap a raw
Vec after collection, or defer multiple realloc events in one long extend guard.
Each projection may allocate Rust values; its allocation must precede any grow
and the grow must be recorded before the next projection. Empty/ZST, payload
cleanup and raw/pause/epoch provenance use existing ownership rules.

Migrate the array_values/array iterator_to_array reconstruction paths through
from_owned_list, plus immediate consumers in context, exif, pcntl, session,
random strict-property loading, VM argument redaction/unpack and dynamic-symbol
shutdown. Migrate JSON's common array/object entry snapshot together: the object
producer uses owned push after getters, and ordering already accepts a slice.
Owners can cross PHP callbacks after the short projection borrow ends; no
allocation marker remains active across those callbacks. This changes local
stack descriptors only, not heap element/parent layouts. Other Vec-returning
snapshots remain a staged migration boundary, not permanent exemptions.

Compare actual std filtered collection capacities for different output widths,
empty/holed inputs, raw/current/paused contexts and every growth point. Compare
allocating-projection traces and panic cleanup against independent observations;
source refs and PHP copies must stay unchanged. Add focused differential cases
covering array reconstruction, JSON hooks/callbacks, context/session/random and
argument/symbol cleanup, with reference/manual and warm-request runs. Measure
large array_values and JSON snapshots before broad suites. Run full local,
workspace/reduced-provider, array/SPL/Zend plus relevant JSON/session/context
PHPT and native ABI gates, and Linux optimized/HTTP/focused/model/RSS/CPU checks.
Global allocator removal and raw-next decoupling, other producers, Fiber and
final ABI enforcement remain open.

Initial verification passes: zero-warning macOS release/default/reduced-provider
checks, 265 shadow-enabled engine tests, 943 workspace tests (two ignored),
1099 local differential cases and 200 cross-request HTTP responses. The new
snapshot PHP cases match 322/117 bytes and exit 0 against checkpoint 40 and the
pinned reference, then on the new executable. Session startup is valid (no
header/deprecation failure), writes once and invokes the value's serializer
for both encoding and final write. The tested release SHA-256 is
`91cc6ad472583d873fd171a6ab74ecacf45fb58b3925ca0d11485852303d8b14`.

Tests compare std filtered-collect capacities for ZST, byte, 32-byte and
2048-byte outputs, retaining PHP reference counts through consuming iteration
and completed-item cleanup when projection panics. An allocating-projection
trace matches std collection before EVERY next growth, at collection completion
and after destruction, including zero/small/large strings, holes and raw kind.
Each trace point also agrees with the independent physical observer. Paused and
retired-source/current-request tests verify provenance, not retrospective Vec
adoption. No generic unknown-iterator collector or unsafe TrustedLen impl was
introduced; the known borrowed live filter's lower hint is zero.

Early best-of-five CPU probes (ns/iteration) are array_values 7184.80 to 7703.30
and JSON 6103.50 to 5962.90, with empty-loop controls 15.71 to 15.94. The large
array_values sample is about 7% slower, so snapshot ownership is not claimed to
be free; final repeated/platform measurements follow below.


Final gates also pass all 17 optimized native ABI tests. Linux release and
shadow-test builds have zero warnings; all 265 optimized shadow-enabled engine
tests pass, as do all 200 warm HTTP comparisons. Of 137 focused Linux checks,
136 match the pinned reference exactly; strcmp_sprintf_scanf retains the previous
binary's strcmp magnitude discrepancy (32 versus 1). The two new cases match
on both platforms. Default and saved release identities were checked after the
gates: macOS uses the hash above; Linux is
`825ad74ec9c2a06c02c19144087a0d4d79bf4bd099c38f0360a9b4be1e8aeb5f`.

The same PHPT harness compared checkpoint 40 and 41 over 7875 tests. Counts
are passed/failed/skipped/stale, rather than a claim that existing failures pass:

| Suite | Checkpoint 40 | Checkpoint 41 |
|---|---|---|
| standard array (852) | 826/17/9/0 | 827/16/9/0 |
| SPL (803) | 795/5/2/1 | 795/5/2/1 |
| Zend (5436) | 5268/35/130/3 | 5269/34/130/3 |
| JSON (97) | 91/6/0/0 | 91/6/0/0 |
| session (274) | 210/40/23/1 | 210/40/23/1 |
| random (70) | 68/1/1/0 | 66/3/1/0 |
| exif (106) | 105/1/0/0 | 105/1/0/0 |
| streams (170) | 148/9/11/2 | 149/8/11/2 |
| pcntl (67) | 28/5/33/1 | 28/5/33/1 |

All per-test verdicts are unchanged except array_rand, deprecated/message_004,
random/bug46587, random/getFloat_error and streams/bug60602. Adaptive repeat
checks reproduce both pass and fail on BOTH binaries for the four random cases:
first differences are sampled array keys, value-a/value-b, mt_rand(3,8), and the
adjacent valid closed-interval floating draw. bug46587 needs 13 candidate runs
to observe a pass. The stream case runs ls while other PHPT tests create files;
both binaries pass six isolated repetitions. This establishes serial stability,
not the precise cause of its earlier parallel flip. No new deterministic failure
was found. The existing proc_open_bug60120 timeout remains a failure in both
stream runs, rather than being recategorized as a skip or pass.

CPU measurements below use sequential best-of-five probes, two macOS pairs and
one Linux pair, in ns/iteration. macOS invokes separate saved baseline/candidate
files with equal-length paths; its default executable is unchanged and hash-verified.
Linux invokes saved baseline and default build paths separately, with matching
saved/default candidate hashes. These are not same-path comparisons. The macOS
columns list first/repeat results; controls do not establish causal attribution.
Checkpoint 43 adds matched-path measurements.

| Probe | macOS before | macOS after | Linux before | Linux after |
|---|---|---|---|---|
| empty_loop | 15.58 / 15.71 | 15.81 / 15.81 | 16.69 | 17.62 |
| func_call | 148.67 / 147.28 | 147.59 / 148.06 | 146.27 | 145.15 |
| array_access | 53.88 / 54.29 | 54.97 / 54.00 | 54.54 | 56.59 |
| array_write | 75.34 / 74.74 | 78.34 / 79.05 | 75.44 | 79.81 |
| reference_array_write | 122.32 / 120.32 | 121.09 / 124.28 | 111.60 | 116.08 |
| prop_access | 53.52 / 54.67 | 57.16 / 54.36 | 52.13 | 56.78 |
| prop_write | 70.83 / 69.92 | 73.58 / 71.96 | 75.13 | 76.40 |
| prop_dimension_write | 188.10 / 187.64 | 189.60 / 187.52 | 184.34 | 184.82 |
| dynamic_prop_write | 99.65 / 99.01 | 101.17 / 102.87 | 95.59 | 96.57 |
| gc_cycles | 2884.30 / 2889.15 | 2875.50 / 2886.85 | 2711.46 | 2733.30 |
| array_gc_cycles | 1604.80 / 1605.60 | 1595.65 / 1598.85 | 1591.58 | 1594.46 |
| fiber_switch | 579.14 / 581.72 | 582.22 / 581.99 | 583.60 | 574.64 |
| string_bitwise | 419.87 / 414.40 | 418.96 / 421.03 | 356.81 | 356.14 |
| integer_string | 89.39 / 93.42 | 88.10 / 86.93 | 74.12 | 76.91 |
| array_hash_access | 53.21 / 52.63 | 53.46 / 53.21 | 51.48 | 57.53 |
| array_hash_cow | 7565.20 / 7809.90 | 7798.70 / 7865.80 | 7794.67 | 7726.13 |
| array_hash_create | 316.08 / 312.44 | 312.45 / 316.48 | 298.94 | 301.40 |
| array_bucket_cow | 6128.80 / 6124.60 | 6411.20 / 6411.50 | 5474.85 | 5543.80 |
| array_cursor_splice | 47772.10 / 47792.60 | 47809.30 / 47890.70 | 27856.52 | 27452.12 |
| array_values_snapshot | 7253.90 / 7297.10 | 7688.10 / 7771.10 | 6855.44 | 7517.09 |
| json_snapshot | 6067.00 / 6100.40 | 6044.00 / 5995.30 | 4778.49 | 4700.73 |

The targeted array_values workload is 6.0–6.5% slower on macOS and 9.7% slower
on Linux; JSON is 0.4–1.7% faster on macOS and 1.6% faster on Linux. Owned
consuming iteration lacks std's private TrustedLen specialization, and explicit
push checks may add work, but these samples do not isolate either cause. No
unsafe specialization or retrospective allocation adoption was added. The
Linux control loop is also 5.6% slower; general performance neutrality is not
established. The previous large-COW residual and hash-creation costs remain
open concerns from earlier checkpoints.

Five memory probes each run three times per binary and platform. All SIX
complete PHP output records per probe match the respective checkpoint-40
baseline, including modeled live, peak, real and released memory. The snapshot
probe covers holed/mixed sources of 0/1/3/17/129/8193 items plus JSON of an
object with 129 nested-array properties. Its 8193-item row stays
`8193:5463:176232:311296:0`; the JSON row stays
`json:2748:8260:21632:32`. Empty-source platform offsets are retained rather
than normalized. Process peak RSS ranges (bytes) are:

| Probe | macOS before | macOS after | Linux before | Linux after |
|---|---|---|---|---|
| ordinary arrays | 42401792–42516480 | 42352640–42565632 | 51666944–51679232 | 52002816–52097024 |
| packed deep | 49496064–49709056 | 49594368–49692672 | 58777600–58810368 | 59072512–59084800 |
| mixed deep | 57655296–57720832 | 57671680–57901056 | 67604480–67633152 | 67866624–67870720 |
| retained cursor | 82100224–82132992 | 82182144–82509824 | 77025280–77062144 | 77287424–77328384 |
| snapshots | 26214400–26411008 | 26279936–26411008 | 42082304–42086400 | 42340352–42426368 |

Linux RSS rises about 0.2–0.4 MiB in these probes; macOS ranges overlap or
show smaller increases. These are process samples, not a proof of RSS savings
or bounds. The independent accounting traces and unchanged PHP output establish
the targeted ownership/accounting behavior, not removal of the global hook.
Logs, saved binaries and repeat probes remain in target/safe-kernel/stage41-*.
The isolated Docker container is removed after verification; its Cargo/target
cache volumes are retained. Remaining legacy snapshots, inputs, raw-next
consumption/global allocator interception, Fiber ownership and final ABI
audit/enforcement are still required for the overall unsafe-removal goal.


#### Bounded and callback snapshot checkpoint 42: plan

Replace the remaining bounded-prefix producer with map_entry_prefix_owned,
returning ArraySnapshot directly. Its live-filter/take iterator still has lower
hint zero, so project then push per item; limit zero must neither project nor
allocate, and no live-count/limit preallocation is allowed. Migrate all three
production callers to from_owned_list and remove the Vec-returning prefix API.
Retain the existing capture-drop reentry test and add width/limit/hole/capacity
and allocating-projection/shadow trace comparisons against the actual std
filtered take/map collect, including early stop, raw and paused/retired epochs.

Migrate local snapshots in splice replacement, compact recursion, extract,
object internal-pointer properties, Randomizer::shuffleArray and ZipArchive
array selection. Also own the object pointer path's separately preallocated
entries buffer using its unchanged capacity request. These owners stay local,
including across callbacks, errors and destruction; short allocation scopes
must end before reentry. Preserve PHP copies, consuming-buffer release order,
callback-visible memory and partial-failure cleanup. Leave charged nested
Vec<Vec<T>> and stored object/frame layouts for their own explicit design,
not as permanent exemptions. No generic Clone, arbitrary Vec adoption or
unsafe iterator specialization is part of this change.

Reuse existing splice-destructor, extract-mode, recursive compact, random
engine failure, backtrace-limit and Zip reference/error tests. Add focused
cases for callback-visible snapshot retention and cleanup that existing cases
do not exercise. Build release before manual/full local and PHPT comparisons;
run shadow/workspace/reduced-provider/native-ABI/HTTP gates, CPU and modeled
memory/RSS checks on both macOS and Linux. Compare against saved checkpoint 41,
classifying every changed PHPT verdict. The allocator hook/raw-next coupling,
remaining producers, Fiber and final exception audit still gate completion.


Checkpoint 42 is implemented. Seven filtered snapshot call sites, all three
bounded-prefix callers, and the object pointer path's preallocated local buffer
now retain explicit allocation ownership. The Vec-returning prefix API is gone.
The existing full map_entries API still serves other consumers. No heap field,
parent stride, generated code, dependency or ABI definition changed.

Capacity tests compare the actual old filtered take/map std collect against the
owned producer across 192 count/limit/width configurations, including ZST, byte,
32-byte and 2048-byte values. Projection counts stop at min(limit, live entries),
and zero limit leaves capacity zero for non-ZST outputs. Seventy allocating
projection configurations compare full accounting state at each projection,
completion and destruction against both std collection and an independent
physical observer. Raw/current/paused and retired-source cases pass. Capture
cleanup reenters after the storage borrow on both empty and nonempty success
paths; a panicking projection releases its three completed items after the body
borrow, and those item destructors successfully mutate the original bucket.

macOS gates pass: 269 shadow-enabled engine tests, 946 workspace tests (two
ignored), all 1102 local differential cases and 209 reused-process HTTP responses.
All 17 optimized native ABI tests pass. Default, reduced-provider and native
build/test logs have zero warnings. The three new focused PHP cases match
202/127/431 bytes and exit zero against checkpoint 41 and the pinned reference,
then against the candidate. They cover compact warning-handler reentry, extracted
references, object property holes, converted/reference splice replacements,
shuffle-engine reentry/exception-trace retention and sensitive bounded traces.
Existing splice-destructor, extract-mode, seeded randomizer and Zip partial
extraction cases also match the reference; seeded randomizer's existing exit
255 is retained, not treated as success by exit code alone.

Linux release/shadow builds have zero warnings and all 269 optimized shadow
engine tests pass. All 209 reused-process HTTP responses match. The focused
set has 142 checks: 141 match the pinned reference, while strcmp_sprintf_scanf
retains the saved baseline's strcmp magnitude difference (32 versus 1).
Each platform also passes 30 source-first tight-memory probes with identical
complete output and exit status against its saved checkpoint 41: 27 successes
and three memory-limit fatals inside splice, shuffle and compact at 32769 items.
Prefix depth/limit probes exercise depths 17/129, limits 1/5/17 and current-real
versus doubled-real memory limits. Fatal allocation sizes and printed traces
are unchanged; none is reclassified as pass or skip.

The PHPT comparison covers 7291 tests with the same harness and reference.
Counts are passed/failed/skipped/stale:

| Suite | Checkpoint 41 | Checkpoint 42 |
|---|---|---|
| standard array (852) | 827/16/9/0 | 826/17/9/0 |
| SPL (803) | 795/5/2/1 | 795/5/2/1 |
| Zend (5436) | 5269/34/130/3 | 5271/32/130/3 |
| Zip (130) | 126/1/3/0 | 126/1/3/0 |
| random (70) | 68/1/1/0 | 67/2/1/0 |

SPL and Zip have identical per-test verdicts. The only changes elsewhere are
array_rand, anon/004, deprecated class-constant suffix/message, the nonrepresentable
float-string conversion test and random/bug46587. Main-source review confirms
their sampled values. Repeat checks reproduce BOTH pass and fail for every
changed test on BOTH binaries, with first differences in sampled array keys,
rand(1,100), Clazz-a/b, value-a/b, rand(40,42), or mt_rand(3,8), respectively.
The rare anon/004 equality takes 47 baseline and 187 candidate repetitions;
other repeat groups need six. No new deterministic suite failure was found.

Sequential best-of-five CPU results follow in ns/iteration: two macOS pairs,
one Linux pair. macOS invokes separate saved baseline/candidate files with
equal-length paths, leaving the default unchanged and hash-verified. Linux uses
separate saved/default paths with matching candidate hashes. These are not
same-path comparisons; controls do not establish causal attribution. Checkpoint
43 adds matched-path checks and qualifies the earlier trace costs.

| Probe | macOS before | macOS after | Linux before | Linux after |
|---|---|---|---|---|
| empty_loop | 16.09 / 16.86 | 15.73 / 16.96 | 19.87 | 18.67 |
| func_call | 147.62 / 148.18 | 148.81 / 150.33 | 146.83 | 146.43 |
| array_access | 55.56 / 53.84 | 54.54 / 53.84 | 58.65 | 58.11 |
| array_write | 76.56 / 77.10 | 73.67 / 74.00 | 80.00 | 77.88 |
| reference_array_write | 122.38 / 123.63 | 121.56 / 121.20 | 113.04 | 114.04 |
| prop_access | 59.72 / 57.03 | 54.37 / 58.20 | 56.92 | 57.09 |
| prop_write | 72.06 / 72.43 | 72.25 / 71.10 | 75.87 | 75.62 |
| prop_dimension_write | 187.71 / 189.39 | 189.26 / 189.84 | 185.83 | 183.67 |
| dynamic_prop_write | 101.42 / 99.52 | 99.21 / 100.67 | 96.26 | 95.87 |
| gc_cycles | 2897.15 / 2878.35 | 2908.70 / 2890.55 | 2713.09 | 2721.48 |
| array_gc_cycles | 1608.80 / 1608.65 | 1616.10 / 1610.15 | 1585.60 | 1575.94 |
| fiber_switch | 588.93 / 581.38 | 581.52 / 585.42 | 577.12 | 576.72 |
| string_bitwise | 420.44 / 422.19 | 413.02 / 422.11 | 356.47 | 357.41 |
| integer_string | 87.65 / 86.91 | 89.32 / 88.58 | 76.78 | 76.26 |
| array_hash_access | 53.05 / 52.72 | 54.66 / 54.55 | 55.82 | 56.63 |
| array_hash_cow | 8031.20 / 7795.60 | 8016.40 / 7893.00 | 7844.12 | 7768.82 |
| array_hash_create | 314.46 / 319.87 | 314.39 / 317.12 | 301.23 | 297.63 |
| array_bucket_cow | 6409.10 / 6418.50 | 6421.00 / 6411.90 | 5416.16 | 5552.26 |
| array_cursor_splice | 49040.90 / 49048.40 | 49142.70 / 49239.40 | 27491.20 | 27372.86 |
| array_values_snapshot | 7766.10 / 7769.80 | 7768.40 / 7806.50 | 7536.42 | 7513.77 |
| json_snapshot | 5872.00 / 5969.50 | 6022.30 / 6007.40 | 4634.09 | 4689.38 |
| array_splice_replacement | 8264.00 / 8179.00 | 8177.50 / 8182.50 | 6963.14 | 7001.60 |
| array_local_snapshots | 31483.00 / 31424.00 | 31587.50 / 31655.50 | 28068.60 | 27743.63 |
| array_shuffle_snapshot | 2277.00 / 2229.50 | 2345.00 / 2335.00 | 2012.37 | 2161.64 |
| bounded_trace_snapshot | 8923.00 / 8766.00 | 8886.00 / 9059.00 | 8061.53 | 8648.58 |

On macOS the new splice target changes by -1.0%/+0.04%, compact/extract by
+0.3%/+0.7%, shuffle by +3.0%/+4.7%, and bounded traces by -0.4%/+3.3%.
Linux gives +0.6%, -1.2%, +7.4% and +7.3% respectively. The empty-loop control
also varies, so small changes are not attributed solely to ownership. The
shuffle and bounded-trace costs remain optimization concerns, and the earlier
checkpoint-41 large array_values regression is not claimed recovered. No unsafe
TrustedLen specialization, generic marker around allocating clones or arbitrary
Vec adoption was introduced to hide these costs.

All 72 complete PHP memory-probe output records (six probes, three repetitions
per binary per platform) match their respective saved baselines. These include
ordinary arrays, packed/mixed deep arrays, retained cursors, unbounded snapshots,
and the new bounded/callback probe. In the latter, prefix live deltas for
limits 0/1/5/17 remain 13400/744/3240/10728 bytes on both platforms. The callback
observation pairs and final deltas remain:

| Observation | macOS | Linux |
|---|---|---|
| compact callback usage/peak | 572020 / 581256 | 571844 / 581080 |
| compact final delta/peak | -284 / 634816 | -284 / 634640 |
| shuffle callback usage/peak | 641552 / 641736 | 641376 / 641560 |
| shuffle final delta/peak | -69312 / 643780 | -69312 / 643604 |

Negative deltas and platform offsets are preserved, not normalized. Process
peak RSS ranges (bytes) across three runs per binary are:

| Probe | macOS before | macOS after | Linux before | Linux after |
|---|---|---|---|---|
| ordinary arrays | 42336256–42483712 | 42795008–42860544 | 52006912–52011008 | 51793920–51822592 |
| packed deep | 49627136–49725440 | 49807360–50053120 | 59072512–59092992 | 58912768–58929152 |
| mixed deep | 57688064–57933824 | 57982976–58048512 | 67858432–67883008 | 67735552–67760128 |
| retained cursor | 82132992–82378752 | 82444288–82493440 | 77303808–77393920 | 77156352–77185024 |
| snapshots | 26411008–26460160 | 26525696–26558464 | 42332160–42430464 | 42139648–42147840 |
| bounded/callback | 25968640–26263552 | 26247168–26296320 | 42504192–42516480 | 42233856–42258432 |

macOS samples rise modestly; Linux samples fall modestly. Neither establishes
process-memory savings or bounds. The targeted PHP accounting output and
independent lifetime observations, rather than RSS, establish this migration's
accounting behavior. Tested/saved release SHA-256 identities are macOS
`5a12b6d5bda28e6dcbd3d3206335c1bfe5131c2724e5d80787dbab612e1a346c`, Linux
`b2a7f12eac878537dbcd7c44f1ceb0526c42feaa37277b6b6726ff4790bf0a38`.

Logs, full limit/failure output and saved executables remain under
target/safe-kernel/stage42-*. The owned Docker container was removed after all
gates, retaining Cargo/target cache volumes. Remaining stored/nested snapshots,
other input/string/object/frame producers, raw-next consumption and the global
allocator hook, Fiber ownership, C-style Rust ports and final ABI enforcement
still gate the overall unsafe-removal objective.


#### Nested and sorted snapshot checkpoint 43: plan

Migrate all four remaining array-module map_entries call sites: the local sort
snapshot, array_map's value rows, set-operation entry rows and multisort's data
rows. A naive Vec<OwnedVec<T>> changes the charged row stride from 24 to 32
bytes. Instead add an internal OwnedRows<T>: an owned outer Vec<Vec<T>> keeps
that stride, while parallel excluded leases retain every inner allocation.
The actual old outer sources are slice iter/map (TrustedLen), so allocate the
exact outer capacity BEFORE the first inner projection; inner filtered snapshots
still project then push with no live-count preallocation. Metadata reservation
and growth are paused. mem::allocation_tag returns before consuming raw/owned
markers while paused, so these metadata operations leave pending markers alone.

Reserve both destinations before splitting an incoming owned row, then commit
its Vec and lease without allocation or callbacks. Expose read-only row slices;
mutable row operations temporarily reunite Vec plus lease under a restoration
guard. Sorting can take/rebuild that owned row; success or panic restores the
resulting buffer and its current lease. Drop rows in original forward order,
each payload and physical buffer before its own charge retirement, then free
the outer buffer. An explicit paired drain with a finish-on-unwind guard must
continue this order after a first payload panic; separate field/zip drain drops
are insufficient. Empty/ZST rows still have paired lease slots.

Sort entries, exact index buffers and in-place Option slots become owned.
Require compile-time equal entry/Option size and alignment plus existing std
in-place pointer/capacity assertions; never reconstruct ownership from an address.
A narrow entry-copy method invokes actual std Vec clone: Key/Zval clone only
copies scalar values or retains handles, with no allocation/PHP, so initial
capacity and first allocation order match the old source.clone. Do not introduce
a generic Clone scope that could absorb allocating/user callbacks. Multisort's
local keyed/index vectors and set-operation cursor arrays become owned too.
Array_map's per-callback argument Vec and external API-bound snapshots remain
explicit subsequent work, not exemptions.

Prove exact outer and inner capacities, callback-visible growth states, raw and
paused/retired epochs, empty/ZST rows, reference counts, row transfer/restoration,
constructor/projection panic and forward payload/drop accounting. Compare actual
old std sort/reorder traces with allocating comparators and stable/unstable
order, including full modeled limit state. Reuse mutation/self-reference/trivial
sort and set/multisort tests; add focused multi-array callback/throw/destructor
cases and warm requests. Build release, measure target CPU early, then run full
shadow/workspace/reduced-provider/local/PHPT/native-ABI gates and both-platform
HTTP/model/RSS/CPU/tight-memory checks against saved checkpoint 42. Other producers,
raw-next/global interception, Fiber, Rust ports and final ABI enforcement remain
required for completion.



Checkpoint 43 is implemented. No Vec-returning map_entries call remains in the
array builtin module: array_map, ordinary/user sort, sorted set-operation rows
and multisort all retain owned snapshots. Sort source copies, index buffers,
Option slots, rebuilt entries and set cursors are owned too. No dependency,
generated table, C ABI or charged parent/element layout changed. Per-callback
argument Vec preparation and other modules' legacy producers remain open.

OwnedRows keeps an actual Vec<Vec<T>> payload with the original 24-byte row
stride. Parallel lease metadata is excluded, with both capacities reserved
before each incoming owner is split and committed. A temporary mutable row
reunites its existing Vec and lease; the restoration guard returns the resulting
owner even after take/rebuild or callback panic. Paired forward cleanup releases
each physical row before retiring its own charge, and releases the outer buffer
last. The finish guard remains available because the initial drain is called
from the outer Drop body, outside the guard's Drop method. A first payload panic
therefore still drains the remaining rows as complete owners.

All 276 shadow-enabled engine tests pass on both macOS and optimized Linux.
New tests cover outer/inner/argument capacities for empty and holed rows, ZST,
byte, 32-byte and 2048-byte outputs; constructor and first-payload panics; and
callback panic after replacing a row with a new 65-capacity buffer. Every row
payload Drop checks independent accounting before logging its forward order.
Fresh entry copies retain only the original PHP handle copies and match actual
std clone capacities, including empty copies leaving raw-next untouched. Paused
and retired rows preserve their epochs through restoration/growth. Current-copy
observer checks precede stale growth: the old physical realloc observer has no
request epoch, so its stale-growth lane is not treated as the current owner oracle.

Nested traces compare real std outer collect and filtered inner collect against
OwnedRows at every allocating projection, row completion and destruction. They
also compare downstream argument collection before its first allocating projection.
The concrete std slice/map iterator preserves TrustedLen without a first-party
unsafe impl. Thirty-two stable/unstable/raw/count configurations compare actual
historical Vec-index/Option/rebuild sort pipelines with the owned implementation,
including allocating comparator traces, complete modeled states, final keys and
capacities. Entry/Option size and alignment compile-time checks hold on both
64-bit platforms; std in-place pointer/capacity assertions also pass.

macOS gates: 951 workspace tests pass (two ignored), default and reduced-provider
checks have zero warnings, all 1104 local differential cases match, and all 215
reused-process HTTP responses match. All 17 optimized native ABI tests pass.
The two new PHP cases match 145/201 bytes and exit zero against checkpoint 42,
the pinned reference and the candidate. Existing trivial/self-reference/callback
mutation sorts also match. Linux release and shadow builds have zero warnings;
all 215 HTTP responses match. Of 144 focused Linux checks, 143 match the pinned
reference; strcmp_sprintf_scanf retains the previous binary's magnitude difference
(32 versus 1), with identical output and exit status to that baseline.

Each platform passes 54 source-first tight-memory comparisons against its saved
checkpoint 42: 44 successes and 10 memory-limit fatals, all with identical merged
output and exit code. The 24 new probes exercise sort/map/set/multisort at
128/3073/16385 items with current-real/doubled-real limits; they produce 17
successes and seven fatals. The previous 30 splice/shuffle/compact/prefix probes
retain 27 successes and three fatals. Allocation sizes, source lines and complete
traces are compared; a fatal is not relabeled as a pass or skip.

The same PHPT harness compares all 7091 array/SPL/Zend tests. Counts are
passed/failed/skipped/stale:

| Suite | Checkpoint 42 | Checkpoint 43 |
|---|---|---|
| standard array (852) | 826/17/9/0 | 827/16/9/0 |
| SPL (803) | 795/5/2/1 | 795/5/2/1 |
| Zend (5436) | 5269/34/130/3 | 5270/33/130/3 |

Every SPL verdict is unchanged. Elsewhere only array_rand, deprecated global
constant value_unknown_at_compile_time_001, deprecated/message_004 and the
nonrepresentable float-string conversion test change. Main-source review and
six repetitions per case per binary reproduce both pass and fail, with first
differences in random array keys, Prefix-a/b, value-a/b or rand(40,42).
No new deterministic suite failure was found.

CPU measurements use sequential best-of-five probes with two pairs on each
platform, in ns/iteration. Both binaries run through the same executable path,
with candidate restoration hash-verified. Initial separate-file macOS and
separate-path Linux results are retained separately, not used for the main
comparison below. Before/after columns list first/repeat values; controls are
not causal attribution.

| Probe | macOS before | macOS after | Linux before | Linux after |
|---|---|---|---|---|
| empty_loop | 15.03 / 15.38 | 14.98 / 15.29 | 18.00 / 18.99 | 18.92 / 16.99 |
| func_call | 142.11 / 144.97 | 141.57 / 144.43 | 142.59 / 144.51 | 144.96 / 146.29 |
| array_access | 52.58 / 52.74 | 51.87 / 52.15 | 56.66 / 57.42 | 56.37 / 57.28 |
| array_write | 73.77 / 74.80 | 73.03 / 74.77 | 77.93 / 77.94 | 78.57 / 78.77 |
| reference_array_write | 115.54 / 118.81 | 116.52 / 118.58 | 114.12 / 113.07 | 114.37 / 114.20 |
| prop_access | 53.12 / 52.70 | 51.41 / 52.05 | 53.40 / 56.36 | 56.20 / 56.04 |
| prop_write | 69.14 / 69.90 | 68.81 / 69.10 | 76.62 / 76.04 | 75.44 / 75.60 |
| prop_dimension_write | 180.58 / 182.40 | 183.59 / 184.31 | 181.18 / 183.43 | 183.58 / 185.10 |
| dynamic_prop_write | 94.82 / 96.65 | 96.07 / 96.30 | 93.46 / 95.38 | 95.97 / 95.77 |
| gc_cycles | 2642.40 / 2683.40 | 2645.65 / 2720.30 | 2604.87 / 2642.07 | 2624.42 / 2648.70 |
| array_gc_cycles | 1480.70 / 1508.35 | 1488.65 / 1512.50 | 1532.57 / 1551.25 | 1495.84 / 1536.18 |
| fiber_switch | 551.13 / 554.18 | 554.92 / 567.80 | 558.16 / 563.59 | 567.18 / 564.38 |
| string_bitwise | 396.91 / 403.08 | 394.78 / 401.21 | 349.89 / 352.74 | 350.16 / 351.06 |
| integer_string | 85.03 / 87.81 | 86.44 / 88.43 | 75.18 / 75.95 | 76.15 / 77.55 |
| array_hash_access | 52.39 / 52.66 | 52.70 / 51.17 | 53.93 / 55.73 | 55.26 / 55.89 |
| array_hash_cow | 7320.00 / 7619.20 | 7190.10 / 7229.40 | 7569.25 / 7616.11 | 7727.43 / 7605.92 |
| array_hash_create | 297.93 / 301.06 | 302.77 / 302.17 | 293.46 / 295.16 | 293.78 / 294.26 |
| array_bucket_cow | 5834.80 / 5897.90 | 5673.40 / 5778.60 | 5341.69 / 5383.29 | 5380.75 / 5384.09 |
| array_cursor_splice | 44215.40 / 44167.60 | 44049.90 / 44233.70 | 26340.94 / 26568.82 | 26457.54 / 26909.88 |
| array_values_snapshot | 7243.00 / 7297.40 | 7137.00 / 7254.40 | 7326.68 / 7371.44 | 7301.06 / 7389.20 |
| json_snapshot | 5668.60 / 5836.00 | 5747.70 / 5734.50 | 4578.22 / 4621.44 | 4617.72 / 4646.90 |
| array_splice_replacement | 7452.00 / 7584.50 | 7467.00 / 7500.50 | 6828.06 / 6853.60 | 6858.83 / 6841.39 |
| array_local_snapshots | 29869.00 / 30922.50 | 30644.00 / 30890.00 | 27448.22 / 27550.95 | 27518.28 / 27773.68 |
| array_shuffle_snapshot | 2127.50 / 2139.00 | 2113.50 / 2133.50 | 2081.95 / 2119.51 | 2129.99 / 2155.37 |
| bounded_trace_snapshot | 8230.00 / 8472.00 | 8391.00 / 8640.00 | 8403.14 / 8412.97 | 8414.93 / 8344.56 |
| array_nested_map | 20409.00 / 20955.00 | 20735.00 / 21109.00 | 20365.76 / 20716.60 | 21089.26 / 21358.55 |
| array_sort_snapshots | 42099.00 / 42833.00 | 41762.00 / 42036.00 | 40199.24 / 40769.82 | 41487.48 / 41798.07 |
| array_set_snapshots | 323056.00 / 329118.00 | 338816.00 / 339422.00 | 258279.12 / 258941.37 | 256629.46 / 257705.54 |
| array_multisort_snapshots | 15897.00 / 16543.00 | 16139.00 / 16465.00 | 16139.19 / 16370.53 | 16645.24 / 16303.28 |

The new macOS targets change by +1.6%/+0.7% for map, -0.8%/-1.9% for sort,
+4.9%/+3.1% for set operations and +1.5%/-0.5% for multisort. Matched-path
Linux gives +3.6%/+3.1%, +3.2%/+2.5%, -0.6%/-0.5% and +3.1%/-0.4%, respectively.
These costs remain measured optimization concerns; control improvements do not
establish recovery of older COW, hash or large array_values regressions.

The initial Linux separate-path bounded-trace control was 8070.80 to 8673.14
(+7.5%); matched-path pairs are 8403.14 to 8414.93 and 8412.97 to 8344.56.
That approximately 7% difference does not reproduce under the matched setup.
A scoped retrospective checkpoint-41/42 matched-path recheck gives bounded traces
8230.03 to 8391.23 and 8395.03 to 8315.24 (+2.0%/-1.0%), while shuffle remains
1954.82 to 2080.07 and 1966.99 to 2083.49 (+6.4%/+5.9%). Its empty-loop control
also varies substantially. The checkpoint-35–42 macOS scripts also used separate
saved files, not a single executable path; earlier checkpoint-41/42 descriptions
have been corrected. Earlier separate-path trace measurements must not be
attributed solely to ownership. This is a measurement qualification, not evidence
of a performance fix or a general neutrality claim.

All 84 complete PHP memory output records (seven probes, three runs per binary
per platform) match their respective saved baselines. The new nested probe checks
map results at 0/1/3/17/129/8193 items and callback-visible usage in map, sort,
set operations and multisort string conversion. Each callback section resets
its own peak: the earlier large-map peak would otherwise mask later local peaks.
The affected macOS probe alone was repeated on both binaries after this adjustment;
its original log and refreshed six-run record are both retained. The 8193-item
map row remains `map:8193:1642600:2048188:4194304:0` on both platforms. First
callback usage/peak pairs and final scalar results remain:

| Callback | macOS usage/peak | Linux usage/peak | Final scalar results |
|---|---|---|---|
| map | 528992 / 553292 | 528824 / 553124 | 129 calls, 129 values, -7824 delta |
| sort | 529048 / 529232 | 528880 / 529064 | 797 calls, -236 delta |
| set | 577772 / 577956 | 577604 / 577788 | 2131 calls, 65 values, 8664 delta |
| multisort | 501332 / 501516 | 501164 / 501348 | 122 calls, 480 delta |

Final sort/set/multisort peaks are 541368/590092/502320 bytes on macOS and
541200/589924/502152 on Linux. Negative deltas and platform offsets are preserved,
not normalized. Peak process RSS ranges across three runs per binary (bytes):

| Probe | macOS before | macOS after | Linux before | Linux after |
|---|---|---|---|---|
| ordinary arrays | 42713088–42745856 | 42778624–42844160 | 51781632–51826688 | 51560448–51691520 |
| packed deep | 49856512–49954816 | 49922048–49954816 | 58945536–58961920 | 58798080–58822656 |
| mixed deep | 58015744–58032128 | 57966592–58032128 | 67723264–67743744 | 67592192–67620864 |
| retained cursor | 82477056–82575360 | 82509824–82575360 | 77168640–77185024 | 77041664–77058048 |
| snapshots | 26509312–26607616 | 26542080–26640384 | 42156032–42180608 | 42246144–42352640 |
| bounded/callback | 26165248–26279936 | 26296320–26345472 | 42254336–42258432 | 42180608–42188800 |
| nested/sort callbacks | 30310400–30408704 | 30064640–30212096 | 41676800–41684992 | 41603072–41631744 |

These RSS samples do not establish process-memory bounds. Excluded ownership
metadata still consumes Rust memory. Exact PHP output and independent lifetime
observations establish the targeted accounting behavior. Tested/saved release SHA-256 identities are macOS
`b05bb5055ef746e88a0274279e22a5d53f9cc4f0dc67649db0ae00a07e402f1e`, Linux
`991942c347588a00a9faa4671c71ac76032fd8f5a6b6fb1b53c3d865074ee4d2`.

Logs and binaries remain under target/safe-kernel/stage43-*. Original separate-file
macOS and separate-path Linux results, matched-path pairs, the scoped prior-checkpoint control and the
pre-reset/refreshed memory probe records are retained for review. The isolated
Docker container was removed after all checks and restoration; Cargo/target
cache volumes remain. Argument-storage transfers, remaining input/string/object/
frame producers, raw-next/global allocator interception, Fiber ownership and the
final ABI exception audit/compiler enforcement still gate overall completion.


#### Argument-buffer checkpoint 44: ownership and validation

Let argument storage retain an OwnedVec<Zval> backing while its ValueSlots remain
separate excluded metadata. Arguments stays 24 bytes, preserving frame/parent
layouts. Moving an already-owned snapshot into Storage must preserve its exact
buffer, capacity, epoch and kind; placeholders replace payloads without copying
PHP values. Fresh empty buffers, stack-array construction and argument snapshots
allocate through explicit owners. Legacy Vec inputs remain a named, unowned
transition boundary with BufferAllocation::legacy: record no retrospective
allocation and let the existing hook retain its old provenance until producers
are migrated. This boundary is not completion or a tracked-Vec adoption API.

Introduce owned to_values/consuming into_values operations. Full unique storage
moves its slots back into the original backing and returns that owner; shared
or range views copy values into a new exact-capacity owned buffer while keeping
the original backing alive through the copy. ValueSlot::to_value only retains
existing handles, so preallocation before projection matches old slice/map std
collect. Clone uses this owned copy. Remove the old into_vec interface: current
source search finds only a unit-test caller. Keep legacy to_vec/FromIterator
for remaining VM/native APIs rather than discarding leases at those boundaries.

Preserve backing-before-slot growth, slot-before-backing pop, and truncate's
retired-slot cleanup outside all storage borrows. Add tracked capacity-preserving
truncate without shrinking or retagging. Migrate formatter array snapshots,
Reflection's positional invokeArgs bridge, compact/variadic local copies and
mb-mail's owned argument preparation. Enforce forbid(unsafe_code) in the pure
array builtin module. Do not broaden a native ABI exemption.

Test exact capacity/pointer recovery, PHP copies/read views/retired handles,
shared/range fallbacks, native payload reentry during truncate, raw/paused/current/
retired epochs, and each grow/drop against independent observations and real
std legacy pipelines. Build release before differential checks; use same-path
CPU pairs on both platforms, per-section-reset callback memory probes, finite
limits, workspace/shadow/reduced-provider/native ABI/HTTP and relevant PHPT.
Remaining argument/call producers, generic legacy iterators and other allocations,
raw-next/global interception, Fiber and final ABI enforcement still gate completion.

Implementation retains the original backing through slot projection and unique
recovery; shared/range recovery preserves the old backing until the exact-sized
copy finishes. New tests compare complete grow/copy/truncate/drop traces against
an independent real std Vec pipeline, including raw-next, excluded allocation and
retired epochs. A native payload destructor reenters argument storage during
truncate only after both storage borrows have ended. The additional Storage
owner metadata is excluded; it still occupies physical Rust memory.

Checkpoint 44 passes 281 shadow-enabled engine tests on both platforms,
955 workspace tests (2 ignored), 1106 local differential cases, all 17 optimized
native ABI tests and 221 warm HTTP responses on each platform. Seven relevant
compilation logs have zero warnings, including reduced-provider checks. All 26
focused macOS cases match the pinned reference including exit codes. Linux's
146-case focus has 145 matches and the unchanged strcmp 32-versus-1 difference.
A local capture-only mail command verifies the fifth mb_send_mail argument
against the previous binary and pinned reference, including message and argv
bytes; no mail is delivered. Finite-limit comparison against checkpoint 43
covers 72 cases per platform: 60 successful runs and 12 identical fatal exits,
with complete merged output compared rather than just exit status.

The six PHPT suites cover 8842 tests per binary. Only array_rand, str_shuffle
and the two random deprecated-attribute cases changed verdict. Three additional
runs per binary for each changed test show the first difference confined to
random keys, shuffled characters or the randomly chosen attribute suffix.
Both saved binaries produce such differences; no new deterministic failure
was found. Reflection, mbstring and SPL verdicts are unchanged.

PHPT results:

| PHPT suite | Cases | Checkpoint 43 pass/fail/skip/stale | Checkpoint 44 pass/fail/skip/stale |
|---|---|---|---|
| array | 852 | 827/16/9/0 | 826/17/9/0 |
| spl | 803 | 795/5/2/1 | 795/5/2/1 |
| zend | 5436 | 5269/34/130/3 | 5271/32/130/3 |
| strings | 756 | 692/9/55/0 | 693/8/55/0 |
| reflection | 544 | 533/3/8/0 | 533/3/8/0 |
| mbstring | 451 | 424/17/10/0 | 424/17/10/0 |

Both platforms run two sequential CPU pairs at the same canonical executable path,
best of five ns/iteration. Each cell shows the first and second pair. macOS
installs each binary by atomic replacement; Linux copies into the container
canonical path. Both candidates are restored and hash-verified afterwards.

| Benchmark | macOS 43 | macOS 44 | Linux 43 | Linux 44 |
|---|---|---|---|---|
| empty_loop | 15.69 / 15.79 | 16.12 / 16.20 | 19.35 / 19.24 | 17.13 / 18.65 |
| func_call | 146.75 / 147.86 | 147.59 / 148.87 | 147.84 / 147.92 | 147.39 / 146.23 |
| array_access | 53.38 / 53.13 | 54.66 / 56.33 | 57.12 / 57.65 | 54.72 / 55.41 |
| array_write | 74.88 / 76.29 | 77.47 / 77.94 | 80.26 / 80.67 | 80.08 / 80.24 |
| reference_array_write | 119.90 / 120.28 | 121.31 / 120.88 | 114.82 / 114.80 | 114.59 / 115.61 |
| prop_access | 54.67 / 53.67 | 55.27 / 54.02 | 55.96 / 56.65 | 57.17 / 55.44 |
| prop_write | 70.94 / 71.17 | 72.39 / 72.26 | 76.58 / 76.81 | 76.29 / 76.78 |
| prop_dimension_write | 187.07 / 186.79 | 189.28 / 189.10 | 185.71 / 186.23 | 187.12 / 185.88 |
| dynamic_prop_write | 98.70 / 99.53 | 100.17 / 99.33 | 96.87 / 96.82 | 97.68 / 96.91 |
| gc_cycles | 2877.80 / 2883.40 | 2874.45 / 2886.90 | 2756.93 / 2719.72 | 2706.34 / 2707.39 |
| array_gc_cycles | 1615.55 / 1611.25 | 1620.80 / 1623.30 | 1580.74 / 1580.03 | 1566.15 / 1582.49 |
| fiber_switch | 585.45 / 583.01 | 605.43 / 597.54 | 577.54 / 575.66 | 603.72 / 602.95 |
| string_bitwise | 424.02 / 417.11 | 418.67 / 420.67 | 357.00 / 356.40 | 354.97 / 356.39 |
| integer_string | 91.97 / 89.20 | 89.05 / 90.79 | 77.08 / 76.97 | 75.76 / 76.02 |
| array_hash_access | 52.06 / 52.97 | 52.70 / 52.90 | 55.63 / 56.87 | 56.94 / 54.60 |
| array_hash_cow | 7682.80 / 7479.50 | 7728.90 / 7811.50 | 7797.43 / 7811.27 | 7831.41 / 7834.94 |
| array_hash_create | 313.38 / 313.20 | 310.71 / 313.95 | 300.92 / 299.19 | 298.06 / 298.18 |
| array_bucket_cow | 6072.10 / 6039.50 | 6285.70 / 6293.50 | 5524.49 / 5413.01 | 5526.71 / 5446.65 |
| array_cursor_splice | 49036.70 / 49038.70 | 48908.30 / 48938.60 | 27452.09 / 27950.76 | 27638.79 / 28197.29 |
| array_values_snapshot | 7490.90 / 7546.40 | 7746.20 / 7773.20 | 7508.88 / 7487.42 | 7553.30 / 7520.82 |
| json_snapshot | 5888.60 / 6011.20 | 6063.00 / 6068.00 | 4680.90 / 4673.85 | 4697.91 / 4735.41 |
| array_splice_replacement | 8117.00 / 8089.00 | 8137.50 / 8194.50 | 6960.69 / 7006.18 | 6981.38 / 6981.76 |
| array_local_snapshots | 31702.50 / 31484.50 | 31614.00 / 31683.50 | 27829.24 / 27884.68 | 28006.87 / 28072.40 |
| array_shuffle_snapshot | 2331.50 / 2340.50 | 2328.00 / 2346.00 | 2197.22 / 2203.76 | 2178.95 / 2182.76 |
| bounded_trace_snapshot | 8936.00 / 9050.00 | 8961.00 / 8871.00 | 8654.03 / 8680.83 | 8467.65 / 8630.99 |
| array_nested_map | 21852.00 / 21828.00 | 22018.00 / 21977.00 | 21661.82 / 21597.33 | 21725.13 / 21604.75 |
| array_sort_snapshots | 44333.00 / 43959.00 | 45174.00 / 44726.00 | 42565.39 / 42517.00 | 41855.67 / 42170.23 |
| array_set_snapshots | 354774.00 / 355230.00 | 338852.00 / 339602.00 | 259152.55 / 258564.42 | 259442.97 / 258937.11 |
| array_multisort_snapshots | 17159.00 / 17139.00 | 17451.00 / 17388.00 | 16958.22 / 17031.01 | 16825.67 / 16756.45 |
| argument_snapshot_format | 8082.00 / 8056.00 | 8025.00 / 7987.50 | 6912.54 / 7016.45 | 6891.94 / 6906.28 |
| argument_variadic_copy | 2324.50 / 2336.30 | 2406.70 / 2450.10 | 2042.67 / 2035.11 | 2131.44 / 2128.01 |

Peak process RSS ranges across three runs per binary (bytes):

| Probe | macOS 43 | macOS 44 | Linux 43 | Linux 44 |
|---|---|---|---|---|
| array | 42811392–42876928 | 42532864–42745856 | 51511296–51556352 | 51462144–51494912 |
| deep | 49905664–49938432 | 49725440–49889280 | 58642432–58662912 | 58593280–58605568 |
| hash_deep | 57950208–58064896 | 57704448–58064896 | 67411968–67457024 | 67379200–67411968 |
| cursor | 82493440–82526208 | 82280448–82968576 | 76890112–76906496 | 76808192–76828672 |
| snapshot | 26509312–26607616 | 26181632–26525696 | 42160128–42201088 | 42057728–42061824 |
| callback | 26083328–26279936 | 26083328–26263552 | 42008576–42037248 | 42000384–42074112 |
| nested | 29966336–30261248 | 29884416–30146560 | 41467904–41492480 | 41381888–41488384 |
| argument | 31916032–32030720 | 31768576–33374208 | 43884544–44908544 | 44818432–44838912 |

All 96 complete PHP-memory outputs match checkpoint 43 (8 probes × 3 runs ×
2 binaries × 2 platforms). Peaks reset before each callback section. The new
argument probe covers zero/small/large capacities, formatter callbacks clearing
the source array, typed variadic coercion and Reflection invokeArgs. An initial
variadic probe with numeric holes hit a pre-existing null-argument behavior in
the saved checkpoint 43 binary; that branch now reindexes before spreading.
Formatter/reflection branches retain holes. The finite-limit variadic probe
uses the same correction. Initial failed-probe logs remain archived. RSS
samples and excluded metadata do not establish process-memory bounds.

Saved/tested release SHA-256: macOS `3a282fa391935c98082f4f9bd977e4057e51a749d3394d682a9caff47492f4a1`; Linux `0506d7b78df953adcb80692a67bdec3c1756c71515add3a39210a981f011302c`.

The formatter snapshot is 0.7/0.9% faster in the macOS pairs and 0.3/1.6%
faster in Linux samples. Typed variadic copies are 3.5/4.9% slower on macOS and
4.3/4.6% slower on Linux. Fiber switching is 3.4/2.5% slower on macOS and
4.5/4.7% slower on Linux. Ordinary calls stay within approximately 1.2%.
These results include repeatable regressions; they do not establish general
performance neutrality or attribute all code-generation effects to ownership.

Logs, finite-limit sources, initial failed-probe archives, repeated PHPT details,
matched-path CPU samples and binaries remain under target/safe-kernel/stage44-*.
The isolated Docker container is removed after hash/restoration verification;
Cargo/target cache volumes remain. Legacy Arguments::to_vec/FromIterator and
From<Vec> inputs, Vm call preparation/Call.args, native Context arguments, other
remaining producers, raw-next/global interception, Fiber ownership and the final
narrow ABI audit/compiler enforcement still gate overall completion. This
checkpoint does not remove Counting or certify an unsafe-free kernel.

#### Callback argument checkpoint 45: ownership and validation

Move native Context's private argument snapshot to ArgumentValues and create it
with Arguments::to_values at dispatch. Its buffer remains an ordinary charged
PHP allocation when copied outside pause; the old Vec was allocator-tracked,
not excluded. Context itself lives on the Rust stack and is opaque to the C ABI.
Keep get_arg's PHP copies, cached original argument count, zero-argument frame
reservation, active frame identity, API busy guard and callback teardown order.
This change does not justify Context's raw VM/context pointers as ABI exceptions.

Let positional invocation consume either the existing Vec API or an owned-values
bridge through the same private implementation. Retain the source iterator and
buffer lease through all by-reference warnings/wrapping and release them before
entering the callee, exactly as Vec's consuming iteration does. Keep the old
early-OOM/bailout checks and argument/call destruction order. Reflection function
and method positional snapshots use the owned bridge; named branches still make
and retain their existing copies. Method array projection stays in native order.
The constructor cleanup snapshot likewise becomes owned, remaining alive across
frame-argument destruction, frame removal and promoted-property assignments.

Do not grow Call or Frame layouts in this step. Call.args and Frame.slots still
need a coordinated owned-buffer transfer and parent-layout/accounting proof.
Legacy Vec entry points remain explicit migration debt, rather than retroactively
adopting their buffers. Their eventual migration and Counting/raw-next removal
remain required for completion.

Verify native argument reads and reference updates after callback suspension,
two out-of-order fiber resumes, exception cleanup and payload destruction. Add
focused reference-backed Reflection invocation and builtin-constructor cleanup
cases; compare native-extension snapshots with the previous executable using
the same compiled fixture. Run independent accounting/shadow, optimized native
ABI, workspace/reduced-provider/differential/HTTP checks, relevant PHPT suites,
two same-path CPU pairs per platform and complete callback-memory/finite-limit
comparisons. No default physical allocation is to be relabeled as excluded.

Implemented without changing Call, Frame or the external ABI layouts. Context's
private argument field now retains the snapshot's buffer owner; process/request/
cleanup/INI contexts use an empty owner. The shared private invocation helpers
preserve the legacy Vec API and its early checks while accepting owned values
without conversion or a second copy. Both Reflection method interfaces now use
owned snapshots, including the existing otherwise-unused copy held during named
invocation. Constructor cleanup retains its snapshot through frame retirement
and promoted-property assignment. No pre-existing Vec buffer is reclassified.

Validation passes 281 independent-accounting engine tests per platform, 956
workspace tests (2 ignored), 1108 local differential cases and all 227 warm HTTP
responses per platform. All 28 focused macOS cases match the pinned reference.
Linux's 148-case focus has 147 matches and the unchanged strcmp 32-versus-1
result. All 18 optimized native ABI tests pass on both platforms; Linux runs
them with the shadow observer enabled. Eight relevant compilation logs have
zero warnings, including reduced-provider checks. Finite-limit comparison
against checkpoint 44 covers 90 cases per platform: 73 successful runs and 17
identical fatal exits, comparing complete merged output and exit codes. The
additional 18 cases cover Reflection function/method and native callback
snapshot paths at 128/3073/16385 inputs and two source-first limits.

The new C fixture retains argument handles across a PHP callback that suspends,
then reads them again after two fibers resume out of nesting order. Clearing
the original source objects and collecting cycles does not release their retained
arguments early; reference updates are visible through both handles. Cached
argument counts remain 4 and 3. Exception cleanup prints the catch marker before
the temporary payload destructor. Both saved binaries produce the same complete
75-byte result with the same compiled fixture on each platform. This is an
old/new native-ABI comparison, not a claim that stock PHP loads this custom ABI.

Six PHPT suites cover 8842 cases per binary. All aggregate counts are identical;
only deprecated class-constant value_unknown_at_compile_time_001 and message_004
swap pass/fail verdicts. Three extra runs per binary show the first difference
confined to the randomly chosen a/b suffix on both old and new binaries. No new
deterministic failure was found. All array/SPL/strings/Reflection/mbstring
verdicts are identical.

PHPT results (pass/fail/skip/stale):

| Suite | Cases | Checkpoint 44 | Checkpoint 45 |
|---|---|---|---|
| array | 852 | 827/16/9/0 | 827/16/9/0 |
| spl | 803 | 795/5/2/1 | 795/5/2/1 |
| zend | 5436 | 5270/33/130/3 | 5270/33/130/3 |
| strings | 756 | 692/9/55/0 | 692/9/55/0 |
| reflection | 544 | 533/3/8/0 | 533/3/8/0 |
| mbstring | 451 | 424/17/10/0 | 424/17/10/0 |

Both platforms use two sequential CPU pairs at the same canonical executable
path, best of five ns/iteration. Each cell gives the first and second pair.
macOS atomically replaces the executable; Linux copies into the container
canonical path. Both candidates are restored and hash-verified afterwards.

| Benchmark | macOS 44 | macOS 45 | Linux 44 | Linux 45 |
|---|---|---|---|---|
| empty_loop | 16.29 / 16.15 | 15.75 / 15.73 | 19.36 / 18.33 | 17.14 / 17.13 |
| func_call | 147.39 / 147.86 | 145.26 / 146.03 | 146.83 / 147.43 | 145.59 / 147.23 |
| array_access | 56.37 / 56.28 | 53.74 / 55.51 | 55.47 / 54.71 | 55.34 / 55.57 |
| array_write | 78.55 / 77.02 | 73.67 / 73.85 | 80.23 / 79.40 | 79.39 / 79.42 |
| reference_array_write | 122.10 / 121.64 | 119.46 / 119.60 | 114.62 / 114.92 | 113.71 / 113.85 |
| prop_access | 54.11 / 55.32 | 53.04 / 56.40 | 56.32 / 57.44 | 54.76 / 54.81 |
| prop_write | 72.99 / 72.37 | 71.08 / 72.25 | 75.33 / 76.01 | 75.44 / 76.99 |
| prop_dimension_write | 189.20 / 188.82 | 189.60 / 189.93 | 188.25 / 186.87 | 183.42 / 182.44 |
| dynamic_prop_write | 99.69 / 100.56 | 100.74 / 101.01 | 97.36 / 97.21 | 95.91 / 97.00 |
| gc_cycles | 2883.20 / 2886.60 | 2895.70 / 2896.80 | 2706.66 / 2706.26 | 2709.55 / 2728.95 |
| array_gc_cycles | 1621.20 / 1620.60 | 1593.85 / 1603.50 | 1580.27 / 1586.47 | 1586.66 / 1580.24 |
| fiber_switch | 599.37 / 605.68 | 603.80 / 602.49 | 602.36 / 614.16 | 610.67 / 612.38 |
| string_bitwise | 413.75 / 417.60 | 418.54 / 414.55 | 355.02 / 354.02 | 358.48 / 357.55 |
| integer_string | 88.69 / 88.43 | 87.74 / 86.92 | 76.32 / 76.47 | 76.85 / 77.55 |
| array_hash_access | 52.63 / 54.92 | 55.70 / 52.47 | 52.71 / 54.72 | 56.66 / 54.67 |
| array_hash_cow | 7899.00 / 7932.80 | 7408.80 / 7445.00 | 7846.34 / 7803.56 | 7759.22 / 7676.23 |
| array_hash_create | 315.56 / 312.09 | 306.18 / 308.86 | 299.04 / 298.17 | 301.19 / 301.24 |
| array_bucket_cow | 6275.90 / 6288.20 | 6018.40 / 6035.90 | 5373.34 / 5506.41 | 5502.03 / 5392.77 |
| array_cursor_splice | 49014.90 / 48961.00 | 48916.50 / 49019.60 | 27507.48 / 27919.18 | 28084.45 / 27913.71 |
| array_values_snapshot | 7763.80 / 7772.10 | 7514.00 / 7507.70 | 7514.40 / 7532.73 | 7554.51 / 7552.35 |
| json_snapshot | 6069.60 / 6016.40 | 6015.20 / 5936.50 | 4681.56 / 4700.75 | 4768.68 / 4723.42 |
| array_splice_replacement | 8197.50 / 8123.00 | 8122.50 / 8126.00 | 6959.47 / 7045.27 | 7029.60 / 6979.72 |
| array_local_snapshots | 31616.00 / 31464.00 | 31700.50 / 31734.00 | 27917.37 / 27905.23 | 28059.00 / 27749.95 |
| array_shuffle_snapshot | 2339.00 / 2343.50 | 2298.00 / 2297.50 | 2176.48 / 2126.21 | 2167.54 / 2160.21 |
| bounded_trace_snapshot | 9026.00 / 8825.00 | 8978.00 / 9067.00 | 8621.30 / 8629.55 | 8660.09 / 8632.38 |
| array_nested_map | 22054.00 / 22013.00 | 21875.00 / 21848.00 | 21490.64 / 21575.02 | 21547.81 / 21489.68 |
| array_sort_snapshots | 44935.00 / 44855.00 | 44249.00 / 43932.00 | 41755.26 / 41939.68 | 42346.56 / 42551.73 |
| array_set_snapshots | 344102.00 / 339204.00 | 343294.00 / 342282.00 | 259124.87 / 259573.55 | 260093.56 / 260609.74 |
| array_multisort_snapshots | 17431.00 / 17316.00 | 17066.00 / 17076.00 | 16926.63 / 16908.47 | 17210.89 / 17106.43 |
| argument_snapshot_format | 8140.00 / 8170.50 | 7812.00 / 7928.00 | 6969.81 / 6899.56 | 7002.64 / 7032.54 |
| argument_variadic_copy | 2427.40 / 2435.80 | 2362.40 / 2374.90 | 2125.11 / 2131.79 | 2123.23 / 2133.55 |
| argument_reflection_calls | 10259.00 / 10326.33 | 10112.00 / 10195.67 | 9519.07 / 9461.25 | 9478.54 / 9335.37 |

Peak process RSS ranges across three runs per binary (bytes):

| Probe | macOS 44 | macOS 45 | Linux 44 | Linux 45 |
|---|---|---|---|---|
| array | 42663936–42729472 | 42418176–42713088 | 51412992–51466240 | 51298304–51429376 |
| deep | 49758208–49889280 | 49692672–49840128 | 58576896–58597376 | 58421248–58462208 |
| hash_deep | 57819136–57950208 | 57753600–57982976 | 67375104–67403776 | 67244032–67350528 |
| cursor | 82378752–82575360 | 82116608–82264064 | 76808192–76836864 | 76627968–76697600 |
| snapshot | 26329088–26378240 | 26279936–26460160 | 42041344–42160128 | 41984000–42008576 |
| callback | 26083328–26099712 | 25772032–25952256 | 42037248–42049536 | 41959424–41967616 |
| nested | 29933568–30310400 | 29900800–30048256 | 41385984–41414656 | 41320448–41336832 |
| argument | 31588352–31883264 | 31457280–31784960 | 44822528–44859392 | 44695552–44744704 |
| callback_argument | 32178176–32702464 | 32178176–32276480 | 47624192–47681536 | 47538176–47558656 |

All 108 complete PHP-memory outputs match checkpoint 44 (9 probes × 3 runs ×
2 binaries × 2 platforms); all samples are checked, not only their first run.
The ninth probe runs inside the compiled native fixture with 0/1/17/129/8193
extra arguments. Its callback invokes ReflectionFunction::invoke and both
ReflectionMethod positional interfaces, then clears the source array and
collects cycles. Usage and peak readings are captured before, during and after
these calls, plus result/release deltas. Each section resets its peak. The
existing eight probes retain their previously corrected variadic reindexing.
Excluded metadata and overlapping RSS samples do not establish process-memory
bounds or zero ownership overhead.

Saved/tested release SHA-256: macOS `eeb86b3d9108b94e8102c030676a2e0bc585e2a3967de5e9a86481fa5a6e1735`; Linux `a27e7f0961f25bb2b6dca561bb2569d9ea32353e67fa42bf68b954d3f104ddd7`.

The new combined Reflection invocation benchmark is 1.4/1.3% faster in the macOS
pairs and 0.4/1.3% faster in Linux samples. Ordinary calls are 1.4/1.2% faster on
macOS and 0.8/0.1% faster on Linux. Fiber switching varies from 0.7% slower to
0.5% faster on macOS and 1.4% slower to 0.3% faster on Linux. Linux string bitwise,
integer conversion, hash construction, sorting and multisort include small
repeatable regressions of roughly 1–1.7%; the formatter is 0.5/1.9% slower there.
All samples, including noisy controls, are retained. They do not establish general
performance neutrality, assign causal gains to ownership or demonstrate recovery
of previous checkpoints' regressions.

Logs, native fixture checks, finite-limit sources, repeated PHPT details,
matched-path CPU samples and binaries remain under target/safe-kernel/stage45-*.
The isolated Docker container is removed after restoration/hash verification;
Cargo/target cache volumes remain. The existing raw Context/VM/process pointers
and ABI scope still need their separate lifetime audit. Call.args/Frame.slots,
other callback collections and input/string/object/frame producers, startup
calibration, raw-next/Counting removal, safe Fiber ownership and final narrow
ABI compiler enforcement remain required for overall completion.

#### Call and frame buffer checkpoint 46: plan

Migrate Call.args and Frame.slots together: the simple user-call path transfers
one allocation directly between them. Retain the original 24-byte inline field,
88-byte Call and 304-byte Frame layouts on the current 64-bit targets. Use an
optional boxed OwnedVec descriptor plus an explicit layout reserve; the empty
case allocates no descriptor. Only the descriptor is excluded Rust metadata.
Original Zval buffers remain charged and retain exact capacity, kind and epoch.
Do not pause existing parent vectors or infer ownership from a tracked Vec.

Fresh Frame/include/eval slots use exact-count Undef initialization. Clone makes
a fresh exact-sized payload copy, not a shared buffer; all Zval clones only
retain existing handles. Grow/resize operations account each real allocation.
Call-to-frame transfer preserves pointer/capacity and descriptor ownership;
builtin arguments move the same payload owner into Arguments before projection.
Consuming iteration retains the payload charge until physical release. Keep
include/eval's first Frame allocation and subsequent attached-slot replacement
in their original order. GC, generator/backtrace snapshots and reverse frame
cleanup must keep their established payload/drop semantics.

Magic trampolines must retain the source owner during packed-array construction
and create a fresh two-value argument buffer in the old allocation/evaluation
order. Check that order against an independently observed std vec macro; do not
evaluate an allocating array payload before the original buffer allocation.
Keep the existing public Vec-facing APIs as deliberate legacy boundaries where
still required, rather than retrospectively charging their buffers.

First prove scalar buffer traces against real std Vec for exact initialization,
growth, clone, move, partial iteration, raw/paused/retired requests and payload
cleanup reentry/panic. Assert all three layouts and integrated transfer pointers.
Prototype release performance early: the extra descriptor allocation and lookup
indirection are measured costs, not presumed free. The first unpooled release
prototype measured calls 137.06 to 165.13 ns (+20.5%) and the multi-local transfer
218.20 to 246.70 ns (+13.1%), versus empty loop +3.2%. Retain those measurements.
Test a bounded cache of at most 32 empty descriptors per thread: return a box
only after its original payload values, buffer and lease have been released
(or transferred to the next owner). Cached boxes contain no PHP values, buffer
capacity or live allocation ticket. Frame construction, payload allocation and
payload release still occur for every call. Verify cold/warm/cross-request use,
cache saturation, native cleanup reentry, unwinding and TLS teardown, then
remeasure before accepting this representation.
Then run full differential/HTTP/native ABI/shadow/reduced-provider gates, relevant
PHPT, same-path CPU pairs and complete callback-memory/finite-limit comparisons
on macOS and Linux. Remaining parent/control buffers, other producers, startup
calibration, raw-next/Counting, Fiber and the final ABI audit still gate completion.

The implementation preserves all three layouts and moves the same descriptor
through ordinary call preparation and user-frame installation. Builtins recover
the original OwnedVec before Arguments projects values into stable slots. Clone
allocates a fresh exact-sized copy of the values, and partial/exhausted consuming
iterators retain the original buffer charge until physical release. Include/eval
still allocate the initial frame slots before replacing them with attached slots.
The existing owned packed-array constructor handles magic-call source buffers;
the replacement pair is allocated before its allocating array-header expression.

The first cached-descriptor prototype still measured calls 144.17 to 167.50 ns
(+16.2%). Excluding only first TLS initialization, fallback Box allocation and
cache-vector growth from accounting left calls at 142.60 to 165.92 ns (+16.4%).
These observations did not justify attributing all of the cost to allocation.
Five-second samples of both executables over 100-million-call runs, at the same
canonical path, showed outlined push/reserve/resize wrappers and empty-buffer
Drop calls. Tiny wrapper inlining and an outlined nonempty cleanup helper let
empty cleanup fold away; a dedicated resize_undef restores the old specialized
resize_with closure rather than dispatching a general Zval clone. The subsequent
early pair measured calls 143.98 to 161.45 ns (+12.1%), multi-local transfer
216.00 to 241.50 (+11.8%), empty loop 15.43 to 15.68, array access 53.02 to
54.30 and writes 72.75 to 78.27. Profiles and all prototype binaries/logs remain
archived; samples do not assign a causal percentage to individual changes.

The 292 shadow-enabled engine tests include complete real-std-Vec growth/clone/
resize/drop traces at every allocation/projection, exact Undef initialization,
and vec-macro allocation-before-evaluation observations. Current/retired/excluded
epochs, raw markers, exact pointer/capacity transfer, retained PHP references,
partial iteration, metadata cache saturation/borrow failure and native cleanup
reentry/panic are covered. Thread-local cleanup tests initialize the payload and
cache in both orders, then create a new nonempty buffer after both are destroyed.
The const non-Drop initialization flag remains available and the destroyed-cache
path allocates/frees an independent descriptor. Both accounting lanes agree.

The first native-cleanup comparison differed by 24 bytes after its first payload
drop. Source inspection confirmed object Store.free grows on first release and
reset_store clears its length while retaining capacity; only the first pipeline
paid that unrelated allocation. The test now releases a dummy object under the
setup metadata pause before measurement. It does not exclude payload operations
in production. The initial cold-free-list log remains archived alongside the
successful independent comparison.

Validation completed on the final inline/specialized implementation:

- macOS workspace: 965 passed, 2 ignored; shadow-enabled engine: 292 passed
  on each platform. Reduced-provider all-target checks and formatting passed.
- All 1,111 local differential cases pass. The 31 macOS focused cases match
  pinned PHP exactly, including merged diagnostics and exit status. Linux has
  150 exact reference matches and the one unchanged strcmp baseline discrepancy
  among 151 focused cases. The three new permanent cases cover transferred
  slots, magic-call preparation and include/eval variable attachment.
- Both platforms pass all 236 warm-server HTTP responses and 18 optimized
  native ABI tests (Linux also enables shadow accounting). The compiled native
  argument callback fixture and capture-only local mail checks pass; no mail
  was delivered. All eight compilation logs are warning-free.
- Each platform compares 114 complete finite-limit outputs against checkpoint
  45: 91 successful exits, 22 ordinary memory fatals and one hard-limit exit.
  The original 18 frame probes at 128/3073/16385 locals all succeed; six added
  recursive pressure cases at 16385 locals force five ordinary fatals and one
  hard-limit exit across direct, magic and eval-attached frames at two limits.
- The first additional probe used 131073 locals and overflowed the parser stack
  in both Linux binaries; differing process IDs made that aborted output
  unsuitable for exact comparison. A padding prototype instead exhausted the
  limit inside str_repeat before the target call (and hard-failed during eval).
  Neither prototype proves frame allocation behavior. The final recursive probe
  retains multiple parseable frames to create pressure; its complete output and
  status agree on both platforms. Product code did not change for these probes.
  Failed prototype scripts/logs and the original stopped pipeline remain
  archived; a serial resume completes the corrected probes and remaining gates.

The seven PHPT suites contain 9,136 cases per binary. Only array_rand,
non-rep-float-as-int-extra1 and str_shuffle change verdict, each fail to pass.
Three repetitions per binary show random element/permutation/exponent differences
on both implementations; no deterministic new difference was found. These are
not three compatibility fixes. The language suite is unchanged at 281 passes,
zero failures and 13 skips. Both canonical candidate executables were restored
and hash-verified after performance and memory comparisons.

PHPT results (pass/fail/skip/stale):

| Suite | Cases | Checkpoint 45 | Checkpoint 46 |
|---|---|---|---|
| array | 852 | 826/17/9/0 | 827/16/9/0 |
| spl | 803 | 795/5/2/1 | 795/5/2/1 |
| zend | 5436 | 5271/32/130/3 | 5272/31/130/3 |
| strings | 756 | 692/9/55/0 | 693/8/55/0 |
| reflection | 544 | 533/3/8/0 | 533/3/8/0 |
| mbstring | 451 | 424/17/10/0 | 424/17/10/0 |
| lang | 294 | 281/0/13/0 | 281/0/13/0 |

Both platforms use two sequential CPU pairs at the same canonical executable
path, best of five ns/iteration. Each cell gives the first and second pair.
macOS atomically replaces the executable; Linux copies into the container
canonical path. Both candidates are restored and hash-verified afterwards.

| Benchmark | macOS 45 | macOS 46 | Linux 45 | Linux 46 |
|---|---|---|---|---|
| empty_loop | 16.51 / 16.29 | 17.12 / 17.18 | 17.67 / 17.66 | 17.86 / 18.28 |
| func_call | 148.33 / 147.98 | 166.97 / 169.16 | 152.67 / 151.39 | 168.47 / 169.08 |
| array_access | 54.14 / 54.11 | 56.16 / 55.19 | 57.42 / 57.29 | 58.60 / 59.07 |
| array_write | 75.47 / 75.55 | 78.75 / 79.35 | 81.94 / 80.42 | 84.90 / 86.94 |
| reference_array_write | 123.96 / 123.65 | 124.11 / 122.23 | 119.46 / 118.65 | 119.06 / 118.63 |
| prop_access | 56.77 / 53.59 | 54.97 / 57.01 | 56.82 / 57.21 | 55.45 / 59.42 |
| prop_write | 72.73 / 72.21 | 73.50 / 73.18 | 78.82 / 78.17 | 77.90 / 78.50 |
| prop_dimension_write | 191.05 / 189.65 | 191.11 / 192.23 | 191.09 / 190.54 | 193.06 / 191.38 |
| dynamic_prop_write | 101.63 / 101.81 | 102.40 / 102.65 | 100.53 / 100.20 | 100.55 / 100.63 |
| gc_cycles | 2913.00 / 2928.90 | 2901.65 / 2912.50 | 2851.16 / 2826.88 | 2890.50 / 2864.29 |
| array_gc_cycles | 1636.45 / 1609.40 | 1618.15 / 1615.65 | 1656.59 / 1660.42 | 1722.87 / 1654.80 |
| fiber_switch | 608.60 / 608.37 | 627.48 / 628.43 | 635.56 / 637.14 | 657.27 / 650.54 |
| string_bitwise | 419.68 / 420.25 | 427.73 / 419.44 | 371.87 / 366.19 | 386.37 / 372.76 |
| integer_string | 86.91 / 86.64 | 88.16 / 90.36 | 79.93 / 77.44 | 80.38 / 80.63 |
| array_hash_access | 56.12 / 54.28 | 56.50 / 53.92 | 57.18 / 57.22 | 62.53 / 61.53 |
| array_hash_cow | 7463.50 / 7481.30 | 7874.90 / 7909.50 | 8033.45 / 8043.93 | 7972.55 / 8195.42 |
| array_hash_create | 310.38 / 316.34 | 323.74 / 318.24 | 312.51 / 314.05 | 309.29 / 312.88 |
| array_bucket_cow | 5997.90 / 6092.00 | 6335.50 / 6369.30 | 5821.57 / 5723.17 | 5648.31 / 5681.60 |
| array_cursor_splice | 49204.00 / 49213.40 | 49584.60 / 49589.20 | 29100.63 / 28974.30 | 28624.41 / 28761.89 |
| array_values_snapshot | 7614.30 / 7544.60 | 7918.10 / 7876.30 | 7789.14 / 7854.35 | 7890.01 / 7852.81 |
| json_snapshot | 5965.80 / 5917.50 | 6238.00 / 6148.50 | 4927.95 / 4932.79 | 4912.06 / 4875.69 |
| array_splice_replacement | 8183.50 / 8156.00 | 8344.50 / 8359.00 | 7228.05 / 7350.24 | 7239.98 / 7276.24 |
| array_local_snapshots | 31996.00 / 32310.50 | 32242.50 / 32321.00 | 29151.81 / 29071.98 | 29114.63 / 28993.17 |
| array_shuffle_snapshot | 2329.00 / 2344.50 | 2405.50 / 2411.00 | 2264.47 / 2252.22 | 2265.24 / 2306.08 |
| bounded_trace_snapshot | 8944.00 / 8926.00 | 9320.00 / 9226.00 | 9006.14 / 9011.52 | 8553.85 / 8671.68 |
| array_nested_map | 22040.00 / 22318.00 | 22376.00 / 22236.00 | 22449.19 / 22443.48 | 22108.31 / 22241.27 |
| array_sort_snapshots | 44593.00 / 44729.00 | 45933.00 / 45834.00 | 43940.36 / 44140.67 | 42999.70 / 43510.12 |
| array_set_snapshots | 343478.00 / 346376.00 | 339484.00 / 338966.00 | 273069.66 / 271646.62 | 268328.60 / 268009.68 |
| array_multisort_snapshots | 17315.00 / 17327.00 | 17803.00 / 17714.00 | 17850.24 / 17707.66 | 17458.87 / 17549.95 |
| argument_snapshot_format | 8102.00 / 7804.00 | 8158.00 / 8040.50 | 7291.65 / 7248.01 | 7100.73 / 7219.53 |
| argument_variadic_copy | 2393.30 / 2400.80 | 2593.70 / 2624.40 | 2221.17 / 2231.02 | 2302.71 / 2313.44 |
| argument_reflection_calls | 10110.00 / 10248.67 | 11026.00 / 11026.33 | 9922.51 / 9899.25 | 10207.86 / 10180.33 |
| frame_slot_transfer | 236.60 / 242.10 | 269.40 / 260.50 | 222.99 / 230.45 | 252.39 / 252.33 |

Peak process RSS ranges across three runs per binary (bytes):

| Probe | macOS 45 | macOS 46 | Linux 45 | Linux 46 |
|---|---|---|---|---|
| array | 42483712–43368448 | 42745856–42762240 | 51474432–51482624 | 51703808–51765248 |
| deep | 49561600–49938432 | 49872896–49971200 | 58597376–58617856 | 58675200–58814464 |
| hash_deep | 57819136–57982976 | 57917440–58064896 | 67399680–67424256 | 67604480–67620864 |
| cursor | 82214912–82509824 | 82411520–82542592 | 76828672–76865536 | 77029376–77049856 |
| snapshot | 26411008–26476544 | 26509312–26558464 | 42147840–42164224 | 42319872–42356736 |
| callback | 25968640–26230784 | 26165248–26329088 | 42106880–42110976 | 42639360–42668032 |
| nested | 29753344–30097408 | 30179328–30212096 | 41467904–41480192 | 41934848–42033152 |
| argument | 31817728–31916032 | 31981568–32063488 | 44769280–44851200 | 45314048–45322240 |
| callback_argument | 32243712–32669696 | 32587776–32686080 | 47689728–47702016 | 48230400–48242688 |
| frame | 25247744–25493504 | 25477120–25559040 | 40759296–40767488 | 41013248–41029632 |

All 120 complete PHP-memory outputs match checkpoint 45 (10 probes × 3 runs ×
2 binaries × 2 platforms); all samples are checked, not only their first run.
The ninth probe runs inside the compiled native fixture with 0/1/17/129/8193
extra arguments. Its callback invokes ReflectionFunction::invoke and both
ReflectionMethod positional interfaces, then clears the source array and
collects cycles. Usage and peak readings are captured before, during and after
these calls, plus result/release deltas. Each section resets its peak. The
existing eight probes retain their previously corrected variadic reindexing.
Excluded metadata and overlapping RSS samples do not establish process-memory
bounds or zero ownership overhead.

The tenth probe varies 0/1/3/17/129 local slots in generated functions and
checks both direct calls and include/eval attachment. It records callee/include
usage, peaks, result and final-release deltas after per-section peak reset.

Saved/tested release SHA-256: macOS `d4e074c3c306c4092e9bd7bd04bb6fc54eb49da05c50f3a2a06836137b7b2a88`; Linux `8be9e30151a3224ba9c4de218407470be7ce5dae0b04d3e9978c2b2fb2648cea`.


The full paired measurements confirm a material cost: ordinary calls are
12.6/14.3% slower on macOS and 10.4/11.7% slower on Linux. The new multi-local
transfer benchmark is 13.9/7.6% slower on macOS and 13.2/9.5% slower on Linux.
macOS variadic copies are 8.4/9.3% slower and combined Reflection calls
9.1/7.6% slower; Linux equivalents are 3.7/3.7% and 2.9/2.8% slower. Fiber
switching is 3.1/3.3% slower on macOS and 3.4/2.1% slower on Linux. Linux hash
access also regresses 9.4/7.5%, while several bulk operations improve. Empty
loops vary by +1.1% to +5.5% across the four pairs. Keep all controls and
samples; the ownership change does not establish performance neutrality or
explain every movement. The bounded empty-descriptor cache and specialization
reduce the initial prototype cost, but do not remove it. Physical RSS generally
increases, particularly Linux callback/argument probes; excluded ownership
metadata remains real process memory.

The implementation and permanent cases are complete for this checkpoint. Logs,
prototypes, repeated comparisons, native fixtures and binaries remain under
`target/safe-kernel/stage46-*`. The isolated test container is removed after
hash verification, retaining only the Cargo/target cache volumes. This is still
preparation for global allocator removal: parent control containers, other
input/string/object/frame producers, startup calibration, raw-next/Counting,
owned Fiber state and the final narrow C/OS ABI audit/compiler enforcement
remain required. No first-party unsafe is hidden in a dependency by this change.

#### Parked generator frame checkpoint 47: plan

Move parked generator frames and the recursive synthetic prev field from
Box<Frame> to a pointer-sized safe owner, preserving Frame 304, Call 88 and
GeneratorData 144 bytes (alignment 8 on the current 64-bit targets). The baseline
layout was evaluated from checkpoint 46 crate metadata with rustc LLVM emission;
standalone linkage is unnecessary and does not inherit Cargo's LTO setup.
The owner holds a box containing an optional Frame followed by FixedHeader<304>.
Only the fixed ticket is additional Rust metadata; the old 304-byte box request
remains charged. Do not pause a frame's children or infer ownership after boxing.

A fresh constructor receives the already assembled Frame before allocating its
box, as Box::new does. For Clone, preallocate the empty header and close its
physical-allocation marker before cloning the Frame into it: std Box allocates
its destination before cloning the payload. This is required by gen_close,
which clones the parked box, drops that clone before pending destructors, then
takes and drops the original. Recursive prev clones need the same ordering.
A private clone callback allows tests to observe the exact entry point against
an independent transparent Frame clone probe inside a real std Box.

Normal field drop releases the frame payload before its header ticket. The
initial consuming into_frame prototype destructured and freed the box before
returning its payload. Independent std Box traces disproved that lifetime:
moving *boxed_frame retains the original box allocation until its variable's
scope ends, including VM-stack growth and callbacks after the payload moves.
The prototype's earlier release changed the complete accounting trace and was
rejected. A take_frame operation instead moves the optional Frame out and keeps
the empty box/ticket in the original variable until its original scope ends.
The optional payload is private construction/transfer state; dereferencing an
emptied owner is an internal error. No raw pointers or uninitialized data are
needed. Clone panic drops the empty destination header after any partially built
payload has unwound. Retain generator take/put-back,
lift/unlift, yield/from, forced-close, GC, reflection and Fiber semantics.

First prove layout, pointer/slot ownership, normal/panic clone allocation order,
payload-drop callbacks, raw/paused/retired epochs and consuming unbox against
real std Box, comparing both accounting lanes and complete traces. Add focused
PHP generator lifecycle and resume benchmark cases, and prototype performance
early against saved checkpoint 46 at the same path. Then run the established
macOS/Linux differential, shadow, HTTP/native/reduced-provider, PHPT, finite
limit, full CPU and complete memory gates. Parent frame/call vectors and Fiber
ownership are separate subsequent work; this plan does not claim them migrated.

The first implementation now uses OwnedFrame in GeneratorData.frame and Frame.prev.
All five fresh boxing paths retain their original expression order; the forced
close take/put-back path retains the same owner. Both stack transfers take the
payload while retaining the emptied owner in its original lexical scope.
gen_close still clones/drops its temporary before pending destructors and then
takes/drops the original. Header field order drops payload before the fixed
ticket. Each owner is one pointer; all parent layouts match the captured baseline.
The physical box is 312 bytes; only the original 304-byte request is projected
into PHP accounting. This is not a claim of identical physical allocation size.

Six new tests bring the shadow engine suite to 298 passes. A transparent Frame
clone probe in a real std Box records entry after destination allocation, before
child cloning, then records child copy, successful/panicking return, temporary
release, payload transfer and final release. Complete AccountingState and raw
marker traces agree at every observation and across both independent pipelines.
The rejected early-unbox prototype differs at the observation immediately after
transfer; its source/log remain archived. Cleanup tests compare ordinary and
transferred boxes through native payload reentry, nested parked frames and panic,
with both raw kinds. Recursive prev clones have independent slot pointers and
header tickets. Retired/excluded headers cannot debit a later request, while
cloning creates a fresh current-request owner.

The new permanent PHP case covers current/send/return, ReflectionGenerator,
yield-from delegation, forced close, injected exception and Fiber suspension.
Its checkpoint-46, release-candidate and pinned-reference merged output agree
at 244 bytes, exit 0 on both tested platforms. A new
resume benchmark and an eleventh memory probe cover repeated creation/parking/
resume and 0/1/3/17/129 locals with Reflection snapshots. Eighteen finite-limit
cases retain, delegate or promptly close generators with 128/3073/16385 locals.
The following completed gates and paired measurements cover this implementation;
overall kernel unsafe removal still requires the remaining producer and lifetime work.

Validation completed for checkpoint 47:

- macOS workspace: 968 passed, 2 ignored; shadow engine: 298 passed on both
  platforms. Reduced-provider all-target checks and final formatting pass.
- All 1,112 local differential cases pass. The 32 macOS focused cases match
  pinned PHP exactly. Linux has 151 exact reference matches and the unchanged
  strcmp baseline discrepancy among 152 focused cases.
- Both platforms pass 239 cross-request HTTP responses and all 18 optimized
  native ABI tests; Linux also enables shadow accounting. Compiled native
  argument/Reflection callback fixtures pass on both platforms. macOS frame and
  generator memory smoke comparisons and capture-only mail checks pass. No mail
  was delivered.
- Each platform compares 132 finite-limit cases with complete output and status
  equal to checkpoint 46: 103 successful exits, 28 ordinary memory fatals and
  one hard-limit exit. The 18 new generator cases contribute 12 successes and
  six ordinary fatals, including retained, delegated and promptly closed frames.
- All eight compilation logs are warning-free. The first default-feature
  workspace run passed its tests but stopped the pipeline on an unused ZStr
  import used only by shadow tests. Moving that import inside the shadow module
  changes no production code; both 298 shadow tests and the complete workspace
  gates were rerun. The initial warning log and stopped pipeline remain archived.

Only three PHPT verdicts change: array_rand fails then passes, while
attributes/deprecated/message_004 and non-rep-float-as-int-extra1 pass then fail.
Three repetitions per binary show the same random element, a/b message and
exponent differences on both implementations; no new deterministic difference
was found. These are not compatibility gains or losses. All seven suites use
the same harness and 9,136 cases per binary. Language results remain unchanged.

The measured macOS release uses the same workspace build command as checkpoint
46. A package-only build is retained separately and was not substituted for the
matched comparison. Each canonical candidate is restored and hash-verified after
the sequential CPU/memory runs; this pipeline runs no suite or build concurrently
with those measurements.

PHPT results (pass/fail/skip/stale):

| Suite | Cases | Checkpoint 46 | Checkpoint 47 |
|---|---|---|---|
| array | 852 | 826/17/9/0 | 827/16/9/0 |
| spl | 803 | 795/5/2/1 | 795/5/2/1 |
| zend | 5436 | 5270/33/130/3 | 5268/35/130/3 |
| strings | 756 | 692/9/55/0 | 692/9/55/0 |
| reflection | 544 | 533/3/8/0 | 533/3/8/0 |
| mbstring | 451 | 424/17/10/0 | 424/17/10/0 |
| lang | 294 | 281/0/13/0 | 281/0/13/0 |

Both platforms use two sequential CPU pairs at the same canonical executable
path, best of five ns/iteration. Each cell gives the first and second pair.
macOS atomically replaces the executable; Linux copies into the container
canonical path. Both candidates are restored and hash-verified afterwards.

| Benchmark | macOS 46 | macOS 47 | Linux 46 | Linux 47 |
|---|---|---|---|---|
| empty_loop | 16.61 / 16.58 | 16.47 / 16.56 | 19.90 / 18.43 | 17.39 / 17.90 |
| func_call | 171.30 / 170.32 | 168.36 / 169.58 | 165.16 / 165.31 | 166.22 / 164.68 |
| array_access | 55.89 / 57.12 | 58.16 / 55.97 | 58.95 / 58.79 | 58.15 / 57.34 |
| array_write | 81.34 / 81.59 | 79.83 / 79.03 | 85.00 / 82.99 | 82.95 / 81.46 |
| reference_array_write | 124.49 / 126.14 | 123.29 / 123.01 | 116.57 / 115.75 | 116.14 / 117.10 |
| prop_access | 58.21 / 58.01 | 57.17 / 56.03 | 57.23 / 57.67 | 58.04 / 57.57 |
| prop_write | 74.88 / 74.91 | 73.97 / 72.93 | 76.90 / 75.03 | 77.46 / 77.67 |
| prop_dimension_write | 195.68 / 196.93 | 196.73 / 193.86 | 190.49 / 187.03 | 188.38 / 187.44 |
| dynamic_prop_write | 103.73 / 105.07 | 104.10 / 103.03 | 98.77 / 96.81 | 97.84 / 98.43 |
| gc_cycles | 2952.35 / 2974.80 | 2971.20 / 2991.75 | 2796.89 / 2754.01 | 2791.83 / 2791.90 |
| array_gc_cycles | 1649.10 / 1662.30 | 1646.75 / 1656.55 | 1607.13 / 1587.82 | 1620.14 / 1626.97 |
| fiber_switch | 635.06 / 642.41 | 629.13 / 633.30 | 634.10 / 621.87 | 638.78 / 636.19 |
| string_bitwise | 430.13 / 427.67 | 415.30 / 422.97 | 364.91 / 359.43 | 363.93 / 363.49 |
| integer_string | 87.26 / 90.00 | 89.14 / 89.90 | 79.03 / 77.60 | 77.74 / 77.89 |
| array_hash_access | 55.13 / 55.79 | 56.31 / 55.04 | 62.25 / 56.09 | 57.43 / 54.75 |
| array_hash_cow | 8081.60 / 8033.70 | 7699.10 / 7768.90 | 7925.84 / 7809.72 | 7884.60 / 7836.94 |
| array_hash_create | 328.84 / 322.62 | 321.72 / 321.58 | 308.60 / 308.60 | 305.65 / 305.51 |
| array_bucket_cow | 6507.60 / 6480.50 | 6232.40 / 6240.00 | 5535.31 / 5569.17 | 5573.50 / 5677.15 |
| array_cursor_splice | 50912.90 / 50453.10 | 50292.90 / 50217.60 | 28035.88 / 27599.12 | 28744.33 / 28185.30 |
| array_values_snapshot | 8090.90 / 8058.20 | 7759.50 / 7670.90 | 7687.48 / 7584.69 | 7689.36 / 7673.23 |
| json_snapshot | 6402.60 / 6336.70 | 6143.30 / 6085.30 | 4852.26 / 4668.18 | 4846.03 / 4862.77 |
| array_splice_replacement | 8574.00 / 8569.50 | 8387.00 / 8326.00 | 7144.85 / 6953.60 | 7088.04 / 7132.33 |
| array_local_snapshots | 32962.50 / 33127.50 | 32630.00 / 32145.00 | 28438.01 / 28034.61 | 28270.51 / 28353.11 |
| array_shuffle_snapshot | 2458.00 / 2425.00 | 2399.00 / 2401.00 | 2271.11 / 2234.99 | 2243.22 / 2247.34 |
| bounded_trace_snapshot | 9472.00 / 9358.00 | 9306.00 / 9539.00 | 8546.32 / 8358.45 | 8472.57 / 8497.03 |
| array_nested_map | 22889.00 / 22810.00 | 22428.00 / 22347.00 | 21988.36 / 21644.61 | 22065.28 / 22037.53 |
| array_sort_snapshots | 46591.00 / 46123.00 | 45815.00 / 45200.00 | 42709.94 / 42082.90 | 42701.65 / 42730.44 |
| array_set_snapshots | 349334.00 / 349578.00 | 348512.00 / 348348.00 | 263347.83 / 259403.61 | 263194.42 / 264644.49 |
| array_multisort_snapshots | 18219.00 / 18131.00 | 17703.00 / 17667.00 | 17210.02 / 16938.02 | 17288.43 / 17371.47 |
| argument_snapshot_format | 8221.50 / 8239.00 | 8206.00 / 8196.50 | 7066.08 / 6952.50 | 7063.08 / 7071.31 |
| argument_variadic_copy | 2665.80 / 2684.70 | 2577.90 / 2580.30 | 2256.43 / 2237.94 | 2282.54 / 2284.29 |
| argument_reflection_calls | 11072.00 / 11226.67 | 11133.33 / 10985.67 | 10041.01 / 9836.27 | 10117.46 / 10116.77 |
| frame_slot_transfer | 267.80 / 269.70 | 264.10 / 265.00 | 248.93 / 243.64 | 248.57 / 251.57 |
| generator_frame_transfer | 1361.40 / 1381.80 | 1362.20 / 1357.90 | 1271.55 / 1268.62 | 1279.05 / 1269.59 |

Peak process RSS ranges across three runs per binary (bytes):

| Probe | macOS 46 | macOS 47 | Linux 46 | Linux 47 |
|---|---|---|---|---|
| array | 42729472–42811392 | 42778624–42876928 | 51736576–51748864 | 51662848–51687424 |
| deep | 49840128–49905664 | 49889280–49971200 | 58781696–58822656 | 58810368–58822656 |
| hash_deep | 57917440–58064896 | 57950208–58081280 | 67604480–67620864 | 67596288–67698688 |
| cursor | 82395136–82493440 | 82493440–82591744 | 77029376–77033472 | 76972032–76984320 |
| snapshot | 26476544–26509312 | 26427392–26460160 | 42319872–42356736 | 42143744–42168320 |
| callback | 26148864–26198016 | 26165248–26279936 | 42639360–42659840 | 42586112–42594304 |
| nested | 30097408–30113792 | 30162944–30359552 | 41938944–41988096 | 41816064–41902080 |
| argument | 31866880–32047104 | 31817728–31997952 | 44314624–45346816 | 45244416–45252608 |
| callback_argument | 32620544–32669696 | 32587776–32718848 | 48132096–48250880 | 48046080–48111616 |
| frame | 25559040–25608192 | 25608192–25690112 | 41013248–41062400 | 41025536–41066496 |
| generator | 25968640–26017792 | 25886720–26099712 | 41766912–41787392 | 41791488–41840640 |

All 132 complete PHP-memory outputs match checkpoint 46 (11 probes × 3 runs ×
2 binaries × 2 platforms); all samples are checked, not only their first run.
The ninth probe runs inside the compiled native fixture with 0/1/17/129/8193
extra arguments. Its callback invokes ReflectionFunction::invoke and both
ReflectionMethod positional interfaces, then clears the source array and
collects cycles. Usage and peak readings are captured before, during and after
these calls, plus result/release deltas. Each section resets its peak. The
existing eight probes retain their previously corrected variadic reindexing.
Excluded metadata and overlapping RSS samples do not establish process-memory
bounds or zero ownership overhead.

The tenth probe varies 0/1/3/17/129 local slots in generated functions and
checks both direct calls and include/eval attachment. It records callee/include
usage, peaks, result and final-release deltas after per-section peak reset.

The eleventh probe follows creation, resume/send, Reflection trace, completion
and release of generators with 0/1/3/17/129 locals, retaining all usage and peak
samples.

Saved/tested release SHA-256: macOS `357dd4c3e1f4c47be825ea05b770bf8b5073cd554af143fada05e87a67fea1b9`; Linux `a348da9b3518955b4f3882e1d3769147b4e8fdea6415e99adc72a4bb0de8dca5`.


The new generator transfer benchmark changes by +0.1/-1.7% on macOS and
+0.6/+0.1% on Linux. Ordinary calls are 1.7/0.4% faster on macOS and vary
+0.6/-0.4% on Linux. Fiber switching is 0.9/1.4% faster on macOS and 0.7/2.3%
slower on Linux; Linux cursor splice is 2.5/2.1% slower. Linux's empty-loop
control moves from 19.90 to 17.39 ns in the first pair and 18.43 to 17.90 in
the second, indicating substantial sample variation. Retain all controls,
including the second-pair JSON and frame-slot slowdowns and mixed RSS ranges.
These measurements neither attribute improvements to ownership nor establish
general neutrality or recovery of checkpoint 46's material call-path cost.
The extra eight bytes per box are real Rust metadata even where malloc size
classes or process RSS ranges overlap.

Logs, old/new binaries, failed early-unbox source/trace, repeated PHPT details,
all CPU/RSS samples and finite-limit captures remain under
`target/safe-kernel/stage47-*`. The isolated Docker container is removed after
restoration/hash checks; Cargo and target cache volumes remain. This checkpoint
owns parked/synthetic frame boxes, not the remaining Vm.frames/Frame.calls/Fiber
vectors. Other legacy input/string/object/callback producers, startup calibration,
explicit raw-marker consumption and Counting removal, owned Fiber VM/yielder
state, and the final narrow C/OS ABI audit/compiler enforcement still gate the
full goal. Production raw-marker inspection confirms two existing ByteBuffer
producers and one legacy stream_get_contents Vec producer; explicit owners
currently record raw kind while the global allocator still consumes the marker.
Remaining legacy call snapshots also need their own source/retention proofs.

#### Raw stream-copy buffer checkpoint 48: plan

Migrate stream_get_contents' fresh raw output Vec to the existing ByteBuffer.
The stream reader still supplies its existing input chunks; this step owns the
output allocation from its first allocation, rather than adopting a completed
Vec. Add ByteBuffer::reserve with the same amortized Vec::reserve operation,
using its existing allocation guard. Keep the initial demand_raw, raw_next,
capacity calculation, per-read bound, short/failed-read handling, demand check
and unconditional reserve(8192) in their current order. Transfer the same pointer,
capacity, raw kind and epoch into ZStr::from_buffer, including empty output with
spare capacity. No parent heap field changes size: the larger local owner lives
on the Rust stack. C/OS calls and dependencies remain unchanged.

Primary PHP source locates copy-to-memory at main/streams/streams.c1608-1708 and
its public entry in ext/standard/streamsfuncs.c432-478. Upstream returns a static
empty string for zero length, uses a different short-path allocation threshold,
may truncate successful copies and has different EOF/read sequencing. Current
php-rs already differs in these details. Preserve those established decisions
in this ownership-only step and record old/new comparisons separately from
pinned-reference functional comparisons; do not claim identical internal Zend
allocation behavior or introduce unrelated copy-algorithm changes.

Prove complete accounting/raw-marker/capacity traces against an independent std
Vec loop: exact initial allocation, allocating input chunks, extend, amortized
reserve, empty/partial results, string ownership transfer, shared copy and final
release. Include retired/paused growth and no-op reserve behavior. Existing
ByteBuffer tests continue to cover pointer transfer and rejected capacity.
Add one focused binary/length-boundary/user-wrapper reentry case, one stream-copy
CPU benchmark and a twelfth memory probe recording real user stat/read callback
usage/peaks and nested copies. Test finite limits with known/unknown-size streams
at short and growth boundaries. Check the saved checkpoint-47 binary and pinned
PHP before candidate comparisons. Then run the established macOS/Linux gates,
adding the standard streams PHPT directory, full CPU pairs and every memory
sample. Remaining normal legacy producers, control vectors and explicit marker
consumption/global allocator removal are separate required work.

The implementation changes only the fresh output constructor and its string
handoff, plus the existing ByteBuffer allocation guard's amortized reserve API.
The 299 shadow engine tests pass. The new independent std-Vec trace compares
complete AccountingState, capacity and raw-marker readings at every initial,
read-input, copy, reserve, transfer, shared-copy and release observation. It spans
0/25/8192/16385/32768 initial capacities, raw/ordinary kinds, empty/nonempty
results and current/excluded construction. A unique string unwrap retains the
same pointer and capacity; shared extraction gets a fresh exact-length copy.
Existing tests additionally exercise retired-buffer reserve growth and no-op
reserve. All observed and explicit lanes agree throughout each paired trace.

The new focused case covers binary data, 0/1/8191/8192/32742/32743/unbounded
lengths, unknown-size short user reads and nested stream copies during a read
callback. Saved checkpoint 47 and pinned PHP agree at 531 bytes, exit 0. The
45-section stream memory smoke comparison records stat/read callbacks, nested
copies, final result, COW and release at five sizes and three length bounds;
all 4779 bytes agree with the release candidate. Eighteen finite-limit cases
cover known/unknown-size and failed reads at 128/32743/1048577 bytes, with two
limits. Their complete output/status results match checkpoint 47 on both platforms.

The shared php-src checkout currently names commit 19fcd2e80f2; both inspected
copy implementation files have identical Git blobs at pinned 50207d1f5ad and
that checkout. Its streams corpus has 170 tests, including two added tests and
one modified test since the pinned commit. The pinned reference executable
remains authoritative; the existing harness compares both binaries to it and
keeps stale verdicts distinct. No shared source checkout was modified here.

The first same-path performance pair passes the early guard: bounded stream
copy is 4480 to 4340 ns/iteration, ordinary calls 167.94 to 165.77, multi-local
transfer 258.20 to 268.20 and Fiber switching 629.34 to 636.88. The completed repeated
pairs below supersede this early sample; it establishes neither general
performance neutrality nor a causal improvement.

Validation completed for checkpoint 48:

- macOS workspace: 968 passed, 2 ignored; shadow engine: 299 passed on each
  platform. Reduced-provider all-target checks and final formatting pass.
- All 1,113 local differential cases pass. All 40 macOS focused cases match
  pinned PHP; Linux has 159 exact reference matches and one unchanged strcmp
  baseline discrepancy among 160 focused cases. The new stream case also has
  an explicit Linux old/candidate/reference comparison: 531 bytes, exit 0.
- Both platforms pass 242 cross-request HTTP responses and 18 optimized native
  ABI tests; Linux enables shadow accounting. Compiled native callback fixtures
  pass. macOS stream/frame/generator memory smoke comparisons and capture-only
  mail checks pass; no mail was delivered. Eight compilation logs are warning-free.
- All 150 finite-limit cases per platform match complete checkpoint-47 output
  and exit status: 110 successes, 39 ordinary memory fatals and one hard-limit
  exit. The 18 new stream cases contribute seven successes and 11 ordinary
  fatals, covering known/unknown-size and failed reads.
- All 144 complete PHP-memory outputs agree: 12 probes, three runs per binary,
  two binaries and two platforms. Every sample is checked. Both canonical
  candidate hashes are verified after the full runs and the extra profiling.

The eight PHPT suites contain 9,306 cases per binary. Only four verdicts change:
array_rand and three deprecated attribute/constant tests using random_int switch
from pass to fail. Three repeats per binary show random array elements or a/b
suffixes on both implementations. No new deterministic difference was found.
The 170 streams cases retain exactly the same per-case verdicts: 149 passes,
eight failures, 11 skips and two stale results. Existing failures and timeouts
remain failures; unchanged verdicts are not 170 passing tests. The language suite
remains 281/0/13/0. All comparisons use the same harness and reference binary.

PHPT results (pass/fail/skip/stale):

| Suite | Cases | Checkpoint 47 | Checkpoint 48 |
|---|---|---|---|
| array | 852 | 827/16/9/0 | 826/17/9/0 |
| spl | 803 | 795/5/2/1 | 795/5/2/1 |
| zend | 5436 | 5271/32/130/3 | 5268/35/130/3 |
| strings | 756 | 692/9/55/0 | 692/9/55/0 |
| reflection | 544 | 533/3/8/0 | 533/3/8/0 |
| mbstring | 451 | 424/17/10/0 | 424/17/10/0 |
| lang | 294 | 281/0/13/0 | 281/0/13/0 |
| streams | 170 | 149/8/11/2 | 149/8/11/2 |

Both platforms use two sequential CPU pairs at the same canonical executable
path, best of five ns/iteration. Each cell gives the first and second pair.
macOS atomically replaces the executable; Linux copies into the container
canonical path. Both candidates are restored and hash-verified afterwards.

| Benchmark | macOS 47 | macOS 48 | Linux 47 | Linux 48 |
|---|---|---|---|---|
| empty_loop | 17.31 / 17.51 | 16.85 / 16.48 | 17.44 / 18.71 | 18.53 / 18.09 |
| func_call | 170.27 / 169.25 | 169.04 / 169.60 | 167.45 / 167.82 | 172.11 / 174.19 |
| array_access | 57.24 / 57.10 | 56.96 / 57.08 | 57.07 / 59.10 | 57.83 / 58.67 |
| array_write | 78.93 / 80.00 | 79.98 / 79.25 | 82.15 / 82.94 | 84.83 / 84.07 |
| reference_array_write | 124.41 / 123.95 | 125.56 / 124.54 | 116.22 / 117.52 | 115.78 / 116.73 |
| prop_access | 55.56 / 56.92 | 58.57 / 58.62 | 57.17 / 55.65 | 58.40 / 57.90 |
| prop_write | 73.72 / 73.51 | 74.51 / 74.47 | 77.43 / 77.47 | 77.77 / 77.33 |
| prop_dimension_write | 194.73 / 194.85 | 196.15 / 194.81 | 189.48 / 187.56 | 189.60 / 188.19 |
| dynamic_prop_write | 104.16 / 104.14 | 103.82 / 103.59 | 98.49 / 98.78 | 97.90 / 98.88 |
| gc_cycles | 3000.35 / 3026.45 | 3011.30 / 2978.80 | 2791.15 / 2802.84 | 2805.37 / 2811.03 |
| array_gc_cycles | 1655.85 / 1650.20 | 1652.80 / 1653.30 | 1605.20 / 1642.52 | 1632.81 / 1635.03 |
| fiber_switch | 637.65 / 640.93 | 635.04 / 636.82 | 639.66 / 636.92 | 660.63 / 655.42 |
| string_bitwise | 438.10 / 422.70 | 423.95 / 430.90 | 365.76 / 361.32 | 368.34 / 365.96 |
| integer_string | 91.81 / 91.09 | 92.01 / 91.23 | 78.14 / 78.62 | 78.04 / 78.21 |
| array_hash_access | 57.65 / 57.50 | 56.63 / 56.64 | 56.00 / 57.02 | 58.64 / 58.28 |
| array_hash_cow | 7797.10 / 7842.60 | 8868.10 / 8819.60 | 7928.07 / 7891.20 | 7832.04 / 7850.20 |
| array_hash_create | 324.49 / 324.42 | 322.56 / 325.12 | 309.97 / 310.10 | 314.54 / 303.04 |
| array_bucket_cow | 6194.80 / 6245.30 | 6265.40 / 6227.60 | 5594.06 / 5592.91 | 5557.91 / 5666.60 |
| array_cursor_splice | 50580.70 / 50688.10 | 50476.00 / 50586.50 | 28212.41 / 28131.90 | 28336.54 / 28240.36 |
| array_values_snapshot | 7748.40 / 7764.60 | 7723.70 / 7731.80 | 7709.50 / 7716.55 | 7756.65 / 7691.07 |
| json_snapshot | 6315.20 / 6189.60 | 6263.30 / 6349.70 | 4921.01 / 4814.33 | 4959.24 / 4908.12 |
| array_splice_replacement | 8383.00 / 8354.00 | 8458.50 / 8416.50 | 7127.50 / 7165.85 | 7285.81 / 7247.87 |
| array_local_snapshots | 32681.50 / 32509.50 | 32718.00 / 33166.50 | 28436.37 / 28130.12 | 28661.90 / 28703.33 |
| array_shuffle_snapshot | 2353.50 / 2440.50 | 2420.00 / 2447.50 | 2239.31 / 2247.40 | 2250.67 / 2269.35 |
| bounded_trace_snapshot | 9391.00 / 9334.00 | 9365.00 / 9324.00 | 8551.08 / 8513.37 | 8654.92 / 8705.79 |
| array_nested_map | 22515.00 / 22410.00 | 22401.00 / 22657.00 | 22139.21 / 22204.58 | 21582.46 / 22013.87 |
| array_sort_snapshots | 45873.00 / 45623.00 | 45538.00 / 45231.00 | 43066.67 / 43414.87 | 42677.33 / 42690.96 |
| array_set_snapshots | 356160.00 / 352362.00 | 354150.00 / 352472.00 | 263277.58 / 264729.99 | 266139.24 / 260229.83 |
| array_multisort_snapshots | 17841.00 / 17616.00 | 17778.00 / 17709.00 | 17374.58 / 17107.92 | 17540.33 / 17471.88 |
| argument_snapshot_format | 8483.00 / 8365.50 | 8232.50 / 8379.50 | 7053.58 / 7107.00 | 7093.29 / 7020.50 |
| argument_variadic_copy | 2615.80 / 2630.90 | 2631.50 / 2611.40 | 2291.40 / 2293.82 | 2317.67 / 2313.15 |
| argument_reflection_calls | 11131.67 / 11129.33 | 11133.67 / 11072.67 | 10250.21 / 10224.07 | 10173.58 / 10266.99 |
| frame_slot_transfer | 264.70 / 259.50 | 263.00 / 256.90 | 245.47 / 247.03 | 259.89 / 261.82 |
| generator_frame_transfer | 1362.70 / 1378.20 | 1379.00 / 1364.20 | 1248.88 / 1278.82 | 1315.42 / 1325.62 |
| stream_get_contents_copy | 4230.00 / 4340.00 | 4490.00 / 4380.00 | 2999.58 / 3071.25 | 3089.58 / 3114.58 |

Peak process RSS ranges across three runs per binary (bytes):

| Probe | macOS 47 | macOS 48 | Linux 47 | Linux 48 |
|---|---|---|---|---|
| array | 42713088–42975232 | 42778624–43466752 | 51687424–51695616 | 51486720–51494912 |
| deep | 49840128–50003968 | 49250304–50184192 | 58814464–58814464 | 58605568–58658816 |
| hash_deep | 57933824–58064896 | 57262080–58081280 | 67608576–67649536 | 67399680–67416064 |
| cursor | 82542592–83279872 | 82558976–82968576 | 76931072–76980224 | 76898304–76914688 |
| snapshot | 26476544–27033600 | 26492928–26624000 | 42143744–42164224 | 42086400–42102784 |
| callback | 26165248–26378240 | 26198016–26296320 | 42573824–42586112 | 42377216–42377216 |
| nested | 30195712–30277632 | 30031872–30277632 | 41799680–41820160 | 41664512–41684992 |
| argument | 31948800–33325056 | 31916032–33603584 | 45236224–45256704 | 43970560–44990464 |
| callback_argument | 32620544–33898496 | 32555008–33128448 | 48091136–48111616 | 47890432–47915008 |
| frame | 25739264–25853952 | 25575424–25755648 | 41029632–41050112 | 40886272–40890368 |
| generator | 25903104–26165248 | 25985024–26198016 | 41848832–41869312 | 41512960–41525248 |
| stream | 26263552–26312704 | 26247168–26345472 | 41689088–41754624 | 41738240–41742336 |

All 144 complete PHP-memory outputs match checkpoint 47 (12 probes × 3 runs ×
2 binaries × 2 platforms); all samples are checked, not only their first run.
The ninth probe runs inside the compiled native fixture with 0/1/17/129/8193
extra arguments. Its callback invokes ReflectionFunction::invoke and both
ReflectionMethod positional interfaces, then clears the source array and
collects cycles. Usage and peak readings are captured before, during and after
these calls, plus result/release deltas. Each section resets its peak. The
existing eight probes retain their previously corrected variadic reindexing.
Excluded metadata and overlapping RSS samples do not establish process-memory
bounds or zero ownership overhead.

The tenth probe varies 0/1/3/17/129 local slots in generated functions and
checks both direct calls and include/eval attachment. It records callee/include
usage, peaks, result and final-release deltas after per-section peak reset.

The eleventh probe follows creation, resume/send, Reflection trace, completion
and release of generators with 0/1/3/17/129 locals, retaining all usage and peak
samples.

The twelfth probe covers 45 known/unknown/failed user-stream copies at five input
sizes and three length bounds, captures stat/read/nested-copy callbacks, then
COW and final release.

Saved/tested release SHA-256: macOS `6271b8a03fe8e04d552b10e5efc923444abf7bf63bc6dc64f09750221c86cbdc`; Linux `61f386dd4ac4a14e9acc8706d2301b30830601cc983d6e74630f5b3dcbc77e6c`.


The full stream-copy pairs are 6.2/0.9% slower on macOS and 3.0/1.4% slower on
Linux. Linux ordinary calls regress 2.8/3.8%, Fiber switching 3.3/2.9%, frame-slot
transfer 5.9/6.0% and generator transfer 5.3/3.7%; several unrelated controls move
in opposite directions. These are retained costs and observations, not evidence
of general performance neutrality or recovery of earlier checkpoints' costs.

A material macOS hash-COW regression appears in both full pairs: 7797.1 to
8868.1 ns (+13.7%) and 7842.6 to 8819.6 (+12.5%). This benchmark does not call
stream_get_contents. Two additional same-path pairs confirm 7581.2 to 8470.2
(+11.7%) and 7478.3 to 8391.4 (+12.2%), with near-stable ordinary-call controls.
The stream-copy results in those repeats move the other way (3950 to 3890 and
4270 to 3960); all samples remain archived rather than replacing the full pairs.

Five-second profiles over two-million-iteration hash-COW loops show more samples
in ArrayBody drop glue; profiled whole-loop means are 7911.767 and 8705.083 ns.
The retained per-symbol disassembly has the same 165 instructions, registers,
field offsets and call symbols after normalizing absolute link addresses. This
narrows the observation but does not establish a cause. The macOS hash-COW
regression remains an unresolved performance limitation of this release;
no unrelated array/unsafe workaround was introduced to conceal it. Both candidate
binaries are restored and independently hash-checked after profiling.

All gate logs, source/reference captures, full CPU/RSS data, targeted repeats,
profiles and per-symbol disassembly remain under `target/safe-kernel/stage48-*`.
The isolated Docker container is removed after hash/manual checks, retaining the
Cargo/target cache volumes. All three production raw-next sites now feed explicit
ByteBuffer owners, but BufferAllocation still only records the raw kind while
Counting consumes the marker. Explicit consumption, other normal legacy
producers, parent frame/call/Fiber vectors, startup calibration, global allocator
removal, owned Fiber VM/yielder state, and the final narrow C/OS ABI audit and
compiler enforcement remain required for the overall goal.

#### Checkpoint 48: integration with bundle/index/runtime master

The checkpoint was rebased onto master `d5f3e2b7`, including symbol indexes,
single-file bundles, sandbox checks, and the minimal runtime. The historical
checkpoint-48 measurements above precede that integration and do not measure
the newer master's code or binary.

Two integration repairs preserve the existing ownership/accounting contracts:

- Indexed isolated-file execution now updates auto-global references through
  `var_update`, replacing the removed mutable `var_slot` interface. It attaches
  only auto-globals. A CLI integration test builds a precompiled index, deletes
  its source directory, and verifies shared auto-global writes while ordinary
  library locals remain isolated from the caller.
- The extracted cache-freezing helper takes borrowed source bytes and copies
  them inside its existing metadata-accounting boundary. Passing an already
  copied Vec charged the retained source snapshot to the PHP request. A shadow
  regression test compares full live/released accounting states for identical
  ASTs and equal-length filenames with small versus 128 KiB source snapshots.
  Before the repair, live usage changed from 489648 to 624796 bytes and released
  usage from 489192 to 624340 bytes; after it, both traces match, including both
  accounting lanes at every endpoint.

Post-integration validation includes 309 passing shadow engine tests and 984
passing workspace tests (two ignored). The reduced-feature all-target workspace
check and formatting check pass. A read-only review of the upstream engine
additions found no further definite bypass of the migrated ownership APIs.
New unsafe code in `symbol_index.rs` implements the OS mmap/munmap boundary and
its shared backing; this remains part of the final narrow ABI audit rather than
evidence that the complete kernel is already unsafe-free.

The freshly rebuilt macOS release passes all 1113 local differential cases
(zero failures/skips) and all 242 cross-request source-cache responses against
the pinned reference. Its SHA-256 is
`0866bfb55f4df585d272e121b8d67d1cc22e2784059f5a6afb19abdcdc8fb7d7`.
These additional integration gates are macOS checks; they do not replace or
extend the historical pre-rebase Linux and performance measurements above.
Integration logs are retained as `target/safe-kernel/stage48-rebase-*`.
The minimal runtime was separately built with the runtime profile and its
source-deletion single-file integration test actually executed and passed;
the workspace test's early return when that artifact is absent is not counted
as runtime execution evidence. Runtime SHA-256:
`4f5113bd558b568afa11e2f0da717d5a8b6891fc2def7da9d1abacb3cd71bbfb`.

#### Checkpoint 49: JIT integration and checked scalar assignment plan

Master `c7f02b20` enables a new Cranelift JIT by default. The first rebased
engine check fails on the two new unchecked scalar-assignment accesses, two
legacy argument-clear calls, a Vec passed to the owned frame constructor, and
the parked-frame layout assertion. The interpreter's existing unsafe prohibition
must remain in force.

Replace the unchecked accesses with ordinary mutable indexing without changing
operand evaluation or overflow fallback. Keep JIT scalar-argument clearing on
the existing capacity-retaining owner API and construct deoptimization slots
with ValueBuffer from the start, rather than adopting an existing Vec.

Cranelift enables smallvec's union feature through Cargo feature unification.
That representation omits one machine-word tag, changing the inline Path and
therefore Frame even though their fields were not edited upstream. Preserve the
original Path/Frame allocation sizes with explicit layout reserve, checked in
both default-JIT and reduced-feature builds. Do not remove the fixed-header
assertion or merely change its request to conceal the drift.

Verify actual native entries, mid-function deoptimization, fallback recursion,
and restored-frame exception traces with JIT enabled and disabled. Compare both
accounting lanes, run the existing frame-owner independent Box oracle, rebuild
release before PHP differential checks, and include warm source-cache execution.
The native entry-pointer conversions and calls are a new unsafe surface: this
checkpoint does not establish that generated-machine-code invocation qualifies
for the original C/OS exception or that it meets the final unsafe-free goal.
That boundary still needs an explicit final design and audit.

The Tier-1 integration is implemented and validated on macOS before the next
upstream Tier-2 rebase. Both unchecked accesses now use checked indexing, keeping
the module's unsafe prohibition. `resize_undef(0)` clears scalar arguments while
retaining their original capacity until call cleanup; deoptimization constructs
owned slots directly. The inline reserve compensates for smallvec's 32-byte
union versus 40-byte tagged representation without an extra allocation or Drop
field. Path remains 64 bytes and Frame remains 304 bytes.

Validation for that fixed `c7f02b20` baseline:

- 310 shadow engine tests and 985 workspace tests pass (two ignored).
- The reduced-feature all-target workspace check and six reduced-feature
  frame-owner tests pass, including independent std Box clone/unwind/drop traces.
- The freshly rebuilt release passes 1119 local differential cases, with zero
  failures/skips, and 248 byte-identical cross-request cache responses.
- All five JIT fixtures match the pinned reference with native execution enabled
  and disabled. The new owned-frame fixture records 85 native function entries,
  three deoptimizations and 63 recursive fallbacks, with identical 144-byte
  output. A separate 688-byte scalar-assignment fixture covers integer overflow,
  float arithmetic, references, bitwise operations, NaN/INF and division by zero
  in both modes. The runtime unit also checks both accounting lanes after
  execution and VM destruction.

The first workspace attempt used the previous checkpoint's runtime executable
and failed the source-deleted minimal-bundle test after the compiler's AOT
fingerprint changed. Rebuilding the current runtime repaired the artifact
mismatch; the full rerun actually executes and passes that test. Both the failed
attempt and successful rerun are retained. No test was weakened or skipped.

Tier-1 release SHA-256:
`2c6e87ca42e7420103be2accffc72b94c3e2336e3627c4d0857c5b01ad98158d`;
runtime SHA-256:
`5b54355b49b4aff3607d71a32956c242b21372147871657b44b2b47d4cea6631`.
Logs and captured mode/reference outputs are in `target/safe-kernel/stage49-*`.
These results do not cover the subsequently added Tier-2 master, Linux, or an
isolated performance comparison. Earlier checkpoint performance measurements
must not be presented as measurements of this JIT-enabled binary.

#### Checkpoint 49 follow-up: Tier-2 owner integration

Master advanced to `63b88f06` while the Tier-1 gates ran. Its packed-array JIT
requires a separate integration and verification. The first engine check after
rebasing reports 17 errors: direct Rc operations do not accept ArrayHandle,
raw bucket references do not match versioned ArraySlot storage, and the new
array APIs landed on the internal body rather than the public guarded table.

The integration retains opaque ArrayHandle COW/addresses and replaces borrowed
bucket exports with scalar-only table operations. Reads copy only int/float/bool
values inside a short body borrow. Writes reject holes, references and non-plain
payloads before obtaining an exclusive version, then replace a scalar/null slot
without dropping a PHP payload under the borrow. Retained read versions stay
unchanged. The table/root modules keep their unsafe prohibition.

Tier-2 deoptimization intentionally moves its incoming argument owner into the
frame, including array parameters and earlier native writes; resizing uses the
existing owner API with std's original growth behavior. Rebuilding all slots as
Undef would lose these parameters. The regression fixture now exercises overflow
in both an array-reading function and an array-writing function, with the
caller-owned array checked after COW. A Rust test also retains an old scalar
read across an update and checks rejected reference, string, hole, out-of-bounds
and mixed-table operations.

Verification must be repeated for this newer master before using its results:
default/shadow engine and workspace tests, reduced-provider compilation, fresh
runtime/release builds, differential cases, cached requests, actual JIT mode
counters, and Linux native execution. The raw ZArray/ZObject and JitCtx helper
boundaries remain explicit unfinished unsafe work; a C calling convention alone
does not make a Rust ownership workaround exempt from this migration.

The rebuilt Tier-2 macOS tree passes 311 shadow engine tests and 986 workspace
tests (two ignored), the reduced-feature all-target check and all six independent
frame-owner tests. The newly rebuilt minimal runtime actually executes the
source-deleted bundle test. The release passes all 1121 local differential cases
(zero failures/skips) and all 254 cross-request cache responses, including the
new packed-array and typed-object fixtures.

All seven JIT fixtures match the pinned reference in enabled/disabled modes.
The expanded owned-frame fixture produces 212 identical bytes and records 87
native function entries, five deoptimizations and 63 fallbacks. The packed-array
fixture records two native function entries and 16 OSR entries; the typed-object
fixture records 53 OSR entries. Thus their successful comparisons do not merely
exercise interpreter fallback. The Rust runtime test additionally requires both
new array functions to have compiled PackedArr parameters.

Tier-2 macOS release SHA-256:
`18888a0c64b58eb8a10024cb852a9c4047b25b2eafd11cae372adb1afda24593`;
minimal runtime SHA-256:
`6bc8c4300a7d1a9801b3289764d7135b5ff3d14521077b166690b0999bff34b7`.
These new gates and captured outputs use `target/safe-kernel/stage49-tier2-*`;
the earlier Tier-1 files remain separate. No isolated performance comparison is
claimed for either new upstream baseline.

Linux aarch64, using Rust 1.100.0, also passes all 311 optimized shadow engine
tests, 254 cache responses, all seven JIT fixtures in both modes, and 33 focused
operator/frame/reflection/generator/GC cases in both modes. The owned-frame
fixture has the same 212-byte output and 87/5/63 native-entry/deopt/fallback
counters on both systems. Linux release SHA-256:
`3a67f7826c350bf69421c7c2c3ee6959bcd37fa8182a7d9caaa341f1d04ba7fa`.
The copied artifact matches the container binary; macOS release/runtime hashes
are checked again after all these runs. All eight final compiler/test logs are
warning-free. Linux captures use `target/safe-kernel/stage49-linux-*`.
The minimal runtime with its optional `jit` feature also passes a separate
warning-free check. A final direct native/interpreter/reference probe matches
all 212 bytes and exit status zero on both systems. The isolated test container
is removed after artifact verification, retaining the Cargo/target cache volumes.

These Linux checks are a focused integration gate, not a rerun of the earlier
full PHPT, finite-memory-limit or performance matrices. This checkpoint preserves
the completed safe table/slot interfaces and removes the two reintroduced
unchecked accesses; it does not finish global allocator migration, call/frame
control-buffer ownership, native-stack Fiber ownership, or the expanded JIT
pointer/helper audit.

#### Checkpoint 49 follow-up: Tier-3 iterator integration

The final rebase found master `3ba1e1f7`, adding dense-packed foreach and scalar
CFG inlining. This is another distinct baseline; the completed Tier-2 binaries
and results above remain archived. Integration retains the new two-pass function
entry guard: all scalar/packed/dense checks run before any array COW separation.
Both array parameters and existing foreach snapshots publish addresses through
ArrayHandle, and dense-table queries use the guarded ZArray interface.

Native foreach does not yet establish a typed Rust snapshot owner at FeResetR.
The analyzer therefore rejects writing the same array that a native FeResetR
iterates, and rejects array-valued Assign aliases; these guards are preserved.
They are not assumed away as part of the machine-code ABI exception. The new
regression coverage verifies interpreter snapshot/COW semantics for both shapes,
requires their function states to be Unsupported, and separately requires the
mixed scalar foreach function to be compiled before testing exact-position
deoptimization and iterator materialization. The scalar-table test now also
checks rejection of an interior hole through the dense-array query.

The new foreach and cross-function fixtures are included in repeated cache
requests as well as native/interpreter/reference mode checks. Earlier Tier-1/2
results are not presented as validation of this newer code.

Tier-3 validation completes on macOS and Linux aarch64: all 311 shadow engine
tests pass on both systems (optimized on Linux); macOS workspace tests pass
986 with two ignored. Both reduced-provider checks and the six independent
frame-owner tests pass, including the minimal runtime with JIT enabled. The
fresh macOS release passes 1123 local differential cases, with zero failures or
skips; both systems pass 260 cache responses, nine native/interpreter/reference
JIT fixtures, and the 688-byte scalar-assignment probe. Linux also passes all
33 focused cases in both JIT modes.

The extended owner/foreach fixture matches all 241 bytes and exit code zero in
direct three-way probes on both systems; it records 88 native function entries,
six deoptimizations and 63 fallbacks. The dedicated packed-foreach fixture
records four native function entries, three OSR entries and two deoptimizations.
All nine final compiler/test logs have zero warnings/errors. Artifacts are
independently hash-checked and the isolated Docker container is removed after
the manual probes, retaining its named build caches.

Tier-3 SHA-256 artifacts:

- macOS release: `2e139d7295956b987998f8e066e62995c7540ca07238ede00a0ee452a0318368`.
- minimal runtime: `5afaa4fbd6e909bf411f7e628aca4fdfff56e13fb959faf243c155efc4de1f24`.
- Linux release: `43710b33d5324175a6e1fd424474a6b3ef96758142d04c464d641af80509c768`.

The artifacts and logs use `target/safe-kernel/stage49-tier3-*`. No old finite
memory-limit/PHPT/performance matrices are claimed for this baseline. Global
Counting, other ordinary producers/control vectors, owned Fiber VM/yielder
state and the expanded native-code pointer/helper audit still prevent claiming
the overall goal complete.

#### Checkpoint 49 follow-up: preload request ownership

The next upstream integration is `e38b56ac` (optional Super Preload). Its new
module now forbids unsafe and uses borrowed ArrayRead views rather than assuming
raw bucket references. A regression test demonstrates that a delayed named
function's static counter leaked across worker requests (1/2, then 3/4, then
5/6); real closure instances already reset correctly. Request-owned function
remapping now isolates those delayed declarations without rewriting shared code
or declaring them early. The traversal includes nested class methods and hooks.
The same request owner clears shared call caches before VM retirement; cache
targets are released outside their RefCell borrow. An independent Weak<Func>
test checks that retained shared code cannot keep a request function alive after
its VM disappears. Only the bookkeeping box/list and persistent snapshot Rc
wrapper are metadata-excluded; hydration's PHP payload work remains outside
those scopes. Preload integration tests select Cargo's actual binary, avoiding
stale artifacts and host executables in a cross-platform target directory.

The rebase actually targeted `1c85c18e`, which also includes the following native
`serve` commit. Its shared `-S` helper edits only widen crate visibility; the new
server is explicitly selected and its worker messages contain bytes/scalars,
not Vm/Zval/Rc state. New unsafe sites are pipe/poll/signal OS adapters, still
subject to the final ABI audit. Its two integration tests also now select
Cargo's binary. The first workspace attempt found their stale-release selection
before startup; that failed log is preserved, and the gate now rebuilds release
before running integration tests. The rerun passes 993 workspace tests (two
ignored), all 312 shadow engine tests, reduced-provider checks, six frame-owner
tests, four optimized preload tests and two optimized serve tests on macOS.

The final release passes all 1123 local differential cases (zero failures/skips)
and 260 cache responses on macOS. Linux aarch64 also passes 312 optimized shadow
tests, all four optimized preload and two optimized serve tests, 260 cache
responses, nine native/interpreter/reference JIT fixtures and 33 focused cases in
both JIT modes. The manual owner/iterator probe matches 241 bytes and exit zero
on both systems; three independent reference requests match the single-worker
preload counter output `1:2` on every request. All thirteen final compiler/test
logs are warning-free. Hashes are verified against saved artifacts and the
container binary before removing the isolated container and retaining its caches.

Final `1c85c18e` integration SHA-256:

- macOS release: `d7dbb58d275ca8889e1321a5611c5567c0a62eea24371d1c7b8495d910c5c8db`.
- minimal runtime: `792a80a9502e384296a8f24053395103db706df62ca5897d1b0af336815b8db6`.
- Linux release: `d01e859b816166c6597dfe0e8fd2521d6b353771de32b14811b3df0bfa1b792c`.

These captures use `target/safe-kernel/stage49-preload-*`; the failed nested
counter probe and stale-serve attempt are retained alongside the successful
reruns. No full PHPT, old finite-limit matrix or isolated performance comparison
is claimed for this integration. The overall unsafe-free objective remains
unfinished, including Counting, ordinary producer/control buffers, Fiber
VM/yielder ownership and the new native-code helper/iterator pointer boundary.

#### Explicit raw byte-buffer allocation (checkpoint 50)

Rebased onto `81027206`, including the thread-local builtin startup template.
The template's function-table mutations retain Rc COW and request constants
remain separate from the shared builtin table. This checkpoint changes the
three production raw allocation sites: output-buffer creation, output-buffer
regrowth after extraction, and `stream_get_contents` now construct a raw
`ByteBuffer` explicitly. Its allocation ticket retains the kind through growth,
string transfer and final release. Empty raw construction has no allocation
and leaves no ambient intent for a later allocation.

`RAW_NEXT`, `raw_next()` and its consumer now exist only under `cfg(test)`;
production code cannot arm a thread-wide raw marker. The physical allocation
scope carries the explicit owner's kind to the transitional observer. Counting
still supplies physical tags and observes ordinary, unmigrated allocations;
this step does not remove its unsafe implementation. Normal header/buffer
constructors no longer depend on a production raw marker.

The independent std-Vec trace retains its test-only allocator marker and
compares explicit raw buffers at capacities 1, 25, 8192, 16385 and 32768,
including allocating read callbacks, growth, empty reads and string transfers.
Separate checks cover empty, excluded and overflowing construction and retired
request owners. The first new test incorrectly compared the legacy observer
across an epoch reset: its physical tags have no request epoch. That failed log
is retained; cross-epoch checks instead verify that growth and release cannot
debit the current request, while same-epoch checks retain both independent
accounting lanes. No allocator event or oracle was changed to hide this
limitation. The overall unsafe-free objective remains unfinished.

The `81027206` integration passes 313 shadow tests on both macOS and Linux
aarch64, 993 macOS workspace tests (two ignored), reduced-provider checks, six
reduced frame-owner tests, minimal runtime/JIT compilation, four optimized
preload tests and two optimized serve tests on each platform. All 1123 local
macOS differential cases pass with zero failures/skips; both platforms match
260 cached responses and the JIT enabled/disabled/reference fixtures. Linux's
107 focused operator/output/stream/owner cases pass in both modes with pipe
stdin. Its first expanded run inherited `/dev/null`: `meta_data.php` reports
different STDIN seekability on both the previous and current engine versus
the reference, and closing unread `popen` output can race shell diagnostics.
The original failure is retained; five pipe-stdin repetitions per reference,
previous binary and candidate produce identical bytes and exit codes. No
test fixture or compared output was altered.

Thirteen final compiler/test logs have zero warnings/errors. Direct manual
output/stream cases, native/interpreter/reference owner probes and repeated
preload requests also match on both systems. Saved/canonical binaries match
SHA-256: macOS `2e2750c3c7a5f6180d5db49b5e355d3074653c935259863dbc7b916eb032e739`,
runtime `75fa59443409918262af45814eabf7ec9e7e1b07b124317ed037668e96dd7169`,
Linux `a16725a6ddfcdc4480c7a74d7599cc8ecc59675edde0b777c2eb0d58b36c060c`.
These results and failure investigations use `target/safe-kernel/stage50-*`.
They precede the subsequent Tier-4 rebase and do not certify that newer source.
No full PHPT, finite-limit matrix or isolated performance claim is made.

#### Tier-4 string inspection without container pointers

The subsequent rebase onto `11e262ce` adds native builtin intrinsics and a
`ValTy::Str` path. Its original `ZStr::as_vec_ptr()` interface assumed the old
`Rc<Vec<u8>>` representation. During the string-owner replay, the conflict was
resolved using the opaque `StringHandle` shape; the new inspection behavior is
reapplied through copied metadata instead of restoring internal Vec access.

A small `jit::string_summary` module forbids unsafe code and copies length and
unsigned first byte into one 64-bit word. Entry rejects lengths above
`u64::MAX >> 8` instead of truncating them. The native representation is I64
even when the target pointer width differs: `strlen` uses a logical right shift,
and `ord` guards length equal to one before extracting the low byte. Guard
failure resumes the original call so the interpreter emits PHP's exact
deprecation. Both entry paths complete this validation before any array COW.
The two new unsafe Vec-pointer helpers and their native symbol imports are
removed; neither a string owner nor its payload pointer crosses this path.

Tests cover all 256 first-byte values, empty/multibyte and large inputs,
caller-side string COW, native functions, OSR and warning deopt. The Rust test
requires compiled Str parameters, actual function/OSR entries and deopts, and
compares native/interpreted output and owner accounting before/after VM drop.
Allocation-free boundary tests exercise the signed `-1` bit pattern and reject
unrepresentable lengths. These changes do not remove the existing array,
object, iterator, context or native function-call boundaries elsewhere in JIT;
those remain part of the original unfinished unsafe-removal objective.

The Tier-4 integration passes 316 shadow tests on both systems, 996 macOS
workspace tests (two ignored), reduced-provider checks, six frame-owner tests,
minimal runtime/JIT checks, optimized preload (four) and serve (two) tests on
both systems. The macOS differential run passes 1125 cases with zero failures
or skips; both systems match 260 cached responses and eleven JIT fixtures in
native/interpreter/reference modes. The new string fixture records 493 native
function entries, one OSR entry and two deopts on macOS, with identical output.
All 107 focused Linux cases pass in both modes.

Expanded pipe coverage exposed another fixture race: the reference itself
reports both EOF values for `proc_open('true')` (99 false / one true in 100
repetitions). `nonblock_pipe_read.php` now keeps a `cat` child, including its
stdout pipe, alive until the parent closes stdin. `meta_data.php` drains its
`popen` reader after observing metadata and before closing it. No engine EOF
semantics or compared output is normalized. The 1125-case rerun passes before
the final `cat` command refinement; the final fixtures then pass targeted Linux
coverage and twenty strict repetitions for each reference, previous binary,
native candidate and interpreter candidate on each platform (320 checks).
Docker's outer repetition command also forwards pipe stdin with `exec -i`;
the initial missing-forwarding failure remains archived.

The final post-check exits successfully: thirteen compiler/test logs contain
zero warnings/errors, saved/canonical/container hashes agree, manual owner and
preload checks match, and math-domain probes match 339 bytes in both modes on
both systems with actual native entries. Logs and binaries use
`target/safe-kernel/stage50-tier4-*`; failed first attempts remain separate.
Final SHA-256: macOS
`35a52cad6c03dc602b7e4cea3b3e17da42bc2bc06aebaa1034ecb215857f0147`,
runtime `75fa59443409918262af45814eabf7ec9e7e1b07b124317ed037668e96dd7169`,
Linux `5a766ba61752a1231ebed1d8c02d03082d1cbdc3750e6845f0872849f38f9c80`.
No full PHPT, finite-limit matrix or isolated performance comparison is claimed.

#### Pending-call control buffers (checkpoint 51)

`Frame.calls` now owns its payload through `CallBuffer<Call>`. Its 24-byte
envelope keeps `Call` at 88 bytes and `Frame` at 304 bytes. Capacity growth,
pop and ordinary clear retain std Vec behavior. Clone allocates the exact
outer capacity before cloning arguments or named-argument arrays; the first
physical allocation marker has ended before any child clone can allocate.
The module forbids unsafe code and exposes only slice borrows, never a Vec.

The first uncached descriptor prototype measured about 7–8% higher nested-call
cost. A Call-specific thread cache now retains at most 32 empty ownership
descriptors. Payload values, capacity and allocation leases are released before
the descriptor returns, including during unwind. Safe typed acquire/release
callbacks occupy the envelope's other two words; there is no erased cache or
pointer registry. Only metadata allocation and TLS initialization are paused.
The independent real-Vec oracle covers allocating child clone, panic, clear,
move, raw/excluded allocation kinds, and both cached/uncached policies. Other
checks cover cache bounds, an already borrowed pool, and payload panic before
metadata return.

The new call-control differential case exercises generator/Fiber argument
suspension, Reflection snapshots, exceptions and abandoned generators. It
exposed an existing unfinished-call cleanup ordering error in the pre-migration
binary: arguments were released outermost first. The pinned reference's
`cleanup_unfinished_calls` follows `EX(call)->prev_execute_data`. Exception
cleanup and generator cleanup now pop innermost first, including the no-finally
generator close path. Ordinary container clear still preserves Vec semantics.
One initial pre-migration run timed out; subsequent exploration ran it 100 times
successfully and found no stable timeout reproduction. No timeout fix is claimed.

This checkpoint rebases onto `bfac3419`'s SharedStore and then `36b563c1`'s serve
reload/metrics/drain support. Shared-store handlers now use `Arguments` rather
than mutable slices; array conversion borrows `ArrayRead` and obtains cycle
identity through `ArrayHandle`. The module forbids unsafe code. Shared-store
and reload integration tests use Cargo's actual binary. Store-owned Arc data
remains excluded from request accounting; request hydration stays outside pause.

Reload cache retirement now drops compiler metadata outside the TLS RefCell
borrow. An audit hypothesis that JITModule drop invalidates old entrypoints was
not supported by the actual dependency: Cranelift 0.138's default
SystemMemoryProvider deliberately retains executable mappings on drop, and this
engine never calls `free_memory`. A regression requires the same compiled Rc
and actual native execution after lookup-cache clearing within one request.
Its first attempt incorrectly reused a shutdown execution entry point; the
retained failure was corrected to use two scripts within the same live request.
Executable-memory ownership/reclamation and the remaining native ABI boundaries
are still unfinished work; the dependency's retained code is not an unsafe-free
kernel proof.

Before the final compatibility gates, same-executable-path samples alternate
three baseline/candidate rounds with three samples each and verify restoration
by hash. The integrated cached candidate versus the pre-migration `bfac3419`
binary measures interpreter leaf-call median 175.519 to 179.241 ns and nested
median 1576.45 to 1654.37 ns; default-JIT nested median 429.48 to 453.53 ns.
Nested best samples remain about 5% slower as well. These are integrated samples
across the reload rebase, not an isolated cache-only comparison or a performance
neutrality claim. The residual cost is retained as a limitation while owner
accounting and the transitional allocator still coexist. Prior uncached logs,
raw samples and binaries remain under `target/safe-kernel/stage51-*`.

The `36b563c1` checkpoint passes 324 shadow tests on macOS and Linux aarch64,
1007 macOS workspace tests (two ignored), reduced-provider checks, six
frame-owner tests, minimal runtime/JIT checks, and optimized shared-store
(three), reload (two), preload (four) and serve (two) integration tests on both
platforms. All 1126 local differential cases pass with zero failures/skips;
both systems match 260 cached responses and eleven JIT fixtures. Linux's 108
focused cases pass in both modes. Direct manual call-control output matches
259 bytes, including the corrected abandoned-generator cleanup, on both systems
and both JIT modes.

Linux Rust 1.100 initially warned that two new SharedStore `fetch_update` calls
were renamed `try_update`. The first log is retained; both names were updated
without changing ordering, closures or rollback. The rebuilt macOS release is
byte-identical to the binary used for the full compatibility run. Fresh runtime
compilation, both affected macOS store tests and all Linux gates also pass.
The final post-check exits successfully with twenty warning/error-free compiler
logs, matching saved/canonical/container hashes, and direct owner, preload,
raw-buffer, math-domain and call-control comparisons. No full PHPT, finite-limit
matrix or general performance-neutrality result is claimed.

Checkpoint SHA-256: macOS
`b78b39905fae656c518da7d611c701560b669404951d5006720d39af1fb647fc`,
runtime `4dde9c2c7b0c44e67d95fed48e8cd6b0288b5eacf3f8e3fe0ed4cc689347e840`,
Linux `6788539307822d6169a436e719a4ce57781065ae8e6b45db774cd240ba2146d4`.
These `stage51-final-*` results precede the subsequent Tier-5 rebase and do not
certify its new source. The overall unsafe-removal objective remains unfinished.

#### Tier-5 strings through execution-local owners

The next rebase onto `baa4918a` adds associative literal-key helpers, full string
comparisons/predicates and string-slot writeback. The earlier Tier-4 scalar
summary cannot represent full bytes. Restoring its removed Vec-pointer API
would expose the opaque string storage again. Native I64 words retain a 32-bit
length and unsigned first byte. Regions needing byte access or string writeback
add a 24-bit scoped owner index; read-only inspection uses a nonzero metadata
marker without creating an owner table. Zero is invalid even for an empty string. Lengths above 4 GiB minus one and exhausted
owner indices conservatively reject native entry or deopt. These are native
optimization limits, not PHP string limits.

`jit::string_owner` forbids unsafe code and retains original `ZStr` handles for
one execution scope. It deduplicates by buffer identity and per-view UTF8 and
interned flags; an address is only a key, never reconstructed into ownership.
Checked lookups validate both index and copied inspection metadata. Full byte
queries borrow the table briefly, while `strlen`, one-byte `ord` and truthiness
continue to use integer metadata. `strcmp` reuses the existing genuine C memcmp
adapter so platform return magnitudes are preserved. No new C shim is added.

Literal indices resolve through the active OpArray's eagerly admitted owners;
compiled metadata retains neither literal addresses nor request-local words.
JitCtx's literal pointer is removed. Only regions that read full bytes, write string slots, or use associative keys
install a scope. Read-only strlen/ord/truth/type queries avoid it as well as
scalar-only regions. Lowering marks every string-slot write and full-byte helper;
metadata-only exits explicitly skip owner lookup/writeback, including deopt. Scoped
restoration handles nested execution and unwind. Native exits clone original
handles for string writeback, preserving identity and flags without copying
payload bytes. The scope retires before PHP interrupt dispatch, argument
cleanup, or interpreted resumption. Descriptor allocations alone are paused;
PHP cloning and final owner release remain outside those pauses and table
mutation borrows.

Associative reads now return owned plain scalar/string values through the safe
array facade. Mismatched objects/references are rejected without cloning them;
isset uses a short read query, including a short reference borrow, without
manufacturing PHP owners or GC roots. Scalar writes use ValueSlot's exclusive
replacement, preserving existing immutable ArrayRead versions. String,
reference and object old values remain ineligible for native replacement.
The prehashed lookup continues to honor hash-reset misses and numeric-key
rejection. Existing native array/context pointer contracts remain unfinished;
they are not classified as external C/OS exceptions by this checkpoint.

Tests add owner deduplication, identity/flags, malformed words, nested literal
restoration on unwind, release at scope exit, and associative read-version and
reference/null checks. A differential fixture exercises binary string helpers,
several live string CVs, native string parameters and caller-side COW. The
cross-request corpus now includes both string fixtures and the Tier-5 fixture.
The first release build exposed a test-only decoding helper's dead-code warning;
the helper is now test-only and the first warning log is retained.

The first integrated owner implementation passes 327 shadow tests, 1010 macOS
workspace tests (two ignored), 1128 local differential cases (zero failures or
skips), 269 cached HTTP responses, thirteen JIT fixtures in both modes and the
reduced/runtime/optimized CLI gates. The first workspace run timed out waiting
for two FPM sockets; standalone tests, direct startup and a full workspace rerun
all pass without a source change. No FPM startup fix is claimed. A temporary
resume script also stopped before cache testing due to an undefined binary-path
variable; cache and mode checks subsequently completed. These initial results
use `stage51-tier5-*` and precede the following performance correction.

Nine samples per variant/mode, alternated over three rounds at the same
executable path, compare with checkpoint 51. Native short-string length calls
measure median 115.99 to 249.765 ns (2.15x); interpreter string calls change
392.985 to 398.855 ns. Native nested calls change 453.91 to 474.89 ns. These are
integrated comparisons across the Tier-5 rebase, not isolated owner-table costs.
The string slowdown motivates retaining the scalar-only inspection path above.
Native tests now assert that read-only string functions compile without owners,
while dynamic byte comparisons/predicates and string copies require owners.
The corrected source passes 328 shadow tests, 1011 macOS workspace tests (two
ignored), the same reduced/runtime/optimized CLI gates, all 1128 differential
cases, 269 cached responses and thirteen native/interpreted/reference fixtures.
Its release SHA-256 is
`daad22b5fb22fb67c00df4a95a47515dc4a5750b72ed8699c1beee135b8cfb63`.

Fresh alternating samples compare native string inspection at median 117.18 to
123.635 ns, with best samples 115.575 to 116.14 ns. The earlier 2.15x cost is
removed, but the median still increases 5.5%; there is no neutrality claim.
Native nested calls remain 452.26 to 470.31 ns (about 4% slower), while
interpreter leaf calls are 179.147 to 178.976 ns, nested calls 1648.95 to
1666.49 ns and string calls 388.275 to 398.825 ns. Tiny native leaf best samples
are 1.215 versus 1.211 ns; their medians are too noisy for a general bound.

Three alternating memory samples per variant/mode preserve the probe's modeled
usage/peak/real-peak tuple `489676:489936:2097152`. Interpreter RSS ranges are
24969216–25198592 bytes before and 24887296–25067520 after; native ranges are
27164672–27623424 before and 26935296–27099136 after. These finite probe samples
are not a universal memory bound. Logs, samples and binaries use
`stage51-tier5-fast-*`. A Linux build was stopped deliberately before completion
when master advanced to `f28c1bf9`'s HTTP pool; these macOS results precede that
next rebase and do not certify its integrated source. No Linux result for this
Tier-5 source is claimed yet.

#### HTTP-pool integration after the Tier-5 checkpoint

Master subsequently advances to `f28c1bf9`, adding the structured-concurrency
HTTP client pool. The rebase preserves both its module declaration and the
owned-allocation modules. Its four handlers now accept Arguments; direct slice
indexing becomes an owned argument snapshot, and array-key reads use the
existing ArrayRead version before explicitly cloning a key for the result map.
No array-storage guard spans VM string conversion. The HTTP module forbids
unsafe code; this port introduces neither a C shim nor a hidden pointer owner.
Returned PHP arrays still hydrate outside the pool's accounting pause.

HTTP integration tests now use CARGO_BIN_EXE instead of preferring a saved
release binary. Besides testing the intended build, this avoids trying a macOS
executable from the shared source mount during Linux tests. The integrated
source initially passes 329 shadow tests. Fresh macOS and Linux gates, HTTP
pool tests and post-build hashes are recorded under `stage52-final-*`; the
preceding Tier-5 hashes and samples remain evidence for their earlier sources.

#### Startup-template registry identity regression

The HTTP-rebased workspace run exposes a repeatable XML-provider failure:
xml_parser_create is absent even though the selected registry contains XML.
The original provider test also fails in isolation. The startup-template cache
keys by the registry's storage address and SAPI, so a later registry can inherit
a retired registry's template when storage is reused. A deterministic test
replaces a uniquely owned registry at the same Arc address: switching JSON to
standard incorrectly leaves json_encode visible and array_map absent.

The key now uses a separate Arc identity token, allocated under the registry's
existing metadata pause. Each bounded cache entry retains only a Weak token;
its allocation cannot be reused while that key exists, and it does not retain
the registry, module state or process callbacks. Moving/replacing a registry's
storage therefore cannot substitute its function/constant tables. The registry
module also forbids unsafe code. All 25 provider integration tests now pass,
including the original XML case and deterministic replacement regression.
The first regression probe used strlen, which Core provides independently;
array_map is used for the actual standard-only availability check.

Master advances again to `60c4233a`'s Tier-6 process cache before these revised
full gates complete. The earlier `stage52-final-*` failure logs are retained;
they are not a completed validation of the subsequent integrated source.

#### Thread-confined shared JIT compiler

Replaying Tier-6 preserves owned argument cleanup, this materialization and the
checked string-word path. The upstream process cache adds unsafe Send for its
JITModule/Context wrapper and unsafe Sync for its owner. A Mutex serializes
access but does not make an arbitrary non-Send backend safe to move or destroy
on another thread. Both handwritten trait implementations are removed.

A dedicated compiler thread now constructs, uses and drops each generation's
backend. Requests send immutable native-lowering snapshots and receive plain
compiled metadata. Snapshot strings carry bytes and flags, never PHP handles;
Null remains distinct from Undef. Required opaque literals and aggregate transfer
payloads above 16 MiB use the existing local compilation/interpreter path.
Opaque literals outside the lowered operation set retain their index as an
Unused placeholder without transferring the PHP owner. The required set includes
constant operands of every reachable op and its adjacent OpData; nested inlined
bodies conservatively retain all their operand reads. Every inlined
callee/method body is converted recursively through a typed plan mapping;
missing fields require an explicit constructor update. Reconstructed minimal
OpArrays exist only inside the compiler and are never executed as PHP. Runtime
literal indices still resolve against the executing request's full OpArray.
Both analysis and compiler-service modules forbid unsafe code.

Each shared compiled entry holds an Arc service lease. Its final owner closes
the queue and joins the compiler after backend cleanup. Double-checked compile
serialization remains separate from backend ownership. Cache retirement drops
the old generation outside the global lookup lock. An old generation finishing
compilation cannot increment the new generation's entry gauge. A compiler
unwind disables further compilation while retaining the backend for its already
published entries until their owners disappear. The retained-entry regression
forces that unwind, clears the process cache, requires the same compiled Arc,
and executes it natively again in the same request.

All 329 shadow tests and an all-target engine check pass on this Tier-6 source.
Cranelift's actual default provider still retains mappings on Drop; no native
code reclamation claim is made, and existing Rust/native object/array/context
pointer contracts remain unfinished. Before full gates complete, master advances
to `1345157d`'s class-indirected shared object kernels; those changes require
another integration. Earlier macOS hashes do not certify this new source.

#### Class-indirected object code integration

The next rebase includes `1345157d`. Class-slot arrays, this-class slots and
inlined-method fingerprints are preserved by the recursive snapshot conversion.
The shared cache now stores VM-independent code artifacts; each request binds
its already validated plan to the native entry using its own ClassIds. The
snapshot compiler performs no request-class lookup. Shared artifacts also retain
the lowering-derived uses_string_owners flag, so rebinding cannot silently drop
byte-access/writeback ownership or add tables to scalar-only inspection.
The new shared-cache tests use Cargo's actual executable on both platforms.
All-target engine checks and all 329 shadow tests pass after integration;
full gates below must use newly built binaries for this source.

#### Snapshot, host intrinsic and fork boundaries (checkpoint 54)

The shared OOP test exposed a snapshot fallback: an unused array literal outside
an OSR loop caused one local recompile per request (37 compilations instead of
5). Omitting only unreferenced opaque values restores both four-worker shared
cache tests, including their compilation/hit assertions.

A custom Rust extension registering abs must retain that host handler after the
JIT threshold. A new integration probe returned 1085 instead of 3360 before the
fix. Intrinsic selection now excludes custom function names and verifies cached
builtin handlers; both persistent keys explicitly include intrinsic descriptors.
All 26 extension integration tests pass, including JIT enabled/disabled parity.

Warming the background compiler before pcntl_fork exposed a child failure: its
first cold compilation died with signal 5, whereas the reference and no-JIT run
completed. PID guards now reject inherited process-cache locks and channels
before touching them, allowing the child to use the local compiler. Inherited
native code remains usable. Child service teardown retains inherited channel
and thread metadata without joining vanished parent threads. The focused case
matches the reference and confirms native entries for both inherited and newly
compiled functions. This is not a general multithreaded-host fork guarantee.

Master d4ec9da8 adds an asynchronous task queue. Its seven PHP handlers now use
owned Arguments and versioned array reads. Awaiting a task borrows timer.expired()
directly instead of dereferencing an exported flag pointer; task_queue forbids
unsafe code. All three task integration tests pass, including an execution-time
limit while awaiting a delayed task. Tests use Cargo's current executable so a
Linux test cannot accidentally launch a saved macOS release build.

Checkpoint-54 verification before the next master integration: macOS has 329
shadow tests, 1021 workspace tests (2 ignored), 1130 local differential cases,
269 cross-request responses, 14 JIT fixtures in both modes, reduced/frame checks
and seven release CLI integration groups passing. Linux has 329 shadow tests,
26 extension tests, the same seven CLI groups, 269 responses, 14 JIT fixtures
and 109 focused cases in both modes passing. Explicit release probes on both
platforms verify native string/deopt execution and healthy fork children with
new native compilations. Compiler/test logs contain no warnings.

The saved macOS CLI SHA-256 is
6099542928107c378dc02b1a61dee29417d014d2743c4e38497807261a63b03c;
Linux is 1b3f3f373c5424db75b85f18e12b26262c7de4181797274f31eed5bd3e9960eb.
Artifacts use target/safe-kernel/stage54-final-*. These certify d4ec9da8-based
code only. Before new performance/RSS measurements, master advances to
4dfbc18c (Tier-7 mutable/returned strings), requiring another ownership migration
and fresh builds. No performance-neutrality claim is made for checkpoint 54.

#### Tier-7 mutable and returned strings through owned words

The 4dfbc18c rebase retains Concat, .=, rope, string casts and returned strings,
but removes its JitStrPool, Vec pointers and string-pool/context pointer helpers.
Mutable words use the otherwise invalid zero immutable-owner field and resolve
through up to 16 execution-local ZStr owners. Safe ZStr/ByteBuffer mutation keeps
PHP COW, overlap-safe self-append, byte-growth accounting and header provenance.
Existing input owners move into the scope after all entry guards, and return
before argument cleanup or interpreter callbacks; moved live-ins also restore
on exits before their first write. Returned immutable strings retain their
original headers and flags. No raw Vec or payload pointer crosses the native
string ABI. Object/array/context pointers remain a separate unfinished boundary.

Mutable length, first-byte and truth queries resolve current owners. Read-only
inspection regions retain their scalar-summary fast path. Float formatting reads
per-entry precision and rejects NaN before mutation. Recursive plan conversion,
shared artifact binding and both cache keys preserve the new string-buffer slot
layout and ValTy return type. All-target checks and the first 330 shadow tests
pass; a further native five-parameter deopt/accounting test also passes. The 16
JIT fixtures match the reference in both modes, with native Tier-7 execution and
deopt observed. New full gates must certify this integrated source.

The integrated Tier-7 macOS gate passes: 331 shadow tests, 1023 workspace tests
(2 ignored), 1132 local differential cases, 275 cross-request responses, 16 JIT
fixtures in both modes, reduced/frame checks and all seven release CLI groups.
The saved CLI SHA-256 is
53665a019ee3bdd824f1e987309d585657ecd270a8e3ac5e3483f78190ddeac8.
Before fresh Linux/performance gates, master advances again to 50c99d5f's recurring
scheduler. These stage55-final macOS artifacts certify 4dfbc18c-based code only;
they are not Linux or performance results for the next integrated source.

#### Recurring scheduler integration

Replaying 50c99d5f retains interval/cron scheduling, preload deduplication,
overlap control, finite run counts and metrics. Its three new handlers use
owned Arguments and array versions. UTC calendar conversion uses the existing
locked time crate through its checked timestamp API, with checked minute/scan
arithmetic; the task module continues to forbid unsafe code. The calendar tests
cover UTC boundaries, Sunday numbering, leap days, DOM/DOW matching and rejected
unrepresentable timestamps. This introduces no new C shim or raw Rust pointer.

The scheduler-integrated macOS gate passes: 333 shadow tests, 1026 workspace
checks (2 ignored), 1132 differential cases, 275 cross-request responses and 16
JIT fixtures in both modes, plus reduced/frame and seven release CLI groups.
The saved stage56-final CLI SHA-256 is
ed5cc038856beff64f9be2a5fa9e127de585104c409c61b9ee003384822b70af.
Performance/RSS probes were retained as trials because another workspace was
running tests. The PHP heap tuple remained 489676:489936:2097152 in those probes;
no idle timing claim is made. Linux validation was stopped when master advanced
to 9452d2f5 (Tier-8 helper inlining). That integration requires request-local
callee literal ownership without moving PHP handles into the compiler thread.

#### Tier-8 request-bound inlining without literal pointers

The 9452d2f5 integration retains string/assoc/builtin helper inlining and up to 24
mutable slots. Caller/callee literal sources enter checked execution-local tables;
native helpers switch integer table IDs after evaluating caller arguments and
restore the caller on normal join. No literal slice or container pointer enters
the string ABI. A failed callee returns to the caller init opcode; partial scratch
owners disappear before interpreter replay.

CompiledFunc/CompiledLoop now parameterize their request source bindings. The
compiler thread erases its reconstructed OpArray bindings before sending plain
compiled metadata; shared artifacts bind current request Rc sources afterward.
No manual Send/Sync is needed. Recursive snapshot conversion preserves source
vectors, literal slots and total scratch layouts; both cache keys include the
callee intrinsic descriptors as well as source/layout fingerprints.

A read-only inlined helper may receive a mutable word from its caller. Child
lowering therefore inherits the caller's dynamic string-query mode, rather than
inferring it solely from its own scratch slots. New tests cover growing strings,
two distinct callee literal tables, caller restoration, nested scope restoration,
invalid table IDs, exact original handles and heap accounting. All-target checks
and 335 shadow tests pass; full release/multi-worker/differential gates follow.

A focused debug_zval_dump probe then exposed a real native-only metadata bug:
the reference and interpreter print an interned returned literal, while the JIT
printed refcount(2). Byte-copying every COW assignment discarded the original
header flags. Checked assignment now clones the ZStr owner into an independent
slot; callee parameter binding and no-op string casts use the same operation.
Actual mutation still separates through make_mut. Rebuilding a shared temporary
discards its obsolete payload instead of copying it before clearing, and retired
owners release outside the state borrow. Empty appends remain no-ops. The literal
probe and an unmodified early-return parameter now match in both modes; all 335
shadow tests and all three shared-cache tests pass afterward (Tier-8: 3 compiles,
96 hits, 0 deopts). The original failed probes remain in stage57-inlined-flags-*.

Tier-8 macOS release/workspace checks pass: 335 shadow tests, 1029 workspace
tests (2 ignored), reduced/frame checks and all seven release CLI groups, plus
1134 CLI differential cases. The HTTP corpus initially exposed a diagnostic
scope difference: the CLI reference reports interned function literals while
PHP's HTTP SAPI reports refcount(3). The fixture now limits those metadata dumps
to PHP_SAPI=cli while retaining content/COW/table checks in HTTP. The focused
runtime test, 281 cross-request responses and all 18 JIT fixtures in both modes
then pass on the unchanged production binary. The original HTTP failure is
retained as stage57-http-flags-before.log; this is not a general HTTP reflection
parity claim. Saved CLI SHA-256:
d58fa0b920c8d18619f56950f092890646ad8dbf2f36830674bf8b7223300bf6.
Before fresh Linux/performance verification, master advances to b610cc44's PDO
pool management APIs, requiring their owned-argument/array adaptation.

#### Checked array owners at the native JIT boundary

Checkpoint 58 continues on the existing Tier-8 base (9452d2f5). Newer master
features remain outside this checkpoint; integration is deferred until the
migration is ready for its final rebase.

The new jit/array_owner.rs forbids unsafe code. Fixed execution-local slots own
up to 64 canonical inputs and four independent foreach snapshots. Native array
values and JitIterBuf carry checked i64 words rather than ZArray addresses.
Fifteen array helpers now have safe interfaces; their keys, values, lookup
failures and iterator operations require no Rust array or context pointer.
Object helpers and the machine-code/context boundary remain unfinished.

All entry guards and fallible string admission finish before array ownership
moves out of a frame or call argument. Canonical owners return immediately after
native execution. Shared/weak owners validate a write before make_mut; unique
owners validate and overwrite through one table borrow. A failing target does
not cause COW. FE_RESET_R retains the actual PHP snapshot, FE_FREE releases it
outside the state borrow, and deopt moves the active snapshot into the frame at
its exact cursor. Repeated resets reuse fixed slots. Scope restoration and PHP
cleanup run outside metadata accounting pauses.

Two scope tests cover invalid words, nested scopes, owner counts, COW snapshots
and heap release. The new owned_array_words.php fixture additionally proves two
simultaneous native iterators, mixed-type deopt, repeated free/reset, overflow
after FE_FREE, and external-iterator OSR. Its runtime test requires actual
compiled functions, native entries and deopts. Independent helper/lowering and
runtime reviews found no concrete issue. A direct early-return foreach probe
with object elements and a temporary method receiver matches reference cleanup
order in both modes, with two native entries and no deopts.

Final macOS gates pass 338 shadow tests, 1032 workspace tests (two ignored), all
1135 CLI differential cases, reduced/frame/minimal-runtime checks and seven
release CLI groups. Linux passes 338 optimized shadow tests, 26 extension tests,
seven release CLI groups and 109 focused cases in both modes. Both platforms
match 284 cross-request HTTP responses and all 19 JIT fixtures in both modes.
Post-build manual fixtures and fork checks pass on both platforms; all compiler
logs are warning-free. The isolated Linux container is stopped with caches kept.
No full PHPT/OOM matrix or general HTTP reflection claim is made.

Saved CLI SHA-256 values:

- macOS: d2538c0c105674304712569fc8060f79292642388d2c045551298b00468d8582
- Linux: e34812f2ae89e37dd428f9190ae9d037a7270dc7f80d5b7e3570b5aacc1aad56

The initial idle comparison against the saved checkpoint-57 binary found real
native overhead: read 1.81x, write 2.40x and foreach 1.73x median elapsed time.
This prompted the unique-owner single-borrow write path before the final gates
above. Initial binaries/logs and measurements remain separately retained under
stage58-pre-write-fastpath and stage58-array-initial-perf; they are not proof of
the final fast path's timing.

Final fast-path samples use nine rotating rounds per mode/version, the same CLI
path, fixed checksums and zero native deopts. Although the process check before
launch was idle, another workspace's cargo/rustc appeared by the final check.
The results remain explicitly trials (stage58-array-trial-perf), not clean-idle
performance evidence. Native median milliseconds, checkpoint 57 to 58: empty
0.993 to 1.014; calls 0.430 to 0.455; reads 1.889 to 3.465; writes 3.390 to 6.680;
foreach 1.239 to 2.128. The corresponding interpreter medians differ by
0.2–1.4%. Checked owner lookup/status calls remain a measured optimization concern;
this checkpoint does not establish performance neutrality.

PHP heap tuples remain identical by mode: 491960:492760:2097152 interpreted and
491960:492712:2097152 native. Trial median RSS is 25,919,488 to 26,001,408 bytes
interpreted and 28,835,840 to 29,016,064 native. These samples do not establish a
general RSS bound. The final candidate is restored and SHA-256 verified after
every timing run.

#### Checked object inputs and atomic interrupt polls

Checkpoint 59 replaces JIT object input and receiver addresses with checked
execution-local words. The object scope retains read pins while native code is
running and releases them before callbacks, fallback or deopt. Property helpers
still check the request's class ID, object and property flags, bounds, types and
overflow. A read failure returns through the JIT guard rather than writing to a
raw context pointer from Rust. The alias test verifies that a receiver and a
parameter can resolve the same property and that dropping the pins does not
buffer a GC root. Both the object owner and the full helper module now forbid
unsafe code.

Native back-edge and recursion polls call a safe helper at the same countdown
interval. The current execution keeps the active timer's shared state alive and
reads its atomic expiry flag. The signal check observes the pending flag without
clearing it, so delivery stays at the interpreter safepoint. JitCtx no longer
stores pointers to objects or flags. The generated entry still takes a scalar
slot buffer and a context by address, and converting and invoking its machine
code pointer still require unsafe Rust.

Both macOS and Linux pass 339 heap-shadow tests, the three optimized shared-JIT
cache tests, 284 warm HTTP responses, and all 19 JIT fixtures against pinned PHP
in both execution modes. macOS also passes 1033 workspace tests (two ignored),
all 1135 CLI differential cases, and the reduced and minimal JIT checks.
An actual SIGALRM and execution timeout produce byte-identical merged output
and exit status in both modes on both systems. The native run records one
function entry and one deopt in each probe. Both release builds are warning-free.

In nine alternating macOS samples per version at the same executable path, the
median nanoseconds per iteration rise from 1.156 to 1.402 for the empty loop,
2.538 to 5.090 for property reads, 3.235 to 7.128 for property writes, and
172.77 to 186.27 for standalone scalar calls. The probes verify JIT entry and
zero deopts. These local measurements show a material native property cost.
The benchmark does not isolate object lookup from changes to interrupt polling.
The release binary is restored and its hash verified after measurement.

#### Owned symbol index and bundle images

Checkpoint 60 removes the mapped backing pointer, raw slice construction and
handwritten Send/Sync from the symbol index. The index and bundle now forbid
unsafe code. Loading creates one immutable process snapshot. Within a bundle,
the embedded index and assets borrow ranges of the same owned bytes. For an
embedded executable, the loader reads the trailer and then just the payload
from the existing file descriptor. Ordinary executable startup still reads
only the trailer for detection. Checksum and format validation still apply
before publishing a new image. An opened index remains usable after the source
file is truncated. File snapshot allocations are excluded from the PHP heap,
as the former OS mapping was.

The change exchanges file-backed pages for private process storage. Within one
process, workers share the same snapshot. In nine alternating macOS runs per
version, each artifact was about 16 MiB. CLI launch medians changed from 32.75
to 32.98 ms for the index and 28.19 to 28.96 ms for a standalone archive. Peak
RSS medians increased by 144 KiB and 320 KiB respectively. Both PHP-visible
heap tuples were identical to checkpoint 59, including a 2 MiB real peak.
These single-process measurements do not measure aggregate proportional memory
use across separate processes. Full samples are in `target/safe-kernel/stage60-open-perf.log`.

macOS passes 339 heap-shadow tests, 1033 workspace tests (two ignored), seven
optimized CLI tests covering the index, bundle and reload, all 1135 CLI
differential cases, 284 warm HTTP responses and all 19 JIT fixtures in both
modes. The minimal runtime and reduced feature checks are warning-free, as is
the optimized CLI build. Linux passes 339 optimized heap-shadow tests, six
optimized index, reload and bundle tests, and 284 warm HTTP responses. The
Linux release build has zero warnings.

#### Owned foreach and error-silence buffers

Checkpoint 61 moves the frame's foreach iterator list and error-silence stack
from allocator-observed Vec storage to the same typed capacity owner already
used for pending calls. The 304-byte frame and each element's stride stay the
same. Each buffer allocates its descriptor only on first use, and only its
payload capacity counts toward the PHP heap. Frame clone reserves its own
capacity before cloning child values.

Iterator removal moves the owner to its caller without dropping it. Retain
preserves the existing removal order and retains capacity. The JIT's
remove/restore sequence, generator and Fiber frame transfers, GC iterator
tracing, and error reporting restoration all use the same operations as
before. The new frame test checks clone, parking, removal, retain, stack pop,
final release, and equality between the ownership and allocator counters.

The outer VM stack and Fiber's parked frame stacks still use allocator-observed
capacity. Their split, append, parking, and suspended snapshot paths are a
separate migration. Independent owner tracking must follow both allocations
when a frame stack splits. The iteration payloads inside the transferred
frames keep their current tickets.

macOS passes 340 heap-shadow tests, 1034 workspace tests (two ignored), all
1135 CLI differential cases, 284 warm HTTP responses, 19 JIT fixtures in both
modes and 15 focused foreach/generator/Fiber fixtures in both modes. The
optimized CLI, minimal runtime and reduced feature checks have zero warnings.
Linux passes 340 optimized heap-shadow tests, 284 warm HTTP responses, all
19 JIT fixtures and the same 15 focused fixtures in both modes. The Linux
release build has zero warnings.

Nine alternating rounds on macOS, using the same executable path in
interpreter mode, measured median ns per iteration of 82.23 → 80.28 for long
foreach, 627.23 → 625.29 for Fiber switches, 1366.9 → 1365.9 for generator frame
transfer, and 177.61 → 175.27 for scalar calls. The short foreach call, which
allocates an iterator buffer in each call frame, rose from 349.66 to 374.33 ns
(+7.1%). No general performance claim is made from these probes. Raw
samples are in `target/safe-kernel/stage61-perf.log`.

#### Owned live and parked frame stacks

Checkpoint 62 gives the VM's live stack and Fiber's saved and caller stacks
explicit capacity owners. Splitting retains the source buffer and attaches a
separate ticket to the exact tail allocation. Rejoining passes the original
standard-library consuming iterator to Vec, preserving its growth
specialization. The source ticket survives until its physical buffer is freed
and destination growth is recorded. Trace unsplicing uses the same std
collection behavior for each borrowed prefix. Parked fields reuse their
descriptor after a transfer and retain the original Vec field stride.

A shadow test compares capacity and PHP heap traces against ordinary Vec
operations for frame-sized elements. It covers empty and nonempty splits,
prefix extraction from a consuming iterator, destination growth, and final
release, including the test-only raw allocation mode. The first test compared
different inferred element widths and misattributed the difference to a raw
marker. The corrected test pins both lanes to 304-byte elements. The macOS
release probe with a twenty-frame Fiber recursion matches checkpoint 61
byte for byte for the suspended, parked, resumed and released states, with
a 539372-byte charged peak and 2097152-byte real usage in both versions.

Transient reflection snapshots still use the existing plain Vec representation.
The VM pointer and yielder used during native stack switches remain separate
from these frame-buffer transfers.

macOS passes 341 heap-shadow tests, 1034 workspace tests (two ignored), all
1135 CLI differential cases, 284 warm HTTP responses, 19 JIT fixtures in both
modes and 15 focused foreach/generator/Fiber cases in both modes. The
optimized CLI, minimal runtime and reduced feature checks have zero warnings.
Linux passes 341 optimized heap-shadow tests, 284 warm HTTP responses, all
19 JIT fixtures and the same 15 focused cases in both modes. Its release
build has zero warnings.

In nine alternating interpreter-mode samples on macOS, median Fiber switch
time rises from 643.06 to 716.10 ns (+11.4%) and generator frame transfer
from 1417.4 to 1491.8 ns (+5.2%). Scalar calls change from 179.47 to 181.25 ns,
long foreach from 78.01 to 79.06 ns and short foreach calls from 380.49 to
394.21 ns. These measurements include both the explicit ownership cost and the
still-active transitional allocator. They do not isolate those costs or
establish a general regression bound. Raw samples are in
`target/safe-kernel/stage62-perf.log`.

### 6. Remove cross-stack VM/yielder pointers

Native-stack suspension currently retains Rust call chains, including builtin
and destructor callbacks. Saving PHP frames alone does not replace that contract.

First prototype an owned-state transfer with a scoped execution wrapper: a boxed
VmState belongs to exactly the running wrapper, a suspended wrapper holds None,
and resume/suspend explicitly transfer ownership of that box. Each coroutine's
wrapper borrows its Yielder directly from the coroutine entry closure rather
than storing a raw yielder pointer in FiberData. Safe VM operations must end
field borrows before switching; the preceding slot/argument work establishes
that prerequisite. This may retain native stacks without a full CPS rewrite.
Prove nested/out-of-order switches, ordinary and GC fibers, panic/disposal paths,
stack/error-reporting restoration and all C callback captures. In particular,
foreign callbacks must reach the currently active wrapper and reject an inactive
one; do not assume a pointer captured by an earlier foreign call stays active.

Checkpoint 63 adds a test-only executable prototype using the real Vm as the
owned state. The active stack owns Box<Vm>, a transfer packet moves it through
corosensei's safe API, and the child wrapper borrows its Yielder directly.
Suspended wrappers own no VM. A request-local recovery cell returns the state
during a running child's unwind, while force-unwinding a suspended child
does not use the cell. Tests resume a child after its original resumer
finishes, observe active/inactive wrapper tokens, and recover or cancel after
panic. The prototype does not execute PHP as part of a coroutine or prove C
callback aliasing. Production Fiber still uses its original raw transfer.

Native ABI registration now obtains the request ID and current argument-store
identity from the incoming Rust borrow, before creating the pointer for the
foreign callback. The actual foreign callback still uses the existing context
validation, including rejecting busy handles and matching the top frame on
out-of-order resumes. The next integration must also reject an inactive
wrapper before touching its frame stack. A token can provide that check, but
the production request container and adapters still need to carry and preserve
the activation lifetime.

On macOS, 343 heap-shadow tests and 1036 workspace tests pass (two ignored).
The eight optimized native CLI tests pass. The workspace also exercises the
engine's eighteen native C tests, including out-of-order Fiber resumption and
abandoned stacks. All 1135 CLI differential cases, 15 focused fixtures in both
modes, and 284 HTTP responses match the pinned PHP reference. The optimized
build and reduced feature check have zero warnings. Linux passes 343 optimized
heap-shadow tests, eighteen optimized engine C tests, eight optimized native
CLI tests, the same fifteen focused fixtures, and 284 HTTP responses. Linux
compiler logs have zero warnings.

Checkpoint 64 splits production Vm into an execution wrapper and a separately
owned VmState. The wrapper holds an optional box. Constructing the box does
not charge the PHP heap, while initialization of its fields keeps its normal
accounting. Dropping an empty wrapper neither tears down the request nor
invalidates its native handles. The VM test moves a request to a different
wrapper, drops the empty wrapper and successfully executes PHP through the
new one. The native extension ABI checks whether the registered wrapper is
active before inspecting its frame list or accessing request state, including
during panic recovery. Production Fiber still uses the previous switch
protocol.

On macOS, 344 heap-shadow tests, 1037 workspace tests (two ignored), and eight
optimized native CLI tests pass. All 1135 CLI differential cases, 15 focused
fixtures in both modes, and 284 cross-request HTTP responses match the pinned
PHP reference. A separate comparison against checkpoint 63 preserves the
reported usage and peak before, during and after a suspended Fiber. In nine
alternating interpreter-only benchmark runs, the Fiber switch median rose
from 716.16 to 741.54 ns (+3.5%). Generator frame transfer improved by 1.6%.
The three call and foreach controls moved by 0.3% to 1.6%.
Linux passes 344 optimized heap-shadow tests, 18 engine native C tests, eight
native CLI tests, the same 15 dual-mode fixtures, and 284 cross-request HTTP
comparisons. Both systems' recorded builds have zero compiler warnings.

The libxml adapter cannot inherit a request-entry TLS pointer once the state
moves between wrappers. XMLReader and DOM callbacks use that binding even
when the reader operation does not set its own guard. XMLWriter and XSL can
also install nested guards across callbacks. Production activation must route
the C bridge to the current live wrapper on entry, resume and cancellation,
including when a different Fiber resumes an outstanding callback. This is
separate from passing state through the coroutine, which needs no VM pointer.
Two suspended XSLT conversions expose this requirement independently of the VM
split. Resuming the first conversion while the second is suspended can select
the second conversion's PHP callback table. Finishing the first can also
clear the native error handler that the second still uses. Both behaviors
reproduce on checkpoint 63. The pinned PHP reference uses each conversion's
own callback registrations and reports diagnostics for both conversions.
DOMXPath evaluations exhibit the same callback-table mismatch on the same
schedule. The native transform and XPath contexts can carry their own callback
data.

Checkpoint 65 gives each DOMXPath evaluation and XSLT transformation its own
callback data through the native context. Both C trampolines can find their
registered callbacks after resuming out of order. Rust XPath result conversion
receives the evaluation state as a reference, and cleanup removes the evaluation
by context identity. The two regression fixtures register different callbacks
in each Fiber and now match the pinned reference in both CLI modes. The XSLT
generic diagnostic handler still needs separate ownership and activation work.
The macOS release passes all 1137 repository CLI cases and all 48 DOM and XSL
fixtures in both modes. The pinned XSL and XPath PHPT comparison has the same
verdicts as checkpoint 64 (106 passed, one failed, two skipped, one stale).
The workspace compiles with default features and with only libxml enabled for
the CLI. The Linux release passes the same 48 DOM and XSL fixtures in both
modes and matches all 284 cross-request HTTP responses. Compiler logs on both
systems have zero warnings.

Checkpoint 66 attaches libxslt transformation diagnostics to the live
transform context. The C shim formats variadic messages and delivers fragments
to that transform's Rust buffer. The buffer borrow ends before PHP diagnostics
run, so an error handler can suspend while the fragment and the native context
remain alive. Both default warnings and suspending PHP error handlers now
match the pinned reference when two transforms resume out of order. Stylesheet
import and libxml's generic fallback still use the existing ambient route.
On macOS all 1138 CLI cases pass. Both CLI modes agree with the reference on
49 tracked DOM and XSL fixtures and the two diagnostic probes. The pinned
XSL and XPath PHPT results agree with checkpoint 65, including the same
existing failure and stale expectation. The full and libxml-only compile
checks pass without warnings. The Linux release also passes the diagnostics
and DOM/XSL fixtures in both modes and all 284 HTTP comparisons.

Checkpoint 67 transfers the boxed request state in the production coroutine
packet. Each native stack owns a separate VM wrapper. The resumer recovers
the state from its child on unwind, restores its frame and execution state,
and then propagates the panic. Regular fibers and GC destructor fibers use
the same suspend path. A child wrapper transfers its state before returning
and skips request teardown. The remaining raw yielder is stored only in the
current stack's wrapper, outside the request packet.

Ambient C callback routes are cleared on departure and restored when their
native stack resumes. A child installs its own XML I/O route. ZIP callback
registration stores the callables, and archive release binds the VM for the
current operation. A stream that holds the final archive reference uses
the resource close path to run release callbacks with the active VM.

On macOS, 345 heap-shadow tests, 18 engine native-extension tests, eight
CLI native-extension tests and 1140 CLI differential cases pass. The 120
pinned Fiber PHPT cases give the same verdicts as checkpoint 66, with 116
passes and the same four failures. All 284 HTTP responses match. The Fiber
heap probe preserves usage, peak and real usage across suspension. In nine
alternating interpreter-only trials, median Fiber switch time increased
from 738.24 to 791.42 ns (+7.2%). Four call, generator and foreach controls
changed by at most 1.3%.
The Linux optimized release passes the Fiber, XMLReader, ZIP and XSL
diagnostic probes in both modes, 18 engine and eight CLI native-extension
tests, and 284 HTTP response comparisons. All 24 pinned ZIP callback and
stream PHPT cases pass before and after the change on macOS.

Checkpoint 68 borrows the coroutine's yielder for the lifetime of its
stack-local VM wrapper. Only a child activation carries a yielder and its
panic recovery slot. The owned packet still carries the boxed request state.
The Fiber module now forbids unsafe Rust, and uses the existing cached OS
page-size query for stack sizing. Root VM constructors return wrappers without
stack borrows. C callback adapters store opaque userdata addresses and
reconstruct a VM borrow only within the existing native invocation scope.
macOS passes all 1140 CLI differential cases, 345 heap-shadow tests,
26 native-extension tests and 284 HTTP comparisons. The Fiber heap probe
matches checkpoint 67 byte for byte. The same 116 Fiber PHPT cases pass,
with the same four pre-existing failures. The default and reduced feature
checks, including libxml-only, have no compiler warnings. All 24 pinned ZIP
callback and stream PHPT cases still pass.
In nine alternating interpreter-only trials, median Fiber switch time moved
from 796.10 to 789.53 ns (−0.8%). The four control medians varied by up to 2.9%.
On Linux the optimized release passes the targeted Fiber, ZIP, XMLReader and
XSL cases in both modes, 26 native-extension tests and 284 HTTP comparisons.

Checkpoint 69 enforces `deny(unsafe_code)` throughout the VM. Its local
exceptions cover the OS stack-bound queries and stdout descriptor probe.
The process-wide CTYPE initialization uses the locale adapter's lock, and
Linux mapping-file parsing remains under the VM lint.

The syntax cache derives its retained storage charge from the AST's owned
vector capacities and boxed nodes. It preserves the cache budget's existing
per-allocation overhead and shared root charge. Recursive AST edges are
walked on an explicit work stack, and parse temporaries never contribute to
the retained charge. The new regressions compare against the legacy allocator
on representative parsed trees and exercise a 20,000-level expression with
spare byte capacity. Compiled-template retention still uses the allocator
observer.

macOS passes 1040 workspace tests (two ignored), 346 heap-shadow tests,
1140 CLI differential cases and 284 HTTP comparisons. The reduced feature
check and the focused interpreter and JIT comparisons also pass.
In seven alternating loopback trials of 50 distinct closure-heavy scripts,
with JIT disabled, median per-request batch time was 2.671 → 2.407 ms on the
cold pass and 1.355 → 1.341 ms on the warm pass.
Linux passes the optimized deep-AST test, 346 heap-shadow tests, the same
35 focused comparisons in both CLI modes, and 284 HTTP comparisons.

Checkpoint 70 extends the iterative retained-storage walk to compiler
templates and their cache entries. It charges the retained source, bindings,
dependency records and template-owned buffers by capacity. Inline values and
template IDs add no separate allocation charge. The runtime cache keeps its
existing filename and entry metadata charge. Index construction freezes
templates without walking their budget because it never uses that measurement.

The test allocator observed 9019 bytes on the first freeze of the test
template. A repeated freeze and a separate release measurement both yielded
8827 bytes, exactly matching the owned walk. The 192-byte first-use
allocation outlived the entry. Both production cache paths now calculate
retained storage without allocator traffic observation. The observation
helper and its thread-local meter compile only for tests. The allocator hook
still accounts unmigrated request-visible allocations.

macOS passes 1041 workspace tests (two ignored), 347 heap-shadow tests,
1140 CLI differential cases, 284 HTTP comparisons and 35 focused cases in
both default and interpreter-only modes. The reduced all-target check passes.
The single-file bundle test passes after rebuilding the minimal runtime.
Seven alternating loopback trials with 50 distinct closure-heavy scripts and
JIT disabled give median per-request batch times of 2.425 → 2.440 ms on
the cold pass and 1.342 → 1.369 ms on the warm pass.
Linux passes the same 284 HTTP comparisons and 35 focused cases in both
modes, the optimized deep-AST test and 347 optimized heap-shadow tests.

Checkpoint 71 gives temporary array callback arguments their own request
allocation leases. `array_map`, `array_filter`, `array_reduce`, `array_walk`,
the array search callbacks and user comparators pass these buffers to the
existing positional call preparation. Fixed argument arrays allocate once at
their original capacity. Multi-array map keeps exact column capacity and
pads shorter input arrays with `Null` as before. The no-callback map path
consumes the same owned column into the output array. A shadow test matches
the old allocation charge through partial consumption and final release.

The 720-byte callback fixture matches PHP in both JIT modes, including
by-reference walk and two Fiber suspensions. Five warmed memory traces
match the previous build's peak and retained deltas. In seven alternating
trials of 3000 operations with JIT disabled, median time changes from
39.446 to 41.504 ms for dual-array map and from 152.525 to 159.463 ms for
user sort. These samples measure 5.2% and 4.5% increases. The request
allocator hook still serves other allocations.

macOS passes 1042 workspace tests (two ignored), 348 heap-shadow tests and
the reduced all-target and formatting checks. It matches all 1140 CLI
differential cases and 284 HTTP comparisons.
The 851-case pinned array PHPT run recorded 827/15/9/0 on the previous
build and 826/16/9/0 on this one. The only verdict change was
`array_rand_basic1.phpt`, which prints unseeded random keys. Both builds
mismatched only the generated integers on individual reruns.
Linux passes the callback and five memory comparisons against its own
baseline, all 284 HTTP comparisons and 348 optimized heap-shadow tests.

Checkpoint 72 executes straight-line integer leaf functions through a safe
compiled instruction sequence. The existing JIT analysis supplies typed slots
and definition masks. This backend admits assignments and checked addition,
subtraction and multiplication. Overflow leaves the destination slot untouched
and returns the original opcode to the existing interpreter resumption path.
The result and all intermediate slot words stay in Rust values with checked
indexing. The integration test proves this backend is used and compares the
result of an overflow after a local write against interpretation.

Process-wide cache entries can own either checked instructions or native
code. The shared compiler starts lazily when an entry needs native code.
Functions and loops outside the checked subset still use the existing native
backend and its code owner. The native reload test uses an integer XOR so it
continues to exercise retention across a native compiler failure.

All 19 JIT cases and two integer overflow probes match the PHP reference in
both modes on macOS. With four HTTP workers, 34 responses match the reference
before and after SIGHUP. The process compiles one shared artifact, records 32
cache hits, clears the old entry on reload and compiles the updated entry once.
In seven alternating trials of 300000 warmed dynamic calls, median elapsed
time is 68.099 ms with the previous native backend, 69.158 ms with the checked
backend and 82.304 ms with interpretation. Both compiled runs execute 300009
compiled function calls including warmup, with zero OSR loop entries.
macOS also passes 1043 workspace tests (two ignored), 349 heap-shadow tests,
the reduced all-target and formatting checks, all 1140 CLI differential
cases and 284 HTTP comparisons.
Linux passes the same 21 focused cases in both modes, the four-worker reload
probe, 284 HTTP comparisons and 349 optimized heap-shadow tests.

Checkpoint 73 carries request allocation ownership through dynamic positional
calls, closure invocation and binding, Fiber startup, and shutdown callbacks.
Dereferenced copies in `call_user_func` and `forward_static_call` keep the
old minimum capacity for short nonempty lists and the snapshot before
callable resolution. The two closure paths that forward names still use the
existing named argument handling. The shutdown list uses the existing
`ValueBuffer` for its arguments, preserving its charged entry layout and
retaining the original snapshot until request cleanup. Its invocation clone
keeps the pending memory-limit check at the same call boundary.

On macOS, 14 focused cases match PHP in both modes, including named and
positional forwarding, Fiber suspension, shutdown registration reentry and
shutdown memory limits. Five warmed memory traces match the previous build.
Seven alternating JIT-disabled trials measure a median of 99.368 → 102.047 ms
for 150000 dynamic calls and 93.995 → 94.172 ms for 10000 Fiber starts.
macOS passes 1044 workspace tests (two ignored), 350 heap-shadow tests,
the reduced all-target check and formatting. All 1140 CLI differential cases
and 284 HTTP comparisons match the pinned reference.
Linux matches the same 14 cases in both modes and 284 HTTP comparisons, and
passes 350 optimized heap-shadow tests. The five memory traces also match its
own previous build exactly.

Checkpoint 74 gives `str_split` explicit owners for its temporary result list
and copied byte slices. The list keeps the exact-size allocation before the
first chunk, then transfers into the packed result. An experimental release
without the custom allocator reproduced nine of ten focused memory cases
before this change. The remaining case, `oom_report_includes_header.php`,
reported 2097152 instead of 16793600 bytes with exit 255 on macOS. With the
owned split buffers, all ten cases match the pinned PHP output and exit
status even in that experimental build.

The same experiment identifies other gaps. Request live usage at the start
of a sample is lower by 476 bytes. The difference stays constant through
string growth, array allocation and copy-on-write, then increases by 36896
bytes after JSON encoding. By the serialization checkpoint the peak differs
by 320252 bytes. The production allocator remains registered, and the
temporary diagnostic change is reverted after each build.

The normal macOS build matches six pinned `str_split` PHPT cases and four
focused cases in both modes, including embedded NUL, invalid UTF-8,
the partial final chunk and the OOM diagnostic. The 1024-chunk live, peak
and released usage deltas are unchanged at 90216, 110592 and 0 bytes.
In seven alternating trials of 1500 splits into 511 one-byte parts with JIT
disabled, the median increases from 37.039 to 42.985 ms (16.1%).
The macOS build passes 350 heap-shadow tests, formatting, all 1140 CLI
differential cases and 284 HTTP comparisons.
Linux matches the same four optimized comparisons in both modes, including
its page-aligned OOM diagnostic, and reproduces the same three memory deltas.

Checkpoint 75 gives the PHP `json_encode` output an owned byte buffer and
transfers its allocation to the returned string. The encoder preserves its
growth, truncation, error paths and callback control flow. Its public Rust
helper still returns `Vec<u8>` through the same encoding logic.

In the temporary no-allocator-hook comparison before tuning, the encoder
recovers 36864 bytes of live usage. Apart from the 476-byte startup difference, the JSON
encoding phase leaves a 32-byte live difference in this sample. The later
serialization peak difference falls from 320252 to 283388 bytes. All ten
finite memory comparisons still match the pinned reference. The temporary
build is archived, and normal allocator registration is restored.

The final buffer path keeps in-capacity writes inline and handles growth in
a cold routine. With JIT disabled, seven alternating trials of 1000 JSON
encodes of 4096 integers have median times of 129.442 → 132.252 ms (+2.2%).
The first owned implementation without this tuning measured 129.986 →
144.719 ms. The normal heap trace matches the preceding build byte for byte.
All five focused cases match PHP in both modes, including invalid UTF-8,
partial results and a suspended `JsonSerializable` callback. The 97 pinned
JSON PHPT verdicts match the preceding build exactly (91/6/0/0).
macOS passes 350 heap-shadow tests, formatting, 1140 CLI differential cases
and 284 HTTP comparisons.
Linux passes the same five focused comparisons, exact heap trace and 284
HTTP comparisons with the optimized build.

Checkpoint 76 gives the main PHP serializer an owned byte buffer and gives
its array snapshots explicit allocation owners. JSON and serialization share
the same byte output operations. The public Rust sequence encoder and
`ser_value` still accept a `Vec<u8>`. Snapshot growth, reference handling and
callback order remain tied to the existing operations.

In the no-allocator-hook experiment, a round trip through a 5000-integer
array now differs by 48 live bytes and 68 peak bytes during serialization.
The previous peak gap was 401252 bytes. The separate unserialize peak gap
remains 147696 bytes. The ten finite memory comparisons match the reference
again, and the normal allocation hook is registered in the working tree.

The normal macOS heap trace matches the preceding build. All 12 focused
cases match PHP in both modes, including references, binary data and a
suspended serialization callback. The 169 pinned PHPT verdicts match exactly
(168 passed, one skipped). Seven alternating trials of 1000 serializations
of 4096 integers with JIT disabled move the median from 98.766 to 78.559 ms.
macOS passes 350 heap-shadow tests, formatting, 1140 CLI differential cases
and 284 HTTP comparisons.

Linux passes the same 12 focused cases, exact normal heap trace and 284
HTTP comparisons with the optimized build.

Checkpoint 77 owns the decoder's insertion-ordered reference table and the
copied input buffer used by its multi-value entry point. The reference table
keeps its original field width and its index, invalidation and release rules.

The no-allocator-hook phase comparison restores 69632 bytes of unserialize
peak usage. On the 5000-integer sample, the normal peak delta is 846396 bytes;
the experimental delta rises from 698700 to 768332 bytes. Its remaining
peak gap is 78064 bytes. The encoder figures and all ten finite differential
cases remain unchanged. The normal allocator registration is restored.

The normal macOS heap trace is unchanged. All 12 focused comparisons match
PHP in both modes. The 169 pinned PHPT verdicts remain identical (168 passed,
one skipped). Seven alternating JIT-disabled trials of 300 decodes of 4096
integers measure median times of 210.069 → 216.242 ms (+2.9%).
macOS passes 350 heap-shadow tests, formatting, 1140 CLI differential
cases and 284 HTTP comparisons.
Linux passes the same 12 optimized comparisons, exact normal heap trace
and 284 HTTP comparisons.

Checkpoint 78 owns the unserialize identity sets used for membership checks
during parsing and fixup. The sets keep their previous field width and use
hashbrown's reported allocation size. The accounting records a replacement
before retiring its predecessor. A shadow test matches the old standard
library set's live and peak charges through 5000 insertions and duplicates.

The no-hook decoder peak gap for the 5000-integer sample falls from 78064 to
240 bytes, recovering 77824 bytes. The mixed JSON and serialization sample
has a 764-byte peak gap, including the 476-byte startup difference. All ten
memory comparisons still match the reference. The temporary allocator change
is reverted after the experiment. The same experimental executable also
matches all 23 local memory cases, including native GC and shutdown cases.

The normal macOS build retains the exact heap trace, matches all 12 focused
cases in both modes and preserves all 169 pinned PHPT verdicts (168 passed,
one skipped). Seven alternating JIT-disabled trials of 300 decodes of 4096
integers measure median times of 193.240 → 195.577 ms (+1.2%).
macOS passes 351 heap-shadow tests, formatting, 1140 CLI differential cases
and 284 HTTP comparisons.
Linux passes the 12 focused comparisons in both modes, the exact heap trace,
the optimized identity-set growth test and 284 HTTP comparisons.

The isolated macOS no-hook build passes 1137 of 1140 local CLI comparisons
and all 284 HTTP comparisons. The three CLI mismatches are
`dom/replaced_tree_is_freed.php` (the wrapper drop is absent from the
reported release delta), `output/rewrite_var_memory.php` (the 60 MiB URL
encoding request no longer triggers the reference fatal), and
`php_src_lang/standard_8514_shutdown_oom.php` (the subprocess reaches the
harness deadline). The latter subprocess was stopped after the timeout.
The normal build passes all three. Global allocator interception remains
enabled in the normal build while these allocation paths are migrated.

Checkpoint 79 extends the checked integer leaf executor to one forward
conditional jump with two returning paths. Signed integer comparisons produce
Boolean slots. The executor chooses a single path, and checked overflow
resumes at the original arithmetic opcode with the analyzer's existing
writeback mask. The runtime test verifies the checked artifact directly and
exercises overflow in both arms before another successful call.

In seven alternating macOS trials of 300000 warmed calls, the branch
sample takes 68.090 ms in the prior native backend, 69.971 ms in the
checked executor (+2.8%), and 91.215 ms in the interpreter. The existing
straight-line sample takes 71.759 → 72.693 ms (+1.3%). Each compiled sample
records 300009 function entries with no loop OSR or deoptimization.

macOS passes 26 focused cases in both modes, 352 heap-shadow tests,
1046 workspace tests (two ignored), the reduced build, all 1141 CLI
differential cases and 284 HTTP comparisons. The branch-specific process
cache test compares 34 responses to PHP, verifies 32 hits across four
workers and confirms recompilation after reload.
The optimized Linux build also passes all 26 focused cases in both modes,
352 heap-shadow tests, the four-worker cache test and 284 HTTP comparisons.

Checkpoint 80 gives URL encoding an owned byte buffer for its threefold
initial request and its shrink to the encoded length. The PHP string result
keeps the buffer owner. DOM's Rust document reference and node wrappers
record their original allocation requests until their payloads have dropped.
The shutdown callback list uses the existing control buffer to own the
outer payload, including callbacks with no bound arguments.

On macOS the normal build reproduces all three original heap traces, passes
13 focused output and URL cases in both modes, and reports the two original
shutdown OOM fatals with exit status 255. The 352 heap-shadow tests pass.
All 1055 URL, HTTP query, output and DOM PHPT verdicts match the preceding
build (991 passed, four failed, 60 skipped). The normal build also matches
all 1141 CLI cases and 284 HTTP responses. Seven alternating trials of 5000
pairs of URL encodes with JIT disabled measure median times of
19.033 → 17.747 ms for the sampled strings.
The optimized Linux build passes the same 13 focused tests in both modes,
reproduces all three original heap traces and both shutdown fatals, and
matches 284 HTTP responses.

With allocator interception temporarily disabled, URL encoding again
reports the exact 62930944-byte fatal and exit status 255 on macOS. The DOM
release probe improves from -184 to -12 bytes, while the ordinary build's
trace remains byte-identical. The shutdown queue accounts for 3687936
of the 15618816 live bytes measured after 25000 callback registrations.
The isolated shutdown child reports its first fatal but reaches a 35-second
deadline before the second. Source and normal executable are restored after
the experiment. The remaining object and closure allocations are still
needed to remove interception from production.

Checkpoint 81 assigns the original 216-byte object-header request to each
Rust object owner. The first weak observer moves the charge into a shared
descriptor while keeping strong references and optional weak handles
pointer-sized. The final weak handle releases the physical header before
retiring the charge. The descriptor itself is Rust bookkeeping. The
original design that retired at the end of the strong payload lifetime
failed the existing reference and cycle accounting comparison. The shared
design passes that comparison and all 353 macOS heap-shadow tests, including
a dedicated final-weak release test.
The ordinary optimized macOS build retains the exact DOM and shutdown heap
traces and reports the two reference shutdown OOM fatals with exit status 255.
With interception disabled, the three previously failing cases now match
their PHP verdicts. The DOM release probe reports a positive 236-byte delta,
and shutdown reports both fatals with exit status 255. The sampled queue
of 25000 callbacks accounts for 9887936 live bytes, compared with
15618816 in the ordinary build. The regular source and executable are restored
after this comparison.
The isolated no-hook executable matches all 1141 local CLI cases and 284
HTTP responses. This comparison leaves the ordinary registration enabled.

Across seven alternating macOS trials with JIT disabled, 150000 simple
object lifetimes take 17.123 → 18.086 ms (+5.6%). A separate sequence of
30000 object lifetimes with weak-reference creation and reads takes
31.127 → 33.426 ms (+7.4%).

The normal macOS build passes 1046 workspace tests (two ignored), the reduced
configuration, all 1141 local CLI comparisons and 284 HTTP comparisons.
1476 of 1478 selected GC, weak-reference, generator, closure, DOM and PDO PHPT
verdicts match the preceding build. The two initial DOM differences pass and
intermittently exit with signal 5 on both builds in alternating reruns.
Linux passes 15 focused comparisons in both modes, the exact DOM and shutdown
heap traces, both shutdown fatals, 353 optimized shadow tests and 284 HTTP
comparisons.

The follow-up closure probe separates 25000 ordinary objects, empty closures
and closures with one captured value. Beyond the ordinary-object difference,
an empty closure loses 208 modeled bytes with interception disabled. Its old
64-byte payload, 208-byte shared function allocation and 48-byte static table
account for 48, 120 and 40 modeled bytes, respectively. One 16-byte capture
slot adds 24 modeled bytes. These measurements identify the next owners to
migrate before changing the normal allocator registration.

The wider allocator experiment compares 9439 PHPT verdicts for the same
normal and no-hook builds. Twenty change. Zend changes from 5270/32/130/0
to 5265/36/130/1, standard from 3279/108/520/5 to 3277/110/520/5, and output
from 75/0/20/0 to 74/1/20/0, in pass/fail/skip/stale order. The no-hook
Zend repeats confirm the two missing `SplFixedArray` fatals, a recursive
Fiber timeout in `gh19983`, and a differing named-argument backtrace OOM
diagnostic. The hard-limit compilation fixture exits 137 in PHP while the
experimental run exits 0, which the runner reports as stale. Other changed
verdicts include known random fixtures and further file, string and output
OOM cases. Production allocator interception stays enabled.

Checkpoint 82 tracks the closure payload and function static-variable table
with their original allocation requests. The table keeps a pointer-sized
shared handle and uses an owned value buffer for its slots. Real closures
still duplicate variable tables, and fake closures still share their source
function's table. Template binding and preload hydration keep the table
identity and request lifetime they previously used.

The regular build keeps the exact heap traces for 25000 objects, empty
closures and single-capture closures in both JIT modes. Without interception,
the empty-closure gap falls from 5468736 to 3268496 bytes and the
single-capture gap falls from 6068736 to 3268496 bytes. After 25000 shutdown
registrations, the experimental live usage rises from 9887936 to 12088176
bytes, compared with 15618816 in the normal build. Both builds still
match the pinned shutdown comparison with two fatals and exit status 255.
The experimental DOM and all 13 focused URL/output cases remain exact.
The 353 macOS heap-shadow tests pass. The normal allocator source and
executable are restored after the experiment.
On macOS, all 689 closure, static-variable and reflection PHPT verdicts
match the preceding build (677 passed, four failed, eight skipped).
1046 workspace tests pass (two ignored) after rebuilding the minimal
runtime profile. The reduced configuration, all 1141 CLI cases and 284
HTTP comparisons pass. In seven alternating JIT-disabled trials of 50000
capturing closure creations and calls, the median is 21.920 → 23.650 ms
(+7.9%).
The optimized Linux build passes 13 focused comparisons in both modes,
the three exact heap traces, both shutdown fatals, 353 optimized shadow
tests and 284 HTTP comparisons.

A direct comparison of cloned and rebound real closures finds a pre-existing
sharing difference in both builds. PHP copies a sole-owned reference's value
when it duplicates the static table. The implementations share that reference
and advance the original counter. Explicitly shared captures and first-class
callable static tables agree in the same probe. This case is queued for a
focused correction.

Checkpoint 83 fixes that closure table copy. A real clone or rebind
copies the value of a sole-owned reference and keeps references shared with
other PHP values. A fake clone shares the source function's static table.
The new differential case confirms independent clone/rebind counters and
preserved shared captures in both modes, with interception on and off.

The same checkpoint gives `SplFixedArray` its original-width value buffer,
preserves detached-tail cleanup order, and transfers copied elements to
packed arrays through the existing owner path. `implode`, `substr_replace`
and `wordwrap` keep their result buffer allocation through string transfer.
Both argument-unpack snapshots keep their original growth and value order.
The six pinned OOM comparisons for these paths pass on optimized macOS with
and without interception. The experimental build also retains the exact
DOM, 13 URL/output and two-fatal shutdown comparisons. The ordinary
source and executable are restored. All 353 macOS heap-shadow tests pass.
The workspace run passed 1,046 tests with two configured ignores. Across
2,244 pinned closure, static-variable, reflection, SPL and string PHPTs,
2,243 verdicts matched checkpoint 82. The only difference was `str_shuffle`,
which compares independently randomized output. All 1,142 local CLI cases
and 284 cross-request HTTP responses match the reference on macOS.

Checkpoint 84 moves ordinary file reads to `File::read` on an initialized
slice. Full reads keep their allocation and short reads copy their exact
length, preserving the existing stream positions, EOF handling, platform
size limits and error notices. `file_get_contents` carries the read buffer
through to the returned PHP string. The plain-file path reports the allocation
directly to the heap model. Filter and wrapper callbacks retain their existing
read path and callback order. The pinned `oom_file_get_contents` fixture now
reports the 12,599,296-byte request and exits 255 with or without the allocator
observer. Checkpoint 83 without interception returned the full file and exited
0 on this fixture. Six focused stream comparisons match the reference, covering
lengths, read errors, wrapper callbacks, filters and the stat cache.
The resource module now denies `unsafe`; its `pclose` call is scoped to that
foreign handle operation. All 353 macOS heap-shadow tests pass.
All 1,143 local CLI cases and 284 cross-request HTTP responses match the
reference. The 1,073 pinned file and stream PHPTs produced five different
parallel verdicts from checkpoint 83. Each has the same outcome in both
builds on serial rerun. This includes the existing `readlink` warning
difference (`Not a directory` versus `Invalid argument`).
On macOS, 48 cached 4 MiB reads took a median 7.481 ms across nine samples,
up from 6.772 ms at checkpoint 83. Both runs produced the same checksum.

Checkpoint 85 executes a contiguous integer loop and its backward condition
as a checked Rust artifact. It keeps the existing live-in guards, loop exit
masks and request-local writeback. Overflow resumes at the original arithmetic
opcode, and interrupt polling runs every 4,096 taken backward edges. The loop
artifact shares the same cache keys and reload generation as native code.
Unsupported loops continue through the existing native backend. Two targeted
unit tests exercise normal exit, overflow resume and exact poll cadence.
All 28 focused PHP fixtures match with JIT enabled and disabled, including
the real timer interruption. The four-worker cache test matches 34 reference
responses and records 32 cache hits before reloading the generation. In a
5-million-iteration test, seven macOS samples give median times of 4.353 ms
for the previous native loop, 32.032 ms for the checked loop and 234.634 ms
for interpretation. The extra dispatch cost in the checked loop remains a
performance target.

Checkpoint 86 recognizes a checked accumulation loop with a positive constant
index step, a loop-invariant bound and distinct slots. It holds the accumulator
and index as Rust locals, then restores every value and temporary needed on
normal exit, overflow or interrupt. If the index addition fails after the sum
addition succeeds, only the already-executed part of that iteration is
committed. A slot-by-slot test checks normal exit, both overflows in the
first and later iterations, and interruption against the stepwise runner.
All 29 focused PHP fixtures and 34 shared-cache responses match the reference
on macOS. Seven interleaved samples of the same accumulation loop give
medians of 4.336 ms native, 32.678 ms stepwise checked, 2.567 ms using local
values and 243.170 ms interpreted. Other checked loops retain the stepwise
executor. All 356 macOS heap-shadow tests and 1,143 local differential cases
pass. Linux also passes all 356 heap-shadow tests, the 29 two-mode fixtures,
34 responses across JIT cache reload, and 284 cross-request HTTP comparisons.

Checkpoint 87 enables `forbid(unsafe_code)` in the AST, lexer, parser and
standalone runtime stub. The all-targets check covers the parser's generated
code. `getimagesize` carries its assembled stream bytes in an owned buffer
through image detection, preserving the shared slice for a native PHAR
entry. The HTML-ENTITIES output handler writes to the same owned buffer type
and passes it directly to the resulting PHP string. Both pinned out-of-memory
cases pass in the ordinary optimized build and with allocator interception
disabled. The newline-free image fixture fails at a 2,113,536-byte request
with exit 255. The output handler exits 255 with an empty output buffer.
All 691 pinned image, EXIF, mbstring and output PHPT verdicts match checkpoint
86. The 356 heap-shadow tests, 1,143 local CLI comparisons and 284 cross-request
HTTP comparisons also pass on macOS.

Checkpoint 88 makes the object handle table report its allocation directly.
The table still retains its capacity when a worker starts a new request.
Explicit ownership preserves the old allocation geometry when that retained
table grows, and preserves the exclusion of buffers allocated while paused.
The bounded Fiber destructor probe has an identical heap trace in ordinary
builds. With interception disabled, it now accounts for growth of 64 bytes
per destructor iteration across the sampled range. Eight requests on a
single worker retain identical object IDs and heap readings across several
table expansions. The original pinned `gh19983` fixture now matches the
reference output and exit 255 with interception enabled and disabled. All
357 macOS heap-shadow tests pass, including a new test that refills the
retained capacity in a fresh request, forces growth and checks the free.
The full macOS workspace suite passes 1,049 tests with two configured ignores.
All 196 pinned GC and Fiber verdicts match checkpoint 87. The 1,143 local CLI
cases and 284 cross-request HTTP responses match the reference. Linux passes
357 heap-shadow tests, eight warm table comparisons and 284 HTTP comparisons.
The Linux `gh19983` probe shows a pre-existing location difference. Both
php-rs builds report line 13 while reference PHP reports line 6. All three
report an 8,388,608-byte request and exit 255.

Checkpoint 89 uses aligned C address structures for asynchronous TCP
connections and UDP or Unix datagram send targets. IPv4 and IPv6 address
construction is safe, with the existing port order, flow information and
scope. A Unix target keeps the previous storage size and zero padding. A
length exceeding that storage is rejected before the socket call. The
pre-existing explicit Unix target behavior is covered against the prior
php-rs build.

`popen` now obtains a private owner for its foreign `FILE` through a safe
constructor. The scoped C calls still duplicate the stream descriptor and
close the handle once. The stream emits warnings before disposing of a
partially opened handle, and retains its existing exit-status conversion.
The macOS build passes the IPv4 and IPv6 asynchronous probes, the focused
Unix target and pipe checks, and all four pinned socket and `pclose` PHPTs.
It also passes all 1,143 local CLI comparisons. Both platforms pass 357
heap-shadow tests and 284 cross-request HTTP comparisons. Linux passes the
four pinned PHPTs and matches the previous build in the TCP fixture that
reports different error numbers from the reference on that platform.

Checkpoint 90 gives each shared opcode array a fixed heap charge for the
original Rust reference-counted allocation. Compiler, interpreter, preload,
and JIT code use the same one-word owner. The charge follows the last strong
reference, and request resets continue to retire charges from earlier epochs.
The reduced build checks the old allocation layout and the full lifetime.
In the ordinary macOS build, the 100-, 500-, and 1,000-class samples preserve
the previous live and peak heap readings. The pinned compilation hard-limit
case still reports a 2,097,152-byte request on line 27 and exits 137, matching
the reference byte for byte. The old symbol index works through source
fallback, including eight preloaded requests. A new index executes its
precompiled template with the indexed source removed. The macOS build passes
358 heap-shadow tests, all seven symbol-index and preload integration tests,
29 two-mode JIT comparisons, 34 cross-process JIT-cache comparisons, all
1,143 local CLI cases, and 284 cross-request HTTP comparisons.

With allocator interception disabled, the live heap grows by an additional
512 modeled bytes per class in the same cohort. Each class retains two method
opcode arrays. The original hard-limit fixture now reaches the 10 MiB soft
limit and exits 255 in that build. The reference reaches the 20 MiB hard
limit and exits 137, so compilation still needs more explicit accounting
before interception can be removed.

Checkpoint 91 keeps the opcode and literal buffers under explicit ownership
from compiler emission through execution and cached template instantiation.
The frozen template and the JIT worker snapshot keep their plain vectors.
The ordinary build preserves the earlier class cohort's live and peak
readings and matches the reference compilation hard-limit diagnostic and
exit 137. All 358 heap-shadow tests pass, including the reduced-provider
check of the original opcode-array charge. The 1,144 local CLI comparisons
and 284 cross-request HTTP comparisons also pass. With allocator
interception disabled, the two methods' opcode and literal buffers add 288
modeled live bytes per class over the previous checkpoint. The large
compilation fixture still reaches the soft limit and exits 255. All ten
previously fixed OOM fixtures pass with interception disabled, including
the recursive Fiber destructor case.

SimpleXML now holds namespace argument strings through the libxml2 call and
immediately releases them. With an explicit empty namespace URI, the new
child stays unbound and records the undeclaration, matching PHP. The focused
case matches the reference serialization and returned views. In a repeated
creation probe, the previous build retained 147,456 bytes over the last
3,072 calls. The new build and the reference both retained zero bytes.
All 166 pinned SimpleXML verdicts are identical to the previous build
(162 passed, two failed and two skipped).
Linux also matches the reference for both pinned fixtures, the SimpleXML
memory probe, 29 two-mode JIT comparisons, and 284 cross-request HTTP
comparisons. All 358 Linux heap-shadow tests pass.

Checkpoint 92 charges class declarations at their shared owner. The linker
borrows the declaration, and native method binding edits the freshly
allocated declaration through its unique owner. The normal class cohort
keeps its previous live and peak readings. The pinned compilation hard-limit
diagnostic and exit 137 still match PHP. All 15 native-extension,
symbol-index, and preload integration tests pass on macOS.
With interception disabled, the class cohort's peak grows by 164 bytes
and the retained readings are identical. The pinned compilation fixture
still reaches the soft limit. All ten previously fixed OOM cases pass.

The checked integer JIT also accepts addition, subtraction and
multiplication assignments to local variables, along with pre- and
post-increment and decrement. An arithmetic overflow resumes at the
original instruction before writing the local or the expression result.
The optimized accumulating loop accepts the usual `for` and `+=` form.
For five million iterations, seven interleaved samples give a median of
3.989 ms in the previous native build and 2.324 ms with checked execution.
The simple counter takes 3.829 ms in the previous native build and
17.370 ms in the stepwise checked runner. A dedicated local counter is
being tested to recover that cost.
The ordinary build passes all 359 heap-shadow tests, 1,145 CLI comparisons,
and 284 cross-request HTTP comparisons.

Checkpoint 93 keeps simple counted OSR loops in local Rust values. The
counter writes its state back on normal exit, arithmetic overflow, and
interruption. Both counted-loop paths poll every 4,096 taken backedges.
In seven interleaved samples of five million iterations, the empty
loop takes 1.829 ms using the local counter and 3.992 ms in the earlier
native build. The accumulation loop takes 2.437 ms and 4.141 ms,
respectively. Integer bitwise operations also use the checked backend.
The timed counter and the idiomatic integer fixtures match PHP in both
execution modes. The native code lifetime test uses a left shift so it
continues exercising the native compiler and cache.

Shared function metadata, linked class entries and their placeholders
now report their allocation at the respective owner. A copied function
gets its own charge and keeps the existing shared metadata independently
alive. The class arena and preloader retain their existing reference-counted
handles. The ordinary class cohort keeps its previous live and peak readings,
and the pinned compilation hard-limit diagnostic still matches PHP.
All 364 macOS heap-shadow tests, 1,146 CLI comparisons, and 284 cross-request
HTTP comparisons pass.
Linux also passes all 364 heap-shadow tests, 284 HTTP comparisons, the
two pinned fixtures, the native-extension and index integration tests,
and the timed counter in both modes.

With allocator interception disabled, the new function and class owners
add 628 modeled live bytes per class in the sampled cohort. All ten
previously fixed OOM fixtures still pass. The compilation hard-limit
fixture still exits at the soft limit. That check precedes class linking,
so the next comparison targets source and declaration buffers retained
during compilation.

Checkpoint 94 keeps source bytes in owned buffers for includes, eval,
autoload and cold symbol-index loads. File reads preserve the original
capacity, including the small EOF probe when the file fills its initial
allocation. The capacity test also covers stale size hints. Compiled
property declarations carry their buffer through compiler emission and
template thaw. Runtime property metadata has a shared owner that preserves
typed-reference source identity and preload remapping.

The ordinary class probe shows the previous heap readings both before
and after linking. The original compilation hard-limit diagnostic
matches PHP byte for byte. A pure integer function with one counted
`for` loop now runs through the checked backend, including an untaken
initial condition, overflow and interruption. The timed fixture matches
PHP output and exit 255 in both modes. For five million iterations,
seven interleaved samples give medians of 3.389 ms in the earlier native
build and 1.690 ms in the checked build.
All 367 macOS heap-shadow tests, 1,147 CLI cases, and 284 cross-request
HTTP comparisons pass. The 945 pinned property-hook, lazy-object and
type-declaration verdicts are identical to the previous build.

With the global allocator hook disabled, all ten previous targeted OOM
cases still match. The original 10,000-class compilation fixture now
matches both the ordinary build and PHP byte for byte, including exit 137
and the 2,097,152-byte request on line 27. A separate pre-link probe with
1,000 classes measures 2,287,688 retained bytes in the ordinary build,
1,658,896 in the previous hook-free build, and 2,178,832 with these
changes. The remaining difference in that diagnostic probe is 108,856
bytes. Record broad suite comparisons separately before changing the
production allocator.

The pinned PHPT replay covers 9,439 cases in each build. Counts below
are in passed, failed, skipped, stale order.

| Suite | Ordinary | Explicit owners |
| --- | --- | --- |
| Zend | 5,271 / 31 / 130 / 0 | 5,271 / 31 / 130 / 0 |
| Standard | 3,278 / 109 / 520 / 5 | 3,283 / 104 / 520 / 5 |
| Output | 75 / 0 / 20 / 0 | 75 / 0 / 20 / 0 |

Recursive Fiber OOM, string explosion OOM and unpack OOM match in the
hook-free replay. Two alternating reruns of both builds at one executable
path match PHP's output and exit 255 for the cyclic-object shutdown OOM
(`bug76846`). Serial reruns of pipe selection (`bug64770`), readlink and touch
match under both builds. The other verdict changes involve the random
constant, float conversion input, array sampling and string shuffling.
This replay leaves existing reference mismatches and skips in place.

Checkpoint 95 compiles the physical allocation observer only in Rust
unit tests. The standard release uses explicit owner accounting, and its
symbol table has no physical observer. The same release matches PHP for
the original compilation hard limit at exit 137 and the ten prior OOM
fixtures. macOS default and reduced-provider builds produce no warnings.
All 368 optimized heap-shadow tests, 1,148 CLI tests, 284 warm HTTP
responses, 33 both-mode JIT comparisons and 15 native extension, index
and preload tests pass. The separate shared JIT cache check matches
34 reference responses and records 32 hits across requests.

The checked integer backend accepts functions with multiple forward
branches. It restores valid locals at the original opcode when an
arithmetic guard fails, as verified by the two overflowing paths in
`checked_integer_forward_blocks.php`. For 200,000 dynamic calls to the
branching function, seven interleaved samples give medians of 44.972 ms
for the previous native backend, 50.206 ms for the checked backend and
64.396 ms for the VM. All three produce the reference checksum.

Linux passes the release build, 368 optimized tests, both pinned PHPT
cases, 33 both-mode JIT comparisons, 284 warm HTTP responses and the
native extension, index and preload tests. The pinned compilation hard
limit matches there as well.

With the same Stage 94 code on macOS, best-of-five measurements in
ns/iteration from the observed to the explicit-only build are 0.25 to
0.24 for the empty loop, 1.19 to 1.18 for calls, 6.81 to 7.30 for array
writes, 7.03 to 6.80 for property writes, 2,918.55 to 2,798.35 for cyclic
GC and 745.85 to 735.31 for Fiber switches. These samples include an
array-write slowdown and refer to this machine and benchmark setup.

Checkpoint 96 moves homogeneous floating-point leaf functions and general
scalar control flow with backward edges into the checked backend. It
preserves float bits across the PHP boundary, including signed zero. A
zero divisor resumes at the original division opcode to raise PHP's
exception. The block executor polls on taken backward edges and uses the
analyzed slot mask for their target. The interrupt regression verifies
the partial sum and the initial condition's contribution to the poll count.

All 370 optimized heap-shadow tests, 1,150 CLI cases, 284 warm HTTP
responses, 35 both-mode JIT cases and two timer comparisons pass on macOS.
Three multi-worker cache integration tests pass, including object methods,
inlined string and associative-array helpers, preload and SIGHUP.
For 200,000 dynamic float calls, the native, checked and VM medians are
48.534, 53.202 and 68.257 ms. For five million iterations of a branching
integer loop, they are 5.654, 83.141 and 280.525 ms. These are seven
interleaved samples per mode with equal PHP checksums. The branching loop
exposes a large gap to native execution and motivates a checked local loop
for the recognized mask-and-accumulate pattern.

Checkpoints 97 and 98 check the operands of mixed integer and float
arithmetic individually and preserve the scalar return type and original
guard location. Read-only string calls use either the encoded length and
first byte or checked execution-local string owners for pairwise queries.
The latter handles binary literals and parameters. An invalid ord()
argument length resumes the original PHP call to emit its deprecation.

The masked branch accumulator uses Rust locals for the index, sum and
predicate. It writes them back before returning, interrupting, or
resuming the opcode that overflowed. At five million iterations the
optimized checked loop measures 5.526 ms and the native loop 5.592 ms in
seven interleaved samples. The earlier general checked loop measured
83.141 ms. This result applies to the recognized loop shape.
The macOS scratch release matches the reference in all 37 focused JIT
cases in both modes. All 372 optimized heap-shadow tests pass.

Checkpoint 99 uses the checked block executor for scalar OSR. Each exit
after the compiled region and each deoptimization carries the mask from
the loop analysis. A PHP test covers breaking out of a compiled branch
and resuming an overflowing addition. The optimized linear integer paths
still run through their direct loop executors.

Both platforms pass 373 optimized tests, 38 JIT and interpreter
comparisons, and 284 warm HTTP comparisons. macOS passes all 1,153 CLI
cases and all three multi-worker cache tests. Linux passes both pinned
OOM PHPTs and the native extension, index and preload tests.

The original local OSR timeout fixture sometimes finished its four
billion iterations in 0.941 seconds. The revised fixture keeps the same
loop shape and uses the largest signed 64-bit counter bound. It reaches
the timeout in both execution modes on both platforms, with matching
diagnostic bytes and exit 255.

Checkpoints 100–103 lower direct numeric builtin calls and scalar array
operations to checked Rust. A failing integer builtin guard resumes call
setup so PHP can produce the exception or promoted value. Array reads and
writes use the execution-local owner. A failed lookup, non-plain element
or overflowing compound update resumes the original opcode. Tests exercise
copy-on-write with a live alias, reference elements, missing indices, and
literal keys containing a NUL byte.

All 377 optimized heap-shadow tests, 1,157 CLI comparisons and 284 warm
HTTP responses pass on macOS. Both modes match the reference for 42 JIT
cases, and all three multi-worker cache integrations pass. The separate
branching OSR timer enters the compiled loop once and deoptimizes once,
then matches the reference diagnostic and exit 255.

Checkpoints 104–106 use checked object words with the class table bound
for the current request. Declared reads and updates cover both an object
parameter and the current receiver. Tests verify reference fallback,
before/after increment values and a typed property overflow. The checked
foreach path can take an existing snapshot at OSR or create and release
its own snapshot within a function. A failed element guard leaves the
cursor at that element. A test with aliased inputs verifies copy-on-write
while the snapshot remains live.

macOS and Linux pass 380 optimized heap-shadow tests, 45 both-mode JIT
comparisons and 284 warm HTTP comparisons. macOS passes 1,160 CLI cases
and the three multi-worker cache tests. Linux passes both OOM pins and
the native extension, symbol index and preload tests.

Checkpoints 107–111 cover integer shifts and remainder, strict mixed
scalar comparisons, and inline scalar calls. Checked self-recursion
uses owned frames, with a depth bound and an interrupt poll at each
entry. A guard failure restarts the PHP call with its original inputs.
An inlined method's provisional property write is visible to later reads
in that method. The executor commits it after the guards have passed.
The overflow regression produces the reference's final value of 216.
The earlier native executor produced 217 because replay repeated the
write.

macOS passes all 385 optimized heap-shadow tests, 1,165 CLI comparisons,
50 both-mode focused comparisons, 284 warm HTTP responses, both timeout
checks and all three multi-worker cache tests. A separate shared-cache
run matches all 34 reference responses. For the recursive Fibonacci
fixture at input 24, seven interleaved samples give medians of 0.320 ms
for native JIT, 7.063 ms for checked frames and 35.313 ms for the VM.
Each run produces the reference checksum. The measured recursion cost
remains an optimization target.

Checkpoints 112–114 cover checked assignment, append, interpolation,
casts and binary concatenation. String writes use execution-local
buffers. Concatenation resolves both operands before changing the
destination, so a conversion guard leaves the original inputs available
when PHP resumes the opcode. The fixtures include embedded NUL bytes,
self-append, copy-on-write and NaN conversion diagnostics.

The macOS release passes 1,168 CLI comparisons, 53 both-mode focused
comparisons, both timeout checks, 284 warm HTTP responses and all three
multi-worker cache tests. All 388 optimized heap-shadow tests pass.
The default and reduced-provider builds produce no warnings.

Checkpoints 115–123 replace the machine-code backend with checked Rust.
Read-only unary string queries retain the compact summary path. Typed blocks
also support short-circuit branches, associative string reads, direct numeric
intrinsics and void methods. Inlined string builders use separate scratch
buffers and copy their results into caller-owned buffers. Argument expressions
between sends use staged temporary slots and replay from the original call
setup on a guard failure. The overflowing argument fixture emits the pinned
PHP argument-type diagnostic and enters the checked function before deopting.

The JIT module forbids unsafe code and the engine dependency tree contains no
Cranelift. The process cache shares immutable checked instructions through
owned references. All three four-worker cache tests continue to compile each
kernel once, including three string/array kernels with 96 cache hits. The
tests also cover preload and reload. Rust runtime modules retain compiler
checks on internal unsafe. The native extension ABI and the OS boundaries for
descriptors, stack limits, process titles and hard timeouts have scoped
exceptions. The physical heap observer is compiled for unit tests.

macOS passes 390 optimized heap-shadow tests, 1,170 CLI cases, 55 focused cases
in both modes, both timeout checks, and 284 warm HTTP responses. Default and
reduced-provider builds emit no warnings. The macOS release binary declines
from 50,429,552 to 47,653,120 bytes between checkpoints 114 and 123.

For five million branching-loop iterations the native, checked and interpreter
medians are 5.674, 6.279 and 262.204 ms. For 200,000 floating-point calls
they are 48.858, 56.610 and 67.991 ms. The recursive Fibonacci fixture at input
24 measures 0.321, 5.463 and 35.383 ms. Each group uses seven interleaved
samples and agrees with the reference checksum. The reuse of existing
recursive frame storage improves the earlier checked sample of 7.063 ms.

The best of five per-iteration samples from checkpoints 114 and 123 gives
0.25 to 0.26 ns for the empty loop, 27.01 to 24.00 ns for calls, 21.15 to
18.67 ns for array writes, 19.66 to 18.18 ns for property writes,
2,837.65 to 2,829.35 ns for cyclic GC and 750.88 to 736.59 ns for Fiber
switches. Nested foreach rises from 7.76 to 15.53 ns with the outer region
missing from checked compilation. A diagnostic run records two compiled
loops and 32 loop entries in checkpoint 114, and one compiled loop and
1,000 loop entries in checkpoint 123.

Checkpoints 124–125 retain the reference's class declaration order for
implicit Stringable, its interned strings for byte offsets and short
`substr()` results, and its warning for `empty()` on a NaN property. The
three corresponding fixtures agree with the pinned reference in both modes.
The checked outer OSR loop can create a packed foreach snapshot. An
element-type guard restores the inner iterator at the failing element. The
macOS release passes all 1,174 CLI cases and 284 warm HTTP comparisons.
The nested foreach benchmark again records two compiled loops, 32 entries,
and zero deopts. The best measured time is 15.46 ns per element.

Checkpoint 126 allows two levels of helper inlining. The root plan assigns
literal tables for all its callees, fingerprints the nesting, and gives each
level its own scratch buffer range. A helper restores its caller's literal
table before returning a value or replaying a guard. Packed append verifies
the next key and the dense layout before separating a shared array. It uses
the same bucket insertion and allocation accounting as the interpreter.

On macOS the 391 optimized heap-shadow tests and all four shared-cache
integrations pass. The nested helper integration verifies two compiled units,
64 shared-cache hits and zero deopts. Its companion PHP fixture matches the
reference output and exit status in both modes.

Linux passes 391 optimized heap-shadow tests, 59 focused cases in both
modes, two pinned PHPT cases, 284 warm HTTP comparisons, all four shared
cache integrations, and the native extension, preload, and symbol-index
tests. The release build emits no warnings. The six PHP fixtures added on
the current master also match the reference in both modes on macOS.

If that prototype cannot express the required lifetimes safely, make suspension
an explicit execution result and introduce owned
continuations for calls, callbacks, diagnostics, destructors and GC. A continuation
records the next action and owned values, never a borrowed VM field.

Move execution to a driver that owns request state and dispatches these actions.
Represent fiber resume/suspend/throw/termination as transfers of owned execution
state. Nested fiber callers form an explicit stack. Every suspendable native
handler must either produce a continuation or complete synchronously under a
documented non-suspending contract matching PHP. Do not reject currently supported
suspension merely to satisfy the type checker.

Prototype any continuation driver on ordinary calls, then PHP fibers, then suspended native
callbacks and GC destructor fibers. Preserve reflection/backtraces, exception
propagation, stack-limit semantics, bailout and abandoned-request cleanup.
Delete raw `ContextTransfer.vm` and stored yielder pointers when all suspension
paths use the driver. Retain a native-stack dependency only if its safe API can
support the resulting ownership model without first-party pointer workarounds.

### 7. Replace C-style Rust ports, including fileinfo

The fileinfo implementation is a Rust port, not a linked libmagic provider:
`third_party/fileinfo/` contains the magic database and license, and build.rs
does not compile a fileinfo C implementation. Its internal `unsafe extern "C"`
functions are not exempt merely because their names or signatures look foreign.
The same rule applies to any other Rust algorithm inside an FFI-heavy module.

Replace `magic_set`'s Rust-owned raw pointers with an owned MagicState handle:
typed rule-database ownership, Vec continuation levels, byte buffers and owned
saved-output values. Replace database allocation/reallocation and pointer-linked
rule traversal with checked ranges and indices. Decode the v19 database's fixed
432-byte wire records with checked byte access; do not cast arbitrary database
bytes into Rust structs or access Rust unions unsafely. Reuse the current rule
algorithms and database rather than substituting a different MIME detector.

Convert buffer, CDF, output, formatting, named/indirect matching and detector
APIs to references, owned results and bounded slices. Safe DER/text/encoding
parsers already present should remain the core of their adapters. Remove unused
C-shaped internal export wrappers after checking actual call sites. Keep only
genuine PCRE2, OS I/O/time and C formatting/numeric-conversion boundaries unsafe.
The blanket unsafe-op allowance in fileinfo must disappear.

Preserve native allocation accounting: the old state/database/buffer allocations
often use libc malloc and bypass PHP request accounting. Their safe Rust
replacements must not accidentally become PHP heap charges. Keep the FinfoObj
handle pointer-sized and release any state borrow before stream-wrapper or PHP
diagnostic callbacks. Reentrant reconstruction/flag changes require explicit
state identity and lifetime handling. Establish a complete fileinfo-suite
baseline before changing this subsystem, then compare per-test verdicts and
custom databases, CDF/DER/binary probes, errors, flags and stream callbacks.

Checkpoint 25 replaces fileinfo's root-state, continuation-array and output
buffer ownership. `FinfoObj` now holds an optional pointer-sized `MagicHandle`
(`Rc<RefCell<magic_set>>`) rather than an owning raw pointer. A call retains the
state identity it entered with. A synchronous core operation borrows it only
through `MagicHandle::with`; PHP conversions, stream callbacks and diagnostic
handlers run after that borrow ends. Reconstructing an object can replace its
handle without destroying state retained by an active call. Temporary option
restoration applies to that retained state, not a newly constructed instance.

The root is initialized explicitly, without calloc or an unsafe close function.
Its Drop still releases the unmigrated database graph, then ordinary Rust owners
release storage. `storage.rs` forbids unsafe code: checked Vec growth owns all
continuation levels, named rules copy/move their level owners, output buffers
are NUL-terminated Vecs and nested `SavedOutput` moves ownership rather than
passing malloc pointers to a caller for free. Failed/abandoned nesting releases
saved buffers through Drop. Text suffix replacement now uses a bounded mutable
slice rather than reconstructing it from strlen and a raw buffer pointer.

First formatted output retains its reported length even with embedded NUL;
subsequent appends use the first NUL in each operand. Printable output retains
native locale `isprint` classification and four-byte octal escapes. Separator
trimming and text-suffix rewriting change visible bytes without rewriting the
reported length, as before. The continuation growth rule remains `level + 20`,
new levels are zeroed and named-rule exit restores offsets and the saved owner.
New Rust allocations pause PHP request accounting, matching the previous libc
heap boundary. Spare output capacity can now be retained until reset rather
than shrinking on each append; physical allocation layouts are not claimed to
match the old C-shaped storage. Fallible Vec reservations retain explicit error
paths; allocation of the root Rc uses Rust's ordinary host-OOM behavior.

Owned result/error snapshots leave the state borrow before diagnostics execute.
These transient copies are excluded from PHP accounting; the final returned PHP
string is still allocated at the original conversion point. An added stream
reentry case exposed a pre-existing output-order discrepancy. Pinned
`ext/fileinfo/libmagic/magic.c:file_or_stream` resets output before reading the
stream; a nested detection in `stream_read` can therefore leave output that the
outer classification appends to. The stream path now resets before reads, ends
the state borrow for callbacks, and evaluates the collected bytes without a
second reset. Its inner/outer result is compared directly with pinned PHP.

`owned_storage.php` grows 48 named continuation levels, recursively nests
indirect output, repeats classification and reconstructs the detector.
`state_reentry.php` uses the same detector from stream open/read callbacks and
changes flags during the callback. Both join the warm HTTP-cache corpus. Five
Rust tests cover NUL/reporting behavior, nested transfers, escaping/trimming,
continuation restoration and exclusion of the entire storage family from PHP
heap charges. A read-only ownership audit checked the final callback boundaries.

This does not finish fileinfo: database/rule ownership, evaluator raw views,
input/search views, several C-shaped algorithm ports and the module's blanket
unsafe allowance remain migration work. The root handle does not exempt those
internal operations as foreign ABI. Fiber transfer pointers and the counting
global allocator likewise remain unfinished.

Checkpoint 25 macOS validation passed all 1078 local differential cases,
867 workspace tests (two ignored), 187 engine tests with shadow accounting and
137 cross-request HTTP responses. All 35 focused fileinfo cases match pinned PHP,
including the added stream reentry output that differed on checkpoint 24.
Default release, tests and reduced-provider checks compiled without warnings.

The full fileinfo PHPT corpus is 64/0/1/0 (passed/failed/skipped/stale) on
both checkpoint 24 and 25, with every per-test verdict unchanged. Two sequential
macOS best-of-five pairs measured ns/iteration below. `fileinfo_storage` reuses a
detector with named continuation growth and indirect output. No builds or suites
ran during these measurements.

| Benchmark | Checkpoint 24, first / repeat | Checkpoint 25, first / repeat |
| --- | ---: | ---: |
| empty_loop | 16.84 / 17.32 | 17.03 / 16.63 |
| func_call | 152.06 / 151.84 | 151.64 / 153.17 |
| array_access | 56.95 / 55.75 | 56.50 / 56.03 |
| array_write | 77.49 / 77.67 | 78.74 / 78.49 |
| reference_array_write | 122.28 / 121.21 | 123.42 / 123.03 |
| prop_access | 54.86 / 55.72 | 56.98 / 56.81 |
| prop_write | 74.78 / 74.44 | 74.11 / 74.21 |
| prop_dimension_write | 188.49 / 189.04 | 191.54 / 190.39 |
| dynamic_prop_write | 101.34 / 101.48 | 101.76 / 103.33 |
| static_prop_write | 133.13 / 133.88 | 133.29 / 132.60 |
| gc_cycles | 2940.45 / 2938.20 | 2982.80 / 2974.30 |
| array_gc_cycles | 1591.50 / 1583.10 | 1588.55 / 1583.05 |
| native_declared_reference | 199.12 / 196.06 | 201.54 / 200.81 |
| weakmap_access | 143.91 / 143.17 | 145.06 / 143.06 |
| weakmap_reference_write | 160.88 / 160.35 | 161.44 / 161.52 |
| reference_churn | 78.97 / 79.36 | 80.03 / 79.21 |
| string_concat | 144.76 / 144.50 | 143.66 / 143.65 |
| string_churn | 283.28 / 281.04 | 282.50 / 281.05 |
| string_copy | 29.82 / 31.07 | 31.26 / 30.86 |
| string_cow | 187.97 / 186.82 | 190.02 / 191.10 |
| fiber_switch | 600.81 / 595.22 | 591.78 / 595.54 |
| string_ascii | 481.36 / 481.77 | 473.63 / 479.85 |
| output_buffer | 35.52 / 35.71 | 34.96 / 35.91 |
| fileinfo_storage | 4263.95 / 4281.95 | 4314.25 / 4245.50 |

The affected workload varies from 1.2% slower to 0.9% faster in these pairs.
Most other changes are a few percent or smaller; no general speedup is claimed.
An exact-reservation prototype measured 23–28% slower on the affected workload:
forcing every small printf append through a copying realloc was unnecessary.
The final output Vec uses standard amortized growth, keeping extra native
capacity until reset without changing PHP charges or visible/reporting lengths.

Three CLI RSS samples of a detector reused for 1000 classifications with 48 named
levels were 25853952–26279936 bytes before and 25903104–26165248 after. Constructed,
live and post-drop modeled usage deltas remain 7060/7108/6892 bytes on both;
modeled peak is 528868 bytes on both. These are within-engine measurements,
not exact Zend heap parity or a bulk-instance memory measurement.

The final optimized native-extension ABI suite passed all 17 tests with zero
warnings. Linux passed all 187 optimized engine tests with shadow accounting,
137 cross-request responses and 81 focused fileinfo/output/memory/WeakMap/SPL/
string cases against pinned PHP, including fatal bytes and exit codes. Release
and optimized tests compiled without warnings. One sequential best-of-seven
Linux pair measured ns/iteration:

| Benchmark | Checkpoint 24 | Checkpoint 25 |
| --- | ---: | ---: |
| empty_loop | 17.57 | 17.74 |
| gc_cycles | 2816.70 | 2824.67 |
| weakmap_access | 145.04 | 143.64 |
| weakmap_reference_write | 158.68 | 165.67 |
| reference_churn | 68.53 | 68.41 |
| string_concat | 128.46 | 127.92 |
| string_churn | 263.15 | 263.64 |
| string_copy | 34.05 | 32.32 |
| string_cow | 160.55 | 159.05 |
| fiber_switch | 589.41 | 591.99 |
| string_ascii | 433.91 | 426.69 |
| output_buffer | 42.02 | 43.94 |
| fileinfo_storage | 3245.93 | 3819.04 |

The affected Linux workload is about 18% slower, unlike the neutral macOS pairs.
Two additional isolated best-of-seven pairs confirm the cost: baseline
3245.76/3270.07 ns versus candidate 3859.11/3831.95 ns, about 17–19% slower.
Their empty-loop controls were 21.06/18.38 versus 18.25/18.68 ns. This is a
remaining platform-specific performance cost of the migration, not a claim that
all targets are performance-neutral; further profiling is needed to attribute
it. The original full-pair differences on other workloads are about 5% or less.

Three Linux per-child RSS samples of the same reused-detector workload were
41472000–41484288 bytes before and 41484288–41496576 after (getrusage, converted
from KiB). Constructed/live/post-drop modeled deltas are 7060/7060/6844 bytes,
and modeled peak is 528704 bytes, identical between versions within Linux.

Saved checkpoint-25 executable SHA-256 values before the final Composer
rebase: macOS
`f5f561ebba7cd0fa9e1908353bf60ed305796d91b8c5338878b297c63b44b009`, Linux
`baa4d8f76dfdfd128d557798204a6021586a708f81372cf6b9497db4a79b4d51`.

During the final sync, master advanced to `736d9811` with Composer CLI work.
The rebase completed without conflicts. `git diff 98a6f800 HEAD --
crates/php-engine` is empty; both engine trees have object ID
`557f6466ef7f31791ceed168eb2d4ed936dfaacb`. Cargo dependencies/build configuration
also remain unchanged. An independent scope audit checked that `--run` and `-S`
do not enter the Composer dispatch path. The performance/RSS comparisons above
were measured before this CLI integration, not on the repacked final executable.

The rebased CLI was rebuilt, then passed all 1078 local differential cases,
867 workspace tests (two ignored), 187 shadow engine tests, 35 focused fileinfo
cases, 137 cross-request responses and 17 optimized native ABI tests. Default
release, tests and reduced-provider checks have zero warnings. Fileinfo PHPT
verdicts remain 64/0/1/0 between the original and rebased checkpoint-25 executables.
Composer version/list entry-point smoke checks also exit successfully.

The rebased Linux executable passed all 187 optimized shadow engine tests,
137 cross-request responses and 81 focused cases, with zero release/test
warnings. A sequential best-of-seven integration probe compares the original
checkpoint-25 executable with its Composer-rebased counterpart:

| Platform / benchmark | Original checkpoint 25 | After Composer rebase |
| --- | ---: | ---: |
| macOS empty loop (ns) | 16.75 | 17.67 |
| macOS fileinfo storage (ns) | 4284.00 | 4227.85 |
| Linux empty loop (ns) | 17.72 | 17.63 |
| Linux fileinfo storage (ns) | 3755.41 | 3701.16 |

Fileinfo differs about 1–2% in these integration samples; the macOS empty loop
varies about 5.5%. Within each platform, the constructed/live/post-drop usage
and peak snapshots are byte-identical to those recorded above. This integration
comparison does not replace the checkpoint-24 versus checkpoint-25 Linux cost
measurement or establish a general performance claim.

Final Composer-rebased executable SHA-256 values: macOS
`f00054c5f37f6dc93f4e04ee7995934e77b094581532b9f4faac3eccb52ed071`, Linux
`d1edc28b130e9a5d3ee44e2309bf108c891888b5b906e2ff647255d0b6c8e4ae`.

Checkpoint 26 replaces the database owning-pointer graph. `magic_set.database`
is now an optional `Rc<RuleMaps>`; maps own typed rule arrays through ordinary
Box/Vec values. `TextEntry` owns its growing initialized rule Vec, rather than a
realloc pointer, and final groups copy typed records rather than raw structs.
Clearing/replacing the database and dropping the root require no unsafe Drop
implementation or manual free. Raw parser state/input views remain separate
unfinished work.

`rule_database.rs` forbids unsafe code. A matching group retains its immutable
database owner and a checked map/set/subrange. Named lookups use checked slices
and return an owning subgroup, so recursive matching does not borrow a database
field across mutable state operations. Loading starts by replacing the old owner;
newly loaded maps are private until publication. Rule pointers passed to the
remaining legacy matcher are read-only views, not owners or reconstruction keys.

The 64-bit map descriptor remains 40 bytes: a storage Box and two checked ranges.
The text-sort descriptor remains 16 bytes: an optional Vec-owner Box plus count
and capacity. Compile-time assertions protect the existing charged metadata Vec
strides and host qsort element shape. Native rule/byte storage and added ownership
metadata allocate under `mem::pause`, matching the replaced libc heap boundary;
the existing metadata Vecs remain allocator-observed. Existing payload preflights,
10-record parser growth steps and the 24-byte database-root preflight are retained.
Root/metadata Box/Rc allocations use Rust's normal host-OOM behavior, while Vec
reservations retain fallible paths. Payload arrays and database snapshots contain
no PHP references and do not alter collector roots or PHP debug refcounts.

`rule.rs` also forbids unsafe code. It decodes v19's fixed 432-byte record with
checked field extraction, explicit scalar endian conversion and the original
string/numeric operand swap boundaries. External compiled files are decoded into
owned typed Vecs after the existing header/size/count validation. This temporarily
holds both input bytes and decoded records; it is not an in-place zero-copy
external loader. There are no arbitrary byte-to-Rule casts, alignment workarounds
or writable pointers into the embedded database.

The embedded image is decoded in independent 64-record const blocks, with no
runtime full-database allocation/copy for each object. A generated chunk-index
include avoids unbounded const-evaluation queries; regenerate it with
`python3 scripts/gen_fileinfo_chunks.py`. Regeneration is byte-identical. The
375 blocks contain 23970 visible rules (16771 normal, 7199 named); padding after
the final record is inaccessible through the published ranges. Compile-time
header/count checks replace validation of the trusted embedded blob at runtime.
The old swapped-embedded-copy preflight is retained on non-native database-endian
targets even though the compiler has already converted the static image.

Text sorting retains the host's actual qsort, including equal-root ordering with
different continuations. Its comparator now compares typed fields in host wire
byte order, omitting only the source line, without reading Rust structs as byte
slices or copying full records per comparison. The C callback receives valid
live text-entry descriptors, performs read-only comparisons without PHP calls,
and cannot unwind on these validated parser entries. This is genuine existing
C interoperability; it does not exempt other C-shaped Rust parser algorithms.

Seven Rust tests cover every wire field and reserved byte, all 256 kind/endian
operand boundaries, every embedded record, source-line-excluding sort order,
header bounds/count overflow, owner-retained subgroups and static set ranges.
`owned_database.php` compares two compiled sets, named matching, mixed string/
numeric records in both byte orders, and independent detector ownership after
rewriting the source file. It also joins the warm HTTP-cache corpus. Read-only
ownership and codec audits found no concrete blocker; production binary searches
confirm one record payload and no full raw source blob alongside the typed image.

This completes the database storage ownership conversion, not the whole fileinfo
port: raw text-parser cursors, scratch/input/search views, formatting and several
C-shaped detector algorithms still require migration. The blanket unsafe-op
allowance remains debt. Global allocator interception and fiber transfer pointers
also remain unfinished.

Checkpoint 26 macOS validation passed all 1079 local differential cases,
874 workspace tests (two ignored), 194 engine tests with shadow accounting,
36 focused fileinfo cases, 140 cross-request responses and 17 optimized native
ABI tests. Release, tests and reduced-provider checks compiled without warnings.
The same full fileinfo PHPT corpus reports 64/0/1/0 (passed/failed/skipped/stale)
on checkpoint 25 and 26; every per-test verdict is unchanged.

Two sequential macOS best-of-five pairs measured ns/iteration below.
`fileinfo_construct` measures shared embedded-database construction;
`fileinfo_load` parses/sorts a 32-root custom text database; `fileinfo_storage`
reuses a detector with named/indirect matching. No builds or suites ran during
the measurements.

| Benchmark | Checkpoint 25, first / repeat | Checkpoint 26, first / repeat |
| --- | ---: | ---: |
| empty_loop | 17.74 / 17.28 | 16.91 / 17.25 |
| func_call | 153.82 / 153.25 | 152.20 / 152.00 |
| array_access | 56.70 / 56.44 | 55.44 / 56.51 |
| array_write | 80.30 / 79.89 | 77.11 / 77.33 |
| reference_array_write | 122.73 / 122.85 | 122.39 / 121.46 |
| prop_access | 58.38 / 59.54 | 57.76 / 56.88 |
| prop_write | 74.65 / 74.12 | 74.15 / 74.97 |
| prop_dimension_write | 189.88 / 190.31 | 188.33 / 188.27 |
| dynamic_prop_write | 102.55 / 101.09 | 102.29 / 101.39 |
| static_prop_write | 132.35 / 133.91 | 131.69 / 130.88 |
| gc_cycles | 2931.75 / 2957.75 | 2943.10 / 2926.65 |
| array_gc_cycles | 1636.15 / 1646.50 | 1574.75 / 1601.80 |
| native_declared_reference | 193.34 / 195.18 | 195.77 / 194.06 |
| weakmap_access | 148.88 / 143.64 | 142.38 / 142.25 |
| weakmap_reference_write | 161.71 / 160.57 | 159.38 / 160.31 |
| reference_churn | 82.07 / 81.00 | 77.01 / 79.12 |
| string_concat | 144.02 / 145.24 | 145.80 / 142.65 |
| string_churn | 286.50 / 279.02 | 281.53 / 280.79 |
| string_copy | 29.80 / 32.27 | 29.70 / 29.89 |
| string_cow | 192.57 / 188.09 | 186.64 / 188.17 |
| fiber_switch | 594.94 / 594.47 | 590.13 / 597.56 |
| string_ascii | 483.73 / 484.42 | 477.85 / 480.31 |
| output_buffer | 36.62 / 36.55 | 32.68 / 36.01 |
| fileinfo_storage | 4192.55 / 4205.10 | 4296.25 / 4297.95 |
| fileinfo_construct | 579.20 / 571.30 | 609.80 / 596.50 |
| fileinfo_load | 24546.00 / 24416.00 | 25754.00 / 25354.00 |

Matching is about 2–3% slower, construction about 4–5% slower and text loading
about 4–5% slower in these pairs. Most other changes are a few percent; these
samples establish no general speedup. Three reused-detector RSS samples were
25755648–26099712 bytes before and 26034176–26214400 after. Constructed/live/
post-drop modeled deltas remain 7060/7108/6892 bytes and peak remains 528868,
identical between versions. This is not a bulk-instance/external-database peak
measurement or a claim of exact Zend heap parity.

The production executable is 50242272 bytes versus 50223328 before: an 18944-byte
increase. Byte searches find the full original blob once in the baseline and
zero times in the candidate; the complete native-order record payload appears
exactly once in each. This confirms the typed const image did not add a second
10 MB runtime blob. Test binaries deliberately retain source bytes as an
independent full-image verification oracle.

Linux checkpoint 26 passed all 194 optimized shadow engine tests, 140
cross-request responses and 82 focused cases against pinned PHP, including exit
codes. Release and tests compiled without warnings. One sequential best-of-seven
pair measured ns/iteration:

| Benchmark | Checkpoint 25 | Checkpoint 26 |
| --- | ---: | ---: |
| empty_loop | 16.90 | 17.71 |
| gc_cycles | 2747.09 | 2769.95 |
| weakmap_access | 157.69 | 142.34 |
| weakmap_reference_write | 172.96 | 163.59 |
| reference_churn | 66.39 | 69.02 |
| string_concat | 127.55 | 126.80 |
| string_churn | 259.30 | 259.81 |
| string_copy | 33.09 | 33.32 |
| string_cow | 170.52 | 160.61 |
| fiber_switch | 584.52 | 579.53 |
| string_ascii | 424.33 | 419.08 |
| output_buffer | 45.13 | 42.83 |
| fileinfo_storage | 3657.12 | 3745.53 |
| fileinfo_construct | 452.28 | 454.31 |
| fileinfo_load | 8297.58 | 9230.63 |

Linux matching is about 2.4% slower, shared construction roughly unchanged and
text loading about 11% slower in this pair. Empty-loop time varies about 4.8%;
other changes range around -10% to +5%, so these samples do not isolate every
cause or establish a durable trend. Three Linux per-child RSS samples were
42045440–42127360 bytes before and 42041344–42135552 after (getrusage, converted
from KiB). Modeled constructed/live/post-drop deltas remain 7060/7060/6844 bytes
and peak remains 528704 bytes within Linux.

Saved checkpoint-26 executable SHA-256 values before the final master sync:
macOS `d0c9d631f247ffd248f617f291c9e1f0217d91498e115b41577d0b991fd62c1a`,
Linux `825cf8fbee49b731a6a0c7e99faa0eb41e912110a60c0e398e10a4140a94a330`.

Final sync rebased checkpoint 26 onto master `9e911f5e`. The new upstream
changes are Composer implementation work and one compiler fix: integer
break/continue depths now unwrap parenthesized expressions. Fileinfo source is
byte-identical to the pre-rebase checkpoint (`git diff e3cd5ce9 HEAD --
crates/php-engine/src/builtins/fileinfo crates/php-engine/src/builtins/fileinfo.rs`
is empty). Cargo dependencies/features/build configuration and ordinary CLI
entry paths are unchanged. An independent diff audit and direct inspection of
`compile_break_continue` established this validation scope.

The rebuilt macOS CLI passed 58 focused fileinfo/control-flow cases, including
`break_continue_parenthesized.php`, all 194 shadow engine tests, 874 workspace
tests (two ignored), reduced-provider checks and 140 cross-request responses.
Default release and compiler checks have zero warnings. Fileinfo PHPT remains
64/0/1/0, with no per-test verdict changes between original and rebased binaries.
The full 1079-case run above is pre-rebase evidence; post-rebase validation adds
focused coverage of the upstream compiler change rather than claiming a new
full-corpus count. Performance/RSS results above also refer to pre-rebase
artifacts, retained separately from the repacked final executables.

The rebased Linux executable also passed all 194 optimized shadow engine tests,
104 focused fileinfo/control-flow/output/memory/WeakMap/SPL/string cases and
140 cross-request responses. Release and optimized tests have zero warnings.
A sequential best-of-seven integration comparison measured ns/iteration:

| Platform / benchmark | Original checkpoint 26 | After master sync |
| --- | ---: | ---: |
| macOS empty loop | 16.67 | 16.82 |
| macOS fileinfo storage | 4325.00 | 4275.05 |
| macOS fileinfo construction | 607.60 | 596.50 |
| macOS text database loading | 26026.00 | 25772.00 |
| Linux empty loop | 17.94 | 17.70 |
| Linux fileinfo storage | 3793.03 | 3723.11 |
| Linux fileinfo construction | 459.48 | 447.14 |
| Linux text database loading | 9057.01 | 9211.60 |

Fileinfo timing differences are within roughly 3% in this integration sample.
Within each platform, constructed/live/post-drop modeled usage and peak are
identical to the original checkpoint-26 snapshots. These integration samples do
not replace the checkpoint-25 migration comparison or establish a general
performance claim. Final synced executable SHA-256 values are macOS
`f9fc4500f902010f286c3e28293001b236944d31a4fa1ee5707897a8df36830b`, Linux
`f459070018df9d88e7ac9c1496924a7be49455e40cf4af23cc08d2a985b8c300`.

Checkpoint 27 removes the persistent Search input pointer and scratch union
layout conversion. `magic_set.value` is an initialized `[u8; 128]`; copying,
endian/mask conversion, matching and formatting consume that byte representation
directly. Named-rule exit writes its native 64-bit result into the first eight
bytes explicitly, retaining the remaining snapshot bytes. GUID rendering takes
bounded bytes rather than casting a pair of u64s back to a byte array.

`operand.rs` forbids unsafe and owns the existing numeric/string16/Pascal helper
algorithms. Conversion takes `&mut [u8; 128]`; internal flip/conversion symbols
no longer pretend to be C exports. The safe matching/search APIs similarly take
pattern/data slices and a borrowed result offset rather than reconstructing
slices from pointer/length pairs. Their range endpoints, locale behavior, mask
errors and width-limited writes retain the prior semantics.

`Search` stores optional offsets, original region length, logical match offset
and match length. A rule's current Buffer view is borrowed once by the legacy
evaluator driver and passed through read/check/description/finish; no input
address persists in the magic state. Access uses checked ranges. The original
region and formatted-match ranges are distinct: regex advances its start but
retains the original region length, while formatting reads only match length.
Search rules retain their original prefix-formatting behavior. A missing input
remains different from a present empty slice. Unrelated rules do not consume
stale search regions after named/indirect recursion; those operations save output
and offsets, not Search. DER continuation uses only the current rule's region.

`offset.rs` now forbids unsafe. Its sole genuine foreign numeric conversion is
isolated in `offset_native.rs`: `strtoull` receives a fully initialized 129-byte
stack buffer with an explicit final NUL and the existing locale lock. This
exception does not cover Rust copying, range arithmetic or numeric masking.
The evaluator's remaining raw Buffer-to-slice view construction is explicit
migration debt, not a C ABI exemption. Parser cursors, raw state/counter APIs,
legacy Buffer ownership and portions of formatting/detectors remain unfinished;
this checkpoint does not claim the whole fileinfo engine is safe Rust yet.

Seven new Rust tests cover null versus empty regions, regex region/match bounds,
view replacement, string16 untouched bytes and terminators, ordinary-copy zero
fill, endian/mask width preservation and divide errors, float/flip conversion,
Pascal error behavior and flag-dependent search endpoints. `eval_views.php`
compares nested/named regex/search/DER and numeric snapshots; `eval_tail_views.php`
checks the active tail view on small files and files beyond the 7 MiB front
window. Both were checked against pinned PHP and the saved checkpoint-26 binary
before migration validation, and both join the repeated HTTP corpus. Independent
lifetime and conversion reviews found no concrete blocker. The seven tests add
to the existing 194, bringing the engine total to 201.

Checkpoint 27 macOS validation passed all 1082 local differential cases, all
38 focused fileinfo cases, 201 engine tests with heap-accounting shadow checks,
881 workspace tests (2 ignored), all 17 optimized native ABI tests and all 146
warm HTTP responses. Default release and reduced-provider checks have zero
warnings; formatting is clean. All fileinfo PHPT verdicts match the saved,
master-synced checkpoint-26 binary: 64 passed, 0 failed, 1 skipped, 0 stale.

Sequential best-of-five macOS samples, in ns/iteration:

| Benchmark | Checkpoint 26, first / repeat | Checkpoint 27, first / repeat |
| --- | ---: | ---: |
| Empty loop | 17.05 / 16.67 | 17.08 / 16.66 |
| Fileinfo matching | 4265.20 / 4277.15 | 4204.05 / 4228.55 |
| Fileinfo construction | 591.00 / 587.60 | 605.90 / 603.10 |
| Text database loading | 26136.00 / 25624.00 | 25642.00 / 25792.00 |

Matching is roughly 1% faster in these samples, construction roughly 2.5%
slower, and text loading varies within 2%; these do not establish general
performance neutrality. Three macOS memory probes per binary report identical
modeled constructed/live/post-drop usage and peak: 7060/7108/6892/528868 bytes.
Observed process peaks span 25,755,648–25,837,568 bytes for checkpoint 26 and
25,657,344–25,919,488 for checkpoint 27. These are within-engine samples, not
exact Zend or general process-memory bounds. The saved macOS executable SHA-256
is `509704e72742bd3d3108ec466f9bc8874b513f129f757d68d09be1f9d67d1030`.
Logs and saved executables remain under `target/safe-kernel/stage27-*`.

Linux release and optimized engine-test builds also have zero warnings. All 201
shadow-accounting engine tests pass, all 146 warm HTTP responses match pinned
PHP, and all 84 focused fileinfo/output/WeakMap/memory/string cases match output
and exit status. Sequential best-of-seven samples compare the saved,
master-synced checkpoint-26 binary with checkpoint 27, in ns/iteration:

| Benchmark | Checkpoint 26 | Checkpoint 27 |
| --- | ---: | ---: |
| Empty loop | 18.12 | 18.58 |
| Fileinfo matching | 3740.56 | 3695.20 |
| Fileinfo construction | 452.41 | 445.79 |
| Text database loading | 9034.40 | 9108.82 |

These single-pair samples show roughly 1% faster matching/construction and 0.8%
slower loading, without establishing a general speed claim. Three Linux memory
probes per binary report identical modeled usage/peak: 7060/7060/6844/528704
bytes. Observed process peaks span 41,619,456–41,635,840 bytes for checkpoint 26
and 41,590,784–41,607,168 for checkpoint 27. The saved Linux executable SHA-256
is `f8518199c7c0d81e8a036ec0f6d5b10d852a5095c03f45f0bc31bc48e2837535`.

Checkpoint 28 removes Buffer's C layout, raw front/tail ownership and fake C
initialization/finalization exports. `buffer.rs` forbids unsafe. `Buffer<'a>`
borrows its input slice and an optional `BorrowedFd<'a>` plus mode/size snapshot;
the local `File` stays open for the full detection. Memory-only buffers have no
descriptor. Nested indirect and decoded-text buffers borrow replacement bytes
and retain the original file metadata without retaining a raw source pointer.
Their explicit drop points preserve the previous tail-release order.

The lazy tail is a `OnceCell<Result<Vec<u8>, ()>>`, so a shared source buffer
can initialize it once without casting a shared pointer to mutable. Allocations
remain excluded from PHP heap accounting, like the replaced libc malloc/free.
Failure stays cached, including short reads. An empty tail retains absent-input
semantics; an ordinary empty front slice remains present. Caching empty success
instead of recomputing its zero-length result is equivalent because the size and
front-length snapshots are immutable. Tail offsets use checked subtraction and
views retain the entire tail with a separate logical start offset.

The evaluator now carries borrowed slices directly through rule preparation and
matching, eliminating its Buffer-to-slice reconstruction. Group traversal uses
ordinary Rust functions and borrowed Buffer parameters rather than private
fake-C exports. CDF receives the borrowed input and descriptor, but its own
internal pointer-shaped storage and casts remain explicit Rust migration debt.
The `buffer_native.rs` exception covers only actual `lseek`/`read` calls on a
live borrowed descriptor and initialized writable slice. It preserves the single
read, exact-length requirement and descriptor-position changes without adding
a C shim or hiding Rust allocation ownership.

Three focused Rust tests cover cache stability after file modification, cursor
position, excluded heap usage through release, empty/absent input, independent
nested tail storage, bounds and sticky short-read failure after file growth.
`tail_bounds.php` checks small/empty inputs and offsets below, at and beyond the
tail length; its output and exit status first matched the saved checkpoint-27
binary and pinned PHP (767 output bytes). It also joins the warm HTTP corpus.
Independent ownership and tail-I/O reviews found no concrete blocker. Raw magic
state/counter APIs, parser cursors, detectors and CDF storage still need migration;
this checkpoint does not establish an unsafe-free fileinfo engine or kernel.

Checkpoint 28 macOS gates passed all 1083 local differential cases, 39 focused
fileinfo cases, 204 engine tests with heap-accounting shadow checks, 884 workspace
tests (2 ignored), all 17 optimized native ABI tests, and all 149 warm HTTP
responses. Default release and reduced
provider checks have zero warnings; formatting is clean. All fileinfo PHPT
verdicts match checkpoint 27: 64 passed, 0 failed, 1 skipped, 0 stale.

Sequential best-of-five macOS samples, in ns/iteration:

| Benchmark | Checkpoint 27, first / repeat | Checkpoint 28, first / repeat |
| --- | ---: | ---: |
| Empty loop | 16.47 / 16.41 | 16.61 / 17.06 |
| Fileinfo matching | 4219.40 / 4205.65 | 4277.40 / 4285.20 |
| Fileinfo construction | 594.90 / 583.40 | 587.40 / 592.30 |
| Text database loading | 25528.00 / 25584.00 | 25590.00 / 25686.00 |

Matching is roughly 1–2% slower in these samples; construction varies within
2%, and loading within 1%. These measurements do not establish performance
neutrality. Three macOS memory probes per binary report identical modeled
constructed/live/post-drop usage and peak: 7060/7108/6892/528868 bytes. Observed
process peaks span 25,526,272–25,903,104 bytes for checkpoint 27 and
26,017,792–26,066,944 for checkpoint 28. These within-engine samples do not
establish exact Zend memory parity or general process-memory bounds. The saved
macOS executable SHA-256 is
`69a545df887c1f25f6023cfe72044a553bca1e732c35d79a4600f8f462b87989`.
Logs and saved executables remain under `target/safe-kernel/stage28-*`.

Linux release and optimized engine-test builds have zero warnings. All 204
shadow-accounting engine tests pass, all 149 warm HTTP responses match pinned
PHP, and all 85 focused fileinfo/output/WeakMap/memory/string cases match output
and exit status. Sequential best-of-seven samples, in ns/iteration:

| Benchmark | Checkpoint 27 | Checkpoint 28 |
| --- | ---: | ---: |
| Empty loop | 17.30 | 17.30 |
| Fileinfo matching | 3696.52 | 3703.25 |
| Fileinfo construction | 448.00 | 442.36 |
| Text database loading | 9096.66 | 9119.33 |

Matching/loading differ by less than 1% and construction is roughly 1% faster
in this single pair, without establishing a general speed claim. Three Linux
memory probes per binary report identical modeled usage/peak:
7060/7060/6844/528704 bytes. Observed process peaks span 41,607,168–41,627,648
bytes for checkpoint 27 and 41,607,168–41,619,456 for checkpoint 28. The saved
Linux executable SHA-256 is
`a75370f10c90313b899dc4f0fc09be215deb3521ff9c4a4cede1bc609509dd00`.

`tests/bench/fileinfo_tail.php` specifically measures repeated detection of a
sparse file beyond the 7 MiB front window, checking the exact tail description
before and after its loop. Two sequential best-of-five pairs report ns/detection:

| Platform | Checkpoint 27, first / repeat | Checkpoint 28, first / repeat |
| --- | ---: | ---: |
| macOS | 673990 / 679900 | 695630 / 672000 |
| Linux | 1486921.42 / 1591879.42 | 1834666.14 / 1919950.23 |

macOS varies from 3% slower to 1% faster; Linux is consistently 20–23% slower.
This is a material remaining performance cost on the migrated tail path. The
new Vec initializes its destination before the OS read, whereas the old libc
allocation did not; these measurements do not isolate initialization from
allocation/code-generation costs. The regression remains an optimization concern.
The ordinary matching benchmarks
above do not cover this path and cannot establish its performance neutrality.

Checkpoint 29 migrates CDF input, allocation tables, streams, directories and
summary-property decoding to `cdf_decode.rs`, which forbids unsafe. `Info` borrows
input and an optional live file descriptor. In-buffer reads copy checked slices;
descriptor reads reuse the synchronous OS seek/read adapter. `cdf_native.rs`
contains only the real thread-local errno convention, including the macOS versus
Linux invalid-format code. No native shim replaces Rust parsing.

Streams and tables own initialized byte Vecs; sector links decode little-endian
bytes through checked indexes rather than alignment casts. Directory entries use
typed Vec storage with the original native record layout. Function results own
their allocations directly, removing raw output pointers, `MaybeUninit`, manual
free/realloc, `into_raw` transfers and slice reconstruction from owning addresses.
Failed chains release partial allocations through ordinary Rust Drop.

Summary properties contain scalar values and optional borrowed text slices tied
to the summary stream. The old union and embedded raw text pointers are gone.
The safe property representation is larger; its excluded Rust metadata does not
change the original 24-byte native demand/limit stride on the supported 64-bit
targets. Initial allocation and each vector growth preserve those explicit
preflights before pausing accounting. Stream/table byte demands and directory
record demands also remain unchanged. The unused stream directory-length field
is removed; byte visibility still follows the original full-sector length.

Scalar widths, vector index consumption, original property count, string stride,
master-SAT traversal, chain limits, zero-length streams and fallback descriptions
retain their previous semantics. Property-name and elapsed-time output buffers
now use bounded Rust writes. CDF classification still uses the legacy output
state pointer and timestamp helpers; those internal interfaces remain migration
debt, not C ABI exemptions.

Three new Rust tests cover little-endian chain validation, missing links/cycles,
borrowed vector-string ranges and alignment, original count consumption, excluded
heap usage and partial-chain release. `cdf_short_stream.php` adds memory/file
checks for valid mini-streams, out-of-range sectors, zero root length and cyclic
mini-sector tables. Before migration validation, all 878 output bytes and exit
status matched both pinned PHP and the saved checkpoint-28 binary. It and the
existing CDF summary case join the warm HTTP corpus. Independent decoder and
storage reviews found no concrete blocker. CDF has its own matching benchmark
and memory snapshot fixture so its costs are measured directly.

Checkpoint 29 macOS gates passed all 1084 local differential cases, 40 focused
fileinfo cases, 207 engine tests with heap-accounting shadow checks, 887 workspace
tests (2 ignored), all 17 optimized native ABI tests, and all 155 warm HTTP
responses. Default release and reduced
provider checks have zero warnings; formatting is clean. The saved macOS
executable SHA-256 is
`dd1e997cbc9f78e60debeded8d85f1b984b9c6e73bf68db1b7687cdd668ec12a`.
Logs and saved executables remain under `target/safe-kernel/stage29-*`.

All fileinfo PHPT verdicts match checkpoint 28: 64 passed, 0 failed, 1 skipped,
0 stale. Sequential best-of-five macOS samples, in ns/iteration:

| Benchmark | Checkpoint 28, first / repeat | Checkpoint 29, first / repeat |
| --- | ---: | ---: |
| Empty loop | 16.74 / 16.92 | 17.80 / 18.28 |
| Fileinfo matching | 4267.45 / 4264.20 | 4220.15 / 4287.10 |
| Fileinfo construction | 582.00 / 593.50 | 631.10 / 607.30 |
| Text database loading | 26334.00 / 25828.00 | 25732.00 / 25828.00 |
| CDF tables and summary | 7390.00 / 7389.70 | 7167.90 / 7123.30 |

CDF improves roughly 3% in both pairs, but the empty loop is 6–8% slower and
construction 2–8% slower. Ordinary matching and loading vary within roughly 2%.
These samples establish neither general performance neutrality nor the cause of
the control-loop cost; the regressions remain measured optimization concerns.

Three macOS probes per binary produce identical modeled snapshots: ordinary
fileinfo 7060/7108/6892/528868 bytes, and CDF before/result/post-drop/peak
516384/516620/516432/604372 bytes. Ordinary observed process peaks span
26,001,408–26,017,792 bytes for checkpoint 28 and 26,148,864–26,345,472 for
checkpoint 29; CDF peaks span 26,476,544–26,804,224 versus
26,689,536–26,738,688. These are within-engine samples, not exact Zend or general
process-memory bounds.

A direct 2 MiB-limit CDF-property allocation probe produces byte-identical
checkpoint-28/29 output (394 bytes, exit 255). The reference's rounded allocation
size is an existing discrepancy: 2408448 bytes versus the engine's 2097152-byte
report. This probe preserves the previous limit behavior; it does not establish
native OOM allocation-layout parity. Its source/output remain in
`target/safe-kernel/stage29-cdf-limit*`.

Linux release and optimized engine-test builds also have zero warnings. All 207
shadow-accounting engine tests pass, all 155 warm HTTP responses match pinned
PHP, and all 86 focused fileinfo/output/WeakMap/memory/string cases match output
and exit status. Sequential best-of-seven samples, in ns/iteration:

| Benchmark | Checkpoint 28 | Checkpoint 29 |
| --- | ---: | ---: |
| Empty loop | 17.58 | 17.91 |
| Fileinfo matching | 3704.76 | 3732.53 |
| Fileinfo construction | 452.22 | 455.30 |
| Text database loading | 9380.22 | 9225.14 |
| CDF tables and summary | 6864.79 | 6886.17 |

The CDF difference is below 1% in this single pair; the empty loop is roughly 2%
slower. These samples do not establish general performance neutrality. Three
Linux CDF memory probes per binary have identical before/result/post-drop/peak
snapshots: 516216/516404/516216/604184 bytes. Observed CDF process peaks span
42,135,552–42,168,320 bytes for checkpoint 28 and 41,930,752–41,959,424 for
checkpoint 29. The saved Linux executable SHA-256 is
`f37fd8706037a3902613ccd57a8f3f55dbaaedfe29dd3952ab83d2ec079571cc`.

Checkpoint 30 removes raw rule-array, matching-counter, result and continuation
level interfaces from the rule traversal. `evaluator`, `groups` and `matching`
receive borrowed magic state and rules; group traversal uses `&[Rule]` rather
than a pointer/count pair and unchecked pointer arithmetic. Immutable database
group snapshots still own the rule storage independently of state mutation.
The database iterator explicitly captures no state borrow (`use<>`), reflecting
its existing owned snapshot implementation under Rust 2024 lifetime capture.

`storage::MatchState` is a stack-owned record of indirect/named counters and
printed/separator/first-line flags. The caller exclusively lends it to nested
lookups. Each database group still starts with fresh result/found locals; named
calls share the caller's result but have a separate found local, then OR it into
the caller's found flag. Indirect counting remains cumulative. Named counting is
decremented after a recursive error as well as success. Empty indirect databases
still return -1; ordinary empty databases return 0. No heap allocation or PHP
owner is added for this traversal state.

Continuation checks, level access, named save/restore and nested output push/pop
now take borrowed state. A level borrow cannot survive another mutation of that
state. `finish_rule` computes parent/current offsets in local scalars, then
commits the parent first and the current offset only if the original operation
wrote it. This preserves DER ordering, unchanged failure results and even
coincident level identities without manufacturing two mutable references to one
location. Read/copy preparation likewise borrows scratch/search fields only for
each operation, removing its raw aliases and captured pointer closure.

Formatting's evaluator-facing state/rule parameters also use references. Its
printable helper takes bounded input/output slices and a copied flag value;
internal pointer reads/writes and its private fake-C export are removed. Only
the existing locale-sensitive `isprint` call remains unsafe in that helper.
Legacy raw output state, RuleArgument text pointers, timestamp/numeric buffers
and parser cursor APIs still need migration. The whole evaluator/formatter does
not yet forbid unsafe, and this checkpoint does not claim those remaining
internal interfaces as C ABI exemptions or hide them behind a new safe wrapper.

Four new Rust tests cover empty/shared matching results, named depth and result
restoration including recursive failure, DER parent/current ordering and failed
offset writes, plus escaping capacity/NUL/untouched-byte behavior. The new
`recursion_state.php` case first matched saved checkpoint 29 and pinned PHP
(2333 bytes, exit 0). It exercises name/indirect limits and reuse after errors
with ordinary and continue output, and joins the repeated HTTP corpus.
Independent traversal and offset/format reviews found no concrete blocker.

Checkpoint 30 macOS gates passed all 1085 local differential cases, 41 focused
fileinfo cases, 211 engine tests with heap-accounting shadow checks, 891 workspace
tests (2 ignored), all 17 optimized native ABI tests, and all 158 warm HTTP
responses. Default release and reduced
provider checks have zero warnings; formatting is clean. The saved macOS
executable SHA-256 is
`e6a4b9822358d93b1dfceca057df960338bd7fc07a7c82abd54a574383336694`.
Logs and saved executables remain under `target/safe-kernel/stage30-*`.

All fileinfo PHPT verdicts match checkpoint 29: 64 passed, 0 failed, 1 skipped,
0 stale. Sequential best-of-five macOS samples, in ns/iteration:

| Benchmark | Checkpoint 29, first / repeat | Checkpoint 30, first / repeat |
| --- | ---: | ---: |
| Empty loop | 17.31 / 17.76 | 17.67 / 17.15 |
| Fileinfo matching | 4266.65 / 4270.60 | 4287.75 / 4235.45 |
| Fileinfo construction | 619.90 / 599.00 | 602.80 / 594.40 |
| Text database loading | 26190.00 / 25834.00 | 26008.00 / 26084.00 |
| CDF tables and summary | 7289.30 / 7144.30 | 7077.30 / 7236.50 |

Ordinary matching differs by less than 1% in both pairs. Empty-loop timing
varies from 2% slower to 3% faster, and the other samples vary within roughly 3%;
these do not establish general performance neutrality. Three macOS probes per
binary report identical modeled snapshots: ordinary fileinfo
7060/7108/6892/528868 bytes and CDF 516384/516620/516432/604372 bytes. Ordinary
observed process peaks span 26,329,088–26,427,392 bytes for checkpoint 29 and
26,116,096–26,198,016 for checkpoint 30; CDF peaks span
26,574,848–27,115,520 versus 26,542,080–26,640,384. These are within-engine
samples, not exact Zend or general process-memory bounds.

Linux release and optimized engine-test builds have zero warnings. All 211
shadow-accounting engine tests pass, all 158 warm HTTP responses match pinned
PHP, and all 87 focused fileinfo/output/WeakMap/memory/string cases match output
and exit status. Sequential best-of-seven samples, in ns/iteration:

| Benchmark | Checkpoint 29 | Checkpoint 30 |
| --- | ---: | ---: |
| Empty loop | 17.67 | 17.68 |
| Fileinfo matching | 3722.16 | 3695.29 |
| Fileinfo construction | 456.84 | 453.10 |
| Text database loading | 9079.72 | 9124.06 |
| CDF tables and summary | 6837.86 | 6850.62 |

Each listed timing differs by less than 1% in this single pair; this does not
establish general performance neutrality. Three Linux CDF memory probes per
binary report identical modeled snapshots: 516216/516404/516216/604184 bytes.
Observed CDF process peaks span 41,918,464–41,951,232 bytes for checkpoint 29 and
42,266,624–42,274,816 for checkpoint 30. The saved Linux executable SHA-256 is
`bd81d50ef979a1e6945e0ff86d6d52e736831bd6220f23875e340cf0f7b76d40`.

Broader macOS controls from the same best-of-five pairs, in ns/iteration:

| Benchmark | Checkpoint 29, first / repeat | Checkpoint 30, first / repeat |
| --- | ---: | ---: |
| Calls | 155.57 / 154.93 | 153.64 / 152.87 |
| Array writes | 79.69 / 77.76 | 78.80 / 79.00 |
| Property writes | 75.12 / 75.12 | 74.03 / 74.73 |
| Cyclic GC | 2976.60 / 2967.50 | 2958.05 / 2977.40 |
| String COW | 190.12 / 191.49 | 189.39 / 190.23 |
| Fiber switches | 594.10 / 599.15 | 602.06 / 604.86 |

These controls differ by less than 2%. The Linux first pair has cyclic GC
2770.14 to 2787.31 and fiber switches 588.47 to 596.27 ns/iteration, but string
COW is 153.17 to 163.45 (roughly 7% slower), so that path receives a separate
repeat rather than inferring neutrality from the fileinfo measurements.

The separate Linux best-of-seven repeat reports empty loop 17.38 to 17.34,
cyclic GC 2767.01 to 2768.26, string COW 155.10 to 161.89, and fiber switches
587.68 to 598.39 ns/iteration. The roughly 4–7% COW and 1–2% fiber increases
remain measured optimization concerns; these samples do not attribute their
cause to the traversal changes. The repeat log is
`target/safe-kernel/stage30-linux-control-repeat.log`.

Checkpoint 31 removes internal pointer-based operand-formatting buffers and
unbounded rule text/format parameters. `format_bytes.rs` forbids unsafe and owns
the existing bounded copy, integer/varint, GUID, date/time, trimming and escaping
algorithms. Buffers are mutable byte slices; input is borrowed bytes or `CStr`.
There is no raw buffer return value, address arithmetic or slice reconstruction.
Capacity-zero behavior, final NUL reservation, embedded NUL copies, untouched
tail bytes and the printer's unusual terminal varint shift are retained.

`cdf_time.rs` also forbids unsafe. Its existing year/day arithmetic produces
plain calendar fields; only foreign structure initialization and actual C calls
live in `format_native.rs`. That adapter preserves `tm_isdst == 0`, the local
datetime path's `tzset`, CDF ctime's absence of an explicit timezone refresh,
locale locks, strtoull errno/end-pointer behavior, and native `%G`/`%g` spelling.
The strtoull adapter accepts only base 0 or 2–36 and checks its returned end
pointer before dereferencing it, including failure paths. Invalid-base tests
exercise this boundary without invoking C with an unsupported parameter.
Asctime receives initialized 128-byte storage, including for CDF metadata; its
fallback still limits text to 25 bytes plus NUL. The adapter does not own or
reconstruct Rust request state or implement copying/masking in unsafe code.

`rule_format.rs` forbids unsafe and represents text operands as borrowed `CStr`.
Formats themselves are bounded C strings, retaining the prior one-conversion,
type/length and width/precision validation. The validator additionally returns
signedness so native `%d`/`%i`/`%c` receive `c_int`, `%lld` receives `i64`, and
unsigned conversions keep their corresponding unsigned arguments. Validation
errors keep their previous messages. Named and indirect descriptions explicitly
terminate their record bytes before passing them to the native writer.

Private fake-C varint/timestamp exports are removed. Traversal, matching and
formatting driver functions now accept ordinary safe Rust callers; all their
state, rule and text/buffer lifetime requirements have typed interfaces. Raw
parser/detector/output-state APIs and the generic printf macros still require
migration, so the whole driver/kernel does not yet forbid unsafe. Those internal
state operations remain explicit debt, not external ABI exemptions.

Five new Rust tests cover bounded copy/NUL behavior, varint truncation/signed
rendering, native number and GUID text, typed format rejection/signed dispatch,
and extreme timestamp fallback. The native empty-strtoull test records the
existing platform difference: macOS sets EINVAL while Linux accepts the empty
numeric string as zero. `format_boundaries.php` first matched saved checkpoint
30 and pinned PHP (1090 bytes, exit 0), covering signed/unsigned extrema,
embedded NUL and high-byte `%c`, precision/escaping, year limits and CDF date
metadata. It joins the repeated HTTP corpus. Independent native-helper and
argument-lifetime reviews found no concrete blocker.

A probe also records a pre-existing large-exponent float spelling discrepancy:
the saved engine renders `1e+300`, while PHP renders `1.0e+300`. This conversion
was already using native snprintf; it is not attributed to the buffer migration.
The baseline/reference outputs remain in
`target/safe-kernel/stage31-large-float-probe.*`. A direct standalone repeat in
`stage31-large-float.php` confirms checkpoint 30/31 both produce the same 56
bytes (exit 0), versus PHP's 60 bytes.

Checkpoint 31 pre-sync macOS gates passed all 1086 local differential cases, 42 focused
fileinfo cases, 216 engine tests with heap-accounting shadow checks, 896 workspace
tests (2 ignored), all 17 optimized native ABI tests, and all 161 warm HTTP
responses. Default release and reduced
provider checks have zero warnings; formatting is clean. The saved macOS
executable SHA-256 is
`37d393a9f05b574b9e470a62da5f6b5e7b646520d393cfc72ee59925cf219b2a`.
Logs and saved executables remain under `target/safe-kernel/stage31-*`.

The unsupported-base/end-pointer guard was added after an initial candidate
completed macOS checks. That candidate and its logs are archived under
`target/safe-kernel/stage31-pre-guard/`; final validation was restarted after
the correction. The final-candidate measurements below supersede its initial
empty-loop regression observations and do not establish a cause for that change.
All fileinfo PHPT verdicts match checkpoint 30: 64 passed, 0 failed, 1 skipped,
0 stale. Sequential best-of-five macOS samples, in ns/iteration:

| Benchmark | Checkpoint 30, first / repeat | Checkpoint 31, first / repeat |
| --- | ---: | ---: |
| Empty loop | 17.46 / 17.25 | 17.22 / 17.89 |
| Fileinfo matching | 4350.85 / 4349.55 | 4247.85 / 4237.50 |
| Fileinfo construction | 599.40 / 603.60 | 607.10 / 612.00 |
| Text database loading | 26770.00 / 26918.00 | 26688.00 / 26942.00 |
| CDF tables and summary | 7210.70 / 7189.90 | 7274.00 / 7271.30 |

Matching is roughly 2% faster, construction roughly 1% slower, and CDF roughly
1% slower in these samples. The empty loop varies from roughly 1% faster to 4%
slower; these do not establish general performance neutrality. Three macOS probes
per binary report identical modeled snapshots: ordinary fileinfo
7060/7108/6892/528868 bytes and CDF 516384/516620/516432/604372 bytes. Ordinary
observed process peaks span 26,181,632–26,443,776 bytes for checkpoint 30 and
25,788,416–26,116,096 for checkpoint 31; CDF peaks span
26,558,464–26,771,456 versus 26,279,936–26,525,696. These are within-engine
samples, not exact Zend or general process-memory bounds.

Pre-sync Linux release and optimized engine-test builds have zero warnings. All 216
shadow-accounting engine tests pass, all 161 warm HTTP responses match pinned
PHP, and all 88 focused fileinfo/output/WeakMap/memory/string cases match output
and exit status. Sequential best-of-seven samples, in ns/iteration:

| Benchmark | Checkpoint 30 | Checkpoint 31 |
| --- | ---: | ---: |
| Empty loop | 17.57 | 18.49 |
| Fileinfo matching | 4165.03 | 3679.43 |
| Fileinfo construction | 453.72 | 447.88 |
| Text database loading | 9203.71 | 9145.46 |
| CDF tables and summary | 6847.85 | 6861.29 |

The empty loop is roughly 5% slower in this pair. Several unrelated controls
also shift substantially: cyclic GC 2853.64 to 2774.28, string COW 178.54 to
158.80, and fiber switches 671.31 to 587.75 ns/iteration. These single-pair
measurements do not attribute improvements or regressions to the formatting
change or establish general performance neutrality. Three Linux CDF memory
probes per binary report identical modeled snapshots:
516216/516404/516216/604184 bytes. Observed CDF process peaks span
42,262,528–42,287,104 bytes for checkpoint 30 and 42,127,360–42,156,032 for
checkpoint 31. The saved Linux executable SHA-256 is
`b1b961a992e4ab3d7a946b32c0a3b8c06c09d72acd43dfc41e7f36ea7ee369b4`.

Broader macOS controls from the same best-of-five pairs, in ns/iteration:

| Benchmark | Checkpoint 30, first / repeat | Checkpoint 31, first / repeat |
| --- | ---: | ---: |
| Calls | 154.79 / 156.17 | 156.39 / 156.05 |
| Array writes | 79.24 / 79.25 | 78.38 / 78.46 |
| Property writes | 75.36 / 75.40 | 76.40 / 75.46 |
| Cyclic GC | 3002.90 / 3004.65 | 3007.35 / 3020.70 |
| String COW | 192.74 / 195.31 | 193.46 / 195.38 |
| Fiber switches | 604.90 / 601.97 | 599.89 / 606.89 |

`tests/bench/fileinfo_format.php` explicitly checks its date, float and escaped
string results before timing repeated detection of all three. Final sequential
best-of-seven pairs report ns/detection (and ns/iteration for the empty control):

| Benchmark | Checkpoint 30, first / repeat | Checkpoint 31, first / repeat |
| --- | ---: | ---: |
| macOS empty loop | 16.90 / 17.43 | 17.46 / 17.32 |
| macOS operand formatting | 1007.20 / 1005.03 | 992.97 / 1022.83 |
| Linux empty loop | 17.73 / 17.35 | 18.93 / 17.98 |
| Linux operand formatting | 849.85 / 828.86 | 825.14 / 826.99 |

Formatting varies from roughly 3% faster to 2% slower across these pairs. The
Linux empty loop remains roughly 4–7% slower, an unresolved measured optimization
concern; these measurements do not establish its cause or general performance
neutrality. These checked benchmark results supersede the earlier exploratory
formatting samples. Full output is in `target/safe-kernel/stage31-format-bench.log`.

Final synchronization advances master from `9e911f5e` to `a4ad502a`, whose
changes are confined to built-in Composer progress reporting and its CLI-only
indicatif dependency. Engine, lexer, parser and AST subtree identities remain
unchanged; the engine tree is `4bb0a682e2273a92d020538fadfa89becbfb0d61`.
The source-identity proof is in `target/safe-kernel/stage31-sync-source-proof.log`.
A new upstream progress counter used the deprecated `fetch_update` spelling on
Linux rustc 1.100.0; the equivalent `try_update` spelling is now used, as in the
existing engine counters. Its ordering, closure and slot-limit behavior are
unchanged, and it also compiles on macOS rustc 1.97.1.

After synchronization and that CLI compatibility correction, macOS release and
reduced-provider builds have zero warnings. All 216 shadow-accounting engine
tests, 903 workspace tests (2 ignored), 42 focused fileinfo cases and 161 warm
HTTP responses pass. Linux release and optimized engine-test builds also have
zero warnings; all 216 engine tests, 88 focused cases and 161 warm HTTP responses
pass. The 1086-case full differential run, fileinfo PHPT comparison and 17
optimized native ABI tests above remain explicitly pre-sync measurements; they
are not relabeled as post-sync runs. Both versions use identical engine sources.

Final synced executable SHA-256 values are macOS
`e0a7b065107793acc3dccc3c2f2beaff06eda006519c092a6d640bad28927f32`, Linux
`d3cc196e2ea7770ae735447050fbf30ca37f43320452eeea9c69f783ab20187a`.
Logs and saved executables are under `target/safe-kernel/stage31-synced-*` and
`stage31-final-*`. Sequential best-of-five integration samples compare the
pre-sync and synced candidates, in ns/iteration or ns/detection:

| Benchmark | Pre-sync checkpoint 31 | Synced checkpoint 31 |
| --- | ---: | ---: |
| macOS empty loop | 17.65 | 16.91 |
| macOS operand formatting | 1021.23 | 1016.03 |
| Linux empty loop | 17.94 | 17.63 |
| Linux operand formatting | 840.25 | 838.29 |

These integration samples do not replace the checkpoint-30 migration comparison,
isolate the cause of timing differences or establish general performance bounds.

Checkpoint 32 replaces every internal `*mut magic_set` / `*const magic_set`
interface with an exclusive/shared Rust reference. `state.rs` now uses
`#![forbid(unsafe_code)]`. This includes database loading, detector dispatch,
text classification, CDF output, flags, continuation helpers and output errors;
CDF's output driver owns a scoped mutable borrow instead of retaining a raw
state pointer. Nullable path/cursor arguments are a separate migration task.
No raw-state helper is retained behind an adapter.

Output/error access returns bounded borrowed byte slices, including the storage's
existing NUL terminator. Printable preparation and printable access are separate
operations: failed preparation may update the error state before a slice is
borrowed. `Detection::capture` copies the visible bytes while the state is borrowed,
then releases the borrow before PHP stream/diagnostic callbacks can reenter.
Detection success is an ordinary boolean, rather than an output pointer that
implicitly extends the storage lifetime. Missing output and allocated empty
output remain distinct, and successful reset still preserves the flags.

Error handling retains first-error-wins, line-prefix replacement, non-UTF-8 bytes,
the 1024-byte append and 1 MiB accumulated limits, and database checks before
reset clears an earlier error. Native error text uses `strerror_r` into owned,
zero-initialized storage, growing on `ERANGE`; this removes the shared `strerror`
view without replacing native message bytes with Rust's lossy OS-error display.
The C call is the narrow ABI exception; vector allocation is excluded from PHP
accounting, like the output storage it replaces.

Five new Rust tests cover reset/error precedence, raw/printable/empty output,
non-UTF-8 errors, rejection of reported output overflow before slicing, the exact
1 MiB boundary, and native error text for known/unknown errno values. Compiler
suggestions removed obsolete `unsafe` keywords while preserving block scopes and
Drop order. Two independent read-only reviews found no concrete lifetime or
behavior regression. In the root fileinfo module and its child modules, lexical
`unsafe {` sites fall from 336 to 228, unsafe functions from 54 to 21, and raw
magic-state pointer declarations from 53 to zero (counts include test code).
Remaining parser cursors, Rust filesystem padding writes and dynamic printf
contracts are not justified as foreign ABI merely because libc is nearby.

Checkpoint 32 pre-sync macOS gates pass 1086 local differential cases, 42 focused fileinfo
cases, 221 shadow-accounting engine tests, 908 workspace tests (two ignored),
161 cross-request HTTP responses, and the no-default-features all-targets check.
Default/reduced compiler logs contain zero warnings. The fileinfo PHPT corpus is
64 passed / 0 failed / 1 skipped / 0 stale for both the saved, synced checkpoint-31
baseline and checkpoint 32, with no per-test verdict changes. The saved macOS
executable SHA-256 is
`c52521a3a615a4ac9212ba54abd588a5f2a9fb3548ecdfab145e61317ec29c67`.

macOS timings below are ns/op, best of five, in two sequential baseline/candidate
pairs against the synced checkpoint-31 binary. These are measurements of the
whole executable, not attribution of every difference to this conversion.

| Benchmark | Checkpoint 31 first / repeat | Checkpoint 32 first / repeat |
| --- | --- | --- |
| Empty opcode loop | 16.86 / 17.01 | 17.24 / 16.73 |
| Function call | 153.29 / 151.37 | 151.72 / 150.40 |
| Array write | 76.06 / 77.41 | 76.10 / 77.49 |
| Property write | 74.07 / 74.60 | 74.35 / 74.75 |
| Object-cycle GC | 2989.40 / 2952.90 | 2985.55 / 2983.70 |
| Array-cycle GC | 1584.65 / 1580.35 | 1648.85 / 1642.20 |
| Fiber switch | 586.92 / 596.12 | 595.91 / 600.91 |
| Fileinfo storage/detection | 4190.40 / 4205.95 | 4235.85 / 4255.75 |
| Fileinfo construction | 585.70 / 601.10 | 593.80 / 589.30 |
| Fileinfo custom loading | 25812.00 / 26228.00 | 25996.00 / 25848.00 |
| Fileinfo CDF | 7064.20 / 7073.80 | 7241.80 / 7232.60 |

The storage probe's PHP usage/peak tuple remains 7060 / 7108 / 6892 / 528868;
CDF remains 516384 / 516620 / 516432 / 604372. In three fresh processes, macOS
storage RSS spans 25,968,640–26,279,936 baseline and 26,312,704–26,542,080 candidate
bytes; CDF spans 26,656,768–26,722,304 and 26,689,536–27,049,984 bytes respectively.
The samples therefore show a small physical-memory increase despite unchanged
PHP-visible accounting; they do not establish an allocator-wide bound.

Linux pre-sync checkpoint-32 gates pass 221 optimized shadow-accounting engine tests,
88 focused cases and 161 cross-request HTTP responses, with zero compiler warnings.
The owned native-error-text comparison passes on both platforms, including unknown
errno values. The saved Linux executable SHA-256 is
`172f04a156ef67997ddd32293efce364cb1fd4de3fb690f8046752bca6f3732c`.
Linux best-of-seven timings are ns/op:

| Benchmark | Synced checkpoint 31 | Checkpoint 32 |
| --- | --- | --- |
| Empty opcode loop | 17.40 | 17.22 |
| Object-cycle GC | 2773.86 | 2751.55 |
| Fiber switch | 583.92 | 580.73 |
| Fileinfo storage/detection | 3672.08 | 3678.58 |
| Fileinfo construction | 452.85 | 456.80 |
| Fileinfo custom loading | 9018.93 | 9127.01 |
| Fileinfo CDF | 6954.99 | 6873.97 |

Linux PHP-visible memory tuples remain 7060 / 7060 / 6844 / 528704 for storage
and 516216 / 516404 / 516216 / 604184 for CDF. Three-process storage RSS spans
42,012,672–42,094,592 baseline and 41,771,008–41,791,488 candidate bytes; CDF
spans 42,377,216–42,385,408 and 42,229,760–42,262,528 bytes respectively.
Physical-memory direction therefore differs between platforms in these samples.

A separate best-of-seven operand-formatting comparison, repeated in alternating
baseline/candidate order, reports 1003.03 / 1007.43 versus 1011.93 / 1002.27 ns
on macOS and 819.18 / 815.76 versus 824.76 / 826.76 ns on Linux. Empty-loop
controls are 16.67 / 16.98 versus 16.60 / 16.55 ns on macOS and 18.08 / 17.45
versus 17.77 / 17.50 ns on Linux. These measurements show a small Linux formatting
cost; no universal zero-cost claim follows from replacing the state pointers.
The full logs and per-test PHPT verdicts are under `target/safe-kernel/stage32-*`.

After these measurements, master advanced from `a4ad502a` to `1d88c028`, changing
only Composer's concurrent progress display and related downloader code. Rebase
preserved the upstream `claim_lane` implementation and discarded checkpoint 31's
obsolete `claim_slot` spelling fix; that older function no longer exists upstream.
The engine tree before and after rebase is exactly
`57a7eb54f9376041aa60226399e8b60c10c515b2`. Lexer, parser and AST tree hashes also
match, and upstream's modified `progress.rs`, `download.rs` and `repository.rs`
are byte-identical to master. The earlier `script_services` argument-ownership
migration remains. Source proof is in `stage32-sync-source-proof.log`.
The full 1086-case, PHPT, optimized native-ABI and migration performance results
above are explicitly pre-sync measurements; they are not relabeled as runs on
the final integrated executable.

Post-sync integration gates pass 908 workspace tests (two ignored), 221
shadow-accounting engine tests on each platform, 42 macOS / 88 Linux focused
cases, and 161 cross-request HTTP responses on each platform. Formatting,
default builds and the macOS reduced-provider all-targets check pass with zero
compiler warnings. The final saved executable SHA-256 values are:

- macOS: `9fd91ef8d6f152258985184a759068ca993162350331330a776561ae37b509fe`
- Linux: `791ca21ae4938a562e120bf008b3c8eb3a8b68c49a946c78eaf059511bc43725`

One additional best-of-five integration comparison reports ns/op below. It compares
checkpoint 32 before/after the Composer sync, not checkpoint 31/32; these few
samples do not isolate the cause of timing changes.

| Benchmark | Pre-sync checkpoint 32 | Synced checkpoint 32 |
| --- | --- | --- |
| macOS empty opcode loop | 16.28 | 16.98 |
| macOS operand formatting | 1000.53 | 1005.17 |
| macOS fileinfo storage/detection | 4229.00 | 4167.65 |
| macOS fileinfo CDF | 6960.00 | 7040.40 |
| Linux empty opcode loop | 17.34 | 17.28 |
| Linux operand formatting | 819.97 | 827.26 |
| Linux fileinfo storage/detection | 3623.40 | 3602.74 |
| Linux fileinfo CDF | 6785.57 | 7015.74 |

Checkpoint 33 removes database parsing's raw Rust input/path cursors. Loader
arguments use `Option<&CStr>` / bounded pathname pairs; offsets, modifiers, values,
strength annotations, conditions, directive arguments and descriptions advance
borrowed `CStr` suffixes. Null sentinels become `Option`, not reconstructed
references. Native byte classification remains locale-dependent where it was
before, while rule whitespace retains its existing explicit ASCII definition.
The offset parser separately retains the final numeric-end byte used by legacy
diagnostics, even when the returned suffix has advanced beyond indirect syntax.

`database_native.rs` denies unsafe with local exceptions for actual `strtol`,
`strtoul`, `strtoull`, `strtod`, GUID `sscanf`, access and thread-local errno ABI
operations. Its Rust conversion helper validates a returned native end address
against the original string's start and terminating NUL before constructing a safe
suffix by indexing. It does not dereference the end pointer or reconstruct a
CStr from raw Rust storage. The internal conversion callback receives an ordinary
mutable reference to the end slot. Checked numeric conversions clear/capture
errno; unchecked offset/modifier/factor conversions preserve their old native
errno behavior without adding TLS reads. GUID output uses separately bounded
field addresses, preserving scanf widths and native integer layout; the parser
still advances the fixed 36 bytes only after its existing length check.

Native overflow preserves the original input cursor, while successful integer
parsing consumes the existing optional unsigned/size suffix exactly once. String
escapes retain their byte values and the trailing-backslash behavior. Typed rule
arrays and line buffers use bounded `c_text` views instead of `CStr::from_ptr`.
The existing host qsort remains: equal roots can carry distinct continuations,
and switching to a Rust unstable sort would not guarantee the same equal-key
permutation. This is actual C sort interoperability, not a new C shim hiding
parser pointer arithmetic. Static native diagnostic varargs still need a narrower,
compiler-enforced ABI boundary in the mixed parser module.

Seven new Rust tests exercise numeric tails, no-conversion and ERANGE, preserved
errno, invalid foreign end addresses (null/before/after the input), every prefix
of representative offset/escape expressions, offset diagnostic-end markers and
compiled-header diagnostic bytes. Three PHP cases add malformed cursor boundaries,
identical-root continuation ordering and fallback from four malformed compiled
headers. The header diagnostics also have direct Rust assertions because a
successful text fallback hides the stored compiled-header error from PHP.

A raw diagnostic probe found a pre-existing extra trailing newline in the reference's
`missing range; defaulting to 100` warning: the unmodified checkpoint-32 binary
emits 1408 bytes versus reference 1409. The new PHP cursor case follows the existing
`database_modifiers.php` handler's newline trimming; the raw probe is retained
separately so that this existing diagnostic discrepancy remains visible.
Two independent reviews found no concrete cursor, lifetime or native-signature
regression. Across fileinfo and its children, lexical `unsafe {` sites decrease
228 to 137, unsafe functions 21 to one (the C qsort callback), and `from_ptr` calls
18 to one (the existing native strerror comparison test). These counts include
tests and do not assert that the whole interpreter kernel is unsafe-free.

Checkpoint 33 macOS gates pass 1089 local differential cases, 45 focused fileinfo
cases, 228 shadow-accounting engine tests, 915 workspace tests (two ignored),
and the reduced-provider all-targets check, with zero compiler warnings. The
initial 161-response HTTP corpus also passes; the three new cases are added to
the persistent-worker corpus for expanded validation. The fileinfo PHPT corpus
remains 64 passed / 0 failed / 1 skipped / 0 stale on both checkpoint 32 and 33,
with no per-test verdict changes. The saved macOS executable SHA-256 is
`b298395c7dfe563767fb451c3c6f831d1d4e71cfcb40ffbc2db2e498d76c5ffb`.

macOS ns/op, best of five, in two sequential baseline/candidate pairs, using the
synced checkpoint-32 executable as baseline:

| Benchmark | Checkpoint 32 first / repeat | Checkpoint 33 first / repeat |
| --- | --- | --- |
| Empty opcode loop | 16.78 / 16.66 | 16.38 / 16.51 |
| Function call | 148.60 / 149.34 | 147.84 / 148.82 |
| Array write | 76.67 / 76.00 | 74.64 / 75.59 |
| Property write | 72.74 / 72.19 | 72.61 / 71.73 |
| Object-cycle GC | 2774.60 / 2821.25 | 2829.20 / 2831.85 |
| Array-cycle GC | 1506.40 / 1505.65 | 1503.20 / 1525.90 |
| Fiber switch | 578.60 / 583.45 | 577.69 / 573.92 |
| Fileinfo storage/detection | 3984.40 / 3944.40 | 3976.90 / 3949.55 |
| Fileinfo construction | 560.70 / 563.40 | 566.50 / 565.10 |
| Fileinfo custom loading | 23934.00 / 24092.00 | 24196.00 / 24446.00 |
| Fileinfo CDF | 6503.50 / 6517.70 | 6483.80 / 6522.90 |

PHP-visible memory tuples remain 7060 / 7108 / 6892 / 528868 for storage and
516384 / 516620 / 516432 / 604372 for CDF. Three-process macOS storage RSS spans
25,919,488–26,099,712 baseline and 25,968,640–26,214,400 candidate bytes; CDF
spans 26,361,856–26,624,000 and 26,296,320–26,558,464 bytes. These samples overlap;
they do not prove zero physical-memory cost. Custom loading is about 1–1.5%
slower in these samples; replacing raw cursors is not assumed to be cost-free.

Final checkpoint-33 validation also passes 17 optimized native-extension ABI
tests, 228 optimized shadow-accounting engine tests on Linux, 91 Linux focused
cases, and the expanded 170-response HTTP corpus on both platforms. All default,
reduced-provider and platform compiler logs contain zero warnings. The raw
trailing-newline discrepancy is unchanged on Linux as well: reference 1409 bytes,
baseline/candidate 1408 bytes. The saved Linux executable SHA-256 is
`88d68f8db54d8eda8aef1a0f78a2eaff1e088492eecc7e3834e597e2a402e2ca`.

Linux timings, ns/op, best of seven, against the synced checkpoint-32 executable:

| Benchmark | Checkpoint 32 | Checkpoint 33 |
| --- | --- | --- |
| Empty opcode loop | 16.67 | 17.16 |
| Object-cycle GC | 2671.13 | 2672.16 |
| Fiber switch | 569.15 | 575.90 |
| Fileinfo storage/detection | 3533.56 | 3544.67 |
| Fileinfo construction | 446.97 | 431.67 |
| Fileinfo custom loading | 8730.82 | 9038.08 |
| Fileinfo CDF | 6762.57 | 6576.07 |

Linux PHP-visible memory tuples remain 7060 / 7060 / 6844 / 528704 for storage
and 516216 / 516404 / 516216 / 604184 for CDF. Three-process storage RSS spans
41,660,416–41,684,992 baseline and 41,697,280–41,762,816 candidate bytes; CDF
spans 42,209,280–42,217,472 and 42,110,976–42,147,840 bytes. The Linux custom-load
sample is about 3.5% slower; these whole-executable measurements do not isolate
the cost of individual checks or prove a platform-independent bound.

A separate best-of-seven operand-formatting comparison, in two alternating
baseline/candidate pairs, reports 969.07 / 971.20 versus 967.90 / 967.13 ns on
macOS, and 808.19 / 809.46 versus 803.78 / 796.29 ns on Linux. Empty-loop controls
are 16.37 / 16.35 versus 16.85 / 16.40 ns on macOS and 17.15 / 17.13 versus
17.12 / 16.78 ns on Linux. Logs, raw outputs and per-test PHPT verdicts are under
`target/safe-kernel/stage33-*`. The changes are measured on master base
`1d88c028`; no Composer sync is mixed into this migration comparison.

Checkpoint 34 closes fileinfo's mixed Rust/ABI boundary. The fileinfo root now
uses `#![deny(unsafe_code)]`, and all 27 Rust logic modules use
`#![forbid(unsafe_code)]`. The generated `embedded_chunks.rs` remains unchanged
and inherits `rule.rs`'s prohibition. Actual native calls have local exceptions
in seven dedicated native modules; there is no blanket allow on a mixed driver.
Lexical unsafe blocks decrease from 137 to 48, including test oracles. The single
unsafe function is still the genuine C sort callback, now over Copy proxies.
This closes fileinfo's internal unsafe debt, not the allocator/fiber work elsewhere.

`printf.rs` composes bounded output from typed arguments and validates each
conversion's signedness, integer width, length modifier and precision arguments.
Only a sealed `Conversion` whose fields are private can enter `printf_native.rs`;
no generic macro forwards arbitrary Rust pointers/values to C varargs. `%n`, `%p`,
wide strings, long doubles and mismatched argument classes fail before the native
call. Existing dynamic rule-format validation remains in front of this boundary.
Plain text/precision truncation operates on bounded Rust bytes, including fields
without NUL. Padded/flagged text and numeric conversions retain native snprintf
spelling; padded nonterminated text receives owned termination outside PHP charges.
A C oracle exposed Darwin's zero padding for `%0s`, so this behavior stays native.
Output truncation, embedded NUL, reported length and native failure semantics are
preserved, including empty formats and C-int length overflow.

File metadata uses the standard library. Rust padding uses `Vec::resize`, with no
raw Rust pointer arithmetic or zero-fill operation. The single-read adapter accepts
a borrowed descriptor and uniquely borrowed spare capacity: the returned OS byte
count is checked before `set_len` exposes bytes initialized by the real read.
This remaining initialization proof depends directly on the external OS ABI;
it does not fabricate Rust padding or initialize unrelated Rust storage. It
preserves short reads and EINTR errors, and avoids eagerly touching a 7 MiB
reserved buffer for a tiny file. A socket-pair test keeps the writer open to
verify that this path reads once rather than waiting for EOF.

Regex escaping stays in safe Rust; owned foreign PCRE2 handles and ovector access
live in `regex_native.rs`. Match spans are checked against input length before
returning ordinary offsets. Locale ctype and native memcmp magnitude are exposed
through typed adapters. CDF names/date/elapsed buffers use unsigned byte slices.

Host qsort now only moves a 16-byte Copy integer proxy, matching the original
descriptor stride; C never moves a Box/Vec owner. Safe Rust computes silent ranks
for complete strength/wire keys, native qsort preserves the host's equal-key
permutation, and source/destination indices drive safe swaps of owned entries.
The real native comparator preserves the original right-then-left diagnostic
order and count for unsupported default factors. No accounting pause spans those
diagnostics; only sorting scratch metadata is excluded from PHP charges.
Mixed/equal roots and default-factor warnings have a new PHP differential case.

Four new Rust tests cover native-oracle printf bytes/lengths across capacities
0–128, non-UTF-8 and embedded NUL text, integer modifiers, floating spelling,
platform flags, precision, rejected argument types, huge reported widths, and
single-read initialized storage. Two new PHP cases cover exact diagnostic newline
bytes and proxy-sort results/warning counts. The old trailing-newline discrepancy
is fixed by retaining native warning LF/CR bytes in `capture_diagnostic`.
Independent formatter, call-site, ABI and proxy-sort reviews found no remaining
concrete issue after the ownership boundary was tightened.

The first candidate release caught two legitimate C-promotion call sites: recursion
limits passed promoted int values to `%hu`. The typed interface requires explicit
unsigned arguments; both call sites now pass `u32`. That failed candidate and its
logs are retained under `stage34-pre-promotion-fix/`; final gates restart from the
corrected source, rather than combining evidence from different candidates.

The corrected checkpoint-34 macOS executable passes 1091 local differential
cases, 47 focused fileinfo cases, 232 shadow-accounting engine tests, 919 workspace
tests (two ignored), 176 cross-request HTTP responses and the reduced-provider
all-targets check, with zero compiler warnings. Fileinfo PHPT remains 64 passed /
0 failed / 1 skipped / 0 stale on baseline and candidate, with no verdict changes.
The raw diagnostic probe now matches reference byte for byte: reference/candidate
1409 bytes, checkpoint-33 baseline 1408. The saved macOS executable SHA-256 is
`85169db8c3f75244169e294b9330ee7a1b02b899bcbc3fda8119481967a8f5f1`.

macOS ns/op, best of five, in two alternating baseline/candidate pairs against
the saved checkpoint-33 binary:

| Benchmark | Checkpoint 33 first / repeat | Checkpoint 34 first / repeat |
| --- | --- | --- |
| Empty opcode loop | 16.46 / 16.48 | 16.46 / 16.60 |
| Function call | 148.83 / 150.51 | 149.02 / 149.57 |
| Array write | 75.12 / 75.24 | 77.33 / 76.20 |
| Property write | 73.09 / 73.69 | 73.33 / 73.92 |
| Object-cycle GC | 2859.35 / 2854.40 | 2869.65 / 2861.65 |
| Array-cycle GC | 1585.75 / 1545.10 | 1536.35 / 1550.95 |
| Fiber switch | 579.72 / 586.25 | 582.61 / 584.10 |
| Fileinfo storage/detection | 3992.00 / 4042.60 | 3828.70 / 3842.65 |
| Fileinfo construction | 571.30 / 575.80 | 572.20 / 561.30 |
| Fileinfo custom loading | 24946.00 / 25042.00 | 24744.00 / 24786.00 |
| Fileinfo CDF | 6824.10 / 6833.30 | 6792.40 / 6713.70 |

PHP-visible memory tuples remain 7060 / 7108 / 6892 / 528868 for storage and
516384 / 516620 / 516432 / 604372 for CDF. Three-process storage RSS spans
25,968,640–26,198,016 baseline and 26,017,792–26,165,248 candidate bytes; CDF
spans 26,263,552–26,558,464 and 26,296,320–26,525,696 bytes. These sample ranges
overlap; they do not establish a general memory bound. The native formatter's
replacement is not assumed free merely because these detection samples improve.

Final checkpoint-34 gates also pass 17 optimized native-extension ABI tests,
232 optimized shadow-accounting engine tests on Linux, 93 Linux focused cases
and 176 cross-request HTTP responses there. All compiler logs are warning-free.
The Linux raw diagnostic probe also changes from baseline 1408 bytes to the
reference's exact 1409 bytes. The saved Linux executable SHA-256 is
`875e5e659e0d5832f621d0815f7772e2385438d0f58629d258eef2a10c3e7abd`.

Linux ns/op, best of seven, against checkpoint 33:

| Benchmark | Checkpoint 33 | Checkpoint 34 |
| --- | --- | --- |
| Empty opcode loop | 17.32 | 17.16 |
| Object-cycle GC | 2713.51 | 2716.36 |
| Fiber switch | 579.58 | 571.64 |
| Fileinfo storage/detection | 3578.28 | 3478.17 |
| Fileinfo construction | 451.89 | 440.85 |
| Fileinfo custom loading | 8928.39 | 9220.14 |
| Fileinfo CDF | 6798.88 | 6795.87 |

Linux PHP-visible memory tuples remain 7060 / 7060 / 6844 / 528704 for storage
and 516216 / 516404 / 516216 / 604184 for CDF. Three-process storage RSS spans
41,811,968–41,840,640 baseline and 41,766,912–41,783,296 candidate bytes; CDF
spans 42,213,376–42,278,912 and 42,278,912–42,299,392 bytes. The Linux custom-load
sample is about 3.3% slower even though detection improves by about 2.8%; these
whole-executable samples do not isolate individual checks or establish bounds.

A separate best-of-seven operand-formatting comparison, in two alternating
baseline/candidate pairs, reports 982.57 / 990.13 versus 986.93 / 992.47 ns on
macOS and 815.05 / 820.45 versus 808.53 / 817.92 ns on Linux. Empty-loop controls
are 16.44 / 16.42 versus 16.54 / 16.50 ns on macOS and 16.68 / 17.26 versus
16.73 / 17.19 ns on Linux. No overall zero-cost claim follows from closing the
unsafe boundary. Logs and per-test PHPT verdicts are under
`target/safe-kernel/stage34-*`; master base is `1d88c028` throughout this comparison.

### 8. Close the external ABI boundary and enforce it

Move unavoidable ABI operations into small adapters with ownership/lifetime
contracts. Rust computation and request-value manipulation outside those adapters
are compiler-prohibited from unsafe. Callbacks convert foreign handles to checked
request-local handles; C ABI process data Send/Sync obligations remain explicit.
Audit all feature/OS configurations and examples, not only the default CLI build.
No exception may justify a general Rust aliasing bypass merely because a foreign
function appears in the same file.

## Validation at migration boundaries

Build release before any differential run; never run a heavy suite concurrently
with a release build. Record commands, revision, counts and failures in local logs.

- Each ownership change: focused Rust invariant tests where useful, focused PHP
  cases and direct reference probes (merged stdout/stderr and exit status).
- Slots/GC: assignments, references, arrays/COW, typed properties, magic methods,
  closures/statics, WeakMap, reentrant handlers, Zend GC and destructor suites.
- Calls/fibers: argument storage, introspection, named/unpacked/by-ref arguments,
  native extension tests, all local fiber cases and Zend fiber tests, especially
  suspended native callbacks, destructor cycles and exception/bailout paths.
- Accounting: usage/peak, small/huge growth, OOM preflight and delayed OOM, output
  buffering, shutdown GC, extension payload release and reused worker isolation.
- Final: `cargo fmt --all --check`, zero-warning `cargo build --release`,
  `cargo test`, `tests/run.sh`, full Zend differential regression, applicable
  extension regressions, `python3 tests/bench/source_cache_check.py`, supported
  provider builds and Linux checks. Rebase master and rerun affected gates if it
  changes the tree. Known nondeterministic results require evidence, not blanket
  exclusion.

## Progress log

- Planning: inspected baseline architecture and internal unsafe mechanisms;
  identified an existing pinned reference in the main checkout for reuse after
  verifying its revision. This worktree initially has no build artifacts.
- Baseline at `dd577bce`: `cargo build --release` passed with zero warnings;
  `cargo test` passed (738 tests); `tests/run.sh` reported 1050 passed, 0 failed,
  0 skipped. Logs and the unchanged binary are in `target/safe-kernel/`.
- Stage 1 implemented and verified: safe `ReadPin<T>` guards and
  scoped root suppression replace manual Drop-field extraction and Keep pin
  destruction. Ordinary clones retain root notifications. Checked indexing replaces
  executor unchecked indexing, truthiness is safe, and static binding owns its
  storage Rc. `object`, `zval`, `vm::ops`, and `vm::closure` forbid unsafe code.
  Focused Rust tests cover pin release, owning clones, last-owner destructor
  queuing, reference-root removal, unchanged layout and host unwinding.
- The first policy-field representation grew `Zval` from 16 to 24 bytes and
  regressed `memory/oom_report_includes_header.php` (the intermediate run was
  1050 passed / 1 failed). Replaced it with an Option-backed guard that preserves
  the original handle/value layouts and public tuple-construction API. This is
  why allocation-size and layout checks are part of the gate.
- A direct typed-property probe exposed pre-existing leaked ManuallyDrop clones
  in compound assignment and inc/dec. Owning clones now release normally;
  `gc/typed_property_read_pin.php` matches the reference where baseline did not.
  `closures/static_initializer_reentry.php` also covers releasing the active
  closure's external owner and recursive static initialization.
- First checkpoint verified: 744 Rust tests passed with zero warnings; release
  build has zero warnings; formatting is clean; all 1052 local differential
  cases match the reference; all 89 warm-cache HTTP responses match. The 331
  original Zend GC/closure/fiber tests have identical per-test verdicts before
  and after: 324 passed, 6 failed, 1 skipped. The unchanged failures are the two
  GC timing tests, closure OOM, two fiber OOM cases and signal-async PID output.
- Existing opcode benchmarks, best of three runs (ns/iteration), baseline to
  checkpoint: empty loop 18.87 to 17.17; calls 147.66 to 148.73; array reads 56.52
  to 55.24; property reads 52.98 to 54.67. These are local samples, not a claim of
  statistical significance. Broader performance checks remain a final gate.
- Stage 2 implemented and verified: independently owned Arguments storage
  replaces the aliased mutable frame slice passed to Rust builtin handlers.
  Owned read views do not add PHP value owners, replacement releases values
  outside storage borrows, and explicit sharing preserves live backtraces.
  Frame snapshots remain value copies. The C extension ABI is unchanged;
  native-frame identity now uses stable argument-store identity. EXIF output
  arguments also use safe replacements. `args`, `vm::calls`, and
  `builtins::exif` now forbid unsafe code.
- Stage 2 gates: 751 Rust tests passed (2 ignored), 17 optimized native ABI
  tests passed, all 1053 local differential cases and 92 warm-cache HTTP
  responses matched. The default release build and provider-disabled CLI check
  have zero warnings. The 5432-test Zend baseline and candidate both reported
  5270 passed, 32 failed, 130 skipped, 0 stale. Four individual verdicts changed
  due to documented random output, recursive-fiber OOM allocation variability,
  and stack-limit wording. Both newly failing tests were reproduced with the
  original executable; no new deterministic failure was found.
- The first stage-2 local-suite run hit randomized OpenSSL EC coordinate
  lengths (31 versus 32 bytes). The same mismatch was reproduced with the
  saved stage-1 executable and documented in AGENTS.md. The test was retained;
  a complete rerun passed.
- Expanded opcode benchmark, best of three (ns/iteration), stage 1 to stage 2:
  empty loop 17.84 to 17.09; ordinary calls 147.95 to 147.58; builtin calls
  131.57 to 178.91; count fast path 40.09 to 39.37; array reads 52.63 to 53.39;
  property reads 54.57 to 54.97. Shared argument bookkeeping has a material
  cost on ordinary builtin calls (about 36% in this microbenchmark). It remains
  a measured optimization target; safety and parity do not imply performance
  neutrality. Logs and saved binaries remain in `target/safe-kernel/`.
- First collector slice implemented: root-buffer entries now own Weak handles
  rather than bare pointers. Collection and teardown upgrade them into the
  same temporary strong holds as before, preserving trial counts and slot
  order; expired entries remain holes. Three new Rust tests cover non-owning
  roots, buffered reference-cycle teardown and expired handles. Graph traversal,
  garbage holds and shared-array dismantling still require later migration.
- The first independent fileinfo slice removes its two internal C-shaped DER
  wrappers. The DER module now forbids unsafe; continuation-offset computation
  accepts references/slices and uses a typed span result. Raw state/buffer
  access remains in its callers pending the full fileinfo ownership rewrite.
  The baseline and candidate fileinfo suites have identical per-test verdicts:
  64 passed, 0 failed, 1 skipped, 0 stale.
- These slices pass 754 Rust tests (2 ignored) and a zero-warning release build.
  Four direct reference probes match output and exit status. The full Zend run
  again reports 5270 passed, 32 failed, 130 skipped, 0 stale; its only two
  changed verdicts versus stage 2 are documented random_int() cases; the new
  random-output mismatch was reproduced with the saved stage-2 binary. All
  1053 local differential cases match, all 98 expanded warm-cache HTTP responses
  match, and the provider-disabled CLI check has zero warnings. Formatting is
  clean. Logs and the saved stage-3 executable are in `target/safe-kernel/`.
- Promotable slot foundation implemented: `slot::ValueSlot` stores ordinary
  values inline, immutable read versions on escape, and stable writable cells
  on demand. It forbids unsafe and compile-asserts the existing 16-byte layout
  on 64-bit targets. Arguments uses it; EXIF output writes use its stable
  handles. Deletion/extraction retires old handles, taking a value preserves
  identity, and native payload cleanup can reenter only after the value borrow
  ends. Six Rust tests cover these invariants and calibrated allocation charges.
- Argument scalar queries and owned string/value copies avoid read promotion.
  The first lazy-storage benchmark did not improve because the string helper
  still requested an escaping read only to copy a string. It now uses the same
  owned-string semantics without that promotion. The before/after sample
  (best of three, ns/iteration) is: empty loop 17.12 to 17.06; calls 147.47 to
  149.62; builtin calls 179.33 to 168.50; count 37.85 to 39.95; array reads
  54.33 to 55.75; property reads 54.52 to 56.45. The builtin cost is partially
  recovered, not eliminated; these local samples are not significance claims.
- Slot checkpoint gates: 760 Rust tests passed (2 ignored), all 17 optimized
  native ABI tests passed, zero-warning release build and provider-disabled check,
  1053 matching local differential cases, and 98 matching warm HTTP responses.
  EXIF verdicts remain 105 passed / 1 failed; image verdicts remain 38 / 2;
  every per-test verdict in those two suites is unchanged. Zend reports
  5269 passed / 33 failed / 130 skipped / 0 stale. Its five changed verdicts
  are random output, recursive-fiber OOM, stack-limit wording, and bug76846's
  path-sensitive fatal line. The latter was reproduced on both saved stage 3
  and stage 4 with controlled identical executable/test paths; bounded self-cycle
  probes through 50000 objects also have identical usage/real-usage counters.
  The test remains enabled and its limitation is documented in AGENTS.md.
  Evidence is in `target/safe-kernel/stage4-*`; the active executable was restored
  and byte-compared after the controlled path tests.
- Typed collector graph implemented: raw Rc recovery, ManuallyDrop counts and
  graph pointer dereferences are removed. WeakMap edge callbacks provide typed
  borrowed owners; graph reads and garbage holds upgrade their recorded handles.
  Destruction still follows the existing order. `vm::gc` denies unsafe with one
  local temporary allowance for the remaining shared-array body detachment.
  Three new Rust tests cover expired handles, unique-array identity after graph
  release, and allocation-header release before callbacks. The new PHP case
  `gc/collector_array_reentry.php` exercises destruction mutating a live shared
  array during by-reference foreach and also runs in warm HTTP requests.
- Collector checkpoint gates: 763 Rust tests passed (2 ignored); all 17 optimized
  native ABI tests passed; release and provider-disabled check have zero warnings;
  all 1054 local differential cases and 101 warm HTTP responses match. SPL's 801
  per-test verdicts are identical to the saved slot checkpoint: 795 passed,
  4 failed, 2 skipped. Zend reports 5268 passed, 34 failed, 130 skipped, 0 stale;
  its only three changed verdicts are documented random-output tests.
- Typed lookup has measured costs. Best-of-three benchmark (ns/iteration), slot
  checkpoint to typed collector: empty loop 17.06 to 16.61; calls 145.44 to
  146.81; array reads 54.65 to 53.90; property reads 54.97 to 55.58. Cyclic GC
  with batches of 1000 object pairs rises from 2133.50 to 2662.85 ns/pair (about
  25%). A separate one-collection workload of 50000 pairs, two runs per binary,
  measures peak RSS 79.45–81.18 MB before and 87.08–88.20 MB after, about 7 MiB
  or 9% higher. Extra graph/index metadata is outside PHP request accounting;
  this is process memory overhead, not a PHP memory_limit increase. These are
  local measurements, not a general performance bound. Logs, probes and the
  saved candidate remain in `target/safe-kernel/stage5-*`.
- The direct-array DAG shortcut was not adopted. Reference probes of ordinary
  and nested value assignment produce finite copies, while explicit references
  create recursion, but that does not prove all kernel/native graph inputs lack
  direct array SCCs or preserve resource-release order without array detachment.
- Writable frame-location migration implemented: `Loc::Ptr` now carries a
  location descriptor rather than requiring a raw pointer. Frame/CV path bases,
  compound assignment, inc/dec and catch assignment resolve their current owner
  and slot index for each access. Name lookup uses the same descriptor when a
  variable resolves to a compiled CV. Non-owning Weak argument-store identities
  distinguish executions without adding a Frame field or retaining PHP values.
  The existing storage allocation is metadata and remains outside PHP charging.
  Frame snapshots have distinct identities; the Weak token reserves its address
  after retirement. Tests exercise stack/slot-buffer movement, owner retirement,
  snapshot isolation and payload release independently of token lifetime.
- Other location owners remain in the explicitly temporary `Slot::Legacy`
  variant. This centralizes the remaining pointer contract while allowing the
  frame migration; it is not removal of that unsafe debt. Slot access borrows
  are tied to the VM, preventing callers retaining them across PHP callbacks.
  This exposed a mutable array borrow across an undefined-key diagnostic; the
  fetch now resolves its container again after that callback. The differential
  case `functions/frame_location_reentry.php` exercises diagnostic callbacks,
  compound string/array writes, variable variables and PHP references, with
  and without extra arguments, and is included in warm HTTP requests.
- Frame-location checkpoint gates: 766 Rust tests passed (2 ignored), all 17
  optimized native ABI tests passed, a zero-warning release build and
  provider-disabled CLI check, all 1055 local
  differential cases and all 104 warm HTTP responses matched the reference.
  Zend totals equal the preceding collector checkpoint: 5268 passed, 34 failed,
  130 skipped, 0 stale. Four individual verdicts changed: the random deprecated
  constant value, GH-18572's accepted stack-limit wording, recursive-fiber OOM,
  and bug76846's documented allocation/path-sensitive fatal line. No new
  deterministic failure was found. Per-test verdicts and logs remain under
  `target/safe-kernel/stage6-*`.
- Best-of-three benchmark samples (ns/iteration), collector to frame locations:
  empty loop 17.49 to 17.37; ordinary calls 151.96 to 147.12; builtin calls
  169.54 to 165.97; array reads 55.77 to 54.35; array writes 48.08 to 61.06;
  property reads 57.70 to 56.51; property writes 69.22 to 69.45; cyclic GC
  2939.05 to 2856.25. A separate function-call probe with local assignment and
  compound assignment rises from 170.38 to 188.62. The material costs here are
  about 27% on array writes and 11% on that local-write call; small improvements
  elsewhere are local sample noise, not a performance guarantee. New write
  probes are included in the standard benchmark runner. The corrected local
  assignment probe is recorded in `stage5/6-local-write-bench.log`; the other
  samples are in `stage5/6-frame-bench.log`.
- Reference-location migration implemented: follow(), reference path bases,
  temporary/reference returns and hooked property references use scoped safe
  Reference.val borrows through non-owning metadata identities. Keep controls
  the original read-pin release; the existing temporary owning-value branch
  retains ordinary ZRef drop semantics. No extra PHP owner is added by reads,
  metadata upgrades, or slot clones. Array fetch, conversion diagnostics,
  compound string writes and unset now use separate pure operations and PHP
  callbacks; displaced values are destroyed after storage borrows end.
- Four new Rust tests cover reference-owner counts, retired metadata retaining
  neither payload nor allocation headers, distinct GC notifications for read
  and ordinary owners, and native cleanup reentering the replaced reference.
  The frame movement test now forces fresh frame/slot buffers while the old
  allocations are still live. The new differential case
  `functions/reference_location_reentry.php` covers reference replacement by
  diagnostic handlers and destructor reentry, and runs in warm HTTP requests.
- Native dimension handlers still expose legacy pointers, including WeakMap's
  already-referenced payload (`builtins/classobj.rs::read_dim_slot`) and SPL
  array slots. Those require their native/container owner migration; this
  checkpoint does not claim every reference payload or slot path is safe.
- Reference-location checkpoint gates: 770 Rust tests passed (2 ignored), all 17
  optimized native ABI tests passed, a zero-warning release build and
  provider-disabled CLI check, all 1056 local
  differential cases and all 107 warm HTTP responses matched. Zend reports
  5270 passed, 32 failed, 130 skipped, 0 stale; its only two changed verdicts
  versus the saved frame checkpoint are random deprecated attribute outputs
  changing from fail to pass. SPL reports 794 passed, 5 failed, 2 skipped,
  versus the saved executable's 795/4/2. The sole changed verdict is
  SplObjectStorage/gh14639's allocation-sensitive fatal line. A controlled
  identical-executable-path comparison reproduces exactly the same line-4
  fatal in both old and new binaries versus reference line 5 (same limit and
  allocation size). The candidate was restored and byte-verified afterward;
  evidence is `stage7-spl-oom-controlled.txt`. No new deterministic failure was
  found; all tests remain enabled. Logs remain in `target/safe-kernel/`.
- Best-of-three CPU samples (ns/iteration), frame to scoped-reference locations:
  empty loop 16.63 to 16.92; ordinary calls 151.58 to 151.98; local-write calls
  188.80 to 193.05; builtin calls 165.59 to 169.27; array reads 52.88 to 52.01;
  array writes 60.68 to 64.58; writes through array references 82.42 to 106.30;
  property reads 55.24 to 55.14; property writes 67.45 to 67.70; cyclic GC
  2837.10 to 2854.85. Reference-array writes cost about 29% more and plain
  array writes about 6% more in these local samples. Metadata allocation and
  weak-handle upgrades are optimization work, not PHP memory-limit charges.
  These samples do not establish performance neutrality or general bounds.
- Static-cell and boxed-temporary location migration implemented. CellOwner
  retains the existing Rc<RefCell<Zval>>; TemporaryOwner retains the original
  PHP-charged Box<Zval> inside a RefCell. Only outer Rust metadata is untracked.
  Slot holds Weak metadata, so keeper release still destroys the original
  payload and allocation header at the same point. All static-cell pointer
  extraction and temporary-slot raw pointer construction in vm/paths.rs are
  removed. Single-element keeper vectors retain capacity one; generic path
  keeper vectors retain their existing push/growth behavior. The explicit
  incdec temporary-before-segment-before-container release order is unchanged.
- Four new Rust tests cover cell/PHP owner counts, no charge added by metadata,
  charge release while weak identities survive, original temporary Box charges,
  and native cleanup reentering both owner kinds after replacement. New cases
  `oop/static_cell_location_reentry.php` and `oop/temporary_location_cleanup.php`
  exercise static diagnostic replacement, typed static references, destructors,
  temporary ArrayAccess writes and incdec cleanup; both run in warm HTTP requests.
- A probe of `var_dump(++$outer['increment'][0])` through nested ArrayAccess
  reproduces an existing missing-argument fatal in the saved reference-location
  binary, while PHP returns 6. The temporary cleanup regression uses an explicit
  inner object variable to exercise the runtime incdec temporary location. The
  separate nested-expression compiler limitation is preserved as an exploratory
  probe in `target/safe-kernel/stage8-nested-incdec-preexisting.php`; it is not a
  compatibility claim or a waived failure caused by this migration.
- Cell/temporary checkpoint gates: 774 Rust tests passed (2 ignored), all 17
  optimized native ABI tests passed, a zero-warning release build and provider-disabled CLI check, all 1058 local
  differential cases and all 113 warm HTTP responses matched. Zend reports
  5268 passed, 34 failed, 130 skipped, 0 stale; its only two changed verdicts
  from the previous checkpoint are the same documented random deprecated
  attribute outputs. SPL's 801 per-test verdicts are identical: 794 passed,
  5 failed, 2 skipped. Both new PHP cases were also compared directly with the
  reference, including exit status. No new deterministic failure was found.
- Best-of-three CPU samples (ns/iteration), reference to cell/temporary locations:
  empty loop 16.30 to 16.37; ordinary calls 153.25 to 148.73; array writes
  64.89 to 65.89; writes through array references 102.17 to 107.88; property
  writes 67.09 to 70.34; static-property writes 94.68 to 116.22; temporary-array
  writes 208.25 to 231.38; cyclic GC 2791.25 to 2793.05. The new owner metadata
  costs about 23% on static-property writes and 11% on temporary-array writes
  in these local samples; other samples vary as shown. PHP-visible allocation
  charges are unchanged by metadata promotion and retirement in the new Rust
  tests. This does not establish process-memory or performance neutrality.
  Saved binaries, probes and logs remain in `target/safe-kernel/stage8-*`.
- Declared-property migration implemented: VM property fetch/ref/hook backing
  locations resolve an object owner and index rather than storing property
  pointers. Existing object pins are promoted in place only when needed, with
  unchanged vector position/capacity and PHP owner count. Delayed fetch pins
  remain delayed until the original caller adds them. Pending identities are
  opaque equality keys, never ownership-recovery pointers. Fixed-size compile
  assertions retain the 16-byte keeper and 32-byte location on 64-bit targets.
- Direct declared writes and reflection raw setters now borrow the caller's
  object through the common assignment logic, with no addressing-only object
  clone. Property borrows end before type callbacks or displaced-value cleanup.
  Reference binding, hook backing reference stores and rejected XSL writes also
  release old values outside the property borrow. Dynamic buckets and native
  property hooks remain explicit Legacy debt.
- Four new Rust tests cover in-place pin promotion, unchanged owner counts and
  charges, delayed binding after forced property-buffer replacement, keeper
  payload release while weak metadata survives, and cleanup reentering a direct
  borrowed assignment. `oop/declared_location_reentry.php` covers diagnostic
  replacement, typed references, nullable initialization, hook backing storage,
  lazy ghost/proxy forwarding, reflection raw writes and destructor reentry.
  It is included in warm HTTP requests.
- Declared-property checkpoint gates: 778 Rust tests passed (2 ignored), all 17
  optimized native ABI tests passed, a zero-warning release build and provider-disabled CLI check, all 1059 local
  differential cases and all 116 warm HTTP responses matched. Zend reports
  5270 passed, 32 failed, 130 skipped, 0 stale; only two documented random-output
  verdicts changed, both from fail to pass. Reflection's 541 per-test verdicts
  are identical between the saved cell/temporary binary and candidate:
  530 passed, 3 failed, 8 skipped. SPL's 801 verdicts also remain identical:
  794 passed, 5 failed, 2 skipped. The new PHP case was compared directly,
  matching exit 0 and all 454 output bytes. No new deterministic failure found.
- Best-of-three CPU samples (ns/iteration), cell/temporary to declared locations:
  empty loop 16.23 to 18.09; ordinary calls 146.35 to 144.89; array writes
  65.51 to 67.96; reference-array writes 107.10 to 104.00; property reads
  55.01 to 55.90; direct property writes 68.09 to 67.34; writes through declared
  array properties 136.37 to 161.90; static writes 112.91 to 113.41; cyclic GC
  2735.35 to 2709.95. Declared-array-property writes cost about 19% more.
  The unexpected empty-loop difference was rechecked in two alternating
  best-of-five pairs: 15.48 to 16.16 and 15.95 to 16.42, about 3–4% higher.
  This control cost remains an optimization concern; the local samples do not
  establish neutrality or general bounds. Metadata promotion preserves measured
  PHP charges in Rust tests, not an assertion of process-memory neutrality.
  Logs and saved binaries remain under `target/safe-kernel/stage9-*`.
- Dynamic-property migration implemented: ordinary dynamic fetches and reference
  targets no longer extract raw Rust bucket pointers. Locations retain weak
  object-keeper metadata and a weak buffer identity plus offset; reference-valued
  entries use the existing reference-owner path. The original object pin is
  promoted in place at its original point. Rejected writes release their input
  after the table borrow ends, including cleanup that can reenter PHP.
- Direct dynamic assignments borrow the caller's object rather than promoting
  keeper metadata. The plain-value branch replaces immediately without PHP
  callbacks between lookup and replacement; the reference branch retains the
  reference and assigns through it. The caller's original object pin is still
  released at its original point. A native-cleanup test verifies replacement
  visibility, unchanged PHP owner counts, and reborrowing the dynamic table
  during displaced-value cleanup.
- The PHP regression also covers nested dynamic-array restoration and typed
  reference coercion that reenters dynamic writes. An additional exploratory
  coercion probe deletes the addressed typed-reference bucket and grows the
  table; both pinned PHP and the saved prior checkpoint exit with SIGSEGV,
  while the candidate completes. It is archived outside the acceptance corpus
  as `target/safe-kernel/stage10-typed-reference-reference-crash.php`, rather
  than treating a reference crash as expected PHP output. This does not waive
  a deterministic regression introduced by the migration.
- A separate interior-deletion probe exposes an existing deterministic
  compatibility gap: after coercion deletes a non-tail bucket without reuse,
  pinned PHP writes into the removed bucket and exposes its old string hash
  as an integer key, with a live count inconsistent with its visible entries.
  The saved prior checkpoint also differs from PHP (it exposes the old string
  key); the candidate rejects the deleted-bucket write instead. The probe and
  both outputs are archived as `stage10-deleted-interior-*` in the scratch
  directory. General array storage must distinguish physical bucket contents,
  erased keys and logical used/live counts if this behavior is implemented.
  This remains a known failed compatibility probe, not a claimed matching case
  or an assumption that every reference discrepancy is nondeterministic.
- Pinned Zend sources (`50207d1f5ad`, `zend_vm_def.h` assignment-op path and
  `zend_hash.c::zend_hash_do_fresize`) and direct probes establish address reuse:
  deleting a tail property and reinserting without growth reuses its offset;
  another property can occupy that offset; full-table compaction preserves the
  buffer while moving values; capacity growth retires it. The saved prior binary
  exits with SIGSEGV on the growth probe; the candidate matches reference exit 0.
  `oop/dynamic_location_reentry.php` covers all these cases and warm requests.
- Arrays now track logical Zend capacity independently of Rust Vec capacity.
  Full mixed tables compact at Zend's hole threshold or grow; packed-to-mixed
  conversion retires the buffer identity. Token metadata is lazy, uncharged and
  does not retain a PHP value, key or table. Niche-encoding the existing nonzero
  copy-source identity preserves the measured 160-byte ZArray layout; keeper
  and location sizes remain 16 and 32 bytes on the checked 64-bit target.
  Seven array tests and one location test cover offset reuse, growth, compaction,
  temporary value extraction versus deletion, COW/representation changes,
  metadata charges and keeper release. Array shift,
  unshift and sorting lifetime rules still need path-specific verification before
  these tokens can replace every general array location; current consumers are
  dynamic properties. This is not yet safe interior mutation of array values.
- Best-of-five CPU samples (ns/iteration), declared to dynamic locations:
  empty loop 17.28 to 16.90; ordinary calls 148.88 to 151.54; array writes
  68.44 to 72.78; reference-array writes 106.27 to 112.13; declared-property
  writes 68.89 to 69.81; declared-array-property writes 161.28 to 170.69;
  dynamic-property writes 92.80 to 93.59; static writes 114.99 to 116.92;
  cyclic GC 2837.50 to 2860.45. Ordinary/reference-array and declared-array-
  property writes cost about 5–6% more in these samples. An initial version
  promoted keeper metadata for every direct dynamic write and cost about 33%
  more; the borrowed direct path removes that measured increase. These local
  samples do not establish general performance or process-memory bounds.
  PHP charge/layout invariants are checked separately. Saved binaries and
  logs remain under `target/safe-kernel/stage10-*`.
- Dynamic-property checkpoint gates: 787 Rust tests passed (2 ignored), all
  17 optimized native ABI tests passed, release and provider-disabled CLI
  builds have zero warnings, all 1060 local differential cases and 119 warm
  HTTP responses matched. The new case also matched directly: exit 0 and
  392 output bytes. On the same current 5436-test Zend corpus, the saved
  declared-property binary reports 5272 passed, 31 failed, 130 skipped,
  3 stale; the candidate reports 5270/33/130/3. Changed verdicts are the
  documented random deprecated attributes, random float-cast input, gh18572
  wording, and recursive-fiber OOM. Running both binaries at the same CLI
  path makes the OOM output byte-identical (exit 255, line 5); the candidate
  was restored and hash-verified afterwards. SPL reports 795/5/2/1 over 803
  tests, with no changed prior verdicts (two new corpus files account for
  the added pass/stale). Standard array's 852 verdicts are exactly identical
  to the saved binary: 826/17/9/0. No new deterministic suite failure found;
  the explicitly recorded exploratory compatibility gaps remain unresolved.
- Scoped array-query checkpoint gates: 788 Rust tests passed (2 ignored),
  including the compile-fail lifetime test; release and provider-disabled CLI
  builds have zero warnings. All 12 stream-context PHPT verdicts match the
  saved dynamic-property binary (all passed), and all 119 warm HTTP responses
  match PHP. A direct context/reference/callback/include-backtrace probe matched
  exit 0 and all 518 output bytes. Zend reports 5271 passed, 32 failed,
  130 skipped, 3 stale over the same 5436 tests; its only three verdict changes
  from the dynamic-property checkpoint are documented random attribute and
  float-cast outputs. This checkpoint prepares the read boundary; it does not
  remove the remaining shared-array mutation or introduce a mutable body yet.
  Logs, the layout model and saved binary remain under `target/safe-kernel/stage11-*`.
- Snapshot/query CPU samples use the same executable path for both binaries,
  with candidate restoration hash-verified. Best-of-five ns/iteration, scoped
  queries to bulk snapshots/queries: empty loop 16.92 to 17.90; calls 150.50
  to 153.35; array reads 53.03 to 56.26; array writes 74.00 to 77.09;
  reference-array writes 114.21 to 116.35; property reads 55.39 to 57.76;
  property writes 70.17 to 70.23; property-dimension writes 171.67 to 170.98;
  dynamic-property writes 92.57 to 95.17; static writes 117.32 to 117.66;
  cyclic GC 2863.55 to 2859.15. A second pair gives empty loop 16.95 to
  18.49, calls 150.81 to 151.61, array reads 54.07 to 57.65, property reads
  55.91 to 57.70. The approximately 6% array-read and 6–9% control-loop
  increases remain measured optimization concerns; the control-loop cause
  is not established. These samples do not establish performance neutrality
  or process-memory bounds. Logs are in `target/safe-kernel/stage12-*`.
- Bulk snapshot/query checkpoint macOS gates: 789 Rust tests passed (2 ignored),
  all 17 optimized native ABI tests passed, release and provider-disabled CLI
  builds have zero warnings, all 1060 local differential cases and 119 warm
  HTTP responses matched. Direct user-sort callback probes also matched exit 0
  and all 165/302 output bytes. Against the saved scoped-query binary, all
  852 standard-array, 169 serialization, 97 JSON and 122 socket verdicts are
  identical: respectively 827/16/9/0, 168/0/1/0, 91/6/0/0 and 74/4/43/1
  (pass/fail/skip/stale). SPL reports 795/5/2/1 over 803 tests; its only changed
  verdict is the known gh14639 OOM path effect. Running both binaries at the
  same executable path produces identical complete OOM output and exit 255,
  with candidate restoration hash-verified. Zend reports 5270/33/130/3 over
  5436 tests; only one documented random deprecated-constant verdict changes
  from the prior checkpoint. No new deterministic suite failure was found.
  This is read-boundary preparation; shared array storage and GC detachment
  still require implementation.
- Linux verification uses the pinned-reference image, with this worktree and
  an isolated target-cache volume; the main worktree/container's target was
  mounted read-only to seed that cache. Final Linux release compilation has
  zero warnings. All 122 socket verdicts are identical to the saved Linux
  baseline: 92 passed, 6 failed, 23 skipped, 1 stale. All 119 Linux warm HTTP
  responses also match the reference. Three identity allocators now use the
  standard library's `try_update` spelling: the prior spelling is deprecated
  on Linux rustc 1.100.0; the replacement also compiles and passes the gates
  on macOS rustc 1.97.1. The checked increment, ordering and exhaustion policy
  are unchanged. The temporary test container was removed; its isolated cache,
  Linux binary, verdicts and logs remain available for subsequent checks.
- Displaced-value CPU samples use the same executable path, with restoration
  hash-verified. Best-of-five ns/iteration, bulk queries to displaced values
  (including the native archive-order fix): empty loop 16.47 to 16.29; calls
  146.93 to 147.94; array reads 54.18 to 52.29; array writes 74.04 to 72.08;
  reference-array writes 110.19 to 108.96; property reads 54.18 to 53.01;
  property writes 68.45 to 68.16; property-dimension writes 166.58 to 166.64;
  dynamic writes 90.89 to 90.60; static writes 114.68 to 114.89; cyclic GC
  2689.50 to 2702.80. A second pair gives empty loop 16.71 to 16.42, calls
  148.73 to 146.07, array reads 54.85 to 52.79 and property reads 57.05 to
  54.31. These samples do not establish general performance or memory bounds,
  nor attribute small differences specifically to allocation removal. The
  retained-allocation test proves the targeted inline replacement change.
- Displaced-value checkpoint gates: 791 Rust tests passed (2 ignored), all
  17 optimized native ABI tests passed, and all 1060 local differential cases
  matched. Default/reduced-provider macOS checks and the Linux release build
  have zero warnings. All 119 warm HTTP responses matched on each platform;
  Linux's default-provider slot and argument unit tests passed 7 and 9 cases,
  including allocation and cleanup reentry. Enabling these tests exposed the
  existing DOM-before-Lexbor archive-order requirement; commit 137b3522 fixes
  the actual native archive ordering. Zend reports 5269/34/130/3 over 5436
  tests, with only three documented random deprecated-attribute verdict flips
  from the prior checkpoint. All 803 SPL verdicts remain identical:
  795/5/2/1. Direct argument-storage/reentry probes matched exit 0 and all
  1045/192 output bytes. The test container was removed; isolated Cargo/target
  caches, binaries and logs remain under the documented test setup and
  `target/safe-kernel/stage13-*`. Shared array storage is still not implemented.
- Versioned-bucket CPU samples use the same executable path, with candidate
  restoration hash-verified. Best-of-five ns/iteration, displaced values to
  versioned buckets: empty loop 16.68 to 16.27; calls 145.79 to 147.09; array
  reads 52.78 to 53.10; array writes 71.95 to 72.88; reference-array writes
  112.64 to 109.33; property reads 53.97 to 55.08; property writes 67.48 to
  67.81; property-dimension writes 165.46 to 169.61; dynamic writes 87.78 to
  90.25; static writes 115.96 to 113.79; cyclic GC 2732.05 to 2721.45. These
  samples include small regressions and do not establish general performance
  neutrality or memory bounds. Logs remain under `target/safe-kernel/stage14-*`.
- Versioned-bucket macOS gates: 797 Rust tests passed (2 ignored), all 17
  optimized native ABI tests passed, default/reduced-provider checks have zero
  warnings, and all 1060 local differential cases plus 119 warm HTTP responses
  matched. Tests verify unchanged string/reference/nested-array owner counts,
  unchanged charged PHP memory during promotion, metadata reuse, fresh COW
  payload owners, move extraction, mutation after read release, and iterative
  cleanup through 16,384 promoted array levels. Two compile-fail examples
  enforce the owner lifetime and mutation exclusion.
  Against the saved displaced-value binary, all 803 SPL verdicts remain
  identical (795/5/2/1). Zend's 5436 tests report 5272/31/130/3 versus
  5270/33/130/3; only two known random deprecated-attribute tests changed.
  Standard array's 852 tests report 826/17/9/0 versus 827/16/9/0; only
  `array_rand.phpt` changed. Three repeat probes per binary confirm both
  alternate pass/fail, with identical exit 0 and output preceding the final
  two randomly sampled keys. No new deterministic suite failure was found.
  This checkpoint integrates key/value storage, but shared-body mutation and
  safe GC detachment are still pending.
- Versioned-bucket Linux release compilation has zero warnings. All four new
  optimized entry-read tests pass, including real PHP heap accounting and
  deep iterative cleanup; the actual integrated layout assertions hold on
  Linux rustc 1.100.0 as well as macOS rustc 1.97.1. All 119 Linux warm HTTP
  responses match the pinned reference. The isolated test container was
  removed, retaining its Cargo/target caches and saved release binary.
- Remaining work is active: VM/array writable locations, final GC array detachment, explicit memory accounting,
  safe suspension ownership, C-style Rust ports including fileinfo, and
  narrowing all ABI exceptions. This checkpoint does not establish an
  unsafe-free kernel.
