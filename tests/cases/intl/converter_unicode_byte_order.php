<?php
// requires: intl
foreach (['UTF-16', 'UTF-16BE', 'UTF-16LE', 'UTF-32', 'UTF-32BE', 'UTF-32LE'] as $encoding) {
    $converter = new UConverter($encoding, 'UTF-8');
    echo $converter->getDestinationEncoding(), ' ', $converter->getDestinationType(), "\n";
    foreach (['', "\u{FEFF}A\u{1F600}", "\xED\xA0\x80"] as $text) {
        echo bin2hex($converter->convert($text)), "\n";
    }
    foreach (['feff0041', 'fffe4100', 'd80000', 'd8000041', '0000feff00000041',
        'fffe000041000000', '0000d800', '00110000', '000000'] as $hex) {
        echo bin2hex($converter->convert(hex2bin($hex), true)), "\n";
    }
}

// CESU-8 decoding can produce an isolated UTF-16 surrogate. Encoding it
// uses the destination's substitution bytes.
foreach (['UTF-8' => '?', 'UTF-16' => '??', 'UTF-32' => '????', 'US-ASCII' => '?'] as $encoding => $substitution) {
    foreach (["\xED\xA0\x80", "\xED\xB0\x80", "\xED\xA0\xBD\xED\xB8\x80"] as $cesu8) {
        echo bin2hex(UConverter::transcode($cesu8, $encoding, 'CESU-8', [
            'to_subst' => $substitution,
        ])), "\n";
    }
}

foreach (['UTF-16,version=1', 'UTF-16,version=2', 'UnicodeBig', 'UnicodeLittle'] as $encoding) {
    $converter = new UConverter($encoding, $encoding);
    echo $converter->getSourceEncoding(), ' ', bin2hex($converter->getSubstChars()), "\n";
    echo bin2hex(UConverter::transcode("A\u{1F600}", $encoding, 'UTF-8')), "\n";
    foreach (['', '41', '00410042', 'feff0041', 'fffe4100', 'feffd80000'] as $hex) {
        echo bin2hex(UConverter::transcode(hex2bin($hex), 'UTF-8', $encoding)), "\n";
    }
}

$cesu = new UConverter('CESU-8', 'UTF-8');
echo bin2hex($cesu->convert("\u{1F600}")), "\n";
foreach (['eda080', 'edb080', 'eda0', 'eda080edb080', 'f09f9880', 'f09080', 'c080'] as $hex) {
    $input = hex2bin($hex);
    echo bin2hex($cesu->convert($input, true)), ' ',
        bin2hex(UConverter::transcode($input, 'CESU-8', 'CESU-8')), "\n";
}

foreach (['UTF16_PlatformEndian', 'UTF16_OppositeEndian', 'UTF32_PlatformEndian', 'UTF32_OppositeEndian'] as $alias) {
    foreach (['', ',version=1', ',locale=x,swaplfnl'] as $options) {
        $converter = new UConverter($alias . $options, 'UTF-8');
        echo $converter->getDestinationEncoding(), ' ', $converter->getDestinationType(), ' ',
            bin2hex($converter->convert("A\u{1F600}")), "\n";
    }
}
