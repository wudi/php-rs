<?php
foreach ([
    ["éaéaé", "é", "en"],
    ["x\u{094D}क क", "क", "en"],
    ["👩‍👧👩a👩‍👧", "\0", "en"],
    ["cHchh", "ch", "cs"],
    ["éa", "", "en"],
] as [$text, $needle, $locale]) {
    foreach ([-2, -1, 0, 1, 2] as $offset) {
        var_dump(grapheme_strpos($text, $needle, $offset, $locale));
        var_dump(grapheme_strrpos($text, $needle, $offset, $locale));
    }
    var_dump(grapheme_strstr($text, $needle, false, $locale));
    var_dump(grapheme_stristr($text, $needle, true, $locale));
}
