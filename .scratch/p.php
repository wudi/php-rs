<?php
function probe($label, $fn) {
  $before = array_keys(get_resources());
  $fn();
  $after = array_keys(get_resources());
  echo $label, ": before=", json_encode($before), " after=", json_encode($after), "\n";
}
probe("scandir", fn() => scandir("."));
probe("fopen", fn() => fopen(__FILE__, "r"));
probe("scandir2", fn() => scandir("."));
probe("fopen2", fn() => fopen(__FILE__, "r"));
probe("opendir", fn() => opendir("."));
probe("fopen3", fn() => fopen(__FILE__, "r"));
