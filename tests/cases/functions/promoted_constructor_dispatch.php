<?php
declare(strict_types=1);

class Envelope {
    public function __construct(public array $fields = []) {}
}
class ChildEnvelope extends Envelope {}
class Entry {
    public function __construct(public object $owner, public array $fields, public int $version) {}
}
function makeEnvelope($fields) {
    return new ChildEnvelope($fields);
}
function makeEntry($owner, $fields, $version) {
    return new Entry($owner, $fields, $version);
}

$owner = new stdClass;
$fields = ['a' => 1];
for ($i = 0; $i < 150; ++$i) {
    $one = makeEnvelope($fields);
    $entry = makeEntry($owner, $fields, $i);
}
$fields['a'] = 2;
$entry->fields['b'] = 3;
var_dump($one->fields, $entry->owner === $owner, $entry->fields, $entry->version, $fields);
var_dump((new ChildEnvelope)->fields, (new Entry(version: 4, fields: [], owner: $owner))->version);
try {
    makeEntry($owner, $fields, '5');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(makeEntry($owner, $fields, 6)->version);

// Writes with observable setters, reference binding and a real body need execution.
class Hooked {
    public function __construct(public int $n { set { echo "set $value\n"; $this->n = $value + 1; } }) {}
}
class Bound {
    public function __construct(public int &$n) {}
}
class Counted {
    public function __construct(public int $n) { ++$this->n; }
}
for ($i = 0; $i < 3; ++$i) {
    $n = $i;
    $bound = new Bound($n);
    ++$bound->n;
    var_dump($n, (new Hooked($i))->n, (new Counted($i))->n);
}
