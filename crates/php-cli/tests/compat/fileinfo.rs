#[test]
fn annotations() {
    super::Case::new("fileinfo/annotations.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-annotation-magic');
$file = tempnam(sys_get_temp_dir(), 'fileinfo-annotation-data');
try {
    file_put_contents($magic, <<<'MAGIC'
0 string/b HEAD header
!:mime application/x-${x?program:document}
!:ext head/header
!:apple ABCDWXYZ
0 string/b TAIL ${x?executable:ordinary} payload
!:mime application/x-${q?unsupported:fallback}
MAGIC
    );
    foreach (['HEAD', 'TAIL'] as $marker) {
        file_put_contents($file, $marker . "\0x");
        foreach ([0644, 0755] as $mode) {
            chmod($file, $mode);
            clearstatcache(true, $file);
            foreach ([FILEINFO_NONE, FILEINFO_MIME, FILEINFO_EXTENSION, 0x800, 0x800 | FILEINFO_EXTENSION | FILEINFO_MIME_TYPE] as $flags) {
                $detector = new finfo($flags, $magic);
                var_dump($detector->file($file));
            }
        }
    }
} finally {
    unlink($magic);
    unlink($file);
}
"#)
        .check(r#"string(6) "header"
string(38) "application/x-document; charset=binary"
string(11) "head/header"
string(8) "ABCDWXYZ"
string(8) "ABCDWXYZ"
string(6) "header"
string(37) "application/x-program; charset=binary"
string(11) "head/header"
string(8) "ABCDWXYZ"
string(8) "ABCDWXYZ"
string(16) "ordinary payload"
string(55) "application/x-${q?unsupported:fallback}; charset=binary"
string(3) "???"
string(8) "UNKNUNKN"
string(39) "application/x-${q?unsupported:fallback}"
string(18) "executable payload"
string(55) "application/x-${q?unsupported:fallback}; charset=binary"
string(3) "???"
string(8) "UNKNUNKN"
string(39) "application/x-${q?unsupported:fallback}"
"#.as_bytes(), 0);
}

#[test]
fn cdf_master_sat() {
    super::Case::new("fileinfo/cdf_master_sat.php", super::shared::FILEINFO_CDF_MASTER_SAT)
        .check(r#"string(61) "Composite Document File V2 Document, Cannot read section info"
string(51) "Composite Document File V2 Document, Can't read SAT"
string(51) "Composite Document File V2 Document, Can't read SAT"
string(52) "Hancom HWP (Hangul Word Processor) file, version 5.0"
string(61) "Composite Document File V2 Document, Cannot read section info"
string(61) "Composite Document File V2 Document, Cannot read section info"
string(26) "CDFV2 Microsoft PowerPoint"
string(275) "Composite Document File V2 Document, Little Endian, Os: Windows, Version 6.1, Code page: 1252, Title: Title, Subject: Sub, Author: 1.25, Keywords: -2.5, Total Editing Time: 01:01, Number of Pages: -42, Number of Words: 4294967295, Name of Creating Application: Microsoft Word"
string(18) "application/msword"
string(61) "Composite Document File V2 Document, Cannot read section info"
string(25) "application/x-ole-storage"
string(61) "Composite Document File V2 Document, Cannot read section info"
string(25) "application/x-ole-storage"
string(61) "Composite Document File V2 Document, Cannot read section info"
string(25) "application/x-ole-storage"
string(137) "Composite Document File V2 Document, Little Endian, Os: Windows, Version 6.1Composite Document File V2 Document, Cannot read section info"
string(25) "application/x-ole-storage"
string(275) "Composite Document File V2 Document, Little Endian, Os: Windows, Version 6.1, Code page: 1252, Title: Title, Subject: Sub, Author: 1.25, Keywords: -2.5, Total Editing Time: 01:01, Number of Pages: -42, Number of Words: 4294967295, Name of Creating Application: Microsoft Word"
string(18) "application/msword"
"#.as_bytes(), 0);
}

#[test]
fn cdf_short_stream() {
    super::Case::new(
        "fileinfo/cdf_short_stream.php",
        super::shared::FILEINFO_CDF_SHORT_STREAM,
    )
    .check(
        r#"string(52) "Hancom HWP (Hangul Word Processor) file, version 5.0"
string(52) "Hancom HWP (Hangul Word Processor) file, version 5.0"
string(17) "application/x-hwp"
string(17) "application/x-hwp"
string(61) "Composite Document File V2 Document, Cannot read section info"
string(61) "Composite Document File V2 Document, Cannot read section info"
string(25) "application/x-ole-storage"
string(25) "application/x-ole-storage"
string(61) "Composite Document File V2 Document, Cannot read short stream"
string(61) "Composite Document File V2 Document, Cannot read short stream"
string(25) "application/x-ole-storage"
string(25) "application/x-ole-storage"
string(61) "Composite Document File V2 Document, Cannot read section info"
string(61) "Composite Document File V2 Document, Cannot read section info"
string(25) "application/x-ole-storage"
string(25) "application/x-ole-storage"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn compiled_database() {
    super::Case::new(
        "fileinfo/compiled_database.php",
        r#"<?php
function magicWord(int $value, bool $bigEndian): string
{
    return pack($bigEndian ? 'N' : 'V', $value);
}

function magicRecord(bool $bigEndian): string
{
    $record = str_repeat("\0", 432);
    $record[2] = "\x20"; // Binary rule.
    $record[4] = '=';
    $record[6] = "\x04"; // Native-order long.
    $record = substr_replace($record, magicWord(2, $bigEndian), 12, 4);
    $record = substr_replace($record, pack($bigEndian ? 'J' : 'P', 0x12345678), 32, 8);
    $record = substr_replace($record, 'compiled rule', 160, 13);
    return substr_replace($record, 'application/x-compiled-test', 224, 27);
}

$path = tempnam(sys_get_temp_dir(), 'finfo-mgc');
try {
    foreach ([false, true] as $bigEndian) {
        $header = pack($bigEndian ? 'N4' : 'V4', 0xf11e041c, 19, 1, 0);
        $data = str_pad($header, 432, "\0") . magicRecord($bigEndian);
        file_put_contents($path, $data);
        foreach ([FILEINFO_NONE, FILEINFO_MIME_TYPE] as $flags) {
            $detector = new finfo($flags, $path);
            var_dump($detector->buffer("AB" . pack('L', 0x12345678)));
            var_dump($detector->buffer("AB" . pack('L', 0x12345679)));
        }
    }
} finally {
    unlink($path);
}
"#,
    )
    .check(
        r#"string(13) "compiled rule"
string(4) "data"
string(27) "application/x-compiled-test"
string(24) "application/octet-stream"
string(13) "compiled rule"
string(4) "data"
string(27) "application/x-compiled-test"
string(24) "application/octet-stream"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn compiled_header_fallback() {
    super::Case::new("fileinfo/compiled_header_fallback.php", super::shared::FILEINFO_COMPILED_HEADER_FALLBACK)
        .check(b"string(8) \"fallback\"\nstring(8) \"fallback\"\nstring(8) \"fallback\"\nstring(8) \"fallback\"\n", 0);
}

#[test]
fn continuation_offsets() {
    super::Case::new(
        "fileinfo/continuation_offsets.php",
        r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-rule-offset');
try {
    foreach ([
        ['byte =1', "\x01MARK"],
        ['beshort =1', "\0\x01MARK"],
        ['lelong =1', "\x01\0\0\0MARK"],
        ['lequad =1', pack('P', 1) . 'MARK'],
        ['string/b ABC', "ABCMARK\0x"],
        ['pstring ABC', "\x03ABCMARK"],
        ['search/8/b ABC', "\0xABCMARK"],
        ['search/8/sb ABC', "\0xABCMARK"],
        ['regex/8/b ABC', "\0xABCMARK"],
        ['regex/8/sb ABC', "\0xABCMARK"],
        ['regex/5/b ABC', "\0xABCMARK"],
        ['regex/4/b ABC', "\0xABCMARK"],
        ['regex/12/bc (AB)(C)', "\0xabcMARK"],
        ['regex/12/sbc (AB)(C)', "\0xabcMARK"],
        ['regex/12/b (?=ABC)', "\0xABCMARK"],
        ['regex/12/b !ABC', "\0xDEFMARK"],
        ['regex/9/b ^ABC$', "\0x\r\nABC\nMARK"],
        ["der int1=x", "\x02\x01\x2aMARK"],
    ] as [$rule, $sample]) {
        file_put_contents($magic, "0 $rule root\n>&0 string MARK next\n>&0 string ABC start\n");
        var_dump((new finfo(FILEINFO_NONE, $magic))->buffer($sample));
    }
} finally {
    unlink($magic);
}
"#,
    )
    .check(
        r#"string(9) "root next"
string(9) "root next"
string(9) "root next"
string(9) "root next"
string(9) "root next"
string(9) "root next"
string(9) "root next"
string(10) "root start"
string(9) "root next"
string(10) "root start"
string(9) "root next"
string(4) "data"
string(9) "root next"
string(4) "root"
string(10) "root start"
string(4) "root"
string(4) "data"
string(4) "root"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn continuations() {
    super::Case::new("fileinfo/continuations.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-cont');
try {
    file_put_contents($magic, <<<'MAGIC'
0 string/b HEAD header
>4 byte =1 one
>>5 byte =2 nested
>>>6 byte =3 deep
>>5 default x fallback
>4 default x neither
>4 clear x
>4 default x reset
>4 byte !9 not-nine
>4 use named
0 name named
>0 byte =1 named-one
>1 byte =2 named-two
0 string/b ELSE other
>4 if byte =1 conditional-one
>4 elif byte =2 conditional-two
>4 else byte x conditional-other
MAGIC
    );
    foreach ([FILEINFO_NONE, FILEINFO_CONTINUE, FILEINFO_MIME_TYPE] as $flags) {
        $detector = new finfo($flags, $magic);
        foreach (["HEAD\x01\x02\x03", "HEAD\x01\x07\x03", "HEAD\x09\0", "HEAD\0", "ELSE\x01\0", "ELSE\x02\0", "ELSE\x03\0"] as $sample) {
            var_dump($detector->buffer($sample));
        }
    }
} finally {
    unlink($magic);
}
"#)
        .check(r#"string(57) "header one nested deep reset not-nine named-one named-two"
string(44) "header one fallback reset not-nine named-one"
string(20) "header neither reset"
string(29) "header neither reset not-nine"
string(21) "other conditional-one"
string(21) "other conditional-two"
string(23) "other conditional-other"
string(67) "header one nested deep reset not-nine named-one named-two\012- data"
string(54) "header one fallback reset not-nine named-one\012- data"
string(30) "header neither reset\012- data"
string(73) "header neither reset not-nine\012- , ASCII text, with no line terminators"
string(31) "other conditional-one\012- data"
string(31) "other conditional-two\012- data"
string(33) "other conditional-other\012- data"
string(24) "application/octet-stream"
string(24) "application/octet-stream"
string(24) "application/octet-stream"
string(10) "text/plain"
string(24) "application/octet-stream"
string(24) "application/octet-stream"
string(24) "application/octet-stream"
"#.as_bytes(), 0);
}

#[test]
fn database_directives() {
    super::Case::new(
        "fileinfo/database_directives.php",
        r##"<?php
$path = tempnam(sys_get_temp_dir(), 'magic-lines');
try {
    foreach ([
        "# comment\n0 string/b SAMPLE valid\n!:mime application/x-sample\n",
        "!:mime application/x-sample\n0 string/b SAMPLE valid\n",
        "0 string/b SAMPLE valid\n!:unknown value\n",
        "0 string/b SAMPLE valid\n!:mime",
        "0 string/b SAMPLE valid\n>0 byte x continuation",
        "# comment\0ignored\n0 string/b SAMPLE valid",
    ] as $data) {
        file_put_contents($path, $data);
        set_error_handler(function ($level, $message) use ($path) {
            echo $level, ' ', str_replace($path, '<magic>', $message), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_MIME_TYPE, $path);
            var_dump($detector === false ? false : finfo_buffer($detector, "SAMPLE\0x"));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($path);
}
"##,
    )
    .check(
        r#"string(20) "application/x-sample"
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
string(24) "application/octet-stream"
string(24) "application/octet-stream"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn database_directory() {
    super::Case::new("fileinfo/database_directory.php", r##"<?php
$directory = tempnam(sys_get_temp_dir(), 'finfo-magic-dir');
unlink($directory);
mkdir($directory);
mkdir("$directory/subdir");
try {
    file_put_contents("$directory/z", "0 string/b OTHER second\n");
    file_put_contents("$directory/a", "# comment\r\n0 string/b SAMPLE first\n");
    file_put_contents("$directory/subdir/ignored", "invalid rule\n");
    $detector = new finfo(FILEINFO_NONE, $directory);
    var_dump($detector->buffer("SAMPLE\0x"), $detector->buffer("OTHER\0x"));

    file_put_contents("$directory/a", "# ignore\0remainder\n0 string/b SAMPLE after-nul");
    $detector = new finfo(FILEINFO_NONE, $directory);
    var_dump($detector->buffer("SAMPLE\0x"));
} finally {
    unlink("$directory/a");
    unlink("$directory/z");
    unlink("$directory/subdir/ignored");
    rmdir("$directory/subdir");
    rmdir($directory);
}
"##)
        .check(r#"
Notice: finfo::__construct(): Read of 8192 bytes failed with errno=21 Is a directory in Standard input code on line 10
string(5) "first"
string(6) "second"

Notice: finfo::__construct(): Read of 8192 bytes failed with errno=21 Is a directory in Standard input code on line 14
string(9) "after-nul"
"#.as_bytes(), 0);
}

#[test]
fn database_escapes() {
    super::Case::new(
        "fileinfo/database_escapes.php",
        r#"<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-escapes');
try {
    foreach ([
        ['a\\ b', "a b"],
        ['a\\tb', "a\tb"],
        ['a\\x4Z', "a\x04Z"],
        ['a\\xZ', "axZ"],
        ['a\\1019', "aA9"],
        ['a\\777b', "a\xffb"],
        ['a\\000b', "a\0b"],
        ['\\!abc', '!abc'],
        [str_repeat('A', 127), str_repeat('A', 127)],
        [str_repeat('A', 128), str_repeat('A', 128)],
    ] as [$token, $bytes]) {
        file_put_contents($path, "0 string/b $token matched\n");
        $detector = @finfo_open(FILEINFO_NONE, $path);
        var_dump($detector === false ? false : finfo_buffer($detector, $bytes . "\0x"));
    }
} finally {
    unlink($path);
}
"#,
    )
    .check(
        r#"string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn database_modifiers() {
    super::Case::new(
        "fileinfo/database_modifiers.php",
        r#"<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-modifiers');
try {
    foreach ([
        ['string/b/c', 'ab', "Ab\0"],
        ['search/4/8/b', 'abc', "xxxxxabc\0"],
        ['search/0', 'abc', "abc\0"],
        ['regex/2/l/b', 'abc', "one\nabc\nthree\0"],
        ['pstring/HJ', 'abc', "\0\x05abc"],
        ['byte~&0xf0UL', '0xef', "\x10\0"],
        ['string/s', 'abc', "abc\0"],
        ['regex/4/W', 'abc', "abc\0"],
        ['bestring16/c', 'abc', "\0a\0b\0c"],
        ['string/H', 'abc', "abc\0"],
        ['string+', 'abc', "abc\0"],
    ] as [$type, $operand, $bytes]) {
        file_put_contents($path, "0 $type $operand matched\n");
        set_error_handler(function ($severity, $message) use ($path) {
            echo $severity, ' ', str_replace($path, '<magic>', rtrim($message, "\n")), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $path);
            var_dump($detector === false ? false : finfo_buffer($detector, $bytes));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($path);
}
"#,
    )
    .check(
        r#"string(7) "matched"
2 finfo_open(): multiple ranges
string(7) "matched"
2 finfo_open(): zero range
2 finfo_open(): missing range; defaulting to 100
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
string(7) "matched"
string(4) "data"
string(7) "matched"
2 finfo_open(): '/s' only allowed on regex and search
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): '/W' not allowed on regex
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): no modifiers allowed for 16-bit strings
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): string modifier `H' invalid
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): invalid string/indirect op: ` '
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn database_numbers() {
    super::Case::new(
        "fileinfo/database_numbers.php",
        r#"<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-numbers');
try {
    foreach ([
        ['byte', '0377Ub', "\xff\0"],
        ['byte', '-1H', "\xff\0"],
        ['beshort', '0x1234uS', "\x12\x34"],
        ['lelong', '0x12345678UL', pack('V', 0x12345678)],
        ['bequad', '0x8000000000000000', pack('J', PHP_INT_MIN)],
        ['befloat', '0x1.8p+0', pack('G', 1.5)],
        ['ledouble', '-1.25e2', pack('e', -125.0)],
        ['byte', '256', "\0\0"],
        ['byte', 'unknown', "\0\0"],
    ] as [$type, $value, $sample]) {
        file_put_contents($path, "0 $type =$value matched\n");
        set_error_handler(function ($severity, $message) use ($path) {
            echo $severity, ' ', str_replace($path, '<magic>', $message), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $path);
            var_dump($detector === false ? false : finfo_buffer($detector, $sample));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($path);
}
"#,
    )
    .check(
        r#"string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
2 finfo_open(): Overflow for numeric type `byte' value 0x100
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): Unparsable number `unknown matched'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn database_offsets() {
    super::Case::new(
        "fileinfo/database_offsets.php",
        r#"<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-offset-syntax');
try {
    foreach (['&0', '&(0.b)', '(0.z)', '(0.b-', '(0.b+(2)', '(0.b', '(none)', 'none'] as $offset) {
        file_put_contents($path, "$offset string/b HEAD matched\n");
        set_error_handler(function ($severity, $message) use ($path) {
            echo $severity, ' ', str_replace($path, '<magic>', $message), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $path);
            var_dump($detector === false ? false : finfo_buffer($detector, "HEAD\0x"));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($path);
}
"#,
    )
    .check(
        r#"2 finfo_open(): relative offset at level 0
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): relative offset at level 0
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): indirect offset type `z' invalid
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): missing ')' in indirect offset
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): missing ')' in indirect offset
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): missing ')' in indirect offset
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): offset `none) string/b HEAD matched' invalid
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): offset `none string/b HEAD matched' invalid
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn database_paths() {
    super::Case::new(
        "fileinfo/database_paths.php",
        r#"<?php
$a = tempnam(sys_get_temp_dir(), 'magic-first');
$b = tempnam(sys_get_temp_dir(), 'magic-second');
try {
    file_put_contents($a, "0 string/b SAMPLE first\n");
    file_put_contents($b, "0 string/b SAMPLE second\n");
    foreach ([null, $a, "$a:$b", "$b:$a", ":$a", "$a::$b", ''] as $paths) {
        putenv($paths === null ? 'MAGIC' : "MAGIC=$paths");
        $detector = @finfo_open(FILEINFO_NONE);
        var_dump($detector === false ? false : finfo_buffer($detector, "SAMPLE\0x"));
    }
    putenv("MAGIC=$b");
    var_dump((new finfo(FILEINFO_NONE, $a))->buffer("SAMPLE\0x"));
} finally {
    putenv('MAGIC');
    unlink($a);
    unlink($b);
}
"#,
    )
    .check(
        r#"string(4) "data"
string(5) "first"
string(5) "first"
string(6) "second"
bool(false)
string(5) "first"
bool(false)
string(5) "first"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn database_rule_body() {
    super::Case::new("fileinfo/database_rule_body.php", r#"<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-rule-body');
try {
    foreach ([
        ["0 dC >1 greater\n", "\x02\0"],
        ["0 u1 <2 less\n", "\x01\0"],
        ["0 d2 &=3 bit-mask\n", pack('s', 3)],
        ["0 uI ==4 equal\n", pack('l', 4)],
        ["0 dL ^=7 xor-mask\n", pack('l', 3)],
        ["0 dQ !9 different\n", pack('q', 1)],
        ["0 u 3 unsigned-long\n", pack('l', 3)],
        ["0 s ABC string-alias\n", "ABC\0"],
        ["0 string x unconditional\n", "\0\0"],
        ["0 string xyz literal-x\n", "xyz\0"],
        ["0 string ABC root\n>3 byte =0 \\b-suffix\n", "ABC\0"],
        ["0 string ABC root\n>3 byte =0 \x08-suffix\n", "ABC\0"],
        ["0 string ABC " . str_repeat('a', 64) . "\n", "ABC\0"],
        ["0 d12 =1 invalid-type\n", "\x01\0"],
        ["0 string ABC root\n>0 name child\n", "ABC\0"],
        [">0 byte x orphan\n", "ABC\0"],
        ["0 string ABC root\n>>>0 byte x skipped-level\n", "ABC\0"],
        ["0 string ABC root\n>0 elif byte x orphan-elif\n", "ABC\0"],
        ["0 string ABC root\n>0 if byte =0 first\n>0 if byte x duplicate-if\n", "ABC\0"],
        ["0 string ABC root\n" . str_repeat(">0 byte x child\n", 11), "ABC\0"],
        ["0 byte =65 letter=%c\n", "A\0"],
        ["0 short x invalid=%c\n", "\0\0"],
        ["0 byte x missing=%\n", "\0\0"],
        ["0 byte x invalid=%ld\n", "\0\0"],
        ["0 byte x too-wide=%1025d\n", "\0\0"],
        ["0 byte x too-many=%d:%d\n", "\0\0"],
        ["0 default x invalid=%s\n", "\0\0"],
        ["0 lequad =4 number=%lld\n", pack('P', 4)],
        ["0 lequad x invalid=%d\n", pack('P', 4)],
        ["0 befloat =1.5 number=%.2f\n", pack('G', 1.5)],
        ["0 string ABC value=%.2s\n", "ABC\0"],
    ] as [$rules, $sample]) {
        file_put_contents($path, $rules);
        set_error_handler(function ($severity, $message) use ($path) {
            echo $severity, ' ', str_replace($path, '<magic>', $message), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $path);
            var_dump($detector === false ? false : finfo_buffer($detector, $sample));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($path);
}
"#)
        .check(r#"string(7) "greater"
string(4) "less"
string(8) "bit-mask"
string(5) "equal"
string(8) "xor-mask"
string(9) "different"
string(13) "unsigned-long"
string(12) "string-alias"
string(13) "unconditional"
string(9) "literal-x"
string(11) "root-suffix"
string(11) "root-suffix"
2 finfo_open(): description `aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' truncated
string(63) "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
2 finfo_open(): type `d12 =1 invalid-type' invalid
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): `name child' entries can only be declared at top level
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): New continuation level 3 is more than one larger than current level 0
string(4) "root"
2 finfo_open(): syntax error: `elif'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): syntax error: `if'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
string(70) "root child child child child child child child child child child child"
string(8) "letter=A"
2 finfo_open(): Printf format is not valid for type `short' in description `invalid=%c'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): Printf format is missing format spec for type `byte' in description `missing=%'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): Printf format is not valid for type `byte' in description `invalid=%ld'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): Printf format is too long for type `byte' in description `too-wide=%1025d'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): Too many format strings (should have at most one) for `byte' with description `too-many=%d:%d'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): No format string for `invalid=%s' with description `default'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
string(8) "number=4"
2 finfo_open(): Printf format is not valid for type `lequad' in description `invalid=%d'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
string(11) "number=1.50"
string(8) "value=AB"
"#.as_bytes(), 0);
}

#[test]
fn database_sort_proxies() {
    super::Case::new("fileinfo/database_sort_proxies.php", super::shared::FILEINFO_DATABASE_SORT_PROXIES)
        .check(r#"string(4) "data"
2 finfo_open(): Unsupported factor_op in default 43
string(25) "group-0 child-0\012- data"
2 finfo_open(): Unsupported factor_op in default 43
string(67) "group-4 child-2\012- group-2 child-1\012- group-0 child-0\012- data"
2 finfo_open(): Unsupported factor_op in default 43
2 finfo_open(): Unsupported factor_op in default 43
2 finfo_open(): Unsupported factor_op in default 43
2 finfo_open(): Unsupported factor_op in default 43
string(368) "group-4 child-2\012- group-4 child-7\012- group-4 child-12\012- group-3 child-9\012- group-3 child-14\012- group-3 child-4\012- group-2 child-6\012- group-2 child-16\012- group-2 child-1\012- group-2 child-11\012- group-1 child-13\012- group-1 child-3\012- group-1 child-8\012- group-0 child-0\012- group-0 child-5\012- group-0 child-10\012- group-0 child-15\012- data"
2 finfo_open(): Unsupported factor_op in default 43
2 finfo_open(): Unsupported factor_op in default 43
2 finfo_open(): Unsupported factor_op in default 43
2 finfo_open(): Unsupported factor_op in default 43
2 finfo_open(): Unsupported factor_op in default 43
string(1424) "group-4 child-12\012- group-4 child-2\012- group-4 child-57\012- group-4 child-22\012- group-4 child-17\012- group-4 child-7\012- group-4 child-37\012- group-4 child-52\012- group-4 child-47\012- group-4 child-42\012- group-4 child-62\012- group-4 child-32\012- group-4 child-27\012- group-3 child-19\012- group-3 child-44\012- group-3 child-49\012- group-3 child-9\012- group-3 child-14\012- group-3 child-4\012- group-3 child-39\012- group-3 child-59\012- group-3 child-64\012- group-3 child-24\012- group-3 child-29\012- group-3 child-54\012- group-3 child-34\012- group-2 child-61\012- group-2 child-1\012- group-2 child-6\012- group-2 child-36\012- group-2 child-56\012- group-2 child-31\012- group-2 child-11\012- group-2 child-41\012- group-2 child-21\012- group-2 child-16\012- group-2 child-51\012- group-2 child-46\012- group-2 child-26\012- group-1 child-33\012- group-1 child-3\012- group-1 child-8\012- group-1 child-13\012- group-1 child-18\012- group-1 child-23\012- group-1 child-28\012- group-1 child-38\012- group-1 child-43\012- group-1 child-48\012- group-1 child-53\012- group-1 child-58\012- group-1 child-63\012- group-0 child-40\012- group-0 child-35\012- group-0 child-0\012- group-0 child-55\012- group-0 child-30\012- group-0 child-25\012- group-0 child-5\012- group-0 child-20\012- group-0 child-60\012- group-0 child-15\012- group-0 child-10\012- group-0 child-45\012- group-0 child-50\012- data"
2 finfo_open(): Unsupported factor_op in default 43
2 finfo_open(): Unsupported factor_op in default 43
2 finfo_open(): Unsupported factor_op in default 43
2 finfo_open(): Unsupported factor_op in default 43
2 finfo_open(): Unsupported factor_op in default 43
string(2861) "group-4 child-102\012- group-4 child-27\012- group-4 child-57\012- group-4 child-52\012- group-4 child-97\012- group-4 child-2\012- group-4 child-32\012- group-4 child-112\012- group-4 child-17\012- group-4 child-92\012- group-4 child-7\012- group-4 child-37\012- group-4 child-72\012- group-4 child-67\012- group-4 child-87\012- group-4 child-122\012- group-4 child-42\012- group-4 child-107\012- group-4 child-12\012- group-4 child-82\012- group-4 child-22\012- group-4 child-47\012- group-4 child-62\012- group-4 child-127\012- group-4 child-77\012- group-4 child-117\012- group-3 child-44\012- group-3 child-74\012- group-3 child-54\012- group-3 child-69\012- group-3 child-59\012- group-3 child-64\012- group-3 child-14\012- group-3 child-114\012- group-3 child-109\012- group-3 child-19\012- group-3 child-4\012- group-3 child-104\012- group-3 child-24\012- group-3 child-124\012- group-3 child-99\012- group-3 child-29\012- group-3 child-94\012- group-3 child-34\012- group-3 child-89\012- group-3 child-39\012- group-3 child-84\012- group-3 child-119\012- group-3 child-9\012- group-3 child-79\012- group-3 child-49\012- group-2 child-16\012- group-2 child-1\012- group-2 child-6\012- group-2 child-11\012- group-2 child-21\012- group-2 child-26\012- group-2 child-31\012- group-2 child-36\012- group-2 child-41\012- group-2 child-46\012- group-2 child-51\012- group-2 child-56\012- group-2 child-61\012- group-2 child-66\012- group-2 child-71\012- group-2 child-76\012- group-2 child-81\012- group-2 child-86\012- group-2 child-91\012- group-2 child-96\012- group-2 child-101\012- group-2 child-106\012- group-2 child-111\012- group-2 child-116\012- group-2 child-121\012- group-2 child-126\012- group-1 child-38\012- group-1 child-78\012- group-1 child-48\012- group-1 child-83\012- group-1 child-43\012- group-1 child-128\012- group-1 child-88\012- group-1 child-8\012- group-1 child-93\012- group-1 child-33\012- group-1 child-123\012- group-1 child-98\012- group-1 child-28\012- group-1 child-103\012- group-1 child-23\012- group-1 child-108\012- group-1 child-18\012- group-1 child-113\012- group-1 child-3\012- group-1 child-63\012- group-1 child-13\012- group-1 child-68\012- group-1 child-58\012- group-1 child-118\012- group-1 child-73\012- group-1 child-53\012- group-0 child-25\012- group-0 child-65\012- group-0 child-105\012- group-0 child-125\012- group-0 child-80\012- group-0 child-120\012- group-0 child-45\012- group-0 child-20\012- group-0 child-10\012- group-0 child-85\012- group-0 child-60\012- group-0 child-40\012- group-0 child-110\012- group-0 child-50\012- group-0 child-90\012- group-0 child-70\012- group-0 child-35\012- group-0 child-0\012- group-0 child-55\012- group-0 child-95\012- group-0 child-15\012- group-0 child-30\012- group-0 child-115\012- group-0 child-75\012- group-0 child-100\012- group-0 child-5\012- data"
"#.as_bytes(), 0);
}

#[test]
fn database_sort_ties() {
    super::Case::new("fileinfo/database_sort_ties.php", super::shared::FILEINFO_DATABASE_SORT_TIES)
        .check(r#"string(58) "same child-0\012- same child-1\012- same child-2\012- data"
string(317) "same child-16\012- same child-1\012- same child-2\012- same child-3\012- same child-4\012- same child-5\012- same child-6\012- same child-7\012- same child-8\012- same child-9\012- same child-10\012- same child-11\012- same child-12\012- same child-13\012- same child-14\012- same child-15\012- same child-0\012- data"
string(621) "same child-32\012- same child-1\012- same child-2\012- same child-3\012- same child-4\012- same child-5\012- same child-6\012- same child-7\012- same child-8\012- same child-9\012- same child-10\012- same child-11\012- same child-12\012- same child-13\012- same child-14\012- same child-15\012- same child-16\012- same child-17\012- same child-18\012- same child-19\012- same child-20\012- same child-21\012- same child-22\012- same child-23\012- same child-24\012- same child-25\012- same child-26\012- same child-27\012- same child-28\012- same child-29\012- same child-30\012- same child-31\012- same child-0\012- data"
"#.as_bytes(), 0);
}

#[test]
fn database_strength() {
    super::Case::new("fileinfo/database_strength.php", r#"<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-strength');
try {
    foreach (['+ 0x20', '- 010', '* 3', '/ 2', '/ 0', '+ 256', '= 1', '+ 2bad'] as $strength) {
        file_put_contents($path, "0 string/b HEAD first\n!:strength $strength\n0 string/b HEAD second\n");
        set_error_handler(function ($severity, $message) use ($path) {
            echo $severity, ' ', str_replace($path, '<magic>', $message), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $path);
            var_dump($detector === false ? false : finfo_buffer($detector, "HEAD\0x"));
        } finally {
            restore_error_handler();
        }
    }
    foreach ([
        "1 string/b HEAD alpha\n1 string/b HEAD zulu\n",
        "1 string/b HEAD root\n>5 byte x first-child\n1 string/b HEAD root\n>5 byte x second-child\n",
        "0 regex/64/b H[EA]AD binary-class\n0 regex/64/b HEAD binary-literal\n",
        "0 search/100/t HEAD text-search\n0 regex/t ^H.A{1}D text-regex\n",
        "0 default x first-default\n0 default x second-default\n",
    ] as $index => $rules) {
        file_put_contents($path, $rules);
        set_error_handler(function ($severity, $message) use ($path) {
            echo $severity, ' ', str_replace($path, '<magic>', $message), "\n";
        });
        try {
            foreach ([FILEINFO_NONE, FILEINFO_CONTINUE] as $flags) {
                $detector = finfo_open($flags, $path);
                var_dump($detector === false ? false : finfo_buffer($detector, $index === 3 ? "HEAD!\n" : "xHEAD!\0"));
            }
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($path);
}
"#)
        .check(r#"string(5) "first"
string(6) "second"
string(5) "first"
string(6) "second"
2 finfo_open(): Cannot have factor op `/' and factor 0
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): Too large factor `256'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): Unknown factor op `='
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): Bad factor `2bad'
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
string(4) "zulu"
string(59) "zulu\012- alpha\012- , ASCII text, with no line terminators"
string(16) "root first-child"
string(83) "root first-child\012- root second-child\012- , ASCII text, with no line terminators"
string(12) "binary-class"
string(76) "binary-class\012- binary-literal\012- , ASCII text, with no line terminators"
string(23) "text-search, ASCII text"
string(23) "text-search, ASCII text"
2 finfo_open(): level 0 "default" did not sort last
string(36) "ASCII text, with no line terminators"
2 finfo_open(): level 0 "default" did not sort last
string(36) "ASCII text, with no line terminators"
"#.as_bytes(), 0);
}

#[test]
fn der_rules() {
    super::Case::new("fileinfo/der_rules.php", super::shared::FILEINFO_DER_RULES).check(
        r#"string(13) "recognized 2a"
string(4) "data"
string(14) "recognized hey"
string(14) "recognized abc"
string(34) "recognized 2026-01-01 12:34:56 GMT"
string(4) "data"
string(13) "recognized 2a"
string(13) "recognized 2a"
string(18) "container child 2a"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn diagnostic_newlines() {
    super::Case::new("fileinfo/diagnostic_newlines.php", super::shared::FILEINFO_DIAGNOSTIC_NEWLINES)
        .check(r#"2 66696e666f5f6f70656e28293a207a65726f2072616e6765
2 66696e666f5f6f70656e28293a206d697373696e672072616e67653b2064656661756c74696e6720746f203130300a
2 66696e666f5f6f70656e28293a204661696c656420746f206c6f6164206d6167696320646174616261736520617420223c6d616769633e22
bool(false)
2 66696e666f5f6f70656e28293a20272f7327206f6e6c7920616c6c6f776564206f6e20726567657820616e64207365617263680a
2 66696e666f5f6f70656e28293a204661696c656420746f206c6f6164206d6167696320646174616261736520617420223c6d616769633e22
bool(false)
2 66696e666f5f6f70656e28293a20272f5727206e6f7420616c6c6f776564206f6e2072656765780a
2 66696e666f5f6f70656e28293a204661696c656420746f206c6f6164206d6167696320646174616261736520617420223c6d616769633e22
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn empty_file() {
    super::Case::new(
        "fileinfo/empty_file.php",
        r#"<?php
$path = tempnam(sys_get_temp_dir(), 'fileinfo-empty');
try {
    foreach ([FILEINFO_NONE, FILEINFO_MIME, FILEINFO_MIME_TYPE, FILEINFO_MIME_ENCODING] as $flags) {
        $detector = new finfo($flags);
        var_dump($detector->file($path), $detector->buffer(''));
    }
    var_dump(mime_content_type($path));
} finally {
    unlink($path);
}
"#,
    )
    .check(
        r#"string(5) "empty"
string(5) "empty"
string(35) "application/x-empty; charset=binary"
string(35) "application/x-empty; charset=binary"
string(19) "application/x-empty"
string(19) "application/x-empty"
string(6) "binary"
string(6) "binary"
string(19) "application/x-empty"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn end_offsets() {
    super::Case::new("fileinfo/end_offsets.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-tail-magic');
$file = tempnam(sys_get_temp_dir(), 'fileinfo-tail-data');
try {
    file_put_contents($magic, "-4 string TAIL trailer match\n!:mime application/x-trailer\n");
    $detector = new finfo(FILEINFO_MIME_TYPE, $magic);
    foreach ([32, 7 * 1024 * 1024 + 32] as $size) {
        foreach (['TAIL', 'MISS'] as $suffix) {
            $stream = fopen($file, 'wb');
            fseek($stream, $size - 4);
            fwrite($stream, $suffix);
            fclose($stream);
            var_dump($detector->file($file));
        }
    }
    var_dump($detector->buffer("sampleTAIL"));
    file_put_contents($magic, "-8 string HEAD header\n>4 string TAIL tail\n0 string/b ROOT root\n>&-2 string OT rewind\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    file_put_contents($file, "prefixHEADTAIL");
    var_dump($detector->file($file));
    var_dump($detector->buffer("ROOT\0x"));
} finally {
    unlink($magic);
    unlink($file);
}
"#)
        .check(r#"string(21) "application/x-trailer"
string(24) "application/octet-stream"
string(21) "application/x-trailer"
string(24) "application/octet-stream"
string(10) "text/plain"
string(11) "header tail"
string(11) "root rewind"
"#.as_bytes(), 0);
}

#[test]
fn eval_tail_views() {
    super::Case::new(
        "fileinfo/eval_tail_views.php",
        super::shared::FILEINFO_EVAL_TAIL_VIEWS,
    )
    .check(
        r#"string(38) "search=[xxABCTAI]
- regex=[ABC]
- data"
string(38) "search=[xxABCTAI]
- regex=[ABC]
- data"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn eval_views() {
    super::Case::new("fileinfo/eval_views.php", super::shared::FILEINFO_EVAL_VIEWS)
        .check(r#"string(96) "header regex=[ABC] regex-next search=[xxABCTAI] search-next word=42417878 named=[ABC] named-next"
string(104) "nested:header regex=[ABC] regex-next search=[xxABCTAI] search-next word=42417878 named=[ABC] named-next "
string(60) "header regex=[ABC] search=[ABC\001] word=1434241 named=[ABC]"
string(8) "der=[2a]"
string(96) "header regex=[ABC] regex-next search=[zzABCTAI] search-next word=42417a7a named=[ABC] named-next"
"#.as_bytes(), 0);
}

#[test]
fn format_boundaries() {
    super::Case::new("fileinfo/format_boundaries.php", super::shared::FILEINFO_FORMAT_BOUNDARIES)
        .with_script()
        .fixture("fileinfo/cdf_master_sat.php", super::shared::FILEINFO_CDF_MASTER_SAT.as_bytes())
        .check(b"string(11) \"value=[255]\"\nstring(11) \"value=[255]\"\nstring(12) \"value=[-128]\"\nstring(12) \"value=[-128]\"\nstring(28) \"value=[18446744073709551615]\"\nstring(28) \"value=[18446744073709551615]\"\nstring(28) \"value=[-9223372036854775808]\"\nstring(28) \"value=[-9223372036854775808]\"\nstring(7) \"value=[\"\nstring(7) \"value=[\"\nstring(9) \"value=[\xff]\"\nstring(9) \"value=[\xff]\"\nstring(12) \"value=[-2.5]\"\nstring(12) \"value=[-2.5]\"\nstring(16) \"value=[     \\00]\"\nstring(16) \"value=[     \x01ab]\"\nstring(31) \"date=[Fri Jan  1 00:00:00 -001]\"\nstring(31) \"date=[Sat Jan  1 00:00:00 0000]\"\nstring(31) \"date=[Fri Dec 31 23:59:59 9999]\"\nstring(25) \"date=[*Invalid datetime*]\"\nstring(25) \"date=[*Invalid datetime*]\"\nstring(122) \"Composite Document File V2 Document, Little Endian, Os: Windows, Version 6.1, Total Editing Time: Thu Jan  1 00:00:00 1970\"\nstring(122) \"Composite Document File V2 Document, Little Endian, Os: Windows, Version 6.1, Total Editing Time: Wed Jan  1 00:00:00 2020\"\nstring(122) \"Composite Document File V2 Document, Little Endian, Os: Windows, Version 6.1, Total Editing Time: *Bad* 0x000000d4098444e5\"\n", 0);
}

#[test]
fn format_limits() {
    super::Case::new("fileinfo/format_limits.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-format-limits');
try {
    foreach ([
        ['byte x padded=%1023d', "\x03\0"],
        ['byte x padded=%1024d', "\x03\0"],
        ['string/b x padded=%1023s', "ABC\0"],
        ['string/b x padded=%1024s', "ABC\0"],
        ['byte x empty=%c', "\0\0"],
        ["byte x empty=%c\n>1 byte x tail=%d", "\0\x03\0"],
    ] as [$rule, $data]) {
        file_put_contents($magic, "0 $rule\n");
        $detector = finfo_open(FILEINFO_RAW, $magic);
        $result = $detector === false ? false : $detector->buffer($data);
        var_dump($result === false ? false : [strlen($result), hash('sha256', $result)]);
    }
} finally {
    unlink($magic);
}
"#)
        .check(r#"
Warning: finfo::buffer(): Failed identify data 0:Output buffer space exceeded 1030+0 in Standard input code on line 14
bool(false)

Warning: finfo::buffer(): Failed identify data 0:Bad magic format `padded=%1024d' (field width too large: 1024) in Standard input code on line 14
bool(false)

Warning: finfo::buffer(): Failed identify data 0:Output buffer space exceeded 1030+0 in Standard input code on line 14
bool(false)

Warning: finfo::buffer(): Failed identify data 0:Bad magic format `padded=%1024s' (field width too large: 1024) in Standard input code on line 14
bool(false)
array(2) {
  [0]=>
  int(6)
  [1]=>
  string(64) "dbd0541ea6c7b99e19125b45ae7975faf7421f02312f44dc658e17c04445c218"
}
array(2) {
  [0]=>
  int(13)
  [1]=>
  string(64) "e62617866e65085b55fae75cdf93ad7191e6700d7287e22400a21813e763bd52"
}
"#.as_bytes(), 0);
}

#[test]
fn guid_octal() {
    super::Case::new(
        "fileinfo/guid_octal.php",
        r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-guid-octal');
try {
    $guid = '00112233-4455-6677-8899-aabbccddeeff';
    $sample = pack('LSS', 0x00112233, 0x4455, 0x6677) . hex2bin('8899aabbccddeeff');
    foreach ([
        ["0 guid $guid guid=%s\n", $sample],
        ["0 guid " . strtoupper($guid) . " guid=%s\n", $sample],
        ["0 guid $guid guid=%s\n", str_repeat("\0", 16)],
        ["0 guid 00112233-4455-6677-8899-aabbccddeefz guid=%s\n", $sample],
        ["0 octal 0755 mode=%s\n", "0755\0"],
        ["0 octal 08 mode=%s\n", "08\0"],
    ] as [$rules, $data]) {
        file_put_contents($magic, $rules);
        $finfo = finfo_open(FILEINFO_NONE, $magic);
        var_dump($finfo === false ? false : finfo_buffer($finfo, $data));
    }
} finally {
    unlink($magic);
}
"#,
    )
    .check(
        r#"string(41) "guid=00112233-4455-6677-8899-AABBCCDDEEFF"
string(41) "guid=00112233-4455-6677-8899-AABBCCDDEEFF"
string(4) "data"
string(4) "data"
string(8) "mode=493"
string(21) "mode=*Invalid number*"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn indirect_offsets() {
    super::Case::new(
        "fileinfo/indirect_offsets.php",
        r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-offset');
try {
    foreach ([
        ['(0.b+3)', "\x0d"],
        ['(0,b+20)', "\xfc"],
        ['(0.S)', pack('n', 16)],
        ['(0.l+(8))', pack('V', 8)],
        ['(0.L/0)', pack('N', 16)],
        ['(0.L*(8))', pack('N', 0xfffffffe)],
        ['(0.L+(200))', pack('N', 16)],
        ['(0.Q)', pack('J', 16)],
        ['(0.I)', pack('N', 16)],
        ['(0.o)', '20'],
        ['(0.o+(8))', '10'],
    ] as [$offset, $header]) {
        file_put_contents($magic, "$offset string MATCH recognized\n");
        $detector = new finfo(FILEINFO_NONE, $magic);
        $data = str_pad($header, 8, "\0") . str_pad(pack('N', 0xfffffffe), 8, "\0") . 'MATCH';
        if ($offset === '(0.l+(8))') {
            $data = substr_replace($data, pack('V', 8), 8, 4);
        }
        var_dump($detector->buffer($data));
    }
    file_put_contents($magic, "0 string/b HEAD header\n>(4.b+8) string MATCH continuation\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    var_dump($detector->buffer("HEAD\x01\0\0\0\0MATCH"));
} finally {
    unlink($magic);
}
"#,
    )
    .check(
        r#"string(10) "recognized"
string(10) "recognized"
string(10) "recognized"
string(10) "recognized"
string(10) "recognized"
string(4) "data"
string(4) "data"
string(10) "recognized"
string(10) "recognized"
string(10) "recognized"
string(10) "recognized"
string(19) "header continuation"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn named_rules() {
    super::Case::new("fileinfo/named_rules.php", r#"<?php
$first = tempnam(sys_get_temp_dir(), 'fileinfo-named-first');
$second = tempnam(sys_get_temp_dir(), 'fileinfo-named-second');
try {
    file_put_contents($first, <<<'MAGIC'
0 string/b HEAD root
>4 use ^outer
>6 byte =3 after
0 name outer
>0 beshort =1 little
>2 use ^inner
0 name inner
>0 byte =3 first-inner
0 string/b MISS
>4 use unknown
MAGIC
    );
    file_put_contents($second, "0 name inner\n>0 byte =3 second-inner\n");
    putenv("MAGIC=$first" . PATH_SEPARATOR . $second);
    foreach ([FILEINFO_NONE, FILEINFO_CONTINUE] as $flags) {
        $detector = @finfo_open($flags);
        foreach (["HEAD\x01\x00\x03", "HEAD\x00\x01\x03", "HEAD\x01\x00\x04", "MISS\0x"] as $sample) {
            var_dump(finfo_buffer($detector, $sample));
        }
    }
} finally {
    putenv('MAGIC');
    unlink($first);
    unlink($second);
}
"#)
        .check(r#"string(22) "root first-inner after"
string(29) "root little first-inner after"
string(4) "root"

Warning: finfo_buffer(): Failed identify data 0:cannot find entry `unknown' in Standard input code on line 23
bool(false)
string(38) "root first-inner\012-  after\012- data"
string(45) "root little first-inner\012-  after\012- data"
string(14) "root\012- data"

Warning: finfo_buffer(): Failed identify data 0:cannot find entry `unknown' in Standard input code on line 23
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn numeric_rules() {
    super::Case::new(
        "fileinfo/numeric_rules.php",
        r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-numeric');
try {
    foreach ([
        ['byte', 'C', '<0', [0x7f, 0x80, 0xff]],
        ['ubyte', 'C', '>127', [0x7f, 0x80, 0xff]],
        ['beshort', 'n', '=-32768', [0x7fff, 0x8000, 0xffff]],
        ['lelong', 'V', '<0', [0x7fffffff, 0x80000000, 0xffffffff]],
        ['bequad', 'J', '<0', [PHP_INT_MIN, -1, PHP_INT_MAX]],
        ['ubequad', 'J', '>0x7fffffffffffffff', [PHP_INT_MIN, -1, PHP_INT_MAX]],
        ['byte', 'C', '&3', [0, 1, 3, 7]],
        ['byte', 'C', '^3', [0, 1, 3, 7]],
        ['ubyte+1', 'C', '=0', [0, 254, 255]],
        ['beshort&255', 'n', '=52', [0x1234, 0x0034, 0x3400]],
        ['melong', 'N', '=0x02010403', [0x01020304, 0x02010403]],
        ['befloat+2', 'G', '=3', [0.0, 1.0, 3.0, NAN]],
        ['ledouble*2', 'e', '=6', [0.0, 3.0, 6.0, INF]],
        ['befloat', 'G', '!0', [-0.0, 0.0, 1.0, NAN, INF, -INF]],
        ['ledouble', 'e', '>0', [-0.0, 0.0, 1.0, NAN, INF, -INF]],
    ] as [$type, $format, $comparison, $samples]) {
        file_put_contents($magic, "0 $type $comparison matched\n");
        $detector = new finfo(FILEINFO_NONE, $magic);
        foreach ($samples as $sample) {
            var_dump($detector->buffer(pack($format, $sample) . "\0\0"));
        }
    }
} finally {
    unlink($magic);
}
"#,
    )
    .check(
        r#"string(4) "data"
string(7) "matched"
string(7) "matched"
string(4) "data"
string(7) "matched"
string(7) "matched"
string(51) "International EBCDIC text, with no line terminators"
string(7) "matched"
string(39) "ISO-8859 text, with no line terminators"
string(51) "International EBCDIC text, with no line terminators"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(51) "International EBCDIC text, with no line terminators"
string(7) "matched"
string(7) "matched"
string(51) "International EBCDIC text, with no line terminators"
string(4) "data"
string(4) "data"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(4) "data"
string(4) "data"
string(4) "data"
string(4) "data"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(4) "data"
string(7) "matched"
string(4) "data"
string(4) "data"
string(7) "matched"
string(36) "ASCII text, with no line terminators"
string(37) "EBCDIC text, with no line terminators"
string(4) "data"
string(7) "matched"
string(4) "data"
string(4) "data"
string(4) "data"
string(4) "data"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(7) "matched"
string(4) "data"
string(4) "data"
string(7) "matched"
string(4) "data"
string(7) "matched"
string(4) "data"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_database() {
    super::Case::new(
        "fileinfo/owned_database.php",
        super::shared::FILEINFO_OWNED_DATABASE,
    )
    .check(
        r#"string(21) "original word 1020304"
string(8) "original"
string(24) "replacement word 1020304"
string(11) "replacement"
string(21) "original word 1020304"
string(8) "original"
string(24) "replacement word 1020304"
string(11) "replacement"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_storage() {
    super::Case::new("fileinfo/owned_storage.php", super::shared::FILEINFO_OWNED_STORAGE)
        .check(b"string(196) \"root l1 l2 l3 l4 l5 l6 l7 l8 l9 l10 l11 l12 l13 l14 l15 l16 l17 l18 l19 l20 l21 l22 l23 l24 l25 l26 l27 l28 l29 l30 l31 l32 l33 l34 l35 l36 l37 l38 l39 l40 l41 l42 l43 l44 l45 l46 l47 l48 restored\"\nstring(214) \"nested: nested: root l1 l2 l3 l4 l5 l6 l7 l8 l9 l10 l11 l12 l13 l14 l15 l16 l17 l18 l19 l20 l21 l22 l23 l24 l25 l26 l27 l28 l29 l30 l31 l32 l33 l34 l35 l36 l37 l38 l39 l40 l41 l42 l43 l44 l45 l46 l47 l48 restored  \"\nstring(16) \"root l1 restored\"\nstring(196) \"root l1 l2 l3 l4 l5 l6 l7 l8 l9 l10 l11 l12 l13 l14 l15 l16 l17 l18 l19 l20 l21 l22 l23 l24 l25 l26 l27 l28 l29 l30 l31 l32 l33 l34 l35 l36 l37 l38 l39 l40 l41 l42 l43 l44 l45 l46 l47 l48 restored\"\nstring(196) \"root l1 l2 l3 l4 l5 l6 l7 l8 l9 l10 l11 l12 l13 l14 l15 l16 l17 l18 l19 l20 l21 l22 l23 l24 l25 l26 l27 l28 l29 l30 l31 l32 l33 l34 l35 l36 l37 l38 l39 l40 l41 l42 l43 l44 l45 l46 l47 l48 restored\"\nstring(214) \"nested: nested: root l1 l2 l3 l4 l5 l6 l7 l8 l9 l10 l11 l12 l13 l14 l15 l16 l17 l18 l19 l20 l21 l22 l23 l24 l25 l26 l27 l28 l29 l30 l31 l32 l33 l34 l35 l36 l37 l38 l39 l40 l41 l42 l43 l44 l45 l46 l47 l48 restored  \"\nstring(16) \"root l1 restored\"\nstring(196) \"root l1 l2 l3 l4 l5 l6 l7 l8 l9 l10 l11 l12 l13 l14 l15 l16 l17 l18 l19 l20 l21 l22 l23 l24 l25 l26 l27 l28 l29 l30 l31 l32 l33 l34 l35 l36 l37 l38 l39 l40 l41 l42 l43 l44 l45 l46 l47 l48 restored\"\nstring(206) \"root l1 l2 l3 l4 l5 l6 l7 l8 l9 l10 l11 l12 l13 l14 l15 l16 l17 l18 l19 l20 l21 l22 l23 l24 l25 l26 l27 l28 l29 l30 l31 l32 l33 l34 l35 l36 l37 l38 l39 l40 l41 l42 l43 l44 l45 l46 l47 l48\n-  restored\n- data\"\nstring(230) \"nested: nested: root l1 l2 l3 l4 l5 l6 l7 l8 l9 l10 l11 l12 l13 l14 l15 l16 l17 l18 l19 l20 l21 l22 l23 l24 l25 l26 l27 l28 l29 l30 l31 l32 l33 l34 l35 l36 l37 l38 l39 l40 l41 l42 l43 l44 l45 l46 l47 l48\n-  restored\n-  \n-  \n- data\"\nstring(26) \"root l1\n-  restored\n- data\"\nstring(206) \"root l1 l2 l3 l4 l5 l6 l7 l8 l9 l10 l11 l12 l13 l14 l15 l16 l17 l18 l19 l20 l21 l22 l23 l24 l25 l26 l27 l28 l29 l30 l31 l32 l33 l34 l35 l36 l37 l38 l39 l40 l41 l42 l43 l44 l45 l46 l47 l48\n-  restored\n- data\"\n", 0);
}

#[test]
fn parser_cursor_bounds() {
    super::Case::new(
        "fileinfo/parser_cursor_bounds.php",
        super::shared::FILEINFO_PARSER_CURSOR_BOUNDS,
    )
    .check(
        r#"string(7) "matched"
2 finfo_open(): missing ')' in indirect offset
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): missing ')' in indirect offset
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
string(4) "data"
2 finfo_open(): missing ')' in indirect offset
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): in_offset `- byte =65 matched' invalid
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): missing ')' in indirect offset
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
string(4) "data"
string(4) "data"
2 finfo_open(): type `x byte =65 matched' invalid
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): offset `+ byte =65 matched' invalid
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): relative offset at level 0
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
string(4) "data"
string(4) "data"
string(4) "data"
string(4) "data"
string(4) "data"
2 finfo_open(): string modifier `/' invalid
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
2 finfo_open(): zero range
2 finfo_open(): missing range; defaulting to 100
2 finfo_open(): Failed to load magic database at "<magic>"
bool(false)
string(4) "data"
string(4) "data"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn recursion_state() {
    super::Case::new("fileinfo/recursion_state.php", super::shared::FILEINFO_RECURSION_STATE)
        .check(r#"depth=3 flags=0
string(8) "root end"
string(4) "leaf"
string(28) "nested:nested:nested:leaf   "

Warning: finfo::buffer(): Failed identify data 0:indirect count (50) exceeded in Standard input code on line 16
bool(false)
string(4) "leaf"
depth=3 flags=32
string(18) "root end\012- data"
string(14) "leaf\012- data"
string(56) "nested:nested:nested:leaf\012-  \012-  \012-  \012- data"

Warning: finfo::buffer(): Failed identify data 0:indirect count (50) exceeded in Standard input code on line 16
bool(false)
string(14) "leaf\012- data"
depth=99 flags=0
string(8) "root end"
string(4) "leaf"
string(28) "nested:nested:nested:leaf   "

Warning: finfo::buffer(): Failed identify data 0:indirect count (50) exceeded in Standard input code on line 16
bool(false)
string(4) "leaf"
depth=99 flags=32
string(18) "root end\012- data"
string(14) "leaf\012- data"
string(56) "nested:nested:nested:leaf\012-  \012-  \012-  \012- data"

Warning: finfo::buffer(): Failed identify data 0:indirect count (50) exceeded in Standard input code on line 16
bool(false)
string(14) "leaf\012- data"
depth=100 flags=0

Warning: finfo::buffer(): Failed identify data 0:root name use count (100) exceeded in Standard input code on line 16
bool(false)
string(4) "leaf"
string(28) "nested:nested:nested:leaf   "

Warning: finfo::buffer(): Failed identify data 0:indirect count (50) exceeded in Standard input code on line 16
bool(false)
string(4) "leaf"
depth=100 flags=32

Warning: finfo::buffer(): Failed identify data 0:root name use count (100) exceeded in Standard input code on line 16
bool(false)
string(14) "leaf\012- data"
string(56) "nested:nested:nested:leaf\012-  \012-  \012-  \012- data"

Warning: finfo::buffer(): Failed identify data 0:indirect count (50) exceeded in Standard input code on line 16
bool(false)
string(14) "leaf\012- data"
"#.as_bytes(), 0);
}

#[test]
fn regex_rules() {
    super::Case::new(
        "fileinfo/regex_rules.php",
        r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-regex');
try {
    foreach ([
        ['regex/64/b', 'a~b', ["a~b\001", "a~x\001"]],
        ['regex/64/b', 'a\\000b', ["xxa\0b", "xxa\0c"]],
        ['regex/64/b', 'a\\Kb', ["zzab\0", "zzac\0"]],
        ['regex/64/b', '(a)(b)', ["zzab\0", "zzac\0"]],
        ['regex/64/b', '!abc', ["zzz\0", "abc\0"]],
    ] as [$type, $pattern, $samples]) {
        file_put_contents($magic, "0 $type $pattern match=[%s]\n");
        $detector = new finfo(FILEINFO_NONE, $magic);
        foreach ($samples as $sample) {
            var_dump($detector->buffer($sample));
        }
    }
} finally {
    unlink($magic);
}
"#,
    )
    .check(
        r#"string(11) "match=[a~b]"
string(4) "data"
string(9) "match=[a]"
string(4) "data"
string(36) "ASCII text, with no line terminators"
string(36) "ASCII text, with no line terminators"
string(10) "match=[ab]"
string(36) "ASCII text, with no line terminators"
string(8) "match=[]"
string(4) "data"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn rule_diagnostics() {
    super::Case::new("fileinfo/rule_diagnostics.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-diagnostics');
try {
    foreach ([
        ["0 befloat &1 invalid\n", pack('G', 1.5) . "\0"],
        ["0 bedouble ^1 invalid\n", pack('E', 1.5) . "\0"],
        ["0 string/b HEAD root\n>4 use absent\n", "HEAD\0\0"],
        ["0 string/b HEAD root\n>4 use ^\n", "HEAD\0\0"],
        ["0 byte =-1 signed\n", "\xff\0"],
        ["0 ubyte >127 unsigned\n", "\xff\0"],
    ] as [$rules, $sample]) {
        file_put_contents($magic, $rules);
        $detector = finfo_open(FILEINFO_NONE, $magic);
        var_dump($detector === false ? false : finfo_buffer($detector, $sample));
    }
} finally {
    unlink($magic);
}
"#)
        .check(r#"
Warning: finfo_buffer(): Failed identify data 0:line 1: cannot happen with float: invalid relation `&' in Standard input code on line 14
bool(false)

Warning: finfo_buffer(): Failed identify data 0:line 1: cannot happen with double: invalid relation `^' in Standard input code on line 14
bool(false)

Warning: finfo_buffer(): Failed identify data 0:root cannot find entry `absent' in Standard input code on line 14
bool(false)

Warning: finfo_buffer(): Failed identify data 0:root cannot find entry `' in Standard input code on line 14
bool(false)
string(6) "signed"
string(8) "unsigned"
"#.as_bytes(), 0);
}

#[test]
fn rule_formatting() {
    super::Case::new("fileinfo/rule_formatting.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-format');
try {
    foreach ([
        ['ledate', 'V', [0, 1, 86400, 0x7fffffff, 0xffffffff]],
        ['leldate', 'V', [0, 1, 86400, 0x7fffffff, 0xffffffff]],
        ['leqdate', 'P', [-1, 0, 86400, 253402300799, PHP_INT_MAX, PHP_INT_MIN]],
        ['lemsdosdate', 'v', [0, 33, 0x5021, 0xffff]],
        ['lemsdostime', 'v', [0, 1, 0x6000, 0xbf7d, 0xffff]],
    ] as [$type, $format, $values]) {
        file_put_contents($magic, "0 $type x value %s\n");
        $detector = new finfo(FILEINFO_NONE, $magic);
        foreach ($values as $value) {
            var_dump($detector->buffer(pack($format, $value)));
        }
    }

    file_put_contents($magic, "0 string/b x value %s\n");
    foreach (["\x01abc\t\x1b", "\x01abc\x85\xff", "abc\0def", "\x01" . str_repeat("\x07", 126)] as $sample) {
        foreach ([FILEINFO_NONE, FILEINFO_RAW] as $flags) {
            var_dump((new finfo($flags, $magic))->buffer($sample));
        }
    }

    foreach ([
        ['byte x signed=%d', "\xff\0"],
        ['ubyte x unsigned=%03u', "\xff\0"],
        ['belong x hex=%08x', "\x12\x34\x56\x78"],
        ['lequad x quad=%lld', pack('P', PHP_INT_MIN)],
        ['befloat x float=%g', pack('G', 1.25)],
        ['ledouble x double=%.2f', pack('e', -2.5)],
        ['string/bT x trimmed=[%s]', "  \x01abc  \nignored"],
        ['regex/32/bT [\ ]+ABC[\ ]+ match=[%s]', "\0   ABC   "],
    ] as [$rule, $sample]) {
        file_put_contents($magic, "0 $rule\n");
        var_dump((new finfo(FILEINFO_NONE, $magic))->buffer($sample));
    }
} finally {
    unlink($magic);
}
"#)
        .check(b"string(30) \"value Thu Jan  1 00:00:00 1970\"\nstring(30) \"value Thu Jan  1 00:00:01 1970\"\nstring(30) \"value Fri Jan  2 00:00:00 1970\"\nstring(30) \"value Tue Jan 19 03:14:07 2038\"\nstring(30) \"value Sun Feb  7 06:28:15 2106\"\nstring(30) \"value Wed Dec 31 16:00:00 1969\"\nstring(30) \"value Wed Dec 31 16:00:01 1969\"\nstring(30) \"value Thu Jan  1 16:00:00 1970\"\nstring(30) \"value Mon Jan 18 19:14:07 2038\"\nstring(30) \"value Sat Feb  6 22:28:15 2106\"\nstring(30) \"value Wed Dec 31 23:59:59 1969\"\nstring(30) \"value Thu Jan  1 00:00:00 1970\"\nstring(30) \"value Fri Jan  2 00:00:00 1970\"\nstring(30) \"value Fri Dec 31 23:59:59 9999\"\nstring(24) \"value *Invalid datetime*\"\nstring(24) \"value *Invalid datetime*\"\nstring(20) \"value Sun, ? 00 1980\"\nstring(22) \"value Sun, Jan 01 1980\"\nstring(22) \"value Sun, Jan 01 2020\"\nstring(20) \"value Sun, ? 31 2107\"\nstring(14) \"value 00:00:00\"\nstring(14) \"value 00:00:02\"\nstring(14) \"value 12:00:00\"\nstring(14) \"value 23:59:58\"\nstring(14) \"value 31:63:62\"\nstring(21) \"value \\001abc\\011\\033\"\nstring(12) \"value \x01abc\t\x1b\"\nstring(18) \"value \\001abc\\205\xff\"\nstring(12) \"value \x01abc\x85\xff\"\nstring(9) \"value abc\"\nstring(9) \"value abc\"\nstring(514) \"value \\001\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\\007\"\nstring(133) \"value \x01\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\x07\"\nstring(9) \"signed=-1\"\nstring(12) \"unsigned=255\"\nstring(12) \"hex=12345678\"\nstring(25) \"quad=-9223372036854775808\"\nstring(10) \"float=1.25\"\nstring(12) \"double=-2.50\"\nstring(17) \"trimmed=[\\001abc]\"\nstring(11) \"match=[ABC]\"\n", 0);
}

#[test]
fn rule_groups() {
    super::Case::new("fileinfo/rule_groups.php", r#"<?php
$first = tempnam(sys_get_temp_dir(), 'fileinfo-first');
$second = tempnam(sys_get_temp_dir(), 'fileinfo-second');
try {
    file_put_contents($first, "0 string/b HEAD first\n0 string/b WRAP\n>4 indirect x nested: \n");
    file_put_contents($second, "0 string/b HEAD second\n");
    putenv("MAGIC=$first" . PATH_SEPARATOR . $second);
    foreach ([FILEINFO_NONE, FILEINFO_CONTINUE, FILEINFO_CONTINUE | FILEINFO_RAW] as $flags) {
        $detector = @finfo_open($flags);
        foreach (["HEAD\0x", "WRAPHEAD\0x", "WRAPMISS\0x", "MISS\0x"] as $sample) {
            var_dump(finfo_buffer($detector, $sample));
        }
    }
} finally {
    putenv('MAGIC');
    unlink($first);
    unlink($second);
}
"#)
        .check(b"string(5) \"first\"\nstring(14) \"nested: first \"\nstring(4) \"data\"\nstring(4) \"data\"\nstring(27) \"first\\012- second\\012- data\"\nstring(30) \"nested: first\\012-  \\012- data\"\nstring(4) \"data\"\nstring(4) \"data\"\nstring(21) \"first\n- second\n- data\"\nstring(24) \"nested: first\n-  \n- data\"\nstring(4) \"data\"\nstring(4) \"data\"\n", 0);
}

#[test]
fn special_files() {
    super::Case::new(
        "fileinfo/special_files.php",
        r#"<?php
if (PHP_OS_FAMILY === 'Windows') {
    return;
}

foreach ([FILEINFO_NONE, FILEINFO_MIME_TYPE, FILEINFO_MIME_ENCODING, FILEINFO_MIME,
          FILEINFO_APPLE, FILEINFO_EXTENSION] as $flags) {
    var_dump((new finfo($flags))->file('/dev/null'));
}

$path = tempnam(sys_get_temp_dir(), 'finfo-local');
unlink($path);
$socket = stream_socket_server('unix://' . $path);
try {
    set_error_handler(function ($severity, $message) use ($path) {
        echo str_replace($path, '<socket>', $message), "\n";
    });
    try {
        var_dump((new finfo())->file($path), mime_content_type($path));
    } finally {
        restore_error_handler();
    }
} finally {
    fclose($socket);
    unlink($path);
}
"#,
    )
    .check(
        r#"string(5) "empty"
string(19) "application/x-empty"
string(6) "binary"
string(35) "application/x-empty; charset=binary"
string(8) "UNKNUNKN"
string(3) "???"
finfo::file(<socket>): Failed to open stream: Operation not supported on socket
mime_content_type(<socket>): Failed to open stream: Operation not supported on socket
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn state_reentry() {
    super::Case::new("fileinfo/state_reentry.php", super::shared::FILEINFO_STATE_REENTRY)
        .check(b"string(20) \"root childroot child\"\nstring(10) \"root child\"\nstring(10) \"root child\"\n", 0);
}

#[test]
fn string_rules() {
    super::Case::new(
        "fileinfo/string_rules.php",
        r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-string');
try {
    foreach ([
        ['string/c', 'Abc', ['ABC', 'abc']],
        ['string/C', 'ABC', ['abc', 'Abc']],
        ['string/W', 'a\\ b', ["a\t  b", 'ab', 'a' . str_repeat(' ', 2050) . 'b']],
        ['string/w', 'a\\ b', ['ab', 'a b']],
        ['string/f', 'abc', ['abc', 'abc!', "abc\t"]],
        ['string', 'a\\000b', ["a\0b", "a\0c"]],
        ['search/4/f', 'abc', ['xxxabc ', 'xxxxabc ', 'abc!']],
        ['search/4', 'abc', ['xxxabc ', 'xxxxabc ', 'xxxxxabc ']],
        ['search/2', '<z', ['aaa', 'zzz']],
    ] as [$type, $pattern, $samples]) {
        file_put_contents($magic, "0 $type $pattern matched\n!:mime application/x-matched\n");
        $detector = new finfo(FILEINFO_MIME_TYPE, $magic);
        foreach ($samples as $sample) {
            var_dump($detector->buffer($sample));
        }
    }
} finally {
    unlink($magic);
}
"#,
    )
    .check(
        r#"string(21) "application/x-matched"
string(10) "text/plain"
string(21) "application/x-matched"
string(21) "application/x-matched"
string(21) "application/x-matched"
string(10) "text/plain"
string(10) "text/plain"
string(10) "text/plain"
string(21) "application/x-matched"
string(21) "application/x-matched"
string(10) "text/plain"
string(21) "application/x-matched"
string(21) "application/x-matched"
string(24) "application/octet-stream"
string(21) "application/x-matched"
string(10) "text/plain"
string(10) "text/plain"
string(21) "application/x-matched"
string(21) "application/x-matched"
string(10) "text/plain"
string(10) "text/plain"
string(10) "text/plain"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn tail_bounds() {
    super::Case::new(
        "fileinfo/tail_bounds.php",
        super::shared::FILEINFO_TAIL_BOUNDS,
    )
    .check(
        r#"0:string(5) "empty"
string(5) "empty"
1:string(26) "very short file (no magic)"
string(26) "very short file (no magic)"
2:string(46) "front
- , ASCII text, with no line terminators"
string(46) "front
- , ASCII text, with no line terminators"
3:string(47) "suffix
- , ASCII text, with no line terminators"
string(36) "ASCII text, with no line terminators"
31:string(55) "suffix
- front
- , ASCII text, with no line terminators"
string(46) "front
- , ASCII text, with no line terminators"
32:string(63) "suffix
- whole
- front
- , ASCII text, with no line terminators"
string(46) "front
- , ASCII text, with no line terminators"
33:string(63) "suffix
- whole
- front
- , ASCII text, with no line terminators"
string(46) "front
- , ASCII text, with no line terminators"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn text_rules() {
    super::Case::new("fileinfo/text_rules.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-text');
try {
    foreach (['sample text', 'sample text executable', 'sample description'] as $description) {
        file_put_contents($magic, "0 string/t abc $description\n!:mime text/x-sample\n!:ext sample\n");
        foreach (["abc\n", "abc\0\0\0", "\xff\xfea\0b\0c\0\n\0", "a\0\0\0", "+/v8-abc\n"] as $sample) {
            foreach ([FILEINFO_NONE, FILEINFO_MIME, FILEINFO_EXTENSION, FILEINFO_CONTINUE | FILEINFO_MIME] as $flags) {
                var_dump((new finfo($flags, $magic))->buffer($sample));
            }
        }
    }
} finally {
    unlink($magic);
}
"#)
        .check(r#"string(18) "sample, ASCII text"
string(31) "text/x-sample; charset=us-ascii"
string(6) "sample"
string(47) "text/x-sample\012- text/plain; charset=us-ascii"
string(4) "data"
string(40) "application/octet-stream; charset=binary"
string(3) "???"
string(40) "application/octet-stream; charset=binary"
string(48) "sample, Unicode text, UTF-16, little-endian text"
string(31) "text/x-sample; charset=utf-16le"
string(6) "sample"
string(47) "text/x-sample\012- text/plain; charset=utf-16le"
string(4) "data"
string(40) "application/octet-stream; charset=binary"
string(3) "???"
string(40) "application/octet-stream; charset=binary"
string(50) "Unicode text, UTF-7 text, with no line terminators"
string(25) "text/plain; charset=utf-7"
string(3) "???"
string(25) "text/plain; charset=utf-7"
string(29) "sample, ASCII text executable"
string(31) "text/x-sample; charset=us-ascii"
string(6) "sample"
string(47) "text/x-sample\012- text/plain; charset=us-ascii"
string(4) "data"
string(40) "application/octet-stream; charset=binary"
string(3) "???"
string(40) "application/octet-stream; charset=binary"
string(59) "sample, Unicode text, UTF-16, little-endian text executable"
string(31) "text/x-sample; charset=utf-16le"
string(6) "sample"
string(47) "text/x-sample\012- text/plain; charset=utf-16le"
string(4) "data"
string(40) "application/octet-stream; charset=binary"
string(3) "???"
string(40) "application/octet-stream; charset=binary"
string(50) "Unicode text, UTF-7 text, with no line terminators"
string(25) "text/plain; charset=utf-7"
string(3) "???"
string(25) "text/plain; charset=utf-7"
string(30) "sample description, ASCII text"
string(31) "text/x-sample; charset=us-ascii"
string(6) "sample"
string(47) "text/x-sample\012- text/plain; charset=us-ascii"
string(4) "data"
string(40) "application/octet-stream; charset=binary"
string(3) "???"
string(40) "application/octet-stream; charset=binary"
string(60) "sample description, Unicode text, UTF-16, little-endian text"
string(31) "text/x-sample; charset=utf-16le"
string(6) "sample"
string(47) "text/x-sample\012- text/plain; charset=utf-16le"
string(4) "data"
string(40) "application/octet-stream; charset=binary"
string(3) "???"
string(40) "application/octet-stream; charset=binary"
string(50) "Unicode text, UTF-7 text, with no line terminators"
string(25) "text/plain; charset=utf-7"
string(3) "???"
string(25) "text/plain; charset=utf-7"
"#.as_bytes(), 0);
}

#[test]
fn windows_dates() {
    super::Case::new(
        "fileinfo/windows_dates.php",
        r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-date');
try {
    file_put_contents($magic, "0 leqwdate x timestamp %s\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    foreach ([
        0, -10000000, 116444736000000000, 125962560000000000,
        125963424000000000, 132223104000000000, PHP_INT_MAX,
    ] as $ticks) {
        var_dump($detector->buffer(pack('P', $ticks)));
    }
} finally {
    unlink($magic);
}
"#,
    )
    .check(
        r#"string(34) "timestamp Wed Dec 31 23:59:59 1969"
string(34) "timestamp Wed Dec 31 23:59:59 1969"
string(34) "timestamp Thu Jan  1 08:00:00 1970"
string(34) "timestamp Mon Jan 31 08:00:00 2000"
string(34) "timestamp Wed Mar  1 08:00:00 2000"
string(34) "timestamp Wed Jan  1 08:00:00 2020"
string(28) "timestamp *Invalid datetime*"
"#
        .as_bytes(),
        0,
    );
}
