//! `AMQPConnection`.

use std::rc::Rc;

use crate::array::ArrayHandle;
use crate::builtins::ext_kit::{
    CallArgs, array_arg, deprecate, float_arg, ini_int, int_arg, notice, or_null, payload, str_arg,
    warn,
};
use crate::builtins::fs;
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::helpers::{
    CONNECTION_EX, MAX_CREDENTIALS, MAX_IDENTIFIER, alive, array_get, fail, forward, handler,
    ini_double, ini_text, new_instance, parse_int, parse_verify, prop_bool, prop_double, prop_long,
    prop_str, set_prop, set_this_prop, this_prop, throw, throw_exact, to_str, valid_timeout,
};
use super::proto::{Client, ConnectParams};
use super::state::{ConnectionData, Link, LinkState, link_of, persistent_link};

pub(super) fn create(_: &mut Vm, _: &Rc<ClassEntry>) -> Extra {
    payload(ConnectionData::default())
}

fn this_link(vm: &Vm) -> Option<Link> {
    link_of(&vm.this()?)
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

fn check_len(vm: &mut Vm, name: &str, value: ZStr, max: usize, unit: &str) -> Option<ZStr> {
    if value.len() > max {
        return fail(
            vm,
            CONNECTION_EX,
            format!("Parameter '{name}' exceeds {max} {unit} limit."),
        );
    }
    Some(value)
}

fn check_port(vm: &mut Vm, port: i64) -> Option<i64> {
    if (1..=65535).contains(&port) {
        return Some(port);
    }
    fail(
        vm,
        CONNECTION_EX,
        "Parameter 'port' must be a valid port number between 1 and 65535.",
    )
}

fn check_timeout(vm: &mut Vm, name: &str, timeout: f64) -> Option<f64> {
    if valid_timeout(timeout) {
        return Some(timeout);
    }
    fail(
        vm,
        CONNECTION_EX,
        format!("Parameter '{name}' must be greater than or equal to zero."),
    )
}

fn check_sasl(vm: &mut Vm, method: i64) -> Option<i64> {
    if matches!(method, 0 | 1) {
        return Some(method);
    }
    fail(
        vm,
        CONNECTION_EX,
        "Invalid SASL method given. Method must be AMQP_SASL_METHOD_PLAIN or AMQP_SASL_METHOD_EXTERNAL.",
    )
}

// ---------------------------------------------------------------------------
// Constructor
// ---------------------------------------------------------------------------

/// Fills connection properties from the constructor array or INI defaults.
struct Config<'a, 'v> {
    vm: &'a mut Vm<'v>,
    o: ZObj,
    source: Option<ArrayHandle>,
}

impl Config<'_, '_> {
    fn get(&self, key: &str) -> Option<Zval> {
        array_get(self.source.as_ref()?, key)
    }

    fn set(&self, prop: &str, value: impl Into<Zval>) {
        set_prop(&self.o, prop.as_bytes(), value);
    }

    fn text(&mut self, value: &Zval) -> Option<ZStr> {
        let text = to_str(self.vm, value)?;
        alive(self.vm)?;
        Some(text)
    }

    fn nonempty(&mut self, key: &str) -> Option<Option<ZStr>> {
        match self.get(key) {
            Some(value) => Some(Some(self.text(&value)?).filter(|t| !t.is_empty())),
            None => Some(None),
        }
    }

    fn int(&mut self, key: &str) -> Option<Option<i64>> {
        let Some(value) = self.get(key) else {
            return Some(None);
        };
        let n = self.vm.to_long_cast(&value);
        alive(self.vm)?;
        Some(Some(n))
    }

    fn timeout(&mut self, key: &str, value: &Zval) -> Option<f64> {
        let t = self.vm.to_double_cast(value);
        alive(self.vm)?;
        check_timeout(self.vm, key, t)
    }

    fn read_timeout(&mut self) -> Option<f64> {
        let legacy = self.get("timeout");
        if let Some(value) = self.get("read_timeout") {
            let t = self.timeout("read_timeout", &value)?;
            if legacy.is_some() {
                notice(
                    self.vm,
                    "Parameter 'timeout' is deprecated, 'read_timeout' used instead",
                );
            }
            return Some(t);
        }
        if let Some(value) = legacy {
            deprecate(
                self.vm,
                "Parameter 'timeout' is deprecated; use 'read_timeout' instead",
            );
            return self.timeout("timeout", &value);
        }
        if !ini_text(self.vm, "amqp.timeout").is_empty() {
            deprecate(
                self.vm,
                "INI setting 'amqp.timeout' is deprecated; use 'amqp.read_timeout' instead",
            );
            if &ini_text(self.vm, "amqp.read_timeout")[..] == b"0" {
                return Some(ini_double(self.vm, "amqp.timeout"));
            }
            notice(
                self.vm,
                "INI setting 'amqp.read_timeout' will be used instead of 'amqp.timeout'",
            );
        }
        Some(ini_double(self.vm, "amqp.read_timeout"))
    }

    fn fill(&mut self) -> Option<()> {
        for (key, max) in [
            ("login", MAX_CREDENTIALS),
            ("password", MAX_CREDENTIALS),
            ("host", MAX_IDENTIFIER),
            ("vhost", MAX_IDENTIFIER),
        ] {
            let value = match self.nonempty(key)? {
                Some(value) => check_len(self.vm, key, value, max, "character")?,
                None => ini_text(self.vm, &format!("amqp.{key}")),
            };
            self.set(key, value);
        }

        let port = match self.int("port")? {
            Some(port) => check_port(self.vm, port)?,
            None => ini_int(self.vm, "amqp.port"),
        };
        self.set("port", port);

        let read = self.read_timeout()?;
        self.set("readTimeout", read);
        for (key, prop) in [
            ("write_timeout", "writeTimeout"),
            ("rpc_timeout", "rpcTimeout"),
            ("connect_timeout", "connectTimeout"),
        ] {
            let t = match self.get(key) {
                Some(value) => self.timeout(key, &value)?,
                None => ini_double(self.vm, &format!("amqp.{key}")),
            };
            self.set(prop, t);
        }

        let int_max = i64::from(i32::MAX);
        for (key, prop, range) in [
            ("channel_max", "channelMax", 1..=256),
            ("frame_max", "frameMax", 1..=int_max),
            ("heartbeat", "heartbeat", 0..=int_max),
        ] {
            let n = match self.int(key)? {
                Some(n) if range.contains(&n) => n,
                Some(_) => {
                    return fail(
                        self.vm,
                        CONNECTION_EX,
                        format!("Parameter '{key}' is out of range."),
                    );
                }
                None => ini_int(self.vm, &format!("amqp.{key}")),
            };
            self.set(prop, n);
        }

        let sasl = match self.get("sasl_method") {
            None => ini_int(self.vm, "amqp.sasl_method"),
            Some(Zval::Long(n)) => n,
            Some(Zval::Str(s)) => parse_int(&s).unwrap_or(-1),
            Some(_) => -1,
        };
        let sasl = check_sasl(self.vm, sasl)?;
        self.set("saslMethod", sasl);

        for key in ["cacert", "key", "cert"] {
            let value = match self.get(key) {
                Some(Zval::Null) => Zval::Null,
                Some(value) => self.text(&value)?.into(),
                None => {
                    let value = ini_text(self.vm, &format!("amqp.{key}"));
                    or_null((!value.is_empty()).then_some(Zval::Str(value)))
                }
            };
            self.set(key, value);
        }

        let verify = match self.get("verify") {
            None => parse_verify(&ini_text(self.vm, "amqp.verify")).or(Some(true)),
            Some(Zval::Bool(b)) => Some(b),
            Some(Zval::Long(n @ (0 | 1))) => Some(n == 1),
            Some(Zval::Str(s)) => parse_verify(&s),
            Some(_) => None,
        };
        let Some(verify) = verify else {
            return fail(
                self.vm,
                CONNECTION_EX,
                "Invalid boolean value for 'verify'.",
            );
        };
        self.set("verify", verify);

        let default_ca = match self.get("default_ca") {
            Some(value) => self.vm.is_true(&value),
            None => ini_int(self.vm, "amqp.default_ca") != 0,
        };
        self.set("defaultCa", default_ca);

        let name = self.nonempty("connection_name")?;
        self.set("connectionName", or_null(name.map(Zval::Str)));
        Some(())
    }
}

handler! {
    fn construct(vm, args) {
        let o = vm.this()?;
        let source = array_arg(args, 0);
        Config { vm, o, source }.fill()?;
        None
    }
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

fn optional(o: &ZObj, prop: &[u8]) -> Option<Vec<u8>> {
    let value = prop_str(o, prop);
    (!value.is_empty()).then(|| value.to_vec())
}

/// Resolve a TLS file. `Some(None)` means the file is not configured.
fn tls_path(vm: &mut Vm, o: &ZObj, prop: &[u8]) -> Option<Option<Vec<u8>>> {
    let Some(path) = optional(o, prop) else {
        return Some(None);
    };
    if fs::check_open_basedir(vm, &path) {
        return None;
    }
    if vm.sandbox.is_some() && !crate::sandbox::check_fs(vm, &path, false) {
        return None;
    }
    alive(vm)?;
    Some(Some(
        fs::expand_filepath(vm, &path, None).unwrap_or_else(|| fs::abs_path(vm, &path)),
    ))
}

fn params(vm: &mut Vm, o: &ZObj, persistent: bool) -> Option<ConnectParams> {
    Some(ConnectParams {
        cacert: tls_path(vm, o, b"cacert")?,
        cert: tls_path(vm, o, b"cert")?,
        key: tls_path(vm, o, b"key")?,
        host: prop_str(o, b"host").to_vec(),
        port: prop_long(o, b"port") as u16,
        vhost: prop_str(o, b"vhost").to_vec(),
        login: prop_str(o, b"login").to_vec(),
        password: prop_str(o, b"password").to_vec(),
        connect_timeout: prop_double(o, b"connectTimeout"),
        read_timeout: prop_double(o, b"readTimeout"),
        write_timeout: prop_double(o, b"writeTimeout"),
        rpc_timeout: prop_double(o, b"rpcTimeout"),
        channel_max: prop_long(o, b"channelMax") as u16,
        frame_max: prop_long(o, b"frameMax") as u32,
        heartbeat: prop_long(o, b"heartbeat").min(i64::from(u16::MAX)) as u16,
        verify: prop_bool(o, b"verify"),
        default_ca: prop_bool(o, b"defaultCa"),
        sasl_method: prop_long(o, b"saslMethod"),
        connection_name: optional(o, b"connectionName"),
        persistent,
    })
}

/// Identity of a persistent connection. Timeouts are reapplied on reuse.
fn persist_key(p: &ConnectParams) -> Vec<u8> {
    format!(
        "{:?}",
        ConnectParams {
            connect_timeout: 0.0,
            read_timeout: 0.0,
            write_timeout: 0.0,
            rpc_timeout: 0.0,
            ..p.clone()
        }
    )
    .into_bytes()
}

fn mode(persistent: bool) -> &'static str {
    if persistent {
        "persistent"
    } else {
        "transient"
    }
}

/// Detach the current link, closing channels that still refer to it.
fn detach(o: &ZObj) {
    let old = o.native(|d: &mut ConnectionData| d.link.take()).flatten();
    if let Some(old) = old {
        old.borrow_mut().release(true);
    }
}

fn open(vm: &mut Vm, persistent: bool) -> Option<()> {
    let o = vm.this()?;
    if let Some(link) = link_of(&o)
        && link.borrow().connected()
    {
        if link.borrow().is_persistent() != persistent {
            throw(
                vm,
                CONNECTION_EX,
                format!(
                    "Attempt to start {} connection while {} one already established. Continue.",
                    mode(persistent),
                    mode(!persistent)
                ),
            );
        }
        return None;
    }
    detach(&o);
    if vm.sandbox.is_some() && !crate::sandbox::check_net(vm, &prop_str(&o, b"host")) {
        return None;
    }
    let p = params(vm, &o, persistent)?;
    let link = if persistent {
        persistent_link(vm, persist_key(&p), |idle| match idle {
            Some(mut client) => {
                client.set_timeouts(p.read_timeout, p.write_timeout, p.rpc_timeout)?;
                Ok(client)
            }
            None => Client::connect(&p),
        })?
    } else {
        let client = Client::connect(&p)
            .map_err(|e| throw_exact(vm, CONNECTION_EX, e))
            .ok()?;
        LinkState::new(client)
    };
    o.native(|d: &mut ConnectionData| d.link = Some(link));
    Some(())
}

fn close(vm: &mut Vm, persistent: bool, action: &str) -> Option<()> {
    let o = vm.this()?;
    let Some(link) = link_of(&o) else {
        return Some(());
    };
    let link = link.borrow();
    if link.client().is_none() {
        return Some(());
    }
    if link.is_persistent() != persistent {
        return fail(
            vm,
            CONNECTION_EX,
            format!(
                "Attempted to {action} a {} connection while a {} connection is established. Call '{}{}' instead",
                mode(persistent),
                mode(!persistent),
                if persistent { "" } else { "p" },
                if action == "close" {
                    "disconnect"
                } else {
                    action
                },
            ),
        );
    }
    drop(link);
    detach(&o);
    Some(())
}

pub(super) fn is_connected(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    this_link(vm).is_some_and(|l| l.borrow().connected()).into()
}

pub(super) fn is_persistent(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    this_link(vm)
        .is_some_and(|l| l.borrow().is_persistent())
        .into()
}

// ---------------------------------------------------------------------------
// Accessors
// ---------------------------------------------------------------------------

fn store<T: Into<Zval>>(vm: &Vm, prop: &str, value: Option<T>) {
    if let Some(value) = value {
        set_this_prop(vm, prop.as_bytes(), value);
    }
}

fn set_text(vm: &mut Vm, args: &CallArgs, prop: &str, max: usize, unit: &str) {
    let value = check_len(vm, prop, str_arg(args, 0), max, unit);
    store(vm, prop, value);
}

fn set_timeout_prop(vm: &mut Vm, args: &CallArgs, prop: &str, label: &str, what: &str) {
    let Some(o) = vm.this() else { return };
    let Some(t) = check_timeout(vm, label, float_arg(args, 0, 0.0)) else {
        return;
    };
    set_prop(&o, prop.as_bytes(), t);
    let Some(link) = link_of(&o) else { return };
    let mut link = link.borrow_mut();
    if !link.connected() {
        return;
    }
    if let Some(client) = link.client_mut()
        && client
            .set_timeouts(
                prop_double(&o, b"readTimeout"),
                prop_double(&o, b"writeTimeout"),
                prop_double(&o, b"rpcTimeout"),
            )
            .is_err()
    {
        link.release(true);
        throw(vm, CONNECTION_EX, format!("Could not set {what} timeout"));
    }
}

forward! {
    connect => |vm, _args| open(vm, false);
    pconnect => |vm, _args| open(vm, true);
    disconnect => |vm, _args| close(vm, false, "close");
    pdisconnect => |vm, _args| close(vm, true, "close");
    reconnect => |vm, _args| close(vm, false, "reconnect").and_then(|()| open(vm, false));
    preconnect => |vm, _args| close(vm, true, "reconnect").and_then(|()| open(vm, true));

    set_host => |vm, args| set_text(vm, args, "host", MAX_IDENTIFIER, "character");
    set_vhost => |vm, args| set_text(vm, args, "vhost", MAX_IDENTIFIER, "characters");
    set_login => |vm, args| set_text(vm, args, "login", MAX_CREDENTIALS, "character");
    set_password => |vm, args| set_text(vm, args, "password", MAX_CREDENTIALS, "character");
    set_port => |vm, args| {
        let port = check_port(vm, int_arg(args, 0, 0));
        store(vm, "port", port);
    };
    set_sasl => |vm, args| {
        let method = check_sasl(vm, int_arg(args, 0, 0));
        store(vm, "saslMethod", method);
    };
    enable_default_ca => |vm, _args| set_this_prop(vm, b"defaultCa", true);
    disable_default_ca => |vm, _args| set_this_prop(vm, b"defaultCa", false);

    set_timeout => |vm, args| {
        deprecate(
            vm,
            "AMQPConnection::setTimeout($timeout) method is deprecated; use AMQPConnection::setReadTimeout($timeout) instead",
        );
        set_timeout_prop(vm, args, "readTimeout", "timeout", "read");
    };
    set_read_timeout => |vm, args| set_timeout_prop(vm, args, "readTimeout", "readTimeout", "read");
    set_write_timeout => |vm, args| set_timeout_prop(vm, args, "writeTimeout", "writeTimeout", "write");
    set_rpc_timeout => |vm, args| set_timeout_prop(vm, args, "rpcTimeout", "rpcTimeout", "RPC");
}

pub(super) fn get_timeout(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    deprecate(
        vm,
        "AMQPConnection::getTimeout() method is deprecated; use AMQPConnection::getReadTimeout() instead",
    );
    this_prop(vm, b"readTimeout")
}

fn negotiated(vm: &Vm, read: fn(&Client) -> i64) -> Option<Zval> {
    this_link(vm)?.borrow().client().map(|c| read(c).into())
}

pub(super) fn get_used_channels(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    negotiated(vm, |c| c.used_channels().into()).unwrap_or_else(|| {
        warn(vm, "Connection is not connected.");
        Zval::Long(0)
    })
}

pub(super) fn get_max_channels(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    negotiated(vm, |c| c.channel_max().into()).unwrap_or_else(|| this_prop(vm, b"channelMax"))
}

pub(super) fn get_max_frame(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    negotiated(vm, |c| c.frame_max().into()).unwrap_or_else(|| this_prop(vm, b"frameMax"))
}

pub(super) fn get_heartbeat(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    negotiated(vm, |c| c.heartbeat().into()).unwrap_or_else(|| this_prop(vm, b"heartbeat"))
}

handler! {
    fn io(vm, _args) {
        let io = new_instance(vm, b"AMQPConnectionIO")?;
        set_prop(&io, b"connection", vm.this()?);
        Some(io.into())
    }
}
