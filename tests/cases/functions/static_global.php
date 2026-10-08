<?php
function counter() {
    static $n = 0;
    return ++$n;
}
echo counter(), counter(), counter(), "\n";
$g = 1;
function useGlobal() {
    global $g;
    $g = $g + 10;
    return $g;
}
echo useGlobal(), " ", $g, "\n";
