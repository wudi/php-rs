<?php
function concatenate($a, $b) { return $a . $b; }
function decimalString($i) { return (string) $i; }

foreach ([PHP_INT_MIN, -1, 0, 7, 9, 10, 123456789, PHP_INT_MAX] as $number) {
    var_dump(decimalString($number), concatenate($number, $number));
    foreach (["", "0", "x\0y", "\xff", "π"] as $text) {
        echo bin2hex($text . $number), " ", bin2hex($number . $text), "\n";
    }
}
$zero = decimalString(0);
$nine = concatenate('', 9);
debug_zval_dump($zero, $nine);
$input = str_repeat('x', 10);
$empty = '';
$left = $empty . $input;
$right = $input . $empty;
debug_zval_dump($input, $left, $right);
$left[1] = 'Y';
$right .= $right;
var_dump($left, $right, $input);

function makePart($value) { return $value; }
$alias =& $input;
$alias = makePart($input) . makePart(123) . makePart("\0\xff");
var_dump(bin2hex($input));
class PrintablePart {
    public function __construct(private string $s) {}
    public function __toString() {
        echo "convert $this->s\n";
        if ($this->s === 'throw') throw new Exception('failed');
        return $this->s;
    }
}
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
var_dump($undefined . 1, concatenate([], 2), concatenate(3, null), concatenate(4, true));
var_dump(concatenate(new PrintablePart('first'), new PrintablePart('second')));
try {
    var_dump(concatenate(new PrintablePart('throw'), new PrintablePart('skipped')));
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();

function interpolateParts($prefix, $number, $suffix) {
    $text = "[$prefix:$number:$suffix]";
    $plain = "$number";
    return [bin2hex($text), $plain, sprintf('%s:%d:%s', $prefix, $number, $suffix)];
}
foreach ([0, 9, -12, PHP_INT_MIN, PHP_INT_MAX] as $number) {
    [$text, $plain, $formatted] = interpolateParts("X\0", $number, '⚑');
    var_dump($text, $plain, bin2hex($formatted));
}
$parts = [3, "value\xFF", new PrintablePart('print')];
echo bin2hex("{$parts[0]}-{$parts[1]}-{$parts[2]}"), "\n";
try {
    $parts[1] = new PrintablePart('throw');
    echo "{$parts[0]}-{$parts[1]}-{$parts[2]}\n";
} catch (Throwable $error) {
    echo $error->getMessage(), "\n";
}
