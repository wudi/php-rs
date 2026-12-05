//! MongoDB\Driver\Session and MongoDB\Driver\Monitoring\* (CommandSubscriber, events).

use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_void};
use std::ptr;
use std::rc::Rc;

use crate::args::Arguments as CallArgs;
use crate::array::Key;
use crate::object::{NativeData, ZObj};
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::Zval;

use super::bson_codec::{bson_to_php, php_to_bson};
use super::bson_types::make_timestamp;
use super::driver::{ManagerData, SharedClient, make_server};
use super::exceptions::{throw_invalid_arg, throw_logic, throw_mongoc_error};
use super::ffi::{
    BsonDoc, BsonError, BsonT, MONGOC_TRANSACTION_ABORTED, MONGOC_TRANSACTION_COMMITTED,
    MONGOC_TRANSACTION_IN_PROGRESS, MONGOC_TRANSACTION_NONE, MONGOC_TRANSACTION_STARTING,
    MongocSessionT, phprs_client_set_apm_callbacks, phprs_client_start_session,
    phprs_session_abort_transaction, phprs_session_advance_cluster_time,
    phprs_session_advance_operation_time, phprs_session_commit_transaction, phprs_session_destroy,
    phprs_session_get_cluster_time, phprs_session_get_dirty, phprs_session_get_lsid,
    phprs_session_get_operation_time, phprs_session_get_server_id,
    phprs_session_get_transaction_state, phprs_session_in_transaction,
    phprs_session_start_transaction,
};
use super::options::{ReadConcernData, ReadPreferenceData, WriteConcernData};
use super::{arg, has_arg, new_native_obj};

/* ---------- Session Native Payload ---------- */

pub(super) struct SessionData {
    pub(super) client: Rc<SharedClient>,
    pub(super) ptr: RefCell<*mut MongocSessionT>,
}

impl NativeData for SessionData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

impl Drop for SessionData {
    fn drop(&mut self) {
        let p = *self.ptr.borrow();
        if !p.is_null() {
            unsafe { phprs_session_destroy(p) };
            *self.ptr.borrow_mut() = ptr::null_mut();
        }
    }
}

/* ---------- Manager::startSession ---------- */

pub(super) fn manager_start_session(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some(client) = this
        .native::<ManagerData, _>(|d| d.client.clone())
        .flatten()
    else {
        throw_logic(vm, "MongoDB\\Driver\\Manager is not initialized");
        return Zval::Null;
    };

    let mut has_causal = false;
    let mut causal = false;
    let mut has_snapshot = false;
    let mut snapshot = false;
    let mut tx_rc = None;
    let mut tx_wc = None;
    let mut tx_rp = None;
    let mut tx_max_commit_ms: i64 = 0;

    if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        let Zval::Arr(opts) = arg(args, 0) else {
            throw_invalid_arg(vm, "Expected options to be an array");
            return Zval::Null;
        };
        let entries: Vec<(Key, Zval)> = opts
            .iter()
            .map(|(k, v)| ((*k).clone(), (*v).clone()))
            .collect();
        for (k, v) in entries {
            let Key::Str(ks) = k else { continue };
            match ks.as_bytes() {
                b"causalConsistency" => {
                    has_causal = true;
                    causal = truthy(&v);
                }
                b"snapshot" => {
                    has_snapshot = true;
                    snapshot = truthy(&v);
                }
                b"defaultTransactionOptions" => {
                    if let Zval::Arr(topts) = v {
                        let tentries: Vec<(Key, Zval)> = topts
                            .iter()
                            .map(|(tk, tv)| ((*tk).clone(), (*tv).clone()))
                            .collect();
                        for (tk, tv) in tentries {
                            let Key::Str(tks) = tk else { continue };
                            match tks.as_bytes() {
                                b"readConcern" => {
                                    if let Zval::Obj(o) = tv {
                                        tx_rc = o.native::<ReadConcernData, _>(|d| d.inner.clone());
                                    }
                                }
                                b"writeConcern" => {
                                    if let Zval::Obj(o) = tv {
                                        tx_wc =
                                            o.native::<WriteConcernData, _>(|d| d.inner.clone());
                                    }
                                }
                                b"readPreference" => {
                                    if let Zval::Obj(o) = tv {
                                        tx_rp =
                                            o.native::<ReadPreferenceData, _>(|d| d.inner.clone());
                                    }
                                }
                                b"maxCommitTimeMS" => {
                                    tx_max_commit_ms = to_long(&tv);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let mut err = BsonError::default();
    let sptr = unsafe {
        phprs_client_start_session(
            client.ptr,
            i32::from(has_causal),
            i32::from(causal),
            i32::from(has_snapshot),
            i32::from(snapshot),
            tx_rc.as_ref().map_or(ptr::null(), |r| r.as_ptr()),
            tx_wc.as_ref().map_or(ptr::null(), |w| w.as_ptr()),
            tx_rp.as_ref().map_or(ptr::null(), |p| p.as_ptr()),
            tx_max_commit_ms,
            &mut err,
        )
    };
    if sptr.is_null() {
        throw_mongoc_error(vm, &err, None);
        return Zval::Null;
    }

    new_native_obj(
        vm,
        "MongoDB\\Driver\\Session",
        SessionData {
            client,
            ptr: RefCell::new(sptr),
        },
    )
}

/* ---------- Session Methods ---------- */

fn active_session_ptr(vm: &mut Vm) -> Option<*mut MongocSessionT> {
    let this = vm.this_object()?;
    let ptr = this.native::<SessionData, _>(|d| *d.ptr.borrow())?;
    if ptr.is_null() {
        throw_logic(vm, "Cannot use ended session");
        None
    } else {
        Some(ptr)
    }
}

pub(super) fn session_start_transaction(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(sptr) = active_session_ptr(vm) else {
        return Zval::Null;
    };
    let mut rc = None;
    let mut wc = None;
    let mut rp = None;
    let mut max_commit_ms = 0i64;
    if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        let Zval::Arr(opts) = arg(args, 0) else {
            throw_invalid_arg(vm, "Expected options to be an array");
            return Zval::Null;
        };
        let entries: Vec<(Key, Zval)> = opts
            .iter()
            .map(|(k, v)| ((*k).clone(), (*v).clone()))
            .collect();
        for (k, v) in entries {
            let Key::Str(ks) = k else { continue };
            match ks.as_bytes() {
                b"readConcern" => {
                    if let Zval::Obj(o) = v {
                        rc = o.native::<ReadConcernData, _>(|d| d.inner.clone());
                    }
                }
                b"writeConcern" => {
                    if let Zval::Obj(o) = v {
                        wc = o.native::<WriteConcernData, _>(|d| d.inner.clone());
                    }
                }
                b"readPreference" => {
                    if let Zval::Obj(o) = v {
                        rp = o.native::<ReadPreferenceData, _>(|d| d.inner.clone());
                    }
                }
                b"maxCommitTimeMS" => {
                    max_commit_ms = to_long(&v);
                }
                _ => {}
            }
        }
    }
    let mut err = BsonError::default();
    let ok = unsafe {
        phprs_session_start_transaction(
            sptr,
            rc.as_ref().map_or(ptr::null(), |r| r.as_ptr()),
            wc.as_ref().map_or(ptr::null(), |w| w.as_ptr()),
            rp.as_ref().map_or(ptr::null(), |p| p.as_ptr()),
            max_commit_ms,
            &mut err,
        )
    };
    if ok == 0 {
        throw_mongoc_error(vm, &err, None);
    }
    Zval::Null
}

pub(super) fn session_commit_transaction(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(sptr) = active_session_ptr(vm) else {
        return Zval::Null;
    };
    let mut reply_ptr: *mut BsonT = ptr::null_mut();
    let mut err = BsonError::default();
    let ok = with_vm_apm(vm, || unsafe {
        phprs_session_commit_transaction(sptr, &mut reply_ptr, &mut err)
    });
    let reply = unsafe { BsonDoc::from_raw(reply_ptr) };
    if ok == 0 {
        throw_mongoc_error(vm, &err, reply.as_ref());
    }
    Zval::Null
}

pub(super) fn session_abort_transaction(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(sptr) = active_session_ptr(vm) else {
        return Zval::Null;
    };
    let mut err = BsonError::default();
    let ok = with_vm_apm(vm, || unsafe {
        phprs_session_abort_transaction(sptr, &mut err)
    });
    if ok == 0 {
        throw_mongoc_error(vm, &err, None);
    }
    Zval::Null
}

pub(super) fn session_end_session(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(this) = vm.this_object() {
        this.native::<SessionData, _>(|d| {
            let p = *d.ptr.borrow();
            if !p.is_null() {
                unsafe { phprs_session_destroy(p) };
                *d.ptr.borrow_mut() = ptr::null_mut();
            }
        });
    }
    Zval::Null
}

pub(super) fn session_get_lsid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(sptr) = active_session_ptr(vm) else {
        return Zval::Null;
    };
    let p = unsafe { phprs_session_get_lsid(sptr) };
    match BsonDoc::from_const_ptr(p) {
        Some(doc) => bson_to_php(vm, doc.as_bytes(), None).unwrap_or(Zval::Null),
        None => Zval::Null,
    }
}

pub(super) fn session_get_cluster_time(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(sptr) = active_session_ptr(vm) else {
        return Zval::Null;
    };
    let p = unsafe { phprs_session_get_cluster_time(sptr) };
    match BsonDoc::from_const_ptr(p) {
        Some(doc) => bson_to_php(vm, doc.as_bytes(), None).unwrap_or(Zval::Null),
        None => Zval::Null,
    }
}

pub(super) fn session_advance_cluster_time(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(sptr) = active_session_ptr(vm) else {
        return Zval::Null;
    };
    if let Ok(doc) = php_to_bson(vm, &arg(args, 0)) {
        unsafe { phprs_session_advance_cluster_time(sptr, doc.as_ptr()) };
    }
    Zval::Null
}

pub(super) fn session_get_operation_time(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(sptr) = active_session_ptr(vm) else {
        return Zval::Null;
    };
    let mut ts = 0u32;
    let mut inc = 0u32;
    unsafe { phprs_session_get_operation_time(sptr, &mut ts, &mut inc) };
    if ts == 0 && inc == 0 {
        Zval::Null
    } else {
        make_timestamp(vm, ts, inc)
    }
}

pub(super) fn session_advance_operation_time(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(sptr) = active_session_ptr(vm) else {
        return Zval::Null;
    };
    if let Zval::Obj(o) = arg(args, 0)
        && let Some((ts, inc)) =
            o.native::<super::bson_types::TimestampData, _>(|td| (td.timestamp, td.increment))
    {
        unsafe { phprs_session_advance_operation_time(sptr, ts, inc) };
    } else {
        throw_invalid_arg(
            vm,
            "Expected operationTime to be an instance of MongoDB\\BSON\\Timestamp",
        );
    }
    Zval::Null
}

pub(super) fn session_in_transaction(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(sptr) = active_session_ptr(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { phprs_session_in_transaction(sptr) != 0 })
}

pub(super) fn session_get_transaction_state(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(sptr) = active_session_ptr(vm) else {
        return super::zstr_val("none");
    };
    let s = match unsafe { phprs_session_get_transaction_state(sptr) } {
        MONGOC_TRANSACTION_STARTING => "starting",
        MONGOC_TRANSACTION_IN_PROGRESS => "in_progress",
        MONGOC_TRANSACTION_COMMITTED => "committed",
        MONGOC_TRANSACTION_ABORTED => "aborted",
        MONGOC_TRANSACTION_NONE => "none",
        _ => "none",
    };
    super::zstr_val(s)
}

pub(super) fn session_is_dirty(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(sptr) = active_session_ptr(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { phprs_session_get_dirty(sptr) != 0 })
}

pub(super) fn session_get_server(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((client, sptr)) =
        this.native::<SessionData, _>(|d| (d.client.clone(), *d.ptr.borrow()))
    else {
        return Zval::Null;
    };
    if sptr.is_null() {
        return Zval::Null;
    }
    let sid = unsafe { phprs_session_get_server_id(sptr) };
    if sid == 0 {
        Zval::Null
    } else {
        make_server(vm, client, sid)
    }
}

/* ---------- Monitoring (APM Events & Subscribers) ---------- */

pub(super) struct CommandStartedEventData {
    pub(super) command: Vec<u8>,
    pub(super) database_name: String,
    pub(super) command_name: String,
    pub(super) request_id: i64,
    pub(super) operation_id: i64,
    pub(super) host: String,
    pub(super) port: u16,
}
impl NativeData for CommandStartedEventData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct CommandSucceededEventData {
    pub(super) reply: Vec<u8>,
    pub(super) command_name: String,
    pub(super) duration_micros: i64,
    pub(super) request_id: i64,
    pub(super) operation_id: i64,
    pub(super) host: String,
    pub(super) port: u16,
}
impl NativeData for CommandSucceededEventData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct CommandFailedEventData {
    pub(super) reply: Vec<u8>,
    pub(super) command_name: String,
    pub(super) duration_micros: i64,
    pub(super) request_id: i64,
    pub(super) operation_id: i64,
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) error_code: i64,
    pub(super) error_message: String,
}
impl NativeData for CommandFailedEventData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

#[derive(Default)]
struct ApmState {
    vm_ptr: *mut c_void,
    global_subscribers: Vec<ZObj>,
}

thread_local! {
    static APM: RefCell<ApmState> = const {
        RefCell::new(ApmState {
            vm_ptr: ptr::null_mut(),
            global_subscribers: Vec::new(),
        })
    };
}

pub(super) fn clear_request_subscribers() {
    APM.with(|a| {
        let mut st = a.borrow_mut();
        st.global_subscribers.clear();
        st.vm_ptr = ptr::null_mut();
    });
}

pub(super) fn with_vm_apm<R>(vm: &mut Vm, f: impl FnOnce() -> R) -> R {
    let prev = APM.with(|a| {
        let mut st = a.borrow_mut();
        let p = st.vm_ptr;
        st.vm_ptr = (vm as *mut Vm<'_>).cast::<c_void>();
        p
    });
    let res = f();
    APM.with(|a| {
        a.borrow_mut().vm_ptr = prev;
    });
    res
}

fn dispatch_to_subscribers(method: &[u8], event_obj: Zval) {
    let (vm_ptr, subs) = APM.with(|a| {
        let st = a.borrow();
        (st.vm_ptr, st.global_subscribers.clone())
    });
    if vm_ptr.is_null() || subs.is_empty() {
        return;
    }
    // SAFETY: `vm_ptr` is set exclusively for the duration of synchronous `with_vm_apm`
    // calls on the current VM thread.
    let vm = unsafe { &mut *vm_ptr.cast::<Vm<'_>>() };
    for sub in subs {
        let _ = vm.call_method_by_name(&Zval::Obj(sub), method, vec![event_obj.clone()]);
    }
}

extern "C" fn on_cmd_started(
    _ctx: *mut c_void,
    cmd: *const BsonT,
    db_name: *const c_char,
    cmd_name: *const c_char,
    request_id: i64,
    operation_id: i64,
    _server_id: u32,
    host: *const c_char,
    port: u16,
) {
    let vm_ptr = APM.with(|a| a.borrow().vm_ptr);
    if vm_ptr.is_null() {
        return;
    }
    let has_subs = APM.with(|a| !a.borrow().global_subscribers.is_empty());
    if !has_subs {
        return;
    }
    let vm = unsafe { &mut *vm_ptr.cast::<Vm<'_>>() };
    let ev = new_native_obj(
        vm,
        "MongoDB\\Driver\\Monitoring\\CommandStartedEvent",
        CommandStartedEventData {
            command: BsonDoc::from_const_ptr(cmd)
                .map(|d| d.as_bytes().to_vec())
                .unwrap_or_default(),
            database_name: unsafe { CStr::from_ptr(db_name) }
                .to_string_lossy()
                .into_owned(),
            command_name: unsafe { CStr::from_ptr(cmd_name) }
                .to_string_lossy()
                .into_owned(),
            request_id,
            operation_id,
            host: unsafe { CStr::from_ptr(host) }
                .to_string_lossy()
                .into_owned(),
            port,
        },
    );
    dispatch_to_subscribers(b"commandstarted", ev);
}

extern "C" fn on_cmd_succeeded(
    _ctx: *mut c_void,
    reply: *const BsonT,
    cmd_name: *const c_char,
    duration_us: i64,
    request_id: i64,
    operation_id: i64,
    _server_id: u32,
    host: *const c_char,
    port: u16,
) {
    let vm_ptr = APM.with(|a| a.borrow().vm_ptr);
    if vm_ptr.is_null() || APM.with(|a| a.borrow().global_subscribers.is_empty()) {
        return;
    }
    let vm = unsafe { &mut *vm_ptr.cast::<Vm<'_>>() };
    let ev = new_native_obj(
        vm,
        "MongoDB\\Driver\\Monitoring\\CommandSucceededEvent",
        CommandSucceededEventData {
            reply: BsonDoc::from_const_ptr(reply)
                .map(|d| d.as_bytes().to_vec())
                .unwrap_or_default(),
            command_name: unsafe { CStr::from_ptr(cmd_name) }
                .to_string_lossy()
                .into_owned(),
            duration_micros: duration_us,
            request_id,
            operation_id,
            host: unsafe { CStr::from_ptr(host) }
                .to_string_lossy()
                .into_owned(),
            port,
        },
    );
    dispatch_to_subscribers(b"commandsucceeded", ev);
}

extern "C" fn on_cmd_failed(
    _ctx: *mut c_void,
    reply: *const BsonT,
    cmd_name: *const c_char,
    duration_us: i64,
    request_id: i64,
    operation_id: i64,
    _server_id: u32,
    host: *const c_char,
    port: u16,
    _err_domain: u32,
    err_code: u32,
    err_msg: *const c_char,
) {
    let vm_ptr = APM.with(|a| a.borrow().vm_ptr);
    if vm_ptr.is_null() || APM.with(|a| a.borrow().global_subscribers.is_empty()) {
        return;
    }
    let vm = unsafe { &mut *vm_ptr.cast::<Vm<'_>>() };
    let ev = new_native_obj(
        vm,
        "MongoDB\\Driver\\Monitoring\\CommandFailedEvent",
        CommandFailedEventData {
            reply: BsonDoc::from_const_ptr(reply)
                .map(|d| d.as_bytes().to_vec())
                .unwrap_or_default(),
            command_name: unsafe { CStr::from_ptr(cmd_name) }
                .to_string_lossy()
                .into_owned(),
            duration_micros: duration_us,
            request_id,
            operation_id,
            host: unsafe { CStr::from_ptr(host) }
                .to_string_lossy()
                .into_owned(),
            port,
            error_code: i64::from(err_code),
            error_message: unsafe { CStr::from_ptr(err_msg) }
                .to_string_lossy()
                .into_owned(),
        },
    );
    dispatch_to_subscribers(b"commandfailed", ev);
}

pub(super) fn install_apm_on_client(client: &SharedClient) {
    let ctx = unsafe {
        phprs_client_set_apm_callbacks(
            client.ptr,
            ptr::null_mut(),
            Some(on_cmd_started),
            Some(on_cmd_succeeded),
            Some(on_cmd_failed),
        )
    };
    *client.apm_ctx.borrow_mut() = ctx;
}

pub(super) fn fn_add_subscriber(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(sub) = arg(args, 0) else {
        throw_invalid_arg(vm, "Expected subscriber to be an object");
        return Zval::Null;
    };
    APM.with(|a| {
        let mut st = a.borrow_mut();
        if !st.global_subscribers.iter().any(|s| s.handle == sub.handle) {
            st.global_subscribers.push(sub);
        }
    });
    Zval::Null
}

pub(super) fn fn_remove_subscriber(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if let Zval::Obj(sub) = arg(args, 0) {
        APM.with(|a| {
            a.borrow_mut()
                .global_subscribers
                .retain(|s| s.handle != sub.handle);
        });
    }
    Zval::Null
}

pub(super) fn manager_add_subscriber(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fn_add_subscriber(vm, args)
}

pub(super) fn manager_remove_subscriber(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fn_remove_subscriber(vm, args)
}

/* ---------- Event Accessor Methods ---------- */

pub(super) fn ev_started_get_command(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let raw = vm
        .this_object()
        .and_then(|o| o.native::<CommandStartedEventData, _>(|d| d.command.clone()))
        .unwrap_or_default();
    bson_to_php(vm, &raw, None).unwrap_or(Zval::Null)
}
pub(super) fn ev_started_get_command_name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandStartedEventData, _>(|d| d.command_name.clone()))
            .unwrap_or_default(),
    )
}
pub(super) fn ev_started_get_database_name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandStartedEventData, _>(|d| d.database_name.clone()))
            .unwrap_or_default(),
    )
}
pub(super) fn ev_started_get_request_id(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandStartedEventData, _>(|d| d.request_id.to_string()))
            .unwrap_or_else(|| "0".into()),
    )
}
pub(super) fn ev_started_get_operation_id(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandStartedEventData, _>(|d| d.operation_id.to_string()))
            .unwrap_or_else(|| "0".into()),
    )
}
pub(super) fn ev_started_get_host(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandStartedEventData, _>(|d| d.host.clone()))
            .unwrap_or_default(),
    )
}
pub(super) fn ev_started_get_port(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(
        vm.this_object()
            .and_then(|o| o.native::<CommandStartedEventData, _>(|d| i64::from(d.port)))
            .unwrap_or(0),
    )
}

pub(super) fn ev_succeeded_get_reply(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let raw = vm
        .this_object()
        .and_then(|o| o.native::<CommandSucceededEventData, _>(|d| d.reply.clone()))
        .unwrap_or_default();
    bson_to_php(vm, &raw, None).unwrap_or(Zval::Null)
}
pub(super) fn ev_succeeded_get_command_name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandSucceededEventData, _>(|d| d.command_name.clone()))
            .unwrap_or_default(),
    )
}
pub(super) fn ev_succeeded_get_duration(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(
        vm.this_object()
            .and_then(|o| o.native::<CommandSucceededEventData, _>(|d| d.duration_micros))
            .unwrap_or(0),
    )
}
pub(super) fn ev_succeeded_get_request_id(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandSucceededEventData, _>(|d| d.request_id.to_string()))
            .unwrap_or_else(|| "0".into()),
    )
}
pub(super) fn ev_succeeded_get_operation_id(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandSucceededEventData, _>(|d| d.operation_id.to_string()))
            .unwrap_or_else(|| "0".into()),
    )
}
pub(super) fn ev_succeeded_get_host(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandSucceededEventData, _>(|d| d.host.clone()))
            .unwrap_or_default(),
    )
}
pub(super) fn ev_succeeded_get_port(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(
        vm.this_object()
            .and_then(|o| o.native::<CommandSucceededEventData, _>(|d| i64::from(d.port)))
            .unwrap_or(0),
    )
}

pub(super) fn ev_failed_get_reply(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let raw = vm
        .this_object()
        .and_then(|o| o.native::<CommandFailedEventData, _>(|d| d.reply.clone()))
        .unwrap_or_default();
    bson_to_php(vm, &raw, None).unwrap_or(Zval::Null)
}
pub(super) fn ev_failed_get_command_name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandFailedEventData, _>(|d| d.command_name.clone()))
            .unwrap_or_default(),
    )
}
pub(super) fn ev_failed_get_duration(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(
        vm.this_object()
            .and_then(|o| o.native::<CommandFailedEventData, _>(|d| d.duration_micros))
            .unwrap_or(0),
    )
}
pub(super) fn ev_failed_get_error(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let (code, msg) = vm
        .this_object()
        .and_then(|o| {
            o.native::<CommandFailedEventData, _>(|d| (d.error_code, d.error_message.clone()))
        })
        .unwrap_or((0, String::new()));
    let ex = vm.new_exception(
        super::exceptions::EX_RUNTIME.as_bytes(),
        msg.as_bytes(),
        code,
    );
    Zval::Obj(ex)
}
pub(super) fn ev_failed_get_request_id(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandFailedEventData, _>(|d| d.request_id.to_string()))
            .unwrap_or_else(|| "0".into()),
    )
}
pub(super) fn ev_failed_get_operation_id(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandFailedEventData, _>(|d| d.operation_id.to_string()))
            .unwrap_or_else(|| "0".into()),
    )
}
pub(super) fn ev_failed_get_host(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<CommandFailedEventData, _>(|d| d.host.clone()))
            .unwrap_or_default(),
    )
}
pub(super) fn ev_failed_get_port(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(
        vm.this_object()
            .and_then(|o| o.native::<CommandFailedEventData, _>(|d| i64::from(d.port)))
            .unwrap_or(0),
    )
}
