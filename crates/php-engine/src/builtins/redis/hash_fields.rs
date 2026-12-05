use super::commands::Reply;
use super::*;
use crate::vm::ops::{Num, is_numeric_str};
use crate::zval::ZStr;

pub(super) fn call(vm: &mut Vm, args: &mut CallArgs, name: &str) -> Zval {
    let object = client(vm);
    let options = with_client(&object, |client| client.options.clone());
    let Some((command, reply)) = build(vm, args, &options, name) else {
        return FALSE;
    };
    request(vm, &object, command, reply)
}

fn warn(vm: &mut Vm, reason: &str) {
    vm.warn(format!("{}(): {reason}", vm.current_function_name()));
}

pub(super) fn names(fields: &crate::array::ArrayHandle) -> Vec<Vec<u8>> {
    let mut names = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (_, field) in fields.iter() {
        let field = match field.deref() {
            Zval::Long(field) => itoa::Buffer::new().format(field).as_bytes().to_vec(),
            Zval::Str(field) if !field.is_empty() => {
                match is_numeric_str(&field, false).map(|parsed| parsed.num) {
                    Some(Num::Long(field)) => itoa::Buffer::new().format(field).as_bytes().to_vec(),
                    _ => field.to_vec(),
                }
            }
            _ => continue,
        };
        if seen.insert(field.clone()) {
            names.push(field);
        }
    }
    names
}

fn build(vm: &mut Vm, args: &CallArgs, options: &Options, name: &str) -> Option<(Cmd, Reply)> {
    let mut command = redis::cmd(name);
    command.arg(options.key(&vm.to_zstr(&arg(args, 0))?));
    let has_deadline = matches!(name, "HEXPIRE" | "HPEXPIRE" | "HEXPIREAT" | "HPEXPIREAT");
    let fields = arg(args, if has_deadline { 2 } else { 1 });
    let fields = fields.as_arr()?;
    if fields.is_empty() {
        warn(vm, "Must pass at least one field");
        return None;
    }
    if has_deadline {
        command.arg(to_long(&arg(args, 1)));
        if let Zval::Str(mode) = arg(args, 3) {
            command.arg(mode.as_bytes());
        }
    }
    let reply = match name {
        "HGETEX" | "HGETDEL" => {
            if name == "HGETEX" {
                let (expiry, value) = get_expiry(vm, arg(args, 2))?;
                add_expiry(&mut command, expiry, value);
            }
            let names = names(fields);
            if names.is_empty() {
                warn(vm, "Failed to build context hash table");
                return None;
            }
            command.arg("FIELDS").arg(names.len());
            for name in &names {
                command.arg(name);
            }
            Reply::HashFields(names)
        }
        "HSETEX" => {
            let (mode, expiry, value) = set_expiry(vm, arg(args, 2));
            if let Some(mode) = mode {
                command.arg(mode.as_bytes());
            }
            add_expiry(&mut command, expiry, value);
            command.arg("FIELDS").arg(fields.len());
            let fields = fields.map_entries_owned(|key, value| (key.clone(), value.deref()));
            for (key, value) in fields {
                command.arg(vm.to_zstr(&key.to_zval())?.as_bytes());
                command.arg(options.pack(vm, &value)?);
            }
            Reply::Count
        }
        _ => {
            command.arg("FIELDS").arg(fields.len());
            let fields = fields.map_entries_owned(|_, value| value.deref());
            for field in fields {
                command.arg(vm.to_zstr(&field)?.as_bytes());
            }
            Reply::Raw
        }
    };
    Some((command, reply))
}

fn get_expiry(vm: &mut Vm, option: Zval) -> Option<(Option<ZStr>, Option<i64>)> {
    match option {
        Zval::Null => Some((None, None)),
        Zval::Str(mode) => Some((Some(mode), None)),
        Zval::Arr(options) => {
            let mut result = (None, None);
            for (mode, timeout) in options.iter() {
                if let Key::Str(mode) = &*mode {
                    match timeout.deref() {
                        Zval::Long(timeout) if timeout >= 0 => {
                            result = (Some(mode.clone()), Some(timeout))
                        }
                        _ => {
                            warn(vm, "Expiry must be an integer >= 0");
                            return None;
                        }
                    }
                }
            }
            Some(result)
        }
        _ => {
            warn(vm, "Expiry value must be a string or an array of strings");
            None
        }
    }
}

fn set_expiry(vm: &mut Vm, options: Zval) -> (Option<ZStr>, Option<ZStr>, Option<i64>) {
    let mut condition = None;
    let mut expiry = None;
    let mut deadline = None;
    if let Some(options) = options.as_arr() {
        let options = options.map_entries_owned(|key, value| (key.clone(), value.deref()));
        for (key, value) in options {
            match key {
                Key::Int(_) => {
                    if let Zval::Str(option) = value {
                        match option.to_ascii_uppercase().as_slice() {
                            b"FNX" | b"FXX" => condition = Some(option),
                            b"KEEPTTL" => {
                                expiry = Some(option);
                                deadline = None;
                            }
                            _ => {}
                        }
                    }
                }
                Key::Str(option)
                    if matches!(
                        option.to_ascii_uppercase().as_slice(),
                        b"EX" | b"PX" | b"EXAT" | b"PXAT"
                    ) =>
                {
                    let value = to_long(&value);
                    if value >= 0 {
                        expiry = Some(option);
                        deadline = Some(value);
                    } else {
                        warn(vm, "Timeouts must be >= 0");
                    }
                }
                _ => {}
            }
        }
    }
    (condition, expiry, deadline)
}

fn add_expiry(command: &mut Cmd, option: Option<ZStr>, deadline: Option<i64>) {
    if let Some(option) = option {
        command.arg(option.as_bytes());
        if let Some(deadline) = deadline {
            command.arg(deadline);
        }
    }
}
