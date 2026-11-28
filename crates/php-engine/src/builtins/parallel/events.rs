use std::collections::HashMap;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::args::Arguments;
use crate::object::{NativeData, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::channel::{ChannelEvent, PhpChannel};
use super::error;
use super::runtime::poll_future;
use super::transfer::Value;

#[derive(Default)]
pub(super) struct Activity {
    generation: Mutex<u64>,
    wake: Condvar,
}

impl Activity {
    pub(super) fn signal(&self) {
        let mut generation = self.generation.lock().unwrap();
        *generation = generation.wrapping_add(1);
        self.wake.notify_all();
    }

    fn snapshot(&self) -> u64 {
        *self.generation.lock().unwrap()
    }

    fn wait(&self, previous: u64, duration: Duration) {
        let generation = self.generation.lock().unwrap();
        drop(
            self.wake
                .wait_timeout_while(generation, duration, |n| *n == previous),
        );
    }
}

#[derive(Default)]
struct Input(HashMap<ZStr, Value>);
crate::native_leaf!(Input, Self(_));

#[derive(Default)]
struct Events {
    nonblocking: bool,
    timeout: Option<Duration>,
    input: Option<Zval>,
    blocker: Option<Zval>,
    targets: indexmap::IndexMap<ZStr, Zval>,
}

impl NativeData for Events {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        self.input.iter().for_each(&mut *visit);
        self.blocker.iter().for_each(&mut *visit);
        self.targets.values().for_each(visit);
    }
}

pub(super) fn events_create(
    _: &mut Vm,
    _: &std::rc::Rc<crate::class::ClassEntry>,
) -> crate::object::Extra {
    crate::object::Extra::Native(Box::<Events>::default())
}

pub(super) fn input_create(
    _: &mut Vm,
    _: &std::rc::Rc<crate::class::ClassEntry>,
) -> crate::object::Extra {
    crate::object::Extra::Native(Box::<Input>::default())
}

fn events<R>(object: &ZObj, apply: impl FnOnce(&mut Events) -> R) -> R {
    object.native(apply).expect("Events payload")
}

fn input<R>(object: &ZObj, apply: impl FnOnce(&mut Input) -> R) -> R {
    object.native(apply).expect("Input payload")
}

fn receiver(vm: &Vm) -> ZObj {
    vm.this_object().expect("parallel Events instance method")
}

fn string(args: &Arguments, index: usize) -> ZStr {
    match args.deref_value(index) {
        Some(Zval::Str(value)) => value,
        _ => ZStr::empty(),
    }
}

pub(super) fn input_add(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let key = string(args, 0);
    let value = match Value::freeze(&super::super::arg(args, 1)) {
        Ok(value) => value,
        Err(kind) => {
            return error(
                vm,
                "Events\\Input\\Error\\IllegalValue",
                format!("value of type {kind} is illegal"),
            );
        }
    };
    let added = input(&receiver(vm), |input| {
        if let std::collections::hash_map::Entry::Vacant(entry) = input.0.entry(key.clone()) {
            entry.insert(value);
            true
        } else {
            false
        }
    });
    if !added {
        return error(
            vm,
            "Events\\Input\\Error\\Existence",
            format!("input for target {} exists", key.c_str()),
        );
    }
    Zval::Null
}

pub(super) fn input_remove(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let key = string(args, 0);
    if input(&receiver(vm), |input| input.0.remove(&key)).is_none() {
        return error(
            vm,
            "Events\\Input\\Error\\Existence",
            format!("input for target {} does not exist", key.c_str()),
        );
    }
    Zval::Null
}

pub(super) fn input_clear(vm: &mut Vm, _: &mut Arguments) -> Zval {
    input(&receiver(vm), |input| input.0.clear());
    Zval::Null
}

pub(super) fn events_input(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let old = events(&receiver(vm), |events| {
        std::mem::replace(&mut events.input, args.deref_value(0))
    });
    drop(old);
    Zval::Null
}

pub(super) fn events_blocking(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let changed = events(&receiver(vm), |events| {
        if events.timeout.is_some() {
            return false;
        }
        events.nonblocking = matches!(args.deref_value(0), Some(Zval::Bool(false)));
        true
    });
    if !changed {
        return error(
            vm,
            "Events\\Error",
            "cannot set blocking mode on loop with timeout",
        );
    }
    Zval::Null
}

pub(super) fn events_timeout(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let changed = events(&receiver(vm), |events| {
        if events.nonblocking {
            return false;
        }
        events.timeout = match args.deref_value(0) {
            Some(Zval::Long(us)) if us >= 0 => Some(Duration::from_micros(us as u64)),
            _ => None,
        };
        true
    });
    if !changed {
        return error(
            vm,
            "Events\\Error",
            "cannot set timeout on loop in non-blocking mode",
        );
    }
    Zval::Null
}

pub(super) fn events_blocker(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let object = receiver(vm);
    if events(&object, |events| events.nonblocking) {
        return error(
            vm,
            "Events\\Error",
            "cannot set blocker for non-blocking event loop",
        );
    }
    let old = events(&object, |events| {
        std::mem::replace(&mut events.blocker, args.deref_value(0))
    });
    drop(old);
    Zval::Null
}

fn add(vm: &mut Vm, key: ZStr, target: Zval) -> Zval {
    let added = events(&receiver(vm), |events| {
        if events.targets.contains_key(&key) {
            false
        } else {
            events.targets.insert(key.clone(), target);
            true
        }
    });
    if !added {
        return error(
            vm,
            "Events\\Error\\Existence",
            format!("target named \"{}\" already added", key.c_str()),
        );
    }
    Zval::Null
}

pub(super) fn events_channel(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(Zval::Obj(object)) = args.deref_value(0) else {
        return Zval::Null;
    };
    let Some(channel) = object.native::<PhpChannel, _>(|data| data.0.clone()) else {
        return Zval::Null;
    };
    add(vm, ZStr::from_slice(channel.name()), Zval::Obj(object))
}

pub(super) fn events_future(vm: &mut Vm, args: &mut Arguments) -> Zval {
    add(vm, string(args, 0), super::super::arg(args, 1))
}

pub(super) fn events_remove(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let key = string(args, 0);
    let target = events(&receiver(vm), |events| events.targets.shift_remove(&key));
    if target.is_none() {
        return error(
            vm,
            "Events\\Error\\Existence",
            format!("target named \"{}\" not found", key.c_str()),
        );
    }
    Zval::Null
}

pub(super) fn events_count(vm: &mut Vm, _: &mut Arguments) -> Zval {
    Zval::Long(events(&receiver(vm), |events| events.targets.len()) as i64)
}

pub(super) fn events_poll(vm: &mut Vm, _: &mut Arguments) -> Zval {
    poll(vm, &receiver(vm))
}

pub(crate) fn iterator_allowed(vm: &mut Vm, object: &ZObj) -> bool {
    if events(object, |events| events.nonblocking) {
        error(
            vm,
            "Events\\Error",
            "cannot create iterator for non-blocking event loop",
        );
        return false;
    }
    true
}

pub(crate) fn poll(vm: &mut Vm, object: &ZObj) -> Zval {
    let activity = vm.parallel_channels.activity.clone();
    let (blocking, timeout) = events(object, |events| (!events.nonblocking, events.timeout));
    let start = Instant::now();
    loop {
        let previous = activity.snapshot();
        let (targets, input_object, blocker) = events(object, |events| {
            (
                events
                    .targets
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect::<Vec<_>>(),
                events.input.clone(),
                events.blocker.clone(),
            )
        });
        if targets.is_empty() || vm.parallel_interrupted() {
            return Zval::Null;
        }
        for (source, target) in targets {
            let Zval::Obj(receiver) = &target else {
                continue;
            };
            let channel = receiver.native::<PhpChannel, _>(|data| data.0.clone());
            let event = if let Some(channel) = channel {
                let to_send = match &input_object {
                    Some(Zval::Obj(object)) => input(object, |input| input.0.get(&source).cloned()),
                    _ => None,
                };
                match channel.poll(to_send) {
                    Some(ChannelEvent::Read(value)) => Some((1, value.thaw(vm))),
                    Some(ChannelEvent::Write) => {
                        if let Some(Zval::Obj(object)) = &input_object {
                            input(object, |input| input.0.remove(&source));
                        }
                        Some((2, Zval::Null))
                    }
                    Some(ChannelEvent::Close) => Some((3, Zval::Null)),
                    None => None,
                }
            } else {
                poll_future(vm, receiver)
            };
            if let Some((kind, value)) = event {
                events(object, |events| events.targets.shift_remove(&source));
                let class = vm
                    .find_class_noload(b"parallel\\Events\\Event")
                    .expect("registered Event class");
                let event = vm.instantiate_raw(&class);
                let mut props = event.props.borrow_mut();
                props[0] = Zval::Long(kind);
                props[1] = Zval::Str(source);
                props[2] = target;
                props[3] = value;
                drop(props);
                return Zval::Obj(event);
            }
        }
        if !blocking {
            return Zval::Null;
        }
        if let Some(blocker) = blocker {
            let result = vm.call_value(&blocker, Vec::new());
            if vm.exception.is_some()
                || vm.bailout
                || result.as_ref().is_some_and(crate::vm::ops::truthy)
            {
                return Zval::Null;
            }
        }
        let interval = Duration::from_millis(20);
        let delay = match timeout {
            Some(timeout) => match timeout.checked_sub(start.elapsed()) {
                Some(remaining) => remaining.min(interval),
                None => return error(vm, "Events\\Error\\Timeout", "timeout occured"),
            },
            None => interval,
        };
        activity.wait(previous, delay);
    }
}

pub(super) fn event_new(vm: &mut Vm, _: &mut Arguments) -> Zval {
    error(
        vm,
        "Events\\Event\\Error",
        "construction of Events\\Event objects is not allowed",
    )
}
