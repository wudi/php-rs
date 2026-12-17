<?php
class Pending {
    function __construct(public $id) {
        echo "new $id\n";
        if ($id === 'fail') throw new Exception($id);
    }
    function __destruct() { echo "drop $this->id\n"; }
}
function guarded($v, $fail) {
    try {
        $v = $v + 1;
        $v = $v + 1;
        $v = $v + 1;
        $v = $v + 1;
        $owner = new Pending('owner');
        $value = [$owner, new Pending($fail ? 'fail' : 'ok')];
        echo count($value), ':', $v, "\n";
        return strlen((string)$v);
    } catch (Throwable $error) {
        $s = strlen($error->getMessage());
        echo get_class($error), ':', $s, "\n";
        return $s;
    } finally {
        $n = strlen('finally');
        echo "end $n\n";
    }
}
foreach ([7, [], PHP_INT_MAX] as $v) {
    foreach ([false, true] as $fail) echo guarded($v, $fail), "\n";
}
