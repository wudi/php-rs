<?php
foreach (["gc", "G-E_N\tERAL\v CATEGORY", "gc\0ignored", "gc\u{00A0}", "invalid", ""] as $alias) {
    var_dump(IntlChar::getPropertyEnum($alias), intl_get_error_code());
}
foreach ([0, 1, 2, 3, -1, 0x100000001] as $choice) {
    var_dump(IntlChar::getPropertyName(0x1005, $choice), intl_get_error_message());
    var_dump(IntlChar::getPropertyValueName(0x1002, 0, $choice), intl_get_error_message());
    var_dump(IntlChar::getPropertyValueName(0x2000, 62, $choice), intl_get_error_message());
}
foreach (["Ll", "LOWER-CASE LETTER", "Ll\0ignored", "Ll\u{00A0}", "garbage"] as $alias) {
    var_dump(IntlChar::getPropertyValueEnum(0x1005, $alias), intl_get_error_code());
}
