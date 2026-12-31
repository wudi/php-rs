//! PHP's Ev API backed by the libev shipped with PECL Ev.

mod declarations;
pub(crate) mod fd;
mod native;
mod watcher;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::args::Arguments as Args;
use crate::array::{ArrayHandle, FastHashMap, Key, WeakArray, ZArray};
use crate::builtins::BuiltinClass;
use crate::builtins::extensions::{Dependency, DependencyKind, ExtensionDefinition};
use crate::extension::{ClassDefinition, RequestState};
use crate::object::{Extra, NativeData, WeakZObj, ZObj, ZObject};
use crate::vm::{E, Vm, fflags};
use crate::zval::{IndirectProperty, ZStr, Zval};
use watcher::*;

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("ev")
    .with_info(|_, m| {
        crate::builtins::ext_kit::info_rows(&[
            ("Ev support", "enabled"),
            ("Debug support", "disabled"),
            ("Version", m.version()),
        ])
    })
    .with_version(|| "1.3.1")
    .with_dependencies(&[Dependency {
        name: "sockets",
        kind: DependencyKind::Optional,
    }])
    .with_classes(declarations::CLASSES)
    .with_method_arguments(&crate::builtins::extensions::MethodArguments {
        flags: argument_flags,
        arity: None,
        argument_type: None,
    });

fn argument_flags(class: &[u8], method: &[u8]) -> u32 {
    use crate::func::call_policy::{KEEP_SOURCE_SCALARS, OWN_PARSING, PATH_FIRST};
    let mut flags = KEEP_SOURCE_SCALARS;
    if native_parameters(class, method) {
        flags |= OWN_PARSING;
    }
    if has_path_argument(class, method) {
        flags |= PATH_FIRST;
    }
    flags
}

/// These PECL methods use their own parameter handling to match the PHP API.
fn uses_native_parameters(func: &crate::func::Func) -> bool {
    let Some(scope) = func.scope else {
        return false;
    };
    let class = crate::class::class_by_id(scope);
    native_parameters(class.lcname.as_bytes(), func.name.as_bytes())
}

fn native_parameters(class: &[u8], method: &[u8]) -> bool {
    match class {
        b"ev" => method.eq_ignore_ascii_case(b"feedSignalEvent"),
        b"evloop" => matches!(
            method,
            b"check"
                | b"prepare"
                | b"embed"
                | b"fork"
                | b"loopFork"
                | b"verify"
                | b"invokePending"
                | b"nowUpdate"
                | b"suspend"
                | b"resume"
                | b"backend"
                | b"now"
                | b"run"
                | b"stop"
        ),
        b"evembed" | b"evfork" => matches!(method, b"__construct" | b"createStopped"),
        _ => false,
    }
}

fn has_path_argument(class: &[u8], method: &[u8]) -> bool {
    match class {
        b"evstat" => matches!(method, b"__construct" | b"createStopped" | b"set"),
        b"evloop" => method == b"stat",
        _ => false,
    }
}

struct LoopData {
    handle: Rc<native::Loop>,
    is_default: bool,
    io_interval: Cell<f64>,
    timeout_interval: Cell<f64>,
    properties: PropertyState,
}

impl NativeData for LoopData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        self.properties.trace(visit);
    }

    fn gc_trace(&self, visit: &mut dyn FnMut(&Zval)) {
        // PECL ev.c:php_ev_loop_get_gc exposes only the standard table.
        self.properties.gc_trace(visit);
    }

    fn destructor(&self) -> Option<crate::object::NativeDestructor> {
        Some(destroy_loop)
    }
}

fn destroy_loop(vm: &mut Vm, object: &ZObj) {
    // PECL ev.c:php_ev_loop_dtor detaches the watchers before releasing
    // loop data. The Rust handle keeps libev alive until the last watcher
    // has been freed, even though the PHP loop has been destroyed.
    if object
        .native::<LoopData, _>(|data| data.handle.destroy_owner())
        .is_some()
    {
        write_data(vm, object, Zval::Undef);
        vm.run_dtors_keep_exception();
    }
}

/// The engine stores native Ev data in the declared slot to make reference
/// writes addressable. PECL's get_gc handlers only expose the standard slot
/// or its materialized bucket, both of which are in PropertyState here.
pub(crate) fn gc_hidden_data_slot(object: &ZObject) -> Option<usize> {
    if !object.ce.builtin?.name.starts_with("ev") {
        return None;
    }
    let extra = object.extra.borrow();
    let Extra::Native(payload) = &*extra else {
        return None;
    };
    if payload.is::<LoopData>() || payload.is::<WatcherData>() {
        return object
            .ce
            .props
            .get(b"data" as &[u8])
            .map(|info| info.slot as usize);
    }
    None
}

fn long(args: &Args, index: usize, default: i64) -> i64 {
    match args.deref_value(index) {
        Some(Zval::Long(value)) => value,
        _ => default,
    }
}

fn double(args: &Args, index: usize) -> f64 {
    match args.deref_value(index) {
        Some(Zval::Double(value)) => value,
        Some(Zval::Long(value)) => value as f64,
        _ => 0.0,
    }
}

fn diagnostic(vm: &mut Vm, level: i64, message: &[u8]) {
    let origin = vm.current_function_name();
    let eval = vm.frames.last().is_some_and(|frame| {
        frame.flags & crate::vm::fflags::EVAL != 0
            || (vm.direct_mode && frame.flags & crate::vm::fflags::MAIN != 0)
    });
    if origin.is_empty() || (origin == "main" && eval) {
        vm.error_bytes(level, &[b"Unknown: ".as_slice(), message].concat());
    } else {
        vm.docref_message(level, &origin, message);
    }
}

fn fatal(vm: &mut Vm, message: &[u8]) {
    diagnostic(vm, E::ERROR, message);
}

fn attach_loop(vm: &mut Vm, object: &ZObj, args: &Args, is_default: bool) -> bool {
    let flags = if is_default {
        0
    } else {
        long(args, 0, 0) as u32
    };
    let Some(handle) = native::Loop::new(flags, is_default) else {
        fatal(
            vm,
            if is_default {
                b"Failed to instanciate default loop, bad $LIBEV_FLAGS in environment?"
            } else {
                b"Failed to instanciate loop, bad backend, or bad $LIBEV_FLAGS in environment?"
            },
        );
        return false;
    };

    let data = if is_default {
        Zval::Null
    } else {
        args.deref_value(1).unwrap_or(Zval::Null)
    };
    let mut replacement = Some(LoopData {
        handle: Rc::new(handle),
        is_default,
        io_interval: Cell::new(if is_default { 0.0 } else { double(args, 2) }),
        timeout_interval: Cell::new(if is_default { 0.0 } else { double(args, 3) }),
        properties: PropertyState::new(object),
    });
    // An explicit second constructor call replaces the loop on the same PHP
    // object. Existing watchers still own the native loop they registered with.
    let previous = object.native::<LoopData, _>(|existing| {
        let mut new = replacement.take().expect("new loop data");
        new.properties = std::mem::take(&mut existing.properties);
        new.properties.releasing_data = None;
        std::mem::replace(existing, new)
    });
    if let Some(replacement) = replacement
        && object.attach_native(replacement).is_err()
    {
        return false;
    }
    if let Some(previous) = previous
        && let Ok(request) = vm.extension_state(b"ev")
        && let Some(state) = State::for_request(&request)
    {
        // PECL replaces the loop pointer without releasing the old loop or
        // its data. Existing watchers still refer to that registration.
        let previous_data = object.props.borrow()[data_slot(object)].clone();
        let _ = request.retain(previous_data);
        state.retired_loops.borrow_mut().push(previous.handle);
    }

    // The constructor initializes fresh data storage, including when PHP
    // still holds a reference to the previous constructor's data.
    replace_data(object, data);
    true
}

#[derive(Default)]
struct State {
    default_loop: Cell<Option<crate::extension::RetainedValue>>,
    retired_loops: RefCell<Vec<Rc<native::Loop>>>,
    retired_watchers: RefCell<watcher::RetiredWatchers>,
}

impl State {
    fn for_request(request: &RequestState) -> Option<Rc<Self>> {
        match request.data().ok()? {
            Some(state) => Some(state),
            None => request.initialize(Self::default()).ok(),
        }
    }
}

fn get_default(vm: &mut Vm) -> Option<ZObj> {
    let request = vm.extension_state(b"ev").ok()?;
    let state = State::for_request(&request)?;
    if let Some(root) = state.default_loop.get() {
        return match request.get(root).ok()? {
            Zval::Obj(object) => Some(object),
            _ => None,
        };
    }
    let class = vm.find_class_noload(b"evloop")?;
    let object = vm.instantiate_raw(&class);
    if !attach_loop(vm, &object, &Args::new(), true) {
        return None;
    }
    state
        .default_loop
        .set(Some(request.retain(Zval::Obj(object.clone())).ok()?));
    Some(object)
}

fn loop_new(vm: &mut Vm, args: &mut Args) -> Zval {
    if let Some(object) = vm.this() {
        attach_loop(vm, &object, args, false);
    }
    Zval::Null
}

fn default_loop(vm: &mut Vm, _: &mut Args) -> Zval {
    get_default(vm).map_or(Zval::Null, Zval::Obj)
}

fn loop_for_call(vm: &mut Vm) -> Option<Rc<native::Loop>> {
    let object = match vm.this() {
        Some(object) => object,
        None => get_default(vm)?,
    };
    let handle = object.native::<LoopData, _>(|data| data.handle.clone());
    if handle.is_none() {
        fatal(vm, b"Loop is not initialized");
    }
    handle
}

macro_rules! backend_query {
    ($($name:ident => $native:ident),* $(,)?) => {$(
        fn $name(_: &mut Vm, _: &mut Args) -> Zval {
            Zval::Long(i64::from(native::$native()))
        }
    )*};
}

backend_query! {
    supported_backends => phprs_ev_supported_backends,
    recommended_backends => phprs_ev_recommended_backends,
    embeddable_backends => phprs_ev_embeddable_backends,
}

fn sleep(_: &mut Vm, args: &mut Args) -> Zval {
    native::phprs_ev_sleep(double(args, 0));
    Zval::Null
}

fn time(_: &mut Vm, _: &mut Args) -> Zval {
    Zval::Double(native::phprs_ev_time())
}

fn checked_signal(vm: &mut Vm, signum: i64) -> Option<i32> {
    if (1..i64::from(native::phprs_ev_signal_limit())).contains(&signum) {
        Some(signum as i32)
    } else {
        fatal(vm, b"Invalid signal value");
        None
    }
}

fn feed_signal(vm: &mut Vm, args: &mut Args) -> Zval {
    if let Some(signum) = checked_signal(vm, long(args, 0, 0)) {
        native::phprs_ev_feed_signal(signum);
    }
    Zval::Null
}

fn parse_loop_long(vm: &mut Vm, args: &Args, default: Option<i64>) -> Option<i64> {
    if let Some(default) = default
        && args.is_empty()
    {
        return Some(default);
    }
    let count = args.len();
    if count != 1 {
        let limit = if default.is_some() {
            "at most"
        } else {
            "exactly"
        };
        vm.throw_error(
            "ArgumentCountError",
            format!(
                "{}() expects {limit} 1 argument, {count} given",
                vm.current_function_name()
            ),
        );
        return None;
    }
    let value = args.deref_value(0)?;
    let frame = vm.frames.last()?;
    let function = frame.func.clone();
    let strict = frame.flags & fflags::STRICT_CALLER != 0;
    let value = vm.coerce_arg(
        &value,
        &crate::types::TypeDecl::simple(crate::types::mask::LONG),
        strict,
        true,
        &function,
        1,
        None,
    )?;
    match value {
        Zval::Long(value) if !(vm.bailout || vm.exiting || vm.abandoning) => Some(value),
        _ => None,
    }
}

fn feed_signal_event(vm: &mut Vm, args: &mut Args) -> Zval {
    // PECL fetches the default loop before parsing. A coercion error handler
    // can replace it, but delivery still targets the loop selected here.
    if let Some(handle) = loop_for_call(vm)
        && let Some(signum) = parse_loop_long(vm, args, None)
        && let Some(signum) = checked_signal(vm, signum)
    {
        handle.feed_signal(signum);
    }
    Zval::Null
}

fn loop_flag(vm: &mut Vm, args: &Args, default: i64) -> Option<i32> {
    if vm.this().is_some() {
        parse_loop_long(vm, args, Some(default)).map(|value| value as i32)
    } else {
        // Static Ev::run() and Ev::stop() parse first. Ev::stop() advertises
        // 0 in reflection but uses BREAK_ONE when the argument is omitted.
        let passed = vm.frames.last().is_some_and(|frame| frame.num_args != 0);
        Some(if passed {
            long(args, 0, default)
        } else {
            default
        } as i32)
    }
}

fn run(vm: &mut Vm, args: &mut Args) -> Zval {
    if let Some(handle) = loop_for_call(vm)
        && let Some(flags) = loop_flag(vm, args, 0)
    {
        native::with_callbacks(vm, || handle.run(flags));
    }
    Zval::Null
}

fn stop(vm: &mut Vm, args: &mut Args) -> Zval {
    if let Some(handle) = loop_for_call(vm)
        && let Some(how) = loop_flag(vm, args, 1)
    {
        handle.stop(how);
    }
    Zval::Null
}

fn loop_without_arguments(vm: &mut Vm, args: &Args) -> Option<Rc<native::Loop>> {
    let handle = loop_for_call(vm)?;
    if args.is_empty() {
        Some(handle)
    } else {
        let count = args.len();
        vm.throw_error(
            "ArgumentCountError",
            format!(
                "{}() expects exactly 0 arguments, {count} given",
                vm.current_function_name()
            ),
        );
        None
    }
}

fn now(vm: &mut Vm, args: &mut Args) -> Zval {
    loop_without_arguments(vm, args).map_or(Zval::Null, |handle| Zval::Double(handle.now()))
}

macro_rules! loop_queries {
    ($($name:ident),* $(,)?) => {$(
        fn $name(vm: &mut Vm, args: &mut Args) -> Zval {
            loop_without_arguments(vm, args).map_or(Zval::Null, |handle| Zval::Long(i64::from(handle.$name())))
        }
    )*};
}

loop_queries!(iteration, depth, backend);

macro_rules! loop_actions {
    ($($name:ident => $method:ident),* $(,)?) => {$(
        fn $name(vm: &mut Vm, args: &mut Args) -> Zval {
            if let Some(handle) = loop_without_arguments(vm, args) {
                native::with_callbacks(vm, || handle.$method());
            }
            Zval::Null
        }
    )*};
}

loop_actions! {
    now_update => now_update,
    suspend => suspend,
    resume => resume,
    verify => verify,
    loop_fork => fork,
}

fn invoke_pending(vm: &mut Vm, args: &mut Args) -> Zval {
    if let Some(handle) = loop_without_arguments(vm, args) {
        native::with_callbacks(vm, || handle.invoke_pending());
    }
    Zval::Null
}

const LOOP_PROPERTIES: &[&[u8]] = &[
    b"data",
    b"backend",
    b"is_default_loop",
    b"iteration",
    b"pending",
    b"io_interval",
    b"timeout_interval",
    b"depth",
];
const WATCHER_PROPERTIES: &[&[u8]] = &[b"is_active", b"data", b"is_pending", b"priority"];

pub(crate) fn read_property(vm: &mut Vm, object: &ZObj, name: &[u8]) -> Option<Zval> {
    let builtin = object.ce().builtin?.name;
    if name == b"data"
        && let Some(value) = native_data(object)
    {
        return Some(if value.is_undef() {
            Zval::Null
        } else {
            value.deref()
        });
    }
    if has_native_property(object, name) && with_property_state(object, |_| ()).is_none() {
        return Some(Zval::Null);
    }
    if builtin == "evloop" {
        return object
            .native::<LoopData, _>(|data| match name {
                b"backend" => Some(Zval::Long(i64::from(data.handle.backend()))),
                b"is_default_loop" => Some(Zval::Bool(data.is_default)),
                b"iteration" => Some(Zval::Long(i64::from(data.handle.iteration()))),
                b"pending" => Some(Zval::Long(i64::from(data.handle.pending()))),
                b"io_interval" => Some(Zval::Double(data.io_interval.get())),
                b"timeout_interval" => Some(Zval::Double(data.timeout_interval.get())),
                b"depth" => Some(Zval::Long(i64::from(data.handle.depth()))),
                _ => None,
            })
            .flatten();
    }
    builtin
        .starts_with("ev")
        .then(|| watcher::read_property(vm, object, name))
        .flatten()
}

fn read_only(vm: &mut Vm) {
    fatal(vm, b"Cannot write property");
}

fn property_double(value: &Zval) -> f64 {
    match value {
        Zval::Double(value) => *value,
        // Ev's property handlers read the double payload directly.
        Zval::Long(value) => f64::from_bits(*value as u64),
        _ => 0.0,
    }
}

fn data_slot(object: &ZObj) -> usize {
    object.ce().props[b"data".as_slice()].slot as usize
}

fn replace_data(object: &ZObj, data: Zval) {
    let old = std::mem::replace(&mut object.props.borrow_mut()[data_slot(object)], data);
    drop(old);
}

#[derive(Clone)]
enum ReleasingData {
    Object(WeakZObj),
    Array(Rc<ReleasingArray>),
}

impl ReleasingData {
    fn ptr_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Object(a), Self::Object(b)) => WeakZObj::ptr_eq(a, b),
            (Self::Array(a), Self::Array(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    fn to_zval(&self) -> Option<Zval> {
        match self {
            Self::Object(weak) => weak.upgrade().map(|obj| Zval::Obj(ZObj::from_rc(obj))),
            Self::Array(array) => Some(Zval::Arr(ArrayHandle::new(array.materialize()))),
        }
    }

    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Self::Array(array) = self {
            array.trace(visit);
        }
    }
}

struct ReleasingArray {
    entries: RefCell<Vec<(Key, ReleasingSlot)>>,
}

impl ReleasingArray {
    fn from_table(table: &mut ZArray) -> Rc<Self> {
        let entries = table
            .take_entries()
            .into_iter()
            .map(|(key, value)| (key, ReleasingSlot::Live(value)))
            .collect();
        Rc::new(Self {
            entries: RefCell::new(entries),
        })
    }

    fn materialize(&self) -> ZArray {
        let entries = self.entries.borrow();
        let mut out = ZArray::with_capacity(entries.len());
        for (key, slot) in entries.iter() {
            if let Some(value) = slot.materialize() {
                out.set(key.clone(), value);
            }
        }
        out
    }

    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for (_, slot) in self.entries.borrow().iter() {
            match slot {
                ReleasingSlot::Live(val) | ReleasingSlot::Scalar(val) => visit(val),
                ReleasingSlot::Array(child) => child.trace(visit),
                ReleasingSlot::Object(_) | ReleasingSlot::SharedArray(_) | ReleasingSlot::Gone => {}
            }
        }
    }

    fn clear(&self) {
        let old = std::mem::take(&mut *self.entries.borrow_mut());
        drop(old);
    }
}

enum ReleasingSlot {
    Live(Zval),
    Object(WeakZObj),
    Array(Rc<ReleasingArray>),
    SharedArray(WeakArray),
    Scalar(Zval),
    Gone,
}

impl ReleasingSlot {
    fn materialize(&self) -> Option<Zval> {
        match self {
            Self::Live(val) | Self::Scalar(val) => Some(val.clone()),
            Self::Object(weak) => weak.upgrade().map(|obj| Zval::Obj(ZObj::from_rc(obj))),
            Self::Array(array) => Some(Zval::Arr(ArrayHandle::new(array.materialize()))),
            Self::SharedArray(weak) => weak.upgrade().map(Zval::Arr),
            Self::Gone => None,
        }
    }
}

enum ReleasingWork {
    Object(ZObj),
    Array(Rc<ReleasingArray>),
}

fn is_dtor_free_scalar(value: &Zval) -> bool {
    matches!(
        value,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
    )
}

fn releasing_slot_for_dropped(value: &Zval) -> ReleasingSlot {
    match value {
        Zval::Obj(obj) => ReleasingSlot::Object(obj.downgrade()),
        Zval::Arr(arr) => ReleasingSlot::SharedArray(ArrayHandle::downgrade(arr)),
        scalar if is_dtor_free_scalar(scalar) => ReleasingSlot::Scalar(scalar.clone()),
        _ => ReleasingSlot::Gone,
    }
}

fn value_may_trigger_dtor(value: &Zval, depth: usize) -> bool {
    match value {
        Zval::Obj(_) => true,
        Zval::Ref(r) => {
            r.refcount() == 1
                && (depth >= 64 || value_may_trigger_dtor(&r.0.val.borrow(), depth + 1))
        }
        Zval::Arr(arr) => ArrayHandle::strong_count(arr) == 1 && array_may_trigger_dtor(arr, depth),
        _ => false,
    }
}

fn array_may_trigger_dtor(arr: &ArrayHandle, depth: usize) -> bool {
    if depth >= 64 {
        return false;
    }
    let mut found = false;
    arr.for_each_entry(|_, value| {
        if !found && value_may_trigger_dtor(value, depth + 1) {
            found = true;
        }
    });
    found
}

fn destroy_releasing_array(vm: &mut Vm, node: &Rc<ReleasingArray>) {
    let len = node.entries.borrow().len();
    for idx in 0..len {
        let value = {
            let mut entries = node.entries.borrow_mut();
            match std::mem::replace(&mut entries[idx].1, ReleasingSlot::Gone) {
                ReleasingSlot::Live(val) => val,
                other => {
                    entries[idx].1 = other;
                    continue;
                }
            }
        };
        destroy_releasing_slot(vm, node, idx, value);
    }
}

fn destroy_releasing_slot(vm: &mut Vm, node: &Rc<ReleasingArray>, idx: usize, value: Zval) {
    let value = match value {
        Zval::Ref(r) if r.refcount() == 1 => {
            let inner = std::mem::replace(&mut *r.0.val.borrow_mut(), Zval::Undef);
            drop(r);
            inner
        }
        Zval::Ref(r) => {
            let slot = releasing_slot_for_dropped(&r.0.val.borrow());
            node.entries.borrow_mut()[idx].1 = slot;
            drop(r);
            return;
        }
        other => other,
    };

    match value {
        Zval::Obj(obj) => {
            node.entries.borrow_mut()[idx].1 = ReleasingSlot::Object(obj.downgrade());
            drop(obj);
            vm.run_dtors_keep_exception();
        }
        Zval::Arr(arr) => {
            if ArrayHandle::strong_count(&arr) == 1 && array_may_trigger_dtor(&arr, 0) {
                match ArrayHandle::try_unwrap(arr) {
                    Ok(mut table) => {
                        let child = ReleasingArray::from_table(&mut table);
                        node.entries.borrow_mut()[idx].1 = ReleasingSlot::Array(Rc::clone(&child));
                        destroy_releasing_array(vm, &child);
                        child.clear();
                        return;
                    }
                    Err(arr) => {
                        node.entries.borrow_mut()[idx].1 =
                            ReleasingSlot::SharedArray(ArrayHandle::downgrade(&arr));
                        drop(arr);
                        return;
                    }
                }
            }
            node.entries.borrow_mut()[idx].1 =
                ReleasingSlot::SharedArray(ArrayHandle::downgrade(&arr));
            drop(arr);
        }
        scalar if is_dtor_free_scalar(&scalar) => {
            node.entries.borrow_mut()[idx].1 = ReleasingSlot::Scalar(scalar);
        }
        other => {
            drop(other);
            vm.run_dtors_keep_exception();
        }
    }
}

fn write_data(vm: &mut Vm, object: &ZObj, data: Zval) {
    let old = std::mem::replace(
        &mut object.props.borrow_mut()[data_slot(object)],
        Zval::Undef,
    );
    let old = match old {
        Zval::Ref(r) if r.refcount() == 1 => {
            let inner = std::mem::replace(&mut *r.0.val.borrow_mut(), Zval::Undef);
            drop(r);
            inner
        }
        other => other,
    };
    let (releasing, work) = match old {
        Zval::Obj(obj) => (
            ReleasingData::Object(obj.downgrade()),
            ReleasingWork::Object(obj),
        ),
        Zval::Arr(arr)
            if ArrayHandle::strong_count(&arr) == 1 && array_may_trigger_dtor(&arr, 0) =>
        {
            match ArrayHandle::try_unwrap(arr) {
                Ok(mut table) => {
                    let array = ReleasingArray::from_table(&mut table);
                    (
                        ReleasingData::Array(Rc::clone(&array)),
                        ReleasingWork::Array(array),
                    )
                }
                Err(arr) => {
                    replace_data(object, data);
                    drop(arr);
                    return;
                }
            }
        }
        other => {
            replace_data(object, data);
            drop(other);
            return;
        }
    };

    // PECL destroys the old zval before writing the new one. Keep the old
    // value readable from destructors without keeping releasing objects alive.
    let previous = with_property_state(object, |state| {
        state.releasing_data.replace(releasing.clone())
    })
    .flatten();
    let cleanup = watcher::cleanup_registration(object);
    match work {
        ReleasingWork::Object(obj) => {
            drop(obj);
            vm.run_dtors_keep_exception();
        }
        ReleasingWork::Array(array) => {
            destroy_releasing_array(vm, &array);
            array.clear();
        }
    }

    let current = with_property_state(object, |state| {
        let current = state
            .releasing_data
            .as_ref()
            .is_some_and(|value| value.ptr_eq(&releasing));
        if current {
            state.releasing_data = previous;
        }
        current
    });
    if current == Some(true) {
        replace_data(object, data);
    } else if !data.is_undef()
        && !cleanup.is_some_and(|context| watcher::write_displaced_cleanup_data(vm, context, &data))
        && let Ok(request) = vm.extension_state(b"ev")
    {
        // A constructor invoked by the destructor retired the original slot.
        let _ = request.retain(data);
    }
}

pub(super) fn preserves_data_on_unset(object: &ZObj, name: &[u8]) -> bool {
    if name != b"data"
        || object
            .ce()
            .props
            .get(name)
            .is_some_and(|info| info.has_hooks())
    {
        return false;
    }
    let old = with_property_state(object, |state| {
        std::mem::replace(&mut state.standard_data, Zval::Undef)
    });
    old.is_some()
}

pub(crate) fn has_native_property(object: &ZObj, name: &[u8]) -> bool {
    let Some(builtin) = object.ce().builtin else {
        return false;
    };
    if builtin.name == "evloop" {
        return LOOP_PROPERTIES.contains(&name);
    }
    // PECL assigns the property handlers from the watcher object's class.
    watcher::registered_property_names(builtin.name)
        .is_some_and(|names| names.contains(&name) || WATCHER_PROPERTIES.contains(&name))
}

pub(super) fn isset_property(vm: &mut Vm, object: &ZObj, name: &[u8], empty: bool) -> Option<bool> {
    let value = (name == b"data")
        .then(|| native_data(object))
        .flatten()
        .or_else(|| read_property(vm, object, name))?;
    Some(if empty {
        !vm.is_true(&value)
    } else {
        !value.is_null()
    })
}

pub(super) fn write_property(
    vm: &mut Vm,
    object: &ZObj,
    name: &[u8],
    value: &Zval,
) -> Option<Option<Zval>> {
    let builtin = object.ce().builtin?.name;
    if !builtin.starts_with("ev") {
        return None;
    }
    if has_native_property(object, name) && with_property_state(object, |_| ()).is_none() {
        let writable = matches!(
            (builtin, name),
            (_, b"data" | b"priority")
                | ("evloop", b"io_interval" | b"timeout_interval")
                | ("evtimer", b"repeat")
                | ("evperiodic", b"offset" | b"interval")
        );
        if !writable {
            read_only(vm);
        }
        return Some(Some(value.clone()));
    }
    let handled = match name {
        b"data" if with_property_state(object, |_| ()).is_some() => {
            write_data(vm, object, value.clone());
            Some(())
        }
        b"io_interval" => {
            object.native::<LoopData, _>(|data| data.io_interval.set(property_double(value)))
        }
        b"timeout_interval" => {
            object.native::<LoopData, _>(|data| data.timeout_interval.set(property_double(value)))
        }
        b"backend" | b"is_default_loop" | b"iteration" | b"pending" | b"depth"
            if object.ce().lcname.as_bytes() == b"evloop" =>
        {
            read_only(vm);
            Some(())
        }
        _ => watcher::write_property(vm, object, name, value),
    };
    handled.map(|_| Some(value.clone()))
}

fn property_groups(object: &ZObj, debug: bool) -> Option<[&'static [&'static [u8]]; 2]> {
    let builtin = object.ce().builtin?.name;
    if !builtin.starts_with("ev") {
        return None;
    }
    if builtin == "evloop" {
        return with_property_state(object, |_| [LOOP_PROPERTIES, &[]]);
    }
    let specialized = watcher::property_names(object)?;
    Some(if debug {
        [specialized, WATCHER_PROPERTIES]
    } else {
        [WATCHER_PROPERTIES, specialized]
    })
}

/// PECL's get_properties replaces the native fields in the standard hash
/// table. That table stays available to object comparison after enumeration.
#[derive(Default)]
struct PropertyState {
    table: Option<Rc<ZArray>>,
    // The declared PHP slot is separate from the live native data value.
    standard_data: Zval,
    releasing_data: Option<ReleasingData>,
    walks: Vec<Weak<RefCell<WalkPropertySlots>>>,
}

impl PropertyState {
    fn new(object: &ZObj) -> Self {
        let standard_data = object
            .ce()
            .props
            .get(b"data" as &[u8])
            .filter(|info| !info.is_virtual())
            .map_or(Zval::Undef, |info| {
                object.props.borrow()[info.slot as usize].clone()
            });
        Self {
            table: None,
            standard_data,
            releasing_data: None,
            walks: Vec::new(),
        }
    }

    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        visit(&self.standard_data);
        if let Some(table) = &self.table {
            table.for_each_entry(|_, value| visit(value));
        }
        if let Some(releasing) = &self.releasing_data {
            releasing.trace(visit);
        }
    }

    fn gc_trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Some(table) = &self.table {
            table.for_each_entry(|_, value| visit(value));
        } else {
            visit(&self.standard_data);
        }
        if let Some(releasing) = &self.releasing_data {
            releasing.trace(visit);
        }
    }

    fn comparison(&self) -> PropertyView {
        PropertyView {
            table: self.table.clone(),
            data: self.standard_data.clone(),
        }
    }
}

fn with_property_state<T>(
    object: &ZObj,
    use_state: impl FnOnce(&mut PropertyState) -> T,
) -> Option<T> {
    match object.ce().builtin?.name {
        "evloop" => object.native::<LoopData, _>(|data| use_state(&mut data.properties)),
        name if name.starts_with("ev") => watcher::with_property_state(object, use_state),
        _ => None,
    }
}

pub(crate) type PropertyWalk = Rc<RefCell<WalkPropertySlots>>;

/// Physical order of the object table seen by a property iterator.
/// A removed dynamic bucket stays empty when PHP inserts the same key again.
#[derive(Default)]
pub(crate) struct WalkPropertySlots {
    slots: Vec<Option<Key>>,
    positions: FastHashMap<Key, usize>,
    declared: usize,
    hooked_pos: Option<usize>,
    hooked_advance: bool,
}

impl WalkPropertySlots {
    fn append(&mut self, key: &Key) {
        if let std::collections::hash_map::Entry::Vacant(entry) = self.positions.entry(key.clone())
        {
            entry.insert(self.slots.len());
            self.slots.push(Some(key.clone()));
        }
    }

    fn remove_dynamic(&mut self, object: &ZObj, key: &Key) {
        if self.hooked_pos.is_some()
            && let Some(properties) = object.dyn_props.borrow().as_ref()
        {
            // A callback can insert a property before deleting its current
            // bucket. That insertion must prevent a trim at the old tail.
            for (key, _) in properties.iter() {
                self.append(&key);
            }
        }
        if let Some(&position) = self.positions.get(key)
            && position >= self.declared
        {
            self.slots[position] = None;
            self.positions.remove(key);
            if let Some(pos) = &mut self.hooked_pos {
                while self.slots.last().is_some_and(Option::is_none) {
                    self.slots.pop();
                }
                *pos = (*pos).min(self.slots.len());
            }
        }
    }

    fn sync(&mut self, properties: &ZArray) {
        self.positions.retain(|key, position| {
            let present = *position < self.declared || properties.contains_key(key);
            if !present {
                self.slots[*position] = None;
            }
            present
        });
        for (key, _) in properties.iter() {
            self.append(&key);
        }
    }

    pub(crate) fn next_slot(&mut self, properties: &ZArray, pos: usize) -> Option<(Key, usize)> {
        self.sync(properties);
        self.slots
            .iter()
            .enumerate()
            .skip(pos)
            .find_map(|(pos, key)| key.as_ref().map(|key| (key.clone(), pos)))
    }

    pub(crate) fn start_hooked(&mut self, object: &ZObj, native: &ZArray, properties: &ZArray) {
        self.sync(properties);
        // zho_find_dynamic_prop_offset skips the leading indirect buckets.
        self.hooked_pos = Some(
            self.slots[..self.declared]
                .iter()
                .flatten()
                .take_while(|key| !native.contains_key(key) && !object.frozen_prop(key))
                .count(),
        );
    }

    pub(crate) fn next_hooked_slot(&mut self, properties: &ZArray) -> Option<Key> {
        // zho_it_move_forward advances after the body, from the position
        // that hash-table deletion may have clamped in the meantime.
        let pos = self.hooked_pos? + usize::from(self.hooked_advance);
        let (key, position) = self.next_slot(properties, pos)?;
        self.hooked_pos = Some(position);
        self.hooked_advance = true;
        Some(key)
    }
}

pub(crate) fn observe_property_walk(object: &ZObj) -> Option<PropertyWalk> {
    with_property_state(object, |state| {
        let mut slots = WalkPropertySlots::default();
        for info in object.ce().slots.iter().filter(|info| !info.is_virtual()) {
            slots.append(&Key::Str(crate::vm::objects::mangle_prop_name(info)));
        }
        slots.declared = slots.slots.len();
        let slots = Rc::new(RefCell::new(slots));
        state.walks.retain(|walk| walk.strong_count() != 0);
        state.walks.push(Rc::downgrade(&slots));
        slots
    })
}

pub(crate) fn notify_dynamic_property_removed(object: &ZObj, name: &ZStr) {
    with_property_state(object, |state| {
        if state.walks.is_empty() {
            return;
        }
        let key = Key::Str(name.clone());
        state.walks.retain(|walk| {
            let Some(slots) = walk.upgrade() else {
                return false;
            };
            slots.borrow_mut().remove_dynamic(object, &key);
            true
        });
    });
}

pub(crate) fn declared_data(object: &ZObj, by_ref: bool) -> Option<Zval> {
    with_property_state(object, |state| {
        let value = &mut state.standard_data;
        if by_ref && !value.is_undef() {
            Zval::Ref(crate::vm::make_ref(value))
        } else {
            value.deref()
        }
    })
}

pub(crate) fn native_data(object: &ZObj) -> Option<Zval> {
    with_property_state(object, |state| {
        let value = object.props.borrow()[data_slot(object)].clone();
        if value.is_undef()
            && let Some(releasing) = state
                .releasing_data
                .as_ref()
                .and_then(ReleasingData::to_zval)
        {
            return releasing;
        }
        value
    })
}

pub(crate) fn hooked_data_slot(object: &ZObj, name: &[u8]) -> Option<usize> {
    if name == b"data"
        && object
            .ce()
            .props
            .get(name)
            .is_some_and(|info| info.has_hooks())
    {
        with_property_state(object, |_| ())?;
        return Some(data_slot(object));
    }
    None
}

pub(crate) fn cached_properties(object: &ZObj) -> Option<Rc<ZArray>> {
    with_property_state(object, |state| state.table.clone()).flatten()
}

pub(crate) fn cached_iteration_value(
    object: &ZObj,
    name: &ZStr,
    by_ref: bool,
    indirect_slot: Option<u32>,
) -> Option<Zval> {
    with_property_state(object, |state| {
        let table = state.table.as_mut()?;
        let indirect = || indirect_slot.map(|slot| IndirectProperty::value(object, slot));
        if by_ref {
            let table = Rc::make_mut(table);
            if let Some(value) =
                table.update_str(name, |value| Zval::Ref(crate::vm::make_ref(value)))
            {
                return Some(value);
            }
            let mut value = indirect()?;
            let reference = crate::vm::make_ref(&mut value);
            table.set(Key::Str(name.clone()), value);
            Some(Zval::Ref(reference))
        } else {
            table.query_str(name, Zval::deref).or_else(indirect)
        }
    })
    .flatten()
}

pub(super) fn computed_properties(vm: &mut Vm, object: &ZObj) -> Option<Rc<ZArray>> {
    materialize_properties(vm, object, false)
}

pub(crate) fn iteration_properties(vm: &mut Vm, object: &ZObj, by_ref: bool) -> Option<Rc<ZArray>> {
    materialize_properties(vm, object, by_ref)
}

fn materialize_properties(vm: &mut Vm, object: &ZObj, by_ref: bool) -> Option<Rc<ZArray>> {
    let names = property_groups(object, false)?;
    let mut values = ZArray::new();
    fill_properties(vm, object, names, &mut values);
    if let Some(cached) = cached_properties(object) {
        // By-reference iteration can turn an indirect bucket into a direct
        // reference. A later native refresh only replaces the native keys.
        for (key, value) in cached.iter() {
            if !values.contains_key(&key) {
                values.set(key.clone(), value.clone());
            }
        }
    }
    if by_ref {
        // PHP creates iteration references in the materialized table. A
        // native value is detached from the declared slot unless it already
        // carries the same reference (for example an explicitly aliased data).
        for name in names.into_iter().flatten() {
            values.update(&Key::from_bytes(name), crate::vm::make_ref);
        }
    }
    let values = Rc::new(values);
    let old = with_property_state(object, |state| state.table.replace(values.clone()));
    drop(old);
    Some(values)
}

pub(crate) fn has_object_properties(object: &ZObj) -> bool {
    object.ce().builtin.is_some_and(|class| {
        class.name == "evloop" || watcher::registered_property_names(class.name).is_some()
    })
}

pub(crate) fn has_live_properties(object: &ZObj) -> bool {
    with_property_state(object, |_| ()).is_some()
}

pub(super) fn properties(vm: &mut Vm, object: &ZObj, debug: bool) -> Option<ZArray> {
    if debug {
        // Debug-info enumerates the native handlers into a temporary table.
        let mut properties = ZArray::new();
        if let Some(names) = property_groups(object, true) {
            fill_properties(vm, object, names, &mut properties);
        } else if object.ce().lcname.as_bytes() != b"evloop"
            && !object.ce().is_subclass_of_name(b"evwatcher")
        {
            return None;
        }
        return Some(properties);
    }
    let computed = computed_properties(vm, object)?;
    Some(vm.object_std_props_with(object, false, Some(&computed)))
}

fn fill_properties(vm: &mut Vm, object: &ZObj, names: [&[&[u8]]; 2], properties: &mut ZArray) {
    for &name in names.into_iter().flatten() {
        let value = if name == b"data" {
            // This is ZVAL_COPY, including references to the live data slot.
            native_data(object).map(|value| if value.is_undef() { Zval::Null } else { value })
        } else {
            read_property(vm, object, name)
        };
        if let Some(value) = value {
            properties.set(Key::from_bytes(name), value);
        }
    }
}

fn overlay_properties(properties: &mut ZArray, native: &ZArray) {
    for (key, value) in native.iter() {
        properties.set(key.clone(), value.clone());
    }
}

struct PropertyView {
    table: Option<Rc<ZArray>>,
    data: Zval,
}

pub(crate) struct Comparison {
    left: Option<PropertyView>,
    right: Option<PropertyView>,
}

impl Comparison {
    pub(crate) fn materialized(&self) -> bool {
        [&self.left, &self.right]
            .into_iter()
            .flatten()
            .any(|view| view.table.is_some())
    }

    pub(crate) fn compare(self, vm: &mut Vm, left: &ZObj, right: &ZObj, via_table: bool) -> i32 {
        if via_table {
            fn table(vm: &mut Vm, object: &ZObj, view: Option<PropertyView>) -> ZArray {
                let mut properties = vm.object_std_props(object, false);
                if let Some(view) = view {
                    if let Some(native) = view.table {
                        overlay_properties(&mut properties, &native);
                    } else {
                        let key = Key::from_bytes(b"data");
                        if view.data.is_undef() {
                            properties.remove(&key);
                        } else {
                            properties.set(key, view.data);
                        }
                    }
                }
                properties
            }
            let left = table(vm, left, self.left);
            let right = table(vm, right, self.right);
            return vm.compare_arrays_impl(&left, &right);
        }

        let slot = data_slot(left);
        vm.compare_object_slots(left, right, |index| {
            if index == slot {
                (
                    self.left.as_ref().map(|view| view.data.clone()),
                    self.right.as_ref().map(|view| view.data.clone()),
                )
            } else {
                (None, None)
            }
        })
    }
}

pub(crate) fn comparison(left: &ZObj, right: &ZObj) -> Option<Comparison> {
    let left = with_property_state(left, |properties| properties.comparison());
    let right = with_property_state(right, |properties| properties.comparison());
    (left.is_some() || right.is_some()).then_some(Comparison { left, right })
}
