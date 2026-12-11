<?php
// requires: iconv

foreach (['Windows-1258', 'CP1258'] as $charset) {
    $bytes = "\xd0\xe3\xec\xf0\xf5\xfd\xfe";
    var_dump(iconv($charset, 'UTF-8', $bytes));
    var_dump(bin2hex(iconv('UTF-8', $charset, 'Đắđơư₫ậ')));
    var_dump(@iconv($charset, 'UTF-8', "A\x81\xec"));
    var_dump(iconv($charset, 'UTF-8//IGNORE', "A\x81\xec"));
    var_dump(@iconv('UTF-8', $charset . '//TRANSLIT', 'h色i'));
}

$charset = 'Windows-1258';
$text = "\xe3\xec" . 'A';
var_dump(iconv_strlen($text, $charset));
var_dump(iconv_strlen('A', $charset));
var_dump(iconv_strlen("\xe9", $charset));
var_dump(bin2hex(iconv_substr("!\xe9", 0, 1, $charset)));
var_dump(bin2hex(iconv_substr($text, 0, 1, $charset)));
var_dump(iconv_strpos($text, 'A', 0, $charset));
var_dump(iconv_strpos('A', 'A', 0, $charset));
var_dump(iconv_mime_decode('=?Windows-1258?Q?=D0=E3=EC?=', 0, 'UTF-8'));
var_dump(iconv_mime_encode('Subject', 'Đắ', [
    'input-charset' => 'UTF-8',
    'output-charset' => $charset,
    'scheme' => 'Q',
]));

$stream = fopen('php://temp', 'w+');
stream_filter_append($stream, 'convert.iconv.CP1258.UTF-8', STREAM_FILTER_WRITE);
fwrite($stream, "\xe3");
fwrite($stream, "\xec");
fflush($stream);
rewind($stream);
var_dump(stream_get_contents($stream));
fclose($stream);
