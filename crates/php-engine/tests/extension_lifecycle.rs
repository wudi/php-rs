use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use php_engine::extension::{
    Dependency, DependencyKind, ExtensionDefinition, ExtensionRegistry, RequestStartError,
    RequestState,
};
use php_engine::zval::{ZStr, Zval};
use php_engine::{RequestGuard, Vm};

type Log = RefCell<Vec<&'static str>>;
fn record(vm: &mut Vm, marker: &'static str) {
    let state = vm.extension_state(b"log").unwrap();
    let log = state.data::<Log>().unwrap().unwrap();
    log.borrow_mut().push(marker);
}
fn start_a(vm: &mut Vm) {
    record(vm, "A");
    let registry = vm.extension_registry().clone();
    assert_eq!(
        registry.request_start(vm),
        Err(RequestStartError::InProgress)
    );
}
fn start_b(vm: &mut Vm) -> Result<(), String> {
    record(vm, "B");
    vm.ini
        .insert(ZStr::from("output_handler"), ZStr::from("should_not_start"));
    vm.extension_state(b"module-b")
        .unwrap()
        .retain(Zval::from("partial startup root"))
        .unwrap();
    Err("test initialization failed".into())
}
fn throw_b(vm: &mut Vm) -> Result<(), String> {
    record(vm, "B");
    vm.throw_error("Error", "original startup exception");
    Ok(())
}
fn start_c(vm: &mut Vm) {
    record(vm, "C");
}
fn stop_a(vm: &mut Vm) {
    record(vm, "a");
}
fn stop_b(vm: &mut Vm) {
    record(vm, "b");
    vm.shutdown(); // global shutdown is guarded before any extension callback
}
fn stop_c(vm: &mut Vm) {
    record(vm, "c");
}
fn post_a(vm: &mut Vm) {
    record(vm, "1");
}
fn post_b(vm: &mut Vm) {
    record(vm, "2");
}
fn post_c(vm: &mut Vm) {
    record(vm, "3");
}

fn registry(start: fn(&mut Vm) -> Result<(), String>) -> Arc<ExtensionRegistry> {
    let mut definitions = ExtensionRegistry::select_builtins(&["standard"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.extend([
        ExtensionDefinition::new("log"),
        ExtensionDefinition::new("module-a")
            .with_request_hooks(Some(start_a), Some(stop_a))
            .with_post_shutdown(post_a),
        ExtensionDefinition::new("module-b")
            .with_dependencies(&[Dependency {
                name: "module-a",
                kind: DependencyKind::Required,
            }])
            .with_request_hooks(None, Some(stop_b))
            .with_post_shutdown(post_b)
            .with_fallible_request_start(start),
        ExtensionDefinition::new("module-c")
            .with_dependencies(&[Dependency {
                name: "module-b",
                kind: DependencyKind::Required,
            }])
            .with_request_hooks(Some(start_c), Some(stop_c))
            .with_post_shutdown(post_c),
    ]);
    Arc::new(ExtensionRegistry::new(definitions).unwrap())
}

struct PartialState {
    state: Weak<RequestState>,
    closed: Rc<Cell<bool>>,
}
impl Drop for PartialState {
    fn drop(&mut self) {
        assert!(self.state.upgrade().unwrap().is_closed());
        self.closed.set(true);
    }
}

#[test]
fn failed_startup_cleans_attempted_modules_and_roots_once_without_running_script() {
    for _ in 0..3 {
        let _request = RequestGuard::begin();
        let registry = registry(start_b);
        let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
        vm.capture_output();
        let log = vm
            .extension_state(b"log")
            .unwrap()
            .initialize(Log::default())
            .unwrap();
        let state = vm.extension_state(b"module-b").unwrap();
        let closed = Rc::new(Cell::new(false));
        state
            .initialize(PartialState {
                state: Rc::downgrade(&state),
                closed: closed.clone(),
            })
            .unwrap();
        assert_eq!(
            vm.run_direct(
                r#"
            function should_not_start($buffer, $phase) { echo 'HANDLER'; return $buffer; }
            echo 'SCRIPT';
        "#
            ),
            255
        );
        vm.shutdown();
        assert!(matches!(
            registry.request_start(&mut vm),
            Err(RequestStartError::Module {
                module: "module-b",
                ..
            })
        ));
        assert_eq!(&*log.borrow(), &["A", "B", "b", "a", "2", "1"]);
        assert!(state.is_closed());
        assert!(closed.get());
        let output = String::from_utf8(vm.take_output()).unwrap();
        assert!(
            output.contains("Unable to start extension module-b: test initialization failed"),
            "{output}"
        );
        assert!(
            !output.contains("SCRIPT") && !output.contains("HANDLER"),
            "{output}"
        );
    }
}

#[test]
fn startup_preserves_the_original_php_exception() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry(throw_b)).unwrap();
    vm.capture_output();
    let log = vm
        .extension_state(b"log")
        .unwrap()
        .initialize(Log::default())
        .unwrap();
    assert_eq!(vm.run_direct("echo 'SCRIPT';"), 255);
    let output = String::from_utf8(vm.take_output()).unwrap();
    assert!(output.contains("original startup exception"), "{output}");
    assert!(
        !output.contains("request startup interrupted") && !output.contains("SCRIPT"),
        "{output}"
    );
    assert_eq!(&*log.borrow(), &["A", "B", "b", "a", "2", "1"]);
}

#[test]
fn never_started_custom_modules_receive_no_shutdown_hooks() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry(start_b)).unwrap();
    vm.capture_output();
    let state = vm.extension_state(b"log").unwrap();
    let log = state.initialize(Log::default()).unwrap();
    vm.shutdown();
    vm.shutdown();
    assert!(log.borrow().is_empty());
    assert!(state.is_closed());
}

#[test]
fn discarding_a_vm_after_an_extension_panic_closes_native_state_without_php_cleanup() {
    fn panic_b(vm: &mut Vm) -> Result<(), String> {
        record(vm, "B");
        panic!("simulate extension panic");
    }
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry(panic_b)).unwrap();
    vm.capture_output();
    let log = vm
        .extension_state(b"log")
        .unwrap()
        .initialize(Log::default())
        .unwrap();
    let state = vm.extension_state(b"module-b").unwrap();
    let closed = Rc::new(Cell::new(false));
    state
        .initialize(PartialState {
            state: Rc::downgrade(&state),
            closed: closed.clone(),
        })
        .unwrap();
    let root = state.retain(Zval::from("root before panic")).unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let mut vm = vm;
        vm.run_direct("echo 'SCRIPT';");
    }));
    assert!(result.is_err());
    assert_eq!(&*log.borrow(), &["A", "B"]);
    assert!(closed.get());
    assert!(matches!(
        state.get(root),
        Err(php_engine::extension::StateError::Closed)
    ));
}

#[test]
fn startup_failure_precedes_compilation_failure() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry(start_b)).unwrap();
    vm.capture_output();
    let log = vm
        .extension_state(b"log")
        .unwrap()
        .initialize(Log::default())
        .unwrap();
    assert_eq!(vm.run_direct("function ("), 255);
    let output = String::from_utf8(vm.take_output()).unwrap();
    assert!(output.contains("test initialization failed"), "{output}");
    assert!(!output.contains("Parse error:"), "{output}");
    assert_eq!(&*log.borrow(), &["A", "B", "b", "a", "2", "1"]);
}

fn successful_registry(start: fn(&mut Vm)) -> Arc<ExtensionRegistry> {
    let mut definitions = ExtensionRegistry::select_builtins(&["standard"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(
        ExtensionDefinition::new("log")
            .with_request_hooks(Some(start), Some(stop_a))
            .with_post_shutdown(post_a),
    );
    Arc::new(ExtensionRegistry::new(definitions).unwrap())
}

#[test]
fn lint_and_parse_errors_start_and_close_the_request_once() {
    fn start(vm: &mut Vm) {
        record(vm, "A");
    }
    for lint in [false, true] {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", successful_registry(start)).unwrap();
        vm.capture_output();
        let log = vm
            .extension_state(b"log")
            .unwrap()
            .initialize(Log::default())
            .unwrap();
        if lint {
            assert_eq!(vm.lint_source(b"<?php echo 'NEVER';", b"lint.php"), 0);
            assert_eq!(vm.lint_source(b"<?php function (", b"lint.php"), 255);
            vm.shutdown();
        } else {
            assert_eq!(vm.run_direct("function ("), 255);
        }
        vm.shutdown();
        assert_eq!(&*log.borrow(), &["A", "a", "1"]);
        let output = String::from_utf8(vm.take_output()).unwrap();
        assert!(output.contains("Parse error:"), "{output}");
        assert!(!output.contains("NEVER"), "{output}");
    }
}

#[test]
fn startup_allocations_remain_charged_after_compilation() {
    fn start(vm: &mut Vm) {
        let bytes = php_engine::byte_buffer::ByteBuffer::repeat(b"x", 1_000_000);
        vm.extension_state(b"log")
            .unwrap()
            // Charge through the owned ByteBuffer path so the retention is
            // visible without the test-only allocator hook.
            .retain(Zval::Str(ZStr::from_buffer(bytes)))
            .unwrap();
    }
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", successful_registry(start)).unwrap();
    vm.capture_output();
    vm.extension_state(b"log")
        .unwrap()
        .initialize(Log::default())
        .unwrap();
    assert_eq!(
        vm.run_direct("echo memory_get_usage() > 900000 ? 'charged' : 'missing';"),
        0
    );
    assert_eq!(vm.take_output(), b"charged");
}
