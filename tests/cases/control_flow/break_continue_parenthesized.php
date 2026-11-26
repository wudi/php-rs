<?php

$out = [];
for ($i = 0; $i < 3; $i++) {
    for ($j = 0; $j < 3; $j++) {
        if ($i === 1 && $j === 1) {
            break(2);
        }
        $out[] = "$i-$j";
    }
}
echo implode(',', $out), "\n";

$out2 = [];
for ($i = 0; $i < 3; $i++) {
    for ($j = 0; $j < 3; $j++) {
        if ($j === 1) {
            continue(2);
        }
        $out2[] = "$i-$j";
    }
}
echo implode(',', $out2), "\n";

$out3 = [];
for ($i = 0; $i < 2; $i++) {
    for ($j = 0; $j < 2; $j++) {
        for ($k = 0; $k < 2; $k++) {
            if ($k === 1) {
                break((2));
            }
            $out3[] = "$i-$j-$k";
        }
    }
}
echo implode(',', $out3), "\n";
