<?php
foreach (["\u{0345}", "\u{00A0}", "\u{0085}", "\u{2028}", "\u{202F}", "\u{FF21}",
          "\u{2215}", "(", "İ", "I", "ǅ", "\u{1C89}", 0xD800, 0xE000, 0x10FFFF] as $cp) {
    foreach (['charType', 'charDirection', 'isUAlphabetic', 'isalpha', 'isUWhiteSpace',
              'isWhitespace', 'isJavaSpaceChar', 'isIDPart', 'isJavaIDPart',
              'isgraph', 'isprint', 'isxdigit', 'charMirror', 'getBidiPairedBracket',
              'tolower', 'toupper', 'totitle', 'foldCase'] as $method) {
        var_dump(IntlChar::$method($cp));
    }
    var_dump(IntlChar::foldCase($cp, IntlChar::FOLD_CASE_EXCLUDE_SPECIAL_I));
}
