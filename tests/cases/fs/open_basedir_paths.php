<?php
// open_basedir reports expanded paths for link targets, drops glob matches
// silently, and checks error_log at ini_set()/error_log() time.
$base = getcwd() . "/php_rs_ob_paths";
@mkdir("$base/ok", 0777, true);
@mkdir("$base/bad", 0777, true);
ini_set('open_basedir', "$base/ok");

var_dump(symlink("$base/bad/bad.txt", "$base/ok/s1.txt"));
var_dump(link("$base/bad/bad.txt", "$base/ok/l1.txt"));

var_dump(glob("$base/*"));
var_dump(glob("$base/bad/*"));

var_dump(opendir("$base/bad"));
var_dump(scandir("$base/bad"));

var_dump(ini_set('error_log', 'syslog'));
var_dump(ini_set('error_log', "$base/bad/bad.txt"));
var_dump(error_log("x", 3, "$base/bad/bad.txt"));

@rmdir("$base/ok");
@rmdir("$base/bad");
@rmdir($base);
