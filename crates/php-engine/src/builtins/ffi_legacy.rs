//! System ABI provider for targets without a Rust register backend.
use super::{Callback, Type, callback_trampoline, kind};
use std::{
    ffi::{c_int, c_uint, c_void},
    ptr::{self, NonNull},
};

pub(super) fn default_abi() -> i64 {
    i64::from(unsafe { php_rs_ffi_default_abi() })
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

pub(super) struct Plan {
    arena: TypeArena,
    result: *mut FfiType,
    args: Vec<*mut FfiType>,
}

impl Plan {
    pub(super) fn new(ty: &Type) -> Option<Self> {
        let mut arena = TypeArena::default();
        let result = arena.abi_type(ty)?;
        Some(Self {
            arena,
            result,
            args: Vec::new(),
        })
    }

    pub(super) fn push(&mut self, ty: &Type) -> bool {
        let Some(abi) = self.arena.abi_type(ty) else {
            return false;
        };
        self.args.push(abi);
        true
    }

    pub(super) fn push_scalar(&mut self, kind: u8) -> bool {
        let abi = unsafe { php_rs_ffi_scalar_type(kind) };
        if abi.is_null() {
            return false;
        }
        self.args.push(abi);
        true
    }

    pub(super) unsafe fn call(
        &mut self,
        function: NonNull<c_void>,
        fixed: Option<usize>,
        args: &mut [*mut c_void],
        result: *mut c_void,
    ) -> bool {
        unsafe {
            php_rs_ffi_call_typed(
                function.as_ptr(),
                self.result,
                fixed.unwrap_or(args.len()) as c_uint,
                args.len() as c_uint,
                c_int::from(fixed.is_some()),
                self.args.as_mut_ptr(),
                args.as_mut_ptr(),
                result,
            ) == 0
        }
    }
}

pub(super) struct Closure {
    handle: *mut c_void,
    code: NonNull<c_void>,
}

impl Closure {
    pub(super) unsafe fn new(data: *mut Callback, _index: usize) -> Result<Self, &'static str> {
        let plan = unsafe { &mut (*data).plan };
        let mut handle = ptr::null_mut();
        let mut code = ptr::null_mut();
        let status = unsafe {
            php_rs_ffi_closure_new(
                callback_trampoline,
                data.cast(),
                plan.result,
                plan.args.len() as c_uint,
                plan.args.as_mut_ptr(),
                &mut handle,
                &mut code,
            )
        };
        match (status, NonNull::new(code)) {
            (0, Some(code)) => Ok(Self { handle, code }),
            (1, _) => Err("Cannot prepare callback CIF"),
            (2, _) => Err("Cannot prepare callback"),
            _ => Err("Cannot allocate callback"),
        }
    }

    pub(super) fn code(&self) -> NonNull<c_void> {
        self.code
    }
}

impl Drop for Closure {
    fn drop(&mut self) {
        unsafe { php_rs_ffi_closure_free(self.handle) };
    }
}

unsafe extern "C" {
    fn php_rs_ffi_default_abi() -> c_int;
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
}
