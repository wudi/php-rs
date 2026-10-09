<?php
$matches = [];
$n = preg_match("/(\d+)-(\w+)/", "id-42foo, more", $matches);
print_r($matches);
echo "count=$n\n";
preg_match_all("/(\w+)=(\d+)/", "a=1 b=22 c=333", $all);
print_r($all);
echo preg_replace_callback("/\d+/", function ($m) { return "[" . $m[0] . "]"; }, "x1 y22 z333"), "\n";
