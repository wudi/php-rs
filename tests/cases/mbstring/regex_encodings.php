<?php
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
