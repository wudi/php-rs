<?php
function readSources($a, $b, $c, $d) {
    $b[] = 'local';
    return [$a === $c, $a->name, $b, $d, func_num_args()];
}
function sendSources($mode) {
    $a = (object) ['name' => $mode];
    $b = ['original'];
    if ($mode !== 'missing' && $mode !== 'throw') $last = 4;
    if ($mode === 'alias') $alias =& $last;
    set_error_handler(function ($level, $message) use ($mode) {
        echo $message, "\n";
        if ($mode === 'throw') throw new Exception('interrupted send');
        $nested = (object) ['name' => 'reentry'];
        var_dump(readSources($nested, [], $nested, 42));
        return true;
    });
    try {
        var_dump(readSources($a, $b, $a, $last), $b);
    } catch (Exception $error) {
        echo $error->getMessage(), "\n";
    } finally {
        restore_error_handler();
    }
}
foreach (['normal', 'alias', 'missing', 'throw', 'again'] as $mode) sendSources($mode);
