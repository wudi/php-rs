<?php
// requires: intl

foreach (['Fullwidth - halfwidth', 'Halfwidth-Fullwidth', 'Halfwidth-Fullwidth;NFD'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse()->id);
    foreach (["ＡＢＣ！ ￠￣", "ｶﾞｶﾟﾜﾞｦﾞｲﾞｴﾞ", "ガギヷヺヸヹ", "ᄀᆪᄚᄡﾡﾣﾰﾴ", "ｶ\0ﾞ"] as $input) {
        var_dump($t->transliterate($input));
    }
    var_dump($t->transliterate('😀Ａｶﾞ', 1, 5));
    var_dump($t->transliterate('ｶﾞ', 0, 1), $t->transliterate('ｶﾞ', 1, 2));
}
