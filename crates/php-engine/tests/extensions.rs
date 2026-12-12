use php_engine::args::Arguments as CallArgs;
use std::sync::Arc;

use php_engine::builtins::extensions::{
    DEFINITIONS, ExtensionDefinition, ExtensionRegistry, FunctionTable, RegistryError,
};
use php_engine::zval::Zval;
use php_engine::{RequestGuard, Vm};

fn execute(registry: Arc<ExtensionRegistry>, source: &str) -> String {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry).unwrap();
    vm.capture_output();
    let status = vm.run_direct(source);
    let output = String::from_utf8(vm.take_output()).unwrap();
    assert_eq!(status, 0, "{output}");
    output
}

#[test]
fn user_class_with_disabled_native_namesake_keeps_standard_handlers() {
    let registry = Arc::new(ExtensionRegistry::select_builtins(&["standard"]).unwrap());
    let source = r#"
        class GMP {
            public function __construct(public int $value) {}
            public function __toString(): string { return "user-$this->value"; }
        }
        $left = new GMP(2);
        $right = new GMP(3);
        echo (string) $left, ':', (int) (bool) $left, ':', $left <=> $right, "\n";
        echo (clone $left)->value, ':', unserialize(serialize($right))->value, "\n";
        try { ~$left; } catch (TypeError $error) { echo "bitwise\n"; }
        try { $left + 1; } catch (TypeError $error) { echo "arithmetic\n"; }
    "#;
    assert_eq!(
        execute(registry, source),
        "user-2:1:-1\n2:3\nbitwise\narithmetic\n"
    );
}

#[test]
fn startup_templates_follow_registry_identity_when_its_storage_is_reused() {
    let mut registry = Arc::new(ExtensionRegistry::select_builtins(&["json"]).unwrap());
    let query = "echo (int) function_exists('json_encode'), (int) function_exists('array_map');";
    assert_eq!(execute(registry.clone(), query), "10");
    let address = Arc::as_ptr(&registry);
    // Replacing the uniquely owned value deterministically reuses its storage;
    // a startup-cache key cannot use that address as the registry's identity.
    *Arc::get_mut(&mut registry).expect("completed requests release the registry") =
        ExtensionRegistry::select_builtins(&["standard"]).unwrap();
    assert_eq!(Arc::as_ptr(&registry), address);
    assert_eq!(execute(registry, query), "01");
}

#[test]
fn selected_modules_control_introspection_declarations_constants_and_ini() {
    let registry = Arc::new(ExtensionRegistry::select_builtins(&["jSoN"]).unwrap());
    let classes: Vec<String> = serde_json::from_str(&execute(
        registry.clone(),
        "echo json_encode(get_declared_classes());",
    ))
    .unwrap();
    for inactive in [
        "DateTime",
        "Dba\\Connection",
        "SoapClient",
        "SNMP",
        "CurlHandle",
        "DOMDocument",
        "Dom\\Node",
    ] {
        assert!(
            !classes
                .iter()
                .any(|name| name.eq_ignore_ascii_case(inactive)),
            "inactive class {inactive} was enumerated"
        );
    }
    let output = execute(
        registry,
        r#"
        echo json_encode(get_loaded_extensions()), "\n";
        echo (int) extension_loaded('JSON'), (int) extension_loaded('date'), "\n";
        echo (int) function_exists('json_encode'), (int) function_exists('array_map'), "\n";
        echo (int) class_exists('DateTime'), (int) interface_exists('DateTimeInterface'), "\n";
        echo (int) class_exists('ReflectionClass'), "\n";
        echo (int) defined('JSON_ERROR_NONE'), (int) defined('CURLOPT_URL'), "\n";
        echo (int) (get_extension_funcs('calendar') === false), "\n";
        class DateTime { public function name() { return 'user'; } }
        interface DateTimeInterface {}
        echo (new DateTime)->name(), "\n";
        echo (int) class_exists('DateTime'), (int) interface_exists('DateTimeInterface'), "\n";
    "#,
    );
    assert_eq!(
        output,
        "[\"Core\",\"json\"]\n10\n10\n00\n0\n10\n1\nuser\n11\n"
    );
}

#[test]
fn immutable_registries_can_be_shared_across_requests_and_threads() {
    let registry = Arc::new(ExtensionRegistry::select_builtins(&["json"]).unwrap());
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let registry = registry.clone();
            std::thread::spawn(move || {
                for _ in 0..4 {
                    assert_eq!(
                        execute(
                            registry.clone(),
                            "echo json_encode([get_loaded_extensions(), json_decode('true')]);"
                        ),
                        "[[\"Core\",\"json\"],true]"
                    );
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}

#[test]
#[cfg(all(feature = "ext-simplexml", feature = "ext-dom"))]
fn libxml_callbacks_work_without_dom_and_reset_between_worker_requests() {
    let registry = Arc::new(ExtensionRegistry::select_builtins(&["SimpleXML"]).unwrap());
    let dom = Arc::new(ExtensionRegistry::select_builtins(&["dom"]).unwrap());
    assert!(registry.find(b"dom").is_none());
    let threads: Vec<_> = (0..2).map(|_| {
        let registry = registry.clone();
            let dom = dom.clone();
        std::thread::spawn(move || {
            for _ in 0..3 {
                    assert_eq!(execute(dom.clone(), r#"
                        $document = new DOMDocument;
                        $document->loadXML('<root><child>ok</child></root>');
                        echo $document->documentElement->firstChild->textContent;
                        unset($document);
                        gc_collect_cycles();
                    "#), "ok");
                assert_eq!(execute(registry.clone(), r#"
                    libxml_set_external_entity_loader(function ($public, $system, $context) {
                        $nested = simplexml_load_string('<inner>resolved</inner>');
                        $stream = fopen('php://memory', 'r+');
                        fwrite($stream, (string) $nested); rewind($stream); return $stream;
                    });
                    $document = simplexml_load_string('<!DOCTYPE r [<!ENTITY ext SYSTEM "urn:extension-fixture">]><r>&ext;</r>', 'SimpleXMLElement', LIBXML_NOENT);
                    echo (string) $document, "\n";
                    libxml_use_internal_errors(true);
                    simplexml_load_string('<broken>');
                "#), "resolved\n");
                assert_eq!(execute(registry.clone(), r#"
                    echo (int) libxml_use_internal_errors(), (int) (libxml_get_last_error() === false);
                    $warnings = 0;
                    set_error_handler(function () use (&$warnings) { $warnings++; return true; });
                    simplexml_load_string('<broken>');
                    restore_error_handler();
                    echo (int) ($warnings > 0);
                "#), "011");
            }
        })
    }).collect();
    for thread in threads {
        thread.join().unwrap();
    }
}

#[test]
fn mixed_tables_and_required_dependency_closure_are_independent() {
    assert!(!php_engine::builtins::extensions::registry().builtin_enabled(b"missing"));
    let ctype = Arc::new(ExtensionRegistry::select_builtins(&["ctype"]).unwrap());
    assert_eq!(
        execute(
            ctype,
            "echo (int) ctype_digit('123'), (int) function_exists('array_map');"
        ),
        "10"
    );
    let registry = ExtensionRegistry::select_builtins(&["standard"]).unwrap();
    assert!(registry.find(b"Core").is_some());
    assert!(registry.find(b"uri").is_some());
    assert!(registry.find(b"lexbor").is_some());
    assert!(registry.find(b"session").is_none());
    assert!(matches!(
        ExtensionRegistry::select_builtins(&["missing"]),
        Err(RegistryError::UnknownModule(_))
    ));
}

#[test]
fn every_builtin_can_start_with_its_required_dependencies_only() {
    for definition in DEFINITIONS {
        let registry = Arc::new(ExtensionRegistry::select_builtins(&[definition.name]).unwrap());
        assert_eq!(
            execute(registry, "echo 'ok';"),
            "ok",
            "{} could not run an isolated request",
            definition.name
        );
    }
}

#[test]
fn reflection_and_ini_enumeration_use_the_selected_registry() {
    let registry =
        Arc::new(ExtensionRegistry::select_builtins(&["standard", "Reflection", "json"]).unwrap());
    let output = execute(
        registry,
        r#"
        echo (new ReflectionFunction('json_encode'))->getExtensionName(), "\n";
        try { new ReflectionExtension('date'); }
        catch (ReflectionException $e) { echo $e->getMessage(), "\n"; }
        echo (int) in_array('DateTime', get_declared_classes(), true), "\n";
        echo (int) in_array('DateTimeInterface', get_declared_interfaces(), true), "\n";
        echo (int) array_key_exists('date.timezone', ini_get_all()), "\n";
        echo (int) array_key_exists('memory_limit', ini_get_all('Core')), "\n";
        echo (int) array_key_exists('JSON_ERROR_NONE', get_defined_constants()), "\n";
        echo (int) array_key_exists('CURLOPT_URL', get_defined_constants()), "\n";
        echo (int) (ini_get('date.timezone') === false), "\n";
        echo (int) (ini_set('date.timezone', 'UTC') === false), "\n";
        echo (int) (phpversion('date') === false), "\n";
    "#,
    );
    assert_eq!(
        output,
        "json\nExtension \"date\" does not exist\n0\n0\n0\n1\n1\n0\n1\n1\n1\n"
    );
}

fn host_answer(_vm: &mut Vm, _arguments: &mut CallArgs) -> Zval {
    Zval::Long(42)
}
fn host_version() -> &'static str {
    "0.1.0"
}
static HOST_FUNCTIONS: &[FunctionTable] = &[&[("host_answer", host_answer)]];

#[test]
fn embedded_hosts_can_install_custom_modules() {
    let registry = Arc::new(
        ExtensionRegistry::new([
            DEFINITIONS[0],
            ExtensionDefinition::new("host-demo")
                .with_version(host_version)
                .with_tables(HOST_FUNCTIONS),
        ])
        .unwrap(),
    );
    assert_eq!(
        execute(
            registry,
            "echo get_loaded_extensions()[1], ':', host_answer();"
        ),
        "host-demo:42"
    );
    let mut definitions = ExtensionRegistry::select_builtins(&["standard", "Reflection"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(
        ExtensionDefinition::new("host-demo")
            .with_version(host_version)
            .with_tables(HOST_FUNCTIONS),
    );
    let registry = Arc::new(ExtensionRegistry::new(definitions).unwrap());
    assert_eq!(
        execute(
            registry,
            r#"
        echo phpversion('HOST-DEMO'), ':', (new ReflectionFunction('host_answer'))->getExtensionName(), ':',
            (new ReflectionExtension('host-demo'))->getFunctions()['host_answer']->getName(), ':',
            get_extension_funcs('host-demo')[0];
    "#
        ),
        "0.1.0:host-demo:host_answer:host_answer"
    );
    assert!(matches!(
        ExtensionRegistry::new([DEFINITIONS[0].with_tables(HOST_FUNCTIONS)]),
        Err(RegistryError::ModifiedBuiltinTables("Core"))
    ));
    let no_core =
        Arc::new(ExtensionRegistry::new([ExtensionDefinition::new("host-demo")]).unwrap());
    assert!(matches!(
        Vm::with_extensions("cli", no_core),
        Err(RegistryError::MissingCore)
    ));
}

#[test]
fn compiled_cache_validates_class_availability_between_registries() {
    let directory = std::env::temp_dir().join(format!(
        "php-rs-extension-cache-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&directory).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(directory.clone());
    let path = directory.join("selection.php");
    std::fs::write(&path, r#"<?php
        if (!class_exists('DateTime', false)) {
            class DateTime { public function __construct($value) {} public function format($format) { return 'custom'; } }
        }
        echo (new DateTime('2000-01-01'))->format('Y');
    "#).unwrap();
    for (modules, expected) in [
        (&[][..], "custom"),
        (&["date"][..], "2000"),
        (&[][..], "custom"),
    ] {
        let _request = RequestGuard::begin();
        let registry = Arc::new(ExtensionRegistry::select_builtins(modules).unwrap());
        let mut vm = Vm::with_extensions("cli", registry).unwrap();
        vm.capture_output();
        vm.cache_source = true;
        assert_eq!(vm.run_main(path.to_str().unwrap()), 0);
        assert_eq!(vm.take_output(), expected.as_bytes());
    }
}

#[test]
fn module_info_and_pdo_drivers_follow_selection() {
    let registry =
        Arc::new(ExtensionRegistry::select_builtins(&["standard", "json", "PDO"]).unwrap());
    assert_eq!(
        execute(
            registry,
            r#"
        ob_start(); phpinfo(INFO_MODULES); $info = ob_get_clean();
        echo (int) str_contains($info, 'json support => enabled'),
             (int) str_contains($info, 'PDO support => enabled'),
             (int) str_contains($info, 'Hashing Engines'),
             (int) str_contains($info, 'cURL support'),
             (int) str_contains($info, 'Readline Support'), "\n";
        echo json_encode(PDO::getAvailableDrivers()), "\n";
        try { new PDO('sqlite::memory:'); } catch (PDOException $e) { echo $e->getMessage(); }
    "#
        ),
        "11000\n[]\ncould not find driver"
    );
    #[cfg(feature = "ext-pdo-sqlite")]
    {
        let registry =
            Arc::new(ExtensionRegistry::select_builtins(&["json", "pdo_sqlite"]).unwrap());
        assert_eq!(
            execute(
                registry,
                r#"
            echo json_encode(PDO::getAvailableDrivers()), ':',
                 (new PDO('sqlite::memory:'))->query('SELECT 42')->fetchColumn();
        "#
            ),
            r#"["sqlite"]:42"#
        );
    }
}

#[test]
fn stream_providers_follow_module_selection() {
    for (modules, expected) in [
        (vec!["standard", "json"], "000011:000:0:0:1"),
        (
            vec!["standard", "json", "zlib", "iconv", "openssl"],
            "101111:101:0:0:1",
        ),
    ] {
        if modules.iter().any(|module| {
            !DEFINITIONS
                .iter()
                .any(|definition| definition.name == *module)
        }) {
            continue;
        }
        let registry = Arc::new(ExtensionRegistry::select_builtins(&modules).unwrap());
        assert_eq!(
            execute(
                registry,
                r#"
            $wrappers = stream_get_wrappers();
            foreach (['compress.zlib', 'compress.bzip2', 'https', 'ftps', 'ftp', 'http'] as $name)
                echo (int) in_array($name, $wrappers);
            echo ':';
            $filters = stream_get_filters();
            foreach (['zlib.*', 'bzip2.*', 'convert.iconv.*'] as $name)
                echo (int) in_array($name, $filters);
            echo ':', (int) @stream_wrapper_restore('compress.bzip2');
            $stream = fopen('php://memory', 'w+');
            echo ':', (int) (@stream_filter_append($stream, 'bzip2.compress') !== false);
            echo ':', (int) (@stream_filter_append($stream, 'string.toupper') !== false);
        "#
            ),
            expected
        );
    }
    let registry = Arc::new(ExtensionRegistry::select_builtins(&["standard", "json"]).unwrap());
    assert_eq!(
        execute(
            registry.clone(),
            r#"
        echo json_encode(stream_get_transports()), ':';
        echo (int) @stream_socket_client('tls://127.0.0.1:1', $errno, $errstr, 0.001), ':';
        echo (int) str_contains($errstr, 'Unable to find the socket transport');
    "#
        ),
        r#"["tcp","udp","unix","udg"]:0:1"#
    );
    assert_eq!(
        execute(
            registry,
            r#"
        class ReplacementFilter extends php_user_filter {
            function onCreate(): bool { echo 'user'; return true; }
            function filter($in, $out, &$consumed, $closing): int { return PSFS_PASS_ON; }
        }
        echo (int) stream_filter_register('zlib.*', ReplacementFilter::class), ':';
        $stream = fopen('php://memory', 'w+');
        $filter = stream_filter_append($stream, 'zlib.deflate', STREAM_FILTER_WRITE);
        echo ':', (int) ($filter !== false);
    "#
        ),
        "1:user:1"
    );
}

#[test]
fn disabled_native_wrappers_cannot_open_files_or_override_user_wrappers() {
    use std::io::Write;
    let path = std::env::temp_dir().join(format!(
        "php-rs-extension-gzip-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(path.clone());
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(b"payload").unwrap();
    std::fs::write(&path, encoder.finish().unwrap()).unwrap();
    let uri = serde_json::to_string(&format!("compress.zlib://{}", path.display())).unwrap();
    for (modules, expected) in [
        (vec!["standard"], "disabled"),
        (vec!["standard", "zlib"], "payload"),
    ] {
        if modules.contains(&"zlib") && !cfg!(feature = "ext-zlib") {
            continue;
        }
        let registry = Arc::new(ExtensionRegistry::select_builtins(&modules).unwrap());
        assert_eq!(
            execute(
                registry,
                &format!(
                    r#"
            $stream = @fopen({uri}, 'r');
            echo $stream === false ? 'disabled' : stream_get_contents($stream);
        "#
                )
            ),
            expected
        );
    }
    let registry = Arc::new(ExtensionRegistry::select_builtins(&["standard"]).unwrap());
    assert_eq!(
        execute(
            registry,
            r#"
        class Replacement {
            public $context;
            function stream_open($path, $mode, $options, &$opened_path) { echo 'user'; return true; }
            function stream_close() {}
        }
        echo (int) stream_wrapper_register('compress.zlib', Replacement::class), ':';
        $stream = fopen('compress.zlib://anything', 'r');
        echo ':', (int) is_resource($stream);
    "#
        ),
        "1:user:1"
    );
}

#[test]
fn native_payload_gc_policy_and_request_finalization_are_distinct() {
    use php_engine::object::{Extra, NativeData};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static FINALIZED: AtomicUsize = AtomicUsize::new(0);
    struct Payload {
        value: Zval,
        opaque: bool,
    }
    impl NativeData for Payload {
        fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
            visit(&self.value);
        }
        fn gc_trace(&self, visit: &mut dyn FnMut(&Zval)) {
            if !self.opaque {
                self.trace(visit);
            }
        }
    }
    impl Drop for Payload {
        fn drop(&mut self) {
            FINALIZED.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn retain_self(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
        let value = args.at(0).deref();
        let Zval::Obj(object) = &value else {
            return Zval::Null;
        };
        *object.extra.borrow_mut() = Extra::Native(Box::new(Payload {
            value: value.clone(),
            opaque: matches!(args.at(1).deref(), Zval::Bool(true)),
        }));
        Zval::Null
    }
    static FUNCTIONS: &[FunctionTable] = &[&[("native_retain_self", retain_self)]];
    let mut definitions = ExtensionRegistry::select_builtins(&["standard"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(ExtensionDefinition::new("native-gc-test").with_tables(FUNCTIONS));
    let registry = Arc::new(ExtensionRegistry::new(definitions).unwrap());
    assert_eq!(
        execute(
            registry,
            r#"
        $object = new stdClass;
        native_retain_self($object, false);
        $weak = WeakReference::create($object);
        unset($object);
        echo gc_collect_cycles(), ':', (int) ($weak->get() === null), ':';
        $object = new stdClass;
        native_retain_self($object, true);
        $weak = WeakReference::create($object);
        unset($object);
        echo gc_collect_cycles(), ':', (int) ($weak->get() !== null);
    "#
        ),
        "1:1:0:1"
    );
    // RequestGuard dismantles the opaque cycle after the VM is dropped.
    assert_eq!(FINALIZED.load(Ordering::SeqCst), 2);
}

#[cfg(feature = "jit")]
#[test]
fn hot_custom_builtin_names_keep_the_host_handler_semantics() {
    fn custom_abs(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
        Zval::Long(42)
    }
    static FUNCTIONS: &[FunctionTable] = &[&[("abs", custom_abs)]];
    let mut definitions = ExtensionRegistry::select_builtins(&["Reflection"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(ExtensionDefinition::new("custom-abs").with_tables(FUNCTIONS));
    let registry = Arc::new(ExtensionRegistry::new(definitions).unwrap());
    for enabled in [false, true] {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
        vm.jit_enabled = enabled;
        vm.capture_output();
        assert_eq!(vm.run_direct("function host_abs($x) { return abs($x); } $sum = 0; for ($i = 0; $i < 80; $i++) { $sum += host_abs(-7); } echo $sum;"), 0);
        assert_eq!(vm.take_output(), b"3360", "JIT enabled: {enabled}");
    }
}

#[test]
fn custom_function_names_do_not_inherit_inactive_builtin_signatures() {
    fn custom_json(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
        Zval::Long(42)
    }
    static FUNCTIONS: &[FunctionTable] = &[&[("json_encode", custom_json)]];
    let mut definitions = ExtensionRegistry::select_builtins(&["Reflection"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(ExtensionDefinition::new("custom-json").with_tables(FUNCTIONS));
    let registry = Arc::new(ExtensionRegistry::new(definitions).unwrap());
    assert_eq!(
        execute(
            registry,
            r#"
        $function = new ReflectionFunction('json_encode');
        echo json_encode(), ':', $function->getNumberOfRequiredParameters(), ':',
            $function->getExtensionName(), ':', (int) $function->hasReturnType();
    "#
        ),
        "42:0:custom-json:0"
    );
}

#[test]
fn phar_compression_providers_follow_the_selected_registry() {
    let registry =
        Arc::new(ExtensionRegistry::select_builtins(&["Phar", "standard", "SPL", "json"]).unwrap());
    let directory =
        std::env::temp_dir().join(format!("php-rs-phar-providers-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let filename = serde_json::to_string(directory.join("disabled.tar").to_str().unwrap()).unwrap();
    let output = execute(
        registry.clone(),
        &format!(
            r#"
        echo json_encode([Phar::canCompress(), Phar::getSupportedCompression(), Phar::getSupportedSignatures()]), "\n";
        $p = new PharData({filename}); $p['file'] = 'contents';
        foreach ([Phar::GZ, Phar::BZ2] as $method) {{
            try {{ $p->compress($method); }} catch (BadMethodCallException $e) {{ echo $e->getMessage(), "\n"; }}
        }}
    "#
        ),
    );
    assert_eq!(
        output,
        "[false,[],[\"MD5\",\"SHA-1\",\"SHA-256\",\"SHA-512\"]]\nCannot compress entire archive with gzip, enable ext/zlib in php.ini\nCannot compress entire archive with bz2, enable ext/bz2 in php.ini\n"
    );
    // Images created with each compiled codec must be rejected before decode
    // when a later request omits that provider.
    for (module, method, suffix) in [("zlib", "GZ", "gz"), ("bz2", "BZ2", "bz2")] {
        if !DEFINITIONS
            .iter()
            .any(|definition| definition.name == module)
        {
            continue;
        }
        let enabled = Arc::new(
            ExtensionRegistry::select_builtins(&["Phar", "standard", "SPL", module]).unwrap(),
        );
        assert_eq!(
            execute(
                enabled.clone(),
                &format!("$p = new PharData({filename}); $p->compress(Phar::{method});")
            ),
            ""
        );
        let compressed = serde_json::to_string(
            directory
                .join(format!("disabled.tar.{suffix}"))
                .to_str()
                .unwrap(),
        )
        .unwrap();
        let rejected = execute(
            registry.clone(),
            &format!(
                "try {{ new PharData({compressed}); }} catch (UnexpectedValueException $e) {{ echo $e->getMessage(); }}"
            ),
        );
        assert!(
            rejected.contains(&format!("enable {module} extension in php.ini")),
            "{rejected}"
        );
        let zip = serde_json::to_string(
            directory
                .join(format!("disabled-{module}.zip"))
                .to_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            execute(
                enabled,
                &format!(
                    "$p = new PharData({zip}); $p['file'] = 'contents'; $p->compressFiles(Phar::{method});"
                )
            ),
            ""
        );
        let rejected = execute(
            registry.clone(),
            &format!(
                "try {{ new PharData({zip}); }} catch (UnexpectedValueException $e) {{ echo $e->getMessage(); }}"
            ),
        );
        let label = if module == "bz2" { "bzip2" } else { module };
        assert!(
            rejected.contains(&format!(
                "phar error: {label} extension is required in zip-based phar"
            )),
            "{rejected}"
        );
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn compiled_features_control_default_registry_surface() {
    let registry = php_engine::builtins::extensions::shared_registry();
    for (name, compiled, source) in [
        (
            "openssl",
            cfg!(feature = "ext-openssl"),
            "echo (int) extension_loaded('openssl'), (int) function_exists('openssl_digest'), (int) class_exists('OpenSSLCertificate'), (int) defined('OPENSSL_VERSION_TEXT'), (int) (ini_get('openssl.cafile') !== false);",
        ),
        (
            "zlib",
            cfg!(feature = "ext-zlib"),
            "echo (int) extension_loaded('zlib'), (int) function_exists('gzencode'), (int) class_exists('InflateContext'), (int) defined('ZLIB_VERSION'), (int) (ini_get('zlib.output_compression') !== false);",
        ),
        (
            "bz2",
            cfg!(feature = "ext-bz2"),
            "echo (int) extension_loaded('bz2'), (int) function_exists('bzcompress'), (int) in_array('compress.bzip2', stream_get_wrappers(), true), (int) in_array('bzip2.*', stream_get_filters(), true);",
        ),
        (
            "mbstring",
            cfg!(feature = "ext-mbstring"),
            "echo (int) extension_loaded('mbstring'), (int) function_exists('mb_strlen'), (int) function_exists('mb_ereg'), (int) defined('MB_CASE_UPPER'), (int) (ini_get('mbstring.regex_stack_limit') !== false);",
        ),
        (
            "soap",
            cfg!(feature = "ext-soap"),
            "echo (int) extension_loaded('soap'), (int) class_exists('SoapClient'), (int) defined('SOAP_1_1');",
        ),
        (
            "libxml",
            cfg!(feature = "ext-libxml"),
            "echo (int) extension_loaded('libxml'), (int) function_exists('libxml_get_errors'), (int) class_exists('LibXMLError'), (int) defined('LIBXML_VERSION');",
        ),
        (
            "dom",
            cfg!(feature = "ext-dom"),
            "echo (int) extension_loaded('dom'), (int) function_exists('dom_import_simplexml'), (int) class_exists('DOMDocument'), (int) class_exists('Dom\\\\XMLDocument'), (int) defined('XML_ELEMENT_NODE');",
        ),
        (
            "SimpleXML",
            cfg!(feature = "ext-simplexml"),
            "echo (int) extension_loaded('SimpleXML'), (int) function_exists('simplexml_load_string'), (int) class_exists('SimpleXMLElement');",
        ),
        (
            "xml",
            cfg!(feature = "ext-xml"),
            "echo (int) extension_loaded('xml'), (int) function_exists('xml_parser_create'), (int) class_exists('XMLParser'), (int) defined('XML_OPTION_CASE_FOLDING');",
        ),
        (
            "xmlreader",
            cfg!(feature = "ext-xmlreader"),
            "echo (int) extension_loaded('xmlreader'), (int) class_exists('XMLReader'), (int) defined('XMLReader::ELEMENT');",
        ),
        (
            "xmlwriter",
            cfg!(feature = "ext-xmlwriter"),
            "echo (int) extension_loaded('xmlwriter'), (int) function_exists('xmlwriter_open_memory'), (int) class_exists('XMLWriter');",
        ),
        (
            "xsl",
            cfg!(feature = "ext-xsl"),
            "echo (int) extension_loaded('xsl'), (int) class_exists('XSLTProcessor'), (int) defined('XSL_SECPREF_NONE');",
        ),
        (
            "curl",
            cfg!(feature = "ext-curl"),
            "echo (int) extension_loaded('curl'), (int) function_exists('curl_init'), (int) class_exists('CurlHandle'), (int) defined('CURLOPT_URL'), (int) (ini_get('curl.cainfo') !== false);",
        ),
        (
            "zip",
            cfg!(feature = "ext-zip"),
            "echo (int) extension_loaded('zip'), (int) function_exists('zip_open'), (int) class_exists('ZipArchive'), (int) defined('ZipArchive::CREATE'), (int) in_array('zip', stream_get_wrappers(), true);",
        ),
        (
            "intl",
            cfg!(feature = "ext-intl"),
            "echo (int) extension_loaded('intl'), (int) function_exists('intl_get_error_code'), (int) class_exists('Locale'), (int) defined('INTL_ICU_VERSION'), (int) (ini_get('intl.use_exceptions') !== false);",
        ),
        (
            "sqlite3",
            cfg!(feature = "ext-sqlite3"),
            "echo (int) extension_loaded('sqlite3'), (int) method_exists('SQLite3', 'version'), (int) class_exists('SQLite3'), (int) defined('SQLITE3_ASSOC'), (int) (ini_get('sqlite3.defensive') !== false);",
        ),
        (
            "pdo_sqlite",
            cfg!(feature = "ext-pdo-sqlite"),
            "echo (int) extension_loaded('pdo_sqlite'), (int) class_exists('Pdo\\Sqlite'), (int) defined('PDO::SQLITE_OPEN_READONLY'), (int) in_array('sqlite', PDO::getAvailableDrivers(), true);",
        ),
        (
            "mysqli",
            cfg!(feature = "ext-mysqli"),
            "echo (int) extension_loaded('mysqli'), (int) function_exists('mysqli_connect'), (int) class_exists('mysqli'), (int) defined('MYSQLI_ASSOC'), (int) (ini_get('mysqli.allow_persistent') !== false);",
        ),
        (
            "pdo_mysql",
            cfg!(feature = "ext-pdo-mysql"),
            "echo (int) extension_loaded('pdo_mysql'), (int) class_exists('Pdo\\Mysql'), (int) defined('PDO::MYSQL_ATTR_USE_BUFFERED_QUERY'), (int) in_array('mysql', PDO::getAvailableDrivers(), true);",
        ),
        (
            "pdo_dblib",
            cfg!(feature = "ext-pdo-dblib"),
            "echo (int) extension_loaded('pdo_dblib'), (int) class_exists('Pdo\\Dblib'), (int) defined('PDO::DBLIB_ATTR_CONNECTION_TIMEOUT'), (int) in_array('dblib', PDO::getAvailableDrivers(), true);",
        ),
        (
            "pdo_pgsql",
            cfg!(feature = "ext-pdo-pgsql"),
            "echo (int) extension_loaded('pdo_pgsql'), (int) class_exists('Pdo\\Pgsql'), (int) defined('PDO::PGSQL_ATTR_DISABLE_PREPARES'), (int) in_array('pgsql', PDO::getAvailableDrivers(), true);",
        ),
        (
            "pgsql",
            cfg!(feature = "ext-pgsql"),
            "echo (int) extension_loaded('pgsql'), (int) function_exists('pg_connect'), (int) class_exists('PgSql\\Connection'), (int) defined('PGSQL_ASSOC'), (int) (ini_get('pgsql.max_links') !== false);",
        ),
        (
            "readline",
            cfg!(feature = "ext-readline"),
            "echo (int) extension_loaded('readline'), (int) function_exists('readline'), (int) defined('READLINE_LIB'), (int) (ini_get('cli.prompt') !== false);",
        ),
        (
            "gettext",
            cfg!(feature = "ext-gettext"),
            "echo (int) extension_loaded('gettext'), (int) function_exists('gettext');",
        ),
        (
            "ldap",
            cfg!(feature = "ext-ldap"),
            "echo (int) extension_loaded('ldap'), (int) function_exists('ldap_connect'), (int) class_exists('LDAP\\Connection'), (int) defined('LDAP_OPT_PROTOCOL_VERSION'), (int) (ini_get('ldap.max_links') !== false);",
        ),
        (
            "gd",
            cfg!(feature = "ext-gd"),
            "echo (int) extension_loaded('gd'), (int) function_exists('imagecreatetruecolor'), (int) class_exists('GdImage'), (int) defined('GD_VERSION'), (int) (ini_get('gd.jpeg_ignore_warning') !== false);",
        ),
        (
            "sodium",
            cfg!(feature = "ext-sodium"),
            "echo (int) extension_loaded('sodium'), (int) function_exists('sodium_crypto_generichash'), (int) defined('SODIUM_LIBRARY_VERSION');",
        ),
    ] {
        assert_eq!(registry.find(name.as_bytes()).is_some(), compiled);
        let expected = if compiled { '1' } else { '0' };
        let output = execute(registry.clone(), source);
        assert!(!output.is_empty());
        assert!(
            output.chars().all(|value| value == expected),
            "{name}: {output}"
        );
        if !compiled {
            assert!(matches!(
                ExtensionRegistry::select_builtins(&[name]),
                Err(RegistryError::UnknownModule(_))
            ));
        }
    }
}

#[test]
fn pdo_legacy_constants_belong_to_selected_drivers() {
    let drivers = [
        ("pdo_dblib", "DBLIB_ATTR_CONNECTION_TIMEOUT", "dblib"),
        ("pdo_mysql", "MYSQL_ATTR_USE_BUFFERED_QUERY", "mysql"),
        ("pdo_pgsql", "PGSQL_ATTR_DISABLE_PREPARES", "pgsql"),
        ("pdo_sqlite", "SQLITE_OPEN_READONLY", "sqlite"),
    ];
    for selected in std::iter::once(None).chain(
        drivers
            .iter()
            .filter(|(name, _, _)| {
                php_engine::builtins::extensions::shared_registry()
                    .find(name.as_bytes())
                    .is_some()
            })
            .map(|(name, _, _)| Some(*name)),
    ) {
        let mut names = vec!["PDO", "standard"];
        if let Some(module) = selected {
            names.push(module);
        }
        let registry = Arc::new(ExtensionRegistry::select_builtins(&names).unwrap());
        for (module, constant, _) in drivers {
            assert_eq!(
                execute(
                    registry.clone(),
                    &format!("echo (int) defined('PDO::{constant}');")
                ),
                if selected == Some(module) { "1" } else { "0" },
                "{module}: {selected:?}"
            );
        }
    }
}

#[test]
fn independently_compiled_xml_providers_execute_native_operations() {
    let available = php_engine::builtins::extensions::shared_registry();
    for (module, source, expected) in [
        (
            "libxml",
            "echo (int) libxml_use_internal_errors(true), (int) libxml_use_internal_errors();",
            "01",
        ),
        (
            "SimpleXML",
            "echo simplexml_load_string('<r><v>ok</v></r>')->v;",
            "ok",
        ),
        (
            "dom",
            r#"
            $d = new DOMDocument; $d->loadXML('<r/>');
            $x = new DOMXPath($d); $x->registerNamespace('php', 'http://php.net/xpath');
            $x->registerPHPFunctions(['strlen']);
            echo $x->evaluate('php:functionString("strlen", "abcd")');
        "#,
            "4",
        ),
        (
            "xml",
            "$p = xml_parser_create(); echo xml_parse($p, '<r/>', true);",
            "1",
        ),
        (
            "xmlreader",
            "$r = new XMLReader; $r->XML('<r/>'); $r->read(); echo $r->name;",
            "r",
        ),
        (
            "xmlwriter",
            "$w = new XMLWriter; $w->openMemory(); $w->writeElement('r', 'ok'); echo $w->outputMemory();",
            "<r>ok</r>",
        ),
        (
            "xsl",
            r#"
            $d = new DOMDocument; $d->loadXML('<r/>');
            $s = new DOMDocument; $s->loadXML('<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:php="http://php.net/xsl"><xsl:template match="/"><result><xsl:value-of select="php:functionString(\'strlen\', \'abcd\')"/></result></xsl:template></xsl:stylesheet>');
            $p = new XSLTProcessor; $p->registerPHPFunctions(['strlen']);
            $p->importStylesheet($s); echo $p->transformToDoc($d)->documentElement->textContent;
        "#,
            "4",
        ),
    ] {
        if available.find(module.as_bytes()).is_none() {
            continue;
        }
        let registry = Arc::new(ExtensionRegistry::select_builtins(&[module, "standard"]).unwrap());
        assert_eq!(execute(registry, source), expected, "{module}");
    }
}

#[test]
fn shared_codecs_and_image_probing_work_without_mbstring_or_xml_providers() {
    let registry =
        Arc::new(ExtensionRegistry::select_builtins(&["standard", "iconv", "exif"]).unwrap());
    assert_eq!(
        execute(
            registry,
            r#"
            echo (int) extension_loaded('mbstring'), (int) extension_loaded('libxml'), ':';
            echo bin2hex(iconv('UTF-8', 'ISO-8859-1', chr(195).chr(169))), ':';
            $size = getimagesizefromstring('<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"/>');
            echo $size[0], ':', $size[1];
        "#
        ),
        "00:e9:20:10"
    );
}

#[test]
fn compiled_mbstring_executes_native_regex() {
    if !cfg!(feature = "ext-mbstring") {
        return;
    }
    let registry = Arc::new(ExtensionRegistry::select_builtins(&["mbstring", "standard"]).unwrap());
    assert_eq!(
        execute(
            registry,
            "echo mb_strlen(chr(195).chr(169), 'UTF-8'), ':', (int) mb_ereg('^a+$', 'aaa');"
        ),
        "1:1"
    );
}

#[test]
fn independently_compiled_compression_codecs_round_trip() {
    for (module, source) in [
        ("zlib", "echo gzdecode(gzencode('payload'));"),
        ("bz2", "echo bzdecompress(bzcompress('payload'));"),
    ] {
        if !DEFINITIONS
            .iter()
            .any(|definition| definition.name == module)
        {
            continue;
        }
        let registry = Arc::new(ExtensionRegistry::select_builtins(&[module]).unwrap());
        assert_eq!(execute(registry, source), "payload");
    }
}

#[test]
fn compressed_swf_requires_the_zlib_provider() {
    let registry = Arc::new(ExtensionRegistry::select_builtins(&["standard"]).unwrap());
    assert_eq!(
        execute(
            registry,
            r#"
            set_error_handler(function ($level, $message) { echo $level, ':', $message, "\n"; });
            var_dump(getimagesizefromstring('CWS'.str_repeat(chr(0), 40)));
        "#
        ),
        "8:getimagesizefromstring(): The image is a compressed SWF file, but you do not have a static version of the zlib extension enabled\nbool(false)\n"
    );
}

#[test]
fn compressed_archive_image_rejects_invalid_bytes() {
    use php_engine::builtins::phar;
    let path = std::env::temp_dir().join(format!("php-rs-invalid-codec-{}", std::process::id()));
    std::fs::write(&path, b"not a compressed archive").unwrap();
    for compression in [
        phar::PHAR_FILE_COMPRESSED_GZ,
        phar::PHAR_FILE_COMPRESSED_BZ2,
    ] {
        let error =
            phar::archive_image(path.as_os_str().as_encoded_bytes(), compression).unwrap_err();
        assert!(error.contains("unable to decompress"), "{error}");
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn independently_compiled_sqlite_interfaces_execute_queries() {
    let registry = php_engine::builtins::extensions::shared_registry();
    if cfg!(feature = "ext-sqlite3") {
        assert_eq!(
            execute(
                registry.clone(),
                "$db = new SQLite3(':memory:'); echo $db->querySingle('SELECT 42');"
            ),
            "42"
        );
    }
    if cfg!(feature = "ext-pdo-sqlite") {
        assert_eq!(
            execute(
                registry,
                "$db = new PDO('sqlite::memory:'); echo $db->query('SELECT 43')->fetchColumn();"
            ),
            "43"
        );
    }
}

#[test]
fn mysqlnd_info_lists_only_selected_interfaces() {
    let available = php_engine::builtins::extensions::shared_registry();
    for module in ["mysqli", "pdo_mysql"] {
        if available.find(module.as_bytes()).is_none() {
            continue;
        }
        let registry = Arc::new(
            ExtensionRegistry::select_builtins(&[module, "Reflection", "standard"]).unwrap(),
        );
        let output = execute(registry, "(new ReflectionExtension('mysqlnd'))->info();");
        assert!(
            output.contains(&format!("API Extensions => {module}\n")),
            "{output}"
        );
    }
}
