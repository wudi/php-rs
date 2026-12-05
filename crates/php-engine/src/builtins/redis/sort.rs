use super::commands::Reply;
use super::*;

pub(super) fn call(vm: &mut Vm, args: &mut CallArgs, operation: &str) -> Zval {
    let object = client(vm);
    let (options, clustered) = with_client(&object, |client| {
        (client.options.clone(), client.cluster.is_some())
    });
    let Some(key) = vm.to_zstr(&arg(args, 0)) else {
        return FALSE;
    };
    let legacy = !matches!(operation, "SORT" | "SORT_RO");
    if legacy {
        vm.deprecated(format!(
            "Method {}() is deprecated",
            vm.current_function_name()
        ));
        if key.is_empty() || vm.exception.is_some() {
            return FALSE;
        }
    }
    let key = options.key(&key);
    let mut command = redis::cmd(if legacy { "SORT" } else { operation });
    command.arg(&key);
    if legacy {
        if legacy_options(vm, &mut command, args, operation, &options).is_none() {
            return FALSE;
        }
    } else if let Some(arguments) = arg(args, 1).as_arr()
        && !sort_options(vm, &mut command, arguments, clustered, &key)
    {
        return FALSE;
    }
    request(vm, &object, command, Reply::Raw)
}

fn warn(vm: &mut Vm, reason: &str) {
    vm.warn(format!("{}(): {reason}", vm.current_function_name()));
}

fn sort_options(
    vm: &mut Vm,
    command: &mut Cmd,
    args: &crate::array::ArrayHandle,
    clustered: bool,
    key: &[u8],
) -> bool {
    let option = |lower: &[u8], upper: &[u8]| {
        args.query_str(lower, Zval::deref)
            .or_else(|| args.query_str(upper, Zval::deref))
    };
    if let Some(Zval::Str(pattern)) = option(b"by", b"BY") {
        if clustered {
            warn(vm, "SORT BY option is not allowed in Redis Cluster");
            return false;
        }
        command.arg("BY").arg(pattern.as_bytes());
    }
    if let Some(Zval::Str(direction)) = option(b"sort", b"SORT") {
        command.arg(direction.as_bytes());
    }
    if let Some(Zval::Str(destination)) = option(b"store", b"STORE") {
        // phpRedis sends the STORE option as supplied, unlike the legacy methods.
        if clustered && cluster::slot(key) != cluster::slot(&destination) {
            warn(vm, "Error, SORT key and STORE key have different slots!");
            return false;
        }
        command.arg("STORE").arg(destination.as_bytes());
    }
    if let Some(patterns @ (Zval::Str(_) | Zval::Arr(_))) = option(b"get", b"GET") {
        if clustered {
            warn(vm, "GET option for SORT disabled in Redis Cluster");
            return false;
        }
        match patterns {
            Zval::Str(pattern) => {
                command.arg("GET").arg(pattern.as_bytes());
            }
            Zval::Arr(patterns) => {
                let mut added = false;
                for (_, pattern) in patterns.iter() {
                    if let Zval::Str(pattern) = pattern.deref() {
                        command.arg("GET").arg(pattern.as_bytes());
                        added = true;
                    }
                }
                if !added {
                    warn(vm, "Array of GET values requested, but none are valid");
                    return false;
                }
            }
            _ => unreachable!(),
        }
    }
    if option(b"alpha", b"ALPHA").is_some_and(|value| truthy(&value)) {
        command.arg("ALPHA");
    }
    if let Some(Zval::Arr(limit)) = option(b"limit", b"LIMIT")
        && let (Some(offset), Some(count)) = (
            limit.query_int(0, Zval::deref),
            limit.query_int(1, Zval::deref),
        )
    {
        if !matches!(offset, Zval::Str(_) | Zval::Long(_))
            || !matches!(count, Zval::Str(_) | Zval::Long(_))
        {
            warn(vm, "LIMIT options on SORT command must be longs or strings");
            return false;
        }
        command
            .arg("LIMIT")
            .arg(to_long(&offset))
            .arg(to_long(&count));
    }
    true
}

fn legacy_options(
    vm: &mut Vm,
    command: &mut Cmd,
    args: &CallArgs,
    operation: &str,
    options: &Options,
) -> Option<()> {
    if let Zval::Str(pattern) = arg(args, 1)
        && !pattern.is_empty()
    {
        command.arg("BY").arg(pattern.as_bytes());
    }
    let offset = to_long(&arg(args, 3));
    let count = to_long(&arg(args, 4));
    if offset >= 0 && count >= 0 {
        command.arg("LIMIT").arg(offset).arg(count);
    }
    let get = arg(args, 2);
    if let Some(patterns) = get.as_arr() {
        let patterns = patterns.map_entries_owned(|_, value| value.deref());
        for pattern in patterns {
            command.arg("GET").arg(vm.to_zstr(&pattern)?.as_bytes());
        }
    } else if !get.is_null() {
        command.arg("GET").arg(vm.to_zstr(&get)?.as_bytes());
    }
    if operation.starts_with("DESC") {
        command.arg("DESC");
    }
    if operation.ends_with("ALPHA") {
        command.arg("ALPHA");
    }
    if let Zval::Str(store) = arg(args, 5)
        && !store.is_empty()
    {
        command.arg("STORE").arg(options.key(&store));
    }
    Some(())
}
