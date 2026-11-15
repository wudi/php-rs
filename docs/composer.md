# Native Composer

The command lives in php-rs and reads the project's Composer manifest and lock
file directly. The official Composer 2.11.2 PHAR is the comparison reference.

The initial installer can stage ZIP distributions from a lock file into a
fresh vendor directory on Unix. It uses libcurl for transfers, checks locked
SHA-1 digests when present, and uses the system `unzip` utility. The installer
publishes the staged vendor tree after all selected packages have been
extracted. It writes `vendor/composer/installed.json`, `installed.php`, and
the Composer 2.11.2 `InstalledVersions.php` runtime class. Rust generates the
inventory and the version table. Projects can use the PHP runtime class to
query that table.

```sh
cargo build --release -p php-cli --bin php-rs
php-rs composer install --working-dir /path/to/project \
  --no-plugins --no-scripts --no-autoloader
```

This stage supports ordinary dist ZIP packages and `--no-dev`. Rust generates
Unix PHP and shell binary proxies under `vendor/bin` or a configured bin
directory inside the vendor directory. Autoload generation, Windows binary
proxies, platform and lock freshness validation, plugins,
scripts, non-ZIP distributions, source checkouts and incremental changes
remain to be implemented. The installer downloads and extracts packages in
parallel with up to 32 workers by default. Set `COMPOSER_MAX_PARALLEL_HTTP`
to choose a limit from 1 to 50. The installer needs network access for
remote archives while persistent caching is under development. Run
`php-rs composer install --help` for the current interface.
