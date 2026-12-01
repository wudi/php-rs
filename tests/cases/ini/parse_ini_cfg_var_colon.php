<?php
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
