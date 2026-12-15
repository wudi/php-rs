//! ext/snmp — procedural API and `SNMP` class over Homebrew net-snmp via
//! `third_party/snmp/php_rs_snmp.c` (logic from php-src `ext/snmp/snmp.c`).

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::cell::Cell;
use std::ffi::{CStr, CString};
use std::net::IpAddr;
use std::os::raw::{c_char, c_int, c_long};
use std::ptr;
use std::rc::Rc;
use std::sync::Once;

use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::args::Arguments as CallArgs;
use crate::array::{ArrayHandle, BoxArray, Key, ZArray};
use crate::class::ClassEntry;
use crate::native_leaf;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::{ZStr, Zval};

const MAX_NAME_LEN: usize = 128;
const SNMP_PORT: u16 = 161;

const CMD_GET: c_int = 1 << 0;
const CMD_GETNEXT: c_int = 1 << 1;
const CMD_SET: c_int = 1 << 2;
const CMD_WALK: c_int = 1 << 3;
const NUMERIC_KEYS: c_int = 1 << 7;
const ORIGINAL_NAMES_AS_KEYS: c_int = 1 << 8;
const USE_SUFFIX_AS_KEYS: c_int = 1 << 9;

const VALUE_LIBRARY: i64 = 0;
const VALUE_PLAIN: i64 = 1;
const VALUE_OBJECT: i64 = 2;

const ERRNO_NOERROR: i64 = 0;
const ERRNO_GENERIC: i64 = 1 << 1;
const ERRNO_TIMEOUT: i64 = 1 << 2;
const ERRNO_ERROR_IN_REPLY: i64 = 1 << 3;
const ERRNO_OID_NOT_INCREASING: i64 = 1 << 4;
const ERRNO_OID_PARSING_ERROR: i64 = 1 << 5;
const ERRNO_MULTIPLE_SET_QUERIES: i64 = 1 << 6;

const VERSION_1: i64 = 0;
const VERSION_2C: i64 = 1;
const VERSION_3: i64 = 3;

const RES_FALSE: c_int = 0;
const RES_TRUE: c_int = 1;
const RES_SCALAR: c_int = 2;
const RES_ARRAY_PUSH: c_int = 3;
const RES_ARRAY_ASSOC: c_int = 4;

const VAL_NULL: c_int = 0;
const VAL_STR: c_int = 1;
const VAL_OBJECT: c_int = 2;

const OID_OUTPUT_SUFFIX: i64 = 1;
const OID_OUTPUT_MODULE: i64 = 2;
const OID_OUTPUT_FULL: i64 = 3;
const OID_OUTPUT_NUMERIC: i64 = 4;
const OID_OUTPUT_UCD: i64 = 5;
const OID_OUTPUT_NONE: i64 = 6;

#[repr(C)]
struct PhpRsSnmpSession {
    _private: [u8; 0],
}

#[repr(C)]
struct PhpRsSnmpVar {
    oid: *mut c_char,
    type_: c_char,
    value: *mut c_char,
    name: [u64; 128],
    name_length: usize,
}

#[repr(C)]
struct PhpRsSnmpQuery {
    count: c_int,
    offset: c_int,
    step: c_int,
    non_reps: c_long,
    max_reps: c_long,
    valueretrieval: c_int,
    array_output: c_int,
    oid_increasing_check: c_int,
    vars: *mut PhpRsSnmpVar,
}

#[repr(C)]
struct PhpRsSnmpValue {
    asn_type: c_int,
    kind: c_int,
    bytes: *const c_char,
    len: usize,
}

type WarnFn = Option<unsafe extern "C" fn(*mut std::ffi::c_void, *const c_char)>;
type ErrnoFn = Option<unsafe extern "C" fn(*mut std::ffi::c_void, c_int, *const c_char)>;
type ResultFn = Option<
    unsafe extern "C" fn(*mut std::ffi::c_void, c_int, *const c_char, *const PhpRsSnmpValue),
>;

unsafe extern "C" {
    fn php_rs_snmp_module_init();
    fn php_rs_snmp_lib_version() -> *const c_char;
    fn php_rs_snmp_ds_get_quick_print() -> c_int;
    fn php_rs_snmp_ds_set_quick_print(v: c_int);
    fn php_rs_snmp_ds_get_enum_print() -> c_int;
    fn php_rs_snmp_ds_set_enum_print(v: c_int);
    fn php_rs_snmp_ds_get_oid_output_format() -> c_int;
    fn php_rs_snmp_ds_set_oid_output_format(v: c_int);
    fn php_rs_snmp_session_alloc() -> *mut PhpRsSnmpSession;
    fn php_rs_snmp_session_free(session: *mut *mut PhpRsSnmpSession);
    fn php_rs_snmp_session_configure(
        session: *mut PhpRsSnmpSession,
        version: c_long,
        peername: *const c_char,
        community: *const c_char,
        community_len: usize,
        is_v3: c_int,
        timeout: c_long,
        retries: c_long,
    );
    fn php_rs_snmp_session_peername(session: *const PhpRsSnmpSession) -> *const c_char;
    fn php_rs_snmp_session_timeout(session: *const PhpRsSnmpSession) -> c_long;
    fn php_rs_snmp_session_retries(session: *const PhpRsSnmpSession) -> c_long;
    fn php_rs_snmp_session_set_security(
        session: *mut PhpRsSnmpSession,
        sec_level: *const c_char,
        auth_protocol: *const c_char,
        auth_passphrase: *const c_char,
        priv_protocol: *const c_char,
        priv_passphrase: *const c_char,
        context_name: *const c_char,
        context_engine_id: *const c_char,
        auth_protocol_argnum: u32,
        warn: WarnFn,
        warn_ctx: *mut std::ffi::c_void,
    ) -> c_int;
    fn php_rs_snmp_parse_oid_str(var: *mut PhpRsSnmpVar, is_walk: c_int) -> c_int;
    fn php_rs_snmp_internal(
        session: *mut PhpRsSnmpSession,
        st: c_int,
        query: *mut PhpRsSnmpQuery,
        warn: WarnFn,
        errno_cb: ErrnoFn,
        result_cb: ResultFn,
        ctx: *mut std::ffi::c_void,
    ) -> c_int;
    fn php_rs_snmp_read_mib(
        filename: *const c_char,
        errbuf: *mut c_char,
        errbuf_len: usize,
    ) -> c_int;
}

static INIT: Once = Once::new();

fn ensure_init() {
    INIT.call_once(|| unsafe { php_rs_snmp_module_init() });
}

pub fn lib_version() -> String {
    ensure_init();
    unsafe {
        let p = php_rs_snmp_lib_version();
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

#[derive(Default)]
pub struct SnmpState {
    pub valueretrieval: Cell<i64>,
}

pub struct SnmpObject {
    session: Cell<*mut PhpRsSnmpSession>,
    max_oids: Cell<i64>,
    valueretrieval: Cell<i64>,
    quick_print: Cell<i32>,
    enum_print: Cell<i32>,
    oid_output_format: Cell<i32>,
    snmp_errno: Cell<i64>,
    oid_increasing_check: Cell<bool>,
    exceptions_enabled: Cell<i64>,
    snmp_errstr: Cell<[u8; 256]>,
    context_name: Cell<Option<CString>>,
}

impl Default for SnmpObject {
    fn default() -> Self {
        Self {
            session: Cell::new(ptr::null_mut()),
            max_oids: Cell::new(0),
            valueretrieval: Cell::new(VALUE_LIBRARY),
            quick_print: Cell::new(0),
            enum_print: Cell::new(0),
            oid_output_format: Cell::new(OID_OUTPUT_MODULE as i32),
            snmp_errno: Cell::new(0),
            oid_increasing_check: Cell::new(true),
            exceptions_enabled: Cell::new(0),
            snmp_errstr: Cell::new([0; 256]),
            context_name: Cell::new(None),
        }
    }
}

impl Drop for SnmpObject {
    fn drop(&mut self) {
        let mut s = self.session.get();
        if !s.is_null() {
            unsafe { php_rs_snmp_session_free(&mut s) };
            self.session.set(ptr::null_mut());
        }
    }
}

native_leaf!(
    SnmpObject,
    SnmpObject {
        session: _,
        max_oids: _,
        valueretrieval: _,
        quick_print: _,
        enum_print: _,
        oid_output_format: _,
        snmp_errno: _,
        oid_increasing_check: _,
        exceptions_enabled: _,
        snmp_errstr: _,
        context_name: _,
    }
);

fn create(_vm: &mut Vm, _: &Rc<ClassEntry>) -> Extra {
    ensure_init();
    Extra::Native(Box::new(SnmpObject::default()))
}

fn with_snmp<R>(o: &ZObj, f: impl FnOnce(&SnmpObject) -> R) -> Option<R> {
    o.native(|d: &mut SnmpObject| f(d))
}

fn with_snmp_mut<R>(o: &ZObj, f: impl FnOnce(&mut SnmpObject) -> R) -> Option<R> {
    o.native(|d: &mut SnmpObject| f(d))
}

/// Silent scalar conversion (no object/`__toString` path).
fn zval_bytes(v: &Zval) -> Option<Vec<u8>> {
    match v.deref() {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        Zval::Null | Zval::Undef => Some(Vec::new()),
        Zval::Long(i) => Some(i.to_string().into_bytes()),
        Zval::Bool(true) => Some(b"1".to_vec()),
        Zval::Bool(false) => Some(Vec::new()),
        Zval::Double(d) => Some(crate::vm::fmt::format_double_prec(d, 14).into_bytes()),
        Zval::Arr(_) => Some(b"Array".to_vec()),
        _ => None,
    }
}

/// `zval_try_get_string` — objects without `__toString` raise Error.
fn zval_try_bytes(vm: &mut Vm, v: &Zval) -> Option<Vec<u8>> {
    vm.to_zstr(v).map(|s| s.as_bytes().to_vec())
}

fn arg_bytes(args: &CallArgs, i: usize) -> Option<Vec<u8>> {
    if !has_arg(args, i) {
        return None;
    }
    zval_bytes(&arg(args, i))
}

fn arg_cstr(args: &CallArgs, i: usize) -> Option<CString> {
    let b = arg_bytes(args, i)?;
    CString::new(b).ok()
}

fn free_session(mut session: *mut PhpRsSnmpSession) {
    if !session.is_null() {
        unsafe { php_rs_snmp_session_free(&mut session) };
    }
}

fn set_errstr(obj: &SnmpObject, msg: &str) {
    let mut buf = [0u8; 256];
    let bytes = msg.as_bytes();
    let n = bytes.len().min(255);
    buf[..n].copy_from_slice(&bytes[..n]);
    obj.snmp_errstr.set(buf);
}

fn snmp_error(vm: &mut Vm, obj: Option<&SnmpObject>, err_type: i64, msg: &str) {
    if let Some(o) = obj {
        o.snmp_errno.set(err_type);
        if err_type == ERRNO_NOERROR {
            o.snmp_errstr.set([0; 256]);
            return;
        }
        set_errstr(o, msg);
        if o.exceptions_enabled.get() & err_type != 0 {
            let ex = vm.new_exception(b"SNMPException", msg.as_bytes(), err_type);
            vm.throw(ex);
            return;
        }
    } else if err_type == ERRNO_NOERROR {
        return;
    }
    if vm.exception.is_none() {
        vm.warn(format!("{}(): {msg}", vm.current_function_name()));
    }
}

fn value_to_zval(vm: &mut Vm, v: &PhpRsSnmpValue) -> Zval {
    let inner = match v.kind {
        VAL_NULL => Zval::Null,
        _ => {
            if v.bytes.is_null() {
                Zval::Str(ZStr::from(""))
            } else {
                let slice = unsafe { std::slice::from_raw_parts(v.bytes.cast::<u8>(), v.len) };
                Zval::Str(ZStr::from_slice(slice))
            }
        }
    };
    if v.kind == VAL_OBJECT {
        let o = vm.new_stdclass();
        let mut d = ZArray::new();
        d.set(Key::from("type"), Zval::Long(v.asn_type as i64));
        d.set(Key::from("value"), inner);
        *o.dyn_props.borrow_mut() = Some(BoxArray::new(d));
        Zval::Obj(o)
    } else {
        inner
    }
}

struct CbCtx {
    // Vm carries a lifetime; callbacks only need an opaque pointer for the
    // duration of php_rs_snmp_internal.
    vm: *mut std::ffi::c_void,
    /// When set, errno/errstr go on the SNMP object.
    has_object: bool,
    object: *const SnmpObject,
    result: Zval,
    have_array: bool,
}

unsafe extern "C" fn warn_cb(ctx: *mut std::ffi::c_void, msg: *const c_char) {
    unsafe {
        let ctx = &mut *(ctx as *mut CbCtx);
        let vm = &mut *ctx.vm.cast::<Vm<'_>>();
        let m = if msg.is_null() {
            String::new()
        } else {
            CStr::from_ptr(msg).to_string_lossy().into_owned()
        };
        vm.warn(format!("{}(): {m}", vm.current_function_name()));
    }
}

unsafe extern "C" fn errno_cb(ctx: *mut std::ffi::c_void, err_type: c_int, msg: *const c_char) {
    unsafe {
        let ctx = &mut *(ctx as *mut CbCtx);
        let vm = &mut *ctx.vm.cast::<Vm<'_>>();
        let m = if msg.is_null() {
            String::new()
        } else {
            CStr::from_ptr(msg).to_string_lossy().into_owned()
        };
        let obj = if ctx.has_object {
            Some(&*ctx.object)
        } else {
            None
        };
        snmp_error(vm, obj, err_type as i64, &m);
    }
}

unsafe extern "C" fn result_cb(
    ctx: *mut std::ffi::c_void,
    kind: c_int,
    key: *const c_char,
    value: *const PhpRsSnmpValue,
) {
    unsafe {
        let ctx = &mut *(ctx as *mut CbCtx);
        let vm = &mut *ctx.vm.cast::<Vm<'_>>();
        match kind {
            RES_FALSE => {
                ctx.result = Zval::Bool(false);
                ctx.have_array = false;
            }
            RES_TRUE => {
                ctx.result = Zval::Bool(true);
            }
            RES_SCALAR => {
                if !value.is_null() {
                    ctx.result = value_to_zval(vm, &*value);
                }
            }
            RES_ARRAY_PUSH => {
                if !ctx.have_array {
                    ctx.result = Zval::arr(ZArray::new());
                    ctx.have_array = true;
                }
                if let Zval::Arr(ref mut a) = ctx.result
                    && !value.is_null()
                {
                    ArrayHandle::make_mut(a).push(value_to_zval(vm, &*value));
                }
            }
            RES_ARRAY_ASSOC => {
                if !ctx.have_array {
                    ctx.result = Zval::arr(ZArray::new());
                    ctx.have_array = true;
                }
                if let Zval::Arr(ref mut a) = ctx.result {
                    let k = if key.is_null() {
                        Vec::new()
                    } else {
                        CStr::from_ptr(key).to_bytes().to_vec()
                    };
                    if !value.is_null() {
                        ArrayHandle::make_mut(a)
                            .set(Key::Str(ZStr::from_slice(&k)), value_to_zval(vm, &*value));
                    }
                }
            }
            _ => {}
        }
    }
}

struct OwnedQuery {
    oids: Vec<CString>,
    types: Vec<u8>,
    values: Vec<CString>,
    vars: Vec<PhpRsSnmpVar>,
}

fn array_value_try_bytes(vm: &mut Vm, a: &ArrayHandle) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    for (_k, v) in a.iter() {
        let owned = v.deref();
        out.push(zval_try_bytes(vm, &owned)?);
    }
    Some(out)
}

fn parse_oid_args(
    vm: &mut Vm,
    st: c_int,
    obj: Option<&SnmpObject>,
    oid: &Zval,
    ty: Option<&Zval>,
    val: Option<&Zval>,
) -> Option<OwnedQuery> {
    let mut q = OwnedQuery {
        oids: Vec::new(),
        types: Vec::new(),
        values: Vec::new(),
        vars: Vec::new(),
    };
    let is_set = st & CMD_SET != 0;
    let is_walk = st & CMD_WALK != 0;

    match oid.deref() {
        Zval::Str(s) => {
            let oid_c = CString::new(s.as_bytes().to_vec()).ok()?;
            if is_set {
                let t = ty?;
                let v = val?;
                if matches!(t.deref(), Zval::Arr(_)) {
                    vm.type_error("Type must be of type string when object ID is a string");
                    return None;
                }
                if matches!(v.deref(), Zval::Arr(_)) {
                    vm.type_error("Value must be of type string when object ID is a string");
                    return None;
                }
                let tb = zval_try_bytes(vm, t)?;
                if tb.len() != 1 {
                    vm.value_error("Type must be a single character");
                    return None;
                }
                let vb = zval_try_bytes(vm, v)?;
                let vc = CString::new(vb).ok()?;
                q.types.push(tb[0]);
                q.values.push(vc);
            }
            q.oids.push(oid_c);
        }
        Zval::Arr(a) => {
            if a.is_empty() {
                vm.value_error("Array of object IDs must not be empty");
                return None;
            }
            let type_list: Option<Vec<Vec<u8>>> = if is_set {
                match ty.map(|t| t.deref()) {
                    Some(Zval::Str(s)) => Some(vec![s.as_bytes().to_vec(); a.len()]),
                    Some(Zval::Arr(ta)) => array_value_try_bytes(vm, &ta),
                    _ => None,
                }
            } else {
                None
            };
            if is_set && type_list.is_none() && vm.exception.is_some() {
                return None;
            }
            let value_list: Option<Vec<Vec<u8>>> = if is_set {
                match val.map(|t| t.deref()) {
                    Some(Zval::Str(s)) => Some(vec![s.as_bytes().to_vec(); a.len()]),
                    Some(Zval::Arr(va)) => array_value_try_bytes(vm, &va),
                    _ => None,
                }
            } else {
                None
            };
            if is_set && value_list.is_none() && vm.exception.is_some() {
                return None;
            }
            let mut ti = 0usize;
            let mut vi = 0usize;
            for (_k, ov) in a.iter() {
                let owned = ov.deref();
                let ob = zval_try_bytes(vm, &owned)?;
                let oc = CString::new(ob.clone()).ok()?;
                if is_set {
                    let list = type_list.as_ref()?;
                    if ti >= list.len() {
                        vm.warn(format!(
                            "{}(): '{}': no type set",
                            vm.current_function_name(),
                            String::from_utf8_lossy(&ob)
                        ));
                        return None;
                    }
                    let tb = &list[ti];
                    ti += 1;
                    if tb.len() != 1 {
                        vm.value_error("Type must be a single character");
                        return None;
                    }
                    let vlist = value_list.as_ref()?;
                    if vi >= vlist.len() {
                        vm.warn(format!(
                            "{}(): '{}': no value set",
                            vm.current_function_name(),
                            String::from_utf8_lossy(&ob)
                        ));
                        return None;
                    }
                    let vb = vlist[vi].clone();
                    vi += 1;
                    let vc = CString::new(vb).ok()?;
                    q.types.push(tb[0]);
                    q.values.push(vc);
                }
                q.oids.push(oc);
            }
        }
        _ => return None,
    }

    if is_walk && q.oids.len() > 1 {
        snmp_error(
            vm,
            obj,
            ERRNO_OID_PARSING_ERROR,
            "Multi OID walks are not supported!",
        );
        return None;
    }

    for i in 0..q.oids.len() {
        let mut var = PhpRsSnmpVar {
            oid: q.oids[i].as_ptr() as *mut c_char,
            type_: if is_set { q.types[i] as c_char } else { 0 },
            value: if is_set {
                q.values[i].as_ptr() as *mut c_char
            } else {
                ptr::null_mut()
            },
            name: [0; 128],
            name_length: 0,
        };
        let ok = unsafe { php_rs_snmp_parse_oid_str(&mut var, if is_walk { 1 } else { 0 }) };
        if ok == 0 {
            let msg = format!("Invalid object identifier: {}", q.oids[i].to_string_lossy());
            snmp_error(vm, obj, ERRNO_OID_PARSING_ERROR, &msg);
            return None;
        }
        q.vars.push(var);
    }
    Some(q)
}

fn session_init(
    vm: &mut Vm,
    version: i64,
    hostname: &[u8],
    community: &[u8],
    timeout: i64,
    retries: i64,
    timeout_argument_offset: i32,
) -> Option<*mut PhpRsSnmpSession> {
    ensure_init();
    let arg_off = usize::from(vm.this().is_some());
    let host_arg = 1 + arg_off;
    let comm_arg = 2 + arg_off;
    if hostname.contains(&0) {
        vm.arg_value_error(host_arg, "must not contain any null bytes");
        return None;
    }
    if hostname.len() >= MAX_NAME_LEN {
        vm.arg_value_error(
            host_arg,
            &format!("length must be lower than {MAX_NAME_LEN}"),
        );
        return None;
    }
    if community.contains(&0) {
        vm.arg_value_error(comm_arg, "must not contain any null bytes");
        return None;
    }
    if community.is_empty() {
        vm.arg_value_error(comm_arg, "must not be empty");
        return None;
    }
    if timeout_argument_offset != -1 {
        if timeout < -1 {
            vm.arg_value_error(
                timeout_argument_offset as usize,
                &format!("must be between -1 and {}", i64::MAX),
            );
            return None;
        }
        if retries < -1 || retries > i32::MAX as i64 {
            vm.arg_value_error(
                (timeout_argument_offset + 1) as usize,
                &format!("must be between -1 and {}", i32::MAX),
            );
            return None;
        }
    }

    let mut remote_port = SNMP_PORT;
    let mut force_ipv6 = false;
    let host_owned: Vec<u8>;

    if hostname.first() == Some(&b'[') {
        force_ipv6 = true;
        let inner = &hostname[1..];
        if let Some(end) = inner.iter().position(|&b| b == b']') {
            let host = &inner[..end];
            let rest = &inner[end + 1..];
            if rest.first() == Some(&b':') {
                let s = String::from_utf8_lossy(&rest[1..]);
                let tmp_port: i32 = s.parse().unwrap_or(-1);
                if tmp_port < 0 || tmp_port > u16::MAX as i32 {
                    vm.arg_value_error(
                        host_arg,
                        &format!("remote port must be between 0 and {}", u16::MAX),
                    );
                    return None;
                }
                remote_port = tmp_port as u16;
            }
            host_owned = host.to_vec();
        } else {
            vm.warn(format!(
                "{}(): Malformed IPv6 address, closing square bracket missing",
                vm.current_function_name()
            ));
            return None;
        }
    } else if let Some(colon) = hostname.iter().position(|&b| b == b':') {
        let host = &hostname[..colon];
        let s = String::from_utf8_lossy(&hostname[colon + 1..]);
        let tmp_port: i32 = s.parse().unwrap_or(-1);
        if tmp_port < 0 || tmp_port > u16::MAX as i32 {
            vm.arg_value_error(
                host_arg,
                &format!("remote port must be between 0 and {}", u16::MAX),
            );
            return None;
        }
        remote_port = tmp_port as u16;
        host_owned = host.to_vec();
    } else {
        host_owned = hostname.to_vec();
    }

    let addrs = crate::net::resolve_typed(&host_owned, remote_port, libc::SOCK_DGRAM);
    if addrs.is_empty() {
        vm.warn(format!(
            "{}(): {}",
            vm.current_function_name(),
            crate::net::resolve_error(&host_owned)
        ));
        return None;
    }

    let mut peername = String::new();
    for addr in &addrs {
        if force_ipv6 {
            if let IpAddr::V6(v6) = addr.ip() {
                peername = format!("udp6:[{v6}]");
                break;
            }
            continue;
        }
        match addr.ip() {
            IpAddr::V6(v6) => {
                peername = format!("udp6:[{v6}]");
                break;
            }
            IpAddr::V4(v4) => {
                peername = format!("{v4}");
                break;
            }
        }
    }
    if peername.is_empty() {
        vm.warn(format!(
            "{}(): Unknown failure while resolving '{}'",
            vm.current_function_name(),
            String::from_utf8_lossy(hostname)
        ));
        return None;
    }
    if remote_port != SNMP_PORT {
        peername.push_str(&format!(":{remote_port}"));
    }

    let session = unsafe { php_rs_snmp_session_alloc() };
    if session.is_null() {
        return None;
    }
    let peer_c = CString::new(peername).ok()?;
    let comm_c = CString::new(community.to_vec()).ok()?;
    unsafe {
        php_rs_snmp_session_configure(
            session,
            version as c_long,
            peer_c.as_ptr(),
            comm_c.as_ptr(),
            community.len(),
            if version == VERSION_3 { 1 } else { 0 },
            timeout as c_long,
            retries as c_long,
        );
    }
    Some(session)
}

struct WarnBox {
    msg: Option<String>,
}

unsafe extern "C" fn security_warn_cb(ctx: *mut std::ffi::c_void, msg: *const c_char) {
    unsafe {
        let b = &mut *(ctx as *mut WarnBox);
        if !msg.is_null() {
            b.msg = Some(CStr::from_ptr(msg).to_string_lossy().into_owned());
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "The fields mirror the Net-SNMP session security parameters"
)]
fn set_security(
    vm: &mut Vm,
    session: *mut PhpRsSnmpSession,
    level: &CString,
    auth_protocol: Option<&CString>,
    auth_passphrase: Option<&CString>,
    priv_protocol: Option<&CString>,
    priv_passphrase: Option<&CString>,
    context_name: Option<&CString>,
    context_engine_id: Option<&CString>,
    auth_protocol_argnum: u32,
) -> bool {
    let mut box_ = WarnBox { msg: None };
    let rc = unsafe {
        php_rs_snmp_session_set_security(
            session,
            level.as_ptr(),
            auth_protocol.map(|c| c.as_ptr()).unwrap_or(ptr::null()),
            auth_passphrase.map(|c| c.as_ptr()).unwrap_or(ptr::null()),
            priv_protocol.map(|c| c.as_ptr()).unwrap_or(ptr::null()),
            priv_passphrase.map(|c| c.as_ptr()).unwrap_or(ptr::null()),
            context_name.map(|c| c.as_ptr()).unwrap_or(ptr::null()),
            context_engine_id.map(|c| c.as_ptr()).unwrap_or(ptr::null()),
            auth_protocol_argnum,
            Some(security_warn_cb),
            &mut box_ as *mut _ as *mut std::ffi::c_void,
        )
    };
    match rc {
        0 => true,
        1 => {
            vm.value_error(
                "Security level must be one of \"noAuthNoPriv\", \"authNoPriv\", or \"authPriv\"",
            );
            false
        }
        2 => {
            vm.value_error("Authentication protocol must be \"SHA\" or \"MD5\"");
            false
        }
        3 => {
            vm.arg_value_error(
                auth_protocol_argnum as usize,
                "cannot be null when security level is \"authNoPriv\" or \"authPriv\"",
            );
            false
        }
        4 => {
            vm.arg_value_error(
                (auth_protocol_argnum + 1) as usize,
                "cannot be null when security level is \"authNoPriv\" or \"authPriv\"",
            );
            false
        }
        5 => {
            vm.value_error("Security protocol must be one of \"DES\", \"AES128\", or \"AES\"");
            false
        }
        6 => {
            vm.arg_value_error(
                (auth_protocol_argnum + 2) as usize,
                "cannot be null when security level is \"authPriv\"",
            );
            false
        }
        7 => {
            vm.arg_value_error(
                (auth_protocol_argnum + 3) as usize,
                "cannot be null when security level is \"authPriv\"",
            );
            false
        }
        _ => {
            if let Some(m) = box_.msg.take() {
                vm.warn(format!("{}(): {m}", vm.current_function_name()));
            }
            false
        }
    }
}

fn opt_security_arg(vm: &Vm, args: &CallArgs, i: usize) -> Option<CString> {
    // ZPP `"S|SSSSSS"`: omitted optionals stay NULL. Argument preparation fills `""`
    // into CallArgs, so gate on the frame's actual passed argc.
    let passed = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if i >= passed {
        return None;
    }
    match arg(args, i).deref() {
        Zval::Null => None,
        other => zval_bytes(&other).and_then(|b| CString::new(b).ok()),
    }
}

fn php_snmp(vm: &mut Vm, args: &mut CallArgs, mut st: c_int, version: i64) -> Zval {
    ensure_init();
    let this = this_obj(vm);
    let session_less = this.is_none();

    let mut timeout = -1i64;
    let mut retries = -1i64;
    let mut max_repetitions = -1i64;
    let mut non_repeaters = 0i64;
    let mut timeout_argument_offset = -1i32;

    let (hostname, community, security, oid, ty, val) = if session_less {
        if version == VERSION_3 {
            if st & CMD_SET != 0 {
                timeout_argument_offset = 11;
                if has_arg(args, 10) {
                    timeout = to_long(&arg(args, 10));
                }
                if has_arg(args, 11) {
                    retries = to_long(&arg(args, 11));
                }
                (
                    arg_bytes(args, 0),
                    arg_bytes(args, 1),
                    Some((
                        arg_bytes(args, 2),
                        arg_bytes(args, 3),
                        arg_bytes(args, 4),
                        arg_bytes(args, 5),
                        arg_bytes(args, 6),
                    )),
                    Some(arg(args, 7)),
                    Some(arg(args, 8)),
                    Some(arg(args, 9)),
                )
            } else {
                timeout_argument_offset = 9;
                if has_arg(args, 8) {
                    timeout = to_long(&arg(args, 8));
                }
                if has_arg(args, 9) {
                    retries = to_long(&arg(args, 9));
                }
                (
                    arg_bytes(args, 0),
                    arg_bytes(args, 1),
                    Some((
                        arg_bytes(args, 2),
                        arg_bytes(args, 3),
                        arg_bytes(args, 4),
                        arg_bytes(args, 5),
                        arg_bytes(args, 6),
                    )),
                    Some(arg(args, 7)),
                    None,
                    None,
                )
            }
        } else if st & CMD_SET != 0 {
            timeout_argument_offset = 6;
            if has_arg(args, 5) {
                timeout = to_long(&arg(args, 5));
            }
            if has_arg(args, 6) {
                retries = to_long(&arg(args, 6));
            }
            (
                arg_bytes(args, 0),
                arg_bytes(args, 1),
                None,
                Some(arg(args, 2)),
                Some(arg(args, 3)),
                Some(arg(args, 4)),
            )
        } else {
            timeout_argument_offset = 4;
            if has_arg(args, 3) {
                timeout = to_long(&arg(args, 3));
            }
            if has_arg(args, 4) {
                retries = to_long(&arg(args, 4));
            }
            (
                arg_bytes(args, 0),
                arg_bytes(args, 1),
                None,
                Some(arg(args, 2)),
                None,
                None,
            )
        }
    } else if st & CMD_SET != 0 {
        (
            None,
            None,
            None,
            Some(arg(args, 0)),
            Some(arg(args, 1)),
            Some(arg(args, 2)),
        )
    } else if st & CMD_WALK != 0 {
        // php-src initializes non_repeaters to 0. The declared default of -1 is not
        // applied by Zend ZPP; materializing it makes net-snmp reject the PDU.
        let passed = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
        if passed > 1 && truthy(&arg(args, 1)) {
            st |= USE_SUFFIX_AS_KEYS;
        }
        if passed > 2 {
            max_repetitions = to_long(&arg(args, 2));
        }
        if passed > 3 {
            non_repeaters = to_long(&arg(args, 3));
        }
        (None, None, None, Some(arg(args, 0)), None, None)
    } else if st & CMD_GET != 0 {
        if has_arg(args, 1) && truthy(&arg(args, 1)) {
            st |= ORIGINAL_NAMES_AS_KEYS;
        }
        (None, None, None, Some(arg(args, 0)), None, None)
    } else {
        (None, None, None, Some(arg(args, 0)), None, None)
    };

    let Some(oid_z) = oid else {
        return Zval::Bool(false);
    };

    // Snapshot object fields we need before mutable borrows for query.
    let (obj_session, obj_max_oids, obj_valret, obj_oid_inc, obj_enum, obj_quick, obj_oidfmt) =
        if let Some(ref o) = this {
            match with_snmp(o, |d| {
                (
                    d.session.get(),
                    d.max_oids.get(),
                    d.valueretrieval.get(),
                    d.oid_increasing_check.get(),
                    d.enum_print.get(),
                    d.quick_print.get(),
                    d.oid_output_format.get(),
                )
            }) {
                Some(t) => t,
                None => return Zval::Bool(false),
            }
        } else {
            (
                ptr::null_mut(),
                0,
                vm.ext.snmp_mut().valueretrieval.get(),
                true,
                0,
                0,
                0,
            )
        };

    // For errno callbacks we need a stable SnmpObject pointer. Re-borrow after parse.
    let mut owned = {
        let obj_ref = this
            .as_ref()
            .and_then(|o| with_snmp(o, |d| d as *const SnmpObject));
        let obj = obj_ref.map(|p| unsafe { &*p });
        let Some(owned) = parse_oid_args(vm, st, obj, &oid_z, ty.as_ref(), val.as_ref()) else {
            return Zval::Bool(false);
        };
        owned
    };

    let mut session_owned = false;
    let mut saved_enum = 0;
    let mut saved_quick = 0;
    let mut saved_oidfmt = 0;
    let mut valueretrieval = vm.ext.snmp_mut().valueretrieval.get();
    let mut oid_increasing_check = true;
    let mut step = owned.vars.len() as c_int;

    let session = if session_less {
        let (Some(hn), Some(comm)) = (hostname, community) else {
            return Zval::Bool(false);
        };
        let Some(s) = session_init(
            vm,
            version,
            &hn,
            &comm,
            timeout,
            retries,
            timeout_argument_offset,
        ) else {
            return Zval::Bool(false);
        };
        session_owned = true;
        if version == VERSION_3
            && let Some((level, auth_p, auth_pass, priv_p, priv_pass)) = security
        {
            let level_c = CString::new(level.unwrap_or_default()).unwrap_or_default();
            let auth_p_c = auth_p.and_then(|b| CString::new(b).ok());
            let auth_pass_c = auth_pass.and_then(|b| CString::new(b).ok());
            let priv_p_c = priv_p.and_then(|b| CString::new(b).ok());
            let priv_pass_c = priv_pass.and_then(|b| CString::new(b).ok());
            let ok = set_security(
                vm,
                s,
                &level_c,
                auth_p_c.as_ref(),
                auth_pass_c.as_ref(),
                priv_p_c.as_ref(),
                priv_pass_c.as_ref(),
                None,
                None,
                4,
            );
            if !ok {
                free_session(s);
                return Zval::Bool(false);
            }
        }
        s
    } else {
        let session = obj_session;
        if session.is_null() {
            vm.plain_error("Invalid or uninitialized SNMP object");
            return Zval::Undef;
        }
        if obj_max_oids > 0 {
            step = obj_max_oids as c_int;
            if max_repetitions < 0 {
                max_repetitions = obj_max_oids;
            }
        }
        oid_increasing_check = obj_oid_inc;
        valueretrieval = obj_valret;
        unsafe {
            saved_enum = php_rs_snmp_ds_get_enum_print();
            php_rs_snmp_ds_set_enum_print(obj_enum);
            saved_quick = php_rs_snmp_ds_get_quick_print();
            php_rs_snmp_ds_set_quick_print(obj_quick);
            saved_oidfmt = php_rs_snmp_ds_get_oid_output_format();
            php_rs_snmp_ds_set_oid_output_format(obj_oidfmt);
        }
        session
    };

    if max_repetitions < 0 {
        max_repetitions = 20;
    }

    let mut array_output = 0;
    if st & CMD_WALK != 0 || (matches!(oid_z.deref(), Zval::Arr(_)) && st & CMD_SET == 0) {
        array_output = 1;
    }

    let mut query = PhpRsSnmpQuery {
        count: owned.vars.len() as c_int,
        offset: 0,
        step,
        non_reps: non_repeaters as c_long,
        max_reps: max_repetitions as c_long,
        valueretrieval: valueretrieval as c_int,
        array_output,
        oid_increasing_check: if oid_increasing_check { 1 } else { 0 },
        vars: owned.vars.as_mut_ptr(),
    };

    let obj_ptr = this
        .as_ref()
        .and_then(|o| with_snmp(o, |d| d as *const SnmpObject));

    let mut cb = CbCtx {
        vm: vm as *mut Vm<'_> as *mut std::ffi::c_void,
        has_object: obj_ptr.is_some(),
        object: obj_ptr.unwrap_or(ptr::null()),
        result: Zval::Bool(false),
        have_array: false,
    };

    let ok = unsafe {
        php_rs_snmp_internal(
            session,
            st,
            &mut query,
            Some(warn_cb),
            Some(errno_cb),
            Some(result_cb),
            &mut cb as *mut _ as *mut std::ffi::c_void,
        )
    };

    let result = if ok != 0 {
        std::mem::replace(&mut cb.result, Zval::Null)
    } else {
        Zval::Bool(false)
    };

    if session_owned {
        free_session(session);
    } else {
        unsafe {
            php_rs_snmp_ds_set_enum_print(saved_enum);
            php_rs_snmp_ds_set_quick_print(saved_quick);
            php_rs_snmp_ds_set_oid_output_format(saved_oidfmt);
        }
    }
    let _ = owned;
    result
}

// ---- procedural ---------------------------------------------------------------

fn snmpget(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_GET, VERSION_1)
}
fn snmpgetnext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_GETNEXT, VERSION_1)
}
fn snmpwalk(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_WALK | NUMERIC_KEYS, VERSION_1)
}
fn snmprealwalk(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_WALK, VERSION_1)
}
fn snmpset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_SET, VERSION_1)
}
fn snmp2_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_GET, VERSION_2C)
}
fn snmp2_getnext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_GETNEXT, VERSION_2C)
}
fn snmp2_walk(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_WALK | NUMERIC_KEYS, VERSION_2C)
}
fn snmp2_real_walk(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_WALK, VERSION_2C)
}
fn snmp2_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_SET, VERSION_2C)
}
fn snmp3_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_GET, VERSION_3)
}
fn snmp3_getnext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_GETNEXT, VERSION_3)
}
fn snmp3_walk(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_WALK | NUMERIC_KEYS, VERSION_3)
}
fn snmp3_real_walk(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_WALK, VERSION_3)
}
fn snmp3_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_SET, VERSION_3)
}

fn snmp_get_quick_print(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    ensure_init();
    let _ = vm;
    Zval::Bool(unsafe { php_rs_snmp_ds_get_quick_print() } != 0)
}
fn snmp_set_quick_print(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ensure_init();
    let _ = vm;
    let v = truthy(&arg(args, 0));
    unsafe { php_rs_snmp_ds_set_quick_print(v as c_int) };
    Zval::Bool(true)
}
fn snmp_set_enum_print(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ensure_init();
    let _ = vm;
    let v = truthy(&arg(args, 0));
    unsafe { php_rs_snmp_ds_set_enum_print(v as c_int) };
    Zval::Bool(true)
}
fn snmp_set_oid_output_format(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ensure_init();
    let a1 = to_long(&arg(args, 0));
    match a1 {
        OID_OUTPUT_SUFFIX | OID_OUTPUT_MODULE | OID_OUTPUT_FULL | OID_OUTPUT_NUMERIC
        | OID_OUTPUT_UCD | OID_OUTPUT_NONE => {
            unsafe { php_rs_snmp_ds_set_oid_output_format(a1 as c_int) };
            Zval::Bool(true)
        }
        _ => {
            vm.arg_value_error(1, "must be an SNMP_OID_OUTPUT_* constant");
            Zval::Undef
        }
    }
}
fn snmp_set_valueretrieval(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let method = to_long(&arg(args, 0));
    if (0..=(VALUE_LIBRARY | VALUE_PLAIN | VALUE_OBJECT)).contains(&method) {
        vm.ext.snmp_mut().valueretrieval.set(method);
        Zval::Bool(true)
    } else {
        vm.arg_value_error(
            1,
            "must be a bitmask of SNMP_VALUE_LIBRARY, SNMP_VALUE_PLAIN, and SNMP_VALUE_OBJECT",
        );
        Zval::Undef
    }
}
fn snmp_get_valueretrieval(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(vm.ext.snmp_mut().valueretrieval.get())
}
fn snmp_read_mib(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ensure_init();
    let Some(path) = arg_bytes(args, 0) else {
        return Zval::Bool(false);
    };
    let Ok(c) = CString::new(path.clone()) else {
        return Zval::Bool(false);
    };
    let mut err: [c_char; 256] = [0; 256];
    let ok = unsafe { php_rs_snmp_read_mib(c.as_ptr(), err.as_mut_ptr(), err.len()) };
    if ok == 0 {
        let e = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy();
        vm.warn(format!(
            "{}(): Error while reading MIB file '{}': {e}",
            vm.current_function_name(),
            String::from_utf8_lossy(&path)
        ));
        Zval::Bool(false)
    } else {
        Zval::Bool(true)
    }
}

// ---- SNMP class ---------------------------------------------------------------

fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ensure_init();
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    let version = to_long(&arg(args, 0));
    match version {
        VERSION_1 | VERSION_2C | VERSION_3 => {}
        _ => {
            vm.arg_value_error(1, "must be a valid SNMP protocol version");
            return Zval::Undef;
        }
    }
    let hostname = arg_bytes(args, 1).unwrap_or_default();
    let community = arg_bytes(args, 2).unwrap_or_default();
    let timeout = if has_arg(args, 3) {
        to_long(&arg(args, 3))
    } else {
        -1
    };
    let retries = if has_arg(args, 4) {
        to_long(&arg(args, 4))
    } else {
        -1
    };

    let Some(session) = session_init(vm, version, &hostname, &community, timeout, retries, 4)
    else {
        return Zval::Null;
    };
    let valret = vm.ext.snmp_mut().valueretrieval.get();
    let (enum_print, oid_fmt, quick) = unsafe {
        (
            php_rs_snmp_ds_get_enum_print(),
            php_rs_snmp_ds_get_oid_output_format(),
            php_rs_snmp_ds_get_quick_print(),
        )
    };
    with_snmp_mut(&this, |obj| {
        let mut old = obj.session.get();
        if !old.is_null() {
            unsafe { php_rs_snmp_session_free(&mut old) };
        }
        obj.session.set(session);
        obj.max_oids.set(0);
        obj.valueretrieval.set(valret);
        obj.enum_print.set(enum_print);
        obj.oid_output_format.set(oid_fmt);
        obj.quick_print.set(quick);
        obj.oid_increasing_check.set(true);
        obj.exceptions_enabled.set(0);
    });
    Zval::Null
}

fn close(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    with_snmp_mut(&this, |obj| {
        let mut s = obj.session.get();
        if !s.is_null() {
            unsafe { php_rs_snmp_session_free(&mut s) };
            obj.session.set(ptr::null_mut());
        }
    });
    Zval::Bool(true)
}

fn method_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_GET, -1)
}
fn method_getnext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_GETNEXT, -1)
}
fn method_walk(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_WALK, -1)
}
fn method_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    php_snmp(vm, args, CMD_SET, -1)
}

fn set_security_method(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let session = match with_snmp(&this, |o| o.session.get()) {
        Some(s) if !s.is_null() => s,
        _ => {
            vm.plain_error("Invalid or uninitialized SNMP object");
            return Zval::Undef;
        }
    };
    let level = arg_cstr(args, 0).unwrap_or_else(|| CString::new("").unwrap());
    let auth_p = opt_security_arg(vm, args, 1);
    let auth_pass = opt_security_arg(vm, args, 2);
    let priv_p = opt_security_arg(vm, args, 3);
    let priv_pass = opt_security_arg(vm, args, 4);
    let ctx_name = opt_security_arg(vm, args, 5);
    let ctx_eng = opt_security_arg(vm, args, 6);

    let ok = set_security(
        vm,
        session,
        &level,
        auth_p.as_ref(),
        auth_pass.as_ref(),
        priv_p.as_ref(),
        priv_pass.as_ref(),
        ctx_name.as_ref(),
        ctx_eng.as_ref(),
        2,
    );
    if let Some(cn) = ctx_name {
        with_snmp_mut(&this, |o| o.context_name.set(Some(cn)));
    }
    Zval::Bool(ok)
}

fn get_errno(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(with_snmp(&this, |o| o.snmp_errno.get()).unwrap_or(0))
}
fn get_error(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Str(ZStr::from(""));
    };
    let s = with_snmp(&this, |o| {
        let buf = o.snmp_errstr.get();
        let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        ZStr::from_slice(&buf[..n])
    })
    .unwrap_or_else(|| ZStr::from(""));
    Zval::Str(s)
}

pub fn is_snmp(o: &ZObj) -> bool {
    o.ce().lcname.as_bytes() == b"snmp" || o.ce().is_subclass_of_name(b"snmp")
}

fn handler_prop(name: &[u8]) -> bool {
    matches!(
        name,
        b"info"
            | b"max_oids"
            | b"valueretrieval"
            | b"quick_print"
            | b"enum_print"
            | b"oid_output_format"
            | b"oid_increasing_check"
            | b"exceptions_enabled"
    )
}

pub(crate) fn read_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<Zval> {
    if !is_snmp(o) {
        return None;
    }
    let n = name.as_bytes();
    if !handler_prop(n) {
        return None;
    }
    with_snmp(o, |obj| match n {
        b"info" => {
            let mut a = ZArray::new();
            let s = obj.session.get();
            if !s.is_null() {
                let peer = unsafe {
                    let p = php_rs_snmp_session_peername(s);
                    if p.is_null() {
                        Vec::new()
                    } else {
                        CStr::from_ptr(p).to_bytes().to_vec()
                    }
                };
                a.set(
                    Key::Str(ZStr::from("hostname")),
                    Zval::Str(ZStr::from_slice(&peer)),
                );
                a.set(
                    Key::Str(ZStr::from("timeout")),
                    Zval::Long(unsafe { php_rs_snmp_session_timeout(s) } as i64),
                );
                a.set(
                    Key::Str(ZStr::from("retries")),
                    Zval::Long(unsafe { php_rs_snmp_session_retries(s) } as i64),
                );
            }
            let _ = vm;
            Zval::arr(a)
        }
        b"max_oids" => {
            let m = obj.max_oids.get();
            if m > 0 { Zval::Long(m) } else { Zval::Null }
        }
        b"valueretrieval" => Zval::Long(obj.valueretrieval.get()),
        b"quick_print" => Zval::Bool(obj.quick_print.get() != 0),
        b"enum_print" => Zval::Bool(obj.enum_print.get() != 0),
        b"oid_output_format" => Zval::Long(obj.oid_output_format.get() as i64),
        b"oid_increasing_check" => Zval::Bool(obj.oid_increasing_check.get()),
        b"exceptions_enabled" => Zval::Long(obj.exceptions_enabled.get()),
        _ => Zval::Null,
    })
}

pub(crate) fn write_property(vm: &mut Vm, o: &ZObj, name: &ZStr, v: &Zval) -> Option<Option<Zval>> {
    if !is_snmp(o) {
        return None;
    }
    let n = name.as_bytes();
    if !handler_prop(n) {
        return None;
    }
    if n == b"info" {
        vm.plain_error(format!(
            "Cannot write read-only property {}::${}",
            o.ce().name.to_string_lossy(),
            name.to_string_lossy()
        ));
        return Some(None);
    }
    // `php_snmp_write_property` runs `zend_verify_property_type` first.
    let coerced = if let Some(info) = o.ce().props.get(name)
        && let Some(ty) = &info.ty
    {
        match vm.coerce_prop_value(info, ty, v.clone()) {
            Some(v) => v,
            None => return Some(None),
        }
    } else {
        v.clone()
    };
    with_snmp_mut(o, |obj| match n {
        b"max_oids" => {
            if matches!(coerced.deref(), Zval::Null) {
                obj.max_oids.set(0);
                return Some(Zval::Null);
            }
            let lval = to_long(&coerced);
            if lval <= 0 {
                vm.value_error("SNMP::$max_oids must be greater than 0 or null");
                return None;
            }
            obj.max_oids.set(lval);
            Some(Zval::Long(lval))
        }
        b"valueretrieval" => {
            let lval = to_long(&coerced);
            if (0..=(VALUE_LIBRARY | VALUE_PLAIN | VALUE_OBJECT)).contains(&lval) {
                obj.valueretrieval.set(lval);
                Some(Zval::Long(lval))
            } else {
                vm.value_error(
                    "SNMP retrieval method must be a bitmask of SNMP_VALUE_LIBRARY, SNMP_VALUE_PLAIN, and SNMP_VALUE_OBJECT",
                );
                None
            }
        }
        b"quick_print" => {
            let b = truthy(&coerced);
            obj.quick_print.set(b as i32);
            Some(Zval::Bool(b))
        }
        b"enum_print" => {
            let b = truthy(&coerced);
            obj.enum_print.set(b as i32);
            Some(Zval::Bool(b))
        }
        b"oid_increasing_check" => {
            let b = truthy(&coerced);
            obj.oid_increasing_check.set(b);
            Some(Zval::Bool(b))
        }
        b"oid_output_format" => {
            let lval = to_long(&coerced);
            match lval {
                OID_OUTPUT_SUFFIX | OID_OUTPUT_MODULE | OID_OUTPUT_FULL | OID_OUTPUT_NUMERIC
                | OID_OUTPUT_UCD | OID_OUTPUT_NONE => {
                    obj.oid_output_format.set(lval as i32);
                    Some(Zval::Long(lval))
                }
                _ => {
                    vm.value_error(
                        "SNMP output print format must be an SNMP_OID_OUTPUT_* constant",
                    );
                    None
                }
            }
        }
        b"exceptions_enabled" => {
            let lval = to_long(&coerced);
            obj.exceptions_enabled.set(lval);
            Some(Zval::Long(lval))
        }
        _ => None,
    })
}

pub(crate) fn property_location(
    vm: &mut Vm,
    o: &ZObj,
    name: &ZStr,
    _mode: crate::vm::paths::FetchMode,
) -> Option<crate::vm::paths::Loc> {
    if !is_snmp(o) || !handler_prop(name.as_bytes()) {
        return None;
    }
    read_property(vm, o, name).map(crate::vm::paths::Loc::Temp)
}

pub(crate) fn has_property(vm: &mut Vm, o: &ZObj, name: &ZStr, empty: bool) -> Option<bool> {
    if !is_snmp(o) || !handler_prop(name.as_bytes()) {
        return None;
    }
    let v = read_property(vm, o, name)?;
    if empty {
        Some(!truthy(&v))
    } else {
        Some(!matches!(v, Zval::Null | Zval::Undef))
    }
}

pub(crate) fn is_handler_prop_key(o: &ZObj, key: &ZStr) -> bool {
    is_snmp(o) && handler_prop(key.as_bytes())
}

pub(crate) fn object_properties(vm: &mut Vm, o: &ZObj) -> Option<ZArray> {
    if !is_snmp(o) {
        return None;
    }
    // `php_snmp_get_properties` writes handlers over the std table, then
    // dynamic properties that were added afterwards stay at the end.
    let mut a = ZArray::new();
    for name in [
        "info",
        "max_oids",
        "valueretrieval",
        "quick_print",
        "enum_print",
        "oid_output_format",
        "oid_increasing_check",
        "exceptions_enabled",
    ] {
        if let Some(v) = read_property(vm, o, &ZStr::from(name)) {
            a.set(Key::Str(ZStr::from(name)), v);
        }
    }
    if let Some(d) = o.dyn_props.borrow().as_ref() {
        for (k, v) in d.iter() {
            let handler = match &*k {
                Key::Str(s) => handler_prop(s.as_bytes()),
                _ => false,
            };
            if !handler {
                a.set(k.clone(), v.clone());
            }
        }
    }
    Some(a)
}

pub static SNMP_CLASS: BuiltinClass = BuiltinClass {
    create: Some(create),
    no_clone: true,
    ..BuiltinClass::new(
        "snmp",
        &[
            ("__construct", construct),
            ("close", close),
            ("setsecurity", set_security_method),
            ("get", method_get),
            ("getnext", method_getnext),
            ("walk", method_walk),
            ("set", method_set),
            ("geterrno", get_errno),
            ("geterror", get_error),
        ],
    )
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("snmp", snmpget(
        php_param!(hostname: string),
        php_param!(community: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> mixed),
    php_function!("snmp", snmpgetnext(
        php_param!(hostname: string),
        php_param!(community: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> mixed),
    php_function!("snmp", snmpwalk(
        php_param!(hostname: string),
        php_param!(community: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|array)),
    php_function!("snmp", snmprealwalk(
        php_param!(hostname: string),
        php_param!(community: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|array)),
    php_function!("snmp", "snmpwalkoid" => snmprealwalk(
        php_param!(hostname: string),
        php_param!(community: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|array)),
    php_function!("snmp", snmpset(
        php_param!(hostname: string),
        php_param!(community: string),
        php_param!(object_id: (string|array)),
        php_param!("type": (string|array)),
        php_param!(value: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> bool),
    php_function!("snmp", snmp_get_quick_print() -> bool),
    php_function!("snmp", snmp_set_quick_print(php_param!(enable: bool)) -> true),
    php_function!("snmp", snmp_set_enum_print(php_param!(enable: bool)) -> true),
    php_function!("snmp", snmp_set_oid_output_format(php_param!(format: int)) -> true),
    php_function!("snmp", "snmp_set_oid_numeric_print" => snmp_set_oid_output_format(php_param!(format: int)) -> true),
    php_function!("snmp", snmp2_get(
        php_param!(hostname: string),
        php_param!(community: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> mixed),
    php_function!("snmp", snmp2_getnext(
        php_param!(hostname: string),
        php_param!(community: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> mixed),
    php_function!("snmp", snmp2_walk(
        php_param!(hostname: string),
        php_param!(community: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|array)),
    php_function!("snmp", snmp2_real_walk(
        php_param!(hostname: string),
        php_param!(community: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|array)),
    php_function!("snmp", snmp2_set(
        php_param!(hostname: string),
        php_param!(community: string),
        php_param!(object_id: (string|array)),
        php_param!("type": (string|array)),
        php_param!(value: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> bool),
    php_function!("snmp", snmp3_get(
        php_param!(hostname: string),
        php_param!(security_name: string),
        php_param!(security_level: string),
        php_param!(auth_protocol: string),
        php_param!(auth_passphrase: string),
        php_param!(privacy_protocol: string),
        php_param!(privacy_passphrase: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> mixed; line_end: 5),
    php_function!("snmp", snmp3_getnext(
        php_param!(hostname: string),
        php_param!(security_name: string),
        php_param!(security_level: string),
        php_param!(auth_protocol: string),
        php_param!(auth_passphrase: string),
        php_param!(privacy_protocol: string),
        php_param!(privacy_passphrase: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> mixed; line_end: 5),
    php_function!("snmp", snmp3_walk(
        php_param!(hostname: string),
        php_param!(security_name: string),
        php_param!(security_level: string),
        php_param!(auth_protocol: string),
        php_param!(auth_passphrase: string),
        php_param!(privacy_protocol: string),
        php_param!(privacy_passphrase: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|array); line_end: 5),
    php_function!("snmp", snmp3_real_walk(
        php_param!(hostname: string),
        php_param!(security_name: string),
        php_param!(security_level: string),
        php_param!(auth_protocol: string),
        php_param!(auth_passphrase: string),
        php_param!(privacy_protocol: string),
        php_param!(privacy_passphrase: string),
        php_param!(object_id: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|array); line_end: 5),
    php_function!("snmp", snmp3_set(
        php_param!(hostname: string),
        php_param!(security_name: string),
        php_param!(security_level: string),
        php_param!(auth_protocol: string),
        php_param!(auth_passphrase: string),
        php_param!(privacy_protocol: string),
        php_param!(privacy_passphrase: string),
        php_param!(object_id: (string|array)),
        php_param!("type": (string|array)),
        php_param!(value: (string|array)),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(retries: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> bool; line_end: 6),
    php_function!("snmp", snmp_set_valueretrieval(php_param!(method: int)) -> true),
    php_function!("snmp", snmp_get_valueretrieval() -> int),
    php_function!("snmp", snmp_read_mib(php_param!(filename: string)) -> bool),
];
