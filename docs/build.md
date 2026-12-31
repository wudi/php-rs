# Build php-rs from source

Run the build commands from the repository root with a stable Rust toolchain.
For prebuilt binaries and the Linux container, see [Use a release](releases.md).
For WebAssembly, see [Run php-rs on WASI](wasi.md).
See [Native libraries](native-dependencies.md) for the dependency inventory
and commands to inspect direct links and runtime loading.

## macOS on Apple Silicon

Install the Xcode Command Line Tools and the native dependencies with Homebrew,
then build the default interpreter.

```sh
brew install pkgconf curl freetds gd icu4c@79 libpq libsodium \
  mysql-client net-snmp openldap openssl@4 pcre2 sqlite tidy-html5 unixodbc
cargo build --release --locked -p php-cli
```

Install `mongo-c-driver` with Homebrew when running a native release or
building with `ext-mongodb`. Likewise install `imagemagick` for `ext-imagick`
and `enchant` for `ext-enchant`.

## Linux release build

Use Docker to build against the Ubuntu 26.04 libraries used by the native Linux
release archives. This configuration enables all php-cli Cargo features,
including the MySQL and SQLite PDO drivers, MySQLi, Mbstring, and
[built-in Composer](composer.md).

```sh
docker build -t php-rs-release docker/linux-release
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/src" -w /src \
  php-rs-release cargo build --release --locked -p php-cli --all-features
```

Run the resulting binaries on Ubuntu 26.04 with the
[runtime packages](../docker/linux-release/runtime-packages.txt) installed.
CI builds the full release for Linux amd64 and arm64.

## Minimal build on Debian 12

Install the dependencies as root, then build from a shell with stable Rust.

```sh
apt-get update
apt-get install -y --no-install-recommends build-essential pkg-config \
  libcurl4-openssl-dev libpcre2-dev libssl-dev zlib1g-dev
```

The FFI extension uses a Rust calling convention implementation on amd64
and arm64. Install `libffi-dev` as well on other Debian architectures.

```sh
cargo build --release --locked -p php-cli --no-default-features
./target/release/php-rs -n -r \
  'echo json_encode(["linux" => PHP_OS_FAMILY === "Linux", "sum" => array_sum([1, 2, 3])]), PHP_EOL;'
./target/release/php-fpm -v
```

The CLI prints `{"linux":true,"sum":6}`. This configuration was verified on Debian
12 arm64 with Rust 1.100.1. It links against Debian system libraries and
disables the default optional extensions. For the development container
used for default-feature tests, see [Linux testing](linux-testing.md).

## Run the binaries

The build produces `target/release/php-rs` and `target/release/php-fpm`.
Add the output directory to your shell's path to run them by name.

```sh
export PATH="$PWD/target/release:$PATH"
php-rs -v
php-rs script.php hello
php-rs -r 'echo "hi", PHP_EOL;'
php-rs -l script.php
php-rs --run script.php
php-rs --ast script.php
php-rs --tokens script.php
php-fpm -v
```

With `php-rs script.php hello`, the script receives `hello` as `$argv[1]`.
Use `-r` for inline code without PHP tags, `-l` to check syntax, or `--run`
to select file execution explicitly. `--ast` and `--tokens` print parser and
lexer output. See [serving projects](serve.md) for the HTTP server commands.

Version output includes the Rust compiler, UTC build time, and short Git commit
ID when the checkout is available. Set `SOURCE_DATE_EPOCH` during the build to
fix the reported build time.

## Optional extensions

To enable [PECL YAML 2.3](https://www.php.net/manual/en/book.yaml.php) support
using [libyaml-rs](https://github.com/yaml/libyaml-rs), build with `ext-yaml`.

```sh
cargo build --release --locked -p php-cli --features ext-yaml
./target/release/php-rs -n -r 'var_export(yaml_parse("answer: 42"));'
```

Build with `ext-pcov` to collect line coverage with PHPUnit. From your PHP
project directory, invoke its installed PHPUnit with the php-rs binary.

```sh
cargo build --release --locked -p php-cli --features ext-pcov
/path/to/php-rs/target/release/php-rs -d pcov.directory=. vendor/bin/phpunit --coverage-text
```

`pcov.directory` defaults to the first available entry among `src`, `lib`,
`app`, and the working directory. Set `pcov.exclude` to a PCRE pattern to
exclude matching source paths.

Build with `ext-xdebug` for PHPUnit's Xdebug line coverage driver. Enable it
with `XDEBUG_MODE=coverage` so child processes inherit the mode.

```sh
cargo build --release --locked -p php-cli --features ext-xdebug
XDEBUG_MODE=coverage /path/to/php-rs/target/release/php-rs vendor/bin/phpunit --coverage-text
```

This build feature implements Xdebug's line coverage API, path filters, and
header observation. Branch coverage, path coverage, dead-code analysis, and
step debugging require the Xdebug extension in upstream PHP.

On Unix, build with `ext-ev` for the
[PECL Ev API](https://www.php.net/manual/en/book.ev.php) backed by the bundled
libev. The [Ev test workflow](../tests/README.md#ev-scenarios) covers differential tests.

```sh
cargo build --release --locked -p php-cli --features ext-ev
./target/release/php-rs -n -r 'var_dump(class_exists("EvLoop"));'
```

Pass a comma-separated feature list to enable multiple modules in one build.
See [Redis](redis.md), [Memcached](memcached.md), [IMAP](imap.md), and
[SQL Server](sqlsrv.md) for their build flags and connection examples.

MongoDB support uses the system libmongoc and libbson. On apt-based Linux
distributions, install `libmongoc-dev`. To enable the extension in a source
build, pass `ext-mongodb`.

```sh
cargo build --release --locked -p php-cli --features ext-mongodb
./target/release/php-rs -n --ri mongodb
```

Embedded hosts can select built-in modules and register Rust extensions through
`php_engine::extension`. The [extension architecture guide](extension-architecture.md)
covers module lifecycle and C ABI loading. It also links to the Rust and C examples.

`ext-apcu`, `ext-ds`, `ext-uuid`, `ext-imagick`, `ext-enchant`, `ext-amqp`,
`ext-decimal`, `ext-maxminddb` and the compression features `ext-zstd`,
`ext-lz4`, `ext-lzf`, `ext-brotli` and `ext-snappy` are enabled the same way.
See [APCu](apcu.md), [data structures](ds.md), [UUID](uuid.md),
[Imagick](imagick.md), [Enchant](enchant.md), [AMQP](amqp.md),
[Decimal](decimal.md), [MaxMind DB](maxminddb.md) and
[compression](compression.md).

## PHP language server

Initialize the bundled stubs before building the language server.

```sh
git submodule update --init
cargo build --release --locked -p php-analyzer
```

Follow the [language server guide](php-analyzer.md) to configure your editor.
