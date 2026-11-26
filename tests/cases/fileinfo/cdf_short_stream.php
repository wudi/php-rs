<?php
function cdfMiniEntry(string $name, int $kind, int $sector, int $size): string {
    $encoded = '';
    foreach (str_split($name) as $byte) $encoded .= $byte . "\0";
    return str_pad($encoded, 64, "\0") . pack('vCC', strlen($encoded) + 2, $kind, 1)
        . str_repeat("\0", 48) . pack('V3', $sector, $size, 0);
}
function cdfMiniSample(int $sector, int $rootSize, bool $cycle = false): string {
    $header = "\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1" . str_repeat("\0", 16)
        . pack('v5', 0x3e, 3, 0xfffe, 9, 6) . str_repeat("\0", 10)
        . pack('V8', 1, 1, 0, 4096, 3, 1, -2, 0)
        . pack('V', 0) . str_repeat(pack('V', -1), 108);
    $table = pack('V4', -3, -2, -2, -2) . str_repeat(pack('V', -1), 124);
    $directory = cdfMiniEntry('Root Entry', 5, 2, $rootSize)
        . cdfMiniEntry('FileHeader', 2, $sector, 17);
    $mini = str_pad('HWP Document File', 512, "\0");
    $shortTable = pack('V', $cycle ? 0 : -2) . str_repeat(pack('V', -1), 127);
    return $header . $table . str_pad($directory, 512, "\0") . $mini . $shortTable;
}
$file = tempnam(sys_get_temp_dir(), 'finfo-mini');
try {
    foreach ([[0, 512, false], [8, 512, false], [0, 0, false], [0, 512, true]] as $args) {
        $sample = cdfMiniSample(...$args);
        file_put_contents($file, $sample);
        foreach ([FILEINFO_NONE, FILEINFO_MIME_TYPE] as $flags) {
            $detector = new finfo($flags);
            var_dump($detector->buffer($sample), $detector->file($file));
        }
    }
} finally { unlink($file); }
