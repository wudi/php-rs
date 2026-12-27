<?php
// A nested map can gain both shared and sole references after a COW copy.
final class RowSnapshot {
    public array $fields = [];
    public int $shared = 1;
    public int $local = 2;
    public string $name = 'row';
    public ?object $extra = null;
}

final class RowLifetime {
    public function __construct(private string $name) {}
    public function __destruct() { echo "drop ", $this->name, "\n"; }
}

$row = new RowSnapshot();
$row->fields = [
    'first' => [new RowLifetime('first')],
    'hole' => [],
    -3 => [new RowLifetime('last')],
];
unset($row->fields['hole']);
$before = $row->fields;
$row->fields['first'][] = 'new';
$shared =& $row->shared;
$local =& $row->local;
unset($local);
$row->fields['alias'] =& $shared;
$private =& $row->fields['private'];
$private = 4;
unset($private);

$copy = clone $row;
$copy->local++;
$copy->fields['private']++;
$copy->fields['alias']++;
var_dump(count($before['first']), count($copy->fields['first']), array_keys($copy->fields));
var_dump($row->local, $copy->local, $row->fields['private'], $copy->fields['private']);
var_dump($row->shared, $copy->shared, $shared);
unset($before, $row);
try {
    $shared = [];
} catch (TypeError $e) {
    echo "typed\n";
}
unset($copy);
$shared = [];
var_dump($shared);
