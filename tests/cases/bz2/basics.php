<?php
// requires: bz2

// ---- bzopen: bad modes
var_dump(@bzopen('/tmp/nonexistent-bz2-test.bz2', 'x'));
var_dump(@bzopen('', 'r'));
var_dump(@bzopen("/tmp/no\0such", 'r'));

// ---- bzopen on a nonexistent file warns and returns false
$fp = bzopen('/tmp/nonexistent-bz2-test.bz2', 'r');
var_dump($fp);

// ---- round trip through a real file
$f = '/tmp/php-bz2-roundtrip.bz2';
$fp = bzopen($f, 'w');
var_dump(bzwrite($fp, "hello world\n", 5));
var_dump(bzflush($fp));
bzclose($fp);

$fp = bzopen($f, 'r');
var_dump(bzread($fp, 5));
var_dump(bzread($fp, 100));
var_dump(feof($fp));
bzclose($fp);
bzclose($fp);

// ---- bzcompress / bzdecompress
$c = bzcompress("some data to compress", 4, 0);
var_dump(is_string($c));
var_dump(bzdecompress($c));
var_dump(bzdecompress("not bzip2 data"));

// ---- error functions before/after a failed read
$bad = bzopen(__DIR__ . '/not-here.bz2', 'r');
var_dump($bad);

echo "Done\n";
