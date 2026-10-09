<?php
// declaration-side variadics
function v(...$args) { return count($args) . ":" . implode(",", $args); }
echo v(1, 2, 3), "\n";
echo v(), "\n";
function w($a, $b = "B", ...$rest) { return "$a$b:" . count($rest) . ":" . implode("-", $rest); }
echo w("x", "y", 1, 2), "\n";
echo w("x"), "\n";
// methods with variadics
class C {
    static function s($first, ...$more) { return $first . "|" . implode(",", $more); }
    function m(...$all) { return implode("+", $all); }
}
echo C::s("a", "b", "c"), "\n";
echo (new C())->m(1, 2), "\n";
// call-site spread
echo v(...[7, 8]), "\n";
echo w(...["p", "q", 9, 10]), "\n";
echo C::s(...["first", "x", "y"]), "\n";
// spread + named args mixed
function g($a, $b, $c) { return "$a$b$c"; }
echo g(...[1, 2], c: 3), "\n";
// variadic closure
$cl = function (...$xs) { return array_sum($xs); };
echo $cl(1, 2, 3), "\n";
// call_user_func_array with variadic target
echo call_user_func_array('v', [4, 5]), "\n";
