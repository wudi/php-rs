<?php
$dir = sys_get_temp_dir();
$a = "$dir/php-rs-curl-multi-a.txt";
$b = "$dir/php-rs-curl-multi-b.txt";
foreach ([$a => "alpha\n", $b => "beta\n"] as $path => $body) {
    $fp = fopen($path, "w");
    fwrite($fp, $body);
    fclose($fp);
}

$m = curl_multi_init();
var_dump($m instanceof CurlMultiHandle);

$ha = curl_init("file://$a");
$hb = curl_init("file://$b");
curl_setopt($ha, CURLOPT_RETURNTRANSFER, true);
curl_setopt($hb, CURLOPT_RETURNTRANSFER, true);

echo curl_multi_add_handle($m, $ha), " ", curl_multi_add_handle($m, $hb), "\n";

// adding the same handle twice is an error, and it sticks
$dup = curl_multi_add_handle($m, $ha);
echo $dup, " ", curl_multi_errno($m), " ", curl_multi_strerror($dup), "\n";

$running = null;
do {
    echo curl_multi_exec($m, $running), " ";
} while ($running);
echo "\n";

$queued = null;
$seen = [];
while ($info = curl_multi_info_read($m, $queued)) {
    $seen[] = [$info["msg"], $info["result"], $queued];
}
sort($seen);
var_export($seen);
echo "\n";
// the queue is drained
var_dump(curl_multi_info_read($m));

var_export(curl_multi_getcontent($ha));
echo " ";
var_export(curl_multi_getcontent($hb));
echo "\n";

// the multi result is what curl_errno sees afterwards
echo curl_errno($ha), " ", curl_errno($hb), "\n";

// select on an idle multi returns immediately
echo curl_multi_select($m, 0.0) >= 0 ? "ready\n" : "stuck\n";

echo curl_multi_remove_handle($m, $ha), " ", curl_multi_errno($m), "\n";
// removing a handle that is not in the set
$gone = curl_multi_remove_handle($m, $ha);
echo $gone, " ", curl_multi_strerror($gone), "\n";

curl_multi_close($m);
// getcontent survives the close
var_export(curl_multi_getcontent($hb));
echo "\n";
