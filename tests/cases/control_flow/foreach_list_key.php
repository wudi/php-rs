<?php
// `foreach ($a as [$k] => $v)` is rejected at compile time
foreach ([1, 2] as [$k] => $v) {
    echo "unreachable\n";
}
