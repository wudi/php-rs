<?php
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
