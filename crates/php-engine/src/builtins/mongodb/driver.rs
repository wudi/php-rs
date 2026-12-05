//! MongoDB\Driver\Manager, Server, Command, Query, Cursor, BulkWrite, WriteResult.

use std::cell::RefCell;
use std::ffi::CString;
use std::ptr;
use std::rc::Rc;

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, NativeData, ZObj};
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::Zval;

use super::bson_codec::{TypeMap, bson_to_php, bson_to_php_with_tm, parse_type_map, php_to_bson};
use super::bson_types::make_oid;
use super::exceptions::{
    throw_bulk_write_error, throw_invalid_arg, throw_logic, throw_mongoc_error, throw_runtime,
    throw_unexpected_value,
};
use super::ffi::{
    ApmCtxT, BsonDoc, BsonError, BsonT, MONGOC_READ_PRIMARY, MongocBulkOpT, MongocClientT,
    MongocCursorT, MongocReadPrefsT, ReadConcern, ReadPrefs, ServerDesc, WriteConcern, cstr,
    oid_generate, phprs_apm_ctx_free, phprs_bulk_destroy, phprs_bulk_execute,
    phprs_bulk_insert_with_opts, phprs_bulk_new, phprs_bulk_remove_many_with_opts,
    phprs_bulk_remove_one_with_opts, phprs_bulk_replace_one_with_opts,
    phprs_bulk_set_bypass_document_validation, phprs_bulk_set_client_session, phprs_bulk_set_let,
    phprs_bulk_set_server_id, phprs_bulk_update_many_with_opts, phprs_bulk_update_one_with_opts,
    phprs_client_command_with_opts, phprs_client_destroy, phprs_client_get_read_concern,
    phprs_client_get_read_prefs, phprs_client_get_server_description,
    phprs_client_get_server_descriptions, phprs_client_get_write_concern,
    phprs_client_new_from_uri, phprs_client_select_server, phprs_client_set_server_api,
    phprs_client_set_ssl_opts, phprs_collection_find_with_opts, phprs_cursor_destroy,
    phprs_cursor_error_document, phprs_cursor_get_id, phprs_cursor_get_server_id,
    phprs_cursor_more, phprs_cursor_new_from_command_reply_with_opts, phprs_cursor_next,
    phprs_cursor_set_max_await_time_ms, phprs_read_concern_append,
    phprs_server_descriptions_destroy_all, phprs_session_append, phprs_uri_set_appname,
    phprs_uri_set_auth_mechanism, phprs_uri_set_auth_source, phprs_uri_set_compressors,
    phprs_uri_set_option_as_bool, phprs_uri_set_option_as_int32, phprs_uri_set_option_as_int64,
    phprs_uri_set_option_as_utf8, phprs_uri_set_password, phprs_uri_set_read_concern,
    phprs_uri_set_read_prefs, phprs_uri_set_username, phprs_uri_set_write_concern,
    phprs_write_concern_append,
};
use super::options::{
    ReadConcernData, ReadPreferenceData, ServerApiData, WriteConcernData, make_read_concern,
    make_read_preference, make_write_concern, mode_from_str,
};
use super::session_monitoring::{SessionData, install_apm_on_client};
use super::{arg, has_arg, new_native_obj};

/* ---------- Shared Client Wrapper ---------- */

pub(super) struct SharedClient {
    pub(super) ptr: *mut MongocClientT,
    pub(super) uri: String,
    pub(super) apm_ctx: RefCell<*mut ApmCtxT>,
}

impl SharedClient {
    pub(super) fn new(ptr: *mut MongocClientT, uri: String) -> Rc<Self> {
        Rc::new(Self {
            ptr,
            uri,
            apm_ctx: RefCell::new(ptr::null_mut()),
        })
    }
}

impl Drop for SharedClient {
    fn drop(&mut self) {
        unsafe { phprs_client_destroy(self.ptr) };
        let apm = *self.apm_ctx.borrow();
        if !apm.is_null() {
            unsafe { phprs_apm_ctx_free(apm) };
        }
    }
}

/* ---------- Native Payloads ---------- */

pub(super) struct ManagerData {
    pub(super) client: Option<Rc<SharedClient>>,
    pub(super) subscribers: RefCell<Vec<ZObj>>,
}
impl NativeData for ManagerData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for sub in self.subscribers.borrow().iter() {
            visit(&Zval::Obj(sub.clone()));
        }
    }
}

pub(super) struct ServerData {
    pub(super) client: Rc<SharedClient>,
    pub(super) server_id: u32,
}
impl NativeData for ServerData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct CommandData {
    pub(super) document: Vec<u8>,
    pub(super) max_await_time_ms: Option<u32>,
}
impl NativeData for CommandData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct QueryData {
    pub(super) filter: Vec<u8>,
    pub(super) opts: Vec<u8>,
    pub(super) max_await_time_ms: Option<u32>,
    pub(super) read_concern: Option<ReadConcern>,
}
impl NativeData for QueryData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct CursorData {
    pub(super) client: Rc<SharedClient>,
    pub(super) cursor: *mut MongocCursorT,
    pub(super) server_id: u32,
    pub(super) type_map: RefCell<TypeMap>,
    pub(super) current_raw: RefCell<Option<Vec<u8>>>,
    pub(super) current_key: RefCell<i64>,
    pub(super) finished: RefCell<bool>,
    pub(super) session_ref: Option<ZObj>,
}
impl NativeData for CursorData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Some(s) = &self.session_ref {
            visit(&Zval::Obj(s.clone()));
        }
    }
}
impl Drop for CursorData {
    fn drop(&mut self) {
        if !self.cursor.is_null() {
            unsafe { phprs_cursor_destroy(self.cursor) };
        }
    }
}

#[derive(Clone)]
pub(super) enum BulkItem {
    Insert {
        doc: Vec<u8>,
    },
    UpdateOne {
        filter: Vec<u8>,
        update: Vec<u8>,
        opts: Vec<u8>,
    },
    UpdateMany {
        filter: Vec<u8>,
        update: Vec<u8>,
        opts: Vec<u8>,
    },
    ReplaceOne {
        filter: Vec<u8>,
        replacement: Vec<u8>,
        opts: Vec<u8>,
    },
    DeleteOne {
        filter: Vec<u8>,
        opts: Vec<u8>,
    },
    DeleteMany {
        filter: Vec<u8>,
        opts: Vec<u8>,
    },
}

pub(super) struct BulkWriteData {
    pub(super) ordered: bool,
    pub(super) bypass_document_validation: Option<bool>,
    pub(super) let_doc: Option<Vec<u8>>,
    pub(super) items: RefCell<Vec<BulkItem>>,
    pub(super) executed: RefCell<bool>,
}
impl NativeData for BulkWriteData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct WriteResultData {
    pub(super) client: Rc<SharedClient>,
    pub(super) server_id: u32,
    pub(super) reply: Vec<u8>,
    pub(super) acknowledged: bool,
}
impl NativeData for WriteResultData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct WriteErrorData {
    pub(super) code: i64,
    pub(super) index: i64,
    pub(super) message: String,
    pub(super) info: Option<Vec<u8>>,
}
impl NativeData for WriteErrorData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct WriteConcernErrorData {
    pub(super) code: i64,
    pub(super) message: String,
    pub(super) info: Option<Vec<u8>>,
}
impl NativeData for WriteConcernErrorData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

/* ---------- Allocators ---------- */

fn native_extra<T: NativeData + 'static>(data: T) -> Extra {
    Extra::Native(Box::new(data))
}

pub(super) fn create_manager(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(ManagerData {
        client: None,
        subscribers: RefCell::new(Vec::new()),
    })
}

pub(super) fn create_command(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(CommandData {
        document: BsonDoc::new().as_bytes().to_vec(),
        max_await_time_ms: None,
    })
}

pub(super) fn create_query(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(QueryData {
        filter: BsonDoc::new().as_bytes().to_vec(),
        opts: BsonDoc::new().as_bytes().to_vec(),
        max_await_time_ms: None,
        read_concern: None,
    })
}

pub(super) fn create_bulk_write(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(BulkWriteData {
        ordered: true,
        bypass_document_validation: None,
        let_doc: None,
        items: RefCell::new(Vec::new()),
        executed: RefCell::new(false),
    })
}

/* ---------- Helpers ---------- */

pub(super) fn make_server(vm: &mut Vm, client: Rc<SharedClient>, server_id: u32) -> Zval {
    new_native_obj(
        vm,
        "MongoDB\\Driver\\Server",
        ServerData { client, server_id },
    )
}

fn split_namespace(vm: &mut Vm, ns: &[u8]) -> Option<(CString, CString)> {
    let pos = ns.iter().position(|&b| b == b'.');
    let Some(dot) = pos else {
        throw_invalid_arg(
            vm,
            format!(
                "Invalid namespace provided: {}",
                String::from_utf8_lossy(ns)
            ),
        );
        return None;
    };
    let db = &ns[..dot];
    let coll = &ns[dot + 1..];
    if db.is_empty() || coll.is_empty() || db.contains(&0) || coll.contains(&0) {
        throw_invalid_arg(
            vm,
            format!(
                "Invalid namespace provided: {}",
                String::from_utf8_lossy(ns)
            ),
        );
        return None;
    }
    Some((cstr(db).ok()?, cstr(coll).ok()?))
}

fn server_type_int(type_str: &str) -> i64 {
    match type_str {
        "Standalone" => 1,
        "Mongos" => 2,
        "PossiblePrimary" => 3,
        "RSPrimary" => 4,
        "RSSecondary" => 5,
        "RSArbiter" => 6,
        "RSOther" => 7,
        "RSGhost" => 8,
        "LoadBalancer" => 9,
        _ => 0,
    }
}

/* ---------- Manager Methods ---------- */

pub(super) fn manager_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let uri_str = if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        let s = super::zstr_arg(vm, &arg(args, 0));
        if s.is_empty() {
            "mongodb://127.0.0.1/".to_string()
        } else {
            String::from_utf8_lossy(s.as_bytes()).into_owned()
        }
    } else {
        "mongodb://127.0.0.1/".to_string()
    };

    let Ok(uri_c) = cstr(uri_str.as_bytes()) else {
        throw_invalid_arg(vm, "URI cannot contain null bytes");
        return Zval::Null;
    };

    let mut uri = match super::ffi::MongocUri::new(&uri_c) {
        Ok(u) => u,
        Err(e) => {
            throw_invalid_arg(
                vm,
                format!(
                    "Failed to parse MongoDB URI: '{}'. {}",
                    uri_str,
                    e.message_str()
                ),
            );
            return Zval::Null;
        }
    };

    // Apply uriOptions (arg 1)
    if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let Zval::Arr(opts) = arg(args, 1) else {
            throw_invalid_arg(vm, "Expected uriOptions to be an array");
            return Zval::Null;
        };
        let entries: Vec<(Key, Zval)> = opts
            .iter()
            .map(|(k, v)| ((*k).clone(), (*v).clone()))
            .collect();
        for (k, v) in entries {
            let Key::Str(ks) = k else { continue };
            let key_bytes = ks.as_bytes();
            let key_lc = key_bytes.to_ascii_lowercase();
            match key_lc.as_slice() {
                b"username" => {
                    let s = super::zstr_arg(vm, &v);
                    if let Ok(cs) = cstr(s.as_bytes()) {
                        unsafe { phprs_uri_set_username(uri.as_mut_ptr(), cs.as_ptr()) };
                    }
                }
                b"password" => {
                    let s = super::zstr_arg(vm, &v);
                    if let Ok(cs) = cstr(s.as_bytes()) {
                        unsafe { phprs_uri_set_password(uri.as_mut_ptr(), cs.as_ptr()) };
                    }
                }
                b"authsource" => {
                    let s = super::zstr_arg(vm, &v);
                    if let Ok(cs) = cstr(s.as_bytes()) {
                        unsafe { phprs_uri_set_auth_source(uri.as_mut_ptr(), cs.as_ptr()) };
                    }
                }
                b"authmechanism" => {
                    let s = super::zstr_arg(vm, &v);
                    if let Ok(cs) = cstr(s.as_bytes()) {
                        unsafe { phprs_uri_set_auth_mechanism(uri.as_mut_ptr(), cs.as_ptr()) };
                    }
                }
                b"compressors" => {
                    let s = super::zstr_arg(vm, &v);
                    if let Ok(cs) = cstr(s.as_bytes()) {
                        unsafe { phprs_uri_set_compressors(uri.as_mut_ptr(), cs.as_ptr()) };
                    }
                }
                b"appname" => {
                    let s = super::zstr_arg(vm, &v);
                    if let Ok(cs) = cstr(s.as_bytes()) {
                        unsafe { phprs_uri_set_appname(uri.as_mut_ptr(), cs.as_ptr()) };
                    }
                }
                b"readpreference" => {
                    let s = super::zstr_arg(vm, &v);
                    if let Some(mode) = mode_from_str(s.as_bytes()) {
                        let rp = ReadPrefs::new(mode);
                        unsafe { phprs_uri_set_read_prefs(uri.as_mut_ptr(), rp.as_ptr()) };
                    } else {
                        throw_invalid_arg(vm, "Invalid readPreference option");
                        return Zval::Null;
                    }
                }
                b"readconcernlevel" => {
                    let s = super::zstr_arg(vm, &v);
                    if let Ok(cs) = cstr(s.as_bytes()) {
                        let mut rc = ReadConcern::new();
                        rc.set_level(&cs);
                        unsafe { phprs_uri_set_read_concern(uri.as_mut_ptr(), rc.as_ptr()) };
                    }
                }
                b"w" => {
                    let mut wc = WriteConcern::new();
                    match &v {
                        Zval::Long(i) => wc.set_w(*i as i32),
                        Zval::Str(s) if s.as_bytes() == b"majority" => {
                            wc.set_w(super::ffi::MONGOC_WRITE_CONCERN_W_MAJORITY);
                        }
                        Zval::Str(s) => {
                            if let Ok(cs) = cstr(s.as_bytes()) {
                                wc.set_wtag(&cs);
                            }
                        }
                        _ => {}
                    }
                    unsafe { phprs_uri_set_write_concern(uri.as_mut_ptr(), wc.as_ptr()) };
                }
                _ => {
                    if let Ok(opt_c) = cstr(key_bytes) {
                        match &v {
                            Zval::Bool(b) => {
                                unsafe {
                                    phprs_uri_set_option_as_bool(
                                        uri.as_mut_ptr(),
                                        opt_c.as_ptr(),
                                        i32::from(*b),
                                    )
                                };
                            }
                            Zval::Long(i) => {
                                if let Ok(i32v) = i32::try_from(*i) {
                                    let ok = unsafe {
                                        phprs_uri_set_option_as_int32(
                                            uri.as_mut_ptr(),
                                            opt_c.as_ptr(),
                                            i32v,
                                        )
                                    };
                                    if ok == 0 {
                                        unsafe {
                                            phprs_uri_set_option_as_int64(
                                                uri.as_mut_ptr(),
                                                opt_c.as_ptr(),
                                                *i,
                                            )
                                        };
                                    }
                                } else {
                                    unsafe {
                                        phprs_uri_set_option_as_int64(
                                            uri.as_mut_ptr(),
                                            opt_c.as_ptr(),
                                            *i,
                                        )
                                    };
                                }
                            }
                            Zval::Str(s) => {
                                if let Ok(vs) = cstr(s.as_bytes()) {
                                    unsafe {
                                        phprs_uri_set_option_as_utf8(
                                            uri.as_mut_ptr(),
                                            opt_c.as_ptr(),
                                            vs.as_ptr(),
                                        )
                                    };
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    let mut err = BsonError::default();
    let raw_client = unsafe { phprs_client_new_from_uri(uri.as_ptr(), &mut err) };
    if raw_client.is_null() {
        throw_invalid_arg(vm, err.message_str());
        return Zval::Null;
    }

    // Apply driverOptions (arg 2)
    if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
        let Zval::Arr(dopts) = arg(args, 2) else {
            unsafe { phprs_client_destroy(raw_client) };
            throw_invalid_arg(vm, "Expected driverOptions to be an array");
            return Zval::Null;
        };
        let entries: Vec<(Key, Zval)> = dopts
            .iter()
            .map(|(k, v)| ((*k).clone(), (*v).clone()))
            .collect();
        let mut pem_file: Option<CString> = None;
        let mut pem_pwd: Option<CString> = None;
        let mut ca_file: Option<CString> = None;
        let mut ca_dir: Option<CString> = None;
        let mut crl_file: Option<CString> = None;
        let mut weak_cert = false;
        let mut allow_invalid_host = false;
        let mut has_ssl = false;

        for (k, v) in entries {
            let Key::Str(ks) = k else { continue };
            match ks.as_bytes() {
                b"serverApi" => {
                    if let Zval::Obj(so) = &v
                        && let Some(Some(api)) =
                            so.native::<ServerApiData, _>(|sd| sd.inner.clone())
                    {
                        let mut serr = BsonError::default();
                        if unsafe {
                            phprs_client_set_server_api(raw_client, api.as_ptr(), &mut serr) == 0
                        } {
                            unsafe { phprs_client_destroy(raw_client) };
                            throw_invalid_arg(vm, serr.message_str());
                            return Zval::Null;
                        }
                    } else if !matches!(v, Zval::Null) {
                        unsafe { phprs_client_destroy(raw_client) };
                        throw_invalid_arg(
                            vm,
                            "Expected \"serverApi\" driver option to be MongoDB\\Driver\\ServerApi",
                        );
                        return Zval::Null;
                    }
                }
                b"pem_file" => {
                    pem_file = cstr(super::zstr_arg(vm, &v).as_bytes()).ok();
                    has_ssl = true;
                }
                b"pem_pwd" => {
                    pem_pwd = cstr(super::zstr_arg(vm, &v).as_bytes()).ok();
                    has_ssl = true;
                }
                b"ca_file" => {
                    ca_file = cstr(super::zstr_arg(vm, &v).as_bytes()).ok();
                    has_ssl = true;
                }
                b"ca_dir" => {
                    ca_dir = cstr(super::zstr_arg(vm, &v).as_bytes()).ok();
                    has_ssl = true;
                }
                b"crl_file" => {
                    crl_file = cstr(super::zstr_arg(vm, &v).as_bytes()).ok();
                    has_ssl = true;
                }
                b"weak_cert_validation" | b"allow_invalid_certificates" => {
                    weak_cert = truthy(&v);
                    has_ssl = true;
                }
                b"allow_invalid_hostname" => {
                    allow_invalid_host = truthy(&v);
                    has_ssl = true;
                }
                _ => {}
            }
        }
        if has_ssl {
            unsafe {
                phprs_client_set_ssl_opts(
                    raw_client,
                    pem_file.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                    pem_pwd.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                    ca_file.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                    ca_dir.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                    crl_file.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                    i32::from(weak_cert),
                    i32::from(allow_invalid_host),
                );
            }
        }
    }

    let shared = SharedClient::new(raw_client, uri.as_str());
    install_apm_on_client(&shared);

    this.native::<ManagerData, _>(|d| {
        d.client = Some(shared);
    });
    Zval::Null
}

fn get_manager_client(vm: &mut Vm) -> Option<Rc<SharedClient>> {
    let this = vm.this_object()?;
    let c = this
        .native::<ManagerData, _>(|d| d.client.clone())
        .flatten();
    if c.is_none() {
        throw_logic(vm, "MongoDB\\Driver\\Manager is not initialized");
    }
    c
}

pub(super) fn manager_get_read_preference(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(client) = get_manager_client(vm) else {
        return Zval::Null;
    };
    let rp = ReadPrefs::from_const(unsafe { phprs_client_get_read_prefs(client.ptr) })
        .unwrap_or_else(|| ReadPrefs::new(MONGOC_READ_PRIMARY));
    make_read_preference(vm, rp)
}

pub(super) fn manager_get_read_concern(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(client) = get_manager_client(vm) else {
        return Zval::Null;
    };
    let rc = ReadConcern::from_const(unsafe { phprs_client_get_read_concern(client.ptr) })
        .unwrap_or_else(ReadConcern::new);
    make_read_concern(vm, rc)
}

pub(super) fn manager_get_write_concern(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(client) = get_manager_client(vm) else {
        return Zval::Null;
    };
    let wc = WriteConcern::from_const(unsafe { phprs_client_get_write_concern(client.ptr) })
        .unwrap_or_else(WriteConcern::new);
    make_write_concern(vm, wc)
}

pub(super) fn manager_select_server(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(client) = get_manager_client(vm) else {
        return Zval::Null;
    };
    let rp_holder: Option<ReadPrefs> = if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        if let Zval::Obj(o) = arg(args, 0)
            && let Some(rp) = o.native::<ReadPreferenceData, _>(|d| d.inner.clone())
        {
            Some(rp)
        } else {
            throw_invalid_arg(
                vm,
                "Expected readPreference to be an instance of MongoDB\\Driver\\ReadPreference",
            );
            return Zval::Null;
        }
    } else {
        None
    };
    let rp_ptr: *const MongocReadPrefsT = rp_holder.as_ref().map_or(ptr::null(), |r| r.as_ptr());
    let for_writes = i32::from(rp_ptr.is_null());
    let mut err = BsonError::default();
    let sd_ptr = unsafe { phprs_client_select_server(client.ptr, for_writes, rp_ptr, &mut err) };
    let Some(sd) = (unsafe { ServerDesc::from_raw(sd_ptr) }) else {
        throw_mongoc_error(vm, &err, None);
        return Zval::Null;
    };
    make_server(vm, client, sd.id())
}

pub(super) fn manager_get_servers(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(client) = get_manager_client(vm) else {
        return ZArray::new().into();
    };
    let mut n: usize = 0;
    let sds = unsafe { phprs_client_get_server_descriptions(client.ptr, &mut n) };
    let mut items = Vec::with_capacity(n);
    if !sds.is_null() && n > 0 {
        let slice = unsafe { std::slice::from_raw_parts(sds, n) };
        for &sd_ptr in slice {
            let id = unsafe { super::ffi::phprs_server_description_id(sd_ptr) };
            items.push(make_server(vm, client.clone(), id));
        }
        unsafe { phprs_server_descriptions_destroy_all(sds, n) };
    }
    ZArray::from_list(items).into()
}

pub(super) fn manager_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut arr = ZArray::new();
    if let Some(client) = get_manager_client(vm) {
        arr.set(
            Key::Str(b"uri".as_slice().into()),
            super::zstr_val(client.uri.as_str()),
        );
    }
    arr.into()
}

/* ---------- Command / Query / Bulk Execution Core ---------- */

struct ExecOpts {
    read_prefs: Option<ReadPrefs>,
    opts_doc: BsonDoc,
    session_obj: Option<ZObj>,
    write_concern: Option<WriteConcern>,
}

fn parse_exec_opts(
    vm: &mut Vm,
    val: Option<&Zval>,
    server_id: Option<u32>,
) -> Result<ExecOpts, ()> {
    let mut opts_doc = BsonDoc::new();
    if let Some(sid) = server_id {
        opts_doc.append_int32(b"serverId", sid as i32);
    }
    let mut read_prefs = None;
    let mut session_obj = None;
    let mut write_concern = None;

    if let Some(v) = val {
        match v {
            Zval::Null => {}
            Zval::Obj(o) => {
                // Legacy shortcut: ReadPreference passed directly as options
                if let Some(rp) = o.native::<ReadPreferenceData, _>(|d| d.inner.clone()) {
                    read_prefs = Some(rp);
                } else {
                    throw_invalid_arg(vm, "Expected options to be an array or ReadPreference");
                    return Err(());
                }
            }
            Zval::Arr(arr) => {
                let entries: Vec<(Key, Zval)> = arr
                    .iter()
                    .map(|(k, v)| ((*k).clone(), (*v).clone()))
                    .collect();
                for (k, fv) in entries {
                    let Key::Str(ks) = k else { continue };
                    match ks.as_bytes() {
                        b"readPreference" => {
                            if let Zval::Obj(o) = &fv
                                && let Some(rp) =
                                    o.native::<ReadPreferenceData, _>(|d| d.inner.clone())
                            {
                                read_prefs = Some(rp);
                            } else if !matches!(fv, Zval::Null) {
                                throw_invalid_arg(
                                    vm,
                                    "Expected \"readPreference\" option to be MongoDB\\Driver\\ReadPreference",
                                );
                                return Err(());
                            }
                        }
                        b"readConcern" => {
                            if let Zval::Obj(o) = &fv
                                && let Some(mut copy) =
                                    o.native::<ReadConcernData, _>(|d| d.inner.clone())
                            {
                                unsafe {
                                    phprs_read_concern_append(
                                        copy.as_mut_ptr(),
                                        opts_doc.as_mut_ptr(),
                                    )
                                };
                            }
                        }
                        b"writeConcern" => {
                            if let Zval::Obj(o) = &fv
                                && let Some(mut copy) =
                                    o.native::<WriteConcernData, _>(|d| d.inner.clone())
                            {
                                unsafe {
                                    phprs_write_concern_append(
                                        copy.as_mut_ptr(),
                                        opts_doc.as_mut_ptr(),
                                    )
                                };
                                write_concern = Some(copy);
                            }
                        }
                        b"session" => {
                            if let Zval::Obj(o) = &fv
                                && let Some(ptr) = o.native::<SessionData, _>(|sd| *sd.ptr.borrow())
                            {
                                if ptr.is_null() {
                                    throw_invalid_arg(vm, "Cannot use ended session");
                                    return Err(());
                                }
                                let mut err = BsonError::default();
                                if unsafe {
                                    phprs_session_append(ptr, opts_doc.as_mut_ptr(), &mut err) == 0
                                } {
                                    throw_mongoc_error(vm, &err, None);
                                    return Err(());
                                }
                                session_obj = Some(o.clone());
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {
                throw_invalid_arg(vm, "Expected options to be an array");
                return Err(());
            }
        }
    }

    Ok(ExecOpts {
        read_prefs,
        opts_doc,
        session_obj,
        write_concern,
    })
}

fn execute_command_impl(
    vm: &mut Vm,
    client: Rc<SharedClient>,
    server_id: Option<u32>,
    args: &mut CallArgs,
    mode: i32,
) -> Zval {
    let db_s = super::zstr_arg(vm, &arg(args, 0));
    let Ok(db_c) = cstr(db_s.as_bytes()) else {
        throw_invalid_arg(vm, "Database name cannot contain null bytes");
        return Zval::Null;
    };
    let (cmd_bytes, max_await) = match arg(args, 1) {
        Zval::Obj(o) => {
            match o.native::<CommandData, _>(|cd| (cd.document.clone(), cd.max_await_time_ms)) {
                Some(pair) => pair,
                None => {
                    throw_invalid_arg(
                        vm,
                        "Expected command to be an instance of MongoDB\\Driver\\Command",
                    );
                    return Zval::Null;
                }
            }
        }
        _ => {
            throw_invalid_arg(
                vm,
                "Expected command to be an instance of MongoDB\\Driver\\Command",
            );
            return Zval::Null;
        }
    };
    let Some(cmd_doc) = BsonDoc::from_bytes(&cmd_bytes) else {
        throw_unexpected_value(vm, "Invalid command BSON document");
        return Zval::Null;
    };
    let opt_arg = if has_arg(args, 2) {
        Some(arg(args, 2))
    } else {
        None
    };
    let Ok(exec_opts) = parse_exec_opts(vm, opt_arg.as_ref(), server_id) else {
        return Zval::Null;
    };

    let mut reply_ptr: *mut BsonT = ptr::null_mut();
    let mut err = BsonError::default();
    let rp_ptr = exec_opts
        .read_prefs
        .as_ref()
        .map_or(ptr::null(), |r| r.as_ptr());

    let ok = super::session_monitoring::with_vm_apm(vm, || unsafe {
        phprs_client_command_with_opts(
            client.ptr,
            db_c.as_ptr(),
            cmd_doc.as_ptr(),
            rp_ptr,
            exec_opts.opts_doc.as_ptr(),
            &mut reply_ptr,
            &mut err,
            mode,
        )
    });

    if ok == 0 {
        let reply_doc = unsafe { BsonDoc::from_raw(reply_ptr) };
        throw_mongoc_error(vm, &err, reply_doc.as_ref());
        return Zval::Null;
    }

    let Some(reply_doc) = (unsafe { BsonDoc::from_raw(reply_ptr) }) else {
        throw_runtime(vm, "Command returned empty reply");
        return Zval::Null;
    };

    let has_cursor = reply_doc.iter().is_some_and(|mut it| {
        it.find(c"cursor") && it.bson_type() == super::ffi::BSON_TYPE_DOCUMENT
    });

    if !has_cursor {
        let sid = server_id.unwrap_or(0);
        return new_native_obj(
            vm,
            "MongoDB\\Driver\\Cursor",
            CursorData {
                client,
                cursor: ptr::null_mut(),
                server_id: sid,
                type_map: RefCell::new(TypeMap::default()),
                current_raw: RefCell::new(Some(reply_doc.as_bytes().to_vec())),
                current_key: RefCell::new(0),
                finished: RefCell::new(false),
                session_ref: exec_opts.session_obj,
            },
        );
    }

    // Build cursor from command reply (libmongoc handles firstBatch + getMore + killCursors)
    let mut cursor_opts = BsonDoc::new();
    if let Some(sid) = server_id {
        cursor_opts.append_int32(b"serverId", sid as i32);
    }
    if let Some(s) = &exec_opts.session_obj
        && let Some(sptr) = s.native::<SessionData, _>(|sd| *sd.ptr.borrow())
        && !sptr.is_null()
    {
        let mut serr = BsonError::default();
        unsafe { phprs_session_append(sptr, cursor_opts.as_mut_ptr(), &mut serr) };
    }

    let cursor_ptr = unsafe {
        phprs_cursor_new_from_command_reply_with_opts(
            client.ptr,
            reply_doc.into_raw(),
            cursor_opts.as_ptr(),
        )
    };
    if cursor_ptr.is_null() {
        throw_runtime(vm, "Failed to create cursor from command reply");
        return Zval::Null;
    }
    if let Some(ms) = max_await {
        unsafe { phprs_cursor_set_max_await_time_ms(cursor_ptr, ms) };
    }
    let sid = server_id.unwrap_or_else(|| unsafe { phprs_cursor_get_server_id(cursor_ptr) });

    make_cursor(vm, client, cursor_ptr, sid, exec_opts.session_obj)
}

fn execute_query_impl(
    vm: &mut Vm,
    client: Rc<SharedClient>,
    server_id: Option<u32>,
    args: &mut CallArgs,
) -> Zval {
    let ns_s = super::zstr_arg(vm, &arg(args, 0));
    let Some((db_c, coll_c)) = split_namespace(vm, ns_s.as_bytes()) else {
        return Zval::Null;
    };
    let (filter_bytes, qopts_bytes, max_await, q_rc) = match arg(args, 1) {
        Zval::Obj(o) => match o.native::<QueryData, _>(|qd| {
            (
                qd.filter.clone(),
                qd.opts.clone(),
                qd.max_await_time_ms,
                qd.read_concern.clone(),
            )
        }) {
            Some(tuple) => tuple,
            None => {
                throw_invalid_arg(
                    vm,
                    "Expected query to be an instance of MongoDB\\Driver\\Query",
                );
                return Zval::Null;
            }
        },
        _ => {
            throw_invalid_arg(
                vm,
                "Expected query to be an instance of MongoDB\\Driver\\Query",
            );
            return Zval::Null;
        }
    };
    let Some(filter_doc) = BsonDoc::from_bytes(&filter_bytes) else {
        throw_unexpected_value(vm, "Invalid query filter BSON");
        return Zval::Null;
    };
    let opt_arg = if has_arg(args, 2) {
        Some(arg(args, 2))
    } else {
        None
    };
    let Ok(mut exec_opts) = parse_exec_opts(vm, opt_arg.as_ref(), server_id) else {
        return Zval::Null;
    };

    // Merge query opts + exec opts into one BSON document
    let mut merged = BsonDoc::from_bytes(&qopts_bytes).unwrap_or_else(BsonDoc::new);
    if let Some(mut rc) = q_rc {
        unsafe { phprs_read_concern_append(rc.as_mut_ptr(), merged.as_mut_ptr()) };
    }
    if let Some(mut it) = exec_opts.opts_doc.iter() {
        while it.advance() {
            let k = it.key();
            if k == b"serverId" {
                merged.append_int32(k, it.as_int32());
            } else if k == b"sessionId" {
                merged.append_int64(k, it.as_int64());
            } else if k == b"readConcern"
                && let Some(sub) = BsonDoc::from_bytes(it.as_document_bytes())
            {
                merged.append_document(k, &sub);
            }
        }
    }
    let _ = &mut exec_opts;

    let rp_ptr = exec_opts
        .read_prefs
        .as_ref()
        .map_or(ptr::null(), |r| r.as_ptr());

    let cursor_ptr = unsafe {
        phprs_collection_find_with_opts(
            client.ptr,
            db_c.as_ptr(),
            coll_c.as_ptr(),
            filter_doc.as_ptr(),
            merged.as_ptr(),
            rp_ptr,
        )
    };
    if cursor_ptr.is_null() {
        throw_runtime(vm, "Failed to create query cursor");
        return Zval::Null;
    }
    if let Some(ms) = max_await {
        unsafe { phprs_cursor_set_max_await_time_ms(cursor_ptr, ms) };
    }

    // Eagerly advance to first document (matches ext-mongodb behavior where executeQuery sends find immediately)
    let mut first_doc: *const BsonT = ptr::null();
    let has_first = super::session_monitoring::with_vm_apm(vm, || unsafe {
        phprs_cursor_next(cursor_ptr, &mut first_doc)
    });
    let mut err = BsonError::default();
    let mut err_reply: *const BsonT = ptr::null();
    if unsafe { phprs_cursor_error_document(cursor_ptr, &mut err, &mut err_reply) != 0 } {
        let rep = BsonDoc::from_const_ptr(err_reply);
        unsafe { phprs_cursor_destroy(cursor_ptr) };
        throw_mongoc_error(vm, &err, rep.as_ref());
        return Zval::Null;
    }

    let sid = server_id.unwrap_or_else(|| unsafe { phprs_cursor_get_server_id(cursor_ptr) });
    let first_raw = if has_first != 0 {
        BsonDoc::from_const_ptr(first_doc).map(|d| d.as_bytes().to_vec())
    } else {
        None
    };

    new_native_obj(
        vm,
        "MongoDB\\Driver\\Cursor",
        CursorData {
            client,
            cursor: cursor_ptr,
            server_id: sid,
            type_map: RefCell::new(TypeMap::default()),
            current_raw: RefCell::new(first_raw.clone()),
            current_key: RefCell::new(0),
            finished: RefCell::new(first_raw.is_none()),
            session_ref: exec_opts.session_obj,
        },
    )
}

fn execute_bulk_write_impl(
    vm: &mut Vm,
    client: Rc<SharedClient>,
    server_id: Option<u32>,
    args: &mut CallArgs,
) -> Zval {
    let ns_s = super::zstr_arg(vm, &arg(args, 0));
    let Some((db_c, coll_c)) = split_namespace(vm, ns_s.as_bytes()) else {
        return Zval::Null;
    };
    let bulk_obj = match arg(args, 1) {
        Zval::Obj(o) if o.native::<BulkWriteData, _>(|_| ()).is_some() => o,
        _ => {
            throw_invalid_arg(
                vm,
                "Expected bulk to be an instance of MongoDB\\Driver\\BulkWrite",
            );
            return Zval::Null;
        }
    };
    let Some(res) = bulk_obj.native::<BulkWriteData, _>(|bd| {
        if *bd.executed.borrow() {
            Err("BulkWrite objects may only be executed once")
        } else if bd.items.borrow().is_empty() {
            Err("Cannot do an empty bulk write")
        } else {
            *bd.executed.borrow_mut() = true;
            Ok((
                bd.ordered,
                bd.bypass_document_validation,
                bd.let_doc.clone(),
                bd.items.borrow().clone(),
            ))
        }
    }) else {
        return Zval::Null;
    };
    let (ordered, bypass, let_doc, items) = match res {
        Ok(v) => v,
        Err(msg) => {
            throw_invalid_arg(vm, msg);
            return Zval::Null;
        }
    };

    let opt_arg = if has_arg(args, 2) {
        Some(arg(args, 2))
    } else {
        None
    };
    let Ok(exec_opts) = parse_exec_opts(vm, opt_arg.as_ref(), server_id) else {
        return Zval::Null;
    };

    let mut bulk_opts = BsonDoc::new();
    bulk_opts.append_bool(b"ordered", ordered);
    if let Some(mut wc) = exec_opts.write_concern.clone() {
        unsafe { phprs_write_concern_append(wc.as_mut_ptr(), bulk_opts.as_mut_ptr()) };
    }

    let bulk_ptr: *mut MongocBulkOpT = unsafe {
        phprs_bulk_new(
            client.ptr,
            db_c.as_ptr(),
            coll_c.as_ptr(),
            bulk_opts.as_ptr(),
        )
    };
    if bulk_ptr.is_null() {
        throw_runtime(vm, "Failed to create bulk operation");
        return Zval::Null;
    }
    if let Some(b) = bypass {
        unsafe { phprs_bulk_set_bypass_document_validation(bulk_ptr, i32::from(b)) };
    }
    if let Some(sid) = server_id {
        unsafe { phprs_bulk_set_server_id(bulk_ptr, sid) };
    }
    if let Some(ld) = let_doc.as_ref()
        && let Some(doc) = BsonDoc::from_bytes(ld)
    {
        unsafe { phprs_bulk_set_let(bulk_ptr, doc.as_ptr()) };
    }
    if let Some(s) = &exec_opts.session_obj
        && let Some(sptr) = s.native::<SessionData, _>(|sd| *sd.ptr.borrow())
        && !sptr.is_null()
    {
        unsafe { phprs_bulk_set_client_session(bulk_ptr, sptr) };
    }

    for item in items {
        let mut err = BsonError::default();
        let ok = match item {
            BulkItem::Insert { doc } => {
                let d = BsonDoc::from_bytes(&doc).unwrap_or_else(BsonDoc::new);
                unsafe { phprs_bulk_insert_with_opts(bulk_ptr, d.as_ptr(), ptr::null(), &mut err) }
            }
            BulkItem::UpdateOne {
                filter,
                update,
                opts,
            } => {
                let f = BsonDoc::from_bytes(&filter).unwrap_or_else(BsonDoc::new);
                let u = BsonDoc::from_bytes(&update).unwrap_or_else(BsonDoc::new);
                let o = BsonDoc::from_bytes(&opts).unwrap_or_else(BsonDoc::new);
                unsafe {
                    phprs_bulk_update_one_with_opts(
                        bulk_ptr,
                        f.as_ptr(),
                        u.as_ptr(),
                        o.as_ptr(),
                        &mut err,
                    )
                }
            }
            BulkItem::UpdateMany {
                filter,
                update,
                opts,
            } => {
                let f = BsonDoc::from_bytes(&filter).unwrap_or_else(BsonDoc::new);
                let u = BsonDoc::from_bytes(&update).unwrap_or_else(BsonDoc::new);
                let o = BsonDoc::from_bytes(&opts).unwrap_or_else(BsonDoc::new);
                unsafe {
                    phprs_bulk_update_many_with_opts(
                        bulk_ptr,
                        f.as_ptr(),
                        u.as_ptr(),
                        o.as_ptr(),
                        &mut err,
                    )
                }
            }
            BulkItem::ReplaceOne {
                filter,
                replacement,
                opts,
            } => {
                let f = BsonDoc::from_bytes(&filter).unwrap_or_else(BsonDoc::new);
                let r = BsonDoc::from_bytes(&replacement).unwrap_or_else(BsonDoc::new);
                let o = BsonDoc::from_bytes(&opts).unwrap_or_else(BsonDoc::new);
                unsafe {
                    phprs_bulk_replace_one_with_opts(
                        bulk_ptr,
                        f.as_ptr(),
                        r.as_ptr(),
                        o.as_ptr(),
                        &mut err,
                    )
                }
            }
            BulkItem::DeleteOne { filter, opts } => {
                let f = BsonDoc::from_bytes(&filter).unwrap_or_else(BsonDoc::new);
                let o = BsonDoc::from_bytes(&opts).unwrap_or_else(BsonDoc::new);
                unsafe {
                    phprs_bulk_remove_one_with_opts(bulk_ptr, f.as_ptr(), o.as_ptr(), &mut err)
                }
            }
            BulkItem::DeleteMany { filter, opts } => {
                let f = BsonDoc::from_bytes(&filter).unwrap_or_else(BsonDoc::new);
                let o = BsonDoc::from_bytes(&opts).unwrap_or_else(BsonDoc::new);
                unsafe {
                    phprs_bulk_remove_many_with_opts(bulk_ptr, f.as_ptr(), o.as_ptr(), &mut err)
                }
            }
        };
        if ok == 0 {
            unsafe { phprs_bulk_destroy(bulk_ptr) };
            throw_invalid_arg(vm, err.message_str());
            return Zval::Null;
        }
    }

    let mut reply_ptr: *mut BsonT = ptr::null_mut();
    let mut err = BsonError::default();
    let exec_sid = super::session_monitoring::with_vm_apm(vm, || unsafe {
        phprs_bulk_execute(bulk_ptr, &mut reply_ptr, &mut err)
    });
    unsafe { phprs_bulk_destroy(bulk_ptr) };

    let reply_doc = unsafe { BsonDoc::from_raw(reply_ptr) }.unwrap_or_else(BsonDoc::new);
    let acknowledged = exec_opts
        .write_concern
        .as_ref()
        .is_none_or(|wc| wc.is_acknowledged());

    let wr = new_native_obj(
        vm,
        "MongoDB\\Driver\\WriteResult",
        WriteResultData {
            client,
            server_id: if exec_sid != 0 {
                exec_sid
            } else {
                server_id.unwrap_or(0)
            },
            reply: reply_doc.as_bytes().to_vec(),
            acknowledged,
        },
    );

    if exec_sid == 0 {
        throw_bulk_write_error(vm, &err, wr, Some(&reply_doc));
        return Zval::Null;
    }

    wr
}

pub(super) fn manager_execute_command(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(c) = get_manager_client(vm) else {
        return Zval::Null;
    };
    execute_command_impl(vm, c, None, args, 0)
}
pub(super) fn manager_execute_read_command(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(c) = get_manager_client(vm) else {
        return Zval::Null;
    };
    execute_command_impl(vm, c, None, args, 1)
}
pub(super) fn manager_execute_write_command(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(c) = get_manager_client(vm) else {
        return Zval::Null;
    };
    execute_command_impl(vm, c, None, args, 2)
}
pub(super) fn manager_execute_read_write_command(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(c) = get_manager_client(vm) else {
        return Zval::Null;
    };
    execute_command_impl(vm, c, None, args, 3)
}
pub(super) fn manager_execute_query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(c) = get_manager_client(vm) else {
        return Zval::Null;
    };
    execute_query_impl(vm, c, None, args)
}
pub(super) fn manager_execute_bulk_write(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(c) = get_manager_client(vm) else {
        return Zval::Null;
    };
    execute_bulk_write_impl(vm, c, None, args)
}

/* ---------- Server Methods ---------- */

fn get_server_info(vm: &mut Vm) -> Option<(Rc<SharedClient>, u32, ServerDesc)> {
    let this = vm.this_object()?;
    let (client, sid) = this.native::<ServerData, _>(|d| (d.client.clone(), d.server_id))?;
    let sd_ptr = unsafe { phprs_client_get_server_description(client.ptr, sid) };
    let sd = unsafe { ServerDesc::from_raw(sd_ptr) }?;
    Some((client, sid, sd))
}

pub(super) fn server_execute_command(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((c, sid)) = this.native::<ServerData, _>(|d| (d.client.clone(), d.server_id)) else {
        return Zval::Null;
    };
    execute_command_impl(vm, c, Some(sid), args, 0)
}
pub(super) fn server_execute_read_command(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((c, sid)) = this.native::<ServerData, _>(|d| (d.client.clone(), d.server_id)) else {
        return Zval::Null;
    };
    execute_command_impl(vm, c, Some(sid), args, 1)
}
pub(super) fn server_execute_write_command(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((c, sid)) = this.native::<ServerData, _>(|d| (d.client.clone(), d.server_id)) else {
        return Zval::Null;
    };
    execute_command_impl(vm, c, Some(sid), args, 2)
}
pub(super) fn server_execute_read_write_command(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((c, sid)) = this.native::<ServerData, _>(|d| (d.client.clone(), d.server_id)) else {
        return Zval::Null;
    };
    execute_command_impl(vm, c, Some(sid), args, 3)
}
pub(super) fn server_execute_query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((c, sid)) = this.native::<ServerData, _>(|d| (d.client.clone(), d.server_id)) else {
        return Zval::Null;
    };
    execute_query_impl(vm, c, Some(sid), args)
}
pub(super) fn server_execute_bulk_write(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((c, sid)) = this.native::<ServerData, _>(|d| (d.client.clone(), d.server_id)) else {
        return Zval::Null;
    };
    execute_bulk_write_impl(vm, c, Some(sid), args)
}

pub(super) fn server_get_host(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match get_server_info(vm) {
        Some((_, _, sd)) => super::zstr_val(sd.host()),
        None => super::zstr_val(""),
    }
}
pub(super) fn server_get_port(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match get_server_info(vm) {
        Some((_, _, sd)) => Zval::Long(i64::from(sd.port())),
        None => Zval::Long(0),
    }
}
pub(super) fn server_get_type(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match get_server_info(vm) {
        Some((_, _, sd)) => Zval::Long(server_type_int(&sd.type_str())),
        None => Zval::Long(0),
    }
}
pub(super) fn server_get_latency(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match get_server_info(vm) {
        Some((_, _, sd)) => {
            let rtt = sd.rtt();
            if rtt < 0 { Zval::Null } else { Zval::Long(rtt) }
        }
        None => Zval::Null,
    }
}
pub(super) fn server_get_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match get_server_info(vm) {
        Some((_, _, sd)) => match sd.hello_response() {
            Some(doc) => {
                let tm = TypeMap {
                    root: super::bson_codec::TargetType::Array,
                    document: super::bson_codec::TargetType::Array,
                    ..TypeMap::default()
                };
                bson_to_php_with_tm(vm, doc.as_bytes(), &tm)
                    .unwrap_or_else(|_| ZArray::new().into())
            }
            None => ZArray::new().into(),
        },
        None => ZArray::new().into(),
    }
}
pub(super) fn server_get_tags(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some((_, _, sd)) = get_server_info(vm)
        && let Some(doc) = sd.hello_response()
        && let Some(mut it) = doc.iter()
        && it.find(c"tags")
    {
        let tm = TypeMap {
            root: super::bson_codec::TargetType::Array,
            ..TypeMap::default()
        };
        return bson_to_php_with_tm(vm, it.as_document_bytes(), &tm)
            .unwrap_or_else(|_| ZArray::new().into());
    }
    ZArray::new().into()
}
pub(super) fn server_is_primary(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ok = get_server_info(vm).is_some_and(|(_, _, sd)| sd.type_str() == "RSPrimary");
    Zval::Bool(ok)
}
pub(super) fn server_is_secondary(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ok = get_server_info(vm).is_some_and(|(_, _, sd)| sd.type_str() == "RSSecondary");
    Zval::Bool(ok)
}
pub(super) fn server_is_arbiter(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ok = get_server_info(vm).is_some_and(|(_, _, sd)| sd.type_str() == "RSArbiter");
    Zval::Bool(ok)
}
fn server_hello_bool(vm: &mut Vm, field: &std::ffi::CStr) -> Zval {
    let ok = get_server_info(vm).is_some_and(|(_, _, sd)| {
        sd.hello_response()
            .and_then(|d| d.iter().map(|mut it| it.find(field) && it.as_bool()))
            .unwrap_or(false)
    });
    Zval::Bool(ok)
}
pub(super) fn server_is_hidden(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    server_hello_bool(vm, c"hidden")
}
pub(super) fn server_is_passive(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    server_hello_bool(vm, c"passive")
}
pub(super) fn server_is_delayed(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ok = get_server_info(vm).is_some_and(|(_, _, sd)| {
        sd.hello_response()
            .and_then(|d| {
                d.iter()
                    .map(|mut it| it.find(c"secondaryDelaySecs") && it.as_int64() > 0)
            })
            .unwrap_or(false)
    });
    Zval::Bool(ok)
}
pub(super) fn server_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut arr = ZArray::new();
    if let Some((_, _, sd)) = get_server_info(vm) {
        arr.set(
            Key::Str(b"host".as_slice().into()),
            super::zstr_val(sd.host()),
        );
        arr.set(
            Key::Str(b"port".as_slice().into()),
            Zval::Long(i64::from(sd.port())),
        );
        arr.set(
            Key::Str(b"type".as_slice().into()),
            Zval::Long(server_type_int(&sd.type_str())),
        );
    }
    arr.into()
}

/* ---------- Command Methods ---------- */

pub(super) fn command_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let doc = match php_to_bson(vm, &arg(args, 0)) {
        Ok(d) => d,
        Err(_) => return Zval::Null,
    };
    let mut max_await = None;
    if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let Zval::Arr(opts) = arg(args, 1) else {
            throw_invalid_arg(vm, "Expected commandOptions to be an array");
            return Zval::Null;
        };
        if let Some(v) = opts
            .get(&Key::Str(b"maxAwaitTimeMS".as_slice().into()))
            .map(|v| (*v).clone())
        {
            let ms = to_long(&v);
            if ms < 0 || ms > i64::from(u32::MAX) {
                throw_invalid_arg(
                    vm,
                    "Expected maxAwaitTimeMS to be a 32-bit unsigned integer",
                );
                return Zval::Null;
            }
            max_await = Some(ms as u32);
        }
    }
    this.native::<CommandData, _>(|d| {
        d.document = doc.as_bytes().to_vec();
        d.max_await_time_ms = max_await;
    });
    Zval::Null
}

pub(super) fn command_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut arr = ZArray::new();
    if let Some(this) = vm.this_object()
        && let Some(bytes) = this.native::<CommandData, _>(|d| d.document.clone())
        && let Ok(v) = bson_to_php(vm, &bytes, None)
    {
        arr.set(Key::Str(b"command".as_slice().into()), v);
    }
    arr.into()
}

/* ---------- Query Methods ---------- */

pub(super) fn query_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let filter = match php_to_bson(vm, &arg(args, 0)) {
        Ok(d) => d,
        Err(_) => return Zval::Null,
    };
    let mut opts_doc = BsonDoc::new();
    let mut max_await = None;
    let mut read_concern = None;

    if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let Zval::Arr(opts) = arg(args, 1) else {
            throw_invalid_arg(vm, "Expected queryOptions to be an array");
            return Zval::Null;
        };
        let entries: Vec<(Key, Zval)> = opts
            .iter()
            .map(|(k, v)| ((*k).clone(), (*v).clone()))
            .collect();
        for (k, v) in entries {
            let Key::Str(ks) = k else { continue };
            match ks.as_bytes() {
                b"maxAwaitTimeMS" => {
                    let ms = to_long(&v);
                    if ms < 0 || ms > i64::from(u32::MAX) {
                        throw_invalid_arg(
                            vm,
                            "Expected maxAwaitTimeMS to be a 32-bit unsigned integer",
                        );
                        return Zval::Null;
                    }
                    max_await = Some(ms as u32);
                    opts_doc.append_int64(b"maxAwaitTimeMS", ms);
                }
                b"readConcern" => {
                    if let Zval::Obj(o) = &v
                        && let Some(rc) = o.native::<ReadConcernData, _>(|d| d.inner.clone())
                    {
                        read_concern = Some(rc);
                    } else {
                        throw_invalid_arg(
                            vm,
                            "Expected \"readConcern\" option to be MongoDB\\Driver\\ReadConcern",
                        );
                        return Zval::Null;
                    }
                }
                b"projection" | b"sort" | b"collation" | b"min" | b"max" | b"let" => {
                    match php_to_bson(vm, &v) {
                        Ok(sub) => {
                            opts_doc.append_document(ks.as_bytes(), &sub);
                        }
                        Err(_) => return Zval::Null,
                    }
                }
                b"hint" => match &v {
                    Zval::Str(s) => {
                        opts_doc.append_utf8(b"hint", s.as_bytes());
                    }
                    Zval::Arr(_) | Zval::Obj(_) => match php_to_bson(vm, &v) {
                        Ok(sub) => {
                            opts_doc.append_document(b"hint", &sub);
                        }
                        Err(_) => return Zval::Null,
                    },
                    _ => {
                        throw_invalid_arg(
                            vm,
                            "Expected \"hint\" option to be string, array, or object",
                        );
                        return Zval::Null;
                    }
                },
                b"limit" | b"skip" | b"batchSize" | b"maxTimeMS" => {
                    let n = to_long(&v);
                    opts_doc.append_int64(ks.as_bytes(), n);
                }
                b"tailable"
                | b"awaitData"
                | b"noCursorTimeout"
                | b"allowPartialResults"
                | b"singleBatch"
                | b"returnKey"
                | b"showRecordId"
                | b"allowDiskUse" => {
                    opts_doc.append_bool(ks.as_bytes(), truthy(&v));
                }
                b"comment" => {
                    if let Zval::Str(s) = &v {
                        opts_doc.append_utf8(b"comment", s.as_bytes());
                    }
                }
                _ => {}
            }
        }
    }

    this.native::<QueryData, _>(|d| {
        d.filter = filter.as_bytes().to_vec();
        d.opts = opts_doc.as_bytes().to_vec();
        d.max_await_time_ms = max_await;
        d.read_concern = read_concern;
    });
    Zval::Null
}

pub(super) fn query_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut arr = ZArray::new();
    if let Some(this) = vm.this_object()
        && let Some((filter, opts)) =
            this.native::<QueryData, _>(|d| (d.filter.clone(), d.opts.clone()))
    {
        if let Ok(f) = bson_to_php(vm, &filter, None) {
            arr.set(Key::Str(b"filter".as_slice().into()), f);
        }
        if let Ok(o) = bson_to_php(vm, &opts, None) {
            arr.set(Key::Str(b"options".as_slice().into()), o);
        }
    }
    arr.into()
}

/* ---------- Cursor Methods ---------- */

fn make_cursor(
    vm: &mut Vm,
    client: Rc<SharedClient>,
    cursor: *mut MongocCursorT,
    server_id: u32,
    session_ref: Option<ZObj>,
) -> Zval {
    let mut first_doc: *const BsonT = ptr::null();
    let has_first = super::session_monitoring::with_vm_apm(vm, || unsafe {
        phprs_cursor_next(cursor, &mut first_doc)
    });
    let first_raw = if has_first != 0 {
        BsonDoc::from_const_ptr(first_doc).map(|d| d.as_bytes().to_vec())
    } else {
        None
    };
    new_native_obj(
        vm,
        "MongoDB\\Driver\\Cursor",
        CursorData {
            client,
            cursor,
            server_id,
            type_map: RefCell::new(TypeMap::default()),
            current_raw: RefCell::new(first_raw.clone()),
            current_key: RefCell::new(0),
            finished: RefCell::new(first_raw.is_none()),
            session_ref,
        },
    )
}

fn cursor_advance(vm: &mut Vm, obj: &ZObj) {
    let Some(cursor_ptr) = obj
        .native::<CursorData, _>(|d| {
            if *d.finished.borrow() {
                return None;
            }
            if d.cursor.is_null() {
                *d.current_raw.borrow_mut() = None;
                *d.finished.borrow_mut() = true;
                return None;
            }
            Some(d.cursor)
        })
        .flatten()
    else {
        return;
    };
    let mut doc_ptr: *const BsonT = ptr::null();
    let ok = super::session_monitoring::with_vm_apm(vm, || unsafe {
        phprs_cursor_next(cursor_ptr, &mut doc_ptr)
    });
    if ok != 0 {
        let raw = BsonDoc::from_const_ptr(doc_ptr).map(|d| d.as_bytes().to_vec());
        obj.native::<CursorData, _>(|d| {
            *d.current_raw.borrow_mut() = raw;
            *d.current_key.borrow_mut() += 1;
        });
    } else {
        let mut err = BsonError::default();
        let mut err_reply: *const BsonT = ptr::null();
        let has_err =
            unsafe { phprs_cursor_error_document(cursor_ptr, &mut err, &mut err_reply) != 0 };
        obj.native::<CursorData, _>(|d| {
            *d.current_raw.borrow_mut() = None;
            *d.finished.borrow_mut() = true;
        });
        if has_err {
            let rep = BsonDoc::from_const_ptr(err_reply);
            throw_mongoc_error(vm, &err, rep.as_ref());
        }
    }
}

pub(super) fn cursor_rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if this
        .native::<CursorData, _>(|d| *d.current_key.borrow() > 0)
        .unwrap_or(false)
    {
        throw_logic(vm, "Cursors cannot rewind after starting iteration");
    }
    Zval::Null
}

pub(super) fn cursor_valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ok = vm
        .this_object()
        .and_then(|o| o.native::<CursorData, _>(|d| d.current_raw.borrow().is_some()))
        .unwrap_or(false);
    Zval::Bool(ok)
}

pub(super) fn cursor_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((raw, tm)) = this
        .native::<CursorData, _>(|d| (d.current_raw.borrow().clone(), d.type_map.borrow().clone()))
    else {
        return Zval::Null;
    };
    match raw {
        Some(bytes) => bson_to_php_with_tm(vm, &bytes, &tm).unwrap_or(Zval::Null),
        None => Zval::Null,
    }
}

pub(super) fn cursor_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let k = vm
        .this_object()
        .and_then(|o| o.native::<CursorData, _>(|d| *d.current_key.borrow()))
        .unwrap_or(0);
    Zval::Long(k)
}

pub(super) fn cursor_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    cursor_advance(vm, &this);
    Zval::Null
}

pub(super) fn cursor_to_array(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return ZArray::new().into();
    };
    let mut out = Vec::new();
    while let Some((raw, tm)) = this
        .native::<CursorData, _>(|d| (d.current_raw.borrow().clone(), d.type_map.borrow().clone()))
    {
        let Some(bytes) = raw else { break };
        match bson_to_php_with_tm(vm, &bytes, &tm) {
            Ok(v) => out.push(v),
            Err(_) => return Zval::Null,
        }
        cursor_advance(vm, &this);
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    ZArray::from_list(out).into()
}

pub(super) fn cursor_set_type_map(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let val = arg(args, 0);
    if let Ok(tm) = parse_type_map(vm, Some(&val)) {
        this.native::<CursorData, _>(|d| {
            *d.type_map.borrow_mut() = tm;
        });
    }
    Zval::Null
}

pub(super) fn cursor_get_id(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let id = vm
        .this_object()
        .and_then(|o| {
            o.native::<CursorData, _>(|d| {
                if d.cursor.is_null() {
                    0
                } else {
                    unsafe { phprs_cursor_get_id(d.cursor) }
                }
            })
        })
        .unwrap_or(0);
    super::bson_types::make_int64(vm, id)
}

pub(super) fn cursor_get_server(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((c, sid)) = this.native::<CursorData, _>(|d| (d.client.clone(), d.server_id)) else {
        return Zval::Null;
    };
    make_server(vm, c, sid)
}

pub(super) fn cursor_is_dead(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let dead = vm
        .this_object()
        .and_then(|o| {
            o.native::<CursorData, _>(|d| {
                *d.finished.borrow()
                    || d.cursor.is_null()
                    || unsafe { phprs_cursor_more(d.cursor) == 0 }
            })
        })
        .unwrap_or(true);
    Zval::Bool(dead)
}

/* ---------- BulkWrite Methods ---------- */

pub(super) fn bulk_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let mut ordered = true;
    let mut bypass = None;
    let mut let_doc = None;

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
                b"ordered" => ordered = truthy(&v),
                b"bypassDocumentValidation" => bypass = Some(truthy(&v)),
                b"let" => match php_to_bson(vm, &v) {
                    Ok(doc) => let_doc = Some(doc.as_bytes().to_vec()),
                    Err(_) => return Zval::Null,
                },
                _ => {}
            }
        }
    }
    this.native::<BulkWriteData, _>(|d| {
        d.ordered = ordered;
        d.bypass_document_validation = bypass;
        d.let_doc = let_doc;
    });
    Zval::Null
}

pub(super) fn bulk_insert(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let mut doc = match php_to_bson(vm, &arg(args, 0)) {
        Ok(d) => d,
        Err(_) => return Zval::Null,
    };
    let has_id = doc.iter().is_some_and(|mut it| it.find(c"_id"));
    let ret_id = if has_id {
        if let Some(mut it) = doc.iter()
            && it.find(c"_id")
        {
            super::bson_codec::iter_value_to_php_bson(vm, &it).unwrap_or(Zval::Null)
        } else {
            Zval::Null
        }
    } else {
        let oid = oid_generate();
        let mut with_id = BsonDoc::new();
        with_id.append_oid(b"_id", &oid);
        if let Some(mut it) = doc.iter() {
            // Re-encode with _id first by copying original fields via raw bson or appending after _id
            let _ = &mut it;
        }
        // Simple & exact: append _id directly to doc (MongoDB server accepts _id anywhere in insert doc)
        doc.append_oid(b"_id", &oid);
        make_oid(vm, oid)
    };
    this.native::<BulkWriteData, _>(|d| {
        d.items.borrow_mut().push(BulkItem::Insert {
            doc: doc.as_bytes().to_vec(),
        });
    });
    ret_id
}

fn is_update_doc(doc: &BsonDoc) -> bool {
    if let Some(mut it) = doc.iter()
        && it.advance()
    {
        return it.key().starts_with(b"$");
    }
    false
}

pub(super) fn bulk_update(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let filter = match php_to_bson(vm, &arg(args, 0)) {
        Ok(d) => d,
        Err(_) => return Zval::Null,
    };
    let new_obj = match php_to_bson(vm, &arg(args, 1)) {
        Ok(d) => d,
        Err(_) => return Zval::Null,
    };
    let mut multi = false;
    let mut opts_doc = BsonDoc::new();
    if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
        let Zval::Arr(opts) = arg(args, 2) else {
            throw_invalid_arg(vm, "Expected updateOptions to be an array");
            return Zval::Null;
        };
        let entries: Vec<(Key, Zval)> = opts
            .iter()
            .map(|(k, v)| ((*k).clone(), (*v).clone()))
            .collect();
        for (k, v) in entries {
            let Key::Str(ks) = k else { continue };
            match ks.as_bytes() {
                b"multi" => multi = truthy(&v),
                b"upsert" => {
                    opts_doc.append_bool(b"upsert", truthy(&v));
                }
                b"collation" | b"sort" => match php_to_bson(vm, &v) {
                    Ok(sub) => {
                        opts_doc.append_document(ks.as_bytes(), &sub);
                    }
                    Err(_) => return Zval::Null,
                },
                b"arrayFilters" => match super::bson_codec::php_array_to_bson(vm, &v) {
                    Ok(sub) => {
                        opts_doc.append_array(b"arrayFilters", &sub);
                    }
                    Err(_) => return Zval::Null,
                },
                b"hint" => match &v {
                    Zval::Str(s) => {
                        opts_doc.append_utf8(b"hint", s.as_bytes());
                    }
                    Zval::Arr(_) | Zval::Obj(_) => match php_to_bson(vm, &v) {
                        Ok(sub) => {
                            opts_doc.append_document(b"hint", &sub);
                        }
                        Err(_) => return Zval::Null,
                    },
                    _ => {}
                },
                _ => {}
            }
        }
    }

    let item = if is_update_doc(&new_obj) {
        if multi {
            BulkItem::UpdateMany {
                filter: filter.as_bytes().to_vec(),
                update: new_obj.as_bytes().to_vec(),
                opts: opts_doc.as_bytes().to_vec(),
            }
        } else {
            BulkItem::UpdateOne {
                filter: filter.as_bytes().to_vec(),
                update: new_obj.as_bytes().to_vec(),
                opts: opts_doc.as_bytes().to_vec(),
            }
        }
    } else {
        if multi {
            throw_invalid_arg(
                vm,
                "Replacement document cannot be used with \"multi\" => true",
            );
            return Zval::Null;
        }
        BulkItem::ReplaceOne {
            filter: filter.as_bytes().to_vec(),
            replacement: new_obj.as_bytes().to_vec(),
            opts: opts_doc.as_bytes().to_vec(),
        }
    };
    this.native::<BulkWriteData, _>(|d| {
        d.items.borrow_mut().push(item);
    });
    Zval::Null
}

pub(super) fn bulk_delete(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let filter = match php_to_bson(vm, &arg(args, 0)) {
        Ok(d) => d,
        Err(_) => return Zval::Null,
    };
    let mut limit_one = false;
    let mut opts_doc = BsonDoc::new();
    if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let Zval::Arr(opts) = arg(args, 1) else {
            throw_invalid_arg(vm, "Expected deleteOptions to be an array");
            return Zval::Null;
        };
        let entries: Vec<(Key, Zval)> = opts
            .iter()
            .map(|(k, v)| ((*k).clone(), (*v).clone()))
            .collect();
        for (k, v) in entries {
            let Key::Str(ks) = k else { continue };
            match ks.as_bytes() {
                b"limit" => {
                    limit_one = to_long(&v) != 0;
                }
                b"collation" => match php_to_bson(vm, &v) {
                    Ok(sub) => {
                        opts_doc.append_document(b"collation", &sub);
                    }
                    Err(_) => return Zval::Null,
                },
                b"hint" => match &v {
                    Zval::Str(s) => {
                        opts_doc.append_utf8(b"hint", s.as_bytes());
                    }
                    Zval::Arr(_) | Zval::Obj(_) => match php_to_bson(vm, &v) {
                        Ok(sub) => {
                            opts_doc.append_document(b"hint", &sub);
                        }
                        Err(_) => return Zval::Null,
                    },
                    _ => {}
                },
                _ => {}
            }
        }
    }
    let item = if limit_one {
        BulkItem::DeleteOne {
            filter: filter.as_bytes().to_vec(),
            opts: opts_doc.as_bytes().to_vec(),
        }
    } else {
        BulkItem::DeleteMany {
            filter: filter.as_bytes().to_vec(),
            opts: opts_doc.as_bytes().to_vec(),
        }
    };
    this.native::<BulkWriteData, _>(|d| {
        d.items.borrow_mut().push(item);
    });
    Zval::Null
}

pub(super) fn bulk_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let n = vm
        .this_object()
        .and_then(|o| o.native::<BulkWriteData, _>(|d| d.items.borrow().len() as i64))
        .unwrap_or(0);
    Zval::Long(n)
}

/* ---------- WriteResult / WriteError / WriteConcernError Methods ---------- */

fn wr_reply_int(vm: &mut Vm, field: &std::ffi::CStr) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((acknowledged, reply)) =
        this.native::<WriteResultData, _>(|d| (d.acknowledged, d.reply.clone()))
    else {
        return Zval::Null;
    };
    if !acknowledged {
        return Zval::Null;
    }
    let val = BsonDoc::from_bytes(&reply)
        .and_then(|doc| {
            let mut it = doc.iter()?;
            if it.find(field) {
                match it.bson_type() {
                    super::ffi::BSON_TYPE_INT32 => Some(i64::from(it.as_int32())),
                    super::ffi::BSON_TYPE_INT64 => Some(it.as_int64()),
                    _ => None,
                }
            } else {
                Some(0)
            }
        })
        .unwrap_or(0);
    Zval::Long(val)
}

pub(super) fn wr_get_inserted_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    wr_reply_int(vm, c"nInserted")
}
pub(super) fn wr_get_matched_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    wr_reply_int(vm, c"nMatched")
}
pub(super) fn wr_get_modified_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    wr_reply_int(vm, c"nModified")
}
pub(super) fn wr_get_deleted_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    wr_reply_int(vm, c"nRemoved")
}
pub(super) fn wr_get_upserted_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    wr_reply_int(vm, c"nUpserted")
}
pub(super) fn wr_is_acknowledged(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ok = vm
        .this_object()
        .and_then(|o| o.native::<WriteResultData, _>(|d| d.acknowledged))
        .unwrap_or(true);
    Zval::Bool(ok)
}
pub(super) fn wr_get_server(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((c, sid)) = this.native::<WriteResultData, _>(|d| (d.client.clone(), d.server_id))
    else {
        return Zval::Null;
    };
    make_server(vm, c, sid)
}
pub(super) fn wr_get_upserted_ids(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return ZArray::new().into();
    };
    let Some(reply) = this.native::<WriteResultData, _>(|d| d.reply.clone()) else {
        return ZArray::new().into();
    };
    let mut arr = ZArray::new();
    if let Some(doc) = BsonDoc::from_bytes(&reply)
        && let Some(mut it) = doc.iter()
        && it.find(c"upserted")
        && let Some(uarr) = BsonDoc::from_bytes(it.as_array_bytes())
        && let Some(mut uit) = uarr.iter()
    {
        while uit.advance() {
            if let Some(entry) = BsonDoc::from_bytes(uit.as_document_bytes())
                && let Some(mut eit) = entry.iter()
            {
                let mut idx: i64 = 0;
                let mut id_val = Zval::Null;
                while eit.advance() {
                    if eit.key() == b"index" {
                        idx = i64::from(eit.as_int32());
                    } else if eit.key() == b"_id" {
                        id_val = super::bson_codec::iter_value_to_php_bson(vm, &eit)
                            .unwrap_or(Zval::Null);
                    }
                }
                arr.set(Key::Int(idx), id_val);
            }
        }
    }
    arr.into()
}

pub(super) fn wr_get_write_errors(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return ZArray::new().into();
    };
    let Some(reply) = this.native::<WriteResultData, _>(|d| d.reply.clone()) else {
        return ZArray::new().into();
    };
    let mut list = Vec::new();
    if let Some(doc) = BsonDoc::from_bytes(&reply)
        && let Some(mut it) = doc.iter()
        && it.find(c"writeErrors")
        && let Some(earr) = BsonDoc::from_bytes(it.as_array_bytes())
        && let Some(mut eit) = earr.iter()
    {
        while eit.advance() {
            if let Some(entry) = BsonDoc::from_bytes(eit.as_document_bytes())
                && let Some(mut fit) = entry.iter()
            {
                let mut code = 0i64;
                let mut index = 0i64;
                let mut message = String::new();
                let mut info = None;
                while fit.advance() {
                    match fit.key() {
                        b"code" => code = i64::from(fit.as_int32()),
                        b"index" => index = i64::from(fit.as_int32()),
                        b"errmsg" => {
                            message = String::from_utf8_lossy(fit.as_utf8()).into_owned();
                        }
                        b"errInfo" => {
                            info = Some(fit.as_document_bytes().to_vec());
                        }
                        _ => {}
                    }
                }
                list.push(new_native_obj(
                    vm,
                    "MongoDB\\Driver\\WriteError",
                    WriteErrorData {
                        code,
                        index,
                        message,
                        info,
                    },
                ));
            }
        }
    }
    ZArray::from_list(list).into()
}

pub(super) fn wr_get_write_concern_error(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some(reply) = this.native::<WriteResultData, _>(|d| d.reply.clone()) else {
        return Zval::Null;
    };
    if let Some(doc) = BsonDoc::from_bytes(&reply)
        && let Some(mut it) = doc.iter()
        && it.find(c"writeConcernErrors")
        && let Some(earr) = BsonDoc::from_bytes(it.as_array_bytes())
        && let Some(mut eit) = earr.iter()
        && eit.advance()
        && let Some(entry) = BsonDoc::from_bytes(eit.as_document_bytes())
        && let Some(mut fit) = entry.iter()
    {
        let mut code = 0i64;
        let mut message = String::new();
        let mut info = None;
        while fit.advance() {
            match fit.key() {
                b"code" => code = i64::from(fit.as_int32()),
                b"errmsg" => message = String::from_utf8_lossy(fit.as_utf8()).into_owned(),
                b"errInfo" => info = Some(fit.as_document_bytes().to_vec()),
                _ => {}
            }
        }
        return new_native_obj(
            vm,
            "MongoDB\\Driver\\WriteConcernError",
            WriteConcernErrorData {
                code,
                message,
                info,
            },
        );
    }
    Zval::Null
}

pub(super) fn we_get_code(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(
        vm.this_object()
            .and_then(|o| o.native::<WriteErrorData, _>(|d| d.code))
            .unwrap_or(0),
    )
}
pub(super) fn we_get_index(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(
        vm.this_object()
            .and_then(|o| o.native::<WriteErrorData, _>(|d| d.index))
            .unwrap_or(0),
    )
}
pub(super) fn we_get_message(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<WriteErrorData, _>(|d| d.message.clone()))
            .unwrap_or_default(),
    )
}
pub(super) fn we_get_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let info = vm
        .this_object()
        .and_then(|o| o.native::<WriteErrorData, _>(|d| d.info.clone()).flatten());
    match info {
        Some(bytes) => bson_to_php(vm, &bytes, None).unwrap_or(Zval::Null),
        None => Zval::Null,
    }
}

pub(super) fn wce_get_code(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(
        vm.this_object()
            .and_then(|o| o.native::<WriteConcernErrorData, _>(|d| d.code))
            .unwrap_or(0),
    )
}
pub(super) fn wce_get_message(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::zstr_val(
        vm.this_object()
            .and_then(|o| o.native::<WriteConcernErrorData, _>(|d| d.message.clone()))
            .unwrap_or_default(),
    )
}
pub(super) fn wce_get_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let info = vm.this_object().and_then(|o| {
        o.native::<WriteConcernErrorData, _>(|d| d.info.clone())
            .flatten()
    });
    match info {
        Some(bytes) => bson_to_php(vm, &bytes, None).unwrap_or(Zval::Null),
        None => Zval::Null,
    }
}
