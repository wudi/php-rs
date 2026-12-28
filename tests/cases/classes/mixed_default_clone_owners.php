<?php
class MixedDefaults {
    public string $uninitialized;
    public $nullable;
    public int $number = 7;
    public bool $enabled = true;
    public string $label = '';
    public array $empty = [];
    public array $nested = [['n' => 1]];
    public $payload;
    public $stream;
}

$a = new MixedDefaults;
$b = new MixedDefaults;
$a->empty[] = 'original';
$b->nested[0]['n']++;
$b->payload = new stdClass;
$b->stream = fopen('php://memory', 'w+');
$alias =& $b->number;
$sole =& $b->label;
unset($sole);
$c = clone $b;
$c->label = 'clone';
$c->number = 8;
$c->nested[0]['n']++;
$c->empty[] = 'copy';
var_dump(isset($c->uninitialized), $c->nullable, $c->enabled, $b->label, $alias);
var_dump($a->empty, $b->empty, $c->empty);
var_dump($a->nested, $b->nested, $c->nested);
var_dump($b->payload === $c->payload, $b->stream === $c->stream);
unset($b);
try {
    $alias = [];
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($c->number);
unset($c);
$alias = [];
var_dump($alias, (new MixedDefaults)->nested);
