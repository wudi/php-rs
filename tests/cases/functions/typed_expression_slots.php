<?php
declare(strict_types=1);

function label(array $row, &$calls): string {
    $key = $row['key'] ?? (++$calls . '-missing');
    $value = $row['value'] ?: (++$calls . '-empty');
    $first = "[$key:{$row['nested']['name']}]";
    return "$first/$value/$calls";
}

function accepted($row, &$calls): bool {
    return isset($row['value']) && ($row['value'] !== '0' || ++$calls > 0);
}

function onlyTrue($value): true { return $value === 1; }
function widen($value): float { return (int) $value; }
function &choice(&$left, &$right): int {
    try { return $left; }
    finally { $left = $right; }
}

function useSlots(array $source): array {
    static $n = 0;
    $calls = 0;
    $map = static fn($row): string => label($row, $calls) . " #$n";
    $first = $source[0] ?? $source[1];
    $second = $source[1] ?? $source[0];
    return [++$n, $map($first), label($second, $calls), accepted($first, $calls), $calls];
}

$a = ['value' => '0', 'nested' => ['name' => 'A']];
$b = ['key' => 'x', 'value' => 'y', 'nested' => ['name' => 'B']];
for ($i = 0; $i < 250; ++$i) $last = useSlots([$a, $b]);
var_dump($last, useSlots([$b, $a]), widen('7'), onlyTrue(1));
try { onlyTrue(0); } catch (TypeError $e) { echo "false rejected\n"; }
$left = 3;
$right = 5;
$result =& choice($left, $right);
$result++;
var_dump($left, $right);

class CleanupPart {
    public function __construct(public string $id) {}
    public function __destruct() {
        echo "drop $this->id\n";
        if ($this->id === 'throw') throw new RuntimeException('cleanup');
    }
}

function temporary($id) { return new CleanupPart($id); }
function unreachablePart() { throw new LogicException('unexpected fallback'); }
function cleanup($id): bool {
    $row = ['name' => $id];
    $name = $row['name'] ?? unreachablePart();
    return (temporary($name) ?: unreachablePart()) && accepted(['value' => $name], $calls);
}
foreach (['ok', 'throw', 'again'] as $id) {
    try { var_dump(cleanup($id)); }
    catch (RuntimeException $e) { echo $e->getMessage(), "\n"; }
}

function missing(): mixed {}
function maybe($take): ?string { if ($take) return "chosen:$take"; }
foreach ([missing(...), static fn() => maybe(false)] as $call) {
    try { $call(); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}
var_dump(maybe(true));
