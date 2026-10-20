<?php
// no network: everything goes through file:// on a file this script creates
$f = sys_get_temp_dir() . "/php-rs-curl-basic.txt";
$fp = fopen($f, "w");
fwrite($fp, "hello\n");
fclose($fp);

var_dump(extension_loaded("curl"));
$v = curl_version();
echo isset($v["version"]), " ", isset($v["ssl_version"]), " ", $v["version_number"] > 0, "\n";

echo curl_strerror(CURLE_URL_MALFORMAT), "\n";
echo curl_strerror(0), "\n";

$c = curl_init("file://$f");
var_dump($c instanceof CurlHandle);
curl_setopt($c, CURLOPT_RETURNTRANSFER, true);
var_export(curl_exec($c));
echo "\n", curl_errno($c), " ", var_export(curl_error($c), true), "\n";

// a missing file: the error buffer text, not curl_easy_strerror
$bad = curl_init("file:///no/such/curl-file");
curl_setopt($bad, CURLOPT_RETURNTRANSFER, true);
var_dump(curl_exec($bad));
echo curl_errno($bad), " ", var_export(curl_error($bad), true), "\n";

// reset drops the URL; the error text depends on the MAXREDIRS default
curl_reset($c);
var_dump(curl_exec($c));
echo curl_errno($c), " ", var_export(curl_error($c), true), "\n";

// curl_setopt_array
curl_setopt_array($c, [CURLOPT_URL => "file://$f", CURLOPT_RETURNTRANSFER => true]);
var_export(curl_exec($c));
echo "\n";

// escape round trip
$esc = curl_escape($c, "a b/c");
echo $esc, " ", curl_unescape($c, $esc), "\n";

// stable getinfo keys only; the time and speed ones change every run
foreach (curl_getinfo($c) as $k => $v) {
    // `url` holds the temp path, which differs between machines
    if ($k === "url" || str_contains($k, "time") || str_contains($k, "speed")) continue;
    echo $k, "=", var_export($v, true), "\n";
}

// a single option: a null libcurl string is false here, unlike the array form
var_export(curl_getinfo($c, CURLINFO_REDIRECT_URL));
echo "\n";
var_export(curl_getinfo($c, CURLINFO_SCHEME));
echo "\n";

// curl_close is a deprecated no-op since 8.0
curl_close($c);
var_export(curl_exec($c));
echo "\n";

// CurlHandle rejects dynamic properties
try {
    $c->x = 1;
    echo "set\n";
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
