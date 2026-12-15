//! ext/pcntl (pcntl.c, php_signal.c): process control, signal handling and
//! the synchronous signal queue.
//!
//! The C handler can only touch async-signal-safe state, so it appends to a
//! fixed-size lock-free ring (`RING_*`) and sets `INTERRUPT` while
//! asynchronous handling is on. The VM drains the ring at its safepoints
//! (between opcodes and after a call), which is where Zend runs
//! `zend_interrupt_function`.

use crate::args::Arguments as CallArgs;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

use crate::array::{ArraySnapshot, Key, ZArray};
#[cfg(target_os = "macos")]
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::{arg, has_arg};

/// `PCNTL_G(num_signals)`: NSIG (65 on Linux with realtime signals, 32 on macOS).
#[cfg(target_os = "linux")]
pub const NSIG: i64 = 65;
#[cfg(not(target_os = "linux"))]
pub const NSIG: i64 = 32;

/// `PCNTL_G(...)`: per-request state. The signal table maps a signal number to
/// the recorded handler (a callable, or the `SIG_DFL`/`SIG_IGN` long).
#[derive(Default)]
pub struct PcntlState {
    pub handlers: Vec<(i64, Zval)>,
    pub last_error: i32,
    pub async_signals: bool,
    /// `PCNTL_G(processing_signal_queue)`: prevents reentrant dispatch
    pub processing: bool,
}

// ---- the pending-signal ring -------------------------------------------------

const RING: usize = 128;

/// One queued signal, flattened to the fields `pcntl_siginfo_to_zval` reads.
struct RawSignal {
    signo: AtomicI64,
    errno: AtomicI64,
    code: AtomicI64,
    pid: AtomicI64,
    uid: AtomicI64,
    status: AtomicI64,
    addr: AtomicI64,
}

impl RawSignal {
    const fn new() -> RawSignal {
        RawSignal {
            signo: AtomicI64::new(0),
            errno: AtomicI64::new(0),
            code: AtomicI64::new(0),
            pid: AtomicI64::new(0),
            uid: AtomicI64::new(0),
            status: AtomicI64::new(0),
            addr: AtomicI64::new(0),
        }
    }
}

static RING_BUF: [RawSignal; RING] = [const { RawSignal::new() }; RING];
static RING_HEAD: AtomicUsize = AtomicUsize::new(0);
static RING_TAIL: AtomicUsize = AtomicUsize::new(0);
/// `PCNTL_G(async_signals)`
static ASYNC: AtomicBool = AtomicBool::new(false);
/// `EG(vm_interrupt)`, which only the handler sets
static INTERRUPT: AtomicBool = AtomicBool::new(false);

/// The fields of a queued signal, copied out of the ring by the dispatcher.
#[derive(Clone, Copy, Default)]
struct SigInfo {
    signo: i64,
    errno: i64,
    code: i64,
    pid: i64,
    uid: i64,
    status: i64,
    addr: i64,
}

impl SigInfo {
    fn from_native(signo: libc::c_int, info: &libc::siginfo_t) -> Self {
        let mut signal = Self {
            signo: info.si_signo as i64,
            errno: info.si_errno as i64,
            code: info.si_code as i64,
            ..Self::default()
        };
        #[cfg(target_os = "linux")]
        unsafe {
            // Linux overlays the payloads for child, sender and fault signals.
            match signo {
                libc::SIGCHLD => {
                    signal.pid = info.si_pid() as i64;
                    signal.uid = info.si_uid() as i64;
                    signal.status = info.si_status() as i64;
                }
                libc::SIGUSR1 | libc::SIGUSR2 => {
                    signal.pid = info.si_pid() as i64;
                    signal.uid = info.si_uid() as i64;
                }
                libc::SIGILL | libc::SIGFPE | libc::SIGSEGV | libc::SIGBUS => {
                    signal.addr = info.si_addr() as i64;
                }
                _ => {}
            }
        }
        #[cfg(target_os = "macos")]
        {
            let _ = signo;
            signal.pid = info.si_pid as i64;
            signal.uid = info.si_uid as i64;
            signal.status = info.si_status as i64;
            signal.addr = info.si_addr as i64;
        }
        signal
    }
}

unsafe extern "C" fn signal_handler(
    signo: libc::c_int,
    info: *mut libc::siginfo_t,
    _ctx: *mut libc::c_void,
) {
    let tail = RING_TAIL.load(Ordering::Relaxed);
    let head = RING_HEAD.load(Ordering::Acquire);
    // out of spares: Zend drops the signal
    if tail.wrapping_sub(head) >= RING {
        return;
    }
    let e = &RING_BUF[tail % RING];
    // SAFETY: the kernel filled `info` (SA_SIGINFO is always requested); it
    // may still be NULL on platforms that ignore the flag.
    let signal = unsafe { info.as_ref() }
        .map_or_else(SigInfo::default, |info| SigInfo::from_native(signo, info));
    e.signo.store(signo as i64, Ordering::Relaxed);
    e.errno.store(signal.errno, Ordering::Relaxed);
    e.code.store(signal.code, Ordering::Relaxed);
    e.pid.store(signal.pid, Ordering::Relaxed);
    e.uid.store(signal.uid, Ordering::Relaxed);
    e.status.store(signal.status, Ordering::Relaxed);
    e.addr.store(signal.addr, Ordering::Relaxed);
    RING_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    if ASYNC.load(Ordering::Relaxed) {
        INTERRUPT.store(true, Ordering::Release);
    }
}

/// Check without consuming the signal. The interpreter delivers it after deopt.
#[inline]
pub(crate) fn interrupt_requested() -> bool {
    INTERRUPT.load(Ordering::Relaxed)
}

/// Batch execution is safe only while no signal handler can queue an interrupt.
pub(crate) fn asynchronous_interrupts_enabled() -> bool {
    ASYNC.load(Ordering::Acquire) || interrupt_requested()
}

/// Is there an asynchronous signal to deliver? Clears `EG(vm_interrupt)`.
#[inline(always)]
pub fn interrupt_pending() -> bool {
    if !interrupt_requested() {
        return false;
    }
    INTERRUPT.swap(false, Ordering::AcqRel)
}

fn ring_empty() -> bool {
    RING_HEAD.load(Ordering::Acquire) == RING_TAIL.load(Ordering::Acquire)
}

fn pop_signal() -> Option<SigInfo> {
    let head = RING_HEAD.load(Ordering::Relaxed);
    if head == RING_TAIL.load(Ordering::Acquire) {
        return None;
    }
    let e = &RING_BUF[head % RING];
    let s = SigInfo {
        signo: e.signo.load(Ordering::Relaxed),
        errno: e.errno.load(Ordering::Relaxed),
        code: e.code.load(Ordering::Relaxed),
        pid: e.pid.load(Ordering::Relaxed),
        uid: e.uid.load(Ordering::Relaxed),
        status: e.status.load(Ordering::Relaxed),
        addr: e.addr.load(Ordering::Relaxed),
    };
    RING_HEAD.store(head.wrapping_add(1), Ordering::Release);
    Some(s)
}

/// Drop everything a previous request (or the pre-fork parent) left queued.
fn clear_ring() {
    while pop_signal().is_some() {}
    INTERRUPT.store(false, Ordering::Release);
}

// ---- php_signal / php_signal4 ------------------------------------------------

/// `php_signal4`. `php_signal` is the same call with `mask_all` false.
fn install(signo: libc::c_int, handler: libc::sighandler_t, restart: bool, mask_all: bool) -> bool {
    // SAFETY: sigaction with a zeroed struct and a valid handler value.
    unsafe {
        let mut act: libc::sigaction = std::mem::zeroed();
        act.sa_sigaction = handler;
        if mask_all {
            libc::sigfillset(&mut act.sa_mask);
        } else {
            libc::sigemptyset(&mut act.sa_mask);
        }
        act.sa_flags = libc::SA_ONSTACK | libc::SA_SIGINFO;
        if restart {
            act.sa_flags |= libc::SA_RESTART;
        }
        if libc::sigaction(signo, &act, std::ptr::null_mut()) != 0 {
            return false;
        }
        // zend_sigaction unblocks the signal after installing: "unsure this signal is not blocked".
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, signo);
        libc::sigprocmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
        true
    }
}

fn errno() -> i32 {
    errno::errno().0
}

fn clear_errno() {
    errno::set_errno(errno::Errno(0));
}

fn zl(v: i64) -> Zval {
    Zval::Long(v)
}

fn zs(v: Vec<u8>) -> Zval {
    Zval::Str(ZStr::new(v))
}

/// Assign a by-ref out parameter, as `ZEND_TRY_ASSIGN_REF_*` does.
fn set_ref(v: Option<&Zval>, val: Zval) {
    if let Some(Zval::Ref(r)) = v {
        r.set(val);
    }
}

/// `zend_try_array_init`: replace the by-ref out parameter with a fresh array.
fn init_out_array(v: Option<&Zval>) {
    set_ref(v, Zval::arr(ZArray::new()));
}

fn set_last_error(vm: &mut Vm, e: i32) {
    vm.ext.pcntl_mut().last_error = e;
}

/// `ZEND_NUM_ARGS()`: the args vec is default-filled up to `nparams`, so the
/// number the caller really passed lives on the frame.
fn nargs(vm: &Vm) -> usize {
    vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0)
}

fn handler_of(vm: &Vm, signo: i64) -> Option<Zval> {
    vm.ext
        .pcntl
        .as_deref()?
        .handlers
        .iter()
        .find(|(s, _)| *s == signo)
        .map(|(_, h)| h.clone())
}

fn set_handler(vm: &mut Vm, signo: i64, h: Zval) {
    match vm
        .ext
        .pcntl_mut()
        .handlers
        .iter_mut()
        .find(|(s, _)| *s == signo)
    {
        Some(slot) => slot.1 = h,
        None => vm.ext.pcntl_mut().handlers.push((signo, h)),
    }
}

/// `strerror()`; errno 0 prints "Undefined error: 0" on this platform.
fn strerror_text(e: i32) -> Vec<u8> {
    // SAFETY: strerror returns a static NUL-terminated string.
    let p = unsafe { libc::strerror(e) };
    if p.is_null() {
        return Vec::new();
    }
    unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec()
}

// ---- siginfo -> array -------------------------------------------------------

/// `pcntl_siginfo_to_zval` (pcntl.c:1124) for this build's macro set: no
/// `si_utime`/`si_stime`, no SIGPOLL, no realtime signals, no SIGTRAP fields.
fn siginfo_to_zval(signo: i64, s: &SigInfo) -> ZArray {
    let mut a = ZArray::new();
    a.set(Key::from_bytes(b"signo"), zl(s.signo));
    a.set(Key::from_bytes(b"errno"), zl(s.errno));
    a.set(Key::from_bytes(b"code"), zl(s.code));
    match signo {
        x if x == libc::SIGCHLD as i64 => {
            a.set(Key::from_bytes(b"status"), zl(s.status));
            a.set(Key::from_bytes(b"pid"), zl(s.pid));
            a.set(Key::from_bytes(b"uid"), zl(s.uid));
        }
        x if x == libc::SIGUSR1 as i64
            || x == libc::SIGUSR2 as i64
            || (cfg!(target_os = "linux") && (34..=64).contains(&x)) =>
        {
            a.set(Key::from_bytes(b"pid"), zl(s.pid));
            a.set(Key::from_bytes(b"uid"), zl(s.uid));
        }
        x if x == libc::SIGILL as i64
            || x == libc::SIGFPE as i64
            || x == libc::SIGSEGV as i64
            || x == libc::SIGBUS as i64 =>
        {
            // the C casts si_addr to zend_long and stores it as a double
            a.set(Key::from_bytes(b"addr"), Zval::Double(s.addr as f64));
        }
        _ => {}
    }
    a
}

// ---- dispatch ---------------------------------------------------------------

/// `pcntl_signal_dispatch()` (pcntl.c:1368).
///
/// Signals stay blocked for the whole drain so the handler cannot refill the
/// ring mid-flight, exactly like the C.
pub fn dispatch(vm: &mut Vm) {
    if ring_empty() || vm.ext.pcntl_mut().processing {
        return;
    }
    // SAFETY: zeroed sigset_t values filled by the sig* calls below.
    let (mut mask, mut old) = unsafe {
        (
            std::mem::zeroed::<libc::sigset_t>(),
            std::mem::zeroed::<libc::sigset_t>(),
        )
    };
    unsafe {
        libc::sigfillset(&mut mask);
        libc::sigprocmask(libc::SIG_BLOCK, &mask, &mut old);
    }
    vm.ext.pcntl_mut().processing = true;
    // pcntl.c:1393: a signal handler may not switch fibers either
    vm.ext.fiber_switch_blocking += 1;

    // Dispatching can happen with an exception pending, e.g. from the
    // interrupt check that runs right after an internal function threw:
    // call_user_function does nothing in that state, so set it aside.
    let old_exception = vm.exception.take();

    while let Some(s) = pop_signal() {
        if let Some(h) = handler_of(vm, s.signo)
            && !matches!(h, Zval::Long(_))
        {
            // errors are not reported and the return value is ignored
            let _ = vm.call_value(
                &h,
                vec![zl(s.signo), Zval::arr(siginfo_to_zval(s.signo, &s))],
            );
            // No other handler can run while the exception propagates; the
            // signals behind it stay in the ring for the next dispatch
            // (pcntl.c puts the rest back and re-arms the interrupt).
            if vm.exception.is_some() || vm.exiting || vm.bailout {
                if vm.ext.pcntl_mut().async_signals {
                    INTERRUPT.store(true, Ordering::Release);
                }
                break;
            }
        }
    }

    if let Some(old_ex) = old_exception {
        match vm.exception.take() {
            Some(new) => {
                crate::vm::errors::set_previous(&new, &old_ex);
                vm.exception = Some(new);
            }
            None => vm.exception = Some(old_ex),
        }
    }

    vm.ext.pcntl_mut().processing = false;
    vm.ext.fiber_switch_blocking -= 1;
    // SAFETY: `old` was filled by sigprocmask above.
    unsafe { libc::sigprocmask(libc::SIG_SETMASK, &old, std::ptr::null_mut()) };
}

/// The VM's safepoint hook: `pcntl_interrupt_function`.
pub fn dispatch_interrupt(vm: &mut Vm) {
    dispatch(vm);
}

/// The tick function pcntl's RINIT registers.
pub fn tick(vm: &mut Vm) {
    dispatch(vm);
}

/// ext/pcntl's RSHUTDOWN: restore the default dispositions, forget the queue.
pub fn rshutdown(vm: &mut Vm) {
    clear_ring();
    ASYNC.store(false, Ordering::Release);
    let Some(pcntl) = vm.ext.pcntl.as_mut() else {
        return;
    };
    for (signo, h) in std::mem::take(&mut pcntl.handlers) {
        if !matches!(h, Zval::Long(l) if l == libc::SIG_DFL as i64) {
            install(signo as libc::c_int, libc::SIG_DFL, false, false);
        }
    }
    pcntl.async_signals = false;
    pcntl.last_error = 0;
    pcntl.processing = false;
}

/// The child of a fork inherits a ring the parent already consumed; start
/// empty so the child does not replay the parent's signals.
fn reset_for_child() {
    clear_ring();
    ASYNC.store(false, Ordering::Release);
}

// ---- pcntl_fork --------------------------------------------------------------

fn fork(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    // `Vm::out` is buffered here although the CLI writes straight through:
    // flush so the child does not re-emit the parent's pending bytes at exit.
    let _ = std::io::Write::flush(&mut vm.out);
    let id = unsafe { libc::fork() };
    if id == -1 {
        let e = errno();
        set_last_error(vm, e);
        let detail = match e {
            libc::EAGAIN => "Reached the maximum limit of number of processes",
            libc::ENOMEM => "Insufficient memory",
            libc::ENOSYS => "Unimplemented",
            libc::EBADF => "File descriptor concurrency issue",
            _ => {
                vm.warn(format!("pcntl_fork(): Error {e}"));
                return zl(-1);
            }
        };
        vm.warn(format!("pcntl_fork(): Error {e}: {detail}"));
    } else if id == 0 {
        child_init(vm);
    }
    zl(id as i64)
}

/// `php_child_init()` (main/main.c) plus the engine-level resync the child
/// needs.
///
/// The object store, GC roots, class table and destructor queue are ordinary
/// memory and stay consistent across `fork()`, so nothing is reset — but two
/// things need work:
/// * the stat cache may describe a file the parent changed since
///   (`php_clear_stat_cache`),
/// * the tokio runtime's worker threads do not exist in the child, so a socket
///   it owns would never wake; [`crate::net::after_fork`] builds a new runtime.
///
/// NOTE: the engine assumes one `Vm` per process. After a fork there are two
/// processes, each with its own copy-on-write `Vm`; nothing is shared, so the
/// assumption still holds in each of them.
fn child_init(vm: &mut Vm) {
    vm.ext.stat_cache.clear();
    reset_for_child();
    crate::net::after_fork();
    rebuild_inherited_sockets(vm);
}

/// The child inherits the parent's socket fds but not the tokio reactor state
/// that was registered for them, so a blocking read on an inherited socket
/// would never wake. Rebuild every live `Sock` from its raw fd on the child's
/// own runtime.
fn rebuild_inherited_sockets(vm: &mut Vm) {
    let list = std::mem::take(&mut vm.resources);
    let mut keep = Vec::with_capacity(list.len());
    for w in list {
        let Some(r) = w.upgrade() else { continue };
        {
            let mut k = r.kind.borrow_mut();
            if let crate::resource::ResourceKind::Stream(s) = &mut *k
                && let crate::resource::StreamData::Net(n) = &mut s.data
            {
                crate::net::reopen_in_child(&mut n.sock);
            }
        }
        keep.push(std::rc::Rc::downgrade(&r));
    }
    vm.resources = keep;
}

// ---- wait* -------------------------------------------------------------------

// macOS libc exports wait3/wait4 although the libc crate does not declare
// them; the reference build found them, so the rusage forms work here too.
unsafe extern "C" {
    fn wait3(
        status: *mut libc::c_int,
        options: libc::c_int,
        rusage: *mut libc::rusage,
    ) -> libc::pid_t;
    fn wait4(
        pid: libc::pid_t,
        status: *mut libc::c_int,
        options: libc::c_int,
        rusage: *mut libc::rusage,
    ) -> libc::pid_t;
}

/// `PHP_RUSAGE_SPECIAL` + `PHP_RUSAGE_COMMON`, in the C's insertion order.
#[allow(
    clippy::unnecessary_cast,
    reason = "Native C integer widths vary by target ABI"
)]
fn rusage_to_array(ru: &libc::rusage) -> ZArray {
    let mut a = ZArray::new();
    let mut add = |k: &[u8], v: i64| {
        a.set(Key::from_bytes(k), zl(v));
    };
    add(b"ru_oublock", ru.ru_oublock as i64);
    add(b"ru_inblock", ru.ru_inblock as i64);
    add(b"ru_msgsnd", ru.ru_msgsnd as i64);
    add(b"ru_msgrcv", ru.ru_msgrcv as i64);
    add(b"ru_maxrss", ru.ru_maxrss as i64);
    add(b"ru_ixrss", ru.ru_ixrss as i64);
    add(b"ru_idrss", ru.ru_idrss as i64);
    add(b"ru_minflt", ru.ru_minflt as i64);
    add(b"ru_majflt", ru.ru_majflt as i64);
    add(b"ru_nsignals", ru.ru_nsignals as i64);
    add(b"ru_nvcsw", ru.ru_nvcsw as i64);
    add(b"ru_nivcsw", ru.ru_nivcsw as i64);
    add(b"ru_nswap", ru.ru_nswap as i64);
    add(b"ru_utime.tv_usec", ru.ru_utime.tv_usec as i64);
    add(b"ru_utime.tv_sec", ru.ru_utime.tv_sec as i64);
    add(b"ru_stime.tv_usec", ru.ru_stime.tv_usec as i64);
    add(b"ru_stime.tv_sec", ru.ru_stime.tv_sec as i64);
    a
}

fn waitpid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let pid = crate::vm::ops::to_long(&arg(a, 0));
    let options = if nargs(vm) > 2 {
        crate::vm::ops::to_long(&arg(a, 2))
    } else {
        0
    };
    // `status = zval_get_long(z_status)`: the out parameter's current value
    let mut status: libc::c_int = a
        .get(1)
        .map(|v| crate::vm::ops::to_long(&v.deref()) as libc::c_int)
        .unwrap_or(0);
    let want_ru = has_arg(a, 3);
    if want_ru {
        init_out_array(a.get(3).as_deref());
    }
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    let child = unsafe {
        if want_ru {
            wait4(
                pid as libc::pid_t,
                &mut status,
                options as libc::c_int,
                &mut ru,
            )
        } else {
            libc::waitpid(pid as libc::pid_t, &mut status, options as libc::c_int)
        }
    };
    if child < 0 {
        set_last_error(vm, errno());
    }
    if child > 0 && want_ru {
        set_ref(a.get(3).as_deref(), Zval::arr(rusage_to_array(&ru)));
    }
    set_ref(a.get(1).as_deref(), zl(status as i64));
    zl(child as i64)
}

fn wait(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let options = if nargs(vm) > 1 {
        crate::vm::ops::to_long(&arg(a, 1))
    } else {
        0
    };
    let mut status: libc::c_int = a
        .get(0)
        .map(|v| crate::vm::ops::to_long(&v.deref()) as libc::c_int)
        .unwrap_or(0);
    let want_ru = has_arg(a, 2);
    if want_ru {
        init_out_array(a.get(2).as_deref());
    }
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    let child = unsafe {
        if want_ru {
            wait3(&mut status, options as libc::c_int, &mut ru)
        } else if options != 0 {
            wait3(&mut status, options as libc::c_int, std::ptr::null_mut())
        } else {
            libc::wait(&mut status)
        }
    };
    if child < 0 {
        set_last_error(vm, errno());
    }
    if child > 0 && want_ru {
        set_ref(a.get(2).as_deref(), Zval::arr(rusage_to_array(&ru)));
    }
    set_ref(a.get(0).as_deref(), zl(status as i64));
    zl(child as i64)
}

fn waitid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let idtype = if nargs(vm) > 0 {
        crate::vm::ops::to_long(&arg(a, 0))
    } else {
        libc::P_ALL as i64
    };
    let id = if nargs(vm) > 1 && !arg(a, 1).is_null() {
        crate::vm::ops::to_long(&arg(a, 1))
    } else {
        0
    };
    let options = if nargs(vm) > 3 {
        crate::vm::ops::to_long(&arg(a, 3))
    } else {
        libc::WEXITED as i64
    };
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    clear_errno();
    #[cfg(target_os = "linux")]
    let (r, ru) = {
        let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
        let has_ru = nargs(vm) > 4;
        if has_ru {
            set_ref(a.get(4).as_deref(), Zval::arr(ZArray::new()));
        }
        let ru_ptr = if has_ru {
            &mut ru as *mut libc::rusage
        } else {
            std::ptr::null_mut()
        };
        let r = unsafe {
            libc::syscall(
                libc::SYS_waitid,
                idtype as libc::c_long,
                id as libc::c_long,
                &mut info as *mut libc::siginfo_t,
                options as libc::c_long,
                ru_ptr,
            ) as libc::c_int
        };
        (r, has_ru.then_some(ru))
    };
    #[cfg(not(target_os = "linux"))]
    let (r, ru): (libc::c_int, Option<libc::rusage>) = (
        unsafe {
            libc::waitid(
                idtype as libc::idtype_t,
                id as libc::id_t,
                &mut info,
                options as libc::c_int,
            )
        },
        None,
    );
    if r == -1 {
        set_last_error(vm, errno());
        return Zval::Bool(false);
    }
    if info.si_signo > 0 {
        let s = SigInfo::from_native(libc::SIGCHLD, &info);
        set_ref(
            a.get(2).as_deref(),
            Zval::arr(siginfo_to_zval(libc::SIGCHLD as i64, &s)),
        );
        if let Some(ru) = ru {
            set_ref(a.get(4).as_deref(), Zval::arr(rusage_to_array(&ru)));
        }
    }
    Zval::Bool(true)
}

fn status_arg(a: &CallArgs) -> libc::c_int {
    crate::vm::ops::to_long(&arg(a, 0)) as libc::c_int
}

fn wifexited(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Bool(libc::WIFEXITED(status_arg(a)))
}

fn wifstopped(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Bool(libc::WIFSTOPPED(status_arg(a)))
}

fn wifsignaled(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Bool(libc::WIFSIGNALED(status_arg(a)))
}

fn wifcontinued(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Bool(libc::WIFCONTINUED(status_arg(a)))
}

fn wexitstatus(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    zl(libc::WEXITSTATUS(status_arg(a)) as i64)
}

fn wtermsig(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    zl(libc::WTERMSIG(status_arg(a)) as i64)
}

fn wstopsig(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    zl(libc::WSTOPSIG(status_arg(a)) as i64)
}

// ---- pcntl_exec ---------------------------------------------------------------

fn cstring(b: &[u8]) -> std::ffi::CString {
    // callers have already rejected NUL bytes
    std::ffi::CString::new(
        b.iter()
            .copied()
            .take_while(|&c| c != 0)
            .collect::<Vec<u8>>(),
    )
    .unwrap_or_default()
}

/// `try_convert_to_string`: a stringable object converts, anything else throws
/// the standard "could not be converted to string" error.
fn elem_string(vm: &mut Vm, v: &Zval) -> Option<ZStr> {
    vm.to_zstr(v)
}

fn exec(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    // ZPP sees ZEND_NUM_ARGS(): the declared `= []` defaults are filled by the
    // engine, but passing no `$env_vars` must inherit the environment rather
    // than exec with an empty one.
    let n = nargs(vm);
    let path_b = vm.zval_to_bytes_silent(&arg(a, 0));
    if path_b.contains(&0) {
        // Z_PARAM_PATH reports this itself
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    let path = cstring(&path_b);
    let mut argv_store: Vec<std::ffi::CString> = vec![path.clone()];
    if n > 1 {
        let Zval::Arr(args) = arg(a, 1) else {
            return Zval::Bool(false);
        };
        for (_, v) in args.iter() {
            let Some(s) = elem_string(vm, &v) else {
                return Zval::Null;
            };
            if s.as_bytes().contains(&0) {
                vm.arg_value_error(2, "individual argument must not contain null bytes");
                return Zval::Null;
            }
            argv_store.push(cstring(s.as_bytes()));
        }
    }
    let mut argv: Vec<*const libc::c_char> = argv_store.iter().map(|c| c.as_ptr()).collect();
    argv.push(std::ptr::null());

    let mut env_store: Vec<std::ffi::CString> = Vec::new();
    let with_env = n > 2;
    if with_env {
        let Zval::Arr(env) = arg(a, 2) else {
            return Zval::Bool(false);
        };
        for (k, v) in env.iter() {
            let Some(val) = elem_string(vm, &v) else {
                return Zval::Null;
            };
            if val.as_bytes().contains(&0) {
                vm.arg_value_error(
                    3,
                    "value for environment variable must not contain null bytes",
                );
                return Zval::Null;
            }
            // putenv() allows integer keys
            let key: Vec<u8> = match &*k {
                Key::Int(n) => n.to_string().into_bytes(),
                Key::Str(s) => s.as_bytes().to_vec(),
            };
            if key.contains(&0) {
                vm.arg_value_error(
                    3,
                    "name for environment variable must not contain null bytes",
                );
                return Zval::Null;
            }
            let mut pair = key;
            pair.push(b'=');
            pair.extend_from_slice(val.as_bytes());
            env_store.push(cstring(&pair));
        }
    }
    let mut envp: Vec<*const libc::c_char> = env_store.iter().map(|c| c.as_ptr()).collect();
    envp.push(std::ptr::null());

    // SAFETY: both vectors are NUL-terminated arrays of valid C strings.
    let r = unsafe {
        if with_env {
            libc::execve(path.as_ptr(), argv.as_ptr(), envp.as_ptr())
        } else {
            libc::execv(path.as_ptr(), argv.as_ptr())
        }
    };
    if r == -1 {
        let e = errno();
        set_last_error(vm, e);
        vm.warn(format!(
            "pcntl_exec(): Error has occurred: (errno {e}) {}",
            String::from_utf8_lossy(&strerror_text(e))
        ));
    }
    Zval::Bool(false)
}

// ---- pcntl_signal ---------------------------------------------------------------

fn signal(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let signo = crate::vm::ops::to_long(&arg(a, 0));
    if signo < 1 {
        vm.arg_value_error(1, "must be greater than or equal to 1");
        return Zval::Null;
    }
    if signo >= NSIG {
        vm.arg_value_error(1, &format!("must be less than {NSIG}"));
        return Zval::Null;
    }
    let handler = arg(a, 1);
    // restart_syscalls was "not explicitly given" for an explicit null too
    // (Z_PARAM_BOOL_OR_NULL sets its is_null flag)
    let restart_explicit = nargs(vm) > 2 && !arg(a, 2).is_null();
    let mut restart = true;
    if restart_explicit {
        restart = crate::vm::ops::truthy(&arg(a, 2));
    } else if signo == libc::SIGALRM as i64 {
        // SIGALRM keeps its historical restart_syscalls=false default
        restart = false;
    }

    if let Zval::Long(code) = handler {
        if code != libc::SIG_DFL as i64 && code != libc::SIG_IGN as i64 {
            vm.arg_value_error(
                2,
                "must be either SIG_DFL or SIG_IGN when an integer value is given",
            );
            return Zval::Null;
        }
        if !install(
            signo as libc::c_int,
            code as libc::sighandler_t,
            restart,
            false,
        ) {
            set_last_error(vm, errno());
            vm.warn("pcntl_signal(): Error assigning signal");
            return Zval::Bool(false);
        }
        set_handler(vm, signo, Zval::Long(code));
        return Zval::Bool(true);
    }

    if !vm.is_callable(&handler, None) {
        set_last_error(vm, libc::EINVAL);
        vm.arg_type_error(
            2,
            &format!(
                "must be of type callable|int, {} given",
                handler.value_name()
            ),
        );
        return Zval::Null;
    }
    // register with the OS first, so a failure does not record a handler that
    // was never installed
    if !install(
        signo as libc::c_int,
        signal_handler as *const () as libc::sighandler_t,
        restart,
        true,
    ) {
        set_last_error(vm, errno());
        vm.warn("pcntl_signal(): Error assigning signal");
        return Zval::Bool(false);
    }
    set_handler(vm, signo, handler);
    Zval::Bool(true)
}

fn signal_get_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let signo = crate::vm::ops::to_long(&arg(a, 0));
    let sigmax = NSIG - 1;
    if !(1..=sigmax).contains(&signo) {
        vm.arg_value_error(1, &format!("must be between 1 and {sigmax}"));
        return Zval::Null;
    }
    match handler_of(vm, signo) {
        Some(h) => h,
        None => zl(libc::SIG_DFL as i64),
    }
}

fn signal_dispatch(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    dispatch(vm);
    Zval::Bool(true)
}

fn async_signals(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let v = arg(a, 0);
    if nargs(vm) == 0 || v.is_null() {
        return Zval::Bool(vm.ext.pcntl_mut().async_signals);
    }
    let old = vm.ext.pcntl_mut().async_signals;
    let on = crate::vm::ops::truthy(&v);
    vm.ext.pcntl_mut().async_signals = on;
    ASYNC.store(on, Ordering::Release);
    Zval::Bool(old)
}

fn alarm(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = crate::vm::ops::to_long(&arg(a, 0));
    zl(unsafe { libc::alarm(s as libc::c_uint) } as i64)
}

fn get_last_error(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    zl(vm.ext.pcntl_mut().last_error as i64)
}

fn strerror(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let e = crate::vm::ops::to_long(&arg(a, 0)) as libc::c_int;
    zs(strerror_text(e))
}

// ---- sigprocmask -------------------------------------------------------------

/// `php_pcntl_set_user_signal_infos` (pcntl.c:908).
fn user_signal_set(
    vm: &mut Vm,
    signals: &ZArray,
    argno: usize,
    allow_empty: bool,
) -> Option<libc::sigset_t> {
    if !allow_empty && signals.is_empty() {
        vm.arg_value_error(argno, "must not be empty");
        return None;
    }
    let mut set: libc::sigset_t = unsafe { std::mem::zeroed() };
    clear_errno();
    // SAFETY: sigemptyset on a zeroed sigset_t
    if unsafe { libc::sigemptyset(&mut set) } != 0 {
        let e = errno();
        set_last_error(vm, e);
        vm.warn(format!(
            "pcntl_sigprocmask(): {}",
            String::from_utf8_lossy(&strerror_text(e))
        ));
        return None;
    }
    let values: ArraySnapshot<Zval> = signals.map_entries_owned(|_, v| v.deref());
    for v in values {
        // `zval_try_get_long`: weak coercion, a failure is a TypeError
        let tmp = match &v {
            Zval::Long(l) => *l,
            _ => match vm.parse_arg_long_weak(&v) {
                Some(Some(l)) => l,
                _ => {
                    vm.arg_type_error(
                        argno,
                        &format!("signals must be of type int, {} given", v.value_name()),
                    );
                    return None;
                }
            },
        };
        if !(1..NSIG).contains(&tmp) {
            vm.arg_value_error(
                argno,
                &format!("signals must be between 1 and {}", NSIG - 1),
            );
            return None;
        }
        clear_errno();
        // SAFETY: `set` was initialised by sigemptyset
        if unsafe { libc::sigaddset(&mut set, tmp as libc::c_int) } != 0 {
            let e = errno();
            set_last_error(vm, e);
            vm.warn(format!(
                "pcntl_sigprocmask(): {}",
                String::from_utf8_lossy(&strerror_text(e))
            ));
            return None;
        }
    }
    Some(set)
}

fn sigprocmask(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let how = crate::vm::ops::to_long(&arg(a, 0));
    if how != libc::SIG_BLOCK as i64
        && how != libc::SIG_UNBLOCK as i64
        && how != libc::SIG_SETMASK as i64
    {
        vm.arg_value_error(1, "must be one of SIG_BLOCK, SIG_UNBLOCK, or SIG_SETMASK");
        return Zval::Null;
    }
    let signals = match arg(a, 1) {
        Zval::Arr(x) => x,
        _ => return Zval::Bool(false),
    };
    let mut old: libc::sigset_t = unsafe { std::mem::zeroed() };
    clear_errno();
    // SAFETY: sigemptyset on a zeroed set
    if unsafe { libc::sigemptyset(&mut old) } != 0 {
        let e = errno();
        set_last_error(vm, e);
        vm.warn(format!(
            "pcntl_sigprocmask(): {}",
            String::from_utf8_lossy(&strerror_text(e))
        ));
        return Zval::Bool(false);
    }
    let allow_empty = how == libc::SIG_SETMASK as i64;
    let Some(set) = user_signal_set(vm, &signals, 2, allow_empty) else {
        return Zval::Bool(false);
    };
    // SAFETY: both sets are initialised
    if unsafe { libc::sigprocmask(how as libc::c_int, &set, &mut old) } != 0 {
        let e = errno();
        set_last_error(vm, e);
        vm.warn(format!(
            "pcntl_sigprocmask(): {}",
            String::from_utf8_lossy(&strerror_text(e))
        ));
        return Zval::Bool(false);
    }
    // zend_try_array_init always installs a fresh empty array
    if has_arg(a, 2) {
        init_out_array(a.get(2).as_deref());
        let mut out = ZArray::new();
        for signo in 1..NSIG {
            // SAFETY: `old` was filled by sigprocmask
            if unsafe { libc::sigismember(&old, signo as libc::c_int) } == 1 {
                out.push(zl(signo));
            }
        }
        set_ref(a.get(2).as_deref(), Zval::arr(out));
    }
    Zval::Bool(true)
}

// ---- priorities ----------------------------------------------------------------

fn getpriority(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let who = if nargs(vm) > 1 {
        crate::vm::ops::to_long(&arg(a, 1))
    } else {
        libc::PRIO_PROCESS as i64
    };
    let pid = if nargs(vm) > 0 && !arg(a, 0).is_null() {
        crate::vm::ops::to_long(&arg(a, 0))
    } else {
        0
    };
    // any returned value is valid, so errno must be cleared first
    clear_errno();
    let pri = unsafe { libc::getpriority(who as _, pid as libc::id_t) };
    let e = errno();
    if e != 0 {
        set_last_error(vm, e);
        match e {
            libc::ESRCH => vm.warn(format!(
                "pcntl_getpriority(): Error {e}: No process was located using the given parameters"
            )),
            libc::EINVAL => {
                #[cfg(target_os = "macos")]
                if who != libc::PRIO_PGRP as i64
                    && who != libc::PRIO_USER as i64
                    && who != libc::PRIO_PROCESS as i64
                    && who != libc::PRIO_DARWIN_THREAD as i64
                {
                    vm.arg_value_error(
                        2,
                        "must be one of PRIO_PGRP, PRIO_USER, PRIO_PROCESS or PRIO_DARWIN_THREAD",
                    );
                } else if who == libc::PRIO_DARWIN_THREAD as i64 && pid != 0 {
                    vm.arg_value_error(
                        1,
                        "must be 0 (zero) if PRIO_DARWIN_THREAD is provided as second parameter",
                    );
                } else {
                    vm.arg_value_error(1, "is not a valid process, process group, or user ID");
                }
                #[cfg(not(target_os = "macos"))]
                vm.arg_value_error(2, "must be one of PRIO_PGRP, PRIO_USER, or PRIO_PROCESS");
                return Zval::Null;
            }
            _ => vm.warn(format!(
                "pcntl_getpriority(): Unknown error {e} has occurred"
            )),
        }
        return Zval::Bool(false);
    }
    zl(pri as i64)
}

fn setpriority(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let pri = crate::vm::ops::to_long(&arg(a, 0));
    let who = if nargs(vm) > 2 {
        crate::vm::ops::to_long(&arg(a, 2))
    } else {
        libc::PRIO_PROCESS as i64
    };
    let pid = if nargs(vm) > 1 && !arg(a, 1).is_null() {
        crate::vm::ops::to_long(&arg(a, 1))
    } else {
        0
    };
    let r = unsafe { libc::setpriority(who as _, pid as libc::id_t, pri as libc::c_int) };
    if r != 0 {
        let e = errno();
        set_last_error(vm, e);
        match e {
            libc::ESRCH => vm.warn(format!(
                "pcntl_setpriority(): Error {e}: No process was located using the given parameters"
            )),
            libc::EINVAL => {
                #[cfg(target_os = "macos")]
                if who != libc::PRIO_PGRP as i64
                    && who != libc::PRIO_USER as i64
                    && who != libc::PRIO_PROCESS as i64
                    && who != libc::PRIO_DARWIN_THREAD as i64
                {
                    vm.arg_value_error(
                        3,
                        "must be one of PRIO_PGRP, PRIO_USER, PRIO_PROCESS or PRIO_DARWIN_THREAD",
                    );
                } else if who == libc::PRIO_DARWIN_THREAD as i64 && pid != 0 {
                    vm.arg_value_error(
                        2,
                        "must be 0 (zero) if PRIO_DARWIN_THREAD is provided as second parameter",
                    );
                } else if who == libc::PRIO_DARWIN_THREAD as i64
                    && pid == 0
                    && pri != 0
                    && pri != libc::PRIO_DARWIN_BG as i64
                {
                    vm.arg_value_error(
                        1,
                        "must be either 0 (zero) or PRIO_DARWIN_BG, for mode PRIO_DARWIN_THREAD",
                    );
                } else {
                    vm.arg_value_error(2, "is not a valid process, process group, or user ID");
                }
                #[cfg(not(target_os = "macos"))]
                vm.arg_value_error(3, "must be one of PRIO_PGRP, PRIO_USER, or PRIO_PROCESS");
                return Zval::Null;
            }
            libc::EPERM => vm.warn(format!(
                "pcntl_setpriority(): Error {e}: A process was located, but neither its effective nor real user ID matched the effective user ID of the caller"
            )),
            libc::EACCES => vm.warn(format!(
                "pcntl_setpriority(): Error {e}: Only a super user may attempt to increase the process priority"
            )),
            _ => vm.warn(format!("pcntl_setpriority(): Unknown error {e} has occurred")),
        }
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

// ---- QoS (macOS) ---------------------------------------------------------------

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn pthread_get_qos_class_np(
        thread: libc::pthread_t,
        qos_class: *mut u32,
        relative_priority: *mut libc::c_int,
    ) -> libc::c_int;
    fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: libc::c_int)
    -> libc::c_int;
}

#[cfg(target_os = "macos")]
const QOS_USER_INTERACTIVE: u32 = 0x21;
#[cfg(target_os = "macos")]
const QOS_USER_INITIATED: u32 = 0x19;
#[cfg(target_os = "macos")]
const QOS_DEFAULT: u32 = 0x15;
#[cfg(target_os = "macos")]
const QOS_UTILITY: u32 = 0x11;
#[cfg(target_os = "macos")]
const QOS_BACKGROUND: u32 = 0x09;

#[cfg(target_os = "macos")]
fn qos_class_of(o: &ZObj) -> u32 {
    match crate::builtins::enums::case_name(o).as_bytes() {
        b"UserInteractive" => QOS_USER_INTERACTIVE,
        b"UserInitiated" => QOS_USER_INITIATED,
        b"Utility" => QOS_UTILITY,
        b"Background" => QOS_BACKGROUND,
        _ => QOS_DEFAULT,
    }
}

#[cfg(target_os = "macos")]
fn getqos_class(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut class: u32 = 0;
    // SAFETY: pthread_self() is always valid; the out pointer is ours.
    let r =
        unsafe { pthread_get_qos_class_np(libc::pthread_self(), &mut class, std::ptr::null_mut()) };
    if r != 0 {
        set_last_error(vm, errno());
        vm.plain_error(format!("invalid QOS class {class}"));
        return Zval::Null;
    }
    let Some(ce) = vm.find_class_noload(b"pcntl\\qosclass") else {
        return Zval::Null;
    };
    let name = match class {
        QOS_USER_INTERACTIVE => "UserInteractive",
        QOS_USER_INITIATED => "UserInitiated",
        QOS_UTILITY => "Utility",
        QOS_BACKGROUND => "Background",
        _ => "Default",
    };
    crate::builtins::enums::enum_case(vm, &ce, &ZStr::from(name)).unwrap_or(Zval::Null)
}

#[cfg(target_os = "macos")]
fn setqos_class(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let class = match arg(a, 0) {
        Zval::Obj(o) => qos_class_of(&o),
        _ => QOS_DEFAULT,
    };
    if unsafe { pthread_set_qos_class_self_np(class, 0) } != 0 {
        set_last_error(vm, errno());
        vm.plain_error("pcntl_setqos_class failed");
    }
    Zval::Null
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("pcntl", "pcntl_fork" => fork() -> int),
    php_function!("pcntl", "pcntl_waitpid" => waitpid(
        php_param!(process_id: int),
        php_param!(&status: none),
        php_param!(flags: int = php_default!(0)),
        php_param!(&resource_usage: none = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> int),
    php_function!("pcntl", "pcntl_wait" => wait(
        php_param!(&status: none),
        php_param!(flags: int = php_default!(0)),
        php_param!(&resource_usage: none = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> int),
    php_function!("pcntl", "pcntl_waitid" => waitid(
        php_param!(idtype: int = php_constant_default!(P_ALL)),
        php_param!(id: (null|int) = php_default!(null)),
        php_param!(&info: none = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(flags: int = php_constant_default!(WEXITED)),
        php_param!(&resource_usage: none = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> bool),
    php_function!("pcntl", "pcntl_signal" => signal(
        php_param!(signal: int),
        php_param!(handler: none),
        php_param!(restart_syscalls: bool = php_default!(true))
    ) -> bool),
    php_function!("pcntl", "pcntl_signal_get_handler" => signal_get_handler(php_param!(signal: int)) -> none),
    php_function!("pcntl", "pcntl_signal_dispatch" => signal_dispatch() -> bool),
    php_function!("pcntl", "pcntl_sigprocmask" => sigprocmask(
        php_param!(mode: int),
        php_param!(signals: array),
        php_param!(&old_signals: none = php_default!(null))
    ) -> bool),
    php_function!("pcntl", "pcntl_wifexited" => wifexited(php_param!(status: int)) -> bool),
    php_function!("pcntl", "pcntl_wifstopped" => wifstopped(php_param!(status: int)) -> bool),
    php_function!("pcntl", "pcntl_wifcontinued" => wifcontinued(php_param!(status: int)) -> bool),
    php_function!("pcntl", "pcntl_wifsignaled" => wifsignaled(php_param!(status: int)) -> bool),
    php_function!("pcntl", "pcntl_wexitstatus" => wexitstatus(php_param!(status: int)) -> (false|int)),
    php_function!("pcntl", "pcntl_wtermsig" => wtermsig(php_param!(status: int)) -> (false|int)),
    php_function!("pcntl", "pcntl_wstopsig" => wstopsig(php_param!(status: int)) -> (false|int)),
    php_function!("pcntl", "pcntl_exec" => exec(
        php_param!(path: string),
        php_param!(args: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(env_vars: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> false),
    php_function!("pcntl", "pcntl_alarm" => alarm(php_param!(seconds: int)) -> int),
    php_function!("pcntl", "pcntl_get_last_error" => get_last_error() -> int),
    php_function!("pcntl", "pcntl_errno" => get_last_error() -> int),
    php_function!("pcntl", "pcntl_strerror" => strerror(php_param!(error_code: int)) -> string),
    php_function!("pcntl", "pcntl_async_signals" => async_signals(
        php_param!(enable: (bool|null) = php_default!(null))
    ) -> bool),
    php_function!("pcntl", "pcntl_getpriority" => getpriority(
        php_param!(process_id: (null|int) = php_default!(null)),
        php_param!(mode: int = php_constant_default!(PRIO_PROCESS))
    ) -> (false|int)),
    php_function!("pcntl", "pcntl_setpriority" => setpriority(
        php_param!(priority: int),
        php_param!(process_id: (null|int) = php_default!(null)),
        php_param!(mode: int = php_constant_default!(PRIO_PROCESS))
    ) -> bool),
    #[cfg(target_os = "macos")]
    php_function!("pcntl", "pcntl_getqos_class" => getqos_class() -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Pcntl\x5cQosClass"))] }]),
    #[cfg(target_os = "macos")]
    php_function!("pcntl", "pcntl_setqos_class" => setqos_class(
        php_param!(qos_class: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Pcntl\x5cQosClass"))] }] = ("Pcntl\\QosClass::Default", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"Pcntl\x5cQosClass"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"Pcntl\x5cQosClass"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"Default")))) }))
    ) -> void),
];
