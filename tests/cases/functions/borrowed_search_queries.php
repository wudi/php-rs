<?php
declare(strict_types=1);
namespace BorrowedQueries;

function positions($s, $n, $offset) {
    return [strpos($s, $n), strrpos($s, $n), strpos($s, $n, $offset), strrpos($s, $n, $offset)];
}
function search($a, $needle) {
    return [in_array($needle, $a, true), array_search($needle, $a, true), array_keys($a), array_values($a)];
}
for ($i = 0; $i < 100; ++$i) {
    $pos = positions('ababa', 'aba', -3);
    $found = search(['', 'a', 'b'], 'a');
}
var_dump($pos, $found);
foreach ([['', ''], ['ababa', 'aba'], ['abc', 'abcd'], ["\0a\0", "\0"], ["é\xffé", 'é'], ['abc', '']] as [$s, $n]) {
    for ($i = -strlen($s); $i <= strlen($s); ++$i) {
        echo json_encode(positions($s, $n, $i)), "\n";
    }
}
foreach ([4, -4, PHP_INT_MIN, PHP_INT_MAX, '0'] as $off) {
    try {
        strrpos('abc', 'a', $off);
    } catch (\Throwable $e) {
        echo $e::class, ' ', $e->getMessage(), "\n";
    }
}
$live = '1';
$a = ['gone', 1, &$live, "a\0b"];
unset($a[0]);
var_dump(search($a, '1'), search($a, 1), search([], false));
$live = "a\0b";
$a['01'] = true;
$a[-5] = false;
var_dump(search($a, "a\0b"), search($a, false), search($a, '1'));
var_dump(str_replace("\0", '+', "x\0y"), str_replace(['a', 'b'], 'x', 'abc'));
