//! RedisArray moves values through the client so shards can be reached through
//! different transports or with different credentials.

use super::*;

pub(super) fn move_key(vm: &mut Vm, source: &ZObj, target: &ZObj, key: &[u8]) {
    let (source_endpoint, source_db, source_options, source_busy) = with_client(source, |client| {
        (
            client.settings.endpoint.clone(),
            client.database,
            client.options.clone(),
            client.mode != ATOMIC || client.watched || client.subscriptions.active(),
        )
    });
    let (target_options, target_busy, same_endpoint) = with_client(target, |client| {
        (
            client.options.clone(),
            client.mode != ATOMIC || client.watched || client.subscriptions.active(),
            source_endpoint == client.settings.endpoint && source_db == client.database,
        )
    });
    let source_key = source_options.key(key);
    let target_key = target_options.key(key);
    if source_busy || target_busy || (same_endpoint && source_key == target_key) {
        return;
    }

    let index_member = Zval::from(key);
    let Some(source_member) = source_options.pack(vm, &index_member) else {
        return;
    };
    let Some(target_member) = target_options.pack(vm, &index_member) else {
        return;
    };
    if !matches!(
        wire(vm, source, redis::cmd("WATCH").arg(&source_key)),
        Some(Value::Okay)
    ) {
        return;
    }
    with_client(source, |client| client.watched = true);
    if let Some(mut commands) = copy_commands(vm, source, &source_key, &target_key) {
        let mut add = redis::cmd("SADD");
        add.arg(target_options.key(INDEX.as_bytes()))
            .arg(target_member);
        commands.push(add);
        if transaction(vm, target, &commands) {
            let mut delete = redis::cmd("DEL");
            delete.arg(&source_key);
            let mut remove = redis::cmd("SREM");
            remove
                .arg(source_options.key(INDEX.as_bytes()))
                .arg(source_member);
            transaction(vm, source, &[delete, remove]);
        }
    }
    if with_client(source, |client| client.watched) {
        if !matches!(wire(vm, source, &redis::cmd("UNWATCH")), Some(Value::Okay)) {
            with_client(source, |client| client.connection = None);
        }
        with_client(source, |client| client.watched = false);
    }
}

fn copy_commands(
    vm: &mut Vm,
    source: &ZObj,
    source_key: &[u8],
    target_key: &[u8],
) -> Option<Vec<Cmd>> {
    let Value::SimpleString(kind) = wire(vm, source, redis::cmd("TYPE").arg(source_key))? else {
        return None;
    };
    let Value::Int(ttl) = wire(vm, source, redis::cmd("TTL").arg(source_key))? else {
        return None;
    };
    if ttl < -1 {
        return None;
    }
    let (read, write) = match kind.as_str() {
        "string" => ("GET", "SET"),
        "hash" => ("HGETALL", "HSET"),
        "list" => ("LRANGE", "RPUSH"),
        "set" => ("SMEMBERS", "SADD"),
        "zset" => ("ZRANGE", "ZADD"),
        _ => return None,
    };
    let mut reader = redis::cmd(read);
    reader.arg(source_key);
    if matches!(read, "LRANGE" | "ZRANGE") {
        reader.arg(0).arg(-1);
    }
    if read == "ZRANGE" {
        reader.arg("WITHSCORES");
    }
    let value = wire(vm, source, &reader)?;
    let mut command = redis::cmd(write);
    command.arg(target_key);
    match value {
        Value::BulkString(bytes) => {
            command.arg(bytes);
        }
        Value::Array(values) if !values.is_empty() => {
            let elements = values
                .into_iter()
                .map(|value| match value {
                    Value::BulkString(bytes) => Some(bytes),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            if write == "ZADD" {
                let (entries, _) = elements.as_chunks::<2>();
                for [member, score] in entries {
                    command.arg(score).arg(member);
                }
            } else {
                command.arg(elements);
            }
        }
        _ => return None,
    }
    let mut commands = vec![command];
    if ttl > 0 {
        let mut expire = redis::cmd("EXPIRE");
        expire.arg(target_key).arg(ttl);
        commands.push(expire);
    }
    Some(commands)
}

fn transaction(vm: &mut Vm, node: &ZObj, commands: &[Cmd]) -> bool {
    if !matches!(wire(vm, node, &redis::cmd("MULTI")), Some(Value::Okay)) {
        return false;
    }
    for command in commands {
        if !matches!(wire(vm, node, command), Some(Value::SimpleString(value)) if value.as_str() == "QUEUED")
        {
            if !matches!(wire(vm, node, &redis::cmd("DISCARD")), Some(Value::Okay)) {
                with_client(node, |client| client.connection = None);
            }
            with_client(node, |client| client.watched = false);
            return false;
        }
    }
    let reply = wire(vm, node, &redis::cmd("EXEC"));
    with_client(node, |client| client.watched = false);
    matches!(reply, Some(Value::Array(values)) if values.len() == commands.len()
        && values.iter().all(|value| !matches!(value, Value::ServerError(_))))
}

fn wire(vm: &mut Vm, node: &ZObj, command: &Cmd) -> Option<Value> {
    if !ensure_connection(vm, node) {
        return None;
    }
    let result = with_client(node, |client| {
        client.connection.as_mut().unwrap().request(command)
    });
    match result {
        Ok(Value::ServerError(error)) => {
            with_client(node, |client| {
                client.last_error = Some(server_error(&error))
            });
            None
        }
        Ok(value) => Some(value),
        Err(_) => {
            connection_failed(vm, node);
            None
        }
    }
}
