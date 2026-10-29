# Progress

## bison `, expecting ...` clause on syntax errors — done

`tests/lang/bug21820.phpt` passes; `tests/lang` is at **281 passed / 0 failed / 13
skipped** and all 103 `Zend/tests` syntax-error tests went from 33 to 83 passing.

The old deferred note claimed this needed bison's own state table because lrpar's
states "do not line up". That premise was wrong: Zend's grammar is conflict-free
(`%expect 0`), so both tools build the same LALR(1) automaton. What actually differs is
only the state *numbering* — and the expected-token set is a local function of a state,
so it can be recomputed over lrpar's table.

The four rules that made the naive attempt fail:

1. A state with no shift actions reduces **without reading a lookahead**, so bison
   reports the error from a later state than lrpar's first `Action::Error`. Replaying
   the token stream over a bison-shaped table reaches that state.
2. A token missing from the table takes the state's default reduction instead of
   erroring. The default is the modal reduce action, and a reduction matching it is
   never in the expected list.
3. At most four tokens are listed (`YYARGS_MAX` is 5, one slot for the unexpected
   token); with more, bison prints no clause at all.
4. Ordering follows `%token`/precedence declaration order; `zend_yytnamerr` quotes a
   literal spelling but not a bare grammar name, and rewrites the dummy `amp` token to
   `token "&"`.

Implementation: `crates/php-parser/build.rs` emits `err_table.rs` (explicit actions,
per-state default rule, terminal ranks, production lengths), and
`crates/php-parser/src/zend_err.rs` replays the stream over it at the error site.

Known remaining gap: our `zend.y` strips php-src's mid-rule actions (`$@1`), so the two
automata genuinely differ around `namespace <name> {`. `namespace A\` therefore reports
`expecting ";" or "{"` where Zend says `expecting "{"`. Restoring the `$@` markers would
close it; that is a grammar change and is recorded in `TODO.md`.
