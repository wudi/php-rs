<?php
namespace Slots;

interface Marker {}
interface Reader extends Marker {}
class_alias(Reader::class, __NAMESPACE__ . '\\ReaderAlias');

trait Label {
    public string $label {
        get => strtoupper($this->label);
        set { $this->label = trim($value); }
    }
}

class Row implements ReaderAlias, \IteratorAggregate {
    use Label;
    public int $id;
    public int $privateCopy;
    public object $child;
    public function getIterator(): \Traversable {
        yield $this->id => $this->label;
    }
}
class Derived extends Row {}
class Leaf extends Derived {}

class Witness {
    public function __construct(public string $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}

$source = new Leaf;
foreach (['Slots\\Row', '\\sLoTs\\DeRiVeD', 'SLOTS\\READERALIAS', '\\Slots\\Reader',
          'Slots\\Marker', 'Slots\\Label', 'Slots\\Leaf', 'Slots\\Absent'] as $name) {
    var_dump(is_subclass_of($source, $name), is_a($source, $name));
}
var_dump(isset($source->id), isset($source->child));
$source->id = 10;
$source->privateCopy = 20;
$source->label = ' original ';
$source->child = new Witness('shared');
$shared =& $source->id;
$single =& $source->privateCopy;
unset($single);
$copy = clone $source;
$copy->label = ' clone ';
$copy->id++;
$copy->privateCopy++;
foreach ([$source, $copy] as $row) {
    foreach ($row as $key => $label) echo "$key $label\n";
}
unset($row);
var_dump($source->privateCopy, $copy->privateCopy, $shared);
unset($source);
try {
    $shared = [];
} catch (\TypeError $e) {
    echo "clone retains type\n";
}
unset($copy);
$shared = [];
var_dump($shared);

// Slots\Extra and Traversable have the same length.
interface Extra {}
class Cursor implements Extra, \IteratorAggregate {
    public function getIterator(): \Traversable { yield 'collision'; }
}
foreach (new Cursor as $value) echo "$value\n";

class Blank {
    public $first, $middle, $last;
}
class Values {
    public const ITEMS = ['original'];
    public int $number = 12;
    public bool $active = true;
    public float $ratio = 1.5;
    public string $text = 'fixed';
    public array $items = self::ITEMS;
}
$blank = new Blank;
var_dump((array) $blank);
$blank->first = $blank->middle = new Witness('twice');
$blank->last = new Witness('last');
unset($blank);
$values = new Values;
$changed = clone $values;
$changed->number++;
$changed->items[] = 'copy';
var_dump((array) $values, $changed->number, $changed->items, (new Values)->items);
