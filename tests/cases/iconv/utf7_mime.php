<?php
// iconv's UTF-7 encoder is libiconv's, not mbstring's: "+" is the only
// special byte (escaped as "+-"), NUL is Base64 data, and the closing "-" is
// written only when the next byte would read back as Base64 data.
foreach (["a", "a+b", "\0", "+", "\u{3042}", "\u{3042}\u{3042}\u{3042}", "\u{3042}-"] as $s) {
    echo bin2hex(iconv("UTF-8", "UTF-7", $s)), "\n";
}

// mime encoding at a few lengths: each encoded word carries its own section
foreach ([1, 2, 3, 4, 5, 6, 20] as $n) {
    foreach (["B", "Q"] as $scheme) {
        echo $scheme, $n, ":", bin2hex(iconv_mime_encode("Subject", str_repeat("\u{3042}", $n), [
            "output-charset" => "UTF-7",
            "scheme" => $scheme,
        ])), "\n";
    }
}

// line wrapping, which splits the value mid-run
foreach ([20, 40, 76] as $ll) {
    echo $ll, ":", bin2hex(iconv_mime_encode("Subject", str_repeat("\u{3042}", 20), [
        "output-charset" => "UTF-7",
        "line-length" => $ll,
    ])), "\n";
}

// names mbstring has and libiconv does not
foreach (["SJIS-mac", "MacJapanese", "UTF7-IMAP", "HTML-ENTITIES", "EUC_JP", "UCS2"] as $cs) {
    $r = @iconv_mime_encode("Subject", "x", ["output-charset" => $cs]);
    echo $cs, ":", $r === false ? "FALSE" : bin2hex($r), "\n";
}
echo bin2hex(iconv("UTF-8", "UNICODE-1-1-UTF-7", "\u{3042}")), "\n";
