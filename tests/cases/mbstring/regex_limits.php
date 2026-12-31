<?php
// requires: mbstring
mb_regex_encoding('UTF-8');
foreach ([499, 500, 501, 502, 0] as $limit) {
    ini_set('mbstring.regex_stack_limit', $limit);
    foreach (['x+', 'x*', '\w+$', '^([a-z]+)$', '[[:alpha:]]*', '\p{L}+', '(?:\s+)$'] as $pattern) {
        $s = str_repeat(str_contains($pattern, '\s') ? ' ' : 'x', 500);
        var_dump(mb_ereg($pattern, $s), mb_ereg_match($pattern, $s));
    }
    var_dump(mb_ereg('\w+', str_repeat('日', 500)));
}
ini_set('mbstring.regex_stack_limit', 500);
var_dump(mb_ereg_replace('[x]+', '!', str_repeat('x', 500)));
ini_set('mbstring.regex_stack_limit', 100000);
var_dump(mb_split('\d', '123', PHP_INT_MIN));
var_dump(mb_ereg('(?<z>a)(?<a>b)(?<z>c)?', 'abc', $matches), $matches);
var_dump(mb_ereg_replace_callback('(?<z>a)|(?<z>b)', fn($m) => '[' . $m['z'] . ']', 'ba'));
var_dump(mb_ereg('(?<name>x)\k<missing>', 'x'));
foreach ([500, 501] as $limit) {
    ini_set('mbstring.regex_stack_limit', $limit);
    var_dump(mb_ereg('日+', str_repeat('日', 500)), mb_ereg('日*', str_repeat('日', 500)));
}
$pattern = '';
for ($i = 0; $i < 75; $i++) {
    $pattern .= "(?<n$i>.)";
}
mb_ereg($pattern, str_repeat('a', 75), $m);
echo implode(',', array_filter(array_keys($m), 'is_string')), "\n";
foreach ([499, 500, 501, 999, 1000, 1001, 1002, 1003] as $limit) {
    ini_set('mbstring.regex_stack_limit', $limit);
    foreach ([' \s+$', '\s+(?=$)', '(?:\s|(?!)x)+$', '( )+', '(  )*', '(?<g> )+'] as $pattern) {
        var_dump(mb_ereg($pattern, str_repeat(' ', 500)));
    }
}
ini_set('mbstring.regex_stack_limit', 999);
var_dump(mb_ereg('(x){2,}', str_repeat('x', 500)));
ini_set('mbstring.regex_stack_limit', 100000);
foreach (['[[:alpha:]0]|[[:digit:]]+', '[a[b]c]+', '[\\s]+', '(?x:\s+)', '\\\\s+', '(?=\d+)\w+'] as $pattern) {
    var_dump(mb_ereg_replace($pattern, '!', 'ab 123\ss'));
}
