<?php
function builtinText($value) { return $value; }
class PreparedText {
    function __toString() {
        echo "coerce\n";
        return 'abc';
    }
    function __destruct() { echo "release\n"; }
}
$search = 'strpos';
foreach (['b', 'z', '', 'abc'] as $needle) {
    var_dump($search(builtinText('abc'), $needle));
    var_dump(str_contains(strtolower('ABC'), $needle));
    var_dump(strspn(builtinText('abc'), $needle, 0, null));
    var_dump(strpos(needle: $needle, haystack: 'abc'));
    var_dump(strpos(...['abc', $needle]));
}
var_dump(str_contains(new PreparedText, 'a'));
$val = 'abc';
$alias =& $val;
var_dump(str_ends_with($alias, builtinText('c')));
foreach ([[], 20] as $offset) {
    try {
        var_dump($search(builtinText('abc'), 'a', $offset));
    } catch (Throwable $e) {
        echo get_class($e), ' ', $e->getMessage(), "\n";
    }
}
set_error_handler(function ($level, $message) { echo "$message\n"; });
var_dump(strpos(builtinText('abc'), $undefined));
restore_error_handler();
var_dump(array_map('strtolower', ['ONE', 'Two']));
