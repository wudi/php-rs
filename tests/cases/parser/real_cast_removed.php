<?php
// zend_language_scanner.l: (real) is removed and reported as a ParseError
// while scanning, so it can never reach the compiler.
try {
    eval('var_dump((real) 42);');
} catch (ParseError $e) {
    echo get_class($e), ": ", $e->getMessage(), " line ", $e->getLine(), "\n";
}
echo "after\n";
