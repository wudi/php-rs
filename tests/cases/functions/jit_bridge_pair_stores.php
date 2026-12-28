<?php
declare(strict_types=1);

interface Labelled {
    public function label(): string;
}
class Entry implements Labelled {
    public function __construct(private string $text) {}
    public function label(): string { return $this->text; }
}
class Alternate extends Entry {}
class Rejected implements Labelled {
    public function label(): string { return 'invalid'; }
}
class LastOwner extends Entry {
    public function __destruct() { echo "retired ", $this->label(), "\n"; }
}
class Selection {
    public Entry $current;
    public array $row = [];

    public function select(Labelled $entry): static {
        $this->current = $entry;
        return $this;
    }
    public function save(array $row): void { $this->row = $row; }
}

function formatLabel(string $label, int $width): string {
    return str_pad(rawurlencode($label), $width);
}
function projectRows(Selection $selection, iterable $entries, string $prefix): array {
    $result = [];
    foreach ($entries as $key => $entry) {
        $label = $entry->label();
        $selection->select($entry);
        $row = [$key => formatLabel($label, 8)];
        $previous = $selection->row;
        $selection->save($row);
        $row[$key] = trim($row[$key]);
        $row[] = $selection->current->label();
        $result[$key] = array_map(static fn($v) => $prefix . $v, $row);
    }
    return [$result, $previous ?? null];
}

$selection = new Selection;
$a = new Entry('a b');
$b = new Alternate('b&c');
$entries = ['first' => $a, 4 => $a, '04' => $b, -2 => $a];
unset($entries[4]);
$iterator = new ArrayIterator($entries);
for ($i = 0; $i < 200; ++$i) {
    $plain = projectRows($selection, $entries, "a$i:");
    $spl = projectRows($selection, $iterator, "b$i:");
}
var_dump($plain, $spl, $iterator->valid(), $selection->row);

// A parameter match cannot authorize a narrower property, even on retry.
$bad = new ArrayIterator(['before' => $b, 'bad' => new Rejected, 'after' => $a]);
for ($i = 0; $i < 2; ++$i) {
    try {
        projectRows($selection, $bad, '!');
    } catch (TypeError $e) {
        var_dump($bad->key(), $selection->current === $b, $selection->row);
    }
}

// Keep the final release observable and the reference destination live.
$selection->current = new LastOwner('only');
$alias =& $selection->row;
$source = $b;
$items = ['ref' => &$source, 3 => $a];
var_dump(projectRows($selection, new ArrayIterator($items), '+'), $alias);
$source = $a;
var_dump(projectRows($selection, $items, '-'), $alias);
