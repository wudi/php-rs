# ext/standard failure reduction

Baseline (`phpt.py` over php-src `ext/standard/tests`): passed 3032, failed 285,
skipped 519, stale 56.

## Landed

- **http_build_query** (18 tests + 1 case): implemented in
  `builtins/http.rs` from `ext/standard/http.c` (`php_url_encode_hash_ex`).
  Covers key-prefix nesting, RFC1738/RFC3986, object property visibility
  (`zend_check_property_access`), enum cases, the recursion guard and
  `Maximum call stack size reached.`.

- **assert_options + assert.*** (20 tests): the four deprecated ini handlers,
  the callback/bail/warning/exception behaviour and the ASSERT_* constant
  deprecations; `ExtState::assert_flags`/`assert_callback`.
- **mail()** (37 tests): `builtins/mail.rs` from ext/standard/mail.c — header
  block building and its Value/TypeErrors, sendmail_path with EX_TEMPFAIL,
  mail.cr_lf_mode, X-PHP-Originating-Script and mail.log via the stream layer.
  Links no new library.
- **password_hash() family** (16 tests): `builtins/password.rs`; bcrypt reuses
  the in-repo Blowfish crypt, Argon2i/Argon2id use libargon2.1.dylib, the same
  dylib the reference links.

## Deferred

Recorded as they are found.
