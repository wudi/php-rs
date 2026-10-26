<?php
$f = sys_get_temp_dir().'/pzr_'.getmypid().'.zip';
@unlink($f);
$z = new ZipArchive; $z->open($f, ZipArchive::CREATE|ZipArchive::OVERWRITE);
$z->addFromString('a.txt', str_repeat('x', 100000));
$z->addFromString('b.txt', 'small');
$z->close();

foreach (['a.txt','b.txt'] as $n) {
  $z = new ZipArchive; $z->open($f, ZipArchive::RDONLY);
  $s = $z->getStream($n);
  echo "== $n fstat: "; var_dump(@fstat($s));
  $z->close();
  echo "-- fread after close:\n";
  var_dump(fread($s, 10));
  echo "-- again:\n";
  var_dump(fread($s, 10));
  echo "-- feof: "; var_dump(feof($s));
  echo "-- ftell: "; var_dump(ftell($s));
  echo "-- rewind: "; var_dump(rewind($s));
  fclose($s);
}
@unlink($f);
