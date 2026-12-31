<?php
// Hot-path timings for MaxMind DB lookups.

function mmdb_ctrl(int $type, int $size): string {
    if ($type < 8) {
        return chr(($type << 5) | $size);
    }
    return chr($size) . chr($type - 7);
}
function mmdb_str(string $s): string { return mmdb_ctrl(2, strlen($s)) . $s; }
function mmdb_uint16(int $v): string {
    if ($v === 0) return mmdb_ctrl(5, 0);
    if ($v < 256) return mmdb_ctrl(5, 1) . chr($v);
    return mmdb_ctrl(5, 2) . chr($v >> 8) . chr($v & 255);
}
function mmdb_uint32(int $v): string {
    $bytes = '';
    $n = $v;
    while ($n > 0) { $bytes = chr($n & 255) . $bytes; $n >>= 8; }
    return mmdb_ctrl(6, strlen($bytes)) . $bytes;
}

$record = mmdb_ctrl(7, 2);
$record .= mmdb_str('ip') . mmdb_str('bench');
$record .= mmdb_str('n') . mmdb_uint32(42);
$tree = chr(0).chr(0).chr(17) . chr(0).chr(0).chr(17);
$meta = mmdb_ctrl(7, 9);
foreach ([
    ['node_count', mmdb_uint32(1)],
    ['record_size', mmdb_uint16(24)],
    ['ip_version', mmdb_uint16(4)],
    ['database_type', mmdb_str('Test')],
    ['languages', chr(1).chr(4).mmdb_str('en')],
    ['binary_format_major_version', mmdb_uint16(2)],
    ['binary_format_minor_version', mmdb_uint16(0)],
    ['build_epoch', mmdb_ctrl(9, 1).chr(1)],
    ['description', mmdb_ctrl(7, 1).mmdb_str('en').mmdb_str('Test')],
] as [$k, $v]) {
    $meta .= mmdb_str($k) . $v;
}
$path = sys_get_temp_dir() . '/php-rs-mmdb-bench.mmdb';
file_put_contents($path, $tree . str_repeat("\0", 16) . $record . "\xab\xcd\xefMaxMind.com" . $meta);

function bench(string $label, callable $fn): void
{
    $start = hrtime(true);
    $fn();
    $ms = (hrtime(true) - $start) / 1e6;
    printf("%s %.3f ms\n", $label, $ms);
}

bench("open 200", function () use ($path) {
    for ($i = 0; $i < 200; $i++) {
        $reader = new MaxMind\Db\Reader($path);
        $reader->close();
    }
});

$reader = new MaxMind\Db\Reader($path);
bench("get 50k", function () use ($reader) {
    for ($i = 0; $i < 50000; $i++) {
        $reader->get('1.2.3.4');
    }
});
bench("getWithPrefixLen 50k", function () use ($reader) {
    for ($i = 0; $i < 50000; $i++) {
        $reader->getWithPrefixLen('8.8.8.8');
    }
});
bench("metadata 5k", function () use ($reader) {
    for ($i = 0; $i < 5000; $i++) {
        $reader->metadata();
    }
});
$reader->close();

// 256 distinct records behind an eight-level tree defeat the record cache.
$u24 = fn(int $v): string => substr(pack('N', $v), 1);
$nodes = 255;
$data = '';
$leaves = [];
for ($i = 0; $i < 256; $i++) {
    $leaves[] = $nodes + 16 + strlen($data);
    $data .= mmdb_ctrl(7, 4)
        . mmdb_str('country') . mmdb_ctrl(7, 2) . mmdb_str('iso_code') . mmdb_str('US')
        . mmdb_str('names') . mmdb_ctrl(7, 2) . mmdb_str('en') . mmdb_str('United States') . mmdb_str('de') . mmdb_str('USA')
        . mmdb_str('location') . mmdb_ctrl(7, 2) . mmdb_str('latitude') . mmdb_ctrl(3, 8) . pack('E', 37.5)
        . mmdb_str('accuracy') . mmdb_uint16($i)
        . mmdb_str('subdivisions') . mmdb_ctrl(11, 2) . mmdb_str('CA') . mmdb_str('WA')
        . mmdb_str('id') . mmdb_uint32($i);
}
$tree = '';
for ($i = 1; $i < $nodes; $i++) {
    $tree .= $u24($i);
}
foreach ($leaves as $leaf) {
    $tree .= $u24($leaf);
}
$meta = str_replace(mmdb_str('node_count') . mmdb_uint32(1), mmdb_str('node_count') . mmdb_uint32($nodes), $meta);
file_put_contents($path, $tree . str_repeat("\0", 16) . $data . "\xab\xcd\xefMaxMind.com" . $meta);
$ips = array_map(fn(int $i): string => "$i.1.2.3", range(0, 255));
$reader = new MaxMind\Db\Reader($path);
bench("get distinct 50k", function () use ($reader, $ips) {
    for ($i = 0; $i < 50000; $i++) {
        $reader->get($ips[$i & 255]);
    }
});
$reader->close();
unlink($path);
