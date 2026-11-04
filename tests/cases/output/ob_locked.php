<?php
// using output buffering from inside a display handler is fatal (ob_011)
function obh($s) { return ob_get_flush(); }
ob_start('obh');
echo "boom\n";
