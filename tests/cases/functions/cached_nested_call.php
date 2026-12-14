<?php
namespace CachedCall;

function input($n) {
    if ($n === 2) {
        throw new \Exception('input');
    }
    return $n;
}
function collect($owner, $value, $count) {
    return [$owner->name, $value, $count];
}
class Receiver {
    public string $name = 'receiver';
    public function run($n) {
        return collect($this, input($n), count([$this, $n]));
    }
    public static function missing() {
        return $this;
    }
}
$receiver = new Receiver;
foreach ([0, 1, 2, 3, 4] as $n) {
    try {
        var_dump($receiver->run($n));
    } catch (\Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    Receiver::missing();
} catch (\Error $e) {
    echo $e->getMessage(), "\n";
}
