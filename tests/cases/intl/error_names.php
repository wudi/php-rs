<?php
foreach ([-129, -128, -1, 0, 1, 31, 32, 0x10000, 0x10100, 0x10200, 0x10300, 0x10400,
          0x10500, 0x105ff, 0x100000001, PHP_INT_MIN, PHP_INT_MAX] as $code) {
    var_dump(intl_error_name($code), intl_is_failure($code));
}
