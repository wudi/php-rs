<?php
$z = new ZipArchive();
echo "--- write filename\n";
try { $z->filename = "x"; } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
echo "--- write status\n";
try { $z->status = 5; } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
echo "--- write foo\n";
try { $z->foo = 5; } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
echo "--- isset\n";
var_dump(isset($z->filename), isset($z->nope));
echo "--- property_exists\n";
var_dump(property_exists($z, 'filename'), property_exists($z, 'nope'));
echo "--- unset\n";
try { unset($z->filename); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
echo "--- ref\n";
try { $r = &$z->filename; var_dump($r); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
echo "--- reflection\n";
$rc = new ReflectionClass('ZipArchive');
foreach ($rc->getProperties() as $p) { echo $p->getName(), " ", $p->isReadOnly() ? "ro" : "rw", "\n"; }
echo "--- reflection props of instance\n";
$ro = new ReflectionObject($z);
foreach ($ro->getProperties() as $p) { echo $p->getName(), " ", $p->isReadOnly() ? "ro" : "rw", "\n"; }
echo "--- var_dump again\n";
var_dump($z);
