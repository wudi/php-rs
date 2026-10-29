# exception/finally chaining

## Root causes

### 1. `zend_exception_set_previous` cycle check missing (bug70944 hang)
Zend's `zend_exception_set_previous` walks `add_previous`'s ancestor chain and
drops `add_previous` when it reaches `exception` (zend_exceptions.c:126-144).
php-rs appended unconditionally, so a `finally { throw $e; }` whose in-flight
exception already had `$e` as `previous` closed a cycle
`Bar -> Foo -> Bar -> ...`; `Exception::__toString` then rendered forever.
Fixed in `vm/errors.rs` (ancestor walk before append, plus the graceful-exit
check on both objects). bug70944 passes; exceptions 70 passed / 19 failed.

## Measurements

| suite | before | after |
|---|---|---|
| Zend/tests/exceptions | 69 passed / 20 failed / 2 skipped / 3 stale | 70 / 19 / 2 / 3 |
| Zend/tests/try | (not measured pre-change) | 76 passed / 6 failed |
