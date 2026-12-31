//! Native object payloads, live connection links and the persistent pool.
//!
//! Each established connection is one [`Link`]. Channels keep the link they
//! were opened on, and their liveness is read from the client, so closing a
//! connection or losing it to an error closes every channel at once.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::Mutex;

use crate::builtins::ext_kit;
use crate::extension::ProcessState;
use crate::object::{NativeData, NativeDestructor, WeakZObj, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;

use super::helpers::{CHANNEL_EX, CONNECTION_EX, fail, throw, throw_amqp, throw_exact};
use super::proto::{AmqpError, Client, Confirm, Result, SOCKET_ERROR};

const POOL_LIMIT: usize = 32;

pub(super) type Link = Rc<RefCell<LinkState>>;

pub(super) struct LinkState {
    client: Option<Client>,
    persistent: Option<Lease>,
    /// The `AMQPChannel` object behind each channel id.
    channels: Vec<(u16, WeakZObj)>,
}

struct Lease {
    key: Vec<u8>,
    pool: Option<ProcessState<Pool>>,
}

impl LinkState {
    pub fn new(client: Client) -> Link {
        Rc::new(RefCell::new(Self {
            client: Some(client),
            persistent: None,
            channels: Vec::new(),
        }))
    }

    pub fn client(&self) -> Option<&Client> {
        self.client.as_ref().filter(|c| c.is_open())
    }

    pub fn client_mut(&mut self) -> Option<&mut Client> {
        self.client.as_mut().filter(|c| c.is_open())
    }

    pub fn connected(&self) -> bool {
        self.client().is_some_and(|c| !c.is_foreign())
    }

    pub fn is_persistent(&self) -> bool {
        self.persistent.is_some() && self.client().is_some()
    }

    /// The client, or the exception explaining why it cannot be used.
    pub fn verified(&mut self, vm: &mut Vm, context: &str) -> Option<&mut Client> {
        let Some(client) = self.client_mut() else {
            throw(
                vm,
                CONNECTION_EX,
                format!("{context} No connection available."),
            );
            return None;
        };
        if client.is_foreign() {
            throw_foreign(vm, context, client.owner_pid());
            return None;
        }
        Some(client)
    }

    pub fn attach(&mut self, id: u16, channel: &ZObj) {
        self.channels.retain(|(other, _)| *other != id);
        self.channels.push((id, channel.downgrade()));
    }

    pub fn channel(&self, id: u16) -> Option<ZObj> {
        let (_, weak) = self.channels.iter().find(|(other, _)| *other == id)?;
        let channel = ZObj::from_rc(weak.upgrade()?);
        let handle = Handle::of(&channel)?;
        self.owns(&handle).then_some(channel)
    }

    fn owns(&self, handle: &Handle) -> bool {
        self.client()
            .is_some_and(|c| c.channel_is_open(handle.id, handle.generation))
    }

    /// End this link. A persistent connection returns to the pool unless
    /// `discard` is set.
    pub fn release(&mut self, discard: bool) {
        self.channels = Vec::new();
        let lease = self.persistent.take();
        let Some(mut client) = self.client.take() else {
            return;
        };
        if !discard
            && client.is_open()
            && !client.is_foreign()
            && let Some(Lease {
                key,
                pool: Some(pool),
            }) = lease
        {
            client.close_channels();
            if client.is_open() {
                pool.with(|pool| pool.put(key, client));
            }
        }
    }
}

impl Drop for LinkState {
    fn drop(&mut self) {
        self.release(false);
    }
}

/// The link of `connection`, or the exception explaining why it is unusable.
pub(super) fn verified_link(vm: &mut Vm, connection: Option<&ZObj>, context: &str) -> Option<Link> {
    let Some(link) = connection.and_then(link_of) else {
        return fail(
            vm,
            CONNECTION_EX,
            format!("{context} No connection available."),
        );
    };
    link.borrow_mut().verified(vm, context)?;
    Some(link)
}

pub(super) fn throw_foreign(vm: &mut Vm, context: &str, owner: u32) {
    throw(
        vm,
        CONNECTION_EX,
        format!(
            "{context} Connection was opened in process {owner} and cannot be used in forked process {}.",
            std::process::id()
        ),
    );
}

// ---------------------------------------------------------------------------
// Persistence
// ---------------------------------------------------------------------------

/// Idle persistent connections shared by the process.
#[derive(Default)]
pub(super) struct Pool {
    idle: Mutex<Vec<(Vec<u8>, Client)>>,
}

impl Pool {
    fn take(&self, key: &[u8]) -> Option<Client> {
        loop {
            let client = {
                let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
                let at = idle.iter().position(|(k, _)| k == key)?;
                idle.swap_remove(at).1
            };
            if client.is_reusable() {
                return Some(client);
            }
        }
    }

    fn put(&self, key: Vec<u8>, client: Client) {
        let evicted = {
            let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
            let evicted = (idle.len() >= POOL_LIMIT).then(|| idle.remove(0));
            idle.push((key, client));
            evicted
        };
        drop(evicted);
    }
}

/// Persistent links in use by this request. One request holds at most one
/// link per key; other threads get their own connections.
#[derive(Default)]
struct Leases(RefCell<Vec<Weak<RefCell<LinkState>>>>);

/// Return this request's persistent links to the pool.
pub(super) fn release_leases(vm: &mut Vm) {
    let leases = ext_kit::request_data::<Leases>(vm, "amqp");
    let leases = std::mem::take(&mut *leases.0.borrow_mut());
    for link in leases.iter().filter_map(Weak::upgrade) {
        link.borrow_mut().release(false);
    }
}

/// Check out or open a persistent link. `None` means an exception was thrown.
pub(super) fn persistent_link(
    vm: &mut Vm,
    key: Vec<u8>,
    open: impl FnOnce(Option<Client>) -> Result<Client>,
) -> Option<Link> {
    let leases = ext_kit::request_data::<Leases>(vm, "amqp");
    let busy = {
        let mut leases = leases.0.borrow_mut();
        leases.retain(|weak| weak.upgrade().is_some_and(|link| link.borrow().connected()));
        leases.iter().filter_map(Weak::upgrade).any(|link| {
            link.borrow()
                .persistent
                .as_ref()
                .is_some_and(|lease| lease.key == key)
        })
    };
    if busy {
        throw(
            vm,
            CONNECTION_EX,
            "There are already established persistent connection to the same resource.",
        );
        return None;
    }
    let pool = vm
        .extension_registry()
        .process_state::<Pool>(b"amqp")
        .ok()
        .flatten();
    let idle = pool.as_ref().and_then(|pool| pool.with(|p| p.take(&key)));
    let opened = {
        let _pause = crate::mem::pause();
        open(idle)
    };
    match opened {
        Ok(client) => {
            let link = LinkState::new(client);
            link.borrow_mut().persistent = Some(Lease { key, pool });
            leases.0.borrow_mut().push(Rc::downgrade(&link));
            Some(link)
        }
        Err(e) => {
            throw_exact(vm, CONNECTION_EX, e);
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Payloads
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(super) struct ConnectionData {
    pub link: Option<Link>,
}

pub(super) fn link_of(connection: &ZObj) -> Option<Link> {
    connection
        .native(|d: &mut ConnectionData| d.link.clone())
        .flatten()
}

fn connection_dtor(_: &mut Vm, o: &ZObj) {
    if let Some(link) = link_of(o) {
        link.borrow_mut().release(false);
    }
}

impl NativeData for ConnectionData {
    fn destructor(&self) -> Option<NativeDestructor> {
        Some(connection_dtor)
    }

    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

/// Identity of one opened channel.
#[derive(Clone)]
pub(super) struct Handle {
    pub link: Link,
    pub id: u16,
    pub generation: u64,
}

impl Handle {
    pub fn of(channel: &ZObj) -> Option<Self> {
        channel
            .native(|d: &mut ChannelData| d.handle.clone())
            .flatten()
    }

    /// Whether the channel is still open, ignoring fork ownership.
    pub fn is_open(&self) -> bool {
        self.link.borrow().owns(self)
    }

    pub fn foreign_owner(&self) -> Option<u32> {
        let link = self.link.borrow();
        link.client()
            .filter(|c| c.is_foreign())
            .map(Client::owner_pid)
    }

    /// Verify that `channel` is usable.
    pub fn verify(vm: &mut Vm, channel: Option<&ZObj>, context: &str) -> Option<Self> {
        Self::verify_with(vm, channel, context, (CHANNEL_EX, "No channel available."))
    }

    /// Like [`Self::verify`], reporting a closed channel as a lost connection.
    pub fn verify_connection(vm: &mut Vm, channel: &ZObj, context: &str) -> Option<Self> {
        Self::verify_with(
            vm,
            Some(channel),
            context,
            (CONNECTION_EX, "Stale reference to the connection object."),
        )
    }

    fn verify_with(
        vm: &mut Vm,
        channel: Option<&ZObj>,
        context: &str,
        closed: (&str, &str),
    ) -> Option<Self> {
        let Some(handle) = channel.and_then(Self::of) else {
            return fail(
                vm,
                CHANNEL_EX,
                format!("{context} Stale reference to the channel object."),
            );
        };
        if !handle.is_open() {
            return fail(vm, closed.0, format!("{context} {}", closed.1));
        }
        if let Some(owner) = handle.foreign_owner() {
            throw_foreign(vm, context, owner);
            return None;
        }
        Some(handle)
    }

    /// Run `op` on the client. The borrow ends before `op`'s result is used,
    /// and `op` must not run PHP.
    pub fn try_run<R>(&self, op: impl FnOnce(&mut Client, u16) -> Result<R>) -> Result<R> {
        match self.link.borrow_mut().client_mut() {
            Some(client) => op(client, self.id),
            None => Err(AmqpError::io(SOCKET_ERROR)),
        }
    }

    /// Run `op`, throwing `class` when the broker closes the channel.
    pub fn run<R>(
        &self,
        vm: &mut Vm,
        class: &str,
        op: impl FnOnce(&mut Client, u16) -> Result<R>,
    ) -> Option<R> {
        self.try_run(op).map_err(|e| throw_amqp(vm, class, e)).ok()
    }

    pub fn close(&self) -> Result<()> {
        if self.is_open() && self.foreign_owner().is_none() {
            self.try_run(Client::channel_close)?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct ChannelData {
    pub handle: Option<Handle>,
    pub ack: Option<Zval>,
    pub nack: Option<Zval>,
    pub returned: Option<Zval>,
    /// Consumers that need acknowledgements.
    pub ack_consumers: Vec<Vec<u8>>,
    /// Confirms that arrived while another channel was waiting.
    pub deferred: VecDeque<Confirm>,
}

fn channel_dtor(_: &mut Vm, o: &ZObj) {
    if let Some(handle) = Handle::of(o) {
        let _ = handle.close();
    }
}

impl NativeData for ChannelData {
    fn destructor(&self) -> Option<NativeDestructor> {
        Some(channel_dtor)
    }

    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for callback in [&self.ack, &self.nack, &self.returned]
            .into_iter()
            .flatten()
        {
            visit(callback);
        }
    }
}
