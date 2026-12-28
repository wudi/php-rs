<?php
declare(strict_types=1);

class ParentEntry {
    protected function __construct(public string $value) {}
    public static function make(string $value): static {
        return new static($value);
    }
}
class Entry extends ParentEntry {}
class HiddenEntry {
    private function __construct() { echo "private constructor\n"; }
}

function runEntries(array $rows, Closure $keep, Closure $map): array {
    return array_map($map, array_filter($rows, $keep));
}

$keep = static function ($value) {
    $caller = debug_backtrace(0, 2)[1];
    echo $caller['function'], ' ', count($caller['args']), "\n";
    return $value !== '';
};
$map = static function ($value) {
    $caller = debug_backtrace(0, 2)[1];
    echo $caller['function'], ' ', count($caller['args']), "\n";
    return Entry::make(rawurldecode($value))->value;
};
foreach (['a%2Bb', 'c%20d'] as $value) {
    var_dump(runEntries(['', $value], $keep, $map));
    try {
        new Entry($value);
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
    try {
        new HiddenEntry;
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}

function captures(string $subject, int $offset) {
    $matches = [];
    $alias =& $matches;
    $found = preg_match('/(b)/', $subject, $matches, PREG_OFFSET_CAPTURE, $offset);
    var_dump($found, $alias);
}
captures('abc', 1);
captures('abc', 2);
captures('abc', -2);

class JoinPiece {
    public function __toString(): string {
        echo debug_backtrace(0, 2)[1]['function'], "\n";
        return 'object';
    }
    public function __destruct() { echo "released\n"; }
}
foreach (["s\0", 123, false, new JoinPiece] as $piece) {
    $pieces = ['first', &$piece, null, true, 'last'];
    var_dump(implode('|', $pieces));
}
unset($pieces, $piece);
