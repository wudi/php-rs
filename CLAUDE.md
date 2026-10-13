# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

`php-rs`: a PHP 8.5 interpreter in Rust that closely follows php-src (Zend). Success means
**output identical to the reference `php` byte for byte**. When behavior is unclear, check how
Zend does it (`zend_language_scanner.l`, `zend_language_parser.y`, `zend_compile.c`,
`zend_vm_def.h`) and match it, including warning text and evaluation order.

## Commands

```bash
cargo build --release                 # test scripts expect target/release/php-rs
cargo test                            # unit tests (lexer, parser, compiler/interp)
cargo test -p php-compiler <name>     # a single test, e.g. arithmetic_and_echo

target/release/php-rs --run f.php     # execute
target/release/php-rs --tokens f.php  # token dump (like PhpToken::tokenize)
target/release/php-rs --ast f.php     # debug-print the AST
target/release/php-rs --check f.php   # syntax check (like php -l)
target/release/php-rs --parse-all *.php

# Differential suite: every tests/cases/**/*.php is run through php-rs and `$REF_PHP -n`;
# merged stdout+stderr must match. No expected-output files are stored.
REF_PHP=/usr/bin/php tests/run.sh     # default REF_PHP is /opt/homebrew/bin/php
tests/run_phpt.sh <php-src test dir>  # runs php-src .phpt files (BIN path is hardcoded; edit it)
scripts/diff_lexer.py  [php-src dir] [ref php]   # lexer vs PhpToken::tokenize
scripts/diff_parser.py [php-src dir] [ref php]   # parser accept/reject vs php -l
```

To check a single case, diff `target/release/php-rs --run x.php` against `php -n x.php`. Note:
`tests/README.md` mentions `./run.sh update`, but `run.sh` does not implement it. Formatting
uses `rustfmt.toml` (edition 2024).

## Architecture

The pipeline is lexer → parser → AST → compiler → bytecode → interpreter. Each stage is its own
crate under `crates/`:

- **php-lexer**: modelled on `zend_language_scanner.l`. It behaves like `token_get_all`:
  every byte belongs to exactly one token, including whitespace and comments. Tokens are byte
  spans, and the parser decodes string values.
- **php-parser**: `src/zend.y` is the Zend yacc grammar with its actions stripped. `build.rs`
  compiles it with lrpar in `GenericParseTree` mode and generates `token_map.rs`/`rule_map.rs`.
  `src/lib.rs` maps php-lexer tokens to lrpar lexemes. `src/tree.rs` walks the generic parse
  tree and builds `php_ast` nodes, keyed by rule name. Grammar changes go in `zend.y`; AST
  construction goes in `tree.rs`. Literal decoding is in `lit.rs`.
- **php-ast**: `Expr`/`Stmt` types, each carrying a source line.
- **php-vm**: value types only (`Value`, `PhpArray`, `PhpStr`, `ObjRef`, and `Ref` cells that
  mirror `zend_reference`). Despite the name, it has **no interpreter loop**.
- **php-compiler**: holds the compiler and also the runtime.
  - `lib.rs`: opcode set (`OpKind`, modelled on `zend_vm_opcodes.h`), `Op`, `Operand`
    (`Cvs` = compiled-variable slot, `Tmp`, `Const`, `Lit`), and the `#[cfg(test)]` end-to-end
    tests.
  - `compile.rs`: AST → `OpArray`s (main script, functions, classes, enums, closures).
  - `interp.rs` (~10k lines): the `Interp` execution loop, builtin functions (`fn call`, one
    big `match name`), builtin classes and exceptions, and the json/serialize parsers and float
    formatting. Most PHP behavior lives here.
- **php-cli**: the `php-rs` binary. `--run` parses, compiles, and loads
  functions/classes/enums/builtins/closures into `Interp`, then runs main and writes
  `interp.output`, which is buffered so output buffering works.

Cross-cutting details:
- include/eval compile at runtime. Included code shares the caller's variables because its CV
  operands are remapped onto the caller's slots (`remap_cvs`). The main frame's slots are
  synced into `globals`.
- By-ref call arguments are resolved at the call site at runtime (`arg_refs`/`arg_paths` on
  `Op`, like Zend's `FETCH_DIM_FUNC_ARG`), because the callee isn't known at compile time.
- To add a feature, write a `tests/cases/<area>/*.php` case and make its output match the
  reference php. Commit messages describe the PHP semantics that now match.

## gstack (REQUIRED — global install)

**Before doing ANY work, verify gstack is installed:**

```bash
_GS=""
for _D in "${GSTACK_ROOT:-}" "$HOME/.claude/skills/gstack" "$HOME/.codex/skills/gstack" "$HOME/.factory/skills/gstack" "$HOME/.kiro/skills/gstack" "$HOME/.config/opencode/skills/gstack" "$HOME/.slate/skills/gstack" "$HOME/.cursor/skills/gstack" "$HOME/.openclaw/skills/gstack" "$HOME/.hermes/skills/gstack" "$HOME/.gbrain/skills/gstack" "$HOME/.copilot/skills/gstack" "$HOME/.gstack/repos/gstack"; do
  [ -z "$_GS" ] && [ -n "$_D" ] && [ -d "$_D/bin" ] && _GS="$_D"
done
[ -n "$_GS" ] && echo "GSTACK_OK: $_GS" || echo "GSTACK_MISSING"
```

If GSTACK_MISSING: STOP. Do not proceed. Tell the user:

> gstack is required for all AI-assisted work in this repo.
> Install it:
> ```bash
> git clone --depth 1 https://github.com/garrytan/gstack.git ~/.claude/skills/gstack
> cd ~/.claude/skills/gstack && ./setup --team
> ```
> Then restart your AI coding tool.

Do not skip skills, ignore gstack errors, or work around missing gstack.

Using gstack skills: After install, skills like /qa, /ship, /review, /investigate,
and /browse are available. Use /browse for all web browsing (Aside first, the bundled gstack browser as fallback).
Use the resolved install path above for gstack file paths
(default: ~/.claude/skills/gstack).
