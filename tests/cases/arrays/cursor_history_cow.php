<?php
// A separated table inherits earlier adjustments, then diverges on mutation.
foreach ([[10, 20, 30, 40, 50, 60], [3 => 10, 'a' => 20, 8 => 30, 40, 'b' => 50, 60]] as $rows) {
    array_shift($rows);
    array_unshift($rows, 11, 12);
    array_splice($rows, 2, 1, [21, 22]);
    $snapshot = $rows;
    $step = 0;
    foreach ($rows as $k => &$v) {
        echo "$k=$v ";
        if ($step === 0) {
            $held = $rows;
            array_shift($rows);
        } elseif ($step === 1) {
            array_unshift($rows, 13);
            $v += 100;
        } elseif ($step === 2) {
            array_splice($rows, 0, 1, [14, 15]);
        } elseif ($step === 3) {
            $detached = $rows;
            $rows[] = 70;
            array_shift($detached);
        }
        if (++$step > 12) break;
    }
    unset($v);
    echo "\n", json_encode([$rows, $snapshot, $held, $detached]), "\n";
}

// A copy with a shift and no splice still carries a nonzero cursor offset.
$rows = [1, 2, 3, 4];
array_shift($rows);
foreach ($rows as &$v) {
    echo $v, "\n";
    if ($v === 2 && !isset($saved)) {
        $saved = $rows;
        array_unshift($rows, 0);
    }
}
unset($v);
var_dump($rows, $saved);
