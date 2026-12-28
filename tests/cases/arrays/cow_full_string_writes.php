<?php
// Overwrite a full table, then separate across a hole and append past it.
function editTable(array $original, string $key): array {
    $copy = $original;
    $copy[$key] = 'changed';
    unset($copy['gap']);
    $sparse = $copy;
    $copy["new\0key"] = $copy['child'];
    $copy['child'][0] .= '!';
    $copy['object']->value++;
    $copy['01'] .= '?';
    $copy[] = 'tail';
    return [$sparse, $copy];
}

$key = str_repeat('k', 12) . "\0";
$original = [
    'child' => [str_repeat('a', 3)],
    'gap' => false,
    'object' => (object) ['value' => 1],
    '01' => 'leading',
    '1' => 'integer',
    '-0' => null,
    "k\0" => 'short',
    $key => 'original',
];
for ($i = 0; $i < 200; ++$i) {
    [$sparse, $copy] = editTable($original, str_repeat('k', 12) . "\0");
}
var_dump($original, $sparse, $copy);

// Shared and single-owner reference cells have different separation rules.
$cell = 'initial';
$original['01'] =& $cell;
$original['gap'] =& $private;
$private = 12;
unset($private);
$copy = $original;
$copy['gap']++;
$copy['01'] = 'shared';
var_dump($original['gap'], $copy['gap'], $cell, $original['01']);

// A copied inline object stays alive until its final table releases it.
class DropMarker {
    public function __construct(public string $id) {}
    public function __destruct() { echo $this->id, "\n"; }
}
$markers = ['first' => new DropMarker('first'), 'next' => [new DropMarker('nested')]];
$held = $markers;
$markers['first'] = new DropMarker('replacement');
unset($held);
echo "separated\n";
unset($markers);
