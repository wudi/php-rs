<?php
// bcdivmod / bcpowmod and their method forms
var_dump(bcdivmod("7", "2", 0));
var_dump(bcdivmod("-7", "2", 0));
var_dump(bcdivmod("7.5", "2", 1));
echo bcpowmod("4", "13", "497", 0), "\n";
echo bcpowmod("2", "10", "1000"), "\n";
$n = new BcMath\Number("7");
$d = $n->divmod("2");
var_dump($d[0]->value, $d[1]->value);
var_dump((string) $n->powmod("13", "497"));
