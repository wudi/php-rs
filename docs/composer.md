# Native Composer

The implementation lives in `crates/php-cli/src/composer`. It reads existing
Composer manifests and lock files. The comparison reference is official Composer
**2.11.2** running on PHP. The project goal is Composer compatibility and
end-to-end performance in Rust, with framework and package behavior driven by
Composer metadata and extension points.

## Implemented

- **Dependency operations.** Native locked and lockless installs, updates,
  require, remove, reinstall, lock refresh, and create-project. The resolver
  handles platform requirements, inline branch aliases (`dev-main as 1.0.0`),
  `extra.branch-alias`, `#reference` pins, virtual providers and replacements,
  path and Composer repositories (including Asset Packagist's SHA-256 provider
  indexes), security advisories, cooldown and filter policies, and structured
  `Problem 1` solver diagnostics. `composer.lock`
  updates emit canonical Composer 4-space JSON matching Composer 2.11.2 key
  ordering. `COMPOSER` selects the manifest and its paired lock file.
- **Install, distributions, and cache.** Native extraction supports `zip`,
  `tar` (plain, `.tar.gz`, `.tar.bz2`, `.tar.xz`), `xz`, `gzip`, `phar`
  (via built-in `php-engine` `Phar`), `file`, and `rar` distributions, locked
  Git sources, and path repositories. ZIP creation and installation work
  without PHP's zip extension or a system `unzip` command. The installer reads
  stored, deflate, Deflate64 and bzip2 entries and checks symlink targets
  against the package directory after removing a single wrapper directory.
  For `xz` and XZ-compressed `tar` distributions, the Rust reader handles
  concatenated streams and checks the trailer without launching `tar` or
  `xz`. Each XZ decoder has a 128 MiB memory limit. RAR still uses `unrar`.
  Native install retains unchanged packages
  and publishes the staged vendor tree atomically on supported filesystems
  (with cross-platform swap fallback for Windows). Downloads and extraction run
  concurrently, cache entries are reusable across implementations, and normal
  installs perform probabilistic automatic cache garbage collection alongside
  explicit `clear-cache --gc`. Native install supports mirrors, checksum
  verification, offline and read-only caches, download-only mode, and macOS
  clones / Linux reflinks.
- **Download extension points.** `pre-file-download` and `post-file-download`
  run for both package archive and repository metadata transfers, bridging
  concurrent Rust workers to the command-thread PHP VM. URL rewrites, custom
  cache keys, and transport options (`PreFileDownloadEvent::setTransportOptions`
  and package `setTransportOptions`) apply before cache lookup, with mirror
  fallback, authentication, offline, and `secure-http` transport-policy checks
  enforced on the rewritten URL. Plugins declaring `plugin-modifies-downloads`
  install and activate in an early wave before remaining downloads.
- **Custom installers.** Full `InstallationManager`, `InstallerInterface`,
  `BinaryPresenceInterface`, `LibraryInstaller`, `MetapackageInstaller`,
  `NoopInstaller`, and `PluginInstaller` support, including legacy
  `composer-installer` packages, `plugin-modifies-install-path` early
  activation, custom `install`/`update`/`uninstall` lifecycle hooks, and
  installer-managed paths outside `vendor/` (integrated with `installed.json`,
  PSR-4/PSR-0/classmap autoloading, bin proxies, updates, and clean removal).
- **Layout, autoload, and binaries.** Composer installed inventories and
  autoload metadata, PSR-0, PSR-4, classmaps, file includes, optimized and
  authoritative maps, APCu options, platform checks, and PHP, shell, and
  Windows batch bin proxies (including byte-identical PHPUnit isolation proxy
  generation and `bin-compat: auto` Windows/WSL parity). Legacy dependency
  `target-dir` installs package contents under the declared directory and
  resolves PSR-0 from the package base.
- **Scripts, plugins, and PHP APIs.** Root shell scripts, named scripts,
  aliases, `@php`, `@composer`, `@putenv`, PHP static callbacks, and Symfony
  `Command` class scripts run through the native CLI. PHP callbacks and plugins
  access mutable Composer APIs (`Composer`, `PartialComposer`, `Config`,
  `JsonConfigSource`, `Package`/`CompletePackage`/`AliasPackage`/`RootPackage`,
  `Link`, `RepositoryManager`, `ArrayRepository`, `InstalledFilesystemRepository`,
  `Semver`/`VersionParser`/`Comparator`/`Constraint`, `HttpDownloader`/`Response`,
  `Filesystem`, `ProcessExecutor`, `Loop`, `IOInterface`/`BaseIO`/`BufferIO`),
  plugin capabilities (`Capable`, `CommandProvider`), `PluginEvents::INIT`,
  alias operations (`MarkAliasInstalledOperation` / `MarkAliasUninstalledOperation`),
  interactive plugin authorization (`allow-plugins` prompt + persistence), and
  re-entrant vendor locking so recursive `@composer` calls inside package hooks
  do not deadlock.
- **CLI commands and diagnostics.** Full command parity with Composer 2.11.2:
  `about`, `archive`, `audit`, `browse`/`home`, `bump`, `check-platform-reqs`,
  `clear-cache`, `completion`, `_complete`, `config`, `create-project`,
  `depends`/`why`, `diagnose`, `dump-autoload`, `exec`, `fund`, `global`,
  `help`, `init`, `install`, `licenses`, `list`, `outdated`, `policy`,
  `prohibits`/`why-not`, `reinstall`, `remove`, `repository`, `require`,
  `run-script`, `search`, `self-update`, `show`, `status`, `suggests`,
  `update`, and `validate`. Supports Symfony-style unambiguous command prefix
  abbreviations (including colon-namespaced plugin `CommandProvider` commands
  and project scripts), `config.use-parent-dir`, and `diagnose` checks for
  active plugins, OpenSSL version, proxy configuration, GitHub OAuth tokens,
  and native version status.

Set `COMPOSER_MAX_PARALLEL_HTTP` to choose a download concurrency limit from
1 to 50. The default is 32. The installer honors `COMPOSER_CACHE_DIR`,
`COMPOSER_CACHE_FILES_DIR`, and `COMPOSER_DISABLE_NETWORK`.

## Verify and continue

Use the release binary and a local official Composer 2.11.2 PHAR. These
commands assume a working PHP binary on `PATH`.

```sh
PHAR=/path/to/composer-2.11.2.phar
php "$PHAR" --version
cargo fmt --all --check
cargo build --release -p php-cli --bin php-rs
python3 -u tests/bench/composer_native_update.py "$PHAR"
python3 -u tests/bench/composer_optimized_autoload.py "$PHAR"
python3 -u tests/bench/composer_git_source.py "$PHAR"
python3 -u tests/bench/composer_repository.py "$PHAR"
python3 -u tests/bench/composer_full_parity.py "$PHAR"
```

The locked-install benchmark uses an existing `composer.json` and
`composer.lock`, checks that both files stay byte-identical during install,
and tests cache handoff in both directions.

```sh
python3 tests/bench/composer_locked.py /path/to/project "$PHAR" \
    --runs 7 --optimize-autoloader
```

Use `--no-dev` to benchmark the production dependency set. Use
`--require-extracted-cache` on compatible macOS filesystems to require reuse
of extracted trees. The vendor comparison omits three generated bootstrap
files and compares normalized installed JSON alongside the remaining files.
The target-directory regression also executes the generated loader and bin
proxy.

## Measured checkpoint

The local `target-dir` ZIP fixture used one official lock file and optimized
autoload generation. The cold run started with a clean project and an empty
cache. The warm run removed vendor and temporarily moved the source archive
away, so installation had to use the populated cache. Both runs kept the
lock file byte-identical and matched the benchmark vendor snapshot.

| Scenario | Official Composer 2.11.2 | Rust | Speedup |
| --- | ---: | ---: | ---: |
| Cold local ZIP | 202.20 ms | 30.33 ms | 6.67× |
| Warm offline with source ZIP absent | 197.43 ms | 26.61 ms | 7.42× |

These are medians over seven measured runs on the same host. They cover
this local fixture. Future measurements should include real project cold
downloads, offline reinstalls, retained-vendor installs, and plugin-heavy
cases with the same inputs for both implementations.
