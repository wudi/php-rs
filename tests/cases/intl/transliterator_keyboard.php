<?php
// requires: intl

foreach (['accents', 'Any-Publishing', 'Any-Publishing;Any-Accents'] as $id) {
    $t = clone Transliterator::create($id);
    $inverse = $t->createInverse();
    var_dump($t->id, $inverse->id);
    foreach (["e←'→ ←AE→ ←O/→", "é Æ ǻ Θ ʔ", '"hello"  (tm) <==> 1/2 21/2',
              "😀←.→", '😀" 1/2', "1/23"] as $input) {
        var_dump($t->transliterate($input), $inverse->transliterate($input));
        var_dump($t->transliterate($input, 1));
    }
}
var_dump(transliterator_transliterate('Publishing', '1/23', 0, 3));
