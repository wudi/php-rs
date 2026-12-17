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

## Results against 723aa76e

The follow-up measurements used the same inputs, release settings, machine
and seven-pair procedure. Each cell gives median microseconds per pass for
723aa76e followed by 159f13a3. Full parsing took less time in
all 28 pairs. Lexer medians varied by at most 1.1%.

| Input | Syntax check | Pre-scanned to AST | Full parse | Full time saved |
| --- | ---: | ---: | ---: | ---: |
| Laravel | 983 → 830 | 1,385 → 1,167 | 1,811 → 1,589 | 12.3% |
| WordPress | 2,676 → 2,280 | 3,753 → 3,192 | 4,994 → 4,452 | 10.9% |
| Repeated expression | 2,096 → 1,655 | 3,268 → 2,766 | 3,856 → 3,373 | 12.5% |
| 145 repository scripts | 1,494 → 1,253 | 2,336 → 1,971 | 2,950 → 2,602 | 11.8% |

Consecutive reductions reuse the lookahead terminal. The action index now
groups all states for each block of 16 terminals. It stores word offsets
directly. This removes the multiplication by the block width. During a
reduction chain the base index stays constant and only the state changes.
Both measured revisions used 213,542 bytes for the action and goto tables.
Adding the `T_BAD_CHARACTER` terminal and the reduction before a namespace
block later brought the total to 215,492 bytes. Error entries remain explicit.

The parser tracks nesting and scanner errors as it fetches terminals. After
an early syntax error it checks the remaining tokens once, so a retry with
the legacy grammar sees diagnostics from the whole file. The concrete tree
builder specializes reductions with zero through three children to give
the optimizer fixed copy lengths. AST construction collects doc comment
positions, attribute groups and short echo tags in one pass and skips
building comment scopes when the file has no doc comments.

## Unit reductions against c7937b43

The same four inputs and seven alternating pairs on the M4 Pro with Rust
1.100.1 gave the following median microseconds per pass. Full parsing took
less time in all 28 pairs. Lexer medians varied by less than 1%.

| Input | Syntax check | Pre-scanned to AST | Full parse | Full time saved |
| --- | ---: | ---: | ---: | ---: |
| Laravel | 776 → 674 | 1,105 → 1,029 | 1,505 → 1,426 | 5.3% |
| WordPress | 2,146 → 1,822 | 3,064 → 2,801 | 4,309 → 4,032 | 6.4% |
| Repeated expression | 1,603 → 1,279 | 2,684 → 2,399 | 3,283 → 2,995 | 8.8% |
| 145 repository scripts | 1,186 → 1,015 | 1,885 → 1,749 | 2,492 → 2,372 | 4.8% |

Across Laravel, WordPress and the repository scripts, 181,160 of 264,704
reductions had one child. These reductions leave the goto stack unchanged.
The tree builder saves the child in the node buffer and replaces the top
of its stack with the parent, inheriting both token boundaries.

The generator can combine two such reductions when every defined goto for
the inner rule leads to one state and that state's action on the same
lookahead is another one-child reduction. For example, the parser can
reduce a number to a scalar and then to an expression with one goto.
Both nodes remain visible to tree consumers. The three workloads above
needed 325,192 LR actions instead of 370,806, counting accepts.

The packed action and goto tables still use 215,492 bytes. Two maps from
action tags to inner rules add 178 bytes. Ordinary reductions use tags
below 32 for their child counts. The generator checks this limit and
leaves pairs separate if it runs out of tags.
