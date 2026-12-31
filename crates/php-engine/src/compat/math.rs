#[test]
fn basic() {
    super::assert_php(
        r#"<?php echo floor(3.7), "|", ceil(3.2), "|", round(2.567, 2), "|", intdiv(7, 2), "|", sqrt(16), "|", pow(2, 10), "|", fmod(7, 3), "
"; try { intdiv(1, 0); } catch (DivisionByZeroError $e) { echo "dz"; }"#,
        b"3|4|2.57|3|4|1024|1\ndz",
        0,
    );
}

#[test]
fn number_format_convert() {
    super::assert_php(
        r#"<?php
// number_format's int path (math.c:1226) keeps the exact integer, doubles of
// >= 2^52 go through it too, and inf/nan come back from `%.*F`.
var_dump(number_format(9223372036854775807, 5));
var_dump(number_format(PHP_INT_MIN, 0));
var_dump(number_format(9223372036854775807, -19));
var_dump(number_format(4503599627370496.5, 2));
var_dump(number_format(250, -2), number_format(-250, -2), number_format(125, -1));
var_dump(number_format(1.5, 0), number_format(-1.5, 0), number_format(-0.0, 2));
var_dump(number_format(INF, 2), number_format(-INF, 2), number_format(NAN, 2));
var_dump(number_format(1234.5678, 2, ".", ""));
// base_convert trims both ends before the prefix check; fpow is plain pow();
// deg2rad/rad2deg use (x / 180) * PI, not to_radians
var_dump(base_convert(" 0xFF\t\n", 16, 10), base_convert("0b101", 2, 10));
var_dump(fpow(2, 10), fpow(-1, 0.5), deg2rad(180), rad2deg(M_PI));
"#,
        r#"string(31) "9,223,372,036,854,775,807.00000"
string(26) "-9,223,372,036,854,775,808"
string(26) "10,000,000,000,000,000,000"
string(24) "4,503,599,627,370,496.00"
string(3) "300"
string(4) "-300"
string(3) "130"
string(1) "2"
string(2) "-2"
string(4) "0.00"
string(3) "inf"
string(3) "inf"
string(3) "nan"
string(7) "1234.57"
string(3) "255"
string(1) "5"
float(1024)
float(NAN)
float(3.141592653589793)
float(180)
"#
        .as_bytes(),
        0,
    );
}
