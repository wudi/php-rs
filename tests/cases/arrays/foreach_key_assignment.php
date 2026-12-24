<?php
// Exercise the key assignment after a hot by-value fetch.
function keyed_scan($items, $stop = null) {
    $key = 'initial';
    $value = null;
    $seen = [];
    foreach ($items as $key => $value) {
        $seen[] = [$key, $value];
        if ($key === $stop) break;
    }
    return [$seen, $key, $value];
}

function same_slot($items) {
    $seen = [];
    foreach ($items as $both => $both) $seen[] = $both;
    return $seen;
}

function linked_key($items, &$target) {
    $seen = [];
    foreach ($items as $target => $value) $seen[] = [$target, $value];
    return $seen;
}

function edit_during_scan($items, &$source) {
    $seen = [];
    foreach ($items as $key => $value) {
        $seen[] = [$key, $value];
        unset($items[$key]);
        $items[] = 'later';
        ++$source;
    }
    return $seen;
}

class KeyObserver {
    public function __construct(private $read) {}
    public function __destruct() { ($this->read)(); }
}

function overwrite_value($items, $observe) {
    $key = 42;
    if ($observe) {
        $value = new KeyObserver(static function () use (&$key) {
            echo "value released at $key\n";
        });
    }
    foreach ($items as $key => $value) {
        if ($observe) echo "$key=$value\n";
    }
}

$packed = [10, 20, 30, 40];
unset($packed[1]);
$hash = [-5 => 1, 'gone' => 2, "a\0b" => 3, 100 => 4, '09' => 5];
unset($hash['gone']);
for ($i = 0; $i < 300; ++$i) {
    $input = $i % 2 ? $packed : $hash;
    keyed_scan($input);
    same_slot($input);
    linked_key($input, $out);
    $n = 1;
    edit_during_scan($input, $n);
    overwrite_value($input, false);
}
var_dump(keyed_scan([]), keyed_scan($packed), keyed_scan($hash, "a\0b"));
var_dump(same_slot($hash), linked_key($hash, $out), $out);
overwrite_value($hash, true);

$n = 20;
$hash['ref'] =& $n;
$hash[-7] = 'end';
array_filter($hash, static fn($key) => true, ARRAY_FILTER_USE_KEY);
var_dump(edit_during_scan($hash, $n), $n, keyed_scan($hash));
