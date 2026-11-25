//! A statically linked Rust extension shared by two isolated embedded requests.
use php_engine::args::Arguments as CallArgs;
use std::cell::Cell;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use php_engine::extension::{
    ClassDefinition, ConstantDefinition, ConstantValue, ExtensionDefinition, ExtensionRegistry,
    FunctionDefinition, IniAccess, IniDefinition, NativeClassHandlers, ProcessContext, ProcessData,
};
use php_engine::zval::Zval;
use php_engine::{RequestGuard, Vm};

#[derive(Default)]
struct GreetingState {
    calls: Cell<usize>,
}

struct HostStats {
    calls: AtomicUsize,
}
fn initialize(_context: &ProcessContext<'_>) -> Result<ProcessData, String> {
    Ok(ProcessData::new(|| HostStats {
        calls: AtomicUsize::new(0),
    }))
}

fn start(vm: &mut Vm) -> Result<(), String> {
    vm.extension_state(b"greeting")
        .map_err(|e| e.to_string())?
        .initialize(GreetingState::default())
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn greeting(vm: &mut Vm, _arguments: &mut CallArgs) -> Zval {
    vm.extension_registry()
        .process_state::<HostStats>(b"greeting")
        .unwrap()
        .unwrap()
        .with(|stats| {
            stats.calls.fetch_add(1, Ordering::Relaxed);
        });
    let state = vm.extension_state(b"greeting").unwrap();
    let data = state.data::<GreetingState>().unwrap().unwrap();
    let calls = data.calls.get() + 1;
    data.calls.set(calls);
    let prefix = vm
        .ini
        .get(b"greeting.prefix".as_slice())
        .unwrap()
        .to_string_lossy();
    Zval::from(format!("{prefix} from a Rust extension (call {calls})"))
}

fn version() -> &'static str {
    "0.1.0"
}
static FUNCTIONS: &[FunctionDefinition] = &[FunctionDefinition {
    name: "greeting",
    declaration: "function greeting(): string {}",
    handler: greeting,
}];
static GREETER: NativeClassHandlers =
    NativeClassHandlers::new("example\\greeter", &[("greet", greeting)]);
static CLASSES: &[ClassDefinition] = &[ClassDefinition {
    name: "Example\\Greeter",
    declaration: "namespace Example; final class Greeter { public function greet(): string {} }",
    handlers: &GREETER,
    clone: None,
}];
static CONSTANTS: &[ConstantDefinition] = &[ConstantDefinition {
    name: "GREETING_VERSION",
    value: ConstantValue::Bytes(b"0.1.0"),
}];
static INI: &[IniDefinition] = &[IniDefinition {
    name: "greeting.prefix",
    default: Some(b"Hello"),
    access: IniAccess::ALL,
    on_modify: None,
}];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut definitions = ExtensionRegistry::select_builtins(&["standard", "Reflection"])?
        .definitions()
        .to_vec();
    definitions.push(
        ExtensionDefinition::new("greeting")
            .with_version(version)
            .with_process_init(initialize)
            .with_functions(FUNCTIONS)
            .with_constants(CONSTANTS)
            .with_classes(CLASSES)
            .with_ini(INI)
            .with_fallible_request_start(start),
    );
    let registry = Arc::new(ExtensionRegistry::new(definitions)?);
    for _ in 0..2 {
        // The guard outlives the VM, including its native object cycles.
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry.clone())?;
        let status = vm.run_direct(
            r#"
            echo greeting(), "\n";
            ini_set('greeting.prefix', 'Hi'); echo greeting(), "\n";
            echo (new Example\Greeter)->greet(), "\n";
            $extension = (new ReflectionFunction('greeting'))->getExtension();
            echo $extension->getName(), ' ', $extension->getVersion(), "\n";
        "#,
        );
        println!(
            "persistent calls: {}",
            registry
                .process_state::<HostStats>(b"greeting")?
                .unwrap()
                .with(|stats| stats.calls.load(Ordering::Relaxed))
        );
        if status != 0 {
            return Err(format!("PHP exited with status {status}").into());
        }
    }
    Ok(())
}
