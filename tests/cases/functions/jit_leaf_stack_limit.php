<?php
if (($argv[1] ?? '') !== 'child') {
    passthru(escapeshellarg(PHP_BINARY) . ' -n -d zend.max_allowed_stack_size=2M '
        . escapeshellarg(__FILE__) . ' child', $status);
    exit($status);
}

class StackEntry {
    public string $value = 'xy';
    public function read(): string { return $this->value; }
}
function translateEntry(string $text): string { return strtr($text, 'xy', 'XY'); }

// An internal callback consumes native stack. The exact depth at which the
// guard fires varies, but unwinding must leave the same leaf sites usable.
function descend(StackEntry $entry, int $depth): string {
    $value = $entry->read();
    $result = translateEntry($value);
    if (!$depth) return $result;
    return array_map('descend', [$entry], [$depth - 1])[0];
}

$entry = new StackEntry;
for ($i = 0; $i < 150; ++$i) descend($entry, 3);
try {
    echo descend($entry, 12000), "\n";
} catch (Error $e) {
    if (!str_contains($e->getMessage(), 'Maximum call stack size')) throw $e;
    echo "stack guard\n";
}
echo descend($entry, 2), "\n";
