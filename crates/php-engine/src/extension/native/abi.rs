//! Layout shared with include/php-rs/extension.h. Engine values never cross it.
use std::ffi::c_void;
pub type Env = u64;
pub type Value = u64;
pub type Status = u32;
pub const OK: Status = 0;
pub const INVALID_CONTEXT: Status = 1;
pub const INVALID_HANDLE: Status = 2;
pub const INVALID_ARGUMENT: Status = 3;
pub const TYPE_ERROR: Status = 4;
pub const EXCEPTION: Status = 5;
pub const NOT_FOUND: Status = 6;
pub const WRONG_PHASE: Status = 7;
pub const HOST_FAILURE: Status = 8;
pub const BAILOUT: Status = 10;
pub type Callback = unsafe extern "C" fn(Env) -> Status;
pub type Initialize = unsafe extern "C" fn(Env, *mut *mut c_void) -> Status;
pub type Finalize = unsafe extern "C" fn(*mut c_void);
pub type Allocate = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
pub type CloneResource = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
pub type IniModify = unsafe extern "C" fn(Env, Bytes, u32) -> Status;
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
    pub data: *const u8,
    pub len: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Dependency {
    pub name: Bytes,
    pub kind: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Function {
    pub name: Bytes,
    pub declaration: Bytes,
    pub invoke: Option<Callback>,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Method {
    pub name: Bytes,
    pub invoke: Option<Callback>,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Class {
    pub name: Bytes,
    pub declaration: Bytes,
    pub methods: *const Method,
    pub method_count: usize,
    pub flags: u32,
    pub allocate: Option<Allocate>,
    pub finalize: Option<Finalize>,
    pub clone: Option<CloneResource>,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConstantArray {
    pub items: *const ConstantItem,
    pub count: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub union ConstantPayload {
    pub integer: i64,
    pub floating: f64,
    pub bytes: Bytes,
    pub array: ConstantArray,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConstantValue {
    pub kind: u32,
    pub payload: ConstantPayload,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConstantItem {
    pub key_kind: u32,
    pub index: i64,
    pub key: Bytes,
    pub value: ConstantValue,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Constant {
    pub name: Bytes,
    pub value: ConstantValue,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Ini {
    pub name: Bytes,
    pub default_value: Bytes,
    pub has_default: u32,
    pub access: u32,
    pub modify: Option<IniModify>,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Module {
    pub abi_version: u32,
    pub struct_size: u32,
    pub flags: u64,
    pub name: Bytes,
    pub version: Bytes,
    pub dependencies: *const Dependency,
    pub dependency_count: usize,
    pub functions: *const Function,
    pub function_count: usize,
    pub classes: *const Class,
    pub class_count: usize,
    pub constants: *const Constant,
    pub constant_count: usize,
    pub ini: *const Ini,
    pub ini_count: usize,
    pub process_initialize: Option<Initialize>,
    pub process_finalize: Option<Finalize>,
    pub request_initialize: Option<Initialize>,
    pub request_finalize: Option<Finalize>,
    pub request_shutdown: Option<Callback>,
    pub post_shutdown: Option<Callback>,
}
#[repr(C)]
pub struct Api {
    pub abi_version: u32,
    pub struct_size: u32,
    pub get_arg: unsafe extern "C" fn(Env, u32, *mut Value) -> Status,
    pub get_this: unsafe extern "C" fn(Env, *mut Value) -> Status,
    pub make_null: unsafe extern "C" fn(Env, *mut Value) -> Status,
    pub make_bool: unsafe extern "C" fn(Env, u32, *mut Value) -> Status,
    pub make_int: unsafe extern "C" fn(Env, i64, *mut Value) -> Status,
    pub make_float: unsafe extern "C" fn(Env, f64, *mut Value) -> Status,
    pub make_bytes: unsafe extern "C" fn(Env, Bytes, *mut Value) -> Status,
    pub value_kind: unsafe extern "C" fn(Env, Value, *mut u32) -> Status,
    pub get_bool: unsafe extern "C" fn(Env, Value, *mut u32) -> Status,
    pub get_int: unsafe extern "C" fn(Env, Value, *mut i64) -> Status,
    pub get_float: unsafe extern "C" fn(Env, Value, *mut f64) -> Status,
    pub get_bytes: unsafe extern "C" fn(Env, Value, *mut Bytes) -> Status,
    pub array_new: unsafe extern "C" fn(Env, *mut Value) -> Status,
    pub array_len: unsafe extern "C" fn(Env, Value, *mut usize) -> Status,
    pub array_get: unsafe extern "C" fn(Env, Value, Value, *mut Value) -> Status,
    pub array_set: unsafe extern "C" fn(Env, Value, Value, Value) -> Status,
    pub array_push: unsafe extern "C" fn(Env, Value, Value) -> Status,
    pub ref_set: unsafe extern "C" fn(Env, Value, Value) -> Status,
    pub call: unsafe extern "C" fn(Env, Value, Value, *mut Value) -> Status,
    pub throw_error: unsafe extern "C" fn(Env, Bytes, Bytes) -> Status,
    pub exception_get: unsafe extern "C" fn(Env, *mut Value) -> Status,
    pub exception_clear: unsafe extern "C" fn(Env) -> Status,
    pub retain: unsafe extern "C" fn(Env, Value, *mut Value) -> Status,
    pub retained_get: unsafe extern "C" fn(Env, Value, *mut Value) -> Status,
    pub retained_release: unsafe extern "C" fn(Env, Value) -> Status,
    pub object_new: unsafe extern "C" fn(Env, Bytes, Value, *mut Value) -> Status,
    pub property_get: unsafe extern "C" fn(Env, Value, Bytes, *mut Value) -> Status,
    pub property_set: unsafe extern "C" fn(Env, Value, Bytes, Value) -> Status,
    pub resource_attach: unsafe extern "C" fn(Env, Value, *mut c_void, Option<Finalize>) -> Status,
    pub resource_get: unsafe extern "C" fn(Env, Value, *mut *mut c_void) -> Status,
    pub resource_value_get: unsafe extern "C" fn(Env, Value, usize, *mut Value) -> Status,
    pub resource_value_set: unsafe extern "C" fn(Env, Value, usize, Value) -> Status,
    pub module_data: unsafe extern "C" fn(Env, Bytes, u32, *mut *mut c_void) -> Status,
    pub collect_cycles: unsafe extern "C" fn(Env, *mut i64) -> Status,
    pub set_return: unsafe extern "C" fn(Env, Value) -> Status,
    pub release_value: unsafe extern "C" fn(Env, Value) -> Status,
    pub exception_throw: unsafe extern "C" fn(Env, Value) -> Status,
    pub write_output: unsafe extern "C" fn(Env, Bytes) -> Status,
    pub object_allocate: unsafe extern "C" fn(Env, Bytes, *mut Value) -> Status,
    pub get_arg_count: unsafe extern "C" fn(Env, *mut u32) -> Status,
    pub get_ini: unsafe extern "C" fn(Env, Bytes, *mut Value) -> Status,
}
