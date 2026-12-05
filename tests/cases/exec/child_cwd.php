<?php
$cwd = getcwd();
$dir = tempnam(sys_get_temp_dir(), 'child_cwd_');
unlink($dir);
mkdir($dir);
try {
    chdir($dir);
    var_dump(trim(shell_exec('pwd -P')) === getcwd());
    var_dump(exec('pwd -P') === getcwd());

    $process = proc_open(['pwd', '-P'], [1 => ['pipe', 'w']], $pipes);
    var_dump(trim(stream_get_contents($pipes[1])) === getcwd());
    fclose($pipes[1]);
    var_dump(proc_close($process));
} finally {
    chdir($cwd);
    rmdir($dir);
}
