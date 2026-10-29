<?php
// `foreach ($a as &$k => $v)` is a compile error before the loop body runs
// (zend_compile.c:6118); a list key is a different error.
foreach ([1, 2] as &$k => $v) {
    echo "unreachable\n";
}
