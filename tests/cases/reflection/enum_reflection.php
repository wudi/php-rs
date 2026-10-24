<?php
// ReflectionEnum: `Class "X" is not an enum`, getCase distinguishes a missing
// constant from a non-case, getCases appends (does not key by case name)
enum E {
    case A;
    const B = self::A;
}
enum B: int {
    case A = 1;
    const B = self::A;
}
foreach ([['E', 'A'], ['E', 'B'], ['E', 'Z'], ['B', 'A'], ['B', 'B']] as [$c, $k]) {
    try {
        $r = (new ReflectionEnum($c))->getCase($k);
        echo get_class($r), ' ', $r->name, "\n";
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}
foreach (['E', 'B'] as $c) {
    echo implode(',', array_map(fn($x) => $x->name, (new ReflectionEnum($c))->getCases())), "\n";
    echo json_encode(array_keys((new ReflectionEnum($c))->getCases())), "\n";
}
try {
    new ReflectionEnum('stdClass');
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
