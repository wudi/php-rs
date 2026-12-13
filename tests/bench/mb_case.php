<?php
// iters: 30000
function benchCase($mode, $n) {
    $input = $mode === "unicode" ? "Straße 中文 😀" : "Product #123: Available";
    $expected = $mode === "unicode" ? "STRASSE 中文 😀" : "PRODUCT #123: AVAILABLE";
    $sum = 0;
    $start = hrtime(true);
    if ($mode === 'implicit') {
        for ($i = 0; $i < $n; ++$i) $sum += mb_strtoupper($input) === $expected;
    } elseif ($mode === 'convert') {
        for ($i = 0; $i < $n; ++$i) $sum += mb_convert_case($input, MB_CASE_UPPER, 'UTF-8') === $expected;
    } else {
        for ($i = 0; $i < $n; ++$i) $sum += mb_strtoupper($input, 'UTF-8') === $expected;
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== $n) throw new LogicException("Unexpected conversion count $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'explicit';
for ($i = 0; $i < 40; ++$i) benchCase($mode, 50);
echo benchCase($mode, 30000), "\n";
