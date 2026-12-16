<?php
class Token {
    function __destruct() { echo "drop\n"; }
}
function batch() { return [new Token]; }
function checkBranches() {
    for ($i = 0; $i < 5; $i++) {
        if (batch()) echo "branch\n";
        batch() && print "and\n";
        batch() || print "or\n";
    }
    $n = 0;
    do {
        echo "loop\n";
    } while (++$n < 4 && batch());
    echo "end\n";
}
checkBranches();
