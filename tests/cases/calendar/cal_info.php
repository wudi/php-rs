<?php
print_r(cal_info());
print_r(cal_info(CAL_GREGORIAN));
print_r(cal_info(CAL_FRENCH));
try {
    cal_info(99999);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
