# exception/finally chaining

## Root causes fixed

### 1. `zend_exception_set_previous` cycle check missing (bug70944 hang)
Zend's `zend_exception_set_previous` walks `add_previous`'s ancestor chain and
drops `add_previous` when it reaches the exception being chained to
(zend_exceptions.c:126-144). php-rs appended unconditionally, so
`finally { throw $e; }` with an in-flight `Bar` whose `previous` was `$e`
closed a cycle `Bar -> Foo -> Bar -> ...`, and `Exception::__toString`
rendered it forever. Fixed in `vm/errors.rs`.

### 2. Exception-handler stack modelled as "top of a Vec"
Zend keeps `EG(user_exception_handler)` (the handler in force) apart from
`EG(user_exception_handlers)` (the saved stack). `set_exception_handler`
pushes the current handler and sets the new one; `restore_exception_handler`
pops into the current slot; `zend_user_exception_handler` pushes the running
handler, unsets it for the call, and restores it afterwards only when the
handler did not install one itself (GH-13446). An exception the handler
throws is never chained onto the one it was given: it goes to the handler
installed during the call, and with none left it is reported uncaught with
exit status 255 (GH-10695). php-rs had a single Vec and chained handler
exceptions onto the original, which produced the wrong handler names, the
wrong run order, and a phantom "Next Error" chain in bug51394.

## Measurements

| suite | before | after |
|---|---|---|
| Zend/tests/exceptions | 69 passed / 20 failed / 2 skipped / 3 stale | 73 / 16 / 2 / 3 |
| Zend/tests/try | 76 passed / 6 failed (measured after fix 1) | 76 / 6 |
