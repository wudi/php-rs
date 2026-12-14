<?php
function clearLocal($value) {
    $copy = $value;
    unset($copy, $copy);
    var_dump(isset($copy), array_key_exists('copy', get_defined_vars()), $value);
    $copy = 'restored';
    $alias =& $copy;
    unset($copy);
    var_dump($alias, isset($copy));
}
foreach ([null, false, 17, 1.5, str_repeat('x', 8), ['a']] as $value) clearLocal($value);

class UnsetObserver {
    public function __destruct() {
        echo "destruct\n";
        clearLocal('nested');
    }
}
$observer = new UnsetObserver();
echo "before\n";
unset($observer);
echo "after\n";

function clearInEval() {
    $local = 'caller';
    eval('unset($local);');
    var_dump(isset($local));
}
clearInEval();
