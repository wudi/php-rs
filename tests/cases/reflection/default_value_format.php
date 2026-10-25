<?php
// `format_default_value` renders arrays recursively (list vs keyed), enum
// cases as `Class::Case`, and strings with `smart_str_append_escaped`.
enum Suit: string {
    case Hearts = 'h';
}
function foo($x = ['a', 'b'], $y = ['x' => 'y'], $z = [0 => 0, 2 => -2],
             $a = [[], [1], [2, 3]], $s = ["it's", "a\\b", "tab\there"],
             $e = Suit::Hearts, $n = null, $b = false, $d = 1.5) {}
echo new ReflectionFunction('foo');
