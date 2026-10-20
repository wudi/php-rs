<?php
// no network: file:// on a file this script creates, plus a callback that aborts
$f = sys_get_temp_dir() . "/php-rs-curl-cb.txt";
$fp = fopen($f, "w");
fwrite($fp, "hello world");
fclose($fp);

// a write callback sees the body; a short return aborts the transfer
$seen = "";
$c = curl_init("file://$f");
curl_setopt($c, CURLOPT_WRITEFUNCTION, function ($ch, $chunk) use (&$seen) {
    $seen .= $chunk;
    return strlen($chunk);
});
var_dump(curl_exec($c));
echo $seen, " ", curl_errno($c), "\n";

$bad = curl_init("file://$f");
curl_setopt($bad, CURLOPT_WRITEFUNCTION, function ($ch, $chunk) {
    return 0;
});
var_dump(curl_exec($bad));
echo curl_errno($bad), " ", var_export(curl_error($bad), true), "\n";

// the header callback receives each header line and accepts it
$headers = [];
$h = curl_init("file://$f");
curl_setopt($h, CURLOPT_HEADERFUNCTION, function ($ch, $line) use (&$headers) {
    $headers[] = trim($line);
    return strlen($line);
});
curl_setopt($h, CURLOPT_WRITEFUNCTION, function ($ch, $chunk) {
    return strlen($chunk);
});
var_dump(curl_exec($h));
sort($headers);
foreach ($headers as $line) {
    // Last-Modified carries the file's mtime, which differs per run
    if (str_starts_with($line, "Last-Modified:")) continue;
    echo "hdr: ", $line === "" ? "(empty)" : $line, "\n";
}
// a header callback returning the wrong length aborts before the body
$hb = curl_init("file://$f");
curl_setopt($hb, CURLOPT_HEADERFUNCTION, function ($ch, $line) {
    return 0;
});
curl_setopt($hb, CURLOPT_WRITEFUNCTION, function ($ch, $chunk) {
    echo "body reached\n";
    return strlen($chunk);
});
var_dump(curl_exec($hb));
echo curl_errno($hb), " ", var_export(curl_error($hb), true), "\n";

// CURLOPT_FILE writes the body to a stream
$out = sys_get_temp_dir() . "/php-rs-curl-out.txt";
$of = fopen($out, "w");
$file = curl_init("file://$f");
curl_setopt($file, CURLOPT_FILE, $of);
var_dump(curl_exec($file));
fflush($of);
$rf = fopen($out, "r");
echo fread($rf, 100), "\n";

// a read-only handle is rejected
$ro = fopen($out, "r");
try {
    curl_setopt(curl_init(), CURLOPT_FILE, $ro);
    echo "accepted\n";
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
// and so is something that is not a stream at all
try {
    curl_setopt(curl_init(), CURLOPT_FILE, 1);
    echo "accepted\n";
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// a copy keeps the URL and options and transfers on its own
$copy = curl_copy_handle($c);
var_export(curl_exec($copy));
echo " ", curl_errno($copy), "\n";
curl_setopt($c, CURLOPT_URL, "file:///no/such/curl-copy");
var_dump(curl_exec($copy));
