<?php
// requires: intl

foreach (['Hex', 'Any-Hex/Java', 'Any-Hex/C', 'Any-Hex/Unicode', 'Any-Hex/XML',
          'Any-Hex/XML10', 'Any-Hex/Perl'] as $id) {
    $escape = Transliterator::create($id);
    $unescape = (clone $escape)->createInverse();
    $input = "A😀\0";
    $encoded = $escape->transliterate($input);
    var_dump($escape->id, $unescape->id, $encoded, $unescape->transliterate($encoded));
    var_dump($escape->transliterate($input, 1, 2), $escape->getErrorCode());
    var_dump($escape->transliterate($input, 2, 3), $escape->getErrorCode());
}

$unescape = Transliterator::create('Hex-Any');
foreach (['U+１２３Ｆ', '\uD83D\uDE00', '\uD83D', '&#𝟞𝟝;', '&#x41', 'U+110000!U+0041'] as $input) {
    var_dump($unescape->transliterate($input), $unescape->getErrorCode());
}
var_dump(transliterator_transliterate('Hex-Any;NFC', 'U+0065U+0301'));
