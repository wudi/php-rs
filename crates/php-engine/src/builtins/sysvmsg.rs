//! ext/sysvmsg — System V message queues, matching `ext/sysvmsg/sysvmsg.c`.

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::native_leaf;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::streams::os_error_text;
use super::{BuiltinClass, arg, has_arg};

use libc::{
    IPC_CREAT, IPC_EXCL, IPC_NOWAIT, IPC_RMID, IPC_SET, IPC_STAT, c_int, c_long, c_void, key_t,
    size_t,
};
use std::rc::Rc;

/// PHP's own flag bits (`php_sysvmsg.h`); mapped to kernel flags at receive time.
const PHP_MSG_IPC_NOWAIT: i64 = 1;
const PHP_MSG_NOERROR: i64 = 2;
const PHP_MSG_EXCEPT: i64 = 4;

#[cfg(target_os = "macos")]
const MSG_NOERROR: c_int = 0o10000;

#[cfg(not(target_os = "macos"))]
use libc::MSG_NOERROR;

#[cfg(target_os = "linux")]
use libc::MSG_EXCEPT;

// libc does not expose SysV message-queue APIs on macOS.
#[cfg(target_os = "macos")]
mod ffi {
    use libc::{c_int, c_long, c_void, ipc_perm, key_t, pid_t, size_t, ssize_t, time_t};

    /// Darwin `__msqid_ds_new` under `#pragma pack(4)`.
    #[repr(C, packed(4))]
    pub struct msqid_ds {
        pub msg_perm: ipc_perm,
        _msg_first: i32,
        _msg_last: i32,
        pub msg_cbytes: u64,
        pub msg_qnum: u64,
        pub msg_qbytes: u64,
        pub msg_lspid: pid_t,
        pub msg_lrpid: pid_t,
        pub msg_stime: time_t,
        _msg_pad1: i32,
        pub msg_rtime: time_t,
        _msg_pad2: i32,
        pub msg_ctime: time_t,
        _msg_pad3: i32,
        _msg_pad4: [i32; 4],
    }

    const _: () = assert!(std::mem::size_of::<msqid_ds>() == 116);

    unsafe extern "C" {
        pub fn msgget(key: key_t, msgflg: c_int) -> c_int;
        pub fn msgctl(msqid: c_int, cmd: c_int, buf: *mut msqid_ds) -> c_int;
        pub fn msgsnd(msqid: c_int, msgp: *const c_void, msgsz: size_t, msgflg: c_int) -> c_int;
        pub fn msgrcv(
            msqid: c_int,
            msgp: *mut c_void,
            msgsz: size_t,
            msgtyp: c_long,
            msgflg: c_int,
        ) -> ssize_t;
    }
}

#[cfg(not(target_os = "macos"))]
mod ffi {
    pub use libc::{msgctl, msgget, msgrcv, msgsnd, msqid_ds};
}

/// Native payload for `SysvMessageQueue` (`sysvmsg_queue_t`).
struct SysvMsgQueue {
    key: key_t,
    id: c_int,
}

native_leaf!(SysvMsgQueue, SysvMsgQueue { key: _, id: _ });

fn create_queue(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(SysvMsgQueue { key: 0, id: -1 }))
}

pub static QUEUE: BuiltinClass = BuiltinClass {
    name: "sysvmessagequeue",
    methods: &[],
    create: Some(create_queue),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct SysvMessageQueue, use msg_get_queue() instead"),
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

fn set_ref(args: &CallArgs, i: usize, v: Zval) {
    // ZEND_TRY_ASSIGN_REF_*: only write when the slot is a reference.
    if let Some(Zval::Ref(r)) = args.get(i).as_deref() {
        r.set(v);
    }
}

fn queue_arg(args: &CallArgs, i: usize) -> Option<(ZObj, key_t, c_int)> {
    match arg(args, i) {
        Zval::Obj(o) => {
            let meta = o.native::<SysvMsgQueue, _>(|d| (d.key, d.id))?;
            Some((o, meta.0, meta.1))
        }
        _ => None,
    }
}

/// C `%F`: fixed-point, 6 decimals, no exponent; INF/NAN spelling.
fn format_double_f(d: f64) -> String {
    if d.is_finite() {
        format!("{d:.6}")
    } else if d.is_nan() {
        "NAN".into()
    } else if d > 0.0 {
        "INF".into()
    } else {
        "-INF".into()
    }
}

fn key_hex(key: i64) -> String {
    // ZEND_XLONG_FMT = "%" PRIx64 — lowercase hex of the bit pattern.
    format!("{:x}", key as u64)
}

fn msg_get_queue(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key = long_arg(args, 0);
    let perms = if has_arg(args, 1) {
        long_arg(args, 1)
    } else {
        0o666
    };

    let Some(ce) = vm.find_class(b"SysvMessageQueue") else {
        return Zval::Bool(false);
    };
    // object_init_ex before msgget (sysvmsg.c)
    let obj = vm.instantiate_raw(&ce);

    let key_t = key as key_t;
    let mut id = unsafe { ffi::msgget(key_t, 0) };
    if id < 0 {
        id = unsafe { ffi::msgget(key_t, IPC_CREAT | IPC_EXCL | perms as c_int) };
        if id < 0 {
            let err = errno();
            warn(
                vm,
                format!("Failed for key 0x{}: {}", key_hex(key), os_error_text(err)),
            );
            return Zval::Bool(false);
        }
    }

    obj.native::<SysvMsgQueue, _>(|d| {
        d.key = key_t;
        d.id = id;
    });
    Zval::Obj(obj)
}

fn msg_queue_exists(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key = long_arg(args, 0) as key_t;
    Zval::Bool(unsafe { ffi::msgget(key, 0) } >= 0)
}

fn msg_remove_queue(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, _key, id)) = queue_arg(args, 0) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { ffi::msgctl(id, IPC_RMID, std::ptr::null_mut()) } == 0)
}

fn msg_stat_queue(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, _key, id)) = queue_arg(args, 0) else {
        return Zval::Bool(false);
    };
    let mut stat: ffi::msqid_ds = unsafe { std::mem::zeroed() };
    if unsafe { ffi::msgctl(id, IPC_STAT, &mut stat) } != 0 {
        return Zval::Bool(false);
    }
    let mut out = ZArray::new();
    // Field order matches sysvmsg.c add_assoc_long sequence.
    out.set(
        Key::from_bytes(b"msg_perm.uid"),
        Zval::Long(stat.msg_perm.uid as i64),
    );
    out.set(
        Key::from_bytes(b"msg_perm.gid"),
        Zval::Long(stat.msg_perm.gid as i64),
    );
    out.set(
        Key::from_bytes(b"msg_perm.mode"),
        Zval::Long(stat.msg_perm.mode as i64),
    );
    out.set(
        Key::from_bytes(b"msg_stime"),
        Zval::Long(stat.msg_stime as i64),
    );
    out.set(
        Key::from_bytes(b"msg_rtime"),
        Zval::Long(stat.msg_rtime as i64),
    );
    out.set(
        Key::from_bytes(b"msg_ctime"),
        Zval::Long(stat.msg_ctime as i64),
    );
    out.set(
        Key::from_bytes(b"msg_qnum"),
        Zval::Long(stat.msg_qnum as i64),
    );
    out.set(
        Key::from_bytes(b"msg_qbytes"),
        Zval::Long(stat.msg_qbytes as i64),
    );
    out.set(
        Key::from_bytes(b"msg_lspid"),
        Zval::Long(stat.msg_lspid as i64),
    );
    out.set(
        Key::from_bytes(b"msg_lrpid"),
        Zval::Long(stat.msg_lrpid as i64),
    );
    Zval::arr(out)
}

fn msg_set_queue(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, _key, id)) = queue_arg(args, 0) else {
        return Zval::Bool(false);
    };
    let Zval::Arr(data) = arg(args, 1) else {
        return Zval::Bool(false);
    };

    let mut stat: ffi::msqid_ds = unsafe { std::mem::zeroed() };
    if unsafe { ffi::msgctl(id, IPC_STAT, &mut stat) } != 0 {
        return Zval::Bool(false);
    }

    if let Some(v) = data.query_str(b"msg_perm.uid", Zval::clone) {
        stat.msg_perm.uid = crate::vm::ops::to_long(&v) as _;
    }
    if let Some(v) = data.query_str(b"msg_perm.gid", Zval::clone) {
        stat.msg_perm.gid = crate::vm::ops::to_long(&v) as _;
    }
    if let Some(v) = data.query_str(b"msg_perm.mode", Zval::clone) {
        stat.msg_perm.mode = crate::vm::ops::to_long(&v) as _;
    }
    if let Some(v) = data.query_str(b"msg_qbytes", Zval::clone) {
        stat.msg_qbytes = crate::vm::ops::to_long(&v) as _;
    }

    Zval::Bool(unsafe { ffi::msgctl(id, IPC_SET, &mut stat) } == 0)
}

fn build_msgbuf(mtype: i64, payload: &[u8]) -> Vec<u8> {
    // struct php_msgbuf { zend_long mtype; char mtext[1]; } plus message_len
    // extra bytes; memcpy copies message_len+1 including a trailing NUL.
    let mut buf = vec![0u8; std::mem::size_of::<i64>() + payload.len() + 1];
    buf[..std::mem::size_of::<i64>()].copy_from_slice(&mtype.to_ne_bytes());
    let text = &mut buf[std::mem::size_of::<i64>()..];
    text[..payload.len()].copy_from_slice(payload);
    // text[payload.len()] already 0
    buf
}

fn msg_send(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, _key, id)) = queue_arg(args, 0) else {
        return Zval::Bool(false);
    };
    let msgtype = long_arg(args, 1);
    let message = arg(args, 2);
    let do_serialize = if has_arg(args, 3) {
        bool_arg(args, 3)
    } else {
        true
    };
    let blocking = if has_arg(args, 4) {
        bool_arg(args, 4)
    } else {
        true
    };

    let payload: Vec<u8> = if do_serialize {
        match super::serialize::serialize_value(vm, &message) {
            Some(s) => s.as_bytes().to_vec(),
            None => return Zval::Null, // EG(exception) — RETURN_THROWS
        }
    } else {
        match &message {
            Zval::Str(s) => s.as_bytes().to_vec(),
            Zval::Long(n) => format!("{n}").into_bytes(),
            Zval::Bool(false) => b"0".to_vec(),
            Zval::Bool(true) => b"1".to_vec(),
            Zval::Double(d) => format_double_f(*d).into_bytes(),
            other => {
                vm.arg_type_error(
                    3,
                    &format!(
                        "must be of type string|int|float|bool, {} given",
                        other.value_name()
                    ),
                );
                return Zval::Null;
            }
        }
    };

    let message_len = payload.len();
    let mut buf = build_msgbuf(msgtype, &payload);
    let flags = if blocking { 0 } else { IPC_NOWAIT };
    let result = unsafe {
        ffi::msgsnd(
            id,
            buf.as_mut_ptr() as *const c_void,
            message_len as size_t,
            flags,
        )
    };

    if result == -1 {
        let err = errno();
        warn(vm, format!("msgsnd failed: {}", os_error_text(err)));
        if has_arg(args, 5) {
            set_ref(args, 5, Zval::Long(err as i64));
        }
        Zval::Bool(false)
    } else {
        Zval::Bool(true)
    }
}

fn msg_receive(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, _key, id)) = queue_arg(args, 0) else {
        return Zval::Bool(false);
    };
    let desired = long_arg(args, 1);
    let maxsize = long_arg(args, 3);
    let do_unserialize = if has_arg(args, 5) {
        bool_arg(args, 5)
    } else {
        true
    };
    let flags = if has_arg(args, 6) {
        long_arg(args, 6)
    } else {
        0
    };

    if maxsize <= 0 {
        vm.arg_value_error(4, "must be greater than 0");
        return Zval::Null;
    }

    let mut realflags: c_int = 0;
    if flags != 0 {
        if flags & PHP_MSG_EXCEPT != 0 {
            #[cfg(target_os = "linux")]
            {
                realflags |= MSG_EXCEPT;
            }
            #[cfg(not(target_os = "linux"))]
            {
                warn(vm, "MSG_EXCEPT is not supported on your system");
                return Zval::Bool(false);
            }
        }
        if flags & PHP_MSG_NOERROR != 0 {
            realflags |= MSG_NOERROR;
        }
        if flags & PHP_MSG_IPC_NOWAIT != 0 {
            realflags |= IPC_NOWAIT;
        }
    }

    // safe_emalloc(maxsize, 1, sizeof(php_msgbuf)) with php_msgbuf = long + 1
    let header = std::mem::size_of::<i64>();
    let mut buf = vec![0u8; header + maxsize as usize + 1];
    let result = unsafe {
        ffi::msgrcv(
            id,
            buf.as_mut_ptr() as *mut c_void,
            maxsize as size_t,
            desired as c_long,
            realflags,
        )
    };

    if result >= 0 {
        let mtype = i64::from_ne_bytes(buf[..header].try_into().unwrap());
        set_ref(args, 2, Zval::Long(mtype));
        if has_arg(args, 7) {
            set_ref(args, 7, Zval::Long(0));
        }

        let nbytes = result as usize;
        let text = &buf[header..header + nbytes];
        if do_unserialize {
            let mut u = super::serialize::SeqUnser::new(vm, text);
            match u.value(vm) {
                Some(v) => {
                    u.finish(vm);
                    set_ref(args, 4, v);
                    Zval::Bool(true)
                }
                None => {
                    u.finish(vm);
                    warn(vm, "Message corrupted");
                    set_ref(args, 4, Zval::Bool(false));
                    Zval::Bool(false)
                }
            }
        } else {
            set_ref(args, 4, Zval::Str(ZStr::from_slice(text)));
            Zval::Bool(true)
        }
    } else {
        let err = errno();
        set_ref(args, 2, Zval::Long(0));
        set_ref(args, 4, Zval::Bool(false));
        if has_arg(args, 7) {
            set_ref(args, 7, Zval::Long(err as i64));
        }
        Zval::Bool(false)
    }
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("sysvmsg", msg_get_queue(
        php_param!(key: int),
        php_param!(permissions: int = php_default!(438))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvMessageQueue"))] }]),
    php_function!("sysvmsg", msg_send(
        php_param!(queue: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvMessageQueue"))] }]),
        php_param!(message_type: int),
        php_param!(message: none),
        php_param!(serialize: bool = php_default!(true)),
        php_param!(blocking: bool = php_default!(true)),
        php_param!(&error_code: none = php_default!(null))
    ) -> bool),
    php_function!("sysvmsg", msg_receive(
        php_param!(queue: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvMessageQueue"))] }]),
        php_param!(desired_message_type: int),
        php_param!(&received_message_type: none),
        php_param!(max_message_size: int),
        php_param!(&message: mixed),
        php_param!(unserialize: bool = php_default!(true)),
        php_param!(flags: int = php_default!(0)),
        php_param!(&error_code: none = php_default!(null))
    ) -> bool; line_end: 10),
    php_function!("sysvmsg", msg_remove_queue(
        php_param!(queue: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvMessageQueue"))] }])
    ) -> bool),
    php_function!("sysvmsg", msg_stat_queue(
        php_param!(queue: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvMessageQueue"))] }])
    ) -> (false|array)),
    php_function!("sysvmsg", msg_set_queue(
        php_param!(queue: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"SysvMessageQueue"))] }]),
        php_param!(data: array)
    ) -> bool),
    php_function!("sysvmsg", msg_queue_exists(php_param!(key: int)) -> bool),
];
