<?php
// Each packed or string-keyed input is traversed intact and with one
// deletion at each possible position. Keep a COW copy for every mutation.
function inspectCursor(ArrayIterator $it): array {
    return [$it->valid(), $it->key(), $it->current(), $it->getArrayCopy()];
}

foreach ([range(10, 14), array_combine(range('a', 'e'), range(10, 14))] as $original) {
    foreach ([null, ...array_keys($original)] as $hole) {
        $input = $original;
        if ($hole !== null) unset($input[$hole]);
        $keys = array_keys($input);
        foreach (['read', 'reference', 'delete-current', 'delete-previous', 'seek-previous'] as $mode) {
            $it = new ArrayIterator($input);
            $visited = [];
            if ($mode === 'reference') {
                foreach ($it as $k => &$v) {
                    $v += 20;
                    $visited[] = [$k, $v, $it->key(), $it->current()];
                }
                unset($v);
            } elseif ($mode === 'seek-previous') {
                $it->seek(1);
                unset($it[$keys[0]]);
                $visited[] = inspectCursor($it);
                $it->next();
            } else {
                foreach ($it as $k => $v) {
                    if ($k === $keys[1]) {
                        if ($mode === 'delete-current') unset($it[$k]);
                        if ($mode === 'delete-previous') unset($it[$keys[0]]);
                    }
                    $visited[] = [$k, $v, $it->key(), $it->current()];
                }
            }
            echo json_encode([$hole, $mode, $input, $visited, inspectCursor($it)]), "\n";
        }
    }
}
