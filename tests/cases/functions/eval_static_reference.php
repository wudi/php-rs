<?php
function replace(&$value) {
    $value = 'changed';
}

$value = 'original';
replace($alias =& $value);
echo $value, "\n";

function evalStatic() {
    eval('static $value = array(1, 2, 3);');
    var_dump($value);
}
evalStatic();
