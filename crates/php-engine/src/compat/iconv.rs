#[test]
fn basics() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    let (accent, implementation, version) = {
        // PHP reports the host's glibc release, which differs between the
        // Debian reference image and the Ubuntu release build.
        // SAFETY: glibc returns a static NUL-terminated version string.
        let version = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
        ("e", "glibc", version.to_str().unwrap())
    };
    #[cfg(all(target_os = "linux", not(target_env = "gnu")))]
    let (accent, implementation, version) = ("'e", "glibc", "2.36");
    #[cfg(not(target_os = "linux"))]
    let (accent, implementation, version) = ("'e", "libiconv", "1.11");
    super::assert_php(
        r#"<?php
// conversion, //IGNORE, //TRANSLIT and the character functions
var_dump(bin2hex(iconv('UTF-8', 'ISO-8859-1', "h\xC3\xA9llo")));
var_dump(bin2hex(iconv('ISO-8859-1', 'UTF-8', "h\xE9llo")));
var_dump(iconv('UTF-8', 'ASCII', "\xC3\xA9"));
var_dump(iconv('UTF-8', 'ASCII//IGNORE', "a\xC3\xA9b"));
var_dump(iconv('UTF-8', 'ASCII//TRANSLIT', "\xC3\xA9"));
var_dump(iconv('UTF-8', 'ISO-8859-1', "\xE2\x82\xAC"));

var_dump(iconv_strlen("h\xC3\xA9llo", 'UTF-8'));
var_dump(iconv_substr("h\xC3\xA9llo", 1, 3, 'UTF-8'));
var_dump(iconv_strpos("h\xC3\xA9llo", "llo", 0, 'UTF-8'));
var_dump(iconv_strrpos("aXbXc", 'X', 'UTF-8'));
var_dump(iconv_strpos("abc", 'z', 0, 'UTF-8'));

var_dump(ICONV_IMPL, ICONV_VERSION);
var_dump(iconv_get_encoding('internal_encoding'));
"#,
        format!(
            r#"string(10) "68e96c6c6f"
string(12) "68c3a96c6c6f"

Notice: iconv(): Detected an illegal character in input string in /case.php on line 5
bool(false)
string(2) "ab"
string({}) "{accent}"

Notice: iconv(): Detected an illegal character in input string in /case.php on line 8
bool(false)
int(5)
string(4) "éll"
int(2)
int(3)
bool(false)
string({}) "{implementation}"
string({}) "{version}"
string(5) "UTF-8"
"#,
            accent.len(),
            implementation.len(),
            version.len()
        )
        .as_bytes(),
        0,
    );
}

#[test]
fn mime() {
    super::assert_php(
        r#"<?php
// RFC 2047 MIME header encode and decode
$prefs = [
    'scheme' => 'Q',
    'input-charset' => 'UTF-8',
    'output-charset' => 'UTF-8',
    'line-length' => 76,
    'line-break-chars' => "\r\n",
];
echo iconv_mime_encode('Subject', "Pr\xC3\xBCfung", $prefs), "\n";
echo iconv_mime_encode('Subject', 'plain ascii', ['scheme' => 'B']), "\n";

var_dump(iconv_mime_decode('=?UTF-8?B?UHJcdTAwZmN1bmc=?='));
var_dump(iconv_mime_decode('Subject: =?UTF-8?Q?Pr=C3=BCfung?='));
var_dump(iconv_mime_decode('=?utf-8?Q?one?= =?utf-8?Q?two?='));
var_dump(iconv_mime_decode('=?utf-8?Q?one?=') . '');
var_dump(iconv_mime_decode('=?nope?Q?x?=', ICONV_MIME_DECODE_CONTINUE_ON_ERROR));
var_dump(iconv_mime_decode('=?utf-8?Q?x', 0));

$h = "From: =?UTF-8?B?PGZvb0BleGFtcGxlLmNvbT4=?=\r\nSubject: hi\r\nSubject: there\r\n";
var_dump(iconv_mime_decode_headers($h));
"#,
        r#"Subject: =?UTF-8?Q?Pr=C3=BCfung?=
Subject: =?UTF-8?B?cGxhaW4gYXNjaWk=?=
string(11) "Pr\u00fcung"
string(17) "Subject: Prüfung"
string(6) "onetwo"
string(3) "one"
string(12) "=?nope?Q?x?="

Warning: iconv_mime_decode(): Malformed string in /case.php on line 18
bool(false)
array(2) {
  ["From"]=>
  string(17) "<foo@example.com>"
  ["Subject"]=>
  array(2) {
    [0]=>
    string(2) "hi"
    [1]=>
    string(5) "there"
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn mime_encode_empty() {
    super::assert_php(
        r#"<?php
// requires: iconv

$options = ['input-charset' => 'ISO-8859-1', 'output-charset' => 'ISO-8859-1'];
var_dump(iconv_mime_encode('', '', $options));
$options['scheme'] = 'Q';
var_dump(iconv_mime_encode('Subject', '', $options));
$options['line-length'] = 35;
$options['line-break-chars'] = "\n";
var_dump(iconv_mime_encode('An-Extended-Subject', '', $options));
"#,
        b"string(19) \": =?ISO-8859-1?B??=\"\nstring(26) \"Subject: =?ISO-8859-1?Q??=\"\nstring(40) \"An-Extended-Subject: \n =?ISO-8859-1?Q??=\"\n",
        0,
    );
}

#[test]
fn utf7_mime() {
    #[cfg(not(target_os = "linux"))]
    let expected: &[u8] = r#"61
612b2d62
2b4141412d
2b2d
2b4d45492d
2b4d454977516a4243
2b4d45492d2d
2b4d45492d2b2d
2b4d454977516a42432d2b2d
2b4d454977516a42433f
B1:5375626a6563743a203d3f5554462d373f423f4b3031465353303d3f3d
Q1:5375626a6563743a203d3f5554462d373f513f2b4d45492d3f3d
B2:5375626a6563743a203d3f5554462d373f423f4b303146535864525a79303d3f3d
Q2:5375626a6563743a203d3f5554462d373f513f2b4d45497751672d3f3d
B3:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a443f3d
Q3:5375626a6563743a203d3f5554462d373f513f2b4d454977516a42433f3d
B4:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a445455564a4c513d3d3f3d
Q4:5375626a6563743a203d3f5554462d373f513f2b4d454977516a42434d45492d3f3d
B5:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a445455564a6431466e4c513d3d3f3d
Q5:5375626a6563743a203d3f5554462d373f513f2b4d454977516a42434d45497751672d3f3d
B6:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4d3d3f3d
Q6:5375626a6563743a203d3f5554462d373f513f2b4d454977516a42434d454977516a42433f3d
B20:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4e4e52556c33555770435130314653586452616b4a445455564a4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4e4e52556b743f3d
Q20:5375626a6563743a203d3f5554462d373f513f2b4d454977516a42434d454977516a42434d454977516a42434d454977516a42434d454977516a42434d454977516a42434d454977513f3d
20:
Warning: iconv_mime_encode(): Buffer length exceeded in /case.php on line 20

40:5375626a6563743a203d3f5554462d373f423f4b303146535864525a79303d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a6431466e4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a6431466e4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a6431466e4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a443f3d
76:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4e4e52556c33555770435130314653586452616b4a445455564a4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4e4e52556b743f3d
SJIS-mac:FALSE
MacJapanese:FALSE
UTF7-IMAP:FALSE
HTML-ENTITIES:FALSE
EUC_JP:FALSE
UCS2:FALSE
2b4d45492d
bool(false)
string(8) "00783042"
string(12) "782b4d45492d"
"#.as_bytes();
    #[cfg(target_os = "linux")]
    let expected: &[u8] = r#"61
612b2d62
2b4141412d
2b2d
2b4d45492d
2b4d454977516a42432d
2b4d45492d2d
2b4d4549414b772d
2b4d454977516a42434143732d
2b4d454977516a42433f
B1:5375626a6563743a203d3f5554462d373f423f4b3031465353303d3f3d
Q1:5375626a6563743a203d3f5554462d373f513f2b4d45492d3f3d
B2:5375626a6563743a203d3f5554462d373f423f4b303146535864525a79303d3f3d
Q2:5375626a6563743a203d3f5554462d373f513f2b4d45497751672d3f3d
B3:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a444c513d3d3f3d
Q3:5375626a6563743a203d3f5554462d373f513f2b4d454977516a42432d3f3d
B4:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a445455564a4c513d3d3f3d
Q4:5375626a6563743a203d3f5554462d373f513f2b4d454977516a42434d45492d3f3d
B5:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a445455564a6431466e4c513d3d3f3d
Q5:5375626a6563743a203d3f5554462d373f513f2b4d454977516a42434d45497751672d3f3d
B6:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4d743f3d
Q6:5375626a6563743a203d3f5554462d373f513f2b4d454977516a42434d454977516a42432d3f3d
B20:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4e4e52556c33555770435130314653586452616b4a445455564a4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4e4e52556b743f3d
Q20:5375626a6563743a203d3f5554462d373f513f2b4d454977516a42434d454977516a42434d454977516a42434d454977516a42434d454977516a42434d454977516a42434d454977513f3d
20:
Warning: iconv_mime_encode(): Buffer length exceeded in /case.php on line 20

40:5375626a6563743a203d3f5554462d373f423f4b303146535864525a79303d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a6431466e4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a6431466e4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a6431466e4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a444c513d3d3f3d
76:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4e4e52556c33555770435130314653586452616b4a445455564a4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4e4e52556b743f3d
SJIS-mac:FALSE
MacJapanese:FALSE
UTF7-IMAP:FALSE
HTML-ENTITIES:FALSE
EUC_JP:FALSE
UCS2:5375626a6563743a203d3f554353323f423f6541413d3f3d

Warning: iconv(): Wrong encoding, conversion from "UTF-8" to "UNICODE-1-1-UTF-7" is not allowed in /case.php on line 31

string(8) "78004230"
string(8) "78004230"
bool(false)
"#.as_bytes();
    super::assert_php(
        r#"<?php
// UTF-7 run boundaries, literal plus signs, NUL and flush bytes vary
// between GNU and Citrus iconv.
foreach (["a", "a+b", "\0", "+", "あ", "あああ", "あ-", "あ+", "あああ+", "あああ?"] as $s) {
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

// Encoding names and byte order depend on the platform.
foreach (["SJIS-mac", "MacJapanese", "UTF7-IMAP", "HTML-ENTITIES", "EUC_JP", "UCS2"] as $cs) {
    $r = @iconv_mime_encode("Subject", "x", ["output-charset" => $cs]);
    echo $cs, ":", $r === false ? "FALSE" : bin2hex($r), "\n";
}
echo bin2hex(iconv("UTF-8", "UNICODE-1-1-UTF-7", "\u{3042}")), "\n";
foreach (["UCS2", "UCS-2", "csUnicode11UTF7"] as $cs) {
    $bytes = @iconv("UTF-8", $cs, "xあ");
    var_dump($bytes === false ? false : bin2hex($bytes));
}
"#,
        expected,
        0,
    );
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[test]
fn iso2022jp_character_buffers() {
    #[cfg(target_os = "macos")]
    let expected: &[u8] = br#"int(8)
int(1)
int(7)
1b244224221b284224242426242824
2426242824
2428
bool(true)
int(10)
int(2)
int(8)
411b244224221b2842242424262428242a
2424262428242a
2824
bool(true)
int(8)
int(1)
int(7)
1b244224221b28422424411b244224261b2842242824
411b244224261b2842242824
2428
bool(true)
int(20)
int(1)
int(7)
1b244224331b28422473244b2441244f2049534f2d323032322d4a
244b2441244f2049
322d
bool(true)
int(1198)
int(1197)
int(1184)
int(569)
int(1184)
int(1184)
int(1186)
int(571)
"#;
    #[cfg(target_os = "linux")]
    let expected: &[u8] = br#"int(5)
bool(false)
bool(false)
1b24422422242424262428242a1b2842
1b24422428242a1b2842
1b2442242624281b2842
bool(true)
int(6)
bool(false)
bool(false)
411b24422422242424262428242a1b2842
1b244224262428242a1b2842
1b2442242624281b2842
bool(true)
int(6)
bool(false)
bool(false)
1b2442242224241b2842411b244224262428242a1b2842
1b244224262428242a1b2842
1b2442242624281b2842
bool(true)
int(17)
bool(false)
bool(false)
1b244224332473244b2441244f1b28422049534f2d323032322d4a50
1b24422441244f1b28422049534f2d32
2d4a
bool(true)
int(600)
bool(false)
int(601)
int(300)
int(602)
int(301)
int(603)
int(302)
"#;
    super::assert_php(
        r#"<?php
$enc = 'ISO-2022-JP';
foreach (['あいうえお', 'Aあいうえお', 'あいAうえお', 'こんにちは ISO-2022-JP'] as $text) {
    $s = iconv('UTF-8', $enc, $text);
    var_dump(iconv_strlen($s, $enc), iconv_strpos($s, '$', 0, $enc),
             iconv_strrpos($s, '$', $enc));
    foreach ([[0, null], [3, 8], [-3, 2]] as [$start, $len]) {
        echo bin2hex(iconv_substr($s, $start, $len, $enc)), "\n";
    }
    var_dump(iconv($enc, 'UTF-8', $s) === $text);
}
foreach ([0, 1, 2, 3] as $gap) {
    $part = str_repeat('あいうえお', 60);
    $s = iconv('UTF-8', $enc, $part.str_repeat('$', $gap).$part);
    var_dump(iconv_strlen($s, $enc), iconv_strrpos($s, '$', $enc));
}
"#,
        expected,
        0,
    );
}

#[test]
fn search_stops_at_conversion_error() {
    super::assert_php(
        r#"<?php
foreach (["\xff", "A\xff", "AA\xff", "AB\xc3"] as $s) {
    var_dump(iconv_strpos($s, 'A', 0, 'UTF-8'), iconv_strrpos($s, 'A', 'UTF-8'));
}
var_dump(iconv_strpos("A", "\xff", 0, 'UTF-8'));
"#,
        br#"bool(false)
bool(false)

Notice: iconv_strpos(): Detected an illegal character in input string in /case.php on line 3

Notice: iconv_strrpos(): Detected an illegal character in input string in /case.php on line 3
bool(false)
bool(false)

Notice: iconv_strrpos(): Detected an illegal character in input string in /case.php on line 3
int(0)
bool(false)

Notice: iconv_strrpos(): Detected an incomplete multibyte character in input string in /case.php on line 3
int(0)
bool(false)

Notice: iconv_strpos(): Detected an illegal character in input string in /case.php on line 5
bool(false)
"#,
        0,
    );
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn gnu_iso2022jp_incomplete_input_and_aliases() {
    super::assert_php(
        r#"<?php
$enc = 'ISO-2022-JP';
foreach (["\x1b", "\x1b\$", "\x1b\$B!", "\x1b\$B$\x1b(B", "\x1b\$B\x2a\x24\x1b(B"] as $s) {
    var_dump(iconv_strlen($s, $enc), iconv_strpos($s, '$', 0, $enc), iconv_strrpos($s, '$', $enc));
}
var_dump(iconv_substr("\x1b\$B!", 0, 1, $enc));
foreach (['KS_C_5601-1987', 'KSC_5601', 'ISO-IR-149', 'EUC-KR'] as $enc) {
    var_dump(@iconv($enc, 'UTF-8', 'ok'));
}
"#,
        br#"
Notice: iconv_strlen(): Detected an incomplete multibyte character in input string in /case.php on line 4
bool(false)
bool(false)
bool(false)

Notice: iconv_strlen(): Detected an incomplete multibyte character in input string in /case.php on line 4
bool(false)
bool(false)
bool(false)

Notice: iconv_strlen(): Detected an incomplete multibyte character in input string in /case.php on line 4
bool(false)
bool(false)
bool(false)

Notice: iconv_strlen(): Detected an illegal character in input string in /case.php on line 4
bool(false)
bool(false)
bool(false)

Notice: iconv_strlen(): Detected an illegal character in input string in /case.php on line 4
bool(false)
bool(false)
bool(false)

Notice: iconv_substr(): Detected an incomplete multibyte character in input string in /case.php on line 6
bool(false)
bool(false)
bool(false)
bool(false)
string(2) "ok"
"#,
        0,
    );
}

#[test]
fn mime_unknown_charset_word_boundary() {
    super::assert_php(
        r#"<?php
foreach ([2, 3] as $flags) {
    foreach ([' text', ' =?UTF-8?Q?text?=', "\r\n =?UTF-8?Q?more?="] as $tail) {
        var_dump(iconv_mime_decode('=?bad-charset?Q?raw?=' . $tail, $flags, 'UTF-8'));
    }
}
"#,
        br#"string(26) "=?bad-charset?Q?raw?= text"
string(25) "=?bad-charset?Q?raw?=text"
string(25) "=?bad-charset?Q?raw?=more"
string(26) "=?bad-charset?Q?raw?= text"
string(25) "=?bad-charset?Q?raw?=text"
string(25) "=?bad-charset?Q?raw?=more"
"#,
        0,
    );
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn gnu_unicode_tags() {
    super::assert_php(
        r#"<?php
foreach (['ASCII', 'ISO-8859-1', 'CP1258'] as $enc) {
    foreach (['', '//IGNORE', '//TRANSLIT'] as $suffix) {
        var_dump(iconv('UTF-8', $enc . $suffix, "a\u{E0020}b"));
    }
}
"#,
        &b"string(2) \"ab\"\n".repeat(9),
        0,
    );
}
