<?php
// requires: mbstring
if (($argv[1] ?? '') !== 'child') {
    passthru(escapeshellarg(PHP_BINARY) . ' -n -d zend.max_allowed_stack_size=256K ' . escapeshellarg(__FILE__) . ' child', $status);
    exit($status);
}

$deep = 'x';
for ($i = 0; $i < 30000; $i++) {
    $deep = [$deep];
}

foreach (['mb_check_encoding', 'mb_convert_encoding'] as $operation) {
    try {
        $operation([$deep, $deep], 'UTF-8');
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
        var_dump($e->getPrevious());
    }
    var_dump($operation(['shallow'], 'UTF-8'));
}

while (is_array($deep)) {
    $deep = $deep[0];
}
