# Native Composer

The command lives in php-rs and reads the project's Composer manifest and lock
file directly. The official Composer 2.11.2 PHAR is the comparison reference.

The installer stages ZIP distributions from a lock file on Unix. It uses
libcurl for transfers, checks locked
SHA-1 digests when present, and uses the system `unzip` utility. The installer
publishes the staged vendor tree after all selected packages have been
extracted. It writes `vendor/composer/installed.json`, `installed.php`, and
the Composer 2.11.2 `InstalledVersions.php` runtime class. Rust generates the
inventory and the version table. Projects can use the PHP runtime class to
query that table.

When the installed inventory uses the standard vendor layout, a changed lock
can update the vendor directory in place. Rust stages changes independently
and atomically exchanges the directories on filesystems that support it.
Packages with the same archive are retained. Source checkout updates and
custom installer paths require further work.

```sh
cargo build --release -p php-cli --bin php-rs
php-rs composer install --working-dir /path/to/project --no-plugins
```

This stage supports ordinary dist ZIP packages and `--no-dev`. Rust generates
Unix PHP and shell binary proxies under `vendor/bin` or a configured bin
directory inside the vendor directory. The autoloader handles PSR-0, PSR-4,
explicit classmaps, and file includes, with development rules when enabled.
The generated autoloader checks the PHP version and 64-bit runtime requirements.
Setting `config.platform-check` to `true` also checks required extensions,
and setting it to `false` suppresses the generated check. Extension provider
matching uses the same version constraints as locked dependency validation.
The installer warns when the lock fingerprint is stale and detects missing
direct production and development requirements before downloading. It also
checks supported version constraints against locked packages, aliases, and
virtual providers. The fixed lock graph is checked for missing or incompatible
transitive dependencies, conflicts, and overlapping replacements. Full
constraint coverage and Composer's solver diagnostics remain in progress.
Before downloading, Rust checks required PHP packages, extensions, and Composer
API versions against the bundled php-rs platform and the lock's
`platform-overrides`. It honors `--ignore-platform-reqs` and repeated
`--ignore-platform-req` patterns, including `php+` for ignoring the upper bound.
Linked library detection and platform conflict checks are still pending.
Root pre/post-install and pre/post-autoload shell scripts run in the project
directory. Script aliases, argument placeholders, `@php`, `@composer` and
`@putenv` are supported. `@php` uses php-rs, and `@putenv` affects subsequent
child script processes. Use `--no-scripts` to skip the hooks. Static PHP
`Class::method` callbacks use the root and installed packages' autoload rules
and share a PHP request within one command. The callback event exposes
arguments, development mode, propagation control, and basic console IO.
`getComposer()` provides read-only project package metadata, effective
configuration, and lock data. Authorized Composer plugins can activate,
deactivate, uninstall, and subscribe to script events. Listeners use Composer
priority order and share the script event with root handlers. Plugins can
observe package install, update, and uninstall events. Package callbacks receive
the operation and a repository view for that phase of the transaction.
Root package-event scripts share the event and run after priority-zero listeners.
Custom installers, download and installation path hooks, mutable Composer
services, Symfony command
classes, Windows binary proxies,
non-ZIP distributions and source checkouts
remain to be implemented. The installer downloads and extracts packages in
parallel with up to 32 workers by default. Set `COMPOSER_MAX_PARALLEL_HTTP`
to choose a limit from 1 to 50.

The installer reuses ZIP archives in Composer's dist cache. It resolves
`COMPOSER_CACHE_FILES_DIR` and `COMPOSER_CACHE_DIR` and honors read-only cache
settings and `--no-cache`. A cached archive with a lock checksum is checked
before extraction. New archives are published atomically after extraction.
`install --download-only` populates the ZIP cache after download and checksum
validation, without creating or changing vendor. Linux uses file reflinks for
cache snapshots when the filesystem supports them.
Locked ZIP distributions can list preferred and fallback mirrors. The
downloader expands URL templates and uses the selected URL before redirects
as the cache key. Set `COMPOSER_DISABLE_NETWORK=1` to exercise offline
reinstallation from the first URL's cache.

On macOS filesystems that support copy-on-write directory clones, Rust also
stores extracted ZIP trees next to the dist cache. The cache key covers the
archive bytes, unzip executable, creation permissions, and locale settings.
Restored trees are independent snapshots, and expired entries are replaced
when reused.

`php-rs composer clear-cache` clears the configured Composer cache and the
extracted tree cache. `clear-cache --gc` removes expired entries and enforces
`cache-files-maxsize` on the archive cache by removing the least recently
accessed files first. Both commands respect read-only caches. Automatic
garbage collection during installation remains pending.

Compare cold and offline warm installs and verify bidirectional cache handoff
with the official PHAR. The benchmark compares vendor trees and checks that
the two input files remain byte-identical.

```sh
python3 tests/bench/composer_locked.py /path/to/project /path/to/composer-2.11.2.phar --no-dev
```

Pass `--with-autoloader` to include autoload generation in the timings. This
mode runs each generated autoloader and compares its maps and platform check.
Each implementation has its own bootstrap files.
Pass `--require-extracted-cache` to verify tree restoration on a compatible
macOS filesystem.
