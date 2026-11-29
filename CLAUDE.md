# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

`php-rs`: a PHP 8.5 interpreter in Rust that closely follows php-src (Zend). Success means
**output identical to the reference `php` byte for byte**. When behavior is unclear, check how
Zend does it (`zend_language_scanner.l`, `zend_language_parser.y`, `zend_compile.c`,
`zend_vm_def.h`) and match it, including warning text and evaluation order.

The compatibility target is PHP **8.5.14-dev**, pinned to php-src `50207d1f5ad`.
Build the reference CLI using `python3 scripts/build_reference_php.py /path/to/php-src`.
The primary runners default to `target/php-reference-8.5.14-dev/sapi/cli/php`;
`REF_PHP` is an explicit override. The build uses an isolated worktree and does not
replace the installed PHP. See `docs/php-8.5.14-upgrade.md` for validation and limitations.

## Commands

```bash
cargo build --release                 # test scripts expect target/release/php-rs
cargo test                            # all Rust unit and doc tests
cargo test -p php-lexer <name>        # one lexer test
cargo test -p php-parser <name>       # one parser test
cargo fmt --check                     # required formatting check
cargo fmt                             # apply rustfmt.toml formatting
cargo build --profile dist            # historical alias of optimized release settings
scripts/check_linkage.sh              # php-rs dylibs vs the reference php's (otool -L)

target/release/php-rs --run f.php     # execute
target/release/php-rs f.php args...   # default execution form; remaining args become $argv
target/release/php-rs -r 'echo 1;'    # code without tags; -a shell; -l lint; -m/-i/-v
target/release/php-rs --tokens f.php  # token dump (like PhpToken::tokenize)
target/release/php-rs --ast f.php     # debug-print the AST
target/release/php-rs --check f.php   # syntax check (like php -l)
target/release/php-rs --parse-all *.php

# The option table lives in crates/php-cli/src/cli.rs (clap derive); the
# order-dependent mode conflicts stay in direct.rs. clap's help and exit code 2
# for a bad option are deliberate divergences from php_cli.c.

# Differential suite: every tests/cases/**/*.php is run through php-rs and `$REF_PHP -n`;
# merged stdout+stderr must match. No expected-output files are stored.
tests/run.sh
python3 -I scripts/phpt.py -j 16 DIR_OR_FILE...  # PHPT differential runner; --self-test
python3 -I scripts/phpt.py -v -o failures.txt /Users/eagle/Sourcecode/php-src/tests/lang
python3 -I scripts/diff_lexer.py  [php-src dir] [ref php]   # lexer vs PhpToken::tokenize
scripts/diff_parser.py [php-src dir] [ref php]   # parser accept/reject vs php -l
```

`scripts/phpt.py` is the PHPT harness: it parses every section, honors `--EXTENSIONS--`,
`--SKIPIF--`, `--ENV--`, `--INI--` and `--CLEAN--`, and translates `--EXPECTF--` exactly as
`run-tests.php` does. It separates *our* bugs (`failed`) from stale tests (`stale`: the
reference itself mismatches the test's own `--EXPECT--`). See `AGENTS.md` for the workflow
notes and the list of known flaky/stale tests.

`tests/run.sh` discovers `tests/cases/**/*.php`, builds no binary itself, and compares merged
stdout/stderr against `REF_PHP -n`; build release first. A `// requires: extension` line skips
a case when the reference PHP lacks that extension. To check one differential
case, compare `target/release/php-rs --run x.php` with `php -n x.php` directly. Formatting uses
`rustfmt.toml` (edition 2024).

`[profile.release]` sets `incremental = false` on purpose: rustc 1.97.1 miscompiles php-engine
incrementally (emptying every `-d` value). Do not re-enable it. Release uses ThinLTO
and one codegen unit; `dist` inherits the same settings. This keeps the tested production binary and benchmark code generation
aligned (phase 5 measurements in `docs/wordpress-performance.md`). CI (`.github/workflows/php-ls.yml`)
only builds and tests `php-ls` on Linux with `-Dwarnings`. The engine links macOS-only native
libraries, so the workspace build, `cargo test` and the differential suites run only locally.

**Scratch files are per-agent.** Never use a fixed path like `/tmp/t.php` or `/tmp/p1.php` —
parallel agents overwrite each other's probes and report invented results (seen: openssl and
sqlite3 agents clobbering `/tmp/p1.php`). Use a directory unique to you:

```bash
S=$(mktemp -d /tmp/php-rs-XXXXXX)   # one per agent/session, reused for its probes
```

## Architecture

The pipeline is lexer → parser → AST → compiler → bytecode → VM. Each stage is its own
crate under `crates/`:

- **php-lexer**: modelled on `zend_language_scanner.l`. It behaves like `token_get_all`:
  every byte belongs to exactly one token, including whitespace and comments. Tokens are byte
  spans, and the parser decodes string values.
- **php-parser**: `src/zend.y` is the Zend yacc grammar with its actions stripped. `build.rs`
  compiles it with lrpar in `GenericParseTree` mode and generates `token_map.rs`/`rule_map.rs`.
  `src/lib.rs` maps php-lexer tokens to lrpar lexemes. `src/tree.rs` walks the generic parse
  tree and builds `php_ast` nodes, keyed by rule name. Grammar changes go in `zend.y`; AST
  construction goes in `tree.rs`. Literal decoding is in `lit.rs`.
- **php-ast**: `Expr`/`Stmt` types, each carrying a source line.
- **php-engine**: the sole runtime. `compile/` turns AST into Zend-like op arrays (`src/opcode.rs`),
  `vm/` executes zvals, call frames, errors, includes/eval, generators, fibers and GC, and
  `builtins/` implements extension functions/classes. Builtin signatures are compiled from the
  php-src stubs in `stubs/`; native behavior is registered in `builtins/mod.rs` and native class
  behavior in `builtins/classes.rs`. Its `build.rs` slices the stubs into per-declaration
  snippets (parsed lazily on first use) and compiles vendored php-src C with `cc`
  (`third_party/`: timelib, lexbor, dom, xml, xsl, `pdo_mysql/mysql_shim.c`; plus
  `shim/intl_shim.cpp`). It also links the same system/Homebrew dylibs the reference `php` does.
- **php-cli**: the `php-rs` binary. `--run` and the default file invocation execute through
  `php_engine::Vm`; buffered output is owned by the VM.
- **php-ls**: an LSP 3.17 language server (`target/release/php-ls`) built only on the
  lexer/parser/AST front end, not the engine. See `docs/php-ls.md`.

`glob()`, `glob://`, SPL glob iteration and ZipArchive glob expansion share the
Rust implementation in `crates/php-engine/src/glob.rs`. It uses the `glob` crate
for segment matching and handles PHP's byte paths, brace expansion and flags.

Cross-cutting details:
- Temporary object/reference ownership uses `read_pin::ReadPin` rather than
  manually extracting fields from Drop wrappers. Releasing a non-final read pin
  suppresses possible-root notification; a final owner still runs ordinary
  destruction. Ordinary handle clones remain PHP owners. Keep `ZObj`/`ZRef`
  pointer-sized and `Zval` 16 bytes on 64-bit targets: enlarging them changes
  allocation sizes and OOM diagnostics. `object`, `zval`, `read_pin`, `vm::ops`
  and `vm::closure` forbid unsafe code. The remaining migration and compatibility
  gates are in `docs/safe-rust-kernel.md`.
- `args::Arguments` owns stable call-argument slots. Frame snapshots clone PHP
  values; execution shares slots explicitly. Reads retain immutable storage
  without cloning the PHP value or keeping RefCell guards across callbacks.
  `slot::ValueSlot` keeps ordinary values inline, promotes escaping reads to
  immutable versions, and promotes escaping writes to stable `SlotHandle`s.
  Retiring an owning slot clears its value before native payload cleanup;
  old handles cannot write into a reused position. Scalar queries and owned
  argument copies avoid read promotion. This 16-byte slot is currently used
  by Arguments; other owner storage is still being migrated.
  `replace`/`take` update slots; writes through PHP references still use ZRef.
  Replacement returns `args::DisplacedValue`: inline old values move out
  directly, while promoted old values retain their existing immutable version.
  Cleanup or `into_value()` happens after the storage borrow. `Argument` remains
  the separate 8-byte read view; replacing an inline value needs no read allocation.
  ArgumentValues retains the backing buffer owner while values live in slots;
  unique full into_values recovers that buffer, and shared/range views copy into
  exact-capacity owned values. Clone, stack-array construction and fresh growth
  also retain provenance. Legacy Vec inputs remain explicitly unowned until
  their producers migrate; no retrospective charge is inferred. Original
  argument-buffer capacity stays charged, while the extra Rust ownership
  metadata is untracked. `Call.args` and `Frame.slots` retain their original
  24-byte field sizes through `ValueBuffer`: its optional boxed OwnedVec
  descriptor is excluded Rust metadata, while payload capacity stays charged.
  Empty buffers need no descriptor. Simple user calls move the same descriptor
  and payload into frame slots; builtin arguments recover the payload owner
  before slot projection. Cloning copies values into a fresh exact-sized buffer,
  and consuming iteration retains the old capacity until physical release.
  A per-thread cache retains at most 32 empty ownership descriptors after
  payload release or transfer; it retains no PHP values, capacity or live lease.
  `Frame.calls` uses a 24-byte `CallBuffer<Call>` around an owned payload.
  Its safe typed metadata policy occupies the remaining two words; the Call-only
  thread cache retains at most 32 empty descriptors after payload release,
  including unwind cleanup. Clone allocates the outer capacity before cloning
  arguments. Exceptional and abandoned-generator cleanup pops pending calls
  inside out, while ordinary clear preserves Vec capacity and drop order.
  Parked generator and recursive synthetic frames use pointer-sized OwnedFrame
  handles. Their fixed header ticket preserves the original 304-byte request;
  clone allocates the destination before cloning children. Moving a frame to
  the VM stack retains its empty box/ticket until the old owner's scope ends,
  matching the original Box move and its delayed physical deallocation.
  Native Context snapshots and Reflection positional invocations retain owned
  argument values through callbacks; the owned invocation bridge shares the
  legacy Vec entry point's preparation and source-buffer release order.
  Constructor cleanup snapshots remain alive until after frame retirement and
  promoted-property assignment. These transfers do not exempt native Context's
  raw VM/context pointers from the remaining ownership audit.
  `args`, `slot`, `vm::calls` and `builtins::exif` also forbid unsafe code.
- Writable frame paths resolve `vm::location::Slot::Frame` by an argument-store
  Weak identity and slot index on each access. The identity allocates only when
  first needed, survives frame/buffer movement, and does not retain PHP argument
  values after return. Snapshot frames have distinct identities. Slot borrows
  are tied to the VM borrow, so diagnostics must finish before the slot is
  resolved again. `Slot::Reference` uses Weak metadata; the existing Keep entry
  alone retains its PHP read pin, preserving its exact release point. Scoped
  read/update closures borrow the reference safely without adding PHP owners.
  Temporary owning references retain ordinary root notifications. Return old
  values for cleanup after the closure ends; never invoke PHP inside it.
  Static cells and boxed temporaries use the same weak-metadata/scoped-borrow
  model. A cell keeper retains the original cell handle; a temporary keeper
  retains its original charged Box and value-before-buffer release order.
  Keeper-vector capacities and explicit release points stay unchanged.
  Declared-property descriptors resolve a pinned object and fixed index on
  each access. A returning fetch may carry a pending opaque identity until its
  caller adds the original object keeper; it must bind before use. Existing
  read pins are promoted in place, without a new PHP owner or keeper entry.
  Direct declared writes borrow the caller's object and release property
  storage before type callbacks or old-value cleanup. Dynamic-property descriptors
  use the existing object pin and a weak bucket-buffer identity plus offset;
  native in-place reuse can change the key there, while growth retires the buffer.
  Direct dynamic writes borrow the object without promoting keeper metadata.
  Array, symbol and native WeakMap locations now use safe storage identities
  and native buffer offsets; the `Slot::Legacy` fallback has been removed.
  New pure array lookups can use `ZArray::query/query_int/query_str`: the closure
  returns a scalar query or an explicit owned copy, and cannot export the bucket
  borrow. PHP callbacks and displaced-value cleanup run after the query. The
  `map_entries` snapshot API similarly collects owned projections without
  exporting key/value borrows or adding PHP copies to existing snapshots.
  Array storage and writable locations forbid unsafe code. Their COW, native
  offset, iterator and callback contracts are in `docs/safe-rust-kernel.md`.
- GC graph ownership uses typed weak handles; addresses are equality keys, never
  inputs to Rc reconstruction. Temporary read owners end before trial counts
  are sampled. The registry is cleared before callbacks and final payload
  release so weak handles cannot alter unique-array COW or retain headers.
  Garbage holds keep the established destructor/free order. `vm::gc` now forbids
  unsafe code and detaches array storage through its safe ownership API.
  Arrays expose opaque `ArrayHandle`, `WeakArray` and `BoxArray` owners; raw
  Rc/Box array owners cannot escape. A private first-field table descriptor keeps
  its eight-byte header ticket outside the replaceable table. COW reserves a new
  header before bucket cloning, including weak-only header disassociation.
  Bare ZArray stays 160 bytes for inline fields; physical owned headers gain
  eight bytes of Rust metadata while PHP charges stay 176/160 bytes.
  Bucket buffers now use `OwnedVec`; its eight-byte allocation descriptor replaces
  the former table reserve, preserving the 160-byte ZArray and 168-byte owning
  descriptor. Extracted `ArrayEntries` retain their allocation through std's
  in-place collection, including shuffle's conversion to smaller values. A
  consuming iterator keeps its charge until physical release. Deep destruction
  keeps the original 32-byte iterator stride in its owned DFS stack, with lease
  bookkeeping excluded from PHP charges. The mixed-table hash index now owns
  its opaque buffer via hashbrown's safe allocation_size API and a logical
  allocation ID. A boxed 32-byte Rust descriptor leaves room for its inline
  24-byte lease within the existing 32-byte index field; array layouts stay
  unchanged, with one extra lookup indirection. Descriptor metadata is excluded
  from PHP charges. Physical and logical model IDs occupy separate typed domains.
  CursorMap now owns its u32 buffer too, retaining its eight-byte wrapper:
  CursorPositions moves directly from splice's producer into the rebuilt table.
  Narrow u32 copies preserve std Vec clone/clone_from capacities and provenance;
  only the boxed Rust descriptor grows from 24 to 32 bytes, outside PHP charges.
  Splice's liveness scratch is an owned bool buffer reused after a full reset
  for each cursor. The preallocated u32 output and callback-free loop preserve
  the old scratch peak/limits while removing repeated temporary allocations.
  Filtered projections can return ArraySnapshot through map_entries_owned;
  each projected item is produced before its push/grow, preserving std's
  zero-lower-hint collect capacities and per-growth accounting. Selected core,
  JSON, context/session/random and VM consumers now retain these owners across
  callbacks and consuming iteration. Bounded backtrace prefixes use the same
  project-before-push ownership with no allocation or projection at limit zero.
  Splice replacement, compact/extract, object pointer property tables, random
  shuffle and Zip selection also keep local owned snapshots through reentry.
  Nested array-map/set/multisort snapshots retain Vec's 24-byte row stride
  with parallel excluded leases; temporary row owners restore their buffer on
  callback return or panic, and paired forward cleanup retires each row charge
  after its own physical free. Sort source copies, indices, in-place Option
  slots and rebuilt outputs are owned without changing Zend's comparison order.
  Remaining snapshots/input producers stay transitional; see the migration plan
  for independent-observer gates and measured CPU/RSS costs.
- Request accounting uses the safe explicit-state model in `mem/heap_model.rs`.
  The counting global allocator remains transitional for unmigrated allocations.
  Reference headers use a move-only four-byte ticket; fixed-size small headers
  need no pointer identity. String headers keep an eight-byte inline ticket in
  the existing 16-byte `ZStr`/`StringHandle` layout. It packs a checked 56-bit
  request epoch and a typed four-bit flag state; the invalid flag discriminants
  preserve `Zval`'s 16-byte enum layout. There is no per-string ledger entry.
  `ZStr::rc()` returns an opaque `StringHandle`, so every strong string owner
  follows the same final-owner Drop policy. COW allocates the Rc header before
  cloning bytes; an exclusive `into_buffer()` transfers the original capacity.
  Compiler thaw retains handles and restores per-view flags, preserving aliases
  to current-request constants. Its temporary `StringTable` separates pointer-sized
  owner slots from excluded Rust tickets. Slot-buffer capacity has an explicit
  allocation owner; payload/header construction remains outside that metadata
  pause. Header charges follow payload destruction and
  cannot debit a later request. `byte_buffer::ByteBuffer` owns new slice copies,
  COW copies and their later growth with an eight-byte epoch/kind descriptor.
  Exact-capacity concat, str_repeat, ASCII case transforms and owned template
  copies also construct these buffers directly; repetition uses std's bulk copy.
  String bitwise operators share an owned byte producer between compiler folding
  and execution. VM complement/increment and integer-to-PHP-string/key conversions
  also allocate owned buffers directly; integer rendering uses itoa's stack buffer.
  stream_get_contents creates its raw output ByteBuffer before the first read,
  preserves Vec's amortized reserve order, and transfers the same capacity/kind
  into ZStr. The transitional global allocator still consumes the raw-next marker.
  Internal Vec-returning conversions and builtin str_increment remain separate
  legacy producers pending migration.
  Its mutable slice cannot change allocation ownership; Vec growth goes through
  individual accounted operations. Transfers retain capacity and provenance.
  The physical Rc is now 48 bytes but the PHP header request remains 40;
  shadow tags project only that layout change while independently observing
  allocation lifetimes. Pre-existing Vec inputs remain allocator-observed and
  lack buffer epoch protection until their producers are migrated. The shadow feature,
  migration evidence, costs and remaining work are in `docs/safe-rust-kernel.md`.
- Fileinfo is a Rust libmagic port, not a linked C provider. Its pointer-sized
  `FinfoObj` owns a shared request-local `MagicHandle`; synchronous engine borrows
  end before PHP stream/diagnostic callbacks. Returned output and errors are
  copied to excluded owned snapshots before callbacks. `fileinfo/storage.rs`
  forbids unsafe and owns continuation levels and nested output buffers; these
  allocations remain outside PHP heap charges, like the replaced libc storage.
  Database maps and rule arrays now also have typed Rust owners. Compiled v19
  records use checked 432-byte field decoding; matching groups retain immutable
  database snapshots and checked rule ranges. The embedded image is decoded in
  small const blocks in `fileinfo/rule.rs`. Regenerate its chunk-index include
  with `python3 scripts/gen_fileinfo_chunks.py`; `embedded_chunks.rs` is generated
  and must not be hand-edited. Other C-shaped parser/evaluator views remain
  transitional; the original 16-byte text-entry and 40-byte map descriptor strides
  keep temporary Rust metadata accounting unchanged on 64-bit targets.
  Rule scratch values are initialized 128-byte arrays; copy/conversion APIs use
  slices rather than union-layout casts. Search state holds checked offsets,
  with each consumer receiving the active rule input; it retains no input pointer.
  `fileinfo/offset.rs` and `operand.rs` forbid unsafe. The bounded, locale-locked
  octal `strtoull` call is isolated in `offset_native.rs`. `buffer.rs` also forbids
  unsafe: inputs borrow slices and file descriptors, with lazy owned tail storage.
  Tail views cannot outlive that storage. Only synchronous seek/read uses the
  `buffer_native.rs` OS adapter. CDF decoding in `cdf_decode.rs` forbids unsafe:
  streams/tables/directories own Vec storage and string properties borrow bounded
  stream slices. Their original allocation demands remain explicit; new Rust
  metadata is excluded from PHP charges. `cdf_native.rs` only sets native errno.
  Magic-state APIs borrow Rust references; output/error views borrow bounded
  slices and are snapshotted before PHP callbacks. `state.rs` forbids unsafe.
  Database parsing uses bounded `CStr` suffixes, including offsets, modifiers,
  directives, values and diagnostic paths. Native token conversions in
  `database_native.rs` validate returned end addresses before returning Rust
  suffixes, preserving native errno and GUID field-width behavior. Filesystem
  padding uses safe `Vec::resize`; only a single-read OS adapter marks bytes
  initialized by the kernel. The fileinfo root denies unsafe; Rust logic modules
  forbid it. Native helpers retain scoped ABI exceptions. Operand buffers in `format_bytes.rs`, calendar arithmetic in
  `cdf_time.rs`, and rule argument validation in `rule_format.rs` forbid unsafe.
  Text arguments borrow `CStr`; dynamic rule formats are bounded and validated
  before typed native printf dispatch. `format_native.rs` contains only actual
  calendar/ctype/numeric/float/error-text ABI operations. Native error text uses
  `strerror_r` with owned storage, retaining the original raw bytes.
  Rule traversal now borrows the magic state, rule slices and a stack-owned
  `storage::MatchState`; counters and result flags use exclusive Rust borrows.
  Continuation access returns bounded mutable references. Offset completion
  computes local parent/current results and commits them in native write order,
  so coincident levels cannot create aliased mutable references. Rule traversal
  and formatting now have ordinary safe function interfaces. Native printf macros
  are now typed: `printf.rs` validates conversions and argument widths before
  a sealed `printf_native.rs` dispatch. Text and unpadded precision use bounded
  Rust bytes; padded text and numeric conversions retain host printf behavior.
  Regex escaping/matching APIs forbid unsafe; foreign PCRE2 handles live only in
  `regex_native.rs`. Host qsort moves Copy integer proxies of the original
  16-byte stride; owned rule records are permuted with safe Rust swaps.
- `builtins/extensions.rs` owns the static extension identities, versions, PHP module
  order and Zend extension membership. Module introspection, CLI `-m` and Composer's
  platform inventory use this registry; declaration ownership and ordering still come
  from generated stubs. Native function tables and VM-local installation callbacks are
  registered through extension definitions. Mixed implementation tables are attributed
  per symbol using the stubs. The registry validates dependencies before installing
  anything; dependency order, install order and observable enumeration order are separate.
  Definitions contain no request state or PHP values. Bundled state stays in `Vm.ext`;
  custom modules use `Vm::extension_state` through `php_engine::extension`. Retained
  values are checked request roots, separate from native object tracing. Shutdown
  closes escaped state handles and drops roots before native data; VM field cleanup
  also closes states on host unwinding. `RequestGuard` still outlives the VM.
  Fallible custom startup stops later callbacks and includes partially initialized
  modules in reverse cleanup. Full shutdown and its hooks are guarded against reentry.
  Embedded hosts can select modules with `ExtensionRegistry::select_builtins` and
  construct requests with `Vm::with_extensions`; the VM holds an immutable shared
  registry. Lazy declarations, constants, INI access, compiler queries and reflection
  honor that selection, as do module info, PDO drivers, native wrappers, stream
  filter factories and OpenSSL transports. `crates/php-engine/examples/extension.rs`
  is a runnable host.
  `with_functions`, `with_classes`, `with_constants` and `with_ini` attach validated native
  declarations. Custom signatures compile through the PHP frontend; constants
  instantiate per VM and have explicit module ownership. Custom INI callbacks run
  outside table borrows, enforce runtime permissions and restore accepted masters
  at request shutdown. Default initialization failure closes partial VM state.
  Custom functions bypass bundled name-based opcodes/ZPP exceptions. Native class
  declarations link lazily and preserve module ownership, method signatures and
  registration order; payload allocation, finalization and explicit cloning are
  supported through `NativeClassHandlers` and `ClassDefinition`. `with_process_init`
  prepares persistent Send+Sync native data once per registry, in dependency order;
  typed `ProcessState` handles share it across worker requests and exclude native
  allocations from PHP's request heap. Native resources drop on last ownership.
  `extension/native` and `include/php-rs/extension.h` provide the versioned C ABI,
  scoped/retained handles, resource tracing and a resident library loader. CLI,
  worker/server and FPM startup share loaded registries. VM disposal drains
  suspended callbacks with bailout set and skips PHP cleanup during abandonment.
- include/eval compile at runtime. Included code shares the caller's variables because its CV
  operands are remapped onto the caller's slots (`remap_cvs`). The main frame's slots are
  synced into `globals`.
- By-ref call arguments are resolved at the call site at runtime (`arg_refs`/`arg_paths` on
  `Op`, like Zend's `FETCH_DIM_FUNC_ARG`), because the callee isn't known at compile time.
- To add or correct behavior, add a focused `tests/cases/<area>/*.php` differential case. For
  php-src regressions, retain the extracted case under `tests/cases/php_src_lang/` and run the
  original `.phpt` against the local source tree as well.

## Reuse before writing (required)

Prefer, in this order: **standard library > an existing crate > hand-written code.** Take the
first option that fully works:

- Crypto, hashing, compression, encoding (base64/hex/percent), big integers, URL parsing, XML,
  SQLite, ZIP — these **must** come from a standard-library facility or an established crate.
  Never hand-write AES/RSA/SHA, BWT/Huffman, a DEFLATE codec, a TIFF parser, or an arithmetic
  coder; a subtle divergence there is invisible and unfixable.
- Reuse an in-repo helper/pattern (`builtins/*.rs` neighbours, `scripts/`) before adding a new
  abstraction, wrapper, option, or config knob nobody asked for.
- Add a dependency only when it replaces real work; never carry an unused one. If a crate cannot
  reproduce the reference's behavior, prove that with evidence before writing your own — and note
  the divergence in the report.
- **Prefer pure Rust over a C library.** If a feature can be implemented in Rust, or an established
  Rust crate covers it, do that in preference to linking the C library php-src uses. A safe-Rust
  implementation removes a `build.rs` link stanza, a `check_linkage.sh` entry, an FFI shim and a
  whole class of ownership bugs. Say in the report why a C library was still chosen when one was.
- Library output still has to match `/opt/homebrew/bin/php` byte for byte: choosing the same
  library build as the reference (e.g. OpenSSL, libzip, libxml2) is usually what buys parity.
  **This byte-for-byte requirement outranks the Rust-first preference**: where a Rust crate or a
  hand-written implementation cannot reproduce the reference's output, error strings or version
  numbers, link the same C library the reference links and say so. The two rules are not in
  conflict — Rust-first decides *what to try first*, byte-identical output decides *what ships*.

## Zero-warning gate (required)

`cargo build --release` must report **0 warnings**. Every change — whether made directly or by
a subagent — must fix any warning it introduces before the work is reported done:

- Run `cargo build --release 2>&1 | grep -c warning` as part of the completion gate; it must be 0.
- The only acceptable suppression is `#[allow(...)]` with a one-line why-comment.
- Category → action: stray `mut` → remove; `libc::INT_MAX`/`INT_MIN` deprecated → `c_int::MAX`/`MIN`;
  E0133 (unsafe op in unsafe fn, edition-2024 lint) → minimal scoped `unsafe { }` per site — never
  blanket-allow, and sanity-check the pointer math while there; `unused variable` / `value assigned
  is never read` → `_` prefix or drop, but check for a real lost-write first; unused
  import/static/variant → delete, or allow+comment if part of a generated/cross-crate enum.
- Mechanical fixes first: `cargo fix --lib --release --allow-dirty` then `cargo fmt --all`.
- Prove no behavior change: `cargo test` and `tests/run.sh`
  must not regress (record the counts before your change; after, counts may only improve).

## Generated tables (`mb_tables.rs`)

`crates/php-engine/src/builtins/mb_tables.rs` is generated. **Do not hand-edit it**; edit
`scripts/gen_mbstring_tables.php` and regenerate:

```bash
php scripts/gen_mbstring_tables.php /path/to/php-src > /tmp/mb_tables.rs   # to stdout
php scripts/gen_mbstring_tables.php /path/to/php-src crates/php-engine/src/builtins/mb_tables.rs
```

The script parses a php-src checkout (`ext/mbstring/libmbfl/filters/*.{c,h}`,
`mbfl/eaw_table.h`, `ext/mbstring/unicode_data.h`, `rare_cp_bitvec.h`) and carries no table
data of its own. Output is piped through `rustfmt` so the result is `cargo fmt --check`
clean, and regenerating from the same php-src must reproduce the file byte for byte.

## Generated XML name ranges

```sh
python3 scripts/gen_xml_name_ranges.py target/php-reference-8.5.14-dev/sapi/cli/php \
  > crates/php-engine/src/builtins/xml_name_ranges.rs
```

## Generated extension metadata

`builtins/extension_metadata.rs` records module numbers, ordered dependencies,
class ownership, canonical function names in registration order and INI directive ownership
from the pinned reference. Do not hand-edit it. Regenerate without ini files:

```sh
target/php-reference-8.5.14-dev/sapi/cli/php -n scripts/gen_extension_metadata.php \
  crates/php-engine/src/builtins/extension_metadata.rs
```

The generator runs rustfmt; a second run with the same reference must be
byte-identical. Native handlers and lifecycle callbacks remain handwritten in
`builtins/extensions.rs`. See `docs/extension-architecture.md` for migration status.

## Generated tables (`stub_consts.rs`)

`crates/php-engine/src/builtins/stub_consts.rs` is generated. **Do not hand-edit it**; edit
`scripts/gen_stub_constants.php` and regenerate:

```bash
php scripts/gen_stub_constants.php /opt/homebrew/bin/php > /tmp/stub_consts.rs   # to stdout
php scripts/gen_stub_constants.php /opt/homebrew/bin/php crates/php-engine/src/builtins/stub_consts.rs
```

The stubs declare many constants as `@cvalue C_NAME` + `= UNKNOWN` (their values live in
php-src's C headers). The script reads every such declaration from `stubs/*.php` and asks
the reference PHP binary for the value under the declared name (`constant()` for globals,
`ReflectionClass::getConstant()` for class constants), so no values are copied into the
script. Constants the reference build does not define are reported to stderr and left out
(they stay undefined, as in that build), so regenerating with the same reference binary
reproduces the file byte for byte. Build-time values (`PHP_BUILD_DATE`) are skipped so a
rebuild of the same php-src still reproduces the table. Run it with the same `/opt/homebrew/bin/php` the
differential suite uses: a different build changes paths, versions and platform flag values.

`stub_consts_linux.rs` is the Linux sibling, selected by `builtins/mod.rs` for
`target_os = "linux"`. Its values come from a Linux build of the same pinned php-src with
the engine's extension set (`docker/linux-test/reference.Dockerfile`), because the C
header values differ per platform (`AF_INET6` is 30 on macOS, 10 on Linux). Regenerate it
in that image:

```bash
docker build -t php-rs-linux-ref -f docker/linux-test/reference.Dockerfile docker/linux-test
docker run --rm -v "$PWD:/src" -w /src php-rs-linux-ref \
  php scripts/gen_stub_constants.php /opt/php-reference/bin/php \
  crates/php-engine/src/builtins/stub_consts_linux.rs
```

`GLOBAL_CONSTANTS` is registered after the hand-written table in
`builtins/constants.rs`, which keeps the values that belong to the running build (install
paths, `PHP_BINARY`, `PCRE_VERSION`). `CLASS_CONSTANTS` is substituted into the stub class
declaration by `builtins/classes.rs`.

## gstack (REQUIRED — global install)

**Before doing ANY work, verify gstack is installed:**

```bash
_GS=""
for _D in "${GSTACK_ROOT:-}" "$HOME/.claude/skills/gstack" "$HOME/.codex/skills/gstack" "$HOME/.factory/skills/gstack" "$HOME/.kiro/skills/gstack" "$HOME/.config/opencode/skills/gstack" "$HOME/.slate/skills/gstack" "$HOME/.cursor/skills/gstack" "$HOME/.openclaw/skills/gstack" "$HOME/.hermes/skills/gstack" "$HOME/.gbrain/skills/gstack" "$HOME/.copilot/skills/gstack" "$HOME/.gstack/repos/gstack"; do
  [ -z "$_GS" ] && [ -n "$_D" ] && [ -d "$_D/bin" ] && _GS="$_D"
done
[ -n "$_GS" ] && echo "GSTACK_OK: $_GS" || echo "GSTACK_MISSING"
```

If GSTACK_MISSING: STOP. Do not proceed. Tell the user:

> gstack is required for all AI-assisted work in this repo.
> Install it:
> ```bash
> git clone --depth 1 https://github.com/garrytan/gstack.git ~/.claude/skills/gstack
> cd ~/.claude/skills/gstack && ./setup --team
> ```
> Then restart your AI coding tool.

Do not skip skills, ignore gstack errors, or work around missing gstack.

Using gstack skills: After install, skills like /qa, /ship, /review, /investigate,
and /browse are available. Use /browse for all web browsing (Aside first, the bundled gstack browser as fallback).
Use the resolved install path above for gstack file paths
(default: ~/.claude/skills/gstack).

## Skill routing

When the user's request matches an available skill, invoke it via the Skill tool. Route only to skills in the session's available-skills list; answer directly for quick questions or small scoped edits.

Key routing rules:
- Product ideas/brainstorming → invoke /office-hours
- Strategy/scope → invoke /plan-ceo-review
- Architecture → invoke /plan-eng-review
- Design system/plan review → invoke /design-consultation or /plan-design-review
- Full review pipeline → invoke /autoplan
- Bugs/errors → invoke /investigate, unless one read-only check confirms the cause and a narrow fix (then fix it and run the focused test)
- QA/testing site behavior → invoke /qa or /qa-only
- Code review/diff check → invoke /review
- Visual polish → invoke /design-review
- Ship/deploy/PR → invoke /ship or /land-and-deploy
- Save progress → invoke /context-save
- Resume context → invoke /context-restore
- Author a backlog-ready spec/issue → invoke /spec


## Long-lived compilation caches

The HTTP server and FPM opt into `Vm::cache_source`; ordinary CLI/eval does not.
`source_cache.rs` shares immutable ASTs by exact scanned bytes/short-tag mode.
`compiled_cache.rs` additionally memoizes warning-free compiler results by
filename/source/mode and recorded `CompileEnv` dependencies. Its Send+Sync
`compile/template.rs` data has no runtime Rc, RefCell or ClassId. Each hit
instantiates a fresh declaration graph, preserving internal aliases and resetting
runtime static/call caches, before the ordinary linker runs. Never replace this
with a shallow `CompiledFile` clone. New compiler environment dependencies must
be recorded and checked; new runtime declaration fields must be reflected in
freeze/thaw. Anonymous-class RTD allocation, eval, converted multibyte sources,
array constant dependencies and warnings bypass compiled caching. String constant
buffers are explicitly rebound to current-request constants after validating
bytes, flags and alias groups; copying their bytes breaks observable refcounts. Each cache retains at
most 128 MiB measured payload/2,048 entries (not total RSS). Validate changes with
`python3 tests/bench/source_cache_check.py` as well as CLI suites, since CLI suites
do not exercise warm cache hits. See `docs/wordpress-performance.md` for design,
benchmarks and exact Zend baseline comparisons.


## Dedicated type predicates and call storage

Statically resolved internal `is_*` type predicates with one positional argument
compile to `Opcode::TypeCheck`. Named/unpacked, dynamic/namespace-fallback and
user-replaced functions must retain normal calls. The builtin identity query is
part of `CompileEnv` and compiled-cache invalidation. TypeCheck borrows defined
CVs/literals, consumes temporary containers, rejects closed resources for the
resource-only mask and preserves undefined-operand warning lines. Engine Tmp
slots represent both Zend TMP and VAR, including by-reference call returns.

Simple user calls may transfer their owned argument Vec into Frame slots;
extra positional arguments and auto-globals use the general constructor. Do not
introduce frame pooling or change slot destruction/argument order implicitly.
Focused differential cases: `functions/argument_storage.php` and
`functions/type_predicate_opcodes.php`; both also run through the warm HTTP
cache regression. See phase 3 in `docs/wordpress-performance.md` for measurements.

## Native-stack Fiber context transfers

Fibers pass the VM pointer explicitly in `ContextTransfer` on resume and suspend,
and reacquire the active VM from the returned transfer before accessing its
state. Do not replace this with a hidden captured pointer or retain shared VM
field values across a context switch: stronger optimization exposed stale stack
limits and error-reporting state, including an OOM crash. Normal and GC destructor
fibers must use the same transfer contract. The VM must outlive every fiber and
only the running context may access it. Validate optimizer/profile changes with
the optimized release binary, `Zend/tests/fibers`, and the full Zend regression;
`php_src_lang/fiber_resume_state.php` also runs in the differential/HTTP suites.


## Standard-library compatibility additions

The CLI accepts source on stdin and loads explicit `-c`/`PHPRC` configuration,
then `PHP_INI_SCAN_DIR` files, then `-d` overrides. `-n` suppresses both file
sources. `php_ini_loaded_file()` and `php_ini_scanned_files()` use VM metadata;
differential runners pass `-n` to both interpreters. No system default ini
search path is inferred from the reference installation.

`builtins/browscap.rs` reuses the raw INI scanner, caches its database per VM,
and implements wildcard selection and ordered parent inheritance. Its reported
regex follows `browscap_convert_pattern`, including PHP's exact escaping.

`builtins/ffi.rs`, `ffi_types.rs` and `ffi_declarations.rs` implement CData
allocation and CType reflection for primitives, enums, fixed-size arrays,
pointer views, structs and unions. A scope keeps typedefs, named types and
enumerators from `FFI::cdef()`, preserves equivalent typedef redeclarations,
and rejects conflicting declarations. Integer constant expressions can set enum
values and array bounds. Member writes and indexing enforce const qualifiers.
Forward declarations and recursive fields share a record tag. Exported
CType and CData values keep the layout table alive, and fields refer to their
tags so recursive declarations do not create ownership cycles.
Array types distinguish fixed bounds, incomplete bounds, and prototype VLA
bounds. A trailing flexible member contributes alignment and shares the
backing allocation with the rest of its record.
Integer bit fields use Zend's packed and unpacked record layout. Field views
read and update the field's bit range in the backing allocation.
Members, nested arrays, `addr()`, `cast()` and byte
operations share bounds-checked native-endian storage in `ffi_memory.rs`.
Pointer-valued slots carry allocation provenance, which survives aggregate
copies and is invalidated by overlapping writes. `FFI::free()` releases
manually managed storage. Function declarations share CType metadata with
the libffi call path in `ffi_native.rs`. `FFI::cdef()` and `FFI::load()`
resolve native symbols from the process or an explicit library. Declared
global variables expose typed views over the symbol's declared span, and the
views retain the loaded library. The call bridge handles scalar, pointer and
variadic arguments. Declared functions, typed C function-pointer variables and
function pointers returned by native calls can be invoked as CData callables.
FFI request startup
loads `ffi.preload` headers and binds named scopes for `FFI::scope()`.
The VM iterates fixed C arrays over their live storage and exposes CData views
for by-reference elements. The remaining work includes callbacks, by-value
aggregates and external pointer storage. Differential cases under
`tests/cases/ffi/` exercise these storage, iteration and binding paths.

The GC root buffer is persistent bookkeeping (`zend_gc.c` uses
`pemalloc(..., 1)`), so its allocation is excluded from the request heap counter.
This avoids reporting its first capacity growth as an unserialize leak.
