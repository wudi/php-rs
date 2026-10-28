<?php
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
