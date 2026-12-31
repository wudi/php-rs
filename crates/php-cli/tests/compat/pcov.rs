#[cfg(feature = "ext-pcov")]
#[test]
fn line_coverage() {
    super::Case::new("pcov/line_coverage.php", r#"<?php
// requires: pcov

function pcov_branch($takeFirst)
{
    if ($takeFirst) {
        return 1;
    }
    return 2;
    echo "unreachable\n";
}

$firstReturn = (new ReflectionFunction('pcov_branch'))->getStartLine() + 3;
$secondReturn = $firstReturn + 2;
$loopBody = __LINE__ + 3;
\pcov\start();
for ($i = 0; $i < 20; $i++) {
    $i * 2;
}
pcov_branch(true);
\pcov\stop();

var_dump(\pcov\waiting() === [__FILE__]);
$coverage = \pcov\collect(\pcov\inclusive, [__FILE__])[__FILE__];
var_dump($coverage[$firstReturn], $coverage[$secondReturn]);
var_dump(isset($coverage[$secondReturn + 1]), $coverage[$loopBody]);
var_dump(\pcov\collect());
\pcov\clear();
var_dump(\pcov\waiting());

\pcov\start();
pcov_branch(false);
\pcov\stop();
$coverage = \pcov\collect(\pcov\exclusive, [__FILE__ . '.other'])[__FILE__];
var_dump($coverage[$firstReturn], $coverage[$secondReturn]);
"#)
        .with_script()
        .check(b"bool(true)\nint(1)\nint(-1)\nbool(false)\nint(1)\narray(0) {\n}\narray(0) {\n}\nint(-1)\nint(1)\n", 0);
}
