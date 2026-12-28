<?php
// Repeat a literal-backed separation in fresh requests and preserve the
// original packed value through sparse growth and conversion to a hash.
function separateRow(string $suffix): array {
    static $seed = [["λ\0"]];
    $rows = $seed;
    $rows[0][0] .= $suffix;
    $value = $rows[0][0];
    $one = [$value];
    $sparse = $one;
    $sparse[7] = $value;
    $sparse[] = $suffix;
    $snapshot = $sparse;
    unset($sparse[0]);
    $sparse[0] = "new";
    $sparse[$value] = $one;
    $copy = $sparse;
    $copy[$value][0][0] = 'X';
    $copy["more\0" . $suffix] = 42;
    return [bin2hex($seed[0][0]), bin2hex($one[0]), array_keys($snapshot),
        array_map('bin2hex', array_map('strval', array_keys($copy))),
        bin2hex($sparse[$value][0]), bin2hex($copy[$value][0])];
}
foreach (["π", "\xff\0", ""] as $suffix) {
    echo json_encode(separateRow($suffix)), "\n";
}

final class PackedCleanup {
    public function __construct(private string $name) {}
    public function __destruct() {
        echo "release ", $this->name, "\n";
        if ($this->name === 'throw') {
            throw new RuntimeException('caught');
        }
    }
}

$first = [new PackedCleanup('throw')];
$copy = $first;
$copy[] = new PackedCleanup('tail');
unset($first);
try {
    unset($copy);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}

// Compare trends across many live headers without relying on exact byte counts.
ini_set('memory_limit', '32M');
$before = memory_get_usage();
$rows = [];
for ($i = 0; $i < 1024; ++$i) {
    $one = [$i];
    $rows[] = $one;
    $one[7] = $i;
    $rows[] = $one;
}
$live = memory_get_usage();
var_dump($live > $before, memory_get_peak_usage() >= $live,
    @ini_set('memory_limit', '1M'), ini_get('memory_limit'));
unset($one, $rows);
var_dump(memory_get_usage() < $live);
