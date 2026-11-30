use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

use crate::args::Arguments;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::events::Activity;
use super::transfer::Value;
use super::{error, object};

#[derive(Default)]
pub(crate) struct Channels {
    pub(super) activity: Arc<Activity>,
    pub(super) bootstrap: Mutex<super::runtime::Bootstrap>,
    names: Mutex<HashMap<Vec<u8>, Arc<Channel>>>,
    closed_buffers: Mutex<Vec<Weak<Channel>>>,
    next: AtomicU64,
}

impl Drop for Channels {
    fn drop(&mut self) {
        // Queued messages can contain their own channel or other channels.
        // Retire the queues while every registered link is still reachable.
        for channel in self.names.get_mut().unwrap().values() {
            channel.state.lock().unwrap().messages.clear();
        }
        for closed in self.closed_buffers.get_mut().unwrap() {
            if let Some(channel) = closed.upgrade() {
                channel.state.lock().unwrap().messages.clear();
            }
        }
    }
}

pub(super) struct Channel {
    name: Vec<u8>,
    capacity: usize,
    state: Mutex<State>,
    changed: Condvar,
    activity: Arc<Activity>,
}

#[derive(Default)]
struct State {
    messages: VecDeque<Value>,
    closed: bool,
    sequence: u64,
    receivers: usize,
}

pub(super) struct PhpChannel(pub(super) Arc<Channel>);
crate::native_leaf!(PhpChannel, Self(_));

fn capacity(vm: &mut Vm, args: &Arguments, index: usize) -> Option<usize> {
    match args.deref_value(index) {
        None => Some(0),
        Some(Zval::Long(-1)) => Some(usize::MAX),
        Some(Zval::Long(n)) if n > 0 => Some(n as usize),
        _ => {
            vm.type_error("capacity may be -1 for unlimited, or a positive integer");
            None
        }
    }
}

fn make(vm: &mut Vm, name: &[u8], capacity: usize) -> Option<Arc<Channel>> {
    let _persistent = crate::mem::pause();
    let mut registry = vm.parallel_channels.names.lock().unwrap();
    if registry.contains_key(name) {
        return None;
    }
    let channel = Arc::new(Channel {
        name: name.to_vec(),
        capacity,
        state: Mutex::new(State::default()),
        changed: Condvar::new(),
        activity: vm.parallel_channels.activity.clone(),
    });
    registry.insert(name.to_vec(), channel.clone());
    Some(channel)
}

pub(super) fn channel_new(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(capacity) = capacity(vm, args, 0) else {
        return Zval::Null;
    };
    let (file, line) = vm.current_location();
    let caller = vm.user_frame_idx().and_then(|i| vm.frames.get(i));
    let name = caller
        .filter(|frame| {
            !frame.func.name.is_empty() && frame.func.flags & crate::func::acc::CLOSURE == 0
        })
        .map_or_else(
            || file.to_string_lossy(),
            |frame| crate::vm::errors::func_display_name(&frame.func),
        );
    let op = caller.and_then(|frame| {
        frame
            .oa
            .as_ref()?
            .ops
            .get(frame.ip.saturating_sub(1) as usize)
    });
    let address = op.map_or(std::ptr::null(), std::ptr::from_ref);
    let channel = loop {
        let id = vm.parallel_channels.next.fetch_add(1, Ordering::Relaxed) + 1;
        let name = format!("{name}#{line}@{address:p}[{id}]");
        if let Some(channel) = make(vm, name.as_bytes(), capacity) {
            break channel;
        }
    };
    if let Some(receiver) = vm.this_object() {
        let _ = receiver.attach_native(PhpChannel(channel));
    }
    Zval::Null
}

pub(super) fn channel_make(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(Zval::Str(name)) = args.deref_value(0) else {
        return Zval::Null;
    };
    let Some(capacity) = capacity(vm, args, 1) else {
        return Zval::Null;
    };
    match make(vm, name.as_bytes(), capacity) {
        Some(channel) => materialize(vm, channel),
        None => error(
            vm,
            "Channel\\Error\\Existence",
            format!("channel named {} already exists", name.c_str()),
        ),
    }
}

pub(super) fn channel_open(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(Zval::Str(name)) = args.deref_value(0) else {
        return Zval::Null;
    };
    let channel = vm
        .parallel_channels
        .names
        .lock()
        .unwrap()
        .get(name.as_bytes())
        .cloned();
    match channel {
        Some(channel) => materialize(vm, channel),
        None => error(
            vm,
            "Channel\\Error\\Existence",
            format!("channel named {} not found", name.c_str()),
        ),
    }
}

pub(super) fn materialize(vm: &mut Vm, channel: Arc<Channel>) -> Zval {
    object(vm, b"parallel\\Channel", PhpChannel(channel))
}

fn receiver(vm: &mut Vm) -> Option<Arc<Channel>> {
    let channel = vm
        .this_object()?
        .native::<PhpChannel, _>(|data| data.0.clone());
    if channel.is_none() {
        error(vm, "Channel\\Error", "channel is not initialized");
    }
    channel
}

fn closed(vm: &mut Vm, channel: &Channel, already: bool) -> Zval {
    let suffix = if already { "already closed" } else { "closed" };
    error(
        vm,
        "Channel\\Error\\Closed",
        format!(
            "channel({}) {suffix}",
            String::from_utf8_lossy(&channel.name)
        ),
    )
}

const INTERRUPT_POLL: Duration = Duration::from_millis(20);

pub(super) fn channel_send(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(channel) = receiver(vm) else {
        return Zval::Null;
    };
    let value = match Value::freeze(&super::super::arg(args, 0)) {
        Ok(value) => value,
        Err(kind) => {
            return error(
                vm,
                "Channel\\Error\\IllegalValue",
                format!("value of type {kind} is illegal"),
            );
        }
    };
    let mut state = channel.state.lock().unwrap();
    while !state.closed && state.messages.len() >= channel.capacity.max(1) {
        state = channel
            .changed
            .wait_timeout(state, INTERRUPT_POLL)
            .unwrap()
            .0;
        if vm.parallel_interrupted() {
            return Zval::Null;
        }
    }
    if state.closed {
        drop(state);
        return closed(vm, &channel, false);
    }
    let sequence = state.sequence;
    {
        let _persistent = crate::mem::pause();
        state.messages.push_back(value);
    }
    channel.signal();
    if channel.capacity == 0 {
        while !state.closed && state.sequence == sequence {
            state = channel
                .changed
                .wait_timeout(state, INTERRUPT_POLL)
                .unwrap()
                .0;
            if vm.parallel_interrupted() {
                if state.sequence == sequence {
                    state.messages.pop_front();
                    state.sequence = state.sequence.wrapping_add(1);
                    channel.signal();
                }
                return Zval::Null;
            }
        }
    }
    Zval::Null
}

pub(super) fn channel_recv(vm: &mut Vm, _: &mut Arguments) -> Zval {
    let Some(channel) = receiver(vm) else {
        return Zval::Null;
    };
    let mut state = channel.state.lock().unwrap();
    while state.messages.is_empty() && !state.closed {
        state.receivers += 1;
        channel.activity.signal();
        state = channel
            .changed
            .wait_timeout(state, INTERRUPT_POLL)
            .unwrap()
            .0;
        state.receivers -= 1;
        if vm.parallel_interrupted() {
            return Zval::Null;
        }
    }
    let Some(value) = state.messages.pop_front() else {
        drop(state);
        return closed(vm, &channel, false);
    };
    state.sequence = state.sequence.wrapping_add(1);
    channel.signal();
    drop(state);
    value.thaw(vm)
}

pub(super) fn channel_close(vm: &mut Vm, _: &mut Arguments) -> Zval {
    let Some(channel) = receiver(vm) else {
        return Zval::Null;
    };
    let mut names = vm.parallel_channels.names.lock().unwrap();
    let mut state = channel.state.lock().unwrap();
    if state.closed {
        drop(state);
        drop(names);
        return closed(vm, &channel, true);
    }
    state.closed = true;
    if channel.capacity == 0 {
        state.messages.clear();
    } else if !state.messages.is_empty() {
        let _persistent = crate::mem::pause();
        let mut closed = vm.parallel_channels.closed_buffers.lock().unwrap();
        closed.retain(|weak| weak.strong_count() != 0);
        closed.push(Arc::downgrade(&channel));
    }
    names.remove(&channel.name);
    channel.signal();
    Zval::Null
}

pub(super) fn channel_name(vm: &mut Vm, _: &mut Arguments) -> Zval {
    receiver(vm).map_or_else(Zval::empty_str, |channel| {
        Zval::str(ZStr::from_slice(&channel.name))
    })
}

pub(super) enum ChannelEvent {
    Read(Value),
    Write,
    Close,
}

impl Channel {
    pub(super) fn name(&self) -> &[u8] {
        &self.name
    }

    fn signal(&self) {
        self.changed.notify_all();
        self.activity.signal();
    }

    pub(super) fn poll(&self, input: Option<Value>) -> Option<ChannelEvent> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Some(ChannelEvent::Close);
        }
        if let Some(value) = input {
            if state.messages.len() >= self.capacity.max(1)
                || (self.capacity == 0 && state.receivers == 0)
            {
                return None;
            }
            let _persistent = crate::mem::pause();
            state.messages.push_back(value);
            self.signal();
            return Some(ChannelEvent::Write);
        }
        let value = state.messages.pop_front()?;
        state.sequence = state.sequence.wrapping_add(1);
        self.signal();
        Some(ChannelEvent::Read(value))
    }
}

pub(super) fn channel_clone(
    _: &mut Vm,
    object: &crate::object::ZObj,
) -> Option<crate::object::Extra> {
    object.native::<PhpChannel, _>(|data| {
        crate::object::Extra::Native(Box::new(PhpChannel(data.0.clone())))
    })
}

pub(crate) fn compare(a: &Zval, b: &Zval) -> Option<i32> {
    let a = a
        .as_obj()
        .and_then(|object| object.native::<PhpChannel, _>(|data| data.0.clone()));
    let b = b
        .as_obj()
        .and_then(|object| object.native::<PhpChannel, _>(|data| data.0.clone()));
    match (a, b) {
        (Some(a), Some(b)) => Some(if Arc::ptr_eq(&a, &b) { 0 } else { 1 }),
        (Some(_), None) | (None, Some(_)) => Some(1),
        _ => None,
    }
}

pub(super) fn channel_debug(object: &crate::object::ZObj) -> Option<Vec<(&'static str, Zval)>> {
    let channel = object.native::<PhpChannel, _>(|data| data.0.clone())?;
    let mut props = vec![("name", Zval::Str(ZStr::from_slice(&channel.name)))];
    if channel.capacity == 0 {
        props.push(("type", Zval::from("unbuffered")));
    } else {
        props.push(("type", Zval::from("buffered")));
        if channel.capacity == usize::MAX {
            props.push(("capacity", Zval::from("infinite")));
        } else {
            props.push(("capacity", Zval::Long(channel.capacity as i64)));
            let len = channel.state.lock().unwrap().messages.len();
            if len > 0 {
                props.push(("size", Zval::Long(len as i64)));
            }
        }
    }
    Some(props)
}
