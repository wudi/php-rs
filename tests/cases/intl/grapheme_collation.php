<?php
foreach ([
    ["é", "e\u{0301}", "en"],
    ["❤", "❤️", "ja_JP-u-ks-identic"],
    ["I", "ı", "tr-u-ks-level1"],
    ["e", "é", "en@colStrength=primary"],
    ["e", "é", "en-u-ks-level2"],
    ["E", "e", "en-u-kc-true-ks-level1"],
    ["a\u{034F}", "a", "en"],
    ["aab", "Ab", "en-u-ks-level1"],
    ["2", "٢", "en-u-kn"],
    ["ä", "a", "de-u-co-search-ks-level1"],
    ["a", "b", "en-u-ks-level1-foo"],
    ["a", "b", "en-u-kr-foo"],
    ["a", "b", "en@colhiraganaquaternary=yes"],
    ["a", "b", "en-u-ks-foo"],
    ["a", "b", "en@colstrength=!!"],
] as [$first, $second, $locale]) {
    var_dump(grapheme_levenshtein($first, $second, 2, 3, 4, $locale));
    var_dump(intl_get_error_code());
}
