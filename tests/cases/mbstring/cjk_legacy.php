<?php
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
