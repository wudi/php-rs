<?php
// A singleton callback sees the original value, even if it replaces its source.
$value = 'before';
$source = [&$value];
$mapped = array_map(static function ($v) use (&$source, &$value) {
    $source = ['new'];
    $value = 'after';
    return $v;
}, $source);
var_dump($mapped, $source, $value, ReflectionReference::fromArrayElement($mapped, 0));

// A retained argument must include rejected rows. Later matches keep their keys.
$saved = null;
$seen = [];
$kept = array_filter(explode(',', 'a,b,c,d,e,f'), static function ($v) use (&$saved, &$seen) {
    $seen[] = $v;
    if ($v === 'd') {
        $saved = debug_backtrace(0, 2)[1]['args'][0];
    }
    return $v !== 'd' && $v !== 'f';
});
$kept[] = 'next';
var_dump($seen, $saved, $kept);
$tail = array_slice($kept, -2, null, true);
$head = array_diff_key($kept, $tail);
$replaced = array_replace($tail, $head);
ksort($replaced);
var_dump($replaced, array_merge($tail, $head));

// Both sides can alias the same table. Only the shared reference survives.
$shared = 'shared';
$lone = 'lone';
$a = [&$shared, 'hole', &$lone];
unset($a[1], $lone);
$merged = array_merge($a, $a);
$merged[0] = 'changed';
$merged[1] = 'separate';
var_dump($shared, $a, $merged, ReflectionReference::fromArrayElement($merged, 3));

$names = ['01' => 1, 7 => 'removed', 'x' => 2];
unset($names[7]);
next($names);
foreach ([array_merge([], $names), array_merge($names, [])] as $copy) {
    var_dump(key($copy));
    $copy[] = 'append';
    var_dump($copy);
}
var_dump(array_merge($names, ['01' => 'overwrite', -3 => 'renumber']));
