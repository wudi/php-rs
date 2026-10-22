<?php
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
