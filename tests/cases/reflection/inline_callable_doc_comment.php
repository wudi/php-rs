<?php
/** overwritten */
$closure = function /** closure return */ () { return []; };
$arrow = fn /** arrow return */ () => [];
/** before the keyword */
$previous = fn () => [];
$following = fn () => [];

foreach ([$closure, $arrow, $previous, $following] as $fn) {
    var_dump((new ReflectionFunction($fn))->getDocComment());
}
