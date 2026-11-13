<?php
function magicWord(int $value, bool $bigEndian): string
{
    return pack($bigEndian ? 'N' : 'V', $value);
}

function magicRecord(bool $bigEndian): string
{
    $record = str_repeat("\0", 432);
    $record[2] = "\x20"; // Binary rule.
    $record[4] = '=';
    $record[6] = "\x04"; // Native-order long.
    $record = substr_replace($record, magicWord(2, $bigEndian), 12, 4);
    $record = substr_replace($record, pack($bigEndian ? 'J' : 'P', 0x12345678), 32, 8);
    $record = substr_replace($record, 'compiled rule', 160, 13);
    return substr_replace($record, 'application/x-compiled-test', 224, 27);
}

$path = tempnam(sys_get_temp_dir(), 'finfo-mgc');
try {
    foreach ([false, true] as $bigEndian) {
        $header = pack($bigEndian ? 'N4' : 'V4', 0xf11e041c, 19, 1, 0);
        $data = str_pad($header, 432, "\0") . magicRecord($bigEndian);
        file_put_contents($path, $data);
        foreach ([FILEINFO_NONE, FILEINFO_MIME_TYPE] as $flags) {
            $detector = new finfo($flags, $path);
            var_dump($detector->buffer("AB" . pack('L', 0x12345678)));
            var_dump($detector->buffer("AB" . pack('L', 0x12345679)));
        }
    }
} finally {
    unlink($path);
}
