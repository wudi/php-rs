<?php
// the mixed keyed/unkeyed error reports the line of the previous element
$array = [];

list(
    '' => $foo,
    $bar
) = $array;
