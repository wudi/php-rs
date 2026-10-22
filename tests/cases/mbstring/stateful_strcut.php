<?php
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
