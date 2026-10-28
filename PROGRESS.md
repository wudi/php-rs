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
2. Slice 2: Stub copy + generate constants via gen_stub_constants.php + finfo class registration & Rust FFI. [IN PROGRESS]
3. Slice 3: finfo procedural aliases (finfo_open, finfo_close, finfo_file, finfo_buffer, finfo_set_flags, mime_content_type).
4. Slice 4: Stream context & edge cases (open_basedir, stream wrappers, directory handling, errors, parameter validation).
5. Slice 5: Verification & final gate checks.

## Slice 1 Details
- Vendored `ext/fileinfo/libmagic/*.c`, headers, `data_file.c`, `php_libmagic.c`, `php_libmagic.h` from php-src into `crates/php-engine/third_party/fileinfo/`.
- Created minimal C shim in `crates/php-engine/third_party/fileinfo/compat/` for Zend memory, streams, stat, and PCRE2.
- Added `build_fileinfo()` to `crates/php-engine/build.rs` compiling a static `libmagic.a`.
- Copied `fileinfo.stub.php` verbatim to `crates/php-engine/stubs/ext_fileinfo_fileinfo.stub.php`.
- Regenerated `stub_consts.rs` with `scripts/gen_stub_constants.php` resolving all `FILEINFO_*` constants.
- Verified 0 warnings on release build, static linkage verified via `scripts/check_linkage.sh`.
