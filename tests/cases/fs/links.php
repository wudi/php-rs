<?php
// symlink()/link() expand both paths the way link.c does; the probe dir is
// unique per run and masked out of the output.
$d = sys_get_temp_dir() . "/fsprobe_links_" . getmypid() . "_" . mt_rand();
@mkdir($d);
@mkdir("$d/sub");
file_put_contents("$d/f.txt", "hi");
chdir($d);
function show($l, $v) {
    global $d;
    if (is_string($v)) { $v = str_replace($d, 'PROBE', $v); }
    echo $l, " => "; var_export($v); echo "\n";
}

// a dangling target: the expansion of a nonexistent tail succeeds, so the link
// is created and stores the target verbatim
show("dang", symlink("$d/missing", "$d/dang"));
show("dang-target", readlink("$d/dang") === "$d/missing");
show("dang-realpath", realpath("$d/dang"));

// relative target
show("rel", symlink("f.txt", "$d/rel"));
show("rel-read", readlink("$d/rel"));
show("rel-realpath", realpath("$d/rel") === realpath("$d/f.txt"));

// a nonexistent parent directory in the link path fails
show("noparent", symlink("f.txt", "$d/nodir/x"));

// an empty target fails
show("empty", symlink("", "$d/e"));

// a trailing slash on an existing file is not a directory
show("trailslash", symlink("f.txt/", "$d/ts"));

// a missing component before `..` is popped again, so this succeeds
show("dotdot", symlink("nope/../f.txt", "$d/dd"));
show("dotdot-read", readlink("$d/dd"));

// hard links need the target to exist
show("hard", link("$d/f.txt", "$d/h.txt"));
show("hard-same", file_get_contents("$d/h.txt"));
show("hard-missing", link("$d/nope", "$d/h2.txt"));

array_map('unlink', glob("$d/{dang,rel,dd,h.txt}", GLOB_BRACE));
@unlink("$d/f.txt"); @rmdir("$d/sub"); @rmdir($d);
