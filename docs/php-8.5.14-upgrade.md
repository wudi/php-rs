# PHP compatibility reference

php-rs targets PHP 8.5.14-dev, php-src commit `50207d1f5ad`. The differential
runners invoke both interpreters with `-n` and compare merged output and exit
status. Use differences to investigate PHP behavior and account for php-rs
product identity and build metadata when interpreting the results.

## Build the reference

On Apple Silicon macOS, install the Homebrew PHP development dependencies,
`autoconf`, Bison 3 or newer, and `re2c`. From the php-rs checkout, run:

```sh
python3 scripts/build_reference_php.py /path/to/php-src -j 4
```

The script creates a detached worktree at
`target/php-reference-8.5.14-dev`, uses `php-config --configure-options` for
extension and library selection, and builds the CLI without installing it.
Pass `--php-config` to select a different Homebrew PHP configuration. Build
logs and the selected flags live in the worktree.

`tests/run.sh` and `scripts/phpt.py` use the resulting
`target/php-reference-8.5.14-dev/sapi/cli/php` by default. Set `REF_PHP` to point
them to an alternate CLI. The PHPT runner also accepts `PHP_RS` when using a
different php-rs binary. See [Linux testing](linux-testing.md) for the test
container and its matching reference.

## Tests that compare build metadata

The default build reports php-rs metadata and conventional `/usr/local`
install paths. Set `extension_dir` explicitly if modules are installed
elsewhere. To investigate reference-specific `phpinfo()` build fields or
install paths, generate a local table and pass its absolute path to Cargo.

```sh
ref="$PWD/target/php-reference-8.5.14-dev/sapi/cli/php"
identity="$PWD/target/reference-build-identity.rs"
"$ref" -n scripts/gen_build_identity.php "$ref" "$identity"
PHPRS_BUILD_IDENTITY="$identity" cargo build --release --locked
```

The generated table contains the reference's build system and configuration
paths. Keep it under `target/` and use a default build for distribution.
Version banners always report the php-rs build identity.
