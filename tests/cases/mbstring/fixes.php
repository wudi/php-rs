<?php
// requires: mbstring
// mb_substr / mb_str_pad: PHP_INT_MIN arguments and fixed-width encodings
foreach ([['mb_substr', [PHP_INT_MIN, 1]], ['mb_substr', [0, PHP_INT_MIN]]] as [$f, $args]) {
    try {
        $f("abc", ...$args);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
$utf32 = mb_convert_encoding("Σὲ ▶", 'UTF-32', 'UTF-8');
var_dump(bin2hex(mb_substr($utf32, 1, 2, 'UTF-32')));
var_dump(bin2hex(mb_substr($utf32, -1, null, 'UTF-32')));
var_dump(bin2hex(mb_str_pad($utf32, 5, " ", STR_PAD_BOTH, 'UTF-32')));
try {
    mb_str_pad($utf32, 5, "1", STR_PAD_RIGHT, "UTF-32");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
echo mb_strlen($utf32, 'UTF-32'), "\n";

// detection: byte encodings are never candidates; demerits pick Windows-1252
$s = "Th\xe9 \x93quoted\x94 caf\xe9";
var_dump(mb_detect_encoding($s, mb_list_encodings()));
var_dump(mb_detect_encoding("abc", ["UTF-8", "ASCII"]));

// mb_convert_variables converts arrays and objects in place
class Holder {
    public $a;
    public $b;
    public function __construct($a, $b) {
        $this->a = $a;
        $this->b = $b;
    }
}
$euc = mb_convert_encoding("日本語", 'EUC-JP', 'UTF-8');
$o = new Holder($euc, [$euc]);
$arr = [$euc, ['k' => $euc]];
var_dump(mb_convert_variables('UTF-8', 'auto', $o, $arr));
var_dump($o->a, $o->b[0], $arr[0], $arr[1]['k']);

// mb_ereg_search_pos without a pattern
mb_ereg_search_init("abc");
mb_ereg_search_init("abc", "b");
var_dump(mb_ereg_search_pos());

// the deprecation is attributed to ini_set, even when clearing the value
ini_set('mbstring.internal_encoding', 'EUC-JP');
var_dump(mb_internal_encoding());
ini_set('mbstring.internal_encoding', '');
var_dump(mb_internal_encoding());
