//! Observations from PHP 8.5 with the maxminddb 1.15.0 extension under -n.

#[test]
fn hostile() {
    super::Case::new("maxminddb/hostile.php", r#"<?php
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
function mmdb_u24(int $v): string {
    return chr(($v >> 16) & 255) . chr(($v >> 8) & 255) . chr($v & 255);
}
function mmdb_wrap(string $record): string {
    $nodeCount = 1;
    $tree = mmdb_u24($nodeCount + 16) . mmdb_u24($nodeCount + 16);
    $meta = mmdb_ctrl(7, 9);
    $fields = [
        ['node_count', mmdb_uint32($nodeCount)],
        ['record_size', mmdb_uint16(24)],
        ['ip_version', mmdb_uint16(4)],
        ['database_type', mmdb_str('Test')],
        ['languages', chr(1) . chr(4) . mmdb_str('en')],
        ['binary_format_major_version', mmdb_uint16(2)],
        ['binary_format_minor_version', mmdb_uint16(0)],
        ['build_epoch', mmdb_ctrl(9, 1) . chr(1)],
        ['description', mmdb_ctrl(7, 1) . mmdb_str('en') . mmdb_str('Test')],
    ];
    foreach ($fields as [$k, $v]) {
        $meta .= mmdb_str($k) . $v;
    }
    return $tree . str_repeat("\0", 16) . $record . "\xab\xcd\xefMaxMind.com" . $meta;
}

$dir = sys_get_temp_dir() . '/php-rs-mmdb-hostile-case';
@mkdir($dir);

// Pointer to itself.
$path = $dir . '/cycle.mmdb';
file_put_contents($path, mmdb_wrap(chr(0x20) . chr(0x00)));
$reader = new MaxMind\Db\Reader($path);
try {
    $reader->get('1.1.1.1');
    echo "cycle missed\n";
} catch (MaxMind\Db\Reader\InvalidDatabaseException $e) {
    echo $e->getMessage(), "\n";
}
$reader->close();

// Deep nested arrays.
$deep = mmdb_str('x');
for ($i = 0; $i < 600; $i++) {
    $deep = chr(1) . chr(4) . $deep;
}
$path = $dir . '/deep.mmdb';
file_put_contents($path, mmdb_wrap($deep));
$reader = new MaxMind\Db\Reader($path);
try {
    $reader->get('1.1.1.1');
    echo "deep missed\n";
} catch (MaxMind\Db\Reader\InvalidDatabaseException $e) {
    echo $e->getMessage(), "\n";
}
$reader->close();

echo "hostile done\n";
array_map('unlink', glob($dir . '/*'));
rmdir($dir);
"#)
        .check(r#"Error while looking up data for 1.1.1.1. The MaxMind DB file's data section contains bad data (unknown data type or corrupt data)
Error while looking up data for 1.1.1.1. The decoded data structure exceeds the configured resource limits
hostile done
"#.as_bytes(), 0);
}

#[test]
fn reader() {
    super::Case::new(
        "maxminddb/reader.php",
        r#"<?php
function mmdb_ctrl(int $type, int $size): string {
    if ($type < 8) {
        return chr(($type << 5) | $size);
    }
    return chr($size) . chr($type - 7);
}

function mmdb_str(string $s): string {
    return mmdb_ctrl(2, strlen($s)) . $s;
}

function mmdb_uint16(int $v): string {
    if ($v === 0) {
        return mmdb_ctrl(5, 0);
    }
    if ($v < 256) {
        return mmdb_ctrl(5, 1) . chr($v);
    }
    return mmdb_ctrl(5, 2) . chr($v >> 8) . chr($v & 255);
}

function mmdb_uint32(int $v): string {
    $bytes = '';
    $n = $v;
    while ($n > 0) {
        $bytes = chr($n & 255) . $bytes;
        $n >>= 8;
    }
    return mmdb_ctrl(6, strlen($bytes)) . $bytes;
}

function mmdb_uint64(int $v): string {
    $bytes = '';
    $n = $v;
    while ($n > 0) {
        $bytes = chr($n & 255) . $bytes;
        $n >>= 8;
    }
    return mmdb_ctrl(9, strlen($bytes)) . $bytes;
}

function mmdb_map(array $m): string {
    $out = mmdb_ctrl(7, count($m));
    foreach ($m as $k => $v) {
        $out .= mmdb_str((string)$k);
        $out .= is_array($v) ? mmdb_map($v) : mmdb_str((string)$v);
    }
    return $out;
}

function mmdb_u24(int $v): string {
    return chr(($v >> 16) & 255) . chr(($v >> 8) & 255) . chr($v & 255);
}

function mmdb_file(array $record): string {
    $nodeCount = 1;
    $dataPtr = $nodeCount + 16;
    $tree = mmdb_u24($dataPtr) . mmdb_u24($dataPtr);
    $data = mmdb_map($record);
    $meta = mmdb_ctrl(7, 9);
    $fields = [
        ['node_count', mmdb_uint32($nodeCount)],
        ['record_size', mmdb_uint16(24)],
        ['ip_version', mmdb_uint16(4)],
        ['database_type', mmdb_str('Test')],
        ['languages', mmdb_ctrl(11, 1) . mmdb_str('en')],
        ['binary_format_major_version', mmdb_uint16(2)],
        ['binary_format_minor_version', mmdb_uint16(0)],
        ['build_epoch', mmdb_uint64(1)],
        ['description', mmdb_map(['en' => 'Test'])],
    ];
    foreach ($fields as [$k, $v]) {
        $meta .= mmdb_str($k) . $v;
    }
    return $tree . str_repeat("\0", 16) . $data . "\xab\xcd\xefMaxMind.com" . $meta;
}

$dir = sys_get_temp_dir() . '/php-rs-mmdb-reader-case';
@mkdir($dir);
$path = $dir . '/test.mmdb';
file_put_contents($path, mmdb_file(['ip' => 'any']));

$reader = new MaxMind\Db\Reader($path);
var_dump($reader->get('1.2.3.4'));
var_dump($reader->getWithPrefixLen('8.8.8.8'));
$meta = $reader->metadata();
var_dump($meta->databaseType, $meta->ipVersion, $meta->recordSize, $meta->nodeCount);
var_dump($meta->nodeByteSize, $meta->searchTreeSize, $meta->binaryFormatMajorVersion);
var_dump(MaxMind\Db\Reader::MMDB_LIB_VERSION);
var_dump((new ReflectionClass(MaxMind\Db\Reader::class))->isFinal());

$reader->close();
try {
    $reader->get('1.1.1.1');
} catch (BadMethodCallException $e) {
    echo $e->getMessage(), "\n";
}
try {
    $reader->close();
} catch (BadMethodCallException $e) {
    echo $e->getMessage(), "\n";
}

try {
    new MaxMind\Db\Reader($dir . '/missing.mmdb');
} catch (InvalidArgumentException $e) {
    echo "missing file rejected\n";
}

$bad = $dir . '/bad.mmdb';
file_put_contents($bad, 'not a database');
try {
    new MaxMind\Db\Reader($bad);
} catch (MaxMind\Db\Reader\InvalidDatabaseException $e) {
    echo "invalid database rejected\n";
}

$reader = new MaxMind\Db\Reader($path);
try {
    $reader->get('not-an-ip');
} catch (InvalidArgumentException $e) {
    echo $e->getMessage(), "\n";
}
try {
    $reader->get('::1');
} catch (InvalidArgumentException $e) {
    echo $e->getMessage(), "\n";
}

try {
    clone $reader;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

@unlink($path);
@unlink($bad);
@rmdir($dir);
"#,
    )
    .check(
        r#"array(1) {
  ["ip"]=>
  string(3) "any"
}
array(2) {
  [0]=>
  array(1) {
    ["ip"]=>
    string(3) "any"
  }
  [1]=>
  int(1)
}
string(4) "Test"
int(4)
int(24)
int(1)
int(6)
int(6)
int(2)
string(6) "1.14.1"
bool(false)
Attempt to read from a closed MaxMind DB.
Attempt to close a closed MaxMind DB.
missing file rejected
invalid database rejected
The value "not-an-ip" is not a valid IP address.
Error looking up ::1. You attempted to look up an IPv6 address in an IPv4-only database
Trying to clone an uncloneable object of class MaxMind\Db\Reader
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn records() {
    super::Case::new("maxminddb/records.php", r#"<?php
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
function mmdb_u24(int $v): string {
    return chr(($v >> 16) & 255) . chr(($v >> 8) & 255) . chr($v & 255);
}
function mmdb_wrap(string $record): string {
    $nodeCount = 1;
    $tree = mmdb_u24($nodeCount + 16) . mmdb_u24($nodeCount + 16);
    $meta = mmdb_ctrl(7, 9);
    $fields = [
        ['node_count', mmdb_uint32($nodeCount)],
        ['record_size', mmdb_uint16(24)],
        ['ip_version', mmdb_uint16(4)],
        ['database_type', mmdb_str('Test')],
        ['languages', chr(1) . chr(4) . mmdb_str('en')],
        ['binary_format_major_version', mmdb_uint16(2)],
        ['binary_format_minor_version', mmdb_uint16(0)],
        ['build_epoch', mmdb_ctrl(9, 1) . chr(1)],
        ['description', mmdb_ctrl(7, 1) . mmdb_str('en') . mmdb_str('Test')],
    ];
    foreach ($fields as [$k, $v]) {
        $meta .= mmdb_str($k) . $v;
    }
    return $tree . str_repeat("\0", 16) . $record . "\xab\xcd\xefMaxMind.com" . $meta;
}

$path = tempnam(sys_get_temp_dir(), 'mmdb');
$read = function (string $record) use ($path) {
    file_put_contents($path, mmdb_wrap($record));
    $reader = new MaxMind\Db\Reader($path);
    try {
        $first = $reader->get('1.1.1.1');
        var_dump($first);
        if (is_array($first)) {
            $first['changed'] = true;
            var_dump(isset($reader->get('1.1.1.1')['changed']));
        }
    } catch (Throwable $e) {
        echo get_class($e), ': ', $e->getMessage(), "\n";
    }
};

// Inline nested containers, numeric and NUL-terminated keys, pointers.
$read(mmdb_ctrl(7, 4)
    . mmdb_str('list') . mmdb_ctrl(11, 2) . mmdb_ctrl(7, 1) . mmdb_str('7') . mmdb_uint16(7) . mmdb_str('x')
    . mmdb_str("cut\0off") . "\x20\x01"
    . "\x20\x01" . mmdb_ctrl(14, 1)
    . mmdb_str('end') . mmdb_ctrl(11, 0));
$read(mmdb_ctrl(12, 1) . 'x');
$read(mmdb_ctrl(11, 2) . mmdb_ctrl(12, 0) . "\x20\x04");
unlink($path);

$meta = new MaxMind\Db\Reader\Metadata(['record_size' => 28, 'node_count' => 10, 'database_type' => 'T']);
var_dump($meta->nodeByteSize, $meta->searchTreeSize, $meta->databaseType, $meta->languages);
"#)
        .check(r#"array(3) {
  ["list"]=>
  bool(true)
  ["cut"]=>
  string(4) "list"
  ["end"]=>
  array(0) {
  }
}
bool(false)
MaxMind\Db\Reader\InvalidDatabaseException: Invalid data type arguments: 12
MaxMind\Db\Reader\InvalidDatabaseException: Error while looking up data for 1.1.1.1. The MaxMind DB file's data section contains bad data (unknown data type or corrupt data)
int(7)
int(70)
string(1) "T"
NULL
"#.as_bytes(), 0);
}

#[test]
fn types() {
    super::Case::new(
        "maxminddb/types.php",
        r#"<?php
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
function mmdb_uint64_bytes(string $bytes): string {
    return mmdb_ctrl(9, strlen($bytes)) . $bytes;
}
function mmdb_u24(int $v): string {
    return chr(($v >> 16) & 255) . chr(($v >> 8) & 255) . chr($v & 255);
}

$record = mmdb_ctrl(7, 9);
$record .= mmdb_str('boolean') . mmdb_ctrl(14, 1);
$record .= mmdb_str('bytes') . mmdb_ctrl(4, 4) . "\0\0\0*";
$record .= mmdb_str('double') . mmdb_ctrl(3, 8) . pack('E', 42.123456);
$record .= mmdb_str('float') . mmdb_ctrl(15, 4) . pack('G', 1.1);
$record .= mmdb_str('int32') . mmdb_ctrl(8, 4) . "\xf0\x00\x00\x00";
$record .= mmdb_str('uint16') . mmdb_uint16(100);
$record .= mmdb_str('uint32') . mmdb_uint32(268435456);
$record .= mmdb_str('uint64') . mmdb_uint64_bytes("\x10\x00\x00\x00\x00\x00\x00\x00");
$record .= mmdb_str('uint128') . mmdb_ctrl(10, 9) . "\x01" . str_repeat("\0", 8);

$nodeCount = 1;
$tree = mmdb_u24($nodeCount + 16) . mmdb_u24($nodeCount + 16);
$meta = mmdb_ctrl(7, 9);
$fields = [
    ['node_count', mmdb_uint32($nodeCount)],
    ['record_size', mmdb_uint16(24)],
    ['ip_version', mmdb_uint16(4)],
    ['database_type', mmdb_str('Test')],
    ['languages', chr(1) . chr(4) . mmdb_str('en')],
    ['binary_format_major_version', mmdb_uint16(2)],
    ['binary_format_minor_version', mmdb_uint16(0)],
    ['build_epoch', mmdb_ctrl(9, 1) . chr(1)],
    ['description', mmdb_ctrl(7, 1) . mmdb_str('en') . mmdb_str('Test')],
];
foreach ($fields as [$k, $v]) {
    $meta .= mmdb_str($k) . $v;
}
$blob = $tree . str_repeat("\0", 16) . $record . "\xab\xcd\xefMaxMind.com" . $meta;
$path = sys_get_temp_dir() . '/php-rs-mmdb-types-case.mmdb';
file_put_contents($path, $blob);
$reader = new MaxMind\Db\Reader($path);
var_dump($reader->get('9.9.9.9'));
$reader->close();
unlink($path);
"#,
    )
    .check(
        b"array(9) {
  [\"boolean\"]=>
  bool(true)
  [\"bytes\"]=>
  string(4) \"\0\0\0*\"
  [\"double\"]=>
  float(42.123456)
  [\"float\"]=>
  float(1.100000023841858)
  [\"int32\"]=>
  int(-268435456)
  [\"uint16\"]=>
  int(100)
  [\"uint32\"]=>
  int(268435456)
  [\"uint64\"]=>
  int(1152921504606846976)
  [\"uint128\"]=>
  string(34) \"0x00000000000000010000000000000000\"
}
",
        0,
    );
}
