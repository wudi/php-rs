<?php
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
