<?php
foreach (['strtolower', 'strtoupper'] as $fn) {
    foreach (['abcd', 'ABCD', "!?\x80\xff"] as $piece) {
        $s = str_repeat($piece, 3);
        $v = $fn(string: $s);
        debug_zval_dump($s, $v);
        $v[3] = '.';
        var_dump($v, $s);
    }
}
foreach ([0, 1, 3, 4, 7, 8, 9, 15, 16, 17, 63] as $n) {
    $s = str_repeat('.', $n);
    foreach (['/', '"', '\\', '<', '&', "'", "\x00", "\x1f", "\x7f", "\x80", 'é'] as $ch) {
        $text = $s . $ch . $s;
        foreach ([0, JSON_HEX_TAG | JSON_HEX_APOS | JSON_HEX_AMP, JSON_UNESCAPED_SLASHES | JSON_INVALID_UTF8_SUBSTITUTE] as $flags) {
            var_dump(json_encode([-5 => $text, 'plain' => 'text'], $flags), json_last_error());
        }
    }
}

// Exercise each byte position with high-bit neighbors on both sides.
foreach (['strtolower', 'strtoupper'] as $fn) {
    $output = '';
    for ($offset = 0; $offset < 17; ++$offset) {
        $s = str_repeat("\xff", 17);
        for ($byte = 0; $byte < 256; ++$byte) {
            $s[$offset] = chr($byte);
            $output .= $fn(string: $s);
        }
    }
    echo hash('sha256', $output), "\n";
}

if (PHP_INT_SIZE === 8) {
    foreach ([2147483647, PHP_INT_MAX] as $depth) {
        try {
            var_dump(json_decode('[]', false, $depth));
        } catch (ValueError $e) {
            echo $e->getMessage(), "\n";
        }
        try {
            var_dump(json_validate('[]', $depth));
        } catch (ValueError $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
