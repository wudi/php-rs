<?php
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
