<?php
$stream = tmpfile();
$prefix = str_repeat('prefix', 2500);
$payload = str_repeat('payload', 4000);
var_dump(fwrite($stream, $prefix . $payload));

$meta = stream_get_meta_data($stream);
$path = $meta['uri'];
var_dump($meta['wrapper_type'], $meta['mode'], is_writable($path));
file_put_contents($path, 'tail', FILE_APPEND);
var_dump(fseek($stream, strlen($prefix)));
var_dump(fread($stream, strlen($payload)) === $payload, ftell($stream));
var_dump(fread($stream, 4));
fclose($stream);
var_dump(file_exists($path));

$stream = tmpfile();
$path = stream_get_meta_data($stream)['uri'];
unset($stream);
var_dump(file_exists($path));
