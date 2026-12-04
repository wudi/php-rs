use super::fd::WatcherFd;
use super::{Args, LoopData, Vm, ZObj, Zval, double, fatal, get_default, long, native};
use crate::array::ArrayHandle;
use crate::extension::{RequestState, RetainedValue};
use crate::object::{NativeData, WeakZObj};
use crate::resource::{ResourceKind, StreamData, make_resource};
use crate::vm::fflags;
use crate::zval::ZStr;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CString;
use std::ffi::c_void;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
enum Kind {
    Io = 1,
    Timer = 0x100,
    Periodic = 0x200,
    Signal = 0x400,
    Child = 0x800,
    Stat = 0x1000,
    Idle = 0x2000,
    Prepare = 0x4000,
    Check = 0x8000,
    Embed = 0x10000,
    Fork = 0x20000,
}

impl Kind {
    fn class(self) -> &'static [u8] {
        match self {
            Self::Io => b"evio",
            Self::Timer => b"evtimer",
            Self::Periodic => b"evperiodic",
            Self::Signal => b"evsignal",
            Self::Child => b"evchild",
            Self::Stat => b"evstat",
            Self::Idle => b"evidle",
            Self::Check => b"evcheck",
            Self::Prepare => b"evprepare",
            Self::Fork => b"evfork",
            Self::Embed => b"evembed",
        }
    }

    fn callback_index(self) -> usize {
        match self {
            Self::Io | Self::Timer | Self::Child | Self::Stat => 2,
            Self::Signal | Self::Embed => 1,
            Self::Periodic => 3,
            Self::Idle | Self::Prepare | Self::Check | Self::Fork => 0,
        }
    }
}

enum Settings {
    Io(Option<WatcherFd>, i32),
    Timer(f64, f64),
    Periodic(f64, f64, Reschedule),
    Signal(i32),
    Child(i32, bool),
    Stat(ZStr, CString, f64),
    Embed(ZObj, Rc<native::Loop>),
    Phase,
}

enum Reschedule {
    Disabled,
    Preserve,
    Replace(Option<Rc<Callback>>),
}

impl Reschedule {
    fn bind(vm: &mut Vm, value: Zval) -> Self {
        Callback::bind(vm, value).map_or(Self::Preserve, |callback| Self::Replace(Some(callback)))
    }
}

#[derive(Default)]
enum EmbedTarget {
    #[default]
    None,
    Owned(ZObj),
    Releasing(WeakZObj),
}

impl EmbedTarget {
    fn object(&self) -> Option<ZObj> {
        match self {
            Self::None => None,
            Self::Owned(object) => Some(object.clone()),
            Self::Releasing(object) => object.upgrade().map(ZObj::from_rc),
        }
    }
}

pub(super) struct WatcherData {
    handle: Rc<native::Watcher>,
    kind: Kind,
    destroying: bool,
    path: RefCell<Option<ZStr>>,
    fd: RefCell<Option<WatcherFd>>,
    embed_target: Option<Rc<RefCell<EmbedTarget>>>,
    rescheduler: RefCell<Option<Rc<Callback>>>,
    event_loop: WeakZObj,
    callback: RefCell<Option<Rc<Callback>>>,
    properties: super::PropertyState,
}

struct RetiredRegistration {
    watcher: WatcherData,
    /// A registration replaced during destruction still owns its old data
    /// until that destructor reaches it.
    cleanup_data: Option<Zval>,
}

/// Ordinary constructor replacements remain reachable until request shutdown.
/// Replacements made during destruction remain here only until cleanup ends.
#[derive(Default)]
pub(super) struct RetiredWatchers(HashMap<*const c_void, RetiredRegistration>);

fn retired_state(vm: &mut Vm) -> Option<Rc<super::State>> {
    vm.extension_state(b"ev").ok()?.data().ok()?
}

pub(super) fn cleanup_registration(object: &ZObj) -> Option<*const c_void> {
    object
        .native::<WatcherData, _>(|data| data.destroying.then(|| data.handle.context()))
        .flatten()
}

pub(super) fn write_displaced_cleanup_data(
    vm: &mut Vm,
    context: *const c_void,
    value: &Zval,
) -> bool {
    let Some(state) = retired_state(vm) else {
        return false;
    };
    let mut retired = state.retired_watchers.borrow_mut();
    let Some(data) = retired
        .0
        .get_mut(&context)
        .and_then(|entry| entry.cleanup_data.as_mut())
    else {
        return false;
    };
    *data = value.clone();
    true
}

fn retain_registration(vm: &mut Vm, previous: WatcherData, value: Zval) {
    if let Ok(request) = vm.extension_state(b"ev")
        && let Ok(Some(state)) = request.data::<super::State>()
    {
        let cleanup_data = if previous.destroying {
            Some(value)
        } else {
            let _ = request.retain(value);
            if let Some(target) = &previous.embed_target
                && let EmbedTarget::Owned(other) = &*target.borrow()
            {
                let _ = request.retain(Zval::Obj(other.clone()));
            }
            for slot in [&previous.callback, &previous.rescheduler] {
                if let Some(callback) = slot.borrow().as_ref() {
                    callback.retain_targets(&request);
                }
            }
            None
        };
        state.retired_watchers.borrow_mut().0.insert(
            previous.handle.context(),
            RetiredRegistration {
                watcher: previous,
                cleanup_data,
            },
        );
    }
}

enum CallbackTarget {
    Local(Zval),
    Retained(RetainedValue),
}

impl CallbackTarget {
    fn object(&self, vm: &mut Vm) -> Option<ZObj> {
        let value = match self {
            Self::Local(value) => value.clone(),
            Self::Retained(root) => vm.extension_state(b"ev").ok()?.get(*root).ok()?,
        };
        match value {
            Zval::Obj(object) => Some(object),
            _ => None,
        }
    }
}

/// Resolve visibility and the bound receiver while registering the callback.
/// Invocation may happen from a different PHP scope.
struct Callback {
    call: crate::vm::Call,
    targets: RefCell<[Option<CallbackTarget>; 3]>,
}

impl Callback {
    fn bind(vm: &mut Vm, value: Zval) -> Option<Rc<Self>> {
        let mut call = vm.callable_to_method_call(vm.caller_frame_idx(), &value)?;
        let receiver = call.this.take();
        let closure = call.closure.take();
        // PECL keeps the callable object as well as its non-static receiver.
        // For an ordinary invokable object these are two owners of the same
        // object. A Closure already has its own owner in the call.
        let callable_object = match value {
            Zval::Obj(object) if closure.is_none() => Some(object),
            _ => None,
        };
        let targets = [receiver, closure, callable_object]
            .map(|object| object.map(|object| CallbackTarget::Local(Zval::Obj(object))));
        Some(Rc::new(Self {
            call,
            targets: RefCell::new(targets),
        }))
    }

    fn invoke(&self, vm: &mut Vm, args: impl IntoIterator<Item = Zval>) -> Option<Zval> {
        let mut call = self.call.clone();
        {
            let targets = self.targets.borrow();
            let [receiver, closure, _] = &*targets;
            call.this = receiver.as_ref().and_then(|target| target.object(vm));
            call.closure = closure.as_ref().and_then(|target| target.object(vm));
        }
        vm.invoke_call(call, args.into_iter().collect())
    }

    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for target in self.targets.borrow().iter().flatten() {
            if let CallbackTarget::Local(value) = target {
                visit(value);
            }
        }
    }

    fn retain_targets(&self, request: &RequestState) {
        for target in self.targets.borrow_mut().iter_mut().flatten() {
            if let CallbackTarget::Local(value) = target
                && let Ok(root) = request.retain(value.clone())
            {
                *target = CallbackTarget::Retained(root);
            }
        }
    }
}

fn retain_replaced_callback(vm: &mut Vm, callback: Option<Rc<Callback>>) {
    // PECL overwrites the function info without releasing its previous
    // objects. Their destructors run during Zend request shutdown.
    if let Some(callback) = callback
        && let Ok(request) = vm.extension_state(b"ev")
    {
        callback.retain_targets(&request);
    }
}

fn replace_registration_callback(
    vm: &mut Vm,
    object: &ZObj,
    handle: &native::Watcher,
    field: impl Fn(&WatcherData) -> &RefCell<Option<Rc<Callback>>>,
    callback: Option<Rc<Callback>>,
) {
    let current = object
        .native::<WatcherData, _>(|data| {
            std::ptr::eq(data.handle.as_ref(), handle)
                .then(|| field(data).replace(callback.clone()))
        })
        .flatten();
    if let Some(previous) = current {
        retain_replaced_callback(vm, previous);
        return;
    }

    // Resolving a callable can reconstruct the object. PECL writes the
    // result to the registration that was selected before resolution.
    if let Ok(request) = vm.extension_state(b"ev")
        && let Ok(Some(state)) = request.data::<super::State>()
        && let Some(retired) = state.retired_watchers.borrow().0.get(&handle.context())
    {
        if retired.cleanup_data.is_none()
            && let Some(callback) = &callback
        {
            callback.retain_targets(&request);
        }
        let previous = field(&retired.watcher).replace(callback);
        retain_replaced_callback(vm, previous);
    }
}

impl NativeData for WatcherData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        self.properties.trace(visit);
        if let Some(target) = &self.embed_target
            && let EmbedTarget::Owned(other) = &*target.borrow()
        {
            visit(&Zval::Obj(other.clone()));
        }
        for state in [&self.callback, &self.rescheduler] {
            if let Some(callback) = &*state.borrow() {
                callback.trace(visit);
            }
        }
    }

    fn gc_trace(&self, visit: &mut dyn FnMut(&Zval)) {
        // PECL ev.c:php_ev_get_gc exposes only the standard property table.
        self.properties.gc_trace(visit);
    }

    fn destructor(&self) -> Option<crate::object::NativeDestructor> {
        Some(destroy_watcher)
    }

    fn destructor_before_user(&self) -> bool {
        true
    }
}

fn destroy_watcher(vm: &mut Vm, object: &ZObj) {
    // The embed and periodic destructors release their own state before
    // the common destructor stops the watcher and releases callback and data.
    let Some((handle, other, rescheduler)) = object.native::<WatcherData, _>(|data| {
        data.destroying = true;
        (
            data.handle.clone(),
            data.embed_target.clone(),
            data.rescheduler.get_mut().take(),
        )
    }) else {
        return;
    };
    if let Some(other) = other {
        release_embed_target(vm, &other);
        if let EmbedTarget::Owned(replacement) = other.replace(EmbedTarget::None) {
            drop(replacement);
            vm.run_dtors_keep_exception();
        }
    }
    if rescheduler.is_some() {
        drop(rescheduler);
        vm.run_dtors_keep_exception();
    }
    let take_callback = |data: &mut WatcherData| {
        // EvStat releases its path before entering the user destructor.
        data.path.get_mut().take();
        data.callback.get_mut().take()
    };
    let callback = object
        .native::<WatcherData, _>(|data| {
            Rc::ptr_eq(&data.handle, &handle).then(|| take_callback(data))
        })
        .flatten()
        .unwrap_or_else(|| {
            let state = retired_state(vm)?;
            let mut retired = state.retired_watchers.borrow_mut();
            take_callback(&mut retired.0.get_mut(&handle.context())?.watcher)
        });
    handle.stop_if_attached();
    drop(callback);
    vm.run_dtors_keep_exception();

    let is_current = object.native::<WatcherData, _>(|data| Rc::ptr_eq(&data.handle, &handle));
    if is_current == Some(true) {
        super::write_data(vm, object, Zval::Undef);
        vm.run_dtors_keep_exception();
    }
    let still_current = object.native::<WatcherData, _>(|data| {
        let current = Rc::ptr_eq(&data.handle, &handle);
        if current {
            data.destroying = false;
        }
        current
    });
    if still_current != Some(true)
        && let Some(state) = retired_state(vm)
    {
        let retired = state
            .retired_watchers
            .borrow_mut()
            .0
            .remove(&handle.context());
        drop(retired);
        vm.run_dtors_keep_exception();
    }
}

pub(super) fn dispatch(
    vm: &mut Vm,
    object: Option<ZObj>,
    context: *mut c_void,
    events: i32,
    errno: i32,
) {
    let registration = |data: &WatcherData| (data.handle.clone(), data.callback.borrow().clone());
    let current = object.as_ref().and_then(|object| {
        object
            .native::<WatcherData, _>(|data| {
                (data.handle.context() == context.cast_const()).then(|| registration(data))
            })
            .flatten()
    });
    let Some((handle, callback)) = current.or_else(|| {
        let state = retired_state(vm)?;
        let retired = state.retired_watchers.borrow();
        let data = &retired.0.get(&context.cast_const())?.watcher;
        if data.event_loop.upgrade().is_none() {
            data.handle.stop();
            return None;
        }
        Some(registration(data))
    }) else {
        return;
    };
    if events < 0 {
        let error = std::io::Error::from_raw_os_error(errno);
        let error = error.to_string();
        let message = format!(
            "Libev error({errno}): {}",
            error
                .split_once(" (os error ")
                .map_or(error.as_str(), |(message, _)| message),
        );
        vm.docref_warning(&vm.current_function_name(), message.as_bytes());
        handle.event_loop.stop(2);
        return;
    }
    if let Some(callback) = callback {
        // Zend's trampoline for __call or __callStatic declares zero arguments.
        let count = if callback.call.magic_name.is_some() {
            0
        } else {
            callback.call.func.num_params().min(2)
        };
        if count == 0 {
            callback.invoke(vm, []);
        } else if let Some(object) = object {
            let values = [Zval::Obj(object), Zval::Long(i64::from(events))];
            callback.invoke(vm, values.into_iter().take(count));
        } else {
            handle.stop();
        }
        // Zend discards the callback's result before inspecting the exception
        // and before libev advances to the next pending event.
        vm.run_dtors_keep_exception();
    }
    if vm
        .exception
        .as_ref()
        .is_some_and(|exception| exception.flags() & crate::object::oflags::EXIT_EXCEPTION == 0)
        && !vm.bailout
        && !vm.exiting
        && !vm.abandoning
    {
        vm.docref_warning(
            &vm.current_function_name(),
            b"Stopping event loop because of uncaught exception in the callback",
        );
    }
    if vm.exception.is_some() || vm.bailout || vm.exiting || vm.abandoning {
        handle.event_loop.stop(1);
    }
}

pub(super) fn reschedule(vm: &mut Vm, object: ZObj, now: f64) -> f64 {
    // PECL reads the periodic scheduler from the object's current native state.
    let callback = object
        .native::<WatcherData, _>(|data| data.rescheduler.borrow().clone())
        .flatten();
    if let Some(callback) = callback
        && let Some(value) = callback.invoke(vm, [Zval::Obj(object), Zval::Double(now)])
    {
        let scheduled = super::property_double(&value);
        // PECL only clamps values that compare below now, preserving NAN.
        let next = if scheduled < now { now } else { scheduled };
        drop(value);
        vm.run_dtors_keep_exception();
        return next;
    }
    now
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Factory {
    Constructor,
    Stopped,
    Loop,
}

fn warning(vm: &mut Vm, message: &[u8]) {
    super::diagnostic(vm, crate::vm::E::WARNING, message);
}

fn settings(vm: &mut Vm, args: &Args, kind: Kind, existing: Option<&ZObj>) -> Option<Settings> {
    let factory = existing.is_none();
    Some(match kind {
        Kind::Io => {
            let events = long(args, 1, 0);
            if events & !3 != 0 {
                warning(vm, b"Invalid events mask");
                return None;
            }
            let fd = WatcherFd::parse(vm, args.deref_value(0)?);
            if factory && fd.is_none() {
                return None;
            }
            // EvIo::set applies the new mask even when descriptor extraction fails.
            Settings::Io(fd, events as i32)
        }
        Kind::Timer => {
            let repeat = double(args, 1);
            if !valid_interval(vm, repeat, b"repeat value must be >= 0.") {
                return None;
            }
            Settings::Timer(double(args, 0), repeat)
        }
        Kind::Periodic => {
            let interval = double(args, 1);
            if !valid_interval(vm, interval, b"interval value must be >= 0.") {
                return None;
            }
            let has_rescheduler = existing
                .and_then(|object| {
                    object.native::<WatcherData, _>(|data| data.rescheduler.borrow().is_some())
                })
                .unwrap_or(false);
            let rescheduler = if has_rescheduler {
                match args.deref_value(2) {
                    Some(value) if !value.is_null() => Reschedule::bind(vm, value),
                    _ => Reschedule::Replace(None),
                }
            } else {
                Reschedule::Disabled
            };
            Settings::Periodic(double(args, 0), interval, rescheduler)
        }
        Kind::Signal => Settings::Signal(super::checked_signal(vm, long(args, 0, 0))?),
        Kind::Child => Settings::Child(
            long(args, 0, 0) as i32,
            matches!(args.deref_value(1), Some(Zval::Bool(true))),
        ),
        Kind::Stat => {
            let path = args.string_value(0)?;
            let c_path = CString::new(path.as_bytes()).ok()?;
            Settings::Stat(path, c_path, double(args, 1))
        }
        Kind::Embed => {
            let Zval::Obj(other) = args.deref_value(0)? else {
                return None;
            };
            let handle = other.native::<LoopData, _>(|data| data.handle.clone())?;
            if handle.backend() & native::phprs_ev_embeddable_backends() == 0 {
                let message = b"Passed loop is not embeddable. Check out your backends.";
                if factory {
                    warning(vm, message);
                } else {
                    fatal(vm, message);
                }
                return None;
            }
            Settings::Embed(other, handle)
        }
        Kind::Idle | Kind::Prepare | Kind::Check | Kind::Fork => Settings::Phase,
    })
}

fn configure(
    vm: &mut Vm,
    object: &ZObj,
    handle: &native::Watcher,
    settings: Settings,
) -> Option<ZObj> {
    match settings {
        Settings::Io(fd, events) => {
            handle.set_io(fd.as_ref().map_or(-1, WatcherFd::number), events);
            object.native::<WatcherData, _>(|data| data.fd.replace(fd));
        }
        Settings::Timer(after, repeat) => handle.set_timer(after, repeat),
        Settings::Periodic(offset, interval, update) => {
            // PECL uses the previous callback to decide whether a set()
            // still needs the libev trampoline. A failed bind keeps it.
            let enabled = !matches!(update, Reschedule::Disabled);
            if let Reschedule::Replace(callback) = update {
                replace_registration_callback(
                    vm,
                    object,
                    handle,
                    |data| &data.rescheduler,
                    callback,
                );
            }
            handle.set_periodic(offset, interval, enabled.into());
        }
        Settings::Signal(signal) => handle.set_signal(signal),
        Settings::Child(pid, trace) => handle.set_child(pid, trace.into()),
        Settings::Stat(path, c_path, interval) => {
            if handle.set_stat(&c_path, interval) {
                object.native::<WatcherData, _>(|data| data.path.replace(Some(path)));
            } else {
                fatal(vm, b"Failed to allocate memory: php_ev_stat");
            }
        }
        Settings::Embed(other, loop_handle) => {
            let has_callback = object
                .native::<WatcherData, _>(|data| data.callback.borrow().is_some())
                .unwrap_or(false);
            handle.set_embed(loop_handle, has_callback);
            return Some(other);
        }
        Settings::Phase => {}
    }
    None
}

fn release_embed_target(vm: &mut Vm, target: &RefCell<EmbedTarget>) -> Option<WeakZObj> {
    let (previous, releasing) = {
        let mut target = target.borrow_mut();
        let EmbedTarget::Owned(previous) = &*target else {
            return None;
        };
        // PECL keeps the old property readable while its destructor runs.
        let releasing = previous.downgrade();
        let previous = std::mem::replace(&mut *target, EmbedTarget::Releasing(releasing.clone()));
        (previous, releasing)
    };
    drop(previous);
    vm.run_dtors_keep_exception();
    Some(releasing)
}

fn replace_embed_target(vm: &mut Vm, object: &ZObj, handle: &Rc<native::Watcher>, other: ZObj) {
    let Some(target) = object
        .native::<WatcherData, _>(|data| {
            if !Rc::ptr_eq(&data.handle, handle) {
                return None;
            }
            data.embed_target.clone()
        })
        .flatten()
    else {
        return;
    };
    let releasing = release_embed_target(vm, &target);
    let mut target = target.borrow_mut();
    if let Some(releasing) = releasing
        && !matches!(&*target, EmbedTarget::Releasing(current) if WeakZObj::ptr_eq(current, &releasing))
    {
        return;
    }
    // A constructor called by the destructor can retire this registration.
    let current = object.native::<WatcherData, _>(|data| Rc::ptr_eq(&data.handle, handle));
    if current == Some(false)
        && let Ok(request) = vm.extension_state(b"ev")
    {
        let _ = request.retain(Zval::Obj(other.clone()));
    }
    *target = EmbedTarget::Owned(other);
}

fn start(vm: &mut Vm, handle: &native::Watcher) {
    if handle.event_loop.owner_destroyed() {
        return;
    }
    let outcome = native::with_callbacks(vm, || handle.start());
    match outcome {
        0 => warning(
            vm,
            format!(
                "Can't start signal watcher, signal {} already registered for another loop",
                handle.signal(),
            )
            .as_bytes(),
        ),
        -1 => fatal(vm, b"Invalid signal value"),
        -2 => warning(vm, b"Child watchers require the native default loop"),
        -3 => warning(vm, b"An event loop cannot embed itself"),
        _ => {}
    }
}

fn factory_priority(vm: &mut Vm, args: &Args, kind: Kind, index: usize) -> Option<i64> {
    let frame = vm.frames.last()?;
    let function = frame.func.clone();
    if !super::uses_native_parameters(&function) {
        return Some(long(args, index, 0));
    }

    let count = args.len();
    let maximum = index + 1;
    if count == 0 || count > maximum {
        let limit = if count == 0 {
            "at least 1 argument".to_owned()
        } else {
            format!("at most {maximum} arguments")
        };
        vm.throw_error(
            "ArgumentCountError",
            format!(
                "{}() expects {limit}, {count} given",
                vm.current_function_name()
            ),
        );
        return None;
    }

    // The native Embed parser checks `other` before coercing the priority.
    if kind == Kind::Embed {
        let other = args.deref_value(0)?;
        if !matches!(&other, Zval::Obj(object) if object.ce().lcname.as_bytes() == b"evloop") {
            vm.arg_type_error(
                1,
                &format!("must be of type EvLoop, {} given", other.value_name()),
            );
            return None;
        }
    }

    let Some(value) = args.deref_value(index) else {
        return Some(0);
    };
    let strict = frame.flags & fflags::STRICT_CALLER != 0;
    vm.coerce_arg(
        &value,
        &crate::types::TypeDecl::simple(crate::types::mask::LONG),
        strict,
        true,
        &function,
        index + 1,
        None,
    )
    .and_then(|value| match value {
        Zval::Long(value) => Some(value),
        _ => None,
    })
}

fn watcher_factory(vm: &mut Vm, args: &Args, factory: Factory, kind: Kind) -> Zval {
    let index = kind.callback_index();
    let Some(priority) = factory_priority(vm, args, kind, index + 2) else {
        return Zval::Null;
    };
    let Some(mut settings) = settings(vm, args, kind, None) else {
        return Zval::Null;
    };
    let object = if factory == Factory::Constructor {
        let Some(object) = vm.this() else {
            return Zval::Null;
        };
        object
    } else {
        let class = vm
            .find_class_noload(kind.class())
            .expect("registered Ev watcher");
        vm.instantiate_raw(&class)
    };
    let event_loop = match factory {
        Factory::Loop => vm.this(),
        _ => get_default(vm),
    };
    let Some(event_loop) = event_loop else {
        return Zval::Null;
    };
    // php_ev_set_watcher resolves the callback before fetching the loop's
    // native state. An autoloader can reconstruct the PHP loop in between.
    let callback = args
        .deref_value(index)
        .and_then(|value| Callback::bind(vm, value));
    let Some(loop_handle) = event_loop.native::<LoopData, _>(|data| data.handle.clone()) else {
        fatal(vm, b"Loop is not initialized");
        return Zval::Null;
    };
    let Some(handle) = native::Watcher::new(loop_handle, kind as i32, &object) else {
        fatal(vm, b"Failed to allocate watcher");
        return Zval::Null;
    };
    // php_ev_periodic_object_ctor registers the event callback before
    // resolving the rescheduler. Either callable can invoke an error handler.
    if let Settings::Periodic(_, _, rescheduler) = &mut settings
        && let Some(value) = args.deref_value(2).filter(|value| !value.is_null())
    {
        *rescheduler = if vm.exception.is_some() || vm.bailout || vm.exiting || vm.abandoning {
            Reschedule::Preserve
        } else {
            Reschedule::bind(vm, value)
        };
    }
    handle.set_priority(priority as i32);
    let handle = Rc::new(handle);
    let mut replacement = Some(WatcherData {
        handle: handle.clone(),
        kind,
        destroying: false,
        path: RefCell::new(None),
        fd: RefCell::new(None),
        embed_target: (kind == Kind::Embed).then(|| Rc::new(RefCell::new(EmbedTarget::None))),
        rescheduler: RefCell::new(None),
        event_loop: event_loop.downgrade(),
        callback: RefCell::new(callback),
        properties: super::PropertyState::new(&object),
    });
    if factory == Factory::Constructor
        && let Some((previous, value)) = object.native::<WatcherData, _>(|existing| {
            let slot = super::data_slot(&object);
            let value = if existing.destroying {
                std::mem::replace(&mut object.props.borrow_mut()[slot], Zval::Undef)
            } else {
                object.props.borrow()[slot].clone()
            };
            let mut new = replacement.take().expect("new watcher data");
            new.properties = std::mem::take(&mut existing.properties);
            new.properties.releasing_data = None;
            let previous = std::mem::replace(existing, new);
            (previous, value)
        })
    {
        retain_registration(vm, previous, value);
    }
    if let Some(data) = replacement
        && object.attach_native(data).is_err()
    {
        return Zval::Null;
    }
    if let Some(other) = configure(vm, &object, &handle, settings) {
        replace_embed_target(vm, &object, &handle, other);
    }
    vm.write_property_scoped(
        &object,
        &ZStr::from("data"),
        args.deref_value(index + 1).unwrap_or(Zval::Null),
        None,
        false,
    );

    if factory != Factory::Stopped && !vm.bailout && vm.exception.is_none() {
        start(vm, &handle);
    }
    if factory == Factory::Constructor {
        Zval::Null
    } else {
        Zval::Obj(object)
    }
}

macro_rules! factories {
    ($($kind:ident => ($constructor:ident, $stopped:ident, $loop:ident)),* $(,)?) => {$(
        pub(super) fn $constructor(vm: &mut Vm, args: &mut Args) -> Zval {
            watcher_factory(vm, args, Factory::Constructor, Kind::$kind)
        }
        pub(super) fn $stopped(vm: &mut Vm, args: &mut Args) -> Zval {
            watcher_factory(vm, args, Factory::Stopped, Kind::$kind)
        }
        pub(super) fn $loop(vm: &mut Vm, args: &mut Args) -> Zval {
            watcher_factory(vm, args, Factory::Loop, Kind::$kind)
        }
    )*};
}

factories! {
    Io => (io_new, io_create_stopped, loop_io),
    Timer => (timer_new, timer_create_stopped, loop_timer),
    Periodic => (periodic_new, periodic_create_stopped, loop_periodic),
    Signal => (signal_new, signal_create_stopped, loop_signal),
    Child => (child_new, child_create_stopped, loop_child),
    Stat => (stat_new, stat_create_stopped, loop_stat),
    Idle => (idle_new, idle_create_stopped, loop_idle),
    Check => (check_new, check_create_stopped, loop_check),
    Prepare => (prepare_new, prepare_create_stopped, loop_prepare),
    Embed => (embed_new, embed_create_stopped, loop_embed),
    Fork => (fork_new, fork_create_stopped, loop_fork_watcher),
}

fn valid_interval(vm: &mut Vm, value: f64, message: &[u8]) -> bool {
    if value >= 0.0 {
        return true;
    }
    fatal(vm, message);
    false
}

fn watcher_for_call(vm: &mut Vm) -> Option<Rc<native::Watcher>> {
    let object = vm.this()?;
    let handle = object.native::<WatcherData, _>(|data| data.handle.clone());
    if handle.is_none() {
        fatal(vm, b"Watcher is not initialized");
    }
    handle
}

fn attached_watcher_for_call(vm: &mut Vm) -> Option<Rc<native::Watcher>> {
    watcher_for_call(vm).filter(|handle| !handle.event_loop.owner_destroyed())
}

pub(super) fn watcher_set(vm: &mut Vm, args: &mut Args) -> Zval {
    let Some(object) = vm.this() else {
        return Zval::Null;
    };
    let Some((kind, handle)) =
        object.native::<WatcherData, _>(|data| (data.kind, data.handle.clone()))
    else {
        return Zval::Null;
    };
    if let Some(settings) = settings(vm, args, kind, Some(&object)) {
        // EvIo::set fetches the watcher after casting the stream. A user
        // wrapper can reconstruct the watcher during that cast.
        let handle = if kind == Kind::Io {
            let Some(handle) = object.native::<WatcherData, _>(|data| data.handle.clone()) else {
                return Zval::Null;
            };
            handle
        } else {
            handle
        };
        let active = handle.active() != 0;
        if active {
            handle.stop_if_attached();
        }
        let other = configure(vm, &object, &handle, settings);
        if active && !vm.bailout {
            start(vm, &handle);
        }
        if let Some(other) = other {
            // PECL restarts the native watcher before releasing the old loop.
            replace_embed_target(vm, &object, &handle, other);
        }
    }
    Zval::Null
}

pub(super) fn timer_again(vm: &mut Vm, _: &mut Args) -> Zval {
    if let Some(handle) = watcher_for_call(vm)
        && valid_interval(vm, handle.repeat(), b"w->repeat value must be >= 0.")
        && !handle.event_loop.owner_destroyed()
    {
        handle.again_timer();
    }
    Zval::Null
}

pub(super) fn periodic_again(vm: &mut Vm, _: &mut Args) -> Zval {
    if let Some(handle) = attached_watcher_for_call(vm) {
        native::with_callbacks(vm, || handle.again_periodic());
    }
    Zval::Null
}

pub(super) fn periodic_at(vm: &mut Vm, _: &mut Args) -> Zval {
    watcher_for_call(vm).map_or(Zval::Null, |handle| Zval::Double(handle.at()))
}

pub(super) fn embed_sweep(vm: &mut Vm, _: &mut Args) -> Zval {
    if let Some(handle) = attached_watcher_for_call(vm) {
        native::with_callbacks(vm, || handle.sweep());
    }
    Zval::Null
}

const STAT_NAMES: &[&[u8]] = &[
    b"dev", b"ino", b"mode", b"nlink", b"uid", b"gid", b"rdev", b"size", b"atime", b"mtime",
    b"ctime", b"blksize", b"blocks",
];
const STAT_ORDER: &[usize] = &[0, 1, 2, 3, 4, 7, 5, 6, 11, 12, 8, 9, 10];

fn stat_result(vm: &mut Vm, previous: bool) -> Zval {
    let Some(handle) = watcher_for_call(vm) else {
        return Zval::Bool(false);
    };
    let Some(values) = handle.stat(previous) else {
        return Zval::Bool(false);
    };
    let mut array = crate::array::ZArray::new();
    for &index in STAT_ORDER {
        array.set(
            crate::array::Key::from_bytes(STAT_NAMES[index]),
            Zval::Long(values[index]),
        );
    }
    Zval::arr(array)
}

pub(super) fn stat_attr(vm: &mut Vm, _: &mut Args) -> Zval {
    stat_result(vm, false)
}

pub(super) fn stat_prev(vm: &mut Vm, _: &mut Args) -> Zval {
    stat_result(vm, true)
}

pub(super) fn stat_refresh(vm: &mut Vm, _: &mut Args) -> Zval {
    let Some(handle) = watcher_for_call(vm) else {
        return Zval::Bool(false);
    };
    handle.stat_update();
    Zval::Bool(handle.stat(false).is_some())
}

pub(super) fn watcher_start(vm: &mut Vm, _: &mut Args) -> Zval {
    if let Some(handle) = watcher_for_call(vm) {
        start(vm, &handle);
    }
    Zval::Null
}

pub(super) fn watcher_stop(vm: &mut Vm, _: &mut Args) -> Zval {
    if let Some(handle) = watcher_for_call(vm) {
        handle.stop_if_attached();
    }
    Zval::Null
}

pub(super) fn watcher_clear(vm: &mut Vm, _: &mut Args) -> Zval {
    watcher_for_call(vm).map_or(Zval::Null, |handle| {
        let events = if handle.event_loop.owner_destroyed() {
            0
        } else {
            handle.clear()
        };
        Zval::Long(i64::from(events))
    })
}

pub(super) fn watcher_invoke(vm: &mut Vm, args: &mut Args) -> Zval {
    if let Some(handle) = attached_watcher_for_call(vm) {
        let events = long(args, 0, 0) as i32;
        native::with_callbacks(vm, || handle.invoke(events));
    }
    Zval::Null
}

pub(super) fn watcher_feed(vm: &mut Vm, args: &mut Args) -> Zval {
    if let Some(handle) = attached_watcher_for_call(vm) {
        handle.feed(long(args, 0, 0) as i32);
    }
    Zval::Null
}

pub(super) fn watcher_get_loop(vm: &mut Vm, _: &mut Args) -> Zval {
    vm.this()
        .and_then(|object| {
            object.native::<WatcherData, _>(|data| {
                if data.handle.event_loop.owner_destroyed() {
                    None
                } else {
                    data.event_loop.upgrade()
                }
            })
        })
        .flatten()
        .map_or(Zval::Null, |object| Zval::Obj(ZObj::from_rc(object)))
}

pub(super) fn watcher_keepalive(vm: &mut Vm, args: &mut Args) -> Zval {
    let enabled = !matches!(args.deref_value(0), Some(Zval::Bool(false)));
    watcher_for_call(vm).map_or(Zval::Null, |handle| {
        Zval::Bool(
            handle.keepalive(
                i32::from(enabled),
                i32::from(!handle.event_loop.owner_destroyed()),
            ) != 0,
        )
    })
}

pub(super) fn watcher_set_callback(vm: &mut Vm, args: &mut Args) -> Zval {
    if let Some(object) = vm.this()
        && let Some(handle) = object.native::<WatcherData, _>(|data| data.handle.clone())
        && let Some(callback) = args
            .deref_value(0)
            .and_then(|value| Callback::bind(vm, value))
    {
        replace_registration_callback(vm, &object, &handle, |data| &data.callback, Some(callback));
    }
    Zval::Null
}

fn fd_stream(vm: &mut Vm, fd: WatcherFd) -> Zval {
    let (position, seekable) = fd.stream_position();
    let opened = super::super::streams::Opened::new(
        StreamData::EvFd {
            fd,
            seekable,
            read_unbuffered: false,
            stdio: Default::default(),
        },
        None,
        WatcherFd::STREAM_TYPE,
        WatcherFd::STREAM_MODE,
    );
    let mut stream = opened.into_stream(vm, b"", true, true, "EvIo");
    stream.position = position;
    make_resource(vm, ResourceKind::Stream(stream))
}

pub(super) fn with_property_state<T>(
    object: &ZObj,
    use_state: impl FnOnce(&mut super::PropertyState) -> T,
) -> Option<T> {
    object.native::<WatcherData, _>(|data| use_state(&mut data.properties))
}

pub(super) fn property_names(object: &ZObj) -> Option<&'static [&'static [u8]]> {
    let kind = object.native::<WatcherData, _>(|data| data.kind)?;
    Some(specialized_properties(kind))
}

pub(super) fn registered_property_names(class: &str) -> Option<&'static [&'static [u8]]> {
    let kind = match class {
        "evio" => Kind::Io,
        "evtimer" => Kind::Timer,
        "evperiodic" => Kind::Periodic,
        "evsignal" => Kind::Signal,
        "evchild" => Kind::Child,
        "evstat" => Kind::Stat,
        "evembed" => Kind::Embed,
        "evwatcher" | "evidle" | "evprepare" | "evcheck" | "evfork" => return Some(&[]),
        _ => return None,
    };
    Some(specialized_properties(kind))
}

fn specialized_properties(kind: Kind) -> &'static [&'static [u8]] {
    match kind {
        Kind::Io => &[b"fd", b"events"],
        Kind::Timer => &[b"repeat", b"remaining"],
        Kind::Periodic => &[b"offset", b"interval"],
        Kind::Signal => &[b"signum"],
        Kind::Child => &[b"pid", b"rpid", b"rstatus"],
        Kind::Stat => &[b"path", b"interval"],
        Kind::Embed => &[b"other"],
        Kind::Idle | Kind::Prepare | Kind::Check | Kind::Fork => &[],
    }
}

pub(super) fn read_property(vm: &mut Vm, object: &ZObj, name: &[u8]) -> Option<Zval> {
    let (kind, handle) =
        object.native::<WatcherData, _>(|data| (data.kind, data.handle.clone()))?;
    Some(match (kind, name) {
        (_, b"is_active") => Zval::Bool(handle.active() != 0),
        (_, b"is_pending") => Zval::Bool(handle.pending() != 0),
        (_, b"priority") => Zval::Long(i64::from(handle.priority())),
        (Kind::Io, b"fd") => match object
            .native::<WatcherData, _>(|data| data.fd.borrow().clone())
            .flatten()
        {
            Some(fd) => fd_stream(vm, fd),
            None => Zval::Null,
        },
        (Kind::Io, b"events") => Zval::Long(i64::from(handle.events())),
        (Kind::Timer, b"repeat") => Zval::Double(handle.repeat()),
        (Kind::Timer, b"remaining") if handle.event_loop.owner_destroyed() => Zval::Double(0.0),
        (Kind::Timer, b"remaining") => Zval::Double(handle.remaining()),
        (Kind::Periodic, b"offset") => Zval::Double(handle.offset()),
        (Kind::Periodic, b"interval") => Zval::Double(handle.interval()),
        (Kind::Signal, b"signum") => Zval::Long(i64::from(handle.signal())),
        (Kind::Child, b"pid") => Zval::Long(i64::from(handle.pid())),
        (Kind::Child, b"rpid") => Zval::Long(i64::from(handle.rpid())),
        (Kind::Child, b"rstatus") => Zval::Long(i64::from(handle.rstatus())),
        (Kind::Stat, b"interval") => Zval::Double(handle.stat_interval()),
        (Kind::Stat, b"path") => object
            .native::<WatcherData, _>(|data| data.path.borrow().clone())
            .flatten()
            .map_or(Zval::Null, Zval::Str),
        (Kind::Embed, b"other") => object
            .native::<WatcherData, _>(|data| data.embed_target.as_ref()?.borrow().object())
            .flatten()
            .map_or(Zval::Null, Zval::Obj),
        _ => return None,
    })
}

pub(super) fn write_property(vm: &mut Vm, object: &ZObj, name: &[u8], value: &Zval) -> Option<()> {
    let (kind, handle) =
        object.native::<WatcherData, _>(|data| (data.kind, data.handle.clone()))?;
    match (kind, name) {
        (Kind::Timer, b"repeat") => {
            let repeat = super::property_double(value);
            if valid_interval(vm, repeat, b"repeat value must be >= 0.") {
                handle.set_repeat(repeat);
            }
        }
        (Kind::Periodic, b"offset") => handle.set_offset(super::property_double(value)),
        (Kind::Periodic, b"interval") => {
            let interval = super::property_double(value);
            if valid_interval(vm, interval, b"interval value must be >= 0.") {
                handle.set_interval(interval);
            }
        }
        (_, b"priority") => {
            let active = handle.active() != 0;
            if active {
                warning(
                    vm,
                    b"Modifying active watcher. Restarting the watcher internally.",
                );
            }
            let priority = match value {
                // PECL reads the signed integer payload directly, including
                // the bits of doubles and addresses in refcounted zvals.
                Zval::Long(value) => *value,
                Zval::Double(value) => value.to_bits() as i64,
                Zval::Str(value) => value.buffer_identity() as isize as i64,
                Zval::Arr(value) => ArrayHandle::as_ptr(value) as isize as i64,
                Zval::Obj(value) => value.as_ptr() as isize as i64,
                Zval::Resource(value) => Rc::as_ptr(value) as isize as i64,
                _ => 0,
            };
            let range_warning = if priority < i64::from(i32::MIN) {
                Some(b"Priority value must be bigger than INT_MIN".as_slice())
            } else if priority > i64::from(i32::MAX) {
                Some(b"Priority value must not exceed INT_MAX".as_slice())
            } else {
                None
            };
            if let Some(message) = range_warning {
                warning(vm, message);
            } else {
                if active {
                    handle.stop_if_attached();
                }
                if handle.pending() != 0 {
                    warning(vm, b"Can't set priority: the watcher is pending");
                } else {
                    handle.set_priority(priority as i32);
                }
                if active {
                    start(vm, &handle);
                }
            }
        }
        (_, b"is_active" | b"is_pending") => super::read_only(vm),
        _ if super::has_native_property(object, name) => super::read_only(vm),
        _ => return None,
    }
    Some(())
}
