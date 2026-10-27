<?php
// BcMath\Number: virtual props, operators, methods, clone/serialize
$n = new BcMath\Number("12.50");
var_dump($n->value, $n->scale, (string) $n);
var_dump(isset($n->value), isset($n->scale), property_exists($n, "value"));
var_dump($n->add("0.25")->value, $n->sub(1)->value, $n->mul(2)->value);
var_dump($n->div("2")->value, $n->mod("5")->value, $n->pow(2)->value);
var_dump($n->sqrt()->value, $n->floor()->value, $n->ceil()->value);
var_dump($n->compare("12.5"), $n->compare("13"));
// operators
var_dump(($n + "0.5")->value, ($n - 0.5)->value, ($n * 2)->value);
var_dump(($n / 2)->value, ($n % 5)->value, ($n ** 2)->value);
var_dump("0.5" + $n);
// bool cast and truthiness
var_dump((bool) $n, (bool) new BcMath\Number("0"));
var_dump($n == new BcMath\Number("12.5"), $n < new BcMath\Number("13"));
// clone is independent
$c = clone $n;
var_dump($c->value, $c == $n);
// serialization round trip
$s = serialize($n);
echo $s, "\n";
var_dump(unserialize($s)->value);
// by-reference fetch of a virtual property (GH-18641)
$r = &$n->value;
var_dump($r);
