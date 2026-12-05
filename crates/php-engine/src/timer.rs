//! Execution-time limits: `max_execution_time`, `set_time_limit()` and
//! `hard_timeout` (`Zend/zend_execute_API.c`).
//!
//! Zend arms a one-shot interval timer (`zend_set_timeout_ex`). Its signal
//! handler sets `EG(timed_out)` and `EG(vm_interrupt)`, re-arms the timer for
//! `EG(hard_timeout)` seconds, and — when the VM has still not answered the
//! previous expiry — prints the `N+M seconds exceeded (terminated)` line and
//! `_exit(124)`. The VM's interrupt check in the running thread calls
//! `zend_timeout()`, which raises the `E_ERROR` and bails out. Because the
//! handler re-armed the timer, the shutdown phase can expire again, which is
//! why `tests/lang/045.phpt` prints the message twice.
//!
//! Here a background thread plays the handler's part: it only writes atomics
//! and a published location, so no PHP code ever runs re-entrantly. The
//! dispatch loop polls the flag every [`POLL_INTERVAL`] opcodes.
//!
//! shortcut: only the opcode loop, the return from an internal call and the
//! sleeping builtins poll, so a script blocked inside another long builtin (a
//! huge `array_intersect()`) answers a soft timeout late. The hard timeout
//! still ends the process from the timer thread, using the last location the
//! loop published. Upgrade if a test needs the soft message to land
//! mid-builtin.
//!
//! WASI Preview 1 checks a monotonic soft deadline at these same polling
//! points. The hard timeout requires the native background thread.

#![deny(unsafe_code)]

#[cfg(target_os = "wasi")]
use std::cell::Cell;
#[cfg(not(target_os = "wasi"))]
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
#[cfg(not(target_os = "wasi"))]
use std::sync::{Arc, Condvar, Mutex};
#[cfg(not(target_os = "wasi"))]
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Opcodes between polls of the timeout flag. A limit is armed for a minority
/// of requests, so the fast path stays one test of `armed`.
pub const POLL_INTERVAL: u32 = 1024;

/// `zend_set_timeout_ex` and `zend_max_execution_timer_settime` clamp anything
/// larger (or negative) to 0 to keep the kernel from rejecting the interval.
const MAX_SECONDS: i64 = 999_999_999;

#[cfg(not(target_os = "wasi"))]
#[allow(unsafe_code)] // A valid subsecond timespec, with no remainder requested.
fn sleep_until_signal(slice: Duration) -> bool {
    if crate::builtins::pcntl::interrupt_requested() {
        return false;
    }
    let request = libc::timespec {
        tv_sec: 0,
        tv_nsec: slice.subsec_nanos().into(),
    };
    (unsafe { libc::nanosleep(&request, std::ptr::null_mut()) }) == 0
}

/// What the timer thread needs from the VM.
#[cfg(not(target_os = "wasi"))]
struct Shared {
    /// `EG(timeout_seconds)`, the value the message prints.
    soft: AtomicI64,
    /// `EG(hard_timeout)`
    hard: AtomicI64,
    /// `None` = disarmed; the timer thread waits on `wake`.
    deadline: Mutex<Option<Instant>>,
    /// the executing file, for a hard timeout reported while the VM thread is
    /// stuck in a builtin; written only when it changes
    file: Mutex<Vec<u8>>,
    /// the line of the op the dispatch loop last ran
    line: AtomicU32,
    wake: Condvar,
    stop: AtomicBool,
    /// `EG(timed_out)`: the timer fired and the VM has not answered it yet
    timed_out: AtomicBool,
}

#[cfg(not(target_os = "wasi"))]
pub struct ExecutionTimer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// set by this thread only: the dispatch loop checks it per opcode
    armed: bool,
}

#[cfg(target_os = "wasi")]
pub struct ExecutionTimer {
    soft: Cell<i64>,
    hard: Cell<i64>,
    deadline: Option<Instant>,
    started: bool,
}

#[cfg(feature = "jit")]
thread_local! {
    static JIT_TIMER: std::cell::RefCell<Option<Arc<Shared>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(feature = "jit")]
pub(crate) struct JitPollScope {
    previous: Option<Arc<Shared>>,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(feature = "jit")]
impl Drop for JitPollScope {
    fn drop(&mut self) {
        let retired = JIT_TIMER.with(|current| current.replace(self.previous.take()));
        drop(retired);
    }
}

#[cfg(feature = "jit")]
pub(crate) fn jit_timeout_pending() -> bool {
    JIT_TIMER.with(|current| {
        current
            .borrow()
            .as_ref()
            .is_some_and(|timer| timer.timed_out.load(Ordering::Relaxed))
    })
}

impl Default for ExecutionTimer {
    fn default() -> ExecutionTimer {
        ExecutionTimer::new()
    }
}

impl ExecutionTimer {
    /// `OnUpdateTimeout` (main.c:491): any change to `max_execution_time`
    /// disarms and re-arms from now, so `set_time_limit()` resets the clock
    /// and `set_time_limit(0)` stops it. The startup stage only records it.
    pub fn on_update_soft(&mut self, secs: i64, runtime: bool) {
        if !runtime {
            self.set_soft(secs);
            return;
        }
        self.set_timeout(secs);
    }

    /// `zend_set_timeout`: record the new limit and arm it from now.
    pub fn set_timeout(&mut self, secs: i64) {
        self.set_soft(secs);
        self.clear();
        if secs > 0 {
            self.arm(secs);
        }
    }
}

#[cfg(not(target_os = "wasi"))]
impl ExecutionTimer {
    pub fn new() -> ExecutionTimer {
        ExecutionTimer {
            shared: Arc::new(Shared {
                soft: AtomicI64::new(0),
                hard: AtomicI64::new(0),
                deadline: Mutex::new(None),
                file: Mutex::new(Vec::new()),
                line: AtomicU32::new(0),
                wake: Condvar::new(),
                stop: AtomicBool::new(false),
                timed_out: AtomicBool::new(false),
            }),
            thread: None,
            armed: false,
        }
    }

    /// `EG(timeout_seconds)`.
    pub fn soft_seconds(&self) -> i64 {
        self.shared.soft.load(Ordering::Relaxed)
    }

    /// `EG(hard_timeout)`.
    pub fn hard_seconds(&self) -> i64 {
        self.shared.hard.load(Ordering::Relaxed)
    }

    /// `OnUpdateTimeout` during startup (main.c:491) only records the value;
    /// request startup arms it once the script is about to run.
    pub fn set_soft(&self, secs: i64) {
        self.shared.soft.store(secs, Ordering::Relaxed);
    }

    pub fn set_hard(&self, secs: i64) {
        self.shared.hard.store(secs, Ordering::Relaxed);
    }

    /// True once a request armed a limit (`zend_set_timeout` ran).
    pub fn started(&self) -> bool {
        self.thread.is_some()
    }

    /// Disarm (`zend_unset_timeout`): no deadline, and a firing nobody has
    /// answered yet is forgotten.
    fn clear(&mut self) {
        self.shared.timed_out.store(false, Ordering::Relaxed);
        self.armed = false;
        if let Ok(mut d) = self.shared.deadline.lock() {
            *d = None;
        }
        self.shared.wake.notify_all();
    }

    fn arm(&mut self, secs: i64) {
        if self.thread.is_none() {
            let shared = self.shared.clone();
            match std::thread::Builder::new()
                .name("php-rs-timeout".into())
                .spawn(move || run(shared))
            {
                Ok(t) => self.thread = Some(t),
                // no thread, no limit: better than failing the request
                Err(_) => return,
            }
        }
        self.arm_after(Duration::from_secs(secs.clamp(1, MAX_SECONDS) as u64));
    }

    fn arm_after(&mut self, after: Duration) {
        if let Ok(mut d) = self.shared.deadline.lock() {
            *d = Some(Instant::now() + after);
        }
        self.armed = true;
        self.shared.wake.notify_all();
    }

    /// True while a deadline is armed; the dispatch loop only looks at the
    /// flag then.
    #[inline]
    pub fn armed(&self) -> bool {
        self.armed
    }

    /// Where execution is, for a hard timeout reported while this thread is
    /// inside a builtin. The line is the op the loop dispatched last, which is
    /// what Zend's `zend_get_executed_lineno()` reports there. The file is
    /// compared on its bytes, so the copy happens only on a file switch; this
    /// runs once per [`POLL_INTERVAL`] opcodes and only while a limit is armed.
    pub fn publish(&self, file: &crate::zval::ZStr, line: u32) {
        self.shared.line.store(line, Ordering::Relaxed);
        let mut f = self.shared.file.lock().unwrap();
        if f.as_slice() != file.as_bytes() {
            f.clear();
            f.extend_from_slice(file.as_bytes());
        }
    }

    /// `EG(timed_out)`.
    #[inline]
    pub fn expired(&self) -> bool {
        self.shared.timed_out.load(Ordering::Relaxed)
    }

    #[cfg(feature = "jit")]
    pub(crate) fn jit_poll_scope(&self) -> JitPollScope {
        let timer = self.armed.then(|| self.shared.clone());
        let previous = {
            // Registering the TLS destructor is runtime bookkeeping.
            let _metadata = crate::mem::pause();
            JIT_TIMER.with(|current| current.replace(timer))
        };
        JitPollScope {
            previous,
            _thread: std::marker::PhantomData,
        }
    }

    /// `zend_timeout()` clears the flag before it reports. Polling continues
    /// only while the hard timer the handler armed is still running; without
    /// one nothing can fire again, so the loop stops looking.
    pub fn answered(&mut self) {
        self.shared.timed_out.store(false, Ordering::Relaxed);
        self.armed = self.hard_seconds() > 0;
    }

    /// Request end (`zend_unset_timeout`, main.c:2031) and teardown, so no
    /// timer thread outlives the request.
    pub fn shutdown(&mut self) {
        self.clear();
        // under the deadline lock the waiting thread re-checks `stop` before it
        // parks again; storing it outside can lose the wakeup and deadlock
        // the join below
        if let Ok(mut d) = self.shared.deadline.lock() {
            *d = None;
            self.shared.stop.store(true, Ordering::Relaxed);
        }
        self.shared.wake.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.shared.stop.store(false, Ordering::Relaxed);
    }
}

#[cfg(target_os = "wasi")]
impl ExecutionTimer {
    pub fn new() -> Self {
        Self {
            soft: Cell::new(0),
            hard: Cell::new(0),
            deadline: None,
            started: false,
        }
    }

    pub fn soft_seconds(&self) -> i64 {
        self.soft.get()
    }

    pub fn hard_seconds(&self) -> i64 {
        self.hard.get()
    }

    pub fn set_soft(&self, secs: i64) {
        self.soft.set(secs);
    }

    pub fn set_hard(&self, secs: i64) {
        self.hard.set(secs);
    }

    pub fn started(&self) -> bool {
        self.started
    }

    fn clear(&mut self) {
        self.deadline = None;
    }

    fn arm(&mut self, secs: i64) {
        self.deadline =
            Some(Instant::now() + Duration::from_secs(secs.clamp(1, MAX_SECONDS) as u64));
        self.started = true;
    }

    #[inline]
    pub fn armed(&self) -> bool {
        self.deadline.is_some()
    }

    #[inline]
    pub fn expired(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    pub fn answered(&mut self) {
        self.clear();
    }

    pub fn shutdown(&mut self) {
        self.clear();
        self.started = false;
    }
}

impl Drop for ExecutionTimer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(not(target_os = "wasi"))]
fn run(shared: Arc<Shared>) {
    let mut deadline = shared.deadline.lock().unwrap();
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            return;
        }
        let Some(at) = *deadline else {
            deadline = shared.wake.wait(deadline).unwrap();
            continue;
        };
        let now = Instant::now();
        if now < at {
            deadline = shared.wake.wait_timeout(deadline, at - now).unwrap().0;
            continue;
        }
        if shared.timed_out.swap(true, Ordering::AcqRel) {
            // the VM never answered the previous expiry: the hard timeout
            hard_exit(&shared);
        }
        let hard = shared.hard.load(Ordering::Relaxed);
        *deadline = if hard > 0 {
            Some(now + Duration::from_secs(hard as u64))
        } else {
            None
        };
    }
}

/// A directive's integer value, resolved through the registered default the
/// way `ini_get()` does.
fn directive(vm: &crate::vm::Vm, name: &[u8]) -> i64 {
    let value = match vm.ini.get(name) {
        Some(v) => Some(v.clone()),
        None => crate::builtins::errfuncs::ini_default(name).map(crate::zval::ZStr::from),
    };
    value.map_or(0, |v| {
        crate::builtins::errfuncs::parse_quantity(v.as_bytes()).0
    })
}

/// `zend_timeout_handler`'s hard branch (zend_execute_API.c:1518): report on
/// fd 2 and `_exit(124)`, skipping every buffer.
#[cfg(not(target_os = "wasi"))]
#[allow(
    unsafe_code,
    reason = "hard timeout writes to the OS descriptor and skips buffered shutdown"
)]
fn hard_exit(shared: &Shared) -> ! {
    let file = String::from_utf8_lossy(&shared.file.lock().unwrap()).into_owned();
    let file = if file.is_empty() || file.starts_with('[') {
        "Unknown".to_string()
    } else {
        file
    };
    let line = shared.line.load(Ordering::Relaxed);
    let msg = format!(
        "\nFatal error: Maximum execution time of {}+{} seconds exceeded (terminated) in {file} on line {line}\n",
        shared.soft.load(Ordering::Relaxed),
        shared.hard.load(Ordering::Relaxed),
    );
    unsafe {
        libc::write(2, msg.as_ptr().cast(), msg.len());
        libc::_exit(124);
    }
}

impl crate::vm::Vm<'_> {
    /// The dispatch loop's interrupt check for the timer. Returns false when
    /// the caller must stop running ops.
    ///
    /// `at_target` means `ip` already names the opcode about to run: a taken
    /// jump (`ZEND_VM_SET_OPCODE` checks the interrupt after installing the
    /// target) or a JIT resume point. That opcode's line is what
    /// `zend_get_executed_lineno()` reports. A sequential poll still names the
    /// opcode that just finished.
    #[inline]
    pub fn timer_tick(&mut self) -> bool {
        self.timer_tick_at(false)
    }

    #[inline]
    pub fn timer_tick_at(&mut self, at_target: bool) -> bool {
        #[cfg(feature = "ext-parallel")]
        if self.parallel_interrupted() {
            return false;
        }
        if !self.timer.armed() {
            return true;
        }
        if self.timer.expired() {
            if at_target {
                self.execution_timeout_next();
            } else {
                self.execution_timeout();
            }
            return false;
        }
        #[cfg(not(target_os = "wasi"))]
        {
            let (file, line) = self.next_location();
            self.timer.publish(&file, line);
        }
        true
    }

    /// Request start (main.c:1946): arm the limit the INI entries define. A
    /// request runs at most one deadline even when it runs two scripts (the
    /// cli-server router, then the target).
    pub fn start_timeout(&mut self) {
        if self.timer.started() {
            return;
        }
        // the registered defaults count even when no `-d` set them
        let soft = directive(self, b"max_execution_time");
        let hard = directive(self, b"hard_timeout");
        self.timer.set_hard(hard);
        self.timer.set_timeout(soft);
    }

    /// `sleep()`/`usleep()`/`time_nanosleep()`: the reference's `SIGALRM`
    /// interrupts the system call, so the process answers a soft timeout
    /// instead of sleeping through it. Returns false when the limit expired
    /// and the fatal was raised.
    pub fn sleep_interruptible(&mut self, dur: Duration) -> bool {
        self.sleep_in_slices(dur, |slice| {
            std::thread::sleep(slice);
            true
        })
    }

    pub(crate) fn usleep_interruptible(&mut self, micros: u32) {
        let duration = Duration::from_micros(u64::from(micros));
        #[cfg(not(target_os = "wasi"))]
        self.sleep_in_slices(duration, sleep_until_signal);
        #[cfg(target_os = "wasi")]
        self.sleep_interruptible(duration);
    }

    fn sleep_in_slices(&mut self, dur: Duration, sleep: impl Fn(Duration) -> bool) -> bool {
        let slice = Duration::from_millis(50);
        let start = Instant::now();
        loop {
            #[cfg(feature = "ext-parallel")]
            if self.parallel_interrupted() {
                return false;
            }
            if self.timer.expired() {
                self.execution_timeout();
                return false;
            }
            let elapsed = start.elapsed();
            if elapsed >= dur {
                return true;
            }
            if !sleep(slice.min(dur - elapsed)) {
                return true;
            }
        }
    }

    #[cfg(feature = "ext-parallel")]
    pub(crate) fn parallel_interrupted(&mut self) -> bool {
        if self
            .parallel_interrupt
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
        {
            self.bailout = true;
            return true;
        }
        false
    }

    /// `zend_timeout()` (zend_execute_API.c:1457): the limit expired. Zend
    /// disarms the soft timer first and leaves the one the handler re-armed
    /// for `hard_timeout`, so shutdown functions and destructors still run —
    /// under the hard limit, which is why `045.phpt` sees the message twice.
    pub fn execution_timeout(&mut self) {
        let loc = self.current_location();
        self.timeout_error(loc.0, loc.1);
    }

    /// The dispatch loop's interrupt check reports on the op about to run.
    pub fn execution_timeout_next(&mut self) {
        let loc = self.next_location();
        self.timeout_error(loc.0, loc.1);
    }

    fn timeout_error(&mut self, file: crate::zval::ZStr, line: u32) {
        self.timer.answered();
        let secs = self.timer.soft_seconds();
        let msg = format!(
            "Maximum execution time of {secs} second{} exceeded",
            if secs == 1 { "" } else { "s" }
        );
        self.error_at(crate::vm::E::ERROR, &msg, file, line);
    }
}
