// Both functions use the process time zone through libc. Set TZ only in
// the child process so other tests can run concurrently.
#[test]
fn easter() {
    super::Case::new(
        "calendar/easter.php",
        r#"<?php
foreach ([1000, 1500, 1582, 1583, 1752, 1753, 1900, 1970, 2000, 2024, 2077] as $y) {
    echo $y, ": ";
    for ($mode = 0; $mode <= 3; $mode++) {
        echo easter_days($y, $mode), " ";
    }
    echo "\n";
}
foreach ([1970, 2000, 2024, 2038, 2000000000] as $y) {
    var_dump(easter_date($y));
}
foreach ([0, -1, 9223372036854775807, 7378697629483820645] as $y) {
    try {
        var_dump(easter_days($y));
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
foreach ([1970, 1969, 2000000001] as $y) {
    try {
        var_dump(easter_date($y));
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
"#,
    )
    .env("TZ", "UTC")
    .check(
        "1000: 10 10 9 10 \n1500: 29 29 4 29 \n1582: 25 25 28 25 \n1583: 10 20 20 10 \n1752: 8 12 12 8 \n1753: 32 32 32 21 \n1900: 25 25 25 19 \n1970: 8 8 8 23 \n2000: 33 33 33 27 \n2024: 10 10 10 32 \n2077: 21 21 21 15 \nint(7516800)\nint(956448000)\nint(1711843200)\nint(2155766400)\nint(63113841842544000)\neaster_days(): Argument #1 ($year) must be between 1 and 7378697629483820644\neaster_days(): Argument #1 ($year) must be between 1 and 7378697629483820644\neaster_days(): Argument #1 ($year) must be between 1 and 7378697629483820644\neaster_days(): Argument #1 ($year) must be between 1 and 7378697629483820644\nint(7516800)\neaster_date(): Argument #1 ($year) must be a year after 1970 (inclusive)\neaster_date(): Argument #1 ($year) must be a year before 2.000.000.000 (inclusive)\n".as_bytes(),
        0,
    );
}

#[test]
fn jd_unix() {
    super::Case::new(
        "calendar/jd_unix.php",
        r#"<?php
foreach ([0, 1, 86399, 86400, 1700000000, 2147483647] as $ts) {
    echo $ts, ": ", unixtojd($ts), "\n";
}
foreach ([2440587, 2440588, 2440589, 106751993607888, 106751993607889] as $jd) {
    try {
        var_dump(jdtounix($jd));
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    unixtojd(-1);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(is_int(unixtojd()));
"#,
    )
    .env("TZ", "UTC")
    .check(
        r#"0: 2440588
1: 2440588
86399: 2440588
86400: 2440589
1700000000: 2460263
2147483647: 2465443
jday must be between 2440588 and 106751993607888
int(0)
int(86400)
int(9223372036854720000)
jday must be between 2440588 and 106751993607888
unixtojd(): Argument #1 ($timestamp) must be greater than or equal to 0
bool(true)
"#
        .as_bytes(),
        0,
    );
}
