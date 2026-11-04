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

## Testing

Parity is measured against a reference PHP 8.5 build:

```bash
REF_PHP=/opt/homebrew/bin/php tests/run.sh
python3 -I scripts/phpt.py -j 16 path/to/php-src/tests
```

`tests/run.sh` discovers `tests/cases/**/*.php` and compares merged output.
`scripts/phpt.py` runs php-src `.phpt` files, honoring their sections and
distinguishing real failures from tests whose own expectations are stale.

## License

MIT
