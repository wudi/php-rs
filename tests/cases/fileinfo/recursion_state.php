<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-recursion');
try {
    foreach ([3, 99, 100] as $depth) {
        $rules = "0 string/b NAME root\n>4 use hop0\n0 string/b WRAP\n>4 indirect x nested:\n0 string/b DATA leaf\n";
        for ($i = 0; $i < $depth; ++$i) {
            $rules .= "0 name hop$i\n";
            $rules .= $i + 1 < $depth ? '>0 use hop' . ($i + 1) . "\n" : ">0 string/b DATA end\n";
        }
        file_put_contents($magic, $rules);
        foreach ([FILEINFO_NONE, FILEINFO_CONTINUE] as $flags) {
            $detector = new finfo($flags, $magic);
            echo "depth=$depth flags=$flags\n";
            foreach (["NAMEDATA\x01", "DATA\x01", str_repeat('WRAP', 3) . "DATA\x01",
                str_repeat('WRAP', 51) . "DATA\x01", "DATA\x01"] as $sample) {
                var_dump($detector->buffer($sample));
            }
        }
    }
} finally { unlink($magic); }
