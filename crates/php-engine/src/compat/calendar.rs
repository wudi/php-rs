#[test]
fn cal_days_in_month() {
    super::assert_php(
        r#"<?php
$cals = [CAL_GREGORIAN, CAL_JULIAN, CAL_JEWISH, CAL_FRENCH];
foreach ($cals as $cal) {
    foreach ([[1, 1], [1, 2000], [2, 2024], [13, 14], [12, -4714], [12, -1], [1, 0], [1, 536838867]] as [$m, $y]) {
        try {
            echo "$cal $m/$y: ", cal_days_in_month($cal, $m, $y), "\n";
        } catch (ValueError $e) {
            echo "$cal $m/$y: ", $e->getMessage(), "\n";
        }
    }
}
foreach ([[CAL_GREGORIAN, 2, 1, 0], [CAL_JULIAN, 6, 1, 0], [CAL_FRENCH, 1, 1, 0], [CAL_JEWISH, 1, 1, 0]] as [$cal, $m, $d, $y]) {
    try {
        var_dump(cal_to_jd($cal, $m, $d, $y));
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
echo cal_to_jd(CAL_JEWISH, 13, 29, 5764), "\n";
echo cal_to_jd(CAL_GREGORIAN, 12, 31, -4714), "\n";
"#,
        r#"0 1/1: 31
0 1/2000: 31
0 2/2024: 29
0 13/14: 0 13/14: Invalid date
0 12/-4714: 31
0 12/-1: 31
0 1/0: 0 1/0: Invalid date
0 1/536838867: 31
1 1/1: 31
1 1/2000: 31
1 2/2024: 29
1 13/14: 1 13/14: Invalid date
1 12/-4714: 1 12/-4714: Invalid date
1 12/-1: 31
1 1/0: 1 1/0: Invalid date
1 1/536838867: 31
2 1/1: 30
2 1/2000: 30
2 2/2024: 30
2 13/14: 29
2 12/-4714: 2 12/-4714: Invalid date
2 12/-1: 2 12/-1: Invalid date
2 1/0: 2 1/0: Invalid date
2 1/536838867: 30
3 1/1: 30
3 1/2000: 3 1/2000: Invalid date
3 2/2024: 3 2/2024: Invalid date
3 13/14: 5
3 12/-4714: 3 12/-4714: Invalid date
3 12/-1: 3 12/-1: Invalid date
3 1/0: 3 1/0: Invalid date
3 1/536838867: 3 1/536838867: Invalid date
int(0)
int(0)
int(0)
int(0)
2453264
37
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn cal_from_jd() {
    super::assert_php(
        r#"<?php
foreach ([-1000, 0, 1, 347997, 347998, 2440588, 324542846, 324542847, PHP_INT_MAX, PHP_INT_MIN] as $jd) {
    echo "== $jd\n";
    foreach ([CAL_GREGORIAN, CAL_JULIAN, CAL_JEWISH, CAL_FRENCH] as $cal) {
        print_r(cal_from_jd($jd, $cal));
    }
}
foreach ([["days", fn() => cal_days_in_month(4, 1, 2000)], ["tojd", fn() => cal_to_jd(4, 1, 1, 2000)]] as [$n, $f]) {
    try {
        $f();
    } catch (ValueError $e) {
        echo $n, ": ", $e->getMessage(), "\n";
    }
}
"#,
        b"== -1000\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 2\n    [abbrevdayname] => Tue\n    [dayname] => Tuesday\n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 2\n    [abbrevdayname] => Tue\n    [dayname] => Tuesday\n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => \n    [abbrevdayname] => \n    [dayname] => \n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 2\n    [abbrevdayname] => Tue\n    [dayname] => Tuesday\n    [abbrevmonth] => \n    [monthname] => \n)\n== 0\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 1\n    [abbrevdayname] => Mon\n    [dayname] => Monday\n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 1\n    [abbrevdayname] => Mon\n    [dayname] => Monday\n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => \n    [abbrevdayname] => \n    [dayname] => \n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 1\n    [abbrevdayname] => Mon\n    [dayname] => Monday\n    [abbrevmonth] => \n    [monthname] => \n)\n== 1\nArray\n(\n    [date] => 11/25/-4714\n    [month] => 11\n    [day] => 25\n    [year] => -4714\n    [dow] => 2\n    [abbrevdayname] => Tue\n    [dayname] => Tuesday\n    [abbrevmonth] => Nov\n    [monthname] => November\n)\nArray\n(\n    [date] => 1/2/-4713\n    [month] => 1\n    [day] => 2\n    [year] => -4713\n    [dow] => 2\n    [abbrevdayname] => Tue\n    [dayname] => Tuesday\n    [abbrevmonth] => Jan\n    [monthname] => January\n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => \n    [abbrevdayname] => \n    [dayname] => \n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 2\n    [abbrevdayname] => Tue\n    [dayname] => Tuesday\n    [abbrevmonth] => \n    [monthname] => \n)\n== 347997\nArray\n(\n    [date] => 9/6/-3761\n    [month] => 9\n    [day] => 6\n    [year] => -3761\n    [dow] => 0\n    [abbrevdayname] => Sun\n    [dayname] => Sunday\n    [abbrevmonth] => Sep\n    [monthname] => September\n)\nArray\n(\n    [date] => 10/6/-3761\n    [month] => 10\n    [day] => 6\n    [year] => -3761\n    [dow] => 0\n    [abbrevdayname] => Sun\n    [dayname] => Sunday\n    [abbrevmonth] => Oct\n    [monthname] => October\n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => \n    [abbrevdayname] => \n    [dayname] => \n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 0\n    [abbrevdayname] => Sun\n    [dayname] => Sunday\n    [abbrevmonth] => \n    [monthname] => \n)\n== 347998\nArray\n(\n    [date] => 9/7/-3761\n    [month] => 9\n    [day] => 7\n    [year] => -3761\n    [dow] => 1\n    [abbrevdayname] => Mon\n    [dayname] => Monday\n    [abbrevmonth] => Sep\n    [monthname] => September\n)\nArray\n(\n    [date] => 10/7/-3761\n    [month] => 10\n    [day] => 7\n    [year] => -3761\n    [dow] => 1\n    [abbrevdayname] => Mon\n    [dayname] => Monday\n    [abbrevmonth] => Oct\n    [monthname] => October\n)\nArray\n(\n    [date] => 1/1/1\n    [month] => 1\n    [day] => 1\n    [year] => 1\n    [dow] => 1\n    [abbrevdayname] => Mon\n    [dayname] => Monday\n    [abbrevmonth] => Tishri\n    [monthname] => Tishri\n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 1\n    [abbrevdayname] => Mon\n    [dayname] => Monday\n    [abbrevmonth] => \n    [monthname] => \n)\n== 2440588\nArray\n(\n    [date] => 1/1/1970\n    [month] => 1\n    [day] => 1\n    [year] => 1970\n    [dow] => 4\n    [abbrevdayname] => Thu\n    [dayname] => Thursday\n    [abbrevmonth] => Jan\n    [monthname] => January\n)\nArray\n(\n    [date] => 12/19/1969\n    [month] => 12\n    [day] => 19\n    [year] => 1969\n    [dow] => 4\n    [abbrevdayname] => Thu\n    [dayname] => Thursday\n    [abbrevmonth] => Dec\n    [monthname] => December\n)\nArray\n(\n    [date] => 4/23/5730\n    [month] => 4\n    [day] => 23\n    [year] => 5730\n    [dow] => 4\n    [abbrevdayname] => Thu\n    [dayname] => Thursday\n    [abbrevmonth] => Tevet\n    [monthname] => Tevet\n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 4\n    [abbrevdayname] => Thu\n    [dayname] => Thursday\n    [abbrevmonth] => \n    [monthname] => \n)\n== 324542846\nArray\n(\n    [date] => 1/12/883856\n    [month] => 1\n    [day] => 12\n    [year] => 883856\n    [dow] => 6\n    [abbrevdayname] => Sat\n    [dayname] => Saturday\n    [abbrevmonth] => Jan\n    [monthname] => January\n)\nArray\n(\n    [date] => 11/20/883837\n    [month] => 11\n    [day] => 20\n    [year] => 883837\n    [dow] => 6\n    [abbrevdayname] => Sat\n    [dayname] => Saturday\n    [abbrevmonth] => Nov\n    [monthname] => November\n)\nArray\n(\n    [date] => 12/13/887605\n    [month] => 12\n    [day] => 13\n    [year] => 887605\n    [dow] => 6\n    [abbrevdayname] => Sat\n    [dayname] => Saturday\n    [abbrevmonth] => Av\n    [monthname] => Av\n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 6\n    [abbrevdayname] => Sat\n    [dayname] => Saturday\n    [abbrevmonth] => \n    [monthname] => \n)\n== 324542847\nArray\n(\n    [date] => 1/13/883856\n    [month] => 1\n    [day] => 13\n    [year] => 883856\n    [dow] => 0\n    [abbrevdayname] => Sun\n    [dayname] => Sunday\n    [abbrevmonth] => Jan\n    [monthname] => January\n)\nArray\n(\n    [date] => 11/21/883837\n    [month] => 11\n    [day] => 21\n    [year] => 883837\n    [dow] => 0\n    [abbrevdayname] => Sun\n    [dayname] => Sunday\n    [abbrevmonth] => Nov\n    [monthname] => November\n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => \n    [abbrevdayname] => \n    [dayname] => \n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 0\n    [abbrevdayname] => Sun\n    [dayname] => Sunday\n    [abbrevmonth] => \n    [monthname] => \n)\n== 9223372036854775807\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 1\n    [abbrevdayname] => Mon\n    [dayname] => Monday\n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 1\n    [abbrevdayname] => Mon\n    [dayname] => Monday\n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => \n    [abbrevdayname] => \n    [dayname] => \n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 1\n    [abbrevdayname] => Mon\n    [dayname] => Monday\n    [abbrevmonth] => \n    [monthname] => \n)\n== -9223372036854775808\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 0\n    [abbrevdayname] => Sun\n    [dayname] => Sunday\n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 0\n    [abbrevdayname] => Sun\n    [dayname] => Sunday\n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => \n    [abbrevdayname] => \n    [dayname] => \n    [abbrevmonth] => \n    [monthname] => \n)\nArray\n(\n    [date] => 0/0/0\n    [month] => 0\n    [day] => 0\n    [year] => 0\n    [dow] => 0\n    [abbrevdayname] => Sun\n    [dayname] => Sunday\n    [abbrevmonth] => \n    [monthname] => \n)\ndays: cal_days_in_month(): Argument #1 ($calendar) must be a valid calendar ID\ntojd: cal_to_jd(): Argument #1 ($calendar) must be a valid calendar ID\n",
        0,
    );
}

#[test]
fn cal_info() {
    super::assert_php(
        r#"<?php
print_r(cal_info());
print_r(cal_info(CAL_GREGORIAN));
print_r(cal_info(CAL_FRENCH));
try {
    cal_info(99999);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"Array
(
    [0] => Array
        (
            [months] => Array
                (
                    [1] => January
                    [2] => February
                    [3] => March
                    [4] => April
                    [5] => May
                    [6] => June
                    [7] => July
                    [8] => August
                    [9] => September
                    [10] => October
                    [11] => November
                    [12] => December
                )

            [abbrevmonths] => Array
                (
                    [1] => Jan
                    [2] => Feb
                    [3] => Mar
                    [4] => Apr
                    [5] => May
                    [6] => Jun
                    [7] => Jul
                    [8] => Aug
                    [9] => Sep
                    [10] => Oct
                    [11] => Nov
                    [12] => Dec
                )

            [maxdaysinmonth] => 31
            [calname] => Gregorian
            [calsymbol] => CAL_GREGORIAN
        )

    [1] => Array
        (
            [months] => Array
                (
                    [1] => January
                    [2] => February
                    [3] => March
                    [4] => April
                    [5] => May
                    [6] => June
                    [7] => July
                    [8] => August
                    [9] => September
                    [10] => October
                    [11] => November
                    [12] => December
                )

            [abbrevmonths] => Array
                (
                    [1] => Jan
                    [2] => Feb
                    [3] => Mar
                    [4] => Apr
                    [5] => May
                    [6] => Jun
                    [7] => Jul
                    [8] => Aug
                    [9] => Sep
                    [10] => Oct
                    [11] => Nov
                    [12] => Dec
                )

            [maxdaysinmonth] => 31
            [calname] => Julian
            [calsymbol] => CAL_JULIAN
        )

    [2] => Array
        (
            [months] => Array
                (
                    [1] => Tishri
                    [2] => Heshvan
                    [3] => Kislev
                    [4] => Tevet
                    [5] => Shevat
                    [6] => Adar I
                    [7] => Adar II
                    [8] => Nisan
                    [9] => Iyyar
                    [10] => Sivan
                    [11] => Tammuz
                    [12] => Av
                    [13] => Elul
                )

            [abbrevmonths] => Array
                (
                    [1] => Tishri
                    [2] => Heshvan
                    [3] => Kislev
                    [4] => Tevet
                    [5] => Shevat
                    [6] => Adar I
                    [7] => Adar II
                    [8] => Nisan
                    [9] => Iyyar
                    [10] => Sivan
                    [11] => Tammuz
                    [12] => Av
                    [13] => Elul
                )

            [maxdaysinmonth] => 30
            [calname] => Jewish
            [calsymbol] => CAL_JEWISH
        )

    [3] => Array
        (
            [months] => Array
                (
                    [1] => Vendemiaire
                    [2] => Brumaire
                    [3] => Frimaire
                    [4] => Nivose
                    [5] => Pluviose
                    [6] => Ventose
                    [7] => Germinal
                    [8] => Floreal
                    [9] => Prairial
                    [10] => Messidor
                    [11] => Thermidor
                    [12] => Fructidor
                    [13] => Extra
                )

            [abbrevmonths] => Array
                (
                    [1] => Vendemiaire
                    [2] => Brumaire
                    [3] => Frimaire
                    [4] => Nivose
                    [5] => Pluviose
                    [6] => Ventose
                    [7] => Germinal
                    [8] => Floreal
                    [9] => Prairial
                    [10] => Messidor
                    [11] => Thermidor
                    [12] => Fructidor
                    [13] => Extra
                )

            [maxdaysinmonth] => 30
            [calname] => French
            [calsymbol] => CAL_FRENCH
        )

)
Array
(
    [months] => Array
        (
            [1] => January
            [2] => February
            [3] => March
            [4] => April
            [5] => May
            [6] => June
            [7] => July
            [8] => August
            [9] => September
            [10] => October
            [11] => November
            [12] => December
        )

    [abbrevmonths] => Array
        (
            [1] => Jan
            [2] => Feb
            [3] => Mar
            [4] => Apr
            [5] => May
            [6] => Jun
            [7] => Jul
            [8] => Aug
            [9] => Sep
            [10] => Oct
            [11] => Nov
            [12] => Dec
        )

    [maxdaysinmonth] => 31
    [calname] => Gregorian
    [calsymbol] => CAL_GREGORIAN
)
Array
(
    [months] => Array
        (
            [1] => Vendemiaire
            [2] => Brumaire
            [3] => Frimaire
            [4] => Nivose
            [5] => Pluviose
            [6] => Ventose
            [7] => Germinal
            [8] => Floreal
            [9] => Prairial
            [10] => Messidor
            [11] => Thermidor
            [12] => Fructidor
            [13] => Extra
        )

    [abbrevmonths] => Array
        (
            [1] => Vendemiaire
            [2] => Brumaire
            [3] => Frimaire
            [4] => Nivose
            [5] => Pluviose
            [6] => Ventose
            [7] => Germinal
            [8] => Floreal
            [9] => Prairial
            [10] => Messidor
            [11] => Thermidor
            [12] => Fructidor
            [13] => Extra
        )

    [maxdaysinmonth] => 30
    [calname] => French
    [calsymbol] => CAL_FRENCH
)
cal_info(): Argument #1 ($calendar) must be a valid calendar ID
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn easter() {
    super::assert_php(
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
        b"1000: 10 10 9 10 \n1500: 29 29 4 29 \n1582: 25 25 28 25 \n1583: 10 20 20 10 \n1752: 8 12 12 8 \n1753: 32 32 32 21 \n1900: 25 25 25 19 \n1970: 8 8 8 23 \n2000: 33 33 33 27 \n2024: 10 10 10 32 \n2077: 21 21 21 15 \nint(7545600)\nint(956473200)\nint(1711868400)\nint(2155791600)\nint(63113841842569200)\neaster_days(): Argument #1 ($year) must be between 1 and 7378697629483820644\neaster_days(): Argument #1 ($year) must be between 1 and 7378697629483820644\neaster_days(): Argument #1 ($year) must be between 1 and 7378697629483820644\neaster_days(): Argument #1 ($year) must be between 1 and 7378697629483820644\nint(7545600)\neaster_date(): Argument #1 ($year) must be a year after 1970 (inclusive)\neaster_date(): Argument #1 ($year) must be a year before 2.000.000.000 (inclusive)\n",
        0,
    );
}

#[test]
fn jd_names() {
    super::assert_php(
        r#"<?php
foreach ([-1000, 0, 1, 2440588, PHP_INT_MAX, PHP_INT_MIN] as $jd) {
    echo "== $jd\n";
    for ($mode = -1; $mode <= 4; $mode++) {
        var_dump(jddayofweek($jd, $mode));
    }
    for ($mode = -1; $mode <= 6; $mode++) {
        var_dump(jdmonthname($jd, $mode));
    }
}
"#,
        r#"== -1000
int(2)
int(2)
string(7) "Tuesday"
string(3) "Tue"
int(2)
int(2)
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
== 0
int(1)
int(1)
string(6) "Monday"
string(3) "Mon"
int(1)
int(1)
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
== 1
int(2)
int(2)
string(7) "Tuesday"
string(3) "Tue"
int(2)
int(2)
string(3) "Nov"
string(3) "Nov"
string(8) "November"
string(3) "Jan"
string(7) "January"
string(0) ""
string(0) ""
string(3) "Nov"
== 2440588
int(4)
int(4)
string(8) "Thursday"
string(3) "Thu"
int(4)
int(4)
string(3) "Jan"
string(3) "Jan"
string(7) "January"
string(3) "Dec"
string(8) "December"
string(5) "Tevet"
string(0) ""
string(3) "Jan"
== 9223372036854775807
int(1)
int(1)
string(6) "Monday"
string(3) "Mon"
int(1)
int(1)
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
== -9223372036854775808
int(0)
int(0)
string(6) "Sunday"
string(3) "Sun"
int(0)
int(0)
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn jd_unix() {
    super::assert_php(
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
        r#"0: 2440587
1: 2440587
86399: 2440588
86400: 2440588
1700000000: 2460263
2147483647: 2465442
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

#[test]
fn jewish() {
    super::assert_php(
        r#"<?php
// Hebrew month names for a common and a leap year.
for ($jd = 347998; $jd < 348010; $jd += 3) {
    echo bin2hex(jdtojewish($jd, true)), "\n";
}
foreach ([[5000, 1], [5001, 1], [5000, 7], [5001, 7], [5000, 13], [5001, 13]] as [$y, $m]) {
    echo "$y/$m ", bin2hex(jdtojewish(jewishtojd($m, 1, $y), true)), "\n";
}
foreach ([0, 2, 4, 8, 14, 15] as $flags) {
    echo $flags, " ", bin2hex(jdtojewish(2452576, true, $flags)), "\n";
}
echo jdtojewish(38245310), "\n";
echo jdtojewish(324542846), "\n";
echo jdtojewish(324542847), "\n";
try {
    echo jdtojewish(1, true), "\n";
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    echo jewishtojd(1, 1, 5000000000), "\n";
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
for ($y = 5995; $y <= 6004; $y++) {
    echo $y, ":", jewishtojd(7, 1, $y), "\n";
}
var_dump(jewishtojd(0, 1, 5764), jewishtojd(14, 1, 5764), jewishtojd(1, 31, 5764));
"#,
        r#"e020faf9f8e920e0
e320faf9f8e920e0
e620faf9f8e920e0
e920faf9f8e920e0
5000/1 e020faf9f8e920e4
5001/1 e020faf9f8e920e4e0
5000/7 e020e0e3f820e12720e4
5001/7 e020e0e3f820e4e0
5000/13 e020e0ece5ec20e4
5001/13 e020e0ece5ec20e4e0
0 ebe120e7f9e5ef20e4faf9f1e2
2 ebe120e7f9e5ef20e427faf9f1e2
4 ebe120e7f9e5ef20e420e0ecf4e9ed20faf9f1e2
8 eb22e120e7f9e5ef20e4faf9f122e2
14 eb22e120e7f9e5ef20e42720e0ecf4e9ed20faf9f122e2
15 eb22e120e7f9e5ef20e42720e0ecf4e9ed20faf9f122e2
2/22/103759
12/13/887605
0/0/0
Year out of range (0-9999)
jewishtojd(): Argument #3 ($year) must be between -2147483648 and 2147483647
5995:2537427
5996:2537810
5997:2538165
5998:2538519
5999:2538904
6000:2539257
6001:2539612
6002:2539996
6003:2540351
6004:2540734
int(0)
int(0)
int(0)
"#
        .as_bytes(),
        0,
    );
}
