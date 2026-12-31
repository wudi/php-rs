<?php
// requires: mbstring
mb_regex_encoding('UTF-8');

function check_limit($pattern, $subject, $limits) {
    echo $pattern, " ";
    foreach ($limits as $limit) {
        ini_set('mbstring.regex_stack_limit', $limit);
        echo (int) mb_ereg($pattern, $subject), (int) mb_ereg_match($pattern, $subject), " ";
    }
    echo "\n";
}

foreach (['x', '日', '😀'] as $char) {
    $s = str_repeat($char, 500);
    foreach (['x+x', 'x+x+', 'x+(?=$)', '(?<=x)x+$', '[x]+x', '(x+)(x+)', '.{2,}'] as $pattern) {
        check_limit(str_replace('x', $char, $pattern), $s, [498, 499, 500, 501, 502, 0]);
    }
    foreach (['(x)+(x)+', '(?<a>x)+(?<b>x)+', '(?:x|z)+'] as $pattern) {
        check_limit(str_replace('x', $char, $pattern), $s, [999, 1000, 1001, 1002, 1003]);
    }
    check_limit($char . '+y+z', $s . str_repeat('y', 500) . 'z', [499, 500, 501, 999, 1000]);
}

// A failed candidate can change the stack available at the next position.
$word = str_repeat('y', 250);
foreach (['', '!', '😀'] as $prefix) {
    check_limit('\\w+', $prefix . $word, [1, 160, 161, 250, 251, 319, 320]);
    check_limit('\\w+y+', $prefix . $word . 'z', [1, 249, 250, 251]);
}
foreach ([24, 25] as $count) {
    check_limit(str_repeat('()', $count) . 'y+', $word, [1, 160, 249, 250]);
}

// Reuse a compiled pattern under different limits. A failed search must
// leave subsequent searches and replacements able to capture the suffix.
$s = str_repeat('x', 500);
mb_ereg_search_init($s, '(x+)(x+)');
foreach ([499, 500, 499, 0] as $limit) {
    ini_set('mbstring.regex_stack_limit', $limit);
    mb_ereg_search_setpos(0);
    var_dump(mb_ereg_search_pos(), mb_ereg_search_getpos());
    if (mb_ereg('(x+)(x+)', $s, $m)) {
        var_dump(strlen($m[1]), $m[2]);
    }
    var_dump(mb_ereg_replace('x+x', '!', $s));
}

foreach (['x', '日'] as $char) {
    $s = str_repeat($char, 500) . 'y';
    foreach (['x{10,}', 'x{11,}', '.{11,}', '[xy]{6}x+', '(x{2}){3,}'] as $pattern) {
        check_limit(str_replace('x', $char, $pattern), $s, [490, 491, 497, 498, 500, 991, 992, 993, 994]);
    }
    foreach (['(x+)\\1', '(.+)\\1', '(.*)\\1', '(?<a>x+)\\k<a>'] as $pattern) {
        check_limit(str_replace('x', $char, $pattern), $s, [500, 501, 502, 503, 504]);
    }
}
