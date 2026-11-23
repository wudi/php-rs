<?php
// Freeing objects before any WeakMap exists must not skip the notify once a
// WeakMap is created later: the map's entry has to disappear when its key dies.
class K {}
$early = new K;
unset($early);
$map = new WeakMap;
$k = new K;
$map[$k] = 'v';
echo count($map), "\n";
unset($k);
echo count($map), "\n";
$j = new K;
$map[$j] = 'w';
echo count($map), "\n";
unset($map);
echo "done\n";
