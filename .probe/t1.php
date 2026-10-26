<?php
$z = new ZipArchive();
var_dump($z);
echo "---\n";
var_dump($z->lastId, $z->status, $z->statusSys, $z->numFiles, $z->filename, $z->comment);
echo "--- get_object_vars\n";
var_dump(get_object_vars($z));
echo "--- foreach\n";
foreach ($z as $k => $v) { var_dump($k, $v); }
echo "--- json\n";
var_dump(json_encode($z));
echo "--- (array)\n";
var_dump((array)$z);
echo "--- serialize\n";
var_dump(serialize($z));
