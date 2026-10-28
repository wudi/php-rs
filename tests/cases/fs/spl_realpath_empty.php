<?php
// VCWD_REALPATH("") is the cwd (zend_virtual_cwd.c:virtual_realpath), which
// SplFileInfo::getRealPath() inherits (spl_directory.c:1288)
$i = new SplFileInfo('');
var_dump($i->getRealPath());
