<?php
// requires: curl
$stream = fopen('php://temp', 'w+b');
$handle = curl_init('file://' . __FILE__);
curl_setopt($handle, CURLOPT_RETURNTRANSFER, true);
curl_setopt($handle, CURLOPT_VERBOSE, true);
var_dump(curl_setopt($handle, CURLOPT_STDERR, $stream));
$copy = curl_copy_handle($handle);
curl_setopt($handle, CURLOPT_STDERR, null);
unset($handle);
var_dump(curl_exec($copy) === file_get_contents(__FILE__));
rewind($stream);
var_dump(stream_get_contents($stream) !== '');
