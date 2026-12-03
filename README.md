# php-rs

A PHP 8.5 interpreter written in Rust.

## Status

A work in progress

## Build

```bash
cargo build --release        # produces target/release/php-rs
cargo test
```

Requires a stable Rust toolchain (edition 2024).

## Use

```bash
php-rs script.php            # run a file; extra args become $argv
php-rs -r 'echo "hi\n";'     # run code without tags
php-rs -l script.php         # lint
php-rs --run script.php      # explicit run form
php-rs --ast script.php      # dump the AST
php-rs --tokens script.php   # token dump
```

## Architecture

The pipeline follows PHP's own: lexer → parser → AST → compiler → bytecode →
VM, with each stage in its own crate.

| crate | role |
|---|---|
| `php-lexer` | byte-accurate tokenizer, modelled on the PHP language scanner |
| `php-parser` | LR parser driven by PHP's own grammar |
| `php-ast` | AST node types |
| `php-engine` | compiler, VM, and builtin functions/classes/extensions |
| `php-cli` | the `php-rs` binary and SAPI modes |

See [CLAUDE.md](CLAUDE.md) for the deeper design notes.

## Extensions

Build the optional builtin YAML extension with
`cargo build --release -p php-cli --features ext-yaml`. It implements the
[PECL YAML 2.3 API](https://www.php.net/manual/en/book.yaml.php) and uses the
Rust crate [libyaml-rs](https://github.com/yaml/libyaml-rs).

Embedded hosts can select builtin modules and register Rust extensions through
`php_engine::extension`. Native libraries use the versioned C API in
[`include/php-rs/extension.h`](include/php-rs/extension.h) and load at startup with
`-d extension=/path/to/module.so` or repeated `extension=` INI entries.

See the [architecture and lifecycle contracts](docs/extension-architecture.md),
the [Rust host example](crates/php-engine/examples/extension.rs), and the
[C extension build instructions](examples/native/README.md). Zend extension
binaries require adaptation to the php-rs API.

## Testing

Parity is measured against a reference PHP 8.5 build:

```bash
target/release/php-rs path/to/php-src/run-tests.php path/to/php-src/tests
```

## License

MIT
