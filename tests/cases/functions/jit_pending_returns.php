<?php
// Alternate between a short call and a prepared call with a mixed array.
// The early return leaves the later temporaries untouched.
class ReturnProbe {
    public int $calls = 0;

    function read($n, $tag) {
        static $sequence = 0;
        ++$sequence;
        ++$this->calls;
        if ($n >= 0) return [$tag, $n, $sequence, static::class];
        $guard = new ReturnGuard($this, $n);
        if ($n === -1) throw new RuntimeException("read $sequence");
        return [$tag, $n, $sequence, get_class($guard)];
    }

    function direct($n) {
        return $this->read($n, 'direct');
    }

    function prepared($n) {
        return $this->read($n, ['prepared', 'value' => $n]);
    }
}
class DerivedProbe extends ReturnProbe {}
class ReturnGuard {
    function __construct(private ReturnProbe $probe, private int $n) {}
    function __destruct() {
        echo "drop ", $this->n, " ", $this->probe->direct(7)[2], "\n";
        if ($this->n === -3) throw new LogicException('cleanup');
    }
}

$p = new DerivedProbe;
for ($i = 0; $i < 160; ++$i) {
    $a = $p->direct($i);
    $b = $p->prepared($i);
}
var_dump($a, $b);
foreach ([-2, -1, -3, 8] as $n) {
    try { var_dump($p->direct($n)); }
    catch (Throwable $e) { echo $e->getMessage(), "\n"; }
    try { var_dump($p->prepared($n)); }
    catch (Throwable $e) { echo $e->getMessage(), "\n"; }
}
var_dump($p->calls);

// A rejected tail must resume after the closure has captured the old value.
function byRefTail(Closure $f, &$value) {
    return $f(++$value);
}
function sendTails($n, $items) {
    $pair = byRefTail(static fn($next) => [$n, $next], $n);
    $a = array_map(static fn($v) => $v + $n, $items);
    return [$pair, $a, array_map(static function ($v) use ($n) {
        if ($v < 0) throw new DomainException("callback $n");
        return $n - $v;
    }, array_values($items))];
}
for ($i = 0; $i < 160; ++$i) $last = sendTails($i, ['a' => 1, 'b' => 2]);
var_dump($last);
try { sendTails(5, [1, -1]); }
catch (DomainException $e) { echo $e->getMessage(), "\n"; }
var_dump(sendTails(6, [3]));
