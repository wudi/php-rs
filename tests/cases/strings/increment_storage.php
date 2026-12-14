<?php
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach (['zZ9', 'Zz9', '9Zz', 'z', 'A9', 'A!z9', "z\09", "\xffZ9", '', '999', '5e6'] as $input) {
    $source = substr('_' . $input, 1);
    $keys = [$source => 'before'];
    $copy = $source;
    $prior = $copy++;
    var_dump(bin2hex($source), $keys[$source], $prior === $source);
    var_dump(is_string($copy) ? bin2hex($copy) : $copy);
    try {
        var_dump(str_increment($source));
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
restore_error_handler();
$original = str_repeat('Z9z', 4096);
$next = str_increment($original);
var_dump(strlen($next), substr($next, 0, 7), substr($next, -3), substr($original, -3));
