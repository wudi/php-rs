<?php
final class BuiltinArguments {
    public $text = 'Abc.def';

    public function evaluate($mask, $divisor) {
        $s = $this->text;
        $head = strtoupper($this->text);
        $contains = str_contains($s, $s);
        $parts = explode('.', $s, 2);
        $span = strspn($s, $mask, 0, 3);
        $cmp = intdiv(substr_compare($s, 'abc', 0, 3, true), $divisor);
        return [$head, $contains, $parts, $span, $cmp];
    }
}

function nested_split($sep, $s, $limit) {
    return implode('|', explode($sep, $s, $limit));
}

$case = new BuiltinArguments();
for ($i = 0; $i < 300; ++$i) {
    $result = $case->evaluate('Abc', 1);
    $split = nested_split('.', 'a.b.c', 2);
}
var_dump($result, $split);
$text = 'xyz.abc';
$case->text =& $text;
var_dump($case->evaluate('xy', 2));
try {
    $case->evaluate('xyz', 0);
} catch (DivisionByZeroError $e) {
    echo get_class($e), "\n";
}
try {
    nested_split('', $text, 2);
} catch (ValueError $e) {
    echo get_class($e), "\n";
}
var_dump(nested_split('.', $text, -1), $text);
