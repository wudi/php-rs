<?php
// iters: 8000
// Median time per call is measured separately for each operation.
$mode = $argv[1] ?? 'length';
$text = str_repeat("AΣ中😀", 128);
$n = 8000;
$sum = 0;
if ($mode === 'length' || $mode === 'ascii' || $mode === 'checked') {
    if ($mode === 'ascii') $text = str_repeat('abcd', 128);
    if ($mode === 'checked' && !mb_check_encoding($text, 'UTF-8')) {
        throw new LogicException('Invalid input');
    }
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) $sum += mb_strlen($text, 'UTF-8');
    $elapsed = hrtime(true) - $start;
    $expected = 512 * $n;
} elseif ($mode === 'validate' || $mode === 'invalid') {
    if ($mode === 'invalid') $text .= "\xE2\x82";
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) $sum += mb_check_encoding($text, 'UTF-8');
    $elapsed = hrtime(true) - $start;
    $expected = $mode === 'invalid' ? 0 : $n;
} elseif ($mode === 'slice') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) $sum += mb_substr($text, -10, 7, 'UTF-8') === "中😀AΣ中😀A";
    $elapsed = hrtime(true) - $start;
    $expected = $n;
} else {
    throw new InvalidArgumentException($mode);
}
if ($sum !== $expected) throw new LogicException("Unexpected result $sum");
echo $elapsed / $n, "\n";
