<?php
// requires: intl

foreach (['Hiragana-Katakana', 'Katakana - Hiragana', 'Halfwidth-Fullwidth;Katakana-Hiragana'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse()->id);
    foreach (["Ａa\u{301}①ｶﾞ ゛゜ ヷヸヹヺ", 'カーー ヷー カ😀ー', 'ゕゖ ゟヿ', '😀ｶﾞあー'] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
    var_dump($t->transliterate('カーー', 1, 3));
}
