<?php
foreach (['sort', 'rsort', 'asort', 'arsort', 'natsort', 'natcasesort', 'ksort', 'krsort', 'usort', 'uasort', 'uksort'] as $function) {
    for ($kind = 0; $kind < 3; $kind++) {
        $array = $kind === 0 ? [] : [1];
        if ($kind === 1) unset($array[0]);
        next($array);
        if (in_array($function, ['usort', 'uasort', 'uksort'], true)) {
            $function($array, static fn($left, $right) => $left <=> $right);
        } else {
            $function($array);
        }
        echo $function, ':', $kind, ':';
        var_dump(key($array));
    }
}
