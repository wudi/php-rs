//! ext/sysvsem — System V semaphores, matching `ext/sysvsem/sysvsem.c`.

use crate::args::Arguments as CallArgs;
use crate::class::ClassEntry;
use crate::native_leaf;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;

use super::streams::os_error_text;
use super::{BuiltinClass, arg, has_arg};

use libc::{
    EAGAIN, EINTR, GETVAL, IPC_CREAT, IPC_NOWAIT, IPC_RMID, IPC_STAT, SEM_UNDO, SETVAL, c_int,
    c_ushort, key_t, sembuf, semctl, semget, semop,
};
use std::rc::Rc;

// C's fourth semctl argument is a union passed by value.
#[derive(Clone, Copy)]
#[repr(C)]
union Semun {
    val: c_int,
    buf: *mut libc::semid_ds,
}

const SYSVSEM_SEM: c_ushort = 0;
const SYSVSEM_USAGE: c_ushort = 1;
const SYSVSEM_SETVAL: c_ushort = 2;

/// Native payload for `SysvSemaphore` (`sysvsem_sem`).
struct SysvSem {
    key: c_int,
    semid: c_int,
    /// Nested acquire count; `-1` after `sem_remove`.
    count: c_int,
    auto_release: bool,
}

impl Drop for SysvSem {
    fn drop(&mut self) {
        // sysvsem_free_obj: auto-release USAGE (+ nested acquires) unless removed.
        if self.count == -1 || !self.auto_release {
            return;
        }
        let mut sop = [
            sembuf {
                sem_num: SYSVSEM_USAGE,
                sem_op: -1,
                sem_flg: SEM_UNDO as _,
            },
            sembuf {
                sem_num: SYSVSEM_SEM,
                sem_op: 0,
                sem_flg: SEM_UNDO as _,
            },
        ];
        let mut opcount: libc::size_t = 1;
        if self.count != 0 {
            sop[1].sem_op = self.count as libc::c_short;
            opcount = 2;
        }
        unsafe {
            semop(self.semid, sop.as_mut_ptr(), opcount);
        }
    }
}

native_leaf!(
    SysvSem,
    SysvSem {
        key: _,
        semid: _,
        count: _,
        auto_release: _
    }
);

fn create_sem(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(SysvSem {
        key: 0,
        semid: -1,
        count: 0,
        auto_release: true,
    }))
}

pub static SEMAPHORE: BuiltinClass = BuiltinClass {
    name: "sysvsemaphore",
    methods: &[],
    create: Some(create_sem),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct SysvSemaphore, use sem_get() instead"),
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

fn bool_arg(args: &CallArgs, i: usize) -> bool {
    crate::vm::ops::truthy(&arg(args, i))
}

fn key_hex_long(key: i64) -> String {
    format!("{:x}", key as u64)
}

fn key_hex_int(key: c_int) -> String {
    // `%x` with C `int` — unsigned bit pattern of the truncated key.
    format!("{:x}", key as u32)
}

fn sem_obj(args: &CallArgs, i: usize) -> Option<ZObj> {
    match arg(args, i) {
        Zval::Obj(o) => {
            let ok = o.native::<SysvSem, _>(|_| ()).is_some();
            if ok { Some(o) } else { None }
        }
        _ => None,
    }
}

fn sem_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key = long_arg(args, 0);
    let max_acquire = if has_arg(args, 1) {
        long_arg(args, 1)
    } else {
        1
    };
    let perm = if has_arg(args, 2) {
        long_arg(args, 2)
    } else {
        0o666
    };
    let auto_release = if has_arg(args, 3) {
        bool_arg(args, 3)
    } else {
        true
    };

    let semid = unsafe { semget(key as key_t, 3, perm as c_int | IPC_CREAT) };
    if semid == -1 {
        let err = errno();
        warn(
            vm,
            format!(
                "Failed for key 0x{}: {}",
                key_hex_long(key),
                os_error_text(err)
            ),
        );
        return Zval::Bool(false);
    }

    // Wait for SETVAL==0, take SETVAL, bump USAGE (sysvsem.c).
    let mut sop = [
        sembuf {
            sem_num: SYSVSEM_SETVAL,
            sem_op: 0,
            sem_flg: 0,
        },
        sembuf {
            sem_num: SYSVSEM_SETVAL,
            sem_op: 1,
            sem_flg: SEM_UNDO as _,
        },
        sembuf {
            sem_num: SYSVSEM_USAGE,
            sem_op: 1,
            sem_flg: SEM_UNDO as _,
        },
    ];
    loop {
        if unsafe { semop(semid, sop.as_mut_ptr(), 3) } != -1 {
            break;
        }
        if errno() != EINTR {
            let err = errno();
            warn(
                vm,
                format!(
                    "Failed acquiring SYSVSEM_SETVAL for key 0x{}: {}",
                    key_hex_long(key),
                    os_error_text(err)
                ),
            );
            break;
        }
    }

    let count = unsafe { semctl(semid, SYSVSEM_USAGE as c_int, GETVAL) };
    if count == -1 {
        let err = errno();
        warn(
            vm,
            format!(
                "Failed for key 0x{}: {}",
                key_hex_long(key),
                os_error_text(err)
            ),
        );
    }

    if count == 1 {
        let arg = Semun {
            val: max_acquire as c_int,
        };
        if unsafe { semctl(semid, SYSVSEM_SEM as c_int, SETVAL, arg) } == -1 {
            let err = errno();
            warn(
                vm,
                format!(
                    "Failed for key 0x{}: {}",
                    key_hex_long(key),
                    os_error_text(err)
                ),
            );
        }
    }

    // Release SETVAL lock.
    sop[0] = sembuf {
        sem_num: SYSVSEM_SETVAL,
        sem_op: -1,
        sem_flg: SEM_UNDO as _,
    };
    loop {
        if unsafe { semop(semid, sop.as_mut_ptr(), 1) } != -1 {
            break;
        }
        if errno() != EINTR {
            let err = errno();
            warn(
                vm,
                format!(
                    "Failed releasing SYSVSEM_SETVAL for key 0x{}: {}",
                    key_hex_long(key),
                    os_error_text(err)
                ),
            );
            break;
        }
    }

    let Some(ce) = vm.find_class(b"SysvSemaphore") else {
        return Zval::Bool(false);
    };
    let obj = vm.instantiate_raw(&ce);
    obj.native::<SysvSem, _>(|d| {
        d.key = key as c_int;
        d.semid = semid;
        d.count = 0;
        d.auto_release = auto_release;
    });
    Zval::Obj(obj)
}

fn php_sysvsem_semop(vm: &mut Vm, args: &mut CallArgs, acquire: bool) -> Zval {
    let Some(o) = sem_obj(args, 0) else {
        return Zval::Bool(false);
    };
    let nowait = acquire && has_arg(args, 1) && bool_arg(args, 1);

    let Some((key, semid, count)) = o.native::<SysvSem, _>(|d| (d.key, d.semid, d.count)) else {
        return Zval::Bool(false);
    };

    if !acquire && count == 0 {
        warn(
            vm,
            format!(
                "SysV semaphore for key 0x{} is not currently acquired",
                key_hex_int(key)
            ),
        );
        return Zval::Bool(false);
    }

    let mut sop = sembuf {
        sem_num: SYSVSEM_SEM,
        sem_op: if acquire { -1 } else { 1 },
        sem_flg: (SEM_UNDO | if nowait { IPC_NOWAIT } else { 0 }) as _,
    };

    loop {
        if unsafe { semop(semid, &mut sop, 1) } != -1 {
            break;
        }
        let err = errno();
        if err != EINTR {
            if err != EAGAIN {
                warn(
                    vm,
                    format!(
                        "Failed to {} key 0x{}: {}",
                        if acquire { "acquire" } else { "release" },
                        key_hex_int(key),
                        os_error_text(err)
                    ),
                );
            }
            return Zval::Bool(false);
        }
    }

    o.native::<SysvSem, _>(|d| {
        d.count -= if acquire { -1 } else { 1 };
    });
    Zval::Bool(true)
}

fn sem_acquire(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_sysvsem_semop(vm, args, true)
}

fn sem_release(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_sysvsem_semop(vm, args, false)
}

fn sem_remove(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = sem_obj(args, 0) else {
        return Zval::Bool(false);
    };
    let Some((key, semid)) = o.native::<SysvSem, _>(|d| (d.key, d.semid)) else {
        return Zval::Bool(false);
    };

    let mut buf: libc::semid_ds = unsafe { std::mem::zeroed() };
    let un = Semun {
        buf: &mut buf as *mut _,
    };
    if unsafe { semctl(semid, 0, IPC_STAT, un) } < 0 {
        warn(
            vm,
            format!(
                "SysV semaphore for key 0x{} does not (any longer) exist",
                key_hex_int(key)
            ),
        );
        return Zval::Bool(false);
    }

    if unsafe { semctl(semid, 0, IPC_RMID, un) } < 0 {
        let err = errno();
        warn(
            vm,
            format!(
                "Failed for SysV semaphore for key 0x{}: {}",
                key_hex_int(key),
                os_error_text(err)
            ),
        );
        return Zval::Bool(false);
    }

    o.native::<SysvSem, _>(|d| {
        d.count = -1;
    });
    Zval::Bool(true)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("sysvsem", sem_get(
        php_param!(key: int),
        php_param!(max_acquire: int = php_default!(1)),
        php_param!(permissions: int = php_default!(438)),
        php_param!(auto_release: bool = php_default!(true))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvSemaphore"))] }]),
    php_function!("sysvsem", sem_acquire(
        php_param!(semaphore: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvSemaphore"))] }]),
        php_param!(non_blocking: bool = php_default!(false))
    ) -> bool),
    php_function!("sysvsem", sem_release(
        php_param!(semaphore: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvSemaphore"))] }])
    ) -> bool),
    php_function!("sysvsem", sem_remove(
        php_param!(semaphore: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvSemaphore"))] }])
    ) -> bool),
];
