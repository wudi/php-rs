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

foreach (['tr-Lower', 'TR-Upper', 'az-Lower', 'az-Upper', 'lt-Lower', 'lt-Upper', 'lt-Upper;NFD'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse(), intl_get_error_code(), intl_get_error_message());
    var_dump(Transliterator::create($id, Transliterator::REVERSE), intl_get_error_code());
    foreach (["I\u{323}\u{307}", "i\u{307}\u{307}", "Į\u{301}", "Ì J\u{301}", "😀Ii", "𐐀I"] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}

foreach (['EL-upper', 'el-Lower', 'NFC;el-Lower', 'el-Upper;NFD'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse(), intl_get_error_code());
    foreach (["ἄ ᾇ ΐ ῗ", "α\u{30B}\u{301}", "α\u{345}\u{345}", "AΣ\u{345}B", "😀ᾇ"] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}

foreach (['Title', 'Any-tiTLe', 'NFD;Title', 'Title;Remove'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse()->id);
    foreach (["ß ǳ ﬃ 123abc", "aΣ ’a", "ÉCOLE can't", "𐐨xyz", "\u{0345}A", " ’AbC"] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}
// Looking backward from sigma can decode the pair at the split start.
var_dump(transliterator_transliterate('Title', '🄰ⁱΣ', 1, 4));

foreach (['nl-Title', 'NL-tiTLE;NFD'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse(), intl_get_error_code());
    foreach (['ijssel ij', 'a’ij', 'a-Ĳ', '😀ij', 'ijij'] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}

foreach (['tr-Title', 'AZ-title', 'lt-Title', 'el-Title;NFC'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse(), intl_get_error_code());
    foreach (["istanbul aİ aI\u{307}", "aJ\u{301}", "aI\u{328}\u{301}", "AΣ\u{345}B", "𐐨ı"] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}
