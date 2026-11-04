<?php
// mysqlnd_fill_stats_hash formats every counter with snprintf("%" PRIu64)
// and add_assoc_string_ex, so the values are decimal strings, not ints.
$s = mysqli_get_client_stats();
var_dump(is_array($s), count($s));
var_dump($s['bytes_sent'], $s['proto_binary_fetched_null']);
foreach ($s as $k => $v) {
    if (!is_string($v)) {
        printf("%s is %s\n", $k, gettype($v));
    }
}
$l = mysqli_init();
$c = mysqli_get_connection_stats($l);
var_dump($c === $s, $c['bytes_received']);
echo "done\n";
