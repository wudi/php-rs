<?php
declare(strict_types=1);

class StoredValue {
    public function __construct(public int $id) {}
    public function __destruct() { echo "release $this->id\n"; }
}
$v = 5;
for ($i = 0; $i < 80; ++$i) {
    $it = new ArrayIterator(['key' => &$v], ArrayIterator::ARRAY_AS_PROPS);
    $it['key']++;
}
var_dump($v, $it->key, $it->getFlags());
$list = new ArrayObject([new StoredValue(1), &$v]);
$iterator = $list->getIterator();
unset($list);
$v = 111;
var_dump($iterator[1], $iterator[0]->id);
unset($iterator);
try {
    new ArrayObject([new StoredValue(2)], 0, stdClass::class);
} catch (Throwable $e) {
    echo get_class($e), "\n";
}
echo "done\n";
