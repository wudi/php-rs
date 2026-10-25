<?php
// get_resources() lists SPL-owned streams, and fclose() refuses them
// (PHP_STREAM_FLAG_NO_FCLOSE).
$f = fopen('php://memory', 'r+');
var_dump(get_resources('stream-context') === get_resources('stream-context'));
$o = new SplFileObject(__FILE__);
$r = get_resources();
fclose(end($r));
var_dump($o->fgets());
try {
    get_resources('nope');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
$before = count(get_resources());
unset($o);
var_dump(count(get_resources()) < $before);
$g = new GlobIterator(__DIR__ . '/*.abcdefghij');
fclose(end(get_resources()));
