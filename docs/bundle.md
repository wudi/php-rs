# Self-Contained Bundles and Single-File Executables

`php-rs` can package an entire PHP application, including its entry script,
AOT-compiled dependencies, native symbol index, static assets, extension
allowlist and INI defaults. It supports two formats.

1. **Single-file native executable**. Build with
   `php-rs build --bundle entry.php -o myapp` and run `./myapp [args...]`.
   Like the Bun and Deno `compile` commands, this ships the runtime and
   application together so the target can run the executable on its own.
2. **Standalone `.prx` archive**. Build with
   `php-rs build --bundle entry.php --prx-only -o app.prx` and run
   `php-rs run app.prx [args...]`. The archive carries the bytecode and assets,
   typically on the order of 1 MiB, so multiple services can share one
   `php-rs` runtime binary.

Bundles embed a [.phprs-idx v2 symbol index](symbol-index.md) for symbol
lookup and AOT bytecode.

---

## Architecture and binary layout

### Executable trailer

The [engine bundle reader](../crates/php-engine/src/bundle.rs) and
[CLI bundle builder](../crates/php-cli/src/bundle.rs) use a page-aligned
append layout and a fixed 32-byte trailer. Appending to the runtime binary
avoids a dependency on ELF or Mach-O relinking tools.

```text
+-----------------------------------------------------------------------+ 0x0000
| Original php-rs runtime binary (Mach-O / ELF / PE)                    |
+-----------------------------------------------------------------------+ 4 KiB boundary, zero-padded
| Embedded bundle payload (PHPRSBUN v1, offset = payload_offset)        |
|   BundleHeader (64 bytes, little-endian):                             |
|     magic: [u8; 8] = "PHPRSBUN" | version: u32 = 1 | flags: u32       |
|     manifest_{off,len}, entry_src_{off,len}                           |
|     index_{off,len}, assets_{off,len}, reserved: u64                  |
|     checksum: u64 (xxh3_64 of Header[0..56] and the full payload)     |
|   Section 1: Manifest (bincode)                                       |
|     - virtual_root ("prx://app")                                      |
|     - entry_rel_path and entry_precompiled (AOT CompiledEntry)        |
|     - entry_abi_hash (matches PHPRS_INDEX_ABI_HASH)                   |
|     - extensions (for ExtensionRegistry::select_builtins)             |
|     - ini_defaults                                                    |
|     - assets_toc: [(rel_path, off, len)]                              |
|   Section 2: Entrypoint source for fallback compilation               |
|   Section 3: Complete .phprs-idx v2 image backed by the archive bytes |
|   Section 4: Static assets (config, JSON, templates, other PHP files) |
+-----------------------------------------------------------------------+ EOF - 32
| Fixed 32-byte trailer (PRXFOOT1)                                      |
|   payload_offset: u64 | payload_len: u64 | checksum: u64              |
|   magic: [u8; 8] = "PRXFOOT1"                                         |
+-----------------------------------------------------------------------+ EOF
```

### Shared archive storage

`PrxBundle` holds one copy of the archive bytes in the process. Once it reads
the executable's trailer, it loads the PHP archive segment from the same
file. `SymbolIndex::from_backing_slice` mounts the embedded index as a slice
of that shared `Arc<Backing>`, and asset reads use the same buffer. The
archive bytes are allocated outside the PHP request heap.

### Virtual paths and read-only assets

The builder compiles the entrypoint and all AOT dependency files under
`prx://app/<rel_path>` to keep absolute build-machine paths out of the bundle.
An entrypoint at `prx://app/entry.php` sees that path as `__FILE__` and
`prx://app` as `__DIR__`. Expressions such as
`__DIR__ . '/config/app.json'` and `require __DIR__ . '/extra.php'`
therefore resolve inside the bundle.

The engine handles these paths only while `vm.prx_bundle.is_some()`.
`stream_get_wrappers()` keeps its ordinary wrapper list.

- `open_wrapper_ex` returns a read-only `StreamData::Memory` for
  `file_get_contents`, `fopen`, `fread`, `file()` and
  `require` or `include`. These bundle includes work with
  `allow_url_include` disabled. [Streams implementation](../crates/php-engine/src/builtins/streams.rs)
- `stat_for`, `opendir` and `scandir_entries` supply metadata and
  directory entries for `is_file`, `is_dir`, `file_exists`,
  `filesize`, `stat` and `scandir`. [Filesystem implementation](../crates/php-engine/src/builtins/fs.rs)
- The cold fallback in `url_stat_ok` and `load_indexed_file` reads bundled
  source. The builder includes the original bytes of classes it cannot
  precompile, such as files with anonymous classes. This allows fallback
  compilation from the archive during offline execution. [Include implementation](../crates/php-engine/src/vm/include.rs)

### Startup detection and argument forwarding

`php_cli::bundle::maybe_run_embedded()` runs after `save_ps_args()` and
before `cli::parse()`. It seeks to EOF minus 32 bytes and looks for
`PRXFOOT1`. A plain `php-rs` executable returns `None` from this check
and continues through ordinary startup. A bundled executable starts the
application directly and forwards arguments such as `--help`, `-v` and
`-f` to PHP's `$argv` before the runtime's own argument parser can consume
them. [CLI entrypoint](../crates/php-cli/src/main.rs)

### Extension selection and the minimal runtime

`--ext Core,standard,json,pcre` selects builtins through
`ExtensionRegistry::select_builtins` at build time and runtime.

- The builder uses `PrecompileContext::from_extensions(target_registry)`.
  Specialized opcodes such as `TypeCheck`, `Strlen` and `Count` therefore
  see the same extension set during precompilation and execution.
- The runtime registers the selected extensions and their required transitive
  dependencies. `extension_loaded()` returns `false` for extensions omitted
  from the selection, such as `gd`, `curl` or `pdo_mysql`. A smaller
  extension set reduces startup work and exposed functionality.

The measured full `php-rs` binary was about 47 MiB and linked 28 dynamic
libraries, 17 from Homebrew. It included the full extension set, builtin
Composer, `clap`, FPM and the builtin HTTP server. The standalone
`php-rs-runtime` uses `php-engine` with `default-features = false`.
Its `runtime` profile uses `opt-level = "z"`, fat LTO,
`strip = "symbols"` and `panic = "abort"`. Cargo features gate the Rust
declarations for optional extensions. The optional `password-argon2` feature enables
Argon2 password hashing in Rust. [Runtime manifest](../crates/php-runtime/Cargo.toml)
and [engine build script](../crates/php-engine/build.rs).

- The measured runtime shrank from about 47 MiB to 18 MiB, a 62% reduction.
- The number of linked dynamic libraries dropped from 28 to four, consisting
  of three system libraries and `libpcre2-8`.
- Loading 24 fewer libraries through `dyld` reduced bundled cold start by
  about 10 ms in the reported benchmark.

Those figures describe the benchmark build. A later [dependency audit](native-dependencies.md)
on Apple Silicon counted 22 direct libraries for the default release CLI
and two for the release build of `php-rs-runtime` (`libSystem` and PCRE2).
The startup timings above were measured before these changes.

The optional `web` preset enables OpenSSL, Zlib, Mbstring, PDO SQLite and
cURL. Build it with `cargo build --profile runtime -p php-runtime --features web`.

### macOS arm64 code signing

Appending the trailer to a copied Mach-O binary invalidates its existing
ad-hoc signature. On Apple Silicon, the kernel can terminate the unsigned
result with `SIGKILL`. After appending the trailer on macOS,
`php-rs build --bundle` signs the result with
`codesign --force --sign - <output>` so it can run directly.

---

## Usage

### Build a single-file native executable

```bash
# Optional one-time build of the minimal runtime.
cargo build --profile runtime -p php-runtime

# --minimal locates target/runtime/php-rs-runtime or $PHPRS_RUNTIME_BIN.
php-rs build --bundle public/cli.php \
  --minimal \
  --composer --no-dev \
  --root . \
  --asset config \
  --ext Core,standard,json,pcre \
  --policy sandbox.json \
  -d memory_limit=256M \
  -o dist/myapp

# Omit --minimal to use the full runtime for extensions such as gd or intl.
php-rs build --bundle public/cli.php --composer --root . -o dist/myapp-full

# Run the executable from a directory containing only the bundle.
./dist/myapp --help -v --port=8080
```

### Build a standalone `.prx` archive

Use `--prx-only` or `--prx` when several applications share a
`php-rs` runtime on the host or in the container.

```bash
# The benchmark archive held 3,050 precompiled PHP files in about 1.22 MiB.
php-rs build --bundle public/cli.php --prx-only --composer --root . -o dist/app.prx

# php-rs run forwards the remaining arguments to $argv.
php-rs run dist/app.prx --help -v
```

### Inspect a bundle

`bundle info` accepts standalone archives and bundled executables.

```bash
php-rs bundle info dist/myapp
php-rs bundle info dist/app.prx
```

### `php-rs build` options

| Option | Description |
|---|---|
| `--bundle <entry.php>` | Select the entry script and produce a single-file native executable. |
| `--prx <entry.php>` / `--prx-only` | Produce a standalone precompiled `.prx` archive. |
| `-o, --output <path>` | Set the output path. The default is derived from the entry filename. |
| `--root <dir>` | Set the project root used to resolve `prx://app/<rel>` paths. Defaults to the entry file's directory. |
| `--scan <dir>` | Add a source directory to scan and precompile into the embedded `.phprs-idx`. Repeatable. |
| `--composer` / `--no-dev` | Read `composer.json` and `vendor/composer/installed.json`, including lazy and eager classification of `autoload.files`. Use `--no-dev` to exclude development dependencies. |
| `--asset <path>` | Embed a file or directory under `prx://app/...`. Repeatable. Supports JSON, templates and PHP files outside the index. |
| `--ext <a,b,c>` | Set a comma-separated builtin extension allowlist. `ExtensionRegistry::select_builtins` adds required dependencies and `Core`. |
| `--policy <sandbox.json>` | Embed a [package-level sandbox policy](sandbox.md) in the manifest. |
| `-d, --ini <key=val>` | Embed a default INI setting in the manifest. Repeatable. |
| `--eager <file>` | Mark a side-effect-only script to run at startup. Repeatable. |
| `-j, --jobs <N>` | Set the number of parallel AOT compilation threads. |
| `--runtime <path>` | Specify a custom `php-rs` or `php-rs-runtime` executable. The default is the currently running executable from `current_exe()`. |
| `--minimal` | Locate `php-rs-runtime` via `$PHPRS_RUNTIME_BIN`, beside the executable, or under `target/{runtime,release,debug}/`. |
| `-q, --quiet` | Suppress build output. |

---

## Benchmark results

The [symbol index benchmark](symbol-index.md) uses the same corpus of 3,000
PSR-4 classes and 50 `autoload.files` helpers containing 300 functions and
100 constants. Each execution activates 60 class files, five functions and
three constants. The standalone bundle tests deleted `src/`, `helpers/`
and the entry `.php` file after packaging. All modes returned the same
checksum, `106508`.

| Mode | Packaging time | Artifact size | Dynamic libraries | Cold-start median | Files loaded | Peak PHP memory |
|---|---:|---:|---:|---:|---:|---:|
| Composer `-o -a` (reference PHP 8.5.14 with `-n`) | — | 3,050 `.php` files + `vendor/` | — | 46.64 ms | 115 | 2,439 KiB |
| Composer `-o -a` (`php-rs -n`) | 75.3 ms | 3,050 `.php` files + `vendor/` | 28 | 42.64 ms | 115 | 4,141 KiB |
| `.phprs-idx` v2 with `--precompile` | 94.7 ms | 1.43 MiB index + entry script | 28 | 26.80 ms | 66 | 625 KiB |
| Standalone `.prx` with `--ext`, no external source files | 97.7 ms | 1.22 MiB | 28 | 29.24 ms | 66 | 618 KiB |
| Single-file executable with the full runtime, no external source files | 105.5 ms | 47.76 MiB (1.22 MiB payload) | 28 | 28.67 ms | 66 | 618 KiB |
| **Single-file executable with `--minimal`, no external source files** | **103.1 ms** | **19.29 MiB (1.22 MiB payload)** | **4** | **18.02 ms** | **66** | **618 KiB** |

- `--minimal` reduced the executable from 47.76 MiB to 19.29 MiB, a 60%
  reduction. The four remaining dynamic dependencies were `libSystem`,
  `libresolv`, `libiconv` and `libpcre2-8`.
- The minimal executable cold-start median was 18.02 ms after removing the
  source files. That was 2.59× faster than PHP 8.5.14 with `-n` and
  Composer `-o -a`, and 2.37× faster than `php-rs` with Composer `-o -a`.
  Peak PHP heap usage fell from 4,141 KiB to 618 KiB, an 85% reduction.

---

## Limits and future work

1. **Read-only assets.** `prx://` is a read-only memory view. Write logs,
   caches and SQLite databases to the real filesystem, such as `/tmp`,
   `sys_get_temp_dir()` or a path relative to the working directory.
2. **Smaller runtime.** The runtime still statically links the `php-parser`
   LR(1) tables and the `php-engine` compiler for `eval()`, dynamic
   includes and files that require runtime compilation. An AOT-only mode could
   omit the compiler and reduce the runtime from about 18 MiB to under 10 MiB.
3. **Cross-platform builds.** Pass `--runtime <target-os-php-rs-runtime>` to
   use a target-platform runtime when building on macOS or Linux. Matching
   `PHPRS_INDEX_ABI_HASH` values let the target use the AOT bytecode. An ABI
   mismatch falls back to compiling the bundled source.
