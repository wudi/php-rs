#[test]
fn csv_detection() {
    super::assert_php(
        r#"<?php
$detector = new finfo(FILEINFO_MIME_TYPE);
foreach ([
    "a,b,c\n1,2,3\n",
    "a,b\n1,2\n",
    "a,b,c\n1,2,3\npartial",
    "\"a\nline\",b,c\n\"a\"\"quote\",2,3\n",
    "a,b,c\n1,2\n",
    str_repeat("a,b,c\n", 10) . "mismatched,last\n",
    str_repeat("a,b,c\n", 9) . "mismatched,last\n",
] as $sample) {
    var_dump($detector->buffer($sample));
    var_dump($detector->buffer($sample, FILEINFO_NONE | FILEINFO_RAW));
}
"#,
        r#"string(8) "text/csv"
string(14) "CSV ASCII text"
string(10) "text/plain"
string(10) "ASCII text"
string(8) "text/csv"
string(14) "CSV ASCII text"
string(8) "text/csv"
string(14) "CSV ASCII text"
string(10) "text/plain"
string(10) "ASCII text"
string(8) "text/csv"
string(14) "CSV ASCII text"
string(10) "text/plain"
string(10) "ASCII text"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn early_detectors() {
    super::assert_php(
        r#"<?php
function tarHeader(string $signature): string
{
    $header = str_pad("sample\0", 512, "\0");
    $header = substr_replace($header, str_repeat(' ', 8), 148, 8);
    $header = substr_replace($header, $signature, 257, strlen($signature));
    $sum = array_sum(unpack('C*', $header));
    return substr_replace($header, sprintf("%06o\0 ", $sum), 148, 8);
}

foreach ([
    "{}\n", "{\"value\":1}\n{\"value\":2}\n",
    "name,city,country\nAlice,Paris,France\n", "name,city,country\nAlice,Montréal,Canada\n",
    pack('V', 4) . "ABCD" . pack('V2', 4, 0xffffffff),
    tarHeader(''), tarHeader("ustar\0"), tarHeader("ustar  \0"),
] as $sample) {
    foreach ([
        FILEINFO_NONE, FILEINFO_MIME, FILEINFO_MIME_TYPE,
        FILEINFO_MIME_ENCODING, FILEINFO_EXTENSION,
        FILEINFO_MIME_TYPE | FILEINFO_CONTINUE,
    ] as $flags) {
        var_dump((new finfo($flags))->buffer($sample));
    }
}

foreach (['', 'x', "\0\1\0\2"] as $sample) {
    foreach ([FILEINFO_NONE, FILEINFO_MIME, FILEINFO_MIME_ENCODING, FILEINFO_EXTENSION] as $flags) {
        var_dump((new finfo($flags))->buffer($sample));
    }
}

foreach ([
    ["{}\n", 0x400000], // MAGIC_NO_CHECK_JSON
    ["a,b,c\n1,2,3\n", 0x80000], // MAGIC_NO_CHECK_CSV
    [tarHeader("ustar\0"), 0x2000], // MAGIC_NO_CHECK_TAR
    [pack('V', 4) . "ABCD" . pack('V2', 4, 0xffffffff), 0x800000], // MAGIC_NO_CHECK_SIMH
] as [$sample, $skip]) {
    var_dump((new finfo(FILEINFO_MIME | $skip))->buffer($sample));
}

foreach ([
    ["hello world\n", 0x20000], // MAGIC_NO_CHECK_TEXT
    [tarHeader("ustar\0"), 0x2000 | 0x4000], // MAGIC_NO_CHECK_TAR and MAGIC_NO_CHECK_SOFT
] as [$sample, $skip]) {
    var_dump((new finfo(FILEINFO_MIME | $skip))->buffer($sample));
}
"#,
        r#"string(14) "JSON text data"
string(34) "application/json; charset=us-ascii"
string(16) "application/json"
string(8) "us-ascii"
string(3) "???"
string(32) "application/json\012- text/plain"
string(33) "New Line Delimited JSON text data"
string(38) "application/x-ndjson; charset=us-ascii"
string(20) "application/x-ndjson"
string(8) "us-ascii"
string(3) "???"
string(36) "application/x-ndjson\012- text/plain"
string(14) "CSV ASCII text"
string(26) "text/csv; charset=us-ascii"
string(8) "text/csv"
string(8) "us-ascii"
string(3) "???"
string(24) "text/csv\012- text/plain"
string(28) "CSV Unicode text, UTF-8 text"
string(23) "text/csv; charset=utf-8"
string(8) "text/csv"
string(5) "utf-8"
string(3) "???"
string(24) "text/csv\012- text/plain"
string(14) "SIMH tape data"
string(42) "application/SIMH-tape-data; charset=binary"
string(26) "application/SIMH-tape-data"
string(6) "binary"
string(3) "???"
string(56) "application/SIMH-tape-data\012- application/octet-stream"
string(11) "tar archive"
string(33) "application/x-tar; charset=binary"
string(17) "application/x-tar"
string(6) "binary"
string(3) "tar"
string(70) "application/x-tar\012- application/x-tar\012- application/octet-stream"
string(17) "POSIX tar archive"
string(33) "application/x-tar; charset=binary"
string(17) "application/x-tar"
string(6) "binary"
string(9) "tar/ustar"
string(72) "application/x-tar\012- application/x-ustar\012- application/octet-stream"
string(23) "POSIX tar archive (GNU)"
string(33) "application/x-tar; charset=binary"
string(17) "application/x-tar"
string(6) "binary"
string(8) "tar/gtar"
string(71) "application/x-tar\012- application/x-gtar\012- application/octet-stream"
string(5) "empty"
string(35) "application/x-empty; charset=binary"
string(6) "binary"
string(3) "???"
string(26) "very short file (no magic)"
string(40) "application/octet-stream; charset=binary"
string(6) "binary"
string(3) "???"
string(4) "data"
string(40) "application/octet-stream; charset=binary"
string(6) "binary"
string(3) "???"
string(28) "text/plain; charset=us-ascii"
string(28) "text/plain; charset=us-ascii"
string(35) "application/x-ustar; charset=binary"
string(40) "application/octet-stream; charset=binary"
string(42) "application/octet-stream; charset=us-ascii"
string(40) "application/octet-stream; charset=binary"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn text_encoding() {
    super::assert_php(
        r#"<?php
$description = new finfo(FILEINFO_NONE);
$encoding = new finfo(FILEINFO_MIME_ENCODING);
foreach ([
    "Hello\x85world\n",
    "Caf\xE9\n",
    "Hello\x80world\n",
    "+/v8-Hello\n",
    "\xEF\xBB\xBFHello\n",
    "Caf\xC3\xA9\xE2\x82",
    "Caf\xC3\xA9\xED\xA0",
    "\xFF\xFEA\0\x3D\xD8\0\xDE",
    "\xFE\xFF\0A\xD8\x3D\xDE\0",
    "\xFF\xFE\0\0A\0\0\0",
    "\0\0\xFE\xFF\0\0\0A",
    "\xC8\x85\x93\x93\x96\x25",
    "Hello\0world",
    "first\r\nsecond\rthird\nfourth\x85fifth\r",
    "final carriage return\r",
    "with \x1B[31mcolor and back\bspace\n",
    str_repeat('x', 300),
    str_repeat('x', 301),
    "short\n" . str_repeat('x', 301),
    "\0\0\xFE\xFF\x04\0\0\0",
    "\0\0\xFE\xFF\x80\0\0\0",
    str_repeat('a', 65533) . "\xC3\xA9\xF0\x9F\x98\x80",
] as $input) {
    var_dump($description->buffer($input), $encoding->buffer($input));
}
"#,
        r#"string(41) "ASCII text, with LF, NEL line terminators"
string(8) "us-ascii"
string(13) "ISO-8859 text"
string(10) "iso-8859-1"
string(27) "Non-ISO extended-ASCII text"
string(12) "unknown-8bit"
string(19) "Unicode text, UTF-7"
string(5) "utf-7"
string(35) "Unicode text, UTF-8 (with BOM) text"
string(5) "utf-8"
string(50) "Unicode text, UTF-8 text, with no line terminators"
string(5) "utf-8"
string(39) "ISO-8859 text, with no line terminators"
string(10) "iso-8859-1"
string(66) "Unicode text, UTF-16, little-endian text, with no line terminators"
string(8) "utf-16le"
string(63) "Unicode text, UTF-16, big-endian text, with no line terminators"
string(8) "utf-16be"
string(35) "Unicode text, UTF-32, little-endian"
string(8) "utf-32le"
string(32) "Unicode text, UTF-32, big-endian"
string(8) "utf-32be"
string(54) "Non-ISO extended-ASCII text, with NEL line terminators"
string(12) "unknown-8bit"
string(4) "data"
string(6) "binary"
string(51) "ASCII text, with CRLF, CR, LF, NEL line terminators"
string(8) "us-ascii"
string(36) "ASCII text, with no line terminators"
string(8) "us-ascii"
string(33) "ASCII text, with escape sequences"
string(8) "us-ascii"
string(36) "ASCII text, with no line terminators"
string(8) "us-ascii"
string(64) "ASCII text, with very long lines (301), with no line terminators"
string(8) "us-ascii"
string(38) "ASCII text, with very long lines (301)"
string(8) "us-ascii"
string(32) "Unicode text, UTF-32, big-endian"
string(8) "utf-32be"
string(32) "Unicode text, UTF-32, big-endian"
string(8) "utf-32be"
string(80) "Unicode text, UTF-8 text, with very long lines (65534), with no line terminators"
string(5) "utf-8"
"#
        .as_bytes(),
        0,
    );
}
