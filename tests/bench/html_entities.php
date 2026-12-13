<?php
// Nanoseconds per input byte. Compare incomplete entities with ordinary text.
$mode = $argv[1] ?? 'decode';
$n = (int)($argv[2] ?? 4096);
$reps = (int)($argv[3] ?? 8);
if ($n < 1 || $reps < 1) throw new InvalidArgumentException("Expected positive sizes");
if ($mode === 'plain') {
    $input = $expected = str_repeat("Product details. ", $n);
} elseif ($mode === 'mixed') {
    $input = str_repeat("Shipping &amp; handling &lt; &#36;10. &copy; Store. ", $n);
    $expected = str_repeat('Shipping & handling < $10. © Store. ', $n);
} else {
    $input = str_repeat('&', $n) . '&amp;';
    $expected = $mode === 'escape' ? str_repeat('&amp;', $n + 1) : str_repeat('&', $n + 1);
}
$start = hrtime(true);
for ($i = 0; $i < $reps; ++$i) {
    $result = match ($mode) {
        'decode', 'plain', 'mixed' => html_entity_decode($input, ENT_QUOTES, 'UTF-8'),
        'special' => htmlspecialchars_decode($input, ENT_QUOTES),
        'escape' => htmlspecialchars($input, ENT_QUOTES, 'UTF-8', false),
        default => throw new InvalidArgumentException("Unknown entity mode"),
    };
}
$elapsed = hrtime(true) - $start;
if ($result !== $expected) throw new LogicException("Unexpected entity text");
echo $elapsed / ($reps * strlen($input)), "\n";
