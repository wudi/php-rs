<?php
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
