<?php
// parse_str replaces the target, splits names on [ ] and makes spaces/dots '_'
$a = [1, 2, 3];
parse_str("x=1&arr[]=a&arr[4]=b&arr[k]=c&n.a me=2&bad[=3&c", $a);
var_dump($a);
