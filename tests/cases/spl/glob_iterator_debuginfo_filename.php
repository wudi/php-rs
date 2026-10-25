<?php
// spl_filesystem_object_get_file_name caches the computed name in
// intern->file_name, so a stat method on an empty glob iterator makes the
// fileName property appear in the dump.
$o = new GlobIterator(__DIR__ . '/*.abcdefghij');
var_dump($o->getBasename());
var_dump($o->getInode());
var_dump($o->__toString());
var_dump($o);
