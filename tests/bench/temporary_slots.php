<?php
// Measure compilation in milliseconds, excluding source generation and execution.
$n = (int) ($argv[1] ?? 8000);
$src = 'function processText($s) {' . "\n"
    . str_repeat('    $a = strlen($s);' . "\n", $n)
    . '    echo $a;' . "\n}\n";
$t = hrtime(true);
eval($src);
$elapsed = hrtime(true) - $t;
ob_start();
processText("ab\0cd");
if (ob_get_clean() !== '5') throw new LogicException('Unexpected length');
echo $elapsed / 1e6, "\n";
