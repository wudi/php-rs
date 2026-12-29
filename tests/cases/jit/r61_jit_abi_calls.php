<?php
declare(strict_types=1);

class Receiver {
    public function __construct(public int $base) {}

    public function zero() {
        return static::class;
    }

    public function one($value) {
        return $this->base + $value;
    }

    public function two(string $prefix, $value) {
        if ($value < 0) throw new RuntimeException(static::class);
        return $prefix . ($this->base + $value);
    }

    public static function forwarded($value, &$extra = 2) {
        $extra += $value;
        return [static::class, $extra];
    }

    public function run($i, $prefix) {
        $name = $this->zero();
        $sum = $this->one($i);
        $pair = $this->two($prefix, $sum);
        $pending = $this->two($prefix . '.', $i < 0 ? -1 : $i + 1);
        $scope = static::forwarded($i + 1);
        return [$name, $sum, $pair, $pending, $scope];
    }
}

class InheritedReceiver extends Receiver {}

function useLocal($receiver, $n) {
    $value = $receiver->two("n$n", $n);
    $other = (new InheritedReceiver($n))->one($n);
    return [$value, $other];
}

$receiver = new InheritedReceiver(5);
for ($i = 0; $i < 150; ++$i) {
    $a = $receiver->run($i, "v$i");
    $b = useLocal($receiver, $i);
}
var_dump($a, $b);
try {
    $receiver->run(-1, 'bad');
} catch (RuntimeException $e) {
    echo $e->getMessage(), ' ', $e->getTrace()[0]['function'], "\n";
}
$extra = 8;
var_dump(InheritedReceiver::forwarded(1, $extra), $extra, $receiver->run(1, 'ok'));
