#![cfg(feature = "ext-uuid")]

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
fn uuid_metadata_and_constants() {
    let out = run_php(
        r#"<?php
        var_dump(extension_loaded('uuid'));
        var_dump(phpversion('uuid'));
        var_dump(UUID_TYPE_DEFAULT, UUID_TYPE_TIME, UUID_TYPE_RANDOM, UUID_TYPE_NULL);
        var_dump(UUID_VARIANT_NCS, UUID_VARIANT_DCE);
        "#,
    );
    assert_eq!(
        out,
        "bool(true)\nstring(5) \"1.3.0\"\nint(0)\nint(1)\nint(4)\nint(-1)\nint(0)\nint(1)\n"
    );
}

#[test]
fn uuid_parse_compare_and_names() {
    let out = run_php(
        r#"<?php
        var_dump(uuid_is_valid('1b4e28ba-2fa1-11d2-883f-b9a761bde3fb'));
        var_dump(uuid_is_valid('nope'));
        var_dump(uuid_is_null('00000000-0000-0000-0000-000000000000'));
        var_dump(uuid_time('b691c99c-7fc5-11d8-9fa8-00065b896488'));
        var_dump(uuid_mac('b691c99c-7fc5-11d8-9fa8-00065b896488'));
        echo uuid_generate_md5('6ba7b810-9dad-11d1-80b4-00c04fd430c8', 'www.example.com'), "\n";
        echo uuid_generate_sha1('6ba7b810-9dad-11d1-80b4-00c04fd430c8', 'www.example.com'), "\n";
        $bin = uuid_parse('61616161-6161-6161-6161-616161616161');
        var_dump(uuid_unparse($bin));
        var_dump(uuid_compare('00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000000010'));
        "#,
    );
    assert_eq!(
        out,
        concat!(
            "bool(true)\n",
            "bool(false)\n",
            "bool(true)\n",
            "int(1080374815)\n",
            "string(12) \"00065b896488\"\n",
            "5df41881-3aed-3515-88a7-2f4a814cf09e\n",
            "2ed6657d-e927-568b-95e1-2665a8aea6a2\n",
            "string(36) \"61616161-6161-6161-6161-616161616161\"\n",
            "int(-1)\n",
        )
    );
}

#[test]
fn uuid_rejects_invalid_input() {
    let out = run_php(
        r#"<?php
        try { uuid_compare('bad', '00000000-0000-0000-0000-000000000000'); }
        catch (ValueError $e) { echo $e->getMessage(), "\n"; }
        try { uuid_create(99); }
        catch (ValueError $e) { echo $e->getMessage(), "\n"; }
        "#,
    );
    assert_eq!(
        out,
        "uuid_compare(): Argument #1 ($uuid1) UUID expected\nuuid_create(): Argument #1 ($uuid_type) Unknown/invalid UUID type '99'\n"
    );
}
