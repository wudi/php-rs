<?php
// iters: 120000
class SnapshotInput {
    public function __construct(public array $items) {}
}
function sumLocal($items) {
    $sum = 0;
    foreach ($items as $value) $sum += $value;
    return $sum;
}
function sumProperty($input) {
    $sum = 0;
    foreach ($input->items as $value) $sum += $value;
    return $sum;
}
function sumLiteral() {
    $sum = 0;
    foreach ([1, 2] as $value) $sum += $value;
    return $sum;
}
function measureEntry($mode, $n) {
    $items = [1, 2];
    $input = new SnapshotInput($items);
    $sum = 0;
    $start = hrtime(true);
    switch ($mode) {
        case 'local':
            for ($i = 0; $i < $n; ++$i) $sum += sumLocal($items);
            break;
        case 'property':
            for ($i = 0; $i < $n; ++$i) $sum += sumProperty($input);
            break;
        case 'literal':
            for ($i = 0; $i < $n; ++$i) $sum += sumLiteral();
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== 3 * $n) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'local';
measureEntry($mode, 400);
echo measureEntry($mode, 120000), "\n";
