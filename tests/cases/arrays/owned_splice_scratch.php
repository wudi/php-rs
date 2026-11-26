<?php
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
