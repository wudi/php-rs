# php-rs benchmarks

Run commands from the repository root. For interpreter comparisons, build
the [reference PHP CLI](../../docs/php-8.5.14-upgrade.md) and the release
binary. Set `REF_PHP` or `PHP_RS` to use other executables.

```sh
cargo build --release --locked -p php-cli
python3 -I tests/bench/run.py --interpreter-only -r 9
```

The microbenchmarks need no external corpus. They report median nanoseconds
per iteration after a discarded warmup. Append a script name without its
`.php` suffix, such as `func_call`, to measure one case. Both this runner and
the framework runner use `-n` and disable OPcache and PCRE JIT on each
interpreter when given `--interpreter-only`.

## Framework corpus

Set `PHPRS_CORPORA` to the directory containing the following inputs.
It defaults to `target/lsp-corpora`.

| Path under the corpus directory | Contents |
| --- | --- |
| `composer-demo/vendor/` | Composer autoloader and packages for the workloads below |
| `laravel/src/Illuminate/` | Laravel framework sources for the Collections workload |
| `wordpress/wp-includes/` | WordPress sources for the HTML and hooks workload |

One tested combination uses `doctrine/dbal` 4, `league/commonmark` 2,
`nikic/php-parser` 5, `twig/twig` 3 and Symfony 7.4 packages for
`expression-language`, `http-foundation`, `routing`, `string` and `yaml`.
The Doctrine workload uses PDO SQLite. The `symfony_events` workload also
requires `symfony/event-dispatcher` and `symfony/event-dispatcher-contracts`
(tested with 8.2.0 and 3.8.1). It checks separate totals for accepted and
rejected orders after priority-ordered callbacks and early propagation stops.
The `symfony_cache` workload uses `symfony/cache` 8.2.0 and
`symfony/cache-contracts` 3.8.1. It mixes popular products with a rotating
catalog in a 128-entry `ArrayAdapter` and checks both the total price and
loader call count. Each pass starts with an empty cache. Prices are integers,
so the adapter runs with deep cloning disabled.
The `guzzle_requests` workload uses `guzzlehttp/psr7` 3.6.0. It prepares
paginated requests in memory, checks the request targets and header values,
and verifies that the original request remains unchanged across passes.
Keep the Composer lockfile and source revisions fixed across runs.

[PGO training](../../README.md#optional-profile-guided-cli-build) uses only
the Composer directory. The full comparison also needs Laravel and WordPress.

## Compare builds

Save the baseline executable before rebuilding. Use the same machine, build
settings and inputs for both releases. To run a single workload, append its
name from [frameworks/](frameworks/) without the `.php` suffix.

```sh
python3 -I tests/bench/frameworks.py --interpreter-only -r 9 twig3_render
out=$(mktemp -d)
python3 -I tests/bench/frameworks.py --interpreter-only --warm -r 9 \
  --baseline /path/to/saved/php-rs --trials "$out/trials.json"
python3 -I tests/bench/framework_pairs.py --strict "$out/trials.json"
```

The runner rotates process order, checks every result against PHP and
reports median loop times in milliseconds. Missing inputs fail the run in
`--interpreter-only` and `--matrix` modes. The default mode skips them.

Each trial starts a fresh process. With `--warm`, the script runs its loop
twice, checks both results and reports the second time. Process wall time
includes both passes. The trials file also records peak RSS, checksums and
binary hashes. The strict comparison expects the full suite, default loop
counts and a multiple of three measured trials for PHP and the two builds.

## Parser

The [parser benchmark](../../crates/php-parser/examples/parser_bench.rs)
reads and validates its inputs before timing. Pass one or more valid PHP files.

```sh
cargo build --release --locked -p php-parser --example parser_bench
target/release/examples/parser_bench tests/bench/*.php
```

Each pass processes all inputs and drops the results. Compare scanning
(`lex`), syntax checking (`check`), parsing pre-scanned tokens (`parse_tokens`)
and full parsing (`parse`) separately. Several measurements include scanning.

## VM profiling

The [engine CPU profiler](engine_profile/README.md) records native PCs and
JIT byte ranges. Regroup one capture by work, PHP function, opcode, native
symbol or source location. It uses a dedicated optimized build.

Use a separate build to collect dispatch and call counts. The self-test runs
without a corpus. The `--calls` report uses the full framework corpus.

```sh
cargo build --locked -p php-cli --bin php-rs --features php-engine/vm-profile
PHP_RS=target/debug/php-rs python3 -I tests/bench/vm_dispatch.py --self-test
PHP_RS=target/debug/php-rs python3 -I tests/bench/vm_dispatch.py --calls
```

Use the regular release build for timings. For worker measurements, see
[the FPM runner](fpm.py) and [the warm HTTP cache check](source_cache_check.py).
