<?php
// iters: 100; read a tail beyond the 7 MiB front window through one detector.
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-tail-bench');
$file = tempnam(sys_get_temp_dir(), 'fileinfo-tail-data');
try {
    file_put_contents($magic, "-10 search/16/b ABC tail=%s\n");
    $stream = fopen($file, 'wb');
    fseek($stream, 7 * 1024 * 1024 + 22);
    fwrite($stream, "xxABCTAIL\x01");
    fclose($stream);
    $detector = new finfo(FILEINFO_RAW, $magic);
    if ($detector->file($file) !== 'tail=xxABCTAI') {
        throw new Exception('unexpected tail view');
    }
    $n = 100;
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $value = $detector->file($file);
    }
    $elapsed = hrtime(true) - $start;
    if ($value !== 'tail=xxABCTAI') {
        throw new Exception('fileinfo tail output changed');
    }
    echo $elapsed / $n, "\n";
} finally {
    unlink($magic);
    unlink($file);
}
