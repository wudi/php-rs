<?php
try {
    throw new Exception("boom");
    echo "not reached\n";
} catch (Exception $e) {
    echo "caught: ", $e->getMessage(), "\n";
}
try {
    throw new RuntimeException("rt");
} catch (RuntimeException $e) {
    echo "rt caught: ", $e->getMessage(), "\n";
}
try {
    try {
        throw new Exception("inner");
    } finally {
        echo "finally1\n";
    }
} catch (Exception $e) {
    echo "outer caught: ", $e->getMessage(), "\n";
}
function f() { throw new Exception("from fn"); }
try { f(); } catch (Exception $e) { echo "fn caught: ", $e->getMessage(), "\n"; }
echo "done\n";
