<?php
declare(strict_types=1);

function readGroups(string $pattern, string $subject, int $flags, int $offset): array {
    $n = preg_match($pattern, $subject, $out, $flags, $offset);
    return [$n, $out, preg_last_error()];
}

$pattern = '~(?J)(?:(?<part>a)|(?<part>b))(?<tail>c)?~';
for ($i = 0; $i < 100; ++$i) {
    readGroups($pattern, 'bc', 0, 0);
}
foreach ([0, PREG_OFFSET_CAPTURE, PREG_UNMATCHED_AS_NULL, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL] as $flags) {
    foreach (['a', 'b', 'ac', 'bc', '-', 'bc'] as $text) {
        $old = readGroups($pattern, $text, $flags, 0);
        $old[1]['part'] = 'modified';
        var_dump(readGroups($pattern, $text, $flags, 0));
    }
    preg_match_all($pattern, 'a bc', $columns, $flags);
    preg_match_all($pattern, 'a bc', $rows, $flags | PREG_SET_ORDER);
    var_dump($columns, $rows);
}

// A nested search can borrow the same names while the outer callback is live.
echo preg_replace_callback($pattern, function ($match) use ($pattern) {
    [, $nested] = readGroups($pattern, 'b', PREG_UNMATCHED_AS_NULL, 0);
    return $match['part'] . $nested['part'];
}, 'a bc'), "\n";

// Check longer keys, including changes outside the sampled words.
// An unset group and a real offset of 128 must survive packing together.
foreach ([48, 49, 55, 63, 64, 65, 128, 129] as $n) {
    $base = str_repeat('.', $n - 1) . 'b';
    $re = '~(?<first>a)?(?<last>b)$~D';
    $data = '';
    foreach ([0, 10, 17, 31, $n - 2, $n - 1, 10, 0] as $at) {
        $text = $base;
        $text[$at] = 'a';
        foreach ([$base, $text, $base] as $subject) {
            $data .= serialize(readGroups($re, $subject, PREG_OFFSET_CAPTURE, 0));
        }
    }
    echo $n, ' ', sha1($data), "\n";
}
foreach (["ébc", "\xffbc", "ébc"] as $subject) {
    foreach ([0, 1, 2, 0] as $offset) {
        var_dump(readGroups($pattern . 'u', $subject, PREG_OFFSET_CAPTURE, $offset));
    }
}
var_dump(readGroups('~(?<part>b)(*MARK:seen)~', 'b', 0, 0));

// Equal-width compiled patterns use the same lookup slot. Vary the name
// near the start and the required byte near the end independently.
foreach ([48, 49, 56, 63, 64, 65] as $size) {
    $template = '~(?<one>a)(?#)b~';
    $a = str_replace('(?#)', '(?#' . str_repeat('.', $size - strlen($template)) . ')', $template);
    $b = str_replace('one', 'two', $a);
    $c = str_replace('b~', 'c~', $a);
    foreach ([$a, $b, $a, $c, $a, $b] as $re) {
        [, $groups] = readGroups($re, 'ab', 0, 0);
        echo implode(',', array_keys($groups)), "\n";
    }
}
