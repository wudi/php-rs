<?php
// mysqli_object_get_debug_info is only wired to get_debug_info, so the virtual
// property table appears in var_dump but get_object_vars/json/(array) see the
// declared slots alone.
$d = new mysqli_driver();
var_dump(array_keys(get_object_vars($d)));
var_dump(array_keys((array) $d));
echo json_encode($d), "\n";
var_export($d);
echo "\n";
var_dump($d);
$d->report_mode = 7;
var_dump(array_keys(get_object_vars($d)));
var_dump($d);
