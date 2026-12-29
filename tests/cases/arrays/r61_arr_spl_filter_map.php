<?php
function showResult($a) {
    $first = key($a);
    $a[] = 'tail';
    var_dump($first, $a);
}

foreach ([0, 1, 2, 3, 16] as $n) {
    $list = $n ? range(0, $n - 1) : [];
    $named = [];
    foreach ($list as $i) $named['k' . $i] = $i;
    foreach ([$list, $named] as $input) {
        next($input);
        showResult(array_filter($input));
        showResult(array_filter($input, static fn($v) => true));
        showResult(array_filter($input, static fn($v) => false));
        showResult(array_filter($input, static fn($v) => $v % 2));
        showResult(array_filter($input, static fn($k) => is_int($k) ? $k % 2 : $k !== 'k1',
            ARRAY_FILTER_USE_KEY));
        showResult(array_filter($input, static fn($v, $k) => $k === $v || $v === 1,
            ARRAY_FILTER_USE_BOTH));
        showResult(array_map(static fn($v) => $v + 1, $input));
        showResult(array_map(null, $input));
        var_dump(key($input));
    }
    showResult(array_filter(array_fill(0, $n, '0')));
    showResult(array_filter(array_fill(0, $n, true)));
    showResult(array_filter(array_fill(0, $n, 1), static fn($v) => true));
    showResult(array_filter(array_fill(0, $n, 1), static fn($v) => false));
}

$keys = ['07' => 1, '7' => 2, '-5' => 0, '+5' => null, 123 => '0', 'x' => 'yes'];
showResult(array_filter($keys));
showResult(array_filter($keys, 'is_string', ARRAY_FILTER_USE_KEY));
showResult(array_filter($keys, static fn($v, $k) => $v && is_int($k), ARRAY_FILTER_USE_BOTH));
showResult(array_map('strval', $keys));
showResult(array_map(null, $keys, [10, 20]));
showResult(array_map(static fn($a, $b) => [$b, $a], $keys, [10, 20]));
$sparse = range(0, 15);
for ($i = 0; $i < 14; ++$i) unset($sparse[$i]);
debug_zval_dump(array_map(static fn($v) => $v, $sparse), array_filter($sparse));

foreach ([null, static fn($v) => true] as $predicate) {
    $lone = 1;
    $shared = 2;
    $input = ['lone' => &$lone, 'shared' => &$shared];
    unset($lone);
    $out = array_filter($input, $predicate);
    $out['lone'] = 10;
    $out['shared'] = 20;
    var_dump($input, $shared, $out);
    unset($input, $out, $shared);
}

foreach (['array_filter', 'array_map'] as $op) {
    $later = 2;
    $src = ['first' => 1, 'later' => &$later, 'last' => 3];
    $cb = static function ($v) use (&$src, &$later) {
        if ($v === 1) {
            $later = 4;
            unset($src['last']);
            $src['new'] = 5;
        }
        echo $v, "\n";
        return $v;
    };
    $out = $op === 'array_map' ? array_map($cb, $src) : array_filter($src, $cb);
    var_dump($out, $src);
    $fail = static function ($v) {
        echo $v, "\n";
        if ($v === 2) throw new RuntimeException('stop');
        return $v;
    };
    try {
        $a = ['a' => 1, 'b' => 2, 'c' => 3];
        if ($op === 'array_map') array_map($fail, $a);
        else array_filter($a, $fail);
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
}

class ChildRows extends ArrayIterator {
    public $flag = null;
    public function rowKey() { return $this->key(); }
}
class RowStore extends ArrayObject {}
$src = ['a' => 1, 'b' => 2, 'c' => 3];
$shared = $src;
foreach ([new ArrayIterator($src), new ChildRows($src), new ArrayObject($src),
          new RowStore($src, 0, ChildRows::class)] as $store) {
    $it = $store instanceof ArrayObject ? $store->getIterator() : $store;
    var_dump(get_class($it), is_a($it, ArrayIterator::class), is_subclass_of($it, ArrayIterator::class),
             method_exists($it, 'ROWKEY'), property_exists($it, 'flag'));
    foreach ($it as $k => $v) {
        if ($k === 'a') {
            unset($store['b']);
            $store['d'] = 4;
        }
        var_dump($k, $v, $it->key(), $it->current(), $it->valid());
    }
    $it->rewind();
    $it->next();
    var_dump($it->key(), $it->current(), $store->getArrayCopy(), $shared);
}

// ArrayObject can replace the live operand without separating the input.
foreach ([[1, 2], ['a' => 1, 'b' => 2]] as $values) {
    foreach ([0, ARRAY_FILTER_USE_KEY, ARRAY_FILTER_USE_BOTH] as $mode) {
        $owner = new ArrayObject($values);
        $source = $owner->__serialize()[1];
        $key = array_key_first($source);
        $kept = array_filter($source, static function (...$args) use ($owner, $key) {
            var_dump($args);
            if ($owner[$key] === 1) $owner[] = 3;
            $owner[$key] = 8;
            return true;
        }, $mode);
        var_dump($source, $kept);
    }
}
