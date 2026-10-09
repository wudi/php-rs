<?php
// preg_replace with array subjects/patterns/replacements and &$count
$subj = ["a1", "b2", "c3"];
var_dump(preg_replace('/\d/', 'N', $subj));
var_dump(preg_replace(['/a/', '/b/'], ['X', 'Y'], ["ab", "ba"]));
var_dump(preg_replace(['/a/', '/b/'], 'Z', "abcab"));
$c = 0;
var_dump(preg_replace('/a/', 'z', "banana", -1, $c), $c);
$c2 = 0;
var_dump(preg_replace('/x/', 'z', "banana", -1, $c2), $c2);
// nested arrays in subject are recursed? (they are not — each element as-is)
var_dump(preg_replace('/o/', '0', ["foo", ["bar"]]));

// limit applies per pattern; scalar replacement applies to every pattern
var_dump(preg_replace(['/a/', '/a/'], 'z', "aaaa", 1));
var_dump(preg_replace(['/a/', '/b/'], ['X'], "ab"));
$c3 = 0;
var_dump(preg_replace('/a/', 'z', "aaaa", 2, $c3), $c3);
// count arg write targets exactly the 5th slot
$lim = -1;
var_dump(preg_replace('/a/', 'z', "aa", $lim, $c3), $c3, $lim);
