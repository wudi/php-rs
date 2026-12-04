//! The shim owns libev's platform-dependent structures and exposes opaque handles.

use std::cell::{Cell, RefCell};
use std::ffi::{c_double, c_int, c_uint, c_void};
use std::ptr::NonNull;
use std::rc::Rc;

use crate::object::{WeakZObj, ZObj};
use crate::vm::Vm;

#[repr(C)]
pub(super) struct LoopHandle {
    _opaque: [u8; 0],
}

unsafe extern "C-unwind" {
    fn phprs_ev_loop_new(flags: c_uint, is_default: c_int) -> *mut LoopHandle;
    fn phprs_ev_loop_destroy(handle: *mut LoopHandle);
    pub(super) safe fn phprs_ev_supported_backends() -> c_uint;
    pub(super) safe fn phprs_ev_recommended_backends() -> c_uint;
    pub(super) safe fn phprs_ev_embeddable_backends() -> c_uint;
    pub(super) safe fn phprs_ev_time() -> c_double;
    pub(super) safe fn phprs_ev_sleep(seconds: c_double);
    pub(super) safe fn phprs_ev_signal_limit() -> c_int;
    pub(super) safe fn phprs_ev_feed_signal(signal: c_int);
    fn phprs_ev_feed_signal_event(handle: *mut LoopHandle, signal: c_int);
    fn phprs_ev_run(handle: *mut LoopHandle, flags: c_int) -> c_int;
    fn phprs_ev_break(handle: *mut LoopHandle, how: c_int);
    fn phprs_ev_iteration(handle: *mut LoopHandle) -> c_uint;
    fn phprs_ev_depth(handle: *mut LoopHandle) -> c_uint;
    fn phprs_ev_pending_count(handle: *mut LoopHandle) -> c_uint;
    fn phprs_ev_backend(handle: *mut LoopHandle) -> c_uint;
    fn phprs_ev_now(handle: *mut LoopHandle) -> c_double;
    fn phprs_ev_now_update(handle: *mut LoopHandle);
    fn phprs_ev_suspend(handle: *mut LoopHandle);
    fn phprs_ev_resume(handle: *mut LoopHandle);
    fn phprs_ev_verify(handle: *mut LoopHandle);
    fn phprs_ev_loop_fork(handle: *mut LoopHandle);
    fn phprs_ev_invoke_pending(handle: *mut LoopHandle);
}

/// The unique owner of a loop. PHP's loop and watchers share this owner on
/// the request thread so a callback cannot invalidate the native stack.
pub(super) struct Loop {
    handle: NonNull<LoopHandle>,
    owner_destroyed: Cell<bool>,
}

macro_rules! loop_methods {
    ($($method:ident => $native:ident ($($name:ident : $ty:ty),*) -> $ret:ty;)*) => {
        $(
            pub(super) fn $method(&self, $($name: $ty),*) -> $ret {
                // SAFETY: the loop is live for the duration of this borrow.
                unsafe { $native(self.handle.as_ptr(), $($name),*) }
            }
        )*
    };
}

impl Loop {
    pub(super) fn new(flags: u32, is_default: bool) -> Option<Self> {
        // SAFETY: libev constructs a loop for scalar settings and transfers ownership.
        NonNull::new(unsafe { phprs_ev_loop_new(flags, is_default.into()) }).map(|handle| Self {
            handle,
            owner_destroyed: Cell::new(false),
        })
    }

    pub(super) fn destroy_owner(&self) {
        self.owner_destroyed.set(true);
    }

    pub(super) fn owner_destroyed(&self) -> bool {
        self.owner_destroyed.get()
    }

    loop_methods! {
        run => phprs_ev_run(flags: i32) -> i32;
        stop => phprs_ev_break(how: i32) -> ();
        iteration => phprs_ev_iteration() -> u32;
        depth => phprs_ev_depth() -> u32;
        pending => phprs_ev_pending_count() -> u32;
        backend => phprs_ev_backend() -> u32;
        now => phprs_ev_now() -> f64;
        now_update => phprs_ev_now_update() -> ();
        suspend => phprs_ev_suspend() -> ();
        resume => phprs_ev_resume() -> ();
        verify => phprs_ev_verify() -> ();
        fork => phprs_ev_loop_fork() -> ();
        invoke_pending => phprs_ev_invoke_pending() -> ();
        feed_signal => phprs_ev_feed_signal_event(signal: i32) -> ();
    }
}

impl Drop for Loop {
    fn drop(&mut self) {
        // SAFETY: the last owner releases the loop once, after its watchers.
        unsafe { phprs_ev_loop_destroy(self.handle.as_ptr()) }
    }
}

#[repr(C)]
struct WatcherHandle {
    _opaque: [u8; 0],
}

type EventCallback = unsafe extern "C-unwind" fn(*mut c_void, c_int, c_int);
type Rescheduler = unsafe extern "C-unwind" fn(*mut c_void, c_double) -> c_double;

unsafe extern "C-unwind" {
    fn phprs_ev_watcher_new(
        handle: *mut LoopHandle,
        kind: c_int,
        context: *mut c_void,
        callback: EventCallback,
        rescheduler: Option<Rescheduler>,
    ) -> *mut WatcherHandle;
    fn phprs_ev_watcher_start(handle: *mut WatcherHandle) -> c_int;
    fn phprs_ev_io_set(handle: *mut WatcherHandle, fd: c_int, events: c_int);
    fn phprs_ev_io_events(handle: *mut WatcherHandle) -> c_int;
    fn phprs_ev_signal_set(handle: *mut WatcherHandle, signal: c_int);
    fn phprs_ev_signal_number(handle: *mut WatcherHandle) -> c_int;
    fn phprs_ev_child_set(handle: *mut WatcherHandle, pid: c_int, trace: c_int);
    fn phprs_ev_child_pid(handle: *mut WatcherHandle) -> c_int;
    fn phprs_ev_child_rpid(handle: *mut WatcherHandle) -> c_int;
    fn phprs_ev_child_rstatus(handle: *mut WatcherHandle) -> c_int;
    fn phprs_ev_stat_set(
        handle: *mut WatcherHandle,
        path: *const std::ffi::c_char,
        interval: c_double,
    ) -> c_int;
    fn phprs_ev_stat_interval(handle: *mut WatcherHandle) -> c_double;
    fn phprs_ev_stat_update(handle: *mut WatcherHandle);
    fn phprs_ev_stat_get(handle: *mut WatcherHandle, previous: c_int, values: *mut i64) -> c_int;
    fn phprs_ev_periodic_set(
        handle: *mut WatcherHandle,
        offset: c_double,
        interval: c_double,
        schedules: c_int,
    );
    fn phprs_ev_periodic_again(handle: *mut WatcherHandle);
    fn phprs_ev_periodic_at(handle: *mut WatcherHandle) -> c_double;
    fn phprs_ev_periodic_offset(handle: *mut WatcherHandle) -> c_double;
    fn phprs_ev_periodic_interval(handle: *mut WatcherHandle) -> c_double;
    fn phprs_ev_periodic_set_offset(handle: *mut WatcherHandle, offset: c_double);
    fn phprs_ev_periodic_set_interval(handle: *mut WatcherHandle, interval: c_double);
    fn phprs_ev_embed_set(handle: *mut WatcherHandle, other: *mut LoopHandle, callback: c_int);
    fn phprs_ev_embed_sweep(handle: *mut WatcherHandle);
    fn phprs_ev_embed_retire(handle: *mut WatcherHandle);
    fn phprs_ev_watcher_stop(handle: *mut WatcherHandle);
    fn phprs_ev_watcher_destroy(handle: *mut WatcherHandle);
    fn phprs_ev_watcher_keepalive(
        handle: *mut WatcherHandle,
        enabled: c_int,
        attached: c_int,
    ) -> c_int;
    fn phprs_ev_watcher_clear(handle: *mut WatcherHandle) -> c_int;
    fn phprs_ev_watcher_feed(handle: *mut WatcherHandle, events: c_int);
    fn phprs_ev_watcher_invoke(handle: *mut WatcherHandle, events: c_int);
    fn phprs_ev_watcher_active(handle: *mut WatcherHandle) -> c_int;
    fn phprs_ev_watcher_pending(handle: *mut WatcherHandle) -> c_int;
    fn phprs_ev_watcher_priority(handle: *mut WatcherHandle) -> c_int;
    fn phprs_ev_watcher_set_priority(handle: *mut WatcherHandle, priority: c_int);
    fn phprs_ev_timer_set(handle: *mut WatcherHandle, after: c_double, repeat: c_double);
    fn phprs_ev_timer_again(handle: *mut WatcherHandle);
    fn phprs_ev_timer_repeat(handle: *mut WatcherHandle) -> c_double;
    fn phprs_ev_timer_remaining(handle: *mut WatcherHandle) -> c_double;
    fn phprs_ev_timer_set_repeat(handle: *mut WatcherHandle, repeat: c_double);
}

pub(super) struct Watcher {
    handle: NonNull<WatcherHandle>,
    context: Box<WeakZObj>,
    pub(super) event_loop: Rc<Loop>,
    embedded_loop: RefCell<Option<Rc<Loop>>>,
}

macro_rules! watcher_methods {
    ($($method:ident => $native:ident ($($name:ident : $ty:ty),*) -> $ret:ty;)*) => {
        $(
            pub(super) fn $method(&self, $($name: $ty),*) -> $ret {
                // SAFETY: this watcher, its callback context and its loop are live.
                unsafe { $native(self.handle.as_ptr(), $($name),*) }
            }
        )*
    };
}

struct RetiredEmbed {
    handle: NonNull<WatcherHandle>,
    _outer: Rc<Loop>,
    _inner: Rc<Loop>,
}

impl Drop for RetiredEmbed {
    fn drop(&mut self) {
        // SAFETY: all libev callbacks on this thread have returned.
        unsafe { phprs_ev_watcher_destroy(self.handle.as_ptr()) }
    }
}

#[derive(Default)]
struct ActiveCalls {
    depth: usize,
    watchers: Vec<RetiredEmbed>,
    loops: Vec<Rc<Loop>>,
}

thread_local! {
    static CURRENT_VM: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
    static ACTIVE_CALLS: RefCell<ActiveCalls> = const { RefCell::new(ActiveCalls {
        depth: 0,
        watchers: Vec::new(),
        loops: Vec::new(),
    }) };
}

struct Restore(*mut c_void);

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT_VM.set(self.0);
    }
}

struct NativeCall;

impl NativeCall {
    fn enter() -> Self {
        ACTIVE_CALLS.with_borrow_mut(|state| state.depth += 1);
        Self
    }
}

impl Drop for NativeCall {
    fn drop(&mut self) {
        let retired = ACTIVE_CALLS.with_borrow_mut(|state| {
            state.depth -= 1;
            (state.depth == 0).then(|| std::mem::take(state))
        });
        drop(retired);
    }
}

pub(super) fn with_callbacks<R>(vm: &mut Vm, f: impl FnOnce() -> R) -> R {
    let _call = NativeCall::enter();
    let _restore = Restore(CURRENT_VM.replace(std::ptr::from_mut(vm).cast()));
    f()
}

unsafe extern "C-unwind" fn dispatch(context: *mut c_void, events: c_int, errno: c_int) {
    let vm = CURRENT_VM.get();
    if vm.is_null() {
        return;
    }
    // SAFETY: the owner keeps the boxed weak handle alive while libev calls
    // back. The VM is lent by the innermost synchronous with_callbacks call.
    let weak = unsafe { &*context.cast::<WeakZObj>() };
    // A PHP callback can suspend its fiber. Leave no reference to this
    // VM wrapper in TLS while other PHP code is running on the thread.
    let _restore = Restore(CURRENT_VM.replace(std::ptr::null_mut()));
    super::watcher::dispatch(
        unsafe { &mut *vm.cast::<Vm<'_>>() },
        weak.upgrade().map(ZObj::from_rc),
        context,
        events,
        errno,
    );
}

unsafe extern "C-unwind" fn reschedule(context: *mut c_void, now: c_double) -> c_double {
    let vm = CURRENT_VM.get();
    if vm.is_null() {
        return now;
    }
    // SAFETY: same callback context and VM lifetime as dispatch.
    let weak = unsafe { &*context.cast::<WeakZObj>() };
    let Some(object) = weak.upgrade() else {
        return now;
    };
    let _restore = Restore(CURRENT_VM.replace(std::ptr::null_mut()));
    super::watcher::reschedule(
        unsafe { &mut *vm.cast::<Vm<'_>>() },
        ZObj::from_rc(object),
        now,
    )
}

impl Watcher {
    pub(super) fn new(event_loop: Rc<Loop>, kind: i32, object: &ZObj) -> Option<Self> {
        let mut context = Box::new(object.downgrade());
        // SAFETY: context has a stable address and is owned until the C
        // watcher is destroyed. The loop is kept alive for the same duration.
        let handle = NonNull::new(unsafe {
            phprs_ev_watcher_new(
                event_loop.handle.as_ptr(),
                kind,
                std::ptr::from_mut(context.as_mut()).cast(),
                dispatch,
                Some(reschedule),
            )
        })?;
        Some(Self {
            handle,
            context,
            event_loop,
            embedded_loop: RefCell::new(None),
        })
    }

    pub(super) fn context(&self) -> *const c_void {
        std::ptr::from_ref(self.context.as_ref()).cast()
    }

    pub(super) fn set_stat(&self, path: &std::ffi::CStr, interval: f64) -> bool {
        // SAFETY: the shim copies the NUL-terminated path.
        unsafe { phprs_ev_stat_set(self.handle.as_ptr(), path.as_ptr(), interval) != 0 }
    }

    pub(super) fn stat(&self, previous: bool) -> Option<[i64; 13]> {
        let mut values = [0; 13];
        // SAFETY: the output buffer has one slot for each stat field.
        let success = unsafe {
            phprs_ev_stat_get(self.handle.as_ptr(), previous.into(), values.as_mut_ptr())
        };
        (success != 0).then_some(values)
    }

    pub(super) fn set_embed(&self, other: Rc<Loop>, callback: bool) {
        // SAFETY: the watcher owns the new loop until it is reconfigured or
        // destroyed. Reconfiguration takes place with the watcher stopped.
        unsafe { phprs_ev_embed_set(self.handle.as_ptr(), other.handle.as_ptr(), callback.into()) }
        if let Some(previous) = self.embedded_loop.replace(Some(other))
            && previous.depth() != 0
        {
            // An embedded-loop callback can reconfigure its own embed watcher.
            // Keep the previous loop alive until its native stack unwinds.
            ACTIVE_CALLS.with_borrow_mut(|state| state.loops.push(previous));
        }
    }

    pub(super) fn stop_if_attached(&self) {
        if !self.event_loop.owner_destroyed() {
            self.stop();
        }
    }

    watcher_methods! {
        start => phprs_ev_watcher_start() -> i32;
        set_io => phprs_ev_io_set(fd: i32, events: i32) -> ();
        events => phprs_ev_io_events() -> i32;
        set_signal => phprs_ev_signal_set(signal: i32) -> ();
        signal => phprs_ev_signal_number() -> i32;
        set_child => phprs_ev_child_set(pid: i32, trace: i32) -> ();
        pid => phprs_ev_child_pid() -> i32;
        rpid => phprs_ev_child_rpid() -> i32;
        rstatus => phprs_ev_child_rstatus() -> i32;
        stat_interval => phprs_ev_stat_interval() -> f64;
        stat_update => phprs_ev_stat_update() -> ();
        set_periodic => phprs_ev_periodic_set(offset: f64, interval: f64, schedules: i32) -> ();
        again_periodic => phprs_ev_periodic_again() -> ();
        at => phprs_ev_periodic_at() -> f64;
        offset => phprs_ev_periodic_offset() -> f64;
        interval => phprs_ev_periodic_interval() -> f64;
        set_offset => phprs_ev_periodic_set_offset(offset: f64) -> ();
        set_interval => phprs_ev_periodic_set_interval(interval: f64) -> ();
        sweep => phprs_ev_embed_sweep() -> ();
        stop => phprs_ev_watcher_stop() -> ();
        keepalive => phprs_ev_watcher_keepalive(enabled: i32, attached: i32) -> i32;
        clear => phprs_ev_watcher_clear() -> i32;
        feed => phprs_ev_watcher_feed(events: i32) -> ();
        invoke => phprs_ev_watcher_invoke(events: i32) -> ();
        active => phprs_ev_watcher_active() -> i32;
        pending => phprs_ev_watcher_pending() -> i32;
        priority => phprs_ev_watcher_priority() -> i32;
        set_priority => phprs_ev_watcher_set_priority(priority: i32) -> ();
        set_timer => phprs_ev_timer_set(after: f64, repeat: f64) -> ();
        again_timer => phprs_ev_timer_again() -> ();
        repeat => phprs_ev_timer_repeat() -> f64;
        remaining => phprs_ev_timer_remaining() -> f64;
        set_repeat => phprs_ev_timer_set_repeat(repeat: f64) -> ();
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        if let Some(inner) = self.embedded_loop.get_mut().take() {
            if self.event_loop.depth() != 0 && inner.depth() != 0 {
                // A libev embed callback may still be using its watcher while
                // the inner loop dispatches PHP. Disable callbacks immediately,
                // then keep both loops and the C allocation alive until return.
                unsafe { phprs_ev_embed_retire(self.handle.as_ptr()) }
                ACTIVE_CALLS.with_borrow_mut(|state| {
                    state.watchers.push(RetiredEmbed {
                        handle: self.handle,
                        _outer: self.event_loop.clone(),
                        _inner: inner,
                    })
                });
                return;
            }
            // SAFETY: both loops stay alive until the watcher has stopped.
            unsafe { phprs_ev_watcher_destroy(self.handle.as_ptr()) }
            return;
        }
        // SAFETY: this stops and frees the watcher before its context and its
        // last reference to the loop are released.
        unsafe { phprs_ev_watcher_destroy(self.handle.as_ptr()) }
    }
}
