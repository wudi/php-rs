<?php
function cfg_sum($limit, $seed) {
    $sum = $seed;
    for ($i = 0; $i < $limit; ++$i) {
        $sum += $i;
        if (($i & 3) === 3) {
            $sum -= 2;
        }
        if ($i === 13) {
            return $sum;
        }
    }
    return $sum;
}

function cfg_widen(int $limit, int $seed): float {
    $sum = 0.5;
    for ($i = 0; $i < $limit; ++$i) {
        $sum += $i * 0.5;
        if ($sum > 10.0) {
            return $sum;
        }
    }
    return $seed;
}

function cfg_score(int $value, int $mode): int {
    if ($mode < 0) {
        return $value ^ 123;
    }
    if ($mode < 20) {
        return $value + 19;
    }
    return $value - 37;
}

$sum = 'cfg_sum';
$widen = 'cfg_widen';
$score = 'cfg_score';
var_dump($sum(5, 9), $sum(100, 0), $sum(5, PHP_INT_MAX - 1));
var_dump($widen(0, PHP_INT_MIN), $widen(12, 3));
for ($i = 0; $i < 320; ++$i) {
    $score($i, ($i & 63) - 15);
}
var_dump($score(100, -1), $score(100, 1), $score(100, 20));
