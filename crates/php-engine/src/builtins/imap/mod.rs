//! Pure-Rust PHP `ext-imap` implementation (IMAP4rev1 + POP3 + MIME/RFC 822).
#![forbid(unsafe_code)]

mod bodystruct;
mod compose;
mod constants;
mod encoding;
mod imap_proto;
mod pop3_proto;
mod rfc822;
mod spec;
mod transport;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use crate::array::{ArrayHandle, BoxArray, Key, ZArray};
use crate::builtins::BuiltinClass;
use crate::builtins::extensions::ExtensionDefinition;
use crate::builtins::{arg, has_arg, streams};
use crate::class::ClassEntry;
use crate::extension::{ClassDefinition, FunctionDefinition, IniAccess, IniDefinition};
use crate::object::{Extra, NativeData, ZObj};
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::{ZStr, Zval};

use bodystruct::BodyPart;
use constants::*;
use imap_proto::{ImapSession, SExpr};
use pop3_proto::Pop3Session;
use spec::{MailboxSpec, Protocol, TlsMode};
use transport::{ConnectConfig, Transport};

type CallArgs = crate::args::Arguments;

/// Helper to set a dynamic property on a `stdClass` `ZObj`.
pub(super) fn set_std_prop(obj: &ZObj, key: &str, val: Zval) {
    let mut dyn_props = obj.dyn_props.borrow_mut();
    let arr = dyn_props.get_or_insert_with(|| BoxArray::new(ZArray::new()));
    arr.set(Key::Str(ZStr::new(key.as_bytes().to_vec())), val);
}

const INI: &[IniDefinition] = &[IniDefinition {
    name: "imap.enable_insecure_rsh",
    default: Some(b"0"),
    access: IniAccess::SYSTEM,
    on_modify: None,
}];

const CONNECTION_CLASS: ClassDefinition = ClassDefinition {
    name: "IMAP\\Connection",
    declaration: "namespace IMAP; final class Connection {}",
    handlers: &BuiltinClass {
        no_new: true,
        no_clone: true,
        ctor_error: Some("Cannot directly construct IMAP\\Connection, use imap_open() instead"),
        create: Some(create_connection),
        ..BuiltinClass::new("imap\\connection", &[])
    },
    clone: None,
};

const CLASSES: &[ClassDefinition] = &[CONNECTION_CLASS];

/// Per-request IMAP globals (errors, alerts, timeouts).
#[derive(Default)]
struct ImapGlobals {
    errors: Vec<String>,
    alerts: Vec<String>,
    open_timeout: i64,
    read_timeout: i64,
    write_timeout: i64,
    close_timeout: i64,
}

enum Session {
    Imap(ImapSession),
    Pop3(Pop3Session),
}

struct ImapConn {
    session: Option<Session>,
}

impl NativeData for ImapConn {
    fn trace(&self, _visit: &mut dyn FnMut(&Zval)) {}
}

impl Drop for ImapConn {
    fn drop(&mut self) {
        if let Some(mut sess) = self.session.take() {
            match &mut sess {
                Session::Imap(i) => i.close(false),
                Session::Pop3(p) => p.close(false),
            }
        }
    }
}

fn create_connection(_vm: &mut Vm, _class: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(ImapConn { session: None }))
}

fn rinit(vm: &mut Vm) {
    if let Ok(state) = vm.extension_state(b"imap") {
        let _ = state.initialize(RefCell::new(ImapGlobals::default()));
    }
}

fn rshutdown(vm: &mut Vm) {
    let Ok(state) = vm.extension_state(b"imap") else {
        return;
    };
    let Ok(Some(globals)) = state.data::<RefCell<ImapGlobals>>() else {
        return;
    };
    let (errors, alerts) = {
        let mut g = globals.borrow_mut();
        (std::mem::take(&mut g.errors), std::mem::take(&mut g.alerts))
    };
    for e in errors {
        vm.notice(format!("Unknown: {e} (errflg=1)"));
    }
    for a in alerts {
        vm.notice(format!("Unknown: {a} (errflg=2)"));
    }
}

fn with_globals<R>(vm: &mut Vm, f: impl FnOnce(&mut ImapGlobals) -> R) -> R {
    let state = vm.extension_state(b"imap").expect("imap extension state");
    let cell = match state.data::<RefCell<ImapGlobals>>() {
        Ok(Some(c)) => c,
        _ => state
            .initialize(RefCell::new(ImapGlobals::default()))
            .expect("init imap globals"),
    };
    let mut guard = cell.borrow_mut();
    f(&mut guard)
}

fn push_error(vm: &mut Vm, msg: impl Into<String>) {
    let msg = msg.into();
    with_globals(vm, |g| g.errors.push(msg));
}

fn sync_session_messages(vm: &mut Vm, sess: &mut Session) {
    let (errs, alerts) = match sess {
        Session::Imap(i) => (i.take_errors(), i.take_alerts()),
        Session::Pop3(p) => (p.take_errors(), Vec::new()),
    };
    if !errs.is_empty() || !alerts.is_empty() {
        with_globals(vm, |g| {
            g.errors.extend(errs);
            g.alerts.extend(alerts);
        });
    }
}

fn timeout_duration(secs: i64) -> Option<Duration> {
    if secs > 0 {
        Some(Duration::from_secs(secs as u64))
    } else {
        None
    }
}

fn warn(vm: &mut Vm, msg: impl AsRef<[u8]>) {
    vm.docref_warning(&vm.current_function_name(), msg.as_ref());
}

fn str_arg(vm: &mut Vm, args: &CallArgs, idx: usize) -> Vec<u8> {
    let v = arg(args, idx);
    vm.to_zstr(&v)
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default()
}

fn opt_str_arg(vm: &mut Vm, args: &CallArgs, idx: usize) -> Option<Vec<u8>> {
    if !has_arg(args, idx) {
        return None;
    }
    let v = arg(args, idx);
    if matches!(v, Zval::Null) {
        None
    } else {
        Some(
            vm.to_zstr(&v)
                .map(|s| s.as_bytes().to_vec())
                .unwrap_or_default(),
        )
    }
}

fn int_arg(_vm: &mut Vm, args: &CallArgs, idx: usize, default: i64) -> i64 {
    if !has_arg(args, idx) {
        return default;
    }
    let v = arg(args, idx);
    to_long(&v)
}

fn bool_arg(args: &CallArgs, idx: usize, default: bool) -> bool {
    if !has_arg(args, idx) {
        return default;
    }
    truthy(&arg(args, idx))
}

fn conn_obj(vm: &mut Vm, args: &CallArgs, idx: usize) -> Option<ZObj> {
    match arg(args, idx) {
        Zval::Obj(o) => Some(o),
        _ => {
            vm.arg_error("TypeError", idx + 1, "must be of type IMAP\\Connection");
            None
        }
    }
}

fn with_open_session<R>(
    vm: &mut Vm,
    obj: &ZObj,
    f: impl FnOnce(&mut Vm, &mut Session) -> R,
) -> Option<R> {
    // Take the session out temporarily so `vm` is freely mutable inside `f` without holding
    // a RefCell borrow on the object while executing PHP/VM operations.
    let taken = obj.native::<ImapConn, _>(|c| c.session.take()).flatten();
    let Some(mut sess) = taken else {
        vm.throw_error("ValueError", "IMAP\\Connection is already closed");
        return None;
    };
    let result = f(vm, &mut sess);
    sync_session_messages(vm, &mut sess);
    obj.native::<ImapConn, _>(|c| {
        c.session = Some(sess);
    });
    Some(result)
}

fn check_msgno(vm: &mut Vm, msgno: i64, arg_pos: usize, max_msgs: i64) -> bool {
    if msgno < 1 {
        vm.arg_error("ValueError", arg_pos, "must be greater than 0");
        return false;
    }
    if msgno > max_msgs {
        warn(vm, "Bad message number");
        return false;
    }
    true
}

fn strip_mailbox_prefix(spec_or_mbox: &str) -> &str {
    if let Some(pos) = spec_or_mbox.find('}') {
        &spec_or_mbox[pos + 1..]
    } else {
        spec_or_mbox
    }
}

fn parse_disabled_authenticators(args: &CallArgs, idx: usize) -> Vec<String> {
    let mut out = Vec::new();
    if !has_arg(args, idx) {
        return out;
    }
    let Zval::Arr(opts) = arg(args, idx) else {
        return out;
    };
    let key = Key::Str(ZStr::new(b"DISABLE_AUTHENTICATOR".to_vec()));
    let Some(val) = opts.get(&key) else {
        return out;
    };
    match &*val {
        Zval::Str(s) => out.push(String::from_utf8_lossy(s.as_bytes()).into_owned()),
        Zval::Arr(arr) => {
            for (_, v) in arr.iter() {
                if let Zval::Str(s) = &*v {
                    out.push(String::from_utf8_lossy(s.as_bytes()).into_owned());
                }
            }
        }
        _ => {}
    }
    out
}

// ============================================================================
// Connection & Lifecycle Functions
// ============================================================================

fn imap_open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mailbox_bytes = str_arg(vm, args, 0);
    let user_bytes = str_arg(vm, args, 1);
    let password_bytes = str_arg(vm, args, 2);
    let flags = int_arg(vm, args, 3, 0);
    let retries = int_arg(vm, args, 4, 0);
    if retries < 0 {
        vm.arg_error("ValueError", 5, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let disabled_auths = parse_disabled_authenticators(args, 5);

    let mailbox_str = String::from_utf8_lossy(&mailbox_bytes).into_owned();
    let user = String::from_utf8_lossy(&user_bytes).into_owned();
    let password = String::from_utf8_lossy(&password_bytes).into_owned();

    let spec = match MailboxSpec::parse(&mailbox_str) {
        Ok(s) => s,
        Err(e) => {
            push_error(vm, e.clone());
            warn(vm, format!("Couldn't open stream {mailbox_str}"));
            return Zval::Bool(false);
        }
    };

    let (open_to, read_to) = with_globals(vm, |g| {
        (
            timeout_duration(g.open_timeout),
            timeout_duration(g.read_timeout),
        )
    });
    let default_to = timeout_duration(super::pcre::ini_long(vm, b"default_socket_timeout", 60));
    let connect_timeout = open_to.or(default_to);
    let read_timeout = read_to.or(default_to);

    let implicit_tls = spec.tls_mode == TlsMode::Implicit;
    let debug = (flags & OP_DEBUG) != 0 || spec.debug;
    let attempts = (retries as usize).saturating_add(1);

    let mut last_err = String::new();
    for _ in 0..attempts {
        let transport = match Transport::connect(
            vm,
            &ConnectConfig {
                host: &spec.host,
                port: spec.port,
                implicit_tls,
                validate_cert: spec.validate_cert,
                connect_timeout,
                read_timeout,
                debug,
            },
        ) {
            Ok(t) => t,
            Err(e) => {
                last_err = e;
                continue;
            }
        };

        let session_res = match spec.protocol {
            Protocol::Imap => ImapSession::connect(
                transport,
                spec.clone(),
                &user,
                &password,
                flags,
                &disabled_auths,
                connect_timeout,
            )
            .map(Session::Imap),
            Protocol::Pop3 => {
                Pop3Session::connect(transport, spec.clone(), &user, &password, connect_timeout)
                    .map(Session::Pop3)
            }
        };

        match session_res {
            Ok(mut sess) => {
                sync_session_messages(vm, &mut sess);
                let ce = vm.find_class_noload(b"imap\\connection").unwrap();
                let obj = ZObj::new(
                    ce,
                    Vec::new(),
                    Extra::Native(Box::new(ImapConn {
                        session: Some(sess),
                    })),
                );
                return Zval::Obj(obj);
            }
            Err(e) => {
                last_err = e;
            }
        }
    }

    push_error(vm, last_err);
    warn(vm, format!("Couldn't open stream {mailbox_str}"));
    Zval::Bool(false)
}

fn imap_reopen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let mailbox_bytes = str_arg(vm, args, 1);
    let flags = int_arg(vm, args, 2, 0);
    let retries = int_arg(vm, args, 3, 0);
    if retries < 0 {
        vm.arg_error("ValueError", 4, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let mailbox_str = String::from_utf8_lossy(&mailbox_bytes).into_owned();
    let spec = match MailboxSpec::parse(&mailbox_str) {
        Ok(s) => s,
        Err(e) => {
            push_error(vm, e);
            warn(vm, "Couldn't re-open stream");
            return Zval::Bool(false);
        }
    };

    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.reopen(spec, flags) {
            Ok(()) => true,
            Err(e) => {
                push_error(vm, e);
                warn(vm, "Couldn't re-open stream");
                false
            }
        },
        Session::Pop3(p) => {
            p.spec = spec;
            p.refresh_stat().is_ok()
        }
    }) else {
        return Zval::Null;
    };
    Zval::Bool(res)
}

fn imap_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let flags = int_arg(vm, args, 1, 0);
    let expunge = (flags & CL_EXPUNGE) != 0;

    let taken = obj.native::<ImapConn, _>(|c| c.session.take()).flatten();
    let Some(mut sess) = taken else {
        vm.throw_error("ValueError", "IMAP\\Connection is already closed");
        return Zval::Null;
    };
    match &mut sess {
        Session::Imap(i) => i.close(expunge),
        Session::Pop3(p) => p.close(expunge),
    }
    sync_session_messages(vm, &mut sess);
    Zval::Bool(true)
}

fn imap_is_open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let open = obj
        .native::<ImapConn, _>(|c| c.session.is_some())
        .unwrap_or(false);
    Zval::Bool(open)
}

fn imap_ping(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ok) = with_open_session(vm, &obj, |_vm, sess| match sess {
        Session::Imap(i) => i.ping(),
        Session::Pop3(p) => p.ping(),
    }) else {
        return Zval::Null;
    };
    Zval::Bool(ok)
}

fn imap_gc(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let flags = int_arg(vm, args, 1, 0);
    if flags == 0 || (flags & !(IMAP_GC_ELT | IMAP_GC_ENV | IMAP_GC_TEXTS)) != 0 {
        vm.arg_error(
            "ValueError",
            2,
            "must be a bitmask of IMAP_GC_ELT, IMAP_GC_ENV, and IMAP_GC_TEXTS",
        );
        return Zval::Null;
    }
    let Some(()) = with_open_session(vm, &obj, |_vm, sess| match sess {
        Session::Imap(i) => {
            if (flags & IMAP_GC_ELT) != 0 {
                i.uid_cache.clear();
            }
        }
        Session::Pop3(p) => {
            if (flags & IMAP_GC_TEXTS) != 0 {
                p.raw_cache.clear();
            }
            if (flags & IMAP_GC_ENV) != 0 {
                p.header_cache.clear();
            }
        }
    }) else {
        return Zval::Null;
    };
    Zval::Bool(true)
}

fn imap_timeout(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let timeout_type = int_arg(vm, args, 0, 0);
    let timeout_val = int_arg(vm, args, 1, -1);

    if !matches!(
        timeout_type,
        IMAP_OPENTIMEOUT | IMAP_READTIMEOUT | IMAP_WRITETIMEOUT | IMAP_CLOSETIMEOUT
    ) {
        return Zval::Bool(false);
    }

    if timeout_val == -1 {
        let cur = with_globals(vm, |g| match timeout_type {
            IMAP_OPENTIMEOUT => g.open_timeout,
            IMAP_READTIMEOUT => g.read_timeout,
            IMAP_WRITETIMEOUT => g.write_timeout,
            IMAP_CLOSETIMEOUT => g.close_timeout,
            _ => 0,
        });
        return Zval::Long(cur);
    }

    if timeout_val < 0 {
        return Zval::Bool(false);
    }

    with_globals(vm, |g| match timeout_type {
        IMAP_OPENTIMEOUT => g.open_timeout = timeout_val,
        IMAP_READTIMEOUT => g.read_timeout = timeout_val,
        IMAP_WRITETIMEOUT => g.write_timeout = timeout_val,
        IMAP_CLOSETIMEOUT => g.close_timeout = timeout_val,
        _ => {}
    });
    Zval::Bool(true)
}

// ============================================================================
// Errors & Alerts
// ============================================================================

fn imap_errors(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let errs = with_globals(vm, |g| std::mem::take(&mut g.errors));
    if errs.is_empty() {
        return Zval::Bool(false);
    }
    let mut arr = ZArray::with_capacity(errs.len());
    for (i, e) in errs.into_iter().enumerate() {
        arr.set(Key::Int(i as i64), Zval::Str(ZStr::new(e.into_bytes())));
    }
    Zval::Arr(ArrayHandle::new(arr))
}

fn imap_alerts(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let alerts = with_globals(vm, |g| std::mem::take(&mut g.alerts));
    if alerts.is_empty() {
        return Zval::Bool(false);
    }
    let mut arr = ZArray::with_capacity(alerts.len());
    for (i, a) in alerts.into_iter().enumerate() {
        arr.set(Key::Int(i as i64), Zval::Str(ZStr::new(a.into_bytes())));
    }
    Zval::Arr(ArrayHandle::new(arr))
}

fn imap_last_error(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let last = with_globals(vm, |g| g.errors.last().cloned());
    match last {
        Some(s) => Zval::Str(ZStr::new(s.into_bytes())),
        None => Zval::Bool(false),
    }
}

// ============================================================================
// Mailbox Inspection & Management
// ============================================================================

fn imap_num_msg(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(n) = with_open_session(vm, &obj, |_vm, sess| match sess {
        Session::Imap(i) => i.exists,
        Session::Pop3(p) => p.num_msgs,
    }) else {
        return Zval::Null;
    };
    Zval::Long(n)
}

fn imap_num_recent(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(n) = with_open_session(vm, &obj, |_vm, sess| match sess {
        Session::Imap(i) => i.recent,
        Session::Pop3(p) => p.num_msgs,
    }) else {
        return Zval::Null;
    };
    Zval::Long(n)
}

fn imap_check(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            if let Err(e) = i.check() {
                push_error(vm, e);
                return Zval::Bool(false);
            }
            let o = vm.new_stdclass();
            let date = current_rfc2822_date();
            set_std_prop(&o, "Date", Zval::Str(ZStr::new(date.into_bytes())));
            set_std_prop(&o, "Driver", Zval::Str(ZStr::new(b"imap".to_vec())));
            set_std_prop(
                &o,
                "Mailbox",
                Zval::Str(ZStr::new(i.spec.canonical_name().into_bytes())),
            );
            set_std_prop(&o, "Nmsgs", Zval::Long(i.exists));
            set_std_prop(&o, "Recent", Zval::Long(i.recent));
            Zval::Obj(o)
        }
        Session::Pop3(p) => {
            let _ = p.ping();
            let o = vm.new_stdclass();
            let date = current_rfc2822_date();
            set_std_prop(&o, "Date", Zval::Str(ZStr::new(date.into_bytes())));
            set_std_prop(&o, "Driver", Zval::Str(ZStr::new(b"pop3".to_vec())));
            set_std_prop(
                &o,
                "Mailbox",
                Zval::Str(ZStr::new(p.spec.canonical_name().into_bytes())),
            );
            set_std_prop(&o, "Nmsgs", Zval::Long(p.num_msgs));
            set_std_prop(&o, "Recent", Zval::Long(p.num_msgs));
            Zval::Obj(o)
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_mailboxmsginfo(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            let mut unread = 0i64;
            let mut deleted = 0i64;
            let mut size = 0i64;
            if i.exists > 0
                && let Ok(items) = i.fetch("1:*", "FLAGS RFC822.SIZE", false)
            {
                for it in items {
                    size += it.size.unwrap_or(0);
                    let seen = it.flags.iter().any(|f| f.eq_ignore_ascii_case("\\Seen"));
                    if !seen {
                        unread += 1;
                    }
                    if it.flags.iter().any(|f| f.eq_ignore_ascii_case("\\Deleted")) {
                        deleted += 1;
                    }
                }
            }
            let o = vm.new_stdclass();
            set_std_prop(&o, "Unread", Zval::Long(unread));
            set_std_prop(&o, "Deleted", Zval::Long(deleted));
            set_std_prop(&o, "Nmsgs", Zval::Long(i.exists));
            set_std_prop(&o, "Size", Zval::Long(size));
            set_std_prop(
                &o,
                "Date",
                Zval::Str(ZStr::new(current_rfc2822_date().into_bytes())),
            );
            set_std_prop(&o, "Driver", Zval::Str(ZStr::new(b"imap".to_vec())));
            set_std_prop(
                &o,
                "Mailbox",
                Zval::Str(ZStr::new(i.spec.canonical_name().into_bytes())),
            );
            set_std_prop(&o, "Recent", Zval::Long(i.recent));
            Zval::Obj(o)
        }
        Session::Pop3(p) => {
            let o = vm.new_stdclass();
            set_std_prop(&o, "Unread", Zval::Long(p.num_msgs));
            set_std_prop(&o, "Deleted", Zval::Long(p.deleted.len() as i64));
            set_std_prop(&o, "Nmsgs", Zval::Long(p.num_msgs));
            set_std_prop(&o, "Size", Zval::Long(p.total_size));
            set_std_prop(
                &o,
                "Date",
                Zval::Str(ZStr::new(current_rfc2822_date().into_bytes())),
            );
            set_std_prop(&o, "Driver", Zval::Str(ZStr::new(b"pop3".to_vec())));
            set_std_prop(
                &o,
                "Mailbox",
                Zval::Str(ZStr::new(p.spec.canonical_name().into_bytes())),
            );
            set_std_prop(&o, "Recent", Zval::Long(p.num_msgs));
            Zval::Obj(o)
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_status(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let mailbox_bytes = str_arg(vm, args, 1);
    let flags = int_arg(vm, args, 2, SA_ALL);
    let mailbox_str = String::from_utf8_lossy(&mailbox_bytes).into_owned();
    let mbox = strip_mailbox_prefix(&mailbox_str);

    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.status(mbox, flags) {
            Ok(st) => {
                let o = vm.new_stdclass();
                set_std_prop(&o, "flags", Zval::Long(st.flags));
                if (st.flags & SA_MESSAGES) != 0 {
                    set_std_prop(&o, "messages", Zval::Long(st.messages));
                }
                if (st.flags & SA_RECENT) != 0 {
                    set_std_prop(&o, "recent", Zval::Long(st.recent));
                }
                if (st.flags & SA_UNSEEN) != 0 {
                    set_std_prop(&o, "unseen", Zval::Long(st.unseen));
                }
                if (st.flags & SA_UIDNEXT) != 0 {
                    set_std_prop(&o, "uidnext", Zval::Long(st.uidnext));
                }
                if (st.flags & SA_UIDVALIDITY) != 0 {
                    set_std_prop(&o, "uidvalidity", Zval::Long(st.uidvalidity));
                }
                Zval::Obj(o)
            }
            Err(e) => {
                push_error(vm, e);
                Zval::Bool(false)
            }
        },
        Session::Pop3(p) => {
            let o = vm.new_stdclass();
            let mut got = 0i64;
            if (flags & SA_MESSAGES) != 0 {
                got |= SA_MESSAGES;
                set_std_prop(&o, "messages", Zval::Long(p.num_msgs));
            }
            if (flags & SA_RECENT) != 0 {
                got |= SA_RECENT;
                set_std_prop(&o, "recent", Zval::Long(p.num_msgs));
            }
            if (flags & SA_UNSEEN) != 0 {
                got |= SA_UNSEEN;
                set_std_prop(&o, "unseen", Zval::Long(p.num_msgs));
            }
            set_std_prop(&o, "flags", Zval::Long(got));
            Zval::Obj(o)
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn do_list_mailboxes(vm: &mut Vm, args: &mut CallArgs, verb: &str, as_objects: bool) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let ref_bytes = str_arg(vm, args, 1);
    let pat_bytes = str_arg(vm, args, 2);
    let ref_str = String::from_utf8_lossy(&ref_bytes).into_owned();
    let pat_str = String::from_utf8_lossy(&pat_bytes).into_owned();
    let prefix = match ref_str.find('}') {
        Some(pos) => ref_str[..=pos].to_owned(),
        None => String::new(),
    };
    let imap_ref = strip_mailbox_prefix(&ref_str);

    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.list_mailboxes(verb, imap_ref, &pat_str) {
            Ok(entries) => {
                if entries.is_empty() {
                    return Zval::Bool(false);
                }
                let mut arr = ZArray::with_capacity(entries.len());
                for (idx, e) in entries.into_iter().enumerate() {
                    let full_name = format!("{prefix}{}", e.name);
                    if as_objects {
                        let o = vm.new_stdclass();
                        set_std_prop(&o, "name", Zval::Str(ZStr::new(full_name.into_bytes())));
                        set_std_prop(
                            &o,
                            "delimiter",
                            Zval::Str(ZStr::new(e.delimiter.into_bytes())),
                        );
                        set_std_prop(&o, "attributes", Zval::Long(e.attributes));
                        arr.set(Key::Int(idx as i64), Zval::Obj(o));
                    } else {
                        arr.set(
                            Key::Int(idx as i64),
                            Zval::Str(ZStr::new(full_name.into_bytes())),
                        );
                    }
                }
                Zval::Arr(ArrayHandle::new(arr))
            }
            Err(e) => {
                push_error(vm, e);
                Zval::Bool(false)
            }
        },
        Session::Pop3(_) => Zval::Bool(false),
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_list(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_list_mailboxes(vm, args, "LIST", false)
}

fn imap_getmailboxes(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_list_mailboxes(vm, args, "LIST", true)
}

fn imap_lsub(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_list_mailboxes(vm, args, "LSUB", false)
}

fn imap_getsubscribed(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_list_mailboxes(vm, args, "LSUB", true)
}

fn imap_listscan(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let ref_bytes = str_arg(vm, args, 1);
    let pat_bytes = str_arg(vm, args, 2);
    let content_bytes = str_arg(vm, args, 3);
    let ref_str = String::from_utf8_lossy(&ref_bytes).into_owned();
    let pat_str = String::from_utf8_lossy(&pat_bytes).into_owned();
    let content_str = String::from_utf8_lossy(&content_bytes).into_owned();
    let prefix = match ref_str.find('}') {
        Some(pos) => ref_str[..=pos].to_owned(),
        None => String::new(),
    };
    let imap_ref = strip_mailbox_prefix(&ref_str);

    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            let cmd = format!(
                "SCAN {} {} {}",
                imap_proto::quote_imap_str(imap_ref),
                imap_proto::quote_imap_str(&pat_str),
                imap_proto::quote_imap_str(&content_str)
            );
            match i.command(&cmd) {
                Ok(resp) if resp.status == imap_proto::StatusKind::Ok => {
                    let mut names = Vec::new();
                    for line in &resp.untagged {
                        if line.tokens.len() >= 5
                            && line.tokens[0].as_str() == Some("*")
                            && line.tokens[1]
                                .as_str()
                                .is_some_and(|s| s.eq_ignore_ascii_case("LIST"))
                            && let Some(name) = line.tokens[4].as_str()
                        {
                            names.push(format!("{prefix}{name}"));
                        }
                    }
                    if names.is_empty() {
                        return Zval::Bool(false);
                    }
                    let mut arr = ZArray::with_capacity(names.len());
                    for (idx, n) in names.into_iter().enumerate() {
                        arr.set(Key::Int(idx as i64), Zval::Str(ZStr::new(n.into_bytes())));
                    }
                    Zval::Arr(ArrayHandle::new(arr))
                }
                Ok(resp) => {
                    push_error(vm, resp.text);
                    Zval::Bool(false)
                }
                Err(e) => {
                    push_error(vm, e);
                    Zval::Bool(false)
                }
            }
        }
        Session::Pop3(_) => Zval::Bool(false),
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_createmailbox(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let mbox_bytes = str_arg(vm, args, 1);
    let mbox_str = String::from_utf8_lossy(&mbox_bytes).into_owned();
    let mbox = strip_mailbox_prefix(&mbox_str);
    let Some(ok) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.create_mailbox(mbox) {
            Ok(()) => true,
            Err(e) => {
                push_error(vm, e);
                false
            }
        },
        Session::Pop3(_) => false,
    }) else {
        return Zval::Null;
    };
    Zval::Bool(ok)
}

fn imap_renamemailbox(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let from_bytes = str_arg(vm, args, 1);
    let to_bytes = str_arg(vm, args, 2);
    let from_str = String::from_utf8_lossy(&from_bytes).into_owned();
    let to_str = String::from_utf8_lossy(&to_bytes).into_owned();
    let from = strip_mailbox_prefix(&from_str);
    let to = strip_mailbox_prefix(&to_str);
    let Some(ok) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.rename_mailbox(from, to) {
            Ok(()) => true,
            Err(e) => {
                push_error(vm, e);
                false
            }
        },
        Session::Pop3(_) => false,
    }) else {
        return Zval::Null;
    };
    Zval::Bool(ok)
}

fn imap_deletemailbox(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let mbox_bytes = str_arg(vm, args, 1);
    let mbox_str = String::from_utf8_lossy(&mbox_bytes).into_owned();
    let mbox = strip_mailbox_prefix(&mbox_str);
    let Some(ok) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.delete_mailbox(mbox) {
            Ok(()) => true,
            Err(e) => {
                push_error(vm, e);
                false
            }
        },
        Session::Pop3(_) => false,
    }) else {
        return Zval::Null;
    };
    Zval::Bool(ok)
}

fn imap_subscribe(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let mbox_bytes = str_arg(vm, args, 1);
    let mbox_str = String::from_utf8_lossy(&mbox_bytes).into_owned();
    let mbox = strip_mailbox_prefix(&mbox_str);
    let Some(ok) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.subscribe(mbox) {
            Ok(()) => true,
            Err(e) => {
                push_error(vm, e);
                false
            }
        },
        Session::Pop3(_) => false,
    }) else {
        return Zval::Null;
    };
    Zval::Bool(ok)
}

fn imap_unsubscribe(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let mbox_bytes = str_arg(vm, args, 1);
    let mbox_str = String::from_utf8_lossy(&mbox_bytes).into_owned();
    let mbox = strip_mailbox_prefix(&mbox_str);
    let Some(ok) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.unsubscribe(mbox) {
            Ok(()) => true,
            Err(e) => {
                push_error(vm, e);
                false
            }
        },
        Session::Pop3(_) => false,
    }) else {
        return Zval::Null;
    };
    Zval::Bool(ok)
}

// ============================================================================
// Message Fetching & Inspection
// ============================================================================

fn imap_headers(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            if i.exists <= 0 {
                return Zval::Arr(ArrayHandle::new(ZArray::new()));
            }
            let items = match i.fetch(
                "1:*",
                "FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER]",
                false,
            ) {
                Ok(it) => it,
                Err(e) => {
                    push_error(vm, e);
                    return Zval::Bool(false);
                }
            };
            let mut arr = ZArray::with_capacity(items.len());
            for (idx, it) in items.into_iter().enumerate() {
                let raw_hdr = it
                    .bodies
                    .values()
                    .next()
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                let line = format_summary_header_line(
                    it.msgno,
                    &it.flags,
                    it.internaldate.as_deref().unwrap_or(""),
                    it.size.unwrap_or(0),
                    &raw_hdr,
                );
                arr.set(
                    Key::Int(idx as i64),
                    Zval::Str(ZStr::new(line.into_bytes())),
                );
            }
            Zval::Arr(ArrayHandle::new(arr))
        }
        Session::Pop3(p) => {
            let mut arr = ZArray::with_capacity(p.num_msgs as usize);
            for msgno in 1..=p.num_msgs {
                let raw_hdr = p
                    .fetch_header(msgno)
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                let sz = p.sizes.get(&msgno).copied().unwrap_or(0);
                let mut flags = Vec::new();
                if p.deleted.contains(&msgno) {
                    flags.push("\\Deleted".to_owned());
                }
                let line = format_summary_header_line(msgno, &flags, "", sz, &raw_hdr);
                arr.set(Key::Int(msgno - 1), Zval::Str(ZStr::new(line.into_bytes())));
            }
            Zval::Arr(ArrayHandle::new(arr))
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn format_summary_header_line(
    msgno: i64,
    flags: &[String],
    internaldate: &str,
    size: i64,
    raw_hdr: &str,
) -> String {
    let has_flag = |name: &str| flags.iter().any(|f| f.eq_ignore_ascii_case(name));
    let recent = has_flag("\\Recent");
    let seen = has_flag("\\Seen");
    let flag_r = if recent && !seen {
        'N'
    } else if recent {
        'R'
    } else if !seen {
        'U'
    } else {
        ' '
    };
    let flag_f = if has_flag("\\Flagged") { 'F' } else { ' ' };
    let flag_a = if has_flag("\\Answered") { 'A' } else { ' ' };
    let flag_d = if has_flag("\\Deleted") { 'D' } else { ' ' };
    let flag_x = if has_flag("\\Draft") { 'X' } else { ' ' };

    let parsed = rfc822::parse_raw_headers(raw_hdr);
    let from = parsed
        .iter()
        .find(|(k, _)| k == "from")
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    let subject = parsed
        .iter()
        .find(|(k, _)| k == "subject")
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    let date_short = if internaldate.len() >= 6 {
        &internaldate[..6]
    } else {
        "      "
    };
    format!(
        "{flag_r}{flag_f}{flag_a}{flag_d}{flag_x}{msgno:>4}){date_short} {from:<20.20} {subject} ({size} chars)"
    )
}

fn imap_headerinfo(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let msgno = int_arg(vm, args, 1, 0);
    let from_length = int_arg(vm, args, 2, 0);
    let subject_length = int_arg(vm, args, 3, 0);
    if from_length < 0 {
        vm.arg_error("ValueError", 3, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if subject_length < 0 {
        vm.arg_error("ValueError", 4, "must be greater than or equal to 0");
        return Zval::Null;
    }

    let Some(res) = with_open_session(vm, &obj, |vm, sess| {
        let max_msgs = match sess {
            Session::Imap(i) => i.exists,
            Session::Pop3(p) => p.num_msgs,
        };
        if !check_msgno(vm, msgno, 2, max_msgs) {
            return Zval::Bool(false);
        }

        let (raw_hdr, flags, internaldate, size, host) = match sess {
            Session::Imap(i) => {
                let items = match i.fetch(
                    &msgno.to_string(),
                    "FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER]",
                    false,
                ) {
                    Ok(it) => it,
                    Err(e) => {
                        push_error(vm, e);
                        return Zval::Bool(false);
                    }
                };
                let Some(it) = items.into_iter().next() else {
                    return Zval::Bool(false);
                };
                let hdr = it
                    .bodies
                    .values()
                    .next()
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                (
                    hdr,
                    it.flags,
                    it.internaldate.unwrap_or_default(),
                    it.size.unwrap_or(0),
                    i.spec.host.clone(),
                )
            }
            Session::Pop3(p) => {
                let hdr = match p.fetch_header(msgno) {
                    Ok(b) => String::from_utf8_lossy(&b).into_owned(),
                    Err(e) => {
                        push_error(vm, e);
                        return Zval::Bool(false);
                    }
                };
                let mut fl = Vec::new();
                if p.deleted.contains(&msgno) {
                    fl.push("\\Deleted".to_owned());
                }
                let sz = p.sizes.get(&msgno).copied().unwrap_or(hdr.len() as i64);
                (hdr, fl, String::new(), sz, p.spec.host.clone())
            }
        };

        let header_obj = rfc822::parse_headers_to_object(vm, &raw_hdr, &host);
        let has_flag = |name: &str| flags.iter().any(|f| f.eq_ignore_ascii_case(name));
        let recent = has_flag("\\Recent");
        let seen = has_flag("\\Seen");
        let recent_str = if recent && !seen {
            "N"
        } else if recent {
            "R"
        } else {
            " "
        };
        let unseen_str = if !seen && !recent { "U" } else { " " };
        let flagged_str = if has_flag("\\Flagged") { "F" } else { " " };
        let answered_str = if has_flag("\\Answered") { "A" } else { " " };
        let deleted_str = if has_flag("\\Deleted") { "D" } else { " " };
        let draft_str = if has_flag("\\Draft") { "X" } else { " " };

        set_std_prop(
            &header_obj,
            "Recent",
            Zval::Str(ZStr::new(recent_str.as_bytes().to_vec())),
        );
        set_std_prop(
            &header_obj,
            "Unseen",
            Zval::Str(ZStr::new(unseen_str.as_bytes().to_vec())),
        );
        set_std_prop(
            &header_obj,
            "Flagged",
            Zval::Str(ZStr::new(flagged_str.as_bytes().to_vec())),
        );
        set_std_prop(
            &header_obj,
            "Answered",
            Zval::Str(ZStr::new(answered_str.as_bytes().to_vec())),
        );
        set_std_prop(
            &header_obj,
            "Deleted",
            Zval::Str(ZStr::new(deleted_str.as_bytes().to_vec())),
        );
        set_std_prop(
            &header_obj,
            "Draft",
            Zval::Str(ZStr::new(draft_str.as_bytes().to_vec())),
        );
        set_std_prop(
            &header_obj,
            "Msgno",
            Zval::Str(ZStr::new(format!("{msgno:>4}").into_bytes())),
        );
        set_std_prop(
            &header_obj,
            "MailDate",
            Zval::Str(ZStr::new(internaldate.clone().into_bytes())),
        );
        set_std_prop(
            &header_obj,
            "Size",
            Zval::Str(ZStr::new(size.to_string().into_bytes())),
        );
        set_std_prop(
            &header_obj,
            "udate",
            Zval::Long(parse_date_to_unix(&internaldate)),
        );

        if from_length > 0 {
            let parsed = rfc822::parse_raw_headers(&raw_hdr);
            let from_v = parsed
                .iter()
                .find(|(k, _)| k == "from")
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            let trunc: String = from_v.chars().take(from_length as usize).collect();
            set_std_prop(
                &header_obj,
                "fetchfrom",
                Zval::Str(ZStr::new(trunc.into_bytes())),
            );
        }
        if subject_length > 0 {
            let parsed = rfc822::parse_raw_headers(&raw_hdr);
            let subj_v = parsed
                .iter()
                .find(|(k, _)| k == "subject")
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            let trunc: String = subj_v.chars().take(subject_length as usize).collect();
            set_std_prop(
                &header_obj,
                "fetchsubject",
                Zval::Str(ZStr::new(trunc.into_bytes())),
            );
        }

        Zval::Obj(header_obj)
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_fetch_overview(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let seq_bytes = str_arg(vm, args, 1);
    let flags = int_arg(vm, args, 2, 0);
    let use_uid = (flags & FT_UID) != 0;
    let seq = String::from_utf8_lossy(&seq_bytes).into_owned();

    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            let items = match i.fetch(&seq, "UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE", use_uid)
            {
                Ok(it) => it,
                Err(e) => {
                    push_error(vm, e);
                    return Zval::Bool(false);
                }
            };
            let mut arr = ZArray::with_capacity(items.len());
            for (idx, it) in items.into_iter().enumerate() {
                let o = vm.new_stdclass();
                if let Some(SExpr::List(ref env)) = it.envelope {
                    if let Some(subj) = env.get(1).and_then(SExpr::as_str) {
                        set_std_prop(
                            &o,
                            "subject",
                            Zval::Str(ZStr::new(subj.as_bytes().to_vec())),
                        );
                    }
                    if let Some(from) = env.get(2).and_then(format_envelope_addr_list) {
                        set_std_prop(&o, "from", Zval::Str(ZStr::new(from.into_bytes())));
                    }
                    if let Some(to) = env.get(5).and_then(format_envelope_addr_list) {
                        set_std_prop(&o, "to", Zval::Str(ZStr::new(to.into_bytes())));
                    }
                    if let Some(date) = env.first().and_then(SExpr::as_str) {
                        set_std_prop(&o, "date", Zval::Str(ZStr::new(date.as_bytes().to_vec())));
                    }
                    if let Some(mid) = env.get(9).and_then(SExpr::as_str) {
                        set_std_prop(
                            &o,
                            "message_id",
                            Zval::Str(ZStr::new(mid.as_bytes().to_vec())),
                        );
                    }
                    if let Some(irt) = env.get(8).and_then(SExpr::as_str) {
                        set_std_prop(
                            &o,
                            "in_reply_to",
                            Zval::Str(ZStr::new(irt.as_bytes().to_vec())),
                        );
                    }
                }
                set_std_prop(&o, "size", Zval::Long(it.size.unwrap_or(0)));
                set_std_prop(&o, "uid", Zval::Long(it.uid.unwrap_or(0)));
                set_std_prop(&o, "msgno", Zval::Long(it.msgno));
                let has = |name: &str| it.flags.iter().any(|f| f.eq_ignore_ascii_case(name));
                set_std_prop(&o, "recent", Zval::Long(i64::from(has("\\Recent"))));
                set_std_prop(&o, "flagged", Zval::Long(i64::from(has("\\Flagged"))));
                set_std_prop(&o, "answered", Zval::Long(i64::from(has("\\Answered"))));
                set_std_prop(&o, "deleted", Zval::Long(i64::from(has("\\Deleted"))));
                set_std_prop(&o, "seen", Zval::Long(i64::from(has("\\Seen"))));
                set_std_prop(&o, "draft", Zval::Long(i64::from(has("\\Draft"))));
                set_std_prop(
                    &o,
                    "udate",
                    Zval::Long(parse_date_to_unix(it.internaldate.as_deref().unwrap_or(""))),
                );
                arr.set(Key::Int(idx as i64), Zval::Obj(o));
            }
            Zval::Arr(ArrayHandle::new(arr))
        }
        Session::Pop3(p) => {
            let nums = expand_sequence(&seq, p.num_msgs);
            let mut arr = ZArray::with_capacity(nums.len());
            for (idx, msgno) in nums.into_iter().enumerate() {
                if let Ok(hdr) = p.fetch_header(msgno) {
                    let hdr_s = String::from_utf8_lossy(&hdr);
                    let parsed = rfc822::parse_raw_headers(&hdr_s);
                    let o = vm.new_stdclass();
                    for (k, v) in &parsed {
                        match k.as_str() {
                            "subject" => set_std_prop(
                                &o,
                                "subject",
                                Zval::Str(ZStr::new(v.as_bytes().to_vec())),
                            ),
                            "from" => set_std_prop(
                                &o,
                                "from",
                                Zval::Str(ZStr::new(v.as_bytes().to_vec())),
                            ),
                            "to" => {
                                set_std_prop(&o, "to", Zval::Str(ZStr::new(v.as_bytes().to_vec())))
                            }
                            "date" => set_std_prop(
                                &o,
                                "date",
                                Zval::Str(ZStr::new(v.as_bytes().to_vec())),
                            ),
                            "message-id" => set_std_prop(
                                &o,
                                "message_id",
                                Zval::Str(ZStr::new(v.as_bytes().to_vec())),
                            ),
                            "in-reply-to" => set_std_prop(
                                &o,
                                "in_reply_to",
                                Zval::Str(ZStr::new(v.as_bytes().to_vec())),
                            ),
                            _ => {}
                        }
                    }
                    set_std_prop(
                        &o,
                        "size",
                        Zval::Long(p.sizes.get(&msgno).copied().unwrap_or(0)),
                    );
                    set_std_prop(&o, "uid", Zval::Long(msgno));
                    set_std_prop(&o, "msgno", Zval::Long(msgno));
                    set_std_prop(&o, "recent", Zval::Long(1));
                    set_std_prop(&o, "flagged", Zval::Long(0));
                    set_std_prop(&o, "answered", Zval::Long(0));
                    set_std_prop(
                        &o,
                        "deleted",
                        Zval::Long(i64::from(p.deleted.contains(&msgno))),
                    );
                    set_std_prop(&o, "seen", Zval::Long(0));
                    set_std_prop(&o, "draft", Zval::Long(0));
                    set_std_prop(&o, "udate", Zval::Long(0));
                    arr.set(Key::Int(idx as i64), Zval::Obj(o));
                }
            }
            Zval::Arr(ArrayHandle::new(arr))
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn format_envelope_addr_list(expr: &SExpr) -> Option<String> {
    let SExpr::List(addrs) = expr else {
        return None;
    };
    let mut parts = Vec::new();
    for a in addrs {
        if let SExpr::List(fields) = a {
            let personal = fields.first().and_then(SExpr::as_str).unwrap_or("");
            let mailbox = fields.get(2).and_then(SExpr::as_str).unwrap_or("");
            let host = fields.get(3).and_then(SExpr::as_str).unwrap_or("");
            if !mailbox.is_empty() {
                parts.push(rfc822::write_address(mailbox, host, personal));
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn imap_fetchheader(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let msgno = int_arg(vm, args, 1, 0);
    let flags = int_arg(vm, args, 2, 0);
    let use_uid = (flags & FT_UID) != 0;
    if msgno < 1 {
        vm.arg_error("ValueError", 2, "must be greater than 0");
        return Zval::Null;
    }

    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            if !use_uid && msgno > i.exists {
                warn(vm, "Bad message number");
                return Zval::Bool(false);
            }
            let fetch_spec = if (flags & FT_PREFETCHTEXT) != 0 {
                "BODY.PEEK[HEADER] BODY.PEEK[TEXT]"
            } else {
                "BODY.PEEK[HEADER]"
            };
            match i.fetch(&msgno.to_string(), fetch_spec, use_uid) {
                Ok(items) => {
                    let Some(it) = items.into_iter().next() else {
                        if use_uid {
                            warn(vm, "UID does not exist");
                        }
                        return Zval::Bool(false);
                    };
                    let bytes = it
                        .bodies
                        .iter()
                        .find(|(k, _)| k.contains("HEADER"))
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default();
                    Zval::Str(ZStr::new(bytes))
                }
                Err(e) => {
                    push_error(vm, e);
                    Zval::Bool(false)
                }
            }
        }
        Session::Pop3(p) => {
            if msgno > p.num_msgs {
                warn(vm, "Bad message number");
                return Zval::Bool(false);
            }
            match p.fetch_header(msgno) {
                Ok(b) => Zval::Str(ZStr::new(b)),
                Err(e) => {
                    push_error(vm, e);
                    Zval::Bool(false)
                }
            }
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_body(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let msgno = int_arg(vm, args, 1, 0);
    let flags = int_arg(vm, args, 2, 0);
    let use_uid = (flags & FT_UID) != 0;
    let peek = (flags & FT_PEEK) != 0;
    if msgno < 1 {
        vm.arg_error("ValueError", 2, "must be greater than 0");
        return Zval::Null;
    }

    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            if !use_uid && msgno > i.exists {
                warn(vm, "Bad message number");
                return Zval::Bool(false);
            }
            let item = if peek {
                "BODY.PEEK[TEXT]"
            } else {
                "BODY[TEXT]"
            };
            match i.fetch(&msgno.to_string(), item, use_uid) {
                Ok(items) => {
                    let Some(it) = items.into_iter().next() else {
                        if use_uid {
                            warn(vm, "UID does not exist");
                        }
                        return Zval::Bool(false);
                    };
                    let bytes = it.bodies.into_values().next().unwrap_or_default();
                    Zval::Str(ZStr::new(bytes))
                }
                Err(e) => {
                    push_error(vm, e);
                    Zval::Bool(false)
                }
            }
        }
        Session::Pop3(p) => {
            if msgno > p.num_msgs {
                warn(vm, "Bad message number");
                return Zval::Bool(false);
            }
            match p.fetch_body_part(msgno, "", false) {
                Ok(b) => Zval::Str(ZStr::new(b)),
                Err(e) => {
                    push_error(vm, e);
                    Zval::Bool(false)
                }
            }
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn fetch_body_section(
    vm: &mut Vm,
    sess: &mut Session,
    msgno: i64,
    section: &str,
    flags: i64,
    mime_only: bool,
) -> Option<Vec<u8>> {
    let use_uid = (flags & FT_UID) != 0;
    let peek = (flags & FT_PEEK) != 0;
    match sess {
        Session::Imap(i) => {
            if !use_uid && msgno > i.exists {
                warn(vm, "Bad message number");
                return None;
            }
            let prefix = if peek { "BODY.PEEK" } else { "BODY" };
            let sec_spec = if mime_only {
                if section.is_empty() || section == "0" {
                    format!("{prefix}[HEADER]")
                } else {
                    format!("{prefix}[{section}.MIME]")
                }
            } else if section.is_empty() {
                format!("{prefix}[]")
            } else if section == "0" {
                format!("{prefix}[HEADER]")
            } else {
                format!("{prefix}[{section}]")
            };
            match i.fetch(&msgno.to_string(), &sec_spec, use_uid) {
                Ok(items) => {
                    let Some(it) = items.into_iter().next() else {
                        if use_uid {
                            warn(vm, "UID does not exist");
                        }
                        return None;
                    };
                    Some(it.bodies.into_values().next().unwrap_or_default())
                }
                Err(e) => {
                    push_error(vm, e);
                    None
                }
            }
        }
        Session::Pop3(p) => {
            if msgno > p.num_msgs {
                warn(vm, "Bad message number");
                return None;
            }
            match p.fetch_body_part(msgno, section, mime_only) {
                Ok(b) => Some(b),
                Err(e) => {
                    push_error(vm, e);
                    None
                }
            }
        }
    }
}

fn imap_fetchbody(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let msgno = int_arg(vm, args, 1, 0);
    let section_bytes = str_arg(vm, args, 2);
    let flags = int_arg(vm, args, 3, 0);
    if msgno < 1 {
        vm.arg_error("ValueError", 2, "must be greater than 0");
        return Zval::Null;
    }
    let section = String::from_utf8_lossy(&section_bytes).into_owned();
    let Some(res) = with_open_session(vm, &obj, |vm, sess| {
        match fetch_body_section(vm, sess, msgno, &section, flags, false) {
            Some(b) => Zval::Str(ZStr::new(b)),
            None => Zval::Bool(false),
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_fetchmime(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let msgno = int_arg(vm, args, 1, 0);
    let section_bytes = str_arg(vm, args, 2);
    let flags = int_arg(vm, args, 3, 0);
    if msgno < 1 {
        vm.arg_error("ValueError", 2, "must be greater than 0");
        return Zval::Null;
    }
    let section = String::from_utf8_lossy(&section_bytes).into_owned();
    let Some(res) = with_open_session(vm, &obj, |vm, sess| {
        match fetch_body_section(vm, sess, msgno, &section, flags, true) {
            Some(b) => Zval::Str(ZStr::new(b)),
            None => Zval::Bool(false),
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_savebody(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let file_arg = arg(args, 1);
    let msgno = int_arg(vm, args, 2, 0);
    let section_bytes = opt_str_arg(vm, args, 3).unwrap_or_default();
    let flags = int_arg(vm, args, 4, 0);
    if msgno < 1 {
        vm.arg_error("ValueError", 3, "must be greater than 0");
        return Zval::Null;
    }
    let section = String::from_utf8_lossy(&section_bytes).into_owned();

    let Some(data_opt) = with_open_session(vm, &obj, |vm, sess| {
        fetch_body_section(vm, sess, msgno, &section, flags, false)
    }) else {
        return Zval::Null;
    };
    let Some(data) = data_opt else {
        return Zval::Bool(false);
    };

    match &file_arg {
        Zval::Resource(_) => {
            let res = streams::stream_write(vm, &file_arg, &data, data.len(), "imap_savebody");
            Zval::Bool(!matches!(res, Zval::Bool(false)))
        }
        Zval::Str(path) => {
            let path_str = String::from_utf8_lossy(path.as_bytes()).into_owned();
            match std::fs::write(&path_str, &data) {
                Ok(()) => Zval::Bool(true),
                Err(e) => {
                    warn(vm, format!("Cannot open file {path_str}: {e}"));
                    Zval::Bool(false)
                }
            }
        }
        _ => {
            vm.arg_error(
                "TypeError",
                2,
                "must be a valid file path or stream resource",
            );
            Zval::Null
        }
    }
}

fn fetch_bodypart(vm: &mut Vm, sess: &mut Session, msgno: i64, use_uid: bool) -> Option<BodyPart> {
    match sess {
        Session::Imap(i) => {
            if !use_uid && msgno > i.exists {
                warn(vm, "Bad message number");
                return None;
            }
            match i.fetch(&msgno.to_string(), "BODYSTRUCTURE", use_uid) {
                Ok(items) => {
                    let Some(it) = items.into_iter().next() else {
                        if use_uid {
                            warn(vm, "UID does not exist");
                        }
                        return None;
                    };
                    it.bodystructure
                }
                Err(e) => {
                    push_error(vm, e);
                    None
                }
            }
        }
        Session::Pop3(p) => {
            if msgno > p.num_msgs {
                warn(vm, "Bad message number");
                return None;
            }
            match p.fetch_structure(msgno) {
                Ok(bp) => Some(bp),
                Err(e) => {
                    push_error(vm, e);
                    None
                }
            }
        }
    }
}

fn imap_fetchstructure(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let msgno = int_arg(vm, args, 1, 0);
    let flags = int_arg(vm, args, 2, 0);
    if msgno < 1 {
        vm.arg_error("ValueError", 2, "must be greater than 0");
        return Zval::Null;
    }
    let use_uid = (flags & FT_UID) != 0;
    let Some(res) = with_open_session(vm, &obj, |vm, sess| {
        match fetch_bodypart(vm, sess, msgno, use_uid) {
            Some(bp) => bp.to_php_object(vm),
            None => Zval::Bool(false),
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_bodystruct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let msgno = int_arg(vm, args, 1, 0);
    let section_bytes = str_arg(vm, args, 2);
    if msgno < 1 {
        vm.arg_error("ValueError", 2, "must be greater than 0");
        return Zval::Null;
    }
    let section = String::from_utf8_lossy(&section_bytes).into_owned();
    let Some(res) = with_open_session(vm, &obj, |vm, sess| {
        match fetch_bodypart(vm, sess, msgno, false) {
            Some(bp) => match bp.find_section(&section) {
                Some(part) => part.to_php_object(vm),
                None => Zval::Bool(false),
            },
            None => Zval::Bool(false),
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_uid(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let msgno = int_arg(vm, args, 1, 0);
    if msgno < 1 {
        vm.arg_error("ValueError", 2, "must be greater than 0");
        return Zval::Null;
    }
    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            if msgno > i.exists {
                warn(vm, "Bad message number");
                return Zval::Bool(false);
            }
            match i.uid_for_msgno(msgno) {
                Ok(uid) => Zval::Long(uid),
                Err(e) => {
                    push_error(vm, e);
                    Zval::Bool(false)
                }
            }
        }
        Session::Pop3(p) => {
            if msgno > p.num_msgs {
                warn(vm, "Bad message number");
                Zval::Bool(false)
            } else {
                Zval::Long(msgno)
            }
        }
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_msgno(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let uid = int_arg(vm, args, 1, 0);
    if uid < 1 {
        return Zval::Long(0);
    }
    let Some(res) = with_open_session(vm, &obj, |_vm, sess| match sess {
        Session::Imap(i) => i.msgno_for_uid(uid).unwrap_or(0),
        Session::Pop3(p) => {
            if uid <= p.num_msgs {
                uid
            } else {
                0
            }
        }
    }) else {
        return Zval::Null;
    };
    Zval::Long(res)
}

// ============================================================================
// Message Manipulation (Append, Flags, Delete, Expunge, Copy, Move)
// ============================================================================

fn imap_append(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let folder_bytes = str_arg(vm, args, 1);
    let msg_bytes = str_arg(vm, args, 2);
    let options = opt_str_arg(vm, args, 3).map(|b| String::from_utf8_lossy(&b).into_owned());
    let internal_date = opt_str_arg(vm, args, 4).map(|b| String::from_utf8_lossy(&b).into_owned());
    let folder_str = String::from_utf8_lossy(&folder_bytes).into_owned();
    let mbox = strip_mailbox_prefix(&folder_str);

    let Some(ok) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.append(
            mbox,
            &msg_bytes,
            options.as_deref(),
            internal_date.as_deref(),
        ) {
            Ok(()) => true,
            Err(e) => {
                push_error(vm, e);
                false
            }
        },
        Session::Pop3(_) => false,
    }) else {
        return Zval::Null;
    };
    Zval::Bool(ok)
}

fn imap_delete(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let seq_bytes = str_arg(vm, args, 1);
    let flags = int_arg(vm, args, 2, 0);
    let use_uid = (flags & FT_UID) != 0;
    let seq = String::from_utf8_lossy(&seq_bytes).into_owned();
    let Some(()) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            if let Err(e) = i.store_flags(&seq, true, "\\Deleted", use_uid) {
                push_error(vm, e);
            }
        }
        Session::Pop3(p) => {
            for n in expand_sequence(&seq, p.num_msgs) {
                p.mark_deleted(n);
            }
        }
    }) else {
        return Zval::Null;
    };
    Zval::Bool(true)
}

fn imap_undelete(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let seq_bytes = str_arg(vm, args, 1);
    let flags = int_arg(vm, args, 2, 0);
    let use_uid = (flags & FT_UID) != 0;
    let seq = String::from_utf8_lossy(&seq_bytes).into_owned();
    let Some(()) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            if let Err(e) = i.store_flags(&seq, false, "\\Deleted", use_uid) {
                push_error(vm, e);
            }
        }
        Session::Pop3(p) => {
            for n in expand_sequence(&seq, p.num_msgs) {
                p.unmark_deleted(n);
            }
        }
    }) else {
        return Zval::Null;
    };
    Zval::Bool(true)
}

fn imap_expunge(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(()) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            if let Err(e) = i.expunge() {
                push_error(vm, e);
            }
        }
        Session::Pop3(p) => {
            if let Err(e) = p.expunge() {
                push_error(vm, e);
            }
        }
    }) else {
        return Zval::Null;
    };
    Zval::Bool(true)
}

fn imap_setflag_full(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let seq_bytes = str_arg(vm, args, 1);
    let flag_bytes = str_arg(vm, args, 2);
    let options = int_arg(vm, args, 3, 0);
    let use_uid = (options & ST_UID) != 0;
    let seq = String::from_utf8_lossy(&seq_bytes).into_owned();
    let flag_str = String::from_utf8_lossy(&flag_bytes).into_owned();
    let Some(()) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            if let Err(e) = i.store_flags(&seq, true, &flag_str, use_uid) {
                push_error(vm, e);
            }
        }
        Session::Pop3(p) => {
            if flag_str.to_ascii_lowercase().contains("\\deleted") {
                for n in expand_sequence(&seq, p.num_msgs) {
                    p.mark_deleted(n);
                }
            }
        }
    }) else {
        return Zval::Null;
    };
    Zval::Bool(true)
}

fn imap_clearflag_full(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let seq_bytes = str_arg(vm, args, 1);
    let flag_bytes = str_arg(vm, args, 2);
    let options = int_arg(vm, args, 3, 0);
    let use_uid = (options & ST_UID) != 0;
    let seq = String::from_utf8_lossy(&seq_bytes).into_owned();
    let flag_str = String::from_utf8_lossy(&flag_bytes).into_owned();
    let Some(()) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => {
            if let Err(e) = i.store_flags(&seq, false, &flag_str, use_uid) {
                push_error(vm, e);
            }
        }
        Session::Pop3(p) => {
            if flag_str.to_ascii_lowercase().contains("\\deleted") {
                for n in expand_sequence(&seq, p.num_msgs) {
                    p.unmark_deleted(n);
                }
            }
        }
    }) else {
        return Zval::Null;
    };
    Zval::Bool(true)
}

fn imap_mail_copy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let seq_bytes = str_arg(vm, args, 1);
    let mbox_bytes = str_arg(vm, args, 2);
    let flags = int_arg(vm, args, 3, 0);
    let use_uid = (flags & CP_UID) != 0;
    let is_move = (flags & CP_MOVE) != 0;
    let seq = String::from_utf8_lossy(&seq_bytes).into_owned();
    let mbox_str = String::from_utf8_lossy(&mbox_bytes).into_owned();
    let dest = strip_mailbox_prefix(&mbox_str);
    let Some(ok) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.copy_messages(&seq, dest, use_uid, is_move) {
            Ok(()) => true,
            Err(e) => {
                push_error(vm, e);
                false
            }
        },
        Session::Pop3(_) => false,
    }) else {
        return Zval::Null;
    };
    Zval::Bool(ok)
}

fn imap_mail_move(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let seq_bytes = str_arg(vm, args, 1);
    let mbox_bytes = str_arg(vm, args, 2);
    let flags = int_arg(vm, args, 3, 0);
    let use_uid = (flags & CP_UID) != 0;
    let seq = String::from_utf8_lossy(&seq_bytes).into_owned();
    let mbox_str = String::from_utf8_lossy(&mbox_bytes).into_owned();
    let dest = strip_mailbox_prefix(&mbox_str);
    let Some(ok) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.copy_messages(&seq, dest, use_uid, true) {
            Ok(()) => true,
            Err(e) => {
                push_error(vm, e);
                false
            }
        },
        Session::Pop3(_) => false,
    }) else {
        return Zval::Null;
    };
    Zval::Bool(ok)
}

// ============================================================================
// Search, Sort, Thread, Quota, ACL
// ============================================================================

fn imap_search(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let criteria_bytes = str_arg(vm, args, 1);
    let flags = int_arg(vm, args, 2, SE_FREE);
    let charset_bytes = opt_str_arg(vm, args, 3).unwrap_or_default();
    let use_uid = (flags & SE_UID) != 0;
    let criteria = String::from_utf8_lossy(&criteria_bytes).into_owned();
    let charset = String::from_utf8_lossy(&charset_bytes).into_owned();

    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.search(&criteria, use_uid, &charset) {
            Ok(ids) => {
                if ids.is_empty() {
                    return Zval::Bool(false);
                }
                let mut arr = ZArray::with_capacity(ids.len());
                for (idx, id) in ids.into_iter().enumerate() {
                    arr.set(Key::Int(idx as i64), Zval::Long(id));
                }
                Zval::Arr(ArrayHandle::new(arr))
            }
            Err(e) => {
                push_error(vm, e);
                Zval::Bool(false)
            }
        },
        Session::Pop3(_) => Zval::Bool(false),
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_sort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let criteria = int_arg(vm, args, 1, 0);
    let reverse = bool_arg(args, 2, false);
    let flags = int_arg(vm, args, 3, 0);
    let search_criteria =
        opt_str_arg(vm, args, 4).map(|b| String::from_utf8_lossy(&b).into_owned());
    let charset = opt_str_arg(vm, args, 5).map(|b| String::from_utf8_lossy(&b).into_owned());

    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.sort(
            criteria,
            reverse,
            flags,
            search_criteria.as_deref(),
            charset.as_deref(),
        ) {
            Ok(ids) => {
                let mut arr = ZArray::with_capacity(ids.len());
                for (idx, id) in ids.into_iter().enumerate() {
                    arr.set(Key::Int(idx as i64), Zval::Long(id));
                }
                Zval::Arr(ArrayHandle::new(arr))
            }
            Err(e) => {
                push_error(vm, e);
                Zval::Bool(false)
            }
        },
        Session::Pop3(_) => Zval::Bool(false),
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_thread(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let flags = int_arg(vm, args, 1, SE_FREE);
    let use_uid = (flags & SE_UID) != 0;

    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.thread(use_uid) {
            Ok(entries) => {
                let mut arr = ZArray::with_capacity(entries.len());
                for (k, v) in entries {
                    arr.set(Key::Str(ZStr::new(k.into_bytes())), Zval::Long(v));
                }
                Zval::Arr(ArrayHandle::new(arr))
            }
            Err(e) => {
                push_error(vm, e);
                Zval::Bool(false)
            }
        },
        Session::Pop3(_) => Zval::Bool(false),
    }) else {
        return Zval::Null;
    };
    res
}

fn quota_map_to_zval(map: std::collections::HashMap<String, imap_proto::QuotaResource>) -> Zval {
    let mut arr = ZArray::with_capacity(map.len());
    // PHP ext-imap populates both top-level `usage`/`limit` (for STORAGE) and nested resource arrays
    if let Some(st) = map.get("STORAGE") {
        arr.set(Key::Str(ZStr::new(b"usage".to_vec())), Zval::Long(st.usage));
        arr.set(Key::Str(ZStr::new(b"limit".to_vec())), Zval::Long(st.limit));
    }
    for (name, res) in map {
        let mut sub = ZArray::with_capacity(2);
        sub.set(
            Key::Str(ZStr::new(b"usage".to_vec())),
            Zval::Long(res.usage),
        );
        sub.set(
            Key::Str(ZStr::new(b"limit".to_vec())),
            Zval::Long(res.limit),
        );
        arr.set(
            Key::Str(ZStr::new(name.into_bytes())),
            Zval::Arr(ArrayHandle::new(sub)),
        );
    }
    Zval::Arr(ArrayHandle::new(arr))
}

fn imap_get_quota(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let root_bytes = str_arg(vm, args, 1);
    let root = String::from_utf8_lossy(&root_bytes).into_owned();
    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.get_quota(&root) {
            Ok(map) => quota_map_to_zval(map),
            Err(e) => {
                push_error(vm, e);
                Zval::Bool(false)
            }
        },
        Session::Pop3(_) => Zval::Bool(false),
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_get_quotaroot(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let mbox_bytes = str_arg(vm, args, 1);
    let mbox_str = String::from_utf8_lossy(&mbox_bytes).into_owned();
    let mbox = strip_mailbox_prefix(&mbox_str);
    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.get_quotaroot(mbox) {
            Ok(map) => quota_map_to_zval(map),
            Err(e) => {
                push_error(vm, e);
                Zval::Bool(false)
            }
        },
        Session::Pop3(_) => Zval::Bool(false),
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_set_quota(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let root_bytes = str_arg(vm, args, 1);
    let size = int_arg(vm, args, 2, -1);
    let root = String::from_utf8_lossy(&root_bytes).into_owned();
    let Some(ok) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.set_quota(&root, size) {
            Ok(()) => true,
            Err(e) => {
                push_error(vm, e);
                false
            }
        },
        Session::Pop3(_) => false,
    }) else {
        return Zval::Null;
    };
    Zval::Bool(ok)
}

fn imap_getacl(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let mbox_bytes = str_arg(vm, args, 1);
    let mbox_str = String::from_utf8_lossy(&mbox_bytes).into_owned();
    let mbox = strip_mailbox_prefix(&mbox_str);
    let Some(res) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.getacl(mbox) {
            Ok(entries) => {
                let mut arr = ZArray::with_capacity(entries.len());
                for (id, rights) in entries {
                    arr.set(
                        Key::Str(ZStr::new(id.into_bytes())),
                        Zval::Str(ZStr::new(rights.into_bytes())),
                    );
                }
                Zval::Arr(ArrayHandle::new(arr))
            }
            Err(e) => {
                push_error(vm, e);
                Zval::Bool(false)
            }
        },
        Session::Pop3(_) => Zval::Bool(false),
    }) else {
        return Zval::Null;
    };
    res
}

fn imap_setacl(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = conn_obj(vm, args, 0) else {
        return Zval::Null;
    };
    let mbox_bytes = str_arg(vm, args, 1);
    let user_bytes = str_arg(vm, args, 2);
    let rights_bytes = str_arg(vm, args, 3);
    let mbox_str = String::from_utf8_lossy(&mbox_bytes).into_owned();
    let mbox = strip_mailbox_prefix(&mbox_str);
    let user = String::from_utf8_lossy(&user_bytes).into_owned();
    let rights = String::from_utf8_lossy(&rights_bytes).into_owned();
    let Some(ok) = with_open_session(vm, &obj, |vm, sess| match sess {
        Session::Imap(i) => match i.setacl(mbox, &user, &rights) {
            Ok(()) => true,
            Err(e) => {
                push_error(vm, e);
                false
            }
        },
        Session::Pop3(_) => false,
    }) else {
        return Zval::Null;
    };
    Zval::Bool(ok)
}

// ============================================================================
// Offline RFC 822 / MIME / Encoding / Compose / Mail Functions
// ============================================================================

fn imap_rfc822_parse_headers(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let raw = str_arg(vm, args, 0);
    let default_host = opt_str_arg(vm, args, 1)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_else(|| "UNKNOWN".to_owned());
    let raw_str = String::from_utf8_lossy(&raw);
    let obj = rfc822::parse_headers_to_object(vm, &raw_str, &default_host);
    Zval::Obj(obj)
}

fn imap_rfc822_write_address(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mailbox = str_arg(vm, args, 0);
    let hostname = str_arg(vm, args, 1);
    let personal = str_arg(vm, args, 2);
    let res = rfc822::write_address(
        &String::from_utf8_lossy(&mailbox),
        &String::from_utf8_lossy(&hostname),
        &String::from_utf8_lossy(&personal),
    );
    Zval::Str(ZStr::new(res.into_bytes()))
}

fn imap_rfc822_parse_adrlist(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = str_arg(vm, args, 0);
    let default_host = str_arg(vm, args, 1);
    let list = rfc822::parse_adrlist(
        &String::from_utf8_lossy(&input),
        &String::from_utf8_lossy(&default_host),
    );
    let mut arr = ZArray::with_capacity(list.len());
    for (i, addr) in list.iter().enumerate() {
        arr.set(Key::Int(i as i64), addr.to_php_object(vm));
    }
    Zval::Arr(ArrayHandle::new(arr))
}

fn imap_base64(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = str_arg(vm, args, 0);
    match encoding::imap_base64_decode(&input) {
        Some(out) => Zval::Str(ZStr::new(out)),
        None => Zval::Bool(false),
    }
}

fn imap_binary(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = str_arg(vm, args, 0);
    Zval::Str(ZStr::new(encoding::imap_binary_encode(&input)))
}

fn imap_qprint(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = str_arg(vm, args, 0);
    match encoding::imap_qprint_decode(&input) {
        Some(out) => Zval::Str(ZStr::new(out)),
        None => Zval::Bool(false),
    }
}

fn imap_8bit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = str_arg(vm, args, 0);
    Zval::Str(ZStr::new(encoding::imap_8bit_encode(&input)))
}

fn imap_utf8(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = str_arg(vm, args, 0);
    Zval::Str(ZStr::new(encoding::imap_utf8_decode(&input)))
}

fn imap_utf7_encode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = str_arg(vm, args, 0);
    Zval::Str(ZStr::new(encoding::imap_utf7_encode(&input)))
}

fn imap_utf7_decode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = str_arg(vm, args, 0);
    match encoding::imap_utf7_decode(&input) {
        Some(out) => Zval::Str(ZStr::new(out)),
        None => {
            warn(vm, "Invalid modified UTF-7 character");
            Zval::Bool(false)
        }
    }
}

fn imap_utf8_to_mutf7(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = str_arg(vm, args, 0);
    match encoding::imap_utf8_to_mutf7(&input) {
        Some(out) => Zval::Str(ZStr::new(out)),
        None => Zval::Bool(false),
    }
}

fn imap_mutf7_to_utf8(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = str_arg(vm, args, 0);
    match encoding::imap_mutf7_to_utf8(&input) {
        Some(out) => Zval::Str(ZStr::new(out)),
        None => Zval::Bool(false),
    }
}

fn imap_mime_header_decode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = str_arg(vm, args, 0);
    let elements = encoding::imap_mime_header_decode(&input);
    let mut arr = ZArray::with_capacity(elements.len());
    for (i, el) in elements.into_iter().enumerate() {
        let o = vm.new_stdclass();
        set_std_prop(&o, "charset", Zval::Str(ZStr::new(el.charset)));
        set_std_prop(&o, "text", Zval::Str(ZStr::new(el.text)));
        arr.set(Key::Int(i as i64), Zval::Obj(o));
    }
    Zval::Arr(ArrayHandle::new(arr))
}

fn imap_mail_compose(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Arr(envelope) = arg(args, 0) else {
        vm.arg_error("TypeError", 1, "must be of type array");
        return Zval::Null;
    };
    let Zval::Arr(bodies) = arg(args, 1) else {
        vm.arg_error("TypeError", 2, "must be of type array");
        return Zval::Null;
    };
    match compose::compose_mail(&envelope, &bodies) {
        Ok(bytes) => Zval::Str(ZStr::new(bytes)),
        Err(e) => {
            warn(vm, e);
            Zval::Bool(false)
        }
    }
}

fn imap_mail(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let to = str_arg(vm, args, 0);
    let subject = str_arg(vm, args, 1);
    let message = str_arg(vm, args, 2);
    let mut headers = opt_str_arg(vm, args, 3).unwrap_or_default();
    if let Some(cc) = opt_str_arg(vm, args, 4)
        && !cc.is_empty()
    {
        if !headers.is_empty() && !headers.ends_with(b"\r\n") {
            headers.extend_from_slice(b"\r\n");
        }
        headers.extend_from_slice(b"Cc: ");
        headers.extend_from_slice(&cc);
    }
    if let Some(bcc) = opt_str_arg(vm, args, 5)
        && !bcc.is_empty()
    {
        if !headers.is_empty() && !headers.ends_with(b"\r\n") {
            headers.extend_from_slice(b"\r\n");
        }
        headers.extend_from_slice(b"Bcc: ");
        headers.extend_from_slice(&bcc);
    }
    let extra = opt_str_arg(vm, args, 6)
        .filter(|rp| !rp.is_empty())
        .map(|rp| {
            let mut v = b"-f".to_vec();
            v.extend_from_slice(&rp);
            v
        })
        .unwrap_or_default();

    let mail_args = vec![
        Zval::Str(ZStr::new(to)),
        Zval::Str(ZStr::new(subject)),
        Zval::Str(ZStr::new(message)),
        Zval::Str(ZStr::new(headers)),
        Zval::Str(ZStr::new(extra)),
    ];
    let cb = Zval::Str(ZStr::new(b"mail".to_vec()));
    vm.call_value(&cb, mail_args).unwrap_or(Zval::Bool(false))
}

// ============================================================================
// Helpers
// ============================================================================

fn expand_sequence(seq: &str, max_msgs: i64) -> Vec<i64> {
    let mut out = Vec::new();
    for part in seq.split(',') {
        let part = part.trim();
        if let Some((a, b)) = part.split_once(':') {
            let start = if a == "*" {
                max_msgs
            } else {
                a.parse::<i64>().unwrap_or(1)
            };
            let end = if b == "*" {
                max_msgs
            } else {
                b.parse::<i64>().unwrap_or(max_msgs)
            };
            let (lo, hi) = if start <= end {
                (start, end)
            } else {
                (end, start)
            };
            for n in lo.max(1)..=hi.min(max_msgs) {
                out.push(n);
            }
        } else if part == "*" {
            if max_msgs >= 1 {
                out.push(max_msgs);
            }
        } else if let Ok(n) = part.parse::<i64>()
            && n >= 1
            && n <= max_msgs
        {
            out.push(n);
        }
    }
    out
}

fn current_rfc2822_date() -> String {
    let unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let now = time::OffsetDateTime::from_unix_timestamp(unix_secs)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let wd = match now.weekday() {
        time::Weekday::Monday => "Mon",
        time::Weekday::Tuesday => "Tue",
        time::Weekday::Wednesday => "Wed",
        time::Weekday::Thursday => "Thu",
        time::Weekday::Friday => "Fri",
        time::Weekday::Saturday => "Sat",
        time::Weekday::Sunday => "Sun",
    };
    let mon = match now.month() {
        time::Month::January => "Jan",
        time::Month::February => "Feb",
        time::Month::March => "Mar",
        time::Month::April => "Apr",
        time::Month::May => "May",
        time::Month::June => "Jun",
        time::Month::July => "Jul",
        time::Month::August => "Aug",
        time::Month::September => "Sep",
        time::Month::October => "Oct",
        time::Month::November => "Nov",
        time::Month::December => "Dec",
    };
    format!(
        "{wd}, {:02} {mon} {:04} {:02}:{:02}:{:02} +0000",
        now.day(),
        now.year(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

fn parse_date_to_unix(date_str: &str) -> i64 {
    // Parse IMAP INTERNALDATE `DD-Mon-YYYY HH:MM:SS +ZZZZ` best-effort
    let parts: Vec<&str> = date_str.split_whitespace().collect();
    if parts.len() < 2 {
        return 0;
    }
    let dmy: Vec<&str> = parts[0].split('-').collect();
    let hms: Vec<&str> = parts[1].split(':').collect();
    if dmy.len() != 3 || hms.len() != 3 {
        return 0;
    }
    let Ok(day) = dmy[0].parse::<u8>() else {
        return 0;
    };
    let month = match dmy[1].to_ascii_lowercase().as_str() {
        "jan" => time::Month::January,
        "feb" => time::Month::February,
        "mar" => time::Month::March,
        "apr" => time::Month::April,
        "may" => time::Month::May,
        "jun" => time::Month::June,
        "jul" => time::Month::July,
        "aug" => time::Month::August,
        "sep" => time::Month::September,
        "oct" => time::Month::October,
        "nov" => time::Month::November,
        "dec" => time::Month::December,
        _ => return 0,
    };
    let Ok(year) = dmy[2].parse::<i32>() else {
        return 0;
    };
    let (Ok(h), Ok(m), Ok(s)) = (
        hms[0].parse::<u8>(),
        hms[1].parse::<u8>(),
        hms[2].parse::<u8>(),
    ) else {
        return 0;
    };
    let Ok(date) = time::Date::from_calendar_date(year, month, day) else {
        return 0;
    };
    let Ok(t) = time::Time::from_hms(h, m, s) else {
        return 0;
    };
    let mut ts = time::PrimitiveDateTime::new(date, t)
        .assume_utc()
        .unix_timestamp();
    if let Some(tz) = parts.get(2)
        && tz.len() == 5
        && let (Ok(tzh), Ok(tzm)) = (tz[1..3].parse::<i64>(), tz[3..5].parse::<i64>())
    {
        let off = (tzh * 3600) + (tzm * 60);
        if tz.starts_with('+') {
            ts -= off;
        } else if tz.starts_with('-') {
            ts += off;
        }
    }
    ts
}

// ============================================================================
// Function Registration Table & Extension Definition
// ============================================================================

macro_rules! imap_functions {
    ($($name:ident => $handler:ident ($decl:literal)),* $(,)?) => {
        &[$(FunctionDefinition {
            name: stringify!($name),
            declaration: concat!("function ", stringify!($name), $decl, " {}"),
            handler: $handler,
        }),*]
    };
}

const FUNCTIONS: &[FunctionDefinition] = imap_functions![
    imap_open => imap_open("(string $mailbox, string $user, #[\\SensitiveParameter] string $password, int $flags = 0, int $retries = 0, array $options = []): \\IMAP\\Connection|false"),
    imap_reopen => imap_reopen("(\\IMAP\\Connection $imap, string $mailbox, int $flags = 0, int $retries = 0): bool"),
    imap_close => imap_close("(\\IMAP\\Connection $imap, int $flags = 0): true"),
    imap_is_open => imap_is_open("(\\IMAP\\Connection $imap): bool"),
    imap_num_msg => imap_num_msg("(\\IMAP\\Connection $imap): int|false"),
    imap_num_recent => imap_num_recent("(\\IMAP\\Connection $imap): int"),
    imap_headers => imap_headers("(\\IMAP\\Connection $imap): array|false"),
    imap_headerinfo => imap_headerinfo("(\\IMAP\\Connection $imap, int $message_num, int $from_length = 0, int $subject_length = 0): \\stdClass|false"),
    imap_rfc822_parse_headers => imap_rfc822_parse_headers("(string $headers, string $default_hostname = \"UNKNOWN\"): \\stdClass"),
    imap_rfc822_write_address => imap_rfc822_write_address("(string $mailbox, string $hostname, string $personal): string|false"),
    imap_rfc822_parse_adrlist => imap_rfc822_parse_adrlist("(string $string, string $default_hostname): array"),
    imap_body => imap_body("(\\IMAP\\Connection $imap, int $message_num, int $flags = 0): string|false"),
    imap_fetchtext => imap_body("(\\IMAP\\Connection $imap, int $message_num, int $flags = 0): string|false"),
    imap_bodystruct => imap_bodystruct("(\\IMAP\\Connection $imap, int $message_num, string $section): \\stdClass|false"),
    imap_fetchbody => imap_fetchbody("(\\IMAP\\Connection $imap, int $message_num, string $section, int $flags = 0): string|false"),
    imap_fetchmime => imap_fetchmime("(\\IMAP\\Connection $imap, int $message_num, string $section, int $flags = 0): string|false"),
    imap_savebody => imap_savebody("(\\IMAP\\Connection $imap, $file, int $message_num, string $section = \"\", int $flags = 0): bool"),
    imap_fetchheader => imap_fetchheader("(\\IMAP\\Connection $imap, int $message_num, int $flags = 0): string|false"),
    imap_fetchstructure => imap_fetchstructure("(\\IMAP\\Connection $imap, int $message_num, int $flags = 0): \\stdClass|false"),
    imap_gc => imap_gc("(\\IMAP\\Connection $imap, int $flags): true"),
    imap_expunge => imap_expunge("(\\IMAP\\Connection $imap): true"),
    imap_delete => imap_delete("(\\IMAP\\Connection $imap, string $message_nums, int $flags = 0): true"),
    imap_undelete => imap_undelete("(\\IMAP\\Connection $imap, string $message_nums, int $flags = 0): true"),
    imap_check => imap_check("(\\IMAP\\Connection $imap): \\stdClass|false"),
    imap_listscan => imap_listscan("(\\IMAP\\Connection $imap, string $reference, string $pattern, string $content): array|false"),
    imap_scanmailbox => imap_listscan("(\\IMAP\\Connection $imap, string $reference, string $pattern, string $content): array|false"),
    imap_mail_copy => imap_mail_copy("(\\IMAP\\Connection $imap, string $message_nums, string $mailbox, int $flags = 0): bool"),
    imap_mail_move => imap_mail_move("(\\IMAP\\Connection $imap, string $message_nums, string $mailbox, int $flags = 0): bool"),
    imap_mail_compose => imap_mail_compose("(array $envelope, array $bodies): string|false"),
    imap_createmailbox => imap_createmailbox("(\\IMAP\\Connection $imap, string $mailbox): bool"),
    imap_create => imap_createmailbox("(\\IMAP\\Connection $imap, string $mailbox): bool"),
    imap_renamemailbox => imap_renamemailbox("(\\IMAP\\Connection $imap, string $from, string $to): bool"),
    imap_rename => imap_renamemailbox("(\\IMAP\\Connection $imap, string $from, string $to): bool"),
    imap_deletemailbox => imap_deletemailbox("(\\IMAP\\Connection $imap, string $mailbox): bool"),
    imap_subscribe => imap_subscribe("(\\IMAP\\Connection $imap, string $mailbox): bool"),
    imap_unsubscribe => imap_unsubscribe("(\\IMAP\\Connection $imap, string $mailbox): bool"),
    imap_append => imap_append("(\\IMAP\\Connection $imap, string $folder, string $message, ?string $options = null, ?string $internal_date = null): bool"),
    imap_ping => imap_ping("(\\IMAP\\Connection $imap): bool"),
    imap_base64 => imap_base64("(string $string): string|false"),
    imap_qprint => imap_qprint("(string $string): string|false"),
    imap_8bit => imap_8bit("(string $string): string|false"),
    imap_binary => imap_binary("(string $string): string|false"),
    imap_utf8 => imap_utf8("(string $mime_encoded_text): string"),
    imap_status => imap_status("(\\IMAP\\Connection $imap, string $mailbox, int $flags): \\stdClass|false"),
    imap_mailboxmsginfo => imap_mailboxmsginfo("(\\IMAP\\Connection $imap): \\stdClass"),
    imap_setflag_full => imap_setflag_full("(\\IMAP\\Connection $imap, string $sequence, string $flag, int $options = 0): true"),
    imap_clearflag_full => imap_clearflag_full("(\\IMAP\\Connection $imap, string $sequence, string $flag, int $options = 0): true"),
    imap_sort => imap_sort("(\\IMAP\\Connection $imap, int $criteria, bool $reverse, int $flags = 0, ?string $search_criteria = null, ?string $charset = null): array|false"),
    imap_uid => imap_uid("(\\IMAP\\Connection $imap, int $message_num): int|false"),
    imap_msgno => imap_msgno("(\\IMAP\\Connection $imap, int $message_uid): int"),
    imap_list => imap_list("(\\IMAP\\Connection $imap, string $reference, string $pattern): array|false"),
    imap_listmailbox => imap_list("(\\IMAP\\Connection $imap, string $reference, string $pattern): array|false"),
    imap_lsub => imap_lsub("(\\IMAP\\Connection $imap, string $reference, string $pattern): array|false"),
    imap_listsubscribed => imap_lsub("(\\IMAP\\Connection $imap, string $reference, string $pattern): array|false"),
    imap_getsubscribed => imap_getsubscribed("(\\IMAP\\Connection $imap, string $reference, string $pattern): array|false"),
    imap_getmailboxes => imap_getmailboxes("(\\IMAP\\Connection $imap, string $reference, string $pattern): array|false"),
    imap_fetch_overview => imap_fetch_overview("(\\IMAP\\Connection $imap, string $sequence, int $flags = 0): array|false"),
    imap_alerts => imap_alerts("(): array|false"),
    imap_errors => imap_errors("(): array|false"),
    imap_last_error => imap_last_error("(): string|false"),
    imap_search => imap_search("(\\IMAP\\Connection $imap, string $criteria, int $flags = 2, string $charset = \"\"): array|false"),
    imap_utf7_decode => imap_utf7_decode("(string $string): string|false"),
    imap_utf7_encode => imap_utf7_encode("(string $string): string"),
    imap_utf8_to_mutf7 => imap_utf8_to_mutf7("(string $string): string|false"),
    imap_mutf7_to_utf8 => imap_mutf7_to_utf8("(string $string): string|false"),
    imap_mime_header_decode => imap_mime_header_decode("(string $string): array|false"),
    imap_thread => imap_thread("(\\IMAP\\Connection $imap, int $flags = 2): array|false"),
    imap_timeout => imap_timeout("(int $timeout_type, int $timeout = -1): int|bool"),
    imap_get_quota => imap_get_quota("(\\IMAP\\Connection $imap, string $quota_root): array|false"),
    imap_get_quotaroot => imap_get_quotaroot("(\\IMAP\\Connection $imap, string $mailbox): array|false"),
    imap_set_quota => imap_set_quota("(\\IMAP\\Connection $imap, string $quota_root, int $mailbox_size): bool"),
    imap_setacl => imap_setacl("(\\IMAP\\Connection $imap, string $mailbox, string $user_id, string $rights): bool"),
    imap_getacl => imap_getacl("(\\IMAP\\Connection $imap, string $mailbox): array|false"),
    imap_mail => imap_mail("(string $to, string $subject, string $message, ?string $additional_headers = null, ?string $cc = null, ?string $bcc = null, ?string $return_path = null): bool"),
];

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("imap")
    .with_info(|_, _| {
        crate::builtins::ext_kit::info_rows(&[
            ("IMAP c-Client Version", "2007f (pure-rust)"),
            ("SSL Support", "enabled"),
        ])
    })
    .with_version(|| "1.0.3")
    .with_constants(CONSTANTS)
    .with_ini(INI)
    .with_classes(CLASSES)
    .with_functions(FUNCTIONS)
    .with_request_hooks(Some(rinit), Some(rshutdown));
