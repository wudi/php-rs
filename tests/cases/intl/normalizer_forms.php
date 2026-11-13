<?php
foreach ([
    "Ǻ", "é", "한", "ﬃ", "A\u{00AD}\u{030A}", "\u{FE0F}",
    "\u{FDFA}", "\u{1CCF0}", "\xFF", "\xE2\x82", "a\xFF",
] as $input) {
    foreach ([Normalizer::FORM_D, Normalizer::FORM_KD, Normalizer::FORM_C,
              Normalizer::FORM_KC, Normalizer::FORM_KC_CF] as $form) {
        var_dump(Normalizer::normalize($input, $form), intl_get_error_message());
        var_dump(Normalizer::isNormalized($input, $form), intl_get_error_message());
        var_dump(Normalizer::getRawDecomposition($input, $form), intl_get_error_message());
    }
}
