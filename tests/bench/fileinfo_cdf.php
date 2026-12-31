<?php
// iters: 10000; decode and format CDF allocation tables and summary properties.
// The first three sectors contain the master allocation table, the regular
// allocation table, and an empty directory, respectively.
$header = "\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1" . str_repeat("\0", 16)
    . pack('v5', 0x3e, 3, 0xfffe, 9, 6) . str_repeat("\0", 10)
    . pack('V8', 1, 2, 0, 4096, -2, 0, 0, 1)
    . str_repeat(pack('V', -1), 109);
$master = pack('V', 1) . str_repeat(pack('V', -1), 126) . pack('V', -2);
$table = pack('V3', -4, -3, -2) . str_repeat(pack('V', -1), 125);
$detector = new finfo();
function cdfEntry(string $name, int $sector, int $size): string
{
    $encoded = '';
    foreach (str_split($name) as $byte) {
        $encoded .= $byte . "\0";
    }
    return str_pad($encoded, 64, "\0") . pack('vCC', strlen($encoded) + 2, 2, 1)
        . str_repeat("\0", 48) . pack('V3', $sector, $size, 0);
}

$table = substr_replace($table, pack('V', -2), 12, 4);
function cdfSummary(array $properties): string
{
    $index = $values = '';
    foreach ($properties as $id => $value) {
        $index .= pack('V2', $id, 8 + 8 * count($properties) + strlen($values));
        $values .= $value;
    }
    $section = pack('V2', 8 + strlen($index . $values), count($properties)) . $index . $values;
    return pack('v4', 0xfffe, 0, 0x0106, 2) . str_repeat("\0", 16)
        . pack('V', 1) . str_repeat("\0", 16) . pack('V', 48) . $section;
}

$summary = cdfSummary([
    1 => pack('Vv', 2, 1252),
    2 => pack('V2', 0x1e, 6) . "Title\0",
    3 => pack('V2', 0x1f, 8) . "S\0u\0b\0\0\0",
    4 => pack('Vg', 4, 1.25),
    5 => pack('Ve', 5, -2.5),
    10 => pack('VP', 0x40, 610000000),
    14 => pack('V2', 3, -42),
    15 => pack('V2', 0x13, 0xffffffff),
    18 => pack('V2', 0x1e, 15) . "Microsoft Word\0",
]);
$directory = str_pad(cdfEntry("\x05DocumentSummaryInformation", 3, 512), 512, "\0");
$sample = $header . $master . $table . $directory . str_pad($summary, 512, "\0");
$expected = $detector->buffer($sample);
$n = 10000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $value = $detector->buffer($sample);
}
$elapsed = hrtime(true) - $start;
if ($value !== $expected) throw new Exception('CDF output changed');
echo $elapsed / $n, "\n";
