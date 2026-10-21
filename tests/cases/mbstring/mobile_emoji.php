<?php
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
