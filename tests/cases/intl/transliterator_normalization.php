<?php
// requires: intl

foreach (['nFc', 'Any-NFD', 'Any-NFKC; nFd;', 'Null', 'Any-NFKD'] as $id) {
    foreach ([Transliterator::FORWARD, Transliterator::REVERSE] as $direction) {
        $transliterator = Transliterator::create($id, $direction);
        foreach ([$transliterator, clone $transliterator, $transliterator->createInverse()] as $instance) {
            $input = "😀e\u{301}ﬁ";
            var_dump($instance->id, $instance->transliterate($input, 2, 4));
        }
    }
}
var_dump(transliterator_transliterate('NFKD', 'ﬁ'));

foreach (['Remove', 'Any-Remove', 'Null;Any-Remove', 'Remove;NFKD'] as $id) {
    $transliterator = Transliterator::create($id);
    $copy = clone $transliterator;
    $inverse = $copy->createInverse();
    var_dump($copy->id, $copy->transliterate('😀😁', 1, 3));
    var_dump($copy->transliterate('😀é', 1, 2), intl_get_error_code(), $copy->getErrorMessage());
    var_dump($inverse->id, $inverse->transliterate('😀é', 0, 2));
}
var_dump(transliterator_transliterate('Null', '😀é', 1, 2));

$normalizeThenRemove = Transliterator::create('NFKD;Remove');
var_dump($normalizeThenRemove->transliterate('😀ﬁ', 1, 3), $normalizeThenRemove->getErrorCode());

foreach (['NFD', 'NFKC', 'NFKD;NFC'] as $id) {
    $transliterator = Transliterator::create($id);
    foreach (["𝔘\u{301}", "\u{1d15e}x"] as $input) {
        foreach ([[0, 1], [1, 2], [1, 3]] as [$start, $end]) {
            var_dump($transliterator->transliterate($input, $start, $end), $transliterator->getErrorCode());
        }
    }
}

foreach (['FCD', 'Any-FcC', 'FCD;FCC'] as $id) {
    foreach ([Transliterator::FORWARD, Transliterator::REVERSE] as $direction) {
        $t = clone Transliterator::create($id, $direction);
        var_dump($t->id, $t->createInverse()->id);
        foreach (["éḋ\u{327}é", "A\u{327}\u{30A}", "é\u{334}\u{327}", "\u{344}\u{323}\u{334}\u{344}", "𝅗𝅥\u{327}😀"] as $input) {
            var_dump($t->transliterate($input), $t->transliterate($input, 0, 1));
        }
    }
}
