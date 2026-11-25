use php_engine::args::Arguments as CallArgs;
use php_engine::extension::{
    Dependency, DependencyKind, ExtensionDefinition, ExtensionRegistry, FunctionDefinition,
    ProcessContext, ProcessData, ProcessState, ProcessStateError, RegistryError,
};
use php_engine::zval::Zval;
use php_engine::{RequestGuard, Vm};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

struct Cache {
    requests: AtomicUsize,
    scratch: Mutex<Vec<u8>>,
}
fn initialize(context: &ProcessContext<'_>) -> Result<ProcessData, String> {
    assert_eq!(context.module().name, "cache");
    assert!(context.state::<Cache>(b"cache").unwrap().is_none());
    Ok(ProcessData::new(|| Cache {
        requests: AtomicUsize::new(0),
        scratch: Mutex::new(Vec::new()),
    }))
}
fn next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let state = vm
        .extension_registry()
        .process_state::<Cache>(b"CACHE")
        .unwrap()
        .unwrap();
    Zval::Long(state.with(|cache| cache.requests.fetch_add(1, Ordering::SeqCst)) as i64)
}
static FUNCTIONS: &[FunctionDefinition] = &[FunctionDefinition {
    name: "cache_next",
    declaration: "function cache_next(): int {}",
    handler: next,
}];
fn make_registry() -> Arc<ExtensionRegistry> {
    let mut definitions = ExtensionRegistry::select_builtins(&["standard"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(
        ExtensionDefinition::new("cache")
            .with_process_init(initialize)
            .with_functions(FUNCTIONS),
    );
    Arc::new(ExtensionRegistry::new(definitions).unwrap())
}
#[test]
fn persistent_state_survives_requests_and_is_shared_by_workers() {
    let registry = make_registry();
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let registry = registry.clone();
            std::thread::spawn(move || {
                let mut result = Vec::new();
                for _ in 0..2 {
                    let _request = RequestGuard::begin();
                    let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
                    vm.capture_output();
                    assert_eq!(vm.run_direct("echo cache_next();"), 0);
                    result.push(
                        String::from_utf8(vm.take_output())
                            .unwrap()
                            .parse::<usize>()
                            .unwrap(),
                    );
                }
                result
            })
        })
        .collect();
    let mut values: Vec<_> = workers
        .into_iter()
        .flat_map(|worker| worker.join().unwrap())
        .collect();
    values.sort();
    assert_eq!(values, (0..8).collect::<Vec<_>>());
    assert_eq!(
        registry
            .process_state::<Cache>(b"cache")
            .unwrap()
            .unwrap()
            .with(|cache| cache.requests.load(Ordering::SeqCst)),
        8
    );
    assert_eq!(
        make_registry()
            .process_state::<Cache>(b"cache")
            .unwrap()
            .unwrap()
            .with(|cache| cache.requests.load(Ordering::SeqCst)),
        0
    );
}

static EVENTS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
struct Resource(&'static str);
impl Drop for Resource {
    fn drop(&mut self) {
        EVENTS.lock().unwrap().push(self.0);
    }
}
fn base(_: &ProcessContext<'_>) -> Result<ProcessData, String> {
    EVENTS.lock().unwrap().push("base init");
    Ok(ProcessData::new(|| Resource("base drop")))
}
fn dependent(context: &ProcessContext<'_>) -> Result<ProcessData, String> {
    context
        .state::<Resource>(b"base")
        .unwrap()
        .unwrap()
        .with(|resource| assert_eq!(resource.0, "base drop"));
    EVENTS.lock().unwrap().push("dependent init");
    Ok(ProcessData::new(|| Resource("dependent drop")))
}
fn fail(_: &ProcessContext<'_>) -> Result<ProcessData, String> {
    EVENTS.lock().unwrap().push("failed init");
    Err("native initialization failed".into())
}
static DEPENDENCIES: &[Dependency] = &[Dependency {
    name: "base",
    kind: DependencyKind::Required,
}];
#[test]
fn dependency_order_failure_cleanup_and_escaped_ownership_are_explicit() {
    let definitions = [
        ExtensionDefinition::new("dependent")
            .with_dependencies(DEPENDENCIES)
            .with_process_init(dependent),
        ExtensionDefinition::new("base").with_process_init(base),
    ];
    EVENTS.lock().unwrap().clear();
    let mut failed = definitions.to_vec();
    failed.push(ExtensionDefinition::new("failed").with_process_init(fail));
    assert!(matches!(
        ExtensionRegistry::new(failed),
        Err(RegistryError::ProcessInitialization {
            module: "failed",
            ..
        })
    ));
    assert_eq!(
        *EVENTS.lock().unwrap(),
        [
            "base init",
            "dependent init",
            "failed init",
            "dependent drop",
            "base drop"
        ]
    );
    EVENTS.lock().unwrap().clear();
    let registry = ExtensionRegistry::new(definitions).unwrap();
    let escaped = registry
        .process_state::<Resource>(b"base")
        .unwrap()
        .unwrap();
    drop(registry);
    assert_eq!(
        *EVENTS.lock().unwrap(),
        ["base init", "dependent init", "dependent drop"]
    );
    escaped.with(|resource| assert_eq!(resource.0, "base drop"));
    drop(escaped);
    assert_eq!(
        *EVENTS.lock().unwrap(),
        ["base init", "dependent init", "dependent drop", "base drop"]
    );
}
#[test]
fn persistent_state_checks_module_and_type_identity() {
    let registry = make_registry();
    assert!(matches!(
        registry.process_state::<usize>(b"cache"),
        Err(ProcessStateError::TypeMismatch)
    ));
    assert!(matches!(
        registry.process_state::<Cache>(b"missing"),
        Err(ProcessStateError::UnknownModule(_))
    ));
    assert!(registry.process_state::<Cache>(b"Core").unwrap().is_none());
}
#[test]
fn persistent_native_allocations_do_not_charge_a_request_heap() {
    let registry = make_registry();
    let state: ProcessState<Cache> = registry.process_state(b"cache").unwrap().unwrap();
    let worker = std::thread::spawn(move || {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry).unwrap();
        vm.capture_output();
        assert_eq!(vm.run_direct("echo memory_get_usage();"), 0);
        let before = php_engine::mem::usage_now();
        state.with(|cache| cache.scratch.lock().unwrap().resize(4 * 1024 * 1024, 7));
        assert_eq!(php_engine::mem::usage_now(), before);
        state
    });
    let state = worker.join().unwrap();
    // Allocation and final native destruction occur on different threads.
    state.with(|cache| assert_eq!(cache.scratch.lock().unwrap().len(), 4 * 1024 * 1024));
    drop(state);
}
