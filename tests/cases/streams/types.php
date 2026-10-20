<?php
$f = fopen(__DIR__ . "/types_tmp.txt", "w+");
$g = fopen(__DIR__ . "/types_tmp.txt", "w+");
var_dump(gettype($f));
var_dump(get_resource_type($f));
var_dump(is_resource($f));
var_dump(get_debug_type($f));
var_export($f);
echo "\n";
var_dump(serialize($f));
var_dump(json_encode($f));
var_dump(json_last_error());
var_dump($f == $f, $f === $f, $f === $g, $f !== $g);
var_dump($f == get_resource_id($f));
var_dump($f <=> get_resource_id($f));
var_dump($f <=> $g);
var_dump((string)$f === "Resource id #" . get_resource_id($f));
try { count($f); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
foreach ($f as $x) {}
$w = 0;
set_error_handler(function () use (&$w) { $w++; });
$a = [];
$a[$f] = 1;
restore_error_handler();
var_dump($w, $a[get_resource_id($f)]);
var_dump(isset($f[0]), empty($f));
var_dump(count((array)$f));
try { $f + 1; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $f++; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { get_resource_type(5); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
fclose($f);
fclose($g);
