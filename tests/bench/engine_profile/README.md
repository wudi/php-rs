# Engine CPU profiles

Run from the workspace root with Python 3.10+, the [framework corpus and
reference PHP](../README.md#framework-corpus). Use an optimized, dedicated
build. The default release omits the map feature and sampler.

```sh
p=tests/bench/engine_profile
python3 -I "$p/test_profile.py"
"$p/build.sh"
out=$(mktemp -d)
for i in 1 2 3; do
  python3 -I "$p/record.py" laravel_collections --iterations 110000 -o "$out/laravel$i.json"
  python3 -I "$p/record.py" wordpress_html_and_hooks --iterations 75000 -o "$out/wp$i.json"
done
python3 -I "$p/record.py" laravel_collections --jit-off --iterations 18000 -o "$out/off.json"
python3 -I "$p/report.py" "$out"/laravel*.json
python3 -I "$p/report.py" "$out"/wp*.json --group layer,work
python3 -I "$p/report.py" "$out"/wp*.json --where work=calls --group detail,function
python3 -I "$p/report.py" "$out"/wp*.json --sampling --group work
python3 -I "$p/report.py" "$out"/laravel*.json --where layer=jit --group region,detail
python3 -I "$p/report.py" "$out"/wp*.json --where layer=jit --where work=types --group function,opcode,site
python3 -I "$p/report.py" "$out"/wp*.json --where work=other --group function --limit 10
python3 -I "$p/report.py" "$out/off.json" --group evidence --json
```

The recorder launches one CLI process and checks its result against the pinned
PHP with the framework runner's interpreter flags. The default binary is
`target/dist/php-rs`. Use the same source checkout for the build and capture
so the interpreter dispatch line numbers match. Keep its dSYM beside it on
macOS. Use fresh paths for captures. Each JSON file contains process identity,
binary hash, commands, timing and result, raw [PC, weight] pairs in acquisition
order, symbolized native PCs, dispatch lines and JIT code maps. Offline reports
need only Python and the captures. Treat addresses and source paths as private.

## Reading the results

Each sample contributes its full weight to one exclusive bucket. Filters
intersect and percentages keep the original denominator. The evidence summary
covers the matched samples. The JSON report includes all rows. Pool independent
repetitions of the same configuration by passing multiple files. Each file is
resolved separately before summing weights. PC queries take a single file.

| Query | Meaning |
| --- | --- |
| `--group work` | Exclusive attribution to memory, ownership, arrays, calls, types, dispatch, slow paths, GC, residual generated code, native JIT compilation or other |
| `--group layer` | All JIT-generated instructions, native code including runtime helpers, and unmapped addresses |
| `--group tier,region,detail` | JIT variant, enclosing operation and more specific work such as a slot load inside an exit |
| `--group function,opcode,site` | PHP function, entry opcode and file/line for generated code. Shared stubs have no originating opcode. Native functions use the selected symbol |
| `--group symbol,source` | Native leaf symbol and the source location used for classification |
| `--group evidence` | JIT ranges, opcode context, residual JIT body, native source lines, symbols, inline or module context, or unknown |

The JIT records byte offsets at emission time without inserting machine
instructions. Published intervals are half open. The last region at an offset
wins. Nested spans close inside out, so a complete guard takes precedence over
its tag load. `region=cleanup` still covers any guards, reference releases and
stores inside the cleanup loop. Some operations use raw instructions outside
marked helpers. Unmarked bodies use opcode context for recognizable families
or stay in `generated`. Fused operations belong to their entry opcode.
Overlapping published code ranges are rejected because the format lacks a
code lifetime timeline.

Native attribution uses the innermost identifiable operation and then inline
callers. Rules are heuristics, including allocator, hash-table and clone
symbols from supporting libraries. `ownership` includes value transfers,
slot reads and writes, clone/drop and reference bookkeeping. `arrays` includes
hash tables outside PHP arrays. Within `calls`, `generator-frame` covers lifting
and parking frames, including temporary restoration for stack observers.
`generator-resume` covers recognized delegation and
resumption helpers. A separately identified inner copy still counts toward
`ownership`. Dispatch counts only known interpreter source
lines and the dedicated JIT dispatch stub. A helper called from a slow path
can be charged to its own work. These are exclusive samples, not inclusive
call graphs. Optimizations may move instructions away from their source lines.
The `other` bucket
includes identified string and builtin operations alongside unclassified
samples. Inspect `detail` and `evidence` before drawing conclusions.

## Measurement scope

* macOS requires the command line developer tools with LLDB Python support.
  The linked sampler requests a 1 ms ITIMER_PROF interval. Effective resolution
  depends on the kernel. Signals can coalesce. The handler saves the interrupted
  user PC to a fixed buffer. The recorder rejects overflow above 65,536 ticks.
  Use single-threaded CPU-bound fixtures without another SIGPROF user. CPU
  time includes system time, which can be attributed to the returning user PC.
  LLDB resolves main-executable offsets and available inline chains after exit.
  Other images use exported symbols. Process cycles and retired instructions
  from proc_pid_rusage cover the sampling window and are separate counters.
  Tick shares do not measure per-category cycles.
* Linux requires perf with user hardware counter access. The recorder requests
  cycles:u with period 2,000,003 and sums event periods. The result estimates
  user cycles, subject to interrupt skid, multiplexing and partial periods.
  Native names come from perf script, without LLDB inline expansion.
* Both paths include startup, compilation, script execution and teardown.
  The script's `ms` measures only its timed loop (last pass in warm mode).
  Symbolization runs outside the child. JIT map creation and sampling still
  cost CPU. Compare uninstrumented release builds for speed claims.

Use `--sampling` to check the raw distribution before interpreting a hotspot.
For each capture in input order, the report shows sample count, distinct PCs
and the fractions of total weight at the busiest PC and the two busiest PCs
combined. On macOS it also reports ticks per billion process cycles when the
counter is available. These figures always cover the full process, even under
`--where`. With `--json` they appear in the optional `sampling` array.

Compare density across repeated runs and controlled changes to the workload.
For example, retaining output buffers can concentrate timer ticks at a few
allocation instructions. If releasing the buffers changes tick density and
PC concentration while total cycles and elapsed time stay similar, investigate
sampling bias before estimating potential savings from the allocator share.

Work shares identify candidates. To estimate a hypothetical upper bound,
removing fraction f of an exclusive share s gives 1 / (1 - f × s) speedup
if other costs remain constant. Measure the actual saving with alternating
release builds, identical checksums, and correctness tests for the affected
semantics. A category's full cost rarely disappears.
