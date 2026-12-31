#[test]
fn basics() {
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
        r#"string(10) "68e96c6c6f"
string(12) "68c3a96c6c6f"

Notice: iconv(): Detected an illegal character in input string in /case.php on line 5
bool(false)
string(2) "ab"
string(2) "'e"

Notice: iconv(): Detected an illegal character in input string in /case.php on line 8
bool(false)
int(5)
string(4) "éll"
int(2)
int(3)
bool(false)
string(8) "libiconv"
string(4) "1.11"
string(5) "UTF-8"
"#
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
    super::assert_php(
        r#"<?php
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
"#,
        r#"61
612b2d62
2b4141412d
2b2d
2b4d45492d
2b4d454977516a4243
2b4d45492d2d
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
Warning: iconv_mime_encode(): Buffer length exceeded in /case.php on line 21

40:5375626a6563743a203d3f5554462d373f423f4b303146535864525a79303d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a6431466e4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a6431466e4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a6431466e4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a443f3d
76:5375626a6563743a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4e4e52556c33555770435130314653586452616b4a445455564a4c513d3d3f3d0d0a203d3f5554462d373f423f4b30314653586452616b4a445455564a64314671516b4e4e52556b743f3d
SJIS-mac:FALSE
MacJapanese:FALSE
UTF7-IMAP:FALSE
HTML-ENTITIES:FALSE
EUC_JP:FALSE
UCS2:FALSE
2b4d45492d
"#.as_bytes(),
        0,
    );
}
