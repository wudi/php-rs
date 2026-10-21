<?php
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
