<?php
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
