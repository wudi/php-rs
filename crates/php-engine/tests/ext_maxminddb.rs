#![cfg(feature = "ext-maxminddb")]

use php_engine::builtins::extensions::shared_registry;
use php_engine::{RequestGuard, Vm};

fn run_php(code: &str) -> String {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", shared_registry()).unwrap();
    vm.capture_output();
    let src = code.trim_start().strip_prefix("<?php").unwrap_or(code);
    let status = vm.run_direct(src);
    let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
    assert_eq!(status, 0, "PHP failed with status {status}:\n{out}");
    out
}

#[test]
fn maxminddb_reader_lookup_and_metadata() {
    let out = run_php(
        r#"<?php
        var_dump(extension_loaded('maxminddb'));
        var_dump(class_exists('MaxMind\\Db\\Reader'));
        var_dump((new ReflectionClass('MaxMind\\Db\\Reader'))->isFinal());
        var_dump(MaxMind\Db\Reader::MMDB_LIB_VERSION);

        function mmdb_ctrl(int $type, int $size): string {
            if ($type < 8) { return chr(($type << 5) | $size); }
            return chr($size) . chr($type - 7);
        }
        function mmdb_str(string $s): string { return mmdb_ctrl(2, strlen($s)) . $s; }
        function mmdb_uint16(int $v): string {
            if ($v === 0) return mmdb_ctrl(5, 0);
            if ($v < 256) return mmdb_ctrl(5, 1) . chr($v);
            return mmdb_ctrl(5, 2) . chr($v >> 8) . chr($v & 255);
        }
        function mmdb_uint32(int $v): string {
            $bytes = ''; $n = $v;
            while ($n > 0) { $bytes = chr($n & 255) . $bytes; $n >>= 8; }
            return mmdb_ctrl(6, strlen($bytes)) . $bytes;
        }
        $record = mmdb_ctrl(7, 1) . mmdb_str('ip') . mmdb_str('any');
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
        ] as [$k, $v]) { $meta .= mmdb_str($k) . $v; }
        $path = sys_get_temp_dir() . '/php-rs-ext-mmdb-' . getmypid() . '.mmdb';
        file_put_contents($path, $tree . str_repeat("\0", 16) . $record . "\xab\xcd\xefMaxMind.com" . $meta);
        $reader = new MaxMind\Db\Reader($path);
        var_dump($reader->get('1.2.3.4'));
        var_dump($reader->metadata()->databaseType);
        $reader->close();
        unlink($path);
        "#,
    );
    assert!(out.contains("bool(true)"), "{out}");
    assert!(out.contains("string(6) \"1.14.1\""), "{out}");
    assert!(out.contains("string(3) \"any\""), "{out}");
    assert!(out.contains("string(4) \"Test\""), "{out}");
}
