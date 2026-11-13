<?php
foreach ([0, 65, 0x1A2, 0x378, 0x4E00, 0xAC00, 0xD7A3, 0xD800, 0xE000, 0xFDD0, 0x10FFFF] as $cp) {
    foreach ([-1, 0, 1, 2, 3, 4] as $choice) {
        var_dump(IntlChar::charName($cp, $choice), intl_get_error_code());
    }
}
foreach ([[0x1a1, 0x1a4, 3], [0x377, 0x37c, 2], [0x4e00, 0x4e03, 0], [65, 67, 4]] as [$start, $limit, $choice]) {
    var_dump(IntlChar::enumCharNames($start, $limit, function (...$args) {
        echo json_encode($args), "\n";
        return false;
    }, $choice), intl_get_error_message());
}
foreach ([
    ["Latin_Capital_Letter_A", 0], ["hangul jungseong o-e", 0], ["hangul jungseong oe", 0],
    ["HANGUL SYLLABLE GA", 2], ["CJK UNIFIED IDEOGRAPH-0004E00", 0],
    ["CJK COMPATIBILITY IDEOGRAPH-0F900", 0], ["<UPPERCASE LETTER-00000041>", 2],
    ["<lead surrogate-d800>", 2], ["<unassigned-00000041>", 2], ["LATIN CAPITAL LETTER GHA", 3],
    ["Latin Capital Letter A\0ignored", 0], ["Latin\tCapital Letter A", 0], ["", 0], ["A", 4],
] as [$name, $choice]) {
    var_dump(IntlChar::charFromName($name, $choice), intl_get_error_code());
}
