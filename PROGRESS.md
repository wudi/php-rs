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

- **get_headers(), realpath_cache_size()/get()**: the http wrapper's
  response headers with the name-keyed form, and the realpath cache
  (seeded with the main script, then every realpath() call).
- **iptcembed()/iptcparse()** (4 tests): `builtins/iptc.rs`, byte-identical
  APP13 insertion, including the spool-to-output-buffer form.
- **pageinfo** (getmyuid/getmygid/getmyinode/getlastmod), **strptime**,
  **time_sleep_until**, and phpversion() for every loaded extension.
- **getimagesize** SWF/SWC handlers, the TIFF IFD read at its absolute
  offset and the ICO entry list after the 4-byte signature (9 tests).
- **class introspection**: method_exists' private-ancestor rule,
  Z_PARAM_OBJ_OR_CLASS_NAME's message, forward_static_call[_array]'s late
  static binding, Directory clone/Reflection, get_class_methods.
- **smaller fixes**: fclose()'s ZPP message, the docref'd unserialize
  truncated-data warning, and the stream filter creation warning pair.

## Deferred

- **`tests/http` server-side notification callbacks (about 20):** the
  `http://` wrapper never invokes the context `notification` callback
  (`STREAM_NOTIFY_MIME_TYPE_IS`/`FILE_SIZE_IS`/`COMPLETED`). Needs a
  notifier in the VM and calls at every wrapper point php-src has.
- **`open_basedir` (P0.8 in TODO.md):** unenforced on ordinary opens, so
  `the glob:// test and the user-stream include tests fail; the same fix
  also closes the security gap.
- **user stream wrappers in include/require:** `op_include_or_eval` reads
  through `std::fs` only, so `test://` wrappers and `fopencookie` fail.
- **JPEG/JP2/JPC getimagesize** (3 tests) and `get_browser()`/browscap
  (9 tests, needs the ini parser and the regex matcher).
- **internet-dependent or random**: array_rand/shuffle/str_shuffle and the
  getimagesize tests fit here; tempnam/inode/timing outputs differ between
  the two runs themselves.
