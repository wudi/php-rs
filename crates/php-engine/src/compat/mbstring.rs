#[cfg(feature = "ext-mbstring")]
#[test]
fn legacy_multibyte_rows() {
    super::assert_php(
        r#"<?php
foreach (['CP950' => '8140', 'SJIS-mac' => 'e000', 'EUC-JP-2004' => '8fa8a1',
          'ISO-2022-JP-2004' => '1b24285028211b2842'] as $enc => $hex) {
    echo bin2hex(mb_convert_encoding(hex2bin($hex), 'UTF-8', $enc)), "\n";
}
"#,
        b"eebab8\n3f\ne5ae96\ne5ae96\n",
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn armscii_big5() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// ARMSCII-8 has its own table for 0x28..0x2F and an 0xFFFF hole in the reverse
// table; Big5 and CP950 use the libmbfl tables rather than encoding_rs' superset
echo bin2hex(mb_convert_encoding("\x28\x29\x2A\x2B\x2C\x2D\x2E\x2F", 'UTF-8', 'ArmSCII-8')), "\n";
echo bin2hex(mb_convert_encoding("\xA5\xA4\xAB\xAC\xA9", 'ArmSCII-8', 'UTF-8')), "\n";
foreach ([0x2015, 0x00A7, 0x0080, 0x0531, 0xFB13, 0x2E29] as $cp) {
    echo dechex($cp), ' ', bin2hex(mb_convert_encoding(pack('N', $cp), 'ArmSCII-8', 'UCS-4BE')), "\n";
}
foreach (['Big5', 'CP950'] as $enc) {
    foreach ([0x4E00, 0x30AB, 0x6C49, 0x20AC, 0xE000, 0xF848, 0xFE68, 0xFF0F, 0x0020] as $cp) {
        echo $enc, ' ', dechex($cp), ' ', bin2hex(mb_convert_encoding(pack('N', $cp), $enc, 'UCS-4BE')), "\n";
    }
    echo $enc, ' ', bin2hex(mb_convert_encoding("\xA4\x40\xA1\x40\xC7\x43\xF9\xD6", 'UTF-8', $enc)), "\n";
    echo $enc, ' ', mb_check_encoding("\xA4\x40", $enc) ? 'y' : 'n', "\n";
}
"#,
        r#"28292a2b2c2d2e2f
3f3f3f3f3f
2015 3f
a7 3f
80 80
531 b2
fb13 3f
2e29 3f
Big5 4e00 a440
Big5 30ab c743
Big5 6c49 3f
Big5 20ac 3f
Big5 e000 3f
Big5 f848 3f
Big5 fe68 3f
Big5 ff0f a241
Big5 20 20
Big5 e4b880e38080e382abe7a281
Big5 y
CP950 4e00 a440
CP950 30ab 3f
CP950 6c49 3f
CP950 20ac 3f
CP950 e000 fa40
CP950 f848 c8fe
CP950 fe68 a242
CP950 ff0f a1fe
CP950 20 20
CP950 e4b880e38080ef9c92e7a281
CP950 y
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn ascii_case_dispatch() {
    super::assert_php(
        super::shared::MBSTRING_ASCII_CASE_DISPATCH,
        r#"UTF-8 49,69 49,69
UTF-8 49,69 49,69
UTF-8 415a0049,617a0069 415a0049,617a0069
UTF-8 4f4e452054574f,6f6e652074776f 4f4e452054574f,6f6e652074776f
UTF-8 41004200,61006200 41004200,61006200
UTF-8 , ,
ISO-8859-9 49,fd 49,69
ISO-8859-9 dd,69 49,69
ISO-8859-9 415a00dd,617a0069 415a0049,617a0069
ISO-8859-9 4f4e452054574f,6f6e652074776f 4f4e452054574f,6f6e652074776f
ISO-8859-9 41004200,61006200 41004200,61006200
ISO-8859-9 , ,
UTF-16LE 3f00,3f00 49,69
UTF-16LE 3f00,3f00 49,69
UTF-16LE 417a0069,417a0069 415a0049,617a0069
UTF-16LE 4f6e652054573f00,4f6e652054573f00 4f4e452054574f,6f6e652074776f
UTF-16LE 41004200,61006200 41004200,61006200
UTF-16LE , ,
UTF-8 49,69 49,69
UTF-8 49,69 49,69
UTF-8 415a0049,617a0069 415a0049,617a0069
UTF-8 4f4e452054574f,6f6e652074776f 4f4e452054574f,6f6e652074776f
UTF-8 41004200,61006200 41004200,61006200
UTF-8 , ,
5354524153534520cea3ce9fcea3,73747261c39f6520cf83cebfcf82
5354524153534520cea3ce9fcea3
73747261c39f6520cf83cebfcf82
53747261c39f6520cea3cebfcf82
7374726173736520cf83cebfcf83
53545241c39f4520cea3ce9fcea3
73747261c39f6520cf83cebfcf83
53747261c39f6520cea3cebfcf83
73747261c39f6520cf83cebfcf83
583f59,783f79
583f59
783f79
583f79
783f79
583f59
783f79
583f79
783f79
410042,610062
410042
610062
410042
610062
410042
610062
410042
610062
4142274320445a,6162276320647a
4142274320445a
6162276320647a
4162276320447a
6162276320647a
4142274320445a
6162276320647a
4162276320447a
6162276320647a
f09f988020ce91cea320415353,f09f988020ceb1cf822061c39f
f09f988020ce91cea320415353
f09f988020ceb1cf822061c39f
f09f988020ce91cf822041c39f
f09f988020ceb1cf8320617373
f09f988020ce91cea32041c39f
f09f988020ceb1cf832061c39f
f09f988020ce91cf832041c39f
f09f988020ceb1cf832061c39f
mb_strtoupper(): Argument #2 ($encoding) must be a valid encoding, "invalid-charset" given
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn assorted() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// encoding names stop at a NUL byte for the "valid encoding" checks but not
// for the INI handlers, which report at the full length (GHSA-74r9-qxhc-fx53)
$n = "UTF-8\0AAAAAAAAAAAAAAAA";
foreach ([
    fn() => mb_convert_encoding('foo', $n, $n),
    fn() => mb_detect_encoding('foo', $n),
    fn() => mb_detect_order($n),
] as $f) {
    try {
        $f();
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(ini_set('mbstring.detect_order', $n));
var_dump(ini_set('mbstring.http_output', "binary\0AAAAAAAAAAAAAAAA"));
var_dump(ini_set('mbstring.http_output', 'SJIS'));
var_dump(ini_get('mbstring.http_output'));
var_dump(ini_set('mbstring.http_input', 'nope'));
var_dump(ini_set('mbstring.detect_order', 'SJIS,EUC-JP'));
var_dump(mb_detect_order());
var_dump(mb_http_input('L'));

// a surrogate from UCS-4 is not valid UTF-8; it becomes the substitute
// character, and the result is still flagged as valid UTF-8
$s = mb_convert_encoding("\x00\x00\xD8\x00", 'UTF-8', 'UCS-4BE');
var_dump(bin2hex($s), mb_check_encoding($s, 'UTF-8'));
var_dump(mb_check_encoding($s . "", 'UTF-8'));

// UCS-2 honours a leading byte order mark, and detection skips UTF-8's
var_dump(bin2hex(mb_convert_encoding("\xFF\xFE\x41\x00", 'UTF-8', 'UCS-2')));
var_dump(bin2hex(mb_convert_encoding("\xFE\xFF\x00\x41", 'UTF-8', 'UCS-2')));
var_dump(mb_detect_encoding("\xEF\xBB\xBFabc", ['UTF-8', 'SJIS']));

// uuencode opens its stream on the final (end) pass, even with no input
mb_internal_encoding('UUENCODE');
var_dump(bin2hex(mb_decode_mimeheader("")));
var_dump(bin2hex(mb_decode_mimeheader("6")));
"#,
        r#"mb_convert_encoding(): Argument #3 ($from_encoding) contains invalid encoding "UTF-8"
mb_detect_encoding(): Argument #2 ($encodings) contains invalid encoding "UTF-8"
mb_detect_order(): Argument #1 ($encoding) contains invalid encoding "UTF-8"

Warning: ini_set(): INI setting contains invalid encoding "UTF-8" in /case.php on line 17
bool(false)

Deprecated: ini_set(): Use of mbstring.http_output is deprecated in /case.php on line 18
bool(false)

Deprecated: ini_set(): Use of mbstring.http_output is deprecated in /case.php on line 19
string(0) ""
string(4) "SJIS"

Deprecated: ini_set(): Use of mbstring.http_input is deprecated in /case.php on line 21

Warning: ini_set(): INI setting contains invalid encoding "nope" in /case.php on line 21
bool(false)
string(0) ""
array(2) {
  [0]=>
  string(5) "ASCII"
  [1]=>
  string(5) "UTF-8"
}
string(5) "UTF-8"
string(2) "3f"
bool(true)
bool(true)
string(2) "41"
string(2) "41"
string(5) "UTF-8"
string(42) "626567696e20303634342066696c656e616d650a20"
string(52) "626567696e20303634342066696c656e616d650a212d4060600a"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn basic() {
    super::assert_php(
        r#"<?php
// requires: mbstring
echo mb_strlen("héllo"), "|", mb_strlen("héllo", "UTF-8"), "|", mb_strlen("hello"), "\n";
echo mb_strtoupper("héllo"), "|", mb_strtolower("HÉLLO"), "\n";
echo mb_substr("héllo", 1, 3), "|", strlen("héllo"), "\n";
"#,
        b"5|5|5\nH\xc3\x89LLO|h\xc3\xa9llo\n\xc3\xa9ll|6\n",
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn cjk_legacy() {
    super::assert_php(
        r#"<?php
// Chinese and Korean legacy encodings: the mappings which go beyond the
// common ranges, checked through the mbfl exact tables.
function h($s, $from, $to = "UCS-4BE") { return bin2hex(mb_convert_encoding($s, $to, $from)); }
mb_substitute_character(0x3f);
// CP936/GBK PUA auxiliary tables and the CP936 extension exclusions
var_dump(h("\xA9\x8F", "CP936"));         // U+E7ED, cp936_pua_tbl1
var_dump(h("\xA1\xA4", "CP936"));         // U+00B7
var_dump(h("\xA9\x8F", "EUC-CN"));        // dropped by EUC-CN
var_dump(h("\xA1\xA4", "EUC-CN"));
var_dump(h("\x80", "CP936"));             // U+20AC
var_dump(h("\xFF", "CP936"));             // U+F8F5
var_dump(h("\x00\xE7\xED", "UTF-16BE", "CP936"));
var_dump(h("\x00\xB7", "UTF-16BE", "CP936"));
var_dump(h("\x04\x30", "UTF-16BE", "CP936")); // U+0430, ucs_a1_cp936_table
var_dump(h("\x00\xB7", "UTF-16BE", "EUC-CN"));
var_dump(h("\x00\x30", "UTF-16BE", "EUC-CN")); // ASCII unmapped by the table
// CP950 PUA and the 0x80 hole
var_dump(h("\x80\xF6\x6E", "CP950"));
var_dump(h("\xF6\x6E", "CP950"));
var_dump(h("\xF9\xD6", "CP950"));         // U+7881, cp950_pua_tbl
var_dump(h("\x00\x78\x81", "UTF-16BE", "CP950"));
// Big5 keeps 0x80 as a lead byte
var_dump(h("\x80\x40", "BIG-5"));
// EUC-TW 4-byte planes 1, 2 and 14
var_dump(h("\x8E\xAE\xA1\xA1", "EUC-TW"));
var_dump(h("\x8E\xA2\xA1\xA1", "EUC-TW"));
var_dump(h("\x8E\xA1\xA1\xA1", "EUC-TW"));
var_dump(h("\x8E\xA1\xC4\xA1", "EUC-TW")); // plane 1, also in ucs_a1
var_dump(h("\x00\x4E\x00", "UTF-16BE", "EUC-TW"));
var_dump(h("\x00\x20\xAC", "UTF-16BE", "EUC-TW"));
// EUC-KR rejects the UHC extension area
var_dump(h("\x81\x41", "UHC"));
var_dump(h("\x81\x41", "EUC-KR"));
var_dump(h("\x00\xAC\x00", "UTF-16BE", "EUC-KR"));
var_dump(h("\x00\x41", "UTF-16BE", "EUC-KR"));
// GB18030 4-byte mechanism and the 2-byte/4-byte boundary
var_dump(h("\x81\x30\x81\x30", "GB18030"));
var_dump(h("\x81\x30\x84\x36", "GB18030")); // U+0080
var_dump(h("\x90\x30\x81\x30", "GB18030")); // U+10000
var_dump(h("\xE3\x32\x9A\x35", "GB18030")); // U+10FFFF
var_dump(h("\x84\x31\xA4\x37", "GB18030"));
var_dump(h("\x00\xE7\xC7", "UTF-16BE", "GB18030"));
var_dump(h("\x00\x24\x08", "UTF-16BE", "GB18030")); // 4 bytes
var_dump(h("\xD8\x00\xDC\x00", "UTF-16BE", "GB18030")); // supplementary
var_dump(h("\xA6\xD9", "GB18030"));
// GB18030-2022 revisions
var_dump(h("\xA6\xD9", "GB18030-2022"));
var_dump(h("\xFE\x59", "GB18030-2022")); // U+9FB4
var_dump(h("\x00\xFE\x10", "UTF-16BE", "GB18030-2022"));
var_dump(h("\x00\x1E\x3F", "UTF-16BE", "GB18030-2022"));
var_dump(h("\x00\xE7\xC7", "UTF-16BE", "GB18030-2022"));
// HZ escapes and GB2312
var_dump(h("a~{Dc~}b", "HZ"));
var_dump(h("~~", "HZ"));
var_dump(h("\x00\x41\x00\x4E\x00\x00", "UTF-16BE", "HZ"));
var_dump(h("\x00\xB7", "UTF-16BE", "HZ"));
var_dump(h("\x00\x20\x15", "UTF-16BE", "HZ"));
"#,
        r#"string(8) "0000e7ed"
string(8) "000000b7"
string(8) "0000003f"
string(8) "000030fb"
string(8) "000020ac"
string(8) "0000f8f5"
string(4) "3f3f"
string(4) "a1a4"
string(4) "a7d1"
string(2) "3f"
string(2) "30"
string(16) "0000003f00009735"
string(8) "00009735"
string(8) "00007881"
string(4) "783f"
string(16) "0000003f00000040"
string(8) "00004e28"
string(8) "00004e42"
string(8) "00003000"
string(8) "00004e00"
string(4) "4e3f"
string(4) "203f"
string(8) "0000ac02"
string(16) "0000003f00000041"
string(4) "3f3f"
string(2) "41"
string(8) "00000080"
string(8) "000000a5"
string(8) "00010000"
string(8) "0010ffff"
string(8) "0000fffd"
string(10) "81308a343f"
string(4) "243f"
string(8) "90308130"
string(8) "0000e78d"
string(8) "0000fe10"
string(8) "00009fb4"
string(10) "81308b363f"
string(4) "1e3f"
string(10) "81308a343f"
string(24) "0000006100004f6000000062"
string(8) "0000007e"
string(6) "414e00"
string(2) "3f"
string(4) "203f"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn convert() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// decode/encode round trips across the codec families
$s = "\xe3\x81\x82\xe3\x81\x84";  // あい
foreach (["SJIS", "EUC-JP", "ISO-2022-JP", "UTF-16", "UTF-16LE", "UTF-32", "UCS-4LE", "WINDOWS-1252"] as $enc) {
    $b = mb_convert_encoding($s, $enc, "UTF-8");
    echo $enc, ": ", bin2hex($b), " -> ", mb_convert_encoding($b, "UTF-8", $enc), "\n";
}
// illegal input / unmappable output
mb_substitute_character(0x25);
echo bin2hex(mb_convert_encoding("\x98\xd3", "UTF-16BE", "CP1251")), "\n";
echo bin2hex(mb_convert_encoding("\xff\xfe", "CP1252", "UTF-8")), "\n";
mb_substitute_character("long");
echo mb_convert_encoding("\xff\xfe", "CP1252", "UTF-8"), "\n";
mb_substitute_character("entity");
echo mb_convert_encoding("\xff\xfe", "CP1252", "UTF-8"), "\n";
mb_substitute_character("none");
echo "[", mb_convert_encoding("\xff", "CP1252", "UTF-8"), "]", "\n";
mb_substitute_character(0x3f);
// case mapping and width
echo mb_convert_case("hello world", MB_CASE_TITLE), "|", mb_convert_case("ß", MB_CASE_UPPER), "\n";
echo mb_strwidth("abcあい"), "|", mb_strimwidth("abcdef", 1, 3, "..."), "\n";
// search family
var_dump(mb_strpos("héllo", "l"), mb_strrpos("héllo", "l"), mb_substr_count("aaa", "aa"));
var_dump(mb_strstr("abcabc", "bc"), mb_strrchr("abcabc", "b"), mb_stristr("ABC", "b"));
// codecs
echo mb_convert_encoding("hello", "BASE64", "8bit"), "\n";
echo mb_convert_encoding("aGVsbG8=", "8bit", "BASE64"), "\n";
echo mb_convert_encoding("a&b\xc3\xa9", "HTML-ENTITIES", "UTF-8"), "\n";
echo mb_convert_encoding("a&amp;b&eacute;", "UTF-8", "HTML-ENTITIES"), "\n";
// detection
var_dump(mb_detect_encoding("abc"), mb_detect_encoding($s), mb_detect_encoding($s, ["ASCII"]));
var_dump(mb_check_encoding($s, "UTF-8"), mb_check_encoding("\x98", "CP1251"));
// info
var_dump(mb_internal_encoding(), mb_get_info("internal_encoding"), mb_get_info("illegal_chars") > 0);
var_dump(mb_list_encodings()[0], count(mb_list_encodings()) > 80);
var_dump(mb_ord("あ"), mb_chr(0x3042), mb_encoding_aliases("SJIS")[0]);
"#,
        r#"SJIS: 82a082a2 -> あい
EUC-JP: a4a2a4a4 -> あい
ISO-2022-JP: 1b2442242224241b2842 -> あい
UTF-16: 30423044 -> あい
UTF-16LE: 42304430 -> あい
UTF-32: 0000304200003044 -> あい
UCS-4LE: 4230000044300000 -> あい
WINDOWS-1252: 3f3f -> ??
00250423
2525
%%
%%
[]
Hello World|SS
7|...
int(2)
int(3)
int(1)
string(5) "bcabc"
string(2) "bc"
string(2) "BC"

Deprecated: mb_convert_encoding(): Handling Base64 via mbstring is deprecated; use base64_encode/base64_decode instead in /case.php on line 27
aGVsbG8=
hello

Deprecated: mb_convert_encoding(): Handling HTML entities via mbstring is deprecated; use htmlspecialchars, htmlentities, or mb_encode_numericentity/mb_decode_numericentity instead in /case.php on line 29
a&b&eacute;
a&bé
string(5) "ASCII"
string(5) "UTF-8"
string(5) "ASCII"
bool(true)
bool(false)
string(5) "UTF-8"
string(5) "UTF-8"
bool(true)
string(6) "BASE64"
bool(false)
int(12354)
string(3) "あ"
string(6) "x-sjis"
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn convert_kana() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// every mode letter of mb_convert_kana, including the paired letters and the
// zen/han round trips where a voiced mark composes with the previous kana
$in = "ｱｲｳｴｵｶﾞｷﾞｸﾞｹﾞｺﾞｻﾞｼﾞｽﾞｾﾞｿﾞﾀﾞﾁﾞﾂﾞﾃﾞﾄﾞﾊﾞﾊﾟﾋﾞﾋﾟﾌﾞﾌﾟﾍﾞﾍﾟﾎﾞﾎﾟｧｨｩｪｫｬｭｮｯｰ｡｢｣､･";
foreach (['r', 'R', 'n', 'N', 'a', 'A', 's', 'S', 'k', 'K', 'h', 'H', 'c', 'C', 'V',
          'KV', 'Hv', 'rn', 'Rn', 'NV', 'aKV', 'AH', 'as'] as $m) {
    echo $m, ': ', mb_convert_kana($in, $m), "\n";
}
echo 'ascii: ', mb_convert_kana("ABC xyz 123 !?", 'a'), "\n";
echo 'ascii back: ', mb_convert_kana(mb_convert_kana("ABC xyz 123 !?", 'A'), 'a'), "\n";
echo 'kana: ', mb_convert_kana("あいうえおガギグゲゴパピプペポァィゥェォャュョッー。、・", 'k'), "\n";
echo 'hira: ', mb_convert_kana("アイウエオ", 'h'), "\n";
echo 'hira2: ', mb_convert_kana("ｱｲｳ", 'H'), "\n";
echo 'zenkaku: ', mb_convert_kana("ABC", 'V'), "\n";
echo 'space: ', bin2hex(mb_convert_kana("ｱ ｲ", 's')), "\n";
echo 'nospace: ', bin2hex(mb_convert_kana("ｱ ｲ", 'S')), "\n";
// a mark with nothing to attach to is left alone
echo 'orphan: ', mb_convert_kana("ﾞｱ", 'K'), "\n";
// halfwidth sound marks and the fullwidth equivalents
echo 'marks: ', mb_convert_kana("ｶﾞﾊﾟ", 'H'), ' ', mb_convert_kana("ｶﾞﾊﾟ", 'h'), "\n";
// an invalid mode is a ValueError, and a missing encoding falls back to UTF-8
try {
    mb_convert_kana('x', 'z');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    mb_convert_kana('x', 'hC');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(mb_convert_kana('ｱ', 'r', 'SJIS'));
var_dump(bin2hex(mb_convert_kana("\xB1", 'K', 'SJIS')));
var_dump(bin2hex(mb_convert_kana("\x82\xA0", 'h', 'SJIS')));
var_dump(bin2hex(mb_convert_kana("\xA4\xA2", 'k', 'EUC-JP')));
"#,
        b"r: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\nR: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\nn: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\nN: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\na: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\nA: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\ns: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\nS: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\nk: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\nK: \xe3\x82\xa2\xe3\x82\xa4\xe3\x82\xa6\xe3\x82\xa8\xe3\x82\xaa\xe3\x82\xab\xe3\x82\x9b\xe3\x82\xad\xe3\x82\x9b\xe3\x82\xaf\xe3\x82\x9b\xe3\x82\xb1\xe3\x82\x9b\xe3\x82\xb3\xe3\x82\x9b\xe3\x82\xb5\xe3\x82\x9b\xe3\x82\xb7\xe3\x82\x9b\xe3\x82\xb9\xe3\x82\x9b\xe3\x82\xbb\xe3\x82\x9b\xe3\x82\xbd\xe3\x82\x9b\xe3\x82\xbf\xe3\x82\x9b\xe3\x83\x81\xe3\x82\x9b\xe3\x83\x84\xe3\x82\x9b\xe3\x83\x86\xe3\x82\x9b\xe3\x83\x88\xe3\x82\x9b\xe3\x83\x8f\xe3\x82\x9b\xe3\x83\x8f\xe3\x82\x9c\xe3\x83\x92\xe3\x82\x9b\xe3\x83\x92\xe3\x82\x9c\xe3\x83\x95\xe3\x82\x9b\xe3\x83\x95\xe3\x82\x9c\xe3\x83\x98\xe3\x82\x9b\xe3\x83\x98\xe3\x82\x9c\xe3\x83\x9b\xe3\x82\x9b\xe3\x83\x9b\xe3\x82\x9c\xe3\x82\xa1\xe3\x82\xa3\xe3\x82\xa5\xe3\x82\xa7\xe3\x82\xa9\xe3\x83\xa3\xe3\x83\xa5\xe3\x83\xa7\xe3\x83\x83\xe3\x83\xbc\xe3\x80\x82\xe3\x80\x8c\xe3\x80\x8d\xe3\x80\x81\xe3\x83\xbb\nh: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\nH: \xe3\x81\x82\xe3\x81\x84\xe3\x81\x86\xe3\x81\x88\xe3\x81\x8a\xe3\x81\x8b\xe3\x82\x9b\xe3\x81\x8d\xe3\x82\x9b\xe3\x81\x8f\xe3\x82\x9b\xe3\x81\x91\xe3\x82\x9b\xe3\x81\x93\xe3\x82\x9b\xe3\x81\x95\xe3\x82\x9b\xe3\x81\x97\xe3\x82\x9b\xe3\x81\x99\xe3\x82\x9b\xe3\x81\x9b\xe3\x82\x9b\xe3\x81\x9d\xe3\x82\x9b\xe3\x81\x9f\xe3\x82\x9b\xe3\x81\xa1\xe3\x82\x9b\xe3\x81\xa4\xe3\x82\x9b\xe3\x81\xa6\xe3\x82\x9b\xe3\x81\xa8\xe3\x82\x9b\xe3\x81\xaf\xe3\x82\x9b\xe3\x81\xaf\xe3\x82\x9c\xe3\x81\xb2\xe3\x82\x9b\xe3\x81\xb2\xe3\x82\x9c\xe3\x81\xb5\xe3\x82\x9b\xe3\x81\xb5\xe3\x82\x9c\xe3\x81\xb8\xe3\x82\x9b\xe3\x81\xb8\xe3\x82\x9c\xe3\x81\xbb\xe3\x82\x9b\xe3\x81\xbb\xe3\x82\x9c\xe3\x81\x81\xe3\x81\x83\xe3\x81\x85\xe3\x81\x87\xe3\x81\x89\xe3\x82\x83\xe3\x82\x85\xe3\x82\x87\xe3\x81\xa3\xe3\x83\xbc\xe3\x80\x82\xe3\x80\x8c\xe3\x80\x8d\xe3\x80\x81\xe3\x83\xbb\nc: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\nC: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\nV: \xef\xbd\xb1\xef\xbd\xb2\xef\xbd\xb3\xef\xbd\xb4\xef\xbd\xb5\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbd\xb8\xef\xbe\x9e\xef\xbd\xb9\xef\xbe\x9e\xef\xbd\xba\xef\xbe\x9e\xef\xbd\xbb\xef\xbe\x9e\xef\xbd\xbc\xef\xbe\x9e\xef\xbd\xbd\xef\xbe\x9e\xef\xbd\xbe\xef\xbe\x9e\xef\xbd\xbf\xef\xbe\x9e\xef\xbe\x80\xef\xbe\x9e\xef\xbe\x81\xef\xbe\x9e\xef\xbe\x82\xef\xbe\x9e\xef\xbe\x83\xef\xbe\x9e\xef\xbe\x84\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9e\xef\xbe\x8a\xef\xbe\x9f\xef\xbe\x8b\xef\xbe\x9e\xef\xbe\x8b\xef\xbe\x9f\xef\xbe\x8c\xef\xbe\x9e\xef\xbe\x8c\xef\xbe\x9f\xef\xbe\x8d\xef\xbe\x9e\xef\xbe\x8d\xef\xbe\x9f\xef\xbe\x8e\xef\xbe\x9e\xef\xbe\x8e\xef\xbe\x9f\xef\xbd\xa7\xef\xbd\xa8\xef\xbd\xa9\xef\xbd\xaa\xef\xbd\xab\xef\xbd\xac\xef\xbd\xad\xef\xbd\xae\xef\xbd\xaf\xef\xbd\xb0\xef\xbd\xa1\xef\xbd\xa2\xef\xbd\xa3\xef\xbd\xa4\xef\xbd\xa5\nKV: \xe3\x82\xa2\xe3\x82\xa4\xe3\x82\xa6\xe3\x82\xa8\xe3\x82\xaa\xe3\x82\xac\xe3\x82\xae\xe3\x82\xb0\xe3\x82\xb2\xe3\x82\xb4\xe3\x82\xb6\xe3\x82\xb8\xe3\x82\xba\xe3\x82\xbc\xe3\x82\xbe\xe3\x83\x80\xe3\x83\x82\xe3\x83\x85\xe3\x83\x87\xe3\x83\x89\xe3\x83\x90\xe3\x83\x91\xe3\x83\x93\xe3\x83\x94\xe3\x83\x96\xe3\x83\x97\xe3\x83\x99\xe3\x83\x9a\xe3\x83\x9c\xe3\x83\x9d\xe3\x82\xa1\xe3\x82\xa3\xe3\x82\xa5\xe3\x82\xa7\xe3\x82\xa9\xe3\x83\xa3\xe3\x83\xa5\xe3\x83\xa7\xe3\x83\x83\xe3\x83\xbc\xe3\x80\x82\xe3\x80\x8c\xe3\x80\x8d\xe3\x80\x81\xe3\x83\xbb\nHv: \nFatal error: Uncaught ValueError: mb_convert_kana(): Argument #2 ($mode) contains invalid flag: 'v' in /case.php:8\nStack trace:\n#0 /case.php(8): mb_convert_kana('\\xEF\\xBD\\xB1\\xEF\\xBD\\xB2\\xEF\\xBD\\xB3\\xEF\\xBD\\xB4\\xEF\\xBD\\xB5...', 'Hv')\n#1 {main}\n  thrown in /case.php on line 8\n",
        255,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn encoding_list_object_owner() {
    super::assert_php(
        r#"<?php
// requires: mbstring
class EncodingName {
    public function __toString(): string {
        debug_zval_dump($this);
        return 'UTF-8';
    }
}
var_dump(mb_detect_order([new EncodingName]));
var_dump(mb_detect_order());
"#,
        b"object(EncodingName)#1 (0) refcount(3){\n}\nbool(true)\narray(1) {\n  [0]=>\n  string(5) \"UTF-8\"\n}\n",
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn fixes() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// mb_substr / mb_str_pad: PHP_INT_MIN arguments and fixed-width encodings
foreach ([['mb_substr', [PHP_INT_MIN, 1]], ['mb_substr', [0, PHP_INT_MIN]]] as [$f, $args]) {
    try {
        $f("abc", ...$args);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
$utf32 = mb_convert_encoding("Σὲ ▶", 'UTF-32', 'UTF-8');
var_dump(bin2hex(mb_substr($utf32, 1, 2, 'UTF-32')));
var_dump(bin2hex(mb_substr($utf32, -1, null, 'UTF-32')));
var_dump(bin2hex(mb_str_pad($utf32, 5, " ", STR_PAD_BOTH, 'UTF-32')));
try {
    mb_str_pad($utf32, 5, "1", STR_PAD_RIGHT, "UTF-32");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
echo mb_strlen($utf32, 'UTF-32'), "\n";

// detection: byte encodings are never candidates; demerits pick Windows-1252
$s = "Th\xe9 \x93quoted\x94 caf\xe9";
var_dump(mb_detect_encoding($s, mb_list_encodings()));
var_dump(mb_detect_encoding("abc", ["UTF-8", "ASCII"]));

// mb_convert_variables converts arrays and objects in place
class Holder {
    public $a;
    public $b;
    public function __construct($a, $b) {
        $this->a = $a;
        $this->b = $b;
    }
}
$euc = mb_convert_encoding("日本語", 'EUC-JP', 'UTF-8');
$o = new Holder($euc, [$euc]);
$arr = [$euc, ['k' => $euc]];
var_dump(mb_convert_variables('UTF-8', 'auto', $o, $arr));
var_dump($o->a, $o->b[0], $arr[0], $arr[1]['k']);

// mb_ereg_search_pos without a pattern
mb_ereg_search_init("abc");
mb_ereg_search_init("abc", "b");
var_dump(mb_ereg_search_pos());

// the deprecation is attributed to ini_set, even when clearing the value
ini_set('mbstring.internal_encoding', 'EUC-JP');
var_dump(mb_internal_encoding());
ini_set('mbstring.internal_encoding', '');
var_dump(mb_internal_encoding());
"#,
        r#"mb_substr(): Argument #2 ($start) must be between -9223372036854775807 and 9223372036854775807
mb_substr(): Argument #3 ($length) must be between -9223372036854775807 and 9223372036854775807
string(16) "00001f7200000020"
string(8) "000025b6"

Fatal error: Uncaught ValueError: mb_str_pad(): Argument #3 ($pad_string) must not be empty in /case.php:14
Stack trace:
#0 /case.php(14): mb_str_pad('\x00\x00\x03\xA3\x00\x00\x1Fr\x00\x00\x00 \x00\x00%...', 5, ' ', 2, 'UTF-32')
#1 {main}
  thrown in /case.php on line 14
"#.as_bytes(),
        255,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn japanese_legacy() {
    super::assert_php(
        r#"<?php
// Japanese legacy encodings: the characters JIS X 0208, CP932 and JIS X 0213
// disagree on, plus the vendor rows and the JIS X 0213 combining forms.
function hex2($s, $enc) { return bin2hex(mb_convert_encoding($s, "UTF-32BE", $enc)); }
function enc2($cp, $enc) { return bin2hex(@mb_convert_encoding(pack("N", $cp), $enc, "UTF-32BE")); }
mb_substitute_character(0x3f);

$encs = ["SJIS", "CP932", "SJIS-win", "SJIS-2004", "EUC-JP", "eucJP-win", "CP51932", "EUC-JP-2004"];
foreach ([0x5C, 0x7E, 0xA5, 0x203E, 0xAF, 0xFF3C, 0x2225, 0xFF0D, 0xFFE0, 0xFFE1, 0xFFE2] as $cp) {
    $line = sprintf("U+%04X", $cp);
    foreach ($encs as $e) {
        $line .= " " . $e . "=" . enc2($cp, $e);
    }
    echo $line, "\n";
}

// decode side: the same characters in each encoding
foreach ($encs as $e) {
    echo $e, "=", hex2("\x5c\x7e", $e), "\n";
}

// CP932 user area and the vendor rows shared with eucJP-win/CP51932
echo "user=", hex2("\xf0\x40\xf4\x66\xf9\xfc", "CP932"), "\n";
echo "user=", enc2(0xE000, "CP932"), enc2(0xE316, "CP932"), enc2(0xE757, "CP932"), "\n";
echo "ext=", enc2(0x2170, "CP932"), enc2(0xFA54, "CP932"), "\n";
echo "ext=", enc2(0x2460, "eucJP-win"), enc2(0xFFE2, "CP51932"), "\n";
echo "eucwin=", hex2("\x8f\xa2\xb4\x8f\xf3\xf3\xa1\xef", "eucJP-win"), "\n";

// JIS X 0212 rows only exist in EUC-JP and eucJP-win
echo "212=", hex2("\x8f\xa2\xb4", "EUC-JP"), hex2("\x8f\xb2\xac", "EUC-JP"), "\n";
echo "212=", enc2(0xAF, "EUC-JP"), enc2(0x50AA, "EUC-JP"), enc2(0xAF, "eucJP-win"), "\n";

// JIS X 0213: A5/203E, plane 2 and the combining forms
echo "2004=", enc2(0x50AA, "SJIS-2004"), enc2(0x50AA, "EUC-JP-2004"), "\n";
echo "2004=", enc2(0x304B, "SJIS-2004"), enc2(0x309A, "SJIS-2004"), enc2(0x4E00, "EUC-JP-2004"), "\n";
echo "2004=", hex2("\x82\xf5", "SJIS-2004"), hex2("\xa4\xf7", "EUC-JP-2004"), "\n";
echo "2004=", hex2("\xa1\xb1\xa1\xef", "EUC-JP-2004"), "\n";
echo "2004=", enc2(0xE6, "SJIS-2004"), enc2(0x2E9, "EUC-JP-2004"), "\n";
echo "2004=", hex2("\x8f\xa1\xef", "EUC-JP-2004"), hex2("\xf0\x8f", "SJIS-2004"), "\n";

// the round trip holds for a plane 1, a plane 2 and an extension B character
foreach (["SJIS-2004", "EUC-JP-2004"] as $e) {
    foreach ([0x50AA, 0x4E00, 0x2000B] as $cp) {
        $b = mb_convert_encoding(pack("N", $cp), $e, "UTF-32BE");
        echo $e, " ", dechex($cp), " ", bin2hex($b), " ", dechex(unpack("N", mb_convert_encoding($b, "UTF-32BE", $e))[1]), "\n";
    }
}
"#,
        r#"U+005C SJIS=5c CP932=5c SJIS-win=5c SJIS-2004=5c EUC-JP=5c eucJP-win=5c CP51932=5c EUC-JP-2004=5c
U+007E SJIS=7e CP932=7e SJIS-win=7e SJIS-2004=7e EUC-JP=7e eucJP-win=7e CP51932=7e EUC-JP-2004=7e
U+00A5 SJIS=818f CP932=5c SJIS-win=818f SJIS-2004=5c EUC-JP=3f eucJP-win=5c CP51932=a1ef EUC-JP-2004=5c
U+203E SJIS=8150 CP932=7e SJIS-win=8150 SJIS-2004=7e EUC-JP=a1b1 eucJP-win=7e CP51932=a1b1 EUC-JP-2004=7e
U+00AF SJIS=8150 CP932=8150 SJIS-win=8150 SJIS-2004=854a EUC-JP=8fa2b4 eucJP-win=8fa2b4 CP51932=a1b1 EUC-JP-2004=a9ab
U+FF3C SJIS=815f CP932=815f SJIS-win=815f SJIS-2004=815f EUC-JP=a1c0 eucJP-win=a1c0 CP51932=a1c0 EUC-JP-2004=a1c0
U+2225 SJIS=8161 CP932=8161 SJIS-win=8161 SJIS-2004=81d2 EUC-JP=a1c2 eucJP-win=a1c2 CP51932=a1c2 EUC-JP-2004=a2d4
U+FF0D SJIS=817c CP932=817c SJIS-win=817c SJIS-2004=81af EUC-JP=a1dd eucJP-win=a1dd CP51932=a1dd EUC-JP-2004=a2b1
U+FFE0 SJIS=8191 CP932=8191 SJIS-win=8191 SJIS-2004=3f EUC-JP=a1f1 eucJP-win=a1f1 CP51932=a1f1 EUC-JP-2004=3f
U+FFE1 SJIS=8192 CP932=8192 SJIS-win=8192 SJIS-2004=3f EUC-JP=a1f2 eucJP-win=a1f2 CP51932=a1f2 EUC-JP-2004=3f
U+FFE2 SJIS=81ca CP932=81ca SJIS-win=81ca SJIS-2004=3f EUC-JP=a2cc eucJP-win=a2cc CP51932=a2cc EUC-JP-2004=3f
SJIS=0000005c0000007e
CP932=0000005c0000007e
SJIS-win=0000005c0000007e
SJIS-2004=000000a50000203e
EUC-JP=0000005c0000007e
eucJP-win=0000005c0000007e
CP51932=0000005c0000007e
EUC-JP-2004=0000005c0000007e
user=0000e0000000e3160000e757
user=f040f466f9fc
ext=fa403f
ext=ada1a2cc
eucwin=000000af000021700000ffe5
212=000000af000050aa
212=8fa2b48fb2ac8fa2b4
2004=f08f8fa1ef
2004=82a93fb0ec
2004=0000304b0000309a0000304b0000309a
2004=0000ffe30000ffe5
2004=857babe4
2004=000050aa000050aa
SJIS-2004 50aa f08f 50aa
SJIS-2004 4e00 88ea 4e00
SJIS-2004 2000b 87a0 2000b
EUC-JP-2004 50aa 8fa1ef 50aa
EUC-JP-2004 4e00 b0ec 4e00
EUC-JP-2004 2000b aea2 2000b
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn mb_output_handler() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// mb_output_handler() converts to mb_http_output() for text/* mimetypes; the
// mimetype regex is re-read on every handler start; 'pass' disables it.
ob_start();
var_dump(mb_http_output());
var_dump(mb_http_output('EUC-JP'));
var_dump(mb_http_output());

header('Content-Type: text/html');
ob_start('mb_output_handler');
echo "テスト";
ob_end_flush();
var_dump(bin2hex(ob_get_clean()));

// text/html no longer matches: the buffer passes through unchanged
ini_set('mbstring.http_output_conv_mimetypes', 'application');
ob_start('mb_output_handler');
echo "テスト";
ob_end_flush();
var_dump(bin2hex(ob_get_clean()));

// 'pass' is the pseudo-encoding that disables conversion
mb_http_output('pass');
ob_start('mb_output_handler');
echo "\xff";
ob_end_flush();
var_dump(bin2hex(ob_get_clean()));
"#,
        b"string(108) \"737472696e6728352920225554462d38220a626f6f6c2874727565290a737472696e6728362920224555432d4a50220aa5c6a5b9a5c8\"\n\xe3\x83\x86\xe3\x82\xb9\xe3\x83\x88string(0) \"\"\n\xffstring(0) \"\"\n",
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn mobile_emoji() {
    super::assert_php(
        r#"<?php
// Mobile phone encodings: emoji, keypad, flags and the SJIS user area
mb_substitute_character(0x3f);
function h($s, $enc) { return bin2hex(mb_convert_encoding($s, "UCS-4BE", $enc)); }
function u($s, $enc) { return bin2hex(mb_convert_encoding($s, $enc, "UCS-4BE")); }
foreach (["SJIS-Mobile#DOCOMO", "SJIS-Mobile#KDDI", "SJIS-Mobile#SOFTBANK",
          "UTF-8-Mobile#DOCOMO", "UTF-8-Mobile#KDDI-A", "UTF-8-Mobile#KDDI-B",
          "UTF-8-Mobile#SOFTBANK", "ISO-2022-JP-MOBILE#KDDI"] as $enc) {
  echo "$enc\n";
  $cp = "\x00\x00\x26\x00";                                          // MOBILE Q
  var_dump(u($cp, $enc), h(u($cp, $enc), $enc));
  $key = "\x00\x00\x00\x23\x00\x00\x20\xe3";                          // keycap '#'
  var_dump(u($key, $enc), h(u($key, $enc), $enc));
  $flag = "\x00\x01\xf1\xe8\x00\x01\xf1\xf3";                         // FR regional indicators
  var_dump(u($flag, $enc), h(u($flag, $enc), $enc));
}
// user area (0xE000-0xE757) and untranslatable codepoints
var_dump(h("\xf0\x40\xf9\xfc\xf0\x7f", "SJIS-Mobile#DOCOMO"));
var_dump(u("\x00\x00\xe7\x57", "SJIS-Mobile#SOFTBANK"), u("\x00\x00\xe7\x58", "SJIS-Mobile#SOFTBANK"));
var_dump(u("\x00\x00\x00\x2b", "UTF-8-Mobile#DOCOMO"), h("\xee\x98\xbe", "UTF-8-Mobile#DOCOMO"));
var_dump(h("\xf9\x86", "SJIS-Mobile#DOCOMO"), h("\xf7\x48", "SJIS-Mobile#KDDI"), h("\xfb\xd8", "SJIS-Mobile#SOFTBANK"));
var_dump(u("\x00\x0f\xee\x70", "SJIS-Mobile#SOFTBANK"), u("\x00\x0f\xee\x70", "UTF-8-Mobile#SOFTBANK"));
// lone Regional Indicator and a truncated pair
var_dump(u("\x00\x01\xf1\xe9", "SJIS-Mobile#SOFTBANK"), u("\x00\x01\xf1\xe9\x00\x00\x00A", "UTF-8-Mobile#KDDI-A"));
echo mb_get_info("illegal_chars"), "\n";
"#,
        r#"SJIS-Mobile#DOCOMO
string(4) "f89f"
string(32) "00000066000000380000003900000066"
string(4) "f985"
string(32) "00000066000000390000003800000035"
string(4) "3f3f"
string(32) "00000033000000660000003300000066"
SJIS-Mobile#KDDI
string(4) "f660"
string(32) "00000066000000360000003600000030"
string(4) "f489"
string(32) "00000066000000340000003800000039"
string(4) "f3d2"
string(32) "00000066000000330000006400000032"
SJIS-Mobile#SOFTBANK
string(4) "f98b"
string(32) "00000066000000390000003800000062"
string(4) "f7b0"
string(32) "00000066000000370000006200000030"
string(4) "fbb3"
string(32) "00000066000000620000006200000033"
UTF-8-Mobile#DOCOMO
string(6) "ee98be"
string(48) "000000650000006500000039000000380000006200000065"
string(6) "ee9ba0"
string(48) "000000650000006500000039000000620000006100000030"
string(16) "f09f87a8f09f87b3"
string(128) "00000066000000300000003900000066000000380000003700000061000000380000006600000030000000390000006600000038000000370000006200000033"
UTF-8-Mobile#KDDI-A
string(6) "ee9288"
string(48) "000000650000006500000039000000320000003800000038"
string(6) "eeae84"
string(48) "000000650000006500000061000000650000003800000034"
string(6) "eeac91"
string(48) "000000650000006500000061000000630000003900000031"
UTF-8-Mobile#KDDI-B
string(6) "eebda0"
string(48) "000000650000006500000062000000640000006100000030"
string(6) "eeb689"
string(48) "000000650000006500000062000000360000003800000039"
string(6) "eeb392"
string(48) "000000650000006500000062000000330000003900000032"
UTF-8-Mobile#SOFTBANK
string(6) "ee818a"
string(48) "000000650000006500000038000000310000003800000061"
string(6) "ee8890"
string(48) "000000650000006500000038000000380000003900000030"
string(6) "ee9493"
string(48) "000000650000006500000039000000340000003900000033"
ISO-2022-JP-MOBILE#KDDI
string(16) "1b244275411b2842"
string(128) "00000031000000620000003200000034000000340000003200000037000000350000003400000031000000310000006200000032000000380000003400000032"
string(16) "1b244271691b2842"
string(128) "00000031000000620000003200000034000000340000003200000037000000310000003600000039000000310000006200000032000000380000003400000032"
string(16) "1b244270541b2842"
string(128) "00000031000000620000003200000034000000340000003200000037000000300000003500000034000000310000006200000032000000380000003400000032"
string(24) "0000e0000001f6310000003f"
string(4) "f9fc"
string(2) "3f"
string(2) "2b"
string(8) "00002600"
string(8) "000fe82d"
string(8) "000fe82d"
string(8) "000fee70"
string(4) "fbd8"
string(6) "ee94b8"
string(2) "3f"
string(4) "3f41"
8
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn parse_str() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// mb_parse_str decodes the query string, then converts name and value from
// the detected encoding to the internal one.
mb_internal_encoding("UTF-8");
mb_http_input("pass");
var_dump(mb_parse_str("a=1&b%20c=2&x%5By%5D=3&d.e=4", $r), $r);

// detection: Shift_JIS bytes, internal UTF-8
mb_internal_encoding("UTF-8");
mb_detect_order(["Shift_JIS", "UTF-8"]);
var_dump(mb_parse_str("%93%FA%96%7B%8C%EA=x", $j), $j, mb_http_input("S"));

// register_variable semantics: leading spaces, dots and spaces in keys
parse_str("  foo=bar&a.b=1&c d=2", $p);
var_dump($p);
"#,
        r#"
Fatal error: Uncaught ValueError: mb_http_input(): Argument #1 ($type) must be one of "G", "P", "C", "S", "I", or "L" in /case.php:6
Stack trace:
#0 /case.php(6): mb_http_input('pass')
#1 {main}
  thrown in /case.php on line 6
"#.as_bytes(),
        255,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn sjis_mac() {
    super::assert_php(
        r#"<?php
// MacJapanese (SJIS-mac): single-byte specials and Apple gaiji entries
function h($s, $enc = "SJIS-mac") { return bin2hex(mb_convert_encoding($s, "UCS-4BE", $enc)); }
mb_substitute_character(0x3f);
var_dump(h("\x5c\x80\xa0\xfd\xfe\xff"));
var_dump(h("\x85\x91\x85\x91")); // U+F860 U+0030 U+002E, twice
var_dump(h("\xed\x40"));         // U+30A1 U+F87E (vertical kana)
var_dump(bin2hex(mb_convert_encoding("\x00\x00\x00\x5c", "SJIS-mac", "UCS-4BE")));
var_dump(bin2hex(mb_convert_encoding("\x00\x00\x00\xa5", "SJIS-mac", "UCS-4BE")));
var_dump(bin2hex(mb_convert_encoding("\x00\x00\xf8\x60\x00\x00\x00\x30\x00\x00\x00\x2e", "SJIS-mac", "UCS-4BE")));
var_dump(bin2hex(mb_convert_encoding("\x00\x00\xf8\x60\x00\x00\x00\x30", "SJIS-mac", "UCS-4BE")));
var_dump(bin2hex(mb_convert_encoding("\x00\x00\x20\x26\x00\x00\xf8\x7f", "SJIS-mac", "UCS-4BE")));
var_dump(bin2hex(mb_convert_encoding("\x00\x00\x20\x26", "SJIS-mac", "UCS-4BE")));
var_dump(h("\x85"));
var_dump(h("\x85\x20"));
"#,
        r#"string(56) "000000a50000005c000000a0000000a900002122000020260000f87f"
string(48) "0000f860000000300000002e0000f860000000300000002e"
string(16) "000030a10000f87e"
string(2) "80"
string(2) "5c"
string(4) "8591"
string(4) "3f3f"
string(2) "ff"
string(4) "8163"
string(8) "0000003f"
string(8) "0000003f"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn stateful_strcut() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// mb_strcut on stateful encodings goes through libmbfl's per-byte filters:
// unmappable characters are dropped by the ISO-2022-JP encoder (and reported
// in the middle of the stream), so the result differs from a plain re-encode.
function p($label, $v) {
    echo $label, ": [", bin2hex($v), "]\n";
}
$jis = mb_convert_encoding("漢字 abc カナ", 'JIS', 'UTF-8');
$iso = mb_convert_encoding("漢字 abc カナ", 'ISO-2022-JP', 'UTF-8');
$u2004 = mb_convert_encoding("漢字 abc カナ凜", 'ISO-2022-JP-2004', 'UTF-8');

foreach ([0, 3, 4, 5, 6, 8, 11, 100] as $n) {
    p("jis $n", mb_strcut($jis, 0, $n, 'JIS'));
    p("iso $n", mb_strcut($iso, 0, $n, 'ISO-2022-JP'));
    p("2004 $n", mb_strcut($u2004, 0, $n, 'ISO-2022-JP-2004'));
}

// the decoder emits JIS X 0201 GR kana, which ISO-2022-JP maps to fullwidth
// kana and JIS cannot encode at all
foreach (["\xA3", "\xA3a", "\xDAK", "\xDAKKKKKKK", "\x1B\x00"] as $s) {
    foreach (['JIS', 'ISO-2022-JP', 'ISO-2022-JP-2004', 'CP50220'] as $e) {
        p(bin2hex($s) . " $e", mb_strcut($s, 0, 100, $e));
    }
}
p('esc00 from 1', mb_strcut("\x1b\x00", 1, 100, 'JIS'));

// CP50220 holds halfwidth katakana back, so a truncation drops it
p('cp50220 FF FF', mb_strcut("\xFF\xFF", 0, 100, 'CP50220'));
p('cp50220 nuls', mb_strcut("\xCF\x00\x00\x00\x00\x00d\x00\x00", 0, 100, 'CP50220'));

// UTF-7 and UTF7-IMAP only use the legacy filters in mb_strcut
p('u7 01', mb_strcut("\x01", 0, 100, 'UTF-7'));
p('imap 01', mb_strcut("\x01", 0, 100, 'UTF7-IMAP'));
p('u7 +QxxC', mb_strcut("+QxxC", 0, 100, 'UTF-7'));
p('imap &i6o83', mb_strcut("&i6o\x83", 0, 100, 'UTF7-IMAP'));
p('imap &QxxC', mb_strcut("&QxxC", 0, 100, 'UTF7-IMAP'));

// UHC has its own mblen table, unlike EUC-KR
p('uhc 96', mb_strcut("\x96", 1, 1280, 'UHC'));
p('euc-kr 96', mb_strcut("\x96", 0, 1280, 'EUC-KR'));
"#,
        r#"jis 0: []
iso 0: []
2004 0: []
jis 3: []
iso 3: []
2004 3: []
jis 4: []
iso 4: []
2004 4: []
jis 5: []
iso 5: []
2004 5: []
jis 6: []
iso 6: []
2004 6: []
jis 8: [1b244234411b2842]
iso 8: [1b244234411b2842]
2004 8: []
jis 11: [1b244234413b7a1b284220]
iso 11: [1b244234413b7a1b284220]
2004 11: [1b24285134413b7a1b2842]
jis 100: [1b244234413b7a1b284220616263201b2442252b254a1b2842]
iso 100: [1b244234413b7a1b284220616263201b2442252b254a1b2842]
2004 100: [1b24285134413b7a1b284220616263201b242851252b254a74251b2842]
a3 JIS: []
a3 ISO-2022-JP: []
a3 ISO-2022-JP-2004: [3f]
a3 CP50220: []
a361 JIS: []
a361 ISO-2022-JP: [61]
a361 ISO-2022-JP-2004: [3f61]
a361 CP50220: []
da4b JIS: []
da4b ISO-2022-JP: [4b]
da4b ISO-2022-JP-2004: [3f4b]
da4b CP50220: []
da4b4b4b4b4b4b4b JIS: [1b2442005a1b2842]
da4b4b4b4b4b4b4b ISO-2022-JP: [4b4b4b4b4b4b4b]
da4b4b4b4b4b4b4b ISO-2022-JP-2004: [3f4b4b4b4b4b4b4b]
da4b4b4b4b4b4b4b CP50220: [1b2442256c1b2842]
1b00 JIS: [3f00]
1b00 ISO-2022-JP: [00]
1b00 ISO-2022-JP-2004: [3f]
1b00 CP50220: [3f00]
esc00 from 1: []
cp50220 FF FF: [3f]
cp50220 nuls: [1b2442255e001b2842]
u7 01: []
imap 01: [3f]
u7 +QxxC: [2b5178772d]
imap &i6o83: []
imap &QxxC: []
uhc 96: [96]
euc-kr 96: [96]
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn utf32_bom() {
    super::assert_php(
        r#"<?php
// ill-formed UTF-8, UTF-32 BOM/surrogate handling (Unicode conformance)
function h($s, $enc) { return bin2hex(mb_convert_encoding($s, "UCS-4BE", $enc)); }
mb_substitute_character(0xfffd);
var_dump(h("\xe0\x80\xb1\xe0\x80\xb2", "UTF-8"));
var_dump(h("\xf0\x80\x82\xa2", "UTF-8"));
var_dump(h("\xc0\xb1\xc2", "UTF-8"));
var_dump(h("\x00\x11\x00\x00", "UTF-32BE"));
var_dump(h("\x00\x00\x11\x00", "UTF-32LE"));
var_dump(h("\x00\x00\xfe\xff\x00\x10\xff\xff", "UTF-32"));
var_dump(h("\xff\xfe\x00\x00\xff\xff\x10\x00", "UTF-32"));
var_dump(h("\x00\x00\xfe\xff\x00\x00\xd8\x00", "UTF-32"));
var_dump(h("\x00\x00\xd8\x00", "UTF-32BE"));
var_dump(h("\xff\xff\xff\xff", "UCS-4BE"));
var_dump(h("\x00\x00\xd8\x00", "UCS-4BE"));
"#,
        r#"string(48) "0000fffd0000fffd0000fffd0000fffd0000fffd0000fffd"
string(32) "0000fffd0000fffd0000fffd0000fffd"
string(24) "0000fffd0000fffd0000fffd"
string(8) "0000fffd"
string(8) "0000fffd"
string(8) "0010ffff"
string(8) "0010ffff"
string(8) "0000fffd"
string(8) "0000fffd"
string(8) "0000fffd"
string(8) "0000d800"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn utf7() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// UTF-7 and UTF-7-IMAP: round trips, direct/shifted sections, invalid input
mb_substitute_character(0x25); // '%'

$strings = ["", "hello", "a+b", "日本語", "☺⛑", "𩸽", "a&b", "x/y,z", "ü", "\x00", "−"];
foreach (["UTF-7", "UTF7-IMAP"] as $enc) {
    foreach ($strings as $s) {
        $e = mb_convert_encoding($s, $enc, "UTF-8");
        printf("%s %-8s %-20s %s\n", $enc, bin2hex($s), $e, mb_convert_encoding($e, "UTF-8", $enc));
        var_dump(mb_check_encoding($e, $enc));
    }
}

// shifted sections, terminators and the '-' / '&-' escapes
foreach (["+-", "+-+-", "abc+-", "&-.&-", "&", "abc&", "+", "A +", "A +- B",
          "&ZeVnLIqe-", "+ZeVnLIqe", "&2GfePQ-", "+2Gc-", "+3j3YZw-", "+3j0-",
          "&RR8I", "&RR8IAAA", "+A", "+l", "+QxxC", "&QxxC", "&i6o\x83",
          "+", "A + B", "A +1 B", "A 1-1 B"] as $t) {
    printf("%-14s utf7=%-12s imap=%-12s ck=%d%d\n", $t,
        mb_convert_encoding($t, "UTF-8", "UTF-7"),
        mb_convert_encoding($t, "UTF-8", "UTF7-IMAP"),
        mb_check_encoding($t, "UTF-7"), mb_check_encoding($t, "UTF7-IMAP"));
}

// detection: ASCII-only encodings must not win over UTF-8 by default
var_dump(mb_detect_encoding("abc + abc", "UTF-7,UTF-8", true));
var_dump(mb_detect_encoding("abc + abc", "UTF-7,UTF-8"));
var_dump(mb_detect_encoding("日本語", ["UTF-8", "UTF-7"]));

// illegal characters, including a section which ends abruptly
mb_substitute_character("long");
echo mb_convert_encoding("\x01", "UTF-7", "UTF-8"), "|",
    mb_convert_encoding("+RR8I", "UTF-8", "UTF-7"), "|",
    mb_convert_encoding("&**-", "UTF-8", "UTF7-IMAP"), "\n";
mb_substitute_character("none");
echo "[", mb_convert_encoding("&**-", "UTF-8", "UTF7-IMAP"), "]\n";
mb_substitute_character(0x3f);
echo mb_convert_encoding("+AB4?", "UTF-7", "UTF-7"), "\n";
echo mb_convert_encoding(pack("N", 0x12345678), "UTF-7", "UCS-4BE"), "\n";
"#,
        b"UTF-7                               \nbool(true)\nUTF-7 68656c6c6f hello                hello\nbool(true)\nUTF-7 612b62   a+ACs-b              a+b\nbool(true)\nUTF-7 e697a5e69cace8aa9e +ZeVnLIqe-           \xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e\nbool(true)\nUTF-7 e298bae29b91 +Jjom0Q-             \xe2\x98\xba\xe2\x9b\x91\nbool(true)\nUTF-7 f0a9b8bd +2GfePQ-             \xf0\xa9\xb8\xbd\nbool(true)\nUTF-7 612662   a+ACY-b              a&b\nbool(true)\nUTF-7 782f792c7a x/y,z                x/y,z\nbool(true)\nUTF-7 c3bc     +APw-                \xc3\xbc\nbool(true)\nUTF-7 00       \0                    \0\nbool(true)\nUTF-7 e28892   +IhI-                \xe2\x88\x92\nbool(true)\nUTF7-IMAP                               \nbool(true)\nUTF7-IMAP 68656c6c6f hello                hello\nbool(true)\nUTF7-IMAP 612b62   a+b                  a+b\nbool(true)\nUTF7-IMAP e697a5e69cace8aa9e &ZeVnLIqe-           \xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e\nbool(true)\nUTF7-IMAP e298bae29b91 &Jjom0Q-             \xe2\x98\xba\xe2\x9b\x91\nbool(true)\nUTF7-IMAP f0a9b8bd &2GfePQ-             \xf0\xa9\xb8\xbd\nbool(true)\nUTF7-IMAP 612662   a&-b                 a&b\nbool(true)\nUTF7-IMAP 782f792c7a x/y,z                x/y,z\nbool(true)\nUTF7-IMAP c3bc     &APw-                \xc3\xbc\nbool(true)\nUTF7-IMAP 00       &AAA-                \0\nbool(true)\nUTF7-IMAP e28892   &IhI-                \xe2\x88\x92\nbool(true)\n+-             utf7=+            imap=+-           ck=11\n+-+-           utf7=++           imap=+-+-         ck=11\nabc+-          utf7=abc+         imap=abc+-        ck=11\n&-.&-          utf7=&-.&-        imap=&.&          ck=11\n&              utf7=&            imap=%            ck=10\nabc&           utf7=abc&         imap=abc%         ck=10\n+              utf7=             imap=+            ck=11\nA +            utf7=A            imap=A +          ck=11\nA +- B         utf7=A + B        imap=A +- B       ck=11\n&ZeVnLIqe-     utf7=&ZeVnLIqe-   imap=\xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e    ck=11\n+ZeVnLIqe      utf7=\xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e    imap=+ZeVnLIqe    ck=11\n&2GfePQ-       utf7=&2GfePQ-     imap=\xf0\xa9\xb8\xbd         ck=11\n+2Gc-          utf7=%            imap=+2Gc-        ck=01\n+3j3YZw-       utf7=%%           imap=+3j3YZw-     ck=01\n+3j0-          utf7=%            imap=+3j0-        ck=01\n&RR8I          utf7=&RR8I        imap=\xe4\x94\x9f%         ck=10\n&RR8IAAA       utf7=&RR8IAAA     imap=\xe4\x94\x9f\xe0\xa0\x80%      ck=10\n+A             utf7=%            imap=+A           ck=01\n+l             utf7=%            imap=+l           ck=01\n+QxxC          utf7=\xe4\x8c\x9c%         imap=+QxxC        ck=01\n&QxxC          utf7=&QxxC        imap=\xe4\x8c\x9c%         ck=10\n&i6o\x83          utf7=&i6o%        imap=\xe8\xae\xaa%         ck=00\n+              utf7=             imap=+            ck=11\nA + B          utf7=A  B         imap=A + B        ck=01\nA +1 B         utf7=A % B        imap=A +1 B       ck=01\nA 1-1 B        utf7=A 1-1 B      imap=A 1-1 B      ck=11\nstring(5) \"UTF-8\"\nstring(5) \"UTF-8\"\nstring(5) \"UTF-8\"\n+AAE-|\xe4\x94\x9f%|%*-\n[*-]\n+AB4?\n?\n",
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn utf8_length_slice() {
    super::assert_php(
        super::shared::MBSTRING_UTF8_LENGTH_SLICE,
        b"int(0)\nbool(true)\nint(0)\n0 \n0 \n0 \n0 \n0 \n0 \n0 \nint(7)\nbool(true)\nint(7)\n0 \n2 6263\n2 6566\n6 616263006465\n3 006465\n6 626300646566\n0 \nint(5)\nbool(true)\nint(5)\n0 \n5 cea3e4b8ad\n7 e69687f09f9880\n11 efbbbfcea3e4b8ade69687\n8 cea3e4b8ade69687\n12 cea3e4b8ade69687f09f9880\n0 \nint(4)\nbool(true)\nint(4)\n0 \n6 cc81f09f8c8f\n7 f09f8c8fe284aa\n7 65cc81f09f8c8f\n7 65cc81f09f8c8f\n9 cc81f09f8c8fe284aa\n0 \nint(2)\nbool(false)\nint(2)\n0 \n1 3f\n2 3f3f\n1 3f\n1 3f\n1 3f\n0 \nint(3)\nbool(false)\nint(3)\n0 \n2 3f3f\n2 3f3f\n2 3f3f\n2 3f3f\n2 3f3f\n0 \nint(3)\nbool(false)\nint(3)\n0 \n2 3f3f\n2 3f3f\n2 3f3f\n2 3f3f\n2 3f3f\n0 \nint(4)\nbool(false)\nint(4)\n0 \n2 3f3f\n2 3f3f\n3 3f3f3f\n3 3f3f3f\n3 3f3f3f\n0 \nint(1)\nbool(false)\nint(1)\n0 \n0 \n1 3f\n0 \n0 \n0 \n0 \nint(1)\nbool(false)\nint(1)\n0 \n0 \n1 3f\n0 \n0 \n0 \n0 \nint(1)\nbool(false)\nint(1)\n0 \n0 \n1 3f\n0 \n0 \n0 \n0 \nint(1)\nbool(false)\nint(1)\n0 \n0 \n1 3f\n0 \n0 \n0 \n0 \nint(4)\nbool(false)\nint(4)\n0 \n2 3f21\n2 2179\n3 783f21\n3 783f21\n3 3f2179\n0 \nint(16)\nbool(false)\nint(16)\n0 \n2 6161\n2 613f\n15 616161616161616161616161\n3 616161\n15 616161616161616161616161\n0 \nint(2048)\nbool(true)\nint(2048)\n0 \n6 f09f9880cea3\n6 cea3f09f9880\n6140 cea3f09f9880cea3f09f9880\n8 cea3f09f9880cea3\n6142 f09f9880cea3f09f9880cea3\n0 \n62\n3f3f623f\n3f3f623f\nefbfbdefbfbd62efbfbd\nstring(25) \"a\xce\xa3\xe4\xb8\xad\xf0\x9f\x8c\x8f\xf0\x9f\x98\x80a\xce\xa3\xe4\xb8\xad\xf0\x9f\x8c\x8fa\"\nbool(true)\nbool(false)\nint(2)\nstring(2) \"b\0\"\nbool(true)\nint(8)\nbool(false)\nint(9)\nbool(true)\nint(8)\nbool(false)\nint(9)\nbool(true)\nbool(false)\nint(9)\nbool(true)\nint(3)\nbool(true)\nint(3)\nbool(false)\nint(2)\nbool(false)\nint(2)\nbool(true)\nint(4)\nbool(true)\nint(4)\nbool(false)\nint(4)\nbool(true)\nint(3)\nbool(true)\nint(1)\nbool(false)\nint(2)\nbool(true)\nint(2)\nbool(true)\nint(4)\nbool(true)\nint(7)\nbool(true)\nint(3)\nbool(true)\nint(2)\nbool(false)\nint(2)\nbool(true)\nint(4)\nbool(true)\nint(4)\nbool(true)\nint(3)\nbool(true)\nint(3)\nbool(false)\nint(2)\nbool(false)\nint(2)\nbool(true)\nint(4)\nbool(true)\nint(4)\nmb_strlen(): Argument #2 ($encoding) must be a valid encoding, \"no-such-encoding\" given\nmb_check_encoding(): Argument #2 ($encoding) must be a valid encoding, \"no-such-encoding\" given\nint(3)\nd83dde00\nd83dde00\nint(4)\nd83dde00\n03a3\nint(3)\n3dd800de\n3dd800de\nint(4)\n3dd800de\na303\nint(3)\nd83dde00\nd83dde00\nint(4)\nd83dde00\n03a3\nbool(false)\nint(3)\n",
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn utf8_overlong() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// 0xC0 and 0xC1 are not UTF-8 lead bytes (php-src 71a94c2225b); mblen_table_utf8
// says 1 for them, so they split as single bytes instead of starting a 2-byte
// sequence. The decoder still rejects the overlong pair.
foreach (["\xC0\x80A", "\xC0\xC1", "\xC0"] as $s) {
    echo bin2hex($s), "\n";
    var_dump(array_map('bin2hex', mb_str_split($s)));
    var_dump(mb_strlen($s, 'UTF-8'));
    var_dump(bin2hex(mb_substr($s, 1, null, 'UTF-8')));
    var_dump(bin2hex(mb_substr($s, 0, 2, 'UTF-8')));
    var_dump(bin2hex(mb_convert_encoding($s, 'UTF-8', 'UTF-8')));
    var_dump(mb_check_encoding($s, 'UTF-8'));
}
"#,
        r#"c08041
array(3) {
  [0]=>
  string(2) "c0"
  [1]=>
  string(2) "80"
  [2]=>
  string(2) "41"
}
int(3)
string(4) "3f41"
string(4) "3f3f"
string(6) "3f3f41"
bool(false)
c0c1
array(2) {
  [0]=>
  string(2) "c0"
  [1]=>
  string(2) "c1"
}
int(2)
string(2) "3f"
string(4) "3f3f"
string(4) "3f3f"
bool(false)
c0
array(1) {
  [0]=>
  string(2) "c0"
}
int(1)
string(0) ""
string(2) "3f"
string(2) "3f"
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn regex_encodings() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// Capture offsets and group names use the byte representation selected by
// mb_regex_encoding(), including after a multibyte character.
foreach (['UTF-8', 'UTF-16BE', 'UTF-16LE', 'UTF-32BE', 'UTF-32LE'] as $enc) {
    mb_regex_encoding($enc);
    $convert = fn($s) => mb_convert_encoding($s, $enc, 'UTF-8');
    $subject = $convert("😀Éあa😀éb");
    echo mb_regex_encoding(), "\n";
    var_dump(mb_eregi($convert('(?<letter>é)([[:alpha:]])'), $subject, $m));
    foreach ($m as $name => $value) {
        var_dump(is_int($name) ? $name : bin2hex($name), bin2hex($value));
    }
    mb_ereg_search_init($subject, $convert('😀.'));
    var_dump(mb_ereg_search_pos(), mb_ereg_search_pos(), mb_ereg_search_getpos());
    var_dump(array_map('bin2hex', mb_split($convert('😀'), $subject)));
    var_dump(bin2hex(mb_eregi_replace($convert('é'), $convert('Z'), $subject)));
    var_dump(mb_ereg_match($convert('😀\\w'), $subject));
}
foreach (['EUC-JP', 'SJIS', 'BIG-5', 'EUC-CN', 'EUC-KR', 'EUC-TW'] as $enc) {
    mb_regex_encoding($enc);
    $str = mb_convert_encoding('日b', $enc, 'UTF-8');
    echo mb_regex_encoding(), "\n";
    mb_ereg_search_init($str, '(.)$');
    var_dump(mb_ereg_search_pos(), mb_ereg_search_getregs());
    if ($enc === 'EUC-JP' || $enc === 'SJIS') {
        $kana = mb_convert_encoding('bあア', $enc, 'UTF-8');
        mb_ereg_search_init($kana, '\p{Hiragana}|\p{Katakana}');
        var_dump(mb_ereg_search_pos(), mb_ereg_search_pos());
    }
}
foreach (['ISO-8859-1' => 'Éé', 'ISO-8859-7' => 'Αα', 'KOI8-R' => 'Яя'] as $enc => $str) {
    mb_regex_encoding($enc);
    $s = mb_convert_encoding($str, $enc, 'UTF-8');
    var_dump(mb_eregi($s[0], $s[1]), mb_ereg('[[:upper:]][[:lower:]]', $s));
}
mb_regex_encoding('UTF-16LE');
var_dump(mb_ereg(".\0", "\0\xd8A\0"), mb_ereg(".\0", "\0\xdc"));
foreach (['ASCII', 'ISO-8859-1', 'SJIS', 'EUC-JP'] as $enc) {
    mb_regex_encoding($enc);
    var_dump(bin2hex(mb_ereg_replace('[[:blank:]]+', '.', "\x08\t \x08")));
    if ($enc == 'SJIS' || $enc == 'EUC-JP') {
        $text = mb_convert_encoding('字', $enc, 'UTF-8');
        foreach (['word', 'print', 'graph', 'alpha'] as $class) {
            var_dump(mb_ereg("[[:$class:]]", $text));
        }
    }
}
foreach (['ASCII', 'ISO-8859-1', 'SJIS', 'EUC-JP'] as $enc) {
    mb_regex_encoding($enc);
    var_dump(mb_ereg('\p{Word}\p{XDigit}', 'ye'), mb_ereg('\p{ASCII}', 'A'));
    var_dump(@mb_ereg('\p{word}', 'x'));
}
"#,
        r#"UTF-8
bool(true)
int(0)
string(10) "c389e38182"
int(1)
string(4) "c389"
string(12) "6c6574746572"
string(4) "c389"
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(6)
}
array(2) {
  [0]=>
  int(10)
  [1]=>
  int(6)
}
int(16)
array(3) {
  [0]=>
  string(0) ""
  [1]=>
  string(12) "c389e3818261"
  [2]=>
  string(6) "c3a962"
}
string(30) "f09f98805ae3818261f09f98805a62"
bool(true)
UTF-16
bool(true)
int(0)
string(8) "00c93042"
int(1)
string(4) "00c9"
string(24) "006c00650074007400650072"
string(4) "00c9"
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(6)
}
array(2) {
  [0]=>
  int(10)
  [1]=>
  int(6)
}
int(16)
array(3) {
  [0]=>
  string(0) ""
  [1]=>
  string(12) "00c930420061"
  [2]=>
  string(8) "00e90062"
}
string(36) "d83dde00005a30420061d83dde00005a0062"
bool(true)
UTF-16LE
bool(true)
int(0)
string(8) "c9004230"
int(1)
string(4) "c900"
string(24) "6c0065007400740065007200"
string(4) "c900"
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(6)
}
array(2) {
  [0]=>
  int(10)
  [1]=>
  int(6)
}
int(16)
array(3) {
  [0]=>
  string(0) ""
  [1]=>
  string(12) "c90042306100"
  [2]=>
  string(8) "e9006200"
}
string(36) "3dd800de5a00423061003dd800de5a006200"
bool(true)
UCS-4
bool(true)
int(0)
string(16) "000000c900003042"
int(1)
string(8) "000000c9"
string(48) "0000006c0000006500000074000000740000006500000072"
string(8) "000000c9"
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(8)
}
array(2) {
  [0]=>
  int(16)
  [1]=>
  int(8)
}
int(24)
array(3) {
  [0]=>
  string(0) ""
  [1]=>
  string(24) "000000c90000304200000061"
  [2]=>
  string(16) "000000e900000062"
}
string(56) "0001f6000000005a00003042000000610001f6000000005a00000062"
bool(true)
UCS-4LE
bool(true)
int(0)
string(16) "c900000042300000"
int(1)
string(8) "c9000000"
string(48) "6c0000006500000074000000740000006500000072000000"
string(8) "c9000000"
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(8)
}
array(2) {
  [0]=>
  int(16)
  [1]=>
  int(8)
}
int(24)
array(3) {
  [0]=>
  string(0) ""
  [1]=>
  string(24) "c90000004230000061000000"
  [2]=>
  string(16) "e900000062000000"
}
string(56) "00f601005a000000423000006100000000f601005a00000062000000"
bool(true)
EUC-JP
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(1)
}
array(2) {
  [0]=>
  string(1) "b"
  [1]=>
  string(1) "b"
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(2)
}
SJIS
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(1)
}
array(2) {
  [0]=>
  string(1) "b"
  [1]=>
  string(1) "b"
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(2)
}
BIG5
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(1)
}
array(2) {
  [0]=>
  string(1) "b"
  [1]=>
  string(1) "b"
}
EUC-CN
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(1)
}
array(2) {
  [0]=>
  string(1) "b"
  [1]=>
  string(1) "b"
}
EUC-KR
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(1)
}
array(2) {
  [0]=>
  string(1) "b"
  [1]=>
  string(1) "b"
}
EUC-TW
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(1)
}
array(2) {
  [0]=>
  string(1) "b"
  [1]=>
  string(1) "b"
}
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
string(6) "082e08"
string(6) "082e08"
string(6) "082e08"
bool(true)
bool(true)
bool(true)
bool(false)
string(6) "082e08"
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn regex_limits() {
    super::assert_php(
        r#"<?php
// requires: mbstring
mb_regex_encoding('UTF-8');
foreach ([499, 500, 501, 502, 0] as $limit) {
    ini_set('mbstring.regex_stack_limit', $limit);
    foreach (['x+', 'x*', '\w+$', '^([a-z]+)$', '[[:alpha:]]*', '\p{L}+', '(?:\s+)$'] as $pattern) {
        $s = str_repeat(str_contains($pattern, '\s') ? ' ' : 'x', 500);
        var_dump(mb_ereg($pattern, $s), mb_ereg_match($pattern, $s));
    }
    var_dump(mb_ereg('\w+', str_repeat('日', 500)));
}
ini_set('mbstring.regex_stack_limit', 500);
var_dump(mb_ereg_replace('[x]+', '!', str_repeat('x', 500)));
ini_set('mbstring.regex_stack_limit', 100000);
var_dump(mb_split('\d', '123', PHP_INT_MIN));
var_dump(mb_ereg('(?<z>a)(?<a>b)(?<z>c)?', 'abc', $matches), $matches);
var_dump(mb_ereg_replace_callback('(?<z>a)|(?<z>b)', fn($m) => '[' . $m['z'] . ']', 'ba'));
var_dump(mb_ereg('(?<name>x)\k<missing>', 'x'));
foreach ([500, 501] as $limit) {
    ini_set('mbstring.regex_stack_limit', $limit);
    var_dump(mb_ereg('日+', str_repeat('日', 500)), mb_ereg('日*', str_repeat('日', 500)));
}
$pattern = '';
for ($i = 0; $i < 75; $i++) {
    $pattern .= "(?<n$i>.)";
}
mb_ereg($pattern, str_repeat('a', 75), $m);
echo implode(',', array_filter(array_keys($m), 'is_string')), "\n";
foreach ([499, 500, 501, 999, 1000, 1001, 1002, 1003] as $limit) {
    ini_set('mbstring.regex_stack_limit', $limit);
    foreach ([' \s+$', '\s+(?=$)', '(?:\s|(?!)x)+$', '( )+', '(  )*', '(?<g> )+'] as $pattern) {
        var_dump(mb_ereg($pattern, str_repeat(' ', 500)));
    }
}
ini_set('mbstring.regex_stack_limit', 999);
var_dump(mb_ereg('(x){2,}', str_repeat('x', 500)));
ini_set('mbstring.regex_stack_limit', 100000);
foreach (['[[:alpha:]0]|[[:digit:]]+', '[a[b]c]+', '[\\s]+', '(?x:\s+)', '\\\\s+', '(?=\d+)\w+'] as $pattern) {
    var_dump(mb_ereg_replace($pattern, '!', 'ab 123\ss'));
}
"#,
        r#"bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)

Warning: mb_ereg_replace(): mbregex search failure in php_mbereg_replace_exec(): match-stack limit over in /case.php on line 13
bool(false)
array(4) {
  [0]=>
  string(0) ""
  [1]=>
  string(0) ""
  [2]=>
  string(0) ""
  [3]=>
  string(0) ""
}
bool(true)
array(6) {
  [0]=>
  string(3) "abc"
  [1]=>
  string(1) "a"
  [2]=>
  string(1) "b"
  [3]=>
  string(1) "c"
  ["a"]=>
  string(1) "b"
  ["z"]=>
  string(1) "c"
}
string(6) "[b][a]"

Warning: mb_ereg(): mbregex compile err: undefined name <missing> reference in /case.php on line 18
bool(false)
bool(true)
bool(false)
bool(true)
bool(true)
n71,n56,n48,n72,n57,n49,n0,n64,n73,n58,n1,n65,n74,n66,n2,n67,n3,n59,n68,n4,n10,n69,n5,n11,n20,n6,n12,n21,n7,n13,n22,n8,n14,n30,n9,n15,n31,n23,n16,n40,n32,n24,n17,n41,n33,n25,n42,n34,n26,n50,n18,n43,n35,n27,n51,n19,n36,n60,n28,n52,n44,n37,n61,n29,n53,n45,n38,n62,n54,n46,n70,n63,n55,n47,n39
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
string(7) "!! !\!!"
string(8) "! 123\ss"
string(9) "ab!123\ss"
string(9) "ab!123\ss"
string(7) "ab 123!"
string(7) "ab !\ss"
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn regex_retry_sequences() {
    super::assert_php(
        r#"<?php
// requires: mbstring
mb_regex_encoding('UTF-8');

foreach ([
    ['x+z|x+x', 'xxxxx'],
    ['x+?x+y', 'xxxxxy'],
    ['x+x+y', 'xxxxxy'],
    ['x+x+z|x+', 'xxxxx'],
    ['(.+)\\1', 'xxxxx'],
    ['(.+)\\1', '!xxxxx'],
] as [$pattern, $subject]) {
    echo $pattern, " ";
    foreach ([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0] as $limit) {
        ini_set('mbstring.regex_retry_limit', $limit);
        echo (int) mb_ereg($pattern, $subject), (int) mb_ereg_match($pattern, $subject), " ";
    }
    echo "\n";
}

ini_set('mbstring.regex_retry_limit', 1000000);
foreach ([0, 100000] as $limit) {
    ini_set('mbstring.regex_stack_limit', $limit);
    foreach ([
        ['(.*)a\\1f', 'babfbac'],
        ['(.*)a\\1f', 'bacbabf'],
        ['((.*)a\\2f)', 'bacbabf'],
        ['(.*)a\\1f', "baczzzzzz\nbazz\nzzzzbabf"],
        ['(.+)\\1', 'a日😀日😀'],
    ] as [$pattern, $subject]) {
        mb_ereg_search_init($subject, $pattern);
        var_dump(mb_ereg_search_pos(), mb_ereg_search_getregs());
    }
}

// PHP supplies the longest-match option when compiling the expression.
// Searching retrieves the best match, while the anchored API returns false.
foreach (['l', 'ln', 'r'] as $options) {
    mb_regex_set_options($options);
    var_dump(mb_ereg_match('x|xx', 'xx'), mb_ereg('x|xx', 'xx', $matches), $matches);
}
var_dump(mb_ereg_match('x+', 'xx', 'l'), mb_ereg_match('x+', 'xx', 'r'));
"#,
        b"x+z|x+x 00 00 00 11 11 11 11 11 11 11 11 \n\
x+?x+y 00 11 11 11 11 11 11 11 11 11 11 \n\
x+x+y 00 00 11 11 11 11 11 11 11 11 11 \n\
x+x+z|x+ 00 00 00 00 00 00 00 00 00 11 11 \n\
(.+)\\1 00 00 00 11 11 11 11 11 11 11 11 \n\
(.+)\\1 00 00 00 00 00 00 10 10 10 10 10 \n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(0)\n\
\x20\x20[1]=>\n\
\x20\x20int(4)\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20string(4) \"babf\"\n\
\x20\x20[1]=>\n\
\x20\x20string(1) \"b\"\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(3)\n\
\x20\x20[1]=>\n\
\x20\x20int(4)\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20string(4) \"babf\"\n\
\x20\x20[1]=>\n\
\x20\x20string(1) \"b\"\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(3)\n\
\x20\x20[1]=>\n\
\x20\x20int(4)\n\
}\n\
array(3) {\n\
\x20\x20[0]=>\n\
\x20\x20string(4) \"babf\"\n\
\x20\x20[1]=>\n\
\x20\x20string(4) \"babf\"\n\
\x20\x20[2]=>\n\
\x20\x20string(1) \"b\"\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(19)\n\
\x20\x20[1]=>\n\
\x20\x20int(4)\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20string(4) \"babf\"\n\
\x20\x20[1]=>\n\
\x20\x20string(1) \"b\"\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(1)\n\
\x20\x20[1]=>\n\
\x20\x20int(14)\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20string(14) \"\xe6\x97\xa5\xf0\x9f\x98\x80\xe6\x97\xa5\xf0\x9f\x98\x80\"\n\
\x20\x20[1]=>\n\
\x20\x20string(7) \"\xe6\x97\xa5\xf0\x9f\x98\x80\"\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(0)\n\
\x20\x20[1]=>\n\
\x20\x20int(4)\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20string(4) \"babf\"\n\
\x20\x20[1]=>\n\
\x20\x20string(1) \"b\"\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(3)\n\
\x20\x20[1]=>\n\
\x20\x20int(4)\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20string(4) \"babf\"\n\
\x20\x20[1]=>\n\
\x20\x20string(1) \"b\"\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(3)\n\
\x20\x20[1]=>\n\
\x20\x20int(4)\n\
}\n\
array(3) {\n\
\x20\x20[0]=>\n\
\x20\x20string(4) \"babf\"\n\
\x20\x20[1]=>\n\
\x20\x20string(4) \"babf\"\n\
\x20\x20[2]=>\n\
\x20\x20string(1) \"b\"\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(19)\n\
\x20\x20[1]=>\n\
\x20\x20int(4)\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20string(4) \"babf\"\n\
\x20\x20[1]=>\n\
\x20\x20string(1) \"b\"\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(1)\n\
\x20\x20[1]=>\n\
\x20\x20int(14)\n\
}\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20string(14) \"\xe6\x97\xa5\xf0\x9f\x98\x80\xe6\x97\xa5\xf0\x9f\x98\x80\"\n\
\x20\x20[1]=>\n\
\x20\x20string(7) \"\xe6\x97\xa5\xf0\x9f\x98\x80\"\n\
}\n\
bool(false)\n\
bool(true)\n\
array(1) {\n\
\x20\x20[0]=>\n\
\x20\x20string(2) \"xx\"\n\
}\n\
bool(false)\n\
bool(true)\n\
array(1) {\n\
\x20\x20[0]=>\n\
\x20\x20string(2) \"xx\"\n\
}\n\
bool(true)\n\
bool(true)\n\
array(1) {\n\
\x20\x20[0]=>\n\
\x20\x20string(1) \"x\"\n\
}\n\
bool(false)\n\
bool(true)\n",
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn regex_stack_sequences() {
    super::assert_php(
        r#"<?php
// requires: mbstring
mb_regex_encoding('UTF-8');

function check_limit($pattern, $subject, $limits) {
    echo $pattern, " ";
    foreach ($limits as $limit) {
        ini_set('mbstring.regex_stack_limit', $limit);
        echo (int) mb_ereg($pattern, $subject), (int) mb_ereg_match($pattern, $subject), " ";
    }
    echo "\n";
}

foreach (['x', '日', '😀'] as $char) {
    $s = str_repeat($char, 500);
    foreach (['x+x', 'x+x+', 'x+(?=$)', '(?<=x)x+$', '[x]+x', '(x+)(x+)', '.{2,}'] as $pattern) {
        check_limit(str_replace('x', $char, $pattern), $s, [498, 499, 500, 501, 502, 0]);
    }
    foreach (['(x)+(x)+', '(?<a>x)+(?<b>x)+', '(?:x|z)+'] as $pattern) {
        check_limit(str_replace('x', $char, $pattern), $s, [999, 1000, 1001, 1002, 1003]);
    }
    check_limit($char . '+y+z', $s . str_repeat('y', 500) . 'z', [499, 500, 501, 999, 1000]);
}

// A failed candidate can change the stack available at the next position.
$word = str_repeat('y', 250);
foreach (['', '!', '😀'] as $prefix) {
    check_limit('\\w+', $prefix . $word, [1, 160, 161, 250, 251, 319, 320]);
    check_limit('\\w+y+', $prefix . $word . 'z', [1, 249, 250, 251]);
}
foreach ([24, 25] as $count) {
    check_limit(str_repeat('()', $count) . 'y+', $word, [1, 160, 249, 250]);
}

// Reuse a compiled pattern under different limits. A failed search must
// leave subsequent searches and replacements able to capture the suffix.
$s = str_repeat('x', 500);
mb_ereg_search_init($s, '(x+)(x+)');
foreach ([499, 500, 499, 0] as $limit) {
    ini_set('mbstring.regex_stack_limit', $limit);
    mb_ereg_search_setpos(0);
    var_dump(mb_ereg_search_pos(), mb_ereg_search_getpos());
    if (mb_ereg('(x+)(x+)', $s, $m)) {
        var_dump(strlen($m[1]), $m[2]);
    }
    var_dump(mb_ereg_replace('x+x', '!', $s));
}

foreach (['x', '日'] as $char) {
    $s = str_repeat($char, 500) . 'y';
    foreach (['x{10,}', 'x{11,}', '.{11,}', '[xy]{6}x+', '(x{2}){3,}'] as $pattern) {
        check_limit(str_replace('x', $char, $pattern), $s, [490, 491, 497, 498, 500, 991, 992, 993, 994]);
    }
    foreach (['(x+)\\1', '(.+)\\1', '(.*)\\1', '(?<a>x+)\\k<a>'] as $pattern) {
        check_limit(str_replace('x', $char, $pattern), $s, [500, 501, 502, 503, 504]);
    }
}
"#,
        b"x+x 00 00 11 11 11 11 \n\
x+x+ 00 00 11 11 11 11 \n\
x+(?=$) 00 00 00 11 11 11 \n\
(?<=x)x+$ 00 00 10 10 10 10 \n\
[x]+x 00 00 11 11 11 11 \n\
(x+)(x+) 00 00 11 11 11 11 \n\
.{2,} 00 11 11 11 11 11 \n\
(x)+(x)+ 00 00 11 11 11 \n\
(?<a>x)+(?<b>x)+ 00 00 11 11 11 \n\
(?:x|z)+ 00 00 00 11 11 \n\
x+y+z 11 11 11 11 11 \n\
\xe6\x97\xa5+\xe6\x97\xa5 00 00 11 11 11 11 \n\
\xe6\x97\xa5+\xe6\x97\xa5+ 00 00 11 11 11 11 \n\
\xe6\x97\xa5+(?=$) 00 00 00 11 11 11 \n\
(?<=\xe6\x97\xa5)\xe6\x97\xa5+$ 00 00 10 10 10 10 \n\
[\xe6\x97\xa5]+\xe6\x97\xa5 00 00 11 11 11 11 \n\
(\xe6\x97\xa5+)(\xe6\x97\xa5+) 00 00 11 11 11 11 \n\
.{2,} 00 11 11 11 11 11 \n\
(\xe6\x97\xa5)+(\xe6\x97\xa5)+ 00 00 11 11 11 \n\
(?<a>\xe6\x97\xa5)+(?<b>\xe6\x97\xa5)+ 00 00 11 11 11 \n\
(?:\xe6\x97\xa5|z)+ 00 00 00 11 11 \n\
\xe6\x97\xa5+y+z 11 11 11 11 11 \n\
\xf0\x9f\x98\x80+\xf0\x9f\x98\x80 00 00 11 11 11 11 \n\
\xf0\x9f\x98\x80+\xf0\x9f\x98\x80+ 00 00 11 11 11 11 \n\
\xf0\x9f\x98\x80+(?=$) 00 00 00 11 11 11 \n\
(?<=\xf0\x9f\x98\x80)\xf0\x9f\x98\x80+$ 00 00 10 10 10 10 \n\
[\xf0\x9f\x98\x80]+\xf0\x9f\x98\x80 00 00 11 11 11 11 \n\
(\xf0\x9f\x98\x80+)(\xf0\x9f\x98\x80+) 00 00 11 11 11 11 \n\
.{2,} 00 11 11 11 11 11 \n\
(\xf0\x9f\x98\x80)+(\xf0\x9f\x98\x80)+ 00 00 11 11 11 \n\
(?<a>\xf0\x9f\x98\x80)+(?<b>\xf0\x9f\x98\x80)+ 00 00 11 11 11 \n\
(?:\xf0\x9f\x98\x80|z)+ 00 00 00 11 11 \n\
\xf0\x9f\x98\x80+y+z 11 11 11 11 11 \n\
\\w+ 11 11 11 11 11 11 11 \n\
\\w+y+ 11 11 11 11 \n\
\\w+ 00 00 00 00 10 10 10 \n\
\\w+y+ 00 00 10 10 \n\
\\w+ 00 00 00 00 10 10 10 \n\
\\w+y+ 00 00 10 10 \n\
()()()()()()()()()()()()()()()()()()()()()()()()y+ 11 11 11 11 \n\
()()()()()()()()()()()()()()()()()()()()()()()()()y+ 00 00 00 11 \n\
\n\
Warning: mb_ereg_search_pos(): mbregex search failure in mbregex_search(): match-stack limit over in /case.php on line 42\n\
bool(false)\n\
int(0)\n\
\n\
Warning: mb_ereg_replace(): mbregex search failure in php_mbereg_replace_exec(): match-stack limit over in /case.php on line 46\n\
bool(false)\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(0)\n\
\x20\x20[1]=>\n\
\x20\x20int(500)\n\
}\n\
int(500)\n\
int(499)\n\
string(1) \"x\"\n\
string(1) \"!\"\n\
\n\
Warning: mb_ereg_search_pos(): mbregex search failure in mbregex_search(): match-stack limit over in /case.php on line 42\n\
bool(false)\n\
int(0)\n\
\n\
Warning: mb_ereg_replace(): mbregex search failure in php_mbereg_replace_exec(): match-stack limit over in /case.php on line 46\n\
bool(false)\n\
array(2) {\n\
\x20\x20[0]=>\n\
\x20\x20int(0)\n\
\x20\x20[1]=>\n\
\x20\x20int(500)\n\
}\n\
int(500)\n\
int(499)\n\
string(1) \"x\"\n\
string(1) \"!\"\n\
x{10,} 00 11 11 11 11 11 11 11 11 \n\
x{11,} 00 00 00 00 00 00 11 11 11 \n\
.{11,} 00 00 00 00 00 00 00 00 11 \n\
[xy]{6}x+ 00 00 00 00 00 11 11 11 11 \n\
(x{2}){3,} 00 00 00 11 11 11 11 11 11 \n\
(x+)\\1 00 00 11 11 11 \n\
(.+)\\1 00 00 00 11 11 \n\
(.*)\\1 00 00 00 00 11 \n\
(?<a>x+)\\k<a> 00 00 11 11 11 \n\
\xe6\x97\xa5{10,} 00 11 11 11 11 11 11 11 11 \n\
\xe6\x97\xa5{11,} 00 00 00 00 00 00 11 11 11 \n\
.{11,} 00 00 00 00 00 00 00 00 11 \n\
[\xe6\x97\xa5y]{6}\xe6\x97\xa5+ 00 00 00 00 00 11 11 11 11 \n\
(\xe6\x97\xa5{2}){3,} 00 00 00 11 11 11 11 11 11 \n\
(\xe6\x97\xa5+)\\1 00 00 11 11 11 \n\
(.+)\\1 00 00 00 11 11 \n\
(.*)\\1 00 00 00 00 11 \n\
(?<a>\xe6\x97\xa5+)\\k<a> 00 00 11 11 11 \n",
        0,
    );
}
