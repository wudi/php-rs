# fileinfo implementation progress

## Baseline
- Date: 2026-10-29
- Head commit: a7d4087 docs: update TODO with calendar, sodium, and Zend/tests results
- tests/run.sh: 536 passed, 0 failed
- cargo test: 104 passed, 1 ignored
- ext/fileinfo/tests: 0 passed, 61 failed, 1 skipped, 1 stale
- cargo build --release warnings: 0
- scripts/check_linkage.sh: linkage OK

## Plan
1. Slice 1: Vendor libmagic + data_file.c + C shim, build static archive via cc in build.rs. Verify 0 warnings, static linkage, fast clean build. [DONE]
2. Slice 2: Stub copy + generate constants via gen_stub_constants.php + finfo class registration & Rust FFI. [DONE]
3. Slice 3: finfo procedural aliases (finfo_open, finfo_close, finfo_file, finfo_buffer, finfo_set_flags, mime_content_type). [DONE]
4. Slice 4: Stream context & edge cases (open_basedir, stream wrappers, directory handling, error callback forwarding, parameter validation). [DONE]
5. Slice 5: Verification & final gate checks. [DONE]

## Slice 1 Details
- Vendored `ext/fileinfo/libmagic/*.c`, headers, `data_file.c`, `php_libmagic.c`, `php_libmagic.h` from php-src into `crates/php-engine/third_party/fileinfo/`.
- Created minimal C shim in `crates/php-engine/third_party/fileinfo/compat/` for Zend memory, streams, stat, and PCRE2.
- Added `build_fileinfo()` to `crates/php-engine/build.rs` compiling a static `libmagic.a`.
- Copied `fileinfo.stub.php` verbatim to `crates/php-engine/stubs/ext_fileinfo_fileinfo.stub.php`.
- Regenerated `stub_consts.rs` with `scripts/gen_stub_constants.php` resolving all `FILEINFO_*` constants.
- Verified 0 warnings on release build, static linkage verified via `scripts/check_linkage.sh`.

## Slices 2-4 Details
- Implemented `crates/php-engine/src/builtins/fileinfo.rs`:
  - `FinfoObj` struct holding `*mut magic_set` with RAII `Drop` invoking `magic_close`.
  - `finfo` class registered with `name: "finfo"`, `no_clone: true`, methods: `__construct`, `file`, `buffer`, `set_flags`.
  - Procedural functions: `finfo_open`, `finfo_close`, `finfo_set_flags`, `finfo_file`, `finfo_buffer`, `mime_content_type`.
  - Registered `extension_loaded("fileinfo")`, `get_loaded_extensions()`, and `fileinfo` module version in reflection.
  - Thread-local error capture trampoline (`php_compat_set_error_cb`) forwarding `php_error_docref` C notices/warnings to `vm.notice()`/`vm.warn()`.
  - Handled stream wrappers (`zip://`, `data://`, etc.) via `open_wrapper_as` and `magic_buffer`.
  - Handled stream context validation (reporting `TypeError` when invalid context resource passed).
  - Handled `open_basedir` restrictions and path length > 1024 rules.
  - Handled `html_errors` escaping for magic database load failure notices.
  - Handled `EISDIR` stream read notice matching reference 8192-byte chunk buffering behavior.

## Final Test Results
- `ext/fileinfo/tests`: 60 passed, 1 failed (`finfo_phpinfo_basic.phpt`, due to unimplemented `phpinfo()` core function), 1 skipped, 1 stale.
- `tests/run.sh`: 536 passed, 0 failed.
- `cargo test`: 104 passed, 1 ignored.
- `cargo build --release 2>&1 | grep -c warning`: 0.
- `cargo fmt --all --check`: clean.
- `scripts/check_linkage.sh`: linkage OK (libmagic statically linked).
