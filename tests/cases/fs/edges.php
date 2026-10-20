<?php
function show($l, $v) { echo $l, " => "; var_export($v); echo "\n"; }

$d = sys_get_temp_dir() . "/fsedges_" . getmypid();
mkdir($d);
chdir($d);
file_put_contents("$d/f.txt", "abcdefghij");

show("neg1", file_get_contents("f.txt", false, null, -3));
show("negall", file_get_contents("f.txt", false, null, -10));
show("negpast", @file_get_contents("f.txt", false, null, -11));
show("negofflen", file_get_contents("f.txt", false, null, -5, 2));
show("poslen", file_get_contents("f.txt", false, null, 2, 3));

$s = stat("f.txt");
echo "statkeys:";
foreach ($s as $k => $v) { echo " ", var_export($k, true); }
echo "\n";

$old = umask(0027);
mkdir("$d/sub");
show("mode", fileperms("$d/sub") & 0777);
mkdir("$d/sub2", 0700);
show("mode2", fileperms("$d/sub2") & 0777);
touch("$d/tf");
show("touchmode", fileperms("$d/tf") & 0777);
umask($old);

mkdir("$d/sd");
foreach (["b", "a", "A", "10", "2", ".hidden"] as $n) file_put_contents("$d/sd/$n", "");
show("scandir", scandir("$d/sd"));
show("scandirdesc", scandir("$d/sd", 1));

$ini = "[sec]\nname = \"hello world\"\nflag = true\nnum = 12\n; comment\nbare = value\n[sec2]\nx = 1\n";
show("ini", parse_ini_string($ini, true));
show("iniraw", parse_ini_string($ini, true, 1));
show("ininosec", parse_ini_string($ini));
show("words", parse_ini_string("a=on\nb=off\nc=yes\nd=no\ne=none\nf=null\n"));

show("globmiss", glob("no-such-*"));
show("globnocheck", glob("no-such-*", 16));
show("globhit", glob("f.*"));

symlink("$d/missing-target", "$d/dang");
show("dang", realpath("$d/dang"));
show("danglink", is_link("$d/dang"));

foreach (scandir("$d/sd") as $n) if ($n !== "." && $n !== "..") unlink("$d/sd/$n");
rmdir("$d/sd");
rmdir("$d/sub"); rmdir("$d/sub2");
unlink("$d/f.txt"); unlink("$d/tf"); unlink("$d/dang");
rmdir($d);
