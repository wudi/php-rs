//! Versioned native module ABI. Libraries are resident for the host lifetime.

// The dispatcher shares types with the native loader. WASI compiles the
// dispatcher for the common engine API but cannot load a native library.
#![cfg_attr(target_os = "wasi", allow(dead_code))]

mod abi;
mod context;
mod runtime;
use super::{
    ClassDefinition, ConstantArrayItem, ConstantDefinition, ConstantKey, ConstantValue, Dependency,
    DependencyKind, ExtensionDefinition, FunctionDefinition, IniAccess, IniDefinition,
    NativeClassHandlers,
};
use abi::{Callback, Finalize, Initialize};
/// Opaque host-side binding; no part of its Rust layout crosses the C ABI.
pub struct NativeBinding {
    pub(crate) module: &'static str,
    pub(crate) callback: Callback,
}
use std::collections::HashMap;
#[cfg(unix)]
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Debug)]
pub struct LoadError(pub String);
impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for LoadError {}
#[derive(Clone, Copy)]
pub(super) struct ClassHooks {
    pub allocate: Option<abi::Allocate>,
    pub finalize: Option<Finalize>,
    pub clone: Option<abi::CloneResource>,
}
pub(crate) struct NativeModule {
    pub name: &'static str,
    pub version: &'static str,
    functions: HashMap<String, NativeBinding>,
    classes: HashMap<String, ClassHooks>,
    ini: HashMap<&'static str, abi::IniModify>,
    process_initialize: Option<Initialize>,
    process_finalize: Option<Finalize>,
    request_initialize: Option<Initialize>,
    request_finalize: Option<Finalize>,
    request_shutdown: Option<Callback>,
    post_shutdown: Option<Callback>,
    definition: ExtensionDefinition,
}
impl NativeModule {
    pub(crate) fn binding(
        &'static self,
        class: Option<&str>,
        name: &str,
    ) -> Option<&'static NativeBinding> {
        let name = match class {
            Some(class) => format!("{class}::{name}"),
            None => name.to_string(),
        };
        self.functions.get(&name.to_ascii_lowercase())
    }
}

#[derive(Default)]
struct Libraries {
    handles: Vec<usize>,
    modules: HashMap<PathBuf, Result<&'static NativeModule, LoadError>>,
}
static LIBRARIES: LazyLock<Mutex<Libraries>> = LazyLock::new(|| Mutex::new(Libraries::default()));

/// Load a php-rs ABI module and prepare its immutable registration definition.
/// Libraries (including rejected libraries whose entry point was executed) stay
/// resident. Registry construction performs dependency/collision validation.
///
/// # Safety
/// The library must obey extension.h, including pointer validity, immutable
/// descriptors, thread safety and no unwinding. Native code is not sandboxed.
/// Keep each VM at a stable address while a native callback is suspended (e.g.
/// construct it in a Box before running PHP); native-stack fibres borrow it.
pub unsafe fn load(path: impl AsRef<Path>) -> Result<ExtensionDefinition, LoadError> {
    let _persistent = crate::mem::pause();
    let path = path
        .as_ref()
        .canonicalize()
        .map_err(|e| LoadError(e.to_string()))?;
    let mut libraries = LIBRARIES
        .lock()
        .map_err(|_| LoadError("native loader is poisoned".into()))?;
    if !libraries.modules.contains_key(&path) {
        let result = unsafe { load_library(&path, &mut libraries.handles) };
        libraries.modules.insert(path.clone(), result);
    }
    let module = libraries.modules[&path].clone()?;
    let mut definition = module.definition;
    definition.native = Some(module);
    Ok(definition)
}

unsafe fn load_library(
    path: &Path,
    handles: &mut Vec<usize>,
) -> Result<&'static NativeModule, LoadError> {
    #[cfg(unix)]
    {
        use crate::platform::OsStrExt;
        let name = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| LoadError("NUL in library path".into()))?;
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            return Err(LoadError(unsafe { dl_error() }));
        }
        handles.push(handle as usize);
        unsafe {
            libc::dlerror();
        }
        let symbol = unsafe { libc::dlsym(handle, c"phprs_module_v1".as_ptr()) };
        if symbol.is_null() {
            return Err(LoadError(
                "missing phprs_module_v1 entry point (Zend extension binaries use a different ABI)"
                    .into(),
            ));
        }
        let entry: unsafe extern "C" fn(*const abi::Api) -> *const abi::Module =
            unsafe { std::mem::transmute(symbol) };
        let pointer = context::without_api(|| unsafe { entry(&context::API) });
        if pointer.is_null()
            || !(pointer as usize).is_multiple_of(std::mem::align_of::<abi::Module>())
        {
            return Err(LoadError("invalid native module descriptor".into()));
        }
        let version = unsafe { std::ptr::read_unaligned(pointer.cast::<u32>()) };
        let size = unsafe { std::ptr::read_unaligned(pointer.cast::<u32>().add(1)) };
        if version != 1 {
            return Err(LoadError(format!(
                "unsupported php-rs module ABI {version}; expected 1"
            )));
        }
        if (size as usize) < std::mem::size_of::<abi::Module>() {
            return Err(LoadError("native module descriptor is truncated".into()));
        }
        let descriptor = unsafe { pointer.read() };
        unsafe { prepare(descriptor) }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, handles);
        Err(LoadError(
            "native loading is supported on Unix hosts".into(),
        ))
    }
}
#[cfg(unix)]
unsafe fn dl_error() -> String {
    let error = unsafe { libc::dlerror() };
    if error.is_null() {
        "unable to open native library".into()
    } else {
        unsafe { CStr::from_ptr(error) }
            .to_string_lossy()
            .into_owned()
    }
}
unsafe fn slice<'a, T>(pointer: *const T, count: usize) -> Result<&'a [T], LoadError> {
    if count > 65536
        || (count != 0
            && (pointer.is_null() || !(pointer as usize).is_multiple_of(std::mem::align_of::<T>())))
    {
        return Err(LoadError("invalid native descriptor table".into()));
    }
    if count == 0 {
        Ok(&[])
    } else {
        Ok(unsafe { std::slice::from_raw_parts(pointer, count) })
    }
}
unsafe fn bytes(value: abi::Bytes) -> Result<&'static [u8], LoadError> {
    if value.len > 16 * 1024 * 1024 || (value.len != 0 && value.data.is_null()) {
        return Err(LoadError("invalid native byte span".into()));
    }
    let bytes = if value.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(value.data, value.len) }
    };
    Ok(Box::leak(bytes.to_vec().into_boxed_slice()))
}
unsafe fn text(value: abi::Bytes) -> Result<&'static str, LoadError> {
    let bytes = unsafe { bytes(value)? };
    let name = std::str::from_utf8(bytes)
        .map_err(|_| LoadError("native declaration text is not UTF-8".into()))?;
    if name.contains('\0') {
        return Err(LoadError("NUL in native declaration text".into()));
    }
    Ok(name)
}
fn invalid(message: &str) -> LoadError {
    LoadError(message.into())
}
unsafe fn constant(
    value: abi::ConstantValue,
    path: &mut Vec<usize>,
) -> Result<ConstantValue, LoadError> {
    Ok(match value.kind {
        0 => ConstantValue::Null,
        1 => ConstantValue::Bool(unsafe { value.payload.integer } != 0),
        2 => ConstantValue::Integer(unsafe { value.payload.integer }),
        3 => ConstantValue::Float(unsafe { value.payload.floating }),
        4 => ConstantValue::Bytes(unsafe { bytes(value.payload.bytes)? }),
        5 => {
            let array = unsafe { value.payload.array };
            let key = array.items as usize;
            if path.len() >= 256 || (array.count != 0 && path.contains(&key)) {
                return Err(invalid("cyclic or deeply nested native constant"));
            }
            path.push(key);
            let mut items = Vec::new();
            for item in unsafe { slice(array.items, array.count)? } {
                let key = match item.key_kind {
                    0 => None,
                    1 => Some(ConstantKey::Integer(item.index)),
                    2 => Some(ConstantKey::Bytes(unsafe { bytes(item.key)? })),
                    _ => return Err(invalid("invalid native constant key")),
                };
                items.push(ConstantArrayItem {
                    key,
                    value: unsafe { constant(item.value, path)? },
                });
            }
            path.pop();
            ConstantValue::Array(Box::leak(items.into_boxed_slice()))
        }
        _ => return Err(invalid("invalid native constant kind")),
    })
}
unsafe fn prepare(d: abi::Module) -> Result<&'static NativeModule, LoadError> {
    if d.flags != 1 {
        return Err(invalid(
            "module must declare PHPRS_THREAD_SAFE and no unknown required flags",
        ));
    }
    let name = unsafe { text(d.name)? };
    let version = unsafe { text(d.version)? };
    if name.is_empty() {
        return Err(invalid("empty native module name"));
    }
    let mut dependencies = Vec::new();
    for dependency in unsafe { slice(d.dependencies, d.dependency_count)? } {
        dependencies.push(Dependency {
            name: unsafe { text(dependency.name)? },
            kind: match dependency.kind {
                0 => DependencyKind::Required,
                1 => DependencyKind::Optional,
                2 => DependencyKind::Conflict,
                _ => return Err(invalid("invalid native dependency kind")),
            },
        });
    }
    let module_name = name;
    let mut functions = HashMap::new();
    let mut definitions = Vec::new();
    for function in unsafe { slice(d.functions, d.function_count)? } {
        let name = unsafe { text(function.name)? };
        let definition = FunctionDefinition {
            name,
            declaration: unsafe { text(function.declaration)? },
            handler: runtime::dispatch,
        };
        super::declarations::compile_function(definition).map_err(LoadError)?;
        let callback = function
            .invoke
            .ok_or_else(|| invalid("null native function callback"))?;
        if functions
            .insert(
                name.to_ascii_lowercase(),
                NativeBinding {
                    module: module_name,
                    callback,
                },
            )
            .is_some()
        {
            return Err(invalid("duplicate native function"));
        }
        definitions.push(definition);
    }
    let mut classes = HashMap::new();
    let mut class_definitions = Vec::new();
    for class in unsafe { slice(d.classes, d.class_count)? } {
        let name = unsafe { text(class.name)? };
        let lowercase: &'static str = Box::leak(name.to_ascii_lowercase().into_boxed_str());
        if class.flags & !3 != 0 {
            return Err(invalid("unknown native class flags"));
        }
        let mut methods = Vec::new();
        for method in unsafe { slice(class.methods, class.method_count)? } {
            let method_name: &'static str = Box::leak(
                unsafe { text(method.name)? }
                    .to_ascii_lowercase()
                    .into_boxed_str(),
            );
            let callback = method
                .invoke
                .ok_or_else(|| invalid("null native method callback"))?;
            if functions
                .insert(
                    format!("{lowercase}::{method_name}"),
                    NativeBinding {
                        module: module_name,
                        callback,
                    },
                )
                .is_some()
            {
                return Err(invalid("duplicate native method"));
            }
            methods.push((method_name, runtime::dispatch as crate::func::BuiltinFn));
        }
        let handlers = Box::leak(Box::new(NativeClassHandlers {
            create: class.allocate.map(|_| runtime::allocate as _),
            no_new: class.flags & 1 != 0,
            no_clone: class.flags & 2 != 0,
            ..NativeClassHandlers::new(lowercase, Box::leak(methods.into_boxed_slice()))
        }));
        let definition = ClassDefinition {
            name,
            declaration: unsafe { text(class.declaration)? },
            handlers,
            clone: class.clone.map(|_| runtime::clone_resource as _),
        };
        super::declarations::compile_class(definition).map_err(LoadError)?;
        if classes
            .insert(
                lowercase.into(),
                ClassHooks {
                    allocate: class.allocate,
                    finalize: class.finalize,
                    clone: class.clone,
                },
            )
            .is_some()
        {
            return Err(invalid("duplicate native class"));
        }
        class_definitions.push(definition);
    }
    let mut constants = Vec::new();
    for item in unsafe { slice(d.constants, d.constant_count)? } {
        constants.push(ConstantDefinition {
            name: unsafe { text(item.name)? },
            value: unsafe { constant(item.value, &mut Vec::new())? },
        });
    }
    let mut ini_definitions = Vec::new();
    let mut ini = HashMap::new();
    for item in unsafe { slice(d.ini, d.ini_count)? } {
        let name = unsafe { text(item.name)? };
        if !(1..=7).contains(&item.access) || item.has_default > 1 {
            return Err(invalid("invalid native INI permissions/default"));
        }
        let mut access = IniAccess::USER;
        // Construct access using public combinations only.
        if item.access & 1 == 0 {
            access = if item.access & 2 != 0 {
                IniAccess::PER_DIRECTORY
            } else {
                IniAccess::SYSTEM
            };
        }
        if item.access & 2 != 0 {
            access = access.union(IniAccess::PER_DIRECTORY);
        }
        if item.access & 4 != 0 {
            access = access.union(IniAccess::SYSTEM);
        }
        if let Some(modify) = item.modify
            && ini.insert(name, modify).is_some()
        {
            return Err(invalid("duplicate native INI callback"));
        }
        ini_definitions.push(IniDefinition {
            name,
            default: if item.has_default == 1 {
                Some(unsafe { bytes(item.default_value)? })
            } else {
                None
            },
            access,
            on_modify: item.modify.map(|_| runtime::modify_ini as _),
        });
    }
    let definition = ExtensionDefinition::new(name)
        .with_dependencies(Box::leak(dependencies.into_boxed_slice()))
        .with_functions(Box::leak(definitions.into_boxed_slice()))
        .with_classes(Box::leak(class_definitions.into_boxed_slice()))
        .with_constants(Box::leak(constants.into_boxed_slice()))
        .with_ini(Box::leak(ini_definitions.into_boxed_slice()));
    Ok(Box::leak(Box::new(NativeModule {
        name,
        version,
        functions,
        classes,
        ini,
        definition,
        process_initialize: d.process_initialize,
        process_finalize: d.process_finalize,
        request_initialize: d.request_initialize,
        request_finalize: d.request_finalize,
        request_shutdown: d.request_shutdown,
        post_shutdown: d.post_shutdown,
    })))
}
pub(crate) use context::invalidate_request;
pub(crate) use runtime::{dispatch, initialize_process, shutdown_request, start_request};
