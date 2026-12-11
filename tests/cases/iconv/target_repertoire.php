<?php
// requires: iconv

if (PHP_OS_FAMILY !== 'Darwin' || ICONV_IMPL !== 'libiconv') {
    return;
}

foreach (['ISO-8859-1', 'latin1'] as $encoding) {
    foreach (['', '//TRANSLIT', '//IGNORE', '//TRANSLIT//IGNORE'] as $suffix) {
        foreach (["é ‘quote’ “quote” ™", "before€after", "before\u{1F600}after"] as $input) {
            $result = @iconv('UTF-8', $encoding . $suffix, $input);
            var_dump($result === false ? false : bin2hex($result));
        }
    }
}

$cp850 = iconv('UTF-8', 'CP850', '├ë');
$latin1 = iconv('CP850', 'ISO-8859-1', $cp850);
var_dump($latin1 === false ? false : bin2hex($latin1));
