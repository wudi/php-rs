<?php
class Record {
    function __construct(public int $n) {}
    function number() { return $this->n; }
    function result($key, $n) {
        static $calls = 0;
        ++$calls;
        if ($n < 0) throw new Exception("$key:$calls");
        return [$key, $n, $calls];
    }
}
class OnRelease {
    function __construct(private Record $owner) {}
    function __destruct() {
        echo "released ", $this->owner->result('nested', 0)[2], "\n";
    }
}
function walkRecords($rows, $watch) {
    $out = [];
    foreach ($rows as $key => $row) {
        $n = $row->number();
        if ($watch) $last = new OnRelease($row);
        $out[] = $row->result($key, $n);
    }
    return $out;
}
$a = new Record(3);
$b = new Record(5);
$rows = ['first' => $a, 1 => $a, '02' => &$b, -3 => $a];
unset($rows[1]);
$it = new ArrayIterator($rows);
for ($i = 0; $i < 180; ++$i) {
    $plain = walkRecords($rows, false);
    $spl = walkRecords($it, false);
}
var_dump($plain, $spl, $it->valid());
$b = new Record(-1);
try {
    walkRecords($it, true);
} catch (Exception $e) {
    echo $e->getMessage(), " at ", $it->key(), "\n";
}
$b = new Record(8);
var_dump(walkRecords($it, true), $it->valid());
