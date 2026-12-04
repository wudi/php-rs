//! ext/shmop — System V shared memory, matching `ext/shmop/shmop.c`.

use crate::args::Arguments as CallArgs;
use crate::native_leaf;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::streams::os_error_text;
use super::{BuiltinClass, arg};

use libc::{
    IPC_CREAT, IPC_EXCL, IPC_RMID, IPC_STAT, SHM_RDONLY, c_int, c_void, key_t, shmat, shmctl,
    shmdt, shmget, shmid_ds, size_t,
};

/// Native payload for a `Shmop` object (`php_shmop` in shmop.c).
struct ShmopData {
    shmid: c_int,
    shmatflg: c_int,
    addr: *mut c_void,
    size: i64,
}

// `shmdt` on drop mirrors `shmop_free_obj`.
impl Drop for ShmopData {
    fn drop(&mut self) {
        if !self.addr.is_null() {
            unsafe {
                shmdt(self.addr);
            }
            self.addr = std::ptr::null_mut();
        }
    }
}

native_leaf!(
    ShmopData,
    ShmopData {
        shmid: _,
        shmatflg: _,
        addr: _,
        size: _
    }
);

pub static SHMOP: BuiltinClass = BuiltinClass {
    name: "shmop",
    methods: &[],
    create: None,
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct Shmop, use shmop_open() instead"),
};

fn warn(vm: &mut Vm, msg: impl AsRef<str>) {
    vm.warn(format!(
        "{}(): {}",
        vm.current_function_name(),
        msg.as_ref()
    ));
}

fn long_arg(args: &CallArgs, i: usize) -> i64 {
    crate::vm::ops::to_long(&arg(args, i))
}

fn str_arg(args: &CallArgs, i: usize) -> ZStr {
    // ZPP already coerced the declared `string` parameters
    match arg(args, i) {
        Zval::Str(s) => s,
        _ => ZStr::new(Vec::new()),
    }
}

fn shmop_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZObj> {
    match arg(args, i) {
        Zval::Obj(o) if is_shmop(&o) => Some(o),
        other => {
            vm.arg_type_error(
                i + 1,
                &format!("must be of type Shmop, {} given", other.value_name()),
            );
            None
        }
    }
}

fn is_shmop(o: &ZObj) -> bool {
    matches!(&*o.extra.borrow(), Extra::Native(b) if b.is::<ShmopData>())
}

fn with_shmop<R>(o: &ZObj, f: impl FnOnce(&ShmopData) -> R) -> Option<R> {
    let extra = o.extra.borrow();
    match &*extra {
        Extra::Native(b) => b.downcast_ref::<ShmopData>().map(f),
        _ => None,
    }
}

fn errno() -> i32 {
    errno::errno().0
}

/// `PHP_FUNCTION(shmop_open)` — create or attach a System V segment.
fn shmop_open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key = long_arg(args, 0);
    let flags = str_arg(args, 1);
    let mode = long_arg(args, 2);
    let size = long_arg(args, 3);
    let flags_bytes = flags.as_bytes();

    // zend_parse_parameters "lsll"; empty / multi-char modes reject before object init
    if flags_bytes.len() != 1 {
        vm.arg_value_error(2, "must be a valid access mode");
        return Zval::Bool(false);
    }

    let Some(ce) = vm.find_class(b"Shmop") else {
        return Zval::Bool(false);
    };
    // object_init_ex before mode switch (shmop.c); failed paths drop this
    let obj = vm.instantiate_raw(&ce);

    let mut shmflg = mode as c_int;
    let mut shmatflg: c_int = 0;
    let mut create_size: i64 = 0;

    match flags_bytes[0] {
        b'a' => {
            shmatflg |= SHM_RDONLY;
        }
        b'c' => {
            shmflg |= IPC_CREAT;
            create_size = size;
        }
        b'n' => {
            shmflg |= IPC_CREAT | IPC_EXCL;
            create_size = size;
        }
        b'w' => {
            // open existing for read/write
        }
        _ => {
            vm.arg_value_error(2, "must be a valid access mode");
            return Zval::Bool(false);
        }
    }

    if (shmflg & IPC_CREAT) != 0 && create_size < 1 {
        vm.arg_value_error(
            4,
            "must be greater than 0 for the \"c\" and \"n\" access modes",
        );
        return Zval::Bool(false);
    }

    let shmid = unsafe { shmget(key as key_t, create_size as size_t, shmflg) };
    if shmid == -1 {
        let err = errno();
        warn(
            vm,
            format!(
                "Unable to attach or create shared memory segment \"{}\"",
                os_error_text(err)
            ),
        );
        return Zval::Bool(false);
    }

    let mut shm: shmid_ds = unsafe { std::mem::zeroed() };
    if unsafe { shmctl(shmid, IPC_STAT, &mut shm) } != 0 {
        // shmop.c: do not add coverage — segment would be leaked
        let err = errno();
        warn(
            vm,
            format!(
                "Unable to get shared memory segment information \"{}\"",
                os_error_text(err)
            ),
        );
        return Zval::Bool(false);
    }

    if shm.shm_segsz > i64::MAX as size_t {
        vm.arg_value_error(4, "is too large");
        return Zval::Bool(false);
    }

    let addr = unsafe { shmat(shmid, std::ptr::null(), shmatflg) };
    if addr == (-1isize as *mut c_void) {
        let err = errno();
        warn(
            vm,
            format!(
                "Unable to attach to shared memory segment \"{}\"",
                os_error_text(err)
            ),
        );
        return Zval::Bool(false);
    }

    *obj.extra.borrow_mut() = Extra::Native(Box::new(ShmopData {
        shmid,
        shmatflg,
        addr,
        size: shm.shm_segsz as i64,
    }));
    Zval::Obj(obj)
}

/// `PHP_FUNCTION(shmop_read)`.
fn shmop_read(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = shmop_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let start = long_arg(args, 1);
    let count = long_arg(args, 2);

    let Some((addr, size)) = with_shmop(&o, |s| (s.addr, s.size)) else {
        return Zval::Null;
    };

    if start < 0 || start > size {
        vm.arg_value_error(2, "must be between 0 and the segment size");
        return Zval::Null;
    }

    if count < 0 || start > (i64::MAX - count) || start + count > size {
        vm.arg_value_error(3, "is out of range");
        return Zval::Null;
    }

    // count == 0 → rest of the segment (shmop.c)
    let bytes = if count != 0 { count } else { size - start } as usize;

    let slice =
        unsafe { std::slice::from_raw_parts((addr as *const u8).add(start as usize), bytes) };
    Zval::Str(ZStr::from_slice(slice))
}

/// `PHP_FUNCTION(shmop_close)` — NOP since PHP 8; the declaration carries `#[\Deprecated]`.
fn shmop_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _ = shmop_arg(vm, args, 0);
    Zval::Null
}

/// `PHP_FUNCTION(shmop_size)`.
fn shmop_size(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = shmop_arg(vm, args, 0) else {
        return Zval::Null;
    };
    match with_shmop(&o, |s| s.size) {
        Some(n) => Zval::Long(n),
        None => Zval::Null,
    }
}

/// `PHP_FUNCTION(shmop_write)`.
fn shmop_write(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = shmop_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let data = str_arg(args, 1);
    let offset = long_arg(args, 2);

    let Some((addr, size, shmatflg)) = with_shmop(&o, |s| (s.addr, s.size, s.shmatflg)) else {
        return Zval::Null;
    };

    if (shmatflg & SHM_RDONLY) == SHM_RDONLY {
        vm.plain_error("Read-only segment cannot be written");
        return Zval::Null;
    }

    if offset < 0 || offset > size {
        vm.arg_value_error(3, "is out of range");
        return Zval::Null;
    }

    let data_bytes = data.as_bytes();
    let writesize = {
        let room = size - offset;
        let n = data_bytes.len() as i64;
        if n < room { n } else { room }
    };

    if writesize > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(
                data_bytes.as_ptr(),
                (addr as *mut u8).add(offset as usize),
                writesize as usize,
            );
        }
    }

    Zval::Long(writesize)
}

/// `PHP_FUNCTION(shmop_delete)`.
fn shmop_delete(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = shmop_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(shmid) = with_shmop(&o, |s| s.shmid) else {
        return Zval::Null;
    };

    if unsafe { shmctl(shmid, IPC_RMID, std::ptr::null_mut()) } != 0 {
        warn(vm, "Can't mark segment for deletion (are you the owner?)");
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("shmop", shmop_open(
        php_param!(key: int),
        php_param!(mode: string),
        php_param!(permissions: int),
        php_param!(size: int)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Shmop"))] }]),
    php_function!("shmop", shmop_read(
        php_param!(shmop: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Shmop"))] }]),
        php_param!(offset: int),
        php_param!(size: int)
    ) -> string),
    php_function!("shmop", shmop_close(
        php_param!(shmop: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Shmop"))] }])
    ) -> void; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"as Shmop objects are freed automatically"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("shmop", shmop_size(
        php_param!(shmop: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Shmop"))] }])
    ) -> int),
    php_function!("shmop", shmop_write(
        php_param!(shmop: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Shmop"))] }]),
        php_param!(data: string),
        php_param!(offset: int)
    ) -> int),
    php_function!("shmop", shmop_delete(
        php_param!(shmop: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Shmop"))] }])
    ) -> bool),
];
