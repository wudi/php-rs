<?php
declare(strict_types=1);

function invokeLiteral($fn) {
    for ($i = 0; $i < 5; ++$i) {
        if ($i === 2) gc_collect_cycles();
        try { var_dump($fn()); }
        catch (Throwable $e) { echo get_class($e), "\n"; }
    }
}
function constantFunc(): int { return 7; }
class LiteralOwner {
    public function __construct(public string $name) {}
    public function __destruct() { echo "drop ", $this->name, "\n"; }
    public function bind() { return fn() => 7; }
    public function literal() { return 9; }
    public function __call($name, $args) { echo "call ", $name, "\n"; return 10; }
}
$owner = new LiteralOwner('bound');
$first = fn() => 1;
$second = static fn() => 2;
foreach ([$first, $second, fn(): int => 3, fn(): float => 4, fn(): int => '5',
          $owner->bind(), $owner->literal(...), $owner->missing(...), constantFunc(...),
          function ($needed) { return 6; }, function () { static $n = 0; return ++$n; }] as $fn) {
    invokeLiteral($fn);
}
function sameSite($a, $b) {
    $sum = 0;
    for ($i = 0; $i < 8192; ++$i) {
        $which = $i % 2 ? $a : $b;
        $sum += $which();
    }
    return $sum;
}
echo sameSite($first, $second), "\n";
$ref =& $first;
invokeLiteral($ref);
$weak = WeakReference::create($owner);
$bound = $owner->bind();
unset($owner);
invokeLiteral($bound);
unset($bound);
var_dump($weak->get());
for ($i = 0; $i < 3; ++$i) var_dump((new LiteralOwner("temp$i"))->literal());

// The first frame release after a collection can register a possible root.
function checkLiteralRoots() {
    $fn = static fn() => 7;
    for ($i = 0; $i < 3; ++$i) {
        gc_collect_cycles();
        $before = gc_status()['roots'];
        $fn();
        echo gc_status()['roots'] - $before, ' ';
        for ($j = 0; $j < 50; ++$j) $fn();
        echo gc_status()['roots'] - $before, "\n";
    }
}
checkLiteralRoots();
$captured = new LiteralOwner('capture');
$holding = static function () use ($captured) { return 7; };
unset($captured);
invokeLiteral($holding);
unset($holding);
echo "released\n";
