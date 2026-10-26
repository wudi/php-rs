<?php
$z = new ZipArchive();
var_dump($z->filename);
var_dump($z->lastId);
var_dump($z->numFiles);
var_dump(get_object_vars($z));
