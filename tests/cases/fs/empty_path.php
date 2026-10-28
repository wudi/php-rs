<?php
// An empty path must reach the syscalls as "" (ENOENT), never as the cwd:
// chmod("")/mkdir("")/touch("") used to hit the current directory. realpath()
// is the one exception (VCWD_REALPATH resolves "" to the cwd).
$d = sys_get_temp_dir() . "/fsprobe_empty_" . getmypid() . "_" . mt_rand();
@mkdir($d);
chdir($d);
file_put_contents("f.txt", "x");
function show($l, $v) {
    echo $l, " => "; var_export($v); echo "\n";
}

show("realpath-is-cwd", realpath("") === getcwd());
show("glob", glob(""));
show("opendir", opendir(""));
show("disk_free_space", disk_free_space(""));
show("rmdir", rmdir(""));
show("mkdir", mkdir(""));
show("chmod", chmod("", 0755));
show("chmod-null", chmod(null, null));
show("chown", chown("", 0));
show("touch", touch(""));
show("is_dir", is_dir(""));
show("file_exists", file_exists(""));
show("filesize", filesize(""));
show("lstat", lstat(""));
show("stat", stat(""));
show("unlink", unlink(""));

// the cwd itself must be untouched by all of the above
show("mode", decoct(fileperms(".") & 0777));
show("intact", is_dir(getcwd()) && file_get_contents("f.txt") === "x");

unlink("f.txt");
chdir("/");
@rmdir($d);
