<?php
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
