#![cfg(all(
    not(target_os = "wasi"),
    any(
        feature = "ext-zstd",
        feature = "ext-lz4",
        feature = "ext-lzf",
        feature = "ext-brotli",
        feature = "ext-snappy"
    )
))]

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
fn compression_round_trips() {
    let out = run_php(
        r#"<?php
        $plain = "A small string to compress\n";
        if (extension_loaded('zstd')) {
            var_dump(zstd_uncompress(zstd_compress($plain)) === $plain);
        }
        if (extension_loaded('lz4')) {
            var_dump(lz4_uncompress(lz4_compress($plain)) === $plain);
            var_dump(lz4_uncompress_frame(lz4_compress_frame($plain)) === $plain);
        }
        if (extension_loaded('lzf')) {
            var_dump(lzf_decompress(lzf_compress($plain)) === $plain);
        }
        if (extension_loaded('snappy')) {
            var_dump(snappy_uncompress(snappy_compress($plain)) === $plain);
        }
        if (extension_loaded('brotli')) {
            var_dump(brotli_uncompress(brotli_compress($plain)) === $plain);
        }
        "#,
    );
    assert!(out.contains("bool(true)"), "{out}");
    assert!(!out.contains("bool(false)"), "{out}");
}

#[cfg(any(feature = "ext-zstd", feature = "ext-brotli"))]
#[test]
fn compression_streams_and_first_frame() {
    let out = run_php(
        r#"<?php
        $dir = sys_get_temp_dir() . '/phprs_ext_comp_' . getmypid();
        @mkdir($dir);
        $plain = str_repeat("wrapper-", 64);
        if (extension_loaded('zstd')) {
            $file = $dir . '/a.zst';
            var_dump(file_put_contents('compress.zstd://' . $file, $plain) === strlen($plain));
            var_dump(file_get_contents('compress.zstd://' . $file) === $plain);
            var_dump(zstd_uncompress(zstd_compress('abc') . zstd_compress('next')) === 'abc');
            @unlink($file);
        }
        if (extension_loaded('brotli')) {
            $file = $dir . '/a.br';
            var_dump(file_put_contents('compress.brotli://' . $file, $plain) === strlen($plain));
            var_dump(file_get_contents('compress.brotli://' . $file) === $plain);
            @unlink($file);
        }
        @rmdir($dir);
        "#,
    );
    assert!(out.contains("bool(true)"), "{out}");
    assert!(!out.contains("bool(false)"), "{out}");
}

#[cfg(all(
    feature = "ext-apcu",
    any(
        feature = "ext-zstd",
        feature = "ext-lz4",
        feature = "ext-brotli",
        feature = "ext-snappy"
    )
))]
#[test]
fn apcu_codecs_compress_arrays_and_objects() {
    use php_engine::zval::ZStr;
    let run = |serializer: &str, code: &str| {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", shared_registry()).unwrap();
        vm.ini.insert(ZStr::from("apc.enable_cli"), ZStr::from("1"));
        vm.ini
            .insert(ZStr::from("apc.serializer"), ZStr::from(serializer));
        vm.capture_output();
        let status = vm.run_direct(code);
        let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
        assert_eq!(status, 0, "{out}");
        out
    };
    let codecs = [
        ("zstd", cfg!(feature = "ext-zstd")),
        ("lz4", cfg!(feature = "ext-lz4")),
        ("brotli", cfg!(feature = "ext-brotli")),
        ("snappy", cfg!(feature = "ext-snappy")),
    ];
    for (codec, _) in codecs.into_iter().filter(|(_, built)| *built) {
        let out = run(
            codec,
            &format!(
                r#"
                $value = ['rows' => array_fill(0, 500, 'compressible payload'), 'n' => 7];
                ini_set('{codec}.apcu_compression_level', '99');
                var_dump(apcu_store('{codec}', $value));
                $size = array_column(apcu_cache_info()['cache_list'], 'mem_size', 'info')['{codec}'];
                var_dump($size > 0 && $size < 5000);
                var_dump(apcu_fetch('{codec}') === $value);
                $object = (object)$value;
                var_dump(apcu_store('{codec}-object', (object)['a' => $object, 'b' => $object]));
                ob_start(); phpinfo(INFO_MODULES); $info = ob_get_clean();
                var_dump(str_contains($info, '{codec} active'));
                "#
            ),
        );
        assert_eq!(out, "bool(true)\n".repeat(5), "{codec}");
        // The entry keeps its own codec when a later request selects another.
        let out = run(
            "php",
            &format!(
                r#"
                var_dump(apcu_fetch('{codec}')['n']);
                $stored = apcu_fetch('{codec}-object');
                var_dump($stored->a === $stored->b, $stored->a->rows[499]);
                "#
            ),
        );
        assert_eq!(
            out,
            "int(7)\nbool(true)\nstring(20) \"compressible payload\"\n"
        );
    }
}
