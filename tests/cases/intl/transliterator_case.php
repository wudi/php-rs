<?php
// requires: intl

foreach (['upper', 'Any-LoWeR', 'NFD;Lower', 'Upper;Lower', 'Hex-Any;Lower'] as $id) {
    foreach ([Transliterator::FORWARD, Transliterator::REVERSE] as $direction) {
        $t = Transliterator::create($id, $direction);
        var_dump($t->id, (clone $t)->createInverse()->id);
        var_dump($t->transliterate("Straße ﬃ İ ὈΣ𐐀"));
        var_dump($t->transliterate("AΣB", 0, 2));
        var_dump($t->transliterate("AΣB", 1, 2));
        var_dump($t->transliterate("AΣ’B"));
    }
}
foreach (['Lower', 'Upper', 'Upper;Lower', 'Upper;Remove'] as $id) {
    $t = Transliterator::create($id);
    foreach (['𐐀x', '𐐀'] as $input) {
        foreach ([[0, 1], [1, 2]] as [$start, $end]) {
            var_dump($t->transliterate($input, $start, $end), $t->getErrorCode());
        }
    }
}
