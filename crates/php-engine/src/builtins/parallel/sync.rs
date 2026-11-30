use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;

use crate::args::Arguments;
use crate::shared_store::SharedVal;
use crate::vm::Vm;
use crate::zval::Zval;

use super::{error, object};

pub(super) struct Sync {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    value: Option<SharedVal>,
    owner: Option<ThreadId>,
    depth: usize,
    waiters: VecDeque<Arc<Waiter>>,
}

struct Waiter {
    notified: std::sync::atomic::AtomicBool,
}

pub(super) struct PhpSync(pub(super) Arc<Sync>);
crate::native_leaf!(PhpSync, Self(_));

struct Lock<'a>(&'a Sync);

impl Drop for Lock<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap();
        // Cancellation unwinds a waiting invocation without reacquiring it.
        if state.owner != Some(thread::current().id()) {
            return;
        }
        state.depth -= 1;
        if state.depth == 0 {
            state.owner = None;
            self.0.changed.notify_all();
        }
    }
}

const POLL: Duration = Duration::from_millis(20);

impl Sync {
    fn lock(&self, vm: &mut Vm) -> Option<Lock<'_>> {
        let current = thread::current().id();
        let mut state = self.state.lock().unwrap();
        while state.owner.is_some_and(|owner| owner != current) {
            state = self.changed.wait_timeout(state, POLL).unwrap().0;
            if vm.parallel_interrupted() {
                return None;
            }
        }
        state.owner = Some(current);
        state.depth += 1;
        Some(Lock(self))
    }

    fn wait(&self, vm: &mut Vm) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        let current = thread::current().id();
        let mut state = self.state.lock().unwrap();
        if state.owner != Some(current) {
            return false;
        }
        let _persistent = crate::mem::pause();
        let waiter = Arc::new(Waiter {
            notified: false.into(),
        });
        state.waiters.push_back(waiter.clone());
        let depth = std::mem::take(&mut state.depth);
        state.owner = None;
        self.changed.notify_all();
        while !waiter.notified.load(Relaxed) {
            state = self.changed.wait_timeout(state, POLL).unwrap().0;
            if vm.parallel_interrupted() {
                state
                    .waiters
                    .retain(|pending| !Arc::ptr_eq(pending, &waiter));
                return false;
            }
        }
        while state.owner.is_some() {
            state = self.changed.wait_timeout(state, POLL).unwrap().0;
            if vm.parallel_interrupted() {
                return false;
            }
        }
        state.owner = Some(current);
        state.depth = depth;
        waiter.notified.load(Relaxed)
    }

    fn notify(&self, all: bool) {
        let mut state = self.state.lock().unwrap();
        while let Some(waiter) = state.waiters.pop_front() {
            waiter
                .notified
                .store(true, std::sync::atomic::Ordering::Relaxed);
            if !all {
                break;
            }
        }
        self.changed.notify_all();
    }
}

fn scalar(vm: &mut Vm, args: &Arguments) -> Option<SharedVal> {
    let value = args.deref_value(0).unwrap_or(Zval::Null);
    if !matches!(value, Zval::Arr(_) | Zval::Obj(_) | Zval::Resource(_)) {
        return SharedVal::from_zval(&value).ok();
    }
    error(
        vm,
        "Sync\\Error\\IllegalValue",
        format!("sync cannot contain non-scalar {}", value.value_name()),
    );
    None
}

pub(super) fn materialize(vm: &mut Vm, sync: Arc<Sync>) -> Zval {
    object(vm, b"parallel\\Sync", PhpSync(sync))
}

fn receiver(vm: &mut Vm) -> Option<Arc<Sync>> {
    let sync = vm
        .this_object()?
        .native::<PhpSync, _>(|data| data.0.clone());
    if sync.is_none() {
        error(vm, "Sync\\Error", "sync is not initialized");
    }
    sync
}

pub(super) fn sync_new(vm: &mut Vm, args: &mut Arguments) -> Zval {
    if let (Some(receiver), Some(value)) = (vm.this_object(), scalar(vm, args)) {
        let sync = {
            let _persistent = crate::mem::pause();
            Arc::new(Sync {
                state: Mutex::new(State {
                    value: args.is_defined(0).then_some(value),
                    owner: None,
                    depth: 0,
                    waiters: VecDeque::new(),
                }),
                changed: Condvar::new(),
            })
        };
        let _ = receiver.attach_native(PhpSync(sync));
    }
    Zval::Null
}

pub(super) fn sync_get(vm: &mut Vm, _: &mut Arguments) -> Zval {
    let Some(sync) = receiver(vm) else {
        return Zval::Null;
    };
    let Some(_guard) = sync.lock(vm) else {
        return Zval::Null;
    };
    let value = sync.state.lock().unwrap().value.clone();
    value.map_or(Zval::Null, |value| value.to_zval())
}

pub(super) fn sync_set(vm: &mut Vm, args: &mut Arguments) -> Zval {
    if let (Some(sync), Some(value)) = (receiver(vm), scalar(vm, args)) {
        if let Some(_guard) = sync.lock(vm) {
            sync.state.lock().unwrap().value = Some(value);
        }
    }
    Zval::Null
}

pub(super) fn sync_invoke(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(sync) = receiver(vm) else {
        return Zval::Null;
    };
    let Some(_guard) = sync.lock(vm) else {
        return Zval::Null;
    };
    let block = args.deref_value(0).unwrap_or(Zval::Null);
    vm.call_value(&block, Vec::new()).unwrap_or(Zval::Null)
}

pub(super) fn sync_wait(vm: &mut Vm, _: &mut Arguments) -> Zval {
    Zval::Bool(receiver(vm).is_some_and(|sync| sync.wait(vm)))
}

pub(super) fn sync_notify(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(sync) = receiver(vm) else {
        return Zval::Bool(false);
    };
    sync.notify(matches!(args.deref_value(0), Some(Zval::Bool(true))));
    Zval::Bool(true)
}

pub(super) fn sync_debug(
    vm: &mut Vm,
    object: &crate::object::ZObj,
) -> Option<Vec<(&'static str, Zval)>> {
    let sync = object.native::<PhpSync, _>(|data| data.0.clone())?;
    let _guard = sync.lock(vm)?;
    let value = sync.state.lock().unwrap().value.clone();
    Some(
        value
            .into_iter()
            .map(|value| ("value", value.to_zval()))
            .collect(),
    )
}
