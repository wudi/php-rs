<?php
// requires: pcre
function firstMatch($re, $s, $flags, $offset) {
    $n = preg_match($re, $s, $m, $flags, $offset);
    return [$n, $m];
}
$optional = '~a(?<tail>b)?~';
for ($i = 0; $i < 150; ++$i) {
    firstMatch($optional, 'xa', 0, 1);
}
foreach ([$optional, '~(?=a)~', '~(?J)(?<x>a)|(?<x>b)~', '~a(*MARK:red)|b(*MARK:blue)~'] as $re) {
    foreach (['xa', 'xab', 'xx', "x\0b"] as $s) {
        foreach ([0, PREG_OFFSET_CAPTURE, PREG_UNMATCHED_AS_NULL, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL] as $flags) {
            $saved = firstMatch($re, $s, $flags, 1);
            $saved[1][0] = 'overwritten';
            var_dump(firstMatch($re, $s, $flags, 1));
        }
    }
}

$re = '~a(*MARK:red)|b(*MARK:blue)~';
preg_match_all($re, 'aba', $columns);
var_dump($columns);
$subject = str_repeat('ab', 3);
$result = preg_replace_callback($re, function ($m) use (&$subject, $re) {
    $subject = 'changed';
    preg_match($re, 'b', $other);
    return $m['MARK'] . $m[0][1] . $other['MARK'];
}, $subject, -1, $count, PREG_OFFSET_CAPTURE);
var_dump($result, $subject, $count);
