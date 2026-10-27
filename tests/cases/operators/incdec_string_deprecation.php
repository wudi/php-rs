<?php
// `increment_string` (zend_operators.c:2613) warns for every non-numeric
// string, even one that increments cleanly like "abc".
foreach (["abc", "ab-c", "Az", "z", "a9", "", " ", "3.4a", "123abc", " 123abc"] as $s) {
    $x = $s;
    $x++;
    echo "[$s] ";
    var_dump($x);
}

function h(int $no, string $msg): bool {
    echo "handled: $msg\n";
    return true;
}
set_error_handler('h');
$y = "abc";
$y++;
$z = "";
$z++;
var_dump($y, $z);
restore_error_handler();

// decrement has no such deprecation
$w = "abc";
$w--;
var_dump($w);
