<?php
interface RecordKind {
    public const string KIND = 'record';
}
interface NamedRecord extends RecordKind {}
class_alias(NamedRecord::class, 'RecordAlias');

trait RecordLabel {
    public const string PREFIX = 'item';
    public function describe(): string {
        return self::PREFIX . '/' . static::KIND . '/' . $this->label;
    }
}

class BaseRecord implements RecordAlias {
    use RecordLabel;
    public object $shared;
    public object $independent;
    public int $single = 1;
    public array $rows = [['original']];
    public string $label = 'source' {
        get => strtoupper($this->label);
        set { $this->label = trim($value); }
    }
}
#[AllowDynamicProperties]
class CopyRecord extends BaseRecord {
    public const string KIND = 'copy';
    public int $number = 0;
    public function __clone() {
        $this->independent = clone $this->independent;
        $this->label = ' cloned ';
        ++$this->number;
    }
}
class LeafRecord extends CopyRecord {}

$source = new LeafRecord;
$source->shared = $source->independent = (object) ['value' => 3];
$source->extra = ['keep'];
$single =& $source->single;
unset($single);
$number =& $source->number;
$copy = clone $source;
$copy->single++;
$copy->independent->value++;
$copy->rows[0][] = 'added';
$copy->extra[] = 'added';
var_dump($source->describe(), $copy->describe(), BaseRecord::KIND, LeafRecord::PREFIX,
    is_a($copy, 'rEcOrDaLiAs'), $copy instanceof RecordKind, is_subclass_of($copy, BaseRecord::class),
    is_a($copy, RecordLabel::class), $source->shared === $copy->shared,
    $source->independent->value, $copy->independent->value, $source->single, $copy->single,
    $source->rows, $copy->rows, $source->extra, $copy->extra);
unset($source);
try {
    $number = [];
} catch (TypeError $e) {
    echo "retained source\n";
}
var_dump($number, $copy->number);
unset($copy);
$number = [];
var_dump($number);

// The native array storage separates while its object elements stay shared.
class RecordBag extends ArrayObject {
    public int $id = 4;
    public string $label = 'bag';
    public array $tags = [];
}
$bag = new RecordBag([(object) ['value' => 7]]);
$alias =& $bag->id;
$other = clone $bag;
$other[] = 'new';
$other->tags[] = 'copy';
$other->id++;
var_dump(count($bag), count($other), $bag[0] === $other[0], $bag->tags, $other->tags, $alias);
unset($other, $bag);
$alias = null;
var_dump($alias);
