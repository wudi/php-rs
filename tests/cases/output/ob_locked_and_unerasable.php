<?php
// ob operations inside a display handler are fatal (ob_011) and an unerasable
// buffer refuses every clean/flush/pop with a notice (main/output.c)
function cb($s) { return "[$s]"; }

ob_start('cb', 0, false);
echo "kept";
var_dump(ob_clean());
var_dump(ob_flush());
var_dump(ob_end_flush());
var_dump(ob_get_level());
ob_end_flush();
echo "\n";

function print_flush_handler($s) { return strtoupper($s); }

ob_start('print_flush_handler');
echo "data";
ob_end_flush();
echo "\n";

function obh($s) { return ob_get_flush(); }
ob_start('obh');
echo "boom\n";
