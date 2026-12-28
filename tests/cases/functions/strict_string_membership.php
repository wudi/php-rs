<?php
namespace Membership;

function contains($needle, $values) {
    return \in_array($needle, $values, true);
}
function in_array(...$args) {
    return 'local';
}

for ($i = 0; $i < 300; ++$i) {
    if (contains("k\0$i", ['key', 'key2', 'k', "k\0"]) ||
        !contains("k\0$i", [null, "k\0$i", false])) {
        echo "bad match at $i\n";
    }
}

$live = '100';
$list = ['gone', 0, true, '01', 'a', "a\0b", &$live, ''];
unset($list[0]);
$map = ['removed' => 1, 'alias' => &$live, 'copy' => '100', 5 => "a\0c"];
unset($map['removed']);
foreach (['100', 100, null, "a\0c"] as $live) {
    foreach ([$list, $map] as $values) {
        foreach (['100', '0', '1', '', 'gone', "a\0b", "a\0c"] as $needle) {
            var_dump(contains($needle, $values), \array_search($needle, $values, true));
        }
    }
}

var_dump(contains('', []), contains('1', [1]), \in_array('1', [1], false));
var_dump(in_array('1', [1], true), \in_array(...['strict' => true, 'haystack' => ['1'], 'needle' => '1']));
