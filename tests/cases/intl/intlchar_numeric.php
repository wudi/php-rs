<?php
foreach (["9", "９", "٥", "⅓", "兆", "²", "Z", "ｚ", 0xD800, 0x10FFFF, 0x11DE0, -1] as $cp) {
    var_dump(IntlChar::getNumericValue($cp), IntlChar::getBlockCode($cp), IntlChar::charDigitValue($cp));
    foreach ([2, 10, 36, 37, 266, -246] as $radix) {
        var_dump(IntlChar::digit($cp, $radix), intl_get_error_message());
    }
}
