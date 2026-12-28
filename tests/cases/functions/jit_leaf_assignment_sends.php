<?php
declare(strict_types=1);

class Entry {
    public function __construct(public mixed $field) {}
    public function read(): string { return $this->field; }
}
class AlternateEntry extends Entry {
    public function read(): string { return 'alternate'; }
}
class LateEntry extends Entry {
    public function read(): string { echo "late\n"; return parent::read(); }
}
class Retired {
    public function __destruct() { echo "released\n"; }
}
function combineFields(string $a, string $b, string $c): string {
    return $a . '/' . $b . '/' . $c;
}
function walkEntries($rows, &$alias, $bind = false, $old = null) {
    static $calls = 0;
    ++$calls;
    $value = $old;
    unset($old);
    if ($bind) $value =& $alias;
    foreach ($rows as $key => $row) {
        $value = $row->read();
        $text = combineFields($value, $value, (string)$key);
    }
    return $text;
}
class Fields {
    public function __construct(public $left, public $right) {}
    public function join(): string {
        return combineFields($this->left, $this->right, $this->left);
    }
}

$entry = new Entry(str_repeat('x', 12));
$rows = new ArrayIterator(['a' => $entry, 'b' => new AlternateEntry(null)]);
$fields = new Fields('A', 'B');
$alias = 'unchanged';
for ($i = 0; $i < 240; ++$i) {
    $text = walkEntries($rows, $alias);
    $join = $fields->join();
}
var_dump($text, $join, $alias);
var_dump(walkEntries([$entry], $alias, true), $alias);
var_dump(walkEntries([new LateEntry('z')], $alias, false, new Retired));
$entry->field = 42;
try { walkEntries([$entry], $alias, true); } catch (TypeError $e) { echo "getter type\n"; }
var_dump($alias);
$right =& $fields->right;
$right = 'changed';
var_dump($fields->join());
$right = [];
try { $fields->join(); } catch (TypeError $e) { echo "send type\n"; }
