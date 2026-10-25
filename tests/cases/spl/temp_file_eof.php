<?php
// php_stream_temp propagates its inner memory stream's eof, php://memory does
// not: the same fgets sequence reports feof differently.
foreach (['php://temp', 'php://memory'] as $u) {
    $t = fopen($u, 'r+');
    fwrite($t, "a\nb\n");
    rewind($t);
    echo "$u\n";
    var_dump(fgets($t), feof($t));
    var_dump(fgets($t), feof($t));
    var_dump(fgets($t), feof($t));
}

// SplTempFileObject iteration stops one step earlier for the same reason
$file = new SplTempFileObject();
for ($i = 0; $i < 3; $i++) {
    $file->fwrite("line {$i}" . PHP_EOL);
}
$file->rewind();
while ($file->valid()) {
    echo $file->key(), ': ', $file->fgets();
}
