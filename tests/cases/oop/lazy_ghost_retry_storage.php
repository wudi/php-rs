<?php
class Record {
    public int $id = 42;
    function read() { return $this->id; }
}
function readId($o) { return $o->read(); }

$normal = new Record;
for ($i = 0; $i < 5; $i++) var_dump(readId($normal));
$r = new ReflectionClass(Record::class);
$ghost = $r->newLazyGhost(function ($o) {
    static $count = 0;
    $o->id = 777;
    if ($count++ === 0) throw new Exception('retry');
    $o->id = 123;
});
try {
    var_dump(readId($ghost));
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}

// Reuse any discarded property buffers before the initializer retries.
$holders = [];
for ($j = 0; $j < 100; $j++) {
    $holder = new Record;
    $holder->id = $j + 200;
    $holders[] = $holder;
}
for ($i = 0; $i < 6; $i++) var_dump(readId($ghost));
