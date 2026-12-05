//! `ClientState`, persistent pool registry (`ProcessState`), and `MemcachedHandle` (`NativeData`).

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use crate::object::NativeData;
use crate::zval::Zval;

use super::hash::{
    ContinuumPoint, ServerMeta, VirtualBucketTable, build_ketama_continuum, prepare_key,
    select_server, validate_key,
};
use super::options::{Distribution, Options, ResultCode};
use super::protocol::{self, ProtoError, RawItem, StoreCmd};
use super::transport::ServerEntry;

/// Process-wide persistent connection pool registry keyed by `$persistent_id`.
pub struct PersistentPools {
    pools: Mutex<HashMap<String, Arc<Mutex<ClientState>>>>,
}

impl PersistentPools {
    pub fn new() -> Self {
        Self {
            pools: Mutex::new(HashMap::new()),
        }
    }

    /// Returns `(state, is_new)` for the given persistent ID.
    pub fn get_or_create(
        &self,
        id: &str,
        default_opts: Options,
    ) -> (Arc<Mutex<ClientState>>, bool) {
        let mut guard = self.pools.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(id) {
            return (Arc::clone(existing), false);
        }
        let created = Arc::new(Mutex::new(ClientState::new(default_opts)));
        guard.insert(id.to_string(), Arc::clone(&created));
        (created, true)
    }
}

pub type ServerStatsList = Vec<(String, Vec<(String, String)>)>;

#[derive(Debug, Clone)]
pub struct DelayedItem {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
    pub flags: u32,
    pub cas: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct BufferedOp {
    pub server_idx: usize,
    pub cmd: StoreCmd,
    pub key: Vec<u8>,
    pub value: Vec<u8>,
    pub flags: u32,
    pub expiration: u32,
    pub cas: u64,
}

pub struct ClientState {
    pub servers: Vec<ServerEntry>,
    pub options: Options,
    pub continuum: Vec<ContinuumPoint>,
    pub continuum_dirty: bool,
    pub virtual_buckets: Option<VirtualBucketTable>,
    pub sasl_creds: Option<(String, String)>,
    pub last_result: ResultCode,
    pub last_error_code: i64,
    pub last_error_errno: i32,
    pub last_error_msg: String,
    pub last_disconnected: Option<(String, u16)>,
    pub delayed: VecDeque<DelayedItem>,
    pub delayed_active: bool,
    pub write_buffer: Vec<BufferedOp>,
}

impl ClientState {
    pub fn new(options: Options) -> Self {
        Self {
            servers: Vec::new(),
            options,
            continuum: Vec::new(),
            continuum_dirty: true,
            virtual_buckets: None,
            sasl_creds: None,
            last_result: ResultCode::Success,
            last_error_code: 0,
            last_error_errno: 0,
            last_error_msg: String::new(),
            last_disconnected: None,
            delayed: VecDeque::new(),
            delayed_active: false,
            write_buffer: Vec::new(),
        }
    }

    pub fn set_result(&mut self, code: ResultCode) {
        self.last_result = code;
        if code != ResultCode::Success {
            self.last_error_code = code.code();
            self.last_error_msg = code.message().to_string();
        }
    }

    pub fn set_proto_error(&mut self, server_idx: usize, err: &ProtoError) -> ResultCode {
        let code = err.result_code();
        self.last_result = code;
        self.last_error_code = code.code();
        match err {
            ProtoError::Io(e) => {
                self.last_error_errno = e.raw_os_error().unwrap_or(0);
                self.last_error_msg = e.to_string();
                if let Some(srv) = self.servers.get_mut(server_idx) {
                    let host = srv.host.clone();
                    let port = srv.port;
                    if srv.record_failure(&self.options) {
                        self.continuum_dirty = true;
                    }
                    self.last_disconnected = Some((host, port));
                }
            }
            ProtoError::Code(c) => {
                self.last_error_errno = 0;
                self.last_error_msg = c.message().to_string();
            }
        }
        code
    }

    pub fn add_server(&mut self, host: String, port: u16, weight: u32) -> bool {
        self.servers.push(ServerEntry::new(host, port, weight));
        if self.options.sort_hosts {
            self.servers
                .sort_by(|a, b| a.host.cmp(&b.host).then_with(|| a.port.cmp(&b.port)));
        }
        self.continuum_dirty = true;
        self.set_result(ResultCode::Success);
        true
    }

    pub fn reset_servers(&mut self) {
        for srv in &mut self.servers {
            if let Some(stream) = srv.stream.as_mut() {
                protocol::quit(stream, self.options.binary_protocol);
            }
            srv.disconnect();
        }
        self.servers.clear();
        self.continuum.clear();
        self.continuum_dirty = true;
        self.delayed.clear();
        self.delayed_active = false;
        self.write_buffer.clear();
        self.set_result(ResultCode::Success);
    }

    pub fn quit_all(&mut self) {
        for srv in &mut self.servers {
            if let Some(stream) = srv.stream.as_mut() {
                protocol::quit(stream, self.options.binary_protocol);
            }
            srv.disconnect();
        }
        self.set_result(ResultCode::Success);
    }

    pub fn rebuild_continuum_if_needed(&mut self) {
        if !self.continuum_dirty {
            return;
        }
        let weighted = matches!(self.options.distribution, Distribution::ConsistentWeighted)
            || self.options.libketama_compatible;
        let metas: Vec<ServerMeta<'_>> = self
            .servers
            .iter()
            .map(|s| ServerMeta {
                host: &s.host,
                port: s.port,
                weight: s.weight,
                active: s.is_active(),
            })
            .collect();
        self.continuum = build_ketama_continuum(&metas, weighted);
        self.continuum_dirty = false;
    }

    pub fn pick_server(&mut self, hash_key: &[u8]) -> Option<usize> {
        self.rebuild_continuum_if_needed();
        select_server(
            hash_key,
            &self.options,
            self.servers.len(),
            &self.continuum,
            self.virtual_buckets.as_ref(),
        )
    }

    pub fn prepare_and_validate_key(
        &mut self,
        server_key: Option<&[u8]>,
        key: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), ResultCode> {
        let (full_key, hash_target) = prepare_key(&self.options, server_key, key);
        if (self.options.verify_key || !self.options.binary_protocol)
            && !validate_key(&full_key, self.options.binary_protocol)
        {
            self.set_result(ResultCode::BadKeyProvided);
            return Err(ResultCode::BadKeyProvided);
        }
        Ok((full_key, hash_target))
    }

    fn connect_and_auth(&mut self, idx: usize) -> Result<(), ResultCode> {
        let opts = self.options.clone();
        let creds = self.sasl_creds.clone();
        let binary = opts.binary_protocol;

        let srv = match self.servers.get_mut(idx) {
            Some(s) => s,
            None => {
                self.set_result(ResultCode::NoServers);
                return Err(ResultCode::NoServers);
            }
        };

        let host = srv.host.clone();
        let port = srv.port;
        let was_authed = srv.sasl_authenticated;
        match srv.ensure_connected(&opts) {
            Ok(stream) => {
                if let Some((user, pass)) = creds
                    && binary
                    && !was_authed
                {
                    if let Err(err) = protocol::sasl_auth_plain(stream, &user, &pass) {
                        return Err(self.set_proto_error(idx, &err));
                    }
                    self.servers[idx].sasl_authenticated = true;
                }
                Ok(())
            }
            Err((code, io_err)) => {
                self.last_result = code;
                self.last_error_code = code.code();
                self.last_error_errno = io_err.raw_os_error().unwrap_or(0);
                self.last_error_msg = io_err.to_string();
                self.last_disconnected = Some((host, port));
                if let Some(s) = self.servers.get_mut(idx)
                    && s.record_failure(&opts)
                {
                    self.continuum_dirty = true;
                }
                Err(code)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn execute_store(
        &mut self,
        cmd: StoreCmd,
        server_key: Option<&[u8]>,
        key: &[u8],
        value: &[u8],
        flags: u32,
        expiration: u32,
        cas: u64,
    ) -> Result<(), ResultCode> {
        if self.servers.is_empty() {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        }
        let (full_key, hash_target) = self.prepare_and_validate_key(server_key, key)?;
        let Some(primary_idx) = self.pick_server(&hash_target) else {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        };

        if self.options.buffer_writes && cmd == StoreCmd::Set {
            self.write_buffer.push(BufferedOp {
                server_idx: primary_idx,
                cmd,
                key: full_key,
                value: value.to_vec(),
                flags,
                expiration,
                cas,
            });
            self.set_result(ResultCode::Buffered);
            return Ok(());
        }

        let retries = self.options.store_retry_count.max(0) as usize;
        let binary = self.options.binary_protocol;
        let noreply = self.options.noreply;

        let mut last_err = ResultCode::Failure;
        for attempt in 0..=retries {
            if let Err(c) = self.connect_and_auth(primary_idx) {
                last_err = c;
                if attempt < retries {
                    continue;
                }
                return Err(c);
            }
            let res = {
                let stream = self.servers[primary_idx]
                    .stream
                    .as_mut()
                    .expect("connected");
                protocol::store(
                    stream, binary, cmd, &full_key, value, flags, expiration, cas, noreply,
                )
            };
            match res {
                Ok(()) => {
                    self.servers[primary_idx].record_success();
                    // Replicate to consecutive servers in binary mode if configured.
                    if binary && self.options.number_of_replicas > 0 && self.servers.len() > 1 {
                        let replicas =
                            (self.options.number_of_replicas as usize).min(self.servers.len() - 1);
                        for r in 1..=replicas {
                            let rep_idx = (primary_idx + r) % self.servers.len();
                            if self.connect_and_auth(rep_idx).is_ok() {
                                let stream =
                                    self.servers[rep_idx].stream.as_mut().expect("connected");
                                let _ = protocol::store(
                                    stream, binary, cmd, &full_key, value, flags, expiration, cas,
                                    true,
                                );
                            }
                        }
                    }
                    self.set_result(ResultCode::Success);
                    return Ok(());
                }
                Err(ProtoError::Code(c)) => {
                    self.set_result(c);
                    return Err(c);
                }
                Err(err) => {
                    last_err = self.set_proto_error(primary_idx, &err);
                    if attempt < retries {
                        continue;
                    }
                }
            }
        }
        Err(last_err)
    }

    pub fn flush_buffers(&mut self) -> Result<(), ResultCode> {
        let ops = std::mem::take(&mut self.write_buffer);
        let binary = self.options.binary_protocol;
        let mut had_error = None;
        for op in ops {
            if let Err(c) = self.connect_and_auth(op.server_idx) {
                had_error = Some(c);
                continue;
            }
            let res = {
                let stream = self.servers[op.server_idx]
                    .stream
                    .as_mut()
                    .expect("connected");
                protocol::store(
                    stream,
                    binary,
                    op.cmd,
                    &op.key,
                    &op.value,
                    op.flags,
                    op.expiration,
                    op.cas,
                    false,
                )
            };
            match res {
                Ok(()) => self.servers[op.server_idx].record_success(),
                Err(e) => {
                    had_error = Some(self.set_proto_error(op.server_idx, &e));
                }
            }
        }
        if let Some(c) = had_error {
            self.set_result(c);
            Err(c)
        } else {
            self.set_result(ResultCode::Success);
            Ok(())
        }
    }

    pub fn execute_get(
        &mut self,
        server_key: Option<&[u8]>,
        key: &[u8],
        with_cas: bool,
    ) -> Result<RawItem, ResultCode> {
        if self.servers.is_empty() {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        }
        let (full_key, hash_target) = self.prepare_and_validate_key(server_key, key)?;
        let Some(primary_idx) = self.pick_server(&hash_target) else {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        };
        let binary = self.options.binary_protocol;

        let replicas = if binary && self.options.number_of_replicas > 0 && self.servers.len() > 1 {
            (self.options.number_of_replicas as usize).min(self.servers.len() - 1)
        } else {
            0
        };

        let mut last_code = ResultCode::NotFound;
        for offset in 0..=replicas {
            let idx = (primary_idx + offset) % self.servers.len();
            if let Err(c) = self.connect_and_auth(idx) {
                last_code = c;
                continue;
            }
            let res = {
                let stream = self.servers[idx].stream.as_mut().expect("connected");
                protocol::get_single(stream, binary, &full_key, with_cas)
            };
            match res {
                Ok(Some(item)) => {
                    self.servers[idx].record_success();
                    self.set_result(ResultCode::Success);
                    return Ok(item);
                }
                Ok(None) => {
                    self.servers[idx].record_success();
                    last_code = ResultCode::NotFound;
                    if offset == 0 && replicas == 0 {
                        break;
                    }
                }
                Err(e) => {
                    last_code = self.set_proto_error(idx, &e);
                }
            }
        }
        self.set_result(last_code);
        Err(last_code)
    }

    pub fn execute_get_multi(
        &mut self,
        server_key: Option<&[u8]>,
        keys: &[Vec<u8>],
        with_cas: bool,
    ) -> Result<Vec<RawItem>, ResultCode> {
        if self.servers.is_empty() {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        }
        let binary = self.options.binary_protocol;

        // Group full keys by server index.
        let mut by_server: HashMap<usize, Vec<Vec<u8>>> = HashMap::new();
        for k in keys {
            let (full_key, hash_target) = self.prepare_and_validate_key(server_key, k)?;
            let Some(idx) = self.pick_server(&hash_target) else {
                self.set_result(ResultCode::NoServers);
                return Err(ResultCode::NoServers);
            };
            by_server.entry(idx).or_default().push(full_key);
        }

        let mut all_items = Vec::new();
        let mut had_error = None;
        for (idx, srv_keys) in by_server {
            if let Err(c) = self.connect_and_auth(idx) {
                had_error = Some(c);
                continue;
            }
            let key_refs: Vec<&[u8]> = srv_keys.iter().map(Vec::as_slice).collect();
            let res = {
                let stream = self.servers[idx].stream.as_mut().expect("connected");
                protocol::get_multi(stream, binary, &key_refs, with_cas)
            };
            match res {
                Ok(mut items) => {
                    self.servers[idx].record_success();
                    all_items.append(&mut items);
                }
                Err(e) => {
                    had_error = Some(self.set_proto_error(idx, &e));
                }
            }
        }

        if let Some(c) = had_error
            && all_items.is_empty()
        {
            self.set_result(c);
            return Err(c);
        }
        self.set_result(ResultCode::Success);
        Ok(all_items)
    }

    pub fn execute_delete(
        &mut self,
        server_key: Option<&[u8]>,
        key: &[u8],
        time: u32,
    ) -> Result<(), ResultCode> {
        if self.servers.is_empty() {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        }
        let (full_key, hash_target) = self.prepare_and_validate_key(server_key, key)?;
        let Some(idx) = self.pick_server(&hash_target) else {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        };
        let binary = self.options.binary_protocol;
        let noreply = self.options.noreply;
        self.connect_and_auth(idx)?;
        let res = {
            let stream = self.servers[idx].stream.as_mut().expect("connected");
            protocol::delete(stream, binary, &full_key, time, noreply)
        };
        match res {
            Ok(()) => {
                self.servers[idx].record_success();
                self.set_result(ResultCode::Success);
                Ok(())
            }
            Err(ProtoError::Code(c)) => {
                self.set_result(c);
                Err(c)
            }
            Err(e) => Err(self.set_proto_error(idx, &e)),
        }
    }

    pub fn execute_incr_decr(
        &mut self,
        is_incr: bool,
        server_key: Option<&[u8]>,
        key: &[u8],
        delta: u64,
        initial: Option<u64>,
        expiry: u32,
    ) -> Result<u64, ResultCode> {
        if self.servers.is_empty() {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        }
        let (full_key, hash_target) = self.prepare_and_validate_key(server_key, key)?;
        let Some(idx) = self.pick_server(&hash_target) else {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        };
        let binary = self.options.binary_protocol;
        let noreply = self.options.noreply;
        self.connect_and_auth(idx)?;
        let res = {
            let stream = self.servers[idx].stream.as_mut().expect("connected");
            protocol::incr_decr(
                stream, binary, is_incr, &full_key, delta, initial, expiry, noreply,
            )
        };
        match res {
            Ok(val) => {
                self.servers[idx].record_success();
                self.set_result(ResultCode::Success);
                Ok(val)
            }
            Err(ProtoError::Code(c)) => {
                self.set_result(c);
                Err(c)
            }
            Err(e) => Err(self.set_proto_error(idx, &e)),
        }
    }

    pub fn execute_touch(
        &mut self,
        server_key: Option<&[u8]>,
        key: &[u8],
        expiration: u32,
    ) -> Result<(), ResultCode> {
        if self.servers.is_empty() {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        }
        let (full_key, hash_target) = self.prepare_and_validate_key(server_key, key)?;
        let Some(idx) = self.pick_server(&hash_target) else {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        };
        let binary = self.options.binary_protocol;
        let noreply = self.options.noreply;
        self.connect_and_auth(idx)?;
        let res = {
            let stream = self.servers[idx].stream.as_mut().expect("connected");
            protocol::touch(stream, binary, &full_key, expiration, noreply)
        };
        match res {
            Ok(()) => {
                self.servers[idx].record_success();
                self.set_result(ResultCode::Success);
                Ok(())
            }
            Err(ProtoError::Code(c)) => {
                self.set_result(c);
                Err(c)
            }
            Err(e) => Err(self.set_proto_error(idx, &e)),
        }
    }

    pub fn execute_flush(&mut self, delay: u32) -> Result<(), ResultCode> {
        if self.servers.is_empty() {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        }
        let binary = self.options.binary_protocol;
        let noreply = self.options.noreply;
        let mut had_err = None;
        for idx in 0..self.servers.len() {
            if let Err(c) = self.connect_and_auth(idx) {
                had_err = Some(c);
                continue;
            }
            let res = {
                let stream = self.servers[idx].stream.as_mut().expect("connected");
                protocol::flush(stream, binary, delay, noreply)
            };
            match res {
                Ok(()) => self.servers[idx].record_success(),
                Err(e) => had_err = Some(self.set_proto_error(idx, &e)),
            }
        }
        if let Some(c) = had_err {
            self.set_result(c);
            Err(c)
        } else {
            self.set_result(ResultCode::Success);
            Ok(())
        }
    }

    pub fn execute_stats(&mut self, args: Option<&str>) -> Result<ServerStatsList, ResultCode> {
        if self.servers.is_empty() {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        }
        let binary = self.options.binary_protocol;
        let mut out = Vec::new();
        for idx in 0..self.servers.len() {
            let key_str = self.servers[idx].key_string();
            if self.connect_and_auth(idx).is_err() {
                continue;
            }
            let res = {
                let stream = self.servers[idx].stream.as_mut().expect("connected");
                protocol::stats(stream, binary, args)
            };
            match res {
                Ok(entries) => {
                    self.servers[idx].record_success();
                    out.push((key_str, entries));
                }
                Err(e) => {
                    let _ = self.set_proto_error(idx, &e);
                }
            }
        }
        self.set_result(ResultCode::Success);
        Ok(out)
    }

    pub fn execute_version(&mut self) -> Result<Vec<(String, String)>, ResultCode> {
        if self.servers.is_empty() {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        }
        let binary = self.options.binary_protocol;
        let mut out = Vec::new();
        for idx in 0..self.servers.len() {
            let key_str = self.servers[idx].key_string();
            if self.connect_and_auth(idx).is_err() {
                continue;
            }
            let res = {
                let stream = self.servers[idx].stream.as_mut().expect("connected");
                protocol::version(stream, binary)
            };
            match res {
                Ok(ver) => {
                    self.servers[idx].record_success();
                    out.push((key_str, ver));
                }
                Err(e) => {
                    let _ = self.set_proto_error(idx, &e);
                }
            }
        }
        self.set_result(ResultCode::Success);
        Ok(out)
    }

    pub fn execute_all_keys(&mut self) -> Result<Vec<String>, ResultCode> {
        if self.servers.is_empty() {
            self.set_result(ResultCode::NoServers);
            return Err(ResultCode::NoServers);
        }
        let binary = self.options.binary_protocol;
        let mut keys = Vec::new();
        for idx in 0..self.servers.len() {
            if self.connect_and_auth(idx).is_err() {
                continue;
            }
            let res = {
                let stream = self.servers[idx].stream.as_mut().expect("connected");
                protocol::all_keys(stream, binary)
            };
            match res {
                Ok(mut srv_keys) => {
                    self.servers[idx].record_success();
                    keys.append(&mut srv_keys);
                }
                Err(e) => {
                    let _ = self.set_proto_error(idx, &e);
                }
            }
        }
        self.set_result(ResultCode::Success);
        Ok(keys)
    }

    pub fn strip_prefix<'a>(&self, full_key: &'a [u8]) -> &'a [u8] {
        if !self.options.prefix_key.is_empty()
            && let Some(stripped) = full_key.strip_prefix(self.options.prefix_key.as_slice())
        {
            return stripped;
        }
        full_key
    }
}

/// Native object payload attached to every PHP `Memcached` instance.
pub struct MemcachedHandle {
    pub state: Arc<Mutex<ClientState>>,
    pub is_persistent: bool,
    pub is_pristine: Cell<bool>,
}

impl NativeData for MemcachedHandle {
    fn trace(&self, _visit: &mut dyn FnMut(&Zval)) {}
}
