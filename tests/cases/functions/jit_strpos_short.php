<?php
function findFrom($text, $needle, $offset) {
    return strpos($text, $needle, $offset);
}
function findFirst($text, $needle) {
    return strpos($text, $needle);
}

for ($i = 0; $i < 100; ++$i) {
    findFirst("abcabc", "bc");
    findFrom("abcabc", "bc", 2);
}
foreach ([
    ["", ""], ["", "ab"], ["aaa", "aa"], ["aaab", "aab"],
    ["aaaab", "aaab"], ["aaaaaaaab", "ab"], ["aaaaaaaab", "aaab"],
    ["aaaaaaaaaba", "aba"], ["aabbabbababa", "abab"], ["abbbbbbb", "aab"],
    [str_repeat("a", 128), "aab"], ["x\0\xff\0z", "\xff\0"],
    ["x\0\xff\0z", "\0\xff\0z"], ["abcd", "abcd"], ["abcdef", "bcdef"],
    ["abc", "abcd"], ["abc", ""], ["abc", "c"],
] as [$text, $needle]) {
    var_dump(findFirst($text, $needle));
    $len = strlen($text);
    foreach ([-$len, -1, 0, 1, $len - 1, $len] as $offset) {
        try {
            var_dump(findFrom($text, $needle, $offset));
        } catch (ValueError $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
foreach ([4, -4, PHP_INT_MIN, PHP_INT_MAX] as $offset) {
    try {
        var_dump(findFrom("abc", "", $offset));
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
