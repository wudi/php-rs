<?php
// requires: bz2

// ---- bzopen on a stream resource (inner-stream lifetime)
$file = '/tmp/php-bz2-resource.bz2';
file_put_contents($file, bzcompress('inner resource payload'));

$raw = fopen($file, 'r');
$bz = bzopen($raw, 'r');
var_dump(get_resource_type($bz));
var_dump(bzread($bz, 64));
// the raw handle is unusable through bz error functions
bzclose($bz);
// after bzclose the inner stream is freed too
try {
    var_dump(fread($raw, 4));
} catch (Error $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

// ---- bzopen on a write-mode inner stream is rejected
$w = fopen('php://memory', 'w+b');
var_dump(@bzopen($w, 'r'));
fclose($w);

// ---- bzerrno/bzerrstr/bzerror on a fresh handle and after EOF
$fp = bzopen($file, 'r');
var_dump(bzerrno($fp));
var_dump(bzerrstr($fp));
var_dump(bzerror($fp));
bzread($fp, 1024);
var_dump(bzerrno($fp));
var_dump(bzerrstr($fp));
bzclose($fp);

// ---- errors on non-bz streams
$plain = fopen('/tmp/php-bz2-plain.txt', 'w');
try {
    bzerrno($plain);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
fclose($plain);
try {
    bzerrno($plain);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// ---- bzwrite on a read handle
$fp = bzopen($file, 'r');
var_dump(bzwrite($fp, 'nope'));
var_dump(bzerror($fp));
bzclose($fp);

echo "Done\n";
