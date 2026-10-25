<?php
// invokeArgs()/invoke() hand the array to zend_call_function, which copies
// each element as-is: a reference stays a reference (no by-ref warning)
$bar = new DateTime();
$args = [1, &$bar];

$function = function (int &$foo, DateTimeInterface &$bar) {};
(new ReflectionFunction($function))->invokeArgs($args);

$closure = function (int &$foo, DateTimeInterface &$bar) {};
(new ReflectionMethod($closure, '__invoke'))->invokeArgs($closure, $args);

function two_refs(int &$a, int &$b) {
    $a++;
    $b += 10;
}
$one = 1;
$two = 2;
(new ReflectionFunction('two_refs'))->invokeArgs([&$one, &$two]);
var_dump($one, $two);
