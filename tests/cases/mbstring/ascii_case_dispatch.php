<?php
// requires: mbstring
function explicitCase($s, $encoding) {
    return [bin2hex(mb_strtoupper($s, $encoding)), bin2hex(mb_strtolower($s, $encoding))];
}
function implicitCase($s) {
    return [bin2hex(mb_strtoupper($s)), bin2hex(mb_strtolower($s))];
}
$orig = mb_internal_encoding();
foreach (['UTF-8','ISO-8859-9','UTF-16LE','UTF-8'] as $encoding) {
    mb_internal_encoding($encoding);
    foreach (['I', 'i', "Az\0i", "One TWO", "a\0b\0", ""] as $s) {
        for ($i=0; $i<40; ++$i) {
            $a = implicitCase($s);
            $b = explicitCase($s, $encoding);
            if ($a !== $b) echo "different\n";
        }
        echo $encoding, " ", implode(",", $a), " ", implode(",", explicitCase($s, 'UTF-8')), "\n";
    }
}
mb_internal_encoding($orig);
foreach (["straße ΣΟΣ", "x\xffy", "a\0b", "ab'C dZ", "😀 ΑΣ aß"] as $s) {
    echo implode(",", explicitCase($s, 'utf8')), "\n";
    for ($mode = 0; $mode < 8; $mode++) echo bin2hex(mb_convert_case($s, $mode, 'UTF-8')), "\n";
}
try {
    explicitCase('ASCII', 'invalid-charset');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
