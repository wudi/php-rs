<?php
declare(strict_types=1);

function inspectCaptures(string $pattern, string $subject, int $flags): array {
    $n = preg_match($pattern, $subject, $matches, $flags);
    $matches[] = 'appended';
    return [$n, $matches, preg_last_error()];
}

$pattern = '~(?J)^(a+)(?:(?<part>b)|(?<part>c))?(?<end>\x00)?$~D';
for ($i = 0; $i < 180; ++$i) {
    inspectCaptures($pattern, "aab\0", PREG_OFFSET_CAPTURE);
}
foreach ([0, PREG_OFFSET_CAPTURE, PREG_UNMATCHED_AS_NULL | PREG_OFFSET_CAPTURE] as $flags) {
    foreach (['aaa', 'aac', "aab\0", "aa\0"] as $text) {
        $first = inspectCaptures($pattern, $text, $flags);
        $first[1]['part'] = 'changed';
        echo serialize(inspectCaptures($pattern, $text, $flags)), "\n";
    }
}
var_dump(inspectCaptures('~(a)(*MARK:ok)(?<later>b)?~', 'a', 0));
var_dump(inspectCaptures('~(?<x>é)(.)~us', "é\0", PREG_OFFSET_CAPTURE));

// Reuse each subject as a predicate, capture and replacement key. Move a
// single nonzero byte through the overlap and both ends of the saved tail.
foreach ([8, 9, 15, 16, 17, 23, 24, 25, 128, 129] as $len) {
    $re = '~(?<marker>\xff)~';
    $log = [];
    foreach ([0, 7, 8, $len - 1, null, 8, 0] as $pos) {
        $s = str_repeat("\0", $len);
        if ($pos !== null && $pos < $len) {
            $s[$pos] = "\xff";
        }
        $log[] = [preg_match($re, $s), preg_match($re, $s, $m, PREG_OFFSET_CAPTURE),
            $m['marker'][1] ?? -1, bin2hex(preg_replace($re, 'X', $s, -1, $count)), $count];
    }
    echo $len, ' ', md5(serialize($log)), "\n";
}
foreach ([100000, 1, 100000] as $limit) {
    ini_set('pcre.backtrack_limit', (string) $limit);
    var_dump(preg_match('~(*NO_JIT)^(?<run>a+)+$~', 'aaaaaaaaaaaaaaaaa', $m), preg_last_error());
}
