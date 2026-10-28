<?php
foreach ([-1000, 0, 1, 2440588, PHP_INT_MAX, PHP_INT_MIN] as $jd) {
    echo "== $jd\n";
    for ($mode = -1; $mode <= 4; $mode++) {
        var_dump(jddayofweek($jd, $mode));
    }
    for ($mode = -1; $mode <= 6; $mode++) {
        var_dump(jdmonthname($jd, $mode));
    }
}
