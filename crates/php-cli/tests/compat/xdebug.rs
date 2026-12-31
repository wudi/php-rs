#[cfg(feature = "ext-xdebug")]
#[test]
fn line_coverage() {
    super::Case::new(
        "xdebug/line_coverage.php",
        r#"<?php
// requires: xdebug

if (!in_array('coverage', xdebug_info('mode'), true)) {
    echo "Enable XDEBUG_MODE=coverage to exercise line coverage.\n";
    return;
}

function xdebug_branch($takeFirst)
{
    if ($takeFirst) {
        return 1;
    }
    return 2;
}

$firstReturn = (new ReflectionFunction('xdebug_branch'))->getStartLine() + 3;
$secondReturn = $firstReturn + 2;
header('X-Example: before');
header('X-Example: after');
$started = xdebug_start_code_coverage();
xdebug_branch(true);
$running = xdebug_code_coverage_started();
$stopped = xdebug_stop_code_coverage(false);
$lines = xdebug_get_code_coverage()[__FILE__];

var_dump($started, $running, $stopped, xdebug_code_coverage_started());
var_dump($lines[$firstReturn], isset($lines[$secondReturn]));
var_dump(xdebug_get_headers());

xdebug_start_code_coverage(XDEBUG_CC_UNUSED);
xdebug_branch(false);
$lines = xdebug_get_code_coverage()[__FILE__];
xdebug_stop_code_coverage();
var_dump($lines[$firstReturn], $lines[$secondReturn]);
var_dump(xdebug_get_code_coverage());
"#,
    )
    .with_script()
    .env("XDEBUG_MODE", "coverage")
    .check(
        r#"bool(true)
bool(true)
bool(true)
bool(false)
int(1)
bool(false)
array(2) {
  [0]=>
  string(16) "X-Example: after"
  [1]=>
  string(38) "Content-type: text/html; charset=UTF-8"
}
int(1)
int(1)
array(0) {
}
"#
        .as_bytes(),
        0,
    );
}
