use php_engine::args::Arguments as CallArgs;
use php_engine::extension::{
    ConstantArrayItem, ConstantDefinition, ConstantKey, ConstantValue, ExtensionDefinition,
    ExtensionRegistry, FunctionDefinition, IniAccess, IniDefinition, IniStage, RegistryError,
};
use php_engine::zval::Zval;
use php_engine::{RequestGuard, Vm};
use std::cell::{Cell, RefCell};
use std::sync::Arc;

fn bump(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Long(value) = args.at(0).deref() else {
        panic!("argument was not coerced");
    };
    let Zval::Long(delta) = args.at(1).deref() else {
        panic!("default missing");
    };
    let value = Zval::Long(value + delta);
    let Zval::Ref(reference) = &*args.at(0) else {
        panic!("reference missing");
    };
    reference.set(value.clone());
    value
}
fn answer(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(42)
}
static FUNCTIONS: &[FunctionDefinition] = &[FunctionDefinition {
    name: "Sdk\\bump",
    declaration: "namespace Sdk; function bump(int &$value, int $delta = 2): int {}",
    handler: bump,
}];
static CONSTANTS: &[ConstantDefinition] = &[
    ConstantDefinition {
        name: "Sdk\\CONFIG",
        value: ConstantValue::Array(&[
            ConstantArrayItem {
                key: Some(ConstantKey::Bytes(b"text")),
                value: ConstantValue::Bytes(b"a\0\xff"),
            },
            ConstantArrayItem {
                key: Some(ConstantKey::Bytes(b"12")),
                value: ConstantValue::Integer(12),
            },
        ]),
    },
    ConstantDefinition {
        name: "SDK_VERSION",
        value: ConstantValue::Bytes(b"0.1"),
    },
];

#[derive(Default)]
struct Settings {
    number: Cell<i64>,
    reject_restore: Cell<bool>,
    events: RefCell<Vec<(String, Vec<u8>, IniStage)>>,
}
fn on_modify(vm: &mut Vm, name: &'static str, value: Option<&[u8]>, stage: IniStage) -> bool {
    let value = value.unwrap_or_default();
    let state = vm.extension_state(b"declarations").unwrap();
    let data = state
        .data::<Settings>()
        .unwrap()
        .unwrap_or_else(|| state.initialize(Settings::default()).unwrap());
    data.events
        .borrow_mut()
        .push((name.into(), value.to_vec(), stage));
    if value == b"reject" || (stage == IniStage::Restore && data.reject_restore.get()) {
        return false;
    }
    if name == "sdk.number" {
        let Ok(number) = std::str::from_utf8(value)
            .unwrap_or_default()
            .parse::<i64>()
        else {
            return false;
        };
        if stage == IniStage::Runtime && number == 7 {
            let _ = vm.call_value(&Zval::from("on_ini_reentry"), Vec::new());
            if vm.exception.is_some() {
                return false;
            }
        }
        data.number.set(number);
    }
    stage != IniStage::Shutdown // shutdown still restores the master value
}
static INI: &[IniDefinition] = &[
    IniDefinition {
        name: "sdk.number",
        default: Some(b"1"),
        access: IniAccess::ALL,
        on_modify: Some(on_modify),
    },
    IniDefinition {
        name: "sdk.other",
        default: Some(b"other"),
        access: IniAccess::ALL,
        on_modify: None,
    },
    IniDefinition {
        name: "sdk.system",
        default: Some(b"locked"),
        access: IniAccess::SYSTEM,
        on_modify: Some(on_modify),
    },
    IniDefinition {
        name: "sdk.null",
        default: None,
        access: IniAccess::ALL,
        on_modify: Some(on_modify),
    },
];
fn registry() -> Arc<ExtensionRegistry> {
    let mut definitions = ExtensionRegistry::select_builtins(&["standard", "Reflection", "json"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(
        ExtensionDefinition::new("declarations")
            .with_functions(FUNCTIONS)
            .with_constants(CONSTANTS)
            .with_ini(INI),
    );
    Arc::new(ExtensionRegistry::new(definitions).unwrap())
}
fn run(vm: &mut Vm, source: &str) -> String {
    vm.capture_output();
    let status = vm.run_direct(source);
    let output = String::from_utf8(vm.take_output()).unwrap();
    assert_eq!(status, 0, "{output}");
    output
}

#[test]
fn native_signatures_preserve_types_defaults_names_and_references() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry()).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        $value = '4'; echo Sdk\bump(value: $value), ':', $value, ':';
        $function = new ReflectionFunction('sdk\\BUMP');
        echo $function->getName(), ':', $function->getNumberOfRequiredParameters(), ':', $function->getReturnType(), ':';
        echo (int) $function->getParameters()[0]->isPassedByReference(), ':', $function->getParameters()[1]->getDefaultValue(), ':';
        echo $function->getExtensionName(), ':', get_extension_funcs('declarations')[0], ':';
        try { $bad = []; Sdk\bump($bad); } catch (TypeError $e) { echo 'type:'; }
        try { Sdk\bump(); } catch (ArgumentCountError $e) { echo 'arity'; }
    "#
        ),
        "6:6:Sdk\\bump:1:int:1:2:declarations:Sdk\\bump:type:arity"
    );
}

#[test]
fn constants_are_owned_binary_safe_and_fresh_for_every_vm() {
    let registry = registry();
    for _ in 0..2 {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
        assert_eq!(
            run(
                &mut vm,
                r#"
            $copy = Sdk\CONFIG; $copy['text'] = 'changed';
            echo bin2hex(Sdk\CONFIG['text']), ':', Sdk\CONFIG[12], ':';
            echo (new ReflectionConstant('sdk\\CONFIG'))->getExtensionName(), ':';
            echo implode(',', array_keys((new ReflectionExtension('declarations'))->getConstants())), ':';
            echo count(get_defined_constants(true)['declarations']), ':';
            echo (int) str_contains((string) new ReflectionExtension('declarations'), 'SDK_VERSION');
        "#
            ),
            "6100ff:12:declarations:Sdk\\CONFIG,SDK_VERSION:2:1"
        );
    }
}

#[test]
fn ini_permissions_reentry_rejection_and_restore_use_the_accepted_master() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry()).unwrap();
    php_engine::builtins::errfuncs::startup_ini_parsed(&mut vm, "sdk.number", "3");
    php_engine::builtins::errfuncs::startup_ini_parsed(&mut vm, "sdk.number", "reject");
    php_engine::builtins::errfuncs::startup_ini_parsed(&mut vm, "sdk.system", "configured");
    let settings = vm
        .extension_state(b"declarations")
        .unwrap()
        .data::<Settings>()
        .unwrap()
        .unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        function on_ini_reentry() {
            echo ini_get('sdk.number'), ':';
            echo (int) (ini_set('sdk.number', '9') === false), ':';
            ini_set('sdk.other', 'changed'); gc_collect_cycles();
        }
        echo ini_get('sdk.number'), ':', ini_get('sdk.system'), ':';
        echo (int) (ini_set('sdk.system', 'runtime') === false), ':';
        echo (int) ((new ReflectionExtension('declarations'))->getINIEntries()['sdk.null'] === null), ':';
        echo ini_get_all('declarations')['sdk.number']['global_value'], ':';
        echo ini_set('sdk.number', '7'), ':', ini_get('sdk.number'), ':';
        ini_restore('sdk.number'); echo ini_get('sdk.number'), ':';
        ini_set('sdk.number', '4'); ini_set('sdk.null', 'value');
        echo ini_get_all('declarations')['sdk.number']['global_value'], ':';
        echo (int) str_contains((string) new ReflectionExtension('declarations'), 'sdk.number');
    "#
        ),
        "3:configured:1:1:3:3:1:3:7:3:3:1"
    );
    assert_eq!(settings.number.get(), 3);
    assert_eq!(
        vm.ini.get(b"sdk.number".as_slice()).unwrap().as_bytes(),
        b"3"
    );
    assert!(!vm.ini.contains_key(b"sdk.null".as_slice()));
    assert_eq!(
        settings
            .events
            .borrow()
            .iter()
            .filter(|(_, _, stage)| *stage == IniStage::Shutdown)
            .count(),
        2
    );
}

#[test]
fn custom_handlers_reusing_disabled_builtin_names_do_not_get_special_opcodes() {
    static CUSTOM: &[FunctionDefinition] = &[FunctionDefinition {
        name: "count",
        declaration: "function count($value): int {}",
        handler: answer,
    }];
    let _request = RequestGuard::begin();
    let mut definitions = ExtensionRegistry::select_builtins(&[])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(ExtensionDefinition::new("replacement").with_functions(CUSTOM));
    let mut vm = Vm::with_extensions(
        "cli",
        Arc::new(ExtensionRegistry::new(definitions).unwrap()),
    )
    .unwrap();
    assert_eq!(run(&mut vm, "echo count('abc');"), "42");
}

#[test]
fn invalid_declarations_are_rejected_before_vm_installation() {
    for declaration in [
        "function other() {}",
        "function bad() { echo 'side effect'; }",
        "function bad() {} echo 'side effect';",
        "function bad(int $a, int $a) {}",
    ] {
        let functions = Box::leak(Box::new([FunctionDefinition {
            name: "bad",
            declaration,
            handler: answer,
        }]));
        assert!(matches!(
            ExtensionRegistry::new([ExtensionDefinition::new("invalid").with_functions(functions)]),
            Err(RegistryError::InvalidDeclaration { .. })
        ));
    }
    static DUPLICATE: &[ConstantDefinition] = &[
        ConstantDefinition {
            name: "SDK\\VALUE",
            value: ConstantValue::Null,
        },
        ConstantDefinition {
            name: "sdk\\VALUE",
            value: ConstantValue::Null,
        },
    ];
    assert!(matches!(
        ExtensionRegistry::new([ExtensionDefinition::new("invalid").with_constants(DUPLICATE)]),
        Err(RegistryError::DuplicateConstant(_))
    ));
    let mut definitions = ExtensionRegistry::select_builtins(&[])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(
        ExtensionDefinition::new("invalid").with_ini(&[IniDefinition {
            name: "memory_limit",
            default: None,
            access: IniAccess::ALL,
            on_modify: None,
        }]),
    );
    assert!(matches!(
        ExtensionRegistry::new(definitions),
        Err(RegistryError::DuplicateIni("memory_limit"))
    ));
}

#[test]
fn reference_coercion_respects_strict_mode_and_typed_property_sources() {
    let registry = registry();
    {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
        assert_eq!(
            run(
                &mut vm,
                r#"
            class Values { public string $text = '4'; public float $number = 4.2; }
            $values = new Values;
            foreach (['text', 'number'] as $property) {
                try { Sdk\bump($values->$property); } catch (TypeError $e) { echo 'rejected:'; }
            }
            echo $values->text, ':', $values->number;
        "#
            ),
            "rejected:rejected:4:4.2"
        );
    }
    {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry).unwrap();
        assert_eq!(
            run(
                &mut vm,
                r#"
            declare(strict_types=1); $value = '4';
            try { Sdk\bump($value); } catch (TypeError $e) { echo 'strict:'; }
            echo $value;
        "#
            ),
            "strict:4"
        );
    }
}

#[test]
fn ini_restore_can_reject_but_shutdown_forces_restoration() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry()).unwrap();
    let settings = vm
        .extension_state(b"declarations")
        .unwrap()
        .data::<Settings>()
        .unwrap()
        .unwrap();
    settings.reject_restore.set(true);
    php_engine::builtins::errfuncs::startup_ini_parsed(&mut vm, "sdk.null", "reject");
    assert_eq!(
        run(
            &mut vm,
            r#"
        echo (int) ((new ReflectionExtension('declarations'))->getINIEntries()['sdk.null'] === null), ':';
        ini_set('sdk.number', '4'); ini_restore('sdk.number'); echo ini_get('sdk.number');
    "#
        ),
        "1:4"
    );
    assert_eq!(settings.number.get(), 1);
    assert_eq!(
        vm.ini.get(b"sdk.number".as_slice()).unwrap().as_bytes(),
        b"1"
    );
}

#[test]
fn failed_default_handler_closes_partial_native_state() {
    use std::rc::Weak;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CLOSED: AtomicUsize = AtomicUsize::new(0);
    struct Partial(Weak<php_engine::extension::RequestState>);
    impl Drop for Partial {
        fn drop(&mut self) {
            assert!(self.0.upgrade().unwrap().is_closed());
            CLOSED.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn reject(vm: &mut Vm, _: &'static str, _: Option<&[u8]>, _: IniStage) -> bool {
        let state = vm.extension_state(b"bad-default").unwrap();
        state
            .initialize(Partial(std::rc::Rc::downgrade(&state)))
            .unwrap();
        state.retain(Zval::from("partial root")).unwrap();
        false
    }
    let _request = RequestGuard::begin();
    let mut definitions = ExtensionRegistry::select_builtins(&[])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(
        ExtensionDefinition::new("bad-default").with_ini(&[IniDefinition {
            name: "bad.default",
            default: Some(b"bad"),
            access: IniAccess::ALL,
            on_modify: Some(reject),
        }]),
    );
    assert!(matches!(
        Vm::with_extensions(
            "cli",
            Arc::new(ExtensionRegistry::new(definitions).unwrap())
        ),
        Err(RegistryError::Initialization {
            name: "bad.default",
            ..
        })
    ));
    assert_eq!(CLOSED.load(Ordering::SeqCst), 1);
}

#[test]
fn cyclic_or_overflowing_constant_arrays_are_rejected() {
    static CYCLE: [ConstantArrayItem; 1] = [ConstantArrayItem {
        key: None,
        value: ConstantValue::Array(&CYCLE),
    }];
    static BAD: &[ConstantDefinition] = &[ConstantDefinition {
        name: "CYCLE",
        value: ConstantValue::Array(&CYCLE),
    }];
    assert!(matches!(
        ExtensionRegistry::new([ExtensionDefinition::new("cycle").with_constants(BAD)]),
        Err(RegistryError::InvalidDeclaration { .. })
    ));
    static OVERFLOW: &[ConstantDefinition] = &[ConstantDefinition {
        name: "OVERFLOW",
        value: ConstantValue::Array(&[
            ConstantArrayItem {
                key: Some(ConstantKey::Integer(i64::MAX)),
                value: ConstantValue::Null,
            },
            ConstantArrayItem {
                key: None,
                value: ConstantValue::Null,
            },
        ]),
    }];
    assert!(matches!(
        ExtensionRegistry::new([ExtensionDefinition::new("overflow").with_constants(OVERFLOW)]),
        Err(RegistryError::InvalidDeclaration { .. })
    ));
}

#[test]
fn phpinfo_and_extension_info_display_custom_ini_and_version() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry()).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        ini_set('sdk.other', 'local');
        ob_start(); (new ReflectionExtension('declarations'))->info(); $info = ob_get_clean();
        echo (int) str_contains($info, 'Version =>'), ':',
             (int) str_contains($info, 'sdk.other => local => other'), ':';
        ob_start(); phpinfo(INFO_MODULES); $all = ob_get_clean();
        echo (int) str_contains($all, 'sdk.other => local => other');
    "#
        ),
        "1:1:1"
    );
}

#[test]
fn constants_can_replace_inactive_module_names_without_inheriting_their_owners() {
    static REPLACEMENTS: &[ConstantDefinition] = &[
        ConstantDefinition {
            name: "JSON_ERROR_NONE",
            value: ConstantValue::Integer(42),
        },
        ConstantDefinition {
            name: "SID",
            value: ConstantValue::Bytes(b"custom"),
        },
    ];
    let _request = RequestGuard::begin();
    let mut definitions = ExtensionRegistry::select_builtins(&["standard", "Reflection"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(ExtensionDefinition::new("replacement").with_constants(REPLACEMENTS));
    let mut vm = Vm::with_extensions(
        "cli",
        Arc::new(ExtensionRegistry::new(definitions).unwrap()),
    )
    .unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        echo JSON_ERROR_NONE, ':', (new ReflectionConstant('JSON_ERROR_NONE'))->getExtensionName(), ':',
             get_defined_constants(true)['replacement']['SID'];
    "#
        ),
        "42:replacement:custom"
    );
}

#[test]
fn replacement_functions_do_not_inherit_name_based_native_argument_rules() {
    static REPLACEMENTS: &[FunctionDefinition] = &[
        FunctionDefinition {
            name: "strtr",
            declaration: "function strtr(int $a, int $b): int {}",
            handler: answer,
        },
        FunctionDefinition {
            name: "hash_equals",
            declaration: "function hash_equals(int $a, int $b): int {}",
            handler: answer,
        },
    ];
    let _request = RequestGuard::begin();
    let mut definitions = ExtensionRegistry::select_builtins(&[])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(ExtensionDefinition::new("replacement").with_functions(REPLACEMENTS));
    let mut vm = Vm::with_extensions(
        "cli",
        Arc::new(ExtensionRegistry::new(definitions).unwrap()),
    )
    .unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        echo strtr(1, 2), ':';
        try { hash_equals('invalid', 'invalid'); } catch (TypeError $e) { echo 'declared-type'; }
    "#
        ),
        "42:declared-type"
    );
}

#[test]
fn custom_module_registration_numbers_are_unique_and_follow_registration_order() {
    let mut definitions = ExtensionRegistry::select_builtins(&["standard"])
        .unwrap()
        .definitions()
        .to_vec();
    let highest = definitions
        .iter()
        .map(|module| module.module_number)
        .max()
        .unwrap();
    definitions.push(ExtensionDefinition::new("first"));
    definitions.push(ExtensionDefinition::new("second"));
    let registry = ExtensionRegistry::new(definitions).unwrap();
    assert_eq!(registry.find(b"first").unwrap().module_number, highest + 1);
    assert_eq!(registry.find(b"second").unwrap().module_number, highest + 2);
    assert!(matches!(
        ExtensionRegistry::new([
            ExtensionDefinition::new("first").with_module_number(3),
            ExtensionDefinition::new("second").with_module_number(3),
        ]),
        Err(RegistryError::DuplicateModuleNumber {
            module: "second",
            number: 3
        })
    ));
}

#[test]
fn inactive_zlib_header_hook_preserves_custom_ini_ownership() {
    let _request = RequestGuard::begin();
    let mut definitions = ExtensionRegistry::select_builtins(&["standard"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(
        ExtensionDefinition::new("replacement").with_ini(&[IniDefinition {
            name: "zlib.output_compression",
            default: Some(b"custom"),
            access: IniAccess::ALL,
            on_modify: None,
        }]),
    );
    let registry = Arc::new(ExtensionRegistry::new(definitions).unwrap());
    let mut vm = Vm::with_extensions("cli", registry).unwrap();
    assert!(vm.header_op(b"Content-Length: 4"));
    assert_eq!(
        run(&mut vm, "echo ini_get('zlib.output_compression');"),
        "custom"
    );
}
