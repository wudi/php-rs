#[test]
fn mt_rand() {
    super::assert_php(
        r#"<?php
// mt_rand / rand / mt_srand reproduce the reference sequences (both modes), and
// argument validation matches ext/random/random.c.
mt_srand(1234);
var_dump(mt_rand(), mt_rand(0, 100), mt_rand(PHP_INT_MIN, PHP_INT_MAX));
var_dump(mt_getrandmax(), getrandmax());

mt_srand(12345678, MT_RAND_PHP);
var_dump(mt_rand(), mt_rand(10, 1000));

mt_srand(1, 2); // unknown modes fall back to MT_RAND_MT19937
var_dump(mt_rand());
mt_srand(1, 256);
var_dump(mt_rand());

mt_srand(7);
var_dump(rand(), rand(1, 10), rand(10, 1));

foreach ([
    fn() => mt_rand(1),
    fn() => mt_rand(1, 2, 3),
    fn() => rand(1),
    fn() => mt_srand(1, 0, 0),
    fn() => mt_rand(8, 3),
] as $f) {
    try {
        var_dump($f());
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
"#,
        r#"int(411284887)
int(8)
int(5863084412769568038)
int(2147483647)
int(2147483647)

Deprecated: Constant MT_RAND_PHP is deprecated since 8.3, as it uses a biased non-standard variant of Mt19937 in /case.php on line 8

Deprecated: The MT_RAND_PHP variant of Mt19937 is deprecated in /case.php on line 8
int(1614640687)
int(799)
int(895547922)
int(895547922)
int(163870807)
int(3)
int(2)
ArgumentCountError: mt_rand() expects exactly 2 arguments, 1 given
ArgumentCountError: mt_rand() expects exactly 2 arguments, 3 given
ArgumentCountError: rand() expects exactly 2 arguments, 1 given
ArgumentCountError: mt_srand() expects at most 2 arguments, 3 given
ValueError: mt_rand(): Argument #2 ($max) must be greater than or equal to argument #1 ($min)
"#.as_bytes(),
        0,
    );
}

#[test]
fn owned_shuffle_snapshot() {
    super::assert_php(
        super::shared::RANDOM_OWNED_SHUFFLE_SNAPSHOT,
        r#"snapshot engine stopped
0:generate,drop0,drop2,drop3,drop4
snapshot engine stopped
0:generate,generate,drop0,drop2,drop3,drop4
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn randomizer() {
    super::assert_php(
        r#"<?php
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
"#,
        b"int(411284887)\nfloat(0.6221087664593159)\nint(1365105717)\nint(0)\nint(-2)\nstring(26) \"98420dc9f9d777c58f7eacc7b1\"\nstring(20) \"bafbeaceaccdfeaeafea\"\narray(2) {\n  [0]=>\n  string(1) \"a\"\n  [1]=>\n  string(1) \"c\"\n}\narray(1) {\n  [0]=>\n  int(0)\n}\narray(3) {\n  [0]=>\n  int(2)\n  [1]=>\n  int(4)\n  [2]=>\n  int(9)\n}\narray(5) {\n  [0]=>\n  int(5)\n  [1]=>\n  int(3)\n  [2]=>\n  int(1)\n  [3]=>\n  int(4)\n  [4]=>\n  int(2)\n}\nstring(8) \"gedafcbh\"\nstring(10) \"xyyxxyyyzy\"\nClosedOpen float(0.8599363569830756)\nClosedOpen float(-9923857168.32014)\nClosedOpen float(1)\nClosedClosed float(0.8599363569838001)\nClosedClosed float(-9923857168.321201)\nClosedClosed float(1.0000000000000002)\nOpenClosed float(0.8599363569830758)\nOpenClosed float(-9923857168.320139)\nOpenClosed float(1.0000000000000002)\nOpenOpen float(0.8599363569823513)\nOpenOpen float(-9923857168.319078)\nOpenOpen \nFatal error: Uncaught ValueError: The given interval is empty, there are no floats between argument #1 ($min) and argument #2 ($max) in /case.php:39\nStack trace:\n#0 /case.php(39): Random\\Randomizer->getFloat(1.0, 1.0, Random\\IntervalBoundary::OpenOpen)\n#1 {main}\n  thrown in /case.php on line 39\n",
        255,
    );
}
