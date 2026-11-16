<?php
// proc_open converts values to strings, then omits empty values entirely.
putenv('PHP_RS_ENV_INHERITED=parent');
$code = 'foreach (["PHP_RS_ENV_INHERITED", "PHP_RS_ENV_EMPTY", "PHP_RS_ENV_NULL", "PHP_RS_ENV_FALSE", "PHP_RS_ENV_ZERO", "PHP_RS_ENV_TEXT"] as $name) { var_dump(getenv($name)); }';
$env = [
    'PHP_RS_ENV_INHERITED' => '',
    'PHP_RS_ENV_EMPTY' => '',
    'PHP_RS_ENV_NULL' => null,
    'PHP_RS_ENV_FALSE' => false,
    'PHP_RS_ENV_ZERO' => 0,
    'PHP_RS_ENV_TEXT' => 'value',
];
foreach ([
    [PHP_BINARY, '-n', '-r', $code],
    escapeshellarg(PHP_BINARY) . ' -n -r ' . escapeshellarg($code),
] as $command) {
    $process = proc_open($command, [1 => ['pipe', 'w']], $pipes, null, $env);
    echo stream_get_contents($pipes[1]);
    fclose($pipes[1]);
    var_dump(proc_close($process));
}
// The explicit environment replaces inheritance without changing the parent.
var_dump(getenv('PHP_RS_ENV_INHERITED'));

// Symfony Process passes complete environment entries as a list.
$command = [PHP_BINARY, '-n', '-r', 'var_dump(getenv("PHP_RS_ENV_TEXT"), getenv("PHP_RS_ENV_EMPTY"), getenv("PHP_RS_ENV_ZERO"));'];
$env = ['PHP_RS_ENV_TEXT=value=with=equals', 'PHP_RS_ENV_EMPTY=', '' => 'PHP_RS_ENV_ZERO=0'];
$process = proc_open($command, [1 => ['pipe', 'w']], $pipes, null, $env);
echo stream_get_contents($pipes[1]);
fclose($pipes[1]);
var_dump(proc_close($process));
