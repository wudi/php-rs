<?php
// iters: 200000
function nextInput($i) { return $i + 1; }
function combineInputs($a, $b) { return $a + $b; }
function sumFourInputs($a, $b, $c, $d) { return $a + $b + $c + $d; }
function consumeInputs($mode, $n) {
    $sum = 0;
    $start = hrtime(true);
    if ($mode === 'pair') {
        for ($i = 0; $i < $n; ++$i) {
            $sum += combineInputs(nextInput($i), nextInput($i));
        }
    } elseif ($mode === 'four') {
        for ($i = 0; $i < $n; ++$i) {
            $sum += sumFourInputs(nextInput($i), nextInput($i), nextInput($i), nextInput($i));
        }
    } elseif ($mode === 'local') {
        for ($i = 0; $i < $n; ++$i) {
            $a = nextInput($i);
            $b = nextInput($i);
            $sum += combineInputs($a, $b);
        }
    } else {
        throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    $expected = ($mode === 'four' ? 2 : 1) * $n * ($n + 1);
    if ($sum !== $expected) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'pair';
consumeInputs($mode, 400);
echo consumeInputs($mode, 200000), "\n";
