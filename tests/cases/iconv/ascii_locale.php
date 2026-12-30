<?php
// requires: iconv
$original = setlocale(LC_CTYPE, '0');
try {
    foreach (['C', 'C.UTF-8', 'de_DE.UTF-8', 'tr_TR.UTF-8', 'C'] as $locale) {
        if (!setlocale(LC_CTYPE, $locale)) continue;
        echo $locale, "\n";
        foreach (['ASCII', 'US-ASCII//IGNORE', 'ASCII//TRANSLIT', 'ASCII//TRANSLIT//IGNORE'] as $target) {
            foreach (["é\0€", "öß", "a\u{0301}α", "A\u{e0001}\u{e007f}B", "İı"] as $text) {
                $bytes = @iconv('UTF-8', $target, $text);
                var_dump($bytes === false ? false : bin2hex($bytes));
            }
        }
    }
    if (ICONV_IMPL === 'glibc' && setlocale(LC_CTYPE, 'C.UTF-8')) {
        // The same filter sees the current locale when the last byte arrives.
        $stream = fopen('php://temp', 'w+');
        stream_filter_append($stream, 'convert.iconv.UTF-8.ASCII//TRANSLIT', STREAM_FILTER_WRITE);
        fwrite($stream, "α\xce");
        setlocale(LC_CTYPE, 'C');
        fwrite($stream, "\xb1");
        rewind($stream);
        var_dump(bin2hex(stream_get_contents($stream)));
        fclose($stream);
    }
} finally {
    if ($original !== false) setlocale(LC_CTYPE, $original);
}
