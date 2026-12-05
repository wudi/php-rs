//! Persistent Redis connections are owned by one worker thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use super::connection::{Connection, Endpoint, Result};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct Key {
    pub endpoint: Endpoint,
    pub id: Option<Vec<u8>>,
    pub auth: Vec<Vec<u8>>,
}

#[derive(Default)]
struct Pool {
    connections: usize,
    idle: Vec<Connection>,
}

thread_local! {
    static POOLS: RefCell<HashMap<Key, Pool>> = RefCell::new(HashMap::new());
}

pub(super) struct Lease(Key);

impl Lease {
    pub fn acquire(key: Key, limit: usize) -> Result<Self> {
        POOLS.with_borrow_mut(|pools| {
            let pool = pools.entry(key.clone()).or_default();
            if limit != 0 && pool.connections >= limit {
                return Err("Connection limit reached".into());
            }
            pool.connections += 1;
            Ok(Self(key))
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = POOLS.try_with(|pools| {
            let mut pools = pools.borrow_mut();
            if let Some(pool) = pools.get_mut(&self.0) {
                pool.connections -= 1;
                if pool.connections == 0 {
                    pools.remove(&self.0);
                }
            }
        });
    }
}

pub(super) fn take(key: &Key, detect_dirty: bool, timeout: Duration) -> Option<Connection> {
    loop {
        let connection = POOLS.with_borrow_mut(|pools| pools.get_mut(key)?.idle.pop())?;
        if connection.alive() && (!detect_dirty || connection.idle(timeout)) {
            return Some(connection);
        }
    }
}

pub(super) fn put(connection: Connection) {
    if connection.alive()
        && let Some(lease) = &connection.lease
    {
        let key = lease.0.clone();
        let _ = POOLS.try_with(|pools| {
            pools
                .borrow_mut()
                .get_mut(&key)
                .unwrap()
                .idle
                .push(connection);
        });
    }
}
