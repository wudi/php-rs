//! Process startup module loading, shared by CLI and reusable worker SAPIs.
use php_engine::builtins::{errfuncs, extensions, ini};
use php_engine::extension::ExtensionRegistry;
use php_engine::zval::Zval;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
static REGISTRY: Mutex<Option<Arc<ExtensionRegistry>>> = Mutex::new(None);

pub struct Configuration {
    active: bool,
}
impl Drop for Configuration {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let registry = REGISTRY.lock().unwrap().take();
        // Release persistent native data outside the configuration lock.
        drop(registry);
    }
}
pub fn registry() -> Arc<ExtensionRegistry> {
    REGISTRY
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(extensions::shared_registry)
}

/// Call before creating worker threads/VMs. Dropping this guard releases startup
/// ownership after the workers stop; native objects may extend data lifetime.
pub fn configure(values: &[(String, String)]) -> Result<Configuration, String> {
    let mut paths = Vec::new();
    let sources: Vec<_> = super::INI_FILES
        .get()
        .into_iter()
        .flat_map(|(loaded, scanned)| loaded.iter().chain(scanned))
        .filter_map(|path| std::fs::read(path).ok().map(|bytes| (path, bytes)))
        .collect();
    let needs_parser = values
        .iter()
        .any(|(key, _)| key.trim().eq_ignore_ascii_case("extension"))
        || sources.iter().any(|(_, bytes)| {
            bytes
                .windows(9)
                .any(|word| word.eq_ignore_ascii_case(b"extension"))
        });
    if !needs_parser {
        return Ok(Configuration { active: false });
    }
    // The normal configuration pass reports diagnostics. This bootstrap only
    // discovers libraries before native declaration/INI installation.
    let mut bootstrap = Box::new(php_engine::Vm::new());
    bootstrap.capture_output();
    php_engine::Vm::capture_stderr();
    for (path, bytes) in sources {
        if let Some((entries, extensions)) =
            ini::parse_startup(&mut bootstrap, &bytes, Some(&path.to_string_lossy()))
        {
            paths.extend(extensions);
            for (key, value) in entries.iter() {
                if let (php_engine::array::Key::Str(key), Zval::Str(value)) = (&*key, &*value) {
                    errfuncs::startup_ini_parsed(
                        &mut bootstrap,
                        &key.to_string_lossy(),
                        &value.to_string_lossy(),
                    );
                }
            }
        }
    }
    for (key, value) in values {
        errfuncs::startup_ini(&mut bootstrap, key, value);
        if key.trim().eq_ignore_ascii_case("extension") {
            paths.push(errfuncs::startup_value(&mut bootstrap, value).into_bytes());
        }
    }
    let directory = bootstrap
        .ini
        .get(b"extension_dir".as_slice())
        .map(|value| value.to_string_lossy())
        .unwrap_or_else(|| {
            errfuncs::ini_default(b"extension_dir")
                .unwrap_or("")
                .to_string()
        });
    drop(bootstrap);
    let _ = php_engine::Vm::take_stderr();
    let mut definitions = extensions::DEFINITIONS.to_vec();
    for path in paths {
        let path =
            String::from_utf8(path).map_err(|_| "native library path is not UTF-8".to_string())?;
        let requested = Path::new(&path);
        let bare = requested.components().count() == 1;
        let mut filename = if bare {
            PathBuf::from(&directory).join(requested)
        } else {
            requested.to_path_buf()
        };
        if !filename.exists() && filename.extension().is_none() {
            filename.set_extension("so");
        }
        // These are user-selected native libraries; the ABI requires trusted,
        // pointer-valid, thread-safe code. VMs are not moved during execution.
        match unsafe { php_engine::extension::native::load(&filename) } {
            Ok(module) => {
                if definitions
                    .iter()
                    .any(|loaded| loaded.name.eq_ignore_ascii_case(module.name))
                {
                    eprintln!(
                        "PHP Warning: Module '{}' is already loaded in Unknown on line 0",
                        module.name
                    );
                } else {
                    definitions.push(module);
                }
            }
            Err(error) => {
                // dl.c names every candidate (`tried: extension_dir/name`).
                // bug71273 matches that path, including a non-UTF-8 directory.
                let shown = filename.to_string_lossy();
                eprintln!(
                    "PHP Warning: PHP Startup: Unable to load dynamic library '{path}' (tried: {shown} ({error})) in Unknown on line 0"
                );
            }
        }
    }
    let registry =
        Arc::new(ExtensionRegistry::new(definitions).map_err(|error| error.to_string())?);
    let mut current = REGISTRY
        .lock()
        .map_err(|_| "native configuration is poisoned".to_string())?;
    if current.is_some() {
        return Err("native modules are already configured".into());
    }
    *current = Some(registry);
    Ok(Configuration { active: true })
}
