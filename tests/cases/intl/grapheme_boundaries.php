<?php
foreach (["👩‍👩‍👧‍👦a", "🇺🇸🇨🇦x", "e\u{0301}न\u{094D}द", "x\r\ny",
          "a\xE2\x82b", "\xFFa"] as $text) {
    var_dump(grapheme_strlen($text), intl_get_error_message());
    var_dump(grapheme_substr($text, -2, 1), intl_get_error_message());
    var_dump(array_map('bin2hex', grapheme_str_split($text, 2)));
    foreach ([GRAPHEME_EXTR_COUNT, GRAPHEME_EXTR_MAXBYTES, GRAPHEME_EXTR_MAXCHARS] as $type) {
        $next = 0;
        $part = grapheme_extract($text, 3, $type, 0, $next);
        var_dump($part === false ? false : bin2hex($part), $next);
    }
}
var_dump(grapheme_levenshtein("e\u{0301}👩‍👧", "é👩‍👧", locale: "en"));

// The PHP reference joins leading viramas to the following consonant.
$text = "\u{094D}\u{0915}";
var_dump(grapheme_strlen($text), array_map('bin2hex', grapheme_str_split($text)));
$next = 0;
var_dump(bin2hex(grapheme_extract("क\u{094D}त", 2, GRAPHEME_EXTR_MAXBYTES, 3, $next)), $next);
