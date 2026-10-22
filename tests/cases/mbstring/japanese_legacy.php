<?php
// Japanese legacy encodings: the characters JIS X 0208, CP932 and JIS X 0213
// disagree on, plus the vendor rows and the JIS X 0213 combining forms.
function hex2($s, $enc) { return bin2hex(mb_convert_encoding($s, "UTF-32BE", $enc)); }
function enc2($cp, $enc) { return bin2hex(@mb_convert_encoding(pack("N", $cp), $enc, "UTF-32BE")); }
mb_substitute_character(0x3f);

$encs = ["SJIS", "CP932", "SJIS-win", "SJIS-2004", "EUC-JP", "eucJP-win", "CP51932", "EUC-JP-2004"];
foreach ([0x5C, 0x7E, 0xA5, 0x203E, 0xAF, 0xFF3C, 0x2225, 0xFF0D, 0xFFE0, 0xFFE1, 0xFFE2] as $cp) {
    $line = sprintf("U+%04X", $cp);
    foreach ($encs as $e) {
        $line .= " " . $e . "=" . enc2($cp, $e);
    }
    echo $line, "\n";
}

// decode side: the same characters in each encoding
foreach ($encs as $e) {
    echo $e, "=", hex2("\x5c\x7e", $e), "\n";
}

// CP932 user area and the vendor rows shared with eucJP-win/CP51932
echo "user=", hex2("\xf0\x40\xf4\x66\xf9\xfc", "CP932"), "\n";
echo "user=", enc2(0xE000, "CP932"), enc2(0xE316, "CP932"), enc2(0xE757, "CP932"), "\n";
echo "ext=", enc2(0x2170, "CP932"), enc2(0xFA54, "CP932"), "\n";
echo "ext=", enc2(0x2460, "eucJP-win"), enc2(0xFFE2, "CP51932"), "\n";
echo "eucwin=", hex2("\x8f\xa2\xb4\x8f\xf3\xf3\xa1\xef", "eucJP-win"), "\n";

// JIS X 0212 rows only exist in EUC-JP and eucJP-win
echo "212=", hex2("\x8f\xa2\xb4", "EUC-JP"), hex2("\x8f\xb2\xac", "EUC-JP"), "\n";
echo "212=", enc2(0xAF, "EUC-JP"), enc2(0x50AA, "EUC-JP"), enc2(0xAF, "eucJP-win"), "\n";

// JIS X 0213: A5/203E, plane 2 and the combining forms
echo "2004=", enc2(0x50AA, "SJIS-2004"), enc2(0x50AA, "EUC-JP-2004"), "\n";
echo "2004=", enc2(0x304B, "SJIS-2004"), enc2(0x309A, "SJIS-2004"), enc2(0x4E00, "EUC-JP-2004"), "\n";
echo "2004=", hex2("\x82\xf5", "SJIS-2004"), hex2("\xa4\xf7", "EUC-JP-2004"), "\n";
echo "2004=", hex2("\xa1\xb1\xa1\xef", "EUC-JP-2004"), "\n";
echo "2004=", enc2(0xE6, "SJIS-2004"), enc2(0x2E9, "EUC-JP-2004"), "\n";
echo "2004=", hex2("\x8f\xa1\xef", "EUC-JP-2004"), hex2("\xf0\x8f", "SJIS-2004"), "\n";

// the round trip holds for a plane 1, a plane 2 and an extension B character
foreach (["SJIS-2004", "EUC-JP-2004"] as $e) {
    foreach ([0x50AA, 0x4E00, 0x2000B] as $cp) {
        $b = mb_convert_encoding(pack("N", $cp), $e, "UTF-32BE");
        echo $e, " ", dechex($cp), " ", bin2hex($b), " ", dechex(unpack("N", mb_convert_encoding($b, "UTF-32BE", $e))[1]), "\n";
    }
}
