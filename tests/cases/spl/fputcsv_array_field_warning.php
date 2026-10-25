<?php
// php_fputcsv converts each field with zval_try_get_string: an array field
// warns instead of silently becoming "Array".
$tmp = tempnam(sys_get_temp_dir(), 'csv');
$fo = new SplFileObject($tmp, 'w');
$fo->setCsvControl(escape: '');
$data = [1, 2, 'foo', [4, 5, 6], 1.3, null];
$fo->fputcsv($data);
var_dump($data);
unlink($tmp);
