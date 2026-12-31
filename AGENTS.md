# Working on php-rs

php-rs is a PHP 8.5 interpreter written in Rust. See [README.md](README.md)
for build and usage commands.

## Compatibility and branding

- Match PHP's observable behavior, including return values, errors, side
  effects, and evaluation order. Exact output comparisons help diagnose
  differences. Product banners, build metadata, and diagnostic wording can
  differ when the behavior is equivalent.
- Use **php-rs** as the product identity in version banners, runtime
  information, and project documentation. Use PHP and Zend names for
  compatibility references, existing PHP API identifiers, and upstream
  attribution.
- Comments abbreviate upstream engine filenames and symbols by omitting
  their common prefix. Search by suffix in the pinned php-src engine sources
  when following references such as `compile.c:6118` or `compile_expr`.
- Use neutral descriptions in first-party code comments, user-facing text,
  and documentation. Keep exact names where dependencies, supported
  platforms, compatibility identifiers, or license attribution require them.

## Clippy

Run all three commands from the workspace root before submitting or reporting
any change. Each command must pass with zero warnings.

```sh
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo clippy --workspace --all-targets --no-default-features --locked -- -D warnings
```

Rerun the affected checks after editing Rust code or Cargo configuration, and
after any rebase that changes the source. Run the checks on the affected
platform when changing platform-specific code. Fix diagnostics at their source.
Keep any necessary lint exception at the smallest applicable scope and document
the behavior or invariant it preserves.

## WASI build check

Run the WASI release build when changing shared engine code compiled for WASI
or changing target-gated callers of shared code. Match a helper's target
conditions to its callers and include test-only callers where applicable.
Use the SDK version documented in the [WASI guide](docs/wasi.md).

```sh
WASI_SDK_PATH=/path/to/wasi-sdk RUSTFLAGS=-Dwarnings scripts/build_wasi.sh
```

GitHub requires **Build and test Wasmtime and browser packages** before updating
`master`. Push a candidate commit to a topic branch to obtain the check result.

## Compatibility workflow

- Compare merged stdout/stderr and exit status against PHP 8.5.14-dev
  (`php-src` commit `50207d1f5ad`), invoked with `-n`. Check PHP's source for
  visible details such as warnings, evaluation order and reflection output.
- Build the pinned PHP CLI in an isolated worktree with
  `python3 scripts/build_reference_php.py /path/to/php-src`.
- Build `target/release/php-rs` before running a differential suite.
  `scripts/phpt.py` defaults to
  `target/php-reference-8.5.14-dev/sapi/cli/php`; set `REF_PHP` explicitly
  to use another reference. For tests that inspect build metadata, use the
  reference-identity build described in
  [the compatibility guide](docs/php-8.5.14-upgrade.md).
- Run `cargo fmt --all --check`, build release with zero warnings, run the
  applicable Rust and differential tests, and rebase onto `master` before
  starting and reporting. If the rebase changes the source, repeat the affected
  checks. Confirm the relevant behavior with a small direct comparison.
- Add a focused native Rust `#[test]` for each behavior change. Prefer
  `crates/php-engine/src/compat/<area>.rs` for language and builtin regressions.
  Use `crates/php-cli/tests/compat/<area>.rs` for real processes, file descriptors,
  and filesystem side effects. Put extracted php-src language cases in the
  `php_src_lang` module and run the original PHPT during calibration.
- Capture expected bytes and status from PHP 8.5 with `-n` during development.
  Keep inputs, expected output and status in Rust. Never read, include, package
  or generate external PHP test scripts to supply Rust tests. Never invoke a
  reference interpreter in Cargo tests. Use private temporary files made from
  inline data only where the tested behavior needs them.
- Use a unique temporary directory for manual probes. Run one heavy build or
  suite at a time. Run FPM, database tests with shared fixtures, and
  `tests/security` serially.

| Tool | Use |
|---|---|
| `tests/run.sh` | Run the optimized Rust regressions without reference PHP. Pass Cargo feature options as needed. |
| `python3 -I scripts/phpt.py -j 4 -v PATH...` | Compare upstream PHPTs, including supported extension checks, setup and cleanup. `--self-test` checks the runner. |
| `scripts/phpt_suites.py` | Record all PHPT verdicts in a TSV and aggregate by suite with `--table`. |
| `scripts/diff_lexer.py`, `scripts/diff_parser.py` | Compare tokenization and parser acceptance. |

The PHPT runner locks each source test, reruns fixture setup for php-rs after
the reference cleanup, and cleans up timed-out children. It reports `stale`
when the two outputs differ and the reference also disagrees with the PHPT
expectation. Timeouts fail. Review differences for their effect on program
behavior. Compare suite counts from the same runner, reference and configuration.

## Known differential limits

- The comparison targets `php -n`. OPcache-only behavior and extensions absent
  from the reference are outside the default parity target.
- Independent process IDs, ephemeral ports, clocks, inode numbers and random
  values can differ. Confirm the first differing field and repeat flaky cases
  alone before treating them as regressions. `iso8859_encodings.phpt` needs
  more than five seconds.
- PHP and php-rs use different heap layouts. Exact allocation byte counts and
  allocation-sensitive OOM thresholds or locations are outside the differential
  target. Keep the underlying behavior tests enabled.
- FPM uses worker threads and can differ on cases requiring fork isolation.
  Run the upstream FPM suite with `-j 1` and make both binaries available to
  php-src's test harness.
- The [Linux container](docs/linux-testing.md) includes link shims for
  selected native dependencies. Use it for the Linux paths it can exercise.

Reuse the standard library, existing dependencies and project helpers. Prefer
safe Rust where it matches the reference.

## Architecture

The pipeline runs from lexer through parser and AST to compiler, bytecode and
VM. The crates under `crates/` own these layers.

- `php-lexer` models the PHP scanner. Like `token_get_all`, it covers
  every source byte with a token span, including whitespace and comments.
  The parser decodes string values.
- `php-parser` uses the PHP yacc grammar with its actions stripped in
  `src/grammar.y`. `build.rs` generates compact LR tables, terminal and rule IDs,
  and the diagnostic replay table. `src/grammar.rs` drives the tables with
  lexer tokens. `src/cst.rs` stores reductions and terminal boundaries in a
  flat buffer for the AST and editor passes. Edit `grammar.y` for grammar changes,
  `src/tree.rs` for AST construction and `src/lit.rs` for literal decoding.
- `php-ast` defines `Expr` and `Stmt` nodes with source locations.
- `php-engine` compiles ASTs to op arrays in `src/compile/` and
  `src/opcode.rs`. `src/vm/` handles values, call frames, errors, include
  and eval, generators, fibers and GC. `src/builtins/` implements extensions.
  Internal signatures are declared in the Rust function registration tables
  and class declarations. `build.rs` compiles vendored C and C++ with `cc`
  and configures native linking. The native sources include timelib, Lexbor
  and shims for DOM, XML, XSL, MySQL and Intl.
- `php-cli` builds `php-rs` and `php-fpm`. Default file execution and
  `--run` use `php_engine::Vm`, which owns the output buffers. The option
  table is in `src/cli.rs` and order-dependent mode conflicts are handled in
  `src/direct.rs`.
- `php-analyzer` is an LSP 3.17 language server built on the lexer, parser and AST.
  See the [language server guide](docs/php-analyzer.md).
- `php-runtime` is the reduced-feature executable stub for
  [bundles](docs/bundle.md).

The release and `dist` profiles use one codegen unit and disable incremental
compilation and cross-crate LTO. The settings address observed code generation
failures on Apple Silicon. See the notes in [Cargo.toml](Cargo.toml).

Include and eval compile at runtime. Include remaps CV operands onto caller
slots through `remap_cvs`. The VM resolves by-reference argument paths using
`arg_refs` and `arg_paths` on `Op`. See the
[kernel guide](docs/safe-rust-kernel.md) for value, argument, location, GC, heap
accounting and fiber ownership contracts.

Under `crates/php-engine/src/`, `builtins/extensions.rs` owns bundled module
identities, dependencies and enumeration order. `builtins/mod.rs` registers
native functions and `builtins/classes.rs` supplies native class behavior.
Embedded hosts select and register modules through the
[extension API](docs/extension-architecture.md).
[include/php-rs/extension.h](include/php-rs/extension.h) defines the native ABI.

`glob()`, `glob://`, SPL glob iteration and ZipArchive glob expansion share
`crates/php-engine/src/glob.rs`. It uses the `glob` crate for segment matching
and handles PHP byte paths, brace expansion and flags. Fileinfo uses a
request-local Rust libmagic port. End its borrows before stream or diagnostic
callbacks.

## Generated sources

Edit generators and regenerate their output. Use the pinned reference and the
platform that supplies the generated values. For the same inputs and toolchain,
the tables should reproduce byte for byte.

### Mbstring tables

`scripts/gen_mbstring_tables.php` reads php-src's libmbfl filters, East Asian
width, Unicode and rare-codepoint tables. It formats its output with `rustfmt`.
Omit the output path to write to stdout.

```sh
php scripts/gen_mbstring_tables.php /path/to/php-src \
  crates/php-engine/src/builtins/mb_tables.rs
```

### XML name ranges

Use a reference linked against libxml 2.9.13, the version checked by the
generator.

```sh
python3 scripts/gen_xml_name_ranges.py target/php-reference-8.5.14-dev/sapi/cli/php \
  > crates/php-engine/src/builtins/xml_name_ranges.rs
```

### Extension metadata

`extension_metadata.rs` records module numbers, ordered dependencies, class
ownership, canonical functions in registration order and INI ownership. It is
generated with the reference CLI's ini loading disabled. The generator runs
`rustfmt`. Keep native handlers and lifecycle callbacks in
`builtins/extensions.rs` alongside the metadata.

```sh
target/php-reference-8.5.14-dev/sapi/cli/php -n scripts/gen_extension_metadata.php \
  crates/php-engine/src/builtins/extension_metadata.rs
```

### Reference constants

`scripts/gen_stub_constants.php` reads global names and platform-dependent class
constants from `scripts/reference_constant_inputs.json`. It reads PHP values through
`constant()` and `ReflectionClass::getConstant()`, reports unavailable constants
to stderr and leaves them undefined in the table. Omit the output path to write
to stdout.

```sh
ref=target/php-reference-8.5.14-dev/sapi/cli/php
"$ref" -n scripts/gen_stub_constants.php "$ref" \
  crates/php-engine/src/builtins/stub_consts.rs
```

`builtins/mod.rs` selects `stub_consts_linux.rs` on Linux. Generate it with the
[Linux reference image](docs/linux-testing.md#constants-tables) because C
header values vary by platform. For example, `AF_INET6` is 30 on macOS and 10
on Linux.

```sh
docker build -t php-rs-linux-ref -f docker/linux-test/reference.Dockerfile docker/linux-test
docker run --rm -v "$PWD:/src" -w /src php-rs-linux-ref \
  /opt/php-reference/bin/php -n scripts/gen_stub_constants.php /opt/php-reference/bin/php \
  crates/php-engine/src/builtins/stub_consts_linux.rs
```

`GLOBAL_CONSTANTS` registers after the handwritten table in
`builtins/constants.rs`, which supplies runtime build values such as install
paths, `PHP_BINARY` and `PCRE_VERSION`. `builtins/classes.rs` substitutes
`CLASS_CONSTANTS` into internal class declarations. See the
[build identity guide](docs/php-8.5.14-upgrade.md#tests-that-compare-build-metadata)
for tests that need the reference's install paths and other build metadata.

### Fileinfo index

Run `python3 scripts/gen_fileinfo_chunks.py` to regenerate
`crates/php-engine/src/builtins/fileinfo/embedded_chunks.rs` from the vendored
`magic.mgc`.

## Long-lived compilation caches

The HTTP server, FPM and the task scheduler opt into `Vm::cache_source`.
Ordinary CLI and eval paths compile per invocation. `source_cache.rs` shares
immutable ASTs keyed by exact scanned bytes and short-tag mode.
`compiled_cache.rs` also caches warning-free compiler output keyed by filename,
source, mode and recorded `CompileEnv` dependencies.

Keep `compile/template.rs` data `Send + Sync` and independent of request-local
`Rc`, `RefCell` and `ClassId` values. On a cache hit, instantiate a fresh
declaration graph that preserves internal aliases and resets runtime static and
call caches before linking. Record and validate new compiler environment
dependencies and update freeze/thaw for new runtime declaration fields.

Anonymous-class RTD allocation, eval, converted multibyte sources, array
constant dependencies and compiler warnings bypass the compiled cache. Rebind
string constant buffers to current-request constants after checking bytes,
flags and alias groups. Preserve buffer identity for observable refcounts.
Each cache is limited to 128 MiB of measured payload and 2,048 entries.

For cache changes, run the CLI suites and
`python3 tests/bench/source_cache_check.py --reference /path/to/reference/php`
to exercise warm HTTP cache hits.

## Type predicates and call storage

Statically resolved internal `is_*` predicates with one positional argument
compile to `Opcode::TypeCheck`. Keep normal calls for named and unpacked
arguments, dynamic and namespace-fallback calls, and user-replaced functions.
Record builtin identity through `CompileEnv` for cache invalidation.
`TypeCheck` borrows defined CVs and literals, consumes temporary containers,
rejects closed resources for the resource-only mask and preserves the line of
undefined-operand warnings. Engine Tmp slots represent both PHP TMP and VAR,
including by-reference call returns.

Simple user calls can transfer the owned argument vector into frame slots.
Extra positional arguments and auto-globals use the general constructor.
Keep frames individually owned and preserve slot destruction and argument
order when changing frame storage.
The `functions::argument_storage` and
`functions::type_predicate_opcodes` regression cases also run through the
warm HTTP cache check.

## Fiber state and GC

On resume and suspend, `ContextTransfer` moves boxed `VmState` and the
transferred value or exception between native stacks. Only the running stack
owns and accesses the request state. Restore the state from the returned packet
before accessing VM fields after a switch. Normal fibers and GC destructor
fibers use the same transfer contract. The request must outlive its fibers.
Preserve this ownership when changing stack limits and error-reporting state
across switches.

Validate optimizer and profile changes with the optimized release binary,
upstream `Zend/tests/fibers` and the full engine regression suite.
`php_src_lang::fiber_resume_state` also runs in the native and warm
HTTP suites.

The GC root buffer is persistent bookkeeping. Exclude its allocations from
the request heap counter to match PHP's persistent allocation and avoid
reporting the first capacity growth as an unserialize leak.

## INI, browscap and FFI

The CLI accepts source on stdin. It reads an explicit `-c` file or the
`PHPRC` configuration, then sorted `PHP_INI_SCAN_DIR` files, then `-d`
overrides. With `-n`, only explicit `-c` and `-d` settings are used.
`php_ini_loaded_file()` and `php_ini_scanned_files()` use VM metadata.
Use the reference's install paths as build metadata for comparison tests.

`builtins/browscap.rs` reuses the raw INI scanner and caches the database per
VM. It preserves wildcard selection, ordered parent inheritance and
`browscap_convert_pattern`'s regex escaping.

Under `crates/php-engine/src/builtins/`, `ffi.rs`, `ffi_types.rs` and
`ffi_declarations.rs` implement CData allocation and CType reflection for
scalars, enums, arrays, pointer views, structs and unions.
Scopes keep typedefs, named types and enumerators from `FFI::cdef()`. Preserve
equivalent typedef redeclarations, reject conflicting ones, and keep integer
constant expressions for enum values and array bounds. Writes and indexing
must honor const qualifiers.

Forward declarations and recursive fields share a record tag. Exported CData
and CType values keep their layout table alive. Use tag references for fields
to avoid ownership cycles. Preserve the distinction between fixed and incomplete
array bounds and prototype VLA bounds. A trailing flexible array member
contributes alignment and shares the record allocation. Integer bit fields use
PHP's packed and unpacked layouts, with field views updating the appropriate
bit range.

`ffi_memory.rs` shares bounds-checked native-endian storage across members,
nested arrays, `addr()`, `cast()` and byte operations. Pointer-valued slots
retain allocation provenance across aggregate copies and invalidate it on
overlapping writes. `FFI::free()` releases manually managed storage. Fixed C
array iteration reads live storage and supplies CData views for by-reference
elements.

`ffi_native.rs` shares CType metadata with the libffi bridge in
`ffi_abi.rs`. `FFI::cdef()` and `FFI::load()` resolve symbols from the
process or a library. Global variable views retain the library and cover the
declared byte span. The bridge handles scalar, pointer and variadic arguments,
supported aggregates passed and returned by value, and nonvariadic PHP
callbacks. Reject exceptions escaping a callback. Declared functions, typed C
function-pointer variables and returned function pointers can be called through
CData. Request startup loads `ffi.preload` headers and binds named scopes for
`FFI::scope()`. Rust regressions in both `compat::ffi` modules cover these paths.
