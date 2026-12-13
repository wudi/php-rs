<?php
// Compare each line with the pinned CLI and a saved build. Handlers which
// replace operands still expose pre-existing differences in dimension reads.
final class DimensionSource {
    public $value;
    public function read(&$key, $mode) {
        return match ($mode) {
            0 => $this->value[$key],
            1 => $this->value[$key] ?? 'missing',
            2 => isset($this->value[$key]),
            3 => empty($this->value[$key]),
        };
    }
}
function readLocal(&$value, &$key, $mode) {
    return match ($mode) {
        0 => $value[$key],
        1 => $value[$key] ?? 'missing',
        2 => isset($value[$key]),
        3 => empty($value[$key]),
    };
}
function &aliasOf(&$value) { return $value; }
function readTemporary(&$value, &$key, $mode) {
    return match ($mode) {
        0 => aliasOf($value)[$key],
        1 => aliasOf($value)[$key] ?? 'missing',
        2 => isset(aliasOf($value)[$key]),
        3 => empty(aliasOf($value)[$key]),
    };
}
function encodeValue($v) { return is_string($v) ? 'str' . bin2hex($v) : json_encode($v); }
$change = $argv[1] ?? 'both';
if (!in_array($change, ['log', 'key', 'container', 'both'], true)) {
    throw new InvalidArgumentException('Expected log, key, container or both');
}
$source = new DimensionSource;
$source->value = $value = 'abc';
$key = 1;
for ($i = 0; $i < 200; ++$i) {
    $source->read($key, $i % 4);
    readLocal($value, $key, $i % 4);
    readTemporary($value, $key, $i % 4);
}
set_error_handler(function ($level, $message) use (&$key, &$value, $source, $change) {
    echo "warn $level $message ";
    if ($change === 'key' || $change === 'both') $key = 0;
    if ($change === 'container' || $change === 'both') {
        $value = 'new';
        $source->value = 'changed';
    }
    return true;
});
$cell = 44;
foreach (["a0\x00\xff", "", [0 => '0', 1 => null, -1 => 2, 'z' => &$cell], [], ['1x' => 1, '01' => 3]] as $container) {
    foreach ([0, 1, 2, -1, -5, 4, PHP_INT_MAX, PHP_INT_MIN, 4294967296, -4294967300,
              '1', '01', '1x', 'z', '-4', true, false, null, 0.5, -1.7, [], new stdClass] as $index) {
        for ($mode = 0; $mode < 4; ++$mode) {
            for ($which = 0; $which < 3; ++$which) {
                $source->value = $value = $container;
                $key = $index;
                try {
                    echo encodeValue(match ($which) {
                        0 => $source->read($key, $mode),
                        1 => readLocal($value, $key, $mode),
                        2 => readTemporary($value, $key, $mode),
                    });
                } catch (Throwable $error) {
                    echo get_class($error);
                }
                echo ' ', encodeValue($key), ' ', encodeValue($value), ' ', encodeValue($source->value), "\n";
            }
        }
    }
}
