//! A cluster transaction uses one Redis MULTI per participating primary.
//! The PHP reply order is independent of the order replies arrive from peers.

use super::*;

#[derive(Default)]
pub(super) struct Transaction {
    peers: Vec<(usize, usize)>,
    calls: Vec<QueuedCall>,
}

struct QueuedCall {
    merge: Merge,
    reply: Reply,
    parts: Vec<QueuedPart>,
}

struct QueuedPart {
    peer: usize,
    offset: usize,
    indices: Vec<usize>,
}

impl Transaction {
    pub(super) fn enqueue(
        &mut self,
        vm: &mut Vm,
        cluster: &mut Cluster,
        plan: Plan,
        reply: Reply,
    ) -> Result<Option<(Reply, Value)>> {
        let mut parts = Vec::with_capacity(plan.parts.len());
        for part in plan.parts {
            let peer = match part.route {
                Route::Slot(slot) => {
                    cluster.slots[slot].ok_or("No cluster node owns the requested slot")?
                }
                Route::Peer(peer) => peer,
            };
            let (offset, value) = self.queue(vm, cluster, peer, &part.command)?;
            if let Some(value) = value {
                if !parts.is_empty() {
                    // A distributed command cannot be rolled back on its own.
                    self.discard(vm, cluster);
                }
                return Ok(Some((reply, value)));
            }
            parts.push(QueuedPart {
                peer,
                offset,
                indices: part.indices,
            });
        }
        self.calls.push(QueuedCall {
            merge: plan.merge,
            reply,
            parts,
        });
        Ok(None)
    }

    fn queue(
        &mut self,
        vm: &mut Vm,
        cluster: &mut Cluster,
        peer: usize,
        command: &Cmd,
    ) -> Result<(usize, Option<Value>)> {
        let rank = if let Some(rank) = self.peers.iter().position(|(index, _)| *index == peer) {
            if cluster.peers[peer].connection.is_none() {
                return Err("Lost connection to a cluster transaction node".into());
            }
            rank
        } else {
            require_ok(cluster.send(vm, peer, &redis::cmd("MULTI"), false)?)?;
            self.peers.push((peer, 0));
            self.peers.len() - 1
        };
        let response = cluster.send(vm, peer, command, false)?;
        match response {
            Value::SimpleString(ref status) if status.as_str() == "QUEUED" => {
                let offset = self.peers[rank].1;
                self.peers[rank].1 += 1;
                Ok((offset, None))
            }
            Value::ServerError(ref error) if matches!(error.code(), "MOVED" | "ASK") => {
                Err("Can't process MULTI sequence when cluster is resharding".into())
            }
            value => Ok((0, Some(value))),
        }
    }

    pub(super) fn discard(&mut self, vm: &mut Vm, cluster: &mut Cluster) {
        for (peer, _) in self.peers.drain(..) {
            if cluster.peers[peer].connection.is_some()
                && !matches!(
                    cluster.send(vm, peer, &redis::cmd("DISCARD"), false),
                    Ok(Value::Okay)
                )
            {
                cluster.peers[peer].connection = None;
            }
            cluster.peers[peer].watching = false;
        }
        self.calls.clear();
    }

    fn finish(mut self, vm: &mut Vm, cluster: &mut Cluster) -> Result<Vec<(Reply, Value)>> {
        let mut replies = HashMap::new();
        for &(peer, expected) in &self.peers {
            let response = if cluster.peers[peer].connection.is_some() {
                cluster.send(vm, peer, &redis::cmd("EXEC"), false)
            } else {
                Err("Lost connection to a cluster transaction node".into())
            };
            cluster.peers[peer].watching = false;
            match response {
                Ok(Value::Array(values)) if values.len() == expected => {
                    replies.insert(peer, values.into_iter().map(Some).collect::<Vec<_>>());
                }
                Ok(Value::Nil) => {}
                _ => {
                    self.discard(vm, cluster);
                    return Err("Error processing EXEC across the cluster".into());
                }
            }
        }
        Ok(self
            .calls
            .into_iter()
            .map(|call| {
                let parts = call
                    .parts
                    .into_iter()
                    .map(|part| {
                        let value = replies
                            .get_mut(&part.peer)
                            .and_then(|values| values.get_mut(part.offset))
                            .and_then(Option::take)
                            .unwrap_or(Value::Nil);
                        (part.indices, value)
                    })
                    .collect();
                (call.reply, call.merge.fold(parts))
            })
            .collect())
    }
}

pub(super) fn multi(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = client(vm);
    if has_arg(args, 0) && to_long(&arg(args, 0)) != MULTI {
        vm.warn("RedisCluster::multi(): RedisCluster does not support PIPELINING");
    }
    let initialized = with_client(&object, |client| {
        let Some(cluster) = &mut client.cluster else {
            return None;
        };
        if cluster.transaction.is_some() {
            return Some(false);
        }
        cluster.transaction = Some(Transaction::default());
        Some(true)
    });
    match initialized {
        Some(true) => Zval::from(object),
        Some(false) => {
            vm.warn("RedisCluster::multi(): RedisCluster is already in MULTI mode, ignoring");
            FALSE
        }
        None => FALSE,
    }
}

pub(super) fn exec(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let object = client(vm);
    let Some(mut cluster) = with_client(&object, |client| client.cluster.take()) else {
        return FALSE;
    };
    let result = cluster
        .transaction
        .take()
        .map(|transaction| transaction.finish(vm, &mut cluster));
    with_client(&object, |client| client.cluster = Some(cluster));
    match result {
        Some(Ok(values)) => list(
            values
                .into_iter()
                .map(|(reply, value)| decode_reply(vm, &object, reply, value))
                .collect(),
        ),
        Some(Err(error)) => {
            if vm.exception.is_none() {
                vm.throw_error("RedisClusterException", error);
            }
            FALSE
        }
        None => {
            vm.warn("RedisCluster::exec(): RedisCluster is not in MULTI mode");
            FALSE
        }
    }
}

pub(super) fn discard(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let object = client(vm);
    let Some(mut cluster) = with_client(&object, |client| client.cluster.take()) else {
        return FALSE;
    };
    let had_transaction = if let Some(mut transaction) = cluster.transaction.take() {
        transaction.discard(vm, &mut cluster);
        true
    } else {
        false
    };
    with_client(&object, |client| client.cluster = Some(cluster));
    if !had_transaction {
        vm.warn("RedisCluster::discard(): Cluster is not in MULTI mode");
    }
    Zval::Bool(had_transaction)
}

pub(super) fn watch(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = client(vm);
    let (transaction, options) = with_client(&object, |client| {
        (
            client
                .cluster
                .as_ref()
                .is_some_and(|cluster| cluster.transaction.is_some()),
            client.options.clone(),
        )
    });
    if transaction {
        vm.warn("RedisCluster::watch(): WATCH command not allowed in MULTI mode");
        return FALSE;
    }
    let Some(keys) = args
        .iter()
        .map(|argument| vm.to_zstr(&argument.deref()).map(|key| options.key(&key)))
        .collect::<Option<Vec<_>>>()
    else {
        return FALSE;
    };
    if keys.is_empty() {
        return FALSE;
    }
    let Some(mut cluster) = with_client(&object, |client| client.cluster.take()) else {
        return FALSE;
    };
    let keys = keys.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let parts = split_by_slot(b"WATCH", &keys, 1);
    let mut result = true;
    for part in parts {
        let Route::Slot(slot) = part.route else {
            unreachable!()
        };
        if cluster.slots[slot].is_none() {
            vm.throw_error(
                "RedisClusterException",
                "Can't issue WATCH command as the keyspace isn't fully mapped",
            );
            result = false;
            break;
        }
        match cluster.routed(vm, slot, &part.command, false) {
            Ok(Value::Okay) => cluster.peers[cluster.slots[slot].unwrap()].watching = true,
            _ => {
                result = false;
                break;
            }
        }
    }
    with_client(&object, |client| client.cluster = Some(cluster));
    Zval::Bool(result)
}

pub(super) fn unwatch(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let object = client(vm);
    let Some(mut cluster) = with_client(&object, |client| client.cluster.take()) else {
        return FALSE;
    };
    let mut transaction = cluster.transaction.take();
    let mut result = true;
    for peer in 0..cluster.peers.len() {
        if !cluster.peers[peer].watching {
            continue;
        }
        let command = redis::cmd("UNWATCH");
        result = if let Some(transaction) = &mut transaction {
            matches!(
                transaction.queue(vm, &mut cluster, peer, &command),
                Ok((_, None))
            )
        } else {
            matches!(cluster.send(vm, peer, &command, false), Ok(Value::Okay))
        };
        if !result {
            break;
        }
        cluster.peers[peer].watching = false;
    }
    cluster.transaction = transaction;
    with_client(&object, |client| client.cluster = Some(cluster));
    Zval::Bool(result)
}
