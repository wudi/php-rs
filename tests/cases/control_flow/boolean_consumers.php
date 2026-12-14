<?php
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
