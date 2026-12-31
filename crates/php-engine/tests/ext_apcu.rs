#![cfg(feature = "ext-apcu")]

use std::sync::Arc;
use std::thread;

use php_engine::builtins::extensions::shared_registry;
use php_engine::zval::ZStr;
use php_engine::{RequestGuard, Vm};

fn run_php(code: &str, enable_cli: bool) -> String {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", shared_registry()).unwrap();
    if enable_cli {
        vm.ini.insert(ZStr::from("apc.enable_cli"), ZStr::from("1"));
        vm.ini.insert(ZStr::from("apc.enabled"), ZStr::from("1"));
    }
    vm.capture_output();
    let src = code.trim_start().strip_prefix("<?php").unwrap_or(code);
    let status = vm.run_direct(src);
    let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
    assert_eq!(status, 0, "PHP failed with status {status}:\n{out}");
    out
}

#[test]
fn apcu_disabled_on_cli_by_default() {
    let out = run_php(
        r#"<?php
        var_dump(extension_loaded('apcu'));
        var_dump(apcu_enabled());
        var_dump(apcu_store('k', 'v'));
        var_dump(defined('APC_ITER_ALL'));
        "#,
        false,
    );
    assert!(out.contains("bool(true)"), "{out}");
    assert!(out.contains("bool(false)"), "{out}");
}

#[test]
fn apcu_store_fetch_inc_cas_and_iterator() {
    let out = run_php(
        r#"<?php
        var_dump(apcu_enabled());
        var_dump(apcu_store('s', 'hello'));
        var_dump(apcu_fetch('s'));
        var_dump(apcu_exists('s'));
        var_dump(apcu_add('s', 'other'));
        var_dump(apcu_store(['a' => 1, 'b' => [2, 3]]));
        var_dump(apcu_fetch(['a', 'b', 'missing']));
        var_dump(apcu_inc('n', 2));
        var_dump(apcu_inc('n', 3));
        var_dump(apcu_dec('n', 1));
        var_dump(apcu_cas('n', 4, 10));
        var_dump(apcu_fetch('n'));
        $obj = (object)['x' => 7];
        var_dump(apcu_store('o', $obj));
        $got = apcu_fetch('o');
        var_dump($got->x);
        $entry = apcu_entry('once', function ($key) { return $key . '!'; });
        var_dump($entry);
        var_dump(apcu_entry('once', function () { return 'nope'; }));
        $it = new APCUIterator('/^s$/');
        $keys = [];
        foreach ($it as $k => $row) {
            $keys[] = $row['key'];
            $keys[] = $row['value'];
        }
        var_dump($keys);
        var_dump(apcu_delete('s'));
        var_dump(apcu_exists('s'));
        $info = apcu_cache_info(true);
        var_dump(isset($info['num_entries']), isset($info['mem_size']));
        "#,
        true,
    );
    assert!(out.contains("bool(true)"), "{out}");
    assert!(out.contains("string(5) \"hello\""), "{out}");
    assert!(out.contains("int(2)"), "{out}");
    assert!(out.contains("int(5)"), "{out}");
    assert!(out.contains("int(4)"), "{out}");
    assert!(out.contains("int(10)"), "{out}");
    assert!(out.contains("int(7)"), "{out}");
    assert!(out.contains("string(5) \"once!\""), "{out}");
    assert!(out.contains("string(1) \"s\""), "{out}");
}

#[test]
fn apcu_shared_across_requests() {
    let registry = shared_registry();
    {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
        vm.ini.insert(ZStr::from("apc.enable_cli"), ZStr::from("1"));
        vm.capture_output();
        let status = vm.run_direct("var_dump(apcu_store('shared', 42));");
        let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
        assert_eq!(status, 0, "{out}");
        assert!(out.contains("bool(true)"), "{out}");
    }
    {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry).unwrap();
        vm.ini.insert(ZStr::from("apc.enable_cli"), ZStr::from("1"));
        vm.capture_output();
        let status = vm.run_direct("var_dump(apcu_fetch('shared'));");
        let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
        assert_eq!(status, 0, "{out}");
        assert!(out.contains("int(42)"), "{out}");
    }
}

#[test]
fn apcu_references_cycles_and_errors() {
    let out = run_php(
        r#"<?php
        $x = [];
        $arr = [&$x, &$x];
        var_dump(apcu_store('refs', $arr));
        $copy = apcu_fetch('refs');
        $copy[0][1] = 'z';
        var_dump($copy[1][1] === 'z');
        $cycle = [];
        $cycle[] = &$cycle;
        var_dump(apcu_store('cycle', $cycle));
        var_dump(is_array(apcu_fetch('cycle')));
        var_dump(apcu_store(1, 'x'));
        "#,
        true,
    );
    assert!(out.contains("bool(true)"), "{out}");
}

#[test]
fn apcu_concurrent_store_fetch_inc() {
    let registry = shared_registry();
    {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
        vm.ini.insert(ZStr::from("apc.enable_cli"), ZStr::from("1"));
        vm.capture_output();
        let status = vm.run_direct("apcu_clear_cache(); apcu_store('counter', 0);");
        assert_eq!(status, 0);
    }
    let registry = Arc::new(registry);
    let mut handles = Vec::new();
    for i in 0..4 {
        let registry = Arc::clone(&registry);
        handles.push(thread::spawn(move || {
            let _request = RequestGuard::begin();
            let mut vm = Vm::with_extensions("cli", (*registry).clone()).unwrap();
            vm.ini.insert(ZStr::from("apc.enable_cli"), ZStr::from("1"));
            vm.capture_output();
            let code = format!(
                "for ($i = 0; $i < 50; $i++) {{ apcu_inc('counter'); apcu_store('t{i}_'.$i, $i); }} var_dump(apcu_fetch('t{i}_49'));"
            );
            let status = vm.run_direct(&code);
            let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
            assert_eq!(status, 0, "{out}");
            assert!(out.contains("int(49)"), "{out}");
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", (*registry).clone()).unwrap();
    vm.ini.insert(ZStr::from("apc.enable_cli"), ZStr::from("1"));
    vm.capture_output();
    let status = vm.run_direct("var_dump(apcu_fetch('counter'));");
    let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
    assert_eq!(status, 0, "{out}");
    assert!(out.contains("int(200)"), "{out}");
}
