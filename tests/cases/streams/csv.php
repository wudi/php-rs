<?php
// fgetcsv / fputcsv / str_getcsv

// fputcsv quoting rules
$m = fopen('php://memory', 'w+');
fputcsv($m, ['plain', 'with,comma', 'with"quote', "with\nnewline", "with\ttab", 'with space']);
fputcsv($m, ['a', 'b'], ';', "'");
fputcsv($m, [1.5, true, null, '']);
rewind($m);
echo stream_get_contents($m);
fclose($m);

// fputcsv custom escape and eol
$m = fopen('php://memory', 'w+');
fputcsv($m, ['x\\y'], ',', '"', '\\', ";\n");
fputcsv($m, ['p'], ',', '"', '', "\r\n");
rewind($m);
echo stream_get_contents($m);
fclose($m);

// fputcsv errors
$m = fopen('php://memory', 'w+');
try { fputcsv($m, ['a'], 'ab'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fputcsv($m, ['a'], ',', 'cd'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fputcsv($m, ['a'], ',', '"', "\\x"); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
fclose($m);

// fgetcsv basics
$m = fopen('php://memory', 'w+');
fwrite($m, "a,b,c\n1,\"2\",3\n\"x,y\",z\n\"he\"\"llo\",w\n\"es\\\"c\",v\n\"multi\nline\",u\n");
rewind($m);
while (($r = fgetcsv($m)) !== false) { var_dump($r); }
fclose($m);

// fgetcsv: blank line yields [null]
$m = fopen('php://memory', 'w+');
fwrite($m, "a,b\n\n\n");
rewind($m);
var_dump(fgetcsv($m));
var_dump(fgetcsv($m));
var_dump(fgetcsv($m));
var_dump(fgetcsv($m));
fclose($m);

// fgetcsv: trailing empty fields
$m = fopen('php://memory', 'w+');
fwrite($m, "a,b,\n,\n");
rewind($m);
var_dump(fgetcsv($m));
var_dump(fgetcsv($m));
fclose($m);

// fgetcsv: length truncates the read line
$m = fopen('php://memory', 'w+');
fwrite($m, "aaa,bbb\ncc\ndd\n");
rewind($m);
var_dump(fgetcsv($m, 3));
var_dump(fgetcsv($m, 4));
var_dump(fgetcsv($m, null));
var_dump(fgetcsv($m));
fclose($m);

// fgetcsv: custom separator/enclosure
$m = fopen('php://memory', 'w+');
fwrite($m, "a;b\n\"x;y\";z\n");
rewind($m);
var_dump(fgetcsv($m, null, ';'));
fclose($m);

// fgetcsv: escape disabled ("" style), escape enabled
$m = fopen('php://memory', 'w+');
fwrite($m, "\"a\"\"b\",c\n\"a\"\"b\",c\n");
rewind($m);
var_dump(fgetcsv($m, null, ',', '"', ''));
var_dump(fgetcsv($m, null, ',', '"', '\\'));
fclose($m);

// fgetcsv: whitespace before an enclosure is skipped
$m = fopen('php://memory', 'w+');
fwrite($m, "   \"a b\",c\n\t\"x\",y\n");
rewind($m);
var_dump(fgetcsv($m));
var_dump(fgetcsv($m));
fclose($m);

// fgetcsv: parameter errors
$m = fopen('php://memory', 'w+');
try { fgetcsv($m, -1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fgetcsv($m, null, 'zz'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fgetcsv($m, null, ',', 'zz'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fgetcsv($m, null, ',', '"', "\\x"); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fgetcsv($m, PHP_INT_MAX); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
fclose($m);

// str_getcsv
var_dump(str_getcsv('a,b,c'));
var_dump(str_getcsv('"x,y",z', ',', '"', '\\'));
var_dump(str_getcsv('a;b', ';'));
var_dump(str_getcsv(''));
var_dump(str_getcsv('"unterminated,enclosure'));
var_dump(str_getcsv('a,b,', ',', '"', ''));
var_dump(str_getcsv('a\\"b,c', ',', '"', '\\'));
try { str_getcsv('a', 'zz'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { str_getcsv('a', ',', 'zz'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { str_getcsv('a', ',', '"', 'zz'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }

// fputcsv with an empty array
$m = fopen('php://memory', 'w+');
var_dump(fputcsv($m, []));
rewind($m);
var_dump(ftell($m), stream_get_contents($m));
fclose($m);
