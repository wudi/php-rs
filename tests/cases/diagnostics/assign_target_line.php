<?php
// zend_compile_assign resets CG(zend_lineno) to the target variable's line
// after compiling the value, so the unpack op behind this assignment reports
// the assignment's line, not the closure's closing brace line.
$a = [
    1,
    ...($r = (function () {
        yield null => 0;
    })()),
];
