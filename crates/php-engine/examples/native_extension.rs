//! Embedded-host counterpart of examples/native/greeting.c.
use php_engine::extension::{ExtensionRegistry, native};
use php_engine::{RequestGuard, Vm};
use std::sync::Arc;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let library = std::env::args_os()
        .nth(1)
        .ok_or("usage: native_extension /path/to/greeting.so")?;
    let mut definitions = php_engine::builtins::extensions::DEFINITIONS.to_vec();
    // The host selects this trusted library and keeps callback VMs in a Box.
    definitions.push(unsafe { native::load(library) }?);
    let registry = Arc::new(ExtensionRegistry::new(definitions)?);
    for _ in 0..2 {
        let _request = RequestGuard::begin();
        let mut vm = Box::new(Vm::with_extensions("cli", registry.clone())?);
        let status = vm.run_direct(r#"echo NativeGreeting\greet('PHP'), "\n";"#);
        if status != 0 {
            return Err(format!("PHP exited with status {status}").into());
        }
    }
    Ok(())
}
