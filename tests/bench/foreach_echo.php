<?php
// Time the consumer of a warmed stream, including the writes to a PHP buffer.
function pieces($count) {
    for ($i = 0; $i < $count; $i += 4) {
        yield "a";
        yield "bc";
        yield "";
        yield "d\n";
    }
}
function relay($stream) {
    yield from $stream;
}
function display($stream) {
    foreach ($stream as $piece) echo $piece;
}
function countBytes($stream) {
    $bytes = 0;
    foreach ($stream as $piece) $bytes += strlen($piece);
    return $bytes;
}

$count = 65536;
$control = $argv[1] === 'count';
$stream = match ($argv[1]) {
    'direct', 'count' => pieces($count),
    'nested' => relay(relay(relay(pieces($count)))),
    'array' => iterator_to_array(pieces($count), false),
};
ob_start();
for ($i = 0; $i < 100; ++$i) {
    if ($control) countBytes(pieces(4));
    else display(pieces(4));
}
ob_clean();
$start = hrtime(true);
if ($control) $bytes = countBytes($stream);
else display($stream);
$elapsed = hrtime(true) - $start;
$output = ob_get_clean();
$expected = str_repeat("abcd\n", $count / 4);
if ($control ? ($output !== '' || $bytes !== strlen($expected)) : $output !== $expected) {
    throw new LogicException('Unexpected stream result');
}
echo $control ? $bytes : sha1($output), ' ', $elapsed / $count, "\n";
