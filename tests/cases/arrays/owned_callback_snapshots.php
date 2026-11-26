<?php
// compact's snapshot stays alive while a warning handler changes the input.
$present = 'first';
$tail = 'last';
$names = ['present', 'missing_snapshot_name', 'tail'];
set_error_handler(function () use (&$names) { $names = []; echo "compact warning\n"; return true; });
echo json_encode(compact($names)), ':', count($names), "\n";
restore_error_handler();

// Reference extraction keeps the original PHP reference after source release.
$anchor = 3;
$source = ['snapshot_ref' => &$anchor, 'snapshot_value' => ['nested' => 4]];
echo extract($source, EXTR_REFS), "\n";
unset($source);
$snapshot_ref = 8;
echo $anchor, ':', json_encode($snapshot_value), "\n";

// Object pointer walks retain holes and reference-valued properties.
class CallbackSnapshotProperties {
    public int $hole;
    public mixed $first = 'before';
    public mixed $last = 'tail';
}
$object = new CallbackSnapshotProperties;
$object->first =& $anchor;
$warnings = 0;
set_error_handler(function () use (&$warnings) { ++$warnings; return true; });
echo current($object), ':', key($object), ':', next($object), ':', key($object), ':', end($object), "\n";
restore_error_handler();
echo 'pointer warnings:', $warnings, "\n";

// Converted and referenced replacement snapshots keep their values and aliases.
$replacement = ['first' => &$anchor, 'hole' => 0, 'last' => 'replacement'];
unset($replacement['hole']);
$array = ['left', 'remove', 'right'];
echo json_encode(array_splice($array, 1, 1, $replacement)), ':', json_encode($array), "\n";
$anchor = 9;
echo json_encode($array), "\n";
$array = [1,2];
array_splice($array, 1, 0, (object)['a' => 'a', 'b' => 'b']);
echo json_encode($array), "\n";
