# php-rs architecture and maintenance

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

Build and test commands are in [README.md](README.md) and [AGENTS.md](AGENTS.md).
The CLI option table lives in `crates/php-cli/src/cli.rs`. Mode conflicts that
depend on option order are handled in `direct.rs`. The release profile uses
one codegen unit and disables incremental compilation and cross-crate LTO
because of observed code generation failures on Apple Silicon. The `dist`
profile inherits those settings.

## Architecture

The pipeline is lexer → parser → AST → compiler → bytecode → VM. The crates
under `crates/` divide that work:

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
  lexer/parser/AST front end. See [the language server guide](docs/php-ls.md).
- **php-runtime**: the reduced-feature executable stub for [bundles](docs/bundle.md).

`glob()`, `glob://`, SPL glob iteration and ZipArchive glob expansion share the
Rust implementation in `crates/php-engine/src/glob.rs`. It uses the `glob` crate
for segment matching and handles PHP's byte paths, brace expansion and flags.

The ownership contracts for values, arguments, locations, GC, heap accounting
and fibers are in [the kernel guide](docs/safe-rust-kernel.md).
Include and eval compile at runtime. Included code remaps its CV operands
onto the caller's slots (`remap_cvs`). By-reference argument paths are resolved
at runtime by `arg_refs` and `arg_paths` on `Op`.

`builtins/extensions.rs` owns bundled module identities, dependencies and
enumeration order. Embedded hosts can select modules and declare Rust
extensions through [the extension API](docs/extension-architecture.md).
`include/php-rs/extension.h` defines the native extension ABI.

Fileinfo uses a Rust libmagic port with request-local handles. Its borrows
end before stream or diagnostic callbacks. Regenerate the embedded database
index with `python3 scripts/gen_fileinfo_chunks.py`.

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
php scripts/gen_stub_constants.php /path/to/reference/php > /tmp/stub_consts.rs   # to stdout
php scripts/gen_stub_constants.php /path/to/reference/php crates/php-engine/src/builtins/stub_consts.rs
```

The stubs declare many constants as `@cvalue C_NAME` + `= UNKNOWN` (their values live in
php-src's C headers). The script reads every such declaration from `stubs/*.php` and asks
the reference PHP binary for the value under the declared name (`constant()` for globals,
`ReflectionClass::getConstant()` for class constants), so no values are copied into the
script. Constants the reference build does not define are reported to stderr and left out
(they stay undefined, as in that build), so regenerating with the same reference binary
reproduces the file byte for byte. Install paths and other build metadata come
from the [build identity](docs/php-8.5.14-upgrade.md#tests-that-compare-build-metadata).
Use the pinned reference for the relevant platform.

`stub_consts_linux.rs` is the Linux sibling, selected by `builtins/mod.rs` for
`target_os = "linux"`. Its values come from a Linux build of the same pinned php-src with
the engine's extension set (`docker/linux-test/reference.Dockerfile`), because the C
header values differ per platform (`AF_INET6` is 30 on macOS, 10 on Linux). Regenerate it
in that image:

```bash
docker build -t php-rs-linux-ref -f docker/linux-test/reference.Dockerfile docker/linux-test
docker run --rm -v "$PWD:/src" -w /src php-rs-linux-ref \
  /opt/php-reference/bin/php -n scripts/gen_stub_constants.php /opt/php-reference/bin/php \
  crates/php-engine/src/builtins/stub_consts_linux.rs
```

`GLOBAL_CONSTANTS` is registered after the hand-written table in
`builtins/constants.rs`, which keeps the values that belong to the running build (install
paths, `PHP_BINARY`, `PCRE_VERSION`). `CLASS_CONSTANTS` is substituted into the stub class
declaration by `builtins/classes.rs`.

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
do not exercise warm cache hits.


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
cache regression.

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
