<?php
// no network: file:// uploads through a temp file, share handles, and the
// option-validation paths
$src = sys_get_temp_dir() . "/php-rs-curl-upload-src.txt";
$dst = sys_get_temp_dir() . "/php-rs-curl-upload-dst.txt";
file_put_contents($src, "uploaded body");

// CURLFile: the constructor fills name/mime/postname only when given
$f = new CURLFile($src, "text/plain", "posted.txt");
var_dump($f->getFilename(), $f->getMimeType(), $f->getPostFilename());
$f2 = curl_file_create($src);
var_dump($f2->getFilename(), $f2->getMimeType(), var_export($f2->getPostFilename(), true));
$f2->setMimeType("text/x-test");
$f2->setPostFilename("renamed.txt");
var_dump($f2->getMimeType(), $f2->getPostFilename());

// an upload through CURLOPT_INFILE drives the read callback (its $fp argument)
$in = fopen($src, "r");
$c = curl_init("file://$dst");
curl_setopt($c, CURLOPT_UPLOAD, true);
curl_setopt($c, CURLOPT_INFILE, $in);
$chunks = "";
curl_setopt($c, CURLOPT_READFUNCTION, function ($ch, $fp, $len) use (&$chunks) {
    $data = fread($fp, $len);
    $chunks .= $data;
    return $data;
});
var_dump(curl_exec($c));
echo strlen($chunks) > 0 ? "read something\n" : "read nothing\n";

// copy/clone keep the POSTFIELDS mime and the private data
$p = curl_init();
curl_setopt($p, CURLOPT_PRIVATE, ["k" => "v"]);
var_dump(curl_getinfo($p, CURLINFO_PRIVATE));
$pq = curl_copy_handle($p);
var_dump(curl_getinfo($pq, CURLINFO_PRIVATE));
var_dump((int) $p > 0);
$cl = clone $p;
var_dump(curl_getinfo($cl, CURLINFO_PRIVATE));

// share handles
$sh = curl_share_init();
var_dump($sh instanceof CurlShareHandle);
var_dump(curl_share_setopt($sh, CURLSHOPT_SHARE, CURL_LOCK_DATA_DNS));
var_dump(curl_share_errno($sh), curl_share_strerror(0));
try {
    curl_share_setopt($sh, -1, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(curl_share_errno($sh), curl_share_strerror(curl_share_errno($sh)));
var_dump(curl_share_close($sh) === null);
$ps = curl_share_init_persistent([CURL_LOCK_DATA_DNS, CURL_LOCK_DATA_CONNECT]);
var_dump($ps->options);
try {
    curl_share_setopt($ps, CURLSHOPT_SHARE, CURL_LOCK_DATA_DNS);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
foreach ([[], [CURL_LOCK_DATA_COOKIE], [30]] as $opts) {
    try {
        curl_share_init_persistent($opts);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}

// direct construction is refused
foreach (["CurlHandle", "CurlMultiHandle", "CurlShareHandle", "CurlSharePersistentHandle"] as $cls) {
    try {
        new $cls();
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}

// multi handles
$mh = curl_multi_init();
$e1 = curl_init("file://$src");
curl_setopt($e1, CURLOPT_RETURNTRANSFER, true);
var_dump(curl_multi_add_handle($mh, $e1));
var_dump(count(curl_multi_get_handles($mh)));
$running = 0;
do {
    $rc = curl_multi_exec($mh, $running);
} while ($running > 0);
var_dump($rc, $running);
var_dump(strlen(curl_multi_getcontent($e1)));
var_dump(curl_multi_remove_handle($mh, $e1));
var_dump(count(curl_multi_get_handles($mh)));
var_dump(curl_multi_errno($mh), curl_multi_strerror(0));
var_dump(curl_multi_setopt($mh, CURLMOPT_MAXCONNECTS, 10));
try {
    curl_multi_setopt($mh, -1, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(curl_multi_errno($mh), curl_multi_strerror(curl_multi_errno($mh)));

// protocol option validation under open_basedir is exercised by the PHPT
// suite; here just the accepted form
$pv = curl_init();
var_dump(curl_setopt($pv, CURLOPT_PROTOCOLS_STR, "http,https"));

// a callback option must be callable
try {
    curl_setopt($pv, CURLOPT_WRITEFUNCTION, "no_such_function");
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    curl_setopt_array($pv, [CURLOPT_XFERINFOFUNCTION => "no_such_function"]);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// CURLINFO_HEADER_OUT is also a setopt option
var_dump(curl_setopt($pv, CURLINFO_HEADER_OUT, true));

@unlink($dst);
