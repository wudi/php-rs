// Included by ffi_native.rs. Process ABI symbols, libffi closures, and
// struct-by-value calls.

pub(super) fn assign_callback(vm: &mut Vm, slot: &Address, function: &Type, value: &Zval) -> bool {
    let Some(code) = create_callback(vm, function, value) else {
        return false;
    };
    slot.set_pointer(Some(&code))
}

fn invoke_aggregate(
    vm: &mut Vm,
    name: &str,
    signature: &Signature,
    function: NonNull<c_void>,
    args: &Arguments,
) -> Zval {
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
    let mut arena = TypeArena::default();
    let Some(return_type) = arena.abi_type(&signature.result) else {
        return error(vm, "Unsupported return type");
    };
    let mut buffers = ArgumentsBuffer::default();
    let mut values = Vec::with_capacity(actual);
    let mut directs = Vec::with_capacity(actual);
    let mut types = Vec::with_capacity(actual);
    for index in 0..actual {
        let value = &super::arg(args, index);
        if let Some(parameter) = signature.parameters.get(index)
            && parameter.record().is_some()
        {
            let Some(data) = data(value) else {
                return error(vm, "Unsupported argument type");
            };
            if data.ty.size() != parameter.size() {
                return error(vm, "Unsupported argument type");
            }
            let Ok(memory) = data.memory() else {
                return error(vm, "NULL pointer dereference");
            };
            let Some(pointer) = memory.native_pointer() else {
                return error(vm, "C pointer out of bounds");
            };
            let Some(abi) = arena.abi_type(parameter) else {
                return error(vm, "Unsupported argument type");
            };
            buffers.addresses.push(memory);
            types.push(abi);
            directs.push(Some(pointer));
            values.push(Value { opaque: 0 });
            continue;
        }
        match pass(vm, value, signature.parameters.get(index), &mut buffers) {
            Ok((kind, passed)) => {
                let abi = unsafe { php_rs_ffi_scalar_type(kind) };
                if abi.is_null() {
                    return error(vm, "Unsupported argument type");
                }
                types.push(abi);
                directs.push(None);
                values.push(passed);
            }
            Err(message) => {
                if vm.exception.is_some() {
                    return Zval::Null;
                }
                return error(vm, message);
            }
        }
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    let mut locations: Vec<*mut c_void> = values
        .iter_mut()
        .enumerate()
        .map(|(index, value)| directs[index].unwrap_or_else(|| ptr::from_mut(value).cast()))
        .collect();
    let struct_return = signature.result.record().is_some();
    let mut scalar = Value { opaque: 0 };
    let return_size = signature.result.size().max(1);
    let return_align = signature.result.alignment().max(1);
    let layout = std::alloc::Layout::from_size_align(return_size, return_align)
        .unwrap_or(std::alloc::Layout::new::<u64>());
    let aggregate = if struct_return {
        unsafe { std::alloc::alloc_zeroed(layout) }
    } else {
        ptr::null_mut()
    };
    if struct_return && aggregate.is_null() {
        return error(vm, "Unable to allocate C data");
    }
    let result_ptr = if struct_return {
        aggregate.cast()
    } else {
        ptr::from_mut(&mut scalar).cast()
    };
    let status = {
        let _guard = FfiGuard::enter(vm);
        unsafe {
            php_rs_ffi_call_typed(
                function.as_ptr(),
                return_type,
                fixed as c_uint,
                actual as c_uint,
                c_int::from(signature.variadic),
                types.as_mut_ptr(),
                locations.as_mut_ptr(),
                result_ptr,
            )
        }
    };
    if status != 0 {
        if struct_return {
            unsafe { std::alloc::dealloc(aggregate, layout) };
        }
        return error(vm, "Cannot prepare callback CIF");
    }
    for address in &buffers.addresses {
        address.invalidate_changed_pointers();
    }
    if struct_return {
        let bytes =
            unsafe { std::slice::from_raw_parts(aggregate, signature.result.size()) }.to_vec();
        unsafe { std::alloc::dealloc(aggregate, layout) };
        return owned_bytes(vm, signature.result.clone(), &bytes);
    }
    let return_kind = kind(&signature.result).unwrap_or(0);
    decode_scalar(vm, signature, return_kind, scalar, &buffers)
}

fn decode_scalar(
    vm: &mut Vm,
    signature: &Signature,
    return_kind: u8,
    result: Value,
    buffers: &ArgumentsBuffer,
) -> Zval {
    match return_kind {
        0 => Zval::Null,
        1 => Zval::Double(unsafe { result.float } as f64),
        2 => Zval::Double(unsafe { result.double }),
        4 => Zval::Long(unsafe { result.u64 } as u8 as i64),
        5 => Zval::Long(unsafe { result.u64 } as i8 as i64),
        6 => Zval::Long(unsafe { result.u64 } as u16 as i64),
        7 => Zval::Long(unsafe { result.u64 } as i16 as i64),
        8 => Zval::Long(unsafe { result.u64 } as u32 as i64),
        9 => Zval::Long(unsafe { result.u64 } as i32 as i64),
        10 | 11 => Zval::Long(unsafe { result.u64 } as i64),
        13 => Zval::Bool(unsafe { result.u64 } as u8 != 0),
        14 => Zval::Str(ZStr::from_slice(&[unsafe { result.u64 } as u8])),
        15 => pointer_result(vm, signature, unsafe { result.pointer }, buffers),
        _ => Zval::Null,
    }
}

fn pointer_result(
    vm: &mut Vm,
    signature: &Signature,
    pointer: *mut c_void,
    buffers: &ArgumentsBuffer,
) -> Zval {
    let Kind::Pointer(target) = &*signature.result.0 else {
        return Zval::Null;
    };
    if pointer.is_null() {
        return Zval::Null;
    }
    if matches!(&*target.0, Kind::Function(_)) {
        let Some(address) = NonNull::new(pointer) else {
            return Zval::Null;
        };
        let Some(library) = Library::containing(address) else {
            return error(vm, "Unsupported external C function pointer result");
        };
        let target = Address::function(address, Some(library));
        return object(vm, CData::pointer(signature.result.clone(), Some(target)));
    }
    if target.1 && target.scalar() == Some(Scalar::Char) {
        return Zval::Str(ZStr::from_slice(unsafe {
            CStr::from_ptr(pointer.cast()).to_bytes()
        }));
    }
    if let Some(address) = buffers
        .addresses
        .iter()
        .find_map(|address| address.locate(pointer))
    {
        return object(vm, CData::pointer(signature.result.clone(), Some(address)));
    }
    let Some(address) = NonNull::new(pointer.cast::<u8>()) else {
        return Zval::Null;
    };
    object(
        vm,
        CData::pointer(signature.result.clone(), Some(Address::external(address))),
    )
}

fn owned_bytes(vm: &mut Vm, ty: Type, bytes: &[u8]) -> Zval {
    let Some(address) = Address::allocate(ty.size().max(bytes.len()), false) else {
        return error(vm, "Unable to allocate C data");
    };
    if !bytes.is_empty() && !address.put(bytes.len(), |slot| slot.copy_from_slice(bytes)) {
        return error(vm, "Unable to allocate C data");
    }
    object(
        vm,
        CData {
            address,
            ty,
            owns: false,
            retained: None,
            bits: None,
        },
    )
}

#[repr(C)]
struct FfiType {
    size: usize,
    alignment: u16,
    type_: u16,
    elements: *mut *mut FfiType,
}

struct OwnedNode {
    ty: FfiType,
    elements: Vec<*mut FfiType>,
}

#[derive(Default)]
struct TypeArena {
    nodes: Vec<*mut OwnedNode>,
}

impl Drop for TypeArena {
    fn drop(&mut self) {
        for node in self.nodes.drain(..) {
            unsafe { drop(Box::from_raw(node)) };
        }
    }
}

impl TypeArena {
    fn abi_type(&mut self, ty: &Type) -> Option<*mut FfiType> {
        if let Some(kind) = kind(ty) {
            let abi = unsafe { php_rs_ffi_scalar_type(kind) };
            return (!abi.is_null()).then_some(abi);
        }
        let record = ty.record()?;
        let fields: Vec<_> = if record.union {
            record.fields.iter().take(1).collect()
        } else {
            record.fields.iter().collect()
        };
        let mut elements = Vec::with_capacity(fields.len() + 1);
        for field in fields {
            elements.push(self.abi_type(&ty.child(&field.ty))?);
        }
        elements.push(ptr::null_mut());
        let node = Box::into_raw(Box::new(OwnedNode {
            ty: FfiType {
                size: record.size,
                alignment: u16::try_from(record.alignment.max(1)).unwrap_or(u16::MAX),
                type_: struct_kind(),
                elements: ptr::null_mut(),
            },
            elements,
        }));
        unsafe {
            (*node).ty.elements = (*node).elements.as_mut_ptr();
        }
        let abi = unsafe { &raw mut (*node).ty };
        self.nodes.push(node);
        Some(abi)
    }
}

fn struct_kind() -> u16 {
    static KIND: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
    *KIND.get_or_init(|| unsafe { php_rs_ffi_struct_kind() })
}

pub(super) struct Callback {
    handle: *mut c_void,
    /// Keeps the closure's code address alive so pointer slots can resolve it.
    code: Option<Address>,
    callable: Zval,
    signature: Signature,
    arena: TypeArena,
}

impl Drop for Callback {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { php_rs_ffi_closure_free(self.handle) };
            self.handle = ptr::null_mut();
        }
        // The cif holds pointers into this arena, so it dies only after the closure.
        drop(self.code.take());
        drop(std::mem::take(&mut self.arena));
    }
}

fn create_callback(vm: &mut Vm, function: &Type, value: &Zval) -> Option<Address> {
    let Kind::Function(signature) = &*function.0 else {
        return None;
    };
    let signature = Signature {
        result: function.child(&signature.result),
        parameters: signature
            .parameters
            .iter()
            .map(|parameter| function.child(parameter))
            .collect(),
        variadic: signature.variadic,
    };
    if signature.variadic {
        error(vm, "Variadic function closures are not supported");
        return None;
    }
    let mut name = ZStr::from("");
    if !vm.is_callable(value, Some(&mut name)) {
        error(
            vm,
            format!(
                "Attempt to assign an invalid callback, function \"{}\" not found or invalid function name",
                name.to_string_lossy()
            ),
        );
        return None;
    }
    let frame = vm.caller_frame_idx();
    let call = vm.callable_to_call(frame, value, false)?;
    let required = if call.magic_name.is_some() {
        0
    } else {
        call.func.required as usize
    };
    if signature.parameters.len() < required {
        error(
            vm,
            "Attempt to assign an invalid callback, insufficient number of arguments",
        );
        return None;
    }
    let mut arena = TypeArena::default();
    let Some(ret) = arena.abi_type(&signature.result) else {
        error(vm, "Unsupported return type");
        return None;
    };
    let mut arg_types = Vec::with_capacity(signature.parameters.len());
    for parameter in &signature.parameters {
        let Some(abi) = arena.abi_type(parameter) else {
            error(vm, "Unsupported argument type");
            return None;
        };
        arg_types.push(abi);
    }
    let callback = Box::into_raw(Box::new(Callback {
        handle: ptr::null_mut(),
        code: None,
        callable: value.clone(),
        signature,
        arena,
    }));
    let mut handle = ptr::null_mut();
    let mut code = ptr::null_mut();
    let status = unsafe {
        php_rs_ffi_closure_new(
            callback_trampoline,
            callback.cast(),
            ret,
            arg_types.len() as c_uint,
            arg_types.as_mut_ptr(),
            &mut handle,
            &mut code,
        )
    };
    if status != 0 {
        unsafe { drop(Box::from_raw(callback)) };
        error(
            vm,
            if status == 1 {
                "Cannot prepare callback CIF"
            } else if status == 2 {
                "Cannot prepare callback"
            } else {
                "Cannot allocate callback"
            },
        );
        return None;
    }
    let Some(code_ptr) = NonNull::new(code) else {
        unsafe {
            php_rs_ffi_closure_free(handle);
            drop(Box::from_raw(callback));
        }
        error(vm, "Cannot allocate callback");
        return None;
    };
    let code_addr = Address::function(code_ptr, None);
    unsafe {
        (*callback).handle = handle;
        (*callback).code = Some(code_addr.clone());
    }
    vm.ext
        .ffi_mut()
        .callbacks
        .push(unsafe { Box::from_raw(callback) });
    Some(code_addr)
}

unsafe extern "C" fn callback_trampoline(
    data: *mut c_void,
    ret: *mut c_void,
    args: *mut *mut c_void,
) {
    let callback = unsafe { &*data.cast::<Callback>() };
    let callable = callback.callable.clone();
    let signature = callback.signature.clone();
    let Some(vm) = ffi_vm() else {
        return;
    };
    let vm = unsafe { &mut *vm };
    let mut params = Vec::with_capacity(signature.parameters.len());
    for (index, ty) in signature.parameters.iter().enumerate() {
        let pointer = if args.is_null() {
            ptr::null_mut()
        } else {
            unsafe { *args.add(index) }
        };
        params.push(callback_argument(vm, ty, pointer));
        if vm.exception.is_some() {
            vm.error(
                crate::vm::E::ERROR,
                "Throwing from FFI callbacks is not allowed",
            );
            return;
        }
    }
    let result = vm.call_value(&callable, params);
    if vm.exception.is_some() {
        vm.error(
            crate::vm::E::ERROR,
            "Throwing from FFI callbacks is not allowed",
        );
        return;
    }
    write_return(vm, &signature.result, ret, &result.unwrap_or(Zval::Null));
    if vm.exception.is_some() {
        vm.error(
            crate::vm::E::ERROR,
            "Throwing from FFI callbacks is not allowed",
        );
    }
}

fn callback_argument(vm: &mut Vm, ty: &Type, pointer: *mut c_void) -> Zval {
    if pointer.is_null() {
        return Zval::Null;
    }
    if let Some(scalar) = ty.scalar() {
        let size = ty.size();
        let mut bytes = vec![0; size];
        if size != 0 {
            unsafe { ptr::copy_nonoverlapping(pointer.cast(), bytes.as_mut_ptr(), size) };
        }
        return scalar_bytes(scalar, &bytes);
    }
    if let Kind::Pointer(inner) = &*ty.0 {
        let mut bits = [0u8; 8];
        let width = size_of::<usize>().min(8);
        unsafe { ptr::copy_nonoverlapping(pointer.cast(), bits.as_mut_ptr(), width) };
        let address = usize::from_ne_bytes(bits);
        if address == 0 {
            return Zval::Null;
        }
        if inner.1 && inner.scalar() == Some(Scalar::Char) {
            return Zval::Str(ZStr::from_slice(unsafe {
                CStr::from_ptr(address as *const libc::c_char).to_bytes()
            }));
        }
        let Some(base) = NonNull::new(address as *mut u8) else {
            return Zval::Null;
        };
        return object(
            vm,
            CData::pointer(ty.clone(), Some(Address::external(base))),
        );
    }
    if ty.record().is_some() || matches!(&*ty.0, Kind::Array(..)) {
        let Some(base) = NonNull::new(pointer.cast::<u8>()) else {
            return Zval::Null;
        };
        let address = unsafe { Address::global(base, ty.size(), false, None) };
        return object(vm, CData::view(address, ty.clone()));
    }
    Zval::Null
}

fn scalar_bytes(scalar: Scalar, bytes: &[u8]) -> Zval {
    let byte = |index| bytes.get(index).copied().unwrap_or(0);
    match scalar {
        Scalar::Void => Zval::Null,
        Scalar::Char => Zval::Str(ZStr::from_slice(&[byte(0)])),
        Scalar::Bool => Zval::Bool(byte(0) != 0),
        Scalar::I8 => Zval::Long(byte(0) as i8 as i64),
        Scalar::U8 => Zval::Long(byte(0) as i64),
        Scalar::I16 => Zval::Long(i16::from_ne_bytes([byte(0), byte(1)]) as i64),
        Scalar::U16 => Zval::Long(u16::from_ne_bytes([byte(0), byte(1)]) as i64),
        Scalar::I32 => Zval::Long(i32::from_ne_bytes([byte(0), byte(1), byte(2), byte(3)]) as i64),
        Scalar::U32 => Zval::Long(u32::from_ne_bytes([byte(0), byte(1), byte(2), byte(3)]) as i64),
        Scalar::I64 | Scalar::U64 => Zval::Long(i64::from_ne_bytes([
            byte(0),
            byte(1),
            byte(2),
            byte(3),
            byte(4),
            byte(5),
            byte(6),
            byte(7),
        ])),
        Scalar::Float => {
            Zval::Double(f32::from_ne_bytes([byte(0), byte(1), byte(2), byte(3)]) as f64)
        }
        Scalar::Double | Scalar::LongDouble => Zval::Double(f64::from_ne_bytes([
            byte(0),
            byte(1),
            byte(2),
            byte(3),
            byte(4),
            byte(5),
            byte(6),
            byte(7),
        ])),
    }
}

fn write_return(vm: &mut Vm, ty: &Type, ret: *mut c_void, value: &Zval) {
    if ret.is_null() || ty.scalar() == Some(Scalar::Void) {
        return;
    }
    if let Some(data) = data(value)
        && data.ty.size() == ty.size()
        && (data.ty.scalar() == ty.scalar()
            || (data.ty.record().is_some() && ty.record().is_some()))
        && let Some(bytes) = data.address.read(ty.size(), <[u8]>::to_vec)
    {
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), ret.cast(), bytes.len()) };
        return;
    }
    let size = ty.size();
    if size == 0 || size > 8 {
        error(
            vm,
            format!(
                "Incompatible types when assigning to type '{}' from PHP '{}'",
                ty.name(),
                value.type_name()
            ),
        );
        return;
    }
    let mut bytes = [0u8; 8];
    match ty.scalar() {
        Some(Scalar::Float) => {
            bytes[..4].copy_from_slice(&(vm.to_double_cast(value) as f32).to_ne_bytes());
        }
        Some(Scalar::Double | Scalar::LongDouble) => bytes = vm.to_double_cast(value).to_ne_bytes(),
        Some(Scalar::Bool) => bytes[0] = u8::from(vm.is_true(value)),
        Some(Scalar::Char) => {
            let text = vm.zval_to_bytes_silent(value);
            if text.len() != 1 {
                error(
                    vm,
                    format!(
                        "Incompatible types when assigning to type '{}' from PHP '{}'",
                        ty.name(),
                        value.type_name()
                    ),
                );
                return;
            }
            bytes[0] = text[0];
        }
        Some(scalar) if !matches!(scalar, Scalar::Void) => {
            let integer = vm.to_long_cast(value);
            match size {
                1 => bytes[0] = integer as u8,
                2 => bytes[..2].copy_from_slice(&(integer as i16).to_ne_bytes()),
                4 => bytes[..4].copy_from_slice(&(integer as i32).to_ne_bytes()),
                _ => bytes = integer.to_ne_bytes(),
            }
        }
        _ => {
            error(
                vm,
                format!(
                    "Incompatible types when assigning to type '{}' from PHP '{}'",
                    ty.name(),
                    value.type_name()
                ),
            );
            return;
        }
    }
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), ret.cast(), size) };
}

thread_local! {
    static FFI_VM: Cell<*mut ()> = const { Cell::new(ptr::null_mut()) };
}

struct FfiGuard {
    prev: *mut (),
}

impl FfiGuard {
    fn enter(vm: &mut Vm) -> Self {
        Self {
            prev: FFI_VM.with(|cell| cell.replace(ptr::from_mut(vm).cast())),
        }
    }
}

impl Drop for FfiGuard {
    fn drop(&mut self) {
        let prev = self.prev;
        FFI_VM.with(|cell| cell.set(prev));
    }
}

fn ffi_vm() -> Option<*mut Vm<'static>> {
    let pointer = FFI_VM.with(|cell| cell.get());
    (!pointer.is_null()).then_some(pointer.cast())
}

pub(super) fn write_through_hook(vm: &mut Vm, bytes: &[u8]) -> bool {
    ensure_process_abi();
    let current = unsafe { zend_write };
    let default = php_rs_zend_write_default as *const () as usize;
    if current.is_none_or(|function| function as *const () as usize == default) {
        return false;
    }
    let _guard = FfiGuard::enter(vm);
    unsafe { current.unwrap()(bytes.as_ptr().cast(), bytes.len()) };
    true
}

fn ensure_process_abi() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        php_rs_ffi_set_output(output_bytes);
        std::hint::black_box(get_zend_version as *const ());
        std::hint::black_box(zend_hash_func as *const ());
        std::hint::black_box(zend_str_tolower as *const ());
        std::hint::black_box(std::ptr::addr_of!(zend_printf));
        std::hint::black_box(std::ptr::addr_of_mut!(zend_write));
    });
}

unsafe extern "C" fn output_bytes(data: *const i8, len: usize) -> usize {
    if data.is_null() || len == 0 {
        return len;
    }
    let Some(vm) = ffi_vm() else {
        return len;
    };
    let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
    unsafe { (*vm).output_write(bytes) };
    len
}

type WriteCallback = unsafe extern "C" fn(*const i8, usize) -> usize;

unsafe extern "C" {
    fn php_rs_ffi_scalar_type(kind: u8) -> *mut FfiType;
    fn php_rs_ffi_struct_kind() -> u16;
    fn php_rs_ffi_call_typed(
        function: *mut c_void,
        returns: *mut FfiType,
        fixed: c_uint,
        count: c_uint,
        variadic: c_int,
        types: *mut *mut FfiType,
        arguments: *mut *mut c_void,
        result: *mut c_void,
    ) -> c_int;
    fn php_rs_ffi_closure_new(
        tramp: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut *mut c_void),
        data: *mut c_void,
        returns: *mut FfiType,
        count: c_uint,
        types: *mut *mut FfiType,
        handle: *mut *mut c_void,
        code: *mut *mut c_void,
    ) -> c_int;
    fn php_rs_ffi_closure_free(handle: *mut c_void);
    fn php_rs_ffi_set_output(function: unsafe extern "C" fn(*const i8, usize) -> usize);
    fn php_rs_zend_write_default(data: *const i8, len: usize) -> usize;
    fn get_zend_version() -> *const i8;
    fn zend_hash_func(data: *const i8, len: usize) -> u64;
    fn zend_str_tolower(data: *mut i8, len: usize);
    static zend_printf: *mut c_void;
    static mut zend_write: Option<WriteCallback>;
}
