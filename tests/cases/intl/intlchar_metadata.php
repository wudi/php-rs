<?php
var_dump(IntlChar::getUnicodeVersion());
foreach ([0x41, 0x37A, 0x3D2, 0x1D2C, 0xD800, 0x10FFFF, 0x11DE0, -1] as $cp) {
    var_dump(IntlChar::charAge($cp), intl_get_error_message());
    var_dump(IntlChar::getFC_NFKC_Closure($cp), intl_get_error_message());
}
foreach ([-1, 0, 0x1000, 0x1001, 0x100A, 0x7000, 0x8000, 0x100001001] as $property) {
    var_dump(IntlChar::getIntPropertyMinValue($property), IntlChar::getIntPropertyMaxValue($property));
}
foreach ([[35, 36], [9, 266], [0x100000009, 10], [36, 36], [0, 1], [-1, 10]] as [$digit, $radix]) {
    var_dump(IntlChar::forDigit($digit, $radix), intl_get_error_code());
}
