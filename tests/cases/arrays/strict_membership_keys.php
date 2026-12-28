<?php
declare(strict_types=1);

function lookup(mixed $needle, array $values): array {
    return [in_array($needle, $values, true), array_search($needle, $values, true)];
}

$obj = (object) ['id' => 1];
$live = -0.0;
$nan = NAN;
$list = [0, '0', false, null, &$live, &$nan, INF, $obj, true, 1.5, "a\0b", 0.0];
$sparse = $list;
unset($sparse[0], $sparse[3], $sparse[9]);
$hash = ['00' => &$live, 'gone' => 0, -4 => &$nan, '' => false, 'object' => $obj,
         0 => '0', 'n' => 0, 'float' => 1.5, 'again' => &$live, 'text' => "a\0b"];
unset($hash['gone']);
$needles = [0, '0', false, null, -0.0, 0.0, NAN, INF, -INF, $obj, clone $obj,
            true, 1.5, "a\0b", 'a', PHP_INT_MAX, []];
foreach ([-0.0, NAN, 0, '0', PHP_INT_MAX, $obj, false, 1.5] as $live) {
    foreach ([$list, $sparse, $hash] as $values) {
        $results = [];
        foreach ($needles as $needle) {
            $results[] = lookup($needle, $values);
        }
        echo json_encode($results), "\n";
    }
}

// A reference can change between two visits to the same call site.
$probe =& $live;
foreach ([NAN, 1.5, '0', $obj] as $probe) {
    var_dump(lookup($probe, $hash), lookup($probe, []));
}
