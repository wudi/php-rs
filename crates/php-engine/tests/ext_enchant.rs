#![cfg(all(not(target_os = "wasi"), feature = "ext-enchant"))]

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
fn enchant_metadata_and_classes() {
    let out = run_php(
        r#"<?php
        var_dump(extension_loaded('enchant'));
        var_dump(class_exists('EnchantBroker'));
        var_dump(class_exists('EnchantDictionary'));
        var_dump(defined('LIBENCHANT_VERSION'));
        $broker = enchant_broker_init();
        var_dump($broker instanceof EnchantBroker);
        "#,
    );
    assert_eq!(
        out,
        "bool(true)\nbool(true)\nbool(true)\nbool(true)\nbool(true)\n"
    );
}

#[test]
fn enchant_pwl_check_and_session() {
    let out = run_php(
        r#"<?php
        $pwl = tempnam(sys_get_temp_dir(), 'enc');
        file_put_contents($pwl, "hello\nworld\n");
        $broker = enchant_broker_init();
        $dict = enchant_broker_request_pwl_dict($broker, $pwl);
        var_dump($dict instanceof EnchantDictionary);
        var_dump(enchant_dict_check($dict, 'hello'));
        var_dump(enchant_dict_check($dict, 'helo'));
        enchant_dict_add_to_session($dict, 'sessionword');
        var_dump(enchant_dict_check($dict, 'sessionword'));
        $sugg = null;
        var_dump(enchant_dict_quick_check($dict, 'hello', $sugg), $sugg);
        @unlink($pwl);
        @unlink($pwl . '.exc');
        "#,
    );
    assert_eq!(
        out,
        "bool(true)\nbool(true)\nbool(false)\nbool(true)\nbool(true)\narray(0) {\n}\n"
    );
}

#[test]
fn enchant_rejects_empty_and_freed_objects() {
    let out = run_php(
        r#"<?php
        $broker = enchant_broker_init();
        try { enchant_broker_request_dict($broker, ''); }
        catch (ValueError $e) { echo $e->getMessage(), "\n"; }
        $broker = null;
        try { enchant_broker_get_error($broker); }
        catch (TypeError $e) { echo $e->getMessage(), "\n"; }
        "#,
    );
    assert_eq!(
        out,
        concat!(
            "enchant_broker_request_dict(): Argument #2 ($tag) must not be empty\n",
            "enchant_broker_get_error(): Argument #1 ($broker) must be of type EnchantBroker, null given\n",
        )
    );
}
