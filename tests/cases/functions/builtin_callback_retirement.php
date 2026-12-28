<?php
declare(strict_types=1);

function inspectRows(array $rows, string $skip): array {
    $seen = [];
    $result = array_filter($rows, static function (string $s) use ($skip, &$seen): bool {
        $frame = debug_backtrace(0, 2)[1];
        $seen[] = [$frame['function'], count($frame['args']), bin2hex($s)];
        $mapped = array_map(static function (string $v) use ($skip): string {
            $trace = debug_backtrace(0, 4);
            if ($trace[1]['function'] !== 'array_map' || $trace[3]['function'] !== 'array_filter') {
                throw new LogicException('missing callback frame');
            }
            return $v . $skip;
        }, [$s]);
        return $mapped[0] !== $skip . $skip;
    });
    $result[] = 'end';
    return [$seen, array_map('bin2hex', $result)];
}

$rows = ["π\0", "skip", "\xff", "skip", "a"];
unset($rows[2]);
var_dump(inspectRows($rows, 'skip'), inspectRows(["\xff", "\0", "π"], "\0"));

// Reentry can update a later bucket through a reference or throw mid-loop.
$last = 4;
$values = [1, 2, &$last];
$kept = array_filter($values, static function ($v) use (&$last) {
    $last += $v;
    return $v > 1;
});
$last = 15;
var_dump($kept, $values);
set_error_handler(static function ($level, $message) {
    echo $level, ' ', str_contains($message, 'reference') ? 'reference' : $message, "\n";
    var_dump(array_keys(inspectRows(['inner'], 'skip')[1]));
    return true;
});
$delta = 2;
var_dump(array_map(static function (&$x) use ($delta) { return $x += $delta; }, [3]));
restore_error_handler();
try {
    array_filter([1, 2, 3], static function ($x) use ($delta) {
        if ($x === $delta) throw new RuntimeException("stop $x");
        return true;
    });
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
try {
    array_filter(['x'], static fn($x) => $x !== $delta, '0');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// A final callback owner can release another object during builtin teardown.
class Held {
    public function __destruct() {
        echo "released\n";
        var_dump(array_replace(['x' => 1], ['x' => 2]));
    }
}
function hold($value): Closure {
    return static fn($item) => $value instanceof Held && $item;
}
var_dump(array_map(hold(new Held), [true]));
var_dump(array_filter([false, true], hold(new Held)));

// Exercise both checked misses and framed matches with a shared output slot.
$positions = [];
$callback = static function ($match) use (&$positions) {
    $positions[] = $match[0][1];
    return bin2hex($match[0][0]);
};
$alias =& $count;
foreach (["ab", "ab", "π\0π", "\xff", "ab", "π\0π"] as $subject) {
    $count = 99;
    $result = preg_replace_callback('/π/u', $callback, $subject, 1, $count, PREG_OFFSET_CAPTURE);
    var_dump($result === null ? null : bin2hex($result), $alias, preg_last_error());
}
var_dump($positions);

// Two argument slots can hold the same array. Keep its cycle alive until
// the last external owner goes away, including across a discarded result.
$shared = new stdClass;
$shared->self = $shared;
$rows = [$shared, $shared];
$other =& $rows;
gc_collect_cycles();
$before = gc_status()['roots'];
$copy = array_replace($rows, $other);
var_dump($copy[1] === $shared);
unset($copy);
array_replace($other, $rows);
var_dump(gc_status()['roots'] - $before);
unset($shared, $rows, $other);
var_dump(gc_collect_cycles());
