<?php
// The glob wrapper opens with STREAM_DISABLE_OPEN_BASEDIR and filters the
// matches itself (glob_wrapper.c:265), so `opendir("glob://...")` is not
// refused outright and simply lists nothing when every match is restricted;
// a plain directory path is still refused by the files wrapper.
ini_set('open_basedir', '/does_not_exist');

var_dump(opendir(__DIR__));

$d = opendir('glob://' . __DIR__);
var_dump(is_resource($d));
var_dump(readdir($d));
