<?php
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
