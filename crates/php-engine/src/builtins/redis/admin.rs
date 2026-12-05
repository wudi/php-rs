use super::commands::Reply;
use super::*;
use crate::zval::ZStr;

fn string(value: &Zval) -> Option<&[u8]> {
    value.as_zstr().map(ZStr::as_bytes)
}

fn supplied(vm: &Vm, args: &CallArgs, index: usize) -> bool {
    vm.frames.last().map_or_else(
        || has_arg(args, index),
        |frame| (frame.num_args as usize) > index,
    )
}

fn warn(vm: &mut Vm, message: impl std::fmt::Display) {
    vm.warn(format!("{}(): {message}", vm.current_function_name()));
}

pub(super) fn acl(
    vm: &mut Vm,
    args: &CallArgs,
    command: &mut Cmd,
    clustered: bool,
) -> Option<Reply> {
    let op = vm.to_zstr(&arg(args, 0))?;
    let operands = args.slice(1..);
    let upper = op.to_ascii_uppercase();
    let (reply, minimum) = match upper.as_slice() {
        b"CAT" | b"LIST" | b"USERS" => (Reply::Raw, 0),
        b"LOAD" | b"SAVE" => (Reply::Status, 0),
        b"GENPASS" | b"WHOAMI" => (Reply::Bulk, 0),
        b"SETUSER" => (Reply::Status, 1),
        b"DELUSER" => (Reply::Count, 1),
        b"GETUSER" => (Reply::Pairs, 1),
        b"DRYRUN" => (Reply::Status, 2),
        b"LOG"
            if !clustered
                && string(&arg(args, 1)).is_some_and(|v| v.eq_ignore_ascii_case(b"RESET")) =>
        {
            (Reply::Status, 0)
        }
        b"LOG" => (Reply::AclLog, 0),
        _ if clustered => (Reply::Raw, 0),
        _ => {
            warn(
                vm,
                format_args!("Unknown ACL operation '{}'", op.to_string_lossy()),
            );
            return None;
        }
    };
    if !clustered && operands.len() < minimum {
        let count = if minimum == 1 {
            "one argument"
        } else {
            "two arguments"
        };
        warn(
            vm,
            format_args!(
                "ACL {} requires at least {count}",
                String::from_utf8_lossy(&upper)
            ),
        );
        return None;
    }
    command.arg(op.as_bytes());
    for value in operands.iter() {
        command.arg(vm.to_zstr(&value.deref())?.as_bytes());
    }
    if clustered && !matches!(reply, Reply::Pairs | Reply::AclLog) {
        return Some(Reply::Raw);
    }
    Some(reply)
}

pub(super) fn standalone_acl(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut command = redis::cmd("ACL");
    let Some(reply) = acl(vm, args, &mut command, false) else {
        return FALSE;
    };
    request(vm, &client(vm), command, reply)
}

pub(super) fn slowlog(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let operation = arg(args, 0);
    let op = string(&operation).unwrap_or_default();
    let mut command = redis::cmd("SLOWLOG");
    command.arg(op);
    if op.eq_ignore_ascii_case(b"GET") {
        if supplied(vm, args, 1) {
            command.arg(to_long(&arg(args, 1)));
        }
    } else if !op.eq_ignore_ascii_case(b"LEN") && !op.eq_ignore_ascii_case(b"RESET") {
        warn(
            vm,
            format_args!(
                "Unknown SLOWLOG operation '{}'",
                String::from_utf8_lossy(op)
            ),
        );
        return FALSE;
    }
    request(vm, &client(vm), command, Reply::Raw)
}

pub(super) fn pubsub(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = client(vm);
    let operation = arg(args, 0);
    let op = string(&operation).unwrap_or_default();
    let value = arg(args, 1);
    let mut command = redis::cmd("PUBSUB");
    command.arg(op);
    let reply = match op.to_ascii_uppercase().as_slice() {
        b"NUMPAT" => Reply::Count,
        b"CHANNELS" | b"SHARDCHANNELS" => {
            if supplied(vm, args, 1) {
                let Some(pattern) = string(&value) else {
                    warn(vm, "Invalid pattern value");
                    return FALSE;
                };
                command.arg(pattern);
            }
            Reply::Strings
        }
        b"NUMSUB" | b"SHARDNUMSUB" => {
            if supplied(vm, args, 1) {
                let Some(channels) = value.as_arr() else {
                    warn(vm, "Invalid channels value");
                    return FALSE;
                };
                let options = with_client(&object, |client| client.options.clone());
                for (_, channel) in channels.iter() {
                    let Some(channel) = vm.to_zstr(&channel.deref()) else {
                        return FALSE;
                    };
                    command.arg(options.key(&channel));
                }
            }
            Reply::Pairs
        }
        _ => {
            warn(
                vm,
                format_args!("Unknown PUBSUB operation '{}'", String::from_utf8_lossy(op)),
            );
            return FALSE;
        }
    };
    request(vm, &object, command, reply)
}

pub(super) fn function(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let operation = arg(args, 0);
    let op = string(&operation).unwrap_or_default();
    let mut command = redis::cmd("FUNCTION");
    command.arg(op);
    let operands: Vec<_> = args.slice(1..).iter().map(|value| value.deref()).collect();
    let Some(strings): Option<Vec<_>> = operands.iter().map(string).collect() else {
        warn(vm, "invalid argument");
        return FALSE;
    };
    let matches = |index, expected: &[u8]| {
        strings
            .get(index)
            .is_some_and(|value: &&[u8]| value.eq_ignore_ascii_case(expected))
    };
    let len = strings.len();
    let (reply, error) = match op.to_ascii_uppercase().as_slice() {
        b"DELETE" if len == 0 => (Reply::Status, Some("argument required")),
        b"DUMP" => (Reply::Data, None),
        b"FLUSH" if len > 0 && !matches(0, b"SYNC") && !matches(0, b"ASYNC") => {
            (Reply::Status, Some("invalid argument"))
        }
        b"LIST" if matches(0, b"LIBRARYNAME") && len < 2 => {
            (Reply::Function, Some("argument required"))
        }
        b"LIST" if len > 0 && !matches(0, b"LIBRARYNAME") && !matches(0, b"WITHCODE") => {
            (Reply::Function, Some("invalid argument"))
        }
        b"LIST" | b"STATS" => (Reply::Function, None),
        b"LOAD" if len == 0 || matches(0, b"REPLACE") && len < 2 => {
            (Reply::Data, Some("argument required"))
        }
        b"LOAD" => (Reply::Data, None),
        b"RESTORE"
            if len == 0
                || len > 1
                    && !matches(1, b"FLUSH")
                    && !matches(1, b"APPEND")
                    && !matches(1, b"REPLACE") =>
        {
            (Reply::Status, Some("invalid argument"))
        }
        b"DELETE" | b"FLUSH" | b"KILL" | b"RESTORE" => (Reply::Status, None),
        _ => {
            warn(
                vm,
                format_args!("Unknown operation '{}'", String::from_utf8_lossy(op)),
            );
            return FALSE;
        }
    };
    if let Some(error) = error {
        warn(vm, error);
        return FALSE;
    }
    command.arg(&strings);
    request(vm, &client(vm), command, reply)
}

pub(super) fn decode_function(vm: &mut Vm, options: &Options, values: Vec<Value>) -> Option<Zval> {
    fn decode(vm: &mut Vm, options: &Options, value: Value) -> Option<Zval> {
        match value {
            Value::Array(values) => decode_function(vm, options, values),
            value => Some(Reply::Raw.decode(vm, options, value)),
        }
    }
    let mut result = ZArray::new();
    let mut values = values.into_iter();
    while let Some(value) = values.next() {
        if let Value::BulkString(key) = value {
            result.set(Key::from_bytes(&key), decode(vm, options, values.next()?)?);
        } else {
            result.push(decode(vm, options, value)?);
        }
    }
    Some(result.into())
}

pub(super) fn command(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = client(vm);
    let clustered = with_client(&object, |client| client.cluster.is_some());
    let mut command = redis::cmd("COMMAND");
    let mut reply = Reply::Raw;
    if supplied(vm, args, 0) {
        let Some(opt) = vm.to_zstr(&arg(args, 0)) else {
            return FALSE;
        };
        match opt.to_ascii_uppercase().as_slice() {
            b"COUNT" => reply = Reply::Count,
            b"GETKEYSANDFLAGS" if !clustered => reply = Reply::Failure,
            b"DOCS" | b"INFO" | b"GETKEYS" | b"LIST" | b"GETKEYSANDFLAGS" => {}
            _ => {
                warn(
                    vm,
                    format_args!("Unknown COMMAND operation '{}'", opt.to_string_lossy()),
                );
                return FALSE;
            }
        }
        command.arg(opt.as_bytes());
        if !matches!(reply, Reply::Count) {
            for value in args.slice(1..).iter() {
                let Some(value) = vm.to_zstr(&value.deref()) else {
                    return FALSE;
                };
                command.arg(value.as_bytes());
            }
        }
    }
    request(vm, &object, command, reply)
}

pub(super) fn failover(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut command = redis::cmd("FAILOVER");
    if let Some(to) = arg(args, 0).as_arr() {
        let (mut host, mut port, mut force) = (None, 0, false);
        for (key, value) in to.iter() {
            let Key::Str(key) = &*key else { continue };
            let value = value.deref();
            match key.as_bytes().to_ascii_lowercase().as_slice() {
                b"host" => host = vm.to_zstr(&value),
                b"port" => port = to_long(&value),
                b"force" => force = truthy(&value),
                _ => {}
            }
        }
        let Some(host) = host.filter(|_| port != 0) else {
            warn(vm, "host and port must be provided!");
            return FALSE;
        };
        command.arg("TO").arg(host.as_bytes()).arg(port);
        if force {
            command.arg("FORCE");
        }
    }
    if truthy(&arg(args, 1)) {
        command.arg("ABORT");
    }
    let timeout = to_long(&arg(args, 2));
    if timeout > 0 {
        command.arg("TIMEOUT").arg(timeout);
    }
    request(vm, &client(vm), command, Reply::Status)
}

pub(super) fn replicaof(vm: &mut Vm, args: &mut CallArgs, method: &str) -> Zval {
    if !supplied(vm, args, 1) {
        let mut command = redis::cmd(method);
        command.arg("NO").arg("ONE");
        return request(vm, &client(vm), command, Reply::Status);
    }
    let port = to_long(&arg(args, 1));
    if u16::try_from(port).is_err() {
        warn(vm, format_args!("Invalid port {port}"));
        return FALSE;
    }
    let mut command = redis::cmd(method);
    let Some(host) = vm.to_zstr(&arg(args, 0)) else {
        return FALSE;
    };
    command.arg(host.as_bytes()).arg(port);
    request(vm, &client(vm), command, Reply::Status)
}

pub(super) fn migrate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = client(vm);
    let options = with_client(&object, |client| client.options.clone());
    let (host, key) = (arg(args, 0), arg(args, 2));
    let mut command = redis::cmd("MIGRATE");
    command
        .arg(string(&host).unwrap_or_default())
        .arg(to_long(&arg(args, 1)));
    if let Some(keys) = key.as_arr() {
        if keys.is_empty() {
            warn(vm, "Keys array cannot be empty");
            return FALSE;
        }
        command.arg("");
    } else {
        command.arg(options.key(string(&key).unwrap_or_default()));
    }
    command
        .arg(to_long(&arg(args, 3)))
        .arg(to_long(&arg(args, 4)));
    for (index, option) in [(5, "COPY"), (6, "REPLACE")] {
        if truthy(&arg(args, index)) {
            command.arg(option);
        }
    }
    let credentials = arg(args, 7);
    if !credentials.is_null() {
        let auth = auth_parts(vm, &credentials);
        match auth.as_slice() {
            [password] if credentials.as_arr().is_some() || string(&credentials).is_some() => {
                command.arg("AUTH").arg(password);
            }
            [user, password] => {
                command.arg("AUTH2").arg(user).arg(password);
            }
            _ => warn(
                vm,
                "AUTH must be a string or an array with one or two strings",
            ),
        }
    }
    if let Some(keys) = key.as_arr() {
        command.arg("KEYS");
        for (_, key) in keys.iter() {
            let Some(key) = vm.to_zstr(&key.deref()) else {
                return FALSE;
            };
            command.arg(options.key(&key));
        }
    }
    request(vm, &object, command, Reply::Status)
}

pub(super) fn reset(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let object = client(vm);
    let (connected, mode) = with_client(&object, |client| (client.configured, client.mode));
    if !connected {
        return FALSE;
    }
    if mode == PIPELINE {
        vm.error(
            crate::vm::E::ERROR,
            "Redis::reset(): Reset isn't allowed in pipeline mode!",
        );
        return FALSE;
    }
    if !ensure_connection(vm, &object) {
        return FALSE;
    }
    let result: Result<_> = with_client(&object, |client| {
        let reply = client
            .connection
            .as_mut()
            .unwrap()
            .request(&redis::cmd("RESET"))?;
        if matches!(reply, Value::SimpleString(ref status) if status == "RESET") {
            client.reset_flow();
            client.database = 0;
            client.needs_auth = !client.settings.auth.is_empty();
            client.connection.as_mut().unwrap().lease = None;
            client.subscriptions = pubsub::Subscriptions::default();
            Ok(true)
        } else {
            if let Value::ServerError(error) = reply {
                client.last_error = Some(server_error(&error));
            }
            Ok(false)
        }
    });
    match result {
        Ok(true) => Zval::Bool(true),
        Ok(false) if mode == MULTI => {
            vm.throw_error("RedisException", "Reset failed in multi mode!");
            FALSE
        }
        Ok(false) => FALSE,
        Err(_) => connection_failed(vm, &object),
    }
}

pub(super) fn server(vm: &mut Vm, property: &[u8]) -> Zval {
    let object = client(vm);
    let (connected, mode, saved) = with_client(&object, |client| {
        (
            client.configured,
            client.mode,
            client.hello.get(property).cloned(),
        )
    });
    if !connected {
        return FALSE;
    }
    if mode != ATOMIC {
        let method = if property == b"server" {
            "serverName"
        } else {
            "serverVersion"
        };
        vm.error(
            crate::vm::E::ERROR,
            format!("Redis::{method}(): Can't call {method} in multi or pipeline mode!"),
        );
        return FALSE;
    }
    if let Some(saved) = saved {
        return Zval::from(saved);
    }
    if !ensure_connection(vm, &object) {
        return FALSE;
    }
    let result: Result<_> = with_client(&object, |client| {
        let reply = client
            .connection
            .as_mut()
            .unwrap()
            .request(&redis::cmd("HELLO"))?;
        match reply {
            Value::Array(values) => {
                let mut values = values.into_iter();
                while let (Some(Value::BulkString(key)), Some(value)) =
                    (values.next(), values.next())
                {
                    if let Value::BulkString(value) = value {
                        client.hello.insert(key, value);
                    }
                }
            }
            Value::ServerError(error) => client.last_error = Some(server_error(&error)),
            _ => {}
        }
        Ok(client.hello.get(property).cloned())
    });
    match result {
        Ok(value) => value.map_or(FALSE, Zval::from),
        Err(_) => connection_failed(vm, &object),
    }
}

pub(super) fn decode_client(bytes: &[u8], all: bool) -> Zval {
    use crate::vm::ops::{Num, is_numeric_str};
    let record = |bytes: &[u8]| {
        let mut fields = ZArray::new();
        for field in bytes
            .split(|byte| *byte == b' ')
            .filter(|field| !field.is_empty())
        {
            if let Some(split) = field.iter().position(|byte| *byte == b'=') {
                let value = &field[split + 1..];
                let value = match is_numeric_str(value, false).map(|parsed| parsed.num) {
                    Some(Num::Long(value)) => Zval::Long(value),
                    Some(Num::Double(value)) => Zval::Double(value),
                    None => Zval::from(value),
                };
                fields.set(Key::from_bytes(&field[..split]), value);
            } else {
                fields.push(Zval::from(field));
            }
        }
        if fields.is_empty() {
            FALSE
        } else {
            fields.into()
        }
    };
    if all {
        list(
            bytes
                .split(|byte| *byte == b'\r' || *byte == b'\n')
                .filter(|line| !line.is_empty())
                .map(record)
                .collect(),
        )
    } else {
        record(bytes)
    }
}

fn one_of(value: &[u8], choices: &[&[u8]]) -> bool {
    choices
        .iter()
        .any(|choice| value.eq_ignore_ascii_case(choice))
}

fn choice<'a>(value: &'a Zval, positive: &'static [u8], negative: &'static [u8]) -> &'a [u8] {
    string(value)
        .filter(|value| one_of(value, &[positive, negative]))
        .unwrap_or_else(|| if truthy(value) { positive } else { negative })
}

fn client_options(vm: &mut Vm, command: &mut Cmd, options: &Zval, operation: &[u8]) -> Option<()> {
    let options = options.as_arr()?;
    let named = |name: &[u8]| {
        options.iter().find_map(|(key, value)| match &*key {
            Key::Str(key) if key.eq_ignore_ascii_case(name) => Some(value.deref()),
            _ => None,
        })
    };
    match operation {
        b"LIST" => {
            if let Some(kind) = named(b"type") {
                let kind = string(&kind)?;
                if !one_of(kind, &[b"normal", b"master", b"replica", b"pubsub"]) {
                    return None;
                }
                command.arg("TYPE").arg(kind);
            }
            if let Some(id) = named(b"id") {
                command.arg("ID");
                if let Some(ids) = id.as_arr().filter(|ids| !ids.is_empty()) {
                    for (_, id) in ids.iter() {
                        command.arg(vm.to_zstr(&id.deref())?.as_bytes());
                    }
                } else {
                    command.arg(string(&id)?);
                }
            }
        }
        b"KILL" => {
            if options
                .iter()
                .any(|(key, value)| matches!(*key, Key::Str(_)) && string(&value.deref()).is_none())
            {
                return None;
            }
            for key in ["ID", "TYPE", "USER", "ADDR", "LADDR", "SKIPME"] {
                let Some(value) = named(key.as_bytes()) else {
                    continue;
                };
                let value = string(&value)?;
                let valid = match key {
                    "TYPE" => one_of(
                        value,
                        &[b"normal", b"master", b"replica", b"slave", b"pubsub"],
                    ),
                    "SKIPME" => one_of(value, &[b"yes", b"no"]),
                    _ => true,
                };
                if !valid {
                    return None;
                }
                command.arg(key).arg(value);
            }
        }
        b"TRACKING" => {
            if let Some(redirect) = named(b"redirect") {
                command.arg("REDIRECT").arg(string(&redirect)?);
            }
            if let Some(prefix) = named(b"prefix") {
                if let Some(prefixes) = prefix.as_arr() {
                    for (_, prefix) in prefixes.iter() {
                        command
                            .arg("PREFIX")
                            .arg(vm.to_zstr(&prefix.deref())?.as_bytes());
                    }
                } else {
                    command.arg("PREFIX").arg(string(&prefix)?);
                }
            }
            for flag in ["BCAST", "OPTIN", "OPTOUT", "NOLOOP"] {
                if named(flag.as_bytes()).is_some_and(|value| truthy(&value)) {
                    command.arg(flag);
                }
            }
        }
        _ => unreachable!(),
    }
    Some(())
}

pub(super) fn client_command(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fn build(vm: &mut Vm, args: &CallArgs) -> Option<(Cmd, Reply)> {
        let operation = arg(args, 0);
        let operation = string(&operation)?.to_ascii_uppercase();
        let (first, second) = (arg(args, 1), arg(args, 2));
        let mut command = redis::cmd("CLIENT");
        command.arg(operation.as_slice());
        let reply = match operation.as_slice() {
            b"INFO" => Reply::ClientInfo(false),
            b"LIST" => {
                if has_arg(args, 1) {
                    client_options(vm, &mut command, &first, b"LIST")?;
                }
                Reply::ClientInfo(true)
            }
            b"KILL" => {
                if has_arg(args, 2) {
                    command.arg(string(&first)?);
                    client_options(vm, &mut command, &second, b"KILL")?;
                } else if let Some(address) = string(&first) {
                    command.arg(address);
                } else if has_arg(args, 1) {
                    client_options(vm, &mut command, &first, b"KILL")?;
                }
                Reply::Status
            }
            b"TRACKING" if has_arg(args, 1) => {
                command.arg(choice(&first, b"ON", b"OFF"));
                if has_arg(args, 2) {
                    client_options(vm, &mut command, &second, b"TRACKING")?;
                }
                Reply::Status
            }
            b"CACHING" if has_arg(args, 1) => {
                command.arg(choice(&first, b"YES", b"NO"));
                Reply::Status
            }
            b"NO-EVICT" if has_arg(args, 1) => {
                command.arg(choice(&first, b"ON", b"OFF"));
                Reply::Status
            }
            b"PAUSE" => {
                let Zval::Long(timeout) = first else {
                    return None;
                };
                command.arg(timeout);
                if has_arg(args, 2) {
                    command.arg(string(&second).filter(|mode| one_of(mode, &[b"write", b"all"]))?);
                }
                Reply::Status
            }
            b"REPLY" => {
                if has_arg(args, 1) {
                    command.arg(
                        string(&first).filter(|mode| one_of(mode, &[b"on", b"off", b"skip"]))?,
                    );
                }
                Reply::Status
            }
            b"SETNAME" => {
                command.arg(string(&first)?);
                Reply::Status
            }
            b"UNBLOCK" => {
                command.arg(string(&first)?);
                if has_arg(args, 2) {
                    command
                        .arg(string(&second).filter(|mode| one_of(mode, &[b"timeout", b"error"]))?);
                }
                Reply::Count
            }
            b"ID" | b"GETREDIR" => Reply::Count,
            b"GETNAME" => Reply::Data,
            b"TRACKINGINFO" => Reply::Pairs,
            b"UNPAUSE" => Reply::Status,
            _ => return None,
        };
        Some((command, reply))
    }
    let Some((command, reply)) = build(vm, args) else {
        return FALSE;
    };
    request(vm, &client(vm), command, reply)
}
