<?php
// requires: intl
$bytes = implode('', array_map(chr(...), range(0, 255)));
foreach (['ibm-5348_P100-1997', 'latin2', 'CP437', 'ibm-37', 'gsm-03.38-2009'] as $name) {
    $converter = new UConverter('UTF-8', $name);
    $decoded = $converter->convert($bytes);
    echo $converter->getSourceEncoding(), ' ', $converter->getSourceType(), ' ';
    echo hash('sha256', $decoded), ' ', hash('sha256', $converter->convert($decoded, true)), "\n";
    echo bin2hex(UConverter::transcode("é☃\u{200B}", $name, 'UTF-8', ['to_subst' => '?'])), "\n";
}
echo bin2hex(UConverter::transcode('€', 'windows-1252', 'UTF-8')), "\n";
var_dump(intl_get_error_code(), intl_get_error_message());

foreach (['ibm-37,swaplfnl', 'ibm-37-s390', 'ibm-37,swaplfnl=0',
    'ibm-37,SWAPLFNL', 'ibm-273_P100-1995,swaplfnl', 'CP437,swaplfnl'] as $name) {
    $converter = new UConverter('UTF-8', $name);
    $copy = clone $converter;
    echo $copy->getSourceEncoding(), ' ', bin2hex($copy->convert("\x25\x15")), ' ',
        bin2hex($copy->convert("\n\u{85}", true)), "\n";
}
