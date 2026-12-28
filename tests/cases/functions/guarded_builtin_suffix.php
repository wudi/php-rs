<?php
declare(strict_types=1);

class DropMarker {
    public function __construct(public string $label) {}
    public function __destruct() {
        echo 'drop ', $this->label, ' ', json_encode([true, 1]), "\n";
    }
}

function makePredicate(DropMarker $marker): Closure {
    return static function (string $s) use ($marker): bool {
        $caller = debug_backtrace(0, 2)[1];
        echo $caller['function'], ' ', count($caller['args']), ' ', bin2hex($s), "\n";
        if ($s === "bad\0") {
            throw new RuntimeException($marker->label);
        }
        return $s !== '';
    };
}

// A temporary closure is first for map and follows the input for filter.
var_dump(array_map(makePredicate(new DropMarker('map')), ["π\0"]));
var_dump(array_filter(["\xff", ''], makePredicate(new DropMarker('filter')), 0));
try {
    array_filter(['ok', "bad\0", 'late'], makePredicate(new DropMarker('unwind')));
} catch (RuntimeException $e) {
    echo 'caught ', $e->getMessage(), "\n";
}
unset($e);

set_error_handler(static function ($level, $message) {
    echo $level, ' ', str_contains($message, 'reference') ? 'reference' : $message, "\n";
    var_dump(array_map(makePredicate(new DropMarker('nested')), ['ok']));
    return true;
});
$shared = 9;
$values = [&$shared, 3];
var_dump(array_map(static function (&$v) { return ++$v; }, $values), $shared);
$advance = static function (&$v) { return ++$v; };
var_dump(array_map($advance, [&$shared]), $shared);
var_dump(array_map($advance, ['a' => &$shared, -3 => &$shared]), $shared);
restore_error_handler();

// Directly checked replacement calls can also retire a temporary closure
// followed by binary subject bytes, a limit and an aliased output.
$alias =& $count;
foreach (["ab", "ab", "ππ", "\xff", "ab"] as $s) {
    $count = 42;
    $out = preg_replace_callback('~π~u', static fn($m) => $m[0] . '!', $s, 1, $count);
    var_dump($out, $alias, preg_last_error());
}
try {
    array_filter(['x'], makePredicate(new DropMarker('strict')), '0');
} catch (TypeError $e) {
    echo 'type error', "\n";
}
unset($e);
var_dump(array_filter(['again'], makePredicate(new DropMarker('reuse'))));
