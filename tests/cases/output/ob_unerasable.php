<?php
// an unerasable/unflushable/uncleanable buffer refuses the operation with a
// notice naming the handler and its level (main/output.c:php_output_stack_pop)
function cb($s) { return "[$s]"; }

ob_start('cb', 0, false);
echo "kept";
var_dump(ob_clean());
var_dump(ob_flush());
var_dump(ob_end_flush());
var_dump(ob_end_clean());
var_dump(ob_get_level());
$s = ob_get_clean();
var_dump($s);
echo "end\n";
