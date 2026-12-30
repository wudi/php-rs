<?php
// requires: iconv
// Direct mappings, expansions, combining marks and unmappable characters.
$original = setlocale(LC_CTYPE, '0');
try {
    foreach (['C', 'C.UTF-8', 'tr_TR.UTF-8', 'uk_UA.UTF-8', 'C'] as $locale) {
        if (!setlocale(LC_CTYPE, $locale)) continue;
        echo $locale, "\n";
        foreach (["Đắ\0€", "α⅓色", "‐ﬄ…㎑", "a\u{0301}\u{0308}", "їґє", "A🙂B"] as $text) {
            foreach (['//TRANSLIT', '//TRANSLIT//IGNORE'] as $mode) {
                $s = @iconv('UTF-8', 'Windows-1258' . $mode, $text);
                var_dump($s === false ? false : bin2hex($s));
            }
        }
    }
} finally {
    if ($original !== false) setlocale(LC_CTYPE, $original);
}
