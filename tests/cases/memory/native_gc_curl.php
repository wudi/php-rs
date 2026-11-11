<?php
// requires: curl
function probe($name, $make) {
    gc_collect_cycles();
    $o = $make();
    $w = WeakReference::create($o);
    unset($o);
    echo $name, ': ', gc_collect_cycles(), ' ', $w->get() === null ? 'dead' : 'alive', "\n";
}
probe('private', function () {
    $c = curl_init(); curl_setopt($c, CURLOPT_PRIVATE, $c); return $c;
});
probe('callback', function () {
    $c = curl_init(); curl_setopt($c, CURLOPT_WRITEFUNCTION, function () use ($c) {}); return $c;
});
probe('multi', function () {
    $m = curl_multi_init(); $c = curl_init(); curl_multi_add_handle($m, $c);
    curl_setopt($c, CURLOPT_PRIVATE, $m); return $m;
});
// Reachability and duplicate edges: do not collect a live handle's callbacks.
$c = curl_init();
$o = new stdClass; $o->c = $c;
$f = function () use ($o) {};
curl_setopt($c, CURLOPT_WRITEFUNCTION, $f);
curl_setopt($c, CURLOPT_HEADERFUNCTION, $f);
$w = WeakReference::create($o);
unset($o, $f);
var_dump(gc_collect_cycles(), $w->get() !== null);
unset($c);
var_dump(gc_collect_cycles(), $w->get() === null);
