<?php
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
