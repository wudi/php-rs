# Interpreter performance roadmap

## Run benchmarks

Build the optimized binary and the [pinned PHP reference](php-8.5.14-upgrade.md).
The framework runner checks each workload's result against the reference:

```sh
python3 -I tests/bench/frameworks.py -r 5
python3 -I tests/bench/frameworks.py --no-jit-only
PHPRS_CORPORA=/path/to/corpora python3 -I tests/bench/frameworks.py
```

Optional third-party workloads use corpora under `target/lsp-corpora` or
`PHPRS_CORPORA`. Missing corpora are skipped. Use `tests/bench/run.py` for
opcode microbenchmarks. The `property`, `trivial`, `alternating` and
`function` modes of `tests/bench/method_call.php` exercise dispatch controls.

Compare optimized builds on the same machine. Warm both binaries, alternate
their order, and report median results across pairs. Record the commit,
execution mode, and checksum for each run.

## Measured state

The December 1 optimization batch (`d0c44b23`) added request-local method and
declared-property caches, improved frame and argument storage, and extended
interpreter and checked JIT specialization. Cached entries that depend on
request state are cleared at preload boundaries.

Compared with `18d30373`, the geometric mean elapsed time across nine
framework workloads decreased 20.5% in interpreter mode and 20.4% with
checked JIT over seven alternating pairs. The final build took about ten
times as long as the pinned PHP build on those workloads. Thirteen paired
interpreter microbenchmark runs measured a 22% reduction in plain function
call time and a 40% reduction in ordinary property read time. These results
describe the tested revisions and workloads.

## Next measurements

- Measure guarded dynamic calls in checked JIT, including receiver changes
  and fallback.
- Evaluate temporary-slot reuse while preserving destruction and exception
  ordering.
- Measure compact property caches with mixed receiver classes and verify
  class identity reuse across preloaded requests.

Use focused interpreter and JIT cases, framework controls, and the
warm-cache regression when validating changes.
