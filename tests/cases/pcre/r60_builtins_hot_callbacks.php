<?php
function transformRun($pattern, $text, $limit, &$count) {
    return preg_replace_callback($pattern, static fn($m) => rawurlencode($m[0]), $text, $limit, $count);
}
$base = str_repeat('x', 45);
foreach ([4, 5, 6, 7, 8, 9, 16, 17, 45] as $len) {
    $text = substr($base, 0, $len);
    foreach ([$text, $text, $text . '!', $text, str_repeat('!', $len)] as $s) {
        var_dump(preg_match('/^[a-z]+$/D', $s), preg_last_error());
    }
}
foreach ([$base, 'a b+c d', 'a b+c d', "a\xffb", 'a b+c d', $base] as $s) {
    foreach ([-1, 1, 0, 2, -1] as $limit) {
        var_dump(transformRun('~[ +]~u', $s, $limit, $count), $count, preg_last_error());
    }
}
foreach (['', '!', 'a!b!', str_repeat('x', 170).'!z', '!'.str_repeat('a', 180)] as $s) {
    foreach ([-1, 1, 2] as $limit) {
        $seen = [];
        $out = preg_replace_callback('~(?<bang>!)~', function ($m) use (&$seen, $s) {
            $seen[] = $m;
            preg_match('~(?<bang>!)~', $s, $nested);
            return $nested[0] . count($seen);
        }, $s, $limit, $count, PREG_OFFSET_CAPTURE);
        var_dump($out, $seen, $count, preg_last_error());
    }
}
$s = str_repeat('ab', 8);
$miss = transformRun('~!~', $s, -1, $count);
$match = transformRun('~b~', $s, -1, $count);
debug_zval_dump($s, $miss, $match);

// A successful UTF-8 search must not keep the subject alive. Changing
// the bytes invalidates validation, including on a uniquely owned string.
$subject = str_repeat('é', 40);
preg_match('/./u', $subject, $m);
debug_zval_dump($subject);
foreach ([2, 3, 4] as $offset) {
    var_dump(preg_match('/./u', $subject, $m, 0, $offset), preg_last_error());
}
$subject[10] = "\xff";
var_dump(preg_match('/./u', $subject, $m), preg_last_error());
debug_zval_dump($subject);
