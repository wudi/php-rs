use php_engine::extension::{ExtensionRegistry, RegistryError, native};
use php_engine::{RequestGuard, Vm};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Module {
    directory: PathBuf,
    definition: php_engine::extension::ExtensionDefinition,
}
impl Module {
    fn compile(defines: &[&str]) -> (PathBuf, PathBuf) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "php-rs-native-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let engine = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let library = directory.join(if cfg!(target_os = "macos") {
            "module.dylib"
        } else {
            "module.so"
        });
        let events = directory.join("events.txt");
        let mut cc = Command::new("cc");
        cc.args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-fPIC"])
            .arg(if cfg!(target_os = "macos") {
                "-dynamiclib"
            } else {
                "-shared"
            })
            .arg(format!("-DEVENT_FILE={:?}", events.to_str().unwrap()));
        for define in defines {
            cc.arg(format!("-D{define}"));
        }
        let output = cc
            .arg("-I")
            .arg(engine.join("../../include"))
            .arg(engine.join("tests/native/fixture.c"))
            .arg("-o")
            .arg(&library)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        (directory, library)
    }
    fn build(defines: &[&str]) -> Self {
        let (directory, library) = Self::compile(defines);
        let definition = unsafe { native::load(&library) }.unwrap();
        Self {
            directory,
            definition,
        }
    }
    fn registry(&self) -> Arc<ExtensionRegistry> {
        let mut definitions =
            ExtensionRegistry::select_builtins(&["standard", "Reflection", "SPL"])
                .unwrap()
                .definitions()
                .to_vec();
        definitions.push(self.definition);
        Arc::new(ExtensionRegistry::new(definitions).unwrap())
    }
    fn events(&self) -> String {
        std::fs::read_to_string(self.directory.join("events.txt")).unwrap_or_default()
    }
}
impl Drop for Module {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}
fn run(vm: &mut Vm, source: &str) -> String {
    vm.capture_output();
    let status = vm.run_direct(source);
    let output = String::from_utf8(vm.take_output()).unwrap();
    assert_eq!(status, 0, "{output}");
    output
}
#[test]
fn c_module_values_signatures_constants_ini_and_reflection() {
    let module = Module::build(&[]);
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", module.registry()).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        echo bin2hex(NativeDemo\binary()), ':', NativeDemo\stale(), ':', NativeDemo\stale(), ':';
        echo bin2hex(NATIVE_CONFIG['binary']), ':', NATIVE_CONFIG[0], ':';
        echo ini_get('native_demo.prefix'), ':';
        ini_set('native_demo.prefix', 'changed'); echo ini_get('native_demo.prefix'), ':';
        var_export(ini_set('native_demo.prefix','reject')); echo ':';
        ini_restore('native_demo.prefix'); echo ini_get('native_demo.prefix'), ':';
        $extension = new ReflectionExtension('native_demo'); echo $extension->getVersion(), ':';
        echo (new ReflectionFunction('NativeDemo\\assign'))->getExtensionName(), ':';
        $array=NativeDemo\arrays(); echo count($array), ':', $array["a\0b"], ':', $array[0];
    "#
        ),
        "6100ff:42:42:6100ff:12:hello:changed:false:hello:0.1.0:native_demo:2:7:7"
    );
}
#[test]
fn c_callbacks_reenter_release_their_roots_and_propagate_exceptions() {
    let module = Module::build(&[]);
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", module.registry()).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        NativeDemo\keep(function($value){ NativeDemo\clear(); return $value + 2; });
        gc_collect_cycles(); echo NativeDemo\fire(['value'=>40]), ':';
        try { NativeDemo\raise(); } catch (RuntimeException $error) { echo bin2hex($error->getMessage()), ':'; }
        echo NativeDemo\caught(function(){ throw new Error('caught by C'); }), ':';
        $value='old'; NativeDemo\assign(value:'new',target:$value); echo $value, ':';
        class Typed { public int $value=3; }
        $typed=new Typed; try { NativeDemo\assign($typed->value, []); } catch(TypeError $error){echo 'type:';}
        echo $typed->value, ':';
        try { NativeDemo\rethrow(new Error('again')); } catch (Error $error) { echo $error->getMessage(); }
    "#
        ),
        "42:6e6174697665006d657373616765:caught:new:type:3:again"
    );
}

#[test]
fn c_request_initialization_can_call_php_before_main_compilation() {
    let module = Module::build(&["REQUEST_INIT_CALL"]);
    let _request = RequestGuard::begin();
    let mut vm = Box::new(Vm::with_extensions("cli", module.registry()).unwrap());
    assert_eq!(
        run(&mut vm, r"echo NativeDemo\next(), ':', NativeDemo\total();"),
        "2:2"
    );
}
#[test]
fn c_classes_clone_trace_cycles_and_finalize_native_resources() {
    let module = Module::build(&[]);
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", module.registry()).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        class Child extends NativeDemo\Counter {}
        $counter=new Child('4'); echo $counter->increment(amount:2), ':';
        $copy=clone $counter; echo $copy->increment(), ':', $counter->increment(), ':';
        echo (new ReflectionClass(NativeDemo\Counter::class))->getExtensionName(), ':';
        $counter->link($counter); $copy->link($copy); unset($counter,$copy); gc_collect_cycles();
        echo NativeDemo\freed(), ':';
        $object=new stdClass; NativeDemo\attach($object,function()use($object){}); unset($object);gc_collect_cycles();
        echo NativeDemo\freed();
    "#
        ),
        "6:7:7:native_demo:2:3"
    );
}
#[test]
fn c_api_constructs_objects_and_checks_property_types() {
    let module = Module::build(&[]);
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", module.registry()).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        class Box { public int $value; function __construct(int $value){$this->value=$value;} }
        $box=NativeDemo\make(Box::class,['value'=>8]); echo $box->value, ':', NativeDemo\property($box,9), ':';
        try{NativeDemo\property($box,[]);}catch(TypeError $error){echo 'type:';}
        echo $box->value;
    "#
        ),
        "8:9:type:9"
    );
}
#[test]
fn c_request_data_is_isolated_and_persistent_data_is_shared() {
    let module = Module::build(&[]);
    let registry = module.registry();
    for expected in ["1:2:2", "1:2:4"] {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
        assert_eq!(
            run(
                &mut vm,
                "echo NativeDemo\\next(), ':', NativeDemo\\next(), ':', NativeDemo\\total();"
            ),
            expected
        );
    }
    drop(registry);
    assert_eq!(
        module.events(),
        "process init\nrequest init\nrequest shutdown\npost shutdown\nrequest free\nrequest init\nrequest shutdown\npost shutdown\nrequest free\nprocess free\n"
    );
}
#[test]
fn c_callbacks_can_suspend_and_resume_in_non_stack_fibre_order() {
    let module = Module::build(&[]);
    let mut definitions = module.registry().definitions().to_vec();
    // Core owns Fibre, so no optional providers are needed.
    let registry = Arc::new(ExtensionRegistry::new(std::mem::take(&mut definitions)).unwrap());
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        NativeDemo\keep(function($label){Fiber::suspend($label);return $label;});
        $a=new Fiber(fn()=>NativeDemo\fire(['A'])); $b=new Fiber(fn()=>NativeDemo\fire(['B']));
        echo $a->start(), ':', $b->start(), ':';
        $a->resume(); echo $a->getReturn(), ':'; $b->resume(); echo $b->getReturn();
        NativeDemo\clear();
    "#
        ),
        "A:B:A:B"
    );
}
#[test]
fn c_argument_snapshots_survive_out_of_order_resumes_and_exception_cleanup() {
    let module = Module::build(&[]);
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", module.registry()).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"class NativeArgumentPayload {
    public function __construct(public string $label) {}
    public function __destruct() { echo 'drop-',$this->label,';'; }
}
function printNativeArgumentResult(array $result): void {
    echo $result[0],':',$result[1],':',$result[2],':';
    echo $result[3]->label,':',$result[4]->label,':',$result[5],';';
}
$left=10; $right=20;
$sourceA=new NativeArgumentPayload('A');
$sourceB=new NativeArgumentPayload('B');
$a=new Fiber(function() use (&$left,&$sourceA) {
    return NativeDemo\after_callback(function() use (&$left,&$sourceA) {
        $sourceA=null; gc_collect_cycles(); Fiber::suspend('a');
        $left+=3; return 'done-a';
    },$left,$sourceA,'extra');
});
$b=new Fiber(function() use (&$right,&$sourceB) {
    return NativeDemo\after_callback(function() use (&$right,&$sourceB) {
        $sourceB=null; gc_collect_cycles(); Fiber::suspend('b');
        $right+=5; return 'done-b';
    },$right,$sourceB);
});
echo $a->start(),':',$b->start(),':';
$a->resume(); printNativeArgumentResult($a->getReturn()); unset($a);
$b->resume(); printNativeArgumentResult($b->getReturn()); unset($b);
try {
    NativeDemo\after_callback(function() { throw new Error('stopped'); },$left,new NativeArgumentPayload('throw'));
} catch (Error $error) { echo $error->getMessage(),';'; }
gc_collect_cycles();
"#,
        ),
        "a:b:4:13:13:A:A:done-a;drop-A;3:25:25:B:B:done-b;drop-B;stopped;drop-throw;"
    );
}
#[test]
fn c_startup_failures_cleanup_partial_native_data() {
    let module = Module::build(&["FAIL_REQUEST"]);
    let registry = module.registry();
    {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
        vm.capture_output();
        assert_eq!(vm.run_direct("echo 'must not execute';"), 255);
        assert!(
            !String::from_utf8(vm.take_output())
                .unwrap()
                .contains("must not execute")
        );
    }
    drop(registry);
    assert_eq!(
        module.events(),
        "process init\nrequest init\nrequest shutdown\npost shutdown\nrequest free\nprocess free\n"
    );
    let module = Module::build(&["FAIL_PROCESS"]);
    assert!(matches!(
        ExtensionRegistry::new([module.definition]),
        Err(RegistryError::ProcessInitialization { .. })
    ));
    assert_eq!(module.events(), "process init\nprocess free\n");
}
#[test]
fn loader_rejects_missing_dependencies_before_initialization() {
    let module = Module::build(&["MISSING_DEPENDENCY"]);
    assert!(matches!(
        ExtensionRegistry::new([module.definition]),
        Err(RegistryError::MissingDependency { .. })
    ));
    assert!(module.events().is_empty());
}

#[test]
fn loader_validates_abi_version_flags_and_descriptor_prefix() {
    for (defines, expected) in [
        (vec!["ABI_VERSION=99"], "unsupported php-rs module ABI 99"),
        (vec!["MODULE_FLAGS=0"], "PHPRS_THREAD_SAFE"),
        (vec!["TRUNCATED_DESCRIPTOR"], "descriptor is truncated"),
    ] {
        let (directory, library) = Module::compile(&defines);
        let error = unsafe { native::load(&library) }.err().unwrap();
        assert!(error.to_string().contains(expected), "{error}");
        assert!(!directory.join("events.txt").exists());
        // Rejected modules are cached; reloading cannot execute another entry.
        assert_eq!(
            unsafe { native::load(&library) }.err().unwrap().to_string(),
            error.to_string()
        );
        std::fs::remove_dir_all(directory).unwrap();
    }
}

#[test]
fn abandoning_a_vm_or_unwinding_the_host_releases_suspended_native_stacks() {
    let module = Module::build(&[]);
    let registry = module.registry();
    let source = module.directory.join("abandon.php");
    let marker = module.directory.join("php-cleanup-must-not-run");
    std::fs::write(&source, format!(r#"<?php
        class HasDestructor {{ function __destruct() {{ file_put_contents({marker:?},'destructor'); }} }}
        $counter=new NativeDemo\Counter; $object=new HasDestructor;
        NativeDemo\keep(function()use($counter,$object){{ try {{ Fiber::suspend(); }} finally {{ file_put_contents({marker:?},'finally'); }} }});
        $fiber=new Fiber(fn()=>NativeDemo\fire()); $fiber->start();
    "#,marker=marker.to_str().unwrap())).unwrap();
    for panic in [false, true] {
        let _request = RequestGuard::begin();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut vm = Box::new(Vm::with_extensions("cli", registry.clone()).unwrap());
            vm.capture_output();
            assert_eq!(vm.run_main_in_request(source.to_str().unwrap()), 0);
            if panic {
                panic!("host failure after suspension");
            }
            drop(vm);
        }));
        assert_eq!(result.is_err(), panic);
        assert!(!marker.exists(), "abandonment executed PHP cleanup");
        let events = module.events();
        assert_eq!(
            events.matches("request free\n").count(),
            if panic { 2 } else { 1 },
            "{events}"
        );
        assert_eq!(
            events.matches("resource free\n").count(),
            if panic { 2 } else { 1 },
            "{events}"
        );
    }
    drop(registry);
    assert_eq!(module.events().matches("process free\n").count(), 1);
}

#[test]
fn c_declared_subclasses_inherit_allocation_and_override_cloning() {
    let module = Module::build(&[]);
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", module.registry()).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        $counter=new NativeDemo\Derived(3); $copy=clone $counter;
        echo $copy->increment(), ':', $counter->increment();
    "#
        ),
        "7:4"
    );
}

#[test]
fn c_output_uses_php_handlers_and_factory_allocation_bypasses_user_construction() {
    let module = Module::build(&[]);
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", module.registry()).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        ob_start(fn($bytes)=>strtoupper($bytes),1); NativeDemo\write("a\0b"); ob_end_flush(); echo ':';
        $counter=NativeDemo\factory(10); echo $counter->increment(), ':';
        try { new NativeDemo\FactoryCounter; } catch(Error $error) { echo 'factory:'; }
        echo NativeDemo\argc(), ':', NativeDemo\argc(4), ':', implode(':',NativeDemo\scalars());
    "#
        ),
        "A\0B:11:factory:0:1:1:3.5:"
    );
}

#[test]
fn c_modules_share_persistent_data_across_concurrent_workers() {
    let module = Module::build(&[]);
    let registry = module.registry();
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let registry = registry.clone();
            std::thread::spawn(move || {
                let _request = RequestGuard::begin();
                let mut vm = Box::new(Vm::with_extensions("cli", registry).unwrap());
                run(&mut vm, "echo NativeDemo\\next(), ':', NativeDemo\\next();")
            })
        })
        .collect();
    for worker in workers {
        assert_eq!(worker.join().unwrap(), "1:2");
    }
    let _request = RequestGuard::begin();
    let mut vm = Box::new(Vm::with_extensions("cli", registry).unwrap());
    assert_eq!(
        run(
            &mut vm,
            "echo NativeDemo\\total(), ':', NativeDemo\\next();"
        ),
        "8:1"
    );
}

#[test]
fn c_ini_handlers_distinguish_unset_defaults_from_empty_strings() {
    let module = Module::build(&[]);
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", module.registry()).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        echo NativeDemo\nullable(), ':', (int)((new ReflectionExtension('native_demo'))->getIniEntries()['native_demo.nullable'] === null), ':';
        ini_set('native_demo.nullable',''); echo NativeDemo\nullable(), ':';
        ini_restore('native_demo.nullable'); echo NativeDemo\nullable();
    "#
        ),
        "1:1:2:1"
    );
}

#[test]
fn failure_cleanup_preserves_reference_finally_rules_for_suspended_callbacks() {
    for (failure, finally_runs) in [
        ("undefined_native_test_function();", true),
        ("trigger_error('stop', E_USER_ERROR);", false),
    ] {
        let module = Module::build(&[]);
        let registry = module.registry();
        let marker = module.directory.join("failure-finally-marker");
        let source = format!(
            r#"
            $counter=new NativeDemo\Counter;
            NativeDemo\keep(function()use($counter){{try{{Fiber::suspend();}}finally{{file_put_contents({marker:?},'finally');}}}});
            $fiber=new Fiber(fn()=>NativeDemo\fire());$fiber->start();
            {failure}
        "#,
            marker = marker.to_str().unwrap()
        );
        {
            let _request = RequestGuard::begin();
            let mut vm = Box::new(Vm::with_extensions("cli", registry.clone()).unwrap());
            vm.capture_output();
            Vm::capture_stderr();
            assert_eq!(vm.run_direct(&source), 255);
            let _ = Vm::take_stderr();
            drop(vm);
            assert_eq!(marker.exists(), finally_runs, "{failure}");
            assert_eq!(module.events().matches("resource free\n").count(), 1);
            assert_eq!(module.events().matches("request free\n").count(), 1);
        }
        drop(registry);
        assert_eq!(module.events().matches("process free\n").count(), 1);
    }
}

#[test]
fn c_trait_methods_keep_native_bindings_through_nested_trait_aliases() {
    let module = Module::build(&[]);
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", module.registry()).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        trait Outer { use NativeDemo\Adjust { step as alias; } }
        class Consumer { use Outer { alias as renamed; } }
        $consumer=new Consumer; $value='4'; echo $consumer->renamed($value), ':', $value, ':', $consumer->alias($value), ':';
        $method=new ReflectionMethod(Consumer::class,'renamed');
        echo $method->getExtensionName(), ':', $method->getDeclaringClass()->getName();
    "#
        ),
        "5:5:6:native_demo:Consumer"
    );
}
