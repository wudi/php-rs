<?php
// Random\Randomizer: the γ-section float algorithm, integer ranges, shuffles and
// key picking, all seeded so the output is reproducible.
use Random\Engine\Mt19937;
use Random\Engine\PcgOneseq128XslRr64;
use Random\Engine\Xoshiro256StarStar;
use Random\IntervalBoundary;
use Random\Randomizer;

function t($f) {
    try {
        var_dump($f());
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

$r = new Randomizer(new Mt19937(1234));
var_dump($r->nextInt(), $r->nextFloat());
var_dump($r->getInt(-2147483648, 2147483647));
var_dump($r->getInt(0, 0), $r->getInt(-5, 5));
var_dump(bin2hex($r->getBytes(13)));
var_dump($r->getBytesFromString("abcdef", 20));
var_dump($r->pickArrayKeys(['a' => 1, 'b' => 2, 'c' => 3, 'd' => 4], 2));
var_dump($r->pickArrayKeys(range(1, 10), 1), $r->pickArrayKeys(range(1, 10), 3));
var_dump($r->shuffleArray([1, 2, 3, 4, 5]));
var_dump($r->shuffleBytes("abcdefgh"));
var_dump($r->getBytesFromString(str_repeat("xyz", 200), 10));

foreach (IntervalBoundary::cases() as $b) {
    $r = new Randomizer(new Mt19937(42));
    echo $b->name, " ";
    var_dump($r->getFloat(0.5, 1.5, $b));
    $r = new Randomizer(new PcgOneseq128XslRr64(42));
    echo $b->name, " ";
    var_dump($r->getFloat(-1e10, 3.25, $b));
    $r = new Randomizer(new Xoshiro256StarStar(7));
    echo $b->name, " ";
    var_dump($r->getFloat(1.0, 1 + PHP_FLOAT_EPSILON, $b));
}

// a userland engine drives every method through its generate() string
final class ByteEngine implements Random\Engine
{
    private int $count = 0;
    public function generate(): string
    {
        return "\x01\x02\x03\x04\x05\x06\x07\x08"[$this->count++];
    }
}
$b = new Randomizer(new ByteEngine());
var_dump(bin2hex(pack('P', $b->getInt(0, 0x00FF_FFFF_FFFF_FFFF))));
$b = new Randomizer(new ByteEngine());
var_dump(bin2hex(pack('V', $b->getInt(0, 0x00FF_FFFF))));

t(fn() => (new Randomizer)->getBytes(0));
t(fn() => (new Randomizer)->pickArrayKeys([], 1));
t(fn() => (new Randomizer)->pickArrayKeys(range(1, 3), 0));
t(fn() => (new Randomizer)->pickArrayKeys(range(1, 3), 10));
t(fn() => (new Randomizer)->getBytesFromString("", 3));
t(fn() => (new Randomizer)->getBytesFromString("ab", 0));
t(fn() => (new Randomizer)->getInt(5, 1));
t(fn() => (new Randomizer)->getFloat(NAN, 1.0));
t(fn() => (new Randomizer)->getFloat(0.0, INF));
t(fn() => (new Randomizer)->getFloat(1.0, 1.0, IntervalBoundary::OpenOpen));
t(fn() => (new Randomizer)->getFloat(0.0, -0.1, IntervalBoundary::ClosedClosed));

$r = new Randomizer(new Mt19937(1234, MT_RAND_MT19937));
for ($i = 0; $i < 100; $i++) {
    $r->getInt(0, $i);
}
$r2 = unserialize(serialize($r));
var_dump($r->getInt(0, 1000) === $r2->getInt(0, 1000));
var_dump($r->engine::class);
t(fn() => $r->engine = new Mt19937(4));
t(fn() => $r->__construct(new Mt19937(4)));
t(fn() => clone new Randomizer);
t(fn() => serialize(new Randomizer(new Random\Engine\Secure)));

// array_rand()/shuffle()/str_shuffle() share the default engine's stream
mt_srand(1234);
var_dump(array_rand(['foo' => 0, 'bar' => 1, 'baz' => 2], 1), array_rand(range(1, 10), 2));
mt_srand(1234);
$list = [1, 2, 3, 4, 5];
shuffle($list);
var_dump($list, str_shuffle("abcdef"));
