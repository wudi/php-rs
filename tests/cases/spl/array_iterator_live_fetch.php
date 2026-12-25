<?php
function walk_live($it, $action) {
    $seen = [];
    foreach ($it as $k => $v) {
        $seen[] = [$k, $v, $it->key(), $it->current()];
        if (count($seen) === 2) {
            switch ($action) {
                case 'delete': unset($it[$k]); break;
                case 'seek': $it->seek(3); break;
                case 'next': $it->next(); break;
                case 'append': $it[] = 90; break;
                case 'break': break 2;
            }
        }
    }
    return [$seen, $it->valid(), $it->key(), $it->current()];
}

function sum_live($it) {
    $sum = 0;
    foreach ($it as $v) $sum += $v;
    return $sum;
}

$ref = 4;
foreach ([[1, 2, 3, &$ref, 5, 6], ['a'=>1, 'b'=>2, 'c'=>3, 'd'=>&$ref, 'e'=>5, 'f'=>6]] as $a) {
    unset($a[array_keys($a)[2]]);
    foreach (['none', 'delete', 'seek', 'next', 'append', 'break'] as $action) {
        $it = new ArrayIterator($a);
        echo json_encode(walk_live($it, $action)), "\n";
    }
    $direct = new ArrayIterator($a);
    $view = (new ArrayObject($a))->getIterator();
    $sum = 0;
    for ($i = 0; $i < 120; ++$i) {
        $sum += sum_live($direct);
        $ref = $i;
        $sum += sum_live($view);
    }
    var_dump($sum, $direct->valid(), $view->valid());
}

// A release while assigning a loop variable must see the chosen cursor.
class CursorObserver {
    function __construct(private $it) {}
    function __destruct() {
        var_dump($this->it->key(), $this->it->current());
        $this->it->next();
    }
}
$it = new ArrayIterator([11, 22, 33]);
$value = new CursorObserver($it);
foreach ($it as $value) var_dump($value);

// Rebinding or compacting the store must preserve independent view positions.
function walk_view($owner, $action) {
    $it = $owner->getIterator();
    $other = $owner->getIterator();
    $other->seek(5);
    $seen = [];
    foreach ($it as $key => $value) {
        $seen[] = [$key, $value, $other->key(), $other->current()];
        if (count($seen) === 2) {
            switch ($action) {
                case 'compact':
                    unset($owner['a'], $owner['d']);
                    $owner['i'] = 9;
                    break;
                case 'exchange': $owner->exchangeArray(range(20, 26)); break;
                case 'rebind': $it->__construct(range(30, 34)); break;
                case 'collect': gc_collect_cycles(); break;
            }
        }
    }
    return $seen;
}
foreach (['compact', 'exchange', 'rebind', 'collect'] as $action) {
    $owner = new ArrayObject(array_combine(range('a', 'h'), range(1, 8)));
    echo json_encode(walk_view($owner, $action)), "\n";
}
