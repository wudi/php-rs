<?php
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
