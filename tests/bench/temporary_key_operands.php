<?php
// Separate temporary keys, shared tables and the last-owner fallback.
final class KeySource {
    public array $values = ['key' => null, 1 => false];
}
$source = new KeySource;
$row = $source->values;
$name = $argv[2];
$n = 180000;
$hits = 0;
$start = hrtime(true);
switch ($argv[1]) {
    case 'local':
        for ($i = 0; $i < $n; ++$i) $hits += array_key_exists($name, $row);
        break;
    case 'assign':
        for ($i = 0; $i < $n; ++$i) $hits += array_key_exists($key = (string) $name, $row);
        break;
    case 'property':
        for ($i = 0; $i < $n; ++$i) $hits += array_key_exists($name, $source->values);
        break;
    case 'both':
        for ($i = 0; $i < $n; ++$i) $hits += array_key_exists($key = (string) $name, $source->values);
        break;
    case 'fresh':
        for ($i = 0; $i < $n; ++$i) $hits += array_key_exists($name, ['key' => $i, 1 => false]);
        break;
    default:
        throw new InvalidArgumentException();
}
$elapsed = hrtime(true) - $start;
if ($hits !== ($name === 'missing' ? 0 : $n)) throw new LogicException();
echo $hits, ' ', $elapsed / $n, "\n";
