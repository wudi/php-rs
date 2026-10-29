# PROGRESS

## Dynamic parenthesised call `(expr)(args)` — fixed

Base: master `cf4d68a`. Branch: `worktree-agent-afd71c8e75f787db9`.

### Root cause

`crates/php-parser/src/tree.rs::make_call` rewrote a callee that happened to be
`Prop` / `NullsafeProp` / `ClassConst` / `StaticProp` into `MethodCall` /
`NullsafeMethodCall` / `StaticCall`. That rewrite was only ever correct for the
grammar rules whose *syntax* is `$o->m(...)` / `Foo::m(...)`
(`callable_variable: array_object_dereferenceable -> property_name argument_list`
and `function_call: class_name :: member_name argument_list`), and those rules
already build the node directly.

`function_call: callable_expr argument_list` is the dynamic-call production. Zend
builds `ZEND_AST_CALL` there unconditionally
(`zend_language_parser.y:1457` -> `zend_compile_call` ->
`zend_compile_dynamic_call` -> `ZEND_INIT_DYNAMIC_CALL`). So
`($this->isEqual)($a)`, `(C::K)('abc')` and `(C::$sp)('abc')` all reach
`make_call` with a member-shaped callee and were silently turned into method
calls.

Side finding: the `T_READONLY argument_list` production built a `Const` callee,
but Zend builds a *string* zval (`zend_language_parser.y:1448`), which makes the
lookup global instead of namespace-resolved.

### Change

`crates/php-parser/src/tree.rs` (only file changed):
- `make_call` now always yields `ExprKind::Call`, matching `ZEND_AST_CALL`.
- the `readonly(...)` callee is a string literal, as in Zend.

The engine already had the right runtime: `Opcode::InitDynamicCall` ->
`Vm::op_init_dynamic_call` -> `callable_to_call` covers string (with `::`),
array and `__invoke` callables and the exact error texts. No engine change.

### Tests

- `tests/cases/call/dynamic_paren.php`: parenthesised closure property, string
  function name, array callable, `__invoke` object, class-const and static-prop
  callees, static-method-family callables (`'C::m'`, `[C::class,'m']`), nesting
  `(($f))($x)`, non-callable error texts (`int`/`float`/`bool`/`null`/array/object),
  single evaluation of the callee, named and spread arguments. Verified to fail
  on the unfixed parser and pass byte-for-byte on the fixed one.

### Gates

- `cargo build --release`: 0 warnings.
- `cargo fmt --all --check`: clean.
- `cargo test --workspace`: pass (unchanged counts).
- `REF_PHP=/opt/homebrew/bin/php tests/run.sh`: 537 passed / 0 failed
  (baseline 536 / 0; the extra is the new case).
- php-src `Zend/tests` via `scripts/phpt.py`, private copy: 3629 -> 3645 passed,
  1064 -> 1048 failed. 18 newly passing, 0 newly failing.
- php-src `tests/lang`: 272 passed / 6 failed before and after, identical failure set.

### run-tests.php status

`php-rs ~/Sourcecode/php-src/run-tests.php -P <phpt>` now gets past the point
that used to be fatal (the `Differ::__construct` `($this->isEqual)($a)` call)
and runs the whole runner: it prints its config banner, enumerates tests and
executes them.

Next blocker, ordered:

1. `-f <file>` (and `-q`) in `crates/php-cli/src/main.rs`: the runner invokes
   `php <pass_options> <ini> -f "<test>" <args>`. php-rs treats `-f` as the
   input file, so every test dies with `Could not open input file: -f`.
   `crates/php-cli` is owned by another agent, so this was not changed here;
   the extracted body of `Zend/tests/67468.phpt` runs clean by hand.
2. Note: `-P` takes no argument, so the command in the task brief also passes
   the php-src checkout as a *test directory*; that is why it enumerates 22424
   tests. Drop that second path to run a single `.phpt`.
