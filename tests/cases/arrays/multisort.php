<?php
$a = [3,1,2]; array_multisort($a); var_dump($a);
$b = ["b","a","c"]; $c = [10,20,30];
array_multisort($b, $c); var_dump($b, $c);
$b2 = ["b","a","c"]; $c2 = [10,20,30];
array_multisort($b2, SORT_DESC, $c2); var_dump($b2, $c2);
$d = ["10", "1", "2"]; array_multisort($d, SORT_STRING); var_dump($d);
$d2 = ["10", "1", "2"]; array_multisort($d2, SORT_NUMERIC); var_dump($d2);
$d3 = ["1","10",2]; array_multisort($d3, SORT_REGULAR); var_dump($d3);
$e = ['x'=>3,'y'=>1,'z'=>2]; array_multisort($e); var_dump($e);
$f = [1, 1, 0]; $g = ['x','y','z'];
array_multisort($f, $g); var_dump($f, $g);
$h = [5=>3, 7=>1, 9=>2]; array_multisort($h); var_dump($h);
$rows = [[2,'b'],[1,'a']]; array_multisort($rows); var_dump($rows);
try { $z = null; array_multisort($z); } catch (Throwable $e2) { echo get_class($e2),": ",$e2->getMessage(),"\n"; }
try { array_multisort(); } catch (Throwable $e2) { echo get_class($e2),": ",$e2->getMessage(),"\n"; }
try { $m=[1,2,3]; $n=[5,6]; array_multisort($m, $n); } catch (Throwable $e2) { echo get_class($e2),": ",$e2->getMessage(),"\n"; }
var_dump([2,"b"] <=> [1,"a"], [1,"a"] <=> [2,"b"], ["a"=>1] <=> ["a"=>2], [1,2] <=> [1,3], [] <=> [1], [1] <=> [1,1]);
var_dump([[1,2],[3]]);
