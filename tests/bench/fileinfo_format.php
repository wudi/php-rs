<?php
// iters: 30000; date text, native float arguments and escaped string operands.
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-format-bench');
try {
    file_put_contents($magic, "0 string/b DATE\n>4 leqdate x date=%s\n0 string/b REAL\n>4 ledouble x float=%g\n0 string/b TEXT\n>4 string/b x text=%s\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    $samples = ['DATE' . pack('P', 253402300799), 'REAL' . pack('e', -2.5), 'TEXT' . "\x01a\tb\x1b"];
    $expected = ['date=Fri Dec 31 23:59:59 9999', 'float=-2.5', 'text=\001a\011b\033'];
    foreach ($samples as $index => $sample) {
        if ($detector->buffer($sample) !== $expected[$index]) {
            throw new Exception('unexpected formatted operand');
        }
    }
    $n = 10000;
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        foreach ($samples as $sample) $value = $detector->buffer($sample);
    }
    $elapsed = hrtime(true) - $start;
    if ($value !== $expected[2]) throw new Exception('formatted operand output changed');
    echo $elapsed / ($n * count($samples)), "\n";
} finally { unlink($magic); }
