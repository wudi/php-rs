<?php
// requires: mbstring
mb_regex_encoding('UTF-8');

foreach ([
    ['x+z|x+x', 'xxxxx'],
    ['x+?x+y', 'xxxxxy'],
    ['x+x+y', 'xxxxxy'],
    ['x+x+z|x+', 'xxxxx'],
    ['(.+)\\1', 'xxxxx'],
    ['(.+)\\1', '!xxxxx'],
] as [$pattern, $subject]) {
    echo $pattern, " ";
    foreach ([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0] as $limit) {
        ini_set('mbstring.regex_retry_limit', $limit);
        echo (int) mb_ereg($pattern, $subject), (int) mb_ereg_match($pattern, $subject), " ";
    }
    echo "\n";
}

ini_set('mbstring.regex_retry_limit', 1000000);
foreach ([0, 100000] as $limit) {
    ini_set('mbstring.regex_stack_limit', $limit);
    foreach ([
        ['(.*)a\\1f', 'babfbac'],
        ['(.*)a\\1f', 'bacbabf'],
        ['((.*)a\\2f)', 'bacbabf'],
        ['(.*)a\\1f', "baczzzzzz\nbazz\nzzzzbabf"],
        ['(.+)\\1', 'a日😀日😀'],
    ] as [$pattern, $subject]) {
        mb_ereg_search_init($subject, $pattern);
        var_dump(mb_ereg_search_pos(), mb_ereg_search_getregs());
    }
}

// PHP supplies the longest-match option when compiling the expression.
// Searching retrieves the best match, while the anchored API returns false.
foreach (['l', 'ln', 'r'] as $options) {
    mb_regex_set_options($options);
    var_dump(mb_ereg_match('x|xx', 'xx'), mb_ereg('x|xx', 'xx', $matches), $matches);
}
var_dump(mb_ereg_match('x+', 'xx', 'l'), mb_ereg_match('x+', 'xx', 'r'));
