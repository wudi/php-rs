//! ext/sysvshm — System V shared memory variables, matching `ext/sysvshm/sysvshm.c`.

use crate::args::Arguments as CallArgs;
use crate::class::ClassEntry;
use crate::native_leaf;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;

use super::streams::os_error_text;
use super::{BuiltinClass, arg, has_arg};

use libc::{
    IPC_CREAT, IPC_EXCL, IPC_RMID, IPC_STAT, c_int, c_void, key_t, shmat, shmctl, shmdt, shmget,
    shmid_ds, size_t,
};
use std::rc::Rc;

/// Default `sysvshm.init_mem` when `cfg_get_long` finds nothing (`sysvshm.c` MINIT).
const INIT_MEM: i64 = 10_000;

/// `sizeof(sysvshm_chunk)` on 64-bit (includes trailing `char mem` + padding).
const CHUNK_SIZE: usize = 32;
/// `offsetof(sysvshm_chunk, mem)`.
const CHUNK_MEM_OFF: usize = 24;
/// `sizeof(sysvshm_chunk_head)`.
const HEAD_SIZE: usize = 40;

#[repr(C)]
struct ChunkHead {
    magic: [u8; 8],
    start: usize,
    end: usize,
    free: usize,
    total: usize,
}

const _: () = assert!(std::mem::size_of::<ChunkHead>() == HEAD_SIZE);

#[repr(C)]
struct Chunk {
    key: i64,
    length: usize,
    next: usize,
    // mem[] starts at CHUNK_MEM_OFF; sizeof(Chunk) with a trailing char is 32.
    _mem: u8,
    _pad: [u8; 7],
}

const _: () = assert!(std::mem::size_of::<Chunk>() == CHUNK_SIZE);
const _: () = assert!(std::mem::offset_of!(Chunk, _mem) == CHUNK_MEM_OFF);

/// Native payload for `SysvSharedMemory` (`sysvshm_shm`).
struct SysvShm {
    key: key_t,
    id: i64,
    ptr: *mut ChunkHead,
}

impl Drop for SysvShm {
    fn drop(&mut self) {
        // sysvshm_free_obj
        if !self.ptr.is_null() {
            unsafe {
                shmdt(self.ptr as *mut c_void);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

// Safety: the mapping is process-local and only touched while the owning
// SysvSharedMemory object is alive on this request thread.
unsafe impl Send for SysvShm {}

native_leaf!(
    SysvShm,
    SysvShm {
        key: _,
        id: _,
        ptr: _
    }
);

fn create_shm(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(SysvShm {
        key: 0,
        id: -1,
        ptr: std::ptr::null_mut(),
    }))
}

pub static SHARED_MEMORY: BuiltinClass = BuiltinClass {
    name: "sysvsharedmemory",
    methods: &[],
    create: Some(create_shm),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct SysvSharedMemory, use shm_attach() instead"),
};

fn warn(vm: &mut Vm, msg: impl AsRef<str>) {
    vm.warn(format!(
        "{}(): {}",
        vm.current_function_name(),
        msg.as_ref()
    ));
}

fn errno() -> i32 {
    errno::errno().0
}

fn long_arg(args: &CallArgs, i: usize) -> i64 {
    crate::vm::ops::to_long(&arg(args, i))
}

fn key_hex_xlong(key: i64) -> String {
    // ZEND_XLONG_FMT — lowercase hex of the full zend_long bit pattern.
    format!("{:x}", key as u64)
}

fn destroyed(vm: &mut Vm) {
    vm.throw_error("Error", "Shared memory block has already been destroyed");
}

fn shm_obj(args: &CallArgs, i: usize) -> Option<ZObj> {
    match arg(args, i) {
        Zval::Obj(o) => {
            let ok = o.native::<SysvShm, _>(|_| ()).is_some();
            if ok { Some(o) } else { None }
        }
        _ => None,
    }
}

fn with_ptr<R>(o: &ZObj, f: impl FnOnce(*mut ChunkHead) -> R) -> Option<R> {
    o.native::<SysvShm, _>(|d| f(d.ptr))
}

fn chunk_total_size(data_len: usize) -> usize {
    // ((len + sizeof(chunk) - 1) / sizeof(zend_long)) * sizeof(zend_long) + sizeof(zend_long)
    let zl = std::mem::size_of::<i64>();
    ((data_len + CHUNK_SIZE - 1) / zl) * zl + zl
}

fn magic_is_php(ptr: *mut ChunkHead) -> bool {
    unsafe {
        let m = &(*ptr).magic;
        // strcmp((char*)&magic, "PHP_SM")
        m[0] == b'P'
            && m[1] == b'H'
            && m[2] == b'P'
            && m[3] == b'_'
            && m[4] == b'S'
            && m[5] == b'M'
            && m[6] == 0
    }
}

fn init_chunk_head(ptr: *mut ChunkHead, shm_size: usize) {
    unsafe {
        // strcpy into magic[8]
        (*ptr).magic = *b"PHP_SM\0\0";
        (*ptr).start = HEAD_SIZE;
        (*ptr).end = HEAD_SIZE;
        (*ptr).total = shm_size;
        (*ptr).free = shm_size - HEAD_SIZE;
    }
}

fn check_shm_data(ptr: *mut ChunkHead, key: i64) -> isize {
    // php_check_shm_data
    unsafe {
        let mut pos = (*ptr).start;
        loop {
            if pos >= (*ptr).end {
                return -1;
            }
            let chunk = (ptr as *mut u8).add(pos) as *const Chunk;
            if (*chunk).key == key {
                return pos as isize;
            }
            let next = (*chunk).next;
            pos = pos.wrapping_add(next);
            if next == 0 || pos < (*ptr).start {
                return -1;
            }
        }
    }
}

fn remove_shm_data(ptr: *mut ChunkHead, varpos: usize) {
    // php_remove_shm_data
    unsafe {
        let chunk = (ptr as *mut u8).add(varpos) as *mut Chunk;
        let next_off = (*chunk).next;
        let next = (ptr as *mut u8).add(varpos + next_off);
        let memcpy_len = (*ptr).end - varpos - next_off;
        (*ptr).free += next_off;
        (*ptr).end -= next_off;
        if memcpy_len > 0 {
            std::ptr::copy(next, chunk as *mut u8, memcpy_len);
        }
    }
}

fn put_shm_data(ptr: *mut ChunkHead, key: i64, data: &[u8]) -> bool {
    // php_put_shm_data
    let total_size = chunk_total_size(data.len());
    let existing = check_shm_data(ptr, key);
    // C uses `> 0`; start is always HEAD_SIZE (> 0), so equivalent to `>= 0` here.
    if existing > 0 {
        remove_shm_data(ptr, existing as usize);
    }
    unsafe {
        if (*ptr).free < total_size {
            return false;
        }
        let chunk = (ptr as *mut u8).add((*ptr).end) as *mut Chunk;
        (*chunk).key = key;
        (*chunk).length = data.len();
        (*chunk).next = total_size;
        let mem = (chunk as *mut u8).add(CHUNK_MEM_OFF);
        std::ptr::copy_nonoverlapping(data.as_ptr(), mem, data.len());
        (*ptr).end += total_size;
        (*ptr).free -= total_size;
    }
    true
}

fn shm_attach(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let shm_key = long_arg(args, 0);
    let size_null = !has_arg(args, 1) || arg(args, 1).is_null();
    let mut shm_size = if size_null {
        INIT_MEM
    } else {
        long_arg(args, 1)
    };
    let shm_flag = if has_arg(args, 2) {
        long_arg(args, 2)
    } else {
        0o666
    };

    if shm_size < 1 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Null;
    }

    let mut created = false;
    let mut shm_id = unsafe { shmget(shm_key as key_t, 0, 0) };
    if shm_id < 0 {
        if shm_size < HEAD_SIZE as i64 {
            warn(
                vm,
                format!(
                    "Failed for key 0x{}: memorysize too small",
                    key_hex_xlong(shm_key)
                ),
            );
            return Zval::Bool(false);
        }
        shm_id = unsafe {
            shmget(
                shm_key as key_t,
                shm_size as size_t,
                shm_flag as c_int | IPC_CREAT | IPC_EXCL,
            )
        };
        if shm_id < 0 {
            let err = errno();
            warn(
                vm,
                format!(
                    "Failed for key 0x{}: {}",
                    key_hex_xlong(shm_key),
                    os_error_text(err)
                ),
            );
            return Zval::Bool(false);
        }
        created = true;
    }

    let shm_ptr = unsafe { shmat(shm_id, std::ptr::null(), 0) };
    if shm_ptr == (-1isize as *mut c_void) {
        let err = errno();
        warn(
            vm,
            format!(
                "Failed for key 0x{}: {}",
                key_hex_xlong(shm_key),
                os_error_text(err)
            ),
        );
        if created {
            unsafe {
                shmctl(shm_id, IPC_RMID, std::ptr::null_mut());
            }
        }
        return Zval::Bool(false);
    }

    let mut shm_desc: shmid_ds = unsafe { std::mem::zeroed() };
    if unsafe { shmctl(shm_id, IPC_STAT, &mut shm_desc) } < 0 {
        let err = errno();
        warn(
            vm,
            format!(
                "Failed for key 0x{}: {}",
                key_hex_xlong(shm_key),
                os_error_text(err)
            ),
        );
        unsafe {
            shmdt(shm_ptr);
        }
        if created {
            unsafe {
                shmctl(shm_id, IPC_RMID, std::ptr::null_mut());
            }
        }
        return Zval::Bool(false);
    }
    shm_size = shm_desc.shm_segsz as i64;

    if shm_size < HEAD_SIZE as i64 {
        warn(
            vm,
            format!(
                "Failed for key 0x{}: segment too small",
                key_hex_xlong(shm_key)
            ),
        );
        unsafe {
            shmdt(shm_ptr);
        }
        if created {
            unsafe {
                shmctl(shm_id, IPC_RMID, std::ptr::null_mut());
            }
        }
        return Zval::Bool(false);
    }

    let chunk_ptr = shm_ptr as *mut ChunkHead;
    if !magic_is_php(chunk_ptr) {
        init_chunk_head(chunk_ptr, shm_size as usize);
    }

    let Some(ce) = vm.find_class(b"SysvSharedMemory") else {
        unsafe {
            shmdt(shm_ptr);
        }
        if created {
            unsafe {
                shmctl(shm_id, IPC_RMID, std::ptr::null_mut());
            }
        }
        return Zval::Bool(false);
    };
    let obj = vm.instantiate_raw(&ce);
    obj.native::<SysvShm, _>(|d| {
        d.key = shm_key as key_t;
        d.id = shm_id as i64;
        d.ptr = chunk_ptr;
    });
    Zval::Obj(obj)
}

fn shm_detach(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = shm_obj(args, 0) else {
        return Zval::Null;
    };
    let Some(ptr) = with_ptr(&o, |p| p) else {
        return Zval::Null;
    };
    if ptr.is_null() {
        destroyed(vm);
        return Zval::Null;
    }
    unsafe {
        shmdt(ptr as *mut c_void);
    }
    o.native::<SysvShm, _>(|d| {
        d.ptr = std::ptr::null_mut();
    });
    Zval::Bool(true)
}

fn shm_remove(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = shm_obj(args, 0) else {
        return Zval::Null;
    };
    let Some((key, id, ptr)) = o.native::<SysvShm, _>(|d| (d.key, d.id, d.ptr)) else {
        return Zval::Null;
    };
    if ptr.is_null() {
        destroyed(vm);
        return Zval::Null;
    }
    if unsafe { shmctl(id as c_int, IPC_RMID, std::ptr::null_mut()) } < 0 {
        let err = errno();
        // C: "Failed for key 0x%x, id " ZEND_LONG_FMT — key_t with %x, and
        // historically Z_LVAL_P on the resource/object; use the shmget id.
        warn(
            vm,
            format!(
                "Failed for key 0x{:x}, id {}: {}",
                key as u32,
                id,
                os_error_text(err)
            ),
        );
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn shm_put_var(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = shm_obj(args, 0) else {
        return Zval::Null;
    };
    let shm_key = long_arg(args, 1);
    let value = arg(args, 2);

    let Some(ptr) = with_ptr(&o, |p| p) else {
        return Zval::Null;
    };
    if ptr.is_null() {
        destroyed(vm);
        return Zval::Null;
    }

    let Some(serialized) = super::serialize::serialize_value(vm, &value) else {
        // EG(exception) — RETURN_THROWS
        return Zval::Null;
    };

    // Serialization may have destroyed the segment (gh16591).
    let Some(ptr) = with_ptr(&o, |p| p) else {
        return Zval::Null;
    };
    if ptr.is_null() {
        vm.throw_error(
            "Error",
            "Shared memory block has been destroyed by the serialization function",
        );
        return Zval::Null;
    }

    if !put_shm_data(ptr, shm_key, serialized.as_bytes()) {
        warn(vm, "Not enough shared memory left");
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn shm_get_var(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = shm_obj(args, 0) else {
        return Zval::Null;
    };
    let shm_key = long_arg(args, 1);
    let Some(ptr) = with_ptr(&o, |p| p) else {
        return Zval::Null;
    };
    if ptr.is_null() {
        destroyed(vm);
        return Zval::Null;
    }

    let pos = check_shm_data(ptr, shm_key);
    if pos < 0 {
        warn(vm, format!("Variable key {shm_key} doesn't exist"));
        return Zval::Bool(false);
    }

    let (data_ptr, data_len) = unsafe {
        let chunk = (ptr as *mut u8).add(pos as usize) as *const Chunk;
        let mem = (chunk as *const u8).add(CHUNK_MEM_OFF);
        (mem, (*chunk).length)
    };
    let bytes = unsafe { std::slice::from_raw_parts(data_ptr, data_len) };

    let mut u = super::serialize::SeqUnser::new(vm, bytes);
    match u.value(vm) {
        Some(v) => {
            u.finish(vm);
            v
        }
        None => {
            u.finish(vm);
            warn(vm, "Variable data in shared memory is corrupted");
            Zval::Bool(false)
        }
    }
}

fn shm_has_var(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = shm_obj(args, 0) else {
        return Zval::Null;
    };
    let shm_key = long_arg(args, 1);
    let Some(ptr) = with_ptr(&o, |p| p) else {
        return Zval::Null;
    };
    if ptr.is_null() {
        destroyed(vm);
        return Zval::Null;
    }
    Zval::Bool(check_shm_data(ptr, shm_key) >= 0)
}

fn shm_remove_var(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = shm_obj(args, 0) else {
        return Zval::Null;
    };
    let shm_key = long_arg(args, 1);
    let Some(ptr) = with_ptr(&o, |p| p) else {
        return Zval::Null;
    };
    if ptr.is_null() {
        destroyed(vm);
        return Zval::Null;
    }
    let pos = check_shm_data(ptr, shm_key);
    if pos < 0 {
        warn(vm, format!("Variable key {shm_key} doesn't exist"));
        return Zval::Bool(false);
    }
    remove_shm_data(ptr, pos as usize);
    Zval::Bool(true)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("sysvshm", shm_attach(
        php_param!(key: int),
        php_param!(size: (null|int) = php_default!(null)),
        php_param!(permissions: int = php_default!(438))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvSharedMemory"))] }]),
    php_function!("sysvshm", shm_detach(
        php_param!(shm: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvSharedMemory"))] }])
    ) -> true),
    php_function!("sysvshm", shm_has_var(
        php_param!(shm: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvSharedMemory"))] }]),
        php_param!(key: int)
    ) -> bool),
    php_function!("sysvshm", shm_remove(
        php_param!(shm: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvSharedMemory"))] }])
    ) -> bool),
    php_function!("sysvshm", shm_put_var(
        php_param!(shm: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvSharedMemory"))] }]),
        php_param!(key: int),
        php_param!(value: mixed)
    ) -> bool),
    php_function!("sysvshm", shm_get_var(
        php_param!(shm: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvSharedMemory"))] }]),
        php_param!(key: int)
    ) -> mixed),
    php_function!("sysvshm", shm_remove_var(
        php_param!(shm: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvSharedMemory"))] }]),
        php_param!(key: int)
    ) -> bool),
];
