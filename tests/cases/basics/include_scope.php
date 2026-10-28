<?php
// An include/eval frame's CVs are the caller's variables (Zend's
// zend_attach_symbol_table): a missing one is still undefined, values the
// snippet writes land back in the caller, and unset() reaches the caller's cell.
$gone = 1;
include __DIR__ . '/inc_scope/helper.inc';
var_dump($set, isset($gone));
eval('echo $missing2, "\n";');
eval('global $h; var_dump($h);');
