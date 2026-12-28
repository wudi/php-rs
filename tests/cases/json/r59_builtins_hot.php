<?php
// Exercise every option-controlled ASCII escape in both keys and values.
foreach ([0, JSON_HEX_QUOT, JSON_HEX_TAG, JSON_HEX_AMP, JSON_HEX_APOS, 15, JSON_UNESCAPED_SLASHES, JSON_INVALID_UTF8_SUBSTITUTE] as $flags) {
    foreach (["<>", "&", "'", '"', "\\", "/", "\x1f", "\x7f", "\xc2\xa0", "\xff"] as $suffix) {
        $text = '12345678' . $suffix . 'tail';
        $row = [$text => $text, 'ok' => true, 'number' => PHP_INT_MIN, 'empty' => null];
        var_dump(json_encode($row, $flags), json_last_error());
        var_dump(json_encode([$row], $flags), json_last_error());
    }
}
