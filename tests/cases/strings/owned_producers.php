<?php
$pattern = "a\0" . chr(255);
foreach ([0, 1, 2, 3, 7, 8193] as $count) {
    $value = str_repeat($pattern, $count);
    $left = $value;
    $right = "\0tail";
    $joined = $left . $right;
    echo $count, ':', strlen($value), ':', hash('sha256', $value), ':',
        hash('sha256', $joined), "\n";
    if ($count) {
        $value[0] = 'Z';
        echo bin2hex(substr($value, 0, 3)), ':', bin2hex(substr($left, 0, 3)), "\n";
    }
}
class ProducerString {
    public function __construct(private string $value) {}
    public function __toString(): string { echo 'convert:', $this->value, "\n"; return $this->value; }
}
$left = new ProducerString('left');
$right = new ProducerString('right');
var_dump($left . $right);
var_dump(str_repeat('', PHP_INT_MAX), str_repeat('x', 0), str_repeat('x', 1));
foreach (['', 'AlREADY lowER', "\xffAb\0Cd", 'one-two THREE'] as $value) {
    echo bin2hex($value), ':', bin2hex(strtolower($value)), ':',
        bin2hex(strtoupper($value)), ':', bin2hex(ucfirst($value)), ':',
        bin2hex(lcfirst($value)), ':', bin2hex(ucwords($value)), ':',
        bin2hex(ucwords($value, '-')), "\n";
}
