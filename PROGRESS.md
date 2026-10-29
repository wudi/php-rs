# exception/finally chaining

## Root causes fixed (one commit each)

1. **`zend_exception_set_previous` cycle check** — Zend walks `add_previous`'s
   ancestors and drops the chain when it reaches `exception`
   (zend_exceptions.c:126-144). php-rs appended unconditionally, so
   `finally { throw $e; }` with an in-flight `Bar` whose `previous` was `$e`
   closed `Bar -> Foo -> Bar -> ...` and `Exception::__toString` rendered it
   forever (bug70944). Also checks the graceful-exit flag on both objects.

2. **Exception-handler stack** — Zend keeps the handler in force
   (`EG(user_exception_handler)`) apart from the saved stack
   (`EG(user_exception_handlers)`) and restores the saved one after a handler
   call *only* when the handler installed none itself (GH-13446). An exception
   the handler throws is not chained onto the one it was given: it goes to the
   handler installed during the call, else is reported uncaught (GH-10695).

3. **Shutdown output handlers** — `zend_call_function`'s tail runs the user
   exception handler itself when there is no execute data, inside
   `php_output_stack_pop`; a handler that consumes the throw lets the FAILURE
   path write the buffer, one that throws bails out of `php_output_end_all`
   and drops the buffers, report included (gh10695_6).

4. **Lookups that threw** — `spl_perform_autoload` returns NULL as soon as a
   loader throws, even when that loader declared the class (bug65254);
   `ZEND_INIT_DYNAMIC_CALL` re-checks `EG(exception)` after an undefined CV
   (bug51394). The same check is needed in `ZEND_NEW`, `ZEND_CLONE`,
   `ZEND_THROW`, `ZEND_INIT_METHOD_CALL` and both static-call paths
   (exception_before_fatal).

5. **Loop-var free attribution** — `ZEND_FE_FREE`/`ZEND_FREE` from
   `zend_handle_loops_and_finally` carry `ZEND_FREE_ON_RETURN` plus the
   distance to the loop's own `FE_FREE`; `ZEND_HANDLE_EXCEPTION` moves the
   throwing op there so a `finally` does not run twice (try_finally_012 /
   016 / 017 / 020 / 022).

6. **Smaller Zend details** — `Throw` reports "Cannot throw objects that do
   not implement Throwable" for a non-Throwable object (exception_004);
   `zend_trace_to_string`/`_build_trace_string` warn and render
   `[unknown]`/skip malformed frames (bug63762); `zend.exception_string_param_max_len`
   gets its `OnSet` handler and drives trace truncation (exception_024/025);
   `__toString` results are unwrapped and run as a top-level call
   (exception_009, exception_fatal_uncaught_error_reference_tostring);
   `zend_std_unset_static_property` always fails with "Attempt to unset static
   property" (exception_013); `Exception::__construct` writes through property
   hooks (exception_027/028).

## Measurements

| suite | before | after |
|---|---|---|
| Zend/tests/exceptions | 69 passed / 20 failed / 2 skipped / 3 stale | 87 / 2 / 2 / 3 |
| Zend/tests/try | 76 passed / 6 failed | 80 / 2 |

## Still failing

- `bug53511` — the destructor frame's line is the `catch` clause line in the
  reference. The AST has no line on `CatchClause`, and adding one means
  touching `crates/php-parser/`, which another agent is editing.
- `exception_023` — same shape: the closure frame line is the `DO_FCALL` line
  of the closing `})(...)`, not the closure's opening line.
- `try_finally_020`, `try/catch_novar_2` — destructor/claim line differences
  in the same family (statement-end lines the AST does not carry).
