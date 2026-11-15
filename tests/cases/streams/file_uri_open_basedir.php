<?php
ini_set('open_basedir', __DIR__);

var_dump(file_get_contents('file://' . __FILE__) === file_get_contents(__FILE__));
var_dump(file_get_contents('file://' . dirname(__DIR__) . '/strings/builtins.php'));
var_dump(file_get_contents('file://' . __DIR__ . '/missing-file-uri-fixture'));
