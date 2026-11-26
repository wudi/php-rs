<?php
foreach ([0,1,5,17,129] as $count) {
    $a = [];
    for ($i = 0; $i < $count; ++$i) $a['key'.$i] = $i;
    for ($i = 1; $i < $count; $i += 3) unset($a['key'.$i]);
    $anchor = 41;
    $a['ref'] =& $anchor;
    $a['nested'] = ['value' => $count];
    $values = array_values($a);
    $iterator = iterator_to_array($a, false);
    $anchor = 42;
    echo $count, ':', count($values), ':', json_encode(array_slice($values,-2)), ':', ($values === $iterator ? 'same' : 'different'), "\n";
    unset($a,$values,$iterator,$anchor);
}
$events = [];
class SnapshotSerializable implements JsonSerializable {
    public function jsonSerialize(): mixed {
        global $events;
        $events[] = 'serialize';
        return ['value'=>7];
    }
}
class SnapshotProperties {
    public int $plain = 3;
    public int $hook {
        get {
            global $events;
            $events[] = 'get';
            return 5;
        }
    }
}
echo json_encode(['object'=>new SnapshotSerializable, 'props'=>new SnapshotProperties]), "\n";
echo implode(',', $events), "\n";
$context = stream_context_create(['http'=>['method'=>'GET','header'=>'X-Test: snapshot'], 'ssl'=>['verify_peer'=>false]]);
echo json_encode(stream_context_get_options($context)), "\n";
function snapshot_arguments(&$first, ...$rest) { $first += 10; return [$first,count($rest)]; }
$args = [1,2,3,4];
unset($args[1]);
echo json_encode(snapshot_arguments(...$args)), ':', $args[0], "\n";
function snapshot_sensitive(#[SensitiveParameter] $value, ...$rest) {
    $trace = debug_backtrace();
    echo get_class($trace[0]['args'][0]), ':', count($trace[0]['args']), "\n";
}
snapshot_sensitive('example', extra:'value');
