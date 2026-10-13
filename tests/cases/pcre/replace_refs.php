<?php
// backreference forms in the replacement string
$s = "John Smith, Jane Doe";
var_dump(preg_replace('/(\w+) (\w+)/', '$2 $1', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '\2 \1', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '${2}1 ${1}', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '$21', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '[$0]', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '[\0]', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '\\\\1 \$1 $', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '${1', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '${a}$', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '\\', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '$9|\9|${99}', $s));
var_dump(preg_replace('/(a)(b)?/', '[$2|$1]', 'a ab'));
var_dump(preg_replace('/x/', "\\\0", 'axb'));
var_dump(preg_replace('/x/', "a\\", 'x'));
var_dump(preg_replace('/x/', "\\\\\\1", 'x'));

// limits and counts
var_dump(preg_replace('/a/', 'b', 'aaaa', 0, $c), $c);
var_dump(preg_replace('/a/', 'b', 'aaaa', 3, $c), $c);
var_dump(preg_replace('/a/', 'b', 'aaaa', -5, $c), $c);
var_dump(preg_replace('/a*/', '-', 'baaac', -1, $c), $c);
var_dump(preg_replace('/a*/', '-', 'baaac', 2, $c), $c);
var_dump(preg_replace('//u', '-', 'äöü', -1, $c), $c);
var_dump(preg_replace('/(?=a)/', '>', 'banana', -1, $c), $c);

// preg_filter only keeps subjects that matched
var_dump(preg_filter('/\d/', '#', ['a1', 'b', 'c2', 'k' => 'd3', 'e']));
var_dump(preg_filter('/\d/', '#', 'abc'));
var_dump(preg_filter('/\d/', '#', 'a1c'));
var_dump(preg_filter(['/\d/', '/[a-z]/'], ['#', '@'], ['a1', 'B', '1', 'k' => 'x']));

// array pattern / replacement shapes
var_dump(preg_replace(['/a/', '/b/', '/c/'], ['1', '2'], 'abc'));
var_dump(preg_replace(['/a/', '/b/'], [5 => 'X', 9 => 'Y'], 'ab'));
var_dump(preg_replace(['x' => '/a/', 'y' => '/b/'], 'Z', ['p' => 'ab', 7 => 'ba']));
try { preg_replace('/a/', ['x'], 'a'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump(preg_replace(['/a/', '/(/'], 'x', 'aa'));
var_dump(preg_replace(['/a/', '/(/'], 'x', ['aa', 'bb']));
var_dump(preg_replace('/(/', 'x', ['aa', 'bb']));
var_dump(preg_replace('/a/', 'x', [1, 2.5, true, null, 'a']));

// replacement with UTF-8 and binary data
var_dump(preg_replace('/é/u', 'e', 'café é'));
var_dump(preg_replace("/\0/", '0', "a\0b\0"));
var_dump(preg_replace('/./u', 'x', "a\xffb"), preg_last_error_msg());

// preg_quote
var_dump(preg_quote('Hello.World?(1+1=2)[a-z]{3}^$|\\/#:!<>'));
var_dump(preg_quote('a/b#c', '/'));
var_dump(preg_quote('a/b#c', '#'));
var_dump(preg_quote("a\0b"));
var_dump(preg_quote(''));
var_dump(preg_quote('abc', ''));
var_dump(preg_quote('abc', 'bc'));
var_dump(preg_match('/' . preg_quote('1.5*[x]', '/') . '/', 'v1.5*[x]'));

// preg_grep
$a = ['a' => 'apple', 5 => 'banana', 'cherry', 'x' => 42, 'date'];
var_dump(preg_grep('/an/', $a));
var_dump(preg_grep('/an/', $a, PREG_GREP_INVERT));
var_dump(preg_grep('/^\d+$/', $a));
var_dump(preg_grep('/(/', $a));
var_dump(preg_grep('/./u', ['ok', "\xff", 'later']), preg_last_error_msg());
