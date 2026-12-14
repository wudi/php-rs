<?php
// iters: 120000
class DefaultBase {
    public const OFFSET = 2;
}
class DefaultReader extends DefaultBase {
    private const STEP = 3;
    public function read(int $x, int $a = self::STEP, int $b = parent::OFFSET) {
        return $x + $a + $b;
    }
    public function literal(int $x, int $a = 3, int $b = 2) {
        return $x + $a + $b;
    }
}
function measureDefaults($mode, $n) {
    $reader = new DefaultReader;
    $sum = 0;
    $start = hrtime(true);
    switch ($mode) {
        case 'both':
            for ($i = 0; $i < $n; ++$i) $sum += $reader->read(1);
            break;
        case 'parent':
            for ($i = 0; $i < $n; ++$i) $sum += $reader->read(1, 3);
            break;
        case 'explicit':
            for ($i = 0; $i < $n; ++$i) $sum += $reader->read(1, 3, 2);
            break;
        case 'literal':
            for ($i = 0; $i < $n; ++$i) $sum += $reader->literal(1);
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== 6 * $n) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'both';
measureDefaults($mode, 400);
echo measureDefaults($mode, 120000), "\n";
