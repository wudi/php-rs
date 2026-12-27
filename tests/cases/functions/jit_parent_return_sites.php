<?php
// A child can materialize the same parent at different calls. Resume at
// the right instruction with the right result, including discarded values.
function childAtSite($selected, $site) {
    if ($selected === $site) {
        echo "exit $site\n";
    }
    return $site * 10;
}

function parentAtSites($selected, $callback) {
    $a = childAtSite($selected, 1);
    childAtSite($selected, 2);
    $b = childAtSite($selected, 3);
    $c = $callback($selected, 'extra');
    return $a + $b + $c;
}

$offset = 7;
$callback = static function ($selected) use ($offset) {
    if ($selected === 4) {
        echo "closure ", func_num_args(), "\n";
    }
    if ($selected === 5) {
        throw new RuntimeException('unwind');
    }
    return $offset;
};
for ($i = 0; $i < 200; ++$i) {
    parentAtSites(0, $callback);
}
foreach ([1, 2, 3, 4, 5, 0] as $site) {
    try {
        var_dump(parentAtSites($site, $callback));
    } catch (RuntimeException $e) {
        echo $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
    }
}
