<?php
declare(strict_types=1);

class Row {
    public function __construct(public string $value) {}
    public function read(&$suffix = '!'): string {
        return static::class . '/' . $this->value . $suffix;
    }
}
class SpecialRow extends Row {}
class EmptyRow {}
class PrivateRow {
    private function __construct() {}
}

function selectRows(array $values, string $class): array {
    $rows = array_map(static function ($value) use ($class) {
        return new $class(func_get_args()[0]);
    }, $values);
    $keep = array_filter($rows, static function ($row, $key) {
        return $key !== 'skip' && $row->value !== '';
    }, ARRAY_FILTER_USE_BOTH);
    return array_map(static fn($row) => $row->read(), $keep);
}

$values = ['a' => 'first', 'skip' => 'no', 7 => '', 9 => 'last'];
for ($i = 0; $i < 96; ++$i) {
    $out = selectRows($values, Row::class);
    $mapped = array_map(static fn($s) => strtoupper($s), ['one', 'two']);
    $filtered = array_filter($mapped, static fn($s) => $s !== 'ONE');
}
var_dump($out, $filtered, selectRows($values, SpecialRow::class));
try {
    selectRows(['ok', 7], Row::class);
} catch (TypeError $e) {
    echo $e->getTrace()[0]['function'], "\n";
}
try {
    selectRows(['private'], PrivateRow::class);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
$seen = 0;
new EmptyRow(++$seen);
var_dump($seen, (new SpecialRow(value: 'named'))->read());
var_dump(array_filter($values, static fn($k) => is_int($k), ARRAY_FILTER_USE_KEY));

$log = [];
try {
    array_filter($values, static function ($value) use (&$log) {
        $log[] = $value;
        if ($value === '') {
            throw new RuntimeException('empty');
        }
        return true;
    });
} catch (RuntimeException $e) {
    echo $e->getTrace()[1]['function'], ' ', $e->getMessage(), "\n";
}
var_dump($log, selectRows(['again'], Row::class));

// A return through finally goes through the interpreter result slot.
$finished = 0;
$callback = static function ($matches) use (&$finished) {
    try {
        return (new Row($matches[0]))->read();
    } finally {
        ++$finished;
    }
};
for ($i = 0; $i < 48; ++$i) {
    $text = preg_replace_callback('/[a-z]/', $callback, 'a-b');
}
var_dump($text, $finished);
