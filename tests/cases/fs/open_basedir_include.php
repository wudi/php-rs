<?php
// realpath() and include/require check the resolved path. A symlink inside
// the basedir whose target is outside is rejected, and a missing outside
// path warns with the path as written.
$base = getcwd() . "/php_rs_ob_inc";
@mkdir("$base/ok", 0777, true);
@mkdir("$base/bad", 0777, true);
file_put_contents("$base/ok/in.php", "<?php echo \"IN\\n\";");
file_put_contents("$base/ok/in2.php", "<?php echo \"IN2\\n\";");
file_put_contents("$base/bad/out.php", "<?php echo \"OUT\\n\";");
@unlink("$base/ok/link.php");
symlink("$base/bad/out.php", "$base/ok/link.php");
ini_set("open_basedir", "$base/ok");

echo "-- realpath bad --\n";
var_dump(realpath("$base/bad/out.php"));
echo "-- realpath link --\n";
var_dump(realpath("$base/ok/link.php"));
echo "-- realpath ok --\n";
var_dump(realpath("$base/ok/in.php") === "$base/ok/in.php" || is_string(realpath("$base/ok/in.php")));
echo "-- realpath missing bad --\n";
var_dump(realpath("$base/bad/missing.php"));
echo "-- realpath missing ok --\n";
var_dump(realpath("$base/ok/missing.php"));

echo "-- include bad --\n";
var_dump(include "$base/bad/out.php");
echo "-- include link --\n";
var_dump(include "$base/ok/link.php");
echo "-- include missing bad --\n";
var_dump(include "$base/bad/missing.php");
echo "-- include missing ok --\n";
var_dump(include "$base/ok/missing.php");
echo "-- include ok --\n";
var_dump(include "$base/ok/in.php");
echo "-- include_once ok --\n";
var_dump(include_once "$base/ok/in.php");
echo "-- include_once bad --\n";
var_dump(include_once "$base/bad/out.php");
var_dump(include_once "$base/bad/out.php");
echo "-- file bad --\n";
var_dump(include "file://$base/bad/out.php");
echo "-- file missing --\n";
var_dump(include "file://$base/bad/missing.php");
echo "-- file ok --\n";
var_dump(include "file://$base/ok/in2.php");
chdir("$base/ok");
echo "-- rel --\n";
var_dump(include "../bad/out.php");
echo "-- rel missing --\n";
var_dump(include "../bad/missing.php");
echo "-- require --\n";
try {
    var_dump(require "$base/bad/out.php");
} catch (Error $e) {
    echo "caught\n";
}
