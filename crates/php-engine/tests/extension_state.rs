use php_engine::args::Arguments as CallArgs;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use php_engine::extension::{
    ExtensionDefinition, ExtensionRegistry, FunctionTable, RequestState, RetainedValue, StateError,
};
use php_engine::object::{NativeData, NativeDestructor, ZObj};
use php_engine::zval::Zval;
use php_engine::{RequestGuard, Vm};

fn registry() -> Arc<ExtensionRegistry> {
    let mut definitions = ExtensionRegistry::select_builtins(&["standard"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(ExtensionDefinition::new("state-demo").with_tables(FUNCTIONS));
    definitions.push(ExtensionDefinition::new("other"));
    Arc::new(ExtensionRegistry::new(definitions).unwrap())
}

#[derive(Default)]
struct CallbackData {
    callback: Cell<Option<RetainedValue>>,
    finalized: Option<Rc<Cell<usize>>>,
}
impl Drop for CallbackData {
    fn drop(&mut self) {
        if let Some(finalized) = &self.finalized {
            finalized.set(finalized.get() + 1);
        }
    }
}

fn retain_callback(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let state = vm.extension_state(b"state-demo").unwrap();
    let data = state.data::<CallbackData>().unwrap().unwrap();
    if let Some(previous) = data.callback.take() {
        state.release(previous).unwrap();
    }
    data.callback
        .set(Some(state.retain(args.at(0).to_value()).unwrap()));
    Zval::Null
}

fn release_callback(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let state = vm.extension_state(b"state-demo").unwrap();
    let data = state.data::<CallbackData>().unwrap().unwrap();
    if let Some(handle) = data.callback.take() {
        state.release(handle).unwrap();
    }
    Zval::Null
}

fn invoke_callback(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let state = vm.extension_state(b"state-demo").unwrap();
    let data = state.data::<CallbackData>().unwrap().unwrap();
    let callback = state.get(data.callback.get().unwrap()).unwrap();
    vm.call_value(&callback, Vec::new()).unwrap_or(Zval::Null)
}

struct CallbackPayload {
    callback: Zval,
}
impl NativeData for CallbackPayload {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        visit(&self.callback);
    }
    fn destructor(&self) -> Option<NativeDestructor> {
        Some(destroy_payload)
    }
}
fn destroy_payload(vm: &mut Vm, object: &ZObj) {
    // The payload borrow ends before PHP is called.
    let callback = object
        .native::<CallbackPayload, _>(|data| std::mem::replace(&mut data.callback, Zval::Null))
        .unwrap();
    let _ = vm.call_value(&callback, Vec::new());
}
fn attach_callback(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(object) = args.at(0).deref() else {
        return Zval::Null;
    };
    object
        .attach_native(CallbackPayload {
            callback: args.at(1).to_value(),
        })
        .unwrap();
    Zval::Null
}

struct FinalizedData {
    state: Weak<RequestState>,
    finalized: Rc<Cell<usize>>,
}
impl Drop for FinalizedData {
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade() {
            assert!(state.is_closed());
        }
        self.finalized.set(self.finalized.get() + 1);
    }
}
struct CyclePayload {
    object: Zval,
    data: Rc<FinalizedData>,
}
impl NativeData for CyclePayload {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        let _ = &self.data; // native data contains no PHP references
        visit(&self.object);
    }
}
fn attach_cycle(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let value = args.at(0).deref();
    let Zval::Obj(object) = &value else {
        return Zval::Null;
    };
    let state = vm.extension_state(b"state-demo").unwrap();
    let data = state.data::<FinalizedData>().unwrap().unwrap();
    object
        .attach_native(CyclePayload {
            object: value.clone(),
            data,
        })
        .unwrap();
    state.retain(value).unwrap();
    Zval::Null
}
static FUNCTIONS: &[FunctionTable] = &[&[
    ("host_retain", retain_callback),
    ("host_release", release_callback),
    ("host_invoke", invoke_callback),
    ("host_attach", attach_callback),
    ("host_attach_cycle", attach_cycle),
]];

#[test]
fn retained_handles_are_binary_safe_and_scoped_to_one_module_and_request() {
    let registry = registry();
    let mut old = None;
    for request in 0..2 {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
        vm.capture_output();
        let state = vm.extension_state(b"STATE-DEMO").unwrap();
        assert!(Rc::ptr_eq(
            &state,
            &vm.extension_state(b"state-demo").unwrap()
        ));
        let handle = state.retain(Zval::from("a\0b")).unwrap();
        assert!(matches!(state.get(handle).unwrap(), Zval::Str(s) if s.as_bytes() == b"a\0b"));
        state.replace(handle, Zval::Long(42)).unwrap();
        assert!(matches!(state.get(handle).unwrap(), Zval::Long(42)));
        let other = vm.extension_state(b"other").unwrap();
        assert!(matches!(other.get(handle), Err(StateError::InvalidHandle)));
        assert!(matches!(
            vm.extension_state(b"absent"),
            Err(StateError::UnknownModule(_))
        ));
        state.release(handle).unwrap();
        assert!(matches!(
            state.release(handle),
            Err(StateError::InvalidHandle)
        ));
        let next = state.retain(Zval::Long(request)).unwrap();
        assert_ne!(handle, next);
        if request == 0 {
            old = Some(next);
        } else {
            assert!(matches!(
                state.get(old.unwrap()),
                Err(StateError::InvalidHandle)
            ));
        }
        let data = state.initialize(Cell::new(1u32)).unwrap();
        assert!(Rc::ptr_eq(
            &data,
            &state.data::<Cell<u32>>().unwrap().unwrap()
        ));
        assert!(matches!(
            state.initialize(()),
            Err(StateError::AlreadyInitialized)
        ));
        assert!(matches!(
            state.data::<String>(),
            Err(StateError::TypeMismatch)
        ));
        vm.shutdown();
        vm.shutdown();
        assert!(state.is_closed());
        assert!(matches!(state.get(next), Err(StateError::Closed)));
        assert!(matches!(state.retain(Zval::Null), Err(StateError::Closed)));
        assert!(matches!(state.data::<Cell<u32>>(), Err(StateError::Closed)));
        assert!(matches!(
            vm.extension_state(b"state-demo"),
            Err(StateError::Closed)
        ));
        assert_eq!(data.get(), 1); // independent native handles can outlive close
    }
}

#[test]
fn retained_callback_is_a_gc_root_and_can_release_itself_during_reentry() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry()).unwrap();
    vm.capture_output();
    vm.extension_state(b"state-demo")
        .unwrap()
        .initialize(CallbackData::default())
        .unwrap();
    assert_eq!(
        vm.run_direct(
            r#"
        $object = new stdClass; $object->self = $object;
        $weak = WeakReference::create($object);
        host_retain(function () use ($object) {
            host_release(); gc_collect_cycles();
            return $object === $object->self ? 'callback' : 'lost';
        });
        unset($object);
        echo gc_collect_cycles(), ':', (int) ($weak->get() !== null), ':';
        echo host_invoke(), ':', gc_collect_cycles(), ':', (int) ($weak->get() === null);
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"0:1:callback:1:1");
}

#[test]
fn native_destructor_runs_after_php_destructor_and_allows_callback_reentry() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry()).unwrap();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
        class Victim { function __destruct() { echo 'php:'; } }
        $object = new Victim;
        host_attach($object, function () { echo 'native'; });
        unset($object);
        echo ':done';
        register_shutdown_function(function () { echo ':shutdown'; });
    "#
        ),
        0
    );
    vm.shutdown();
    assert_eq!(vm.take_output(), b"php:native:done:shutdown");
}

#[test]
fn object_payload_keeps_native_data_alive_until_request_cycle_cleanup() {
    let finalized = Rc::new(Cell::new(0));
    let state;
    {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry()).unwrap();
        vm.capture_output();
        state = vm.extension_state(b"state-demo").unwrap();
        state
            .initialize(FinalizedData {
                state: Rc::downgrade(&state),
                finalized: finalized.clone(),
            })
            .unwrap();
        assert_eq!(
            vm.run_direct("gc_disable(); host_attach_cycle(new stdClass);"),
            0
        );
        assert!(state.is_closed());
        assert_eq!(finalized.get(), 0); // the cyclic payload still owns native data
    }
    assert_eq!(finalized.get(), 1);
    assert!(state.is_closed());
}

#[test]
fn unrun_and_unwinding_vms_close_state_even_when_state_handles_escape() {
    for panic in [false, true] {
        let finalized = Rc::new(Cell::new(0));
        let state;
        {
            let _request = RequestGuard::begin();
            let mut vm = Vm::with_extensions("cli", registry()).unwrap();
            state = vm.extension_state(b"state-demo").unwrap();
            state
                .initialize(FinalizedData {
                    state: Rc::downgrade(&state),
                    finalized: finalized.clone(),
                })
                .unwrap();
            state.retain(Zval::from("retained")).unwrap();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _vm = vm;
                assert!(!panic, "simulate an aborted host request");
            }));
            assert_eq!(result.is_err(), panic);
        }
        assert_eq!(finalized.get(), 1);
        assert!(state.is_closed());
    }
}

#[test]
fn shared_registry_creates_independent_state_on_reused_worker_threads() {
    let registry = registry();
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let registry = registry.clone();
            std::thread::spawn(move || {
                let mut previous = None;
                for _ in 0..8 {
                    let _request = RequestGuard::begin();
                    let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
                    vm.capture_output();
                    let state = vm.extension_state(b"state-demo").unwrap();
                    assert!(state.data::<CallbackData>().unwrap().is_none());
                    if let Some(previous) = previous {
                        assert!(matches!(
                            state.get(previous),
                            Err(StateError::InvalidHandle)
                        ));
                    }
                    let data = state.initialize(CallbackData::default()).unwrap();
                    assert_eq!(
                        vm.run_direct("host_retain(fn() => 42); echo host_invoke();"),
                        0
                    );
                    assert_eq!(vm.take_output(), b"42");
                    assert!(state.is_closed());
                    previous = data.callback.get();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}

#[test]
fn failed_initialization_and_payload_attachment_release_borrows_before_native_drop() {
    use php_engine::object::NativeAttachError;
    struct Rejected {
        state: Rc<RequestState>,
        dropped: Rc<Cell<bool>>,
    }
    impl Drop for Rejected {
        fn drop(&mut self) {
            assert!(self.state.data::<u32>().unwrap().is_some());
            self.dropped.set(true);
        }
    }
    struct Leaf(u32);
    impl NativeData for Leaf {
        fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
    }
    let object;
    {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry()).unwrap();
        let state = vm.extension_state(b"state-demo").unwrap();
        state.initialize(1u32).unwrap();
        let dropped = Rc::new(Cell::new(false));
        assert!(matches!(
            state.initialize(Rejected {
                state: state.clone(),
                dropped: dropped.clone()
            }),
            Err(StateError::AlreadyInitialized)
        ));
        assert!(dropped.get());
        let class = vm.find_class(b"stdClass").unwrap();
        object = vm.instantiate(&class).unwrap();
        object.attach_native(Leaf(1)).unwrap();
        assert_eq!(
            object.attach_native(Leaf(2)),
            Err(NativeAttachError::Occupied)
        );
        assert_eq!(
            object
                .native::<Leaf, _>(|leaf| {
                    assert_eq!(leaf.0, 1);
                    object.attach_native(Leaf(3))
                })
                .unwrap(),
            Err(NativeAttachError::Borrowed)
        );
    }
    assert_eq!(
        object.attach_native(Leaf(4)),
        Err(NativeAttachError::Finalized)
    );
}

#[test]
fn objects_kept_only_by_request_roots_receive_shutdown_destructors_once() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry()).unwrap();
    vm.capture_output();
    let state = vm.extension_state(b"state-demo").unwrap();
    state.initialize(CallbackData::default()).unwrap();
    assert_eq!(
        vm.run_direct(
            r#"
        class RootedVictim { function __destruct() { echo 'php:'; } }
        $object = new RootedVictim;
        host_attach($object, function () { echo 'native'; });
        host_retain($object);
        unset($object);
        echo 'body:';
    "#
        ),
        0
    );
    vm.shutdown();
    assert_eq!(vm.take_output(), b"body:php:native");
    assert!(state.is_closed());
    assert!(!php_engine::object::dtors_pending());
}

#[test]
fn native_state_cleanup_reverses_dependencies_even_when_created_out_of_order() {
    struct OrderedData {
        label: &'static str,
        log: Rc<RefCell<Vec<&'static str>>>,
        dependency: Option<Weak<RequestState>>,
    }
    impl Drop for OrderedData {
        fn drop(&mut self) {
            if let Some(dependency) = self.dependency.as_ref().and_then(Weak::upgrade) {
                assert!(!dependency.is_closed());
            }
            self.log.borrow_mut().push(self.label);
        }
    }
    let _request = RequestGuard::begin();
    let mut definitions = ExtensionRegistry::select_builtins(&[])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.extend([
        ExtensionDefinition::new("dependent").with_dependencies(&[
            php_engine::extension::Dependency {
                name: "dependency",
                kind: php_engine::extension::DependencyKind::Required,
            },
        ]),
        ExtensionDefinition::new("dependency"),
    ]);
    let mut vm = Vm::with_extensions(
        "cli",
        Arc::new(ExtensionRegistry::new(definitions).unwrap()),
    )
    .unwrap();
    let dependent = vm.extension_state(b"dependent").unwrap();
    let dependency = vm.extension_state(b"dependency").unwrap();
    let log = Rc::new(RefCell::new(Vec::new()));
    dependent
        .initialize(OrderedData {
            label: "dependent",
            log: log.clone(),
            dependency: Some(Rc::downgrade(&dependency)),
        })
        .unwrap();
    dependency
        .initialize(OrderedData {
            label: "dependency",
            log: log.clone(),
            dependency: None,
        })
        .unwrap();
    vm.shutdown();
    assert_eq!(&*log.borrow(), &["dependent", "dependency"]);
}

#[test]
fn retained_callback_can_suspend_then_resume_after_its_root_is_released() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry()).unwrap();
    vm.capture_output();
    vm.extension_state(b"state-demo")
        .unwrap()
        .initialize(CallbackData::default())
        .unwrap();
    assert_eq!(
        vm.run_direct(
            r#"
        host_retain(function () { Fiber::suspend('paused'); return 'done'; });
        $fiber = new Fiber(fn() => host_invoke());
        echo $fiber->start(), ':';
        host_release(); gc_collect_cycles();
        $fiber->resume(); echo $fiber->getReturn();
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"paused:done");
}

#[test]
fn shutdown_unwinds_a_suspended_native_callback_before_releasing_request_data() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry()).unwrap();
    vm.capture_output();
    let finalized = Rc::new(Cell::new(0));
    vm.extension_state(b"state-demo")
        .unwrap()
        .initialize(CallbackData {
            callback: Cell::new(None),
            finalized: Some(finalized.clone()),
        })
        .unwrap();
    assert_eq!(
        vm.run_direct(
            r#"
        host_retain(function () {
            try { Fiber::suspend('paused'); } finally { echo 'finally'; }
        });
        $fiber = new Fiber(fn() => host_invoke());
        echo $fiber->start(), ':';
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"paused:finally");
    assert_eq!(finalized.get(), 1);
}

#[test]
fn collecting_a_native_callback_cycle_runs_both_destructors_once() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry()).unwrap();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
        class CyclicVictim { function __destruct() { echo 'php:'; } }
        $object = new CyclicVictim;
        host_attach($object, function () use ($object) { echo 'native:'; gc_collect_cycles(); });
        $weak = WeakReference::create($object);
        unset($object);
        echo (int) ($weak->get() !== null), ':';
        gc_collect_cycles(); gc_collect_cycles();
        echo (int) ($weak->get() === null);
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"1:php:native:1");
}
