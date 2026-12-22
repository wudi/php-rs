<?php
foreach (["\n", "\r\n", "\r"] as $newline) {
    $source = implode($newline, [
        '/* first',
        '   second */',
        'return function () {',
        '    return __LINE__;',
        '};',
    ]);
    $closure = eval($source);
    $info = new ReflectionFunction($closure);
    echo $info->getStartLine(), ' ', $closure(), ' ', $info->getEndLine(), "\n";
}
