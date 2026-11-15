# Built-in Composer command

`php-rs composer install` runs the pinned Composer 2.11.2 release on a PHP
CLI with Phar. It selects `php` from PATH by default. Set
`PHP_RS_COMPOSER_PHP` to choose a different PHP executable. On first use the
command downloads the official PHAR into the php-rs runtime cache and
checks its SHA-256 against the published release digest. The bridge uses
PHP 7.2-compatible syntax. Its macOS ZIP worker requires PHP 7.4 or later
for array-form `proc_open` commands. For an offline
bootstrap, set `PHP_RS_COMPOSER_PHAR` to the official local PHAR.

The Linux CLI build uses the system ICU headers and libraries. It needs
Oracle's MySQL client headers and library, and libsodium with AEGIS support.
Set `MYSQL_INCLUDE_DIR`, `MYSQL_LIB_DIR` or `SODIUM_LIB_DIR` for dependencies
outside the system paths. When running with shared libraries outside the
loader's default paths, make those libraries available through the loader
configuration or `LD_LIBRARY_PATH`.

Composer still performs platform and lock validation, package selection,
archive downloads, installer operations and autoload generation. The bridge
tunes Composer's existing connection pool for downloads and for repository
metadata requests during resolution, including `update --no-install`.
Direct cURL connections
default to 32 in-flight HTTP jobs and allow up to 24 connections per host.
Other transports default to 20 jobs. Proxy connections retain Composer's
host limit, and an explicit `COMPOSER_MAX_PARALLEL_HTTP` retains Composer's
handling of both limits.
The macOS ZIP helper caches successfully extracted trees beside the dist
cache and restores them with copy-on-write clones. The extracted directory
uses the archive cache directory name with a `.php-rs-extracted-v2` suffix,
so Composer’s archive size limit only counts files inside the archive cache.
On the first writable extraction, php-rs moves a legacy nested cache if
the new location is absent. `composer clear-cache` removes any remaining
nested entries. The key includes the
archive's SHA-256, the install umask, and the extractor configuration. On a cache miss or failed restore,
Composer extracts the ZIP using its normal extractor selection and error
handling before the helper attempts to cache the result. The helper
caches successful external `unzip` extractions. Composer repeats its
normal diagnostics and fallback on later installs when `unzip` fails.
Previously cached extracted trees are rebuilt on demand and expire under
the usual TTL. The ZIP cache keeps Composer's download events and custom
downloaders in place. If an
extractor executable cannot be fingerprinted or the extracted-cache root
is a symbolic link, Composer uses its normal extraction path. The native
ZIP cache also defers to Composer when PHP has an `open_basedir` restriction.
The extracted
cache can compute SHA-256 for archives of 4 MiB or more in the native worker,
with PHP hashing available for restricted or unsupported paths. Until the
extracted cache directory exists, the worker can hash up to four archives
while Composer extracts them. The extracted
cache honors `--no-cache` and read-only cache settings, and can be removed
with `composer clear-cache`. The first ZIP extraction in a writable install
and `composer clear-cache --gc` prune extracted trees older than Composer’s
`cache-files-ttl`, measured
from when each tree was cached. Installers sharing a cache can reuse a scan's
expiry deadline for up to one minute. Install-time pruning runs alongside
restoration, and each restored tree has its own expiry check.
Extracted trees have no automatic size limit. Linux uses the same
empty-directory checks and cleanup for standard ZIP downloads during locked
installs with an archive cache. Composer performs extraction and manages
the archive cache on Linux.

Set `PHP_RS_COMPOSER_UPSTREAM=1` to run the official entry point without the
optimizations, using the same pinned PHAR. Standalone help and version flags
and commands such as `list`, `show` and `validate` use that entry point when
they appear before global options.

To exercise the php-rs VM itself, set `PHP_RS_COMPOSER_PHP` to the absolute
path of the php-rs executable. The default remains the system PHP CLI while
VM compatibility and performance are evaluated.

To try native classmap source cleaning on the VM, set
`PHP_RS_COMPOSER_NATIVE_CLASSMAP=1` as well. This experimental option
uses the native cleaner for both raw and whitespace-stripped PHP source
with multiple declaration matches. For a single match, it can clean the
prefix and resume in Composer
at the first possible declaration. Composer then applies its original
matching and early-return logic. The scanner skips heredoc markers in
strings, comments and inline HTML, and resumes in Composer at a possible
heredoc opener in PHP code. The VM verifies the exact cleaner source before
compiling the native branch into the original PHAR method.

Set `PHP_RS_COMPOSER_NATIVE_SCHEMA=1` to try experimental native manifest
validation on the VM. It applies to the pinned Composer PHAR's LAX schema
and verifies both the PHP source and schema content. The native check
currently handles ASCII strings without control characters and integers in
PHP's signed range. The top-level `description` and `keywords` also accept
Unicode because the pinned schema only checks their types. Composer's
validator handles rejected or unsupported inputs, reduced PCRE limits, and
disabled PHP functions. The same option also accelerates ordinary lowercase
names and the validation of simple package metadata in the pinned package
loader. Composer validates versions and dependency
links through its usual path. The option also expands minified repository
metadata in Rust, recognizes plain numeric versions as stable, and
shortens branch-alias checks for published versions. The repository loader
can check the stability of numeric versions directly, including explicit
stability flags. Run
`python3 tests/bench/composer_schema.py /path/to/composer.phar` to check
native acceptance against Composer across generated schema boundary cases.

Set `PHP_RS_COMPOSER_PACKAGE_INDEX=1` to try indexing inline package
repositories by name on the VM. The index is limited to the pinned Composer
implementation with ordinary package objects and aliases whose base
packages have the same name. Adds and removals invalidate the index.
Composer selects eligible versions and fills in aliases in repository order.

## Reproduce the differential benchmark

Use a real project with both Composer files and public dist packages. The
benchmark copies both files as-is, runs official and php-rs installs on the
same PHP with scripts and plugins disabled, and compares vendor file contents, file and directory modes, empty
directories, and symlink targets. It also checks
that the autoloader runs, both inputs remain byte-identical, and the
unchanged install produces the same combined stdout and stderr.

```sh
cargo build --release
python3 tests/bench/composer_install.py /path/to/project /path/to/composer.phar
```

Pass `--include-vm` to add an install through the same php-rs subcommand
using the php-rs VM. Add `--native-classmap` to enable the experimental
cleaner in the VM runs. All three paths use the same pinned PHAR and lock
file.
Add `--native-schema` to compare VM installs with and without experimental
native manifest validation in the same rounds.
Pass `--include-upstream` to add the official entry point through the php-rs
launcher. Compare this row with the direct official invocation to measure
the launcher's overhead under the same install conditions.
Pass `--baseline-php-rs /path/to/previous/php-rs` to compare a previous
build in the same rounds, including its VM when using `--include-vm`.

Each cold run starts with an empty project-specific package cache. Each
warm run removes vendor and reinstalls in offline mode from the preceding
cold run's cache. The unchanged run repeats that offline install with vendor
left in place. Use `--unchanged-only` with a fixture that already has
a complete `vendor` tree to run just that scenario from isolated copies. Pass `--warm-projects 4` to time four independent projects
reinstalling concurrently from the same warmed cache. Runtime setup, vendor comparisons and autoload probes
are outside the timed interval.
Pass `--optimize-autoloader` to include classmap generation in each timed
install. The vendor comparison checks the generated autoload files too.


Pass `--seed-cache /path/to/composer-cache` to benchmark offline using a
copy of a cache that already contains the locked archives. The first run
starts with those archives and an empty extracted-tree cache. This isolates
download variability from archive extraction and vendor generation.
Use `--php-rs-parallel-processes 6` to vary the extraction subprocess
limit for the current php-rs build while keeping the official and baseline
comparison settings fixed.

Pass `--gc-before-warm` to run official Composer garbage collection before
the timed warm reinstall, with a quota sized to the archive files. The
benchmark checks that those archives remain available for offline installation.
Add `--separate-dist-cache` to exercise an explicit
`COMPOSER_CACHE_FILES_DIR` with a trailing slash and a location outside the
main Composer cache.

Pass `--with-plugins` to copy the fixture project and enable plugins allowed
by its Composer configuration. Use this option with a trusted fixture.
Root scripts stay disabled, so timings measure dependency installation and
plugin hooks without building or starting the project.

Run `python3 tests/bench/composer_plugin_parity.py /path/to/composer.phar`
to compare plugin execution and failed ZIP recovery with the official CLI.
Scripts see the canonical PHAR path in `COMPOSER_BINARY`. Nested `@composer`
scripts run that PHAR with the selected PHP executable.

To measure download concurrency without public-network variability, run
`python3 tests/bench/composer_downloads.py /path/to/composer.phar`.
The benchmark serves 32 archives from two local HTTP origins, counts
in-flight requests and compares the installed vendor trees. Pass `--origins 1`
to measure the per-host limit. Pass `--packages 64` to measure multiple
waves of downloads at the higher concurrency limit. Pass `--retry-once` to
verify each archive can recover from one HTTP 503 response. Pass
`--retry-after` to verify the delay requested by HTTP 429 responses.
Combine either retry option with `--retry-first-origin` to leave the second
origin healthy and verify that only the affected downloads are retried.
Pass `--slow-origin-delay 0.75` to add latency to one origin and measure
when each origin finishes serving its packages.
Pass `--include-vm` to check the php-rs VM with default and explicit HTTP
parallelism limits.

To measure offline lock generation and transitive partial updates, run
`python3 tests/bench/composer_resolve.py /path/to/composer.phar`. The fixture
offers eight versions of each package and checks the selected versions and
lock bytes. Add `--include-vm` to check the php-rs VM, with
`--native-schema` to exercise native manifest validation. Use
`--package-index` to enable indexed candidate loading and `--branch-aliases`
to add branch aliases to the fixture. Add `--include-direct-vm` to measure the official PHAR
on the VM directly and compare it with the bridge. Use `--packages 2 --runs 1` for a quick check of transitive version selection.
Pass `--refresh-lock /path/to/project` to benchmark `update --lock` with
that project's existing Composer files. The benchmark primes an isolated
repository cache with official Composer and copies it before each offline
run. It compares the refreshed lock bytes and verifies that production
and development package versions are preserved.

Run `python3 tests/bench/composer_metadata.py /path/to/composer.phar` to
measure metadata request concurrency during `update --no-install`. A local
HTTP repository delays each package response. The benchmark compares lock
bytes and command output. Use `--parallel-http 4` to check an explicit limit
and `--include-vm` to include the php-rs VM.

Pass `--with-scripts` to include the project's configured plugins and root
scripts. Each result is compared with the official vendor snapshot from
the same install mode, since root scripts may make mode-specific changes.
`COMPOSER_DISABLE_NETWORK` controls Composer's downloader. Child scripts can
still access the network, so script-inclusive results can reflect network
time even when the dependency archives are already cached.
