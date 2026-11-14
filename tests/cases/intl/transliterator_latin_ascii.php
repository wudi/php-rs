<?php
// requires: intl

foreach (['Latin - ASCII', 'ASCII-Latin', 'NFD;Latin-ASCII'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse()->id);
    foreach (["Æé ǻ ﬃ ① ² ½", "Я\u{301}a\u{301}٣\u{301}3\u{301}", "ＡＢ 〇 ∖ ↔",
              "😀a\u{301}", "é\u{e0100}"] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}
