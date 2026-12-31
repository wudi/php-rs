//! Inputs reused by the optional HTTP, FPM, WASI and profiling checks.
//! Compiling this module standalone exports the very same source bytes.
macro_rules! sources {
    ($($(#[$attr:meta])* $name:ident, $path:literal, $source:literal;)*) => {
        $(
            #[cfg(test)]
            $(#[$attr])*
            pub(crate) const $name: &str = $source;
        )*

        #[cfg(not(test))]
        fn main() -> std::io::Result<()> {
            let root = std::env::args_os().nth(1).expect("output directory");
            for (path, source) in [$(($path, $source)),*] {
                let file = std::path::Path::new(&root).join(path);
                std::fs::create_dir_all(file.parent().unwrap())?;
                std::fs::write(file, source)?;
            }
            Ok(())
        }
    };
}

sources! {
    ARRAYS_APPEND_AND_UNPACK, "arrays/append_and_unpack.php", r#"<?php
// An unpacked reference still aliases its other owners. A sole owner is copied.
$live = 7;
$single = 8;
$packed = [&$live, 1, &$single, 2];
unset($single, $packed[1]);
$mixed = ['value' => &$live, 9 => 'nine', '09' => 9, 12 => &$live];
$a = ['start', ...$packed, 'end'];
$b = [...$mixed, ...$packed];
$live = 11;
var_dump($a, $b, ReflectionReference::fromArrayElement($a, 2) === null);
$b[1]++;
var_dump($live, $a[1], $b['value']);
$c = [...$mixed, ...['value' => 3]];
var_dump($live, $c);
$blank = [3];
unset($blank[0]);
var_dump([...$blank], [...$blank, 'x'], [5 => 0, ...$packed]);

function appendValues() {
    $row = [];
    for ($i = 0; $i < 40; $i++) {
        $row[] = $i;
        $row[] = $i + 1;
        $row[] = 'ok';
    }
    $copy = $row;
    $row[] = $row;
    $row[] = [$copy[0]];
    var_dump(count($copy), $row[120] === $copy, $row[121]);
    unset($row[121], $row[120], $row[2]);
    $row[] = 99;
    var_dump(array_key_last($row), count($row), $row[122]);
    $alias =& $row;
    $alias[] = 100;
    var_dump($row[123]);
}
appendValues();

$max = [PHP_INT_MAX => 42];
try {
    $max[] = str_repeat('x', 8);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $next = [PHP_INT_MAX - 1 => 42, ...$packed];
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($max);

function &yieldReferences(&$value) {
    yield 'first' => $value;
    $value = 'second';
    yield '7' => $value;
}
$word = 'first';
$snapshots = [...yieldReferences($word)];
$word = 'last';
var_dump($snapshots);
"#;
    ARRAYS_ARRAY_KEY_EXISTS_OPCODE, "arrays/array_key_exists_opcode.php", r#"<?php
namespace {
    $array = ['present' => null, '' => null, 1 => null, '01' => null];
    $reference =& $array;
    $key = 'present';
    $keyReference =& $key;
    var_dump(array_key_exists($keyReference, $reference), isset($array[$key]));
    var_dump(array_key_exists('1', $array), array_key_exists('01', $array));
    var_dump(array_key_exists('01', [1 => null]), array_key_exists(1, ['01' => null]));
    var_dump(array_key_exists('missing', $array), array_key_exists(2, [1, 2]));
    var_dump(array_key_exists(key: $key, array: $array));
    var_dump(array_key_exists(...[$key, $array]), array_key_exists(...)($key, $array));

    $key = 'missing';
    var_dump(array_key_exists($key, ($key = 'present') ? $array : []));

    set_error_handler(function ($level, $message) {
        echo $level, ':', $message, "\n";
        return true;
    });
    var_dump(array_key_exists($undefinedKey, $array));
    var_dump(array_key_exists(null, $array));
    foreach ([0, 1] as $attempt) {
        try {
            if ($attempt === 0) {
                array_key_exists($undefinedKey, $undefinedSubject);
            } else {
                array_key_exists([], $array);
            }
        } catch (\TypeError $error) {
            echo $error->getMessage(), ':', count($error->getTrace()), "\n";
        }
    }
    restore_error_handler();

    $mutable = [];
    $mutable['present'] = 1;
    set_error_handler(function () {
        $GLOBALS['mutable'][''] = 'handled';
        return true;
    });
    var_dump(array_key_exists(null, $mutable));
    $mutable = [];
    $mutable['present'] = 1;
    $shared = $mutable;
    var_dump(array_key_exists(null, $mutable), $mutable['']);
    unset($shared);
    restore_error_handler();

    $mutable = [];
    $mutable[1] = null;
    $remaining = $mutable;
    set_error_handler(function () {
        $GLOBALS['mutable'] = [];
        return true;
    });
    var_dump(array_key_exists(1.5, $mutable));
    $mutable = $remaining;
    unset($remaining);
    var_dump(array_key_exists(1.5, $mutable));
    restore_error_handler();

    class ArrayKeyTemporary {
        public function __construct(public string $name) {}
        public function __destruct() { echo $this->name, "\n"; }
    }
    try {
        array_key_exists(new ArrayKeyTemporary('key'), [new ArrayKeyTemporary('array')]);
    } catch (\TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}
namespace Exists {
    use function array_key_exists as has_key;
    function array_key_exists($key, $array) { return 'namespace'; }
    var_dump(array_key_exists('foo', []), has_key('foo', ['foo' => null]));
}
namespace CachedKey {
    function lookup($key, $array) {
        return [array_key_exists($key, $array), key_exists($key, $array)];
    }
    $items = [1 => null, '01' => null, "a\0" => true];
    foreach ([1, '1', '01', '+1', 'a', "a\0", false] as $k) {
        var_dump(lookup($k, $items));
    }
    foreach ([[], new \stdClass] as $invalid) {
        $dynamic = 'key_exists';
        foreach ([
            fn() => lookup($invalid, $items),
            fn() => \array_key_exists($invalid, $items),
            fn() => array_key_exists(key: $invalid, array: $items),
            fn() => array_key_exists(...[$invalid, $items]),
            fn() => array_key_exists(...)($invalid, $items),
            fn() => key_exists($invalid, $items),
            fn() => $dynamic($invalid, $items),
        ] as $call) {
            try { $call(); }
            catch (\TypeError $error) { echo $error->getMessage(), "\n"; }
        }
    }
}
"#;
    ARRAYS_ARRAY_SET_INDEX, "arrays/array_set_index.php", r#"<?php
// Keep the first key and value, including the distinction between 0 and -0.
$values = [99 => 0, 'first' => '0', -1 => '-0', 'zero' => 0.0, false, null, '', true, 1, '01', '1', '1.00'];
$bytes = ["a\0b", "a\0c", "a\0b", "a", "A", "\xff", "\x00", ""];
foreach ([$values, $bytes, [...range(0, 80), ...$values]] as $a) {
    echo bin2hex(serialize(array_unique($a))), "\n";
    echo bin2hex(serialize(array_diff($a, [null, '1'], $bytes, [false, '01']))), "\n";
}
$ids = [PHP_INT_MAX, PHP_INT_MAX - 1, PHP_INT_MIN, 0, -1, -1];
foreach (range(1, 96) as $i) $ids['k' . $i] = $i % 47;
unset($ids['k4']);
foreach ([SORT_REGULAR, SORT_STRING] as $flags) {
    echo json_encode(array_unique($ids, $flags)), "\n";
    echo json_encode(array_unique([...$ids, '04', 3.0, '1e1'], $flags)), "\n";
}
$shared = 37;
$items = ['ref' => &$shared] + range(0, 90);
$unique = array_unique($items);
$difference = array_diff($items, range(40, 120));
$shared = 300;
var_dump($unique['ref'], $difference['ref'], isset($unique[37]));
class StringKey {
    function __construct(public string $name, public string $key) {}
    function __toString(): string {
        echo $this->name, "\n";
        if ($this->key === '!') throw new Exception('stop');
        return $this->key;
    }
}
$a = new StringKey('a', '123');
$b = new StringKey('b', '123');
$c = new StringKey('c', '!');
var_dump(array_keys(array_unique([$a, $b, '123', 123])));
var_dump(array_keys(array_diff([$a, 123], [$b])));
var_dump(array_diff([$a], [$b, $c]));
try { array_unique([$a, $b, $c, $a]); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
try { array_diff([$a, 123], [$b, $c], [$a]); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
// A singleton is returned without stringifying its element.
var_dump(array_keys(array_unique(['only' => $c])));
var_dump(array_unique(['X','x','Y','y'], SORT_STRING | SORT_FLAG_CASE));

// Loose equality is non-transitive. PHP sorts before choosing survivors.
$mixed = range(1, 512);
$mixed[1] = '1';
$mixed[2] = true;
$mixed[3] = 1.0;
echo json_encode(array_keys(array_unique($mixed, SORT_REGULAR))), "\n";
foreach ([SORT_REGULAR, SORT_NUMERIC, SORT_STRING, SORT_STRING | SORT_FLAG_CASE] as $flags) {
    $result = array_unique([1, 2, 3, 9 => 1], $flags);
    $result[] = 4;
    echo json_encode($result), "\n";
}

// More than 16 elements exercises the order of the two sort partitions.
$letters = str_split('xAYbbXyaxYYYabAZy');
$objects = array_map(fn($s) => new StringKey($s, $s), $letters);
foreach ([SORT_STRING | SORT_FLAG_CASE, SORT_NATURAL] as $flags) {
    echo json_encode(array_keys(array_unique($objects, $flags))), "\n";
}
usort($letters, function ($a, $b) {
    echo $a, $b;
    return $a <=> $b;
});
echo "\n", implode('', $letters), "\n";
"#;
    ARRAYS_BORROWED_DIMENSION_READ, "arrays/borrowed_dimension_read.php", r#"<?php
function probe_dimension($array, $key) {
    var_dump($array[$key] ?? 'missing', isset($array[$key]), empty($array[$key]));
}

$packed = [7, 8, null, false];
unset($packed[1]);
foreach ([0, '0', 1, 2, 3, -1] as $key) {
    probe_dimension($packed, $key);
}
$value = null;
$mixed = ['01' => 7, "a\0b" => &$value, 'zero' => '0'];
$alias =& $mixed;
probe_dimension($alias, '01');
probe_dimension($alias, '1');
probe_dimension($alias, "a\0b");
$value = new stdClass;
probe_dimension($alias, "a\0b");
probe_dimension($alias, 'zero');

function temporary_index() { return 'hit'; }
class DimensionReadTemporary {
    public function __construct(public string $name) {}
    public function __destruct() { echo 'drop ', $this->name, "\n"; }
}
function temporary_array() {
    return ['hit' => new DimensionReadTemporary('hit'),
            'other' => new DimensionReadTemporary('other')];
}
$selected = temporary_array()[temporary_index()];
echo 'selected ', $selected->name, "\n";
unset($selected);
var_dump(isset(temporary_array()[temporary_index()]));
var_dump(empty(temporary_array()['missing']));
var_dump(temporary_array()['missing'] ?? 'missing');

set_error_handler(function ($level, $message) {
    echo $level, ':', $message, "\n";
    return true;
});
var_dump($mixed['missing']);
var_dump($mixed[$undefinedKey] ?? 'missing');
var_dump(isset($mixed[$undefinedKey]));
restore_error_handler();

function hot_coalesce($container, $key) {
    return $container[$key] ?? 'missing';
}

function hot_list($container) {
    [$first] = $container;
    return $first;
}

$mixed = [7 => 'integer', -3 => 'negative', '07' => 'leading'];
for ($i = 0; $i < 100; ++$i) {
    $read = hot_coalesce($mixed, '7');
    $listed = hot_list(['array']);
}
var_dump($read, $listed);
var_dump(hot_coalesce($mixed, '-3'), hot_coalesce($mixed, '07'));
var_dump(hot_coalesce('abc', -1), hot_coalesce('abc', 50));
set_error_handler(function ($level, $message) {
    echo $level, ':', $message, "\n";
    return true;
});
var_dump(hot_list('abc'));
restore_error_handler();
"#;
    ARRAYS_BORROWED_KEY_PREDICATES, "arrays/borrowed_key_predicates.php", r#"<?php
namespace KeyQueries;

use function array_key_exists as has;

function probes($row, $key) {
    $direct = has($key, $row);
    $negated = !has($key, $row);
    $both = is_array($row) && has($key, $row);
    $either = !is_array($row) || has($key, $row);
    $choice = has($key, $row) ? 'present' : 'missing';
    $effects = 0;
    if (has($key, $row) && ++$effects) ++$effects;
    if (has($key, $row) || ++$effects) ++$effects;
    var_dump([$direct, $negated, $both, $either, $choice, $effects]);
}

$row = [0 => null, 1 => false, -1 => 'x', '01' => 4, "a\0b" => null];
foreach ([0, '0', false, true, -1, '01', '1', '00', "a\0b", 'no'] as $key) {
    probes($row, $key);
}
// The key, the subject and the result may refer to the same local.
$key = '01';
$other =& $key;
$key = has($key, $row);
var_dump($other, has($other, $row));
$copy = $row;
$copy = has('01', $copy);
var_dump($copy, has('01', $row));

function transitions() {
    $row = ['x' => null];
    $key = 'x';
    set_error_handler(function ($level, $message) use (&$row) {
        echo $level, ' ', $message, "\n";
        $row[''] = 1;
        return true;
    });
    try {
        for ($i = 0; $i < 300; ++$i) {
            if ($i === 100) unset($key);
            if ($i === 101) $key = [];
            if ($i === 102) $key = 'x';
            if ($i === 200) $row = null;
            if ($i === 201) $row = ['x' => false];
            try {
                $present = has($key, $row) && has('x', $row);
                if ($i % 100 < 3) var_dump($present);
            } catch (\TypeError $e) {
                echo $e->getLine(), ' ', $e->getMessage(), "\n";
            }
        }
    } finally {
        restore_error_handler();
    }
}
transitions();

// A reference key and subject can change between visits to one backedge.
function repeated(&$row, &$key) {
    $i = 0;
    do {
        if (++$i === 3) $key = 'no';
    } while (has($key, $row));
    echo $i, ' ', $key, "\n";
}
$key = '01';
repeated($row, $key);
function aliases(&$row, &$key) {
    set_error_handler(function ($level, $message) use (&$row, &$key) {
        echo $level, ' ', $message, "\n";
        $row = ['new' => 1];
        $key = 'new';
        throw new \RuntimeException('swapped');
    });
    try {
        foreach (['01', null, 'new', 1.25, [], 'new'] as $key) {
            try {
                var_dump(has($key, $row));
            } catch (\Throwable $e) {
                echo $e::class, ' ', $e->getMessage(), "\n";
            }
        }
    } finally {
        restore_error_handler();
    }
}
$mutable = ['01' => 1];
aliases($mutable, $key);
var_dump($mutable, $key);
var_dump(has('no', $row) && has($undefined, $row));
var_dump(has('01', $row) || has($undefined, $row));
var_dump(array_key_exists('no', $row), has(...['01', $row]));
function array_key_exists($key, $row) { return 'local'; }
"#;
    ARRAYS_CALLBACK_FRAME_LIFETIME, "arrays/callback_frame_lifetime.php", r#"<?php
function changingInputs($mode) {
    $v = 30;
    $items = ['a' => 1, 8 => 2, 'b' => &$v, 11 => 4];
    unset($items[8]);
    $cb = function ($value) use (&$items, &$v) {
        $v++;
        array_shift($items);
        $items[] = $value * 10;
        return $value;
    };
    if ($mode === 'map') {
        $out = array_map($cb, $items);
    } else {
        $out = array_reduce($items, fn($acc, $value) => [...$acc, $cb($value)], []);
    }
    var_dump($out, $items, $v);
}
changingInputs('map');
changingInputs('reduce');

$input = ['a' => 2, 'b' => 5, 8 => 1];
var_dump(array_filter($input, fn($k) => $k !== 'b', ARRAY_FILTER_USE_KEY));
var_dump(array_filter($input, fn($v, $k) => $v > 1 && $k !== 'a', ARRAY_FILTER_USE_BOTH));
var_dump(array_find_key($input, fn($v, $k) => $v === 5));
set_error_handler(function ($level, $message) {
    echo $level, ' ', $message, "\n";
    var_dump(array_reduce([1, 2], fn($a, $b) => $a + $b, 0));
});
function warnedFilter(&$value) { return ++$value > 2; }
var_dump(array_filter($input, 'warnedFilter'), $input);
restore_error_handler();

$work = function ($n) {
    return array_map(function ($value) use ($n) {
        $resumed = Fiber::suspend([$value, $n]);
        return $resumed + $n + $value;
    }, ['x' => 2, 'y' => 4]);
};
$a = new Fiber($work);
$b = new Fiber($work);
var_dump($a->start(1), $b->start(10));
var_dump($a->resume(3), $b->resume(30));
$a->resume(5);
$b->resume(50);
var_dump($a->getReturn(), $b->getReturn());

var_dump(array_map(fn($a, $b = 7) => [$a, $b], [3, 4]));
var_dump(array_map(fn($a, int $b) => [$a, $b], [2], ['3']));
try {
    array_map(fn($a, int $b) => [$a, $b], [2], ['bad']);
} catch (TypeError $e) {
    echo get_class($e), "\n";
}
try {
    array_map(fn($a, $b) => [$a, $b], [2]);
} catch (ArgumentCountError $e) {
    echo get_class($e), "\n";
}

function extraArg($v) {
    var_dump(func_num_args(), func_get_args(), func_get_arg(1), debug_backtrace(0, 1)[0]['args']);
    return $v > 1;
}
var_dump(array_filter([10 => 1, 'name' => 2, 17 => 3], 'extraArg', ARRAY_FILTER_USE_BOTH));
var_dump(array_map('extraArg', [2, 3], [11, 'key']));

function scalarTail($a) {
    $local = $a + 1;
    return [$local, func_num_args(), func_get_args(), debug_backtrace(0, 1)[0]['args']];
}
foreach ([null, false, 0, 4.5, "x", [3], true, -45] as $extra) {
    var_dump(scalarTail(8, $extra));
}
$parked = new Fiber(function () {
    return array_filter([40 => 1], function ($v) {
        Fiber::suspend(func_get_args());
        var_dump(func_get_args(), debug_backtrace(0, 1)[0]['args']);
        return true;
    }, ARRAY_FILTER_USE_BOTH);
});
var_dump($parked->start(), scalarTail(5, 39));
$parked->resume();
var_dump($parked->getReturn());

$parked = new Fiber(static function () {
    return array_map(static function ($value) {
        Fiber::suspend(func_get_arg(1));
        var_dump(func_get_args(), debug_backtrace(0, 1)[0]['args']);
        return $value;
    }, [1, 2], ['key', ['nested']]);
});
var_dump($parked->start());
gc_collect_cycles();
var_dump($parked->resume());
$parked->resume();
var_dump($parked->getReturn());

class ExtraArgument {
    public function __destruct() { echo "drop extra\n"; }
}
try {
    array_map(static function ($value) {
        var_dump($value, func_get_arg(1) instanceof ExtraArgument);
        throw new Exception('stop');
    }, [1], [new ExtraArgument]);
} catch (Exception $e) {
    echo "caught ", $e->getMessage(), "\n";
}
"#;
    ARRAYS_CALLBACK_METHOD_SCOPE, "arrays/callback_method_scope.php", r#"<?php
class RowMapper {
    private $offset = 9;

    function map(int $x, $optional = 2) {
        return [$this->offset + $x + $optional, func_num_args(), func_get_args(), static::class];
    }

    function closure() {
        return fn($x) => $this->map($x);
    }

    static function trace($value) {
        return array_map(static fn($frame) => [$frame['function'], $frame['class'] ?? null],
            debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS));
    }
}
class DerivedMapper extends RowMapper {}
$mapper = new DerivedMapper;
$rows = [3, 'x' => 7, 13];
var_dump(array_map([$mapper, 'map'], $rows), array_map($mapper->closure(), $rows));
var_dump(array_map([DerivedMapper::class, 'trace'], [1]));
var_dump(array_map(static fn() => func_get_args(), $rows));
var_dump(array_map(static fn($x) => func_get_args(), $rows, [1, 2]));
var_dump(array_map(static fn($x, ...$others) => [$x, $others], $rows, [4, 5]));

class RowProxy {
    public function __call($name, $args) {
        return [$name, $args];
    }
}
var_dump(array_map([new RowProxy, 'read'], $rows));
function rowGenerator($n) { yield $n; }
foreach (array_map('rowGenerator', $rows) as $gen) var_dump($gen->current());
try {
    array_reduce($rows, static function ($sum, $n) {
        if ($n === 7) throw new Exception('stop');
        return $sum + $n;
    }, 0);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
    var_dump(array_column($e->getTrace(), 'function'));
}
"#;
    ARRAYS_CALLBACK_VALUE_TRANSFER, "arrays/callback_value_transfer.php", r#"<?php
// Preserve live reference reads, argument order and fallback on reentry.
function addPair($x, $y) { return $x + $y; }
$a = [1, 2, 3];
$b = [10, 20, 30];
var_dump(array_map('addPair', $a, $b));
var_dump(array_map(fn(...$v) => $v, $a, ['a'], $b));
$shared = 4;
$refs = [&$shared, 8, &$shared];
$result = array_map(function ($x, $y) use (&$shared) {
    $shared++;
    return [$x, $y, func_get_args()];
}, $refs, $b);
var_dump($result, $shared);
$rows = array_map(null, $refs, ['k' => 'v']);
$shared = 11;
var_dump($rows);
set_error_handler(function ($level, $message) { echo $level, ' ', $message, "\n"; });
var_dump(array_map(function (&$x) { return ++$x; }, $a), $a);
restore_error_handler();
class CallbackProxy {
    function __call($name, $args) { return [$name, $args]; }
}
var_dump(array_map([new CallbackProxy, 'zip'], [1, 2], [3]));
$events = [];
try {
    array_map(function ($x) use (&$events) {
        $events[] = array_map(fn($y) => $x + $y, [$x]);
        if ($x === 2) throw new Exception('stop');
    }, $a);
} catch (Exception $e) { echo $e->getMessage(), "\n"; }
var_dump($events);
"#;
    ARRAYS_DESTRUCTURING, "arrays/destructuring.php", r#"<?php
[$a, $b] = [1, 2];
echo "$a$b\n";
list($c, $d) = [3, 4];
echo "$c$d\n";
["x" => $e, "y" => $f] = ["x" => 5, "y" => 6];
echo "$e$f\n";
foreach ([[1, 2], [3, 4]] as [$p, $q]) {
    echo "$p$q ";
}
echo "\n";
$g = [7, 8];
[$h, , $i] = [9, 10, 11];
echo "$h$i\n";
"#;
    ARRAYS_DIMENSION_COUNTER, "arrays/dimension_counter.php", r#"<?php
function counters($outer, $inner, $initial) {
    $a = [$outer => [$inner => $initial, 'flag' => false]];
    $copy = $a;
    $post = $a[$outer][$inner]++;
    $pre = ++$a[$outer][$inner];
    $a[$outer]['flag'] = true;
    $saved = $a[$outer];
    $postDec = $a[$outer][$inner]--;
    $preDec = --$a[$outer][$inner];
    $a[$outer]['flag'] = 7;
    var_dump([$post, $pre, $postDec, $preDec, $copy, $saved, $a]);
}
counters('row', 'index', 3);
counters('0', '1', -5);
counters(3, '01', 0);
counters(-3, -4, '5');
counters('row', 'index', PHP_INT_MAX);
$a = [10, 20, 30];
unset($a[1]);
$a[0]++;
$before = $a[2]--;
$after = --$a[0];
var_dump($a, $before, $after);
$a = ['row' => ['n' => 1, 'flag' => true]];
foreach ($a as $k => $item) {
    $a[$k]['n']++;
    $a[$k]['flag'] = false;
    var_dump($item, $a[$k]);
}
$counter =& $a['row']['n'];
$flag =& $a['row']['flag'];
++$a['row']['n'];
$a['row']['flag'] = true;
var_dump($counter, $flag);
$row =& $a['row'];
$row['n']--;
var_dump($a);
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
$missing = [];
++$missing['new']['n'];
$missing['new']['n']++;
var_dump($missing);
restore_error_handler();
class CounterTarget { public int $value = PHP_INT_MAX; }
$target = new CounterTarget;
$entries = ['row' => ['n' => &$target->value]];
try { ++$entries['row']['n']; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($target->value);

function updateUniqueRow($key) {
    $rows = [-2 => [$key => 0, 'flag' => null, 'other' => 0]];
    $sum = 0;
    for ($i = 0; $i < 4097; ++$i) {
        $sum += $rows[-2][$key]++;
        $rows[-2]['flag'] = $i;
        --$rows[-2]['other'];
    }
    var_dump($sum, $rows);
}
updateUniqueRow('01');
updateUniqueRow('-5');
"#;
    ARRAYS_DIMENSION_RESULT_ASSIGNMENT, "arrays/dimension_result_assignment.php", r#"<?php
function readRows() {
    $n = 31;
    $row = [5, &$n, [7], 0];
    $key = 1;
    $copy = $row[$key];
    $n = 12;
    $nested = $row[$key + 1];
    $nested[0] = 42;
    $alias =& $n;
    $alias = $row[0];
    var_dump($copy, $n, $row[1], $row[2], $nested);
    unset($row[0]);
    foreach ([0, 1, -1, 4294967296, PHP_INT_MAX] as $key) {
        $value = $row[$key] ?? 'missing';
        var_dump($value, isset($row[$key]), empty($row[$key]));
    }
    $row[-1] = 'negative';
    $row[PHP_INT_MAX] = 'large';
    $row['name'] = 'value';
    foreach ([-1, PHP_INT_MAX, 'name'] as $key) {
        $value = $row[$key];
        var_dump($value);
    }
    $row = $row['name'];
    $row = $row[2];
    var_dump($row);
}
readRows();

class ReadTarget {
    function __destruct() {
        global $source;
        echo "drop\n";
        $source[0] += 1;
    }
}
$source = [10];
$target = new ReadTarget();
$target = $source[0];
var_dump($target, $source);
$target = $other = new ReadTarget();
$target = $source[0];
var_dump($target, $source);
unset($other);
$target = [new ReadTarget()];
$target = $source[0];
var_dump($target, $source);
$target = $other = [new ReadTarget()];
$target = $source[0];
var_dump($target, $source);
unset($other);
var_dump($source);
"#;
    ARRAYS_HASH_SNAPSHOT_REINSERT, "arrays/hash_snapshot_reinsert.php", r#"<?php
// A live foreach snapshot retains deleted keys while the new table compacts.
$shared = 7;
$values = ['first' => 1, 'shared' => &$shared, 'middle' => 3, 'last' => 4];
unset($values['middle']);
next($values);
$seen = [];
foreach ($values as $key => $value) {
    $seen[$key] = $value;
    if ($key === 'first') {
        unset($values['first']);
        $values['first'] = 10;
        $values['shared']++;
        for ($i = 0; $i < 96; ++$i) {
            $values['sku.' . $i] = $i;
            if ($i >= 4) {
                unset($values['sku.' . ($i - 4)]);
            }
        }
    }
}
var_dump($seen, $shared, key($values), current($values), $values);
for ($i = 0; $i < 300; ++$i) {
    foreach ($values as $old => $price) {
        unset($values[$old]);
        $values['new.' . $i] = $price + 1;
        break;
    }
}
var_dump(array_keys($values), array_sum($values), $shared);
"#;
    ARRAYS_IN_PLACE, "arrays/in_place.php", r#"<?php
$a = [1, 2];
echo array_push($a, 3, 4), "|", implode(",", $a), "\n";
echo array_pop($a), "|", implode(",", $a), "\n";
echo array_shift($a), "|", implode(",", $a), "\n";
echo array_unshift($a, 0), "|", implode(",", $a), "\n";
$s = [3, 1, 2];
sort($s);
echo implode(",", $s), "|";
rsort($s);
echo implode(",", $s), "\n";

function foreach_rebuild($referenced, $unshift) {
    $a = ["a", "b", "c"];
    if ($referenced) {
        $ref = &$a;
    }
    foreach ($a as $k => &$v) {
        echo "$k:$v ";
        if ($unshift) {
            array_unshift($a, "x");
        } else {
            array_shift($a);
        }
    }
    echo "|", implode(",", $a), "\n";
}
foreach_rebuild(false, false);
foreach_rebuild(true, false);
foreach_rebuild(false, true);
foreach_rebuild(true, true);
"#;
    ARRAYS_INTEGER_DIMENSION_MODES, "arrays/integer_dimension_modes.php", r#"<?php
function integerModes($row, $keys) {
    foreach ($keys as $key) {
        $copy = $row[$key];
        yield [$key, $copy, $row[$key] ?? 'missing', isset($row[$key]), empty($row[$key])];
    }
}
function referenceModes(&$row, &$key) {
    return [$key, $row[$key], $row[$key] ?? 'missing', isset($row[$key]), empty($row[$key])];
}
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
$cell = null;
$row = [null, false, 0, '0', 1.5, 'live', 6, &$cell];
unset($row[6]);
foreach (integerModes($row, [0, 1, 2, 3, 4, 5, 6, 7, 7, 7, -1, PHP_INT_MAX]) as $i => $read) {
    var_dump($read);
    if ($i === 7) $cell = false;
    if ($i === 8) $cell = 45;
}
$row[-1] = 'negative';
$row[PHP_INT_MIN] = 'low';
$row[PHP_INT_MAX] = 'high';
foreach (integerModes($row, [-1, PHP_INT_MIN, PHP_INT_MAX, 7, 8]) as $read) {
    $key = $read[0];
    var_dump($read, $read === referenceModes($row, $key));
}
restore_error_handler();
"#;
    ARRAYS_LIST_LOCAL_LIFETIMES, "arrays/list_local_lifetimes.php", r#"<?php
class ListItem {
    function __construct(public $name) {}
    function __destruct() { echo "drop $this->name\n"; }
}
function unpackRow($n) {
    $first = new ListItem('previous');
    $x = $n;
    $row = [&$x, [new ListItem('nested'), new ListItem('unused')], $n + 1];
    [$first, [$nested], $row] = $row;
    ++$x;
    var_dump($first, $nested->name, $row, $x);
    $alias =& $first;
    [$first, $alias, $last] = [1, 2, 3];
    var_dump($first, $alias, $last);
    $fields = ['x' => 4, -2 => 9];
    ['x' => $fields, -2 => $last] = $fields;
    var_dump($fields, $last);
}
unpackRow(5);
class ListCell { public int $value = 0; }
$cell = new ListCell;
$dest =& $cell->value;
try {
    [$before, $dest, $after] = [1, [], 3];
} catch (TypeError $error) {
    var_dump($before, $dest, isset($after));
}
foreach ([[11, 12], [13, 14]] as [$dest, $tail]) {
    var_dump($cell->value, $tail);
}
"#;
    ARRAYS_LITERAL_CONSTRUCTION, "arrays/literal_construction.php", r#"<?php
class LiteralProbe {
    public function __construct(public string $label) {}
    public function __destruct() { echo "drop $this->label\n"; }
}
function literalInput($value) {
    echo "read $value\n";
    return $value;
}
function literalRows($v) {
    return [
        $v, 4 => $v + 1, $v + 2, '4' => $v + 3, '04' => $v, '-0' => $v,
        '-9223372036854775808' => $v, '9223372036854775808' => $v, $v + 4,
    ];
}
foreach ([1, 5] as $n) {
    $rows = literalRows($n);
    ['04' => $text, 4 => $number, 5 => $next, 6 => $last] = $rows;
    var_dump(array_keys($rows), $text, $number, $next, $last);
    [$first, [$second, $third]] = [$n, [$number, $text]];
    var_dump($first, $second, $third);
}
$source = [1, 2, 3];
[$source, $second, $third] = $source;
var_dump($source, $second, $third);
$x = 7;
$row = [&$x, $x, ...['name' => 1], 'name' => 2];
[$copy, &$alias] = $row;
$x = 9;
$alias = 10;
var_dump($copy, $row);
set_error_handler(function ($level, $message) { echo "$message\n"; });
[$found, $missing] = [$x];
var_dump($found, $missing);
restore_error_handler();
$row = ['key' => new LiteralProbe('first'), 'key' => literalInput(1), literalInput(2)];
var_dump($row);
$object = new ArrayObject();
$object['key'] = new LiteralProbe('object');
$object['key'] = 3;
$object[] = 4;
var_dump($object->getArrayCopy());
$max = PHP_INT_MAX;
try {
    $row = [$max => $x, new LiteralProbe('occupied')];
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
echo "done\n";
"#;
    ARRAYS_MERGE_RECURSIVE_AND_MAP_REFS, "arrays/merge_recursive_and_map_refs.php", r#"<?php
// array_merge_recursive/array_map copy with ZVAL_COPY/zval_add_ref, so a
// reference the source alone holds is unwrapped (array.c:4134, 5255)
$x = 24;
$arr1 = [42];
$arr2 = [&$x];
unset($x);
var_dump(array_merge_recursive($arr1, $arr2));

$arr = ['k1' => 'v1', 'k2' => 'v2'];
$arr[] = &$arr['k1'];
var_dump(array_map(null, $arr));
var_dump(array_map(null, $arr, $arr)[0]);

// the rows of a multi-array map keep the reference
$m = array_map(null, ['a' => &$arr['k1']]);
var_dump($m);
"#;
    ARRAYS_MIXED_INTEGER_UPDATES, "arrays/mixed_integer_updates.php", r#"<?php
function writeMixed() {
    $x = 1;
    $row = ['before' => true, -1 => 3, 0 => 4, '00' => 5, PHP_INT_MAX => 6,
        PHP_INT_MIN => 7, -3 => &$x, 20 => null];
    foreach ([-1, 0, '-1', '0', '00', PHP_INT_MAX, PHP_INT_MIN, -3, 20] as $i => $key) {
        $row[$key] = $i + 30;
        var_dump($row[$key]);
    }
    var_dump($row, $x);
    $copy = $row;
    $row[-1] = false;
    $row[0] = 5.5;
    $alias =& $row;
    $alias[-1] = null;
    $alias[0] = 9;
    unset($row[-1]);
    $row[-1] = 22;
    var_dump($row, $copy);
    $packed = [10, 20, 30];
    $packed[-2] = 33;
    $packed[-2] = 34;
    $packed[0] = 40;
    $packed[] = 5;
    var_dump($packed);
}
writeMixed();
class TypedCell { public int $n = 8; }
$c = new TypedCell;
$typed = ['mixed' => true, -1 => &$c->n];
try {
    $typed[-1] = null;
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($typed, $c->n);
"#;
    ARRAYS_MULTISORT, "arrays/multisort.php", r#"<?php
$a = [3,1,2]; array_multisort($a); var_dump($a);
$b = ["b","a","c"]; $c = [10,20,30];
array_multisort($b, $c); var_dump($b, $c);
$b2 = ["b","a","c"]; $c2 = [10,20,30];
array_multisort($b2, SORT_DESC, $c2); var_dump($b2, $c2);
$d = ["10", "1", "2"]; array_multisort($d, SORT_STRING); var_dump($d);
$d2 = ["10", "1", "2"]; array_multisort($d2, SORT_NUMERIC); var_dump($d2);
$d3 = ["1","10",2]; array_multisort($d3, SORT_REGULAR); var_dump($d3);
$e = ['x'=>3,'y'=>1,'z'=>2]; array_multisort($e); var_dump($e);
$f = [1, 1, 0]; $g = ['x','y','z'];
array_multisort($f, $g); var_dump($f, $g);
$h = [5=>3, 7=>1, 9=>2]; array_multisort($h); var_dump($h);
$rows = [[2,'b'],[1,'a']]; array_multisort($rows); var_dump($rows);
try { $z = null; array_multisort($z); } catch (Throwable $e2) { echo get_class($e2),": ",$e2->getMessage(),"\n"; }
try { array_multisort(); } catch (Throwable $e2) { echo get_class($e2),": ",$e2->getMessage(),"\n"; }
try { $m=[1,2,3]; $n=[5,6]; array_multisort($m, $n); } catch (Throwable $e2) { echo get_class($e2),": ",$e2->getMessage(),"\n"; }
var_dump([2,"b"] <=> [1,"a"], [1,"a"] <=> [2,"b"], ["a"=>1] <=> ["a"=>2], [1,2] <=> [1,3], [] <=> [1], [1] <=> [1,1]);
var_dump([[1,2],[3]]);
"#;
    ARRAYS_NESTED_APPEND_GUARDS, "arrays/nested_append_guards.php", r#"<?php
function buildGroups($key) {
    $rows = [$key => []];
    $row = ['n' => 0];
    for ($i = 0; $i < 33; ++$i) {
        $row['n'] = $i;
        $rows[$key][] = $row;
        if ($i === 2) $outer = $rows;
        if ($i === 4) $inner = $rows[$key];
    }
    $rows[$key][] = ['temporary' => $i];
    $rows[$key][] = $rows[$key];
    $rows[$key][] = $rows;
    echo json_encode([$outer, $inner, $rows]), "\n";
}
foreach ([0, -1, '2', '02', 'tier'] as $key) buildGroups($key);

$group = [[1, 2, 3]];
$group[0][] = $group;
$group[0][] = $group[0];
$old = $group[0];
$alias =& $group[0];
$alias[] = 'a';
$group[0][] = 'b';
$source = 42;
$ref =& $source;
$group[0][] = $ref;
$source++;
echo json_encode([$old, $alias, $group]), "\n";
unset($alias);
$bucket = [['a', 'b']];
foreach ($bucket as $k => $snapshot) {
    $bucket[$k][] = 'c';
    echo json_encode([$snapshot, $bucket]), "\n";
}
$bucket = [['x' => 1, PHP_INT_MAX => 'last']];
try { $bucket[0][] = 'overflow'; } catch (Error $e) { echo $e->getMessage(), "\n"; }
$bucket = [[1, 2, 3]];
unset($bucket[0][1]);
$written = $bucket[0][] = 'result';
$bucket[0][] = null;
var_dump($written, $bucket);
set_error_handler(function ($level, $message) use (&$bucket) {
    echo $message, "\n";
    $bucket = [['replacement']];
    return true;
});
$bucket[0][] = $undefined;
restore_error_handler();
echo json_encode($bucket), "\n";

class AppendToken {
    function __construct(public int $i) {}
    function __destruct() { echo "drop ", $this->i, "\n"; }
}
function temporaryRow($n) { return [new AppendToken($n)]; }
$bucket = [[]];
for ($i = 0; $i < 10; ++$i) $bucket[0][] = temporaryRow($i);
echo "release\n";
unset($bucket);
"#;
    ARRAYS_NESTED_REFERENCE_APPEND, "arrays/nested_reference_append.php", r#"<?php
function appendAliases($key) {
    $outer = [$key => []];
    $x =& $outer[$key];
    $y =& $x;
    for ($i = 0; $i < 75; ++$i) {
        if ($i === 5) $snapshot = $x;
        if ($i === 7) $saved = $outer;
        if ($i === 12) gc_collect_cycles();
        $outer[$key][] = $i;
        $outer[$key][] = 's' . $i;
        if ($x !== $outer[$key] || $y !== $x) throw new Exception('lost alias');
    }
    echo json_encode([$snapshot, count($saved[$key]), count($x), end($y)]), "\n";
    unset($saved);
    foreach ($x as $i => &$v) {
        if ($i === 1) $outer[$key][] = 'added';
        if ($i > 146) echo $i, '=', $v, "\n";
    }
    unset($v);
    foreach ($x as $i => $v) {
        if (!$i) $outer[$key][] = null;
        if ($i > 149) echo $i, '=', $v, "\n";
    }
    echo count($x), "\n";
    $x = [1, 2, 3];
    $outer[$key][] = $x;
    $outer[$key][] = $outer[$key];
    echo json_encode($y), "\n";
    $x = [PHP_INT_MAX => 1];
    try { $outer[$key][] = 1; } catch (Error $e) { echo $e->getMessage(), "\n"; }
    $x = 'abc';
    try { $outer[$key][] = 1; } catch (Error $e) { echo $e->getMessage(), "\n"; }
}
foreach ([0, '02', 'name', -1] as $key) appendAliases($key);

class TypedList { public array $items = []; }
$obj = new TypedList();
$a = [];
$a[0] =& $obj->items;
$alias =& $a[0];
for ($i = 0; $i < 70; ++$i) $a[0][] = $i;
try { $alias = 'wrong'; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
echo count($obj->items), ' ', end($alias), "\n";
unset($obj->items);
$alias = [];
$a[0][] = 4;
$a[0][] = 5;
set_error_handler(function ($n, $s) use (&$alias) {
    echo $s, "\n";
    $alias = ['new'];
    return true;
});
$a[0][] = $undefined;
restore_error_handler();
echo json_encode($alias), "\n";
function aliasRoots() {
    $rows = [[]];
    $x =& $rows[0];
    for ($round = 0; $round < 3; ++$round) {
        gc_collect_cycles();
        $before = gc_status()['roots'];
        for ($i = 0; $i < 128; ++$i) $rows[0][] = $i;
        echo gc_status()['roots'] - $before, ' ', count($x), "\n";
    }
}
aliasRoots();
"#;
    ARRAYS_OWNED_BUCKET_LIFECYCLE, "arrays/owned_bucket_lifecycle.php", r#"<?php
foreach ([0, 1, 7, 8, 17, 129] as $count) {
    $cell = 'original';
    $values = [];
    for ($i = 0; $i < $count; ++$i) $values[] = $i;
    $alias = $values;
    for ($i = 0; $i < $count; $i += 2) unset($values[$i]);
    $values["named\0key"] = 'mixed';
    $values['reference'] =& $cell;
    $copy = $values;
    array_unshift($values, 'front');
    $removed = array_splice($values, 1, 3, ['replacement', 'tail']);
    $cell = 'changed';
    echo $count, ':', json_encode([$values, $removed, $copy, $alias]), "\n";
    $shuffled = array_values($alias);
    shuffle($shuffled);
    sort($shuffled, SORT_NUMERIC);
    echo json_encode($shuffled), "\n";
    unset($values, $removed, $copy, $alias, $cell, $shuffled);
}
$values = range(0, 63);
$seen = [];
foreach ($values as &$value) {
    $seen[] = $value;
    if ($value === 0) {
        for ($i = 1; $i < 48; ++$i) unset($values[$i]);
        $values['switch'] = 100;
        $values[] = 101;
    }
}
unset($value);
echo json_encode([$seen, $values]), "\n";
$deep = [];
for ($i = 0; $i < 50000; ++$i) $deep = [$deep];
unset($deep);
echo "deep released\n";
"#;
    ARRAYS_OWNED_CALLBACK_SNAPSHOTS, "arrays/owned_callback_snapshots.php", r#"<?php
// compact's snapshot stays alive while a warning handler changes the input.
$present = 'first';
$tail = 'last';
$names = ['present', 'missing_snapshot_name', 'tail'];
set_error_handler(function () use (&$names) { $names = []; echo "compact warning\n"; return true; });
echo json_encode(compact($names)), ':', count($names), "\n";
restore_error_handler();

// Reference extraction keeps the original PHP reference after source release.
$anchor = 3;
$source = ['snapshot_ref' => &$anchor, 'snapshot_value' => ['nested' => 4]];
echo extract($source, EXTR_REFS), "\n";
unset($source);
$snapshot_ref = 8;
echo $anchor, ':', json_encode($snapshot_value), "\n";

// Object pointer walks retain holes and reference-valued properties.
class CallbackSnapshotProperties {
    public int $hole;
    public mixed $first = 'before';
    public mixed $last = 'tail';
}
$object = new CallbackSnapshotProperties;
$object->first =& $anchor;
$warnings = 0;
set_error_handler(function () use (&$warnings) { ++$warnings; return true; });
echo current($object), ':', key($object), ':', next($object), ':', key($object), ':', end($object), "\n";
restore_error_handler();
echo 'pointer warnings:', $warnings, "\n";

// Converted and referenced replacement snapshots keep their values and aliases.
$replacement = ['first' => &$anchor, 'hole' => 0, 'last' => 'replacement'];
unset($replacement['hole']);
$array = ['left', 'remove', 'right'];
echo json_encode(array_splice($array, 1, 1, $replacement)), ':', json_encode($array), "\n";
$anchor = 9;
echo json_encode($array), "\n";
$array = [1,2];
array_splice($array, 1, 0, (object)['a' => 'a', 'b' => 'b']);
echo json_encode($array), "\n";
"#;
    ARRAYS_OWNED_CURSOR_LIFECYCLE, "arrays/owned_cursor_lifecycle.php", r#"<?php
// Splice maps survive COW, extraction, sort and prepend rebuilds.
foreach ([0, 1, 3, 17, 129] as $count) {
    foreach ([false, true] as $shared) {
        $a = $count ? range(0, $count - 1) : [];
        for ($i = 1; $i < $count; $i += 3) {
            unset($a[$i]);
        }
        if ($shared) {
            $old = $a;
        }
        $removed = array_splice($a, 0, 1, [1001, 1002]);
        $copy = $a;
        $copy[0] = 2001;
        array_unshift($copy, 2002);
        echo $count, ':', (int)$shared, ':', count($removed), ':', count($a), ':', count($copy), "\n";
        unset($copy, $old, $removed);
        $steps = 0;
        foreach ($a as $key => &$value) {
            echo $key, '=', $value, ';';
            if ($steps === 0) {
                array_splice($a, 1, 1, [3001]);
            } elseif ($steps === 1) {
                array_unshift($a, 3002);
            } elseif ($steps === 2) {
                rsort($a);
            }
            if (++$steps === 6) {
                break;
            }
        }
        unset($value);
        echo ' size=', count($a), "\n";
        unset($a);
    }
}
// Re-enter a separate splice from payload cleanup after the outer rebuild.
class CursorCleanup {
    public function __destruct() {
        global $cleanup;
        array_splice($cleanup, 0, 1, ['cleanup']);
        echo 'cleanup:', implode(',', $cleanup), "\n";
    }
}
$cleanup = [1, 2, 3];
$a = ['start', new CursorCleanup, 'end'];
array_splice($a, 1, 1);
echo implode(',', $a), "\n";
"#;
    ARRAYS_OWNED_HEADER_LIFECYCLE, "arrays/owned_header_lifecycle.php", r#"<?php
$cell = 7;
$original = ['nested' => [['x' => 1]], 'ref' => &$cell];
$copy = $original;
$copy['nested'][0]['x'] = 9;
$cell = 8;
var_dump($original, $copy);
$self = [];
$self[] =& $self;
$selfCopy = $self;
$selfCopy['copied'] = true;
$self['original'] = true;
var_dump(isset($selfCopy[0]['original']), isset($self[0]['copied']));
unset($selfCopy, $self);
echo 'self gc:', gc_collect_cycles(), "\n";
$object = (object) $original;
$objectCopy = clone $object;
$objectCopy->nested[0]['x'] = 12;
$objectCopy->ref = 11;
var_dump((array) $object, (array) $objectCopy, $cell);
$storage = new ArrayObject($original);
$storageCopy = clone $storage;
$storageCopy['extra'] = 13;
var_dump($storage->getArrayCopy(), $storageCopy->getArrayCopy());
class HeaderCleanup {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo 'drop:', $this->name, "\n";
        $GLOBALS['cleanup'][] = [$this->name, ['retained' => $this->name]];
    }
}
$cleanup = [];
$object = (object) ['first' => new HeaderCleanup('first'), 'nested' => ['value' => new HeaderCleanup('nested')]];
$alias = $object;
unset($object, $alias);
var_dump($cleanup);
$deep = [];
for ($i = 0; $i < 2048; ++$i) $deep = [$deep];
unset($deep);
echo "deep released\n";
"#;
    ARRAYS_OWNED_INDEX_LIFECYCLE, "arrays/owned_index_lifecycle.php", r#"<?php
// Index creation, independent COW ownership, growth, deletion and rebuilding.
foreach ([0, 1, 17, 129, 2048] as $count) {
    $a = [];
    for ($i = 0; $i < $count; ++$i) {
        $a["key\0$i"] = $i;
    }
    $a['anchor'] = 41;
    $ref =& $a['anchor'];
    $copy = $a;
    for ($i = 0; $i < $count + 20; ++$i) {
        $copy["grow$i"] = -$i;
    }
    for ($i = 0; $i < $count; $i += 2) {
        unset($copy["key\0$i"]);
    }
    $ref = 42;
    echo $count, ':', count($a), ':', count($copy), ':', $copy['anchor'], ':', array_sum($copy), "\n";
    $copy[29] = 'number';
    $copy[91] = 'last';
    echo 'shift:', json_encode(array_shift($copy)), ':', count($copy), "\n";
    $removed = array_splice($copy, 1, 3, ['splice']);
    echo 'splice:', count($removed), ':', count($copy), ':', json_encode(array_slice($copy, -3, 3, true)), "\n";
    unset($a, $copy, $ref, $removed);
}
$a = ['first' => 1, 'second' => 2, 'third' => 3, 'fourth' => 4];
foreach ($a as $key => &$value) {
    echo $key, ':', $value, "\n";
    if ($key === 'first') {
        array_shift($a);
        $a['fifth'] = 5;
    }
}
unset($value, $a);
// Mixed nested tables exercise index release before iterative child teardown.
$a = null;
for ($i = 0; $i < 50000; ++$i) {
    $a = ['nested' => $a];
}
unset($a);
echo "nested released\n";
"#;
    ARRAYS_OWNED_NESTED_SNAPSHOTS, "arrays/owned_nested_snapshots.php", r#"<?php
// The outer row descriptors retain holes, aliases and unequal input lengths.
$anchor=7;
$left=['first'=>&$anchor,'hole'=>0,'last'=>'tail'];
unset($left['hole']);
$right=[10,20,30];
$rows=array_map(null,$left,$right);
$anchor=8;
echo json_encode($rows),"\n";
$events=[];
$left=[1,2,3];
$right=[10,20,30,40];
$mapped=array_map(function($a,$b) use(&$left,&$right,&$events) {
    $events[]=[$a,$b];
    $left=[];
    $right=[];
    $inner=[3,1,2];
    sort($inner);
    return [$a,$b,$inner[0]];
},$left,$right);
echo json_encode($mapped),':',count($left),':',count($right),':',count($events),"\n";

// Set-operation rows survive nested sorts and stop cleanly on exceptions.
$comparisons=0;
$compare=function($a,$b) use(&$comparisons) {
    ++$comparisons;
    $inner=[2,1];
    sort($inner);
    return $a<=>$b;
};
echo json_encode(array_uintersect(['a'=>3,'b'=>1,'c'=>2],[2,3,4],$compare)),':',$comparisons,"\n";
$comparisons=0;
try {
    array_udiff([4,3,2,1],[2,4],function($a,$b) use(&$comparisons) {
        if(++$comparisons===2) throw new RuntimeException('set comparison stopped');
        return $a<=>$b;
    });
} catch(RuntimeException $exception) { echo $exception->getMessage(),':',$comparisons,"\n"; }
unset($exception);

// Multisort keeps both column snapshots while string comparisons run userland.
class NestedSnapshotSortValue {
    public function __construct(private string $text) {}
    public function __toString(): string {
        $inner=[2,1];
        sort($inner);
        return $this->text;
    }
}
$column=[new NestedSnapshotSortValue('b'),new NestedSnapshotSortValue('a'),new NestedSnapshotSortValue('b')];
$other=['second','first','third'];
array_multisort($column,SORT_ASC,SORT_STRING,$other,SORT_ASC,SORT_STRING);
echo implode(',',array_map(strval(...),$column)),':',implode(',',$other),"\n";
"#;
    ARRAYS_OWNED_SNAPSHOTS, "arrays/owned_snapshots.php", r#"<?php
foreach ([0,1,5,17,129] as $count) {
    $a = [];
    for ($i = 0; $i < $count; ++$i) $a['key'.$i] = $i;
    for ($i = 1; $i < $count; $i += 3) unset($a['key'.$i]);
    $anchor = 41;
    $a['ref'] =& $anchor;
    $a['nested'] = ['value' => $count];
    $values = array_values($a);
    $iterator = iterator_to_array($a, false);
    $anchor = 42;
    echo $count, ':', count($values), ':', json_encode(array_slice($values,-2)), ':', ($values === $iterator ? 'same' : 'different'), "\n";
    unset($a,$values,$iterator,$anchor);
}
$events = [];
class SnapshotSerializable implements JsonSerializable {
    public function jsonSerialize(): mixed {
        global $events;
        $events[] = 'serialize';
        return ['value'=>7];
    }
}
class SnapshotProperties {
    public int $plain = 3;
    public int $hook {
        get {
            global $events;
            $events[] = 'get';
            return 5;
        }
    }
}
echo json_encode(['object'=>new SnapshotSerializable, 'props'=>new SnapshotProperties]), "\n";
echo implode(',', $events), "\n";
$context = stream_context_create(['http'=>['method'=>'GET','header'=>'X-Test: snapshot'], 'ssl'=>['verify_peer'=>false]]);
echo json_encode(stream_context_get_options($context)), "\n";
function snapshot_arguments(&$first, ...$rest) { $first += 10; return [$first,count($rest)]; }
$args = [1,2,3,4];
unset($args[1]);
echo json_encode(snapshot_arguments(...$args)), ':', $args[0], "\n";
function snapshot_sensitive(#[SensitiveParameter] $value, ...$rest) {
    $trace = debug_backtrace();
    echo get_class($trace[0]['args'][0]), ':', count($trace[0]['args']), "\n";
}
snapshot_sensitive('example', extra:'value');
"#;
    ARRAYS_OWNED_SORT_SNAPSHOTS, "arrays/owned_sort_snapshots.php", r#"<?php
// The independent source snapshot remains intact across nested comparisons.
$values=['third'=>3,'first'=>1,'second'=>2,'duplicate'=>1];
$alias=$values;
$comparisons=0;
uasort($values,function($a,$b) use(&$comparisons) {
    ++$comparisons;
    $inner=['b'=>2,'a'=>1];
    asort($inner);
    return $a<=>$b;
});
echo json_encode($values),':',json_encode($alias),':',$comparisons,"\n";

// A throwing comparison retains the established partial-result behavior.
$values=[7,4,3,2,6,5,1];
$comparisons=0;
try {
    usort($values,function($a,$b) use(&$comparisons) {
        if(++$comparisons===3) throw new RuntimeException('sort comparison stopped');
        return $a<=>$b;
    });
} catch(RuntimeException $exception) { echo $exception->getMessage(),':',$comparisons,':',json_encode($values),"\n"; }
unset($exception);

// Rebuilding the temporary Option slots does not clone child PHP references.
$anchor=11;
$values=['a'=>&$anchor,'b'=>4,'c'=>&$anchor];
asort($values);
$anchor=12;
echo json_encode($values),"\n";
foreach([0,1,3,17,129] as $count) {
    $array=$count?range($count,1):[];
    if($count>3) unset($array[1]);
    sort($array);
    echo $count,':',count($array),':',array_sum($array),"\n";
}
"#;
    ARRAYS_OWNED_SPLICE_SCRATCH, "arrays/owned_splice_scratch.php", r#"<?php
// Independent cursor computations must start from the same original holes.
foreach ([0, 1, 3, 17, 129] as $count) {
    foreach ([false, true] as $mixed) {
        foreach ([false, true] as $used) {
            $a = $count ? range(0, $count - 1) : [];
            for ($i = 1; $i < $count - 1; $i += 3) {
                unset($a[$i]);
            }
            if ($mixed) {
                $a['last'] = 1001;
            }
            echo $count, ':', (int)$mixed, ':', (int)$used, ':';
            if (!$a) {
                if ($used) {
                    $removed = array_splice($a, 0, 0, [2001]);
                    echo 'r', count($removed), ';';
                } else {
                    array_splice($a, 0, 0, [2001]);
                }
            }
            $steps = 0;
            foreach ($a as $key => &$value) {
                echo $key, '=', $value, ';';
                if ($steps === 0) {
                    if ($used) {
                        $removed = array_splice($a, 1, 2, [3001]);
                        echo 'r', count($removed), ';';
                    } else {
                        array_splice($a, 1, 2, [3001]);
                    }
                } elseif ($steps === 2) {
                    array_splice($a, -1, 1);
                }
                if (++$steps === 6) {
                    break;
                }
            }
            unset($value, $removed);
            echo 'size=', count($a), ':', json_encode(array_slice($a, 0, 3, true)), "\n";
            unset($a);
        }
    }
}
"#;
    ARRAYS_PATH_SEGMENT_UNSET, "arrays/path_segment_unset.php", r#"<?php
foreach (['', '.', 'field', 'a.b.', '.a..b', "x\0.\0y"] as $path) {
    foreach ([-2, -1, 0, 1, 2, 9, PHP_INT_MAX] as $limit) {
        $parts = explode('.', $path, $limit);
        $source = $parts;
        foreach ($parts as $key => $part) {
            unset($parts[$key]);
            echo $key, '=', bin2hex($part), ' ';
        }
        $parts[] = 'next';
        echo json_encode([$source, $parts]), "\n";
    }
}
$x = 7;
$source = ['first' => 1, 'hole' => 2, 'alias' => &$x, 'tail' => 3];
unset($source['hole']);
next($source);
$copy = $source;
unset($copy['missing'], $copy['alias']);
$x = 19;
var_dump(key($source), current($source), key($copy), current($copy), $copy);
class DetachedValue {
    public function __destruct() {
        global $items;
        echo "removed ", implode(',', array_keys($items)), "\n";
        $items['inserted'] = 4;
    }
}
$items = ['before' => 1, 'object' => new DetachedValue, 'after' => 2];
unset($items['object']);
var_dump($items);
"#;
    ARRAYS_SCALAR_OVERWRITE, "arrays/scalar_overwrite.php", r#"<?php
function overwrite(&$values, $key, $value) {
    $values[$key] = $value;
}
$values = [10, 20, 30];
next($values);
$copy = $values;
foreach (['0', 1, 2, -1, '01', 'x', 'y'] as $key) {
    overwrite($values, $key, 4);
    overwrite($values, $key, null);
    $values[$key] = true;
    $values[$key] = 2.5;
}
var_dump($copy, $values, key($values));
$ref =& $values[0];
$values['0'] = 7;
var_dump($ref);
unset($values[1]);
$values[1] = 5;
$values[] = 9;
foreach ($values as $key => $value) {
    $values[$key] = $key === 1 ? 6 : 11;
    echo "$key=$value\n";
}
var_dump($values);
$alias =& $values;
$alias['x'] = 3;
$alias['x'] = 8;
var_dump($values['x']);
$local = [0, 1, 2];
for ($i = 0; $i < 5; ++$i) {
    $local[$i % 3] = $i + 2;
    $local[1] = $i;
}
var_dump($local);
class BucketDrop {
    public function __destruct() {
        global $local;
        echo "drop ", $local[1], "\n";
        $local[1] = 12;
    }
}
$local[1] = new BucketDrop;
$local[1] = 9;
var_dump($local);
"#;
    ARRAYS_SHARED_SINGLETON_UNSET, "arrays/shared_singleton_unset.php", r#"<?php
// The by-value snapshot sees the original entry. The separated empty
// array retains the next integer key, even after a previous tail removal.
function removeFirst($a) {
    $before = $a;
    foreach ($a as $k => $v) {
        unset($a[$k]);
        var_dump($k, $v, key($a), current($a));
        $a[] = 'next';
        var_dump(key($a), current($a));
        break;
    }
    var_dump($before, $a);
}
foreach ([null, false, 42, 0.5, str_repeat('x', 3)] as $v) {
    $a = [$v, 'old'];
    unset($a[1]);
    next($a);
    removeFirst($a);
}
removeFirst(explode('.', 'amount'));
removeFirst([5 => 'other']);
removeFirst(['s' => 'hash']);
$value = 'initial';
$a = [&$value];
removeFirst($a);
$value = 'changed';
var_dump($a);

// Only the converted integer key 0 can remove the packed bucket.
foreach ([0, '0', false, '00', 1] as $key) {
    $copy = $source = [7];
    unset($copy[$key]);
    $copy[] = 9;
    var_dump($source, $copy);
}
"#;
    ARRAYS_SPARSE_LITERAL_CACHE, "arrays/sparse_literal_cache.php", r#"<?php
function sparseLiteral() {
    return [1 => 'a', 3 => 'b', 6 => 'c', 7 => 'd'];
}
function inspectSparse($a = [0 => 11, 2 => 14, 5 => 17]) {
    $copy = $a;
    var_dump(count($a), array_is_list($a), array_keys($a), key($a), current($a));
    var_dump(next($a), key($a), end($a), key($a), reset($a), key($a));
    foreach ($a as $k => $v) echo "$k=$v ";
    echo "\n";
    $a[] = 'next';
    $a[1] = 'edit';
    unset($a[3]);
    $a[3] = 'back';
    var_dump($a, $copy, [...$copy], $copy + [1 => '*']);
}
class SparseDefaults {
    const VALUES = [1 => '*'];
    public array $items = [2 => [1 => 'a'], 4 => [0 => 'b', 2 => 'c']];
}
for ($i = 0; $i < 2; ++$i) {
    inspectSparse();
    inspectSparse(sparseLiteral());
    $obj = new SparseDefaults();
    $obj->items[2][] = $i;
    var_dump($obj->items, (new SparseDefaults())->items, ['file'] + SparseDefaults::VALUES);
    $a = sparseLiteral();
    $alias = $a;
    foreach ($a as &$v) $v .= '!';
    unset($v);
    var_dump($a, $alias, sparseLiteral());
}
"#;
    ARRAYS_STRING_KEY_HASH, "arrays/string_key_hash.php", r#"<?php
function inspect_key($table, $key) {
    var_dump($table[$key] ?? null, isset($table[$key]), array_key_exists($key, $table));
}

$table = [str_repeat('q', 48) => 1, 'Z' . str_repeat('q', 47) => 2];
$key = str_repeat('q', 48);
inspect_key($table, $key);
$key[0] = 'Z';
inspect_key($table, $key);
$shared = $key;
$key[0] = 'q';
inspect_key($table, $key);
inspect_key($table, $shared);
$key .= "\0";
$table[$key] = null;
inspect_key($table, $key);
inspect_key($table, substr($key, 0, -1));

$prefix = str_repeat("x\0", 16);
for ($i = 0; $i < 128; ++$i) {
    $table[$prefix . $i] = $i;
}
unset($table[$prefix . 0], $table[$prefix . 127]);
inspect_key($table, $prefix . 0);
inspect_key($table, $prefix . 126);
inspect_key($table, $prefix . 127);
inspect_key([1 => null], '1');
inspect_key([1 => null], '01');
"#;
    ARRAYS_TEMPORARY_KEY_OPERANDS, "arrays/temporary_key_operands.php", r#"<?php
// A key expression and a property fetch can both produce temporaries.
class KeyTable {
    public array $data = [1 => null, '01' => false, '' => 42, 'x' => 0];
}
class KeyOwner {
    public function __destruct() { echo "released\n"; }
}
function freshRow() {
    return ['x' => new KeyOwner()];
}
function keyOf($value) {
    echo "key\n";
    return $value;
}
function &keyReference(&$key) { return $key; }
$table = new KeyTable;
foreach (['1', '01', '', 'missing', true, false, -1] as $key) {
    $hit = array_key_exists($saved = (string) $key, $table->data);
    var_dump($saved, $hit, array_key_exists(keyOf($key), $table->data));
}
$key = 'x';
var_dump(array_key_exists(keyReference($key), $table->data), $key);
var_dump(array_key_exists(keyOf('x'), freshRow()));
echo "after lookup\n";
try {
    array_key_exists(keyOf([]), freshRow());
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
set_error_handler(function ($level, $text) use ($table) {
    echo $level, ' ', $text, "\n";
    $table->data = ['other' => 1];
    var_dump(array_key_exists((string) 'other', $table->data));
    return true;
});
try {
    var_dump(array_key_exists(keyOf(null), $table->data));
    var_dump(array_key_exists(keyOf('other'), $table->data));
    var_dump(array_key_exists(keyOf(1.25), $table->data));
} finally {
    restore_error_handler();
}
"#;
    ARRAYS_TEMPORARY_WRITE_GUARDS, "arrays/temporary_write_guards.php", r#"<?php
function byValueArray($input) { return $input; }
function &byRefArray(&$input) { return $input; }
class TemporaryItem {
    public function __construct(private string $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}
function freshArray() { return [new TemporaryItem('first'), new TemporaryItem('second')]; }
function writeAt($input, $index, $value) { byValueArray($input)[$index] = $value; }
$copy = [1, 2];
for ($i = 0; $i < 3; ++$i) {
    writeAt($copy, $i, 7);
    byValueArray($copy)[0] = $i;
}
var_dump($copy);
byRefArray($copy)[0] = 8;
var_dump($copy);
$external = 5;
$copy[1] =& $external;
writeAt($copy, 1, 17);
var_dump($external);
class TypedArrayItem { public string $label = 'start'; }
$item = new TypedArrayItem;
$copy[0] =& $item->label;
writeAt($copy, 0, 27);
var_dump($item->label);
freshArray()[0] = 3;
echo "done\n";
"#;
    CLOSURES_BIND, "closures/bind.php", r#"<?php
class C { private string $s = "secret"; public function getS(): string { return $this->s; } }
$c = new C();
$cl = Closure::bind(function () { return $this->s; }, $c, C::class);
echo $cl(), "\n";
$cl2 = Closure::bind(fn() => $this->getS(), $c, "C");
echo $cl2(), "\n";
echo is_callable($cl) ? "callable" : "no", "\n";
"#;
    CLOSURES_FCC_CONSTEXPR, "closures/fcc_constexpr.php", r#"<?php
// First-class callables in constant expressions: the static-method form
// evaluates like `ast_evaluate`'s AST_STATIC_CALL, with the
// declaring scope deciding visibility.
namespace FCC;

trait T {
    public static function tm(string $v) {
        return "T::tm($v)";
    }
}

class P {
    protected static function prot(string $v) {
        return "P::prot($v)";
    }
}

class C extends P {
    private static function priv(string $v) {
        return "C::priv($v)";
    }

    public static function pub(string $v) {
        return "C::pub($v)";
    }

    public const OK = self::priv(...);
    public const ALSO = self::pub(...);
    public const PROT = self::prot(...);
    public static \Closure $defaulted = self::priv(...);
}

class Other {
    private static function hidden(string $v) {}
}

var_dump((C::OK)('a'));
var_dump((C::ALSO)('b'));
var_dump((C::PROT)('c'));
var_dump((C::$defaulted)('d'));

var_dump(T::tm(...));

// An unused parameter default resolves its name once per AST node, so a
// global fallback stays global when the namespace later gains its own
// `strrev()` (ast_fcc.fptr).
function useDefault(\Closure $c = strrev(...)) {
    return $c('abc');
}
var_dump(useDefault());
// A conditional declaration is not bound early, so the second call sees it —
// but the cached fptr keeps the global function the first call resolved.
if (true) {
    function strrev(string $v) {
        return "namespace strrev($v)";
    }
}
var_dump(useDefault());
var_dump(strrev('abc'));

// An unrelated private method stays invisible.
try {
    eval('namespace FCC; const BAD = Other::hidden(...);');
} catch (\Error $e) {
    echo $e->getMessage(), "\n";
}
"#;
    CONTROL_FLOW_ARITHMETIC_BACKEDGE, "control_flow/arithmetic_backedge.php", r#"<?php
function sumItems($items) {
    $sum = 0;
    foreach ($items as $value) $sum = $sum + $value;
    return [$sum, $value ?? null];
}
function countKeys($items) {
    $total = 0;
    foreach ($items as $key => $value) $total += $key;
    return [$total, $key ?? null, $value ?? null];
}
function counter($i, $end) {
    while ($i < $end) $i += 3;
    return $i;
}
$values = range(1, 150000);
unset($values[5], $values[9999]);
var_dump(sumItems($values), countKeys($values), counter(2, 400001));
var_dump(sumItems([]), sumItems([PHP_INT_MAX, 1]), sumItems([1, 2.5, '3']));
$ref = 3;
var_dump(sumItems([1, &$ref, 2]), $ref);
foreach ([2, 6] as $value) {
    if ($value === 2) $total = $value * 3;
    else $total += 2;
    var_dump($total);
}
"#;
    CONTROL_FLOW_BOOLEAN_CONSUMERS, "control_flow/boolean_consumers.php", r#"<?php
function chooseArm($a, $b, $c) {
    $calls = [];
    $probe = function ($v) use (&$calls) {
        $calls[] = $v;
        return $v;
    };
    if ($a && $probe($b)) $calls[] = 'and';
    if ($a || $probe($b)) $calls[] = 'or';
    if (!$probe($a)) $calls[] = 'not';
    if (($a && !$probe($b)) || $probe($c)) $calls[] = 'mixed';
    $x = $a && ($b || $c);
    $y = !(($a || $b) && $c);
    echo serialize([$calls, $x, $y]), "\n";
}
foreach ([null, false, true, 0, 3, '', '0', '00', [], [1]] as $value) {
    chooseArm($value, '0', 1);
    chooseArm(false, $value, '');
    chooseArm(true, $value, 'yes');
}
$i = 0;
do {
    ++$i;
} while (!($i >= 5000) && ($i & 1 || $i < 4999));
echo $i, "\n";
"#;
    CONTROL_FLOW_COUNTER_CONDITIONS, "control_flow/counter_conditions.php", r#"<?php
function downTo($start, $end) {
    $sum = 0;
    for ($i = $start; $i >= $end; --$i) {
        $sum += $i;
        if ($i === 6) $end = 3;
    }
    return [$i, $sum, $end];
}
var_dump(downTo(12, 0), downTo(5, '2'), downTo(5, 2.5));
var_dump(downTo(PHP_INT_MIN + 2, PHP_INT_MIN + 1));
function countBack($n) {
    $bound = -1;
    $trace = [];
    do {
        if ($n === 6) $bound = '1';
        if ($n === 5) $bound = 2;
        $trace[] = $n;
        $n--;
    } while ($n > $bound);
    return [$trace, $n];
}
var_dump(countBack(8));
$end = 0;
$alias =& $end;
for ($i = 40; $i > $end; $i--) {
    if ($i === 31) $alias = 27;
}
var_dump($i, $end);
unset($alias, $end);
$i = 12;
$alias =& $i;
for (; $i >= 0; $i--) {
    if ($i === 7) $alias = 3;
}
var_dump($i, $alias);
unset($i, $alias);
$visits = 0;
for ($i = 90000; $i > 0; --$i) {
    if ($i % 3 === 0) continue;
    ++$visits;
}
var_dump($visits, $i);
$i = PHP_INT_MIN;
do { --$i; } while ($i > 0);
var_dump(is_float($i));
$i = 7;
do { ++$i; } while ($i < $i);
var_dump($i);
$i = 9;
do { --$i; } while ($i > $i);
var_dump($i);
$limit = 2;
eval('for ($i = 5; $i >= $limit; --$i) echo $i, " ";');
var_dump($i, $limit);
"#;
    CONTROL_FLOW_FOREACH_INTEGER_REDUCTION, "control_flow/foreach_integer_reduction.php", r#"<?php
function accumulate($items, $total = 0) {
    $value = -1;
    try {
        foreach ($items as $value) $total += $value;
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
    return [$total, $value];
}

function subtractEach($items, $total) {
    foreach ($items as $value) $total = $total - $value;
    return [$total, $value];
}

function multiplyEach($items) {
    $product = 1;
    foreach ($items as $value) $product *= $value;
    return [$product, $value];
}

// Cross several timer polls, with holes on both sides of a poll boundary.
$items = range(1, 4099);
unset($items[0], $items[1022], $items[1024], $items[4097]);
var_dump(accumulate([]), accumulate($items), subtractEach($items, 13));
$items['tail'] = -7;
unset($items[2050]);
var_dump(accumulate($items), subtractEach($items, 13));

// A later cancellation cannot undo promotion at an overflowing prefix.
var_dump(accumulate([2, 3, -5], PHP_INT_MAX - 4));
var_dump(subtractEach([1, 2, -3], PHP_INT_MIN + 1));
var_dump(multiplyEach([2, -3, 5]), multiplyEach([2, PHP_INT_MAX, 0]));

// Consume a non-integer exactly once and expose the failing item in catch.
$x = 7;
var_dump(accumulate([1, 2, &$x, 4, '5', 6, 7]), $x);
var_dump(accumulate([1, 2, 0.5, 3]), accumulate([1, 2, [], 4]));
set_error_handler(function ($code, $message) {
    echo $message, "\n";
    var_dump(accumulate([10, 20, 30]));
});
var_dump(accumulate(['a' => 3, 'b' => 4, 'c' => '5x', 'd' => 6]));
restore_error_handler();

// Both destinations may be observable through aliases.
$sum = 0;
$copy =& $sum;
foreach ([3, 4, 5] as $v) $sum += $v;
var_dump($copy, $v);
$alias =& $v;
foreach ([6, 7, 8] as $v) $copy = $copy + $v;
var_dump($alias, $sum);
foreach ([1, 2, 3] as $same) $same += $same;
var_dump($same);

$base = 4;
foreach ([2, 3, 4] as $item) $other = $base + $item;
var_dump($base, $other, $item);
foreach ([10, 20, 30] as $item) {
    $base += $item;
    if ($base > 20) break;
}
var_dump($base, $item);
"#;
    CONTROL_FLOW_FOREACH_RECYCLED_SNAPSHOT, "control_flow/foreach_recycled_snapshot.php", r#"<?php
class LoopToken {
    function __construct(public string $name) {}
    function __destruct() { echo "release $this->name\n"; }
}
function visitItems($input, $mode) {
    foreach ($input->items as $key => $item) {
        echo "$key=$item->name\n";
        $input->items = [];
        if ($mode === 'break') break;
        if ($mode === 'throw') throw new Exception('stop');
        if ($mode === 'return') return $item;
        foreach (['A', 'B'] as $letter) echo "$letter\n";
    }
    return null;
}
function visitTemporary($empty) {
    foreach ($empty ? [] : [new LoopToken('first'), new LoopToken('second')] as $token) {
        echo "visit $token->name\n";
        break;
    }
    echo "after loop\n";
}
foreach (['full', 'break', 'throw', 'return', 'full'] as $mode) {
    $input = (object)['items' => [3 => new LoopToken('x'), 'key' => new LoopToken('y')]];
    try {
        $seen = visitItems($input, $mode);
        var_dump($seen?->name, $input->items);
        unset($seen);
    } catch (Exception $e) { echo $e->getMessage(), "\n"; }
    visitTemporary(false);
    visitTemporary(true);
}
"#;
    CONTROL_FLOW_FOREACH_SNAPSHOT_STORAGE, "control_flow/foreach_snapshot_storage.php", r#"<?php
class SnapshotValue {
    function __construct(public string $label) {}
    function __destruct() { echo "drop $this->label\n"; }
}

function walkRows($rows) {
    for ($round = 0; $round < 3; ++$round) {
        foreach ($rows as $key => $row) {
            foreach ($row as $index => $value) {
                echo "$round/$key/$index=", $value instanceof SnapshotValue ? $value->label : $value, "\n";
                if ($round === 0) {
                    unset($rows[$key][$index]);
                    $rows[$key][] = $index;
                }
                if ($round === 1) break;
            }
        }
    }
}
$rows = ['first' => [1, 2, 3], 'empty' => [], 8 => ['x' => new SnapshotValue('x'), 'y' => 4]];
unset($rows['first'][1]);
walkRows($rows);
unset($rows);

$rows = [[1], [2], [3]];
foreach ($rows as $key => $key) echo "$key ";
echo "\n";
$key =& $alias;
foreach ($rows as $key => $row) echo "$alias=$row[0] ";
echo "\n";
unset($key);
$row =& $alias;
foreach ($rows as $key => $row) echo "$key=$alias[0] ";
echo "\n";
unset($row);
foreach ($rows as &$row) $row[] = 5;
unset($row);
foreach ($rows as $row) $row[0] = -1;
var_dump($rows);
foreach ([1, 2, 3] as $round) {
    $rows = [new SnapshotValue("a$round"), new SnapshotValue("b$round")];
    try {
        foreach ($rows as $key => $row) {
            unset($rows);
            if ($round === 1) break;
            if ($round === 2) throw new Exception('stop');
        }
    } catch (Exception $e) { echo $e->getMessage(), "\n"; }
    echo "round $round\n";
    unset($row);
}
"#;
    CONTROL_FLOW_INCREMENT_BRANCH, "control_flow/increment_branch.php", r#"<?php
function stepTo($limit, $start) {
    $sum = 0;
    for ($i = $start; $i <= $limit; ++$i) {
        $sum += $i & 255;
        if ($i === 3) $limit = 5;
    }
    return [$sum, $i, $limit];
}
var_dump(stepTo(8, 0), stepTo("7", 5), stepTo(8.5, 7));
var_dump(stepTo(100001, 7), stepTo(9007199254740994, 9007199254740992));
$limit = 47;
$alias =& $limit;
for ($i = 0; $i < $limit; $i++) {
    if ($i === 9) $alias = 13;
}
var_dump($i);
$i = 0;
$alias =& $i;
do { ++$i; } while ($i < 42);
var_dump($alias);
unset($alias, $i);
$i = 7;
$i++;
if ($i < $i) echo "unexpected\n";
if ($i <= $i) echo $i, "\n";
$i--;
if ($i < 8) echo $i, "\n";
for ($i = 3; $i > -5; --$i) {}
var_dump($i);
$i = PHP_INT_MAX;
$i++;
if ($i < 0) echo "wrapped\n";
var_dump(is_float($i));
$i = PHP_INT_MIN;
--$i;
if ($i <= 0) var_dump(is_float($i));
"#;
    CONTROL_FLOW_PREDICATE_CONSUMERS, "control_flow/predicate_consumers.php", r#"<?php
function predicateProbe($v) {
    echo "rhs ";
    return $v;
}
function testPredicates($a, $b) {
    $x = $a === null || ($b !== false && is_string($a));
    $y = !is_int($a) && ($a === $b || predicateProbe($b) !== null);
    $z = is_array($a) || ($b === false && !is_bool($a));
    if (($a !== $b && is_string($b)) || ($a === null && is_null($b))) echo "hit ";
    echo json_encode([$x, $y, $z]), "\n";
}
foreach ([null, false, 0, '0', 'foo', [1], new stdClass] as $v) {
    testPredicates($v, $v);
    testPredicates($v, false);
    testPredicates($v, 'foo');
}
testPredicates([1], array_fill(0, 1, 1));

function &predicateRef(&$v) { return $v; }
$v = 'before';
$alias =& $v;
$alias = is_string(predicateRef($v)) && $v === 'before';
var_dump($v, !is_string($alias));
$file = fopen('php://memory', 'r');
var_dump(is_resource($file) && $v === true);
fclose($file);
var_dump(!is_resource($file) || predicateProbe(false));

class PredicateLifetime {
    public function __destruct() { echo "drop "; }
}
var_dump(is_object(new PredicateLifetime) && predicateProbe(true));
var_dump((new PredicateLifetime) !== null && predicateProbe(true));
set_error_handler(static function ($level, $message) {
    throw new Exception($message);
});
foreach ([null, 1] as $v) {
    try {
        var_dump($v === null || is_int($missing));
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    } finally {
        echo "finally\n";
    }
}
restore_error_handler();

$i = 0;
do {
    ++$i;
} while ($i !== 5000);
do {
    if (--$i === 0) $i = null;
} while (is_int($i));
var_dump($i);

function assignPredicates($v) {
    $same = $v === '0';
    $v = is_string($v);
    $shared = 0;
    $ref =& $shared;
    $ref = $v !== false;
    $owner = new PredicateLifetime;
    $owner = is_bool($v);
    $used = ($copy = $v === true);
    var_dump($same, $v, $shared, $owner, $used, $copy);
}
assignPredicates('0');
assignPredicates(0);
"#;
    CONTROL_FLOW_SHORT_CIRCUIT_VALUES, "control_flow/short_circuit_values.php", r#"<?php
function trackTruth($value, &$calls) {
    $calls++;
    return $value;
}
function combineTruth($left, $right) {
    $calls = 0;
    $a = $left && trackTruth($right, $calls);
    $b = $left || trackTruth($right, $calls);
    $c = !trackTruth($left, $calls) && ($right || trackTruth('0', $calls));
    $d = (trackTruth($left, $calls) && $right) || !$left;
    $e = isset($left, $right, $calls);
    if (($left || $right) && !$c) ++$calls;
    echo json_encode([$a, $b, $c, $d, $e, $calls]), "\n";
}
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach ([null, false, true, 0, -1, -0.0, 0.25, '', '0', '00', [], [0], new stdClass, fdiv(0, 0)] as $value) {
    combineTruth($value, false);
    combineTruth(0, $value);
    combineTruth(1, $value);
}
$truth = '0';
$ref =& $truth;
var_dump($ref && $missing, $ref || $missing);
$truth = true;
var_dump($ref && $missing, $ref || $missing);
restore_error_handler();

class TruthLifetime {
    public function __destruct() { echo "drop\n"; }
}
function effect() {
    echo "effect\n";
    return 'ok';
}
var_dump((new TruthLifetime) && effect());
var_dump(effect() && [new TruthLifetime]);
var_dump([new TruthLifetime] || effect());
$count = 0;
do {
    ++$count;
} while (($count < 3000 && $count !== 12) || $count === 12);
var_dump($count);

function bitConditions($bits) {
    $calls = 0;
    $and = ($bits & 1) && trackTruth($bits & 2, $calls);
    $or = ($bits ^ 3) || trackTruth($bits | 4, $calls);
    $negated = !($bits & 4);
    if ($bits & 2) ++$calls;
    if (!(($bits & 1) && ($bits & 2)) || ($bits & 4)) ++$calls;
    echo json_encode([$bits, $and, $or, $negated, $calls]), "\n";
}
foreach ([-1, 0, 1, 2, 3, 4, 7, PHP_INT_MIN, PHP_INT_MAX] as $bits) bitConditions($bits);
$bits = 7;
do {
    echo $bits, "\n";
    --$bits;
} while ($bits & 3);
"#;
    DESTRUCTOR_BINARY_OPERAND_ORDER, "destructor/binary_operand_order.php", r#"<?php
class OperandWitness {
    public function __construct(public string $id) {}
    public function __toString(): string {
        if ($this->id === 'X') throw new Exception('conversion');
        return $this->id;
    }
    public function __destruct() {
        $GLOBALS['events'][] = $this->id;
    }
}
function witness($id) { return new OperandWitness($id); }
function binaryOrder($left, $right) {
    $a = witness('a') . (witness('b') . witness('c'));
    $b = witness('d') === witness('e');
    $c = witness('f') == witness('g');
    $d = witness('h') <=> witness('i');
    $e = witness('j') < witness('k');
    $f = witness($left) . witness($right);
    return [$a, $b, $c, $d, $e, $f];
}
for ($i = 0; $i < 100; ++$i) {
    $events = [];
    $out = binaryOrder('l', 'm');
}
var_dump($out, implode('', $events));
foreach ([['X', 'r'], ['l', 'X']] as [$left, $right]) {
    $events = [];
    try { binaryOrder($left, $right); }
    catch (Exception $e) { echo $e->getMessage(), ' ', implode('', $events), "\n"; }
}
$events = [];
try { $sum = witness('p') + witness('q'); }
catch (TypeError $e) { echo implode('', $events), "\n"; }
"#;
    DESTRUCTOR_CONSTRUCTOR_RETURN, "destructor/constructor_return.php", r#"<?php
class ReturnToken {
    public function __construct(public string $label) {}
    public function __destruct() {
        echo "release ", $this->label, "\n";
        if ($this->label === 'throw' || $this->label === 'catch') {
            foreach (debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS) as $entry) {
                echo $entry['function'], " ", $entry['line'], "\n";
            }
            throw new Exception("result failed");
        }
    }
}
class ReturnOwner {
    public function __construct($label) {
        $local = new ReturnToken("local");
        if ($label === 'bare') return;
        if ($label === 'null') return null;
        if ($label === 'catch') {
            try {
                return new ReturnToken($label);
            } catch (Exception $e) {
                echo "unexpected inner catch\n";
            }
        }
        if ($label === 'alias') {
            $token = new ReturnToken($label);
            $reference =& $token;
            return $reference;
        }
        return new ReturnToken($label);
    }
    public function __destruct() { echo "release receiver\n"; }
}
function constructAndDrop($label) {
    try {
        $object = new ReturnOwner($label);
        echo "constructed\n";
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
foreach (['object', 'throw', 'catch', 'alias', 'bare', 'null'] as $label) constructAndDrop($label);
"#;
    DESTRUCTOR_FRAME_RETIREMENT_REENTRY, "destructor/frame_retirement_reentry.php", r#"<?php
function traceDepth(): string {
    return implode('>', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function'));
}
class TraceDrop {
    public function __construct(private string $message) {}
    public function __destruct() {
        echo $this->message, ' ', traceDepth(), "\n";
    }
}
function usedReturn() {
    $local = new TraceDrop('local');
    return new TraceDrop('used');
}
function unusedReturn() {
    $local = new TraceDrop('local-unused');
    return new TraceDrop('unused');
}
function forwardingCall() {
    $result = usedReturn();
    unset($result);
    unusedReturn();
}
forwardingCall();

// A local destructor can throw after RETURN has filled the caller's
// temporary. The result must die in that caller before unwinding further.
class ThrowOnRelease {
    public function __destruct() { throw new Exception('local failed'); }
}
function interruptedReturn(): TraceDrop {
    $local = new ThrowOnRelease;
    return new TraceDrop('abandoned');
}
function relayInterrupted(): TraceDrop {
    $witness = new TraceDrop('relay');
    return interruptedReturn();
}
function catchInterrupted() {
    for ($i = 0; $i < 2; ++$i) {
        try {
            $value = relayInterrupted();
        } catch (Throwable $error) {
            echo $error->getMessage(), ' ', (int) isset($value), "\n";
        }
    }
    try {
        try {
            $value = interruptedReturn();
        } finally {
            echo "finally\n";
        }
    } catch (Throwable $error) {
        echo $error->getMessage(), "\n";
    }
}
catchInterrupted();

class ThrowOnResult {
    public function __destruct() { throw new Exception('result failed'); }
}
function interruptedTwice() {
    $local = new ThrowOnRelease;
    return new ThrowOnResult;
}
try {
    $value = interruptedTwice();
} catch (Throwable $error) {
    echo $error->getMessage(), ' ', $error->getPrevious()?->getMessage(), "\n";
}

// The interrupted result and a strict comparison release only the
// temporary handle. Neither should add the cycle back to the root buffer.
class CollectOnRelease {
    public function __destruct() {
        gc_collect_cycles();
        throw new Exception('collected');
    }
}
function interruptedCycle(&$weak) {
    $local = new CollectOnRelease;
    $value = new stdClass;
    $value->self = $value;
    $weak = WeakReference::create($value);
    return $value;
}
try {
    $value = interruptedCycle($weak);
} catch (Throwable $error) {
    var_dump($weak->get() !== null);
    gc_collect_cycles();
    var_dump(null === $weak->get());
    $remaining = $weak->get();
    unset($remaining->self);
}
"#;
    DESTRUCTOR_FRAME_SLOT_OWNERS, "destructor/frame_slot_owners.php", r#"<?php
class SlotOwner {
    function __construct(public string $name) {}
    function __destruct() { echo "release $this->name\n"; }
}
function releaseSlots($shared, &$counter, $throw) {
    $prefix = 12;
    $first = new SlotOwner("first-$counter");
    $items = [$first, new SlotOwner("array-$counter")];
    $alias =& $counter;
    $copy = $shared;
    $last = new SlotOwner("last-$counter");
    ++$alias;
    if ($throw) throw new Exception('unwind');
    return $items[1];
}
$counter = 0;
$shared = new SlotOwner('caller');
foreach ([false, true, false] as $throw) {
    try {
        $saved = releaseSlots($shared, $counter, $throw);
        echo "saved $saved->name\n";
        unset($saved);
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
    echo "counter $counter\n";
}
unset($shared);

// Cross the VM stack limit and leave an undefined suffix on early return.
$locals = '';
for ($i = 0; $i < 520; ++$i) {
    $locals .= '$copy' . $i . ' = $owner;';
}
$wide = eval('return static function ($early) {
    $owner = new SlotOwner("wide");
    $items = [$owner, new SlotOwner("member")];
    if ($early) return;
    ' . $locals . '
    $last = new SlotOwner("tail");
};');
$wide(true);
$wide(false);
"#;
    DESTRUCTOR_FRAMELESS_CALL_EVENTS, "destructor/frameless_call_events.php", r#"<?php
class OwnedChild {
    public function __construct(private int $id) {}
    public function __destruct() {
        echo "drop $this->id\n";
        if ($this->id === 2) throw new Exception("child");
    }
}
class TemporaryReader {
    public function __construct(public int $id, private OwnedChild $child) {}
    public function read(): int { return $this->id; }
    public function enabled(): bool { return $this->id !== 0; }
}
function observeResult($prefix, $result) {
    echo "$prefix $result\n";
}
function testReader() {
    for ($i = 0; $i < 5; ++$i) {
        try {
            observeResult('value', (new TemporaryReader($i, new OwnedChild($i)))->read());
        } catch (Exception $e) {
            echo "caught ", $e->getMessage(), "\n";
        }
        if ((new TemporaryReader($i, new OwnedChild($i + 5)))->enabled()) echo "active\n";
        (new TemporaryReader($i, new OwnedChild($i + 10)))->read();
    }
}
testReader();
"#;
    DESTRUCTOR_SHARED_SLOT_RELEASE, "destructor/shared_slot_release.php", r#"<?php
class SharedElement {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo "drop $this->name\n";
        $inner = [$this->name];
        $copy = $inner;
        unset($copy);
        var_dump($inner[0]);
    }
}

function shareAndRelease() {
    $original = [new SharedElement('array')];
    $weak = WeakReference::create($original[0]);
    $alias = $original;
    $another = $alias;
    unset($alias, $original);
    var_dump($weak->get() === $another[0]);
    unset($another);
    var_dump($weak->get());

    $object = new SharedElement('object');
    $weak = WeakReference::create($object);
    for ($i = 0; $i < 4; ++$i) {
        $copy = $object;
        unset($copy);
    }
    var_dump($weak->get() === $object);
    unset($object);
    var_dump($weak->get());

    $source = [new SharedElement('reference')];
    $ref =& $source;
    $copy = $ref;
    unset($ref, $copy);
    echo "last reference\n";
    unset($source);
    echo "done\n";
}

function suspendedRelease() {
    $values = [new SharedElement('suspended')];
    $shared = $values;
    unset($values);
    yield $shared[0]->name;
    unset($shared);
}
shareAndRelease();
$gen = suspendedRelease();
var_dump($gen->current());
unset($gen);
echo "closed\n";
"#;
    EXCEPTIONS_OWNED_TRACE_PREFIX, "exceptions/owned_trace_prefix.php", r#"<?php
// Both trace APIs truncate the same live-frame prefix, including sensitive args.
function snapshot_trace_leaf(#[SensitiveParameter] $secret, $limit) {
    $trace = debug_backtrace(0, $limit);
    echo $limit, ':', implode(',', array_column($trace, 'function')), ':', get_class($trace[0]['args'][0]), "\n";
    ob_start();
    debug_print_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, $limit);
    $text = ob_get_clean();
    echo 'printed:', substr_count($text, "\n"), "\n";
}
function snapshot_trace_middle($limit) { snapshot_trace_leaf('secret', $limit); }
function snapshot_trace_outer($limit) { snapshot_trace_middle($limit); }
foreach ([0,1,2,3,9] as $limit) snapshot_trace_outer($limit);
"#;
    FUNCTIONS_ADJACENT_CALL_SENDS, "functions/adjacent_call_sends.php", r#"<?php
function pair($first, $second) {
    return [$first, $second];
}

function callPair($first, $fail) {
    if (!$fail) {
        $second = 'defined';
    }
    set_error_handler(function ($severity, $message) {
        echo $message, "\n";
        echo implode(' ', pair('nested', 'handler')), "\n";
        return true;
    });
    try {
        return pair($first, $second);
    } finally {
        restore_error_handler();
    }
}

class AdjacentSendReceiver {
    public function update($first, &$second) {
        $second .= ' updated';
        return [$first, $second];
    }
}

function callMethod($receiver, $first, $second) {
    return [$receiver->update($first, $second), $second];
}

$receiver = new AdjacentSendReceiver;
var_dump(callPair('first', false), callPair('first', true), callPair('first', false));
var_dump(callMethod($receiver, 'first', 'second'), callMethod($receiver, 'again', 'last'));

class PropertySendReceiver {
    public $value = 10;
    public $tail = 20;

    public function deliver($callback, $id) {
        return $callback($id + 1, $id, $this->value, $this->tail, $id);
    }

    public function __get($name) {
        echo "read $name\n";
        throw new LogicException('missing argument');
    }
}

$sender = new PropertySendReceiver();
$read = static fn($a, $b, $c, $d, $e) => [$a, $b, $c, $d, $e];
$change = static function ($a, $b, &$c, $d, $e) {
    $c += $a - $b;
    return func_get_args();
};
for ($i = 0; $i < 160; ++$i) {
    $last = $sender->deliver($read, $i);
}
var_dump($last, $sender->deliver($change, 160), $sender->value);
unset($sender->tail);
try {
    $sender->deliver($read, 161);
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
$sender->tail = 21;
var_dump($sender->deliver($read, 162));
"#;
    FUNCTIONS_ARGUMENT_STORAGE, "functions/argument_storage.php", r#"<?php
// Frame storage must retain parameter order, named gaps, references, extra
// arguments and captured variables when the call's argument buffer is moved.
function describe($first, $second = 'default', $third = null) {
    var_dump(func_num_args(), func_get_args(), [$first, $second, $third]);
}
describe(1);
describe(third: 3, first: 1);
describe(1, 2, 3, 4, 5);
function change(int &$value, int $by = 2): int {
    $value += $by;
    return $value;
}
$value = 10;
var_dump(change($value), $value);
function extras(...$values) { var_dump($values); }
extras(1, 2, named: 3);
$captured = 7;
$closure = function ($value = 2) use (&$captured) {
    $captured += $value;
    return [$value, $captured, func_get_args()];
};
var_dump($closure(), $closure(3));
function suspended($value, $other = 9) {
    yield $value;
    yield $other;
    yield func_get_args();
}
var_dump(iterator_to_array(suspended(4)));
$_GET = ['probe' => 11];
function withGlobal($value) { return [$value, $_GET['probe']]; }
var_dump(withGlobal(5));
class ArgumentLifetime {
    public function __construct(public string $name) {}
    public function __destruct() { echo 'destroy ', $this->name, "\n"; }
}
function consume($object) { echo 'consume ', $object->name, "\n"; }
consume(new ArgumentLifetime('temporary'));
echo "done\n";
try { change($value, 'invalid'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
"#;
    FUNCTIONS_ARRAY_PREDICATE_EDGES, "functions/array_predicate_edges.php", r#"<?php
declare(strict_types=1);

function arrayGate($a) { return is_array($a) || otherGate($a); }
function otherGate($a) { echo "fallback ", get_debug_type($a), "\n"; return $a instanceof ArrayAccess; }
function keyGate(array $a, $k): bool { return array_key_exists($k, $a); }
function wrongResult($a): int { return is_array($a); }
function wrongInput(string $a): bool { return is_array($a); }
function byRef(&$a) { return is_array($a); }
function afterTest($a) {
    $yes = is_array($a) || otherGate($a);
    echo "after\n";
    return !$yes;
}
function cleanupGate($a) {
    try { return is_array($a) || otherGate($a); }
    finally { echo "finally\n"; }
}
function observe($x) { echo "arg\n"; return $x; }
final class ArrayPredicates {
    public static function accepts($a): bool { return is_array($a) || otherGate($a); }
    public static function contains($a, $k) { return array_key_exists($k, $a); }
}
class ParentGate { public static function accepts($a) { return is_array($a); } }
class ChildGate extends ParentGate { public static function accepts($a) { echo "override\n"; return false; } }

$n = 7;
$row = ['nil' => null, 'ref' => &$n, 2 => false, '02' => 3];
foreach ([$row, [], new ArrayObject(), false, $row] as $x) {
    var_dump(arrayGate($x), ArrayPredicates::accepts($x), afterTest($x), cleanupGate($x));
}
foreach (['nil', 'ref', 2, '2', '02', 0, 'missing', 'ref'] as $k) {
    var_dump(keyGate($row, $k), ArrayPredicates::contains($row, $k));
}
var_dump(ChildGate::accepts($row), keyGate(k: observe('nil'), a: observe($row)));
var_dump(keyGate(...[$row, 'nil']), byRef($row));
$alias =& $row;
var_dump(arrayGate($alias), ArrayPredicates::accepts($alias));
foreach ([1, 2] as $pass) {
    try { wrongResult($row); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    try { wrongInput($row); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    try { keyGate($row, []); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}

// A cold expression can still require heap-backed frame slots.
$vars = [];
for ($i = 0; $i < 600; ++$i) $vars[] = '($v' . $i . ' = 1)';
eval('function wideGate($a) { return is_array($a) || (' . implode(' + ', $vars) . '); }');
for ($i = 0; $i < 3; ++$i) var_dump(wideGate([]));
$stream = fopen('php://memory', 'r');
set_error_handler(function ($n, $message) use ($stream) {
    $id = (int) $stream;
    if ($message === "Resource ID#$id used as offset, casting to integer ($id)") {
        $message = "resource converted to its own ID";
    }
    echo $n, ' ', $message, "\n";
    return true;
});
foreach ([null, 2.25, true, $stream] as $key) {
    var_dump(keyGate($row, $key), ArrayPredicates::contains($row, $key));
}
fclose($stream);
restore_error_handler();
"#;
    FUNCTIONS_BORROWED_STRING_QUERIES, "functions/borrowed_string_queries.php", r#"<?php
$text = "abc\0abc";
var_dump(
    strpos($text, 'abc'),
    strpos($text, 'abc', -3),
    strpos($text, '', strlen($text)),
    strpos($text, 'abc', 5),
    str_contains($text, "\0a"),
    str_starts_with($text, 'ab'),
    str_ends_with($text, "\0abc"),
    str_contains('', ''),
);

$name = 'strpos';
$callable = str_ends_with(...);
var_dump($name($text, "\0"), $callable($text, 'bc'));
var_dump(strpos(needle: '2', haystack: 123, offset: '1'));

foreach ([PHP_INT_MIN, PHP_INT_MAX] as $offset) {
    try {
        strpos($text, 'a', $offset);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}

try {
    str_contains($text, []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

$bytes = "\xff\0aa!!";
$mask = "\xff\0a";
var_dump(
    strspn($bytes, $mask),
    strspn($bytes, $mask, 1, null),
    strspn($bytes, $mask, -5, -3),
    strcspn($bytes, '!', PHP_INT_MIN, PHP_INT_MAX),
    strcspn($bytes, '!', PHP_INT_MAX),
    strspn($bytes, $mask, 0, PHP_INT_MIN),
    strcspn($bytes, "\xff", 0, 1),
    strcspn($bytes, '', 1),
    strspn($bytes, '', 1),
    strspn($bytes, $mask, '1', '2'),
    strcspn(length: 3, characters: '!', string: $bytes),
);
"#;
    FUNCTIONS_BUILTIN_ARGUMENT_REENTRY, "functions/builtin_argument_reentry.php", r#"<?php
// The builtin frame must expose live by-reference arguments while callbacks
// grow/move the VM's frame vector and inspect the suspended builtin's trace.
function inspect_walk_arguments(int $depth): void {
    if ($depth > 0) {
        inspect_walk_arguments($depth - 1);
        return;
    }
    foreach (debug_backtrace() as $frame) {
        if ($frame['function'] === 'array_walk') {
            var_dump($frame['args'][0]);
            return;
        }
    }
}
$values = ['left' => 1, 'right' => 2];
array_walk($values, static function (&$value, $key) {
    $value += 10;
    echo $key, "\n";
    inspect_walk_arguments(24);
});
var_dump($values);
"#;
    FUNCTIONS_CACHED_NESTED_CALL, "functions/cached_nested_call.php", r#"<?php
namespace CachedCall;

function input($n) {
    if ($n === 2) {
        throw new \Exception('input');
    }
    return $n;
}
function collect($owner, $value, $count) {
    return [$owner->name, $value, $count];
}
class Receiver {
    public string $name = 'receiver';
    public function run($n) {
        return collect($this, input($n), count([$this, $n]));
    }
    public static function missing() {
        return $this;
    }
}
$receiver = new Receiver;
foreach ([0, 1, 2, 3, 4] as $n) {
    try {
        var_dump($receiver->run($n));
    } catch (\Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    Receiver::missing();
} catch (\Error $e) {
    echo $e->getMessage(), "\n";
}
"#;
    FUNCTIONS_CALL_LOWERING_MATRIX, "functions/call_lowering_matrix.php", r#"<?php
declare(strict_types=1);

function widened_constant(): float { return 4; }
function wrong_literal(): int { return '7'; }
function fallthrough(bool $take): mixed { if ($take) return 4; }
function &return_after_finally(&$value): int {
    try { return $value; }
    finally { $value = 'replaced'; }
}
class LoweringBase {
    public function value(): int { return 1; }
}
class LoweringChild extends LoweringBase {
    public function value(): int { return 2; }
}
class LoweringTemp extends LoweringBase {
    public function __destruct() { echo "release\n"; }
}
function by_reference(&$n) { ++$n; }
function difference($n) { return $n - 0; }
function read_lowered(LoweringBase $o) { return $o->value(); }

$cases = [
    'widen' => fn() => widened_constant(),
    'strict' => fn() => wrong_literal(),
    'fallthrough' => fn() => fallthrough(false),
    'finally' => function () {
        $n = 5;
        try { $r =& return_after_finally($n); }
        finally { var_dump($n); }
    },
    'override' => fn() => [read_lowered(new LoweringBase), read_lowered(new LoweringChild)],
    'temporary' => fn() => (new LoweringTemp)->value(),
    'reference' => function () { $n = 1; by_reference($n); return $n; },
    'cast' => function () { $n = 1; by_reference((int)$n); return $n; },
    'string' => fn() => difference('12'),
    'array' => fn() => difference([]),
    'reflection' => fn() => (string)(new ReflectionFunction('widened_constant'))->getReturnType(),
    'closure' => function () { $f = static fn(): int => 7; return $f(); },
];
foreach ($cases as $case => $run) {
    if (isset($argv[1]) && $case !== $argv[1]) continue;
    echo "$case\n";
    try { var_dump($run()); }
    catch (Throwable $e) { echo get_class($e), ' ', $e->getMessage(), "\n"; }
}
"#;
    FUNCTIONS_CLASS_CONSTANT_DEFAULTS, "functions/class_constant_defaults.php", r#"<?php
class InitialBase {
    public const START = 4;
    private const SECRET = 'hidden';
}
class InitialValues extends InitialBase {
    private const STEP = 3;
    public const TEXT = '2';
    public const OPTIONAL = null;
    public const LAZY = LATER_VALUE;
    #[Deprecated('old default')]
    public const OLD = 'old';
    public function read(int $first = self::STEP, int $second = parent::START) {
        var_dump($first, $second, func_num_args(), func_get_args());
    }
    public function convert(int $n = self::TEXT, ?string $option = self::OPTIONAL) {
        var_dump($n, $option);
    }
    public function lazy($n = self::LAZY) { var_dump($n); }
    public function old($value = self::OLD) { var_dump($value); }
    public function secret($value = parent::SECRET) { var_dump($value); }
    public function reader() { return static fn($n = self::STEP) => $n; }
}
class InitialChild extends InitialValues { public const STEP = 9; }
class ReboundValues { private const STEP = 17; }
define('LATER_VALUE', 12);
$input = new InitialChild;
$read = $input->reader();
$rebound = $read->bindTo(null, ReboundValues::class);
set_error_handler(function ($level, $message) { echo "$message\n"; });
for ($i = 0; $i < 3; ++$i) {
    $input->read();
    $input->read(7);
    $input->read(second: 10);
    $input->read(1, 2);
    $input->lazy();
    $input->old();
    foreach (['secret', 'convert'] as $method) {
        try { $input->$method(); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
    }
    var_dump($read(), $rebound(), $read(11));
}
restore_error_handler();
class InterruptedDefault {
    #[Deprecated] public const OLD = 34;
    #[Deprecated] public const ITEMS = [8];
    function get($v = self::OLD, $items = self::ITEMS) {
        $items[] = $v;
        var_dump($items);
    }
}
$object = new InterruptedDefault;
set_error_handler(function ($level, $message) { throw new Exception($message); });
try { $object->get(); } catch (Exception $e) { echo "caught ", $e->getMessage(), "\n"; }
restore_error_handler();
set_error_handler(function ($level, $message) { echo "notice $message\n"; });
$object->get();
$object->get();
restore_error_handler();
"#;
    FUNCTIONS_CLOSURE_LITERAL_GUARDS, "functions/closure_literal_guards.php", r#"<?php
declare(strict_types=1);

function invokeLiteral($fn) {
    for ($i = 0; $i < 5; ++$i) {
        if ($i === 2) gc_collect_cycles();
        try { var_dump($fn()); }
        catch (Throwable $e) { echo get_class($e), "\n"; }
    }
}
function constantFunc(): int { return 7; }
class LiteralOwner {
    public function __construct(public string $name) {}
    public function __destruct() { echo "drop ", $this->name, "\n"; }
    public function bind() { return fn() => 7; }
    public function literal() { return 9; }
    public function __call($name, $args) { echo "call ", $name, "\n"; return 10; }
}
$owner = new LiteralOwner('bound');
$first = fn() => 1;
$second = static fn() => 2;
foreach ([$first, $second, fn(): int => 3, fn(): float => 4, fn(): int => '5',
          $owner->bind(), $owner->literal(...), $owner->missing(...), constantFunc(...),
          function ($needed) { return 6; }, function () { static $n = 0; return ++$n; }] as $fn) {
    invokeLiteral($fn);
}
function sameSite($a, $b) {
    $sum = 0;
    for ($i = 0; $i < 8192; ++$i) {
        $which = $i % 2 ? $a : $b;
        $sum += $which();
    }
    return $sum;
}
echo sameSite($first, $second), "\n";
$ref =& $first;
invokeLiteral($ref);
$weak = WeakReference::create($owner);
$bound = $owner->bind();
unset($owner);
invokeLiteral($bound);
unset($bound);
var_dump($weak->get());
for ($i = 0; $i < 3; ++$i) var_dump((new LiteralOwner("temp$i"))->literal());

// The first frame release after a collection can register a possible root.
function checkLiteralRoots() {
    $fn = static fn() => 7;
    for ($i = 0; $i < 3; ++$i) {
        gc_collect_cycles();
        $before = gc_status()['roots'];
        $fn();
        echo gc_status()['roots'] - $before, ' ';
        for ($j = 0; $j < 50; ++$j) $fn();
        echo gc_status()['roots'] - $before, "\n";
    }
}
checkLiteralRoots();
$captured = new LiteralOwner('capture');
$holding = static function () use ($captured) { return 7; };
unset($captured);
invokeLiteral($holding);
unset($holding);
echo "released\n";
"#;
    FUNCTIONS_CLOSURES, "functions/closures.php", r#"<?php
$mk = function ($x) { return function ($y) use ($x) { return $x + $y; }; };
$add5 = $mk(5);
echo $add5(3), "\n";
$n = 1;
$f = function () use ($n) { return $n * 10; };
echo $f(), "\n";
$a = [3, 1, 2];
usort($a, function ($p, $q) { return $p <=> $q; });
echo implode(",", $a), "\n";
$map = function ($arr, $fn) { $out = []; foreach ($arr as $v) { $out[] = $fn($v); } return $out; };
print_r($map([1, 2, 3], function ($v) { return $v * 2; }));
"#;
    FUNCTIONS_CONSTANT_RETURN_CALLS, "functions/constant_return_calls.php", r#"<?php
function constantResult() { return 'result'; }
function defaultedResult($value = 7) { return 3; }
function widenedResult(): float { return 1; }
function &byRefResult() { return 2; }

class ConstantResultObject {
    public function result() { return 'base'; }

    public function __destruct() {
        echo 'drop ', implode('>', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
    }
}

class OverrideResultObject extends ConstantResultObject {
    public function result() { return 'override'; }
}

function temporaryReceiver() {
    return (new ConstantResultObject)->result();
}

$base = new ConstantResultObject;
$override = new OverrideResultObject;
foreach ([$base, $base, $override, $base, $override] as $receiver) {
    var_dump($receiver->result(), constantResult());
}
constantResult();
var_dump(temporaryReceiver());
var_dump(defaultedResult(), defaultedResult(new ConstantResultObject), widenedResult());
$callable = constantResult(...);
var_dump($callable(), $callable());

set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
$reference =& byRefResult();
var_dump($reference);
restore_error_handler();

class BoundConstant {
    public function __construct(private int $id) {}
    public function value() { return 'value'; }
    public function callback() { return fn() => 7; }
    public function __destruct() {
        echo "drop $this->id\n";
        if ($this->id === 2) throw new Exception('stop');
    }
}

function callLiteral($call) {
    for ($i = 0; $i < 3; ++$i) {
        var_dump($call());
        $call();
    }
}

callLiteral(static fn() => false);
callLiteral('constantResult');
callLiteral((new BoundConstant(0))->callback());
for ($i = 1; $i <= 3; ++$i) {
    try {
        var_dump((new BoundConstant($i))->value());
        (new BoundConstant($i + 3))->value();
        var_dump(((new BoundConstant($i + 6))->callback())());
    } catch (Exception $e) {
        echo "caught ", $e->getMessage(), "\n";
    }
}
"#;
    FUNCTIONS_COUNT_OPCODE, "functions/count_opcode.php", r#"<?php
namespace {
    use function sizeof as size;
    $a = [1, [2, 3]];
    $r =& $a;
    var_dump(count($a), sizeof($r), size([]), count($a, COUNT_RECURSIVE));
    var_dump(count(value: $a), count(...[$a]));
    class Counter implements \Countable {
        public function count(): int {
            debug_zval_dump($this);
            echo implode(',', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
            return 3;
        }
        public function __destruct() { echo "destroy\n"; }
    }
    $c = new Counter;
    var_dump(count($c), count(new Counter));
    $r =& $c;
    var_dump(sizeof($r));
    function &returned() { global $r; return $r; }
    var_dump(count(returned()));
    foreach ([null, false, 1, 'abc', new \stdClass] as $value) {
        try { sizeof($value); }
        catch (\TypeError $e) { echo $e->getMessage(), "\n"; }
    }
    set_error_handler(function ($code, $message, $file, $line) {
        echo $message, ' @ ', $line, "\n";
        throw new \Exception($message);
    });
    try { count(
        $undefined
    ); }
    catch (\Throwable $e) {
        do { echo get_class($e), ': ', $e->getMessage(), "\n"; } while ($e = $e->getPrevious());
    }
    restore_error_handler();
}
namespace ShadowCount {
    use function count as native_count;
    function count($value) { return 'shadow'; }
    var_dump(count([]), \count([]), native_count([]));
}
"#;
    FUNCTIONS_DEFAULT_PARAMS, "functions/default_params.php", r#"<?php function g($a, $b = 10, $c = "x") { return $a + $b . $c; } echo g(1), "\n", g(1, 2), "\n", g(1, 2, 3);"#;
    FUNCTIONS_DYNAMIC_CALL_CACHE, "functions/dynamic_call_cache.php", r#"<?php
function dispatchAdd($x) { return $x + 11; }
function dispatchSub($x) { return $x - 11; }
function dispatchRef(&$x) { return ++$x; }
class DispatchMethods {
    public static function run($x) { return $x * 3; }
}
function invokeSite($fn, $arg) {
    return [$fn($arg), $arg];
}
$targets = [
    'dispatchAdd', 'DISPATCHADD', '\\dispatchAdd', 'dispatchSub',
    'dispatchRef', 'dispatchRef', 'abs', 'DispatchMethods::run',
    [DispatchMethods::class, 'run'], fn($x) => $x * 5,
    'dispatchAdd', 'dispatchBad', 'dispatchSub',
];
$total = $errors = 0;
for ($i = 0; $i < 400; ++$i) {
    foreach ($targets as $fn) {
        try {
            [$result, $value] = invokeSite($fn, -$i);
            $total += $result + $value;
        } catch (Error $e) {
            ++$errors;
        }
    }
}
var_dump($total, $errors);
function changeTarget(&$fn) {
    $fn = 'dispatchSub';
    return 2;
}
for ($i = 0; $i < 3; ++$i) {
    $fn = 'dispatchAdd';
    var_dump($fn(changeTarget($fn)), $fn(x: 2), $fn(...[2]));
}

function dispatchArgs($x, $y = 9) {
    return [func_get_args(), $x + $y];
}
function dispatchGenerator($x) {
    yield $x;
}
function dispatchThrow($x) {
    throw new Exception((string) $x);
}
for ($i = 0; $i < 3; ++$i) {
    $fn = 'dispatchArgs';
    var_dump($fn($i));
    $fn = 'dispatchGenerator';
    var_dump(iterator_to_array($fn($i)));
    $fn = 'dispatchThrow';
    try {
        $fn($i);
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}

function dispatchA($x) { return $x + 1; }
function dispatchB($x) { return $x - 1; }
$mutable = 'dispatchA';
for ($i = 0; $i < 6; ++$i) {
    $mutable[8] = $i % 2 ? 'B' : 'A';
    var_dump($mutable(10));
}
"#;
    FUNCTIONS_FORWARD_ARGUMENT_GUARDS, "functions/forward_argument_guards.php", r#"<?php
declare(strict_types=1);
function forwardValue($x) { return $x; }
function forwardTyped(int|array $x): int|array { return $x; }
function forwardFloat(float $x): float { return $x; }
function widenResult(int $x): float { return $x; }
function rejectResult($x): int { return $x; }
function byAlias(&$x) { return $x; }
function &returnAlias(&$x) { return $x; }
function hasFinally($x) { try { return $x; } finally { echo 'cleanup ', $x, "\n"; } }
function observeInput($x) { echo 'evaluated ', $x, "\n"; return $x; }
function defaultValue($x = 44) { return $x; }
function extraParams($x, $y) { return $x; }
final class FixedArgument {
    public static function relay($x): mixed { return $x; }
}
class ArgumentBase { public static function relay($x) { return $x; } }
class ArgumentChild extends ArgumentBase {
    public static function relay($x) { return 'child'; }
}
foreach ([false, true, null, 0, -5, 1.25, 'ok', [1,2], new stdClass] as $v) {
    var_dump(forwardValue($v), FixedArgument::relay($v));
}
for ($i = 0; $i < 4; ++$i) {
    $a = [4, 5];
    $b = forwardTyped($a);
    ++$b[0];
    $c = FixedArgument::relay($a);
    $c[] = 6;
    echo json_encode([$a, $b, $c]), "\n";
    var_dump(forwardFloat(3), widenResult(4), forwardTyped($i));
    var_dump(ArgumentChild::relay($i), forwardValue(x: $i), forwardValue(...[$i]));
    var_dump(hasFinally($i), forwardValue($i, observeInput($i)), defaultValue());
    foreach (['x', 4.5] as $bad) {
        try { rejectResult($bad); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
        try { forwardTyped($bad); } catch (TypeError $e) { echo get_class($e), "\n"; }
    }
    try { extraParams($i); } catch (ArgumentCountError $e) { echo get_class($e), "\n"; }
}
$arr = [9];
$r =& $arr;
$b = forwardValue($r);
++$b[0];
$c = byAlias($r);
++$c[0];
$d =& returnAlias($r);
++$d[0];
echo json_encode([$arr, $b, $c, $d]), "\n";
set_error_handler(function ($n, $s) { echo $s, "\n"; return true; });
var_dump(forwardValue($undefined));
restore_error_handler();
"#;
    FUNCTIONS_FORWARD_CONVERSION_EDGES, "functions/forward_conversion_edges.php", r#"<?php
// Warm the same call sites across different representations. The caller
// chooses receive strictness and the function body chooses return strictness.
function nullableInt(?int $n): ?int { return $n; }
function numericResult($n): int { return $n; }
function widened(float $n): int|float { return $n; }
function preserveNumber(int|float $n): int|float { return $n; }
function bothChecks(int $n): float { return $n; }
function narrowAgain(float $n): int { return $n; }
function acceptsCallable(int|callable $n) { return $n; }
final class NumberGate {
    public static function receive(float $x) { return $x; }
    public static function result($x): int { return $x; }
}
eval(<<<'CODE'
declare(strict_types=1);
function strictReceive(int $n): int { return $n; }
function strictResult($n): int { return $n; }
function strictCalls($s) {
    try { var_dump(nullableInt($s)); } catch (TypeError) { echo "strict input\n"; }
    var_dump(numericResult($s));
}
CODE);
foreach (['7', " \t-0009\n", (string) PHP_INT_MIN, (string) PHP_INT_MAX] as $s) {
    var_dump(nullableInt($s), numericResult($s), NumberGate::result($s), strictReceive($s));
    try { var_dump(strictResult($s)); } catch (TypeError) { echo "strict result\n"; }
    strictCalls($s);
    var_dump(bothChecks($s));
}
foreach ([0, -1, 9007199254740993, PHP_INT_MIN, PHP_INT_MAX] as $i) {
    var_dump(widened($i), preserveNumber($i), NumberGate::receive($i));
    try { var_dump(narrowAgain($i)); } catch (TypeError) { echo "narrow\n"; }
}
var_dump(nullableInt(null), acceptsCallable('strlen'), acceptsCallable('11'));
foreach (['1e1', '7.0', '-0.0', ' +00012.000 ', '7junk', '9223372036854775808',
          '9223372036854775807.0', '-9223372036854775808.0', '1e999', "9\0", '42'] as $s) {
    try { var_dump(nullableInt($s)); } catch (TypeError) { echo "input error\n"; }
    try { var_dump(numericResult($s)); } catch (TypeError) { echo "result error\n"; }
}
"#;
    FUNCTIONS_FORWARD_WEAK_TRANSITIONS, "functions/forward_weak_transitions.php", r#"<?php
// Reuse each call site across exact values, coercions and errors. A
// diagnostic must expose the real callee to the reentrant handler.
function echoInt(int $n): int { return $n; }
function echoFloat(int $n): float { return $n; }
function resultInt($n): int { return $n; }
function resultFloat($n): float { return $n; }
final class Relay {
    public static function echoInt(int $n): int { return $n; }
    public static function echoFloat(int $n): float { return $n; }
}
set_error_handler(function ($level, $text) {
    echo $level, ' ', $text, ' ', debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1]['function'], "\n";
    return true;
});
foreach ([7, '7', 8, 1.5, 2, '9.6', PHP_INT_MAX, PHP_INT_MIN, null, 'hi', 4, false, [], 0, -1] as $n) {
    try { var_dump(echoInt($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
    try { var_dump(echoFloat($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
    try { var_dump(resultInt($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
    try { var_dump(resultFloat($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
    try { var_dump(Relay::echoInt($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
    try { var_dump(Relay::echoFloat($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
}
restore_error_handler();
"#;
    FUNCTIONS_FRAME_LOCAL_REUSE, "functions/frame_local_reuse.php", r#"<?php
// Fill the last locals, exit in several ways, then reuse the same layout.
function slotProbe($width) {
    $body = '';
    for ($i = 0; $i < $width; ++$i) {
        $last = '$x' . $i;
        $body .= $last . ' = $value;';
    }
    return eval('return static function ($value, $mode = "read") {
        if ($mode !== "read") { ' . $body . '
            if ($mode === "throw") throw new Exception("exit");
            if ($mode === "pause") Fiber::suspend(' . $last . ');
        }
        return [' . $last . ' ?? null, func_get_args()];
    };');
}
foreach ([1, 8, 64, 499, 506, 510, 511, 512, 513, 520] as $width) {
    $probe = slotProbe($width);
    $obj = (object)['width' => $width];
    $weak = WeakReference::create($obj);
    $a = new Fiber(static fn($arg) => $probe($arg, 'pause'));
    $b = new Fiber(static fn($arg) => $probe($arg, 'pause'));
    $first = $a->start($width);
    $second = $b->start(-$width);
    $a->resume();
    try {
        $probe($obj, 'throw');
    } catch (Exception $e) {
        unset($e);
    }
    unset($obj);
    $read = $probe(5);
    $b->resume();
    echo json_encode([$first, $second, $a->getReturn(), $b->getReturn(),
        $read, $weak->get(), $probe(9, 'write', 17), $probe(3)]), "\n";
}
"#;
    FUNCTIONS_FRAME_LOCATION_REENTRY, "functions/frame_location_reentry.php", r#"<?php
// Writable frame locations must remain valid across diagnostic callbacks.
function grow_callback_stack(int $depth): int {
    return $depth ? grow_callback_stack($depth - 1) + 1 : 0;
}

function frame_location_reentry(int $initial, ...$extra): void {
    $warnings = [];
    set_error_handler(static function (int $level, string $message) use (&$warnings): bool {
        $warnings[] = [$level, $message, grow_callback_stack(32)];
        return true;
    });
    try {
        $text = 'prefix';
        $text .= [];
        $items = [];
        $items[1.5] = $initial;
        $items['missing'] += 2;
        ++$undefined;
        $variable = 'text';
        $$variable .= [];
        $reference =& $items;
        $reference['missing'] += 3;
        var_dump($text, $items, $undefined, $extra, $warnings);
    } finally {
        restore_error_handler();
    }
}

frame_location_reentry(7);
frame_location_reentry(9, 'extra');
"#;
    FUNCTIONS_FUSED_EXTRA_ARGUMENTS, "functions/fused_extra_arguments.php", r#"<?php
function inspect_extra($value, $key) {
    $closure = static function ($item) { return [func_num_args(), func_get_arg(0), func_get_arg(1), func_get_args()]; };
    return $closure($value, $key);
}
var_export(inspect_extra('v', 'k')); echo "\n";
$trace = static function ($value) { return [func_num_args(), func_get_args(), (new ReflectionFunction($GLOBALS['trace']))->getNumberOfParameters()]; };
var_export($trace(1, 2)); echo "\n";
function invoke_direct($callable, $value, $key) { return $callable($value, $key); }
var_export(invoke_direct($trace, 'a', 'b')); echo "\n";
$fused = static function ($value) { return [func_num_args(), func_get_args()]; };
for ($i = 0; $i < 3; $i++) { var_export($fused("value$i", "key$i")); echo "\n"; }
$method = new class { function run($value) { return [func_num_args(), func_get_args()]; } };
var_export($method->run('m', 'n')); echo "\n";
$none = static function () { return [func_num_args(), func_get_args()]; };
var_export($none('zero', 'extra')); echo "\n";
$typed = static function (string $value) { $local = 'local'; return [$local, func_num_args(), func_get_args()]; };
var_export($typed(...['x', 'y'])); echo "\n";
$backtrace = static function ($value) { return [count(debug_backtrace()), func_num_args(), func_get_args()]; };
var_export($backtrace('trace', 'extra')); echo "\n";
$ref = 4; $byref = static function (&$value) { $value += 3; return func_get_args(); };
var_export($byref($ref, 'extra')); echo " ref=$ref\n";
try { $throws = static function ($x) { throw new Exception('boom:' . $x); }; $throws('e', 'ignored'); }
catch (Throwable $e) { echo get_class($e), ':', $e->getMessage(), "\n"; }
class ExtraFinalizer { function __construct(public string $id) {} function __destruct() { echo "finalize:", $this->id, "\n"; } }
$final = static function ($x) { return func_get_args(); }; var_export($final(new ExtraFinalizer('f'), 'tail')); echo "\n";
$fiber = new Fiber(static function ($x) { Fiber::suspend([func_num_args(), func_get_args()]); return func_get_args(); });
var_export($fiber->start('fiber', 'tail')); echo "\n"; var_export($fiber->resume()); echo "\n";

function fused_extra_probe() { return debug_backtrace()[1]['args'] ?? []; }
function fused_extra_function($value) { return [fused_extra_probe(), $local ?? 'unset']; }
$fused_extra_closure = static function ($value) { return [fused_extra_probe(), $local ?? 'unset']; };
$fused_extra_object = new stdClass;
$fused_extra_ref = 7;
foreach ([['s', 'x'], [['a'], 'x'], [$fused_extra_object, 'x'], [3, 'x'], [&$fused_extra_ref, 'x']] as [$value, $extra]) {
    var_export(fused_extra_function($value, $extra)); echo "\n";
    var_export($fused_extra_closure($value, $extra)); echo "\n";
}
"#;
    FUNCTIONS_FUSED_FRAME_TRANSFER, "functions/fused_frame_transfer.php", r#"<?php
function transfer($a, $b, $c = 'end') {
    return [func_num_args(), $a, $b, $c];
}
class TransferBase {
    protected string $prefix = 'instance';
    function method($a, $b) {
        return [$this->prefix, static::class, transfer($a, $b)];
    }
    static function viaStatic($a, $b) {
        return [static::class, transfer($a, $b)];
    }
    function bound($suffix) {
        return function ($x, $y) use ($suffix) {
            return [$this->prefix, static::class, transfer($x, $y, $suffix)];
        };
    }
}
class TransferChild extends TransferBase {}
function useCalls($receiver, $closure, $a, $b) {
    return [
        transfer($a, $b),
        $receiver->method($a, $b),
        TransferChild::viaStatic($a, $b),
        $closure($a, $b),
        (new TransferChild)->method($a, $b),
        ($receiver->bound('temp'))($a, $b),
    ];
}
$object = new TransferChild;
$fn = $object->bound('captured');
for ($i = 0; $i < 300; ++$i) {
    $row = useCalls($object, $fn, $i, ['id' => $i]);
}
var_dump($row);
class TransferLifetime {
    function __construct(public string $name) {}
    function __destruct() { echo 'dropped ', $this->name, "\n"; }
}
$object->method(new TransferLifetime('receiver'), 'unused');
TransferChild::viaStatic(new TransferLifetime('static'), 'unused');
$fn(new TransferLifetime('closure'), 'unused');
transfer(new TransferLifetime('function'), 'unused');
echo "done\n";
"#;
    FUNCTIONS_GENERATOR_MANUAL, "functions/generator_manual.php", r#"<?php function g() { yield 1; yield 2; } $x = g(); echo $x->current(); $x->next(); echo $x->current(); $x->next(); echo $x->current();"#;
    FUNCTIONS_GENERATORS, "functions/generators.php", r#"<?php
function gen($from, $to) {
    for ($i = $from; $i <= $to; $i++) {
        yield $i;
    }
    yield 999 => "end";
}
$g = gen(1, 3);
foreach ($g as $k => $v) {
    echo "$k=>$v ";
}
echo "\n";
function nums() { yield 1; yield 2; return 3; }
$g2 = nums();
foreach ($g2 as $v) { echo $v; }
echo " ret=", $g2->getReturn(), "\n";
function inner() { yield "a"; yield "b"; }
function outer() { yield from inner(); yield "c"; }
foreach (outer() as $v) { echo $v; }
echo "\n";
"#;
    FUNCTIONS_HOT_METHOD_ARGUMENTS_AND_FOREACH, "functions/hot_method_arguments_and_foreach.php", r#"<?php

final class HotArgumentWriter {
    public function write(string $key, int $value, HotArgumentReader $reader): string {
        return $key . $reader->offset($value);
    }
}

final class HotArgumentReader {
    public function offset(int $value): int {
        return $value + 1;
    }

    public function render(HotArgumentWriter $writer, array $values): string {
        $result = '';
        foreach ($values as $key => $value) {
            $result .= $writer->write((string) $key, $value, $this);
        }
        return $result;
    }

    public function sum(array $values): int {
        $result = 0;
        foreach ($values as $value) {
            $result += $value;
        }
        return $result;
    }

    public function repeat(string $value): string {
        $value .= $value;
        return $value;
    }
}

$reader = new HotArgumentReader();
$writer = new HotArgumentWriter();
$byRef = 5;
$values = ['first' => 1, 'hole' => 2, 7 => 3, 'last' => &$byRef];
unset($values['hole']);
for ($i = 0; $i < 500; $i++) {
    $render = $reader->render($writer, $values);
    $sum = $reader->sum($values);
    $repeated = $reader->repeat($render);
}
var_dump($render, $sum, $repeated);
$byRef = 10;
var_dump($reader->render($writer, $values), $reader->sum($values));
var_dump($reader->render($writer, [8, 9]), $reader->sum([8, 9]));

final class HotArrayProperties {
    public array $hooked = [1, 2] {
        set { $this->hooked = $value; }
    }
    public readonly array $readonly;

    public function __construct() {
        $this->readonly = [3, 4];
    }

    public function lastHooked(): int {
        return end($this->hooked);
    }

    public function lastReadonly(): int {
        return end($this->readonly);
    }
}

$properties = new HotArrayProperties();
$errors = [];
foreach (['lastHooked', 'lastReadonly'] as $method) {
    for ($i = 0; $i < 500; $i++) {
        try {
            $properties->$method();
        } catch (Error $error) {
            $errors[$error->getMessage()] = ($errors[$error->getMessage()] ?? 0) + 1;
        }
    }
}
var_dump($errors);

// Warm a call site on one final receiver, then enter the same method on its sibling.
class HotDispatchBase {
    public function dispatch(int $value): int {
        try {
            return $this->variant($value);
        } catch (Exception $error) {
            return -1;
        }
    }

    public function variant(int $value): int {
        return $value + 1;
    }

    private function compute(int $value): int {
        return $value + 10;
    }

    public function dispatchOther(object $receiver, int $value): int {
        try {
            return $receiver->compute($value);
        } catch (Exception $error) {
            return -1;
        }
    }
}

final class HotDispatchFirst extends HotDispatchBase {}
final class HotDispatchSecond extends HotDispatchBase {
    public function variant(int $value): int {
        return $value + 2;
    }

    public function compute(int $value): int {
        return $value + 20;
    }
}

class HotPublicFirst {
    public function compute(int $value): int {
        return $value + 30;
    }
}

class HotPublicSecond {
    public function compute(int $value): int {
        return $value + 40;
    }
}

$first = new HotDispatchFirst();
$second = new HotDispatchSecond();
$one = new HotPublicFirst();
$two = new HotPublicSecond();
for ($i = 0; $i < 100; $i++) {
    $first->dispatch($i);
    $first->dispatchOther($one, $i);
    $first->dispatchOther($two, $i);
}
var_dump($second->dispatch(1), $first->dispatchOther($second, 1));
var_dump($second->compute(1));

function hotObservedArguments(): array {
    return debug_backtrace()[1]['args'];
}

function hotOptionalArguments(int $value, int $default = 7): array {
    $value += 1;
    return hotObservedArguments();
}

function hotCallWithDefault(int $value): array {
    return hotOptionalArguments($value);
}

function hotCallWithExtra(Closure $callback, int $value): array {
    return $callback($value, 7, 9);
}

$callback = static function (int $value, int $default = 7): array {
    $value += 1;
    return hotObservedArguments();
};
$traces = [];
for ($i = 0; $i < 80; $i++) {
    $trace = [hotCallWithDefault(4), array_map($callback, [4]), hotCallWithExtra($callback, 4)];
    $key = json_encode($trace);
    $traces[$key] = ($traces[$key] ?? 0) + 1;
}
var_dump($traces);

function hotPathLookup(array $row, string $name): array {
    $path = explode('.', $name);
    $original = $path;
    $seen = [];
    foreach ($path as $index => $key) {
        unset($path[(string) $index]);
        $seen[] = $row[$key] ?? null;
    }
    $path[] = 'next';
    return [$original, $seen, $path];
}

foreach (['a', 'a.b', 'missing', '0'] as $name) {
    for ($i = 0; $i < 100; $i++) {
        $result = hotPathLookup(['a' => 3, 'b' => 4, 0 => 5], $name);
    }
    var_dump($result);
}

final class HotEventSource {
    public function notify(Closure $listener, string $event, int $id): array {
        return $listener($event, $id, $this);
    }
    public function twice(Closure $listener): array {
        return $listener($this, $this);
    }
}
$source = new HotEventSource();
$listener = static function ($event) {
    return [$event, func_num_args(), func_get_arg(1), get_class(func_get_arg(2))];
};
$byRef = static function (&$event, $id, $source) {
    $event .= '!';
    return [$event, $id, get_class($source)];
};
$pair = static fn($left, $right) => [$left === $right];
for ($i = 0; $i < 100; $i++) {
    $normal = $source->notify($listener, 'order', $i);
    $updated = $source->notify($byRef, 'order', $i);
    $same = $source->twice($pair);
}
var_dump($normal, $updated, $same);

function hotCheckedReturn($value): int { return $value; }
$caught = $after = 0;
for ($i = 0; $i < 100; $i++) {
    $value = $i % 2 ? [] : 1;
    try {
        hotCheckedReturn($value);
        ++$after;
    } catch (TypeError $e) {
        ++$caught;
    }
}
var_dump($caught, $after);

function hotUnsetArguments($first, $second = 12): array {
    unset($first);
    $second = 38;
    return hotObservedArguments();
}
$groups = [];
for ($i = 0; $i < 120; $i++) {
    $key = json_encode([hotUnsetArguments(11), hotUnsetArguments(11, 7)]);
    $groups[$key] = ($groups[$key] ?? 0) + 1;
}
var_dump($groups);
function observedFilterArguments() {
    return debug_backtrace(0, 2)[1]['args'];
}
$values = range(1000, 1199);
$filter = static function ($price) {
    if ($price === 1197) {
        echo json_encode(observedFilterArguments()), "\n";
    }
    if ($price === 1199) {
        throw new RuntimeException('stop');
    }
    return $price > 1100;
};
for ($i = 0; $i < 4; $i++) {
    try {
        array_filter($values, $filter, ARRAY_FILTER_USE_BOTH);
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
}

final class HotDelivery {
    public function send(Closure $listener, object $payload, string $topic) {
        return $listener($payload, $topic, $this);
    }
    public function __destruct() { echo "delivery released\n"; }
}
$delivery = new HotDelivery();
$receive = static function (stdClass $payload) {
    if ($payload->id === 120) {
        Fiber::suspend(func_get_arg(1));
        $args = hotObservedArguments();
        var_dump(count($args), $args[2] === func_get_arg(2), $args[1]);
        throw new LogicException('delivery stopped');
    }
    return $payload->id;
};
for ($i = 0; $i < 120; ++$i) {
    $delivery->send($receive, (object)['id' => $i], "queue-$i");
}
$pending = new Fiber(static function ($sender) use ($receive) {
    $sender->send($receive, (object)['id' => 120], 'queue-' . 120);
});
var_dump($pending->start($delivery));
unset($delivery);
try {
    $pending->resume();
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
unset($pending);
"#;
    FUNCTIONS_IMPLICIT_RECEIVER, "functions/implicit_receiver.php", r#"<?php
class Chain {
    public function __construct(public int $x) {}
    private function add(int $v): int { return $this->x + $v; }
    public function stream(): Generator { yield $this->x; yield $this; }
    public function start(): Generator { return $this->stream(); }
    public function calls() {
        $name = 'add';
        for ($i = 0; $i < 4; ++$i) {
            gc_collect_cycles();
            $before = gc_status()['roots'];
            var_dump($this->add($i), $this->add($i + 1), $this->$name($i));
            echo 'implicit roots ', gc_status()['roots'] - $before, "\n";
        }
        $alias = $this;
        gc_collect_cycles();
        $before = gc_status()['roots'];
        var_dump($alias->add(1));
        echo 'explicit roots ', gc_status()['roots'] - $before, "\n";
    }
}
$row = new Chain(41);
$row->calls();
$weak = WeakReference::create($row);
$generator = $row->start();
unset($row);
var_dump($weak->get() !== null, $generator->current());
$generator->next();
var_dump($weak->get() === $generator->current());
unset($generator);
var_dump($weak->get());
"#;
    FUNCTIONS_LITERAL_RETURN_TYPES, "functions/literal_return_types.php", r#"<?php
function i(): int { return 7; }
function f(): float { return 7.5; }
function s(): string { return 'ok'; }
function b(): bool { return true; }
function n(): ?int { return null; }

echo i(), "\n", f(), "\n", s(), "\n", (int) b(), "\n", var_export(n(), true), "\n";

// These remain runtime-checked: int-to-float requires coercion, and an
// invalid literal must still raise the normal return TypeError.
function widened(): float { return 7; }
function invalid(): int { return 'nope'; }
echo gettype(widened()), "\n";
try {
    invalid();
} catch (TypeError $e) {
    echo get_class($e), "\n";
}

// Strict mode must still reject a coercible literal of the wrong type.
eval('declare(strict_types=1); function strict_literal_checks(): int { return 1.5; }');
try {
    strict_literal_checks();
} catch (TypeError $e) {
    echo "strict-closure\n";
}

function missing_return(): int {}
try {
    missing_return();
} catch (TypeError $e) {
    echo "implicit-type-error\n";
}

function only_true(): true { return true; }
function only_false(): false { return false; }
echo (only_true() ? "true" : "not-true"), "\n";
echo (only_false() ? "not-false" : "false"), "\n";

function &cleanup_ref(int &$value): int {
    try {
        return $value;
    } finally {
        $value = "changed";
    }
}
$cleanup_value = 1;
try {
    $cleanup_result =& cleanup_ref($cleanup_value);
    echo "cleanup-ok\n";
} catch (TypeError $e) {
    echo "cleanup-type-error\n";
}

class LiteralParent {
    public function value(): int { return 3; }
}
class LiteralChild extends LiteralParent {
    public function value(): int { return 4; }
}
$method = new ReflectionMethod(LiteralChild::class, 'value');
echo $method->getReturnType(), "\n", (new LiteralChild)->value(), "\n";

// Warm both direct and string call caches. Only the exact literal can
// omit verification. Conversion and TypeError must also run on cache hits.
function int_as_string(): string { return 1; }
function string_as_int(): int { return '3'; }
foreach (['i', 'widened', 'int_as_string', 'string_as_int', 'invalid'] as $name) {
    for ($step = 0; $step < 3; ++$step) {
        try {
            var_dump($name());
        } catch (TypeError $error) {
            echo $error->getMessage(), "\n";
        }
    }
}
for ($step = 0; $step < 3; ++$step) {
    var_dump(i(), widened(), int_as_string(), string_as_int());
    try {
        invalid();
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}
"#;
    FUNCTIONS_LOCAL_RETURN_OWNERSHIP, "functions/local_return_ownership.php", r#"<?php
class ReturnOwner {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo $this->name, ' ', implode('>', array_column(debug_backtrace(2), 'function')), "\n";
    }
}
function makeRow($v) {
    $before = new ReturnOwner('before');
    $result = [new ReturnOwner('row'), $v];
    $after = new ReturnOwner('after');
    return $result;
}
function passRow(array $a): array { return $a; }
function passText(string $s): string { return $s; }
function aliasRow(&$a) { return $a; }
function throughFinally($v) {
    try { return $v; }
    finally { $v[0]++; echo 'finally ', $v[0], "\n"; }
}
function fromSymbols($v) { $n = 'v'; $$n[0]++; return $v; }
function transfer() {
    $value = [1];
    for ($i = 0; $i < 3; ++$i) {
        $copy = passRow($value);
        $copy[0] += $i;
        $other = aliasRow($value);
        ++$other[0];
        echo json_encode([$value, $copy, $other, throughFinally($value), fromSymbols($value)]), "\n";
        $s = passText(str_repeat('x', $i));
        echo "$s.\n";
    }
    $row = makeRow('used');
    echo $row[1], "\n";
    unset($row);
    makeRow('unused');
    echo "done\n";
}
transfer();
function fromLoop($v) { foreach ([$v] as $row) return $row; }
function fromEval($v) { $copy = eval('return $v;'); $copy[0]++; return [$v, $copy]; }
echo json_encode([fromLoop([1]), fromEval([2])]), "\n";
"#;
    FUNCTIONS_NAMESPACE_ARRAY_PREDICATE, "functions/namespace_array_predicate.php", r#"<?php
declare(strict_types=1);
namespace Predicate;

function tail($v) {
    echo "tail ", get_debug_type($v), "\n";
    return $v instanceof \ArrayAccess;
}
class Gate {
    public static function accepts($v): bool { return is_array($v) || tail($v); }
}
class Child extends Gate {
    public static function accepts($v): bool { echo "override\n"; return false; }
}
function probe($v) { return is_array($v); }
function cleanup($v) {
    try { return is_array($v) || tail($v); }
    finally { echo "done\n"; }
}
function wrong($v): int { return is_array($v); }
function observe(&$v) { $v = null; return is_array($v); }
foreach ([[], [1], new \ArrayObject, 42, []] as $v) {
    var_dump(Gate::accepts($v), Child::accepts($v), probe($v), cleanup($v));
}
for ($i = 0; $i < 3; $i++) {
    $v = [1];
    try { wrong($v); } catch (\TypeError $e) { echo $e->getMessage(), "\n"; }
    var_dump(observe($v), $v);
}

// A resolved fallback remains bound at that site. A new site sees the local function.
if (true) {
    function is_array($v) { echo "local\n"; return false; }
}
function late($v) { return is_array($v); }
for ($i = 0; $i < 3; $i++) {
    $v = [];
    var_dump(probe($v), Gate::accepts($v), late($v));
}

namespace Shadow;
function is_array(&$v) { $v = 12; echo "shadow\n"; return false; }
class Gate {
    public static function accepts($v) { return is_array($v) || $v === 12; }
}
for ($i = 0; $i < 3; $i++) {
    $v = [];
    var_dump(Gate::accepts($v), $v);
}
"#;
    FUNCTIONS_NAMESPACE_QUERY_GUARDS, "functions/namespace_query_guards.php", r#"<?php
declare(strict_types=1);
namespace QueryGuards;

function check($values, $key) {
    return [is_array($values), is_string($key), strlen($key), count($values),
            array_key_exists($key, $values), key_exists($key, $values)];
}
function replaceQuery() {
    function is_array(&$value) { $value = 'changed'; return 'local'; }
}
foreach ([['k' => null], [], [2 => 'v']] as $values) {
    echo json_encode(check($values, 'k')), "\n";
    echo json_encode(check($values, '2')), "\n";
}
replaceQuery();
$values = ['k' => 1];
echo json_encode(check($values, 'k')), "\n";
echo is_array($values), ' ', $values, "\n";
function referenced(&$value) {
    return [is_string($value), strlen($value), strlen(string: $value), strlen(...[$value])];
}
$text = 'foo';
echo json_encode(referenced($text)), "\n";
try {
    check([], 3);
} catch (\TypeError $error) {
    echo $error->getMessage(), ' at ', $error->getLine(), "\n";
}
class Observed implements \Countable {
    public function count(): int { echo "callback\n"; return 2; }
}
function sizeOfValue($value) { return count($value); }
echo sizeOfValue([]), "\n";
echo sizeOfValue(new Observed), "\n";
set_error_handler(function ($level, $message, $file, $line) {
    echo $message, ' at ', $line, "\n";
});
foreach (['a', 'b'] as $arg) {
    if ($arg === 'b') unset($arg);
    var_dump(is_string($arg));
}
restore_error_handler();
"#;
    FUNCTIONS_NESTED_MATCH_SENDS, "functions/nested_match_sends.php", r#"<?php
// Completing a fused preg_match must leave the pending outer call intact.
function packet($label, $result) { return [$label, $result, func_num_args()]; }
function matchInCall($pattern, $subject, $flags, $offset) {
    $a = packet('three', preg_match($pattern, $subject, $out));
    $b = packet('four', preg_match($pattern, $subject, $out, $flags));
    $c = packet('five', preg_match($pattern, $subject, $out, $flags, $offset));
    return [$a, $b, $c, $out];
}
for ($i = 0; $i < 300; ++$i) {
    $r = matchInCall('/a/', 'ba', 0, 1);
}
var_dump($r, matchInCall('/a/', 'ba', PREG_OFFSET_CAPTURE, 1), matchInCall('/a/', 'ba', 0, 2));
"#;
    FUNCTIONS_NUMERIC_PREDICATE, "functions/numeric_predicate.php", r#"<?php
namespace Predicate {
    function inspect($s) {
        return is_numeric($s);
    }
    $values = ['1', "\t-0.7e+3 ", '1e-', "3\0", str_repeat('9', 2048), ''];
    foreach ($values as $value) {
        $copy =& $value;
        var_dump(inspect($value), \is_numeric($copy), \is_numeric(value: $value),
                 \is_numeric(...[$value]));
        unset($copy);
    }
    set_error_handler(function ($n, $msg) { echo $msg, "\n"; });
    var_dump(\is_numeric($missing));
    restore_error_handler();
    if (true) {
        function is_numeric($s) { return "custom $s"; }
    }
    var_dump(inspect('3'), \is_numeric('3'));
}
"#;
    FUNCTIONS_OWNED_ARGUMENT_SNAPSHOTS, "functions/owned_argument_snapshots.php", r#"<?php
$events=[];
class OwnedVariadicString {
    public function __construct(private string $text) {}
    public function __toString(): string {
        global $events;
        $events[]=$this->text;
        gc_collect_cycles();
        return $this->text;
    }
}
function owned_typed_arguments(string ...$values) { return $values; }
echo json_encode(owned_typed_arguments(new OwnedVariadicString('first'),new OwnedVariadicString('second'))),"\n";
$reflection=new ReflectionFunction('owned_typed_arguments');
$arguments=[new OwnedVariadicString('reflected'),0,new OwnedVariadicString('last')];
unset($arguments[1]);
echo json_encode($reflection->invokeArgs($arguments)),"\n";
echo implode(',',$events),"\n";
function owned_reference_arguments(&...$values) { foreach($values as &$value) ++$value; return $values; }
$first=3; $last=7;
$arguments=[&$first,&$last];
echo json_encode((new ReflectionFunction('owned_reference_arguments'))->invokeArgs($arguments)),':',$first,':',$last,"\n";
function owned_compact_arguments($names) {
    $left=1; $right=2;
    return compact($names);
}
echo json_encode(owned_compact_arguments(['left',['right']])),"\n";
"#;
    FUNCTIONS_OWNED_FRAME_BUFFERS, "functions/owned_frame_buffers.php", r#"<?php
function ownedFrameFast($first, $second='default', $third='last') {
    $joined=$first.':'.$second; $tail=$third;
    return [$joined,$tail,func_num_args()];
}
echo json_encode(ownedFrameFast('a','b','c')),"\n";
echo json_encode(ownedFrameFast(third:'named',first:'first')),"\n";
echo json_encode(call_user_func('ownedFrameFast','callback')),"\n";
echo json_encode((new ReflectionFunction('ownedFrameFast'))->invoke('reflection','value')),"\n";
function ownedFrameExtra($first, ...$rest) { return [$first,$rest,func_get_args()]; }
echo json_encode(ownedFrameExtra(...range(0,16))),"\n";
function ownedFrameReference(&$value, $other) {
    $value.=':changed'; return [$other,func_get_args()];
}
$value='before';
echo json_encode(ownedFrameReference($value,'kept')),':',$value,"\n";
function ownedFrameGenerator($first,$second) {
    $local=$first; yield $local; yield $second; return func_get_args();
}
$generator=ownedFrameGenerator('left','right');
echo $generator->current(),"\n";
$reflection=new ReflectionGenerator($generator);
echo $reflection->getTrace(DEBUG_BACKTRACE_IGNORE_ARGS)[0]['function'],"\n";
$generator->next(); echo $generator->current(),"\n";
$generator->next(); echo json_encode($generator->getReturn()),"\n";
"#;
    FUNCTIONS_OWNED_GENERATOR_FRAMES, "functions/owned_generator_frames.php", r#"<?php
function ownedParkedFrame($label) {
    try {
        $received = yield $label.':first';
        yield $label.':'.$received;
        return $label.':return';
    } finally { echo $label,":finally\n"; }
}
$generator=ownedParkedFrame('direct');
echo $generator->current(),"\n";
echo (new ReflectionGenerator($generator))->getFunction()->getName(),"\n";
echo $generator->send('sent'),"\n";
$generator->next(); echo $generator->getReturn(),"\n";
function ownedParkedParent() { return yield from ownedParkedFrame('child'); }
$parent=ownedParkedParent();
echo $parent->current(),"\n";
echo $parent->send('delegated'),"\n";
$parent->next(); echo $parent->getReturn(),"\n";
$closed=ownedParkedFrame('closed'); echo $closed->current(),"\n";
unset($closed); gc_collect_cycles();
$thrown=ownedParkedFrame('thrown'); echo $thrown->current(),"\n";
try { $thrown->throw(new Exception('injected')); }
catch(Exception $error) { echo $error->getMessage(),"\n"; }
$fiber=new Fiber(function() {
    $generator=ownedParkedFrame('fiber');
    Fiber::suspend($generator->current());
    echo $generator->send('resumed'),"\n";
    $generator->next(); echo $generator->getReturn(),"\n";
});
echo $fiber->start(),"\n"; $fiber->resume();
"#;
    FUNCTIONS_OWNED_MAGIC_BUFFERS, "functions/owned_magic_buffers.php", r#"<?php
class OwnedMagicBuffer {
    public function __call($name,$arguments) {
        echo $name,':',json_encode($arguments),"\n";
        $copy=$arguments; $arguments=[]; gc_collect_cycles();
        return count($copy);
    }
    public static function __callStatic($name,$arguments) {
        echo 'static:',$name,':',json_encode($arguments),"\n";
        return count($arguments);
    }
}
$object=new OwnedMagicBuffer;
echo $object->empty(),"\n";
echo $object->three('a','b','c'),"\n";
echo $object->many(...range(0,16)),"\n";
echo $object->named(first:'one',last:'two'),"\n";
echo OwnedMagicBuffer::missing(1,2,3),"\n";
$closure=Closure::fromCallable([$object,'callback']);
echo $closure('kept'),"\n";
"#;
    FUNCTIONS_PENDING_CALL_GROWTH, "functions/pending_call_growth.php", r#"<?php
function growthStep($name, $inner) {
    echo $name;
    return $inner + 1;
}
function growthInput($mode) {
    if ($mode === 'throw') throw new Exception('interrupted');
    if ($mode === 'pause') return Fiber::suspend('waiting');
    return $mode;
}
function nestedGrowth($mode, $fn) {
    return growthStep('a', $fn('b', growthStep('c', $fn('d',
        growthStep('e', $fn('f', growthStep('g', $fn('h',
            growthStep('i', growthInput($mode))
        ))))
    ))));
}
foreach ([0, 1, 'throw', 2] as $mode) {
    try {
        var_dump(nestedGrowth($mode, 'growthStep'));
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
$fiber = new Fiber(fn() => nestedGrowth('pause', 'growthStep'));
var_dump($fiber->start());
var_dump(nestedGrowth(3, 'GROWTHSTEP'));
$fiber->resume(4);
var_dump($fiber->getReturn());
"#;
    FUNCTIONS_PENDING_ENTRY, "functions/pending_entry.php", r#"<?php
function pendingInput($value) { return $value; }
function pendingReceive($a, $b = 'default', $c = 8) {
    return [$a, $b, $c, func_get_args()];
}
function pendingTyped($a, int $b, &$c, ...$rest) {
    $c += $b;
    return [$a, $c, $rest];
}
class PendingDefault {
    function __construct() { echo "default\n"; }
}
class PendingReceiver {
    public function __construct(public $a, public $b = new PendingDefault) {}
    public function values($first, $second, $third = 'tail') {
        return [$this->a, $this->b instanceof PendingDefault, $first, $second, $third];
    }
}
$call = 'pendingReceive';
$closure = static function ($a, $b = null) { return [$a, $b]; };
foreach ([null, false, 0, 'input'] as $value) {
    var_dump(pendingReceive(pendingInput($value)));
    var_dump($call(pendingInput($value), pendingInput(false), 2, 3));
    var_dump(pendingReceive(pendingInput($value), c: 9));
    var_dump(pendingReceive(...[$value, null]));
    var_dump($closure(pendingInput($value), $value));
    $object = new PendingReceiver(pendingInput($value));
    var_dump($object->values(pendingInput(0), pendingInput($value)));
    $number = 12;
    var_dump(pendingTyped(pendingInput($value), '3', $number, 4, 5), $number);
    try {
        pendingTyped(pendingInput($value), [], $number);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
"#;
    FUNCTIONS_POSITIONAL_ENTRY, "functions/positional_entry.php", r#"<?php
function entryMixed($a, $b, int $c, $d = 10, $e = ['base']) {
    $e[] = $d;
    return [$a, $b, $c, $e, func_num_args()];
}
function entryOptional($a = 1, $b = 2, $c = 3) {
    return [$a, $b, $c, func_get_args()];
}
function entryMissing($a, $b, $c) {
    return [$a, $b, $c];
}
function entryReference($a, &$b = 1, $c = 'key') {
    $b += $a;
    return [$b, $c];
}

for ($i = 0; $i < 3; ++$i) {
    var_dump(entryMixed($i, 5, '6'), entryOptional($i, 5), entryOptional(c: $i));
    var_dump(entryMixed($i, 5, 7, e: []), entryReference($i));
}
$v = 8;
var_dump(entryReference(3, $v), $v);
foreach ([1, 2] as $n) {
    try {
        entryMissing($n, 2);
    } catch (ArgumentCountError $error) {
        echo $error->getMessage(), "\n";
    }
    try {
        entryMixed($n, 2, []);
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}

class EntryDefault {
    function __construct() { echo "default\n"; }
}
class EntryBase {
    function instance($a, $b, $c = new EntryDefault) {
        return [$a, $b, get_class($c)];
    }
    static function label($a, $b = 'optional') {
        return [static::class, $a, $b];
    }
}
class EntryChild extends EntryBase {}
$object = new EntryChild;
$dynamic = 'entryOptional';
$closure = static function ($a, $b = 4) { return $a + $b; };
for ($i = 0; $i < 3; ++$i) {
    var_dump($object->instance($i, 3), EntryChild::label($i), $dynamic($i), $closure($i));
}
"#;
    FUNCTIONS_POSITIONAL_SOURCES, "functions/positional_sources.php", r#"<?php
function readSources($a, $b, $c, $d) {
    $b[] = 'local';
    return [$a === $c, $a->name, $b, $d, func_num_args()];
}
function sendSources($mode) {
    $a = (object) ['name' => $mode];
    $b = ['original'];
    if ($mode !== 'missing' && $mode !== 'throw') $last = 4;
    if ($mode === 'alias') $alias =& $last;
    set_error_handler(function ($level, $message) use ($mode) {
        echo $message, "\n";
        if ($mode === 'throw') throw new Exception('interrupted send');
        $nested = (object) ['name' => 'reentry'];
        var_dump(readSources($nested, [], $nested, 42));
        return true;
    });
    try {
        var_dump(readSources($a, $b, $a, $last), $b);
    } catch (Exception $error) {
        echo $error->getMessage(), "\n";
    } finally {
        restore_error_handler();
    }
}
foreach (['normal', 'alias', 'missing', 'throw', 'again'] as $mode) sendSources($mode);
"#;
    FUNCTIONS_POSITIONAL_VALUE_PREFIX, "functions/positional_value_prefix.php", r#"<?php
function prefixValue($a, $b, $c, $d, $e, $f, $g, $h) {
    return $a + $h;
}
function prefixRef($a, $b, $c, $d, $e, $f, $g, &$h) {
    $h += $a;
    return $h;
}
function prefixVariadic($a, $b, $c, $d, $e, $f, $g, &...$tail) {
    $tail[0] += 2 * $a;
    return $tail[0];
}
function invokePrefix($fn, $n) {
    $last = 8;
    $result = $fn($n, 2, 3, 4, 5, 6, 7, $last);
    return [$result, $last];
}
$closure = function ($a, $b, $c, $d, $e, $f, $g, &$h) {
    return $h -= $a;
};
$sum = 0;
for ($i = 0; $i < 300; ++$i) {
    foreach (['prefixValue', 'prefixRef', 'prefixVariadic', $closure, 'prefixValue'] as $fn) {
        [$result, $last] = invokePrefix($fn, $i);
        $sum += $result + $last;
    }
}
var_dump($sum);

class PrefixReceiver {
    function __construct($a, &$b) { $b += $a; }
    function accept($a, &$b = null) { return $b = $a + 1; }
    static function add($a, &$b) { $b += $a; }
}
function checkPrefix($x) {
    $v = 0;
    $obj = new PrefixReceiver($x, $v);
    $before = $obj->accept($x);
    $obj->accept($v, $x);
    PrefixReceiver::add($x, $v);
    return [$before, $x, $v];
}
for ($i = 0; $i < 300; ++$i) {
    $last = checkPrefix($i);
}
var_dump($last);

function invokeMissing($fn, $defined) {
    if ($defined) {
        $last = 7;
    }
    return $fn(1, 2, 3, 4, 5, 6, 7, $last);
}
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach ([true, false, true] as $defined) {
    var_dump(invokeMissing('prefixValue', $defined));
}
restore_error_handler();
"#;
    FUNCTIONS_PREPARED_BUILTIN_RESULTS, "functions/prepared_builtin_results.php", r#"<?php
function builtinText($value) { return $value; }
class PreparedText {
    function __toString() {
        echo "coerce\n";
        return 'abc';
    }
    function __destruct() { echo "release\n"; }
}
$search = 'strpos';
foreach (['b', 'z', '', 'abc'] as $needle) {
    var_dump($search(builtinText('abc'), $needle));
    var_dump(str_contains(strtolower('ABC'), $needle));
    var_dump(strspn(builtinText('abc'), $needle, 0, null));
    var_dump(strpos(needle: $needle, haystack: 'abc'));
    var_dump(strpos(...['abc', $needle]));
}
var_dump(str_contains(new PreparedText, 'a'));
$val = 'abc';
$alias =& $val;
var_dump(str_ends_with($alias, builtinText('c')));
foreach ([[], 20] as $offset) {
    try {
        var_dump($search(builtinText('abc'), 'a', $offset));
    } catch (Throwable $e) {
        echo get_class($e), ' ', $e->getMessage(), "\n";
    }
}
set_error_handler(function ($level, $message) { echo "$message\n"; });
var_dump(strpos(builtinText('abc'), $undefined));
restore_error_handler();
var_dump(array_map('strtolower', ['ONE', 'Two']));
"#;
    FUNCTIONS_PROPERTY_BUILTIN_ARGUMENTS, "functions/property_builtin_arguments.php", r#"<?php
namespace PropertyArguments;

class Window {
    public $text = "\0 abcd,ef";
    public $start = 2;
    public $length = 4;
    public $captures;
    private $prefix = 'ab';
    function check() {
        var_dump(str_starts_with($this->text, $this->prefix));
        var_dump(substr($this->text, $this->start, $this->length));
    }
}
class Magic {
    public function __get($key) {
        echo "get $key\n";
        return ['text' => 'xy,a', 'start' => 1, 'length' => 2][$key];
    }
}
class Hook {
    public $text = 'initial';
    public int $start { get { echo "start\n"; $this->text = 'after'; return 1; } }
    public int $length = 3;
}
function inspectWindow($box, $offset) {
    try {
        var_dump(substr($box->text, $offset->start, $box->length));
        var_dump(strpos($box->text, ',', $offset->start));
        var_dump(strcspn($box->text, ",\0", $offset->start, $box->length));
    } catch (\Throwable $e) {
        echo $e->getMessage(), "\n";
    }
}
$w = new Window;
$second = new Window;
for ($i = 0; $i < 4; ++$i) {
    $w->check();
    inspectWindow($w, $second);
    var_dump(strspn($w->text, "\0 a", 0, $w->length), trim($w->text));
    var_dump(substr(length: $w->length, string: $w->text, offset: $w->start));
    preg_match('/(a.)/', $w->text, $w->captures);
    var_dump($w->captures);
    $w->length = $i;
    $second->start = $i;
}
$hook = new Hook;
inspectWindow($hook, $hook);
$magic = new Magic;
inspectWindow($magic, $magic);
$alias =& $second->start;
foreach ([-1, 0, '2', PHP_INT_MAX, []] as $alias) inspectWindow($w, $second);
unset($alias, $second->start);
set_error_handler(function ($level, $message) { echo "$message\n"; });
inspectWindow($w, $second);
restore_error_handler();
function strtolower(&$s) { return $s = 'replaced'; }
for ($i = 0; $i < 3; ++$i) var_dump(strtolower($w->text), $w->text);
"#;
    FUNCTIONS_PROTECTED_TEMPORARIES, "functions/protected_temporaries.php", r#"<?php
class Pending {
    function __construct(public $id) {
        echo "new $id\n";
        if ($id === 'fail') throw new Exception($id);
    }
    function __destruct() { echo "drop $this->id\n"; }
}
function guarded($v, $fail) {
    try {
        $v = $v + 1;
        $v = $v + 1;
        $v = $v + 1;
        $v = $v + 1;
        $owner = new Pending('owner');
        $value = [$owner, new Pending($fail ? 'fail' : 'ok')];
        echo count($value), ':', $v, "\n";
        return strlen((string)$v);
    } catch (Throwable $error) {
        $s = strlen($error->getMessage());
        echo get_class($error), ':', $s, "\n";
        return $s;
    } finally {
        $n = strlen('finally');
        echo "end $n\n";
    }
}
foreach ([7, [], PHP_INT_MAX] as $v) {
    foreach ([false, true] as $fail) echo guarded($v, $fail), "\n";
}
"#;
    FUNCTIONS_RECYCLED_CALL_SLOTS, "functions/recycled_call_slots.php", r#"<?php
// Pending, suspended and reentrant calls must each own their arguments.
function readSlots($first, $second = 'default') {
    if ($second === 'set') {
        $local = $first;
    }
    return [$first, $second, $local ?? null, func_num_args()];
}
class SlotWitness {
    function __construct(public string $id) {}
    function __destruct() {
        echo 'drop ', $this->id, ' ', json_encode(readSlots('during')), "\n";
    }
}
function failSend() { throw new Exception('send'); }
function parkSlots($id, $value) {
    $local = new SlotWitness($id);
    Fiber::suspend(readSlots($value, 'set'));
    return readSlots($value);
}
for ($i = 0; $i < 3; ++$i) {
    $fiber = new Fiber(fn() => parkSlots("park$i", $i));
    echo json_encode($fiber->start()), "\n";
    try {
        readSlots(new SlotWitness("pending$i"), failSend());
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
    echo json_encode(readSlots(readSlots($i, 'set'), readSlots($i))), "\n";
    echo json_encode(readSlots($i, 'extra', new SlotWitness("extra$i"))), "\n";
    $fiber->resume();
    echo json_encode($fiber->getReturn()), "\n";
}
"#;
    FUNCTIONS_REFERENCE_LOCATION_REENTRY, "functions/reference_location_reentry.php", r#"<?php
// Reference-owned locations must release borrows before PHP reentry.
class ReferenceLocationHolder {
    public array $items = [];
}
$holder = new ReferenceLocationHolder;
$alias =& $holder->items;
set_error_handler(static function (int $level, string $message) use (&$alias): bool {
    echo $message, "\n";
    var_dump($alias);
    $alias = ['handler' => 11];
    gc_collect_cycles();
    return true;
});
$alias[1.5] = 23;
restore_error_handler();
var_dump($holder->items, $alias);

$text = 'start';
$textAlias =& $text;
set_error_handler(static function (int $level, string $message) use (&$textAlias): bool {
    echo $message, "\n";
    $textAlias = 'replacement';
    gc_collect_cycles();
    return true;
});
$textAlias .= [];
restore_error_handler();
var_dump($text, $textAlias);

class ReferenceLocationCleanup {
    public function __construct(private Closure $cleanup) {}
    public function __destruct() { ($this->cleanup)(); }
}
$target = null;
$targetAlias =& $target;
$targetAlias = new ReferenceLocationCleanup(static function () use (&$target): void {
    var_dump($target);
    $target = 'cleanup';
});
$targetAlias = 'replacement';
var_dump($target, $targetAlias);
"#;
    FUNCTIONS_RESOLVED_BUILTIN_PATHS, "functions/resolved_builtin_paths.php", r#"<?php
namespace Predicates {
    function matches($v) {
        return [is_array($v), is_string($v), is_null($v), is_bool($v), is_int($v),
            is_float($v), is_object($v), is_scalar($v)];
    }
    foreach ([[], [], [], null, false, true, 1, 1.5, "0", new \stdClass, fopen('php://memory', 'r')] as $v) {
        echo json_encode(matches($v)), "\n";
    }
    $alias =& $v;
    $alias = ["changed"];
    echo json_encode(matches($v)), "\n";
    function undefinedLocal($defined) {
        if ($defined) $x = [];
        return is_array($x);
    }
    set_error_handler(function ($level, $message) { echo $message, "\n"; });
    foreach ([true, true, true, false] as $defined) var_dump(undefinedLocal($defined));
    restore_error_handler();
}
namespace Custom {
    function is_array($value) { return "custom"; }
    function identify($value) { return is_array($value); }
    for ($i = 0; $i < 5; $i++) var_dump(identify([]));
}
namespace {
    class Window {
        public $text = "abc\0dxy";
        public $offset = 0;
        function scan($mask) {
            return [
                strspn($this->text, $mask, $this->offset, 3),
                strcspn($this->text, "\0", $this->offset),
                strpos($this->text, "d", $this->offset),
            ];
        }
        function __get($key) { echo "get ", $key, "\n"; return "dc"; }
    }
    $w = new Window;
    foreach ([0, 0, 1, -2, 7, 8] as $offset) {
        $w->offset = $offset;
        try { var_dump($w->scan("abc")); }
        catch (ValueError $e) { echo $e->getMessage(), "\n"; }
    }
    $w->offset = 0;
    $text =& $w->text;
    $text = "dddd";
    var_dump($w->scan("d"));
    unset($w->text);
    var_dump($w->scan("d"));
}
"#;
    FUNCTIONS_RESOLVED_NAMESPACE_BUILTIN, "functions/resolved_namespace_builtin.php", r#"<?php
// A namespaced call first probes the namespace and then falls back to the
// global builtin.  Keep this hot loop here so the resolved-call fast path is
// exercised without changing observable fallback or shadowing semantics.
namespace Perf\Probe;

$values = ["12", "12.5", "nope", 7, null, true];
$counts = [0, 0];
for ($i = 0; $i < 2000; $i++) {
    foreach ($values as $value) {
        $counts[(int) is_numeric($value)]++;
    }
}
echo $counts[0], ":", $counts[1], "\n";

namespace Perf\Shadow;
function is_numeric($value) { return "shadow"; }
echo is_numeric("12"), "\n";
"#;
    FUNCTIONS_RESOLVED_PREFIX_GUARDS, "functions/resolved_prefix_guards.php", r#"<?php
function hit($a, $k) {
    if (is_array($a) && array_key_exists($k, $a)) return $a[$k];
    echo "fallback ", func_num_args(), "\n";
    return 'missing';
}
function reference(&$a, $k) {
    if (is_array($a) && array_key_exists($k, $a)) return $a[$k];
    $a = ['changed'];
    return 'changed';
}
function mark($v) { echo "key\n"; return $v; }
final class GuardedQueue {
    public array $items = [];
    public function read() {
        if (!$this->items) return false;
        return array_shift($this->items);
    }
    public static function fetch($a, $k) {
        if (is_array($a) && array_key_exists($k, $a)) return $a[$k];
        return 'absent';
    }
}
class BaseQueue {
    public $items = [];
    public function read() { if (!$this->items) return false; return true; }
}
class Replacement extends BaseQueue { public function read() { return 'override'; } }
class Hooked {
    public array $items { get { echo "get\n"; return []; } }
    final public function read() { if (!$this->items) return false; return true; }
}
$target = 7;
$values = ['present' => 3, 'ref' => &$target, 'nil' => null, 2 => 'two'];
foreach (['present', 'nil', 'ref', '2', 2, 'missing', 'present'] as $key) {
    var_dump(hit($values, $key), GuardedQueue::fetch($values, $key));
}
echo hit(k: mark('present'), a: $values), "\n";
echo hit(...[$values, 'present']), "\n";
echo hit($values, 'missing', 3), "\n";
var_dump(reference($values, 'missing'), $values);
$q = new GuardedQueue;
foreach ([$q, $q, new BaseQueue, new Replacement, new Hooked, new Hooked] as $obj) {
    var_dump($obj->read());
}
$q->items[] = 'next';
var_dump($q->read(), $q->read());

function with_default($a, $k) {
    if (is_array($a) && array_key_exists($k, $a)) return $a[$k];
    return 'default';
}
$target = 9;
$values = ['nil' => null, 'ref' => &$target, 'owner' => new stdClass, 0 => false];
foreach (['none', 'nil', 'ref', 'owner', '0', 'none'] as $key) {
    echo json_encode(with_default($values, $key)), "\n";
}
try {
    with_default($values, []);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
"#;
    FUNCTIONS_RETURN_ARGUMENT, "functions/return_argument.php", r#"<?php
function produceArg($v) { return $v; }
function addArgs($a, $b) { return $a + $b; }
function gatherArgs($first, $second, ...$rest) {
    return [$first, $second, $rest, func_get_args()];
}
function &sharedArg() {
    static $value = 41;
    return $value;
}
function changeArg(&$value) {
    $value = 'changed';
}
function stopArg() { throw new Exception('stopped'); }
class ArgumentWitness {
    function __construct(public $name) {}
    function __destruct() { echo 'drop ', $this->name, "\n"; }
}
class ArgumentReceiver {
    function __call($name, $args) { return [$name, $args]; }
    function pair($first, $second) { return [$first, $second]; }
}
function witnessArg($name) { return new ArgumentWitness($name); }
function passArgs($receiver) {
    $dynamic = 'gatherArgs';
    $closure = fn($i) => $i + 1;
    $sum = 0;
    for ($i = 0; $i < 2049; ++$i) {
        $sum += addArgs(addArgs($i, 1), addArgs($i, 2));
    }
    var_dump($sum);
    var_dump($dynamic(produceArg(1), $closure(2), ...[4], tail: produceArg(5)));
    var_dump(gatherArgs(second: produceArg(2), first: produceArg(1)));
    var_dump($receiver->pair(produceArg('a'), produceArg(['b'])));
    var_dump(produceArg($receiver->magic(produceArg(5), extra: produceArg(6))));
    var_dump(strlen(produceArg('bytes')));
    $copy = gatherArgs(sharedArg(), produceArg(null));
    changeArg(sharedArg());
    var_dump($copy, sharedArg());
    set_error_handler(function ($level, $message) {
        echo $message, "\n";
        var_dump(addArgs(produceArg(3), produceArg(7)));
        return true;
    });
    changeArg(witnessArg('temporary'));
    restore_error_handler();
    try {
        gatherArgs(witnessArg('first'), stopArg(), witnessArg('skipped'));
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
passArgs(new ArgumentReceiver);
$fiber = new Fiber(fn() => gatherArgs(produceArg('one'), produceArg(Fiber::suspend('pause'))));
var_dump($fiber->start());
$fiber->resume('two');
var_dump($fiber->getReturn());
"#;
    FUNCTIONS_RETURN_ASSIGNMENT, "functions/return_assignment.php", r#"<?php
function relayValue($v) { return $v; }
function &relayReference(&$v) { return $v; }
function makeValue($v) { return ['item' => $v]; }
function fallibleValue($v) {
    if ($v < 0) throw new Exception("stopped");
    return $v + 10;
}
class ReturnWitness {
    function __construct(public $what) {}
    function __destruct() { echo "drop $this->what\n"; }
}
function withWitness($x) {
    $guard = new ReturnWitness('callee');
    return makeValue($x);
}
function collectValues($x) {
    $result = new ReturnWitness('caller');
    $result = withWitness($x);
    var_dump($result);
    $copy = $result;
    $result = relayValue($result);
    $result['item'] = 7;
    var_dump($copy, $result);
    $target =& $alias;
    $target = fallibleValue($x);
    $source = 19;
    $copy = relayReference($source);
    $linked =& relayReference($source);
    $source = 23;
    var_dump($copy, $linked, $alias);
    try {
        $target = fallibleValue(-1);
    } catch (Exception $e) {
        var_dump($e->getMessage(), $alias);
    }
    $a = $b = relayValue('chain');
    $call = 'makeValue';
    $result = $call($a);
    var_dump($result, $b);
}
collectValues(2);
function receiveYield($input) {
    $v = relayValue($input);
    yield $v;
    $v = makeValue($v);
    yield $v;
}
var_dump(iterator_to_array(receiveYield(13)));
$f = new Fiber(function () {
    $v = relayValue(Fiber::suspend('pause'));
    $v = makeValue($v);
    return $v;
});
var_dump($f->start());
$f->resume('resumed');
var_dump($f->getReturn());
"#;
    FUNCTIONS_RETURN_CONVERSION_EXCEPTION, "functions/return_conversion_exception.php", r#"<?php
function receiveInt(int $n): int { return $n; }
function returnInt($n): int { return $n; }
function returnText($n): string { return $n; }
class FailedCast {
    public function __toString(): string {
        throw new RuntimeException('cast');
    }
}
function showChain(Throwable $t) {
    do {
        echo get_class($t), ' ', $t->getMessage(), ' at ', $t->getLine(), "\n";
    } while ($t = $t->getPrevious());
}
set_error_handler(function ($level) {
    echo $level, ' ', debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1]['function'], "\n";
    throw new RuntimeException('conversion');
});
foreach (['7', '3.5', 2.5, '42', '3.5'] as $n) {
    try { var_dump(receiveInt($n)); } catch (Throwable $t) { showChain($t); }
    try { var_dump(returnInt($n)); } catch (Throwable $t) { showChain($t); }
}
restore_error_handler();
foreach (['ok', new FailedCast, 'again', new FailedCast] as $x) {
    try { var_dump(returnText($x)); } catch (Throwable $t) { showChain($t); }
}
"#;
    FUNCTIONS_RETURN_LOCAL_TRANSITIONS, "functions/return_local_transitions.php", r#"<?php
// The same return site sees an empty local, a shared array, an object
// requiring a destructor, and a referenced local whose writes must be visible.
class LocalRelease {
    public function __construct(private string $id, private bool $fail = false) {}
    public function __destruct() {
        echo 'drop ', $this->id, ' ', implode('>', array_column(debug_backtrace(2), 'function')), "\n";
        if ($this->fail) throw new RuntimeException('drop failed');
    }
}
function returnLocalValue($i) {
    if ($i === 4) throw new RuntimeException('no value');
    return ['i' => $i];
}
function localTransitions() {
    foreach (range(0, 6) as $i) {
        if ($i === 1) $copy = $dst;
        if ($i === 2 || $i === 3) $dst = new LocalRelease("old$i", $i === 3);
        if ($i === 5) $alias =& $dst;
        try {
            $dst = returnLocalValue($i);
        } catch (Throwable $e) {
            echo $e->getMessage(), "\n";
        } finally {
            echo json_encode([$dst, $copy ?? null, $alias ?? null]), "\n";
        }
    }
    $other = $dst = returnLocalValue(7);
    $other['i'] = 8;
    echo json_encode([$dst, $alias, $other]), "\n";
}
localTransitions();
"#;
    FUNCTIONS_STACK_ARGUMENT_RESERVATIONS, "functions/stack_argument_reservations.php", r#"<?php
function reservedRow($id, $value = 'none', $tail = null) {
    if ($value === 'local') $seen = $id;
    return [$id, $value, $tail, $seen ?? null, func_get_args()];
}
function reservedSingle($v) { return func_get_args(); }
function reservedFail() { throw new Exception('stop'); }
function reservedRef(&$a, $b) { $a .= $b; }
function reservedSuspend($id) {
    return reservedRow($id, Fiber::suspend("paused $id"), tail: $id . '!');
}
class ReservedOwner {
    function __construct(public $id) {}
    function __destruct() {
        echo 'release ', $this->id, ' ', json_encode(reservedRow('again')), "\n";
    }
}
class ReservedMagic {
    function __call($name, $args) { return [$name, $args]; }
}
$first = new Fiber(fn() => reservedSuspend('a'));
$second = new Fiber(fn() => reservedSuspend('b'));
echo $first->start(), "\n", $second->start(), "\n";
$first->resume('local');
echo json_encode($first->getReturn()), "\n";
foreach ([0, 1, 2] as $i) {
    try {
        reservedRow(new ReservedOwner($i), reservedFail());
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
    $args = range($i, 24);
    echo json_encode(reservedSingle($i + 1, ...$args)), "\n";
    echo json_encode(reservedRow($i + 1, tail: $i)), "\n";
    echo json_encode(reservedRow('outer', reservedRow('inner', 'local'))), "\n";
    echo json_encode((new ReservedMagic)->forward($i, $i + 1, flag: true)), "\n";
    $name = 'begin';
    reservedRef($name, strtoupper($name));
    echo $name, "\n";
}
$second->resume('finish');
echo json_encode($second->getReturn()), "\n";

function reservedAdd($a, $b) { return $a + $b; }
function reservedSubtract($a, $b) { return $a - $b; }
function switchReserved(&$name) {
    $name = 'reservedSubtract';
    return 3;
}
function resolveReserved($name) {
    $first = $name(9, switchReserved($name));
    return [$first, $name(9, 3)];
}
foreach (['reservedAdd', 'reservedSubtract', '\\RESERVEDADD', 'reservedAdd'] as $name) {
    var_dump(resolveReserved($name));
}
"#;
    FUNCTIONS_STRLEN_OPCODE, "functions/strlen_opcode.php", r#"<?php
namespace {
    function &strlen_reference() {
        static $value = "a\0\xc3\xa9";
        return $value;
    }
    $reference =& strlen_reference();
    var_dump(strlen($reference), strlen(strlen_reference()), strlen("a\0b"));
    var_dump(strlen([ 'key' => $reference ]['key']), strlen(42), strlen(false));
    var_dump(strlen(string: $reference), strlen(...[$reference]), strlen(...)($reference));

    class LengthText {
        public function __toString(): string {
            echo implode(',', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
            debug_zval_dump($this);
            return "text";
        }
        public function __destruct() { echo "destroyed\n"; }
    }
    $object = new LengthText;
    var_dump(strlen($object), strlen(new LengthText));
    unset($object);
    try {
        strlen([]);
    } catch (\TypeError $e) {
        var_dump($e->getMessage(), count($e->getTrace()));
    }

    set_error_handler(function ($level, $message, $file, $line) {
        echo $level, ':', $message, ':', $line, "\n";
        return true;
    });
    var_dump(strlen(
        $undefined
    ));
    restore_error_handler();
    try {
        eval('declare(strict_types=1); strlen(42);');
    } catch (\TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}

namespace LengthExample {
    use function strlen as byte_length;
    function strlen($value) { return 'namespace'; }
    var_dump(strlen('abc'), \strlen('abc'), byte_length('abc'));
}
"#;
    FUNCTIONS_TEMPORARY_BRANCH_ORDER, "functions/temporary_branch_order.php", r#"<?php
class Token {
    function __destruct() { echo "drop\n"; }
}
function batch() { return [new Token]; }
function checkBranches() {
    for ($i = 0; $i < 5; $i++) {
        if (batch()) echo "branch\n";
        batch() && print "and\n";
        batch() || print "or\n";
    }
    $n = 0;
    do {
        echo "loop\n";
    } while (++$n < 4 && batch());
    echo "end\n";
}
checkBranches();
"#;
    FUNCTIONS_TYPE_PREDICATE_OPCODES, "functions/type_predicate_opcodes.php", r#"<?php
namespace {
    use function is_array as array_test;
    foreach ([null, false, true, 0, 3.5, '', 'x', [], [1], new \stdClass] as $value) {
        var_dump([is_null($value), is_bool($value), is_int($value), is_long($value),
            is_integer($value), is_float($value), is_double($value), is_string($value),
            is_array($value), is_object($value), is_resource($value), is_scalar($value)]);
    }
    $reference =& $value;
    var_dump(is_object($reference), array_test([]), is_array(value: []), is_array(...[[]]));
    function &reference_value() { global $reference; return $reference; }
    var_dump(is_object(reference_value()));
    $stream = fopen('php://memory', 'r+');
    var_dump(is_resource($stream));
    fclose($stream);
    var_dump(is_resource($stream));
    class TypeProbe {
        public function __destruct() { echo "temporary destroyed\n"; }
    }
    var_dump(is_object(new TypeProbe));
    set_error_handler(function ($code, $message, $file, $line) {
        echo $message, ' @ ', $line, "\n";
    });
    var_dump(is_null(
        $missing
    ));
    set_error_handler(function ($code, $message) { throw new \Exception($message); });
    try { var_dump(is_string($another_missing)); }
    catch (\Exception $e) { echo $e->getMessage(), "\n"; }
    restore_error_handler();
    restore_error_handler();
    foreach ([[], [1, 2]] as $arguments) {
        try { is_array(...$arguments); }
        catch (\ArgumentCountError $e) { echo $e->getMessage(), "\n"; }
    }
}
namespace Shadow {
    use function is_array as native_array;
    function is_array($value) { return 'shadow'; }
    var_dump(is_array([]), \is_array([]), native_array([]));
}
namespace CachedPredicate {
    function check($value) {
        return [is_null($value), is_bool($value), is_int($value), is_integer($value),
            is_long($value), is_float($value), is_double($value), is_string($value),
            is_array($value), is_object($value), is_scalar($value)];
    }
    function checkRef(&$value) {
        return [is_null($value), is_string($value), is_array($value)];
    }
    $stream = fopen('php://memory', 'r+');
    foreach ([null, true, 7, 1.25, 's', [], new \stdClass, $stream] as $value) {
        echo json_encode([check($value), checkRef($value)]), "\n";
    }
    fclose($stream);
    echo json_encode(check($stream)), "\n";

    function firstSite($value) { return is_array($value); }
    var_dump(firstSite([]));
    if (true) {
        function is_array($value) { return 'late'; }
    }
    var_dump(firstSite([]), is_array([]), check([]));
    for ($i = 0; $i < 3; ++$i) {
        var_dump(is_array($i), is_int(value: $i), is_string(...['s']));
        is_null($i);
    }
}
"#;
    FUNCTIONS_TYPED_CALL_VALUES, "functions/typed_call_values.php", r#"<?php
interface TypedMarker {}
class TypedInput implements TypedMarker {
    public function __construct(public $value) {}
    public function read(): TypedMarker|int|false|null { return $this->value; }
    public function set(TypedMarker|int|false|null $v): TypedMarker {
        $this->value = $v;
        return $this;
    }
}
class TypedOther implements TypedMarker {}
function typedRoundTrip(TypedMarker|int|false|null $value): TypedMarker|int|false|null {
    return $value;
}
function typedHole(int $first = 1, ?TypedMarker $item = null, true $last = true) {
    return [$first, $item === null, $last];
}
function typedReference(int|TypedMarker &$v): int|TypedMarker { return $v; }
function typedWiden(float $v): float { return $v; }
function typedCallable(callable|int $cb) { return is_int($cb) ? $cb : $cb(); }
function typedStrictFailure($v): false|TypedMarker { return $v; }
function typedLabel($v) { return is_object($v) ? get_class($v) : $v; }

$row = new TypedInput(null);
foreach ([1, false, null, new TypedOther, '17', new TypedInput(2), 0, new TypedOther] as $value) {
    $same = $row->set($value) === $row;
    var_dump($same, typedLabel($row->read()), typedLabel(typedRoundTrip($value)));
}
var_dump(typedHole(last: true), typedHole(item: $row), typedWiden(7));
$x = '34';
var_dump(typedReference($x), $x);
var_dump(typedCallable(5), typedCallable(static fn() => 'called'));
foreach ([[], new stdClass, new TypedOther, new stdClass] as $value) {
    try {
        var_dump(typedLabel(typedRoundTrip($value)));
    } catch (TypeError $e) {
        echo get_class($e), " argument\n";
    }
    try {
        var_dump(typedLabel(typedStrictFailure($value)));
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
"#;
    FUNCTIONS_UNPACK_ARGUMENT_ALIASES, "functions/unpack_argument_aliases.php", r#"<?php
function prefixMixed($a, &$b, $c = 9) {
    $b += $a;
    return $b + $c;
}
function invokeMixed($fn, $i) {
    $v = 2;
    $named = $fn(b: $v, a: $i);
    $unpacked = $fn(...[$i, &$v]);
    $mixed = $fn($i, ...['b' => &$v], c: 4);
    return [$named, $unpacked, $mixed, $v];
}
for ($i = 0; $i < 300; ++$i) {
    $last = invokeMixed('prefixMixed', $i);
}
var_dump($last);

function unpackSparse($a, &$b) {
    $b += $a;
    return $b;
}
function unpackValues($a, $b) {
    $b += $a;
    return $b;
}
$sparse = [3, 42, 7];
unset($sparse[1]);
$copy = $sparse;
var_dump(unpackValues(...$sparse), unpackSparse(...$sparse), $sparse, $copy);

$named = ['a' => 4, 'unused' => 0, 'b' => 6];
unset($named['unused']);
$alias =& $named;
var_dump(unpackSparse(...$alias), $named);

$value = 8;
$list = [5, &$value];
var_dump(unpackValues(...$list), $value, unpackValues(...[5, &$value]), $value);
var_dump(unpackSparse(...$list), $value, unpackSparse(...[5, &$value]), $value);
"#;
    FUNCTIONS_VARIABLE_ARRAY_KEYS, "functions/variable_array_keys.php", r#"<?php
function readKey($row, $key) {
    $found = array_key_exists($key, $row);
    return [$found, $row[$key] ?? 'absent', $found ? $row[$key] : 'missing'];
}
$row = ['first' => 1, 'gap' => 2, 'next' => null, "a\0b" => [3], '07' => 'leading', 7 => 'int', -3 => 'negative'];
unset($row['gap']);
foreach (['first','first','first','first','next','gap',"a\0b",'07','7',7,'-3',-3,'missing'] as $key) {
    var_dump(readKey($row, $key));
}
$copy = $row;
$alias =& $row['first'];
$alias = 'updated';
var_dump(readKey($row, 'first'), readKey($copy, 'first'));
foreach ($row as $key => $value) echo bin2hex((string)$key), "\n";
"#;
    FUNCTIONS_VARIADIC_STORAGE, "functions/variadic_storage.php", r#"<?php
function snapshot(...$values) {
    $copy = $values;
    $values[0] = 'changed';
    $args = func_get_args();
    $trace = debug_backtrace(0, 1)[0]['args'];
    return [$copy, $args, $trace, $values, func_num_args()];
}
function withPrefix($head, ...$tail) {
    $tail[] = 'added';
    return [$head, $tail, func_get_args()];
}
function aliasTail(&...$tail) {
    $tail[0] += 3;
    return [$tail, func_get_args()];
}
function integerTail(int ...$tail) {
    return [$tail, func_get_args(), debug_backtrace(0, 1)[0]['args']];
}
function suspendedTail(...$tail) {
    yield $tail;
    $tail[0] = 100;
    yield [$tail, func_get_args()];
}

$x = 7;
$list = [&$x, 'str', null, false, ['nested']];
var_dump(snapshot(), snapshot(...$list), $x);
var_dump(withPrefix(11, ...$list), aliasTail(...$list), $x);
var_dump(snapshot(...[1], ...[2, 3], ...['label' => 4]));
var_dump(integerTail(...['42', 5]), integerTail(...['9', 'label' => '11']));
try {
    integerTail(...[1, 2, []]);
} catch (TypeError $e) {
    echo explode(', called in ', $e->getMessage())[0], "\n";
}
try {
    integerTail(1, 2, other: 3, invalid: []);
} catch (TypeError $e) {
    echo explode(', called in ', $e->getMessage())[0], "\n";
}
foreach ([1, 8, 32, 255, 256, 513] as $width) {
    $input = range(1, $width);
    [$copy, $args, $trace, $edited, $n] = snapshot(...$input);
    var_dump($copy === $input, $args === $input, $trace === $input, $edited[0], $n);
}
$owner = new stdClass;
$weak = WeakReference::create($owner);
$generator = suspendedTail($owner, 2);
unset($owner);
var_dump($generator->current()[0] === $weak->get());
$generator->next();
var_dump($generator->current()[1][0] === $weak->get());
unset($generator);
var_dump($weak->get());
"#;
    FUNCTIONS_VERIFIED_RETURN_SOURCES, "functions/verified_return_sources.php", r#"<?php
class ResultItem {
    public function __construct(public string $name) {}
    public function __destruct() { echo "release $this->name\n"; }
}
function fromTemporary($name): ResultItem { return new ResultItem($name); }
function fromLocal($name): ResultItem { $item = new ResultItem($name); return $item; }
function fromLiteral(): string { return 'literal'; }
function fromArray($name): array { return [new ResultItem($name)]; }
function asInteger($value): int { return $value; }
function withCleanup($n): array {
    $value = [$n];
    try {
        return $value;
    } finally {
        $value[0] = -1;
        echo "finally\n";
    }
}
function receiveValues(int $a, int $b = 5, string $c = 'text'): int {
    return $a + $b + strlen($c);
}
function &returnLink(&$value): int { return $value; }
function &sharedResult(): int {
    static $value = 7;
    return $value;
}
function incrementResult(int &$value): void { ++$value; }
function forwardResult(int $n): int { return asInteger($n); }
function exerciseReturns() {
    for ($i = 0; $i < 4; ++$i) {
        $result = fromTemporary("a$i");
        $result = fromLocal("b$i");
        echo $result->name, ' ', fromLiteral(), "\n";
        unset($result);
        fromArray("array$i");
        var_dump(asInteger("88"), forwardResult($i), withCleanup($i));
        $x = 6;
        $ref =& returnLink($x);
        $ref = $i;
        incrementResult(sharedResult());
        var_dump(sharedResult());
        var_dump($x, receiveValues(3), receiveValues(3, '2'), receiveValues(3, c: 'xx'));
        try {
            receiveValues(1, 2, []);
        } catch (TypeError $e) {
            echo $e->getMessage(), "\n";
        }
        try {
            asInteger([]);
        } catch (TypeError $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
exerciseReturns();

function rawResult($v) { return $v; }
function checkedResult($v): int { return rawResult($v); }
function relayResult($v): int { return checkedResult($v); }
function nestedResult($v) { return relayResult($v); }
function valueFromReference(&$v) { return returnLink($v); }
function relayItem($name): ResultItem { return fromTemporary($name); }
function nestedItem($name): ResultItem { return relayItem($name); }
foreach ([12, '23', [], 45] as $input) {
    try {
        var_dump(nestedResult($input));
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
$source = 42;
$copy = valueFromReference($source);
++$source;
var_dump($copy, $source);
nestedItem('discard');
$item = nestedItem('keep');
echo $item->name, "\n";
unset($item);
"#;
    FUNCTIONS_WIDE_POSITIONAL_ARGS, "functions/wide_positional_args.php", r#"<?php
// Place the first reference, coercion and default on both sides of 255.
function makeWideReceiver($width, $suffix, $body) {
    $params = [];
    for ($i = 0; $i < $width; ++$i) $params[] = '$p' . $i;
    $params[] = $suffix;
    return eval('return static function (' . implode(',', $params) . ') {' . $body . '};');
}
function wideTail(...$values) {
    return [count($values), $values[0], $values[count($values) - 1], func_num_args()];
}
foreach ([254, 255, 256, 257, 512] as $width) {
    $list = range(1, $width);
    $typed = makeWideReceiver($width, 'int $last = 73',
        'return [$p0, $last, func_num_args()];');
    $ref = makeWideReceiver($width, '&$last',
        '$last += $p0; return [$last, func_num_args()];');
    $refs = makeWideReceiver($width, '&...$tail',
        '$tail[0] += 10; $tail[1] += 20; return count($tail);');
    $args = [...$list, '42'];
    $copy = $args;
    var_dump($typed(...$list), $typed(...$args), $typed(...$list, last: '91'));
    var_dump($ref(...$args), $args[$width], $copy[$width]);
    $args[] = 30;
    var_dump($refs(...$args), array_slice($args, -2));
    $last = 99;
    $list[] =& $last;
    $first = array_slice($list, 0, 3);
    $rest = array_slice($list, 3);
    var_dump(wideTail(...$list), wideTail(...$first, ...$rest), $last);
}
"#;
    GC_COLLECTION_IDENTITY, "gc/collection_identity.php", r#"<?php
class CollectionLink {
    public $next;
    public $values;
}
class CollectionFinalizer extends CollectionLink {
    public function __destruct() {
        global $replacement, $map, $snapshot, $shared;
        echo "finalize\n";
        var_dump(gc_collect_cycles());
        $shared[0] = 7;
        $replacement = new CollectionLink;
        $replacement->next = $replacement;
        $replacement->values =& $shared;
        $map[$replacement] = [$replacement, $snapshot];
        unset($this->next, $this->values);
    }
}

// The back edge and the array both lead to previously visited nodes.
function chain($length) {
    $head = $tail = new CollectionLink;
    for ($i = 1; $i < $length; ++$i) {
        $tail = $tail->next = new CollectionLink;
    }
    $tail->next = $head;
    $tail->values = [$head, $tail];
    return WeakReference::create($tail);
}
foreach ([1, 53, 1025] as $length) {
    $weak = chain($length);
    gc_collect_cycles();
    var_dump($weak->get() === null);
}

// Repeated edges each own a reference. Keep the graph live for one scan.
foreach ([1, 3, 256] as $copies) {
    $left = new CollectionLink;
    $right = new CollectionLink;
    $left->values = array_fill(0, $copies, $right);
    $right->next = $left;
    $watch = WeakReference::create($left);
    unset($left);
    gc_collect_cycles();
    var_dump($right->next === $watch->get(), count($right->next->values));
    unset($right);
    gc_collect_cycles();
    var_dump($watch->get() === null);
}

for ($i = 0; $i < 3; ++$i) {
    $map = new WeakMap;
    $snapshot = $shared = [$i];
    $a = new CollectionFinalizer;
    $a->next = $a;
    $a->values =& $shared;
    $weak = WeakReference::create($a);
    $ring = chain(20);
    $ref = [];
    $ref['self'] =& $ref;
    unset($ref, $a);
    gc_collect_cycles();
    var_dump($weak->get() === null, $ring->get() === null);
    var_dump($snapshot, $replacement->values, $map[$replacement][1]);
    $observer = WeakReference::create($replacement);
    unset($replacement);
    gc_collect_cycles();
    var_dump($observer->get() === null, count($map));
    unset($map, $shared);
}
"#;
    GC_COLLECTOR_ARRAY_REENTRY, "gc/collector_array_reentry.php", r#"<?php
// GC graph bookkeeping must not affect a live shared array when a collected
// owner mutates it during destruction and a by-reference foreach is active.
$shared = [1, 2];
class CollectorArrayOwner {
    public $cycle;
    public $shared;
    public function __construct(&$shared) {
        $this->cycle = $this;
        $this->shared =& $shared;
    }
    public function __destruct() {
        global $shared;
        echo "destructor\n";
        $shared[] = 3;
        unset($shared[0]);
        $shared[1] += 10;
        var_dump($shared);
    }
}
$owner = new CollectorArrayOwner($shared);
unset($owner);
$first = true;
foreach ($shared as &$entry) {
    echo "visit ", $entry, "\n";
    if ($first) {
        $first = false;
        var_dump(gc_collect_cycles());
    }
}
unset($entry);
var_dump($shared);
"#;
    GC_FOREACH_REFERENCE_CACHE_UNWIND, "gc/foreach_reference_cache_unwind.php", r#"<?php
class CacheWatch {
    public ?CacheWatch $link = null;
    public string $name;

    public function __construct(string $name) { $this->name = $name; }
    public function __destruct() { echo "drop ", $this->name, "\n"; }
}

$values = [1, 2, 3, 4];
array_splice($values, 2, 1, [8, 9]);
for ($i = 0; $i < 4; ++$i) {
    foreach ($values as $value) break;
}

$owner = new CacheWatch('owner');
$owner->link = $owner;
$weak = WeakReference::create($owner);

try {
    try {
        throw new Exception('unwind');
    } finally {
        foreach ($values as &$value) {
            $value =& $owner;
            $values[0] =& $value;
            break;
        }
        unset($value);
    }
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}

unset($owner);
gc_collect_cycles();
echo $weak->get() !== null ? "held\n" : "lost\n";

foreach ($values as $value) {
    echo "early\n";
    break;
}
gc_collect_cycles();
echo $weak->get() !== null ? "held\n" : "lost\n";

$weak->get()->link = null;
$values[0] = null;
unset($value, $owner, $values);
gc_collect_cycles();
var_dump($weak->get() === null);
"#;
    GC_FOREACH_REFERENCE_OBSERVERS, "gc/foreach_reference_observers.php", r#"<?php
// Observable roots and destruction while arrays are being traversed.
class Watch {
    public function __construct(public string $name, public mixed $link = null) {}
    public function __destruct() { echo "D:", $this->name, "\n"; }
}

echo "shared\n";
$source = [new Watch('shared')];
$copy = $source;
foreach ($source as &$item) { echo $item->name, "\n"; $item = new Watch('replacement'); break; }
unset($item);
echo $copy[0]->name, "\n";

echo "nested\n";
$ring = [];
$ring['self'] =& $ring;
$ring['watch'] = new Watch('ring');
$weak = WeakReference::create($ring['watch']);
foreach ($ring as $key => $value) { gc_collect_cycles(); echo $key, "\n"; if ($key === 'watch') break; }
unset($ring, $value);
gc_collect_cycles();
var_dump($weak->get() === null);

echo "throw\n";
try {
    $a = [new Watch('throw')];
    foreach ($a as &$v) { throw new Exception('x'); }
} catch (Exception $e) { echo $e->getMessage(), "\n"; }
unset($v, $a);

echo "fiber\n";
$f = new Fiber(function () {
    $a = [new Watch('fiber')];
    foreach ($a as $v) { Fiber::suspend($v->name); gc_collect_cycles(); }
});
echo $f->start(), "\n";
echo $f->resume(), "\n";
gc_collect_cycles();

echo "dtor\n";
$owner = new Watch('owner');
$owner->link = $owner;
$weak = WeakReference::create($owner);
foreach ([$owner] as $seen) { unset($owner); gc_collect_cycles(); echo $seen->name, "\n"; }
unset($seen);
gc_collect_cycles();
var_dump($weak->get() === null);
"#;
    GC_FOREACH_REFERENCE_ROOTS, "gc/foreach_reference_roots.php", r#"<?php
function readFirst($values) {
    foreach ($values as $value) return $value;
}
function checkRoot($op) {
    $a = range(1, 64);
    unset($a[3]);
    for ($i = 0; $i < 4; $i++) {
        foreach ($a as $v) break;
        if (readFirst($a) !== 1) throw new Exception('first');
    }
    $copy = $a;
    $target = 0;
    switch ($op) {
        case 'insert': $a['ref'] =& $target; break;
        case 'replace': $a[45] =& $target; break;
        case 'foreach':
            foreach ($a as $k => &$v) {
                if ($k === 10) {
                    $target =& $v;
                    break;
                }
            }
            unset($v);
            break;
        case 'splice':
            array_splice($a, 15, 2, [&$target]);
            break;
        case 'sort':
            $a[14] =& $target;
            ksort($a);
            break;
    }
    readFirst($a);
    $target = new stdClass;
    $target->self = $target;
    $weak = WeakReference::create($target);
    unset($target);
    foreach ($a as $value) {
        gc_collect_cycles();
        break;
    }
    echo $op, ' ', $weak->get() !== null ? 'alive' : 'lost', ' ', count($copy), ' ', readFirst($copy), "\n";
    unset($a);
    gc_collect_cycles();
    var_dump($weak->get() === null);
}
foreach (['insert', 'replace', 'foreach', 'splice', 'sort'] as $op) checkRoot($op);

$a = range(1, 60);
readFirst($a);
$a[] =& $a;
foreach ($a as $x) {
    gc_collect_cycles();
    break;
}
echo count($a), ' ', count($a[60]), "\n";
unset($a);
gc_collect_cycles();
"#;
    GC_FOREACH_SCALAR_OVERWRITE, "gc/foreach_scalar_overwrite.php", r#"<?php
// A scalar replacement can keep a completed scan. A new alias must invalidate it.
function firstAfterWrite($values) {
    foreach ($values as $value) return $value;
}
function replaceThenPromote($key) {
    $values = range(1, 96);
    if (is_string($key)) {
        unset($values[17]);
        $values[$key] = 0;
    }
    $first = firstAfterWrite($values);
    foreach ([3, false, 2.5, null, 8] as $scalar) {
        $values[$key] = $scalar;
        var_dump(firstAfterWrite($values), $values[$key]);
    }
    $copy = $values;
    $values[$key] = 11;
    firstAfterWrite($values);
    $alias =& $values[$key];
    $alias = new stdClass;
    $alias->self = $alias;
    $weak = WeakReference::create($alias);
    unset($alias);
    $values[2] = 44;
    $fiber = new Fiber(function () use ($values) {
        foreach ($values as $value) {
            gc_collect_cycles();
            Fiber::suspend($value);
            throw new RuntimeException('exit');
        }
    });
    var_dump($fiber->start(), $copy[$key], $first);
    unset($values);
    gc_collect_cycles();
    var_dump($weak->get() !== null);
    try {
        $fiber->resume();
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
    unset($fiber);
    gc_collect_cycles();
    var_dump($weak->get() === null, $copy[$key]);
}
replaceThenPromote(40);
replaceThenPromote('row');
"#;
    GC_GRAPH_RELEASE_ORDER, "gc/graph_release_order.php", r#"<?php
class GraphNode {
    public $next;
    public $other;
}
class GraphFinalizer extends GraphNode {
    public function __construct(private string $name) {}
    public function __destruct() {
        echo "drop $this->name\n";
        if ($this->name === 'keep') $GLOBALS['saved'] = $this->next;
    }
}
function makeCycle() {
    $a = new GraphNode;
    $b = new GraphNode;
    $c = new GraphNode;
    $a->next = $b;
    $a->other = $c;
    $b->next = $c;
    $c->next = $a;
    $c->other = $b;
    $ids = [spl_object_id($a) => 'a', spl_object_id($b) => 'b', spl_object_id($c) => 'c'];
    unset($a, $b, $c);
    echo gc_collect_cycles(), "\n";
    $keep = [];
    for ($i = 0; $i < 3; ++$i) {
        $keep[] = $node = new GraphNode;
        echo $ids[spl_object_id($node)] ?? '-', "\n";
    }
}
makeCycle();
$map = new WeakMap;
$other = new WeakMap;
$live = new GraphNode;
$dead = new GraphNode;
$dead->next = $dead;
$map[$live] = $dead;
$other[$dead] = [$live, $dead];
$weak = WeakReference::create($dead);
unset($dead);
gc_collect_cycles();
var_dump($weak->get() !== null, count($map), count($other));
unset($live);
gc_collect_cycles();
var_dump($weak->get() === null, count($map), count($other));
unset($map, $other);

$owner = new GraphFinalizer('keep');
$owner->next = $child = new GraphNode;
$child->next = $owner;
$observer = WeakReference::create($child);
$second = new GraphFinalizer('discard');
$second->next = $second;
$plain = new GraphNode;
$array = [$plain];
$plain->next =& $array;
unset($owner, $child, $second, $plain, $array);
gc_collect_cycles();
var_dump($observer->get() === $saved);
unset($saved);
gc_collect_cycles();
var_dump($observer->get() === null);
"#;
    GC_IDENTITY_READ_ROOTS, "gc/identity_read_roots.php", r#"<?php
class IdentityObject {}
$objects = [new IdentityObject, new IdentityObject, new IdentityObject];
gc_collect_cycles();
$before = gc_status()['roots'];
foreach ([0, 1, 2] as $i) {
    $number = spl_object_id($objects[$i]);
    $hash = spl_object_hash($objects[$i]);
    var_dump($hash === sprintf('%016x0000000000000000', $number));
}
var_dump(gc_status()['roots'] - $before);
$alias =& $objects[0];
gc_collect_cycles();
$before = gc_status()['roots'];
var_dump(spl_object_id($alias) === spl_object_id($objects[0]));
var_dump(gc_status()['roots'] - $before);
"#;
    GC_LEAF_METHOD_ROOTS, "gc/leaf_method_roots.php", r#"<?php
class LeafReceiver {
    public int $value = 1;
    public array $items = ['x' => 1];

    function read(): int { return $this->value; }
    function ready(): bool { return $this->value === 1; }
    function lookup($k) { return $this->items[$k] ?? 0; }
    function constant() { return 1; }
    function update($v): void { $this->value = $v; }
    function change($v): static { $this->value = $v; return $this; }
    function observe() {
        $this->read();
        gc_collect_cycles();
        $before = gc_status()['roots'];
        $this->read();
        echo 'implicit ', gc_status()['roots'] - $before, "\n";
    }
}

function observeLeaf($name) {
    $row = new LeafReceiver;
    for ($i = 0; $i < 3; $i++) {
        gc_collect_cycles();
        $before = gc_status()['roots'];
        switch ($name) {
            case 'read': $row->read(); break;
            case 'ready': $row->ready(); break;
            case 'lookup': $row->lookup('x'); break;
            case 'constant': $row->constant(); break;
            case 'update': $row->update($i); break;
            case 'change': $row->change($i); break;
        }
        echo $name, ' ', gc_status()['roots'] - $before, "\n";
    }
}
foreach (['read', 'ready', 'lookup', 'constant', 'update', 'change'] as $name) {
    observeLeaf($name);
}
(new LeafReceiver)->observe();
"#;
    GC_ROOT_BUFFER_REUSE, "gc/root_buffer_reuse.php", r#"<?php
// Exercise reference-only collections, partially populated root buffers,
// and a single object kept alive by an array cycle.
function referenceRing($size, $withObject) {
    $head = [];
    $tail =& $head;
    for ($i = 1; $i < $size; ++$i) {
        $tail['next'] = [];
        $tail =& $tail['next'];
    }
    if ($withObject) {
        $node = new stdClass;
        $tail['node'] = $node;
        $node->head =& $head;
        return WeakReference::create($node);
    }
    $tail['next'] =& $head;
    return null;
}
gc_collect_cycles();
foreach ([1, 64, 3, 129, 2, 1] as $size) {
    foreach ([false, true] as $withObject) {
        $weak = referenceRing($size, $withObject);
        $n = gc_collect_cycles();
        var_dump($n, $weak?->get() === null, gc_collect_cycles());
    }
}
// Clear the roots contributed by the two completed foreach loops.
gc_collect_cycles();
gc_disable();
for ($round = 0; $round < 3; ++$round) {
    $active = [];
    for ($i = 0; $i < 150; ++$i) {
        $node = new stdClass;
        $active[] = $node;
        unset($node);
        if ($i % 3 === 1) unset($active[$i]);
    }
    for ($i = 0; $i < 50; ++$i) referenceRing(2, false);
    var_dump(gc_status()['roots'], gc_collect_cycles(), count($active));
    unset($active);
    var_dump(gc_collect_cycles());
}
gc_enable();
"#;
    GC_SETTER_ARGUMENT_ROOTS, "gc/setter_argument_roots.php", r#"<?php
class StoredArgument {}
class ArgumentHolder {
    public ?StoredArgument $target = null;
    public $untyped;
    public function typed(StoredArgument $value): void { $this->target = $value; }
    public function plain($value): void { $this->untyped = $value; }
    public function fluent($value): self { $this->untyped = $value; return $this; }
}
function observeSetterArguments() {
    $box = new ArgumentHolder;
    for ($i = 0; $i < 4; ++$i) {
        $value = new StoredArgument;
        $box->target = null;
        $box->untyped = null;
        gc_collect_cycles();
        $before = gc_status()['roots'];
        $box->typed($value);
        echo 'typed ', gc_status()['roots'] - $before, "\n";
        gc_collect_cycles();
        $before = gc_status()['roots'];
        $box->plain($value);
        echo 'plain ', gc_status()['roots'] - $before, "\n";
        $box->untyped = null;
        gc_collect_cycles();
        $before = gc_status()['roots'];
        $same = $box->fluent($value);
        echo 'fluent ', gc_status()['roots'] - $before, "\n";
        var_dump($same === $box, $box->untyped === $value);
    }
}
observeSetterArguments();
"#;
    GC_TYPED_PROPERTY_READ_PIN, "gc/typed_property_read_pin.php", r#"<?php
// Compound assignment and inc/dec borrow a typed reference temporarily.
// Those pins must be released so the backing slot stops being a reference
// after the last PHP alias is unset.
class ReadPinCounter {
    public int $value = 0;
}
$counter = new ReadPinCounter();
$alias =& $counter->value;
$counter->value += 1;
++$counter->value;
unset($alias);
var_dump($counter);
"#;
    GENERATORS_DELEGATED_CALL_BOUNDARIES, "generators/delegated_call_boundaries.php", r#"<?php
function inspectDelegation(int $n) {
    echo $n, ' ', implode('/', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
    if ($n === 2) throw new LogicException('stop');
    return $n;
}
function delegatedValues() {
    try {
        yield 'first';
        yield inspectDelegation(1);
        $sent = yield 'again';
        yield $sent;
        yield inspectDelegation(2);
    } catch (LogicException $e) {
        yield $e->getMessage();
    } finally {
        echo "leaf cleanup\n";
    }
    return 'complete';
}
function delegateValues($inner, $level) {
    try {
        return yield from $inner;
    } finally {
        echo "cleanup $level\n";
    }
}
foreach ([1, 5, 12] as $depth) {
    $root = $leaf = delegatedValues();
    for ($i = 0; $i < $depth; ++$i) $root = delegateValues($root, $i);
    foreach ($root as $key => $value) {
        echo $key, ' ', $value, "\n";
        if ($value === 'again') {
            var_dump($root->send('sent'));
        }
    }
    var_dump($root->getReturn());
}
$shared = delegatedValues();
$a = delegateValues($shared, 20);
$b = delegateValues($shared, 21);
$a->rewind();
$b->rewind();
$a->next();
var_dump($b->current());
$b->throw(new LogicException('injected'));
var_dump($a->current());
$b->next();
$a->next();
var_dump($a->getReturn(), $b->getReturn());
"#;
    GENERATORS_DELEGATED_OBSERVERS, "generators/delegated_observers.php", r#"<?php
// Exercise observers while a delegated chain is suspended, resumed, sent to,
// and unwound by an exception.  The final section observes destruction after
// a fiber switch; output is intentionally plain for differential comparison.
function trace_leaf(array &$log): Generator
{
    $in = yield 'leaf-0';
    $log[] = 'send:' . (string)$in;
    try {
        yield 'leaf-1';
    } finally {
        $log[] = 'leaf-finally';
    }
    return 'leaf-return';
}

function trace_relay(array &$log, Generator $source): Generator
{
    try {
        $result = yield from $source;
        $log[] = 'relay-return:' . $result;
        return $result;
    } catch (Throwable $e) {
        $log[] = 'relay-throw:' . $e->getMessage();
        throw $e;
    }
}

function observer_chain(array &$log, int $depth): Generator
{
    $source = trace_leaf($log);
    for ($i = 0; $i < $depth; ++$i) $source = trace_relay($log, $source);
    yield from $source;
}

final class TraceDestructor
{
    public function __construct(private array &$events) {}
    public function __destruct() { $this->events[] = 'destructor'; }
}

function shared_observer(array &$log): void
{
    $source = trace_leaf($log);
    $a = trace_relay($log, $source);
    $b = trace_relay($log, $source);
    echo 'shared:', $a->current(), ':', $b->current(), "\n";
    $a->send('A');
    echo 'shared-valid:', $a->valid() ? '1' : '0', ':', $b->valid() ? '1' : '0', "\n";
}

$log = [];
$chain = observer_chain($log, 4);
echo 'trace:', $chain->current(), "\n";
$chain->send('x');
echo 'trace:', $chain->current(), "\n";
try {
    $chain->throw(new RuntimeException('boom'));
} catch (RuntimeException $e) {
    $log[] = 'caught:' . $e->getMessage();
}
echo 'throw-valid:', $chain->valid() ? '1' : '0', "\n";
shared_observer($log);

$events = [];
$fiber = new Fiber(function () use (&$events): void {
    $watch = new TraceDestructor($events);
    $g = observer_chain($events, 2);
    $g->rewind();
    $events[] = 'fiber:' . $g->current();
    Fiber::suspend('pause');
    $g = null;
    unset($watch);
    $events[] = 'fiber-dropped';
});
echo 'fiber:', $fiber->start(), "\n";
$fiber->resume();
echo implode(',', $log), "\n";
echo implode(',', $events), "\n";
"#;
    GENERATORS_INDIRECT_DELEGATION_CYCLE, "generators/indirect_delegation_cycle.php", r#"<?php
function cycleNode($label, &$next) {
    yield $label;
    yield from $next;
}
$a = cycleNode("a", $b);
$b = cycleNode("b", $c);
$c = cycleNode("c", $a);
var_dump($a->current(), $b->current(), $c->current());
$a->next();
$b->next();
try {
    $c->next();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#;
    GENERATORS_ITERATOR_FETCH_REENTRY, "generators/iterator_fetch_reentry.php", r#"<?php
class PausingCursor implements Iterator {
    private int $index = 0;

    public function rewind(): void { $this->index = 0; }
    public function valid(): bool { return $this->index < 3; }
    public function key(): int { return $this->index; }
    public function next(): void { ++$this->index; }
    public function current(): string {
        $suffix = Fiber::suspend($this->index);
        return "item-{$this->index}-$suffix";
    }
}

$fiber = new Fiber(function () {
    foreach (new PausingCursor as $key => $item) {
        echo $key, " ", $item, "\n";
    }
    return "done";
});
$next = $fiber->start();
while ($fiber->isSuspended()) {
    gc_collect_cycles();
    $next = $fiber->resume($next + 10);
}
echo $fiber->getReturn(), "\n";
"#;
    GENERATORS_LAZY_CALLER_CHAIN, "generators/lazy_caller_chain.php", r#"<?php
function ladder(Generator $inner, int $level): Generator {
    try {
        return yield from $inner;
    } finally {
        echo "exit $level\n";
    }
}
function leaf(int $v): Generator {
    yield $v;
    yield $v * 2;
    yield $v - 1;
    echo 'args ', json_encode(func_get_args()), "\n";
    echo 'trace ', implode(',', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
    $sent = yield 'send';
    return $sent;
}
function unrelated(): Generator {
    for ($i = 0; $i < 6; ++$i) yield $i;
}
foreach ([1, 4, 16] as $depth) {
    $root = $source = leaf(5);
    for ($i = 0; $i < $depth; ++$i) $root = ladder($root, $i);
    $other = unrelated();
    $other->rewind();
    $root->rewind();
    echo $root->current(), "\n";
    $other->next();
    $root->next();
    echo $root->current(), "\n";
    $trace = new ReflectionGenerator($root);
    echo count($trace->getTrace(DEBUG_BACKTRACE_IGNORE_ARGS)), ' ', (int)($trace->getExecutingGenerator() === $source), "\n";
    $root->next();
    echo $root->current(), "\n";
    $root->next();
    echo $root->current(), "\n";
    $root->send('done');
    echo $root->getReturn(), "\n";
}
"#;
    GENERATORS_MIXED_YIELD_RESUME, "generators/mixed_yield_resume.php", r#"<?php
function relayMixed($inner) {
    return yield from $inner;
}
function mixedFragments() {
    try {
        for ($i = 0; $i < 3; ++$i) {
            yield "expr" => $i + 1;
            yield "literal" => ":";
            yield "local" => $i;
        }
        return "end";
    } catch (Exception $e) {
        yield "caught" => $e->getMessage();
        yield "tail" => "done";
        return "caught";
    } finally {
        echo "closed\n";
    }
}
foreach ([0, 6, 12] as $depth) {
    $leaf = mixedFragments();
    $stream = $leaf;
    for ($i = 0; $i < $depth; ++$i) $stream = relayMixed($stream);
    foreach ($stream as $k => $v) {
        var_dump($k, $v, $leaf->current(), $stream->key());
        if ($k === "literal" && $leaf->current() === ":" && $depth === 6) {
            var_dump($stream->throw(new Exception("injected")));
        }
        if ($k === "expr" && $v === 2 && $depth === 12) {
            $leaf->next();
            var_dump($stream->current());
        }
    }
    var_dump($stream->getReturn(), $leaf->getReturn());
}
"#;
    GENERATORS_PARKED_FOREACH, "generators/parked_foreach.php", r#"<?php
function passThrough($stream) {
    return yield from $stream;
}
function wrapStream($stream, $depth) {
    while ($depth-- > 0) $stream = passThrough($stream);
    return $stream;
}
function keyedStream($items) {
    try {
        foreach ($items as $key => $value) {
            yield $key => $value;
        }
        yield "tail";
        return [$key, $value];
    } finally {
        echo "closed\n";
    }
}
function plainStream($items) {
    foreach ($items as $value) yield $value;
    return $value;
}

$ref = 7;
$items = [2 => 'a', 3 => 'removed', 'key' => 'b', 21 => 3, 8 => &$ref,
          'obj' => (object)['x' => 1], 'list' => [1, 2], 'end' => null, 4 => false];
unset($items[3]);
$leaf = keyedStream($items);
$stream = wrapStream($leaf, 16);
foreach ($stream as $k => $v) {
    if ($v === 3) {
        $ref = 42;
        $items[4] = "changed";
    }
    var_dump($k, $v, $leaf->key(), $stream->current());
}
var_dump($stream->getReturn());

$g = wrapStream(plainStream([10, 20, 30, 40, 50, 60]), 9);
$dest = &$alias;
foreach ($g as $i => $dest) {
    var_dump($i, $alias);
    if ($i === 2) {
        var_dump($g->send('skip'));
        try { $g->rewind(); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
    }
}
var_dump($g->getReturn(), $alias);

class TypedTarget { public int $n = 0; }
$target = new TypedTarget;
$dest = &$target->n;
$g = wrapStream(plainStream([1, 2, 3, 'oops', 4]), 6);
try {
    foreach ($g as $dest) echo "int $dest\n";
} catch (TypeError $e) {
    var_dump($target->n, $g->key(), $g->current());
}
$g->next();
var_dump($g->current());
"#;
    GENERATORS_PARKED_INTEGER_ADD, "generators/parked_integer_add.php", r#"<?php
// Keep the adjacent integer additions in the suspended generator frame.  This
// exercises the parked resume path for `Add $i 1 -> T; Yield T` and friends.
function parkedIntegerLeaf(&$seen, $start) {
    try {
        for ($i = $start; $i < $start + 2; ++$i) {
            $seen[] = $i;
            yield "i" . $i => $i;
            yield "i+1" => $i + 1;
            yield "i+2" => $i + 2;
            $sent = yield "send" => $i;
            yield "sent" => $sent;
        }
        return "leaf:$start";
    } catch (Throwable $e) {
        yield "caught" => get_class($e) . ':' . $e->getMessage();
        return "caught:$start";
    } finally {
        $seen[] = 'closed';
    }
}
function parkedIntegerRelay($source) { return yield from $source; }

$seen = [];
$leaf = parkedIntegerLeaf($seen, 1);
$stream = parkedIntegerRelay(parkedIntegerRelay($leaf));
foreach ($stream as $key => $value) {
    var_dump($key, $value);
    if ($key === 'send') var_dump($stream->send('reply'));
    if ($key === 'i+2' && $value === 3) {
        var_dump($stream->throw(new RuntimeException('boom')));
    }
}
var_dump($stream->getReturn(), $leaf->getReturn(), $seen);

$ref = 9223372036854775807;
function parkedOverflow(&$ref) {
    yield $ref;
    yield $ref + 1;
}
$overflow = parkedOverflow($ref);
var_dump($overflow->current(), $overflow->send(null));

$fiber = new Fiber(function () {
    $g = parkedIntegerRelay(parkedIntegerLeaf($local, 7));
    return Fiber::suspend($g);
});
$g = $fiber->start();
var_dump($g->current(), $g->next(), $fiber->resume('observed'), $fiber->getReturn());
"#;
    GENERATORS_PARKED_RESUME, "generators/parked_resume.php", r#"<?php
function parkedLeaf($value) {
    try {
        yield "first";
        yield 12 => $value;
        yield "label" => "third";
        $sent = yield "send";
        yield $sent;
        yield from [10 => "array", "key" => 42, 17 => false];
        yield "after";
        return 71;
    } catch (Exception $e) {
        yield $e->getMessage();
        return 72;
    } finally {
        echo "leaf done\n";
    }
}
function parkedParent($leaf) {
    return yield from $leaf;
}

$leaf = parkedLeaf("local");
$g = parkedParent(parkedParent($leaf));
for ($i = 0; $i < 4; ++$i) {
    if ($i) $g->next();
    var_dump($g->key(), $g->current(), (new ReflectionGenerator($leaf))->getExecutingLine());
}
var_dump($g->send("received"));
while ($g->valid()) {
    var_dump($g->key(), $g->current());
    $g->next();
}
var_dump($g->getReturn());

$g = parkedParent(parkedParent(parkedLeaf("other")));
$g->rewind();
$g->next();
var_dump($g->throw(new Exception("injected")));
$g->next();
var_dump($g->getReturn());
"#;
    GENERATORS_PARKED_SCALAR_PREFIX, "generators/parked_scalar_prefix.php", r#"<?php
function prefix_parent(Generator $g): Generator {
    try {
        return yield from $g;
    } finally {
        echo "parent\n";
    }
}
function prefix_trace(int $n) {
    echo $n, ' ', implode(',', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
}
final class PrefixOwner {
    function __destruct() { prefix_trace(-1); }
}
function scalar_steps(&$alias): Generator {
    $owner = new PrefixOwner;
    $n = 0;
    try {
        for ($i = 0; $i < 3; ++$i) {
            $n += 2;
            yield $n * 2;
        }
        $n++; $n++; $n++; $n++; $n++; $n++;
        $n++; $n++; $n++; $n++; $n++; $n++;
        $n++; $n++; $n++; $n++; $n++; $n++;
        prefix_trace($n);
        yield $n;
        ++$n;
        $alias += 3;
        $owner = 2;
        yield $n;
        ++$n;
        $large = PHP_INT_MAX;
        yield 1;
        ++$large;
        var_dump(is_float($large));
        $sent = yield $n;
        return [$n, $alias, $sent];
    } finally {
        echo "leaf $n\n";
    }
}
foreach (['send', 'throw', 'close'] as $action) {
    $v = 7;
    $root = prefix_parent(prefix_parent(scalar_steps($v)));
    $root->rewind();
    echo $root->current(), "\n";
    $root->next();
    echo $root->current(), "\n";
    if ($action === 'send') {
        for ($i = 0; $i < 5; ++$i) {
            $root->next();
            echo $root->key(), ' ', $root->current(), ' ', $v, "\n";
        }
        $root->send('end');
        echo json_encode($root->getReturn()), "\n";
    } elseif ($action === 'throw') {
        try {
            $root->throw(new Exception('stop'));
        } catch (Exception $e) {
            echo $e->getMessage(), "\n";
        }
    }
    unset($root);
}
"#;
    GENERATORS_SHARED_PARKED_CHAIN, "generators/shared_parked_chain.php", r#"<?php
function bridgeStream($inner) {
    $r = yield from $inner;
    yield "parent" => $r;
    return 'done';
}
function sharedItems() {
    try {
        yield from ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'];
        yield 'other';
        return 'normal';
    } catch (Exception $e) {
        yield $e->getMessage();
        return 'caught';
    } finally {
        echo "finally\n";
    }
}
$inner = sharedItems();
$a = bridgeStream($inner);
$b = bridgeStream($inner);
var_dump($a->current(), $b->current());
foreach ($a as $k => $v) {
    var_dump($k, $v, $b->current());
    if ($v === 'c') {
        $b->next();
        var_dump($a->current());
    }
    if ($v === 'f') {
        var_dump($a->throw(new Exception("break")));
    }
}
var_dump($a->getReturn(), $inner->getReturn());
unset($a, $b, $inner);
gc_collect_cycles();

$outer = bridgeStream(sharedItems());
$weak = WeakReference::create($outer);
foreach ($outer as $x) {
    if ($x === 'd') break;
}
unset($outer);
gc_collect_cycles();
var_dump($weak->get());

function throwingDelegate($source) {
    try {
        yield from $source;
    } catch (Exception $e) {
        yield $e->getMessage();
    }
}
foreach ([[1, 2, 3], new ArrayIterator([1, 2, 3])] as $source) {
    $g = throwingDelegate($source);
    var_dump($g->current(), $g->throw(new Exception("caught")));
}
"#;
    INTERPRETER_ARGUMENT_PATHS, "interpreter/argument_paths.php", r#"<?php
function argumentRead($v) { return $v; }
function argumentWrite(&$v) { return $v = ($v ?? 0) + 5; }
function readFieldArgument($object, $k, $fn) {
    return $fn($object->items[$k]);
}
function readTemporaryKey($object, $k, $fn) {
    return $fn($object->items[$k + 0]);
}
function readArrayArgument(&$row, $k, $fn) {
    return $fn($row[$k]);
}
function aliasArgument(&$v, $fn) { return $fn($v); }
class ArgumentBox {
    public array $items = [3, 5];
    function get($k, $fn) { return $fn($this->items[$k]); }
}
class ArgumentParent {
    private array $items = [8, 9];
    function get($k, $fn) { return $fn($this->items[$k]); }
}
class ArgumentChild extends ArgumentParent { public array $items = [20, 21]; }
class ArgumentProxy {
    public int $reads = 0;
    public function __get($key) { ++$this->reads; return [31, 32]; }
}
class ArgumentHooks {
    public int $reads = 0;
    public array $items { get { ++$this->reads; return [41, 42]; } }
}
$box = new ArgumentBox;
$child = new ArgumentChild;
$row = [11, 12];
$v = 1;
$sum = 0;
for ($i = 0; $i < 100; ++$i) {
    $sum += readFieldArgument($box, $i & 1, 'argumentRead');
    $sum += readTemporaryKey($box, $i & 1, 'argumentRead');
    $sum += $box->get($i & 1, 'argumentRead');
    $sum += $child->get($i & 1, 'argumentRead');
    $sum += readArrayArgument($row, $i & 1, 'argumentRead');
    $sum += aliasArgument($v, 'argumentWrite');
}
var_dump($sum, $v, aliasArgument($v, 'argumentRead'));
$saved = $box->items;
$copy = $row;
var_dump(readFieldArgument($box, 0, 'argumentWrite'), readTemporaryKey($box, 1, 'argumentWrite'));
var_dump(readArrayArgument($row, 1, 'argumentWrite'), $row, $copy, $box->items, $saved);
var_dump($child->get(0, 'argumentRead'), readFieldArgument($child, 0, 'argumentRead'));
foreach ([new ArgumentProxy, new ArgumentHooks] as $obj) {
    var_dump(readFieldArgument($obj, '1', 'argumentRead'), readTemporaryKey($obj, 0, 'argumentRead'), $obj->reads);
}
$cell = 77;
$box->items[0] =& $cell;
$key = 0;
$alias =& $key;
var_dump(readFieldArgument($box, $alias, 'argumentRead'), $cell);
set_error_handler(function ($level, $message) use ($box) {
    echo $message, "\n";
    $box->items[9] = 99;
    return true;
});
var_dump(readFieldArgument($box, 9, 'argumentRead'), readFieldArgument($box, 9, 'argumentRead'));
restore_error_handler();

function byteArgument($s, &$index) { return argumentRead($s[$index]); }
function receiveTyped(int &$n = 5, ?array &$a = null, bool &$flag = false) {
    $a[] = ++$n;
    $flag = !$flag;
    return [$n, $a, $flag];
}
function receiveDefault(array &$values = []) {
    $values[] = 1;
    return $values;
}
class ProtectedRows {
    protected $items = [70, 71];
    function read($k) { return argumentRead($this->items[$k + 0]); }
}
class MoreRows extends ProtectedRows {}
$more = new MoreRows;
for ($i = 0; $i < 90; ++$i) {
    $k = $i & 1;
    byteArgument('ok', $k);
    $a = null;
    $flag = false;
    receiveTyped($k, $a, $flag);
    receiveDefault();
    $more->read($i & 1);
}
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach ([0, 1, -1, -3, 3, -4, '1', 'bad', 4294967296, -4294967299, PHP_INT_MIN, PHP_INT_MAX] as $k) {
    try {
        echo bin2hex(byteArgument("a\0\xff", $k)), "\n";
    } catch (TypeError $e) {
        echo get_class($e), "\n";
    }
}
restore_error_handler();
var_dump(receiveDefault(), receiveDefault(), receiveTyped(), receiveTyped(flag: $flag));
$n = '8';
$a = null;
$flag = 0;
var_dump(receiveTyped($n, $a, $flag), $n, $a, $flag);
try {
    $invalid = 11;
    receiveDefault($invalid);
} catch (TypeError $e) {
    echo get_class($e), "\n";
}
var_dump($invalid, $more->read(0), $more->read(1));

function addArguments(int $left, int $right) { return $left + $right; }
function forwardAliases(&$left, &$right) { return addArguments($left, $right); }
function copyArgument($v) { return $v; }
function forwardCopy(&$value) { return copyArgument($value); }
$left = 12;
$right = 17;
for ($i = 0; $i < 100; ++$i) {
    $sum += forwardAliases($left, $right);
    $sum += forwardCopy($left);
}
var_dump($sum, forwardAliases($left, $left));
$right = '3';
var_dump(forwardAliases($left, $right), $left, $right);
$right = [];
try {
    forwardAliases($left, $right);
} catch (TypeError $e) {
    echo get_class($e), "\n";
}
$right[] = 2;
$snapshot = forwardCopy($right);
$snapshot[0] = 4;
var_dump($right, $snapshot);
"#;
    INTERPRETER_ARRAY_ITERATION_SNAPSHOTS, "interpreter/array_iteration_snapshots.php", r#"<?php
declare(strict_types=1);

// Nested iteration must preserve both snapshots when an element changes type.
function array_word_nested(array $outer, array $inner) {
    $sum = 0;
    foreach ($outer as $key => $left) {
        foreach ($inner as $index => $right) {
            $sum += $left + $right + $key + $index;
        }
    }
    return $sum;
}
$outer = [1, 2, 3];
$inner = array_fill(0, 80, 2);
var_dump(array_word_nested($outer, $inner));
$inner[64] = 2.5;
var_dump(array_word_nested($outer, $inner));

// An overflow after FE_FREE must not resurrect the retired snapshot.
function array_word_repeated(array $values, int $step) {
    $sum = 0;
    for ($round = 0; $round < 80; $round++) {
        foreach ($values as $value) {
            $sum += $value;
        }
        $sum += $step;
    }
    return $sum;
}
var_dump(array_word_repeated([1, 2, 3], 1));
var_dump(array_word_repeated([1, 2, 3], PHP_INT_MAX));

$total = 0;
foreach ($inner as $key => $value) {
    $total += $key + $value;
}
var_dump($total, $outer, $inner[0], $inner[64]);
"#;
    INTERPRETER_ARRAY_KEY_EXISTS, "interpreter/array_key_exists.php", r#"<?php
function checked_exists_int(array $items, $key): bool {
    return array_key_exists($key, $items);
}
function checked_exists_string(array $items, string $key): bool {
    return array_key_exists($key, $items);
}
function checked_exists_literal(array $items): bool {
    return array_key_exists("value\0key", $items);
}
function checked_exists_bool(array $items, bool $key): bool {
    return array_key_exists($key, $items);
}
function checked_exists_loop(array $items, int $rounds): int {
    hrtime(true);
    $hits = 0;
    for ($i = 0; $i < $rounds; ++$i) {
        if (array_key_exists($i & 3, $items)) {
            ++$hits;
        }
    }
    return $hits;
}

$packed = [7, null, 9];
unset($packed[2]);
$value = null;
$mixed = [-3 => null, 1 => 7, '01' => false, "value\0key" => &$value, '' => 9];
$int = 'checked_exists_int';
$string = 'checked_exists_string';
$literal = 'checked_exists_literal';
$bool = 'checked_exists_bool';
for ($i = 0; $i < 32; ++$i) {
    $int($packed, 1);
    $string($mixed, '01');
    $literal($mixed);
    $bool($packed, true);
}
var_dump($int($packed, 1), $int($packed, 2), $int($packed, -1));
var_dump($int($mixed, -3), $int($mixed, 1), $int($mixed, 0));
var_dump($bool($packed, true), $bool([], false));
var_dump($string($mixed, '1'), $string($mixed, '01'), $string($mixed, '-3'));
var_dump($string($packed, '1'), $string($packed, '01'));
var_dump($literal($mixed), $literal(['other' => 1]));
unset($mixed["value\0key"]);
var_dump($literal($mixed), $value, checked_exists_loop($packed, 128));

set_error_handler(function ($level, $message) {
    echo $level, ':', $message, "\n";
    return true;
});
var_dump($int($mixed, null), $int($mixed, 1.5));
restore_error_handler();
"#;
    INTERPRETER_ASSIGNMENT_VALUES, "interpreter/assignment_values.php", r#"<?php
class AssignmentWitness {
    public function __construct(private $id) {}
    public function __destruct() { echo "drop ", $this->id, "\n"; }
}
function assignmentPair($x) {
    return [($local = $x), $local];
}
function assignmentFromRow($rows, $n) {
    $total = 0;
    for ($i = 0; $i < $n; ++$i) {
        if (($v = $rows[$i & 1]) !== null) {
            $total += count($v) + sizeof($rows[$i & 1]);
        }
    }
    $copy = ($v = $rows[0]);
    $copy[] = 9;
    return [$total, $v, $copy, $rows];
}
function assignString($n) {
    $s = 'initial';
    for ($i = 0; $i < $n; ++$i) {
        $len = strlen($s = 'v' . $i);
    }
    return [$s, $len];
}
function assignAlias(&$slot, $values) {
    return [($slot = $values[0]), $slot];
}
function countTemporary($watched) {
    return count($watched ? [new AssignmentWitness('count')] : [1, 2]);
}
function replaceOwner($watched, $row) {
    $value = $watched ? [new AssignmentWitness('replace')] : [];
    $result = ($value = $row[0]);
    echo $watched ? "replaced\n" : "";
    return [$value, $result];
}
function &assignmentReference(&$arg) { return $arg; }
function readAssignmentReference(&$arg) {
    $copy = ($dst = assignmentReference($arg));
    ++$copy;
    return [$arg, $dst, $copy];
}
$rows = [[1, 2], [3, 4, 5]];
for ($i = 0; $i < 80; ++$i) {
    assignmentPair($i);
    assignmentFromRow($rows, 8);
    assignString(8);
    assignAlias($slot, $rows);
    countTemporary(false);
    replaceOwner(false, $rows);
    $v = 3;
    readAssignmentReference($v);
}
foreach ([null, false, 3, 4.5, 'string', [1], new stdClass] as $input) {
    [$a, $b] = assignmentPair($input);
    var_dump($a === $input, $b === $input);
}
var_dump(assignmentFromRow($rows, 101), assignString(105), assignAlias($slot, [[6]]), $slot);
var_dump(countTemporary(true), replaceOwner(true, $rows), readAssignmentReference($v));
"#;
    INTERPRETER_BRANCH_AND_DIMENSION_SEND, "interpreter/branch_and_dimension_send.php", r#"<?php
function classifyCase($subject, $probe) {
    $loose = '-';
    switch ($subject) {
        case $probe: $loose = 'probe'; break;
        case '001': $loose = 'number'; break;
        case 'x': $loose = 'letter'; break;
        case null: $loose = 'null'; break;
    }
    $strict = match ($subject) {
        $probe => 'probe', '001' => 'number', 'x' => 'letter',
        null => 'null', default => '-'
    };
    return [$loose, $strict];
}
function caseEffects($a, &$seen) {
    switch (true) {
        case (++$seen === $a): return 'first';
        case (++$seen === $a): return 'second';
        default: return match (true) {
            (++$seen === $a) => 'third', default => 'last'
        };
    }
}
function takeValue($v) { return $v; }
function takeReference(&$v) { return ++$v; }
function sendOffset($fn, $a, $k) { return [$fn($a[$k]), $a[$k] ?? 'absent']; }
function sizes($s, $a) { return [strlen($s), strlen($s . "!"), count($a), sizeof($a)]; }
for ($i = 0; $i < 100; ++$i) {
    classifyCase($i, -1);
    $seen = 0;
    caseEffects($i, $seen);
    sendOffset('takeValue', ['x' => 7], 'x');
    sizes('warm', [2, 3]);
}
foreach ([['1', '01'], ['001', 1], ['x', 'y'], [null, false], [true, 2],
          [1.5, 1.5], [NAN, NAN], [[1], [1]], [false, '0']] as [$a, $b]) {
    echo json_encode(classifyCase($a, $b)), "\n";
}
foreach ([1, 2, 3, 4] as $i) {
    $seen = 0;
    echo caseEffects($i, $seen), ' ', $seen, "\n";
}
$x = 40;
$a = ['x' => &$x, 3 => 'index', '03' => 'text'];
var_dump(sendOffset('takeValue', $a, 'x'), sendOffset('takeReference', $a, 'x'), $x);
var_dump(sendOffset('takeValue', $a, '3'), sendOffset('takeValue', $a, '03'));
set_error_handler(function ($n, $message, $file, $line) {
    echo $message, ' line ', $line, "\n";
    throw new Exception('missing');
});
try { sendOffset('takeValue', $a, 'none'); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
restore_error_handler();
class OffsetBox extends ArrayObject {
    function offsetGet(mixed $key): mixed {
        echo 'get ', $key, "\n";
        return parent::offsetGet($key);
    }
    function count(): int { echo "count\n"; return 8; }
}
$box = new OffsetBox(['x' => 1]);
var_dump(sendOffset('takeValue', $box, 'x'), sizes("a\0b", $box));
$sparse = [1, 2, 3];
unset($sparse[0]);
var_dump(sizes("a\0b", $sparse));
"#;
    INTERPRETER_BUILTIN_ARGUMENTS, "interpreter/builtin_arguments.php", r#"<?php
namespace Probe;

function trim($input) { return "local:$input"; }
function suffix($input, $suffix) { return \str_ends_with($input, $suffix); }
function comparison($s, $needle, $offset, $length, $fold) {
    return \substr_compare($s, $needle, $offset, $length, $fold);
}
function queries($s, $needle) {
    \str_contains($s, $needle);
    return [
        trim($s),
        \trim($s),
        suffix($s, $needle),
        \strpos($s, $needle, 1),
        \strspn($s, "abc", 1, 4),
        comparison($s, 'BC', 1, 2, true),
        \str_contains(needle: $s, haystack: $needle),
        \join('-', \array_keys(['hello' => 1, 'world' => 2])),
    ];
}
for ($i = 0; $i < 512; ++$i) {
    $out = queries('abcab', 'ab');
    if ($i === 0 || $i === 511) var_dump($out);
}
var_dump(comparison('abcab', 'BC', 1, null, false));
try {
    comparison('abcab', 'BC', 100, 1, false);
} catch (\ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(suffix('123', 23), suffix('abc', 'z'));
"#;
    INTERPRETER_CROSS_FUNCTION_CALLS, "interpreter/cross_function_calls.php", r#"<?php
declare(strict_types=1);

// 1. Multi-branch scalar helper inside a hot function loop
function clamp(int $x, int $lo, int $hi): int {
    if ($x < $lo) {
        return $lo;
    }
    if ($x > $hi) {
        return $hi;
    }
    return $x;
}

function sq(int $x): int {
    return $x * $x;
}

function run_helpers(int $n): int {
    $s = 0;
    for ($i = 0; $i < $n; $i++) {
        $c = clamp($i % 200, 10, 150);
        $s += sq($c);
    }
    return $s;
}
echo "helpers=", run_helpers(5000), "\n";

// 2. Float helper inside a top-level loop
function lerp(float $a, float $b, float $t): float {
    return $a + ($b - $a) * $t;
}
$acc = 0.0;
for ($i = 0; $i < 2000; $i++) {
    $acc += lerp(1.0, 5.0, ($i % 100) * 0.01);
}
echo "lerp=", round($acc, 4), "\n";

function add_one($x) {
    return $x + 1;
}
$v = PHP_INT_MAX - 50;
for ($i = 0; $i < 100; $i++) {
    $v = add_one($v);
}
var_dump($v);

// 4. Division by zero inside a helper must report the helper's exact frame in the exception!
function safe_div(float $a, float $b): float {
    return $a / $b;
}
try {
    $s = 0.0;
    for ($i = 100; $i >= 0; $i--) {
        $s += safe_div(10.0, (float)$i);
    }
} catch (DivisionByZeroError $e) {
    echo "div_err=", $e->getMessage(), " fn=", $e->getTrace()[0]['function'], "\n";
}
"#;
    INTERPRETER_DYNAMIC_LEAF_CALLS, "interpreter/dynamic_leaf_calls.php", r#"<?php
function leafAdd($value, $bias = 2) {
    $sum = $value + $bias;
    return $sum;
}
function leafMul(int $value, int $factor = 3): int {
    return $value * $factor;
}
function leafObserve($value) {
    return [func_num_args(), func_get_args(), debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 1)[0]['function']];
}
function leafInvoke($target, $input) {
    return $target($input);
}
function warmLeaf($target) {
    $total = 0;
    for ($i = 0; $i < 600; ++$i) {
        $total += leafInvoke($target, $i);
    }
    return $total;
}
var_dump(warmLeaf('leafAdd'), warmLeaf('leafMul'));
foreach (['leafAdd', '\\LEAFADD', 'leafMul', 'leafObserve'] as $fn) {
    foreach ([5, '6', 1.0, [], 7] as $arg) {
        try {
            var_dump(leafInvoke($fn, $arg));
        } catch (TypeError $e) {
            echo get_class($e), " ", $e->getTrace()[0]['function'], "\n";
        }
    }
}
var_dump(is_float(leafInvoke('leafAdd', PHP_INT_MAX)));
try {
    leafInvoke('leafMul', PHP_INT_MAX);
} catch (TypeError $e) {
    echo "return type checked\n";
}
function leafRef(&$value) {
    $value += 7;
    return $value;
}
function changeLeaf($fn, $x) {
    $v = $fn($x);
    return [$v, $x];
}
for ($i = 0; $i < 300; ++$i) {
    $row = changeLeaf('leafAdd', $i);
}
var_dump($row, changeLeaf('leafRef', 10), changeLeaf('leafAdd', 10));
class LeafCounter {
    public $writes = 0;
}
function leafWrite($obj) {
    $obj->writes++;
    return $obj->writes;
}
$obj = new LeafCounter;
for ($i = 0; $i < 300; ++$i) {
    leafInvoke('leafWrite', $obj);
}
var_dump($obj->writes, leafInvoke('leafAdd', 4));

function leafDefault($data = ['first']) { return $data; }
function leafZero($fn) { return $fn(); }
for ($i = 0; $i < 300; ++$i) {
    $copy = leafZero('leafDefault');
    $copy[] = $i;
}
var_dump(leafZero('leafDefault'));
try {
    leafZero('leafAdd');
} catch (ArgumentCountError $e) {
    echo get_class($e), " ", $e->getTrace()[0]['function'], "\n";
}
function leafExtra($fn) { return $fn(4, 5, 6); }
var_dump(leafExtra('leafAdd'));
set_error_handler(function ($level, $message) {
    echo $message, " ", debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1]['function'], "\n";
    return true;
});
var_dump(leafInvoke('leafAdd', '9x'));
restore_error_handler();
var_dump(leafInvoke('leafAdd', 9));
"#;
    INTERPRETER_FRAME_LIFETIMES, "interpreter/frame_lifetimes.php", r#"<?php
declare(strict_types=1);

function owned_steps(int $start, int $count) {
    $value = $start;
    for ($i = 0; $i < $count; $i++) {
        $value += 1;
    }
    return $value;
}

var_dump(owned_steps(7, 5));
var_dump(owned_steps(PHP_INT_MAX - 2, 5));
var_dump((new ReflectionFunction('owned_steps'))->invoke(PHP_INT_MAX - 1, 4));

function owned_mod(int $value, int $divisor): int {
    $sum = 0;
    for ($i = 0; $i < 5; $i++) {
        $sum += $value % $divisor;
    }
    return $sum;
}

var_dump(owned_mod(13, 5));
try {
    owned_mod(13, 0);
} catch (DivisionByZeroError $error) {
    $frame = $error->getTrace()[0];
    echo $error->getMessage(), '|', $frame['function'], '|',
        implode(',', $frame['args']), "\n";
}

function owned_recursive(int $depth, int $value) {
    if ($depth <= 0) {
        return $value;
    }
    return owned_recursive($depth - 1, $value + $value);
}

for ($warm = 0; $warm < 20; $warm++) {
    $result = owned_recursive(3, 1);
}
var_dump($result);
try {
    owned_recursive(65, 1);
} catch (TypeError $error) {
    $frame = $error->getTrace()[0];
    echo get_class($error), '|', $frame['function'], '|',
        gettype($frame['args'][1]), "\n";
}

// Preserve array parameters and preceding writes when a later operation fails.
function owned_array_sum(array $values) {
    $sum = 0;
    $count = count($values);
    for ($i = 0; $i < $count; $i++) {
        $sum += $values[$i];
    }
    return $sum;
}

function owned_array_write(array $values, int $count): int {
    for ($i = 0; $i < $count; $i++) {
        $values[$i] += 1;
    }
    return $values[$count - 1];
}

$source = array_fill(0, 80, 1);
$source[64] = PHP_INT_MAX;
var_dump(owned_array_sum($source));
var_dump(owned_array_write($source, 80), $source[0], $source[64]);

function owned_foreach_sum(array $values) {
    $sum = 0;
    foreach ($values as $key => $value) {
        $sum += $key + $value;
    }
    return $sum;
}
$mixed = array_fill(0, 80, 1);
$mixed[64] = 2.5;
var_dump(owned_foreach_sum($mixed));

// These shapes must retain interpreter snapshot/COW semantics.
function owned_foreach_snapshot(array $values): int {
    $sum = 0;
    foreach ($values as $value) {
        $values[2] = 99;
        $sum += $value;
    }
    return $sum;
}
function owned_array_alias(array $values): int {
    $copy = $values;
    $copy[0] = 99;
    return $values[0];
}
var_dump(owned_foreach_snapshot([1, 2, 3, 4]));
for ($warm = 0; $warm < 20; $warm++) {
    $result = owned_array_alias([1, 2, 3]);
}
var_dump($result);
"#;
    INTERPRETER_FUNCTION_LITERALS, "interpreter/function_literals.php", r#"<?php
function inline_measure(string $s): int { return strlen($s) + (int)(bool)$s; }
function inline_left(array $r): string { return 'A-' . $r['left']; }
function inline_right(array $r): string { return 'B-' . $r['right']; }
function inline_pair(int $n, array $r): string {
    $out = '';
    for ($i = 0; $i < $n; $i++) {
        $out .= inline_left($r) . '|' . inline_right($r) . ':' . $r['tail'] . ';';
    }
    return $out;
}
$s = ''; $sum = 0;
for ($i = 0; $i < 64; $i++) { $s .= 'x'; $sum += inline_measure($s); }
$r = ['left' => 'L', 'right' => 'R', 'tail' => 'T'];
for ($i = 0; $i < 80; $i++) $pair = inline_pair(3, $r);
echo $sum, "\n", $pair, "\n", strlen($s), "\n";
function inline_literal_flag(): string { return "abcdefgh"; }
for ($i = 0; $i < 80; $i++) $flagged = inline_literal_flag();
// The CLI reference interns these literals; HTTP reports SAPI-specific refcounts.
if (PHP_SAPI === 'cli') debug_zval_dump($flagged);
function inline_conditional_copy(string $s, bool $change): string {
    if ($change) $s .= '!';
    return $s;
}
for ($i = 0; $i < 80; $i++) {
    $unchanged = inline_conditional_copy('ijklmnop', false);
    $changed = inline_conditional_copy('qrstuvwx', true);
}
if (PHP_SAPI === 'cli') debug_zval_dump($unchanged);
echo $changed, "\n";
"#;
    INTERPRETER_FUNCTION_METHOD_CALLS, "interpreter/function_method_calls.php", r#"<?php
class CheckedMethodTarget {
    public int $value = 5;
    public int $calls = 0;

    public function update(int $offset): int {
        ++$this->calls;
        return $this->value + $offset;
    }

    public function forward(int $offset): int {
        return $this->update($offset) * 2;
    }
}

class CheckedMethodOverride extends CheckedMethodTarget {
    public function update(int $offset): int {
        return $offset + 100;
    }
}

function checkedCallMethod(CheckedMethodTarget $target, int $offset): int {
    return $target->update($offset) + 1;
}

$target = new CheckedMethodTarget;
$sum = 0;
for ($i = 0; $i < 48; ++$i) {
    $sum += checkedCallMethod($target, $i) + $target->forward($i);
}
var_dump($sum, $target->calls);

$override = new CheckedMethodOverride;
var_dump(checkedCallMethod($override, 5), $override->forward(5));

$target->value = PHP_INT_MAX;
foreach (['function', 'method'] as $call) {
    try {
        if ($call === 'function') {
            checkedCallMethod($target, 1);
        } else {
            $target->forward(1);
        }
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}
var_dump($target->calls);
"#;
    INTERPRETER_INFERRED_METHOD_RETURNS, "interpreter/inferred_method_returns.php", r#"<?php
class InferredMethod {
    public $value = 5;

    public function read() { return $this->value; }
    public function offset() { return 3; }
}

class InferredOverride extends InferredMethod {
    public function read() { return 11; }
    public function offset() { return 4; }
}

function inferred_method_loop($receiver, int $rounds): int {
    hrtime(true);
    $sum = 0;
    for ($i = 0; $i < $rounds; ++$i) {
        $sum += $receiver->read() + $receiver->offset();
    }
    return $sum;
}

$receiver = new InferredMethod();
var_dump(inferred_method_loop($receiver, 120));
$receiver->value = '8';
var_dump(inferred_method_loop($receiver, 120));
var_dump(inferred_method_loop(new InferredOverride(), 120));
$receiver->value = 10;
var_dump(inferred_method_loop($receiver, 120));
"#;
    INTERPRETER_INTEGER_CALL_CHAIN, "interpreter/integer_call_chain.php", r#"<?php
// Warming with small integers must not change promotion or error behavior.
function combineProducts($a, $b, $c, $d) {
    return $a * $b + $c * $d - 7;
}
function compareProducts($a, $b, $c, $d) {
    return $a * $b <= $c + $d;
}
function nestedProducts($a, $b) {
    return combineProducts($a, $b, 4, 2);
}
function caseString($v, $prefix) {
    return match ($v) {
        $prefix . 'a' => 11, $prefix . 'b' => 22, default => 33,
    };
}
function summarize($a, $b, $c, $d) {
    return [combineProducts($a, $b, $c, $d), compareProducts($a, $b, $c, $d),
            nestedProducts($a, $b)];
}
for ($i = 1; $i < 300; ++$i) {
    summarize($i, 5, 9, -3);
    caseString('xa', 'x');
}
foreach ([
    [0, PHP_INT_MIN, 1, 1],
    [PHP_INT_MIN, 1, 0, 2],
    [PHP_INT_MIN, -1, 1, 1],
    [PHP_INT_MAX, 1, 1, 1],
    [PHP_INT_MAX, 2, -1, -2],
    [-3037000499, 3037000499, 0, 0],
    [3037000500, 3037000500, 3, -4],
    [-9, -17, PHP_INT_MAX, 2],
    [1.25, -3, 8, 9], ['12', '3', 4, 5],
] as $row) {
    var_dump(summarize(...$row));
}
try { summarize([], 1, 2, 3); } catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(caseString('tagb', 'tag'), caseString('none', 'tag'), summarize(2, 3, 4, 5));
"#;
    INTERPRETER_NESTED_CALL_OVERFLOW, "interpreter/nested_call_overflow.php", r#"<?php
function inline_product(int $x) {
    return $x * $x;
}

function inline_offset(int $x) {
    return inline_product($x) + 7;
}

function inline_branch(int $x) {
    if ($x < 0) {
        return $x - 5;
    }
    return $x + 3;
}

$sum = 0;
for ($i = 0; $i < 500; ++$i) {
    $sum += inline_branch($i - 200);
}
var_dump($sum, $i);

// Overflow inside a helper must preserve the preceding increment.
$visits = 0;
for ($i = 3037000450; $i <= 3037000500; ++$i) {
    ++$visits;
    $result = inline_offset($i + 0);
}
var_dump($visits, $i, $result);

// Fail during argument preparation, before the callee has been entered.
$visits = 0;
try {
    for ($i = 0; $i < 80; ++$i) {
        ++$visits;
        $result = inline_branch(100 % (64 - $i));
    }
} catch (DivisionByZeroError $e) {
    var_dump($visits, $i, $result, $e->getMessage());
}
"#;
    INTERPRETER_NUMERIC_DISPATCH, "interpreter/numeric_dispatch.php", r#"<?php
function updateNumber($x, $y, $scale) {
    $x += $y;
    $x *= $scale;
    $x -= $y;
    return $x;
}
function scanNumber($a, $b) {
    if ($a < $b) return $a + $b;
    if ($a <= $b) return $a * $b;
    return $a - $b;
}
function compareNumbers($a, $b) {
    return ($a < $b) + 2 * ($a <= $b);
}
function wrapNumber($a, $b) {
    return updateNumber($a, $b, 1.5) + scanNumber($a, $b);
}
function updateRef(&$x, $d) {
    $x += $d;
    return $x;
}
function updateLocal($a, $b) {
    $a += $a;
    $a *= $b;
    return $a;
}
function numberBits($v) {
    return is_float($v) ? (is_nan($v) ? 'nan' : bin2hex(pack('E', $v))) : $v;
}
for ($i = 0; $i < 100; ++$i) {
    wrapNumber(8, 2);
    scanNumber(2, 8);
    updateLocal(3, 2);
    compareNumbers(2, 2);
    $x = 3;
    updateRef($x, 1);
}
foreach ([
    [0.0, -0.0], [-0.0, -0.0], [2.5, 3], [7, 1.25], [9.5, 9.5],
    [PHP_INT_MAX, 1], [PHP_INT_MIN, -1], [PHP_INT_MAX, 2], [-PHP_INT_MAX, 2], [PHP_INT_MAX, 0.5],
    [9007199254740993, 9007199254740992], [INF, -INF], [NAN, 1], [1, NAN],
    [true, false], [true, 2], [2.5, true], [false, -2], ['4', 1.25], [null, 2],
] as [$a, $b]) {
    var_dump(numberBits(wrapNumber($a, $b)), numberBits(updateNumber($a, $b, 3)),
        numberBits(updateLocal($a, $b)), compareNumbers($a, $b), numberBits(scanNumber($a, $b)));
}
$x = 5;
var_dump(updateRef($x, 0.5), $x);
try {
    updateNumber(7, 2, []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(wrapNumber(2.5, 4));
var_dump(updateNumber(2, 3, 4), updateLocal(-3, 2), compareNumbers(2, 3));

// An expression-valued update must retain both its local and its result.
function updateExpression($x, $y) {
    $first = ($x *= $y);
    return [$first, $x, ($x += $y), $x];
}
function stepNumber($n) {
    ++$n;
    $n--;
    return $n;
}
for ($i = 0; $i < 80; ++$i) {
    updateExpression(2, 3);
    stepNumber($i);
}
var_dump(updateExpression(2.25, 2), updateExpression(PHP_INT_MAX, 2));
var_dump(stepNumber(PHP_INT_MAX), stepNumber(2.5), stepNumber(9));

class NumericTarget {
    public int $number = 7;
}
$target = new NumericTarget;
try {
    updateRef($target->number, PHP_INT_MAX);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($target->number);
"#;
    INTERPRETER_OWNED_MUTABLE_STRINGS, "interpreter/owned_mutable_strings.php", r#"<?php
function mutable_checks(string $s): string {
    $snapshot = $s;
    $s .= $s;
    $n = strlen($s);
    $s .= ':' . $n . ':' . (int)(bool)$s;
    return $snapshot . '|' . $s;
}
function mutate_after_division(string $a, string $b, string $c, string $d, string $e, int $n): string {
    $v = intdiv(7, $n); // Division can throw before any string is changed.
    $a .= 'a'; $b .= 'b'; $c .= 'c'; $d .= 'd'; $e .= 'e';
    return $a . $b . $c . $d . $e;
}
function return_input(string $s): string { return $s; }
function return_literal(): string { return "\x00\xff"; }
$input = "\x00\xff0";
for ($i = 0; $i < 80; $i++) {
    $result = mutable_checks($input);
    $five = mutate_after_division('A', 'B', 'C', 'D', 'E', 1);
    $same = return_input($input);
    $literal = return_literal();
}
echo bin2hex($result), "\n", $five, "\n", bin2hex($same), ':', bin2hex($literal), "\n";
try { mutate_after_division('A', 'B', 'C', 'D', 'E', 0); }
catch (DivisionByZeroError $e) { echo $e->getMessage(), "\n"; }
echo bin2hex($input), "\n";
"#;
    INTERPRETER_OWNED_STRING_INSPECTION, "interpreter/owned_string_inspection.php", r#"<?php
function owned_string_byte(string $s): int {
    return ord($s) + strlen($s);
}
function owned_string_length(string $s): int {
    return strlen($s);
}
$sum = 0;
for ($i = 0; $i < 256; $i++) {
    $sum += owned_string_byte(chr($i));
    $sum += owned_string_length(chr($i));
}
var_dump($sum);
foreach (["", "a\0", "\x80", "\xff", str_repeat("\xff\0", 8193)] as $s) {
    var_dump(owned_string_length($s));
}
$s = str_repeat("\xff\0", 4096);
$total = 0;
for ($i = 0; $i < 256; $i++) {
    $total += strlen($s);
}
var_dump($total);
$copy = $s;
$copy[0] = "x";
var_dump(owned_string_length($s), owned_string_length($copy));
var_dump(owned_string_byte("\xff"), owned_string_byte("\0"));
var_dump(owned_string_byte(""), owned_string_byte("\xff\0"));
"#;
    INTERPRETER_PACKED_ARRAYS, "interpreter/packed_arrays.php", r#"<?php
declare(strict_types=1);

// 1. Packed int array sum + count()
function arr_sum(array $a): int {
    $s = 0;
    $n = count($a);
    for ($i = 0; $i < $n; $i++) {
        $s += $a[$i];
    }
    return $s;
}
$nums = range(1, 5000);
echo "sum=", arr_sum($nums), "\n";

// 2. Packed float dot product
function dot(array $a, array $b): float {
    $s = 0.0;
    $n = count($a);
    for ($i = 0; $i < $n; $i++) {
        $s += $a[$i] * $b[$i];
    }
    return $s;
}
$fa = [];
$fb = [];
for ($i = 0; $i < 2000; $i++) {
    $fa[] = $i * 0.5;
    $fb[] = ($i % 7) * 0.25;
}
echo "dot=", round(dot($fa, $fb), 4), "\n";

// 3. Sieve of Eratosthenes (packed array read + AssignDim in-place write)
function sieve(int $n): int {
    $a = array_fill(0, $n, 1);
    for ($i = 2; $i * $i < $n; $i++) {
        if ($a[$i]) {
            for ($j = $i * $i; $j < $n; $j += $i) {
                $a[$j] = 0;
            }
        }
    }
    $c = 0;
    for ($i = 2; $i < $n; $i++) {
        $c += $a[$i];
    }
    return $c;
}
echo "primes=", sieve(10000), "\n";

// 4. COW preservation: aliasing an array before a write loop
$orig = array_fill(0, 500, 10);
$copy = $orig;
for ($i = 0; $i < 500; $i++) {
    $orig[$i] += $i;
}
echo "cow_orig=", $orig[100], " cow_copy=", $copy[100], "\n";

// 5. Heterogeneous array (element #200 is float -> promotes cleanly)
$mixed = array_fill(0, 300, 1);
$mixed[200] = 2.5;
$ms = 0;
for ($i = 0; $i < 300; $i++) {
    $ms += $mixed[$i];
}
var_dump($ms);

// 6. Out-of-bounds read (emits exact PHP 8.5 warning)
$small = array_fill(0, 100, 1);
$os = 0;
for ($i = 0; $i <= 100; $i++) {
    $os += $small[$i];
}
echo "oob_sum=$os\n";
"#;
    INTERPRETER_PACKED_FOREACH, "interpreter/packed_foreach.php", r#"<?php
declare(strict_types=1);

// 1. Whole-function packed foreach (values only)
function fe_sum(array $a): int {
    $s = 0;
    foreach ($a as $v) {
        $s += $v;
    }
    return $s;
}
$nums = range(1, 5000);
echo "fe_sum=", fe_sum($nums), "\n";

// 2. Whole-function packed foreach with key => value
function fe_kv(array $a): int {
    $s = 0;
    foreach ($a as $k => $v) {
        $s += $k * $v;
    }
    return $s;
}
echo "fe_kv=", fe_kv(range(1, 1000)), "\n";

// 3. Whole-function float foreach
function fe_float(array $a): float {
    $s = 0.0;
    foreach ($a as $v) {
        $s += $v * 0.5;
    }
    return $s;
}
echo "fe_float=", fe_float(array_fill(0, 1000, 3.0)), "\n";

// 4. Top-level foreach (both value-only and key => value)
$top_sum = 0;
foreach ($nums as $k => $v) {
    $top_sum += $v - $k;
}
echo "top_fe=$top_sum\n";

// 5. Heterogeneous array mid-foreach (must resume at exact iterator position!)
$mixed = array_fill(0, 300, 2);
$mixed[200] = 3.5;
$ms = 0;
foreach ($mixed as $k => $v) {
    $ms += $v;
}
var_dump($ms);

function fe_mixed(array $a) {
    $s = 0;
    foreach ($a as $v) {
        $s += $v;
    }
    return $s;
}
var_dump(fe_mixed($mixed));

// 7. Sparse array with hole (unset) must NOT skip or corrupt keys
$sparse = [10, 20, 30, 40, 50];
unset($sparse[2]);
$sp_k = 0;
$sp_v = 0;
foreach ($sparse as $k => $v) {
    $sp_k += $k;
    $sp_v += $v;
}
echo "sparse_k=$sp_k sparse_v=$sp_v\n";

// 8. Empty array foreach
echo "empty=", fe_sum([]), "\n";
"#;
    INTERPRETER_PROPERTY_INDEX, "interpreter/property_index.php", r#"<?php
class IndexTable {
    public function __construct(public $rows) {}
    public function at($key) { return $this->rows[$key]; }
    public function first() { return $this->rows[0]; }
}
class ShiftedTable { public $pad = 1; public $rows = [5, 7]; }
class HookTable {
    public int $calls = 0;
    public array $rows { get { ++$this->calls; return [8]; } }
}
function readTable($table, $key) { return $table->rows[$key]; }
function wrappedRead($table, $key) {
    try { return readTable($table, $key); }
    catch (Throwable $e) { return get_class($e); }
}
$a = new IndexTable([10, 20, null, false, 0.25]);
$b = new ShiftedTable;
$sum = 0;
for ($i = 0; $i < 400; ++$i) {
    $sum += $a->at($i & 1) + $a->first() + readTable(($i & 2) ? $a : $b, $i & 1);
}
var_dump($sum);
$hook = new HookTable;
var_dump(readTable($hook, 0), $hook->calls);
set_error_handler(function ($severity, $message) use ($a) {
    echo $message, "\n";
    $a->rows = [91];
    return true;
});
foreach ([0, 1, 2, 3, 4, 5, -1, PHP_INT_MAX, '0', 'id', 1.5, [], null] as $key) {
    $a->rows = [10, 20, null, false, 0.25];
    var_dump(wrappedRead($a, $key), $a->first());
}
restore_error_handler();
$a->rows = [[12], 'abc', (object)['v' => 7]];
$copy = $a->at(0);
$copy[0] = 33;
var_dump($copy, $a->first(), $a->at(1), $a->at(2)->v);
$cell = 42;
$a->rows = [&$cell];
$old = $a->first();
$cell = 77;
var_dump($old, $a->first());
$alias =& $a->rows;
$alias = [5 => 17, 'id' => 29];
var_dump($a->at(5), readTable($a, 'id'));
$alias = 'ab';
var_dump($a->at(-1));
$alias = new ArrayObject([34]);
var_dump($a->first());

class Catalog {
    public $pad = 0;
    public function __construct(public $values) {}
    public function items(): array { return $this->values; }
}
class OtherCatalog extends Catalog {
    public int $calls = 0;
    public function items(): array { ++$this->calls; return [42]; }
}
function throughGetter($obj, $i) { return $obj->items()[$i]; }
$catalog = new Catalog([1, 2]);
$total = 0;
for ($i = 0; $i < 400; ++$i) $total += throughGetter($catalog, $i & 1);
$other = new OtherCatalog([]);
var_dump($total, throughGetter($other, 0), $other->calls);
$catalog->values = 'bad';
try { throughGetter($catalog, 0); } catch (TypeError $e) { echo "type error\n"; }
"#;
    INTERPRETER_REFERENCED_OFFSETS, "interpreter/referenced_offsets.php", r#"<?php
function readOffset(&$s, &$i) { return $s[$i]; }
function readByteAt($s, &$i) { return $s[$i]; }
function peekOffset(&$s, &$i) { return $s[$i] ?? 'missing'; }
function offsetFlags(&$s, &$i) {
    if (isset($s[$i])) {
        return empty($s[$i]) ? 'empty' : 'set';
    }
    return empty($s[$i]) ? 'absent' : 'unexpected';
}
class ByteSource {
    public function __construct(public $text) {}
    function byte(&$i) { return $this->text[$i]; }
    function peek(&$i) { return $this->text[$i] ?? 'missing'; }
}
function offsetFromCall($s, &$i) { return substr($s, 1)[$i]; }
function leafByte($s, $i) { return $s[$i]; }
function forwardByte($s, $i) { return leafByte($s, $i); }
function offsetOfArray(&$a, &$k) { return $a[$k]; }
function loopOffset(&$s, &$i) {
    $n = 0;
    do { ++$n; ++$i; } while (isset($s[$i]));
    return $n;
}
$s = "a0\0\xff";
$source = new ByteSource($s);
$cell = 7;
$row = ['k' => &$cell, 0 => 4, 1 => null];
$sum = 0;
for ($n = 0; $n < 100; ++$n) {
    $i = $n & 3;
    $key = 'k';
    $sum += ord(readOffset($s, $i)) + ord(readByteAt($s, $i));
    $sum += ord($source->byte($i)) + ord(offsetFromCall('_' . $s, $i));
    $sum += ord(forwardByte($s, $i)) + ord(peekOffset($s, $i));
    $sum += ord($source->peek($i)) + strlen(offsetFlags($s, $i));
    $sum += offsetOfArray($row, $key);
    $i = 0;
    $sum += loopOffset($s, $i);
}
var_dump($sum, $i);
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach ([0, 1, 2, 3, 4, -1, -2, -4, -5, PHP_INT_MIN, PHP_INT_MAX,
          4294967296, -4294967300, '1', 'bad', 1.5, true, null, []] as $i) {
    try {
        echo offsetFlags($s, $i), ' ', bin2hex(peekOffset($s, $i)), ' ',
            bin2hex($source->peek($i)), ' ', bin2hex(readOffset($s, $i)), "\n";
    } catch (Throwable $e) {
        echo get_class($e), "\n";
    }
}
foreach (['k', 0, '0', 1, 2, 'missing'] as $key) {
    var_dump(offsetFlags($row, $key), peekOffset($row, $key), offsetOfArray($row, $key));
}
restore_error_handler();
$i = 9;
set_error_handler(function ($level, $message) use (&$i, &$s) {
    echo $message, "\n";
    $s = 'changed';
    $i = -1;
    return true;
});
var_dump(readOffset($s, $i), readOffset($s, $i), $s, $i);
restore_error_handler();
$key = 'k';
$value = offsetOfArray($row, $key);
$cell = 99;
var_dump($value, offsetOfArray($row, $key));

function packedRead($row, $i) { return $row[$i + 0]; }
function packedQuiet($row, $i) { return $row[$i + 0] ?? 'absent'; }
function packedHas($row, $i) { return isset($row[$i + 0]); }
function packedKey($row, $i) { return $row[(string)$i]; }
$packed = [3, 7, null, 'entry', ['value']];
$hits = 0;
for ($j = 0; $j < 150; ++$j) {
    $hits += packedRead($packed, $j & 1);
    $hits += packedHas($packed, $j % 5);
    $hits += strlen(packedQuiet($packed, 3));
    $hits += packedKey($packed, 0);
}
var_dump($hits);
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach ([-1, 0, 1, 2, 3, 4, 5, PHP_INT_MAX] as $i) {
    var_dump(packedRead($packed, $i), packedQuiet($packed, $i), packedHas($packed, $i));
}
$saved = packedRead($packed, 4);
$saved[0] = 'copy';
unset($packed[1]);
var_dump(packedRead($packed, 1), packedHas($packed, 1), packedQuiet($packed, 1), $packed[4]);
$packed[0] =& $cell;
$old = packedRead($packed, 0);
$cell = 101;
var_dump($old, packedRead($packed, 0), packedKey(['name' => 'hash'], 'name'));
restore_error_handler();
"#;
    INTERPRETER_ROPE_INTERPOLATION, "interpreter/rope_interpolation.php", r#"<?php

// 1. Hot loop building CSV/HTML rows with RopeInit/RopeAdd + AssignOp(Concat)
$out = '';
for ($i = 1; $i <= 200; $i++) {
    $v = $i * 3;
    $ok = ($i % 2 === 0);
    $out .= "row=$i,v=$v,ok=$ok\n";
}
echo "loop_len=", strlen($out), " crc=", crc32($out), "\n";

// 2. Self-concatenation ($s .= $s) + COW isolation ($snap = $s; $s .= '!')
$s = "ab";
$snap = "";
for ($i = 0; $i < 6; $i++) {
    $snap = $s;
    $s .= $s;
}
echo "self_concat_len=", strlen($s), " snap_len=", strlen($snap), " eq=", ($s === $snap . $snap ? 1 : 0), "\n";

// 3. String-returning function with Rope + Concat + (string) cast + float formatting
function format_record(int $id, string $name, float $score, bool $active): string {
    $tag = (string)$id . ':' . $name;
    return "[$tag|score=$score|active=$active]";
}

$records = '';
for ($i = 0; $i < 60; $i++) {
    $records .= format_record($i, "user", $i * 0.25 + 0.5, ($i & 1) === 0) . ";";
}
echo "fn_len=", strlen($records), " fn_crc=", crc32($records), "\n";

// 4. Precision INI sensitivity
ini_set('precision', '6');
echo "prec6=", format_record(7, "pi", 3.1415926535, true), "\n";
ini_set('precision', '14');
echo "prec14=", format_record(7, "pi", 3.1415926535, true), "\n";

// 5. PHP 8.5 NAN-to-string warning inside hot loop (must emit exact warning & no double-append!)
$nan_buf = "";
for ($i = 0; $i < 40; $i++) {
    $x = ($i === 38) ? NAN : ($i * 1.5);
    $nan_buf .= "[$i:$x]";
}
echo "nan_len=", strlen($nan_buf), " has_nan=", (str_contains($nan_buf, "[38:NAN]") ? 1 : 0), "\n";

// 6. Negative & boundary integers (PHP_INT_MIN, 0, PHP_INT_MAX)
function fmt_int_edge(int $n): string {
    return "n=$n";
}
$edges = [PHP_INT_MIN, -1, 0, 1, PHP_INT_MAX];
for ($i = 0; $i < 30; $i++) {
    $v = fmt_int_edge($edges[$i % 5]);
    if ($i >= 25) {
        echo $v, "\n";
    }
}
"#;
    INTERPRETER_SEQUENTIAL_EXCEPTION_EXIT, "interpreter/sequential_exception_exit.php", r#"<?php
// A throwing fallback must exit at the throwing opcode, without executing
// the next instruction or replaying a conversion or error handler.
class IntSlot { public int $value = 7; }
class ThrowingText {
    public int $calls = 0;
    function __toString(): string {
        ++$this->calls;
        throw new RuntimeException('conversion');
    }
}
function assignText(&$value) {
    try {
        $value = 'text';
        echo 'assigned';
    } catch (TypeError $e) {
        return 1;
    }
    return 0;
}
function concatenate($value) {
    try {
        $text = 'prefix' . $value;
        echo $text;
    } catch (RuntimeException $e) {
        return 1;
    }
    return 0;
}
function takeArgument($value) { echo 'received'; }
function sendMissing() {
    try {
        takeArgument($missing);
        echo 'sent';
    } catch (RuntimeException $e) {
        return 1;
    }
    return 0;
}
$owner = new IntSlot;
$alias =& $owner->value;
$text = new ThrowingText;
$warnings = $caught = 0;
set_error_handler(function () use (&$warnings) {
    ++$warnings;
    throw new RuntimeException('missing');
});
for ($i = 0; $i < 200; ++$i) {
    $caught += assignText($alias);
    $caught += concatenate($text);
    $caught += sendMissing();
}
restore_error_handler();
var_dump($owner->value, $text->calls, $warnings, $caught);
"#;
    INTERPRETER_STRING_HELPERS_ASSOC, "interpreter/string_helpers_assoc.php", r#"<?php

function make_key(string $ns, int $id, bool $flag): string {
    $tag = $flag ? 'even' : 'odd';
    return "{$ns}:{$id}:{$tag}";
}

function decorate(string $s, int $n): string {
    $s .= ":#";
    $s .= $n;
    return $s;
}

function pick_label(int $x): string {
    if ($x === 0) {
        return "zero";
    }
    if ($x > 0) {
        return "positive";
    }
    return "negative";
}

function classify_route(array $req): int {
    $method = $req['method'];
    $path = $req['path'];
    $auth = isset($req['auth']);
    $n = count($req);
    if ($method === 'GET' && str_starts_with($path, '/api/v1/')) {
        if (str_contains($path, 'admin')) {
            return $auth ? (100 + $n) : 403;
        }
        return 200 + strlen($path);
    }
    if (strcmp($method, 'POST') === 0 && str_ends_with($path, '/submit')) {
        return $auth ? 201 : 401;
    }
    return 404;
}

function helper_with_div(int $a, int $b): int {
    return intdiv($a, $b) + abs($a - $b);
}

function helper_ord_prefix(string $s): int {
    return ord($s) + strlen($s);
}

function helper_format_float(string $prefix, float $v): string {
    return $prefix . "=" . $v;
}

$total_len = 0;
$last_pair = '';
$orig = 'base';
for ($i = 0; $i < 200; $i++) {
    $a = make_key('cache', $i, ($i & 1) === 0);
    $b = make_key('item', $i + 1, ($i & 1) !== 0);
    $d = decorate($orig, $i);
    $lbl = pick_label(($i % 3) - 1);
    $a .= '!';
    $total_len += strlen($a) + strlen($b) + strlen($d) + strlen($lbl);
    if ($i === 199) {
        $last_pair = $a . '|' . $b . '|' . $d . '|' . $lbl . '|' . $orig;
    }
}
echo "loop1: len={$total_len} pair={$last_pair}\n";

function run_routes(array $req, int $iters): int {
    $acc = 0;
    for ($i = 0; $i < $iters; $i++) {
        $acc += classify_route($req);
    }
    return $acc;
}

$reqs = [
    ['method' => 'GET', 'path' => '/api/v1/users', 'auth' => 'tok'],
    ['method' => 'GET', 'path' => '/api/v1/admin/panel', 'auth' => 'tok'],
    ['method' => 'GET', 'path' => '/api/v1/admin/panel'],
    ['method' => 'POST', 'path' => '/forms/submit', 'auth' => 'tok'],
    ['method' => 'POST', 'path' => '/forms/submit'],
    ['method' => 'DELETE', 'path' => '/other'],
];
$route_scores = [];
foreach ($reqs as $r) {
    $route_scores[] = run_routes($r, 80);
}
echo "routes: " . implode(',', $route_scores) . "\n";

function build_entry(string $ns, int $id): string {
    $k = make_key($ns, $id, ($id % 2) === 0);
    $l = pick_label($id - 10);
    return "[{$k}=>{$l}]";
}
$entries = [];
for ($i = 0; $i < 40; $i++) {
    $e = build_entry('svc', $i);
    if ($i === 0 || $i === 10 || $i === 39) {
        $entries[] = $e;
    }
}
echo "entries: " . implode(' ', $entries) . "\n";

$sum = 0;
try {
    for ($i = 1; $i <= 60; $i++) {
        $div = ($i === 55) ? 0 : (($i % 7) + 1);
        $sum += helper_with_div($i * 10, $div);
    }
} catch (DivisionByZeroError $e) {
    echo "caught_div0: sum={$sum} msg=" . $e->getMessage() . "\n";
}

$nan_out = '';
for ($i = 0; $i < 50; $i++) {
    $v = ($i === 45) ? NAN : ($i * 0.5);
    $s = helper_format_float('v', $v);
    if ($i === 44 || $i === 45 || $i === 46) {
        $nan_out .= $s . ';';
    }
}
echo "nan: {$nan_out}\n";

$ord_sum = 0;
for ($i = 0; $i < 50; $i++) {
    $ch = ($i === 45) ? 'AB' : 'A';
    $ord_sum += helper_ord_prefix($ch);
}
echo "ord_sum: {$ord_sum}\n";

$missing_acc = 0;
$good = ['method' => 'GET', 'path' => '/api/v1/ok'];
$bad = ['method' => 'GET'];
for ($i = 0; $i < 50; $i++) {
    $cur = ($i === 45) ? $bad : $good;
    $missing_acc += classify_route($cur);
}
echo "missing_acc: {$missing_acc}\n";
"#;
    INTERPRETER_STRING_LIFETIMES, "interpreter/string_lifetimes.php", r#"<?php
function string_words(array $row): int {
    $a = $row['a'];
    $b = $row['b'];
    $c = $row['c'];
    $d = $row['d'];
    $e = $row['e'];
    if (str_starts_with($a, "\0") && str_ends_with($b, "\xff")) {
        if (str_contains($c, "\0") && $d === '0' && !$d && $e !== '') {
            return strlen($e) + ord('Z');
        }
    }
    return strlen($a);
}
$row = ['a' => "\0a", 'b' => "b\xff", 'c' => "c\0d", 'd' => '0', 'e' => 'retained'];
for ($i = 0; $i < 80; $i++) {
    $result = string_words($row);
}
var_dump($result, $row);
// Reassign one string while the other local strings are still live.
$a = $b = $c = $d = $e = '';
for ($i = 0; $i < 90; $i++) {
    $a = $row['a'];
    $b = $row['b'];
    $c = $row['c'];
    $d = $row['d'];
    $e = $row['e'];
}
var_dump(bin2hex($a), bin2hex($b), bin2hex($c), $d, $e);
// A shared string owner survives a later interpreted mutation of the source.
$held = $e;
$row['e'] = 'changed';
$e[0] = 'R';
var_dump($held, $e, $row['e']);

function string_parameter(string $text): int {
    if (!$text) { return 0; }
    if (str_contains($text, "\0")) { return strlen($text); }
    return strcmp($text, 'prefix');
}
$sum = 0;
foreach (['', '0', "\0x", "prefix\xff"] as $text) {
    for ($i = 0; $i < 80; $i++) {
        $sum += string_parameter($text);
    }
}
var_dump($sum);
// A non-single-byte ord argument must materialize every live string CV before
// the interpreter emits its deprecation and continues the original call.
function string_argument(array $row): int {
    $a = $row['a'];
    $b = $row['b'];
    $c = $row['c'];
    $d = $row['d'];
    $e = $row['e'];
    $first = ord($e);
    return $first + strlen($a) + strlen($b) + strlen($c) + strlen($d);
}
$row['e'] = 'Z';
for ($i = 0; $i < 80; $i++) { $result = string_argument($row); }
var_dump($result);
$row['e'] = 'long';
var_dump(string_argument($row));
"#;
    INTERPRETER_STRINGS_ASSOC, "interpreter/strings_assoc.php", r#"<?php

function score_request(array $req): float {
    if (!isset($req['active']) || !$req['active']) {
        return 0.0;
    }
    $path = $req['path'];
    if (!$path || !str_starts_with($path, '/api/')) {
        return -1.0;
    }
    $bonus = 0.0;
    if (str_contains($path, '/v2/') && str_ends_with($path, '.json')) {
        $bonus = 2.5;
    }
    if ($req['method'] === 'POST') {
        $bonus += 1.25;
    } elseif ($req['method'] !== 'GET') {
        return -2.0;
    }
    $cmp = strcmp($req['region'], 'us-east');
    $weight = ($cmp === 0) ? 1.0 : (($cmp < 0) ? 0.5 : 1.5);
    return ($req['price'] * $req['qty'] + $bonus) * $weight;
}

$req1 = [
    'active' => true,
    'path' => '/api/v2/orders.json',
    'method' => 'POST',
    'region' => 'us-east',
    'price' => 12.5,
    'qty' => 4,
];
$req2 = [
    'active' => true,
    'path' => '/api/v1/users',
    'method' => 'GET',
    'region' => 'eu-west',
    'price' => 8.0,
    'qty' => 3,
];
$req3 = [
    'active' => false,
    'path' => '/api/v2/ignored.json',
    'method' => 'GET',
    'region' => 'us-west',
    'price' => 99.0,
    'qty' => 1,
];
$req_null = [
    'active' => null,
    'path' => '/api/v2/null.json',
    'method' => 'GET',
    'region' => 'us-east',
    'price' => 1.0,
    'qty' => 1,
];

$sum = 0.0;
for ($i = 0; $i < 40; $i++) {
    $sum += score_request($req1);
    $sum += score_request($req2);
    $sum += score_request($req3);
}
echo "func_sum=" . $sum . "\n";
echo "null_score=" . score_request($req_null) . "\n";
echo "missing_score=" . score_request(['path' => '/api/x']) . "\n";
echo "str_price=" . score_request([
    'active' => true,
    'path' => '/api/v1/items',
    'method' => 'GET',
    'region' => 'us-east',
    'price' => 10,
    'qty' => 2,
]) . "\n";

// Hot loop with associative array read/write, isset, string predicates, and CV string writeback
$state = [
    'active' => true,
    'hits' => 0,
    'total' => 0.0,
    'path' => '/api/v2/products.json',
    'tag' => 'hot',
    'empty_str' => '',
    'zero_str' => '0',
    'null_val' => null,
];
$last_path = '';
$truthy_hits = 0;
$isset_hits = 0;
$cmp_acc = 0;

for ($i = 0; $i < 100; $i++) {
    if ($state['active'] && isset($state['path']) && !isset($state['missing']) && !isset($state['null_val'])) {
        $isset_hits++;
    }
    $p = $state['path'];
    if (str_starts_with($p, '/api/') && str_contains($p, 'products') && str_ends_with($p, '.json')) {
        $state['hits'] += 1;
        $state['total'] += 1.5;
        $last_path = $p;
    }
    if ($state['tag'] === 'hot' && $state['tag'] !== 'cold') {
        $cmp_acc += strcmp($state['tag'], 'alpha');
    }
    // PHP string truthiness edge cases: "" and "0" are falsy; "hot" is truthy
    if ($state['tag'] && !$state['empty_str'] && !$state['zero_str']) {
        $truthy_hits++;
    }
}

echo "loop_hits=" . $state['hits'] . "\n";
echo "loop_total=" . $state['total'] . "\n";
echo "loop_isset=" . $isset_hits . "\n";
echo "loop_truthy=" . $truthy_hits . "\n";
echo "loop_cmp=" . $cmp_acc . "\n";
echo "loop_last_path=" . $last_path . "\n";
echo "loop_count=" . count($state) . "\n";
echo "loop_is_array=" . (is_array($state) ? '1' : '0') . "\n";

$orig = ['hits' => 10, 'flag' => true];
$copy = $orig;
for ($i = 0; $i < 80; $i++) {
    if ($copy['flag']) {
        $copy['hits'] += 1;
    }
}
echo "cow_orig=" . $orig['hits'] . ",cow_copy=" . $copy['hits'] . "\n";

// Exact strcmp edge cases (byte diff + prefix length diff)
$pairs = [
    ['a', 'z'],
    ['z', 'a'],
    ['abc', 'abc'],
    ['a', 'ab'],
    ['ab', 'a'],
    ['', ''],
    ['', 'x'],
];
$out = [];
for ($i = 0; $i < 50; $i++) {
    $acc = 0;
    $acc += strcmp('a', 'z');
    $acc += strcmp('z', 'a');
    $acc += strcmp('a', 'ab');
    $acc += strcmp('ab', 'a');
    if ($i === 49) {
        $out[] = $acc;
    }
}
foreach ($pairs as [$a, $b]) {
    $res = 0;
    for ($k = 0; $k < 40; $k++) {
        $res = strcmp($a, $b);
    }
    $out[] = $res;
}
echo "strcmp=" . implode(',', $out) . "\n";
"#;
    INTERPRETER_TYPED_OBJECTS_AND_METHODS, "interpreter/typed_objects_and_methods.php", r#"<?php
declare(strict_types=1);

class Counter {
    public int $v = 0;
    public function inc(int $d): void {
        $this->v += $d;
    }
    public function get(): int {
        return $this->v;
    }
}

class FlexCounter {
    public $v = 0;
    public function inc(int $d): void {
        $this->v += $d;
    }
}

class HookedCounter {
    public int $v = 0 {
        set(int $x) => $x * 2;
    }
    public function inc(int $d): void {
        $this->v += $d;
    }
}

// 1. Hot direct property loop (AssignObjOp, PreIncObj, FetchObjR)
$c = new Counter();
for ($i = 0; $i < 2000; $i++) {
    $c->v += 2;
    $c->v++;
}
echo "direct=", $c->v, "\n";

// 2. Method call loop (`inc` and `get`)
$c2 = new Counter();
$acc = 0;
for ($i = 0; $i < 2000; $i++) {
    $c2->inc(3);
    $acc += $c2->get();
}
echo "method=", $c2->v, " acc=$acc\n";

// 3. Overflow inside untyped FlexCounter::inc (promotes to float!)
$f = new FlexCounter();
$f->v = PHP_INT_MAX - 50;
for ($i = 0; $i < 100; $i++) {
    $f->inc(1);
}
var_dump($f->v);

// 4. Overflow inside typed Counter::inc (throws TypeError!)
$t = new Counter();
$t->v = PHP_INT_MAX - 50;
try {
    for ($i = 0; $i < 100; $i++) {
        $t->inc(1);
    }
} catch (TypeError $e) {
    echo "typed_of=TypeError\n";
}

// 5. Each property read must invoke its hook.
$h = new HookedCounter();
for ($i = 0; $i < 10; $i++) {
    $h->inc(1);
}
echo "hooked=", $h->v, "\n";
"#;
    INTERPRETER_WIDE_CALLS, "interpreter/wide_calls.php", r#"<?php
function wideLeaf($a, $b, $c, $d, $e, $f, $g, $h) {
    return match ($a) {
        'n' => count($b) + strlen($c) + $d + $e + $f + $g + $h,
        's' => strlen($c), default => $h,
    };
}
function wideParent($key, $items, $text) {
    return wideLeaf($key, $items, $text, 4, 5, 6, 7, 8);
}
class WideReceiver {
    public int $serial = 0;
    function read($a, $b, $c, $d, $e) { return $a + $b + $c + $d + $e; }
    static function combine($a, $b, $c, $d, $e, $f) { return $a + $b + $c + $d + $e + $f; }
    function bump() { $this->serial = $this->serial + 1; }
}
class OtherWideReceiver extends WideReceiver {
    function read($a, $b, $c, $d, $e) { return $a - $b - $c - $d - $e; }
}
function throughMethod($obj, $a) { return $obj->read($a, 2, 3, 4, 5); }
function throughStatic($a) { return WideReceiver::combine($a, 2, 3, 4, 5, 6); }
function beforeSize($obj, $text) { $obj->bump(); return strlen($text); }
function writeLast($a, $b, $c, $d, $e, $f, $g, &$h) { $h += $a + $g; }
function bindWide($last) { writeLast(1, 2, 3, 4, 5, 6, 7, $last); return $last; }
function allArgs($first, ...$more) { return func_get_args(); }
function nineArgs($v) { return allArgs(1, 2, 3, 4, 5, 6, 7, $v, 9); }
function namedArgs($v) { return wideLeaf('s', [], $v, 4, h: 8, g: 7, f: 6, e: 5); }
function warmCalls($obj, $text) {
    $values = [1, 2, 3];
    return wideParent('n', $values, $text) + throughMethod($obj, 1)
        + throughStatic(1) + beforeSize($obj, $text) + bindWide(2) + namedArgs($text);
}
$first = new WideReceiver;
$second = new OtherWideReceiver;
$total = 0;
for ($i = 0; $i < 300; ++$i) {
    $total += warmCalls($first, "ab\0c");
    nineArgs($i);
}
var_dump($total, $first->serial, warmCalls($second, 'z'), $second->serial);
class StringProbe {
    public function __toString(): string { echo "convert\n"; return 'text'; }
}
var_dump(beforeSize($first, new StringProbe), $first->serial);
try { beforeSize($first, []); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($first->serial, wideParent('s', [], 'short'), wideParent('other', [], ''));
var_dump(nineArgs('last'), bindWide(9));
function lateFailure($ok) {
    if ($ok) { $last = 8; }
    return wideLeaf('n', [], '', 4, 5, 6, 7, $last);
}
for ($i = 0; $i < 100; ++$i) lateFailure(true);
set_error_handler(function ($level, $message) {
    echo $message, ' ', wideParent('n', [], 'nested'), "\n";
    return true;
});
var_dump(lateFailure(false));
restore_error_handler();
class WideConstruct {
    public $sum;
    function __construct($a, $b, $c, $d, $e) { $this->sum = $a + $b + $c + $d + $e; }
}
function callMany($fn, $v) {
    $instance = new WideConstruct(1, 2, 3, 4, $v);
    $n = $fn($v, 1, 2, 3, 4, 5);
    $ok = preg_match('/a/', 'ba', $matches, PREG_OFFSET_CAPTURE, 1);
    $s = sprintf('%s%s%s%s%s%s', 'a', 'b', 'c', 'd', 'e', 'f');
    return [$instance->sum, $n, $ok, $matches, $s];
}
$plus = 10;
$fn = fn($a, $b, $c, $d, $e, $f) => $plus + $a + $b + $c + $d + $e + $f;
for ($i = 0; $i < 300; ++$i) $result = callMany($fn, $i);
var_dump($result);
"#;
    #[cfg(feature = "ext-mbstring")]
    MBSTRING_ASCII_CASE_DISPATCH, "mbstring/ascii_case_dispatch.php", r#"<?php
// requires: mbstring
function explicitCase($s, $encoding) {
    return [bin2hex(mb_strtoupper($s, $encoding)), bin2hex(mb_strtolower($s, $encoding))];
}
function implicitCase($s) {
    return [bin2hex(mb_strtoupper($s)), bin2hex(mb_strtolower($s))];
}
$orig = mb_internal_encoding();
foreach (['UTF-8','ISO-8859-9','UTF-16LE','UTF-8'] as $encoding) {
    mb_internal_encoding($encoding);
    foreach (['I', 'i', "Az\0i", "One TWO", "a\0b\0", ""] as $s) {
        for ($i=0; $i<40; ++$i) {
            $a = implicitCase($s);
            $b = explicitCase($s, $encoding);
            if ($a !== $b) echo "different\n";
        }
        echo $encoding, " ", implode(",", $a), " ", implode(",", explicitCase($s, 'UTF-8')), "\n";
    }
}
mb_internal_encoding($orig);
foreach (["straße ΣΟΣ", "x\xffy", "a\0b", "ab'C dZ", "😀 ΑΣ aß"] as $s) {
    echo implode(",", explicitCase($s, 'utf8')), "\n";
    for ($mode = 0; $mode < 8; $mode++) echo bin2hex(mb_convert_case($s, $mode, 'UTF-8')), "\n";
}
try {
    explicitCase('ASCII', 'invalid-charset');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
"#;
    #[cfg(feature = "ext-mbstring")]
    MBSTRING_UTF8_LENGTH_SLICE, "mbstring/utf8_length_slice.php", r#"<?php
// requires: mbstring
$inputs = [
    '', "abc\0def", "\xEF\xBB\xBFΣ中文😀", "e\u{0301}🌏K",
    "\xC0\x80", "\xE0\x80\x80", "\xED\xA0\x80", "\xF4\x90\x80\x80",
    "\xF0\x9F\x92", "\xE2\x82", "\xC2", "\x80", "x\xF1\x80!y",
    str_repeat('a', 15) . "\xF0\x90\x80", str_repeat("Σ😀", 1024),
];
foreach ($inputs as $text) {
    $length = mb_strlen($text, 'UTF-8');
    var_dump($length, mb_check_encoding($text, 'UTF-8'), mb_strlen($text, 'UTF-8'));
    foreach ([[0, 0], [1, 2], [-2, null], [0, -1], [-4, -1], [1, PHP_INT_MAX], [PHP_INT_MAX, 1]] as [$start, $len]) {
        $part = mb_substr($text, $start, $len, 'UTF-8');
        echo strlen($part), ' ', bin2hex(substr($part, 0, 12)), "\n";
    }
}
foreach (['none', 'long', 'entity', 0xFFFD] as $mode) {
    mb_substitute_character($mode);
    echo bin2hex(mb_substr("a\xC0\x80b\xF0\x9F", 1, null, 'UTF-8')), "\n";
}
var_dump(mb_str_pad("😀", 10, "aΣ中🌏", STR_PAD_BOTH, 'UTF-8'));
var_dump(mb_check_encoding(['ok' => ['a', '中文']], 'UTF-8'));
var_dump(mb_check_encoding(["\xED\xA0\x80" => 'abc'], 'UTF-8'));
var_dump(mb_strlen("a\x00b\x00", 'UTF-16LE'), mb_substr("a\x00b\x00", 1, 1, 'UTF-16LE'));

$s = str_repeat("Σ😀", 4);
$copy = $s;
var_dump(mb_check_encoding($s, 'UTF-8'), mb_strlen($copy, 'utf8'));
$copy[0] = "\xff";
var_dump(mb_check_encoding($copy, 'UTF-8'), mb_strlen($copy, 'UTF-8'));
var_dump(mb_check_encoding($s, 'UTF-8'), mb_strlen($s, 'UTF-8'));
$s[1] = "\xff";
var_dump(mb_check_encoding($s, 'UTF-8'), mb_strlen($s, 'UTF-8'));
$t = str_repeat('a', 8);
var_dump(mb_check_encoding($t));
$t .= "\xF0\x90";
var_dump(mb_check_encoding($t), mb_strlen($t));
$enc = mb_internal_encoding();
foreach (['UTF-8', 'UTF-16LE', 'ISO-8859-1', 'UTF-8'] as $name) {
    mb_internal_encoding($name);
    foreach (["AΣ😀", "x\xff", "ab\0c"] as $v) {
        var_dump(mb_check_encoding($v), mb_strlen($v), mb_check_encoding($v, 'UTF-8'), mb_strlen($v, 'UTF-8'));
    }
}
mb_internal_encoding($enc);
foreach (['mb_strlen', 'mb_check_encoding'] as $func) {
    try {
        $func("ab", 'no-such-encoding');
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
foreach (['UTF-16BE', 'UTF-16LE', 'UTF-16'] as $encoding) {
    $text = mb_convert_encoding("A😀Σ", $encoding, 'UTF-8');
    foreach ([$text, $text . "\0"] as $bytes) {
        var_dump(mb_strlen($bytes, $encoding));
        echo bin2hex(mb_substr($bytes, 1, 1, $encoding)), "\n";
        echo bin2hex(mb_substr($bytes, -2, 1, $encoding)), "\n";
    }
}
$converted = mb_strtoupper(str_repeat('z', 3), 'UTF-8');
$converted[1] = "\xff";
var_dump(mb_check_encoding($converted, 'UTF-8'), mb_strlen($converted, 'UTF-8'));
"#;
    OOP_ADJACENT_PROPERTY_WRITES, "oop/adjacent_property_writes.php", r#"<?php
declare(strict_types=1);

// An interrupted run must leave the committed prefix visible exactly once.
class WriteRun {
    public int $a = 0, $b = 0, $d = 0;
    public mixed $c = null;
    public function update($n, $value, $next) {
        $this->a = $n + 1;
        $this->b = $value;
        $this->c = $next;
        $this->d = $n;
    }
}
class WatchWrite {
    public function __construct(private WriteRun $target) {}
    public function __destruct() {
        echo "drop ", $this->target->a, " ", $this->target->d, "\n";
        $this->target->a = -1;
    }
}
$o = new WriteRun;
$o->update(1, 2, null);
$o->update(2, 3, new WatchWrite($o));
$o->update(3, 4, 'after');
var_dump($o->a, $o->b, $o->c, $o->d);
try { $o->update(4, 'invalid', null); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($o->a, $o->b, $o->c, $o->d);
$alias =& $o->b;
$o->update(5, 6, null);
var_dump($alias, $o->c, $o->d);
unset($o->b);
$o->update(6, 7, false);
var_dump($alias, $o->b, $o->c, $o->d);

// Vary offsets at one site. A property hook can observe and change the prefix.
class OtherRun {
    public $padding = 'pad', $d, $c, $b, $a;
}
class HookRun {
    public $a, $c, $d;
    public int $b {
        set { echo "hook ", $this->a, " ", $value, "\n"; $this->b = $value + 1; }
    }
}
function writeTo($obj, $other, $n) {
    $obj->a = $n;
    $obj->b = $n;
    $obj->c = null;
    $obj->d = 7;
    $other->d = 8;
    var_dump($obj->a, $obj->b, $obj->c, $obj->d, $other->d);
}
$other = new OtherRun;
$hook = new HookRun;
foreach ([$o, $other, $o, $other, $hook, $hook, $o] as $n => $receiver) {
    writeTo($receiver, new WriteRun, $n);
}
var_dump($other->padding);

// A by-reference slot can change the source of a later assignment.
function writeAlias($obj, &$input) {
    $obj->a = 1;
    $obj->b = 2;
    $obj->c = $input;
    $obj->d = 4;
}
$s = 5;
for ($i = 0; $i < 3; ++$i) {
    if ($i === 2) $other->b =& $s;
    writeAlias($other, $s);
    var_dump($s, $other->c);
}

// A rebound closure can have a different write scope at the same site.
class RestrictedRun {
    public $a, $c;
    public private(set) int $b = 0;
}
$write = static function ($dest, $n) {
    $dest->a = $n;
    $dest->b = $n;
    $dest->c = $n;
};
$inside = $write->bindTo(null, RestrictedRun::class);
$restricted = new RestrictedRun;
$inside($restricted, 1);
$inside($restricted, 2);
try { $write($restricted, 3); } catch (Error $e) { echo $e->getMessage(), "\n"; }
var_dump($restricted->a, $restricted->b, $restricted->c);

// An undefined source must warn after the preceding write, before the next.
function writeSource($target, $n) {
    if ($n < 2) $value = $n;
    $target->a = $n;
    $target->b = $value;
    $target->c = $n;
}
$target = new OtherRun;
writeSource($target, 0);
writeSource($target, 1);
set_error_handler(function ($level, $message) use ($target) {
    echo $message, " ", $target->a, " ", $target->b, " ", $target->c, "\n";
    throw new Exception('stop');
});
try { writeSource($target, 2); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
restore_error_handler();
var_dump($target->a, $target->b, $target->c);
"#;
    OOP_BORROWED_ARRAY_PROPERTY_CONSUMERS, "oop/borrowed_array_property_consumers.php", r#"<?php
class BorrowedArrayBox {
    public $items = ['present' => null, 1 => 'one', '01' => 0, '' => 'empty key'];
}

class BorrowedArrayHook {
    public array $items {
        get {
            echo "hook\n";
            return ['present' => null];
        }
    }
}

class BorrowedArrayMagic {
    public function __isset($name) { echo "isset $name\n"; return true; }
    public function __get($name) { echo "get $name\n"; return ['present' => 1]; }
}

function propertyHasKey($object, $key): bool {
    if (array_key_exists($key, $object->items)) {
        return true;
    }
    return false;
}

function propertyArrayCount($object): int {
    return count($object->items);
}

function propertyKeyIsset($object, $key): bool {
    return isset($object->items[$key]);
}

function propertyKeyEmpty($object, $key): bool {
    return empty($object->items[$key]);
}

function checkPropertyArray($object, $key) {
    var_dump(
        propertyHasKey($object, $key),
        propertyArrayCount($object),
        propertyKeyIsset($object, $key),
        propertyKeyEmpty($object, $key),
    );
}

$box = new BorrowedArrayBox;
foreach (['present', 'present', 'missing', '1', 1, '01', true] as $key) {
    checkPropertyArray($box, $key);
}

set_error_handler(function ($level, $message) use ($box) {
    echo $message, "\n";
    $box->items = ['replacement' => 1];
    return true;
});
var_dump(propertyHasKey($box, null), propertyHasKey($box, 'replacement'));
restore_error_handler();

$alias =& $box->items;
$alias = ['present' => false];
checkPropertyArray($box, 'present');
$alias = new ArrayObject(['present' => 1]);
var_dump(propertyArrayCount($box), propertyKeyIsset($box, 'present'), propertyKeyEmpty($box, 'present'));
try {
    propertyHasKey($box, 'present');
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}

foreach ([new BorrowedArrayHook, new BorrowedArrayMagic] as $other) {
    checkPropertyArray($other, 'present');
}
"#;
    OOP_BORROWED_STRING_PROPERTY_CONSUMERS, "oop/borrowed_string_property_consumers.php", r#"<?php
class BorrowedPropertyText {
    public $text = "a\0b";
}

class BorrowedPropertyHook {
    public string $text {
        get {
            echo "hook\n";
            return "a\0b";
        }
    }
}

class BorrowedPropertyMagic {
    public string $text;

    public function __get($name) {
        echo "magic $name\n";
        return "a\0b";
    }
}

class BorrowedPropertyComparison {
    private const STATE = "a\0b";
    private string $text = self::STATE;

    public function matches(): bool {
        return self::STATE === $this->text;
    }
}

function propertyEquals($object, $expected): bool {
    if ($object->text === $expected) {
        return true;
    }
    return false;
}

function propertyDiffers($object): bool {
    return "a\0b" !== $object->text;
}

function propertyLength($object): int {
    return strlen($object->text);
}

$comparison = new BorrowedPropertyComparison;
var_dump($comparison->matches(), $comparison->matches());
$object = new BorrowedPropertyText;
for ($i = 0; $i < 3; ++$i) {
    var_dump(propertyEquals($object, "a\0b"), propertyDiffers($object), propertyLength($object));
}
$object->text = 'different';
var_dump(propertyEquals($object, "a\0b"), propertyDiffers($object), propertyLength($object));

$alias = &$object->text;
$alias = "ab";
var_dump(propertyEquals($object, "ab"), propertyDiffers($object), propertyLength($object));
$alias = 23;
var_dump(propertyEquals($object, "23"), propertyDiffers($object), propertyLength($object));
$alias = [];
try {
    propertyLength($object);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}

$magic = new BorrowedPropertyMagic;
unset($magic->text);
foreach ([new BorrowedPropertyHook, $magic] as $other) {
    var_dump(propertyEquals($other, "a\0b"), propertyDiffers($other), propertyLength($other));
}
"#;
    OOP_CACHED_INTEGER_PROPERTY_READS, "oop/cached_integer_property_reads.php", r#"<?php
class BorrowedIntegerProperty {
    public $value = 12;

    public function compare($other) {
        return $this->value <=> $other;
    }
}

class BorrowedIntegerGetter {
    public function __get($name) {
        echo "get $name\n";
        return 12;
    }
}

function addProperty($object, $other) {
    return $other + $object->value;
}

function subtractProperty($object, $other) {
    return $object->value - $other;
}

function compareProperty($object, $other) {
    if ($other < $object->value) {
        return $object->value & $other;
    }
    return $other === $object->value;
}

function multiplyProperties($object) {
    return $object->value * $object->value;
}

function sumProperty($object, $values) {
    $sum = 0;
    foreach ($values as $value) {
        $object->value = $value;
        $sum += $object->value;
    }
    return $sum;
}

$box = new BorrowedIntegerProperty;
foreach ([5, 12, 15, 3] as $other) {
    var_dump(addProperty($box, $other), subtractProperty($box, $other),
        compareProperty($box, $other), multiplyProperties($box), $box->compare($other));
}
var_dump(sumProperty($box, [1, 2, 4, 1.5, 3, '7', 8]));

$box->value = PHP_INT_MAX;
var_dump(addProperty($box, 1), multiplyProperties($box));
$box->value = PHP_INT_MIN;
var_dump(subtractProperty($box, 1));

$alias =& $box->value;
$alias = 9;
var_dump(addProperty($box, 3), compareProperty($box, 9));
$alias = '9';
var_dump(addProperty($box, 3), compareProperty($box, 9));
$alias = 2.5;
var_dump(addProperty($box, 3), $box->compare(3));
$alias = ['property' => 'value'];
var_dump(addProperty($box, ['left' => 'value']));

$getter = new BorrowedIntegerGetter;
var_dump(addProperty($getter, 2), subtractProperty($getter, 2), multiplyProperties($getter));
"#;
    OOP_CACHED_PROPERTY_REFERENCES, "oop/cached_property_references.php", r#"<?php
class AliasBox {
    public $item;
}
class IntBox {
    public int $item = 2;
}
class WatchesItem {
    public function __construct(private AliasBox $owner, private bool $fail) {}
    public function __destruct() {
        echo "drop ", json_encode($this->owner->item), "\n";
        $this->owner->item = 'changed';
        if ($this->fail) throw new RuntimeException('drop');
    }
}
function replaceItem($target, $value) { $target->item = $value; }
$target = new AliasBox;
$alias =& $target->item;
foreach ([1, 2, [3], 'text', null, new stdClass] as $value) {
    replaceItem($target, $value);
    var_dump($value === $alias);
}
unset($alias);
foreach ([false, true, false] as $fail) {
    replaceItem($target, new WatchesItem($target, $fail));
    try {
        replaceItem($target, ['new']);
    } catch (RuntimeException $e) {
        echo "caught ", $e->getMessage(), "\n";
    }
    var_dump($target->item);
}
$typed = new IntBox;
$target->item =& $typed->item;
foreach (['21', 22, 'x', [], 23] as $value) {
    try {
        replaceItem($target, $value);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
    var_dump($target->item, $typed->item);
}
unset($target->item);
replaceItem($target, 'separate');
var_dump($target->item, $typed->item);
function writeTemporaryItem($box, $i) {
    $box->item = ['index' => $i];
}
$alias =& $target->item;
for ($i = 0; $i < 8; ++$i) {
    if (($i & 3) === 0) gc_collect_cycles();
    replaceItem($target, $i);
    $snapshot = $alias;
    writeTemporaryItem($target, $i);
    var_dump($snapshot, $alias['index']);
}
"#;
    OOP_CLASS_CONSTANT_STRINGS, "oop/class_constant_strings.php", r#"<?php
class ConstantStrings {
    const WORD = 'blue';
    const JOIN = 'blue' . ' ' . ('red' . '!');
    const BLANK = '';
    const COPY = self::WORD;
    const BYTES = "\0" . "\xff";
    #[Deprecated] const LABEL = 'a' . 'b';
    #[Deprecated] const LATE = RUNTIME_WORD . 'c';
    public function check($v = self::LABEL, $w = self::LATE) { var_dump($v, $w); }
}
define('RUNTIME_WORD', str_repeat('y', 3));
set_error_handler(function ($level, $message) { echo "$message\n"; });
debug_zval_dump(ConstantStrings::WORD, ConstantStrings::JOIN, ConstantStrings::BLANK, ConstantStrings::COPY);
var_dump(bin2hex(ConstantStrings::BYTES));
$c = new ConstantStrings;
$c->check();
$c->check();
restore_error_handler();
"#;
    OOP_CLOSURE_BINDING, "oop/closure_binding.php", r#"<?php
// Closure binding: the dummy scope of an unscoped rebind, closure comparison,
// getCurrent() on a fake closure, an internal scope being refused, the array
// cast, and the synthesized __invoke's diagnostics.

class A { private $x = 0; public function getIncrementor() { return function () { return ++$this->x; }; } }
class B extends A { private $x = 10; }

$ca = (new A)->getIncrementor();
// a scope-less bindTo gives the closure a dummy scope of Closure
$cb = $ca->bindTo(new B);
try { $cb(); } catch (Error $e) { echo $e->getMessage(), "\n"; }

// fake closures compare by the callable they wrap
class Foo { function method() {} function method2() {} public function __call($n, $a) {} }
$foo = new Foo;
var_dump(Closure::fromCallable([$foo, 'method']) == Closure::fromCallable([$foo, 'method']));
var_dump(Closure::fromCallable([$foo, 'method']) == Closure::fromCallable([$foo, 'method2']));
var_dump(Closure::fromCallable('strlen') == Closure::fromCallable('strlen'));

// getCurrent() rejects a fake closure
function plain() { var_dump(Closure::getCurrent()); }
try { plain(...)(); } catch (Error $e) { echo $e->getMessage(), "\n"; }

// an internal class cannot be a scope
try { (function () {})->call(new stdClass); } catch (Error $e) { echo $e->getMessage(), "\n"; }

// (array) on a Closure keeps the object as element 0
$arr = (array) function () {};
var_dump(count($arr), $arr[0] instanceof Closure);

// the synthesized __invoke reports the closure's own name
class TA {} class TB {}
$t = function (TA $a) {};
try { $t->__invoke(new TB); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }

// an internal function's `iterable` reflects as Traversable|array
$p = (new ReflectionFunction('iterator_to_array'))->getParameters()[0];
var_dump((string) $p->getType(), get_class($p->getType()));
"#;
    OOP_CONSTRUCTOR_ENTRY, "oop/constructor_entry.php", r#"<?php
class EntryBase {
    private const FLAG = 'base';
    public $values;
    function __construct($key, $value = 5) {
        $this->values = [self::FLAG, static::class, $key, $value, func_get_args()];
        if ($key === 'fail') throw new Exception('failed');
        if ($key === 'pause') $this->values[] = Fiber::suspend($value);
    }
    function __destruct() { echo 'drop ', $this->values[2], "\n"; }
}
class EntryChild extends EntryBase {}
class EntryAlias {
    function __construct(&$n) { ++$n; }
}
class EntryTyped {
    function __construct(public int $n, public string $label = 'ok') {}
}
class EntryEmpty {}
class EntryHidden {
    private function __construct(public $v) {}
    static function make($v) { return new EntryHidden($v); }
}
function entryValue($n) {
    echo 'evaluate ', $n, "\n";
    return $n;
}
function enter($i) {
    $a = new EntryChild('first', $i);
    $b = new EntryBase('default');
    var_dump($a->values, $b->values);
    var_dump((new EntryChild('extra', $i, 42))->values);
    var_dump((new EntryChild(value: $i, key: 'named'))->values);
    var_dump((new EntryChild(...['unpacked', $i]))->values);
    var_dump((new EntryChild('nested', entryValue($i)))->values);
    try {
        new EntryChild('fail', $i);
    } catch (Exception $e) { echo $e->getMessage(), "\n"; }
    new EntryAlias($i);
    var_dump($i, (new EntryTyped($i))->n);
    try {
        new EntryTyped([]);
    } catch (TypeError $e) { echo get_class($e), "\n"; }
    new EntryEmpty(entryValue($i));
    var_dump(EntryHidden::make($i)->v);
    try {
        new EntryHidden($i);
    } catch (Error $e) { echo $e->getMessage(), "\n"; }
    unset($a, $b);
}
foreach ([1, 5, 11] as $i) enter($i);
$fiber = new Fiber(fn() => new EntryChild('pause', 7));
var_dump($fiber->start());
$fiber->resume(29);
var_dump($fiber->getReturn()->values);
unset($fiber);
"#;
    OOP_CONSTRUCTOR_RECEIVER, "oop/constructor_receiver.php", r#"<?php
// The caller's NEW result and the constructor frame each own one receiver.
class Receiver {
    function __construct($mode = null) {
        debug_zval_dump($this);
        $alias = $this;
        debug_zval_dump($this);
        unset($alias);
        if ($mode === 'suspend') {
            Fiber::suspend(WeakReference::create($this));
            debug_zval_dump($this);
        } elseif ($mode === 'fail') {
            throw new Exception('failed');
        }
    }
    function __destruct() { echo "destroy\n"; }
}
class ChildReceiver extends Receiver {}
function makeReceiver($mode) {
    return new ChildReceiver($mode);
}
foreach ([null, 'fail', null] as $mode) {
    try {
        $obj = makeReceiver($mode);
        debug_zval_dump($obj);
        unset($obj);
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
$obj = new Receiver(mode: 'named');
$obj->__construct();
unset($obj);
new Receiver(...['unpack']);
$fiber = new Fiber(fn() => makeReceiver('suspend'));
$watch = $fiber->start();
var_dump($watch->get() instanceof ChildReceiver);
$fiber->resume();
unset($fiber);
var_dump($watch->get());
"#;
    OOP_DECLARED_APPEND_TRANSITIONS, "oop/declared_append_transitions.php", r#"<?php
// Reuse each instruction across guard hits, misses and a return to ordinary storage.
class AppendState {
    public array $items = [];
    public function add($v) { $this->items[] = $v; }
}
class SetterState { public private(set) array $items = [1]; }
class FrozenState { public function __construct(public readonly array $items = [1]) {} }
class HookState {
    public array $storage = [1];
    public array $items { &get { echo "hook\n"; return $this->storage; } }
}
class MagicState {
    public array $storage = [1];
    public function &__get($name) { echo "magic $name\n"; return $this->storage; }
}
function appendScalar($o, $value) { $o->items[] = $value; }
function makeScalar($value) { echo "rhs $value\n"; return "v$value"; }
function appendTemp($o, $value) { $o->items[] = makeScalar($value); }
function showState($o) { echo json_encode(get_object_vars($o), JSON_THROW_ON_ERROR), "\n"; }

$o = new AppendState;
foreach ([0, true, 1.5, 's', null, [4], 7] as $v) appendScalar($o, $v);
$copy = $o->items;
appendTemp($o, 7);
appendTemp($o, 8);
unset($o->items[8]);
appendTemp($o, 9);
unset($o->items[1]);
$o->add(10);
echo json_encode($copy), "\n";
showState($o);
$alias =& $o->items;
appendScalar($o, 11);
echo json_encode($alias), "\n";
unset($alias);
$o->items = ['mixed' => 1];
appendTemp($o, 12);
showState($o);
$o->items = [PHP_INT_MAX => 1];
try { appendTemp($o, 13); }
catch (Throwable $e) { echo $e::class, ' ', $e->getMessage(), "\n"; }
showState($o);

$reflection = new ReflectionClass(AppendState::class);
$lazy = $reflection->newLazyGhost(function ($object) {
    echo "initialize\n";
    $object->items = ['initialized'];
});
foreach ([new AppendState, new HookState, new MagicState, $lazy,
          new FrozenState, new SetterState, new AppendState] as $item) {
    foreach ([14, 15] as $i) {
        try { appendTemp($item, $i); }
        catch (Throwable $e) { echo $e::class, ' ', $e->getMessage(), "\n"; }
    }
    showState($item);
}

$o = new AppendState;
$o->add(1);
set_error_handler(function ($level, $message) use ($o) {
    echo "warning $message\n";
    $o->items = [20];
    $o->add(21);
});
try { $o->items[] = $missing; }
finally { restore_error_handler(); }
showState($o);
$f = new Fiber(function () use ($o) { $o->items[] = Fiber::suspend('pause'); });
echo $f->start(), "\n";
$o->items = [22];
$f->resume(23);
echo ($o->items[] = 24), "\n";
showState($o);
"#;
    OOP_DECLARED_LOCATION_REENTRY, "oop/declared_location_reentry.php", r#"<?php
class DeclaredLocationTarget {
    public array $items = [];
    public string $text = 'start';
    public mixed $value = null;
    public ?int $nullable;
    public array $hooked = [] {
        &get { return $this->hooked; }
    }
}
$object = new DeclaredLocationTarget;
set_error_handler(static function (int $level, string $message) use ($object): bool {
    echo $message, "\n";
    $object->items = ['handler' => 11];
    return true;
});
$object->items[1.5]['leaf'] = 23;
restore_error_handler();
var_dump($object->items);

set_error_handler(static function (int $level, string $message) use ($object): bool {
    echo $message, "\n";
    $object->text = 'replacement';
    return true;
});
$object->text .= [];
restore_error_handler();
var_dump($object->text);
$items =& $object->items;
$object->items['handler'] += 2;
$nullable =& $object->nullable;
var_dump($items, $nullable);
$object->hooked[] = 7;
var_dump($object->hooked);

class DeclaredLocationCleanup {
    public function __construct(private WeakReference $target) {}
    public function __destruct() {
        $object = $this->target->get();
        var_dump($object->value);
        $object->value = 'cleanup';
    }
}
$object->value = new DeclaredLocationCleanup(WeakReference::create($object));
$object->value = 'replacement';
var_dump($object->value);

$class = new ReflectionClass(DeclaredLocationTarget::class);
$ghost = $class->newLazyGhost(static function (DeclaredLocationTarget $object): void {
    $object->items = ['ghost' => []];
});
$ghost->items['ghost'][] = 1;
var_dump($ghost->items);
$proxy = $class->newLazyProxy(static fn() => new DeclaredLocationTarget);
$proxy->items['proxy'] = 2;
$proxyItems =& $proxy->items;
$proxyItems['bound'] = 3;
var_dump($proxy->items);

$property = new ReflectionProperty(DeclaredLocationTarget::class, 'items');
$property->setRawValue($object, ['raw' => []]);
$object->items['raw'][] = 4;
var_dump($object->items);
"#;
    OOP_DECLARED_PROPERTY_APPEND_GUARDS, "oop/declared_property_append_guards.php", r#"<?php
// Exercise the guarded declared-property append and its fallback cases.
class AppendBox {
    public array $items = [];
    public readonly array $frozen;
    public function __construct() { $this->frozen = [0]; }
    public function add($v) { $this->items[] = $v; }
    public function frozenAdd() { try { $this->frozen[] = 1; } catch (Throwable $e) { echo get_class($e), "\n"; } }
}
$b = new AppendBox;
$b->add(1); $b->add('x'); $b->add(2.5); var_dump($b->items);
$alias =& $b->items; $b->add(3); var_dump($alias);
$b->items = []; for ($i = 0; $i < 12; ++$i) { $b->add($i); } var_dump(count($b->items), $b->items[11]);
$b->frozenAdd();

class MagicAppend {
    public array $known = [];
    public function __set($name, $value) { echo "magic:$name:$value\n"; }
}
$m = new MagicAppend; $m->known[] = 7; $m->missing[] = 8; var_dump($m->known);

class TypedAppend { public int $value; }
$t = new TypedAppend;
try { $t->value[] = 1; } catch (Throwable $e) { echo get_class($e), "\n"; }
"#;
    OOP_DECLARED_PROPERTY_CACHE, "oop/declared_property_cache.php", r#"<?php
class ParentSlot {
    private $value = 'private';
}
class PublicSlot extends ParentSlot {
    public $padding = 'padding';
    public $value = 'public';
    public function __get($name) { return "magic $name"; }
}
class OtherSlot {
    public $value = 'other';
}

$read = static function ($obj) { return $obj->value; };
$privateRead = $read->bindTo(null, ParentSlot::class);
$obj = new PublicSlot;
foreach ([$obj, $obj, new OtherSlot, $obj] as $receiver) {
    var_dump($read($receiver));
}
var_dump($privateRead($obj), $privateRead($obj), $read($obj));
$value =& $obj->value;
$value = 'updated';
var_dump($read($obj), $read($obj));
unset($obj->value);
var_dump($read($obj), $privateRead($obj));

class TypedSlot {
    public int $value = 4;
    public function readThis() { return $this->value; }
}
$typed = new TypedSlot;
var_dump($typed->readThis(), $typed->readThis(), $read($typed), $read($typed));
unset($typed->value);
try {
    $read($typed);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

$ghost = (new ReflectionClass(TypedSlot::class))->newLazyGhost(function ($obj) {
    echo "initialized\n";
    $obj->value = 32;
});
var_dump($read($ghost), $ghost->readThis(), $read($ghost));

class HookedSlot {
    private int $reads = 0;
    public int $value { get => ++$this->reads; }
}
$hook = new HookedSlot;
var_dump($read($hook), $read($hook), $read(new OtherSlot));

function readDays($obj) { return $obj->days; }
$ordinary = new class { public $days = 7; };
$interval = new DateInterval('P2D');
var_dump(readDays($ordinary), readDays($ordinary), readDays($interval), readDays($ordinary));
"#;
    OOP_DECLARED_PROPERTY_WRITE_CACHE, "oop/declared_property_write_cache.php", r#"<?php
class CounterSlot {
    public int $value = 0;
}
class PlainSlot {
    public $padding = 'keep';
    public $value = 0;
    public function __set($name, $value) { echo "magic $name $value\n"; }
}
function writeValue($obj, $value) { $obj->value = $value; }
function addValue($obj, $value) { $obj->value += $value; }
function subtractValue($obj, $value) { $obj->value -= $value; }

$counter = new CounterSlot;
$plain = new PlainSlot;
foreach ([$counter, $counter, $plain, $counter, $plain] as $i => $receiver) {
    writeValue($receiver, $i * 2);
    addValue($receiver, 3);
    subtractValue($receiver, 2);
    var_dump($receiver->value);
}
var_dump($plain->padding);
writeValue($counter, '34');
var_dump($counter->value);
try {
    writeValue($counter, new stdClass);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
$alias =& $counter->value;
writeValue($counter, 21);
addValue($counter, 8);
var_dump($alias);

writeValue($plain, PHP_INT_MAX);
addValue($plain, 1);
var_dump(is_float($plain->value));
unset($plain->value);
writeValue($plain, 99);

class ScopedWriteSlot {
    public private(set) int $value = 0;
}
$scoped = new ScopedWriteSlot;
$setter = static function ($target, $n) { $target->value = $n; };
$inside = $setter->bindTo(null, ScopedWriteSlot::class);
$inside($scoped, 10);
$inside($scoped, 11);
try {
    $setter($scoped, 12);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($scoped->value);

class DestructingSlotValue {
    public function __construct(private PlainSlot $target) {}
    public function __destruct() {
        echo "destroy ", $this->target->value, "\n";
        $this->target->value = 100;
    }
}
$plain = new PlainSlot;
writeValue($plain, new DestructingSlotValue($plain));
writeValue($plain, 40);
var_dump($plain->value);

function stepValue($object) {
    return [$object->value++, ++$object->value, $object->value--, --$object->value];
}

function combineValue($object, $amount) {
    return [
        $object->value += $amount, $object->value -= 1, $object->value *= 3,
        $object->value &= 15, $object->value |= 4, $object->value ^= 1,
    ];
}

$meter = new CounterSlot;
$otherMeter = new PlainSlot;
foreach ([$meter, $meter, $otherMeter, $meter, $otherMeter] as $object) {
    var_dump(stepValue($object), combineValue($object, 4), $object->value);
}
$alias = &$meter->value;
var_dump(stepValue($meter), combineValue($meter, 3), $alias);
$alias = PHP_INT_MAX;
try {
    stepValue($meter);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($alias === PHP_INT_MAX);

class HookedCounterSlot {
    public int $value = 4 {
        get {
            echo "read hook\n";
            return $this->value;
        }
        set {
            echo "write hook\n";
            $this->value = $value;
        }
    }
}
var_dump(stepValue(new HookedCounterSlot));
"#;
    OOP_DECLARED_ROW_TRANSFER, "oop/declared_row_transfer.php", r#"<?php
class RowBox {
    public array $items = [];
    public function append($row) { $this->items[] = $row; }
}
function addRow($box, $row) { $box->items[] = $row; }
$box = new RowBox;
$n = 0;
$row = ['id' => 0, 'live' => &$n];
for ($i = 0; $i < 40; ++$i) {
    $row['id'] = $i;
    if ($i & 1) $box->append($row);
    else addRow($box, $row);
    if ($i === 4) $copy = $box->items;
}
$n = 7;
$row['id'] = -1;
$box->items[2]['id'] = 200;
echo json_encode([$copy, $box->items[0], $box->items[2], $box->items[39], $row]), "\n";
$box->items = [[1],[2]];
$box->items[] = $box->items;
$box->append($box->items);
$alias =& $box->items;
addRow($box, $alias);
echo json_encode($alias), "\n";
unset($alias);
class RowOwner {
    function __construct(public $key) {}
    function __destruct() { echo 'drop ', $this->key, "\n"; }
}
$box = new RowBox;
for ($i = 0; $i < 10; ++$i) $box->items[] = [new RowOwner($i)];
$saved = $box->items;
$box->append([new RowOwner('last')]);
unset($box);
echo "saved\n";
unset($saved);
"#;
    OOP_DIRECT_PROPERTY_PATHS, "oop/direct_property_paths.php", r#"<?php
function receiveItems($items) { return $items; }
function changeItems(&$items) { $items[0] += 10; }
function sendItems($object, $callable) { return $callable($object->items); }
function storeItem($object, $key, $value) { $object->items[$key] = $value; }
class DirectItems {
    public array $items = [1, 2];
    function store($key, $value) { $this->items[$key] = $value; }
    function read() { return receiveItems($this->items); }
}
$box = new DirectItems;
$copy = $box->read();
for ($i = 0; $i < 8; ++$i) {
    $box->store($i & 1, $i);
    storeItem($box, 1, $i + 10);
}
var_dump($copy, sendItems($box, 'receiveItems'));
$snapshot = sendItems($box, 'receiveItems');
sendItems($box, 'changeItems');
var_dump($snapshot, $box->read());
$alias =& $box->items[1];
storeItem($box, 1, 33);
var_dump($alias);
unset($box->items[0]);
storeItem($box, 0, 22);
storeItem($box, -1, 44);
storeItem($box, 'key', 55);
var_dump($box->read());

class PrivateItems {
    private array $items = [3];
    public function read() { return receiveItems($this->items); }
    public function store($value) { $this->items[0] = $value; }
}
class OtherItems extends PrivateItems {
    public array $items = [9];
}
$other = new OtherItems;
$other->store(12);
storeItem($other, 0, 24);
var_dump($other->read(), sendItems($other, 'receiveItems'));

class GuardedItems {
    public private(set) array $items = [0];
}
class FrozenItems {
    public function __construct(public readonly array $items = [0]) {}
}
class HookItems {
    public array $items { get { echo "get\n"; return [4]; } }
}
class MagicItems {
    public function __get($key) { echo "read $key\n"; return [8]; }
}
class UninitializedItems {
    public array $items;
}
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
foreach ([new GuardedItems, new FrozenItems, new HookItems, new MagicItems, new UninitializedItems] as $obj) {
    try {
        var_dump(sendItems($obj, 'receiveItems'));
    } catch (Error $e) { echo $e->getMessage(), "\n"; }
    try {
        storeItem($obj, 0, 7);
    } catch (Error $e) { echo $e->getMessage(), "\n"; }
    var_dump($obj->items);
}
restore_error_handler();
class ItemCleanup {
    public function __destruct() { echo "free item\n"; }
}
$box->items = [new ItemCleanup];
storeItem($box, 0, 60);
var_dump($box->items);

// A packed append can reuse a bucket only after separating shared arrays.
// A failed guard must leave a temporary available to the ordinary write.
function appendItem($box, $value) { $box->items[] = $value; }
function appendPair($box, $key) { $box->items[] = [$key, $key + 1]; }
$box = new DirectItems;
$before = $box->items;
for ($i = 0; $i < 10; ++$i) {
    appendItem($box, [$i]);
    appendPair($box, $i);
}
var_dump($before, count($box->items), $box->items[7], $box->items[8], $box->items[16]);
$box->items = [1];
$box->items[] = $box->items;
$box->items[] = new ItemCleanup;
var_dump($box->items[1]);
unset($box->items[2]);
appendPair($box, 4);
var_dump(array_keys($box->items), $box->items[3]);
$alias =& $box->items;
appendItem($box, ['shared']);
var_dump($alias[4]);
foreach ([new GuardedItems, new FrozenItems] as $obj) {
    try {
        appendItem($obj, [5]);
    } catch (Error $e) { echo $e->getMessage(), "\n"; }
    var_dump($obj->items);
}
"#;
    OOP_DYNAMIC_LOCATION_REENTRY, "oop/dynamic_location_reentry.php", r#"<?php
#[AllowDynamicProperties]
class DynamicLocationTarget {}
class DynamicLocationMutation {
    public function __construct(
        public object $target,
        public int $grow,
        public bool $reinsert = true,
        public bool $compact = false,
    ) {}
    public function __toString(): string {
        unset($this->target->x);
        if ($this->compact) {
            for ($i = 0; $i < 4; $i++) { unset($this->target->{"k$i"}); }
        }
        for ($i = 0; $i < $this->grow; $i++) { $this->target->{"z$i"} = $i; }
        if ($this->reinsert) { $this->target->x = 'NEW'; }
        return 'rhs';
    }
}
foreach ([0, 3, 8, 20] as $grow) {
    $object = new DynamicLocationTarget;
    $object->x = 'OLD';
    $object->x .= new DynamicLocationMutation($object, $grow);
    var_dump($grow, $object->x ?? 'missing', $object->z0 ?? 'missing');
}
$object = new DynamicLocationTarget;
$object->x = 'OLD';
$object->x .= new DynamicLocationMutation($object, 0, false);
var_dump(isset($object->x));

$object = new DynamicLocationTarget;
$object->x = 'OLD';
for ($i = 0; $i < 7; $i++) { $object->{"k$i"} = $i; }
$object->x .= new DynamicLocationMutation($object, 1, true, true);
var_dump($object->x, $object->k4, $object->z0);

// Nested array mutation temporarily takes the value out of a still-live bucket.
$object = new DynamicLocationTarget;
$object->items[] = 1;
$object->items[] = 2;
$object->items['nested'][] = 3;
$object->items['nested'][] = 4;
$reference =& $object->items;
$reference[] = 5;
var_dump($object->items);

// Coercion can reenter property writes without retaining a table borrow.
class DynamicLocationTypedSource { public string $value = 'typed'; }
$typed = new DynamicLocationTypedSource;
$object = new DynamicLocationTarget;
$object->x =& $typed->value;
$object->x = new class($object) {
    public function __construct(public object $target) {}
    public function __toString(): string {
        for ($i = 0; $i < 3; $i++) { $this->target->{"p$i"} = $i; }
        return 'converted';
    }
};
var_dump($typed->value, $object->x, $object->p2);
"#;
    OOP_DYNAMIC_PROPERTY_READS, "oop/dynamic_property_reads.php", r#"<?php
#[AllowDynamicProperties]
class DynamicRow {
    function read() { return $this->value; }
}
class DeclaredRow { public int $value = 33; }
class ExtendedRow extends stdClass {}
class HiddenRow { private int $value = 44; }
class HookedRow {
    public int $value { get { echo "hook\n"; return 55; } }
}
class MagicRow extends DynamicRow {
    function __get($name) { echo "get $name\n"; return 66; }
    function __isset($name) { echo "isset $name\n"; return false; }
}
function readRow($row) { return $row->value; }
function defaultRow($row) { return $row->value ?? 'missing'; }
function writeRow($row, $value) { $row->value = $value; }
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
$a = new DynamicRow;
$b = new DynamicRow;
$a->value = 11;
$b->other = -1;
$b->value = 22;
$std = (object)['value' => 77, '1' => 'numeric'];
$magic = new MagicRow;
foreach ([$a, new DeclaredRow, $b, $std, $magic, new HiddenRow, new HookedRow, $a] as $row) {
    var_dump(defaultRow($row));
    try {
        var_dump(readRow($row));
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
$magic->value = 88;
var_dump($magic->read(), defaultRow($magic));
unset($magic->value);
var_dump($magic->read(), defaultRow($magic));
foreach ([$a, $std] as $row) {
    unset($row->value);
    var_dump(readRow($row), defaultRow($row));
    for ($i = 0; $i < 32; ++$i) $row->{"other$i"} = $i;
    writeRow($row, 9);
    writeRow($row, 10);
    var_dump(readRow($row));
    $alias =& $row->value;
    $snapshot = readRow($row);
    writeRow($row, null);
    var_dump($snapshot, $alias, defaultRow($row));
    $alias = [1, 2];
    $snapshot = readRow($row);
    $alias[] = 3;
    var_dump($snapshot, readRow($row));
    unset($alias);
}
var_dump($std->{'1'});
class RowChild {
    function __destruct() { echo "released\n"; }
}
function &rowAlias(&$value) { return $value; }
foreach ([new DynamicRow, new stdClass, new ExtendedRow] as $row) {
    $row->value = 0;
    $word = str_repeat('x', 5);
    writeRow($row, $word);
    $row->value = $word . 'y';
    var_dump($word, $row->value);
    var_dump($row->value = $word . 'z', $row->value);
    $source = [1, 2];
    $row->value = $source;
    $row->value = $source;
    $row->value[] = 3;
    var_dump($source, $row->value);
    $row->value = new RowChild;
    $row->value = [4, 5];
    var_dump($row->value);
    $row->value = rowAlias($word);
    $word = 'changed';
    var_dump($row->value);
    $child = new RowChild;
    $row->value = $child;
    $row->value = 7;
    var_dump($row->value);
    unset($child);
    $row->value =& $word;
    $row->value = 'through reference';
    var_dump($word);
    unset($row->value);
}
$row = (object)['value' => new RowChild];
$row = $row->value;
echo get_class($row), "\n";
unset($row);
restore_error_handler();
"#;
    OOP_DYNAMIC_SCALAR_OVERWRITE, "oop/dynamic_scalar_overwrite.php", r#"<?php
#[AllowDynamicProperties]
class DynamicBox {
    function put($v) { $this->value = $v; }
}
class MagicBox extends DynamicBox {
    public function __set($name, $value) {
        echo "create $name\n";
        $this->$name = $value;
    }
}
class DeclaredBox extends DynamicBox {
    public int $value = 0;
}
class HiddenBox extends DynamicBox {
    private int $value = 3;
}
function store($box, $value) { $box->value = $value; }
foreach ([new DynamicBox, new MagicBox, new DeclaredBox, new HiddenBox, new stdClass] as $box) {
    try {
        store($box, 1);
        store($box, 2);
        $box->other = 4;
        foreach ($box as $key => $value) {
            echo "$key=$value\n";
            store($box, 5);
        }
        $alias =& $box->value;
        store($box, 6);
        var_dump($alias);
        unset($box->value);
        store($box, 7);
        store($box, 8);
        var_dump($box->value, $alias);
        unset($alias);
    } catch (Error $e) { echo $e->getMessage(), "\n"; }
}
$box = new DynamicBox;
for ($i = 0; $i < 4; ++$i) {
    $box->put($i);
    $box->{'1'} = $i + 1;
}
var_dump((array) $box);
class PropertyDrop {
    function __destruct() {
        global $box;
        echo "drop ", $box->value, "\n";
        $box->value = 14;
    }
}
store($box, new PropertyDrop);
store($box, 10);
var_dump($box->value);
"#;
    OOP_EMPTY_PROPERTY_RETURN, "oop/empty_property_return.php", r#"<?php
namespace {
    final class WorkQueue {
        public $items = [];
        public int $processed = 0;

        private function flush(): void {
            if (count($this->items) === 0) {
                return;
            }
            ++$this->processed;
        }

        public function run() {
            $this->flush();
            return $this->processed;
        }

        public function reversed() {
            if (0 === sizeof($this->items)) return 17;
            return 19;
        }

        public function wrongConstant() {
            if (count($this->items) === 1) return 31;
            return 37;
        }

        public function protectedReturn() {
            try {
                if (count($this->items) === 0) return 41;
                return 43;
            } finally {
                echo "finally\n";
            }
        }

        public function consume(): void {
            if (count($this->items) === 0) return;
            try {
                $call = debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 1)[0];
                echo $call['class'], '::', $call['function'], ' ', func_num_args(), "\n";
                $value = $this->items[0];
                $this->items = [];
                if ($value < 0) throw new Exception('negative');
            } finally {
                echo "consume finished\n";
            }
        }
    }

    final class ObservableCount implements Countable {
        public function count(): int {
            echo "count called\n";
            return 0;
        }
    }

    $queue = new WorkQueue;
    foreach ([[], [], [1], [], new ObservableCount, [], false] as $items) {
        $queue->items = $items;
        try {
            var_dump($queue->run(), $queue->reversed(), $queue->wrongConstant(), $queue->protectedReturn());
        } catch (TypeError $e) {
            echo $e->getMessage(), "\n";
        }
    }
    foreach ([[1], [-1], [3]] as $items) {
        $queue->items = $items;
        try {
            $queue->consume();
        } catch (Exception $e) {
            echo $e->getMessage(), "\n";
        }
        var_dump($queue->items);
    }
    $alias =& $queue->items;
    foreach ([[], [2], []] as $alias) {
        var_dump($queue->run());
    }

    final class ObservedQueue {
        public array $items {
            get {
                echo "get called\n";
                return [];
            }
        }
        public function check() {
            if (count($this->items) === 0) return true;
            return false;
        }
    }

    $observed = new ObservedQueue;
    for ($i = 0; $i < 3; ++$i) var_dump($observed->check());
}

namespace LocalCount {
    function count($items) {
        echo "local count\n";
        return 1;
    }
    final class Queue {
        public array $items = [];
        public function check() {
            if (count($this->items) === 0) return true;
            return false;
        }
    }
    $queue = new Queue;
    for ($i = 0; $i < 3; ++$i) var_dump($queue->check());
}
"#;
    OOP_HOT_CLONE_PROPERTY_REFERENCES, "oop/hot_clone_property_references.php", r#"<?php
#[AllowDynamicProperties]
class CloneLeaf {
    public $value = 11;
    public int $typed = 15;
}
class CloneContainer {
    public CloneLeaf $leaf;
    public function __construct() {
        $this->leaf = new CloneLeaf();
    }
    public function copy() {
        return $this->receive(clone $this->leaf);
    }
    public function receive($copy) {
        return $copy;
    }
}
$c = new CloneContainer();
for ($i = 0; $i < 200; $i++) {
    $copy = $c->copy();
}
foreach (['value', 'typed', 'dynamic'] as $name) {
    $c->leaf->$name = 11;
    $alias =& $c->leaf->$name;
    unset($alias);
    $copy = $c->copy();
    $copy->$name = 32;
    var_dump($name, $c->leaf->$name, $copy->$name);
    $alias =& $c->leaf->$name;
    $copy = $c->copy();
    $copy->$name = 73;
    var_dump($c->leaf->$name, $alias, $copy->$name);
    unset($alias);
}
$alias =& $c->leaf->typed;
$copy = $c->copy();
unset($c->leaf->typed);
try {
    $alias = 'invalid';
} catch (TypeError $e) {
    echo "typed alias retained\n";
}
var_dump($copy->typed);
unset($copy->typed);
$alias = 'released';
var_dump($alias);
"#;
    OOP_INHERITANCE, "oop/inheritance.php", r#"<?php
class Point {
    public int $x;
    public int $y;
    public function __construct(int $x, int $y) {
        $this->x = $x;
        $this->y = $y;
    }
    public function sum(): int {
        return $this->x + $this->y;
    }
}
$p = new Point(3, 4);
echo $p->sum(), "\n";
echo $p->x, ",", $p->y, "\n";

class Point3 extends Point {
    public int $z;
    public function __construct(int $x, int $y, int $z) {
        parent::__construct($x, $y);
        $this->z = $z;
    }
    public function sum(): int {
        return parent::sum() + $this->z;
    }
}
$p3 = new Point3(1, 2, 3);
echo $p3->sum(), "\n";
"#;
    OOP_INSTANCE_DEFAULTS, "oop/instance_defaults.php", r#"<?php
class EmptyInstance {}
class DefaultsParent {
    protected array $data = [3];
    public function append($v) { $this->data[] = $v; }
    public function data() { return $this->data; }
}
class DefaultsChild extends DefaultsParent {
    public int $count;
    public function __construct(public readonly int $id) {}
}
for ($i = 0; $i < 3; ++$i) {
    $a = new DefaultsChild($i);
    $b = new DefaultsChild($i + 1);
    $a->append($i);
    var_dump((array) new EmptyInstance, (array) new stdClass, $a->data(), $b->data());
    var_dump(isset($a->count), $a->id, $b->id);
    $list = new ArrayObject;
    $list[] = $a->id;
    var_dump($list->getArrayCopy());
}
"#;
    OOP_INSTANCE_METHOD_CACHE, "oop/instance_method_cache.php", r#"<?php
class MethodBase {
    public function value() { return static::class; }
    private function scoped() { return 'base private'; }
    protected function hidden() { return 'base protected'; }
    public function inside() { return [$this->scoped(), $this->hidden()]; }
    public static function staticValue() { return static::class; }
}
class MethodInherited extends MethodBase {}
class MethodOverride extends MethodBase {
    public function other() { return 'other'; }
    public function value() { return 'override'; }
    public function scoped() { return 'child public'; }
    public function __call($name, $args) { return [$name, $args]; }
}
class MethodMagic {
    public function __call($name, $args) { return [$name, $args]; }
}

function literalCall($receiver) { return $receiver->VaLuE(); }
function dynamicCall($receiver, $name) { return $receiver->$name(); }
function firstClass($receiver) { return $receiver->value(...); }
function outside($receiver) { return $receiver->scoped(); }
function protectedOutside($receiver) { return $receiver->hidden('argument'); }
function staticViaObject($receiver) { return $receiver->staticValue(); }

$a = new MethodInherited;
$b = new MethodOverride;
$magic = new MethodMagic;
foreach ([$a, $a, $b, $a, $b, $b, $magic, $a, null, $a] as $receiver) {
    try {
        var_dump(literalCall($receiver));
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(dynamicCall($b, 'VaLuE'), dynamicCall($b, 'SCOPED'));
for ($i = 0; $i < 2; $i++) {
    var_dump($b->inside(), outside($b), protectedOutside($b), staticViaObject($a));
}
$call = static function ($receiver) { return $receiver->scoped(); };
$childScope = $call->bindTo(null, MethodOverride::class);
$parentScope = $call->bindTo(null, MethodBase::class);
var_dump($childScope($b), $parentScope($b), $childScope($b));
foreach ([$a, $a, $b, $magic, $b] as $receiver) {
    $callable = firstClass($receiver);
    var_dump($callable());
}
foreach (['outside', 'protectedOutside'] as $attempt) {
    try {
        $attempt($a);
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
"#;
    OOP_LAZY_GHOST_RETRY_STORAGE, "oop/lazy_ghost_retry_storage.php", r#"<?php
class Record {
    public int $id = 42;
    function read() { return $this->id; }
}
function readId($o) { return $o->read(); }

$normal = new Record;
for ($i = 0; $i < 5; $i++) var_dump(readId($normal));
$r = new ReflectionClass(Record::class);
$ghost = $r->newLazyGhost(function ($o) {
    static $count = 0;
    $o->id = 777;
    if ($count++ === 0) throw new Exception('retry');
    $o->id = 123;
});
try {
    var_dump(readId($ghost));
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}

// Reuse any discarded property buffers before the initializer retries.
$holders = [];
for ($j = 0; $j < 100; $j++) {
    $holder = new Record;
    $holder->id = $j + 200;
    $holders[] = $holder;
}
for ($i = 0; $i < 6; $i++) var_dump(readId($ghost));
"#;
    OOP_LEXICAL_CLASS_CONSTANT_CACHE, "oop/lexical_class_constant_cache.php", r#"<?php
class ConstantParent {
    private const PRIVATE_LABEL = 'private';
    protected const PROTECTED_LABEL = 'protected';
    public const LABEL = 'parent';
    public const LAZY_LABEL = RUNTIME_LABEL;
    #[Deprecated('use LABEL instead')]
    public const OLD_LABEL = 'old';

    public static function labels(): array {
        return [
            self::PRIVATE_LABEL, self::PROTECTED_LABEL, self::LABEL, static::LABEL,
            self::LAZY_LABEL, self::OLD_LABEL,
        ];
    }
}

class ConstantChild extends ConstantParent {
    public const OTHER = 'unrelated';
    public const LABEL = 'child';

    public static function parentLabel(): string {
        return parent::LABEL;
    }
}

define('RUNTIME_LABEL', 'evaluated');
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
var_dump(ConstantParent::labels(), ConstantChild::labels(), ConstantChild::labels(), ConstantParent::labels());
var_dump(ConstantChild::parentLabel(), ConstantChild::parentLabel());
restore_error_handler();

$get = static function () { return self::LABEL; };
$parent = $get->bindTo(null, ConstantParent::class);
$child = $get->bindTo(null, ConstantChild::class);
var_dump($parent(), $child(), $child(), $parent());

function aliasLabel() {
    return ConstantAlias::LABEL;
}

try {
    aliasLabel();
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
spl_autoload_register(static function ($name) {
    echo "autoload $name\n";
    if ($name === 'ConstantAlias') {
        class_alias(ConstantChild::class, $name);
    }
});
var_dump(aliasLabel(), aliasLabel());

$namedRead = static function () { return ConstantParent::PRIVATE_LABEL; };
$inScope = $namedRead->bindTo(null, ConstantParent::class);
var_dump($inScope(), $inScope());
try {
    $namedRead();
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
var_dump($inScope());

enum ConstantCacheChoice: string {
    case Ready = 'ready';
    case Done = 'done';
}

function enumConstantLabel(): ConstantCacheChoice {
    return ConstantCacheChoice::Ready;
}

$choice = enumConstantLabel();
var_dump($choice === enumConstantLabel(), $choice === enumConstantLabel(), $choice->value);
"#;
    OOP_LINKED_MEMBER_ORDER, "oop/linked_member_order.php", r#"<?php
trait SharedMembers {
    public function fromTrait() {}
    public $traitField = 1;
    const TRAIT_VALUE = 1;
}
class PlainMembers {
    public function first() {}
    public function second() {}
}
class BaseMembers {
    public const BASE = 'parent';
    public $inherited = 2;
    public function overridden() {}
    public function retained() {}
}
class MixedMembers extends BaseMembers {
    use SharedMembers { fromTrait as alias; }
    public const CHILD = 'child';
    public $own = 3;
    public function ownMethod() {}
    public function overridden() {}
    public function __CaLL($name, $args) { echo $name, count($args), "\n"; }
}
class MagicChild extends MixedMembers {}
foreach ([PlainMembers::class, MixedMembers::class, MagicChild::class] as $name) {
    $rc = new ReflectionClass($name);
    var_dump(get_class_methods($name), array_keys($rc->getDefaultProperties()),
        array_keys($rc->getConstants()));
}
(new MagicChild)->missing(1, 2);
"#;
    OOP_METHOD_ARGUMENT_DISPATCH, "oop/method_argument_dispatch.php", r#"<?php
trait DispatchScope {
    public static function pair($a, $b = 'default') {
        return [self::class, static::class, get_called_class(), $a, $b];
    }
}
class DispatchBase {
    use DispatchScope;
    private const TOKEN = 'base';
    public static function forwarded($v) {
        return [self::TOKEN, self::pair($v), static::pair($v)];
    }
    public static function eight($a, $b, $c, $d, $e, $f, $g, $h, $i = 0) {
        return [func_num_args(), static::class, $a + $b + $c + $d + $e + $f + $g + $h + $i];
    }
    public static function change(&$v) { $v += 10; }
    public static function __callStatic($name, $args) { return [$name, $args]; }
}
class DispatchChild extends DispatchBase {
    public static function viaParent($v) { return parent::pair($v); }
}
class DispatchLeaf extends DispatchChild {}
class DispatchTemp {
    function __construct(public $id) {}
    function join($a, $b) { return [$this->id, $a, $b]; }
    function __destruct() { echo "drop $this->id\n"; }
}
function dispatchValue($id) {
    echo "value $id\n";
    if ($id < 0) throw new Exception('stop');
    return $id;
}
function dispatchTemp($id) { return new DispatchTemp($id); }
function callMethods($i) {
    $v = $i;
    DispatchChild::change($v);
    $args = [$v, $i];
    var_dump(DispatchChild::pair($v), DispatchLeaf::forwarded($i), DispatchLeaf::viaParent($i));
    var_dump(DispatchChild::pair(b: $i, a: $v), DispatchChild::pair(...$args));
    var_dump(DispatchLeaf::eight($i, 2, 3, 4, 5, 6, 7, 8));
    var_dump(DispatchLeaf::eight($i, 2, 3, 4, 5, 6, 7, 8, 9));
    var_dump(DispatchChild::pair(dispatchValue($i), dispatchValue($v)));
    var_dump(DispatchLeaf::missing($i, named: $v));
    $callable = DispatchLeaf::pair(...);
    var_dump($callable($i));
    var_dump(dispatchTemp($i)->join($v, $i));
    var_dump(dispatchTemp($i)->join(dispatchValue($v), $i));
    try {
        dispatchTemp($i)->join(dispatchValue(-1), dispatchValue(99));
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
foreach ([1, 3, 5] as $i) callMethods($i);
"#;
    OOP_METHOD_CACHE_EVICTION, "oop/method_cache_eviction.php", r#"<?php
// Resolve more receiver classes than the method cache retains, then take
// a slow arithmetic path inside the original method.
class Adder {
    public function add($x) {
        $x += 1;
        $x += 2;
        $x += 3;
        return $x;
    }
}
class Second extends Adder {}
class Third extends Adder {}
class Fourth extends Adder {}
class Fifth extends Adder {}

function calculate($receiver, $x) { return $receiver->add($x); }
$first = new Adder;
foreach ([$first, $first, $first, new Second, new Third, new Fourth, new Fifth, $first] as $i => $receiver) {
    var_dump(calculate($receiver, $i === 7 ? "42" : $i));
}

// Binding a closure changes which method the same receiver exposes.
class Secret {
    private $number = 7;
    private function read() { return $this->number; }
}
$read = static function ($o) { return $o->read(); };
$allowed = $read->bindTo(null, Secret::class);
$secret = new Secret;
for ($i = 0; $i < 5; ++$i) {
    var_dump($allowed($secret));
}
try {
    var_dump($read($secret));
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#;
    OOP_METHOD_RECEIVER_GC, "oop/method_receiver_gc.php", r#"<?php
class Owner {
    public int $x = 1;
    function read() { return $this->x; }
    function plus($n) { return $this->x + $n; }
}
for ($i=0; $i<5; ++$i) {
    $a = new Owner;
    gc_collect_cycles();
    $roots = gc_status()['roots'];
    $a->read();
    echo gc_status()['roots'] - $roots, ' ';
    gc_collect_cycles();
    $roots = gc_status()['roots'];
    $a->plus(2);
    echo gc_status()['roots'] - $roots, "\n";
}
"#;
    OOP_METHOD_RESULT_LIFETIME, "oop/method_result_lifetime.php", r#"<?php
class ResultOwner {
    public $value;
    public array $items = [1, 2];
    public function constant() { return 3; }
    public function get() { return $this->value; }
    public function isEmpty() { return $this->value === null; }
    public function has($key) { return isset($this->items[$key]); }
    public function read($key) { return $this->items[$key] ?? -1; }
    public function self(): self { return $this; }
}
class ResultPayload {
    public function __construct(public int $id) {}
    public function __destruct() { echo "drop $this->id\n"; }
}
function receiver($owner) { return $owner; }
$owner = new ResultOwner;
for ($i = 0; $i < 4; $i++) {
    $owner->value = new ResultPayload($i);
    $owner->get();
    $owner->self();
    $result = receiver($owner)->get();
    $owner->value = null;
    echo "held $result->id\n";
    $result = $owner->constant();
    var_dump($result, $owner->isEmpty(), $owner->self() === $owner);
    var_dump($owner->has($i), $owner->read($i));
}
foreach (['text', [2, 3], false, null] as $value) {
    $owner->value = $value;
    $result = $owner->get();
    $owner->value = 10;
    var_dump($result);
}
"#;
    OOP_PROPERTY_BRANCH_READS, "oop/property_branch_reads.php", r#"<?php
class CheckedProperty {
    public ?bool $flag = false;
    public array $items = [0, 1, null];
}
function matchesFlag($o, $other) {
    if ($o->flag === $other) return 'equal';
    return 'different';
}
function differsFlag($o, $other) {
    if ($other !== $o->flag) return 'different';
    return 'equal';
}
function inspectFlag($o, $other) {
    foreach (['matchesFlag', 'differsFlag'] as $test) {
        try {
            var_dump($test($o, $other));
        } catch (Error $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
$o = new CheckedProperty;
inspectFlag($o, false);
$alias =& $o->flag;
inspectFlag($o, false);
$alias = null;
inspectFlag($o, null);
unset($o->flag);
inspectFlag($o, null);
$o->flag = true;
inspectFlag($o, true);
var_dump($alias);
function readItems($o) {
    $sum = 0;
    for ($i = 0; $i < 8; ++$i) {
        if (isset($o->items[$i & 3])) $sum += $o->items[$i & 3];
        if (empty($o->items[$i & 3])) ++$sum;
        $sum += $o->items[$i & 3] ?? 10;
    }
    return $sum;
}
var_dump(readItems($o));
$items =& $o->items;
$items[1] = 7;
var_dump(readItems($o));
function testLoop($o) {
    $count = 0;
    do {
        ++$count;
        $o->flag = $count < 3;
    } while ($o->flag);
    do {
        ++$count;
    } while (isset($o->items[6 - $count]));
    return $count;
}
var_dump(testLoop($o), testLoop($o));
"#;
    OOP_PROPERTY_COMPARISON_GUARDS, "oop/property_comparison_guards.php", r#"<?php
class CompareGuard {
    public mixed $start; public mixed $limit; public int $reads = 0;
    function __get($name) { echo "magic:$name\n"; return 3; }
    function __set($name, $value) { echo "set:$name\n"; $this->limit = $value; }
    function step($other) {
        $out = [];
        foreach ([1, 3, 5, '2', null, 4.5, $this->start] as $n) {
            if ($other->start >= $this->limit) $out[] = 'ge';
            if ($other->start < $this->limit) $out[] = 'lt';
            $out[] = $n >= $this->limit; ++$this->reads;
        }
        return $out;
    }
}
$a = new CompareGuard; $b = new CompareGuard; $a->start = 1; $a->limit = 3; $b->start = 4; $b->limit = 9;
var_export($a->step($b)); echo "\n"; $alias =& $a->limit; $alias = 8; var_export($a->step($b)); echo "\n";
$a->start = null; $a->limit = '3'; var_export($a->step($b)); echo "\n";
class HookedCompare extends CompareGuard {
    function step($other) { foreach ([0, 1] as $n) if ($other->start >= $this->limit) $this->limit = $n + 2; return [$this->start, $this->limit, $this->reads]; }
}
$h = new HookedCompare; unset($h->start); $h->limit = 2;
try { var_export($h->step($b)); echo "\n"; } catch (Throwable $e) { echo get_class($e), "\n"; }
$h->start = 5; $h->limit = 1; var_export($h->step($b)); echo "\n";
"#;
    OOP_PROPERTY_DIMENSION_VALUES, "oop/property_dimension_values.php", r#"<?php
class ItemStack {
    protected array $items = [0, 1];
    public $source = 3;
    public function store($index) { $this->items[$index] = $this->source; }
    public function storeLocal($index, $value) { $this->items[$index] = $value; }
    public function all() { return $this->items; }
    public function &element($index) { return $this->items[$index]; }
    public function remove($index) { unset($this->items[$index]); }
}
class ChildStack extends ItemStack {}
class StackCleanup {
    public function __destruct() {
        global $stack;
        echo "removed ", $stack->all()[1], "\n";
        $stack->storeLocal(1, 'updated');
    }
}
$stack = new ChildStack;
$stack->store(0);
$snapshot = $stack->all();
foreach ([null, false, 1.5, 9, 'text', [7], (object) ['v' => 42]] as $value) {
    $stack->source = $value;
    $stack->store(0);
    $stack->storeLocal(1, $value);
    var_dump($stack->all()[0] === $value, $stack->all()[1] === $value);
}
var_dump($snapshot);
$element =& $stack->element(0);
$stack->source = 'reference';
$stack->store(0);
var_dump($element);
$stack->remove(0);
$stack->source = 33;
$stack->store(0);
$stack->store(-1);
$stack->source = 44;
$stack->store(-1);
$stack->storeLocal(1, new StackCleanup);
$stack->store(1);
var_dump($stack->all(), $element);
class BucketHolder {
    public array $items = [0, 1, 2];
}
$box = new BucketHolder;
$box->items[1] = $box->items;
$box->items[0] = $box->items[1][1] + 20;
$box->items[2] = (string) $box->items[0];
var_dump($box->items);

class OtherBucketHolder {
    public int $marker = 12;
    public array $items = [8];
}
function takeItem($item) { return $item; }
function readItemAtSite($o) { return takeItem($o->items[0]); }
function writeItemAtSite($o, $n) { $o->items[0] = $n + 3; }
$other = new OtherBucketHolder;
for ($i = 0; $i < 6; $i++) {
    $target = ($i & 1) ? $box : $other;
    writeItemAtSite($target, $i);
    var_dump(readItemAtSite($box), readItemAtSite($other), $other->marker);
}
unset($box->items);
try { readItemAtSite($box); } catch (Error $e) { echo $e->getMessage(), "\n"; }
writeItemAtSite($box, 19);
var_dump($box->items);

class PrivateBucket {
    private array $items = [17];
}
$private = new PrivateBucket;
$reader = static function ($o) { return takeItem($o->items[0]); };
$writer = static function ($o, $n) { $o->items[0] = $n + 2; };
$boundRead = $reader->bindTo(null, PrivateBucket::class);
$boundWrite = $writer->bindTo(null, PrivateBucket::class);
foreach ([1, 2, 3] as $n) {
    $boundWrite($private, $n);
    var_dump($boundRead($private));
    try { $reader($private); } catch (Error $e) { echo $e->getMessage(), "\n"; }
    try { $writer($private, 2); } catch (Error $e) { echo $e->getMessage(), "\n"; }
}
$ghost = (new ReflectionClass(BucketHolder::class))->newLazyGhost(
    function ($target) {
        echo "initialize\n";
        $target->items = [5];
    }
);
writeItemAtSite($ghost, 18);
var_dump(readItemAtSite($ghost));

$packed = new BucketHolder;
$snapshot = $packed->items;
foreach ([10, 11, 12] as $n) {
    $packed->items[0] = $n;
    $packed->items[1] = 13;
}
var_dump($snapshot, $packed->items);
foreach ($packed->items as $key => $old) {
    $packed->items[2] = $key;
    echo "$key=$old\n";
}
$linked =& $packed->items;
$first =& $linked[0];
foreach ([20, 21] as $n) {
    $packed->items[0] = $n;
    $packed->items[2] = 22;
}
var_dump($first, $linked, $snapshot);
"#;
    OOP_PROPERTY_INTEGER_OPERANDS, "oop/property_integer_operands.php", r#"<?php
class RangeEnd {
    public $limit = 4;
}
class ComputedEnd {
    public function __get($key) { echo "read $key\n"; return 3; }
}
function compareEnds($a, $b, $n) {
    $less = $a->limit < $b->limit;
    $greater = $a->limit >= $b->limit;
    if ($a->limit <= $b->limit) echo "within\n";
    if ($n + 1 > $a->limit) echo "past\n";
    var_dump($less, $greater, $n + 1 < $b->limit);
}
$a = new RangeEnd;
$b = new RangeEnd;
foreach ([1, 4, 8, '3', 9.5, null, 2] as $n) {
    $a->limit = $n;
    compareEnds($a, $b, 3);
}
compareEnds($a, new ComputedEnd, PHP_INT_MAX);
$alias =& $a->limit;
$alias = 7;
compareEnds($a, $b, 7);
function countSteps($a, $b) {
    $n = 0;
    do {
        ++$n;
        if ($n === 75000) $b->limit = 1;
    } while ($a->limit < $b->limit && $n < 90000);
    return $n;
}
$a = new RangeEnd;
for ($i = 0; $i < 2; ++$i) {
    $b->limit = 5;
    var_dump(countSteps($a, $b));
}
"#;
    OOP_PROPERTY_INTEGER_UPDATES, "oop/property_integer_updates.php", r#"<?php
class Tally {
    public int $count = 2;
    function tick($step) {
        $a = ++$this->count;
        $b = $this->count--;
        $c = $this->count += $step & 3;
        $d = $this->count *= 2;
        $this->count ^= $step;
        var_dump($a, $b, $c, $d, $this->count);
    }
}
class LooseTally { public $count = 2; }
class HookedTally {
    public int $count = 2 {
        get { echo "read\n"; return $this->count; }
        set { echo "write $value\n"; $this->count = $value; }
    }
}
function updateTally($t, $step) {
    $old = $t->count++;
    $after = --$t->count;
    $t->count += $step;
    $a = ($t->count -= 1);
    $b = ($t->count &= 15);
    $c = ($t->count |= 32);
    var_dump($old, $after, $a, $b, $c, $t->count);
}
$t = new Tally;
$u = new LooseTally;
foreach ([1, 2, 3, 4] as $step) {
    $t->tick($step);
    updateTally($t, $step);
    updateTally($u, $step);
}
$r =& $t->count;
$t->tick(5);
updateTally($t, 6);
var_dump($r);
unset($r);
updateTally(new HookedTally, 3);
$u->count = '123';
updateTally($u, 1);
function incrementOne($target) { return $target->count++; }
foreach ([new Tally, new LooseTally] as $target) {
    var_dump(incrementOne($target));
    $target->count = PHP_INT_MAX;
    try { var_dump(incrementOne($target)); }
    catch (Throwable $e) { echo get_class($e), "\n"; }
    var_dump($target->count);
    unset($target->count);
    set_error_handler(function ($level, $message) { echo $message, "\n"; });
    try { var_dump(incrementOne($target)); }
    catch (Throwable $e) { echo get_class($e), "\n"; }
    restore_error_handler();
}
"#;
    OOP_PROPERTY_OBJECT_TYPES, "oop/property_object_types.php", r#"<?php
interface Receivable {}
interface Tagged {}
class PlainValue implements Receivable {}
class TaggedValue extends PlainValue implements Tagged {}
class OtherValue implements Tagged {}
class TypedHolder {
    public Receivable $item;
    public function store($value): void { $this->item = $value; }
}
class NarrowHolder {
    public $prefix = 123;
    public (Receivable&Tagged)|int|null $item;
}
class OtherHolder {
    public Tagged $item;
}
function setItem($target, $value) {
    $target->item = $value;
}
function attempt($target, $value, $setter = false) {
    try {
        if ($setter) $target->store($value);
        else setItem($target, $value);
        echo 'stored ';
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
    echo get_debug_type($target->item), "\n";
}
$a = new PlainValue;
$b = new TaggedValue;
$c = new OtherValue;
$wide = new TypedHolder;
$narrow = new NarrowHolder;
$other = new OtherHolder;
foreach ([$wide, $narrow, $wide, $other, $narrow, $wide] as $holder) {
    foreach ([$b, $b, $a, $a, $c, $c, $b, null, 42, $b] as $value) {
        attempt($holder, $value);
    }
}
foreach ([$a, $a, $b, $c, $c, $a] as $value) attempt($wide, $value, true);
$wide->item = $b;
$other->item =& $wide->item;
attempt($wide, $a);
attempt($wide, $a, true);
var_dump($other->item === $b, $narrow->prefix);
unset($wide->item);
attempt($wide, $a);
var_dump($other->item === $b);
class Ranked {
    public int $rank = 2;
}
class IndirectRank {
    public function __get($name) { echo "read $name\n"; return 3; }
}
function compareRank($obj, $i) {
    if ($obj->rank < $i) echo "lower ";
    if ($i <= $obj->rank) echo "upper ";
    if ($obj->rank <= 2) echo "small ";
    if (1 < $obj->rank) echo "large ";
    echo "\n";
}
$row = new Ranked;
foreach ([1, 2, 3, 4, '4', 2.5] as $i) compareRank($row, $i);
$rank =& $row->rank;
$rank = 4;
compareRank($row, 3);
compareRank(new IndirectRank, 3);
unset($row->rank);
try {
    compareRank($row, 2);
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
function countToRank($row) {
    $i = 0;
    do {
        ++$i;
        if ($i === 50000) $row->rank = 50001;
    } while ($i < $row->rank);
    return $i;
}
$row = new Ranked;
for ($i = 0; $i < 2; ++$i) {
    $row->rank = 100000;
    var_dump(countToRank($row));
}
function rankResults($row, $limit) {
    $less = $row->rank < $limit;
    $limit = $limit <= $row->rank;
    return [$less, $limit, $row->rank < 5 && $limit, $row->rank <= 3 || $less];
}
$row->rank = 4;
foreach ([2, 4, 6, '3', 4.5] as $limit) {
    var_dump(rankResults($row, $limit));
}
$linked =& $row->rank;
$linked = 3;
var_dump(rankResults($row, 3), rankResults(new IndirectRank, 3));
"#;
    OOP_PROPERTY_REFERENCE_RELEASE, "oop/property_reference_release.php", r#"<?php
class NumberOwner { public int $value = 7; }
class NumberChild extends NumberOwner {}
class AliasOwner { public $value; }
class MixedOwner { public int|string $value; }

function checkReference(&$ref) {
    try {
        $ref = 'text';
        echo "string accepted\n";
    } catch (TypeError $e) {
        echo "integer required\n";
    }
}
foreach (['drop', 'unset', 'rebind'] as $operation) {
    $owner = new NumberChild;
    $ref =& $owner->value;
    $copy = clone $owner;
    $alias = new AliasOwner;
    $alias->value =& $ref;
    $next = 8;
    if ($operation === 'drop') {
        unset($owner);
    } elseif ($operation === 'unset') {
        unset($owner->value);
    } else {
        $owner->value =& $next;
    }
    checkReference($ref);
    var_dump($copy->value);
    unset($copy);
    checkReference($ref);
    var_dump($alias->value);
    if ($operation === 'rebind') {
        checkReference($next);
    }
    unset($owner, $ref, $alias, $next);
}
$int = new NumberOwner;
$union = new MixedOwner;
$value =& $int->value;
$union->value =& $value;
checkReference($value);
unset($int);
checkReference($value);
try { $value = []; } catch (TypeError $e) { echo "union still active\n"; }
unset($union);
$value = [];
var_dump($value);

$base = new NumberOwner;
$child = new NumberChild;
$shared =& $base->value;
$child->value =& $shared;
unset($base->value);
checkReference($shared);
$child->value =& $shared;
checkReference($shared);
unset($child->value);
checkReference($shared);
"#;
    OOP_PROPERTY_RHS_EXCEPTION, "oop/property_rhs_exception.php", r#"<?php
class OpenValue { public $v = 4; }
class NullableValue { public ?int $v; }
class NumberValue { public int $v = 4; }
class RestrictedValue { public private(set) ?int $v = 4; }
class LockedValue {
    public readonly ?int $v;
    function __construct() { $this->v = 4; }
}
class HookValue {
    public $v = 4 { set { echo "hook\n"; $this->v = $value; } }
}
class MagicValue { function __set($key, $value) { echo "magic\n"; } }

function assignValue($o, $init) {
    if ($init) $v = 3;
    $o->v = $v;
}
function assignByName($o, $name) {
    return $o->$name = $missing;
}
function reportFailure(Throwable $e) {
    echo get_class($e), ' ', $e->getPrevious()?->getMessage() ?? $e->getMessage(), "\n";
}
set_error_handler(function () { throw new Exception('warning'); });
foreach ([new OpenValue, new NullableValue, new NumberValue, new RestrictedValue,
          new LockedValue, new HookValue, new MagicValue, new stdClass] as $o) {
    echo get_class($o), "\n";
    try { assignValue($o, false); } catch (Throwable $e) { reportFailure($e); }
    var_dump(get_object_vars($o));
    try { assignValue($o, true); } catch (Throwable $e) { reportFailure($e); }
    try { assignValue($o, false); } catch (Throwable $e) { reportFailure($e); }
    var_dump(get_object_vars($o));
}
$o = new OpenValue;
foreach ([new NullableValue, new NumberValue] as $target) {
    $target->v = 7;
    $o->v =& $target->v;
    try { assignByName($o, 'v'); } catch (Throwable $e) { reportFailure($e); }
    var_dump($target->v);
}
restore_error_handler();
"#;
    OOP_PROPERTY_SOURCE_OWNERS, "oop/property_source_owners.php", r#"<?php
class SharedSource {
    public int $number = 3;
}
function assignText(&$ref) {
    try {
        $ref = 'text';
        echo "released\n";
    } catch (TypeError $e) {
        echo "protected\n";
    }
}
foreach (['clone', 'bind', 'serialize'] as $mode) {
    $first = new SharedSource;
    foreach ($first as &$value) {
        $alias =& $value;
    }
    $again =& $first->number;
    if ($mode === 'clone') {
        $second = clone $first;
    } else {
        $second = new SharedSource;
        $second->number =& $alias;
        $second->number =& $alias;
        if ($mode === 'serialize') {
            [$first, $second] = unserialize(serialize([$first, $second]));
            $alias =& $first->number;
        }
    }
    unset($value, $again, $first);
    assignText($alias);
    var_dump($second->number);
    unset($second);
    assignText($alias);
    unset($alias);
}
"#;
    OOP_REQUEST_CLASS_LIFETIME, "oop/request_class_lifetime.php", r#"<?php
enum Choice {
    case A;
    const ALIAS = self::A;
}

class Registry {
    public static array $instances = [];
}

class Member extends Registry {
    public function __destruct() {
        echo "destructor ", count(self::$instances), " ", Choice::ALIAS->name, "\n";
    }
}

var_dump(Registry::$instances, Choice::ALIAS === Choice::A);
Member::$instances[] = new Member;
register_shutdown_function(function () {
    echo "shutdown ", count(Registry::$instances), " ", Choice::A->name, "\n";
});
"#;
    OOP_STATIC_CELL_LOCATION_REENTRY, "oop/static_cell_location_reentry.php", r#"<?php
class StaticCellLocation {
    public static array $items = [];
    public static string $text = 'start';
    public static int $number = 4;
    public static mixed $value = null;
}
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    var_dump(StaticCellLocation::$items);
    StaticCellLocation::$items = ['handler' => 11];
    return true;
});
StaticCellLocation::$items[1.5] = 23;
restore_error_handler();
var_dump(StaticCellLocation::$items);

set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    StaticCellLocation::$text = 'replacement';
    return true;
});
StaticCellLocation::$text .= [];
restore_error_handler();
var_dump(StaticCellLocation::$text);

$number =& StaticCellLocation::$number;
var_dump(++StaticCellLocation::$number, $number);
$array =& StaticCellLocation::$items;
StaticCellLocation::$items['handler'] += 2;
unset(StaticCellLocation::$items['missing']);
var_dump($array);

class StaticCellCleanup {
    public function __destruct() {
        var_dump(StaticCellLocation::$value);
        StaticCellLocation::$value = 'cleanup';
    }
}
StaticCellLocation::$value = new StaticCellCleanup;
StaticCellLocation::$value = 'replacement';
var_dump(StaticCellLocation::$value);
"#;
    OOP_STATIC_PROPERTY_CACHE, "oop/static_property_cache.php", r#"<?php
class StaticBase {
    public static int $n;
    private static string $secret = 'initial';
    public static private(set) int $restricted = 0;
    public static mixed $payload;

    public static function replace($value) {
        static::$n = $value;
        return [self::$n, static::$n];
    }
}
class StaticShared extends StaticBase {}
class StaticChild extends StaticBase {
    public static int $n = 100;

    public static function replaceParent($value) {
        parent::$n = $value;
        return parent::$n;
    }
}

function readNumber() { return StaticBase::$n; }
function maybeNumber() { return StaticBase::$n ?? 'empty'; }
function writeNumber($value) { StaticBase::$n = $value; }
for ($i = 0; $i < 2; $i++) {
    var_dump(maybeNumber());
    try {
        readNumber();
    } catch (Error $error) {
        echo $error->getMessage(), "\n";
    }
}
writeNumber(1);
writeNumber(2);
var_dump(maybeNumber(), readNumber(), readNumber());
foreach ([StaticBase::class, StaticChild::class, StaticShared::class, StaticChild::class, StaticBase::class] as $i => $class) {
    var_dump($class::replace($i));
}
var_dump(StaticChild::replaceParent(7), StaticChild::replaceParent(8), StaticChild::$n);
writeNumber('41');
$alias =& StaticBase::$n;
writeNumber(42);
var_dump($alias, readNumber());
try {
    writeNumber('bad');
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($alias);
$alias = 43;
var_dump(readNumber());

$get = static function () { return StaticBase::$secret; };
$set = static function ($v) { StaticBase::$secret = $v; };
$restricted = static function ($v) { StaticBase::$restricted = $v; };
foreach ([$get, $set, $restricted] as $access) {
    $inside = $access->bindTo(null, StaticBase::class);
    var_dump($inside(1), $inside(2));
    try {
        $access(3);
    } catch (Error $error) {
        echo $error->getMessage(), "\n";
    }
    var_dump($inside(4));
}
var_dump(StaticBase::$restricted);

class StaticCleanup {
    public function __destruct() {
        var_dump(StaticBase::$payload);
        StaticBase::$payload = 'cleanup';
    }
}
function replacePayload($value) { StaticBase::$payload = $value; }
replacePayload(1);
replacePayload(new StaticCleanup);
replacePayload(2);
var_dump(StaticBase::$payload);

trait StaticTrait { public static int $v = 0; }
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
for ($i = 0; $i < 2; $i++) {
    StaticTrait::$v = $i;
    var_dump(StaticTrait::$v);
}
restore_error_handler();

spl_autoload_register(static function ($name) {
    echo "load $name\n";
    class_alias(StaticChild::class, $name);
});
for ($i = 0; $i < 2; $i++) {
    StaticAlias::$n = $i;
    var_dump(StaticAlias::$n, StaticChild::$n);
}
"#;
    OOP_TEMPORARY_LOCATION_CLEANUP, "oop/temporary_location_cleanup.php", r#"<?php
class TemporaryLocationInner implements ArrayAccess {
    public function __construct(private string $name) {}
    public function offsetExists(mixed $offset): bool { return true; }
    public function offsetGet(mixed $offset): mixed {
        echo "get ", $this->name, "\n";
        return 5;
    }
    public function offsetSet(mixed $offset, mixed $value): void {
        echo "set ", $this->name, " ", $value, "\n";
    }
    public function offsetUnset(mixed $offset): void {}
    public function __destruct() { echo "drop ", $this->name, "\n"; }
}
class TemporaryLocationOuter implements ArrayAccess {
    public function offsetExists(mixed $offset): bool { return true; }
    public function offsetGet(mixed $offset): mixed {
        return new TemporaryLocationInner($offset);
    }
    public function offsetSet(mixed $offset, mixed $value): void {}
    public function offsetUnset(mixed $offset): void {}
}
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    return true;
});
$outer = new TemporaryLocationOuter;
$outer['plain'][0] = 7;
$outer['compound'][0] += 2;
$inner = $outer['increment'];
var_dump(++$inner[0]);
unset($inner);
restore_error_handler();
echo "done\n";
"#;
    OOP_TEMPORARY_PROPERTY_ASSIGNMENT, "oop/temporary_property_assignment.php", r#"<?php
class TempHolder {
    public int $number = 0;
    public mixed $value = null;
}
class TempObserver {
    function __construct(public string $label) {}
    function __destruct() { echo "drop $this->label\n"; }
}
class TempSetter {
    public int $number { set { echo "set $value\n"; } }
}
function identityValue($v) { return $v; }
function assignNumber($o, $v) { $o->number = identityValue($v); }
function assignValue($o, $v) { $o->value = identityValue($v); }
function &returnAlias(&$v) { return $v; }
$o = new TempHolder;
foreach ([1, 2, '3', 'bad', 4, 5] as $v) {
    try {
        assignNumber($o, $v);
    } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    var_dump($o->number);
}
assignNumber(new TempSetter, 7);
$alias =& $o->number;
assignNumber($o, 9);
var_dump($alias);
$rows = [[1], [2], new TempObserver('shared'), 4];
foreach ($rows as $row) {
    assignValue($o, $row);
    $copy = $o->value;
    echo is_array($copy) ? $copy[0] : ($copy instanceof TempObserver ? $copy->label : $copy), "\n";
}
unset($rows);
assignValue($o, new TempObserver('unique'));
assignValue($o, 12);
echo "stored\n";
$x = 21;
for ($i = 0; $i < 3; ++$i) {
    $o->value = returnAlias($x);
    ++$x;
    var_dump($o->value, $x);
}
$copy =& $alias;
$copy = $o->value;
var_dump($alias);
foreach ([PHP_INT_MAX, 1.5, 3] as $v) {
    $sum = $v + 1;
    var_dump($sum);
}
$sum =& $alias;
$sum = $x + 2;
var_dump($alias);
"#;
    OOP_TRAIT_ABSTRACT_SATISFIED, "oop/trait_abstract_satisfied.php", r#"<?php
// A trait's abstract method is a requirement, not a definition: an inherited
// method may satisfy it, the class's own method always wins, `insteadof`
// selects the surviving requirement, and `self` resolves to the using class.
trait T {
    abstract public function req(int $a);
}
class C {
    use T;
    public function req(int $a) {}
}
echo "own ok\n";

trait U {
    abstract public function inherited(int $a);
}
class Base {
    public function inherited(int $a) {}
}
class Impl extends Base {
    use U;
}
echo "inherited ok\n";

trait V {
    abstract public function selfType(self $x): self;
}
class W {
    use V;
    public function selfType(W $x): W {
        return $x;
    }
}
echo "self ok\n";

trait X {
    abstract public function pick(int $a);
}
trait Y {
    abstract public function pick(int $a);
}
class Picks {
    use X, Y {
        X::pick insteadof Y;
    }
    public function pick(int $a) {}
}
echo "insteadof ok\n";

// an explicitly abstract class only owes its own private abstract methods
trait Z {
    abstract public function later(int $a);
}
abstract class Partial {
    use Z;
}
class Done extends Partial {
    public function later(int $a) {}
}
echo (new ReflectionClass(Partial::class))->isAbstract() ? "partial abstract\n" : "oops\n";
(new Done)->later(1);
echo "done\n";
"#;
    OOP_TRAIT_AUTOLOAD_ORDER, "oop/trait_autoload_order.php", r#"<?php
spl_autoload_register(function ($name) {
    echo "load $name\n";
    switch ($name) {
        case 'DeferredParent': class DeferredParent {} break;
        case 'DeferredTrait': trait DeferredTrait { public function value() { return 42; } } break;
        case 'SecondTrait': trait SecondTrait {} break;
        case 'DeferredInterface': interface DeferredInterface { public function value(); } break;
        case 'FailingTrait': throw new Exception("failed trait");
        default: throw new Exception("unexpected $name");
    }
});

class DeferredChild extends DeferredParent implements DeferredInterface {
    use DeferredTrait, SecondTrait, DeferredTrait;
}
echo (new DeferredChild)->value(), "\n";
echo implode(',', (new ReflectionClass(DeferredChild::class))->getTraitNames()), "\n";
try {
    class BrokenChild implements UnreachableInterface { use FailingTrait; }
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
"#;
    OOP_TRAITS, "oop/traits.php", r#"<?php
trait Logger {
    public array $log = [];
    public function log(string $msg): void {
        $this->log[] = $msg;
    }
    public function dump(): void {
        echo implode(" | ", $this->log), "\n";
    }
}
class Service {
    use Logger;
    public function run(): void {
        $this->log("start");
        $this->log("done");
    }
}
$s = new Service();
$s->run();
$s->dump();
"#;
    OOP_TYPED_GETTER_VALUES, "oop/typed_getter_values.php", r#"<?php
class TypedRow {
    public $value = 4;
    public $items = [1, 2];
    function read(): int { return $this->value; }
    function pieces(): array { return $this->items; }
    function maybe(): false|string|null { return $this->value; }
    function union(): int|stdClass { return $this->value; }
    function implicit() {
        for ($i = 0; $i < 6; ++$i) {
            $this->value = $i === 5 ? '12' : $i;
            var_dump($this->read());
        }
    }
}
class OtherRow extends TypedRow {
    function read(): int { return 71; }
}
class HookedRow {
    public int $value { get { echo "hook\n"; return 72; } }
    function read(): int { return $this->value; }
}
function readRow($row) { return $row->read(); }
function discard($row) { $row->read(); }
$row = new TypedRow;
$row->implicit();
for ($i = 0; $i < 10; ++$i) {
    $copy = $row->pieces();
    $copy[0] = 42;
    var_dump($row->items[0]);
    $row->value = $i;
    var_dump(readRow($row));
    discard($row);
}
foreach ([new OtherRow, $row, new HookedRow, $row] as $r) {
    var_dump(readRow($r));
}
foreach ([1, 2, 3, 4, '52', [], 6] as $n) {
    $row->value = $n;
    try { var_dump(readRow($row)); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    try { discard($row); } catch (TypeError $e) { echo "unused error\n"; }
}
foreach ([null, 'ab', 'cd', false, true, [], 'ok'] as $n) {
    $row->value = $n;
    try { var_dump($row->maybe()); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}
foreach ([1, 2, 3, 4, new stdClass, '7', [], 5] as $n) {
    $row->value = $n;
    try { var_dump(get_debug_type($row->union())); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}
$ref =& $row->value;
$ref = '42';
var_dump(readRow($row), $ref);
unset($row->value);
set_error_handler(function ($severity, $message) { echo $message, "\n"; });
try { readRow($row); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
restore_error_handler();
"#;
    OOP_TYPED_METHOD_RECEIVERS, "oop/typed_method_receivers.php", r#"<?php
interface ReceiverMarker {}
class RootReceiver {}
trait ReceiverOperations {
    function viaTrait(): self { return $this; }
}
class ReceiverBase extends RootReceiver implements ReceiverMarker {
    use ReceiverOperations;
    public int $value = 0;
    public array $items = ['key' => 7, 'absent' => null, '2' => 11];
    function change(int $value): static { $this->value = $value; return $this; }
    function assign(int $value): self { $this->value = $value; return $this; }
    function update(int $value): void { $this->value = $value; }
    function identity(): self { return $this; }
    function late(): static { return $this; }
    function parentType(): parent { return $this; }
    function contract(): ReceiverMarker { return $this; }
    function invalid(): stdClass { return $this; }
    function wrongSetter(int $value): stdClass { $this->value = $value; return $this; }
    function exists(string|int $key): bool { return isset($this->items[$key]); }
    function lookup(string|int $key): int { return $this->items[$key] ?? -1; }
}
class ReceiverChild extends ReceiverBase {}
function testReceiver(ReceiverBase $row) {
    foreach ([1, 2, '3', 4] as $n) {
        $row->update($n);
        var_dump($row->value, $row->assign($n) === $row, $row->change($n) === $row);
        var_dump($row->identity() === $row, $row->late() === $row, $row->viaTrait() === $row);
        var_dump($row->parentType() === $row, $row->contract() === $row);
        try { $row->invalid(); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
        try { $row->wrongSetter(99); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
        var_dump($row->value);
    }
    $alias =& $row->value;
    $row->assign(77);
    var_dump($alias);
    foreach (['key', '2', 2, 'absent', 'missing', false] as $key) {
        var_dump($row->exists($key), $row->lookup($key));
    }
}
testReceiver(new ReceiverBase);
testReceiver(new ReceiverChild);
"#;
    OOP_TYPED_PROPERTY_APPEND_MATRIX, "oop/typed_property_append_matrix.php", r#"<?php
class AppendMatrix {
    public int $i;
    public string $s;
    public bool $b;
    public stdClass $object;
    public ArrayAccess $access;
    public ?int $nullable;
    public array $a;
    public array|int $union;
    public iterable $iterable;
    public mixed $any;
}

foreach ((new ReflectionClass(AppendMatrix::class))->getProperties() as $property) {
    $name = $property->getName();
    $states = ['initial', 'unset'];
    if ($property->getType()->allowsNull()) $states[] = 'null';
    foreach ($states as $state) {
        foreach (['append', 'index'] as $op) {
            $box = new AppendMatrix;
            if ($state === 'unset') unset($box->$name);
            if ($state === 'null') $box->$name = null;
            echo "$name/$state/$op ";
            try {
                if ($op === 'append') $box->$name[] = 7;
                else $box->{$name}[0] = 7;
            } catch (Throwable $e) {
                echo $e::class, ' ', $e->getMessage(), ' ', $e->getFile(), ':', $e->getLine(), ' ';
            } finally {
                echo json_encode([$property->isInitialized($box), isset($box->$name), get_object_vars($box)]), "\n";
            }
        }
    }
}
"#;
    OOP_TYPED_PROPERTY_COMPARISONS, "oop/typed_property_comparisons.php", r#"<?php
class TypedCheck {
    public ?bool $flag = false;
    public function isFalse(): bool { return $this->flag === false; }
    public function isSet(): bool { return null !== $this->flag; }
}
function inspectFlagMethods($row) {
    try { var_dump($row->isFalse()); }
    catch (Error $e) { echo $e->getMessage(), "\n"; }
    try { var_dump($row->isSet()); }
    catch (Error $e) { echo $e->getMessage(), "\n"; }
}
$row = new TypedCheck;
inspectFlagMethods($row);
$alias =& $row->flag;
inspectFlagMethods($row);
$alias = null;
inspectFlagMethods($row);
unset($row->flag);
inspectFlagMethods($row);
$row->flag = true;
inspectFlagMethods($row);
"#;
    OOP_TYPED_PROPERTY_UNINITIALIZED_APPEND, "oop/typed_property_uninitialized_append.php", r#"<?php
class TypedAppendRegression {
    public int $value;
    public function append(): void { $this->value[] = 1; }
}
$box = new TypedAppendRegression;
try { $box->append(); echo "no-throw\n"; }
catch (TypeError $e) { echo "type\n"; }
catch (Error $e) { echo "error\n"; }
var_dump(isset($box->value));

class TypedAppendProbeTemp {
    public function __construct(private array &$events) { $events[] = "construct"; }
    public function value(): int { $this->events[] = "rhs"; return 2; }
    public function __destruct() { $this->events[] = "destruct"; }
}

$events = [];
$probe = new TypedAppendRegression;
try {
    $probe->value[] = (new TypedAppendProbeTemp($events))->value();
    $events[] = "assigned";
} catch (Error $e) {
    echo $e::class, " ", $e->getMessage(), " ", $e->getFile(), ":", $e->getLine(), "\n";
    $events[] = "catch:" . $e::class;
} finally {
    $events[] = "finally";
}
var_dump($events);
var_dump(get_object_vars($probe));
$rp = new ReflectionProperty($probe, 'value');
var_dump($rp->isInitialized($probe));
var_dump(isset($probe->value));
?>
"#;
    OPERATORS_ADJACENT_PREDICATE_BRANCH, "operators/adjacent_predicate_branch.php", r#"<?php
$sum = 0;
for ($i = 0; $i < 2049; ++$i) {
    if (($i & 1) === 0) {
        $sum += 2;
    } elseif ($i < 1024) {
        ++$sum;
    }
}
var_dump($sum);

$items = ['present' => null, 'ready' => true];
foreach (['present', 'ready', 'missing'] as $key) {
    if (array_key_exists($key, $items)) echo "exists $key\n";
    if (isset($items[$key])) echo "isset $key\n";
    if ($key !== 'missing') echo "checked $key\n";
}

class BranchTemporary {
    public function __construct(private string $name) {}
    public function __destruct() { echo $this->name, "\n"; }
}
$kept = new BranchTemporary('kept');
if ($kept === new BranchTemporary('temporary')) {
    echo "same\n";
} else {
    echo "different\n";
}
unset($kept);

set_error_handler(function ($level, $message) {
    throw new Exception($message);
});
try {
    if ($undefined === 0) echo "unreachable\n";
} catch (Exception $error) {
    echo $error->getMessage(), "\n";
}
restore_error_handler();

$x = '01';
var_dump(($x == 1) || false, ($x === '01') && true);
"#;
    OPERATORS_CHECKED_SCALAR_ASSIGN, "operators/checked_scalar_assign.php", r#"<?php

function checked_scalar_assign($integer, $float) {
    $value = $integer;
    $value += 7;
    var_dump($value);
    $value = $integer;
    $value -= 7;
    var_dump($value);
    $value = $integer;
    $value *= 7;
    var_dump($value);
    $value = $integer;
    $value &= 7;
    var_dump($value);
    $value |= 16;
    $value ^= 3;
    var_dump($value);

    $value = $float;
    $value += 3;
    $value -= 1.25;
    $value *= 2;
    $value /= 4;
    var_dump($value);
    $alias =& $value;
    $value += 0.5;
    var_dump($alias);
    $result = $value += 1;
    var_dump($value, $result);
}

foreach ([0, -17, PHP_INT_MIN, PHP_INT_MAX] as $integer) {
    checked_scalar_assign($integer, 1.5);
}
checked_scalar_assign(7, INF);
checked_scalar_assign(7, NAN);

try {
    $value = 1.5;
    $value /= 0;
} catch (DivisionByZeroError $error) {
    echo get_class($error), '|', $error->getMessage(), "\n";
}
"#;
    OPERATORS_COMPOUND_INTEGER_LIFETIME, "operators/compound_integer_lifetime.php", r#"<?php
function keepInteger($n) { return $n; }
function updateInteger($n) {
    $x = $n;
    $x += $x;
    $y = $n;
    $y *= $y;
    $z = $n;
    $z -= keepInteger($z);
    $up = $down = $n;
    ++$up;
    --$down;
    var_dump($x, $y, $z, $up, $down);
}
foreach ([0, 1, -3, 3037000500, PHP_INT_MAX, PHP_INT_MIN, 1.5, '42'] as $value) {
    updateInteger($value);
}
$number = 11;
$alias =& $number;
$alias += $number;
$alias -= keepInteger(4);
$alias *= $alias;
var_dump($number, $alias);

function loopWithFinally($stop) {
    $sum = 0;
    try {
        for ($i = 0; $i < 5000; ++$i) {
            $sum += $i;
            if ($i === $stop) throw new Exception((string) $sum);
        }
    } finally {
        for ($i = 5; $i > 0; --$i) $sum -= $i;
        echo "finally $sum\n";
    }
    return $sum;
}
try {
    loopWithFinally(3200);
} catch (Exception $e) {
    echo "caught ", $e->getMessage(), "\n";
}
var_dump(loopWithFinally(-1));
"#;
    OPERATORS_INTEGER_LOOP_BOUNDS, "operators/integer_loop_bounds.php", r#"<?php
function sumUp($from, $to, $sum = 0) {
    for ($i = $from; $i < $to; ++$i) {
        $sum += $i;
    }
    return [$i, $sum];
}

function sumDown($from, $to, $sum = 0) {
    for ($i = $from; $i >= $to; $i -= 3) {
        $sum = $i + $sum;
    }
    return [$i, $sum];
}

// Several timer-poll intervals, both comparison directions and both sum forms.
var_dump(sumUp(-1111, 2356), sumDown(3333, -1777));
var_dump(sumUp(5, 4), sumDown(-1, 0));

// The sum fits at the end as a mathematical integer, but an intermediate
// prefix overflows and PHP must switch to floats at that addition.
var_dump(sumUp(-5, 8, PHP_INT_MIN + 10));
var_dump(sumDown(8, -7, PHP_INT_MAX - 10));

// A step can cross the integer endpoint, and references must keep aliasing.
for ($i = PHP_INT_MAX - 8193; $i <= PHP_INT_MAX; $i += 4096) {}
var_dump($i);
$alias =& $counter;
for ($counter = 0; $counter < 2000; $counter++) {}
var_dump($alias, sumUp(1.0, 800.0));

// Registered tick callbacks remain at their original execution points.
$ticks = 0;
register_tick_function(function () use (&$ticks) { ++$ticks; });
declare(ticks=1) {
    for ($i = 0; $i < 7; ++$i) {}
}
var_dump($ticks, $i);
"#;
    OPERATORS_INTEGER_OPERAND_FAST_PATHS, "operators/integer_operand_fast_paths.php", r#"<?php
function integer_ops($x, $y) {
    return [$x + $y, $x - $y, $x * $y, $x & $y, $x | $y, $x ^ $y, $x < $y, $x <= $y];
}
function integer_value($x) { return $x; }
foreach ([PHP_INT_MIN, PHP_INT_MAX, -129, -1, 0, 1, 127] as $x) {
    foreach ([-1, 0, 1, 7] as $y) var_dump(integer_ops($x, $y));
    var_dump($x + 1, 1 + $x, $x - 1, 1 - $x, $x * 7, 7 * $x,
        $x & 7, 7 & $x, $x | 7, 7 | $x, $x ^ 7, 7 ^ $x,
        $x < 7, 7 < $x, $x <= 7, 7 <= $x,
        integer_value($x) & 7, integer_value($x) + 1);
}
$x = 11;
$r =& $x;
var_dump(integer_ops($r, 7), $r & 7);
$x = '12';
var_dump(integer_ops($r, 7));
var_dump('12' & '7', '12' | '7', '12' ^ '7');
$x = 1.5;
var_dump($x + 1, $x * 7, $x < 7);
$a = [-1 => 'negative', 0 => 'zero', 2 => 'two', PHP_INT_MAX => 'max'];
foreach ([-1, 0, 2, PHP_INT_MAX] as $key) {
    var_dump($a[$key], isset($a[$key]), array_key_exists($key, $a));
    $copy = $a;
    $copy[$key] = 'changed';
    var_dump($a[$key], $copy[$key]);
    unset($copy[$key]);
    var_dump(isset($copy[$key]));
}
"#;
    OPERATORS_NUMERIC_STRING_SCANNING, "operators/numeric_string_scanning.php", r#"<?php
foreach ([
    '', " \t\v\r\n\f", '0', '-0.0', " \t-.5", " 1.5 ", "+.0E-3\n", '.', '+.',
    '2.', '2.e+3', '1e', '1e-', '1e+2x', '01e-4 ', '0x10', '1_000', "42\0",
    '+000000000000000000001', '00000000000000000000000', '9223372036854775807',
    '9223372036854775808', '-9223372036854775808', '-9223372036854775809',
    '0009223372036854775808', '18446744073709551616', '1e9999', '-.5e-9999',
] as $s) {
    echo bin2hex($s), "\n";
    var_dump(is_numeric($s), (float)$s, $s <=> '1', '0' == $s);
    if (is_numeric($s)) var_dump($s + 0);
}
set_error_handler(function ($type, $message) { echo $message, "\n"; });
foreach (['12.25e-', '9e-3foo', '1.2.3', "2\0", '  .7e+4x'] as $s) {
    var_dump($s + 0);
}
restore_error_handler();
"#;
    OPERATORS_REUSED_BINARY_INPUTS, "operators/reused_binary_inputs.php", r#"<?php
// Repeated comparisons use both the taken and fallthrough definitions of
// short-circuit results. Keep the left operand live across the right call.
function probe($value) {
    echo json_encode($value), ' ';
    return $value;
}
function mixedInputs($a, $b, $c) {
    $x = probe($a) === probe($b) || (probe($c) && probe($a) + probe($b) < 0);
    $y = probe($a) !== probe($b) && (probe($c) || probe($a) - probe($b) <= 0);
    $z = (probe($a) * probe($b)) <=> (probe($b) / probe($c));
    return [$x, $y, $z];
}
foreach ([[1, 1, 2], [-3, 1, -1], [3, 4, 0], [0, 0, 0], [2, 1, 1]] as $args) {
    try {
        var_dump(mixedInputs(...$args));
    } catch (DivisionByZeroError $e) {
        echo $e->getMessage(), "\n";
    }
}

// Array union and string bitwise operations produce new owners. Reusing
// the consumed inputs must leave the results and references intact.
function &borrowInput(&$value) { return $value; }
function combineInputs(&$a, &$b) {
    $left = borrowInput($a) + borrowInput($b);
    $right = borrowInput($b) + borrowInput($a);
    $x = ($a['s'] & $b['s']) | ($a['s'] ^ $b['s']);
    $y = ($a['s'] == $b['s']) || ($left != $right && isset($left['s'], $right['s']));
    return [$left, $right, bin2hex($x), $y];
}
$a = ['s' => 'abc', 'a' => 1];
$b = ['s' => 'XYZ', 'b' => 2];
$result = combineInputs($a, $b);
$a['s'] = 'changed';
var_dump($result, $a, $b);

// A loop condition can reuse the slot left by an earlier boolean branch.
class BinaryLoop {
    public int $limit = 2;
    function read($value) { return $value; }
    function countUp($value) {
        $i = 0;
        do {
            if ($this->read($value) === false) return -1;
            if ($this->read($value) !== $value) return -2;
            if ($this->read($value)) ++$i;
        } while ($i < $this->limit);
        return $i;
    }
}
$loop = new BinaryLoop;
foreach ([1, true, false, 'yes', 2.0, true] as $value) {
    var_dump($loop->countUp($value));
}
"#;
    OPERATORS_STRICT_IDENTITY_VALUES, "operators/strict_identity_values.php", r#"<?php
function compareIdentity($left, $right) {
    $same = $left === $right;
    $different = $left !== $right;
    if ($left === $right) echo "same ";
    if ($left !== $right) echo "different ";
    var_dump($same, $different);
}
compareIdentity(NAN, NAN);
compareIdentity(-0.0, 0.0);
compareIdentity(INF, INF);
compareIdentity(1, 1.0);
compareIdentity(null, false);
$object = new stdClass();
compareIdentity($object, $object);
compareIdentity($object, clone $object);
compareIdentity($object, []);
$recursive = [];
$recursive[] =& $recursive;
compareIdentity($recursive, $recursive);
compareIdentity($recursive, []);
compareIdentity([1, 2], [1, 2]);
compareIdentity(['a' => 1, 'b' => 2], ['b' => 2, 'a' => 1]);
$alias =& $object;
var_dump($alias === $object, $alias !== $object);
$stream = fopen('php://memory', 'w+');
$other = fopen('php://memory', 'w+');
compareIdentity($stream, $stream);
compareIdentity($stream, $other);
fclose($stream);
compareIdentity($stream, $stream);
compareIdentity($stream, $other);
fclose($other);
"#;
    OPERATORS_TEMPORARY_SLOT_LIFETIMES, "operators/temporary_slot_lifetimes.php", r#"<?php
// Keep a scalar live while a second concatenation reuses the first one's slot.
// Repeat the expression to exercise slot allocation beyond small inline bodies.
function combine($s) {
    $a = $s . $s;
    $b = strlen($a) . ($s . $s);
    $c = strlen($b) . ($a . $s);
    $d = strlen($c) . ($b . $s);
    $e = strlen($d) . ($c . $s);
    $f = strlen($e) . ($d . $s);
    $g = strlen($f) . ($e . $s);
    $h = strlen($g) . ($f . $s);
    $i = strlen($h) . ($g . $s);
    $j = strlen($i) . ($h . $s);
    $k = strlen($j) . ($i . $s);
    $l = strlen($k) . ($j . $s);
    $m = strlen($l) . ($k . $s);
    $n = strlen($m) . ($l . $s);
    $o = strlen($n) . ($m . $s);
    $p = strlen($o) . ($n . $s);
    $q = strlen($p) . ($o . $s);
    return [$b, $c, $p, $q];
}
for ($i = 0; $i < 256; ++$i) {
    $result = combine('x');
    if ($i === 0 || $i === 255) var_dump($result);
}
"#;
    OUTPUT_OWNED_BUFFER_LIFECYCLE, "output/owned_buffer_lifecycle.php", r#"<?php
// Snapshots survive cleanup; handler input and returned raw bytes stay separate.
foreach ([112, 112 + (1 << 32)] as $flags) {
    ob_start(null, 0, $flags);
    echo str_repeat("a\0", 8500);
    $status = ob_get_status();
    $snapshot = ob_get_contents();
    $returned = ob_get_clean();
    var_dump($status['flags'], $status['buffer_size'], $status['buffer_used']);
    var_dump(strlen($snapshot), $snapshot === $returned, md5($returned));
}
$events = [];
ob_start();
ob_start(function ($bytes, $phase) use (&$events) {
    $events[] = [strlen($bytes), $phase];
    return strtoupper($bytes);
}, 4096);
echo str_repeat('c', 3000);
echo str_repeat('d', 2000);
ob_clean();
echo 'tail';
$tail = ob_get_clean();
$outer = ob_get_clean();
var_dump($events, $tail, strlen($outer), md5($outer));
"#;
    PCRE_MATCHES_DESTRUCTOR, "pcre/matches_destructor.php", r#"<?php
class OldMatches {
    public function __destruct() {
        global $matches;
        echo "release ", json_encode($matches), "\n";
        $matches = ['changed'];
        preg_match('/(b)/', 'abc', $inner);
        echo "inner ", json_encode($inner), "\n";
    }
}
function replaceMatches() {
    global $matches;
    for ($i = 0; $i < 4; ++$i) {
        $matches = ($i & 1) ? [new OldMatches] : new OldMatches;
        $count = preg_match('/(a)/', 'ab', $matches);
        echo "match ", json_encode([$count, $matches]), "\n";
        $matches = new OldMatches;
        $count = preg_match_all('/(a)/', 'aa', $matches);
        echo "all ", json_encode([$count, $matches]), "\n";
    }
}
replaceMatches();

class ThrowingMatch {
    public function __destruct() {
        global $matches;
        echo gettype($matches), ' ', debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS)[1]['function'], "\n";
        $matches = 'edited';
        throw new RuntimeException('release');
    }
}
function replaceOffsets() {
    global $matches;
    for ($i = 0; $i < 3; ++$i) {
        $matches = [['old', new ThrowingMatch]];
        try {
            preg_match('/(b)/', 'abc', $matches, PREG_OFFSET_CAPTURE);
        } catch (RuntimeException $e) {
            echo $e->getMessage(), ' ', json_encode($matches), "\n";
        }
    }
}
replaceOffsets();
"#;
    PHP_SRC_LANG_COMPILER_DISPATCH_PROBES, "php_src_lang/compiler_dispatch_probes.php", r#"<?php
// Small, deterministic probes for literal dispatch lowering.  Keep each probe
// independent: this file is also loaded repeatedly by the warm source-cache test.
function dispatch_probe(int $n): array {
    $out = [];
    $x = 1;
    $out[] = match ($x) { 1 => 'strict-int', '1' => 'strict-string', default => 'miss' };
    $out[] = match ('1') { 1 => 'wrong-type', '1' => 'strict-string', default => 'miss' };
    $out[] = match ($x) { 1 => 'first', 1 => 'duplicate', default => 'miss' };
    $out[] = match ($n) { 4, 8, 16 => 'small', 32, 64, 128 => 'medium', default => 'fallback' };
    $out[] = match ('id' . str_pad((string) $n, 4, '0', STR_PAD_LEFT)) {
        'id0000' => 0, 'id0001' => 1, 'id0002' => 2, 'id0003' => 3,
        'id0004' => 4, 'id0008' => 8, 'id0016' => 16, default => -1,
    };
    $out[] = match ($n) { 0 => 'zero', default => 'nonzero' };
    $out[] = (function () use (&$x) { return match ($x) { 1 => ++$x, default => 0 }; })();
    $out[] = $x;
    $ref =& $x;
    $out[] = match ($ref) { 2 => 'reference', default => 'reference-miss' };
    try { $out[] = match ($n) { 999 => throw new RuntimeException('unreachable'), default => 'safe' }; }
    catch (Throwable $e) { $out[] = $e->getMessage(); }
    $o = new class { function __destruct() { echo 'D'; } };
    $out[] = match ($n) { 1 => 'cleanup', default => 'cleanup-fallback' };
    unset($o);
    $out[] = switch_probe($n);
    $out[] = eval('return match (' . $n . ') { 1 => "eval-hit", default => "eval-miss" };');
    return $out;
}
function switch_probe($value): string {
    switch ($value) {
        case 1: return 'switch-one';
        case '1': return 'switch-string-one';
        case 4: case 8: return 'switch-small';
        default: return 'switch-default';
    }
}
foreach ([1, 4, 8, 16, 257] as $n) echo json_encode(dispatch_probe($n)), "\n";
"#;
    PHP_SRC_LANG_FIBER_RESUME_STATE, "php_src_lang/fiber_resume_state.php", r#"<?php
function fiber_call($message) { echo $message, "\n"; }
$f = new Fiber(function () {
    fiber_call('start');
    $value = Fiber::suspend('first');
    fiber_call($value);
    try { Fiber::suspend('second'); }
    catch (Exception $e) { fiber_call($e->getMessage()); }
    return 'finished';
});
var_dump($f->start(), $f->resume('resumed'), $f->throw(new Exception('thrown')), $f->getReturn());
function suspended_silence() {
    trigger_error('silenced before suspension', E_USER_WARNING);
    Fiber::suspend();
    trigger_error('silenced after suspension', E_USER_WARNING);
}
$silenced = new Fiber(function () { @suspended_silence(); });
$silenced->start();
fiber_call('outside silence');
$silenced->resume();
fiber_call('silence restored');

$outer = new Fiber(function () {
    $inner = new Fiber(function () {
        Fiber::suspend();
        fiber_call('inner resumed');
    });
    $inner->start();
    Fiber::suspend();
    fiber_call('outer resumed');
    $inner->resume();
    fiber_call('outer restored');
});
$outer->start();
$size = ini_get('fiber.stack_size');
ini_set('fiber.stack_size', '262144');
var_dump(ini_set('zend.reserved_stack_size', '65536'));
$outer->resume();
ini_set('fiber.stack_size', $size);
fiber_call('main restored');
"#;
    PHP_SRC_LANG_MATCH_LIVE_SUBJECT, "php_src_lang/match_live_subject.php", r#"<?php
$x = 1;
echo match ($x) {
    ($x = 2) + 10 => 'A',
    1 => 'B',
    2 => 'C',
    default => 'D',
}, $x;
echo "\n";

// An evaluated subject is still read only once, before conditions run.
$x = 1;
echo match ($x + 0) {
    ($x = 2) + 10 => 'A',
    1 => 'B',
    2 => 'C',
    default => 'D',
}, $x;
echo "\n";
"#;
    PHP_SRC_LANG_MATCH_SUBJECT_LIFETIME, "php_src_lang/match_subject_lifetime.php", r#"<?php
// An arm can release the last owner of a CV before the rest of the arm runs.
class SubjectToken {
    function __destruct() { echo "destroy\n"; }
}
function body($value) { echo "body\n"; return $value; }
function lifetime() {
    $x = new SubjectToken;
    echo match ($x) { 1, 2 => 0, default => body($x = 3) }, "\n";
    echo match (new SubjectToken) { 1, 2 => 0, default => body(4) }, "\n";
}
lifetime();

set_error_handler(function ($level, $message, $file, $line) {
    echo $message, " at ", $line, "\n";
});
echo match ($missing) { 1 + 2, 4 + 5 => 'int', default => 'miss' }, "\n";
echo match ($missing) { 'a'.'b', 'c'.'d' => 'str', default => 'miss' }, "\n";
echo match ($missing) { true, false, null => 'live' }, "\n";
restore_error_handler();

foreach ([42, 'abc', false, null, new stdClass] as $x) {
    $alias =& $x;
    try {
        match ($x) { 1, 2 => 'hit' };
    } catch (UnhandledMatchError $e) {
        echo $e->getMessage(), "\n";
    }
    unset($alias);
}
function setSubject() { global $subject; $subject = 2; }
set_error_handler(function () { echo "warning\n"; setSubject(); });
unset($subject);
try {
    echo match ($subject) { 1, 2 => 'unexpected' };
} catch (UnhandledMatchError $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();

function attached() {
    $code = 'try { match ($n) { 1, 2 => 3 }; }
        catch (UnhandledMatchError $e) { echo $e->getMessage(), "\n"; }';
    $n = 42;
    eval($code);
    eval('echo $n, " "; eval($code);');
    $alias =& $n;
    eval($code);
    eval('echo $n, " "; eval($code);');
}
attached();
"#;
    PHP_SRC_LANG_MATCH_SUBJECT_MATRIX, "php_src_lang/match_subject_matrix.php", r#"<?php
// Check subject lifetime, dispatch and cleanup order in match and switch.
// Keep the labels stable: this is intended for byte-for-byte PHP comparisons.
$warnings = 0;
set_error_handler(function () use (&$warnings) { ++$warnings; return true; });
$emit = function (string $name, $value) { echo $name, '=', var_export($value, true), "\n"; };

$x = 1;
$emit('01-live-cv-assignment', (function () use (&$x) {
    $r = match ($x) { ($x = 2) + 10 => 'A', 1 => 'B', 2 => 'C', default => 'D' };
    return [$r, $x];
})());
$x = 1;
$emit('02-evaluated-subject', (function () use (&$x) {
    $r = match ($x + 0) { ($x = 2) + 10 => 'A', 1 => 'B', 2 => 'C', default => 'D' };
    return [$r, $x];
})());
$x = 1;
$mutate = function (&$v) { $v = 2; return 12; };
$emit('03-byref-condition', (function () use (&$x, $mutate) {
    $r = match ($x + 0) { $mutate($x) => 'A', 1 => 'B', 2 => 'C', default => 'D' };
    return [$r, $x];
})());
$emit('04-strict-int-string', [match (1) { 1 => 'int', '1' => 'string', default => 'miss' }, match ('1') { 1 => 'int', '1' => 'string', default => 'miss' }]);
$emit('05-first-match', match (1) { 1 => 'first', 1 => 'duplicate', default => 'miss' });
$emit('06-multi-label', match (8) { 4, 8, 16 => 'small', 32, 64 => 'medium', default => 'fallback' });
$emit('07-side-effect-order', (function () { $a = []; $r = match (2) { ($a[] = 1) === 2 => 'a', ($a[] = 2) === 2 => 'b', default => 'd' }; return [$r, $a]; })());
$emit('08-reference-subject', (function () { $v = 2; $ref =& $v; return [match ($ref) { 2 => 'reference', default => 'miss' }, $v]; })());
$emit('09-default-only', match (7) { default => 'default' });
$emit('10-default-only-undefined', (function () { unset($u); return match ($u) { default => 'default' }; })());
$emit('11-no-default-miss', (function () { try { return match (7) { 1 => 'one' }; } catch (Throwable $e) { return get_class($e); } })());
$emit('12-empty-match', (function () { try { return match (7) {}; } catch (Throwable $e) { return get_class($e); } })());
$emit('13-undefined-true-false-null', (function () { unset($u); return match ($u) { true => 'true', false => 'false', null => 'null', default => 'default' }; })());
$emit('14-two-int-default', match (9) { 1 => 'one', 2 => 'two', default => 'default' });
$emit('15-switch-loose', (function ($v) { switch ($v) { case 1: return 'int'; case '1': return 'string'; default: return 'default'; } })('1'));
$emit('16-switch-fallthrough', (function ($v) { $r = ''; switch ($v) { case 1: $r .= 'a'; case 2: $r .= 'b'; break; default: $r .= 'd'; } return $r; })(1));
$emit('17-destructor-default', (function () { $o = new class { function __destruct() { echo 'D'; } }; return match (3) { default => (print 'arm') && 'R' }; })());
$emit('18-temp-destructor', (function () { $o = new class { function __destruct() { echo 'D'; } }; $r = match ($o) { default => 'R' }; return $r; })());

// Exceptional edges and cleanup are kept explicit here: these are easy for
// dispatch lowering to accidentally reorder or retain.
$emit('19-live-condition-throw', (function () { $x = 1; try { return match ($x) { (throw new Exception('condition')) => 'bad', default => 'miss' }; } catch (Throwable $e) { return [$e->getMessage(), $x]; } })());
$emit('20-temp-condition-throw', (function () { try { return match (1 + 0) { (throw new Exception('condition')) => 'bad', default => 'miss' }; } catch (Throwable $e) { return $e->getMessage(); } })());
$emit('21-arm-throw-finally', (function () { $log = []; try { return match (1) { 1 => throw new Exception('arm'), default => 'miss' }; } catch (Throwable $e) { $log[] = $e->getMessage(); } finally { $log[] = 'finally'; } return $log; })());
$emit('22-condition-destructor-order', (function () { $state = (object) ['log' => []]; $o = new class ($state) { function __construct(private object $state) {} function __destruct() { $this->state->log[] = 'destruct'; } }; try { return match (1) { (function () use ($state) { $state->log[] = 'condition'; throw new Exception('x'); })() => 'bad', default => 'miss' }; } catch (Throwable $e) { $state->log[] = $e->getMessage(); } finally { $state->log[] = 'finally'; } return $state->log; })());
$emit('23-arm-ref-mutation', (function () { $x = 1; $ref =& $x; $r = match ($x) { 1 => ($ref = 2), default => 0 }; return [$r, $x, $ref]; })());
$emit('24-switch-fallthrough-throw-finally', (function () { $log = []; try { switch (1) { case 1: $log[] = 'one'; case 2: $log[] = 'two'; throw new Exception('switch'); default: $log[] = 'default'; } } catch (Throwable $e) { $log[] = $e->getMessage(); } finally { $log[] = 'finally'; } return $log; })());
$emit('25-no-match-default', (function () { return match (9) { 1 => 'one', default => 'default' }; })());
$line = __LINE__ + 1;
set_error_handler(function ($severity, $message, $file, $reportedLine) use (&$line) { $line = $reportedLine; return true; });
unset($undefined_matrix_subject);
match ($undefined_matrix_subject) { 1 => 'one', default => 'default' };
restore_error_handler();
$emit('26-undefined-diagnostic-line', $line);
$emit('warnings', $warnings);
restore_error_handler();
"#;
    PHP_SRC_LANG_TRAIT_CLOSURE_TYPE_LIFETIME, "php_src_lang/trait_closure_type_lifetime.php", r#"<?php
// php-src engine test: bug75079.phpt. Recreate the typed mapping closure for each
// invocation, including after a different consumer has run the same body.
trait SelfMapper {
    function mapSelf(self ...$values) {
        return array_map(function (self $value): self {
            return $value;
        }, $values);
    }
    function mapper() {
        return static fn(self $item): self => $item;
    }
}
class LeftMapper { use SelfMapper; }
class RightMapper { use SelfMapper; }
$left = new LeftMapper;
$right = new RightMapper;
$count = 0;
for ($i = 0; $i < 300; ++$i) {
    foreach ([$left, $right] as $receiver) {
        $result = $receiver->mapSelf($receiver, $receiver);
        $count += (int)($result === [$receiver, $receiver]);
        $fn = $receiver->mapper();
        $count += (int)($fn($receiver) === $receiver);
        unset($fn);
    }
}
var_dump($count);
foreach ([[$left, $right], [$right, $left]] as [$receiver, $other]) {
    try {
        array_map($receiver->mapper(), [$receiver, $other]);
    } catch (TypeError $e) {
        echo get_class($receiver), " rejected ", get_class($other), "\n";
    }
}
"#;
    RANDOM_OWNED_SHUFFLE_SNAPSHOT, "random/owned_shuffle_snapshot.php", r#"<?php
// User engines can reenter and throw while the mutable shuffle snapshot lives.
$events = [];
class ShuffleSnapshotItem {
    public function __construct(public int $id) {}
    public function __destruct() { global $events; $events[] = 'drop'.$this->id; }
}
class ShuffleSnapshotEngine implements Random\Engine {
    public function __construct(private int $remaining) {}
    public function generate(): string {
        global $input, $events;
        $input = [];
        $events[] = 'generate';
        if ($this->remaining-- === 0) throw new Exception('snapshot engine stopped');
        return "\x01\x00\x00\x00\x00\x00\x00\x00";
    }
}
foreach ([0,1] as $allowed) {
    $input = [new ShuffleSnapshotItem(0), new ShuffleSnapshotItem(1), new ShuffleSnapshotItem(2), new ShuffleSnapshotItem(3), new ShuffleSnapshotItem(4)];
    unset($input[1]);
    $events = [];
    try { (new Random\Randomizer(new ShuffleSnapshotEngine($allowed)))->shuffleArray($input); }
    catch (Exception $exception) { echo $exception->getMessage(), "\n"; }
    unset($exception);
    gc_collect_cycles();
    echo count($input), ':', implode(',', $events), "\n";
}
"#;
    REFLECTION_DECLARED_MATERIALIZED, "reflection/declared_materialized.php", r#"<?php
$classes = get_declared_classes();
$interfaces = get_declared_interfaces();
new stdClass();
new Exception();
new ArrayObject();
new ReflectionClass(Iterator::class);
var_dump(get_declared_classes() === $classes, get_declared_interfaces() === $interfaces);
class_alias(stdClass::class, 'AliasOfInternal');
class_alias(Iterator::class, 'AliasOfIterator');
var_dump(array_slice(get_declared_classes(), count($classes)));
var_dump(array_slice(get_declared_interfaces(), count($interfaces)));
"#;
    REFLECTION_DEFAULT_VALUE_FORMAT, "reflection/default_value_format.php", r#"<?php
// `format_default_value` renders arrays recursively (list vs keyed), enum
// cases as `Class::Case`, and strings with `smart_str_append_escaped`.
enum Suit: string {
    case Hearts = 'h';
}
function foo($x = ['a', 'b'], $y = ['x' => 'y'], $z = [0 => 0, 2 => -2],
             $a = [[], [1], [2, 3]], $s = ["it's", "a\\b", "tab\there"],
             $e = Suit::Hearts, $n = null, $b = false, $d = 1.5) {}
echo new ReflectionFunction('foo');
"#;
    REFLECTION_INTERFACE_ORDER, "reflection/interface_order.php", r#"<?php
// getInterfaceNames order: declared interfaces first, then their ancestors in
// reverse (`do_implement_interfaces`); enum UnitEnum/BackedEnum go last
interface T {}
interface S1 extends T {}
interface S2 extends T {}
interface P1 extends S1 {}
interface P2 extends S2 {}
class A implements P1, P2 {}
class B implements S1, S2 {}
class C implements S1, P2 {}
interface Q extends S1, S2 {}
class D implements Q {}
enum E: int {
    case X = 1;
}
foreach (['A', 'B', 'C', 'D', 'Q', 'E'] as $c) {
    echo $c, ': ', implode(', ', (new ReflectionClass($c))->getInterfaceNames()), "\n";
}
echo (new ReflectionClass('A'));
"#;
    REFLECTION_OWNED_CONSTRUCTOR_ARGUMENTS, "reflection/owned_constructor_arguments.php", r#"<?php
class ConstructorArgumentPayload {
    public function __construct(public string $label) {}
    public function __destruct() {
        echo 'drop:',$this->label,"\n";
        if ($this->label==='class') $GLOBALS['nested']=new ReflectionClass(self::class);
    }
}
$class=new ReflectionClass(new ConstructorArgumentPayload('class'));
echo $class->getName(),':',$nested->getName(),"\n";
$object=new ReflectionObject(new ConstructorArgumentPayload('object'));
echo $object->getName(),"\n";
unset($object);
try { new ReflectionMethod(new ConstructorArgumentPayload('failed'),'missing'); }
catch (ReflectionException $error) { echo $error->getMessage(),"\n"; }
$array=new ArrayObject([new ConstructorArgumentPayload('array')]);
echo count($array),"\n";
unset($array);
echo "done\n";
"#;
    REFLECTION_OWNED_INVOCATION_SNAPSHOTS, "reflection/owned_invocation_snapshots.php", r#"<?php
$events=[];
class InvocationSnapshotString {
    public function __construct(private string $text) {}
    public function __toString(): string {
        global $events,$source;
        $events[]=$this->text; $source=[]; gc_collect_cycles();
        return $this->text;
    }
}
function snapshotInvocation(string ...$values): void { echo implode(',',$values),"\n"; }
class SnapshotInvocationTarget {
    public function call(string ...$values): void { snapshotInvocation(...$values); }
    public static function staticCall(string ...$values): void { snapshotInvocation(...$values); }
}
$function=new ReflectionFunction('snapshotInvocation');
$source=[new InvocationSnapshotString('function'),new InvocationSnapshotString('last')];
$function->invoke(...$source);
$closure=new ReflectionFunction(function(string ...$values) { snapshotInvocation(...$values); });
$source=[new InvocationSnapshotString('closure')];
$closure->invoke(...$source);
$object=new SnapshotInvocationTarget;
$method=new ReflectionMethod(SnapshotInvocationTarget::class,'call');
$source=[new InvocationSnapshotString('method'),new InvocationSnapshotString('tail')];
$method->invoke($object,...$source);
$source=[0=>new InvocationSnapshotString('hole'),2=>new InvocationSnapshotString('end')];
$method->invokeArgs($object,$source);
$static=new ReflectionMethod(SnapshotInvocationTarget::class,'staticCall');
$source=[new InvocationSnapshotString('static')];
$static->invoke(null,...$source);
$static->invokeArgs(null,['left'=>'named','right'=>'last']);
$method->invokeArgs($object,['left'=>'named-method','right'=>'last']);
function snapshotReference(int &$value): int { return ++$value; }
$reference=new ReflectionFunction('snapshotReference');
set_error_handler(function($level,$message) { echo 'warning:',strstr($message,'():',true),"\n"; return true; });
echo $reference->invoke(10),"\n";
restore_error_handler();
$value=20; $arguments=[&$value];
echo $reference->invokeArgs($arguments),':',$value,"\n";
echo implode(',',$events),"\n";
"#;
    REFLECTION_PROPERTY_DEFAULTS, "reflection/property_defaults.php", r#"<?php
// ReflectionProperty::getDefaultValue/hasDefaultValue: an untyped property
// without a default returns NULL. Fetching the default of a typed property
// without one is deprecated. setAccessible() has no effect and is deprecated.
define('FOO', 42);
class T {
    public $foo;
    public $bar = 'baz';
    public static $s1;
    public static $s2 = 1234;
    public int $v1;
    public int $v2 = 1234;
    public ?int $n1;
    public ?int $n2 = null;
    public $ast = 2 * 2;
    public $rt = FOO;
    public function m() {}
}
foreach ((new ReflectionClass('T'))->getProperties() as $p) {
    printf("%s has=%d ", $p->getName(), $p->hasDefaultValue());
    var_dump($p->getDefaultValue());
}
$o = new T;
$o->dyn = null;
$p = new ReflectionProperty($o, 'dyn');
var_dump($p->hasDefaultValue());
var_dump($p->getDefaultValue());
(new ReflectionProperty('T', 'foo'))->setAccessible(true);
(new ReflectionMethod('T', 'm'))->setAccessible(false);
echo "done\n";
"#;
    REFLECTION_TRAIT_ALIASES, "reflection/trait_aliases.php", r#"<?php
// ReflectionClass::getTraitAliases: alias => "Trait::method"; a bare method
// name aliases the first used trait that declares it; inherited classes and
// traits themselves report none. `Trait::m as x` must parse the method name,
// not the trait name (trait_method_reference).
trait T1 {
    public function m() { return 'T1'; }
    public function n() {}
}
trait T2 {
    public function m() { return 'T2'; }
}
class C {
    use T1, T2 {
        T1::m insteadof T2;
        T2::m as m2;
        n as protected nn;
        T1::n as n3;
    }
}
class D extends C {}
class E { use T1 { m as renamed; } }
var_dump((new ReflectionClass('C'))->getTraitAliases());
var_dump((new ReflectionClass('D'))->getTraitAliases());
var_dump((new ReflectionClass('T1'))->getTraitAliases());
var_dump((new ReflectionClass('E'))->getTraitAliases());
echo (new C)->m(), (new C)->m2(), "\n";
echo implode(",", array_map(fn($m) => $m->getName(), (new ReflectionClass('C'))->getMethods())), "\n";
"#;
    SPL_ARRAY_ITERATOR_CURSOR_INITIALIZATION, "spl/array_iterator_cursor_initialization.php", r#"<?php
// The first observation fixes a physical bucket. Later reads skip deleted
// entries without changing that position until next(), seek() or rewind().
foreach (['none', 'current', 'rewind', 'valid', 'key', 'seek', 'foreach', 'reference'] as $mode) {
    foreach (['sort', 'exchange', 'insert'] as $change) {
        $items = range(10, 17);
        unset($items[0], $items[1]);
        $owner = new ArrayObject($items);
        $it = $owner->getIterator();
        if ($mode === 'seek') {
            $it->seek(0);
        } elseif ($mode === 'foreach') {
            foreach ($it as $value) break;
        } elseif ($mode === 'reference') {
            foreach ($it as &$value) break;
            unset($value);
        } elseif ($mode !== 'none') {
            $it->$mode();
        }
        if ($change === 'sort') $owner->ksort();
        elseif ($change === 'exchange') $owner->exchangeArray(range(30, 35));
        else $owner[0] = 100;
        echo "$mode/$change ", json_encode([$it->key(), $it->current()]), "\n";
    }
}

foreach ([0, 1] as $start) {
    foreach (['key', 'current', 'valid', 'rewind'] as $method) {
        $it = new ArrayIterator(range(10, 17));
        $it->seek($start);
        unset($it[$start], $it[$start + 1]);
        $it->$method();
        $it->ksort();
        echo "$start/$method ", json_encode([$it->key(), $it->current()]), "\n";
    }
}
"#;
    SPL_ARRAY_ITERATOR_CURSOR_UNWIND, "spl/array_iterator_cursor_unwind.php", r#"<?php
class CursorMarker {
    public function __construct(private string $name) {}
    public function __destruct() { echo "destruct:", $this->name, "\n"; }
}

function cursor_state(string $where, ArrayIterator $it, ArrayObject $owner): void {
    echo $where, ':', json_encode([
        $it->valid(), $it->key(), $it->current() instanceof CursorMarker
            ? 'marker' : $it->current(),
        array_keys($owner->getArrayCopy()),
    ]), "\n";
}

$owner = new ArrayObject([
    'a' => new CursorMarker('a'),
    'b' => 20,
    'c' => 30,
]);
$it = $owner->getIterator();
try {
    try {
        foreach ($it as $key => $value) {
            echo "body:", $key, "\n";
            if ($key === 'b') {
                unset($owner['a']);
                throw new RuntimeException('stop');
            }
        }
    } finally {
        cursor_state('finally', $it, $owner);
    }
} catch (RuntimeException $e) {
    echo "caught:", $e::class, " ", $e->getMessage(), " ", $e->getFile(), ":", $e->getLine(), "\n";
    cursor_state('catch', $it, $owner);
    $it->next();
    cursor_state('after-next', $it, $owner);
}
"#;
    SPL_ARRAY_ITERATOR_HOLES, "spl/array_iterator_holes.php", r#"<?php
function showBucket($it) {
    echo json_encode([$it->valid(), $it->key(), $it->current()]), "\n";
}
foreach ([range(10, 14), array_combine(range('a', 'e'), range(10, 14))] as $values) {
    foreach (array_keys($values) as $hole) {
        $a = $values;
        unset($a[$hole]);
        $it = new ArrayIterator($a);
        foreach ($it as $k => &$v) $v += 20;
        unset($v);
        echo json_encode($it->getArrayCopy()), "\n";
        $it->seek(2);
        unset($it[array_key_first($a)]);
        showBucket($it);
        $it->next();
        showBucket($it);
        try { $it->seek(-1); } catch (OutOfBoundsException $e) {}
        showBucket($it);
        try { $it->seek(20); } catch (OutOfBoundsException $e) {}
        showBucket($it);
        $it[] = 55;
        showBucket($it);
    }
}
$a = new ArrayObject(array_combine(range('a', 'h'), range(1, 8)));
$left = $a->getIterator();
$right = $a->getIterator();
$left->seek(3);
$right->seek(6);
unset($a['b'], $a['d']);
$a['i'] = 9;
showBucket($left);
showBucket($right);
$left->next();
showBucket($left);
$other = clone $left;
showBucket($other);
$a->ksort();
showBucket($right);
$a->exchangeArray(range(50, 57));
showBucket($left);
$right->__construct([7, 8]);
showBucket($right);

$it = new ArrayIterator([10, 20, 30, 40]);
foreach ($it as $k => $v) {
    echo "$k=$v\n";
    if ($k === 1) unset($it[0]);
}
$it->seek(2);
$it->next();
unset($it[3], $it[2]);
$it[] = 99;
$it[] = 88;
showBucket($it);
$it->next();
showBucket($it);

$tree = new RecursiveArrayIterator([[1], [2], [3]]);
unset($tree[1]);
$tree->seek(1);
var_dump($tree->key(), $tree->hasChildren(), $tree->getChildren()->current());

// PHP compacts a mixed array on copy. Packed arrays retain gaps until sorted.
foreach ([range(10, 17), array_combine(range('a', 'h'), range(10, 17))] as $values) {
    unset($values[array_key_first($values)]);
    $owner = new ArrayObject($values);
    $it = $owner->getIterator();
    $it->seek(2);
    $owner->ksort();
    showBucket($it);
    $owner = new ArrayObject($values);
    $it = $owner->getIterator();
    $it->seek(2);
    $owner->exchangeArray(range(30, 39));
    showBucket($it);
}

// Once rebound, an iterator must ignore changes to its former owner.
$owner = new ArrayObject(range(10, 17));
$it = $owner->getIterator();
$it->seek(3);
$it->__construct(range(30, 38));
$it->seek(5);
unset($owner[7], $owner[6], $owner[5], $owner[4], $owner[3]);
showBucket($it);
"#;
    SPL_STORAGE_REENTRANT_WALK, "spl/storage_reentrant_walk.php", r#"<?php
// Re-entrant additions are visible because SPL_SAFE_HASH_FOREACH_PTR reads nNumUsed dynamically.
class ReentrantStorage extends SplObjectStorage {
    public static int $calls = 0;
    public static int $limit = 0;
    public static int $additions = 0;
    public static array $seen = [];
    public static bool $throw = false;
    public static ?object $thrownAdded = null;

    public function getHash($object): string {
        global $victim;
        self::$calls++;
        if (self::$calls <= self::$limit) {
            for ($i = 0; $i < self::$additions; $i++) {
                $added = new stdClass();
                $victim[$added] = null;
                if (count(self::$seen) < 3) {
                    self::$seen[] = count($victim) . ':' . ($victim->offsetExists($added) ? '1' : '0');
                }
            }
        }
        if (self::$throw) {
            $added = new stdClass();
            $victim[$added] = null;
            self::$thrownAdded = $added;
            throw new RuntimeException('reentrant getHash');
        }
        return spl_object_hash($object);
    }
}

function run_case(int $initial, int $additions, int $limit): void {
    global $victim;
    $victim = new SplObjectStorage();
    $other = new ReentrantStorage();
    for ($i = 0; $i < $initial; $i++) {
        $object = new stdClass();
        $victim[$object] = null;
        $other[$object] = null;
    }
    ReentrantStorage::$calls = 0;
    ReentrantStorage::$additions = $additions;
    ReentrantStorage::$limit = $limit;
    ReentrantStorage::$seen = [];
    $result = $victim->removeAllExcept($other);
    echo "$initial/$additions/$limit ", $result, ' ', count($victim), ' ', ReentrantStorage::$calls,
        ' ', implode(',', ReentrantStorage::$seen), "\n";
}

run_case(1, 8, 8);
run_case(2, 8, 8);
run_case(3, 8, 8);
run_case(8, 1, 8);
run_case(16, 2, 8);
run_case(32, 3, 8);

$victim = new SplObjectStorage();
$other = new ReentrantStorage();
$original = new stdClass();
$victim[$original] = null;
$other[$original] = null;
ReentrantStorage::$calls = 0;
ReentrantStorage::$additions = 0;
ReentrantStorage::$limit = 0;
ReentrantStorage::$seen = [];
ReentrantStorage::$throw = true;
ReentrantStorage::$thrownAdded = null;
try {
    $victim->removeAllExcept($other);
} catch (RuntimeException $exception) {
    $order = [];
    foreach ($victim as $object) {
        $order[] = $object === $original ? 'original' : ($object === ReentrantStorage::$thrownAdded ? 'added' : 'other');
    }
    echo get_class($exception), ' ', count($victim), ' ',
        $victim->offsetExists(ReentrantStorage::$thrownAdded) ? '1' : '0', ' ', implode(',', $order), "\n";
}

class RemoveAllHashStorage extends SplObjectStorage {
    public array $hashes = [];

    public function getHash($object): string {
        $this->hashes[] = $object->label;
        return parent::getHash($object);
    }
}

$storage = new RemoveAllHashStorage();
$existing = (object) ['label' => 'existing'];
$remaining = (object) ['label' => 'remaining'];
$missing = (object) ['label' => 'missing'];
$storage[$existing] = null;
$storage[$remaining] = null;
$storage->hashes = [];
$targets = new SplObjectStorage();
$targets[$existing] = null;
$targets[$missing] = null;
$storage->removeAll($targets);
echo 'removeAll ', implode(',', $storage->hashes), ' ', count($storage), "\n";
$storage->hashes = [];
$storage->removeAll($storage);
echo 'removeAll self ', implode(',', $storage->hashes), ' ', count($storage), "\n";
"#;
    SPL_STORAGE_WALK_OBSERVERS, "spl/storage_walk_observers.php", r#"<?php
// Cursor and observer behavior when entries are removed from the middle.
class Watched
{
    public function __construct(public string $name, private array &$log) {}
    public function __destruct() { $this->log[] = $this->name; }
}

$destroyed = [];
$a = new Watched('a', $destroyed);
$b = new Watched('b', $destroyed);
$c = new Watched('c', $destroyed);
$s = new SplObjectStorage();
$s[$a] = 'A';
$s[$b] = 'B';
$s[$c] = 'C';
$s->rewind();
$s->next();
unset($s[$b]);
echo count($s), ' ', $s->key(), ' ', $s->current()->name, ' ', $s->getInfo(), "\n";
foreach ($s as $key => $object) echo "$key:$object->name ";
echo "\n";
$s->rewind();
try { $s->seek(2); } catch (Throwable $e) { echo get_class($e), "\n"; }
echo $s->key(), ':', $s->current()->name, "\n";
$copy = clone $s;
$copy->rewind();
echo count($copy), ' ', $copy->current()->name, ' ', $copy->getInfo(), "\n";
$roundtrip = unserialize(serialize($s));
$roundtrip->rewind();
echo count($roundtrip), ' ', $roundtrip->current()->name, ' ', $roundtrip->getInfo(), "\n";
echo ($s == $roundtrip ? 'equal' : 'different'), ' ', ($s == $copy ? 'equal' : 'different'), "\n";

$s->offsetUnset($a);
unset($a);
echo implode(',', $destroyed), ' ', count($s), "\n";
$weak = WeakReference::create($c);
$s->offsetUnset($c);
unset($object, $c, $s, $copy, $roundtrip);
echo $weak->get() === null ? 'released' : 'held', ' ', implode(',', $destroyed), "\n";

// seek() positions are logical entry numbers, even when removed entries
// leave holes in the backing storage.  Exercise forward and reverse seeks.
$seekStorage = new SplObjectStorage();
$seekObjects = [];
foreach (['zero', 'one', 'two', 'three', 'four'] as $name) {
    $seekObjects[$name] = new stdClass();
    $seekStorage[$seekObjects[$name]] = $name;
}
$seekStorage->offsetUnset($seekObjects['one']);
$seekStorage->offsetUnset($seekObjects['three']);
foreach ([0, 1, 2] as $position) {
    $seekStorage->seek($position);
    echo 'seek', $position, ' key=', $seekStorage->key(), ' value=', $seekStorage->getInfo(), "\n";
}
$seekStorage->seek(0);
echo 'seek-back key=', $seekStorage->key(), ' value=', $seekStorage->getInfo(), "\n";

class HashedStorage extends SplObjectStorage
{
    public function __construct(private string $hash) {}
    public function getHash($object): string { return $this->hash; }
}
foreach (['same', ''] as $hash) {
    $x = new stdClass();
    $y = new stdClass();
    $h = new HashedStorage($hash);
    $h[$x] = 1;
    $h[$y] = 2;
    $xValue = $h->offsetExists($x) ? $h[$x] : 'missing';
    $yValue = $h->offsetExists($y) ? $h[$y] : 'missing';
    echo strlen($hash), ' ', count($h), ' ', $xValue, ' ', $yValue, "\n";
}
"#;
    STREAMS_OWNED_GET_CONTENTS, "streams/owned_get_contents.php", r#"<?php
$data=str_repeat("x\0\xff",21846);
$stream=fopen('php://temp','w+'); fwrite($stream,$data);
foreach([0,1,8191,8192,32742,32743,-1] as $length) {
    $result=stream_get_contents($stream,$length,0);
    echo $length,':',strlen($result),':',md5($result),':',ftell($stream),"\n";
}
fclose($stream);
class OwnedCopyStream {
    public $context;
    public static $data='';
    public static $nested=[];
    private $position=0;
    private $didNested=false;
    public function stream_open($path,$mode,$options,&$opened): bool { return true; }
    public function stream_stat() { return false; }
    public function stream_read($count) {
        if(!$this->didNested) {
            $this->didNested=true;
            $nested=fopen('php://temp','w+'); fwrite($nested,'nested'); rewind($nested);
            self::$nested[]=stream_get_contents($nested); fclose($nested);
            gc_collect_cycles();
        }
        $part=substr(self::$data,$this->position,min($count,17));
        $this->position+=strlen($part);
        return $part;
    }
    public function stream_eof(): bool { return $this->position>=strlen(self::$data); }
}
stream_wrapper_register('ownedcopy',OwnedCopyStream::class);
OwnedCopyStream::$data=substr($data,0,9000);
foreach([0,1,8192,-1] as $length) {
    $stream=fopen('ownedcopy://data','r');
    $result=stream_get_contents($stream,$length);
    echo 'user:',$length,':',strlen($result),':',md5($result),"\n";
    fclose($stream);
}
echo json_encode(OwnedCopyStream::$nested),"\n";
stream_wrapper_unregister('ownedcopy');
"#;
    STRINGS_BUFFER_CAPACITY_GROWTH, "strings/buffer_capacity_growth.php", r#"<?php
foreach ([0, 1, 7, 8192, 2097153] as $size) {
    $original = str_repeat("\0", $size);
    $copy = $original;
    $copy[$size + 1] = chr(255);
    $copy[$size + 2] = 'Z';
    echo $size, ':', strlen($original), ':', strlen($copy), ':',
        bin2hex(substr($copy, -4)), ':', hash('sha256', $original), "\n";
    $temporary = ($copy . "\0") . 'tail';
    echo strlen($temporary), ':', hash('sha256', $temporary), "\n";
}
$left = str_repeat('a', 8192);
$right = $left;
for ($i = 0; $i < 32; ++$i) {
    $left .= "\0";
}
echo strlen($left), ':', strlen($right), ':', hash('sha256', $left), "\n";
"#;
    STRINGS_INCREMENT_STORAGE, "strings/increment_storage.php", r#"<?php
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach (['zZ9', 'Zz9', '9Zz', 'z', 'A9', 'A!z9', "z\09", "\xffZ9", '', '999', '5e6'] as $input) {
    $source = substr('_' . $input, 1);
    $keys = [$source => 'before'];
    $copy = $source;
    $prior = $copy++;
    var_dump(bin2hex($source), $keys[$source], $prior === $source);
    var_dump(is_string($copy) ? bin2hex($copy) : $copy);
    try {
        var_dump(str_increment($source));
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
restore_error_handler();
$original = str_repeat('Z9z', 4096);
$next = str_increment($original);
var_dump(strlen($next), substr($next, 0, 7), substr($next, -3), substr($original, -3));
"#;
    STRINGS_OWNED_ARGUMENT_BUFFERS, "strings/owned_argument_buffers.php", r#"<?php
class OwnedFormatArgument {
    public function __construct(private string $text) {}
    public function __toString(): string {
        global $format_values,$events;
        $events[]=$this->text;
        $format_values=[];
        gc_collect_cycles();
        return $this->text;
    }
}
$events=[];
$format_values=['first'=>new OwnedFormatArgument('one'),'hole'=>0,'last'=>7];
unset($format_values['hole']);
echo vsprintf('%s:%d',$format_values),':',count($format_values),"\n";
$format_values=[new OwnedFormatArgument('two'),9];
$length=vprintf('%s:%d',$format_values);
echo ':',$length,':',count($format_values),"\n";
$stream=fopen('php://memory','w+');
$format_values=[new OwnedFormatArgument('three'),11];
$length=vfprintf($stream,'%s:%d',$format_values);
rewind($stream);
echo stream_get_contents($stream),':',$length,':',count($format_values),"\n";
fclose($stream);
echo implode(',',$events),"\n";

// A formatter exception releases its snapshot after the callback unwinds.
class ThrowingOwnedFormatArgument {
    public function __toString(): string { throw new RuntimeException('format stopped'); }
}
try { vsprintf('%s',[new ThrowingOwnedFormatArgument]); }
catch(RuntimeException $exception) { echo $exception->getMessage(),"\n"; }
"#;
    STRINGS_OWNED_OPERATOR_PRODUCERS, "strings/owned_operator_producers.php", r#"<?php
// Literal operands exercise compiler folding; parameters exercise the VM.
const FOLDED_AND = "ABC\0\xff" & "xy\xff";
const FOLDED_OR = "ABC\0\xff" | "xy\xff";
const FOLDED_XOR = "ABC\0\xff" ^ "xy\xff";
function bit_results(string $left, string $right): array {
    $alias = $left;
    $or = $left;
    $or |= $right;
    $and = $left;
    $and &= $right;
    $xor = $left;
    $reference =& $xor;
    $reference ^= $right;
    return [$left & $right, $left | $right, $left ^ $right, ~$left,
        $and, $or, $xor, $left, $alias];
}
echo bin2hex(FOLDED_AND), ':', bin2hex(FOLDED_OR), ':', bin2hex(FOLDED_XOR), "\n";
$binary = '';
for ($i = 0; $i < 256; ++$i) $binary .= chr($i);
foreach ([['', ''], ['', 'tail'], ['tail', ''], ["ABC\0\xff", "xy\xff"],
    [$binary, strrev($binary)], [str_repeat($binary, 33), "\0\xffx"]] as [$left, $right]) {
    foreach (bit_results($left, $right) as $result) {
        echo strlen($result), ':', hash('sha256', $result), "\n";
    }
}
set_error_handler(function ($level, $message) { echo $level, ':', $message, "\n"; });
foreach (['', 'a', 'z', 'Z', 'zz', 'ZZ99', 'Az9', 'a9', '9', '99', '!z', "\xffz"] as $value) {
    $original = $value;
    $post = $value++;
    echo bin2hex($original), ':', bin2hex((string) $post), ':', bin2hex((string) $value), "\n";
}
restore_error_handler();
foreach ([PHP_INT_MIN, -100, -1, 0, 1, 100, PHP_INT_MAX] as $value) {
    $alias =& $value;
    echo (string) $alias, ':', "$alias", ':', '' . $alias, "\n";
    $object = (object) [$value => 'value'];
    var_dump(array_keys((array) $object));
    unset($alias);
}
$keys = [PHP_INT_MAX => 1, 0 => 2, PHP_INT_MIN => 3, -100 => 4];
ksort($keys, SORT_STRING);
var_dump(array_keys($keys));
"#;
    STRINGS_OWNED_PRODUCERS, "strings/owned_producers.php", r#"<?php
$pattern = "a\0" . chr(255);
foreach ([0, 1, 2, 3, 7, 8193] as $count) {
    $value = str_repeat($pattern, $count);
    $left = $value;
    $right = "\0tail";
    $joined = $left . $right;
    echo $count, ':', strlen($value), ':', hash('sha256', $value), ':',
        hash('sha256', $joined), "\n";
    if ($count) {
        $value[0] = 'Z';
        echo bin2hex(substr($value, 0, 3)), ':', bin2hex(substr($left, 0, 3)), "\n";
    }
}
class ProducerString {
    public function __construct(private string $value) {}
    public function __toString(): string { echo 'convert:', $this->value, "\n"; return $this->value; }
}
$left = new ProducerString('left');
$right = new ProducerString('right');
var_dump($left . $right);
var_dump(str_repeat('', PHP_INT_MAX), str_repeat('x', 0), str_repeat('x', 1));
foreach (['', 'AlREADY lowER', "\xffAb\0Cd", 'one-two THREE'] as $value) {
    echo bin2hex($value), ':', bin2hex(strtolower($value)), ':',
        bin2hex(strtoupper($value)), ':', bin2hex(ucfirst($value)), ':',
        bin2hex(lcfirst($value)), ':', bin2hex(ucwords($value)), ':',
        bin2hex(ucwords($value, '-')), "\n";
}
"#;
    STRINGS_PLAIN_CONCAT, "strings/plain_concat.php", r#"<?php
function concatenate($a, $b) { return $a . $b; }
function decimalString($i) { return (string) $i; }

foreach ([PHP_INT_MIN, -1, 0, 7, 9, 10, 123456789, PHP_INT_MAX] as $number) {
    var_dump(decimalString($number), concatenate($number, $number));
    foreach (["", "0", "x\0y", "\xff", "π"] as $text) {
        echo bin2hex($text . $number), " ", bin2hex($number . $text), "\n";
    }
}
$zero = decimalString(0);
$nine = concatenate('', 9);
debug_zval_dump($zero, $nine);
$input = str_repeat('x', 10);
$empty = '';
$left = $empty . $input;
$right = $input . $empty;
debug_zval_dump($input, $left, $right);
$left[1] = 'Y';
$right .= $right;
var_dump($left, $right, $input);

function makePart($value) { return $value; }
$alias =& $input;
$alias = makePart($input) . makePart(123) . makePart("\0\xff");
var_dump(bin2hex($input));
class PrintablePart {
    public function __construct(private string $s) {}
    public function __toString() {
        echo "convert $this->s\n";
        if ($this->s === 'throw') throw new Exception('failed');
        return $this->s;
    }
}
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
var_dump($undefined . 1, concatenate([], 2), concatenate(3, null), concatenate(4, true));
var_dump(concatenate(new PrintablePart('first'), new PrintablePart('second')));
try {
    var_dump(concatenate(new PrintablePart('throw'), new PrintablePart('skipped')));
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();

function interpolateParts($prefix, $number, $suffix) {
    $text = "[$prefix:$number:$suffix]";
    $plain = "$number";
    return [bin2hex($text), $plain, sprintf('%s:%d:%s', $prefix, $number, $suffix)];
}
foreach ([0, 9, -12, PHP_INT_MIN, PHP_INT_MAX] as $number) {
    [$text, $plain, $formatted] = interpolateParts("X\0", $number, '⚑');
    var_dump($text, $plain, bin2hex($formatted));
}
$parts = [3, "value\xFF", new PrintablePart('print')];
echo bin2hex("{$parts[0]}-{$parts[1]}-{$parts[2]}"), "\n";
try {
    $parts[1] = new PrintablePart('throw');
    echo "{$parts[0]}-{$parts[1]}-{$parts[2]}\n";
} catch (Throwable $error) {
    echo $error->getMessage(), "\n";
}
"#;
    STRINGS_REPLACEMENT_ORDER, "strings/replacement_order.php", r#"<?php
class ReplacementRule {
    public function __construct(private string $text) {}
    public function __toString(): string {
        global $target;
        echo "convert $this->text\n";
        if ($this->text === 'throw') {
            throw new Exception('stop');
        }
        if ($this->text === 'pause') {
            Fiber::suspend();
            return 'a';
        }
        $target = 'new';
        return $this->text;
    }
}

foreach (['str_replace', 'str_ireplace'] as $fn) {
    $late = new ReplacementRule('throw');
    var_dump($fn([$late], ['x'], '', $n), $n);
    var_dump($fn(['a', $late], ['', $late], 'a', $n), $n);
    var_dump($fn(['', 'a'], [new ReplacementRule('-'), 'x'], 'aA', $n), $n);

    $target = 'old';
    $search = [2 => new ReplacementRule('a'), 'next' => 'b'];
    $replace = ['first' => 'b', 9 => &$target];
    var_dump($fn($search, $replace, ['x' => 'ab', 4 => 'AB'], $n), $n);
    try {
        $fn(['a', 'b', $late], ['x', 'y'], ['ab', 'ba'], $n);
    } catch (Exception $e) {
        var_dump($e->getMessage(), $n);
    }

    $term = 'x';
    $search = [new ReplacementRule('pause'), &$term];
    $fiber = new Fiber(function () use ($fn, $search, $replace) {
        var_dump($fn($search, $replace, 'abB', $n), $n);
    });
    $fiber->start();
    $term = 'b';
    $target = 'y';
    $fiber->resume();

    $s = str_repeat('untouched', 2);
    $terms = array_fill(0, 8, "x\0");
    $r = $fn($terms, array_fill(0, 8, 'ok'), $s, $n);
    debug_zval_dump($s, $r, $n);
    var_dump($fn($terms, [new ReplacementRule('miss')], $s, $n), $n);
}
var_dump(str_replace(subject: "x\0", search: ["x\0", 'a', 'b', 'c', 'd', 'e', 'f', 'g'],
    replace: ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'], count: $n), $n);
foreach (['', 'x'] as $value) {
    debug_zval_dump(str_replace('ab', $value, 'ab'), str_ireplace('AB', $value, 'ab'));
}
"#;
    STRINGS_SHARED_STORAGE_TRANSFER, "strings/shared_storage_transfer.php", r#"<?php
function storage_bytes() { return "a\0" . chr(255) . 'z'; }
$value = storage_bytes();
$alias = $value;
$value[8] = 'Q';
echo bin2hex($value), ':', bin2hex($alias), "\n";
$large = str_repeat('x', 8192);
$shared = $large;
$large .= "\0tail";
echo strlen($large), ':', hash('sha256', $large), "\n";
foreach ([0, 1, 31, 8191] as $offset) {
    $copy = $shared;
    $copy[$offset] = 'Z';
    echo hash('sha256', $copy), "\n";
}
echo hash('sha256', $shared), "\n";
$temporary = (str_repeat('c', 4096) . "\0") . str_repeat('d', 4096);
echo strlen($temporary), ':', hash('sha256', $temporary), "\n";
define('STORAGE_LEFT', $alias);
define('STORAGE_RIGHT', STORAGE_LEFT);
function storage_constants() { return STORAGE_LEFT . STORAGE_RIGHT; }
echo bin2hex(storage_constants()), "\n";
$queue = [];
for ($i = 0; $i < 16; ++$i) { $queue[] = substr('P' . storage_bytes() . $i, 1); }
echo implode('|', array_map('bin2hex', $queue)), "\n";
"#;
    STRINGS_SLICE_DISPATCH, "strings/slice_dispatch.php", r#"<?php
// Compare positional, dynamic and named calls on binary strings and extreme limits.
$split = 'explode';
$slice = 'substr';
foreach (["", "a", "a::b::::", "::x::", "xx\0yy\0", "aaaaa", "\xffA::B\0"] as $s) {
    foreach (["::", "\0", "aa", "x"] as $sep) {
        foreach ([PHP_INT_MIN, -8, -2, -1, 0, 1, 2, 3, PHP_INT_MAX] as $n) {
            $a = explode($sep, $s, $n);
            $b = $split($sep, $s, $n);
            $c = explode(limit: $n, string: $s, separator: $sep);
            if ($a !== $b || $a !== $c) echo "split mismatch\n";
            echo serialize($a), "\n";
        }
    }
    foreach ([PHP_INT_MIN, -2, 0, 1, 2, PHP_INT_MAX] as $start) {
        foreach ([PHP_INT_MIN, -1, null, 0, 1, PHP_INT_MAX] as $length) {
            $a = substr($s, $start, $length);
            $b = $slice($s, $start, $length);
            $c = substr(length: $length, offset: $start, string: $s);
            if ($a !== $b || $a !== $c) echo "slice mismatch\n";
            echo bin2hex($a), "\n";
        }
    }
    $original = $s;
    $lower = strtolower($s);
    $upper = strtoupper(string: $s);
    $pieces = explode("::", $s);
    $pieces[0] .= "!";
    var_dump(bin2hex($lower), bin2hex($upper), $s === $original);
}
try {
    explode("", "test", -1);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
"#;
    STRINGS_TRANSLATION_ORDER, "strings/translation_order.php", r#"<?php
class TranslationRule {
    private int $calls = 0;
    public function __construct(private string $text) {}
    public function __toString(): string {
        global $later;
        $later = 'changed';
        echo $this->text, ++$this->calls, "\n";
        if ($this->text === 'throw') {
            throw new Exception('stop');
        }
        return $this->text;
    }
}

$later = 'old';
$map = ['a' => new TranslationRule('short'), 'aa' => new TranslationRule('long'),
        'b' => &$later, 'z' => new TranslationRule('throw')];
var_dump(strtr('aabaaba', $map));
try {
    strtr('za', $map);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
$s = str_repeat('none', 2);
$r = strtr($s, $map);
debug_zval_dump($s, $r);
var_dump(strtr("1230123-3\0", [1 => 'one', 12 => 'two', '012' => 'three', -3 => 'four', "\0" => 'end']));
var_dump(strtr('abc', ['a' => '', 'b' => '', 'c' => '']));
set_error_handler(function ($severity, $message) { echo $message, "\n"; });
var_dump(strtr('abc', ['' => new TranslationRule('throw'), 'ab' => 'x', 'abc' => 'ok']));
restore_error_handler();
"#;
    WEAKMAP_REGISTERED_MAP_LIFETIMES, "weakmap/registered_map_lifetimes.php", r#"<?php
function exerciseMaps() {
    $a = new WeakMap;
    $b = new WeakMap;
    $c = new WeakMap;
    $key = new stdClass;
    $key->self = $key;
    $a[$key] = [$key];
    $b[$key] = $key;
    $c[$key] = 'value';
    $copy = clone $a;
    $weak = WeakReference::create($key);
    unset($b);
    gc_collect_cycles();
    var_dump(count($a), count($c), count($copy), $weak->get() === $key);
    unset($key);
    gc_collect_cycles();
    var_dump(count($a), count($c), count($copy), $weak->get() === null);
    unset($a, $c, $copy);
    $o = new stdClass;
    $o->self = $o;
    unset($o);
    var_dump(gc_collect_cycles());
}
exerciseMaps();
exerciseMaps();
"#;
    XMLREADER_FIBER_STREAM_CALLBACKS, "xmlreader/fiber_stream_callbacks.php", r#"<?php
// requires: xmlreader

// Two XML readers can suspend in their stream wrappers and resume in start order.
class FiberXmlInput {
    public $context;
    private string $name;
    private bool $sent = false;
    public function stream_open($path, $mode, $options, &$opened_path): bool {
        $this->name = substr($path, strlen('fiberxml://'));
        return true;
    }
    public function stream_read($count): string {
        if ($this->sent) {
            return '';
        }
        $value = Fiber::suspend('read:' . $this->name);
        $this->sent = true;
        return "<root value='$value'/>";
    }
    public function stream_eof(): bool {
        return $this->sent;
    }
    public function stream_stat(): array {
        return [];
    }
}
stream_wrapper_register('fiberxml', FiberXmlInput::class);
function read_fiber_xml(string $name): string {
    $stream = fopen('fiberxml://' . $name, 'rb');
    $reader = XMLReader::fromStream($stream);
    $reader->read();
    $value = $reader->getAttribute('value');
    $reader->close();
    fclose($stream);
    return $value;
}
$a = new Fiber(fn () => read_fiber_xml('a'));
$b = new Fiber(fn () => read_fiber_xml('b'));
echo $a->start(), "\n";
echo $b->start(), "\n";
$a->resume('answer-a');
echo $a->getReturn(), "\n";
$b->resume('answer-b');
echo $b->getReturn(), "\n";
"#;
    ARRAYS_FOREACH_REF_CURSOR_MID_LOOP, "arrays/foreach_ref_cursor_mid_loop.php", r#"<?php
// A by-reference foreach cursor follows the *array variable*: a plain copy or
// an element unset mid-loop keeps its position in the same table, while
// array_splice swaps the table out and the cursor re-seeds from the new
// table's internal pointer (hash_iterator_pos_ex, php_splice).
$a = [1 => 1, 3 => 3];
foreach ($a as $k => &$v) {
    echo "a:$k\n";
    $a[0] = 0;
    unset($a[0]);
}
unset($v);

$b = [1, 2, 3];
foreach ($b as $k => &$v) {
    echo "b:$k=$v\n";
    $copy = $b;
}
unset($v);

$c = [1];
$i = 0;
foreach ($c as &$v) {
    echo "c:$v\n";
    $c = array_splice($c, 0);
    if (++$i == 2) {
        break;
    }
}
unset($v);

$d = [1, 2, 3, 4];
$i = 0;
foreach ($d as &$v) {
    echo "d:$v\n";
    if ($i++ == 0) {
        $d = array_splice($d, 1);
    }
}
unset($v);

$e = [1, 2, 3, 4, 5, 0];
foreach ($e as &$v) {
    echo "e:$v\n";
    if ($v == 3) {
        rsort($e);
    }
}
"#;
    DATETIME_BASIC, "datetime/basic.php", r#"<?php
$ts = 1700000000; // 2023-11-14 22:13:20 UTC
echo date("Y-m-d H:i:s", $ts), "\n";
echo date("l jS F Y", $ts), "\n";
echo date("D M n j y g:i:a", $ts), "\n";
echo date("N w z L U", $ts), "\n";
echo date("c", $ts), "\n";
echo strtotime("2023-11-14 22:13:20"), "|", strtotime("2023-11-14"), "\n";
echo mktime(22, 13, 20, 11, 14, 2023), "\n";
echo date("t", $ts), "|", date("t", strtotime("2024-02-10")), "\n";
"#;
    JSON_ENCODE, "json/encode.php", r#"<?php
// scalars and floats (serialize_precision = -1)
foreach ([null, true, false, 0, -1, PHP_INT_MAX, PHP_INT_MIN, 1.0, 0.1, -0.0, 1e25, 1.5e-10, 123456789012345.678, 0.30000000000000004] as $v) {
    echo json_encode($v), " ", json_encode($v, JSON_PRESERVE_ZERO_FRACTION), "\n";
}
ini_set('serialize_precision', 5);
echo json_encode(3.14159265), "\n";
ini_set('serialize_precision', -1);

// strings and escaping flags
$s = "a/b\"c\\d\x08\x0c\n\r\t\x01\x1f<tag>&'amp' é €😀 \u{2028}\u{2029}";
echo json_encode($s), "\n";
echo json_encode($s, JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE), "\n";
echo json_encode($s, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_LINE_TERMINATORS), "\n";
echo json_encode($s, JSON_HEX_TAG | JSON_HEX_AMP | JSON_HEX_APOS | JSON_HEX_QUOT), "\n";
echo json_encode(""), json_encode("0"), "\n";

// numeric check
echo json_encode(["1", "1.5", "-3", " 12", "12 ", "1e3", "0x1A", "abc", "1e999", "99999999999999999999", ""], JSON_NUMERIC_CHECK), "\n";
echo json_encode(["12" => "34"], JSON_NUMERIC_CHECK | JSON_FORCE_OBJECT), "\n";

// arrays: list vs map, force object
echo json_encode([]), json_encode([], JSON_FORCE_OBJECT), json_encode([1, 2, 3]), json_encode([1 => 1, 2 => 2]), "\n";
$a = [1, 2, 3];
unset($a[1]);
echo json_encode($a), json_encode(array_values($a)), "\n";
echo json_encode(["a" => 1, "b" => [1, 2], "c" => [], "d" => new stdClass, 5 => null]), "\n";

// pretty print
echo json_encode(["a" => 1, "b" => [1, [2, []], new stdClass], "c" => ["x" => ["y" => "z"]]], JSON_PRETTY_PRINT), "\n";
echo json_encode([[]], JSON_PRETTY_PRINT), "\n";
echo json_encode([], JSON_PRETTY_PRINT | JSON_FORCE_OBJECT), "\n";

// objects: only public, initialized properties
class P {
    public $a = 1;
    protected $b = 2;
    private $c = 3;
    public int $typed;
    public ?int $nullable = null;
    public $arr = ['k' => 'v'];
    function enc() { return json_encode($this); }
}
$p = new P;
echo json_encode($p), "\n";
echo $p->enc(), "\n";
$p->dyn = "dynamic";
$p->{"0"} = "zero";
$p->{""} = "empty";
echo json_encode($p), "\n";
unset($p->a);
echo json_encode($p), "\n";
echo json_encode((object)['x' => 1, 'y' => (object)[]]), "\n";
echo json_encode((object)[1, 2]), "\n";

// JsonSerializable
class J implements JsonSerializable {
    function __construct(private $v) {}
    function jsonSerialize(): mixed { return $this->v; }
}
echo json_encode([new J(1), new J("s"), new J([1, 2]), new J(new J(['n' => true])), new J(null)]), "\n";
class Self_ implements JsonSerializable {
    public $pub = 'p';
    private $priv = 'q';
    function jsonSerialize(): mixed { return $this; }
}
echo json_encode(new Self_), "\n";

// enums
enum Suit: string { case Hearts = 'H'; case Spades = 'S'; }
enum Num: int { case One = 1; }
enum Pure { case A; }
echo json_encode([Suit::Hearts, Num::One, 'k' => Suit::Spades]), "\n";
var_dump(json_encode(Pure::A), json_last_error(), json_last_error_msg());
var_dump(json_encode([1, Pure::A], JSON_PARTIAL_OUTPUT_ON_ERROR));

// references
$x = 1;
$arr = [&$x, &$x];
echo json_encode($arr), "\n";

// closures and other objects
echo json_encode(function () {}), "\n";

// property hooks: virtual props without get are skipped, get hooks are called
class Hooked {
    public int $backed = 1 { set => $value * 2; }
    public $virt { get => "virtual:" . $this->backed; }
    private $hidden { get => "no"; }
    public readonly int $ro;
    function __construct() { $this->ro = 7; }
}
$h = new Hooked;
$h->backed = 5;
echo json_encode($h), "\n";

// inheritance: parent private props are not exposed, order is declaration order
class Base { public $b1 = 'b1'; private $bp = 'bp'; protected $bq = 'bq'; }
class Child extends Base { public $c1 = 'c1'; public $b1 = 'override'; }
echo json_encode(new Child), "\n";
echo json_encode([new Child], JSON_PRETTY_PRINT), "\n";
"#;
    OOP_EXCEPTIONS, "oop/exceptions.php", r#"<?php
try {
    throw new Exception("boom");
    echo "not reached\n";
} catch (Exception $e) {
    echo "caught: ", $e->getMessage(), "\n";
}
try {
    throw new RuntimeException("rt");
} catch (RuntimeException $e) {
    echo "rt caught: ", $e->getMessage(), "\n";
}
try {
    try {
        throw new Exception("inner");
    } finally {
        echo "finally1\n";
    }
} catch (Exception $e) {
    echo "outer caught: ", $e->getMessage(), "\n";
}
function f() { throw new Exception("from fn"); }
try { f(); } catch (Exception $e) { echo "fn caught: ", $e->getMessage(), "\n"; }
echo "done\n";
"#;
    PCRE_BASIC, "pcre/basic.php", r#"<?php
echo preg_replace("/world/", "php", "hello world"), "\n";
echo preg_replace("/[aeiou]/i", "*", "Hello"), "\n";
echo preg_replace("/\\s+/", "-", "a  b   c"), "\n";
print_r(preg_split("/,\\s*/", "a, b ,c"));
echo preg_match("/^\\d+$/", "123") ? "num" : "no", "|", preg_match("/^\\d+$/", "12a") ? "num" : "no", "\n";
"#;
    SERIALIZE_ROUNDTRIP, "serialize/roundtrip.php", r#"<?php
echo serialize(1), "|", serialize(1.5), "|", serialize("hi"), "|", serialize(true), "|", serialize(null), "\n";
echo serialize([1, "two", 3.5]), "\n";
echo serialize(["a" => 1, "b" => [2, 3]]), "\n";
var_dump(unserialize('i:42;'), unserialize('s:2:"hi";'), unserialize('a:2:{i:0;i:1;s:1:"a";i:2;}'));
echo unserialize(serialize(["x" => [1, 2]]))["x"][1], "\n";
"#;
    STRINGS_SEARCH_REPLACE, "strings/search_replace.php", r#"<?php
echo strpos("hello world", "o"), "|", (strpos("hello", "z") === false ? "f" : "t"), "\n";
echo str_replace("world", "php", "hello world"), "|", str_replace(["a","b"], "x", "abc"), "\n";
echo substr_count("aaa", "a"), "|", str_contains("abc", "b") ? "y" : "n", str_starts_with("abc", "ab") ? "y" : "n", str_ends_with("abc", "c") ? "y" : "n", "\n";
print_r(array_merge([1, 2], [3], ["k" => 4]));
echo json_encode([1, "two", 3.5, true, null]), "|", json_encode(["a" => 1, "b" => [2]]), "|", json_encode("q\"\\\n"), "\n";
echo json_encode(1.0), "|", json_encode(0.5), "\n";
"#;
}
