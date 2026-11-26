<?php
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
