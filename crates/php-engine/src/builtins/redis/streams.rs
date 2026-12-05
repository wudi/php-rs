use super::commands::Reply;
use super::*;

pub(super) fn call(vm: &mut Vm, args: &mut CallArgs, name: &str) -> Zval {
    let object = client(vm);
    let (options, cluster) = with_client(&object, |client| {
        (client.options.clone(), client.cluster.is_some())
    });
    let mut command = redis::cmd(name);
    let Some(reply) = build(vm, args, &options, cluster, name, &mut command) else {
        return FALSE;
    };
    request(vm, &object, command, reply)
}

fn warn(vm: &mut Vm, message: impl std::fmt::Display) {
    vm.warn(format!("{}(): {message}", vm.current_function_name()));
}

fn build(
    vm: &mut Vm,
    args: &CallArgs,
    options: &Options,
    cluster: bool,
    name: &str,
    command: &mut Cmd,
) -> Option<Reply> {
    let argc = vm
        .frames
        .last()
        .map_or(args.len(), |frame| frame.num_args as usize);
    if !matches!(name, "XREAD" | "XREADGROUP" | "XGROUP" | "XINFO") {
        command.arg(options.key(&vm.to_zstr(&arg(args, 0))?));
    }
    Some(match name {
        "XADD" => {
            let fields = arg(args, 2);
            let fields = fields.as_arr()?;
            if fields.is_empty() {
                return None;
            }
            let maxlen = to_long(&arg(args, 3));
            let approx = truthy(&arg(args, 4));
            if truthy(&arg(args, 5)) {
                command.arg("NOMKSTREAM");
            }
            if maxlen < 0 || (maxlen == 0 && approx) {
                warn(vm, "Warning:  Invalid MAXLEN argument or approximate flag");
            }
            if maxlen > 0 {
                command.arg("MAXLEN");
                if approx {
                    command.arg("~");
                }
                command.arg(maxlen);
            }
            add_string(vm, command, &arg(args, 1))?;
            let fields = fields.map_entries_owned(|key, value| (key.clone(), value.deref()));
            for (key, value) in fields {
                add_string(vm, command, &key.to_zval())?;
                command.arg(options.pack(vm, &value)?);
            }
            Reply::Bulk
        }
        "XRANGE" | "XREVRANGE" => {
            add_string(vm, command, &arg(args, 1))?;
            add_string(vm, command, &arg(args, 2))?;
            let count = to_long(&arg(args, 3));
            if count >= 0 {
                command.arg("COUNT").arg(count);
            }
            Reply::StreamEntries
        }
        "XREAD" | "XREADGROUP" => {
            let read_group = name == "XREADGROUP";
            if read_group {
                command.arg("GROUP");
                add_string(vm, command, &arg(args, 0))?;
                add_string(vm, command, &arg(args, 1))?;
            }
            let index = if read_group { 2 } else { 0 };
            for (offset, keyword) in ["COUNT", "BLOCK"].into_iter().enumerate() {
                let position = index + offset + 1;
                let value = arg(args, position);
                if position < argc && !value.is_null() {
                    let value = to_long(&value);
                    if read_group && value < 0 {
                        warn(vm, "Negative values for COUNT or BLOCK are illegal.");
                        return None;
                    }
                    if value >= 0 {
                        command.arg(keyword).arg(value);
                    }
                }
            }
            let streams = arg(args, index);
            let streams = streams.as_arr()?;
            if streams.is_empty() {
                return None;
            }
            command.arg("STREAMS");
            let entries = streams.map_entries_owned(|key, value| (key.clone(), value.deref()));
            let mut slot = None;
            for (key, _) in &entries {
                let key = options.key(&vm.to_zstr(&key.to_zval())?);
                if cluster {
                    let current = super::cluster::slot(&key);
                    if slot.is_some_and(|slot| slot != current) {
                        warn(vm, "Warning, not all keys hash to the same slot!");
                        return None;
                    }
                    slot = Some(current);
                }
                command.arg(key);
            }
            for (_, id) in entries {
                add_string(vm, command, &id)?;
            }
            Reply::StreamReads
        }
        "XACK" => {
            add_string(vm, command, &arg(args, 1))?;
            add_ids(vm, command, &arg(args, 2))?;
            Reply::Count
        }
        "XCLAIM" | "XAUTOCLAIM" => {
            add_string(vm, command, &arg(args, 1))?;
            add_string(vm, command, &arg(args, 2))?;
            command.arg(to_long(&arg(args, 3)));
            if name == "XCLAIM" {
                add_ids(vm, command, &arg(args, 4))?;
                claim_options(vm, command, &arg(args, 5));
                Reply::StreamEntries
            } else {
                add_string(vm, command, &arg(args, 4))?;
                let count = to_long(&arg(args, 5));
                if count > 0 {
                    command.arg("COUNT").arg(count);
                }
                if truthy(&arg(args, 6)) {
                    command.arg("JUSTID");
                }
                Reply::StreamAutoClaim
            }
        }
        "XGROUP" => {
            let operation = vm.to_zstr(&arg(args, 0))?;
            let upper = operation.to_ascii_uppercase();
            let needed = match upper.as_slice() {
                b"HELP" => 0,
                b"CREATE" | b"SETID" | b"CREATECONSUMER" | b"DELCONSUMER" => 3,
                b"DESTROY" => 2,
                _ => {
                    warn(
                        vm,
                        format!("Unknown XGROUP operation '{}'", operation.to_string_lossy()),
                    );
                    return None;
                }
            };
            if (1..=needed).any(|index| arg(args, index).is_null()) {
                warn(
                    vm,
                    format!(
                        "Operation '{}' requires {needed} arguments",
                        operation.to_string_lossy()
                    ),
                );
                return None;
            }
            command.arg(operation.as_bytes());
            if needed > 0 {
                command.arg(options.key(&vm.to_zstr(&arg(args, 1))?));
                for index in 2..=needed {
                    add_string(vm, command, &arg(args, index))?;
                }
            }
            if upper == b"CREATE" && truthy(&arg(args, 4)) {
                command.arg("MKSTREAM");
            }
            let entries_read = to_long(&arg(args, 5));
            if matches!(upper.as_slice(), b"CREATE" | b"SETID") && entries_read != -2 {
                command.arg("ENTRIESREAD").arg(entries_read);
            }
            Reply::Raw
        }
        "XPENDING" => {
            add_string(vm, command, &arg(args, 1))?;
            let start = arg(args, 2);
            if !start.is_null() {
                let end = arg(args, 3);
                let count = to_long(&arg(args, 4));
                if end.is_null() || count < 0 {
                    warn(
                        vm,
                        "'$start' must be accompanied by '$end' and '$count' arguments",
                    );
                    return None;
                }
                add_string(vm, command, &start)?;
                add_string(vm, command, &end)?;
                command.arg(count);
                let consumer = arg(args, 5);
                if !consumer.is_null() {
                    add_string(vm, command, &consumer)?;
                }
            }
            Reply::Raw
        }
        "XINFO" => {
            let key = arg(args, 1);
            let extra = arg(args, 2);
            let count = to_long(&arg(args, 3));
            if (key.is_null() && !extra.is_null()) || (extra.is_null() && count != -1) {
                warn(
                    vm,
                    "Cannot pass a non-null optional argument after a NULL one.",
                );
                return None;
            }
            add_string(vm, command, &arg(args, 0))?;
            if !key.is_null() {
                command.arg(options.key(&vm.to_zstr(&key)?));
            }
            if !extra.is_null() {
                add_string(vm, command, &extra)?;
            }
            if count >= 0 {
                command.arg("COUNT").arg(count);
            }
            Reply::StreamInfo
        }
        "XTRIM" => {
            let approx = truthy(&arg(args, 2));
            let minid = truthy(&arg(args, 3));
            command.arg(if minid { "MINID" } else { "MAXLEN" });
            command.arg(if approx { "~" } else { "=" });
            add_string(vm, command, &arg(args, 1))?;
            let limit = to_long(&arg(args, 4));
            if argc > 4 {
                if limit < 0 {
                    warn(vm, "Limit must be >= 0");
                } else if !approx {
                    warn(
                        vm,
                        "Cannot use LIMIT without an approximate match, ignoring",
                    );
                } else {
                    command.arg("LIMIT").arg(limit);
                }
            }
            Reply::Count
        }
        _ => unreachable!(),
    })
}

fn add_string(vm: &mut Vm, command: &mut Cmd, value: &Zval) -> Option<()> {
    command.arg(vm.to_zstr(value)?.as_bytes());
    Some(())
}

fn add_ids(vm: &mut Vm, command: &mut Cmd, values: &Zval) -> Option<()> {
    let values = values.as_arr()?;
    if values.is_empty() {
        return None;
    }
    let ids = values.map_entries_owned(|_, value| value.deref());
    for value in ids {
        add_string(vm, command, &value)?;
    }
    Some(())
}

fn claim_options(vm: &mut Vm, command: &mut Cmd, value: &Zval) {
    let Some(options) = value.as_arr() else {
        return;
    };
    let options = options.map_entries_owned(|key, value| (key.clone(), value.deref()));
    let mut retry = -1;
    let mut time = None;
    let mut force = false;
    let mut justid = false;
    for (key, value) in options {
        if let Key::Str(key) = key {
            let upper = key.to_ascii_uppercase();
            match upper.as_slice() {
                b"IDLE" | b"TIME" => {
                    let value = to_long(&value);
                    if value < 0 {
                        warn(
                            vm,
                            format!(
                                "Invalid XCLAIM option '{}' will be ignored",
                                String::from_utf8_lossy(&upper)
                            ),
                        );
                    }
                    time = (value >= 0).then_some((upper, value));
                }
                b"RETRYCOUNT" => retry = to_long(&value),
                _ => {}
            }
        } else if let Zval::Str(name) = value {
            force |= name.eq_ignore_ascii_case(b"FORCE");
            justid |= name.eq_ignore_ascii_case(b"JUSTID");
        }
    }
    if let Some((name, value)) = time {
        command.arg(name).arg(value);
    }
    if retry != -1 {
        command.arg("RETRYCOUNT").arg(retry);
    }
    if force {
        command.arg("FORCE");
    }
    if justid {
        command.arg("JUSTID");
    }
}

pub(super) fn entries(vm: &mut Vm, options: &Options, values: Vec<Value>) -> Option<Zval> {
    let mut out = ZArray::new();
    for value in values {
        let Value::Array(pair) = value else {
            let Value::BulkString(id) = value else {
                return None;
            };
            out.push(Zval::from(id));
            continue;
        };
        let (id, fields) = pair_values(pair)?;
        let value = match fields {
            Value::Nil => Zval::Null,
            Value::Array(fields) if fields.len().is_multiple_of(2) => {
                Reply::Hash.decode(vm, options, Value::Array(fields))
            }
            _ => return None,
        };
        out.set(Key::from_bytes(&id), value);
    }
    Some(out.into())
}

fn pair_values(mut pair: Vec<Value>) -> Option<(Vec<u8>, Value)> {
    if pair.len() != 2 {
        return None;
    }
    let value = pair.pop()?;
    let Value::BulkString(key) = pair.pop()? else {
        return None;
    };
    Some((key, value))
}

pub(super) fn reads(vm: &mut Vm, options: &Options, values: Vec<Value>) -> Option<Zval> {
    let mut out = ZArray::new();
    for value in values {
        let Value::Array(pair) = value else {
            return None;
        };
        let (key, Value::Array(records)) = pair_values(pair)? else {
            return None;
        };
        out.set(Key::from_bytes(&key), entries(vm, options, records)?);
    }
    Some(out.into())
}

pub(super) fn autoclaim(vm: &mut Vm, options: &Options, values: Vec<Value>) -> Option<Zval> {
    let mut values = values.into_iter();
    let Value::BulkString(cursor) = values.next()? else {
        return None;
    };
    let Value::Array(messages) = values.next()? else {
        return None;
    };
    let mut out = vec![Zval::from(cursor), entries(vm, options, messages)?];
    if let Some(deleted) = values.next() {
        out.push(Reply::Strings.decode(vm, options, deleted));
    }
    Some(list(out))
}

pub(super) fn info(values: Vec<Value>) -> Option<Zval> {
    let mut out = ZArray::new();
    let mut key = None;
    for value in values {
        let value = match (key.is_some(), value) {
            (false, Value::BulkString(bytes)) => {
                key = Some(Key::from_bytes(&bytes));
                continue;
            }
            (false, Value::Int(value)) => {
                key = Some(Key::Int(value));
                continue;
            }
            (_, Value::Array(values)) => info(values)?,
            (true, Value::BulkString(bytes)) => Zval::from(bytes),
            (true, Value::Int(value)) => Zval::Long(value),
            (true, Value::Nil) => Zval::Null,
            _ => return None,
        };
        if let Some(key) = key.take() {
            out.set(key, value);
        } else {
            out.push(value);
        }
    }
    Some(out.into())
}
