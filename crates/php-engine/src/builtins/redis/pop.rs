use super::commands::Reply;
use super::*;

pub(super) fn call(vm: &mut Vm, args: &mut CallArgs, name: &str) -> Zval {
    let object = client(vm);
    let (options, clustered) = with_client(&object, |client| {
        (client.options.clone(), client.cluster.is_some())
    });
    let Some((command, reply)) = build(vm, args, &options, clustered, name) else {
        return FALSE;
    };
    request(vm, &object, command, reply)
}

fn warn(vm: &mut Vm, reason: &str) {
    vm.warn(format!("{}(): {reason}", vm.current_function_name()));
}

fn build(
    vm: &mut Vm,
    args: &CallArgs,
    options: &Options,
    clustered: bool,
    name: &str,
) -> Option<(Cmd, Reply)> {
    let mut command = redis::cmd(name);
    let reply = match name {
        "LPOS" => {
            command.arg(options.key(&vm.to_zstr(&arg(args, 0))?));
            command.arg(options.pack(vm, &arg(args, 1))?);
            let mut rank = None;
            let mut count = -1;
            let mut maxlen = -1;
            if let Some(options) = arg(args, 2).as_arr() {
                for (key, value) in options.iter() {
                    let Key::Str(key) = &*key else { continue };
                    match key.to_ascii_uppercase().as_slice() {
                        b"RANK" => rank = Some(to_long(&value.deref())),
                        b"COUNT" => count = to_long(&value.deref()),
                        b"MAXLEN" => maxlen = to_long(&value.deref()),
                        _ => {}
                    }
                }
            }
            if let Some(rank) = rank {
                command.arg("RANK").arg(rank);
            }
            if count >= 0 {
                command.arg("COUNT").arg(count);
            }
            if maxlen >= 0 {
                command.arg("MAXLEN").arg(maxlen);
            }
            Reply::ListPosition
        }
        "BRPOPLPUSH" => {
            let source = options.key(&vm.to_zstr(&arg(args, 0))?);
            let destination = options.key(&vm.to_zstr(&arg(args, 1))?);
            if clustered && cluster::slot(&source) != cluster::slot(&destination) {
                warn(vm, "Keys must hash to the same slot");
                return None;
            }
            let timeout = to_double(&arg(args, 2));
            if timeout < 0.0 {
                command = redis::cmd("RPOPLPUSH");
            }
            command.arg(source).arg(destination);
            if timeout >= 0.0 {
                command.arg(timeout);
            }
            Reply::Data
        }
        "BLPOP" | "BRPOP" | "BZPOPMIN" | "BZPOPMAX" => {
            let timeout = arg(args, args.len() - 1);
            if !matches!(timeout, Zval::Long(_) | Zval::Double(_)) {
                warn(vm, "Timeout must be a long or double");
                return None;
            }
            let keys = arg(args, 0);
            let keys = if let Some(keys) = keys.as_arr().filter(|_| args.len() == 2) {
                keys.iter().map(|(_, value)| value.deref()).collect()
            } else {
                args.slice(..args.len() - 1)
                    .iter()
                    .map(|value| value.deref())
                    .collect()
            };
            let keys = prepare_keys(
                vm,
                options,
                keys,
                clustered,
                "Not all keys hash to the same slot!",
            )?;
            for key in keys {
                command.arg(key);
            }
            match timeout {
                Zval::Long(value) => command.arg(value),
                Zval::Double(value) => command.arg(value),
                _ => unreachable!(),
            };
            Reply::BlockingPop
        }
        _ => {
            let blocked = name.starts_with('B');
            let sorted_set = matches!(name, "ZMPOP" | "BZMPOP");
            let offset = usize::from(blocked);
            let keys = arg(args, offset);
            let keys = keys.as_arr()?;
            if keys.is_empty() {
                warn(vm, "Must pass at least one key");
                return None;
            }
            let count = to_long(&arg(args, offset + 2));
            if count <= 0 {
                warn(vm, "Count must be > 0");
                return None;
            }
            let direction = vm.to_zstr(&arg(args, offset + 1))?.to_ascii_uppercase();
            let valid = if sorted_set {
                matches!(direction.as_slice(), b"MIN" | b"MAX")
            } else {
                matches!(direction.as_slice(), b"LEFT" | b"RIGHT")
            };
            if !valid {
                warn(
                    vm,
                    if sorted_set {
                        "from must be either 'MIN' or 'MAX'"
                    } else {
                        "from must be either 'LEFT' or 'RIGHT'"
                    },
                );
                return None;
            }
            let keys = keys.iter().map(|(_, value)| value.deref()).collect();
            let keys = prepare_keys(
                vm,
                options,
                keys,
                clustered,
                "All keys don't hash to the same slot",
            )?;
            if blocked {
                command.arg(to_double(&arg(args, 0)));
            }
            command.arg(keys.len());
            for key in keys {
                command.arg(key);
            }
            command.arg(direction);
            if count != 1 {
                command.arg("COUNT").arg(count);
            }
            Reply::MultiPop(sorted_set)
        }
    };
    Some((command, reply))
}

fn prepare_keys(
    vm: &mut Vm,
    options: &Options,
    keys: Vec<Zval>,
    clustered: bool,
    message: &str,
) -> Option<Vec<Vec<u8>>> {
    if keys.is_empty() {
        return None;
    }
    let keys = keys
        .iter()
        .map(|key| vm.to_zstr(key).map(|key| options.key(&key)))
        .collect::<Option<Vec<_>>>()?;
    if clustered {
        let slot = cluster::slot(&keys[0]);
        if keys[1..].iter().any(|key| cluster::slot(key) != slot) {
            warn(vm, message);
            return None;
        }
    }
    Some(keys)
}

pub(super) fn multi_reply(
    vm: &mut Vm,
    options: &Options,
    sorted_set: bool,
    data: Vec<Value>,
) -> Option<Zval> {
    let pair: [Value; 2] = data.try_into().ok()?;
    let [key, Value::Array(items)] = pair else {
        return None;
    };
    let key = Reply::Bulk.decode(vm, options, key);
    let values = if sorted_set {
        let mut pairs = Vec::new();
        for item in items {
            let Value::Array(item) = item else {
                return None;
            };
            if item.len() != 2 {
                return None;
            }
            pairs.extend(item);
        }
        Reply::Scores.decode(vm, options, Value::Array(pairs))
    } else {
        Reply::DataList.decode(vm, options, Value::Array(items))
    };
    Some(list(vec![key, values]))
}
