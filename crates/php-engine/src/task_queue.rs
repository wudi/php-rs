//! In-process asynchronous background PHP task queue (`phprs_task_*`).
//!
//! Bridges HTTP request workers (and CLI scripts) to a pool of dedicated
//! background PHP task worker threads without any external broker:
//! - Payloads and return values cross threads via [`SharedVal`] (zero
//!   serialization, zero `Rc` sharing, strict `mem::pause()` isolation).
//! - Supports both **PHP callables** (e.g. `'App\\Jobs\\Mailer::send'` or
//!   `'compute_report'`, hydrated instantly via Super Preload / `.phprs-idx`)
//!   and **PHP script files** (e.g. `__DIR__ . '/jobs/report.php'`, where
//!   `return $val;` becomes the task result).
//! - Supports delayed scheduling (`delay_ms`), bounded automatic retries
//!   (`max_retries` + `retry_delay_ms`), cooperative cancellation
//!   (`phprs_task_cancel`), zero-busy-wait `Condvar` awaiting
//!   (`phprs_task_await`), and live telemetry (`phprs_task_stats` + Prometheus).
//!
//! # Differential Parity
//! The `phprs_task_*` functions are lazily resolved in `Vm::find_function`
//! *only* when `vm.task_queue.is_some()`, preserving 100% byte-identical
//! `php -n` behavior for standard CLI invocations.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::array::{Key, ZArray};
use crate::constexpr::CExpr;
use crate::func::{BuiltinFn, Func, FuncBody, ParamInfo, acc};
use crate::shared_store::SharedVal;
use crate::types::{TypeDecl, mask};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// Default maximum pending + delayed tasks queued in memory.
pub const DEFAULT_MAX_QUEUE: usize = 16_384;

/// Default maximum completed/failed/cancelled task records retained for status/await queries.
pub const DEFAULT_MAX_RETAINED: usize = 8_192;

/// Default per-task execution timeout in milliseconds (30 seconds).
pub const DEFAULT_TASK_TIMEOUT_MS: u64 = 30_000;

/// Default completed task result retention TTL in seconds (5 minutes).
pub const DEFAULT_TASK_TTL_SECS: u64 = 300;

/// Configuration bounds for [`TaskQueue`].
#[derive(Clone, Copy, Debug)]
pub struct TaskQueueConfig {
    pub workers: usize,
    pub max_queue: usize,
    pub max_retained: usize,
}

impl Default for TaskQueueConfig {
    fn default() -> Self {
        Self {
            workers: 2,
            max_queue: DEFAULT_MAX_QUEUE,
            max_retained: DEFAULT_MAX_RETAINED,
        }
    }
}

/// Lifecycle state of a background task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Pending => "pending",
            TaskState::Running => "running",
            TaskState::Completed => "completed",
            TaskState::Failed => "failed",
            TaskState::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled
        )
    }
}

/// Per-dispatch options parsed from PHP's `$options` array.
#[derive(Clone, Copy, Debug)]
pub struct DispatchOptions {
    pub delay_ms: u64,
    pub timeout_ms: u64,
    pub max_retries: u32,
    pub retry_delay_ms: u64,
    pub ttl_secs: u64,
}

impl Default for DispatchOptions {
    fn default() -> Self {
        Self {
            delay_ms: 0,
            timeout_ms: DEFAULT_TASK_TIMEOUT_MS,
            max_retries: 0,
            retry_delay_ms: 100,
            ttl_secs: DEFAULT_TASK_TTL_SECS,
        }
    }
}

/// Unit of work popped by a background PHP task worker thread.
#[derive(Clone, Debug)]
pub struct TaskJob {
    pub id: u64,
    pub target: String,
    pub payload: SharedVal,
    pub timeout_ms: u64,
    pub max_retries: u32,
    pub retry_delay_ms: u64,
    pub ttl_secs: u64,
}

/// Execution outcome reported by a task worker back to [`TaskQueue`].
#[derive(Debug)]
pub struct TaskOutcome {
    pub result: Result<SharedVal, String>,
    pub output: Vec<u8>,
    pub duration_us: u64,
}

/// Snapshot returned by [`TaskQueue::status`].
#[derive(Clone, Debug)]
pub struct TaskStatusSnapshot {
    pub id: u64,
    pub target: String,
    pub state: TaskState,
    pub attempts: u32,
    pub max_retries: u32,
    pub duration_us: u64,
    pub error: Option<String>,
}

/// Snapshot returned by [`TaskQueue::await_task`].
#[derive(Clone, Debug)]
pub struct TaskAwaitResult {
    pub id: u64,
    pub state: &'static str,
    pub result: SharedVal,
    pub output: Vec<u8>,
    pub error: Option<String>,
    pub attempts: u32,
    pub duration_us: u64,
}

/// Aggregate telemetry for `phprs_task_stats()` and Prometheus `/metrics`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskQueueStats {
    pub workers: usize,
    pub pending: usize,
    pub delayed: usize,
    pub running: usize,
    pub dispatched: u64,
    pub completed: u64,
    pub failed: u64,
    pub retried: u64,
    pub cancelled: u64,
    pub retained: usize,
}

#[derive(Clone, Debug)]
struct TaskRecord {
    id: u64,
    target: String,
    state: TaskState,
    attempts: u32,
    max_retries: u32,
    duration_us: u64,
    result: SharedVal,
    output: Vec<u8>,
    error: Option<String>,
    expires_at: Option<Instant>,
}

struct QueueInner {
    ready: VecDeque<u64>,
    delayed: BinaryHeap<Reverse<(Instant, u64)>>,
    jobs: HashMap<u64, TaskJob>,
    records: HashMap<u64, TaskRecord>,
    finished_order: VecDeque<u64>,
    running: usize,
    closed: bool,
}

/// Thread-safe in-process asynchronous task queue shared across HTTP and task workers.
pub struct TaskQueue {
    cfg: TaskQueueConfig,
    next_id: AtomicU64,
    inner: Mutex<QueueInner>,
    dispatch_cv: Condvar,
    done_cv: Condvar,
    workers_configured: AtomicUsize,
    dispatched_total: AtomicU64,
    completed_total: AtomicU64,
    failed_total: AtomicU64,
    retried_total: AtomicU64,
    cancelled_total: AtomicU64,
}

impl TaskQueue {
    pub fn new(cfg: TaskQueueConfig) -> Self {
        let _paused = crate::mem::pause();
        Self {
            cfg,
            next_id: AtomicU64::new(1),
            inner: Mutex::new(QueueInner {
                ready: VecDeque::new(),
                delayed: BinaryHeap::new(),
                jobs: HashMap::new(),
                records: HashMap::new(),
                finished_order: VecDeque::new(),
                running: 0,
                closed: false,
            }),
            dispatch_cv: Condvar::new(),
            done_cv: Condvar::new(),
            workers_configured: AtomicUsize::new(cfg.workers),
            dispatched_total: AtomicU64::new(0),
            completed_total: AtomicU64::new(0),
            failed_total: AtomicU64::new(0),
            retried_total: AtomicU64::new(0),
            cancelled_total: AtomicU64::new(0),
        }
    }

    pub fn set_worker_count(&self, n: usize) {
        self.workers_configured.store(n, Ordering::Relaxed);
    }

    /// Enqueue a background task and return its monotonic task ID.
    pub fn dispatch(
        &self,
        target: String,
        payload: SharedVal,
        opts: DispatchOptions,
    ) -> Result<u64, String> {
        let _paused = crate::mem::pause();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Err("task queue is shutting down".to_string());
        }
        if guard.jobs.len() >= self.cfg.max_queue {
            return Err(format!(
                "task queue capacity exceeded (max_queue={})",
                self.cfg.max_queue
            ));
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let job = TaskJob {
            id,
            target: target.clone(),
            payload,
            timeout_ms: opts.timeout_ms,
            max_retries: opts.max_retries,
            retry_delay_ms: opts.retry_delay_ms,
            ttl_secs: opts.ttl_secs,
        };
        guard.jobs.insert(id, job);
        guard.records.insert(
            id,
            TaskRecord {
                id,
                target,
                state: TaskState::Pending,
                attempts: 0,
                max_retries: opts.max_retries,
                duration_us: 0,
                result: SharedVal::Null,
                output: Vec::new(),
                error: None,
                expires_at: None,
            },
        );
        if opts.delay_ms > 0 {
            let run_at = Instant::now() + Duration::from_millis(opts.delay_ms);
            guard.delayed.push(Reverse((run_at, id)));
        } else {
            guard.ready.push_back(id);
        }
        self.dispatched_total.fetch_add(1, Ordering::Relaxed);
        self.dispatch_cv.notify_one();
        Ok(id)
    }

    /// Pop the next ready task for a background worker thread.
    ///
    /// Blocks efficiently on a `Condvar` until a task is ready, a delayed task's
    /// scheduled instant arrives, or the queue is closed and drained.
    pub fn pop_next(&self) -> Option<TaskJob> {
        let _paused = crate::mem::pause();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let now = Instant::now();
            while let Some(&Reverse((run_at, id))) = guard.delayed.peek() {
                if run_at <= now {
                    guard.delayed.pop();
                    if guard.jobs.contains_key(&id) {
                        guard.ready.push_back(id);
                    }
                } else {
                    break;
                }
            }

            while let Some(id) = guard.ready.pop_front() {
                if let Some(job) = guard.jobs.remove(&id) {
                    guard.running += 1;
                    if let Some(rec) = guard.records.get_mut(&id) {
                        rec.state = TaskState::Running;
                        rec.attempts = rec.attempts.saturating_add(1);
                    }
                    return Some(job);
                }
            }

            if guard.closed {
                return None;
            }

            if let Some(&Reverse((next_at, _))) = guard.delayed.peek() {
                let wait = next_at.saturating_duration_since(Instant::now());
                if wait.is_zero() {
                    continue;
                }
                let (g, _) = self
                    .dispatch_cv
                    .wait_timeout(guard, wait)
                    .unwrap_or_else(|e| e.into_inner());
                guard = g;
            } else {
                guard = self
                    .dispatch_cv
                    .wait(guard)
                    .unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    /// Report completion or failure of a popped [`TaskJob`].
    ///
    /// Automatically re-schedules failed tasks while `attempts <= max_retries`
    /// and the queue is still open.
    pub fn finish_job(&self, job: TaskJob, outcome: TaskOutcome) {
        let _paused = crate::mem::pause();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.running = guard.running.saturating_sub(1);

        let attempts = guard.records.get(&job.id).map(|r| r.attempts).unwrap_or(1);
        match outcome.result {
            Ok(val) => {
                if let Some(rec) = guard.records.get_mut(&job.id) {
                    rec.state = TaskState::Completed;
                    rec.result = val;
                    rec.output = outcome.output;
                    rec.error = None;
                    rec.duration_us = rec.duration_us.saturating_add(outcome.duration_us);
                    rec.expires_at = Some(Instant::now() + Duration::from_secs(job.ttl_secs));
                }
                guard.finished_order.push_back(job.id);
                self.prune_finished_locked(&mut guard);
                self.completed_total.fetch_add(1, Ordering::Relaxed);
                self.done_cv.notify_all();
            }
            Err(err_msg) => {
                if !guard.closed && attempts <= job.max_retries {
                    if let Some(rec) = guard.records.get_mut(&job.id) {
                        rec.state = TaskState::Pending;
                        rec.error = Some(err_msg);
                        rec.duration_us = rec.duration_us.saturating_add(outcome.duration_us);
                    }
                    let id = job.id;
                    let delay_ms = job.retry_delay_ms;
                    guard.jobs.insert(id, job);
                    if delay_ms > 0 {
                        let run_at = Instant::now() + Duration::from_millis(delay_ms);
                        guard.delayed.push(Reverse((run_at, id)));
                    } else {
                        guard.ready.push_back(id);
                    }
                    self.retried_total.fetch_add(1, Ordering::Relaxed);
                    self.dispatch_cv.notify_one();
                } else {
                    if let Some(rec) = guard.records.get_mut(&job.id) {
                        rec.state = TaskState::Failed;
                        rec.result = SharedVal::Null;
                        rec.output = outcome.output;
                        rec.error = Some(err_msg);
                        rec.duration_us = rec.duration_us.saturating_add(outcome.duration_us);
                        rec.expires_at = Some(Instant::now() + Duration::from_secs(job.ttl_secs));
                    }
                    guard.finished_order.push_back(job.id);
                    self.prune_finished_locked(&mut guard);
                    self.failed_total.fetch_add(1, Ordering::Relaxed);
                    self.done_cv.notify_all();
                }
            }
        }
    }

    /// Cancel a pending or delayed task before a worker starts executing it.
    pub fn cancel(&self, id: u64) -> bool {
        let _paused = crate::mem::pause();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(job) = guard.jobs.remove(&id) else {
            return false;
        };
        if let Some(rec) = guard.records.get_mut(&id) {
            rec.state = TaskState::Cancelled;
            rec.expires_at = Some(Instant::now() + Duration::from_secs(job.ttl_secs));
        }
        guard.finished_order.push_back(id);
        self.prune_finished_locked(&mut guard);
        self.cancelled_total.fetch_add(1, Ordering::Relaxed);
        self.done_cv.notify_all();
        true
    }

    /// Query the current status snapshot of task `id`.
    pub fn status(&self, id: u64) -> Option<TaskStatusSnapshot> {
        let _paused = crate::mem::pause();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rec = guard.records.get(&id)?;
        if rec.expires_at.is_some_and(|exp| exp <= Instant::now()) {
            return None;
        }
        Some(TaskStatusSnapshot {
            id: rec.id,
            target: rec.target.clone(),
            state: rec.state,
            attempts: rec.attempts,
            max_retries: rec.max_retries,
            duration_us: rec.duration_us,
            error: rec.error.clone(),
        })
    }

    /// Block efficiently until task `id` finishes or `timeout` elapses.
    ///
    /// Calls `should_abort()` periodically so PHP `max_execution_time` timers
    /// can interrupt long waits cleanly.
    pub fn await_task<F>(
        &self,
        id: u64,
        timeout: Duration,
        mut should_abort: F,
    ) -> Option<TaskAwaitResult>
    where
        F: FnMut() -> bool,
    {
        let _paused = crate::mem::pause();
        let deadline = Instant::now() + timeout;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let rec = guard.records.get(&id)?;
            if rec.state.is_terminal() {
                return Some(TaskAwaitResult {
                    id: rec.id,
                    state: rec.state.as_str(),
                    result: rec.result.clone(),
                    output: rec.output.clone(),
                    error: rec.error.clone(),
                    attempts: rec.attempts,
                    duration_us: rec.duration_us,
                });
            }
            let now = Instant::now();
            if now >= deadline || should_abort() {
                return Some(TaskAwaitResult {
                    id: rec.id,
                    state: "timeout",
                    result: SharedVal::Null,
                    output: Vec::new(),
                    error: rec.error.clone(),
                    attempts: rec.attempts,
                    duration_us: rec.duration_us,
                });
            }
            let step = (deadline - now).min(Duration::from_millis(50));
            let (g, _) = self
                .done_cv
                .wait_timeout(guard, step)
                .unwrap_or_else(|e| e.into_inner());
            guard = g;
        }
    }

    /// Snapshot live queue metrics for PHP `phprs_task_stats()` and Prometheus.
    pub fn stats(&self) -> TaskQueueStats {
        let _paused = crate::mem::pause();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let delayed = guard.delayed.len();
        let pending = guard.jobs.len().saturating_sub(delayed);
        TaskQueueStats {
            workers: self.workers_configured.load(Ordering::Relaxed),
            pending,
            delayed,
            running: guard.running,
            dispatched: self.dispatched_total.load(Ordering::Relaxed),
            completed: self.completed_total.load(Ordering::Relaxed),
            failed: self.failed_total.load(Ordering::Relaxed),
            retried: self.retried_total.load(Ordering::Relaxed),
            cancelled: self.cancelled_total.load(Ordering::Relaxed),
            retained: guard.records.len(),
        }
    }

    /// Stop accepting new tasks, drain ready tasks, and wake all idle task workers.
    pub fn close(&self) {
        let _paused = crate::mem::pause();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        self.dispatch_cv.notify_all();
        self.done_cv.notify_all();
    }

    fn prune_finished_locked(&self, guard: &mut QueueInner) {
        let now = Instant::now();
        while let Some(&front_id) = guard.finished_order.front() {
            let expired = guard
                .records
                .get(&front_id)
                .and_then(|r| r.expires_at)
                .is_some_and(|exp| exp <= now);
            let over_cap = guard.records.len() > self.cfg.max_retained;
            if expired || over_cap {
                guard.finished_order.pop_front();
                if let Some(rec) = guard.records.get(&front_id)
                    && rec.state.is_terminal()
                {
                    guard.records.remove(&front_id);
                }
            } else {
                break;
            }
        }
    }
}

// ---- PHP Builtins (lazily resolved when `vm.task_queue.is_some()`) ------------------------------

/// Returns true if `lcname` is one of the `phprs_task_*` builtins.
pub fn is_task_fn(lcname: &[u8]) -> bool {
    matches!(
        lcname,
        b"phprs_task_dispatch"
            | b"phprs_task_status"
            | b"phprs_task_await"
            | b"phprs_task_cancel"
            | b"phprs_task_payload"
            | b"phprs_task_id"
            | b"phprs_task_stats"
    )
}

fn param_req(name: &str, ty: Option<TypeDecl>) -> ParamInfo {
    let mut p = ParamInfo::new(name);
    p.ty = ty;
    p
}

fn param_opt(name: &str, ty: Option<TypeDecl>, default: CExpr, text: &str) -> ParamInfo {
    let mut p = ParamInfo::new(name);
    p.ty = ty;
    p.default = Some(default);
    p.default_text = Some(text.to_string());
    p
}

fn build_func(
    name: &'static [u8],
    params: Vec<ParamInfo>,
    required: u32,
    ret_type: Option<TypeDecl>,
    handler: BuiltinFn,
) -> Rc<Func> {
    let flags = acc::USER_ARG_INFO
        | if ret_type.is_some() {
            acc::HAS_RETURN_TYPE
        } else {
            0
        };
    Rc::new(Func {
        name: ZStr::from_slice(name),
        scope: None,
        flags,
        params,
        required,
        ret_type,
        body: FuncBody::Builtin(handler),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    })
}

/// Materialize one of the `phprs_task_*` builtin `Func` descriptors.
pub fn make_task_func(lcname: &[u8]) -> Option<Rc<Func>> {
    match lcname {
        b"phprs_task_dispatch" => Some(build_func(
            b"phprs_task_dispatch",
            vec![
                param_req("target", Some(TypeDecl::simple(mask::STRING))),
                param_opt("payload", None, CExpr::Lit(Zval::Null), "null"),
                param_opt(
                    "options",
                    Some(TypeDecl::simple(mask::ARRAY)),
                    CExpr::Array(Vec::new(), 0),
                    "[]",
                ),
            ],
            1,
            Some(TypeDecl::simple(mask::LONG)),
            fn_task_dispatch,
        )),
        b"phprs_task_status" => Some(build_func(
            b"phprs_task_status",
            vec![param_req("task_id", Some(TypeDecl::simple(mask::LONG)))],
            1,
            Some(TypeDecl::simple(mask::ARRAY | mask::NULL)),
            fn_task_status,
        )),
        b"phprs_task_await" => Some(build_func(
            b"phprs_task_await",
            vec![
                param_req("task_id", Some(TypeDecl::simple(mask::LONG))),
                param_opt(
                    "timeout_ms",
                    Some(TypeDecl::simple(mask::LONG)),
                    CExpr::Lit(Zval::Long(5000)),
                    "5000",
                ),
            ],
            1,
            Some(TypeDecl::simple(mask::ARRAY)),
            fn_task_await,
        )),
        b"phprs_task_cancel" => Some(build_func(
            b"phprs_task_cancel",
            vec![param_req("task_id", Some(TypeDecl::simple(mask::LONG)))],
            1,
            Some(TypeDecl::simple(mask::BOOL)),
            fn_task_cancel,
        )),
        b"phprs_task_payload" => Some(build_func(
            b"phprs_task_payload",
            vec![],
            0,
            None,
            fn_task_payload,
        )),
        b"phprs_task_id" => Some(build_func(
            b"phprs_task_id",
            vec![],
            0,
            Some(TypeDecl::simple(mask::LONG | mask::NULL)),
            fn_task_id,
        )),
        b"phprs_task_stats" => Some(build_func(
            b"phprs_task_stats",
            vec![],
            0,
            Some(TypeDecl::simple(mask::ARRAY)),
            fn_task_stats,
        )),
        _ => None,
    }
}

fn require_queue(vm: &mut Vm) -> Option<Arc<TaskQueue>> {
    match &vm.task_queue {
        Some(q) => Some(q.clone()),
        None => {
            vm.throw_error(
                "RuntimeException",
                "Background task queue is not enabled in this runtime".to_string(),
            );
            None
        }
    }
}

fn parse_dispatch_options(vm: &mut Vm, arr: &ZArray) -> Option<DispatchOptions> {
    let mut opts = DispatchOptions::default();
    for (k, v) in arr.iter() {
        let Key::Str(ks) = k else {
            continue;
        };
        let n = match v.deref() {
            Zval::Long(i) => i,
            Zval::Double(d) => d as i64,
            Zval::Bool(b) => b as i64,
            other => crate::vm::ops::to_long(&other),
        };
        match ks.as_bytes() {
            b"delay_ms" => {
                if n < 0 {
                    vm.throw_error(
                        "ValueError",
                        "phprs_task_dispatch(): option 'delay_ms' must be >= 0".to_string(),
                    );
                    return None;
                }
                opts.delay_ms = n as u64;
            }
            b"timeout_ms" => {
                if n < 0 {
                    vm.throw_error(
                        "ValueError",
                        "phprs_task_dispatch(): option 'timeout_ms' must be >= 0".to_string(),
                    );
                    return None;
                }
                opts.timeout_ms = n as u64;
            }
            b"max_retries" => {
                if !(0..=10).contains(&n) {
                    vm.throw_error(
                        "ValueError",
                        "phprs_task_dispatch(): option 'max_retries' must be between 0 and 10"
                            .to_string(),
                    );
                    return None;
                }
                opts.max_retries = n as u32;
            }
            b"retry_delay_ms" => {
                if n < 0 {
                    vm.throw_error(
                        "ValueError",
                        "phprs_task_dispatch(): option 'retry_delay_ms' must be >= 0".to_string(),
                    );
                    return None;
                }
                opts.retry_delay_ms = n as u64;
            }
            b"ttl" => {
                if n < 0 {
                    vm.throw_error(
                        "ValueError",
                        "phprs_task_dispatch(): option 'ttl' must be >= 0".to_string(),
                    );
                    return None;
                }
                opts.ttl_secs = n as u64;
            }
            _ => {}
        }
    }
    Some(opts)
}

fn fn_task_dispatch(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Null;
    };
    let target = match args.first().map(Zval::deref) {
        Some(Zval::Str(s)) => s.to_string_lossy(),
        _ => {
            vm.throw_error(
                "TypeError",
                "phprs_task_dispatch(): Argument #1 ($target) must be of type string".to_string(),
            );
            return Zval::Null;
        }
    };
    if target.is_empty() || target.contains('\0') {
        vm.throw_error(
            "ValueError",
            "phprs_task_dispatch(): Argument #1 ($target) must be a non-empty target without null bytes".to_string(),
        );
        return Zval::Null;
    }

    // Enforce filesystem sandbox before queueing a PHP script target.
    if target.to_ascii_lowercase().ends_with(".php")
        && !crate::sandbox::check_fs(vm, target.as_bytes(), false)
    {
        return Zval::Null;
    }

    let payload = match args.get(1) {
        Some(v) => match SharedVal::from_zval(v) {
            Ok(sv) => sv,
            Err(msg) => {
                vm.throw_error(
                    "ValueError",
                    format!("phprs_task_dispatch(): Argument #2 ($payload): {msg}"),
                );
                return Zval::Null;
            }
        },
        None => SharedVal::Null,
    };

    let opts = match args.get(2).map(Zval::deref) {
        Some(Zval::Arr(arr)) => match parse_dispatch_options(vm, &arr) {
            Some(o) => o,
            None => return Zval::Null,
        },
        None | Some(Zval::Null) => DispatchOptions::default(),
        _ => {
            vm.throw_error(
                "TypeError",
                "phprs_task_dispatch(): Argument #3 ($options) must be of type array".to_string(),
            );
            return Zval::Null;
        }
    };

    match queue.dispatch(target, payload, opts) {
        Ok(id) => Zval::Long(id as i64),
        Err(msg) => {
            vm.throw_error("RuntimeException", format!("phprs_task_dispatch(): {msg}"));
            Zval::Null
        }
    }
}

fn fn_task_status(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Null;
    };
    let id = match args.first().map(Zval::deref) {
        Some(Zval::Long(n)) if n > 0 => n as u64,
        _ => return Zval::Null,
    };
    let Some(st) = queue.status(id) else {
        return Zval::Null;
    };
    let mut arr = ZArray::with_capacity(7);
    arr.set(Key::Str(ZStr::from("id")), Zval::Long(st.id as i64));
    arr.set(
        Key::Str(ZStr::from("target")),
        Zval::Str(ZStr::from(st.target.as_str())),
    );
    arr.set(
        Key::Str(ZStr::from("state")),
        Zval::Str(ZStr::from(st.state.as_str())),
    );
    arr.set(
        Key::Str(ZStr::from("attempts")),
        Zval::Long(st.attempts as i64),
    );
    arr.set(
        Key::Str(ZStr::from("max_retries")),
        Zval::Long(st.max_retries as i64),
    );
    arr.set(
        Key::Str(ZStr::from("duration_ms")),
        Zval::Double(st.duration_us as f64 / 1000.0),
    );
    arr.set(
        Key::Str(ZStr::from("error")),
        match st.error {
            Some(e) => Zval::Str(ZStr::from(e.as_str())),
            None => Zval::Null,
        },
    );
    Zval::arr(arr)
}

fn fn_task_await(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Null;
    };
    let id = match args.first().map(Zval::deref) {
        Some(Zval::Long(n)) if n > 0 => n as u64,
        _ => {
            vm.throw_error(
                "ValueError",
                "phprs_task_await(): Argument #1 ($task_id) must be a positive integer".to_string(),
            );
            return Zval::Null;
        }
    };
    let timeout_ms = match args.get(1).map(Zval::deref) {
        Some(Zval::Long(n)) if n >= 0 => n as u64,
        None => 5000,
        _ => {
            vm.throw_error(
                "ValueError",
                "phprs_task_await(): Argument #2 ($timeout_ms) must be >= 0".to_string(),
            );
            return Zval::Null;
        }
    };

    let timer_ptr = vm.timer.expired_flag_ptr();
    let timer_armed = vm.timer.armed();
    let res = queue.await_task(id, Duration::from_millis(timeout_ms), || {
        // SAFETY: `timer_ptr` points to a valid AtomicBool on `vm.timer` or static false.
        timer_armed && unsafe { (*timer_ptr).load(Ordering::Relaxed) }
    });
    if timer_armed && vm.timer.expired() {
        vm.execution_timeout();
        return Zval::Null;
    }

    let Some(res) = res else {
        vm.throw_error(
            "ValueError",
            format!("phprs_task_await(): unknown or evicted task id {id}"),
        );
        return Zval::Null;
    };

    let mut arr = ZArray::with_capacity(7);
    arr.set(Key::Str(ZStr::from("id")), Zval::Long(res.id as i64));
    arr.set(
        Key::Str(ZStr::from("state")),
        Zval::Str(ZStr::from(res.state)),
    );
    arr.set(Key::Str(ZStr::from("result")), res.result.to_zval());
    arr.set(
        Key::Str(ZStr::from("output")),
        Zval::Str(ZStr::from_slice(&res.output)),
    );
    arr.set(
        Key::Str(ZStr::from("error")),
        match res.error {
            Some(e) => Zval::Str(ZStr::from(e.as_str())),
            None => Zval::Null,
        },
    );
    arr.set(
        Key::Str(ZStr::from("attempts")),
        Zval::Long(res.attempts as i64),
    );
    arr.set(
        Key::Str(ZStr::from("duration_ms")),
        Zval::Double(res.duration_us as f64 / 1000.0),
    );
    Zval::arr(arr)
}

fn fn_task_cancel(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Bool(false);
    };
    let id = match args.first().map(Zval::deref) {
        Some(Zval::Long(n)) if n > 0 => n as u64,
        _ => return Zval::Bool(false),
    };
    Zval::Bool(queue.cancel(id))
}

fn fn_task_payload(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    match &vm.current_task {
        Some((_, payload)) => payload.to_zval(),
        None => Zval::Null,
    }
}

fn fn_task_id(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    match &vm.current_task {
        Some((id, _)) => Zval::Long(*id as i64),
        None => Zval::Null,
    }
}

fn fn_task_stats(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Null;
    };
    let st = queue.stats();
    let mut arr = ZArray::with_capacity(10);
    arr.set(
        Key::Str(ZStr::from("workers")),
        Zval::Long(st.workers as i64),
    );
    arr.set(
        Key::Str(ZStr::from("pending")),
        Zval::Long(st.pending as i64),
    );
    arr.set(
        Key::Str(ZStr::from("delayed")),
        Zval::Long(st.delayed as i64),
    );
    arr.set(
        Key::Str(ZStr::from("running")),
        Zval::Long(st.running as i64),
    );
    arr.set(
        Key::Str(ZStr::from("dispatched")),
        Zval::Long(st.dispatched as i64),
    );
    arr.set(
        Key::Str(ZStr::from("completed")),
        Zval::Long(st.completed as i64),
    );
    arr.set(Key::Str(ZStr::from("failed")), Zval::Long(st.failed as i64));
    arr.set(
        Key::Str(ZStr::from("retried")),
        Zval::Long(st.retried as i64),
    );
    arr.set(
        Key::Str(ZStr::from("cancelled")),
        Zval::Long(st.cancelled as i64),
    );
    arr.set(
        Key::Str(ZStr::from("retained")),
        Zval::Long(st.retained as i64),
    );
    Zval::arr(arr)
}
