<?php
$path = __DIR__ . '/standard_browscap_fixture.ini';
file_put_contents($path, <<<'INI'
[*]
Browser=Fallback
Frames=yes
[Example*]
Parent=*
Browser=Example
Version=1
[Example+?]
Parent=Example*
Version=2
INI);
$code = <<<'PHP'
foreach (["Example+A", "ExampleXYZ", "unknown"] as $agent) {
    var_dump(get_browser($agent, true));
}
$_SERVER['HTTP_USER_AGENT'] = 'Example+A';
var_dump(get_browser(null, true)['version']);
PHP;
passthru(escapeshellarg(PHP_BINARY) . ' -n -d ' . escapeshellarg('browscap=' . $path) . ' -r ' . escapeshellarg($code));
unlink($path);
