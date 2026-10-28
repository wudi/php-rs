# calendar extension progress

Baseline (master af3201b, ext/calendar tests): passed 0, failed 48, skipped 6, stale 0.
`tests/run.sh`: passed 517, failed 0.

## Slice 1: constants, arithmetic, functions — done

- `crates/php-engine/stubs/ext_calendar_calendar.stub.php` copied from php-src
  (arginfo, CAL_* constants, module attribution "calendar").
- `crates/php-engine/src/builtins/stub_consts.rs` regenerated with
  `scripts/gen_stub_constants.php` (+21 CAL_* entries only).
- `crates/php-engine/src/builtins/calendar.rs`: faithful ports of gregor.c,
  julian.c, french.c, jewish.c, dow.c, easter.c, cal_unix.c, calendar.c.
  Conversions take C `int` (truncate with `as i32`), overflow guards mirror the C.
- Registered in `builtins/mod.rs`.

Result: calendar phpt 48 passed / 0 failed / 6 skipped; `tests/run.sh` 524/0
after the new differential cases.

## Slice 2: differential cases — done

`tests/cases/calendar/{cal_info,cal_from_jd,cal_days_in_month,jewish,easter,jd_unix,jd_names}.php`.

## Slice 3: module reporting — done

`extension_loaded('calendar')`, `get_loaded_extensions()` and
`get_extension_funcs('calendar')` (the stub's table, like readline).
