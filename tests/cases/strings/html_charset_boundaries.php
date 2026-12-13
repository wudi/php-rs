<?php
// Malformed byte pairs must leave the next valid character available for escaping.
$hints = [
    'UTF-8', 'ISO-8859-1', 'ISO-8859-15', 'CP1252', 'CP1251', 'CP866',
    'KOI8-R', 'BIG5', 'BIG5-HKSCS', 'SJIS', 'GB2312', 'EUC-JP',
];
$boundaries = [
    0, 0x1f, 0x20, 0x22, 0x26, 0x3c, 0x40, 0x7f, 0x80, 0x81,
    0x8e, 0x8f, 0x9f, 0xa0, 0xa1, 0xe0, 0xf0, 0xff,
];
$probes = [];
foreach ($boundaries as $byte) {
    $probes[] = chr($byte) . '<&';
    $probes[] = chr($byte) . "\x80'";
    $probes[] = chr($byte) . "\xff>";
}
$modes = [
    ENT_QUOTES | ENT_SUBSTITUTE, ENT_IGNORE, ENT_DISALLOWED | ENT_SUBSTITUTE | ENT_QUOTES,
    ENT_HTML5 | ENT_SUBSTITUTE | ENT_DISALLOWED,
];
foreach ($hints as $hint) {
    foreach ($modes as $flags) {
        foreach ($probes as $value) {
            echo "$hint/$flags/", bin2hex($value), ' ',
                bin2hex(htmlspecialchars($value, $flags, $hint)), "\n";
        }
    }
}
// Exercise every entry of the generated single-byte maps. Some bytes have
// no Unicode mapping and must pass through even under ENT_DISALLOWED.
$all = implode('', array_map('chr', range(0, 255)));
$singleByte = [
    'ISO-8859-1', 'ISO-8859-15', 'ISO-8859-5', 'CP1252',
    'CP1251', 'CP866', 'KOI8-R', 'MacRoman',
];
foreach ($singleByte as $enc) {
    foreach ([ENT_HTML401, ENT_XML1, ENT_XHTML, ENT_HTML5] as $doc) {
        foreach ([0, ENT_QUOTES, ENT_DISALLOWED | ENT_SUBSTITUTE] as $bits) {
            echo $enc, '/', $doc | $bits, ' ',
                hash('sha256', htmlspecialchars($all, $doc | $bits, $enc)), ' ',
                hash('sha256', htmlentities($all, $doc | $bits, $enc)), "\n";
        }
    }
}
