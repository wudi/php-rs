<?php
// Equal-length inputs agree at both ends and in the middle. A candidate
// from the same cache slot must still match the entire binary subject.
function scanSubject($pattern, $subject) {
    $hit = preg_match($pattern, $subject);
    $status = preg_match($pattern, $subject, $matches, PREG_OFFSET_CAPTURE);
    return [$hit, $status, $matches, preg_last_error()];
}

$pattern = '~(?<letter>[AB])\x00~';
$base = str_repeat('.', 64);
$base[13] = "\0";
$a = $b = $base;
$a[12] = 'A';
$b[12] = 'B';
for ($i = 0; $i < 100; ++$i) {
    scanSubject($pattern, $a);
}
foreach ([$a, $base, $b, $b, $a, $base, $base, $a] as $s) {
    var_dump(scanSubject($pattern, $s));
}
// Visit more distinct captures than the cache can hold, then repeat them
// in reverse order. The offset and binary capture must both be current.
foreach ([range(0, 255), range(255, 0)] as $values) {
    foreach ($values as $value) {
        $base[12] = chr($value);
        [, , $matches] = scanSubject('~^.{12}(?<byte>.)\x00~s', $base);
        if ($matches['byte'] !== [chr($value), 12]) {
            var_dump($value, $matches);
        }
    }
}
foreach ([7, 8, 9, 16, 24, 63, 64, 65] as $len) {
    $s = str_repeat('.', $len - 2) . "A\0";
    var_dump(scanSubject($pattern, $s), scanSubject($pattern, $s));
}
