<?php
// Both compiled sets, mixed string/numeric endian fields, and independent owners.
function dbRecord(bool $big, int $level, int $kind, int $offset, string $value,
                  string $description, bool $numeric = false): string {
    $record = str_repeat("\0", 432);
    $record = substr_replace($record, pack($big ? 'n' : 'v', $level), 0, 2);
    $record[2] = "\x20";
    $record[4] = '=';
    $record[5] = chr(strlen($value));
    $record[6] = chr($kind);
    $record = substr_replace($record, pack($big ? 'N' : 'V', $offset), 12, 4);
    $operand = $numeric ? pack($big ? 'J' : 'P', 0x01020304) : $value;
    $record = substr_replace($record, $operand, 32, strlen($operand));
    return substr_replace($record, $description, 160, strlen($description));
}
function dbImage(bool $big, string $description): string {
    return str_pad(pack($big ? 'N4' : 'V4', 0xf11e041c, 19, 2, 2), 432, "\0")
        . dbRecord($big, 0, 5, 0, 'HEAD', $description)
        . dbRecord($big, 1, 46, 4, 'detail', '')
        . dbRecord($big, 0, 45, 0, 'detail', '')
        . dbRecord($big, 1, 8, 0, '', 'word %x', true);
}
$path = tempnam(sys_get_temp_dir(), 'finfo-owner-db');
try {
    foreach ([false, true] as $big) {
        file_put_contents($path, dbImage($big, 'original'));
        $old = new finfo(FILEINFO_NONE, $path);
        file_put_contents($path, dbImage($big, 'replacement'));
        $new = new finfo(FILEINFO_NONE, $path);
        foreach ([$old, $new] as $detector) {
            var_dump($detector->buffer('HEAD' . pack('N', 0x01020304)));
            var_dump($detector->buffer('HEAD' . pack('N', 0x01020305)));
        }
        unset($old, $new, $detector);
    }
} finally {
    unlink($path);
}
