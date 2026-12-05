//! `session.save_handler = memcached` implementation with session locking.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::vm::Vm;
use crate::zval::ZStr;

use super::client::{ClientState, PersistentPools};
use super::options::{
    Distribution, HashAlgo, Options, ResultCode, parse_connection_str, parse_server_spec,
};
use super::protocol::StoreCmd;
use super::{ini_bool, ini_long, ini_str};

pub struct MemcachedSessionData {
    client: Arc<Mutex<ClientState>>,
    prefix: Vec<u8>,
    locking: bool,
    lock_wait_min_ms: u64,
    lock_wait_max_ms: u64,
    lock_retries: i64,
    lock_expire_s: u32,
    locked_key: Option<Vec<u8>>,
}

impl MemcachedSessionData {
    fn session_key(&self, sid: &[u8]) -> Vec<u8> {
        let mut k = Vec::with_capacity(self.prefix.len() + sid.len());
        k.extend_from_slice(&self.prefix);
        k.extend_from_slice(sid);
        k
    }

    fn lock_key(&self, sid: &[u8]) -> Vec<u8> {
        let mut k = Vec::with_capacity(self.prefix.len() + 5 + sid.len());
        k.extend_from_slice(&self.prefix);
        k.extend_from_slice(b"lock.");
        k.extend_from_slice(sid);
        k
    }

    fn acquire_lock(&mut self, sid: &[u8], maxlifetime: u32) -> bool {
        if !self.locking {
            return true;
        }
        let lkey = self.lock_key(sid);
        if self.locked_key.as_deref() == Some(lkey.as_slice()) {
            return true;
        }
        let expire = if self.lock_expire_s > 0 {
            self.lock_expire_s
        } else {
            maxlifetime.saturating_add(5)
        };

        let mut wait_ms = self.lock_wait_min_ms.max(1);
        let max_wait_ms = self.lock_wait_max_ms.max(wait_ms);
        let retries = self.lock_retries;

        let mut attempt: i64 = 0;
        loop {
            let res = {
                let mut st = self.client.lock().unwrap_or_else(|e| e.into_inner());
                st.execute_store(StoreCmd::Add, None, &lkey, b"1", 0, expire, 0)
            };
            match res {
                Ok(()) => {
                    self.locked_key = Some(lkey);
                    return true;
                }
                Err(ResultCode::NotStored | ResultCode::DataExists) => {
                    if retries >= 0 && attempt >= retries {
                        return false;
                    }
                    attempt += 1;
                    thread::sleep(Duration::from_millis(wait_ms));
                    wait_ms = wait_ms.saturating_mul(2).min(max_wait_ms);
                }
                Err(_) => return false,
            }
        }
    }

    fn release_lock(&mut self) {
        if let Some(lkey) = self.locked_key.take() {
            let mut st = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let _ = st.execute_delete(None, &lkey, 0);
        }
    }
}

pub fn open(vm: &mut Vm, save_path: &[u8], _name: &[u8]) -> bool {
    let path_str = String::from_utf8_lossy(save_path);
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        vm.warn("session_start(): memcached session.save_path is empty");
        return false;
    }

    let remove_failed = ini_bool(vm, b"memcached.sess_remove_failed_servers");
    let mut opts = Options {
        binary_protocol: ini_bool(vm, b"memcached.sess_binary_protocol"),
        connect_timeout_ms: ini_long(vm, b"memcached.sess_connect_timeout", 0),
        number_of_replicas: ini_long(vm, b"memcached.sess_number_of_replicas", 0).max(0) as u32,
        randomize_replica_read: ini_bool(vm, b"memcached.sess_randomize_replica_read"),
        remove_failed_servers: remove_failed,
        auto_eject_hosts: remove_failed,
        server_failure_limit: ini_long(vm, b"memcached.sess_server_failure_limit", 0),
        ..Default::default()
    };
    if ini_bool(vm, b"memcached.sess_consistent_hash") {
        let hash_type = ini_str(vm, b"memcached.sess_consistent_hash_type", "ketama");
        if hash_type.eq_ignore_ascii_case("ketama_weighted") {
            opts.apply_libketama_compatible(true);
        } else {
            opts.distribution = Distribution::Consistent;
            opts.hash = HashAlgo::Md5;
        }
    }

    // Parse optional `PERSISTENT=<id>` prefix.
    let (persistent_id, server_part) = if let Some(rest) = trimmed.strip_prefix("PERSISTENT=") {
        match rest.split_once(char::is_whitespace) {
            Some((id, rest_servers)) => (Some(id.to_string()), rest_servers.trim()),
            None => (Some(rest.to_string()), ""),
        }
    } else if ini_bool(vm, b"memcached.sess_persistent") {
        (Some(format!("sess:{trimmed}")), trimmed)
    } else {
        (None, trimmed)
    };

    let servers = if server_part.contains("--SERVER=") || server_part.contains("--SOCKET=") {
        match parse_connection_str(server_part, &mut opts) {
            Ok(s) => s,
            Err(e) => {
                vm.warn(format!("session_start(): invalid memcached save_path: {e}"));
                return false;
            }
        }
    } else {
        let mut list = Vec::new();
        for part in server_part.split(',') {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            match parse_server_spec(p) {
                Ok(srv) => list.push(srv),
                Err(e) => {
                    vm.warn(format!(
                        "session_start(): invalid memcached server '{p}': {e}"
                    ));
                    return false;
                }
            }
        }
        list
    };

    if servers.is_empty() {
        vm.warn("session_start(): no memcached servers configured in session.save_path");
        return false;
    }

    let sasl_user = ini_str(vm, b"memcached.sess_sasl_username", "");
    let sasl_pass = ini_str(vm, b"memcached.sess_sasl_password", "");

    let client = if let Some(pid) = persistent_id {
        let pool_state = vm
            .extension_registry()
            .process_state::<PersistentPools>(b"memcached")
            .ok()
            .flatten();
        if let Some(pools) = pool_state {
            let (arc, is_new) = pools.with(|p| p.get_or_create(&pid, opts.clone()));
            if is_new {
                let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
                for s in servers {
                    st.add_server(s.host, s.port, s.weight);
                }
                if !sasl_user.is_empty() || !sasl_pass.is_empty() {
                    st.sasl_creds = Some((sasl_user, sasl_pass));
                }
            }
            arc
        } else {
            let mut st = ClientState::new(opts);
            for s in servers {
                st.add_server(s.host, s.port, s.weight);
            }
            if !sasl_user.is_empty() || !sasl_pass.is_empty() {
                st.sasl_creds = Some((sasl_user, sasl_pass));
            }
            Arc::new(Mutex::new(st))
        }
    } else {
        let mut st = ClientState::new(opts);
        for s in servers {
            st.add_server(s.host, s.port, s.weight);
        }
        if !sasl_user.is_empty() || !sasl_pass.is_empty() {
            st.sasl_creds = Some((sasl_user, sasl_pass));
        }
        Arc::new(Mutex::new(st))
    };

    let prefix = ini_str(vm, b"memcached.sess_prefix", "memc.sess.key.").into_bytes();
    let locking = ini_bool(vm, b"memcached.sess_locking");
    let lock_wait_min_ms = ini_long(vm, b"memcached.sess_lock_wait_min", 150).max(1) as u64;
    let lock_wait_max_ms = ini_long(vm, b"memcached.sess_lock_wait_max", 150).max(1) as u64;
    let lock_retries = ini_long(vm, b"memcached.sess_lock_retries", 5);
    let lock_expire_s = ini_long(vm, b"memcached.sess_lock_expire", 0).max(0) as u32;

    vm.ext.session.memcached_data = Some(MemcachedSessionData {
        client,
        prefix,
        locking,
        lock_wait_min_ms,
        lock_wait_max_ms,
        lock_retries,
        lock_expire_s,
        locked_key: None,
    });
    true
}

pub fn close(vm: &mut Vm) {
    if let Some(mut data) = vm.ext.session.memcached_data.take() {
        data.release_lock();
    }
}

pub fn read(vm: &mut Vm, key: &[u8]) -> Option<ZStr> {
    let maxlifetime = vm.ext.session.gc_maxlifetime.max(0) as u32;
    let data = vm.ext.session.memcached_data.as_mut()?;
    if !data.acquire_lock(key, maxlifetime) {
        return None;
    }
    let skey = data.session_key(key);
    let res = {
        let mut st = data.client.lock().unwrap_or_else(|e| e.into_inner());
        st.execute_get(None, &skey, false)
    };
    match res {
        Ok(item) => Some(ZStr::from(item.value)),
        Err(ResultCode::NotFound) => Some(ZStr::from(b"".as_slice())),
        Err(_) => None,
    }
}

pub fn write(vm: &mut Vm, key: &[u8], val: &[u8]) -> bool {
    let maxlifetime = vm.ext.session.gc_maxlifetime.max(0) as u32;
    let Some(data) = vm.ext.session.memcached_data.as_mut() else {
        return false;
    };
    let skey = data.session_key(key);
    let mut st = data.client.lock().unwrap_or_else(|e| e.into_inner());
    st.execute_store(StoreCmd::Set, None, &skey, val, 0, maxlifetime, 0)
        .is_ok()
}

pub fn destroy(vm: &mut Vm, key: &[u8]) -> bool {
    let Some(data) = vm.ext.session.memcached_data.as_mut() else {
        return false;
    };
    let skey = data.session_key(key);
    let ok = {
        let mut st = data.client.lock().unwrap_or_else(|e| e.into_inner());
        matches!(
            st.execute_delete(None, &skey, 0),
            Ok(()) | Err(ResultCode::NotFound)
        )
    };
    data.release_lock();
    ok
}

pub fn gc(_vm: &mut Vm, _maxlifetime: i64) -> i64 {
    0
}

pub fn validate_sid(vm: &mut Vm, key: &[u8]) -> bool {
    let Some(data) = vm.ext.session.memcached_data.as_mut() else {
        return false;
    };
    let skey = data.session_key(key);
    let mut st = data.client.lock().unwrap_or_else(|e| e.into_inner());
    st.execute_get(None, &skey, false).is_ok()
}

pub fn update_timestamp(vm: &mut Vm, key: &[u8], val: &[u8]) -> bool {
    let maxlifetime = vm.ext.session.gc_maxlifetime.max(0) as u32;
    let Some(data) = vm.ext.session.memcached_data.as_mut() else {
        return false;
    };
    let skey = data.session_key(key);
    let mut st = data.client.lock().unwrap_or_else(|e| e.into_inner());
    if st.execute_touch(None, &skey, maxlifetime).is_ok() {
        return true;
    }
    st.execute_store(StoreCmd::Set, None, &skey, val, 0, maxlifetime, 0)
        .is_ok()
}
