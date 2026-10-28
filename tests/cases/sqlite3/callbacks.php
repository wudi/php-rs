<?php
// userland callbacks: createFunction, createAggregate, createCollation, reentrancy
$db = new SQLite3(':memory:');
$db->exec('CREATE TABLE t (a, b)');
$db->exec("INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z')");

// scalar function, with an explicit argument count
var_dump($db->createFunction('double_it', fn($n) => $n * 2, 1));
var_dump($db->querySingle('SELECT double_it(21)'));

// extra PHP arguments and NULL handling
$db->createFunction('shout', function ($s, $suffix = '!') {
    return strtoupper((string)$s) . $suffix;
}, 1);
var_dump($db->querySingle('SELECT shout(b) FROM t WHERE a = 2'));
$db->createFunction('isnull', fn($v) => $v === null ? 'null' : gettype($v), 1);
var_dump($db->querySingle('SELECT isnull(NULL)'));

// reentrancy: the callback queries the same database
$db->createFunction('lookup', function ($key) use ($db) {
    return $db->querySingle('SELECT b FROM t WHERE a = ' . (int)$key);
}, 1);
var_dump($db->querySingle('SELECT lookup(3)'));
$r = $db->query('SELECT a, lookup(a) FROM t ORDER BY a');
while ($row = $r->fetchArray(SQLITE3_NUM)) {
    var_dump($row);
}
$r->finalize();

// aggregate
$db->createAggregate('joiner', function ($ctx, $v) {
    return ($ctx ?? '') . $v;
}, function ($ctx, $count) {
    return "$ctx/$count";
}, 1);
var_dump($db->querySingle('SELECT joiner(b) FROM t'));

// collation
var_dump($db->createCollation('rev', fn($a, $b) => strcmp($b, $a)));
$r = $db->query('SELECT a FROM t ORDER BY a COLLATE rev');
var_dump($r->fetchArray(SQLITE3_NUM));
var_dump($r->fetchArray(SQLITE3_NUM));
var_dump($r->fetchArray(SQLITE3_NUM));
$r->finalize();
var_dump($db->querySingle('SELECT count(*) FROM t WHERE b > \'x\' COLLATE rev'));

// an exception thrown inside a callback propagates to the caller
$db->createFunction('boom', function () {
    throw new RuntimeException('from udf');
}, 0);
try {
    var_dump($db->querySingle('SELECT boom()'));
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

// empty function name is rejected
var_dump($db->createFunction('', fn() => 1));
echo "Done\n";
