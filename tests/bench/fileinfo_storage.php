<?php
// iters: 20000; reuse a detector with named continuations and indirect output.
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-bench');
try {
    $rules = "0 string/b HEAD root\n>4 use deep\n0 string/b WRAP\n>4 indirect x nested: \n0 name deep\n";
    for ($level = 1; $level <= 24; ++$level) {
        $rules .= str_repeat('>', $level) . ($level - 1) . " byte =1 l$level\n";
    }
    file_put_contents($magic, $rules);
    $detector = new finfo(FILEINFO_NONE, $magic);
    $sample = 'WRAPHEAD' . str_repeat("\x01", 24);
    $expected = $detector->buffer($sample);
    $n = 20000;
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $value = $detector->buffer($sample);
    }
    $elapsed = hrtime(true) - $start;
    if ($value !== $expected) {
        throw new Exception('fileinfo output changed');
    }
    echo $elapsed / $n, "\n";
} finally {
    unlink($magic);
}
