# Measuring the php-rs parser

Build the standalone [parser benchmark](../crates/php-parser/examples/parser_bench.rs)
and pass it one or more valid PHP files. For example, from the workspace root run

```sh
cargo build --release --locked -p php-parser --example parser_bench
target/release/examples/parser_bench tests/bench/*.php
```

The program reads and validates the files before timing. Each measurement
warms up once and averages complete passes over the inputs for at least
150 ms. Each pass includes dropping its results. The four measurements
overlap and should be compared separately.

- `lex` scans the source and collects tokens and scanner errors.
- `check` scans and checks syntax without building a tree.
- `parse_tokens` takes pre-scanned tokens through syntax checking, concrete
  tree construction and AST conversion.
- `parse` runs the full pipeline from source bytes to AST.

## Results against 4dfab515

Use the same benchmark source in both builds. Save a copy of each executable,
then alternate which runs first for seven pairs of fresh processes per input.
The table gives median microseconds per pass on an Apple M4 Pro with Rust
1.100.1. Each pair of numbers shows the baseline followed by the optimized
parser. Full parsing took less time in all seven pairs for each input.

| Input | Bytes | Syntax check | Pre-scanned to AST | Full parse | Full time saved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Laravel | 208,788 | 1,179 → 958 | 1,858 → 1,359 | 2,254 → 1,758 | 22.0% |
| WordPress | 653,159 | 3,148 → 2,629 | 5,036 → 3,669 | 6,231 → 4,873 | 21.8% |
| Repeated expression | 132,006 | 2,513 → 2,073 | 4,469 → 3,196 | 5,100 → 3,813 | 25.2% |
| 145 repository scripts | 140,437 | 1,838 → 1,486 | 3,002 → 2,267 | 3,643 → 2,883 | 20.9% |

Laravel uses `src/Illuminate/Collections/Collection.php` and
`src/Illuminate/Database/Query/Builder.php` from framework commit
`1b57d01aa8`. WordPress 7.1.4 uses `wp-includes/functions.php` and
`wp-includes/formatting.php`. The synthetic file starts with `<?php` on
a line by itself followed by 3,000 lines of
`$a[$i++] = $obj->get($key) ?? ($x * 3 + 2);` with LF endings.
The repository input uses the glob above. Lexer medians varied by at most
1.4%. These timings exclude file I/O, bytecode compilation and execution.

## What changed

The LR driver reads the rule and child count directly from a reduction
action. It keeps the current state separately and stacks only 16-bit goto
row offsets. The generator overlays compatible sparse goto rows and checks
every defined transition after packing. Action rows retain explicit errors
so that unexpected input still stops at the same token.

The modern and legacy action and goto binary tables together shrank from
382,628 to 213,542 bytes. This count excludes the former production arrays
and the unchanged diagnostic replay table. The concrete tree caches token
indices directly. A nonempty reduction ends at the most recent shift, even
with trailing empty productions. AST construction reads the scanner's token
lines, eliminating a second line index and handling lone CR line endings.
