<?php
// iters: 200000
// Eight arguments reach the upper bound for adjacent positional sends.
function sumInputs($a, $b, $c, $d, $e, $f, $g, $h) {
    return $a + $b + $c + $d + $e + $f + $g + $h;
}
class InputRow {
    public $sum;
    public function __construct($a, $b, $c, $d, $e, $f, $g, $h) {
        $this->sum = $a + $b + $c + $d + $e + $f + $g + $h;
    }
}
function timeInputs($mode, $n) {
    $fn = match ($mode) {
        'closure' => fn($a, $b, $c, $d, $e, $f, $g, $h) => $a + $b + $c + $d + $e + $f + $g + $h,
        default => 'sumInputs',
    };
    $sum = 0;
    $start = hrtime(true);
    if ($mode === 'direct') {
        for ($i = 0; $i < $n; ++$i) {
            $sum += sumInputs($i, 2, 3, 4, 5, 6, 7, 8);
        }
    } elseif ($mode === 'constructor') {
        for ($i = 0; $i < $n; ++$i) {
            $sum += (new InputRow($i, 2, 3, 4, 5, 6, 7, 8))->sum;
        }
    } else {
        for ($i = 0; $i < $n; ++$i) {
            $sum += $fn($i, 2, 3, 4, 5, 6, 7, 8);
        }
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== intdiv($n * ($n - 1), 2) + 35 * $n) {
        throw new LogicException("Unexpected sum $sum");
    }
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'dynamic';
timeInputs($mode, 800);
echo timeInputs($mode, 200000), "\n";
