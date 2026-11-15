# Native Composer

The command lives in php-rs and reads the project's Composer manifest and lock
file directly. The official Composer 2.11.2 PHAR is the comparison reference.

The initial installer can stage ZIP distributions from a lock file into a
fresh vendor directory on Unix. It uses libcurl for transfers, checks locked
SHA-1 digests when present, and uses the system `unzip` utility. The installer
publishes the staged vendor tree after all selected packages have been
extracted and the installed package inventory has been written.

```sh
cargo build --release -p php-cli --bin php-rs
php-rs composer install --working-dir /path/to/project \
  --no-plugins --no-scripts --no-autoloader
```

This stage supports ordinary dist ZIP packages and `--no-dev`. Autoload
generation, binary proxies, platform and lock freshness validation, plugins,
scripts, non-ZIP distributions, source checkouts and incremental changes
remain to be implemented. Downloads currently run sequentially and need a
network connection unless the lock refers to local archives. Run
`php-rs composer install --help` for the current interface.
