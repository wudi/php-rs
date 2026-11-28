use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::args::Arguments;
use crate::extension::{RequestState, RetainedValue};
use crate::object::{NativeData, ZObj};
use crate::vm::Vm;
use crate::vm::errors::{self, EX_CODE, EX_FILE, EX_LINE, EX_MESSAGE, EX_TRACE};
use crate::zval::{ZStr, Zval};

use super::events::Activity;
use super::transfer::{Invalid, Value};
use super::{error, object};

struct RemoteException {
    class: Vec<u8>,
    properties: Vec<(usize, Value)>,
}

impl RemoteException {
    fn freeze(exception: &ZObj) -> Self {
        let _persistent = crate::mem::pause();
        Self {
            class: exception.class_name().to_vec(),
            properties: [EX_MESSAGE, EX_CODE, EX_FILE, EX_LINE, EX_TRACE]
                .into_iter()
                .filter_map(|slot| {
                    let value = if slot == EX_TRACE {
                        trace_for_transfer(exception)
                    } else {
                        errors::ex_prop(exception, slot)
                    };
                    Value::freeze(&value).ok().map(|value| (slot, value))
                })
                .collect(),
        }
    }

    fn thaw(&self, vm: &mut Vm) -> ZObj {
        let class = vm
            .find_class(&self.class)
            .filter(|ce| ce.is_subclass_of_name(b"throwable"))
            .unwrap_or_else(|| {
                vm.find_class_noload(b"parallel\\Future\\Error\\Foreign")
                    .unwrap()
            });
        let object = vm.instantiate_raw(&class);
        for (slot, value) in &self.properties {
            errors::set_ex_prop(&object, *slot, value.thaw(vm));
        }
        object
    }
}

fn trace_for_transfer(exception: &ZObj) -> Zval {
    let mut trace = errors::ex_prop(exception, EX_TRACE);
    let Zval::Arr(array) = &mut trace else {
        return trace;
    };
    let array = crate::array::ArrayHandle::make_mut(array);
    for pos in 0..array.used() {
        array.update_entry_at(pos, |_, frame| {
            let Zval::Arr(frame) = frame else {
                return;
            };
            let frame = crate::array::ArrayHandle::make_mut(frame);
            let Some(args_position) = frame.find_str_pos(b"args") else {
                return;
            };
            frame.update_entry_at(args_position, |_, args| {
                let Zval::Arr(args) = args else {
                    return;
                };
                let args = crate::array::ArrayHandle::make_mut(args);
                for pos in 0..args.used() {
                    args.update_entry_at(pos, |_, arg| {
                        if let Zval::Obj(object) = arg {
                            *arg = Zval::from(format!("Object({})", object.class_name().c_str()));
                        }
                    });
                }
            });
        });
    }
    trace
}

#[derive(Clone)]
enum Outcome {
    Value(Value),
    Exception(Arc<RemoteException>),
    Cancelled,
    Killed,
    Failed,
}

#[derive(Default)]
struct Future {
    outcome: Mutex<Option<Outcome>>,
    ready: Condvar,
    interrupt: Arc<AtomicBool>,
    activity: Arc<Activity>,
    worker: Weak<Worker>,
}

impl Future {
    fn finish(&self, outcome: Outcome) {
        let mut state = self.outcome.lock().unwrap();
        if state.is_none() {
            *state = Some(outcome);
            self.ready.notify_all();
            self.activity.signal();
        }
    }

    fn stop(&self, state: &mut Option<Outcome>, outcome: Outcome) {
        if state.is_none() {
            self.interrupt.store(true, Ordering::Release);
            *state = Some(outcome);
            self.ready.notify_all();
            self.activity.signal();
        }
    }
}

struct PhpFuture {
    future: Arc<Future>,
    resolved: Option<Zval>,
    runtime: Zval,
}

impl NativeData for PhpFuture {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        visit(&self.runtime);
        if let Some(value) = &self.resolved {
            visit(value);
        }
    }
}

struct Job {
    closure: Value,
    arguments: Option<Value>,
    report_uncaught: bool,
    future: Arc<Future>,
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<Job>,
    active: Option<Arc<Future>>,
    closed: bool,
}

#[derive(Default)]
struct Worker {
    queue: Mutex<Queue>,
    wake: Condvar,
}

struct Runtime {
    worker: Arc<Worker>,
    thread: RefCell<Option<JoinHandle<()>>>,
}

impl Runtime {
    fn start(vm: &mut Vm, bootstrap: Option<Vec<u8>>) -> Result<Rc<Self>, Invalid> {
        let _persistent = crate::mem::pause();
        let worker = Arc::new(Worker::default());
        let background = worker.clone();
        let registry = vm.extension_registry().clone();
        let sapi = vm.sapi_name;
        let sandbox = vm.sandbox.clone();
        let channels = vm.parallel_channels.clone();
        let mut ini: Vec<_> = vm
            .cfg
            .iter()
            .filter_map(|(key, value)| value.as_zstr().map(|value| (key.to_vec(), value.to_vec())))
            .collect();
        // Preserve a tightened filesystem restriction even if it changed after startup.
        if let Some(path) = vm.ini.get(b"open_basedir".as_slice()) {
            ini.retain(|(key, _)| key != b"open_basedir");
            ini.push((b"open_basedir".to_vec(), path.to_vec()));
        }
        let argv: Vec<_> = vm.argv.iter().map(|arg| arg.to_vec()).collect();
        let main_file = vm.main_file.to_vec();
        let cwd = vm.cwd.to_vec();
        let (started, ready) = mpsc::sync_channel(0);
        let thread = thread::Builder::new()
            .name("php-parallel".into())
            .spawn(move || {
                let _request = crate::RequestGuard::begin();
                let Ok(mut vm) = Vm::parallel_worker(sapi, registry) else {
                    return;
                };
                vm.cwd = ZStr::new(cwd);
                vm.argv = argv.into_iter().map(ZStr::new).collect();
                vm.main_file = ZStr::new(main_file);
                vm.parallel_channels = channels;
                // The optimized loop kernels can run across the VM's
                // interrupt polling points. Runtime tasks need those checks
                // even when the PHP execution timer is disabled.
                #[cfg(feature = "jit")]
                {
                    vm.jit_enabled = false;
                }
                if let Some(policy) = sandbox {
                    vm.set_sandbox(policy);
                }
                for (key, value) in ini {
                    crate::builtins::errfuncs::startup_ini_parsed(
                        &mut vm,
                        &String::from_utf8_lossy(&key),
                        &String::from_utf8_lossy(&value),
                    );
                }
                crate::builtins::errfuncs::startup_ini_finish(&mut vm);
                let success = vm.start_request()
                    && bootstrap
                        .as_deref()
                        .is_none_or(|path| vm.parallel_bootstrap_file(path));
                if started.send(success).is_err() || !success {
                    vm.shutdown();
                    return;
                }
                // Publish terminal state for every pending future if the worker
                // unwinds unexpectedly, so joining callers can always make progress.
                struct WorkerExit(Arc<Worker>);
                impl Drop for WorkerExit {
                    fn drop(&mut self) {
                        let mut queue = self.0.queue.lock().unwrap();
                        queue.closed = true;
                        if let Some(active) = queue.active.take() {
                            active.finish(Outcome::Failed);
                        }
                        for job in queue.pending.drain(..) {
                            job.future.finish(Outcome::Failed);
                        }
                        self.0.wake.notify_all();
                    }
                }
                // The scheduler represents the running task as a Closure
                // object. Release the bootstrap placeholder before allocating
                // that carrier, so only one internal object occupies a handle.
                let (state, pool) = pool(&mut vm);
                if let Some(unavailable) = pool.unavailable {
                    state
                        .release(unavailable)
                        .expect("worker bootstrap is complete");
                }
                drop(state);
                drop(pool);
                let _exit = WorkerExit(background.clone());
                background.run(&mut vm);
                vm.shutdown();
            })
            .map_err(|_| Invalid("Start", "failed to start runtime".into()))?;
        if !ready.recv().unwrap_or(false) {
            let _ = thread.join();
            return Err(Invalid("Bootstrap", "bootstrapping failed".into()));
        }
        Ok(Rc::new(Self {
            worker,
            thread: RefCell::new(Some(thread)),
        }))
    }

    fn busy(&self) -> bool {
        let queue = self.worker.queue.lock().unwrap();
        queue.closed || queue.active.is_some() || !queue.pending.is_empty()
    }

    fn enqueue(&self, job: Job) -> bool {
        let _persistent = crate::mem::pause();
        let mut queue = self.worker.queue.lock().unwrap();
        if queue.closed {
            return false;
        }
        queue.pending.push_back(job);
        self.worker.wake.notify_one();
        true
    }

    fn join(&self, kill: bool) -> bool {
        let Some(thread) = self.thread.borrow_mut().take() else {
            return false;
        };
        {
            let mut queue = self.worker.queue.lock().unwrap();
            queue.closed = true;
            if kill {
                if let Some(future) = &queue.active {
                    future.stop(&mut future.outcome.lock().unwrap(), Outcome::Killed);
                }
                for job in queue.pending.drain(..) {
                    job.future
                        .stop(&mut job.future.outcome.lock().unwrap(), Outcome::Killed);
                }
            }
            self.worker.wake.notify_one();
        }
        let _ = thread.join();
        true
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.join(false);
    }
}

struct PhpRuntime(Rc<Runtime>);
crate::native_leaf!(PhpRuntime, Self(_));

impl Worker {
    fn run(&self, vm: &mut Vm) {
        loop {
            let job = {
                let queue = self.queue.lock().unwrap();
                let mut queue = self
                    .wake
                    .wait_while(queue, |q| q.pending.is_empty() && !q.closed)
                    .unwrap();
                let Some(job) = queue.pending.pop_front() else {
                    return;
                };
                queue.active = Some(job.future.clone());
                job
            };
            if !job.future.interrupt.load(Ordering::Acquire) {
                vm.parallel_interrupt = Some(job.future.interrupt.clone());
                let closure = job.closure.thaw(vm);
                let arguments = job
                    .arguments
                    .as_ref()
                    .map(|arguments| arguments.thaw(vm))
                    .and_then(|value| match value {
                        Zval::Arr(array) => Some(array.map_entries(|_, value| value.clone())),
                        _ => None,
                    })
                    .unwrap_or_default();
                let returned = vm.call_value(&closure, arguments);
                let outcome = if job.report_uncaught && vm.exception.is_some() {
                    vm.uncaught_exception();
                    Outcome::Failed
                } else if let Some(exception) = vm.exception.take() {
                    let _persistent = crate::mem::pause();
                    Outcome::Exception(Arc::new(RemoteException::freeze(&exception)))
                } else if vm.bailout {
                    Outcome::Failed
                } else {
                    match Value::result(&returned.unwrap_or(Zval::Null)) {
                        Ok(value) => Outcome::Value(value),
                        Err(_) => Outcome::Failed,
                    }
                };
                vm.parallel_interrupt = None;
                vm.bailout = false;
                vm.exiting = false;
                let mut queue = self.queue.lock().unwrap();
                queue.active = None;
                job.future.finish(outcome);
                self.wake.notify_all();
            } else {
                self.queue.lock().unwrap().active = None;
                self.wake.notify_all();
            }
        }
    }
}

#[derive(Default)]
struct Pool {
    unavailable: Option<RetainedValue>,
    runtimes: RefCell<Vec<(Rc<Runtime>, RetainedValue)>>,
}

impl Drop for Pool {
    fn drop(&mut self) {
        for (runtime, _) in self.runtimes.get_mut() {
            runtime.join(false);
        }
    }
}

#[derive(Default)]
pub(super) struct Bootstrap {
    file: Option<Vec<u8>>,
    started: bool,
}

fn pool(vm: &mut Vm) -> (Rc<RequestState>, Rc<Pool>) {
    let state = vm
        .extension_state(b"parallel")
        .expect("parallel request state");
    let pool = state
        .data::<Pool>()
        .expect("active parallel request")
        .unwrap_or_else(|| state.initialize(Pool::default()).unwrap());
    (state, pool)
}

pub(super) fn request_start(vm: &mut Vm) {
    let ce = vm
        .find_class_noload(b"parallel\\Runtime\\Object\\Unavailable")
        .expect("registered unavailable object class");
    let unavailable = Zval::Obj(vm.instantiate_raw(&ce));
    let state = vm
        .extension_state(b"parallel")
        .expect("parallel request state");
    let unavailable = state.retain(unavailable).expect("active parallel request");
    state
        .initialize(Pool {
            unavailable: Some(unavailable),
            runtimes: RefCell::default(),
        })
        .expect("parallel request state initialized once");
}

pub(super) fn functional_bootstrap(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(Zval::Str(file)) = args.deref_value(0) else {
        return Zval::Null;
    };
    if file.as_bytes().contains(&0) {
        vm.throw_error(
            "ValueError",
            "parallel\\bootstrap(): Argument #1 ($file) must not contain any null bytes",
        );
        return Zval::Null;
    }
    let result = {
        let _persistent = crate::mem::pause();
        let mut bootstrap = vm.parallel_channels.bootstrap.lock().unwrap();
        if let Some(old) = &bootstrap.file {
            Err(format!(
                "\\parallel\\bootstrap already set to {}",
                String::from_utf8_lossy(old)
            ))
        } else if bootstrap.started {
            Err(
                "\\parallel\\bootstrap should be called once, before any calls to \\parallel\\run"
                    .into(),
            )
        } else {
            bootstrap.file = Some(file.to_vec());
            Ok(())
        }
    };
    if let Err(message) = result {
        return error(vm, "Runtime\\Error\\Bootstrap", message);
    }
    Zval::Null
}

fn start(vm: &mut Vm, path: Option<Vec<u8>>) -> Option<Rc<Runtime>> {
    match Runtime::start(vm, path.clone()) {
        Ok(runtime) => Some(runtime),
        Err(Invalid("Bootstrap", message)) => {
            let message = path.as_deref().map_or(message.clone(), |path| {
                format!("{message} with {}", String::from_utf8_lossy(path))
            });
            error(vm, "Runtime\\Error\\Bootstrap", message);
            None
        }
        Err(Invalid(_, message)) => {
            error(vm, "Runtime\\Error", message);
            None
        }
    }
}

pub(super) fn functional_run(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let (state, pool) = pool(vm);
    let idle = pool
        .runtimes
        .borrow()
        .iter()
        .find(|(runtime, _)| !runtime.busy())
        .cloned();
    let (runtime, owner) = match idle {
        Some((runtime, root)) => (runtime, state.get(root).expect("runtime retained by pool")),
        None => {
            let path = {
                let mut bootstrap = vm.parallel_channels.bootstrap.lock().unwrap();
                bootstrap.started = true;
                bootstrap.file.clone()
            };
            let Some(runtime) = start(vm, path) else {
                return Zval::Null;
            };
            let owner = object(vm, b"parallel\\Runtime", PhpRuntime(runtime.clone()));
            let root = state
                .retain(owner.clone())
                .expect("active parallel runtime pool");
            pool.runtimes.borrow_mut().push((runtime.clone(), root));
            (runtime, owner)
        }
    };
    schedule(vm, &runtime, owner, args)
}

pub(super) fn functional_count(vm: &mut Vm, _: &mut Arguments) -> Zval {
    let (_, pool) = pool(vm);
    let count = pool.runtimes.borrow().len();
    Zval::Long(count as i64)
}

pub(super) fn runtime_new(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let object = vm.this_object().expect("Runtime receiver");
    if object.native::<PhpRuntime, _>(|_| ()).is_some() {
        return error(vm, "Runtime\\Error", "Runtime is already constructed");
    }
    let path = match args.deref_value(0) {
        Some(Zval::Str(path)) => Some(path.to_vec()),
        _ => None,
    };
    if let Some(runtime) = start(vm, path) {
        let _ = object.attach_native(PhpRuntime(runtime));
    }
    Zval::Null
}

fn runtime(vm: &mut Vm) -> Option<Rc<Runtime>> {
    vm.this_object()?
        .native::<PhpRuntime, _>(|runtime| runtime.0.clone())
}

fn schedule(vm: &mut Vm, runtime: &Runtime, owner: Zval, args: &Arguments) -> Zval {
    let Some(Zval::Obj(task)) = args.deref_value(0) else {
        return Zval::Null;
    };
    let discard = vm.frame().flags & crate::vm::fflags::RESULT_UNUSED != 0;
    let arguments = match args.deref_value(1) {
        Some(Zval::Arr(argv)) => match Value::arguments(&argv) {
            Ok(values) => Some(values),
            Err((i, kind)) => {
                return error(
                    vm,
                    "Runtime\\Error\\IllegalParameter",
                    format!("illegal parameter ({kind}) passed to task at argument {i}"),
                );
            }
        },
        _ => None,
    };
    let closure = match Value::task(vm, &task, discard) {
        Ok(closure) => closure,
        Err(Invalid(kind, message)) => {
            return error(vm, &format!("Runtime\\Error\\{kind}"), message);
        }
    };
    let future = {
        let _persistent = crate::mem::pause();
        Arc::new(Future {
            activity: vm.parallel_channels.activity.clone(),
            worker: Arc::downgrade(&runtime.worker),
            ..Future::default()
        })
    };
    let job = Job {
        closure,
        arguments,
        report_uncaught: discard,
        future: future.clone(),
    };
    if !runtime.enqueue(job) {
        return error(vm, "Runtime\\Error\\Closed", "Runtime closed");
    }
    if discard {
        Zval::Null
    } else {
        object(
            vm,
            b"parallel\\Future",
            PhpFuture {
                future,
                resolved: None,
                runtime: owner,
            },
        )
    }
}

pub(super) fn runtime_run(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(runtime) = runtime(vm) else {
        return error(vm, "Runtime\\Error\\Closed", "Runtime closed");
    };
    if runtime.thread.borrow().is_none() {
        return error(vm, "Runtime\\Error\\Closed", "Runtime closed");
    }
    let owner = vm.this_object().expect("Runtime receiver");
    schedule(vm, &runtime, Zval::Obj(owner), args)
}

fn join(vm: &mut Vm, kill: bool) -> Zval {
    if runtime(vm).is_none_or(|runtime| !runtime.join(kill)) {
        return error(vm, "Runtime\\Error\\Closed", "Runtime closed");
    }
    Zval::Null
}

pub(super) fn runtime_close(vm: &mut Vm, _: &mut Arguments) -> Zval {
    join(vm, false)
}
pub(super) fn runtime_kill(vm: &mut Vm, _: &mut Arguments) -> Zval {
    join(vm, true)
}

pub(super) fn future_new(vm: &mut Vm, _: &mut Arguments) -> Zval {
    error(
        vm,
        "Future\\Error",
        "construction of Future objects is not allowed",
    )
}

fn future(vm: &Vm) -> Option<Arc<Future>> {
    vm.this_object()?
        .native::<PhpFuture, _>(|future| future.future.clone())
}

pub(super) fn future_value(vm: &mut Vm, _: &mut Arguments) -> Zval {
    let object = vm.this_object().expect("Future receiver");
    if let Some(Some(resolved)) = object.native::<PhpFuture, _>(|future| future.resolved.clone()) {
        return resolved;
    }
    let Some(future) = future(vm) else {
        return error(vm, "Future\\Error", "cannot retrieve value");
    };
    let mut state = future.outcome.lock().unwrap();
    while state.is_none() {
        state = future
            .ready
            .wait_timeout(state, Duration::from_millis(25))
            .unwrap()
            .0;
        if vm.parallel_interrupted() {
            return Zval::Null;
        }
    }
    let outcome = state.clone().unwrap();
    drop(state);
    match outcome {
        Outcome::Value(value) => resolve(vm, &object, value),
        Outcome::Exception(exception) => {
            let exception = exception.thaw(vm);
            vm.throw(exception);
            Zval::Null
        }
        Outcome::Cancelled => error(vm, "Future\\Error\\Cancelled", "cannot retrieve value"),
        Outcome::Killed => error(vm, "Future\\Error\\Killed", "cannot retrieve value"),
        Outcome::Failed => error(vm, "Future\\Error", "cannot retrieve value"),
    }
}

pub(super) fn future_cancel(vm: &mut Vm, _: &mut Arguments) -> Zval {
    let Some(future) = future(vm) else {
        return Zval::Bool(false);
    };
    let worker = future.worker.upgrade();
    let mut queue = worker.as_ref().map(|worker| worker.queue.lock().unwrap());
    let mut state = future.outcome.lock().unwrap();
    match state.as_ref() {
        Some(Outcome::Cancelled) => {
            drop(state);
            drop(queue);
            error(vm, "Future\\Error\\Cancelled", "task was already cancelled")
        }
        Some(Outcome::Killed) => {
            drop(state);
            drop(queue);
            error(
                vm,
                "Future\\Error\\Killed",
                "runtime executing task was killed",
            )
        }
        Some(_) => Zval::Bool(false),
        None => {
            future.stop(&mut state, Outcome::Cancelled);
            drop(state);
            if let (Some(worker), Some(mut queue)) = (worker.as_ref(), queue.take()) {
                if let Some(index) = queue
                    .pending
                    .iter()
                    .position(|job| Arc::ptr_eq(&future, &job.future))
                {
                    queue.pending.remove(index);
                }
                while queue
                    .active
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(&future, active))
                {
                    queue = worker
                        .wake
                        .wait_timeout(queue, Duration::from_millis(25))
                        .unwrap()
                        .0;
                    if vm.parallel_interrupted() {
                        return Zval::Null;
                    }
                }
            }
            Zval::Bool(true)
        }
    }
}

pub(super) fn future_cancelled(vm: &mut Vm, _: &mut Arguments) -> Zval {
    Zval::Bool(
        future(vm).is_some_and(|future| {
            matches!(*future.outcome.lock().unwrap(), Some(Outcome::Cancelled))
        }),
    )
}

pub(super) fn future_done(vm: &mut Vm, _: &mut Arguments) -> Zval {
    Zval::Bool(future(vm).is_some_and(|future| future.outcome.lock().unwrap().is_some()))
}

pub(super) fn poll_future(vm: &mut Vm, object: &ZObj) -> Option<(i64, Zval)> {
    let future = object.native::<PhpFuture, _>(|future| future.future.clone())?;
    let outcome = future.outcome.lock().unwrap().clone()?;
    Some(match outcome {
        Outcome::Value(value) => (1, resolve(vm, object, value)),
        Outcome::Failed => (1, Zval::Null),
        Outcome::Exception(exception) => (4, Zval::Obj(exception.thaw(vm))),
        Outcome::Cancelled => (5, Zval::Null),
        Outcome::Killed => (6, Zval::Null),
    })
}

fn resolve(vm: &mut Vm, object: &ZObj, value: Value) -> Zval {
    if let Some(Some(resolved)) = object.native::<PhpFuture, _>(|future| future.resolved.clone()) {
        return resolved;
    }
    let value = value.thaw(vm);
    object.native::<PhpFuture, _>(|future| future.resolved = Some(value.clone()));
    value
}

pub(super) fn future_debug(object: &ZObj) -> Option<Vec<(&'static str, Zval)>> {
    object.native::<PhpFuture, _>(|future| vec![("runtime", future.runtime.clone())])
}
