# ext/standard failure reduction

Baseline (`phpt.py` over php-src `ext/standard/tests`): passed 3032, failed 285,
skipped 519, stale 56.

## Landed

- **http_build_query** (18 tests + 1 case): implemented in
  `builtins/http.rs` from `ext/standard/http.c` (`php_url_encode_hash_ex`).
  Covers key-prefix nesting, RFC1738/RFC3986, object property visibility
  (`zend_check_property_access`), enum cases, the recursion guard and
  `Maximum call stack size reached.`.

## Deferred

Recorded as they are found.
