#[test]
fn auto_script_settings() {
    super::Case::new(
        "ini/auto_script_settings.php",
        r#"<?php
foreach (['auto_prepend_file', 'auto_append_file'] as $name) {
    var_dump(ini_get($name), ini_get_all()[$name], ini_set($name, 'ignored.php'));
}

$hook = tempnam(sys_get_temp_dir(), 'auto_script_');
try {
    file_put_contents($hook, '<?php echo "auto script\n";');
    $command = escapeshellarg(PHP_BINARY) . ' -n -d ' . escapeshellarg("auto_prepend_file=$hook")
        . ' -d ' . escapeshellarg("auto_append_file=$hook");

    passthru($command . ' -r ' . escapeshellarg('echo "direct code\n";'), $status);
    var_dump($status);

    $code = 'var_dump(ini_get_all()["max_input_time"], ini_set("max_input_time", "1"));';
    passthru($command . ' -d max_input_time=42 -r ' . escapeshellarg($code), $status);
    var_dump($status);

    $process = proc_open($command, [0 => ['pipe', 'r'], 1 => ['pipe', 'w']], $pipes);
    fwrite($pipes[0], '<?php echo "stdin code\n";');
    fclose($pipes[0]);
    echo stream_get_contents($pipes[1]);
    fclose($pipes[1]);
    var_dump(proc_close($process));
} finally {
    unlink($hook);
}
"#,
    )
    .with_script()
    .check(
        r#"string(0) ""
array(3) {
  ["global_value"]=>
  NULL
  ["local_value"]=>
  NULL
  ["access"]=>
  int(6)
}
bool(false)
string(0) ""
array(3) {
  ["global_value"]=>
  NULL
  ["local_value"]=>
  NULL
  ["access"]=>
  int(6)
}
bool(false)
direct code
int(0)
array(3) {
  ["global_value"]=>
  string(2) "42"
  ["local_value"]=>
  string(2) "42"
  ["access"]=>
  int(6)
}
bool(false)
int(0)
auto script
stdin code
auto script
int(0)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn parse_ini_cfg_var_colon() {
    super::Case::new("ini/parse_ini_cfg_var_colon.php", r#"<?php
// ${name} in parse_ini_* reads PG(configuration_hash), so an unknown `-d`
// directive with colons expands even though ini_get is false.
$code = <<<'PHP'
var_dump(ini_get('INI:WITH:COLON'));
var_dump(get_cfg_var('INI:WITH:COLON'));
var_dump(parse_ini_string("a = \${INI:WITH:COLON:-}\nb = \${MISSING:COLON:-fallback}\n"));
PHP;
passthru(escapeshellarg(PHP_BINARY) . ' -n -d INI:WITH:COLON=ini_with_colon -r ' . escapeshellarg($code), $status);
exit($status);
?>
"#)
        .with_script()
        .check(r#"bool(false)
string(14) "ini_with_colon"
array(2) {
  ["a"]=>
  string(14) "ini_with_colon"
  ["b"]=>
  string(8) "fallback"
}
"#.as_bytes(), 0);
}
