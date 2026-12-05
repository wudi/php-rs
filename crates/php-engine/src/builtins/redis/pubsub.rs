use std::collections::VecDeque;

use super::*;

#[derive(Default)]
pub(super) struct Subscriptions {
    callbacks: HashMap<(u8, Vec<u8>), Zval>,
    pending: VecDeque<Value>,
    listening: bool,
}

impl Subscriptions {
    pub fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        self.callbacks.values().for_each(visit);
    }

    pub fn active(&self) -> bool {
        !self.callbacks.is_empty()
    }
}

fn channel_args(vm: &mut Vm, args: &CallArgs, options: &Options) -> Option<Vec<Vec<u8>>> {
    let input = arg(args, 0);
    let values = input
        .as_arr()?
        .iter()
        .map(|(_, value)| value.deref())
        .collect::<Vec<_>>();
    values
        .iter()
        .map(|value| vm.to_zstr(value).map(|value| options.key(&value)))
        .collect()
}

fn ack(response: &Value, expected: &[u8]) -> Option<(Vec<u8>, i64)> {
    if let Value::Array(items) = response
        && let [
            Value::BulkString(name),
            Value::BulkString(channel),
            Value::Int(count),
        ] = items.as_slice()
        && name == expected
    {
        return Some((channel.clone(), *count));
    }
    None
}

pub(super) fn subscribe(vm: &mut Vm, args: &mut CallArgs, name: &str, kind: u8) -> Zval {
    let object = client(vm);
    let (options, clustered, listening) = with_client(&object, |client| {
        (
            client.options.clone(),
            client.cluster.is_some(),
            client.subscriptions.listening,
        )
    });
    let Some(channels) = channel_args(vm, args, &options) else {
        return FALSE;
    };
    if channels.is_empty() {
        return FALSE;
    }
    if clustered {
        if !listening {
            match cluster::subscription_connection(vm, &object) {
                Ok(connection) => {
                    with_client(&object, |client| client.connection = Some(connection))
                }
                Err(_) => return FALSE,
            }
        }
    } else if !ensure_connection(vm, &object) {
        return FALSE;
    }
    let callback = arg(args, 1);
    let result: Result<_> = with_client(&object, |client| {
        if client.mode != ATOMIC {
            return Ok(false);
        }
        let connection = client.connection.as_mut().unwrap();
        let expected = name.to_ascii_lowercase();
        connection.send(&redis::cmd(name).arg(&channels).get_packed_command())?;
        for _ in channels {
            loop {
                let response = connection.receive()?;
                if let Some((channel, _)) = ack(&response, expected.as_bytes()) {
                    client
                        .subscriptions
                        .callbacks
                        .insert((kind, channel), callback.clone());
                    break;
                }
                if let Value::ServerError(error) = response {
                    client.last_error = Some(server_error(&error));
                    return Ok(false);
                }
                client.subscriptions.pending.push_back(response);
            }
        }
        Ok(true)
    });
    match result {
        Ok(true) => {}
        _ if clustered => {
            clear_cluster_subscription(&object);
            return FALSE;
        }
        Ok(false) => return FALSE,
        Err(_) => return connection_failed(vm, &object),
    }
    if with_client(&object, |client| {
        std::mem::replace(&mut client.subscriptions.listening, true)
    }) {
        return Zval::Bool(true);
    }
    let result = listen(vm, &object, clustered);
    if clustered {
        clear_cluster_subscription(&object);
    } else {
        with_client(&object, |client| client.subscriptions.listening = false);
    }
    result
}

fn clear_cluster_subscription(object: &ZObj) {
    with_client(object, |client| {
        client.connection = None;
        client.subscriptions = Subscriptions::default();
    });
}

fn listen(vm: &mut Vm, object: &ZObj, clustered: bool) -> Zval {
    loop {
        let response = with_client(object, |client| {
            if !client.subscriptions.active() && !clustered {
                return Ok(None);
            }
            if let Some(response) = client.subscriptions.pending.pop_front() {
                return Ok(Some(response));
            }
            match client.connection.as_mut() {
                Some(connection) => connection.receive().map(Some),
                None => Ok(None),
            }
        });
        let items = match response {
            Ok(Some(Value::Array(items))) => items,
            Ok(None) => return Zval::Bool(!clustered),
            Ok(Some(_)) => continue,
            Err(_) if clustered => return FALSE,
            Err(_) => return connection_failed(vm, object),
        };
        let (kind, channel, params) = match items.as_slice() {
            [Value::BulkString(name), Value::BulkString(channel), ..]
                if name == b"message" || name == b"smessage" =>
            {
                (u8::from(name == b"smessage") * 2, channel, &items[1..])
            }
            [Value::BulkString(name), Value::BulkString(pattern), ..] if name == b"pmessage" => {
                (1, pattern, &items[1..])
            }
            _ => continue,
        };
        let (callback, options) = with_client(object, |client| {
            let callback = client
                .subscriptions
                .callbacks
                .get(&(kind, channel.clone()))
                .cloned();
            (callback, client.options.clone())
        });
        if let Some(callback) = callback {
            let mut args = vec![Zval::from(object.clone())];
            let mut params = params.iter();
            let message = params.next_back();
            args.extend(params.map(|value| match value {
                Value::BulkString(bytes) => Zval::from(bytes.as_slice()),
                _ => FALSE,
            }));
            args.push(match message {
                Some(Value::BulkString(bytes)) => options.unpack(vm, bytes.clone()),
                _ => FALSE,
            });
            if vm.exception.is_some() {
                return FALSE;
            }
            vm.call_value(&callback, args);
            if vm.exception.is_some() {
                with_client(object, |client| {
                    client.connection = None;
                    client.subscriptions = Subscriptions::default();
                });
                return FALSE;
            }
        }
    }
}

pub(super) fn unsubscribe(vm: &mut Vm, args: &mut CallArgs, name: &str, kind: u8) -> Zval {
    let object = client(vm);
    let (options, clustered, listening) = with_client(&object, |client| {
        (
            client.options.clone(),
            client.cluster.is_some(),
            client.subscriptions.listening,
        )
    });
    if clustered && !listening {
        vm.warn(format!(
            "{}(): You can't unsubscribe outside of a subscribe loop",
            vm.current_function_name()
        ));
        return FALSE;
    }
    let Some(channels) = channel_args(vm, args, &options) else {
        if clustered && kind == 1 {
            let input = arg(args, 0);
            vm.throw_error("TypeError", format!(
                "RedisCluster::punsubscribe(): Argument #1 ($pattern) must be of type array, {} given",
                input.type_name()
            ));
        }
        return FALSE;
    };
    if channels.is_empty() || !clustered && !ensure_connection(vm, &object) {
        return FALSE;
    }
    let result: Result<_> = with_client(&object, |client| {
        if client.mode != ATOMIC {
            return Ok(FALSE);
        }
        let count = channels.len();
        let expected = name.to_ascii_lowercase();
        let connection = client.connection.as_mut().unwrap();
        connection.send(&redis::cmd(name).arg(&channels).get_packed_command())?;
        let mut result = ZArray::new();
        for _ in 0..count {
            loop {
                let response = connection.receive()?;
                if let Some((channel, remaining)) = ack(&response, expected.as_bytes()) {
                    let key = Key::from_bytes(&channel);
                    let removed = client
                        .subscriptions
                        .callbacks
                        .remove(&(kind, channel))
                        .is_some();
                    if clustered && remaining > 9 {
                        return Ok(FALSE);
                    }
                    result.set(
                        key,
                        Zval::Bool(if clustered { remaining == 1 } else { removed }),
                    );
                    break;
                }
                if let Value::ServerError(error) = response {
                    client.last_error = Some(server_error(&error));
                    return Ok(FALSE);
                }
                if let Value::Array(items) = &response
                    && matches!(items.as_slice(), [Value::BulkString(op), Value::Nil, ..] if op == expected.as_bytes())
                {
                    break;
                }
                client.subscriptions.pending.push_back(response);
            }
        }
        Ok(result.into())
    });
    result.unwrap_or_else(|_| {
        if clustered {
            clear_cluster_subscription(&object);
            vm.throw_error(
                "RedisClusterException",
                "Failed to UNSUBSCRIBE within our subscribe loop!",
            );
            FALSE
        } else {
            connection_failed(vm, &object)
        }
    })
}
