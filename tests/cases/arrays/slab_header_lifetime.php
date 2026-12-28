<?php
// Literal defaults must begin each call and each warm request unchanged.
function separateRows(array $row = ['name' => 'saved', 5 => 'five', 'tail' => null]): void {
    static $calls = 0;
    $key = "field\0" . ++$calls;
    $row[$key] = $key;
    unset($row[5]);
    $copy = $row;
    $copy[$key] .= "-edited";
    $copy[] = $key . $row['name'];
    unset($copy['name']);
    $copy['name'] = 'new';
    echo json_encode([$row, $copy]), "\n";
}
separateRows();
separateRows();

class BucketWitness {
    public function __construct(private string $id, private bool $fail = false) {}
    public function __destruct() {
        echo "drop $this->id\n";
        if ($this->fail) {
            throw new RuntimeException($this->id);
        }
    }
}

function releaseRows(bool $mixed): void {
    $child = [new BucketWitness('first'), 1, new BucketWitness('throw', true)];
    unset($child[1]);
    $parent = [$child, $child, new BucketWitness('last')];
    if ($mixed) {
        $parent['alias'] = $child;
        $parent['end'] = new BucketWitness('end');
    }
    $copy = $parent;
    unset($copy[0], $parent, $child);
    $local = new BucketWitness('frame');
}
foreach ([false, true] as $mixed) {
    try {
        releaseRows($mixed);
    } catch (RuntimeException $e) {
        echo "caught ", $e->getMessage(), "\n";
    }
}

// Cross packed and mixed storage sizes, then release aliases in stages.
ini_set('memory_limit', '64M');
$base = memory_get_usage();
$rows = [];
for ($i = 0; $i < 1024; ++$i) {
    $key = "k" . $i;
    $values = [$key, 1, null, $key];
    unset($values[1]);
    $rows[] = $values;
    $values[7] = $key;
    $values[$key] = $key;
    $rows[] = $values;
}
$live = memory_get_usage();
var_dump($live > $base, memory_get_peak_usage() >= $live, @ini_set('memory_limit', '1M'));
unset($values, $rows);
var_dump(memory_get_usage() < $live, ini_get('memory_limit'));
