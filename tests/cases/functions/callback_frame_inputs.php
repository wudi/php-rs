<?php
declare(strict_types=1);

interface Labelled {
    public function label(): string;
}

class Label implements Labelled {
    public function __construct(private string $text) {}
    public function label(): string { return $this->text; }
}

class Reader {
    private function render(Labelled $value): string { return $value->label(); }
    protected function decorate(string $value, string $end = '!'): string {
        return $value . $end;
    }
    public function read(array $values): array {
        $labels = array_map([$this, 'render'], $values);
        return array_map(fn(string $v): string => $this->decorate($v), $labels);
    }
}

class ChildReader extends Reader {
    public function render(Labelled $value): string { return 'child'; }
}

$reader = new ChildReader;
$items = [new Label('a'), new class('b') extends Label {}];
$encode = static fn(string $s): string => rawurlencode($s);
$upper = static fn(array $m): string => strtoupper($m[0]);
for ($i = 0; $i < 100; ++$i) {
    $out = array_map($encode, $reader->read($items));
    $text = preg_replace_callback('/[a-z]/', $upper, $out[0], -1, $count);
}
var_dump($out, $text, $count);
// Outside Reader, the same callback name selects the public child method.
var_dump(array_map([$reader, 'render'], $items));
try {
    $reader->read([$items[0], new stdClass]);
} catch (TypeError $e) {
    echo "bad member type\n";
}
try {
    array_map([$reader, 'decorate'], ['x']);
} catch (TypeError $e) {
    echo "protected callback\n";
}

class Retired {
    public function __destruct() {
        echo "release ", implode(',', array_filter([0, 3, 4])), "\n";
    }
}

function capture(Retired $owner, string &$last): Closure {
    return static function ($value) use ($owner, &$last) {
        $last = 'updated';
        $frame = debug_backtrace(0, 2)[1];
        echo $frame['function'], ' ', count($frame['args']), "\n";
        return array_map('strtoupper', [$value])[0];
    };
}

$last = 'old';
$rows = ['first', &$last];
$alias =& $rows;
var_dump(array_map(capture(new Retired, $last), $alias), $rows);
$seen =& $count;
$seen = 10;
$cb = static function ($m) use (&$seen) {
    echo "count ", $seen++, "\n";
    return implode('', array_filter([$m[0], ''], static fn($s) => $s !== ''));
};
var_dump(preg_replace_callback('/./', $cb, 'xy', -1, $count), $seen);
try {
    array_filter($rows, static function ($v) {
        throw new RuntimeException($v);
    });
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
var_dump(array_map($encode, $rows), array_filter(['', 'next']));
