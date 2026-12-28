<?php
declare(strict_types=1);

class Source {
    public int $calls = 0;
    public function produce(string $prefix, int $n): array {
        static $visits = 0;
        ++$visits;
        ++$this->calls;
        if ($n < 0) throw new RangeException($prefix);
        return [$prefix, $n, $visits, static::class];
    }
}
class DerivedSource extends Source {}
class AlternateSource extends Source {
    public function produce(string $prefix, int $n): array {
        ++$this->calls;
        return [strtoupper($prefix), $n];
    }
}
function consume(Source $s, $n) {
    try {
        return $s->produce('call', $n);
    } finally {
        ++$GLOBALS['finished'];
    }
}

$finished = 0;
$a = new DerivedSource;
$b = new AlternateSource;
for ($i = 0; $i < 150; ++$i) $last = consume($i % 2 ? $a : $b, $i);
var_dump($last);
foreach ([-1, '3', 0] as $input) {
    try { var_dump(consume($a, $input)); }
    catch (RangeException|TypeError $e) { echo get_class($e), "\n"; }
}
$ref =& $input;
$ref = 11;
var_dump(consume($b, $input), $a->calls, $b->calls, $finished);

class Token {
    public static int $drops = 0;
    public function __construct(public bool $fail) {}
    public function __destruct() {
        ++self::$drops;
        if ($this->fail) throw new LogicException('retired');
    }
}
function createToken(bool $fail): Token {
    static $calls = 0;
    ++$calls;
    return new Token($fail);
}
function discardToken(bool $fail) {
    static $calls = 0;
    ++$calls;
    createToken($fail);
    return $calls;
}
for ($i = 0; $i < 100; ++$i) discardToken(false);
try { discardToken(true); }
catch (LogicException $e) { echo $e->getMessage(), "\n"; }
var_dump(discardToken(false), Token::$drops);
