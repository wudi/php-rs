<?php
function t($label, $fn) { echo "$label: "; try { var_dump($fn()); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; } }
$d = sys_get_temp_dir().'/pzz_'.getmypid();
@mkdir($d);
$f = $d.'/t.zip';
$z = new ZipArchive; $z->open($f, ZipArchive::CREATE|ZipArchive::OVERWRITE);
$z->addFromString('a.txt','hello'); $z->close();
$h = fopen('php://memory','r+');
t('zip_close(stream)', fn() => @zip_close($h));
t('zip_read(stream)', fn() => @zip_read($h));
$zz = zip_open($f);
t('zip_entry_read(dir)', fn() => @zip_entry_read($zz));
$e = zip_read($zz);
t('zip_entry_open', fn() => @zip_entry_open($zz, $e));
t('zip_entry_open twice', fn() => @zip_entry_open($zz, $e));
t('zip_entry_name', fn() => zip_entry_name($e));
t('zip_entry_filesize', fn() => zip_entry_filesize($e));
t('zip_entry_compressionmethod', fn() => zip_entry_compressionmethod($e));
t('zip_entry_read', fn() => zip_entry_read($e));
t('zip_entry_close', fn() => zip_entry_close($e));
t('zip_entry_read after close', fn() => @zip_entry_read($e));
t('zip_entry_name after close', fn() => @zip_entry_name($e));
t('zip_close(dir)', fn() => zip_close($zz));
t('zip_read after close', fn() => @zip_read($zz));
t('zip_entry_close again', fn() => @zip_entry_close($e));
t('zip_open missing', fn() => zip_open('/nonexistent/q.zip'));
t('zip_open empty', fn() => zip_open(''));
t('zip_entry_open wrong order', fn() => @zip_entry_open($e, $zz));
