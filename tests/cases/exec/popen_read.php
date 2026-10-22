<?php
// popen() read mode: the handle is a normal stream resource (file.c:774).
var_dump(function_exists("popen"), function_exists("pclose"));

$h = popen("echo hi", "r");
var_dump($h);
var_dump(fgets($h));
var_dump(feof($h));
var_dump(fgets($h));
var_dump(feof($h));
var_dump(pclose($h));

$h = popen("printf 'a\nb\nc\n'", "r");
var_dump(stream_get_contents($h));
var_dump(pclose($h));

// pclose() reports WEXITSTATUS (plain_wrapper.c:535)
$h = popen("exit 3", "r");
var_dump(pclose($h));

$h = popen("nonexistentcmd_php_rs", "r");
var_dump(stream_get_contents($h));
var_dump(pclose($h));
