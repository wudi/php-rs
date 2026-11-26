<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-format-bounds');
$oldTZ = getenv('TZ');
putenv('TZ=UTC');
try {
    foreach ([
        ['ubyte x value=[%u]', "\xff\0"],
        ['byte x value=[%d]', "\x80\0"],
        ['ulequad x value=[%llu]', pack('P', -1)],
        ['lequad x value=[%lld]', pack('P', PHP_INT_MIN)],
        ['ubyte x value=[%c]', "\0\0"],
        ['ubyte x value=[%c]', "\xff\0"],
        ['ledouble x value=[%.12g]', pack('e', -2.5)],
        ['string/b x value=[%8.3s]', "\x01abcdef\0ignored"],
    ] as [$rule, $sample]) {
        file_put_contents($magic, "0 $rule\n");
        foreach ([FILEINFO_NONE, FILEINFO_RAW] as $flags) {
            var_dump((new finfo($flags, $magic))->buffer($sample));
        }
    }
    file_put_contents($magic, "0 leqdate x date=[%s]\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    foreach ([-62198755200, -62167219200, 253402300799, 253402300800, PHP_INT_MIN] as $seconds) {
        var_dump($detector->buffer(pack('P', $seconds)));
    }
    ob_start();
    require __DIR__ . '/cdf_master_sat.php';
    ob_end_clean();
    $detector = new finfo();
    foreach ([116444736000000000, 132223104000000000, PHP_INT_MAX] as $ticks) {
        $properties = cdfSummary([10 => pack('VP', 0x40, $ticks)]);
        $directory = str_pad(cdfEntry("\x05SummaryInformation", 3, 512), 512, "\0");
        $sample = $header . $master . $table . $directory . str_pad($properties, 512, "\0");
        var_dump($detector->buffer($sample));
    }
} finally {
    unlink($magic);
    putenv($oldTZ === false ? 'TZ' : "TZ=$oldTZ");
}
