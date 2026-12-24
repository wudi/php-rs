<?php
function recoverCall($callback, $slow, $value) {
    if ($slow) {
        echo '.';
    }
    return $callback($value);
}

$add = static fn($n) => $n + 1;
$fail = static function ($n) {
    throw new RuntimeException("failure at $n");
};
$total = 0;
foreach ([true, false, true, false] as $slow) {
    for ($i = 0; $i < 96; ++$i) {
        try {
            $callback = !$slow && $i === 75 ? $fail : $add;
            $total += recoverCall($callback, $slow, $i);
        } catch (RuntimeException $e) {
            echo $e->getMessage(), "\n";
        }
    }
    echo " total $total\n";
}

trait RecoverReader {
    public function read($slow) {
        if ($slow) {
            echo '+';
        }
        return $this->value;
    }
}
class FirstReader {
    use RecoverReader;
    public int $value = 3;
}
class SecondReader {
    use RecoverReader;
    public int $padding = 7;
    public int $value = 11;
}
$first = new FirstReader;
$second = new SecondReader;
$sum = 0;
for ($i = 0; $i < 256; ++$i) {
    $reader = $i < 64 || ($i & 1) ? $first : $second;
    $sum += $reader->read($i < 64);
}
echo " sum $sum\n";
