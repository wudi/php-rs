<?php
// requires: iconv

$original = setlocale(LC_CTYPE, '0');
$text = "α⅓色ắ\0";
foreach (['C.UTF-8', 'C', 'POSIX', 'C.UTF-8'] as $locale) {
    if (setlocale(LC_CTYPE, $locale) === false) {
        continue;
    }
    $charset = 'CP1258';
    echo $locale, "\n";
    var_dump(@iconv('UTF-8', $charset, $text));
    $converted = @iconv('UTF-8', $charset . '//TRANSLIT', $text);
    var_dump($converted === false ? false : bin2hex($converted));
    $converted = @iconv('UTF-8', $charset . '//IGNORE//TRANSLIT', "\xff" . $text);
    var_dump($converted === false ? false : bin2hex($converted));
    $expanded = @iconv('UTF-8', $charset . '//TRANSLIT', str_repeat('⅓', 128));
    var_dump($expanded === false ? false : [strlen($expanded), hash('sha256', $expanded)]);
}

if (ICONV_IMPL === 'glibc' && setlocale(LC_CTYPE, 'C.UTF-8') !== false) {
    $stream = fopen('php://temp', 'w+');
    stream_filter_append($stream, 'convert.iconv.UTF-8.CP1258//TRANSLIT', STREAM_FILTER_WRITE);
    fwrite($stream, 'α');
    setlocale(LC_CTYPE, 'C');
    fwrite($stream, 'α');
    rewind($stream);
    var_dump(bin2hex(stream_get_contents($stream)));
    fclose($stream);
}

if ($original !== false) {
    setlocale(LC_CTYPE, $original);
}
