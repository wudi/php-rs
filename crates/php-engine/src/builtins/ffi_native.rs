//! libffi bridge for declared scalar and pointer functions.
use super::{
    CData, data, declarations, error,
    memory::Address,
    object,
    types::{Kind, Scalar, Signature, Type},
};
use crate::{
    args::Arguments,
    vm::Vm,
    zval::{ZStr, Zval},
};
use std::{
    cell::Cell,
    collections::HashMap,
    ffi::{CStr, CString, c_int, c_uint, c_void},
    ptr::{self, NonNull},
    rc::Rc,
    sync::Once,
};

pub(super) fn default_abi() -> i64 {
    // SAFETY: the shim returns a compile-time libffi constant.
    i64::from(unsafe { php_rs_ffi_default_abi() })
}

pub(super) struct Library(NonNull<c_void>);

impl Library {
    fn containing(address: NonNull<c_void>) -> Option<Rc<Self>> {
        let mut info = std::mem::MaybeUninit::<libc::Dl_info>::uninit();
        // SAFETY: address came from dlsym. On success dladdr initializes info
        // and owns the filename for as long as the image remains loaded.
        unsafe {
            if libc::dladdr(address.as_ptr(), info.as_mut_ptr()) == 0 {
                return None;
            }
            let filename = info.assume_init().dli_fname;
            if filename.is_null() {
                return None;
            }
            let handle = libc::dlopen(filename, libc::RTLD_LAZY | libc::RTLD_NOLOAD);
            NonNull::new(handle).map(|handle| Rc::new(Self(handle)))
        }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: each owned handle is obtained from dlopen and shared by Rc.
        unsafe {
            libc::dlclose(self.0.as_ptr());
        }
    }
}

pub(super) enum BindError {
    Library { filename: String, detail: String },
    Function(String),
    Variable(String),
}

impl std::fmt::Display for BindError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Library { filename, detail } => {
                write!(out, "Failed loading '{filename}' ({detail})")
            }
            Self::Function(name) => write!(out, "Failed resolving C function '{name}'"),
            Self::Variable(name) => write!(out, "Failed resolving C variable '{name}'"),
        }
    }
}

#[derive(Clone)]
pub(super) struct Scope {
    pub declarations: declarations::Scope,
    symbols: HashMap<String, Symbol>,
    libraries: Vec<Rc<Library>>,
}

#[derive(Clone)]
struct Symbol {
    address: NonNull<c_void>,
    variable: Option<CData>,
    function: Option<(Type, Address)>,
}

crate::native_leaf!(
    Scope,
    Scope {
        declarations: _,
        symbols: _,
        libraries: _,
    }
);

impl Scope {
    pub(super) fn bind(
        declarations: declarations::Scope,
        filename: Option<&[u8]>,
    ) -> Result<Self, BindError> {
        ensure_process_abi();
        let library = filename
            .map(|filename| {
                let error = |detail| BindError::Library {
                    filename: String::from_utf8_lossy(filename).into_owned(),
                    detail,
                };
                let path = CString::new(filename).map_err(|_| error("Unknown reason".into()))?;
                // SAFETY: path is NUL-terminated and its backing string lives through dlopen.
                let handle =
                    unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_GLOBAL) };
                if let Some(handle) = NonNull::new(handle) {
                    return Ok(Rc::new(Library(handle)));
                }
                // SAFETY: dlerror owns this string through the next loader call.
                let detail = unsafe {
                    let detail = libc::dlerror();
                    if detail.is_null() {
                        "Unknown reason".into()
                    } else {
                        CStr::from_ptr(detail).to_string_lossy().into_owned()
                    }
                };
                Err(error(detail))
            })
            .transpose()?;
        let handle = library
            .as_ref()
            .map_or(libc::RTLD_DEFAULT, |library| library.0.as_ptr());
        let mut symbols = HashMap::new();
        for (name, ty) in &declarations.symbols {
            let is_function = matches!(&*ty.0, Kind::Function(_));
            let symbol = CString::new(name.as_bytes()).expect("C identifiers contain no NUL");
            // SAFETY: the loaded scope holds the library open; RTLD_DEFAULT is a valid special handle.
            let address = unsafe { libc::dlsym(handle, symbol.as_ptr()) };
            let Some(address) = NonNull::new(address) else {
                return Err(if is_function {
                    BindError::Function(name.clone())
                } else {
                    BindError::Variable(name.clone())
                });
            };
            let variable = (!is_function).then(|| {
                let ty = declarations.resolve(ty.clone());
                let owner = library.clone().or_else(|| Library::containing(address));
                // SAFETY: dlsym resolved the declared variable in a loaded image.
                // As with function signatures, the caller supplies its C layout.
                let storage = unsafe { Address::global(address.cast(), ty.size(), !ty.1, owner) };
                CData::view(storage, ty)
            });
            let function = is_function.then(|| {
                let owner = library.clone().or_else(|| Library::containing(address));
                (
                    declarations.resolve(ty.clone()).pointer(),
                    Address::function(address, owner),
                )
            });
            symbols.insert(
                name.clone(),
                Symbol {
                    address,
                    variable,
                    function,
                },
            );
        }
        Ok(Self {
            declarations,
            symbols,
            libraries: library.into_iter().collect(),
        })
    }

    pub(super) fn merge(&mut self, mut other: Self) -> Result<(), String> {
        for (name, ty) in &other.declarations.symbols {
            if let Some((_, previous)) = self
                .declarations
                .symbols
                .iter()
                .find(|(symbol, _)| symbol == name)
            {
                let previous = self.declarations.resolve(previous.clone());
                let ty = other.declarations.resolve(ty.clone());
                if !previous.same_definition(&ty)
                    || self.symbols[name].address != other.symbols[name].address
                {
                    return Err(name.clone());
                }
            }
        }
        other
            .declarations
            .symbols
            .retain(|(name, _)| !self.symbols.contains_key(name));
        for (name, symbol) in other.symbols {
            self.symbols.entry(name).or_insert(symbol);
        }
        self.declarations.merge(other.declarations);
        self.libraries.extend(other.libraries);
        Ok(())
    }

    pub(super) fn has_function(&self, name: &str) -> bool {
        self.symbols
            .get(name)
            .is_some_and(|symbol| symbol.variable.is_none())
    }

    pub(super) fn function_value(&self, name: &str) -> Option<CData> {
        let (ty, address) = self.symbols.get(name)?.function.as_ref()?;
        Some(CData::pointer(ty.clone(), Some(address.clone())))
    }

    pub(super) fn variable(&self, name: &str) -> Option<CData> {
        let variable = self.symbols.get(name)?.variable.as_ref()?;
        if variable.pointer_type()
            && variable.address.pointer().is_none()
            && let Some(bits) = variable.address.pointer_bits()
            && bits != 0
        {
            // Recover provenance only for spans bound as data symbols here.
            let target = self
                .symbols
                .values()
                .find(|symbol| {
                    symbol.address.as_ptr() as usize == bits && symbol.variable.is_some()
                })
                .and_then(|symbol| symbol.variable.as_ref().map(|data| data.address.clone()))
                .or_else(|| {
                    self.symbols
                        .values()
                        .filter_map(|symbol| symbol.variable.as_ref())
                        .find_map(|data| data.address.locate(bits as *mut c_void))
                });
            if let Some(target) = target {
                variable.address.remember_pointer(&target);
            }
        }
        Some(variable.clone())
    }
}

pub(super) fn function_target(slot: &Address) -> Option<Address> {
    if let Some(target) = slot.pointer()
        && target.function_pointer().is_some()
    {
        return Some(target);
    }
    // Remembered provenance covers closures, which dladdr cannot name.
    // A copied function pointer (clone) still has the raw code bits.
    let address = NonNull::new(slot.pointer_bits()? as *mut c_void)?;
    let library = Library::containing(address)?;
    Some(Address::function(address, Some(library)))
}

#[repr(C)]
#[derive(Clone, Copy)]
union Value {
    opaque: u64,
    float: f32,
    double: f64,
    u8: u8,
    u16: u16,
    u32: u32,
    u64: u64,
    pointer: *mut c_void,
}

unsafe extern "C" {
    fn php_rs_ffi_default_abi() -> c_int;
    fn php_rs_ffi_call(
        function: *mut c_void,
        returns: u8,
        fixed: c_uint,
        count: c_uint,
        variadic: c_int,
        kinds: *const u8,
        arguments: *mut *mut c_void,
        result: *mut c_void,
    ) -> c_int;
}

fn scalar_value(vm: &mut Vm, scalar: Scalar, value: &Zval) -> Value {
    let integer = |vm: &mut Vm| vm.to_long_cast(value);
    match scalar {
        Scalar::Float => Value {
            float: vm.to_double_cast(value) as f32,
        },
        Scalar::Double => Value {
            double: vm.to_double_cast(value),
        },
        Scalar::U8 | Scalar::I8 => Value {
            u8: integer(vm) as u8,
        },
        Scalar::U16 | Scalar::I16 => Value {
            u16: integer(vm) as u16,
        },
        Scalar::U32 | Scalar::I32 => Value {
            u32: integer(vm) as u32,
        },
        Scalar::U64 | Scalar::I64 => Value {
            u64: integer(vm) as u64,
        },
        Scalar::Bool => Value {
            u8: u8::from(vm.is_true(value)),
        },
        Scalar::Char => Value {
            u8: vm.zval_to_bytes_silent(value).first().copied().unwrap_or(0),
        },
        Scalar::Void | Scalar::LongDouble => unreachable!("ABI checked before conversion"),
    }
}

#[derive(Default)]
struct ArgumentsBuffer {
    addresses: Vec<Address>,
    strings: Vec<Vec<u8>>,
}

impl ArgumentsBuffer {
    fn pointer(&mut self, value: &Zval, target: Option<&Type>) -> Result<Value, &'static str> {
        let address = match value {
            Zval::Null => ptr::null_mut(),
            Zval::Str(text)
                if target
                    .is_none_or(|ty| matches!(ty.scalar(), Some(Scalar::Char | Scalar::Void))) =>
            {
                let mut bytes = text.as_bytes().to_vec();
                bytes.push(0);
                let address = bytes.as_mut_ptr().cast();
                self.strings.push(bytes);
                address
            }
            _ => {
                let data = data(value).ok_or("Incompatible pointer argument")?;
                if let Some(target) = target {
                    let element = match &*data.ty.0 {
                        Kind::Array(element, _) | Kind::Pointer(element) => element,
                        _ => return Err("Incompatible pointer argument"),
                    };
                    if target.0 != element.0
                        && target.scalar() != Some(Scalar::Void)
                        && element.scalar() != Some(Scalar::Void)
                    {
                        return Err("Incompatible pointer argument");
                    }
                }
                if data.pointer_type() && data.pointer_target().is_none() {
                    return Ok(Value {
                        pointer: ptr::null_mut(),
                    });
                }
                let address = data.memory()?;
                let pointer = address.native_pointer().ok_or("C pointer out of bounds")?;
                self.addresses.push(address);
                pointer
            }
        };
        Ok(Value { pointer: address })
    }
}

fn kind(ty: &Type) -> Option<u8> {
    if matches!(&*ty.0, Kind::Pointer(_)) {
        Some(15)
    } else {
        ty.scalar()
            .filter(|scalar| *scalar != Scalar::LongDouble)
            .map(|scalar| scalar as u8)
    }
}

fn pass(
    vm: &mut Vm,
    value: &Zval,
    ty: Option<&Type>,
    buffers: &mut ArgumentsBuffer,
) -> Result<(u8, Value), &'static str> {
    let data = data(value);
    let scalar_input = data.as_ref().and_then(CData::scalar);
    let input = scalar_input.as_ref().unwrap_or(value);
    if let Some(ty) = ty {
        if let Kind::Pointer(target) = &*ty.0 {
            if matches!(&*target.0, Kind::Function(_)) && data.is_none() && !value.is_null() {
                let Some(code) = create_callback(vm, &ty.child(target), value) else {
                    return Err("");
                };
                let Some(pointer) = code.function_pointer() else {
                    return Err("");
                };
                return Ok((
                    15,
                    Value {
                        pointer: pointer.as_ptr(),
                    },
                ));
            }
            return Ok((15, buffers.pointer(value, Some(target))?));
        }
        let scalar = ty
            .scalar()
            .filter(|scalar| !matches!(scalar, Scalar::Void | Scalar::LongDouble))
            .ok_or("Unsupported argument type")?;
        return Ok((scalar as u8, scalar_value(vm, scalar, input)));
    }
    let scalar = match (input, data.as_ref().and_then(|data| data.ty.scalar())) {
        (Zval::Null | Zval::Str(_), None) => return Ok((15, buffers.pointer(value, None)?)),
        (Zval::Obj(_), None) if data.is_some() => return Ok((15, buffers.pointer(value, None)?)),
        (_, Some(Scalar::Float | Scalar::Double)) | (Zval::Double(_), _) => Scalar::Double,
        (_, Some(Scalar::U32)) => Scalar::U32,
        (
            _,
            Some(Scalar::I32 | Scalar::I8 | Scalar::U8 | Scalar::I16 | Scalar::U16 | Scalar::Bool),
        )
        | (Zval::Bool(_), _) => Scalar::I32,
        (Zval::Long(_), _) => Scalar::I64,
        _ => return Err("Unsupported argument type"),
    };
    Ok((scalar as u8, scalar_value(vm, scalar, input)))
}

fn invoke(
    vm: &mut Vm,
    name: &str,
    signature: &Signature,
    function: NonNull<c_void>,
    args: &Arguments,
) -> Zval {
    if signature.result.record().is_some()
        || signature
            .parameters
            .iter()
            .any(|parameter| parameter.record().is_some())
    {
        return invoke_aggregate(vm, name, signature, function, args);
    }
    let fixed = signature.parameters.len();
    let actual = args.len();
    if actual < fixed || (!signature.variadic && fixed != actual) {
        let extent = if signature.variadic {
            "at least"
        } else {
            "exactly"
        };
        let plural = if fixed == 1 { "" } else { "s" };
        return error(
            vm,
            format!(
                "Incorrect number of arguments for C function '{name}', expecting {extent} {fixed} parameter{plural}"
            ),
        );
    }
    let Some(return_kind) = kind(&signature.result) else {
        return error(vm, "Unsupported return type");
    };
    let mut buffers = ArgumentsBuffer::default();
    let mut values = Vec::with_capacity(actual);
    let mut kinds = Vec::with_capacity(actual);
    for index in 0..actual {
        match pass(
            vm,
            &super::arg(args, index),
            signature.parameters.get(index),
            &mut buffers,
        ) {
            Ok((kind, value)) => {
                kinds.push(kind);
                values.push(value);
            }
            Err(message) => {
                if vm.exception.is_some() {
                    return Zval::Null;
                }
                if message == "Incompatible pointer argument"
                    && let Some(param_ty) = signature.parameters.get(index)
                {
                    let arg_val = super::arg(args, index);
                    let found = if let Some(d) = data(&arg_val) {
                        format!("'{}'", d.ty.name())
                    } else {
                        format!("PHP '{}'", arg_val.deref().type_name())
                    };
                    return error(
                        vm,
                        format!(
                            "Passing incompatible argument {} of C function '{name}', expecting '{}', found {found}",
                            index + 1,
                            param_ty.name()
                        ),
                    );
                }
                return error(vm, message);
            }
        }
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    let mut locations: Vec<_> = values
        .iter_mut()
        .map(|value| ptr::from_mut(value).cast())
        .collect();
    let mut result = Value { opaque: 0 };
    // SAFETY: backing arguments remain live and aligned. libffi implements the
    // ABI described by the caller's C declaration. The guard lets a callee
    // reenter for zend_write or a PHP closure.
    let status = {
        let _guard = FfiGuard::enter(vm);
        unsafe {
            php_rs_ffi_call(
                function.as_ptr(),
                return_kind,
                fixed as c_uint,
                actual as c_uint,
                c_int::from(signature.variadic),
                kinds.as_ptr(),
                locations.as_mut_ptr(),
                ptr::from_mut(&mut result).cast(),
            )
        }
    };
    if status != 0 {
        return error(vm, "Cannot prepare callback CIF");
    }
    for address in &buffers.addresses {
        address.invalidate_changed_pointers();
    }
    // SAFETY: libffi initialized the return storage according to return_kind.
    // Integral results smaller than ffi_arg are extended by libffi.
    unsafe {
        match return_kind {
            0 => Zval::Null,
            1 => Zval::Double(result.float as f64),
            2 => Zval::Double(result.double),
            4 => Zval::Long(result.u64 as u8 as i64),
            5 => Zval::Long(result.u64 as i8 as i64),
            6 => Zval::Long(result.u64 as u16 as i64),
            7 => Zval::Long(result.u64 as i16 as i64),
            8 => Zval::Long(result.u64 as u32 as i64),
            9 => Zval::Long(result.u64 as i32 as i64),
            10 | 11 => Zval::Long(result.u64 as i64),
            13 => Zval::Bool(result.u64 as u8 != 0),
            14 => Zval::Str(ZStr::from_slice(&[result.u64 as u8])),
            15 if result.pointer.is_null() => Zval::Null,
            15 => {
                let Kind::Pointer(target) = &*signature.result.0 else {
                    unreachable!()
                };
                if matches!(&*target.0, Kind::Function(_)) {
                    let address = NonNull::new(result.pointer).expect("non-null result arm");
                    let Some(library) = Library::containing(address) else {
                        return error(vm, "Unsupported external C function pointer result");
                    };
                    let target = Address::function(address, Some(library));
                    object(vm, CData::pointer(signature.result.clone(), Some(target)))
                } else if target.1 && target.scalar() == Some(Scalar::Char) {
                    // The signature promises a NUL-terminated C string.
                    Zval::Str(ZStr::from_slice(
                        CStr::from_ptr(result.pointer.cast()).to_bytes(),
                    ))
                } else if let Some(address) = buffers
                    .addresses
                    .iter()
                    .find_map(|address| address.locate(result.pointer))
                {
                    object(vm, CData::pointer(signature.result.clone(), Some(address)))
                } else {
                    let Some(address) = NonNull::new(result.pointer.cast::<u8>()) else {
                        return Zval::Null;
                    };
                    object(
                        vm,
                        CData::pointer(signature.result.clone(), Some(Address::external(address))),
                    )
                }
            }
            _ => unreachable!(),
        }
    }
}

pub(super) fn call_pointer(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(data) = vm
        .this()
        .and_then(|this| this.native(|data: &mut CData| data.clone()))
    else {
        return Zval::Null;
    };
    let Some(ty) = data.function_type() else {
        return error(vm, "Attempt to call non C function pointer");
    };
    let Kind::Function(signature) = &*ty.0 else {
        unreachable!("function_type requires a function");
    };
    let Some(target) = function_target(&data.address) else {
        return error(vm, "NULL or unbound C function pointer");
    };
    let signature = Signature {
        result: ty.child(&signature.result),
        parameters: signature
            .parameters
            .iter()
            .map(|parameter| ty.child(parameter))
            .collect(),
        variadic: signature.variadic,
    };
    let address = target
        .function_pointer()
        .expect("function target holds code");
    invoke(vm, "__invoke", &signature, address, args)
}

pub(super) fn call(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let function = vm.current_function_name();
    let name = function.rsplit("::").next().unwrap_or_default();
    let resolved = this
        .native(|scope: &mut Scope| {
            let (_, ty) = scope
                .declarations
                .symbols
                .iter()
                .find(|(symbol, _)| symbol == name)?;
            let Kind::Function(signature) = &*ty.0 else {
                return None;
            };
            Some((
                scope.declarations.resolve_signature(signature),
                scope.symbols.get(name)?.address,
                scope.libraries.clone(),
            ))
        })
        .flatten();
    match resolved {
        Some((signature, address, _libraries)) => invoke(vm, name, &signature, address, args),
        None => error(vm, format!("Attempt to call undefined C function '{name}'")),
    }
}

include!("ffi_abi.rs");
