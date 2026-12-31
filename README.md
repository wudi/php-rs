# php-rs

A PHP 8.5 interpreter written in Rust.

Compatible with PHP 8.5.15-dev at php-src commit `3a62728f53b`.

> [!WARNING]
> php-rs is work in process and not security audited, so it should not be used for deployment or verification of untrusted or malicious code.

## Get started

Download a native package or run the Linux container from the
[release guide](docs/releases.md). To build from source, install the
[dependencies for your platform](docs/build.md) and run these commands from
the repository root.

```sh
cargo build --release --locked -p php-cli
./target/release/php-rs -v
./target/release/php-rs -r 'echo "Hello from php-rs", PHP_EOL;'
./target/release/php-rs script.php
```

See the [build guide](docs/build.md) for CLI options and PHP-FPM. To run PHP with
Wasmtime or in a browser, follow the [WASI guide](docs/wasi.md).

### Optional profile-guided CLI build

On Unix, install `llvm-tools-preview` for the active Rust toolchain, build the
[reference CLI](docs/php-8.5.14-upgrade.md) and set `PHPRS_CORPORA` to the
[benchmark corpus](tests/bench/README.md#framework-corpus). The following
commands train on four Composer workloads and test the separate CLI build.
The regular release binary stays in place.

```sh
python3 -I scripts/build_pgo.py
PHP_RS="$PWD/target/pgo/php-rs" python3 -I scripts/phpt.py /path/to/php-src/tests/lang
PHP_RS="$PWD/target/pgo/php-rs" python3 -I tests/bench/frameworks.py \
    --interpreter-only --warm -r 9 --baseline "$PWD/target/release/php-rs"
```

## Architecture

The pipeline runs from lexer to parser and AST, then compiles to bytecode
for the VM. All hosts interpret the same bytecode. The interpreter can fuse
adjacent instructions and reuse request-local lookup results. Coverage and
diagnostics can require individual opcode boundaries. Both paths share
opcode handlers and the same checks for exceptions, interrupts and timeouts.

See the [kernel guide](docs/safe-rust-kernel.md) for ownership rules.

| crate | role |
|---|---|
| `php-lexer` | byte-accurate tokenizer, modelled on the PHP language scanner |
| `php-parser` | LR parser driven by PHP's own grammar |
| `php-ast` | AST node types |
| `php-engine` | compiler, VM, and builtin functions/classes/extensions |
| `php-cli` | the `php-rs` and `php-fpm` binaries |
| `php-analyzer` | the PHP language server ([feature guide](docs/php-analyzer-features.md), [setup and configuration](docs/php-analyzer.md)) |
| `php-runtime` | the standalone [bundle](docs/bundle.md) runtime |

See the [architecture notes](AGENTS.md#architecture) for more detail.

## Extensions

- [Redis](docs/redis.md) and [Memcached](docs/memcached.md) cover optional native
  modules for caching and PHP sessions.
- [APCu](docs/apcu.md), [data structures](docs/ds.md), [Imagick](docs/imagick.md),
  [compression](docs/compression.md), [UUID](docs/uuid.md),
  [Enchant](docs/enchant.md), [AMQP](docs/amqp.md), [Decimal](docs/decimal.md)
  and [MaxMind DB](docs/maxminddb.md) add further opt-in modules.
- [Optional build features](docs/build.md#optional-extensions) cover YAML and Ev.
- [Extension architecture](docs/extension-architecture.md) covers embedding,
  Rust modules, and the external C API.

## Testing

Run the [native Rust regression suite](tests/README.md) without a PHP
installation. The release run includes the optimized stack-depth cases.

```bash
git submodule update --init
cargo test --locked
tests/run.sh
```

For an optional upstream comparison, build the
[pinned reference CLI](docs/php-8.5.14-upgrade.md) and run
`python3 -I scripts/phpt.py -v /path/to/php-src/tests/lang`.

Exact output differences help diagnose behavior differences. See
[the development workflow](AGENTS.md) for test verdicts and known limits.
The [benchmark guide](tests/bench/README.md) covers interpreter comparisons,
parser timings and VM profiling.

## Examples

Frameworks and Wordpress run examples -> https://examples.php-rs.com/

## License

The project's original code is [MIT-licensed](LICENSE). See
[third-party notices](THIRD-PARTY.md) for bundled source and data.
