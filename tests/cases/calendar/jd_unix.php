<?php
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
