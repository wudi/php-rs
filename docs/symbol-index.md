# Native Binary Symbol Index (`.phprs-idx` v2)

The php-rs native symbol index handles autoloading and optional AOT bytecode
inside `php-engine`. It resolves classes, interfaces, traits, enums,
functions and constants through a process-owned read-only index and a
lock-free template cache. For indexed declarations, this removes Composer's
PHP autoload frames, repeated file metadata lookups and eager
`autoload.files` loads.

---

## Why use the native index

| Cost | PHP with Composer | Native `.phprs-idx` v2 |
|---|---|---|
| PHP callback frames | A class miss goes through the loader registered with `spl_autoload_register`, `ClassLoader::loadClass`, `findFile`, an isolated closure and `include`. This uses four to five PHP frames per class. | `find_class`, `find_function` and `lookup_constant` query the read-only tables in the VM. Declaration-only files can register their symbols without a PHP frame. |
| Eager function and constant loading | PHP autoloads classes, so Composer requires every helper and polyfill listed in `autoload_files.php` at request startup. | Three open-addressed tables index classes, functions and constants. Helpers load on demand. Side-effect-only files are marked eager. |
| Per-request tables and filesystem calls | Composer `-o -a` instantiates thousands of `autoload_static.php` strings and arrays on the PHP heap. An include also involves `stat`, `realpath` and `read`. | Worker threads share the index bytes, which live outside the request heap. A warm `OnceLock` hit uses the in-memory template without filesystem calls. |
| Cold-start parsing and compilation | A new process reads, lexes, parses and compiles each source file it includes. | `--precompile` embeds frozen bytecode templates. A cold AOT hit decodes the needed template from the index without reading a `.php` source file. |

---

## Architecture and execution flow

```mermaid
flowchart TD
    A["VM symbol lookup miss<br/>find_class / find_function / lookup_constant"] --> B["Canonicalize the key on the stack<br/>Classes and functions use ASCII lowercase<br/>Constants lowercase the namespace only"]
    B --> C["Probe the read-only open-addressed table in O(1)<br/>Filter by the high 32 bits of xxh3_64 before reading StringPool"]
    C -- miss --> D["Fall back to loaders registered with spl_autoload_register"]
    C -- hit: FileId --> E["Check Vm.index_file_state[FileId]<br/>Guard against duplicate loads and recursion"]
    E --> F{"OnceLock&lt;Arc&lt;CompiledEntry&gt;&gt;<br/>or embedded AOT bytecode available?"}
    F -- "Warm or AOT hit" --> G["Validate Read dependencies and instantiate()<br/>No disk reads, parsing or compilation"]
    F -- "Cold fallback (no AOT or mtime changed)" --> H["Read the canonical path with fs::read()<br/>Parse, compile_for_index, and store in OnceLock"]
    G --> I{"Dispatch by ExecMode"}
    H --> I
    I -- "PureHoisted" --> J["Register hoisted classes and functions<br/>Zero PHP frames"]
    I -- "DeclOnly" --> K["Dispatch DeclareClass, DeclareFunction and DeclareConst in Rust<br/>Zero PHP frames"]
    I -- "NeedsFrame" --> L["exec_isolated_file()<br/>Run in a fresh scope without wrapping caller locals"]
```

---

## Implementation details

### Binary layout

The index uses fixed-width, little-endian fields and 8-byte-aligned sections.
Identical build inputs produce identical bytes. [Index implementation](../crates/php-engine/src/symbol_index.rs)

```text
+--------------------------------------------------------------------------+ 0x0000
| Header (112 bytes)                                                       |
|   magic: [u8; 8] = "PHPRSIDX" | version: u32 = 2                         |
|   flags: u32 (AUTHORITATIVE | VERIFY_MTIME | PRECOMPILED)                |
|   root_off/len, file_count/files_off                                     |
|   class_{count,cap,off} | func_{count,cap,off}                           |
|   const_{count,cap,off} | eager_{count,off}                              |
|   strpool_{off,len} | precompiled_count                                  |
|   abi_hash: u64 | templates_{off,len}                                    |
|   checksum: u64 (xxh3_64 of Header[0..104] and the payload)              |
+--------------------------------------------------------------------------+ 0x0070
| FileTable: FileEntry[file_count] (32 bytes per entry, half a cache line) |
|   path_off: u32, path_len: u16, flags: u16                               |
|   mtime_ns: u64, content_hash: u64                                       |
|   tmpl_off: u32, tmpl_len: u32 (embedded AOT template slice)             |
+--------------------------------------------------------------------------+ 8-byte boundary
| ClassHashTable: SymbolSlot[class_cap] (16 bytes per entry)               |
| FuncHashTable:  SymbolSlot[func_cap]  (16 bytes per entry)               |
| ConstHashTable: SymbolSlot[const_cap] (16 bytes per entry)               |
|   Each SymbolSlot contains                                               |
|     hash_tag: u32 ((xxh3_64 >> 32) | 1, with 0 for an empty slot)        |
|     name_off: u32, name_len: u16, kind_flags: u16                        |
|     file_id: u32                                                         |
+--------------------------------------------------------------------------+ 8-byte boundary
| EagerFiles: u32[eager_count] (IDs of side-effect-only startup files)     |
+--------------------------------------------------------------------------+ 8-byte boundary
| StringPool: canonical root, relative paths and canonical names           |
+--------------------------------------------------------------------------+ 8-byte boundary
| TemplatesSection (optional): concatenated bincode CompiledEntry data     |
+--------------------------------------------------------------------------+ EOF
```

- **Compact slots and hash tags.** Four 16-byte `SymbolSlot` entries fit in a
  64-byte CPU cache line. A probe compares
  `slot.hash_tag == tag && slot.name_len == key.len()` before looking at
  `StringPool`. The 32-bit fingerprint filters misses, with a collision
  probability of about $2^{-32}$. The table load factor stays at or below
  $0.55$.
- **Explicit byte decoding.** The reader decodes little-endian fields
  directly, avoiding unaligned pointer casts. Opening an index validates the
  checksum, section boundaries and every path and template slice.
- **Process-owned snapshot.** `SymbolIndex::open()` reads the index once.
  Worker threads share that snapshot. Separate processes each hold their own
  copy. The historical benchmarks below used the earlier mmap implementation.

### PHP name casing

- **Classes, interfaces, traits, enums and functions.** Strip the leading
  `\` and lowercase ASCII characters. At runtime, a stack-allocated
  `[u8; 128]` buffer keeps key normalization off the heap.
- **Constants.** `canonicalize_const_key` follows
  `zend_register_constant` by lowercasing the namespace and preserving the
  short name's case. For example, `\APP\CONFIG\MAX_ITEMS` resolves to
  `App\Config\MAX_ITEMS`. The lowercase short name in
  `\app\config\max_items` refers to a different key.

### Declaration execution (`ExecMode`)

The compiler records how each frozen template's top-level `main` runs.
[Compiled cache implementation](../crates/php-engine/src/compiled_cache.rs)

- **`PureHoisted`.** All declarations are in `hoisted_functions` or
  `hoisted_classes`, and `main` contains only the implicit `Return(1)`.
  The runtime registers the declarations directly using zero PHP frames.
- **`DeclOnly`.** `main` contains `DeclareClass`, `DeclareFunction` or
  `DeclareConst` instructions followed by `Return`. This covers most class
  files using `extends`, `implements`, traits, enums or constants.
  `exec_decl_only()` dispatches the instructions directly in Rust, using
  zero PHP frames and tracking `const_expr_loc` for accurate error lines.
  [Include implementation](../crates/php-engine/src/vm/include.rs)
- **`NeedsFrame`.** Files with conditional declarations such as
  `if (!function_exists(...))`, `define()` or other top-level statements
  run through `exec_isolated_file()`. The isolated frame binds the
  `auto_globals` the file uses and skips the `attach_slots` and
  `unref_frame_vars` steps used to wrap caller locals for an ordinary
  include.

### Process-wide template cache and AOT compilation

- **Lock-free warm path.** `SymbolIndex` holds a
  `Box<[OnceLock<Arc<CompiledEntry>>]>` with one cell per `FileId`.
  Worker pools, the builtin server and FPM can read the template with one
  atomic Acquire load, avoiding a process-wide mutex and a whole-file
  `memcmp`.
- **Parallel offline compilation.** `PrecompileContext` snapshots the
  builtin function and class sets from the target `ExtensionRegistry` as
  `Send + Sync` data. It compiles PHP files in parallel with
  `std::thread::scope`. During offline compilation, `ct_eval_const` is
  `None` so constant lookups remain runtime `FetchConstant` operations and
  stay independent of build-machine constant values and request-local string
  buffer aliases (`StringBuffer::Bound`). Files with anonymous classes,
  syntax errors, compiler warnings or a `#!` shebang fall back to source
  compilation.
- **Parent-class dependency checks.** The compiler uses
  `CompileEnv::class_exists` in `compile/class.rs` to choose between
  hoisting and a deferred `DeclareClass`. Files with
  `ExecMode::DeclOnly && !template.has_hoisted()` have no top-level statements
  before their class declarations, so an already-loaded parent leaves the
  file's execution semantics unchanged. Relaxing the `Read::Class(_, false)`
  check lets sibling classes such as `ChildA` and `ChildB` use their AOT
  templates regardless of load order.
- **ABI versioning.** The engine build script calculates a 64-bit FNV-1a
  fingerprint for `opcode.rs`, `constexpr.rs`, `compile/template.rs`,
  `compiled_cache.rs`, the PHP AST `expr.rs` and `stmt.rs` files, and the
  target platform. The builder writes `PHPRS_INDEX_ABI_HASH` into the
  header's `abi_hash` field.
  If a runtime upgrade causes the hash to differ, the symbol table is still
  usable and the engine falls back to source compilation.
  [Engine build script](../crates/php-engine/build.rs)

### Compatibility and fallback

The VM records the canonical path of each indexed file loaded in
`Vm.included` and `Vm.included_order`, preserving `require_once` behavior
and the output of `get_included_files()`. A symbol missing from the index
can still be supplied by a loader registered through
`spl_autoload_register()`, for example for a dynamic proxy or mock class.

---

## Usage

### Build an index

```bash
# Scan source directories and compile files on first use.
php-rs index build src helpers --root . -o app.idx

# Read Composer metadata and embed AOT bytecode using parallel compilation.
php-rs index build --composer --precompile --no-dev --root . -o app.idx

# Development mode. Verify mtime and recompile when source files change.
php-rs index build --composer --verify-mtime --root . -o app.idx

# Run a side-effect-only bootstrap file at the start of every request.
php-rs index build src --eager bootstrap/init.php --root . -o app.idx
```

#### `php-rs index build` options

| Option | Description |
|---|---|
| `[dirs...]` | Directories or `.php` files to scan. If no paths or `--composer` are provided, scan `--root`. |
| `-o, --output <file.idx>` | Output index path. Defaults to `<root>/.phprs.idx`. |
| `--root <dir>` | Canonical project root to record in the header. |
| `--precompile` | Compile bytecode in parallel and embed it in the v2 index. |
| `-j, --jobs <N>` | Number of parallel compilation threads for `--precompile`. Defaults to the host CPU core count. |
| `--composer` | Read `psr-4`, `psr-0`, `classmap` and `files` from `composer.json` and `vendor/composer/installed.json`. Files in `autoload.files` that export symbols load lazily. Side-effect-only files are marked eager. |
| `--no-dev` | With `--composer`, skip `autoload-dev` and development dependencies. |
| `--eager <file>` | Load a file at the beginning of every request. Repeatable. |
| `--exclude <name>` | Exclude a directory or file basename. The defaults exclude `.git`, `node_modules` and `vendor/composer`. |
| `--verify-mtime` | Check file modification time before loading and recompile if the source changed. |
| `-q, --quiet` | Suppress the build summary. |

### Inspect index metadata

```bash
php-rs index info app.idx
```

Example output

```text
Index:         app.idx
Version:       2
Root:          /srv/my-app
Flags:         authoritative=true verify_mtime=false precompiled=true
Files:         3050
Classes:       3000
Functions:     300
Constants:     100
Eager files:   0
Precompiled:   3050/3050 (1086.7 KiB, abi_match=yes (0x...))
Size:          1503948 bytes (1468.7 KiB)
```

### Use the index across SAPIs

With the index loaded, the entry script can use indexed classes, functions
and constants directly. A fully indexed project can omit
`require 'vendor/autoload.php'`.

```bash
# 1) Use a command-line option for a single invocation.
php-rs --index app.idx public/cli.php

# 2) Use the environment variable for scripts, containers and all SAPIs.
export PHPRS_SYMBOL_INDEX=/srv/my-app/app.idx
php-rs public/cli.php

# 3) Run a worker pool with a shared lock-free template cache.
php-rs --index app.idx --workers 4 --run job1.php job2.php job3.php

# 4) Use the builtin HTTP server.
php-rs --index app.idx -S 127.0.0.1:8080 -t public

# 5) Share one index loaded at FPM startup across its workers.
PHPRS_SYMBOL_INDEX=/srv/my-app/app.idx php-fpm -y php-fpm.conf -F
```

### Deployment

- **Development.** Use `--verify-mtime`. Omit `--precompile` or rebuild the
  AOT index as needed. Source changes can take effect independently of a
  server restart.
- **Production containers and serverless deployments.** Run
  `php-rs index build --composer --precompile --no-dev -o /app/.phprs.idx`
  when building the image. Set `ENV PHPRS_SYMBOL_INDEX=/app/.phprs.idx` at
  runtime. Pure declaration libraries whose templates all hit can run without
  `open()` or `read()` calls to the source directory.
- **Incremental migration.** Enable the index alongside an existing
  `require 'vendor/autoload.php'` or custom `spl_autoload_register`
  loader. Confirm that `.phprs-idx` covers all required symbols before
  removing the Composer autoloader from the entrypoint.

---

## Benchmark results

The corpus contains 3,000 generated PSR-4 classes across 30 namespaces.
It includes interfaces, traits, abstract base classes and subclass chains
three levels deep. Another 50 helper files declared in
`composer.json`'s `autoload.files` contain 300 conditional functions and
100 constants. A request activates 60 class files, five functions and three
constants. Every mode returned identical output, `106508`.

Index builds covered 3,050 files.

- Index only. 382.0 KiB and 45.7 ms of build time.
- AOT with `--composer --precompile`. All 3,050 files precompiled. The
  result was 1,468.7 KiB (1.43 MiB), with 61.5 ms for parallel compilation
  and 82.1 ms for the full CLI operation.

| Mode | Build time | Cold CLI median | 4 workers × 200 requests | Throughput (QPS) | Files loaded | Peak PHP memory |
|---|---:|---:|---:|---:|---:|---:|
| Composer `-o -a` (reference PHP 8.5.14 with `-n`) | — | 41.00 ms | — | — | 115 | 2,438 KiB |
| Composer `-o -a` (`php-rs -n`) | 68.1 ms | 37.50 ms | 855.4 ms | 233.8 | 115 | 4,141 KiB |
| Composer PSR-4 (`php-rs -n`) | 950.7 ms | 30.38 ms | 569.2 ms | 351.4 | 115 | 1,183 KiB |
| **`.phprs-idx` v2, index only** | **65.8 ms** | **24.12 ms** | **127.0 ms** | **1,574.6** | **66** | **649 KiB** |
| **`.phprs-idx` v2 with `--precompile`** | **82.1 ms** | **22.43 ms** | **120.4 ms** | **1,660.8** | **66** | **625 KiB** |

1. **Warm worker throughput.** The precompiled index reached 1,660.8 QPS,
   about 7.10× Composer `-o -a` and 4.73× Composer PSR-4, averaging
   0.60 ms per request.
2. **Cold start.** The AOT index took 22.43 ms, about 1.83× faster than the
   PHP 8.5.14 reference at 41.00 ms. Loading shared libraries and registering
   extensions accounted for about 19–20 ms. Loading and executing the 66
   files took about 2–3 ms.
3. **Peak PHP heap usage.** The AOT index reduced peak usage by 85%, from
   4,141 KiB to 625 KiB. Loaded files dropped from 115 to 66.
4. **Execution without the dependency source tree.** The integration tests
   delete `src/` and `helpers/`, then run with only `app_aot.idx`
   and the entry script. The output stays byte-identical.
   [Symbol index integration tests](../crates/php-cli/tests/symbol_index.rs)

---

## Related features and future work

1. **Self-contained executables.** `php-rs build --bundle` combines an AOT
   entry script, static assets and a v2 symbol index in a standalone
   `.prx` archive or a single-file executable with shared archive storage.
   Extension selection and the read-only `prx://` filesystem allow
   distribution without a separate source tree. [Bundle documentation](bundle.md)
2. **Package-level capability sandbox.** `--policy` enforces process,
   evaluation, FFI, network, filesystem and environment permissions by
   package. The sandbox checks the intersection of permissions across the
   call stack and supports embedded policies in bundles.
   [Sandbox documentation](sandbox.md)
3. **Future directions.** Package-level symbol isolation could let multiple
   versions of a class coexist in one process. Prelinked class metadata
   snapshots could cut per-request `link_class()` work. A tiered
   Cranelift JIT could reduce overhead in hot numeric loops.
