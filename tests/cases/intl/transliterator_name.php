<?php
// requires: intl

$encode = Transliterator::create('Any-NaMe');
$decode = (clone $encode)->createInverse();
var_dump($decode->id, $decode->createInverse()->id);
foreach (["A😀한一", "\0\u{378}\u{e000}\u{fdd0}"] as $input) {
    $name = $encode->transliterate($input);
    var_dump($name, $decode->transliterate($name));
}
foreach (['\N{LATINSMALLLETTERA}', '\N{latin small letter z}', '\N{bad_\N{BELL}}',
          "\\N\u{200e}{\tBELL\u{85}}", '\N{CJK UNIFIED IDEOGRAPH-00000000004E00}',
          '\N{<lead surrogate-D800>}\N{<trail surrogate-DC00>}', '\N{<lead surrogate-D800>}'] as $input) {
    var_dump($decode->transliterate($input), $decode->getErrorCode());
}
var_dump($encode->transliterate("😀A", 0, 1));
var_dump($encode->transliterate("😀A", 1, 2), $encode->getErrorCode());
var_dump(transliterator_transliterate('Name-Any;NFD', '\N{LATIN CAPITAL LETTER A WITH RING ABOVE}'));
