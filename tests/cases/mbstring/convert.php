<?php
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
