# Native Composer

The implementation lives in `crates/php-cli/src/composer` on
`codex/builtin-composer`. It reads existing Composer manifests and lock files.
The comparison reference is official Composer **2.11.2** running on PHP.
The project goal is Composer compatibility and end-to-end performance in Rust.
Framework and package behavior should come from Composer metadata and extension
points.

## Implemented

- **Dependency operations.** Native locked and lockless installs, updates,
  require, remove, reinstall, lock refresh, and create-project. The resolver
  handles platform requirements, aliases, virtual providers, path and Composer
  repositories, and policy filters on the covered paths. `COMPOSER` selects
  the manifest and its paired lock file.
- **Install and cache.** ZIP distributions, supported locked Git sources, and
  path repositories land in a staged vendor tree. Native install retains
  unchanged packages and publishes the staged tree atomically on supported
  filesystems. Downloads and extraction run concurrently. ZIP cache entries
  can be reused across implementations. Native install supports mirrors,
  checksum verification, offline and read-only caches, and download-only mode.
  macOS directory clones and Linux reflinks accelerate supported cache paths.
- **Layout and autoload.** Composer installed inventories and autoload
  metadata, PSR-0, PSR-4, classmaps, file includes, optimized and authoritative
  maps, APCu options, platform checks, and PHP and shell bin proxies. Legacy
  dependency `target-dir` installs package contents under the declared
  directory and resolves PSR-0 from the package base. Nested targets work
  with ZIPs, cache restore, local Git checkouts, path links, bin proxies,
  reinstall, updates, and removal in the differential fixture. Parent traversal
  components in the target directory are rejected. PSR-4 with `target-dir`
  reports the Composer incompatibility.
- **Scripts and plugins.** Root shell scripts, named scripts, aliases,
  `@php`, `@composer`, `@putenv`, and PHP static callbacks run through the
  native CLI. PHP callbacks share a request and can read project metadata,
  effective config, and lock data from `getComposer()`. Authorized plugins
  support activation, deactivation, and uninstall. Plugin subscribers and
  root scripts share script and package events, including priority order,
  propagation, and originating events. Package callback failures can roll
  back the vendor publication. `--no-scripts` suppresses root scripts while
  plugin listeners still receive applicable events.
- **Supporting commands.** Native commands include `init`, `show`, `search`,
  `outdated`, `depends`, `prohibits`, `check-platform-reqs`, `validate`,
  `diagnose`, `audit`, `config`, `repository`, `policy`, `status`, `bump`,
  `fund`, `licenses`, `suggests`, `exec`, `archive`, and `clear-cache`.
  `global` runs commands in the Composer home. `archive` can create ZIP and
  TAR files. `clear-cache --gc` enforces expiry and ZIP cache size limits.

Set `COMPOSER_MAX_PARALLEL_HTTP` to choose a download concurrency limit from
1 to 50. The default is 32. The installer honors `COMPOSER_CACHE_DIR`,
`COMPOSER_CACHE_FILES_DIR`, and `COMPOSER_DISABLE_NETWORK`.

## Remaining work

1. **Download extension points.** Implement `pre-file-download` and
   `post-file-download` for package and repository transfers. The PHP
   dispatcher runs on the command thread and Rust transfers run in workers.
   Apply URL and cache-key changes before cache lookup, and verify mirror,
   authentication, offline, and transport-policy behavior after a rewrite.
   Plugins declaring `plugin-modifies-downloads` currently report unsupported.
2. **Custom installers.** Implement the installer registration, installation
   manager, and path hooks, including installer-managed paths outside vendor.
   The current `Package::install_path` and `Package::base_path()` provide the
   starting point for the install path and autoload mapping. Legacy
   `composer-installer` plugins and `plugin-modifies-install-path` currently
   report unsupported.
3. **Plugin and event parity.** Extend the mutable Composer PHP APIs,
   repository and package objects, full constraint APIs, IO, and plugin
   capabilities. Package callbacks currently observe a logical repository
   view while Rust publishes the physical vendor tree atomically. The timing
   of filesystem changes within the batch differs from official Composer.
   Aliases in the operation list need separate verification. Package hooks
   run while the vendor transaction holds its lock. Recursive mutations
   targeting that same vendor need a design and regression coverage.
4. **Distribution and platform coverage.** Add extraction for non-ZIP
   distributions, finish Windows install and proxy parity, and verify the
   remaining constraint and solver diagnostics. Automatic cache GC on the
   normal install path is pending. Lock updates currently serialize valid
   Composer JSON with different indentation and key order.
5. **CLI and diagnostics.** Implement remaining command discovery and
   abbreviation behavior, completion, Symfony command classes, and
   interactive plugin authorization. Native `diagnose` still has coverage
   gaps for PHAR checks and GitHub OAuth. The `phpunit` bin proxy difference
   in the 155-package fixture is a known byte-level discrepancy.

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
