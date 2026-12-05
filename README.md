# php-rs

A PHP 8.5 interpreter written in Rust.

php-rs is a work in progress. It targets behavior compatible with PHP
8.5.14-dev at php-src commit `50207d1f5ad`.

## Build

### macOS (Apple Silicon)

The default interpreter build is developed and tested on Apple Silicon macOS.
Install a current stable Rust toolchain, the Xcode Command Line Tools, and the
native dependencies from Homebrew:

```bash
brew install pkgconf argon2 curl freetds gd gettext icu4c@79 libpq libsodium \
  libzip mysql-client net-snmp openldap openssl@4 pcre2 sqlite tidy-html5 unixodbc
cargo build --release --locked -p php-cli
```

### Linux (full release)

The native release archives for Linux amd64 and arm64 target Ubuntu 26.04.
They ship `php-rs` and `php-fpm` with all php-cli Cargo features enabled,
including the real MySQL and SQLite PDO drivers, MySQLi, Mbstring and Composer.
On Ubuntu 26.04, install the [runtime packages](docker/linux-release/runtime-packages.txt)
before running an unpacked archive. On other hosts, use the GHCR image to
avoid managing native library versions. The image includes those packages.
WordPress and Laravel also need application files, configuration and a database.

For a source build that matches the archives, build the
[release toolchain image](docker/linux-release/Dockerfile) and build inside it:

```bash
docker build -t php-rs-release docker/linux-release
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/src" -w /src \
  php-rs-release cargo build --release --locked -p php-cli --all-features
```

The release workflow smoke-tests the packaged image on Linux amd64 and arm64.
It installs WordPress against MySQL, runs Laravel's MySQL migrations, and checks
both homepages. It fetches the Symfony Demo blog feed backed by SQLite. It also
starts the CodeIgniter, Yii2, and Webman starter apps and checks their HTTP responses.
Laravel, Symfony, CodeIgniter, and Webman are installed with the
[built-in Composer](docs/composer.md). Yii2 uses the official Basic release archive.

### Linux (minimal source build on Debian 12)

Install the system dependencies as root.

```bash
apt-get update
apt-get install -y --no-install-recommends build-essential pkg-config \
  libcurl4-openssl-dev libffi-dev libpcre2-dev libssl-dev zlib1g-dev
```

With stable Rust installed, build and check both binaries from the repository root.

```bash
cargo build --release --locked -p php-cli --no-default-features
./target/release/php-rs -n -r \
  'echo json_encode(["linux" => PHP_OS_FAMILY === "Linux", "sum" => array_sum([1, 2, 3])]), PHP_EOL;'
./target/release/php-fpm -v
```

Verified in a Debian 12 (Bookworm) arm64 container with Rust 1.100.1. The CLI check
prints `{"linux":true,"sum":6}`. This build links against Debian's system
libraries and leaves the default optional extensions and JIT disabled.
See [Linux testing](docs/linux-testing.md) for the Docker setup used to test
default-feature builds with native library shims.

### WASI

Build the WebAssembly command with [WASI SDK](https://github.com/WebAssembly/wasi-sdk/releases)
and run it with [Wasmtime](https://docs.wasmtime.dev/cli-install.html).
CI builds with WASI SDK 27 and tests with Wasmtime 39.0.1. The raw argument
tests use Node.js 24.

```sh
rustup target add wasm32-wasip1
WASI_SDK_PATH=/path/to/wasi-sdk scripts/build_wasi.sh
wasmtime run --dir=. target/wasm32-wasip1/release/php-rs-wasi.wasm main.php hello
wasmtime run target/wasm32-wasip1/release/php-rs-wasi.wasm -r 'echo 42, PHP_EOL;'
```

The command accepts a script path, source after `-r`, or PHP source on
standard input. It uses the existing php-rs VM and supports standard streams
and local files in directories granted by the host. This build ships a reduced
set of extensions. Networking, process creation, advisory file locking, FFI,
stackful fibers, and native-code JIT are unavailable. Exit codes from 0 to
125 pass through. Higher PHP exit codes, including fatal error code 255,
return 1 for compatibility with WASI Preview 1 hosts. PHP execution time limits
use a monotonic deadline checked by the VM and sleeping builtins. The
`hard_timeout` setting requires the native timer thread. On WASI, blocked host
calls can delay timeout reporting until the VM resumes.

```sh
python3 tests/wasi/smoke.py target/wasm32-wasip1/release/php-rs-wasi.wasm
```

#### Browser

Unpack `php-rs-wasm32-wasip1-browser.tar.gz` and serve it over HTTP(S) on
the same origin as the page that imports it. Keep the packaged files together.
Open `index.html` for an example, or import the API from your own page.

```js
import { runPhp } from "./php-rs.mjs";

const { exitCode, stdout, stderr } = await runPhp({
  args: ["app/main.php", "hello"],
  files: {
    "app/main.php": "<?php require __DIR__ . '/lib.php'; echo greet($argv[1]);",
    "app/lib.php": '<?php function greet($name) { return strtoupper($name); }',
  },
});

console.log(exitCode, new TextDecoder().decode(stdout), new TextDecoder().decode(stderr));
```

Omit `args` to execute PHP source supplied as `stdin`, or pass
`args: ["-r", code]` to supply inline code without PHP tags. `stdin` and file
contents accept strings (encoded as UTF-8) or `Uint8Array`. `stdout` and
`stderr` are separate `Uint8Array` results. File paths use slash-separated
relative names. Each call has its own writable in-memory directory; writes
are discarded when the call ends. A PHP error can return a nonzero
`exitCode`. The Promise rejects on initialization failure, WASM traps or a
Worker timeout. Set `timeoutMs` to change the default 15-second limit.

The browser package uses the same WASM module and extension set as the
Wasmtime package. CI tests Chromium, Firefox, and WebKit and records the
versions in `wasi-test-results.txt`. To assemble the packages locally after
building the command:

```sh
npm ci --prefix tests/wasi --ignore-scripts
bash .github/scripts/package-wasi.sh target/wasm32-wasip1/release/php-rs-wasi.wasm
```

### Build outputs

The binaries are `target/release/php-rs` and `target/release/php-fpm`.
To build the language server, run `git submodule update --init` and then
`cargo build --release --locked -p php-ls`. See the [language server guide](docs/php-ls.md)
for editor setup.

### GitHub Actions releases

The [CI workflow](.github/workflows/ci.yml) checks formatting once and runs the
`php-ls` protocol tests and WASI package tests in separate jobs. Pull requests,
pushes to `master`, version tags such as `v0.1.0-exp.1`, and manual runs also
check Clippy in all three feature configurations, build the native release
with warnings denied, and run lexer, parser, and CLI HTTP server tests on
macOS ARM64 and Linux ARM64/x86_64. Manual runs build the native and WASI packages.

One preparation job fetches the locked Cargo dependencies into a shared cache
of package archives and registry metadata. Each job caches its compiled output
separately for its target and toolchain. Native builds also key their cache on
native build dependencies.

Run the workflow manually to download the release packages as Actions artifacts.
Select `wasi_only` to build just the two WASI archives and their test results.
Push a version tag to publish the three native archives and both WASI archives
to GitHub Releases. Tags with a prerelease suffix,
such as `v0.1.0-exp.1`, publish as GitHub prereleases. Each archive has a SHA-256
checksum and includes the license notices. Native archives contain `php-rs`
and `php-fpm`. `php-rs-wasm32-wasip1.tar.gz` contains the Wasmtime command.
`php-rs-wasm32-wasip1-browser.tar.gz` contains the browser API and example.
CI verifies the archives and tests the extracted packages before publishing.
The native builds enable all php-cli Cargo features. Apple Silicon builds link
to the Homebrew libraries above; Linux builds use the Ubuntu 26.04 release
toolchain with real native libraries. WASI packages have the reduced extension
set described above. Linux Clippy runs in the
[Linux test container](docs/linux-testing.md), whose stubs are not shipped.

Version tags also publish a Linux ARM64 and x86_64 image to GitHub Container
Registry. The image uses the same full Linux release binaries and defaults to the
`php-rs` CLI. Pass a script path relative to `/app` or use `-r`.

```sh
IMAGE=ghcr.io/wudi/php-rs:YOUR_FULL_RELEASE_TAG
docker run --rm -v "$PWD:/app" "$IMAGE" script.php
docker run --rm --entrypoint php-fpm "$IMAGE" -v
```

## Use

```bash
export PATH="$PWD/target/release:$PATH"
php-rs -v                     # product version and build information
php-rs script.php            # run a file; extra args become $argv
php-rs -r 'echo "hi\n";'     # run code without tags
php-rs -l script.php         # lint
php-rs --run script.php      # explicit run form
php-rs --ast script.php      # dump the AST
php-rs --tokens script.php   # token dump
```

Version output includes the Rust compiler, UTC build time, and short Git
commit ID when the checkout is available. Set `SOURCE_DATE_EPOCH` to fix the
reported build time for reproducible builds.

## Architecture

The pipeline runs from lexer to parser and AST, then compiles to bytecode
for the VM.

| crate | role |
|---|---|
| `php-lexer` | byte-accurate tokenizer, modelled on the PHP language scanner |
| `php-parser` | LR parser driven by PHP's own grammar |
| `php-ast` | AST node types |
| `php-engine` | compiler, VM, and builtin functions/classes/extensions |
| `php-cli` | the `php-rs` and `php-fpm` binaries |
| `php-ls` | the PHP language server |
| `php-runtime` | the standalone [bundle](docs/bundle.md) runtime |

See the [architecture notes](AGENTS.md#architecture) for more detail.

## Extensions

Build the optional builtin YAML extension with
`cargo build --release -p php-cli --features ext-yaml`. It implements the
[PECL YAML 2.3 API](https://www.php.net/manual/en/book.yaml.php) and uses the
Rust crate [libyaml-rs](https://github.com/yaml/libyaml-rs).

Build the optional builtin Ev extension on Unix with
`cargo build --release --locked -p php-cli --features ext-ev`. It provides the
[PECL Ev API](https://www.php.net/manual/en/book.ev.php) using the bundled libev.
See [the Ev test workflow](tests/README.md#ev-scenarios) for differential tests.

Build the optional `redis` extension with
`cargo build --release --locked -p php-cli --features ext-redis`.
It uses the Rust `redis` crate for RESP and targets phpredis 6.3.0. The
extension exposes `Redis`, `RedisArray`, `RedisCluster`, and `RedisSentinel`.
It supports pipelines, transactions, subscriptions, Streams, vector sets,
cluster replica routing, RedisArray key migration, and Redis-backed sessions.
Behavioral parity is tested against phpredis. See the
[Redis test workflow](tests/README.md#redis-scenarios) for fixtures and optional
serialization and compression features.

Embedded hosts can select builtin modules and register Rust extensions through
`php_engine::extension`. Native libraries use the versioned C API in
[`include/php-rs/extension.h`](include/php-rs/extension.h) and load at startup with
`-d extension=/path/to/module.so` or repeated `extension=` INI entries.

See the [architecture and lifecycle contracts](docs/extension-architecture.md),
the [Rust host example](crates/php-engine/examples/extension.rs), and the
[C extension build instructions](examples/native/README.md). Zend extension
binaries require adaptation to the php-rs API.

## Testing

Build the [pinned reference CLI](docs/php-8.5.14-upgrade.md), then run
the local differential cases and upstream PHPTs:

```bash
git submodule update --init
cargo test --locked
tests/run.sh
python3 -I scripts/phpt.py -v /path/to/php-src/tests/lang
```

Exact output differences help diagnose behavior differences. See
[the development workflow](AGENTS.md) for test verdicts and known limits.

## License

The project's original code is [MIT-licensed](LICENSE). See
[third-party notices](THIRD-PARTY.md) for bundled source and data.
