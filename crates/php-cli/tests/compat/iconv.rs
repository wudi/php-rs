#[test]
fn target_repertoire() {
    super::Case::new(
        "iconv/target_repertoire.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"string(40) "e9206071756f7465b4202271756f74652220544d"
bool(false)
bool(false)
string(40) "e9206071756f7465b4202271756f74652220544d"
string(28) "6265666f72654555526166746572"
bool(false)
string(40) "e9206071756f7465b4202271756f74652220544d"
string(22) "6265666f72656166746572"
string(22) "6265666f72656166746572"
string(40) "e9206071756f7465b4202271756f74652220544d"
string(28) "6265666f72654555526166746572"
string(22) "6265666f72656166746572"
string(40) "e9206071756f7465b4202271756f74652220544d"
bool(false)
bool(false)
string(40) "e9206071756f7465b4202271756f74652220544d"
string(28) "6265666f72654555526166746572"
bool(false)
string(40) "e9206071756f7465b4202271756f74652220544d"
string(22) "6265666f72656166746572"
string(22) "6265666f72656166746572"
string(40) "e9206071756f7465b4202271756f74652220544d"
string(28) "6265666f72654555526166746572"
string(22) "6265666f72656166746572"
string(4) "2beb"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn ascii_locale() {
    #[cfg(not(target_os = "linux"))]
    let expected: &[u8] = r#"C
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
string(2) "00"
string(0) ""
string(2) "61"
string(4) "4142"
string(0) ""
string(12) "276500455552"
string(8) "226f7373"
bool(false)
bool(false)
string(4) "4969"
string(12) "276500455552"
string(8) "226f7373"
string(2) "61"
string(4) "4142"
string(4) "4969"
C.UTF-8
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
string(2) "00"
string(0) ""
string(2) "61"
string(4) "4142"
string(0) ""
string(12) "276500455552"
string(8) "226f7373"
bool(false)
bool(false)
string(4) "4969"
string(12) "276500455552"
string(8) "226f7373"
string(2) "61"
string(4) "4142"
string(4) "4969"
de_DE.UTF-8
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
string(2) "00"
string(0) ""
string(2) "61"
string(4) "4142"
string(0) ""
string(12) "276500455552"
string(8) "226f7373"
bool(false)
bool(false)
string(4) "4969"
string(12) "276500455552"
string(8) "226f7373"
string(2) "61"
string(4) "4142"
string(4) "4969"
tr_TR.UTF-8
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
string(2) "00"
string(0) ""
string(2) "61"
string(4) "4142"
string(0) ""
string(12) "276500455552"
string(8) "226f7373"
bool(false)
bool(false)
string(4) "4969"
string(12) "276500455552"
string(8) "226f7373"
string(2) "61"
string(4) "4142"
string(4) "4969"
C
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
string(2) "00"
string(0) ""
string(2) "61"
string(4) "4142"
string(0) ""
string(12) "276500455552"
string(8) "226f7373"
bool(false)
bool(false)
string(4) "4969"
string(12) "276500455552"
string(8) "226f7373"
string(2) "61"
string(4) "4142"
string(4) "4969"
"#
    .as_bytes();
    #[cfg(target_os = "linux")]
    let expected: &[u8] = r#"C
bool(false)
bool(false)
bool(false)
string(4) "4142"
bool(false)
string(2) "00"
string(0) ""
string(2) "61"
string(4) "4142"
string(0) ""
string(10) "3f00455552"
string(6) "3f7373"
string(6) "613f61"
string(4) "4142"
string(4) "3f3f"
string(10) "3f00455552"
string(6) "3f7373"
string(6) "613f61"
string(4) "4142"
string(4) "3f3f"
C.UTF-8
bool(false)
bool(false)
bool(false)
string(4) "4142"
bool(false)
string(2) "00"
string(0) ""
string(2) "61"
string(4) "4142"
string(0) ""
string(10) "6500455552"
string(6) "6f7373"
string(4) "613f"
string(4) "4142"
string(4) "4969"
string(10) "6500455552"
string(6) "6f7373"
string(4) "613f"
string(4) "4142"
string(4) "4969"
C
bool(false)
bool(false)
bool(false)
string(4) "4142"
bool(false)
string(2) "00"
string(0) ""
string(2) "61"
string(4) "4142"
string(0) ""
string(10) "3f00455552"
string(6) "3f7373"
string(6) "613f61"
string(4) "4142"
string(4) "3f3f"
string(10) "3f00455552"
string(6) "3f7373"
string(6) "613f61"
string(4) "4142"
string(4) "3f3f"
string(4) "3f61"
"#
    .as_bytes();
    super::Case::new(
        "iconv/ascii_locale.php",
        r#"<?php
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
"#,
    )
    .check(expected,0);
}

#[test]
fn windows_1258_transliteration() {
    #[cfg(not(target_os = "linux"))]
    let expected: &[u8] = r#"C
string(10) "d0e3ec0080"
string(10) "d0e3ec0080"
bool(false)
string(0) ""
string(16) "2d66666c856b487a"
string(16) "2d66666c856b487a"
bool(false)
string(4) "61ec"
bool(false)
string(0) ""
bool(false)
string(4) "4142"
C.UTF-8
string(10) "d0e3ec0080"
string(10) "d0e3ec0080"
bool(false)
string(0) ""
string(16) "2d66666c856b487a"
string(16) "2d66666c856b487a"
bool(false)
string(4) "61ec"
bool(false)
string(0) ""
bool(false)
string(4) "4142"
tr_TR.UTF-8
string(10) "d0e3ec0080"
string(10) "d0e3ec0080"
bool(false)
string(0) ""
string(16) "2d66666c856b487a"
string(16) "2d66666c856b487a"
bool(false)
string(4) "61ec"
bool(false)
string(0) ""
bool(false)
string(4) "4142"
uk_UA.UTF-8
string(10) "d0e3ec0080"
string(10) "d0e3ec0080"
bool(false)
string(0) ""
string(16) "2d66666c856b487a"
string(16) "2d66666c856b487a"
bool(false)
string(4) "61ec"
bool(false)
string(0) ""
bool(false)
string(4) "4142"
C
string(10) "d0e3ec0080"
string(10) "d0e3ec0080"
bool(false)
string(0) ""
string(16) "2d66666c856b487a"
string(16) "2d66666c856b487a"
bool(false)
string(4) "61ec"
bool(false)
string(0) ""
bool(false)
string(4) "4142"
"#
    .as_bytes();
    #[cfg(target_os = "linux")]
    let expected: &[u8] = r#"C
string(10) "d0e3ec0080"
string(10) "d0e3ec0080"
string(14) "6120312f33203f"
string(14) "6120312f33203f"
string(16) "2d66666c856b487a"
string(16) "2d66666c856b487a"
string(6) "61ec3f"
string(6) "61ec3f"
string(12) "796967607965"
string(12) "796967607965"
string(6) "413f42"
string(6) "413f42"
C.UTF-8
string(10) "d0e3ec0080"
string(10) "d0e3ec0080"
string(14) "3f20312f33203f"
string(14) "3f20312f33203f"
string(16) "2d66666c856b487a"
string(16) "2d66666c856b487a"
string(4) "61ec"
string(4) "61ec"
string(6) "3f3f3f"
string(6) "3f3f3f"
string(6) "413f42"
string(6) "413f42"
C
string(10) "d0e3ec0080"
string(10) "d0e3ec0080"
string(14) "6120312f33203f"
string(14) "6120312f33203f"
string(16) "2d66666c856b487a"
string(16) "2d66666c856b487a"
string(6) "61ec3f"
string(6) "61ec3f"
string(12) "796967607965"
string(12) "796967607965"
string(6) "413f42"
string(6) "413f42"
"#
    .as_bytes();
    super::Case::new(
        "iconv/windows_1258_transliteration.php",
        r#"<?php
// requires: iconv
// Direct mappings, expansions, combining marks and unmappable characters.
$original = setlocale(LC_CTYPE, '0');
try {
    foreach (['C', 'C.UTF-8', 'tr_TR.UTF-8', 'uk_UA.UTF-8', 'C'] as $locale) {
        if (!setlocale(LC_CTYPE, $locale)) continue;
        echo $locale, "\n";
        foreach (["Đắ\0€", "α⅓色", "‐ﬄ…㎑", "a\u{0301}\u{0308}", "їґє", "A🙂B"] as $text) {
            foreach (['//TRANSLIT', '//TRANSLIT//IGNORE'] as $mode) {
                $s = @iconv('UTF-8', 'Windows-1258' . $mode, $text);
                var_dump($s === false ? false : bin2hex($s));
            }
        }
    }
} finally {
    if ($original !== false) setlocale(LC_CTYPE, $original);
}
"#,
    )
    .check(expected, 0);
}
