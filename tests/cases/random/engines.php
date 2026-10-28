<?php
// Engine generation, state serialization and cloning must match Zend byte for
// byte (ext/random/tests/02_engine's reference vectors).
use Random\Engine\Mt19937;
use Random\Engine\PcgOneseq128XslRr64;
use Random\Engine\Xoshiro256StarStar;

function t($f) {
    try {
        var_dump($f());
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

foreach ([new Mt19937(1234), new PcgOneseq128XslRr64(1234), new Xoshiro256StarStar(1234)] as $e) {
    echo $e::class, "\n";
    for ($i = 0; $i < 10_000; $i++) {
        $e->generate();
    }
    echo bin2hex($e->generate()), "\n";
    var_dump($e);
}

$p = new PcgOneseq128XslRr64(1234);
for ($i = 0; $i < 10_000; $i++) {
    $p->generate();
}
$p->jump(1234567);
echo bin2hex($p->generate()), "\n";

$x = new Xoshiro256StarStar(1234);
for ($i = 0; $i < 10_000; $i++) {
    $x->generate();
}
$x->jump();
$x->jumpLong();
echo bin2hex($x->generate()), "\n";

// string seeds
var_dump(new PcgOneseq128XslRr64(str_repeat("\x01\x02\x03\x04\x05\x06\x07\x08", 2)));
var_dump(new Xoshiro256StarStar(str_repeat("\x01\x02\x03\x04\x05\x06\x07\x08", 4)));

// round trip preserves the sequence, and clone copies the state
foreach ([new Mt19937(99), new PcgOneseq128XslRr64(99), new Xoshiro256StarStar(99)] as $e) {
    for ($i = 0; $i < 777; $i++) {
        $e->generate();
    }
    $copy = unserialize(serialize($e));
    $clone = clone $e;
    $same = true;
    for ($i = 0; $i < 555; $i++) {
        $v = $e->generate();
        $same = $same && $v === $copy->generate() && $v === $clone->generate();
    }
    echo $e::class, " ", $same ? "same" : "differs", "\n";
}

t(fn() => new Mt19937(1234, 2));
t(fn() => new PcgOneseq128XslRr64("short"));
t(fn() => new Xoshiro256StarStar(str_repeat("\0", 32)));
t(fn() => (new PcgOneseq128XslRr64(1))->jump(-1));
t(fn() => clone new Random\Engine\Secure);
t(fn() => new Random\Engine\Secure);
t(fn() => unserialize('O:32:"Random\Engine\Xoshiro256StarStar":2:{i:0;a:0:{}i:1;a:4:{i:0;s:16:"0000000000000000";i:1;s:16:"0000000000000000";i:2;s:16:"0000000000000000";i:3;s:16:"0000000000000000";}}'));
t(fn() => unserialize('O:21:"Random\Engine\Mt19937":2:{i:0;a:0:{}i:1;a:3:{i:0;s:8:"5aa6b986";i:1;s:8:"60cc1486";i:2;s:8:"c0b631ca";}}'));
var_dump((new ReflectionClass('Random\Engine\Secure'))->getInterfaceNames());
