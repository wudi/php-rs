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

#![forbid(unsafe_code)]

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::builtins::{arg, has_arg};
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
    pub schedules: usize,
    pub schedule_triggers: u64,
    pub schedule_skipped_overlap: u64,
}

/// Minimum allowed recurring interval in milliseconds (guards against CPU spin).
pub const MIN_SCHEDULE_INTERVAL_MS: u64 = 10;

/// Maximum number of concurrent named recurring schedules.
pub const MAX_SCHEDULES: usize = 1024;

/// Parsed standard 5-field UTC cron expression (`min hour dom mon dow`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CronExpr {
    pub minutes: u64, // bits 0..=59
    pub hours: u32,   // bits 0..=23
    pub doms: u32,    // bits 1..=31
    pub months: u16,  // bits 1..=12
    pub dows: u8,     // bits 0..=6 (0 = Sunday)
    dom_wild: bool,
    dow_wild: bool,
}

impl CronExpr {
    pub fn parse(expr: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(format!(
                "invalid cron expression '{expr}': expected 5 fields (min hour dom mon dow)"
            ));
        }
        let minutes = parse_cron_field(fields[0], 0, 59, false)?;
        let hours = parse_cron_field(fields[1], 0, 23, false)? as u32;
        let doms = parse_cron_field(fields[2], 1, 31, false)? as u32;
        let months = parse_cron_field(fields[3], 1, 12, false)? as u16;
        let dows = parse_cron_field(fields[4], 0, 6, true)? as u8;
        let dom_wild = fields[2] == "*";
        let dow_wild = fields[4] == "*";
        Ok(Self {
            minutes,
            hours,
            doms,
            months,
            dows,
            dom_wild,
            dow_wild,
        })
    }

    /// Compute the next UTC Unix timestamp strictly after `now_unix_secs` matching this cron.
    pub fn next_timestamp_after(&self, now_unix_secs: i64) -> Option<i64> {
        let mut ts = now_unix_secs
            .div_euclid(60)
            .checked_add(1)?
            .checked_mul(60)?;
        // Scan up to 4 years (covers leap-year Feb 29 schedules).
        let max_ts = ts.checked_add(4 * 366 * 86_400)?;
        while ts <= max_ts {
            let utc = time::OffsetDateTime::from_unix_timestamp(ts).ok()?;
            let mon = utc.month() as u32;
            let dom = u32::from(utc.day());
            let dow = u32::from(utc.weekday().number_days_from_sunday());
            let hour = u32::from(utc.hour());
            let min = u32::from(utc.minute());

            if (self.months & (1u16 << mon)) == 0 {
                // Skip ahead to 00:00 of the next day (quickly crosses non-matching months).
                ts = ts.checked_add((24 - hour as i64) * 3600 - (min as i64) * 60)?;
                continue;
            }
            let dom_match = (self.doms & (1u32 << dom)) != 0;
            let dow_match = (self.dows & (1u8 << dow)) != 0;
            let day_match = if !self.dom_wild && !self.dow_wild {
                dom_match || dow_match
            } else {
                dom_match && dow_match
            };
            if !day_match {
                ts = ts.checked_add((24 - hour as i64) * 3600 - (min as i64) * 60)?;
                continue;
            }
            if (self.hours & (1u32 << hour)) == 0 {
                ts = ts.checked_add((60 - min as i64) * 60)?;
                continue;
            }
            if (self.minutes & (1u64 << min)) == 0 {
                ts = ts.checked_add(60)?;
                continue;
            }
            return Some(ts);
        }
        None
    }

    pub fn next_delay(&self) -> Duration {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        match self.next_timestamp_after(now_secs) {
            Some(next) if next > now_secs => Duration::from_secs((next - now_secs) as u64),
            _ => Duration::from_secs(60),
        }
    }
}

fn parse_cron_field(
    field: &str,
    min: u32,
    max: u32,
    allow_seven_as_zero: bool,
) -> Result<u64, String> {
    let mut mask = 0u64;
    for part in field.split(',') {
        if part.is_empty() {
            return Err(format!("empty cron field segment in '{field}'"));
        }
        let (range_part, step) = match part.split_once('/') {
            Some((lhs, rhs)) => {
                let s: u32 = rhs
                    .parse()
                    .map_err(|_| format!("invalid cron step '{rhs}' in '{field}'"))?;
                if s == 0 {
                    return Err(format!("cron step must be >= 1 in '{field}'"));
                }
                (lhs, s)
            }
            None => (part, 1),
        };
        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let sa = parse_cron_num(a, min, max, allow_seven_as_zero)?;
            let sb = parse_cron_num(b, min, max, allow_seven_as_zero)?;
            if sa > sb {
                return Err(format!("invalid cron range '{range_part}' in '{field}'"));
            }
            (sa, sb)
        } else {
            let v = parse_cron_num(range_part, min, max, allow_seven_as_zero)?;
            if part.contains('/') { (v, max) } else { (v, v) }
        };
        let mut cur = start;
        while cur <= end {
            let bit = if allow_seven_as_zero && cur == 7 {
                0
            } else {
                cur
            };
            mask |= 1u64 << bit;
            cur = match cur.checked_add(step) {
                Some(n) => n,
                None => break,
            };
        }
    }
    if mask == 0 {
        return Err(format!("cron field '{field}' matches no values"));
    }
    Ok(mask)
}

fn parse_cron_num(raw: &str, min: u32, max: u32, allow_seven_as_zero: bool) -> Result<u32, String> {
    let v: u32 = raw
        .parse()
        .map_err(|_| format!("invalid cron number '{raw}'"))?;
    let upper = if allow_seven_as_zero { 7 } else { max };
    if v < min || v > upper {
        return Err(format!("cron value {v} out of range {min}..={upper}"));
    }
    Ok(if allow_seven_as_zero && v == 7 { 0 } else { v })
}

/// Recurring schedule trigger specification (fixed interval or 5-field UTC cron).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleSpec {
    Interval(Duration),
    Cron(CronExpr),
}

impl ScheduleSpec {
    pub fn parse_str(raw: &str) -> Result<(Self, String), String> {
        let trimmed = raw.trim();
        if let Some(rest) = trimmed.strip_prefix("@every ") {
            let dur = parse_every_duration(rest.trim())?;
            let ms = dur.as_millis() as u64;
            if ms < MIN_SCHEDULE_INTERVAL_MS {
                return Err(format!(
                    "schedule interval must be >= {MIN_SCHEDULE_INTERVAL_MS}ms"
                ));
            }
            return Ok((ScheduleSpec::Interval(dur), format!("every {ms}ms")));
        }
        let expanded = match trimmed {
            "@minutely" => "* * * * *",
            "@hourly" => "0 * * * *",
            "@daily" | "@midnight" => "0 0 * * *",
            "@weekly" => "0 0 * * 0",
            other => other,
        };
        let cron = CronExpr::parse(expanded)?;
        Ok((ScheduleSpec::Cron(cron), expanded.to_string()))
    }

    pub fn next_delay(&self) -> Duration {
        match self {
            ScheduleSpec::Interval(d) => *d,
            ScheduleSpec::Cron(c) => c.next_delay(),
        }
    }
}

fn parse_every_duration(s: &str) -> Result<Duration, String> {
    if let Some(v) = s.strip_suffix("ms") {
        let n: u64 = v
            .trim()
            .parse()
            .map_err(|_| format!("invalid @every duration '{s}'"))?;
        return Ok(Duration::from_millis(n));
    }
    if let Some(v) = s.strip_suffix('s') {
        let n: u64 = v
            .trim()
            .parse()
            .map_err(|_| format!("invalid @every duration '{s}'"))?;
        return Ok(Duration::from_secs(n));
    }
    if let Some(v) = s.strip_suffix('m') {
        let n: u64 = v
            .trim()
            .parse()
            .map_err(|_| format!("invalid @every duration '{s}'"))?;
        return Ok(Duration::from_secs(n.saturating_mul(60)));
    }
    if let Some(v) = s.strip_suffix('h') {
        let n: u64 = v
            .trim()
            .parse()
            .map_err(|_| format!("invalid @every duration '{s}'"))?;
        return Ok(Duration::from_secs(n.saturating_mul(3600)));
    }
    Err(format!(
        "invalid @every duration '{s}': expected suffix ms, s, m, or h"
    ))
}

/// Options for [`TaskQueue::schedule`].
#[derive(Clone, Copy, Debug)]
pub struct ScheduleOptions {
    pub immediate: bool,
    pub overlap: bool,
    pub max_runs: u64,
    pub dispatch: DispatchOptions,
}

impl Default for ScheduleOptions {
    fn default() -> Self {
        Self {
            immediate: false,
            overlap: false,
            max_runs: 0,
            dispatch: DispatchOptions::default(),
        }
    }
}

/// Public snapshot of an active recurring schedule (`phprs_task_schedules()`).
#[derive(Clone, Debug)]
pub struct ScheduleSnapshot {
    pub name: String,
    pub target: String,
    pub spec_text: String,
    pub runs: u64,
    pub skipped_overlap: u64,
    pub last_task_id: Option<u64>,
    pub next_in_ms: u64,
    pub overlap: bool,
    pub max_runs: u64,
}

#[derive(Clone, Debug)]
struct ScheduledEntry {
    name: String,
    target: String,
    spec: ScheduleSpec,
    spec_text: String,
    payload: SharedVal,
    opts: ScheduleOptions,
    rev: u64,
    next_run: Instant,
    runs: u64,
    skipped_overlap: u64,
    last_task_id: Option<u64>,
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
    schedules: HashMap<String, ScheduledEntry>,
    schedule_heap: BinaryHeap<Reverse<(Instant, u64, String)>>,
    next_sched_rev: u64,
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
    schedule_triggers_total: AtomicU64,
    schedule_skipped_overlap_total: AtomicU64,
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
                schedules: HashMap::new(),
                schedule_heap: BinaryHeap::new(),
                next_sched_rev: 1,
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
            schedule_triggers_total: AtomicU64::new(0),
            schedule_skipped_overlap_total: AtomicU64::new(0),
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

    /// Register or idempotently update a named recurring schedule.
    ///
    /// Returns `Ok(true)` if newly created, `Ok(false)` if an existing schedule
    /// with the same `name` was updated or already identical.
    pub fn schedule(
        &self,
        name: String,
        target: String,
        spec: ScheduleSpec,
        spec_text: String,
        payload: SharedVal,
        opts: ScheduleOptions,
    ) -> Result<bool, String> {
        let _paused = crate::mem::pause();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Err("task queue is shutting down".to_string());
        }
        if let Some(existing) = guard.schedules.get(&name) {
            // Idempotent no-op when preload / multiple workers register the exact same schedule.
            if existing.target == target
                && existing.spec == spec
                && existing.payload.strict_eq(&payload)
                && existing.opts.overlap == opts.overlap
                && existing.opts.max_runs == opts.max_runs
                && existing.opts.dispatch.timeout_ms == opts.dispatch.timeout_ms
                && existing.opts.dispatch.max_retries == opts.dispatch.max_retries
                && existing.opts.dispatch.retry_delay_ms == opts.dispatch.retry_delay_ms
                && existing.opts.dispatch.ttl_secs == opts.dispatch.ttl_secs
            {
                return Ok(false);
            }
        } else if guard.schedules.len() >= MAX_SCHEDULES {
            return Err(format!(
                "maximum recurring schedules exceeded ({MAX_SCHEDULES})"
            ));
        }

        let is_new = !guard.schedules.contains_key(&name);
        let rev = guard.next_sched_rev;
        guard.next_sched_rev = rev.wrapping_add(1);
        let now = Instant::now();
        let next_run = if opts.immediate {
            now
        } else {
            now + spec.next_delay()
        };
        let entry = ScheduledEntry {
            name: name.clone(),
            target,
            spec,
            spec_text,
            payload,
            opts,
            rev,
            next_run,
            runs: 0,
            skipped_overlap: 0,
            last_task_id: None,
        };
        guard.schedules.insert(name.clone(), entry);
        guard.schedule_heap.push(Reverse((next_run, rev, name)));
        self.dispatch_cv.notify_one();
        Ok(is_new)
    }

    /// Remove a named recurring schedule so no future ticks fire.
    pub fn unschedule(&self, name: &str) -> bool {
        let _paused = crate::mem::pause();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.schedules.remove(name).is_some()
    }

    /// Snapshot all active recurring schedules sorted by name.
    pub fn schedules(&self) -> Vec<ScheduleSnapshot> {
        let _paused = crate::mem::pause();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let mut out: Vec<ScheduleSnapshot> = guard
            .schedules
            .values()
            .map(|e| ScheduleSnapshot {
                name: e.name.clone(),
                target: e.target.clone(),
                spec_text: e.spec_text.clone(),
                runs: e.runs,
                skipped_overlap: e.skipped_overlap,
                last_task_id: e.last_task_id,
                next_in_ms: e.next_run.saturating_duration_since(now).as_millis() as u64,
                overlap: e.opts.overlap,
                max_runs: e.opts.max_runs,
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Pop the next ready task for a background worker thread.
    ///
    /// Blocks efficiently on a `Condvar` until a task is ready, a delayed task
    /// or recurring schedule tick arrives, or the queue is closed and drained.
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

            if !guard.closed {
                while let Some(Reverse((due, rev, _))) = guard.schedule_heap.peek() {
                    if *due > now {
                        break;
                    }
                    let rev = *rev;
                    let Reverse((_, _, name)) = guard.schedule_heap.pop().unwrap();
                    let Some(entry) = guard.schedules.get(&name).cloned() else {
                        continue;
                    };
                    if entry.rev != rev {
                        continue;
                    }
                    let overlapping = !entry.opts.overlap
                        && entry.last_task_id.is_some_and(|tid| {
                            guard
                                .records
                                .get(&tid)
                                .is_some_and(|r| !r.state.is_terminal())
                        });
                    let mut new_task_id = entry.last_task_id;
                    let mut triggered = false;
                    if overlapping {
                        self.schedule_skipped_overlap_total
                            .fetch_add(1, Ordering::Relaxed);
                    } else if guard.jobs.len() < self.cfg.max_queue {
                        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                        let d = entry.opts.dispatch;
                        guard.jobs.insert(
                            id,
                            TaskJob {
                                id,
                                target: entry.target.clone(),
                                payload: entry.payload.clone(),
                                timeout_ms: d.timeout_ms,
                                max_retries: d.max_retries,
                                retry_delay_ms: d.retry_delay_ms,
                                ttl_secs: d.ttl_secs,
                            },
                        );
                        guard.records.insert(
                            id,
                            TaskRecord {
                                id,
                                target: entry.target.clone(),
                                state: TaskState::Pending,
                                attempts: 0,
                                max_retries: d.max_retries,
                                duration_us: 0,
                                result: SharedVal::Null,
                                output: Vec::new(),
                                error: None,
                                expires_at: None,
                            },
                        );
                        guard.ready.push_back(id);
                        self.dispatched_total.fetch_add(1, Ordering::Relaxed);
                        self.schedule_triggers_total.fetch_add(1, Ordering::Relaxed);
                        new_task_id = Some(id);
                        triggered = true;
                    }

                    let mut reschedule = None;
                    if let Some(sched) = guard.schedules.get_mut(&name)
                        && sched.rev == rev
                    {
                        if overlapping {
                            sched.skipped_overlap = sched.skipped_overlap.saturating_add(1);
                        } else if triggered {
                            sched.runs = sched.runs.saturating_add(1);
                            sched.last_task_id = new_task_id;
                        }
                        if sched.opts.max_runs > 0 && sched.runs >= sched.opts.max_runs {
                            guard.schedules.remove(&name);
                        } else {
                            let next_at = now + sched.spec.next_delay();
                            sched.next_run = next_at;
                            reschedule = Some((next_at, rev, name));
                        }
                    }
                    if let Some(item) = reschedule {
                        guard.schedule_heap.push(Reverse(item));
                    }
                    if triggered && guard.ready.len() > 1 {
                        self.dispatch_cv.notify_one();
                    }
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

            let next_delayed = guard.delayed.peek().map(|Reverse((at, _))| *at);
            let next_sched = guard.schedule_heap.peek().map(|Reverse((at, _, _))| *at);
            let next_wake = match (next_delayed, next_sched) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            if let Some(next_at) = next_wake {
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
            schedules: guard.schedules.len(),
            schedule_triggers: self.schedule_triggers_total.load(Ordering::Relaxed),
            schedule_skipped_overlap: self.schedule_skipped_overlap_total.load(Ordering::Relaxed),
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
            | b"phprs_task_schedule"
            | b"phprs_task_unschedule"
            | b"phprs_task_schedules"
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
        b"phprs_task_schedule" => Some(build_func(
            b"phprs_task_schedule",
            vec![
                param_req("name", Some(TypeDecl::simple(mask::STRING))),
                param_req("target", Some(TypeDecl::simple(mask::STRING))),
                param_req("spec", Some(TypeDecl::simple(mask::LONG | mask::STRING))),
                param_opt("payload", None, CExpr::Lit(Zval::Null), "null"),
                param_opt(
                    "options",
                    Some(TypeDecl::simple(mask::ARRAY)),
                    CExpr::Array(Vec::new(), 0),
                    "[]",
                ),
            ],
            3,
            Some(TypeDecl::simple(mask::BOOL)),
            fn_task_schedule,
        )),
        b"phprs_task_unschedule" => Some(build_func(
            b"phprs_task_unschedule",
            vec![param_req("name", Some(TypeDecl::simple(mask::STRING)))],
            1,
            Some(TypeDecl::simple(mask::BOOL)),
            fn_task_unschedule,
        )),
        b"phprs_task_schedules" => Some(build_func(
            b"phprs_task_schedules",
            vec![],
            0,
            Some(TypeDecl::simple(mask::ARRAY)),
            fn_task_schedules,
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
        let Key::Str(ks) = &*k else {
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

fn fn_task_dispatch(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Null;
    };
    let target = match args.deref_value(0) {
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

    let payload = if has_arg(args, 1) {
        match SharedVal::from_zval(&arg(args, 1)) {
            Ok(sv) => sv,
            Err(msg) => {
                vm.throw_error(
                    "ValueError",
                    format!("phprs_task_dispatch(): Argument #2 ($payload): {msg}"),
                );
                return Zval::Null;
            }
        }
    } else {
        SharedVal::Null
    };

    let opts = match args.deref_value(2) {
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

fn fn_task_status(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Null;
    };
    let id = match args.deref_value(0) {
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

fn fn_task_await(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Null;
    };
    let id = match args.deref_value(0) {
        Some(Zval::Long(n)) if n > 0 => n as u64,
        _ => {
            vm.throw_error(
                "ValueError",
                "phprs_task_await(): Argument #1 ($task_id) must be a positive integer".to_string(),
            );
            return Zval::Null;
        }
    };
    let timeout_ms = match args.deref_value(1) {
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

    let timer_armed = vm.timer.armed();
    let res = queue.await_task(id, Duration::from_millis(timeout_ms), || {
        timer_armed && vm.timer.expired()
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

fn fn_task_cancel(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Bool(false);
    };
    let id = match args.deref_value(0) {
        Some(Zval::Long(n)) if n > 0 => n as u64,
        _ => return Zval::Bool(false),
    };
    Zval::Bool(queue.cancel(id))
}

fn fn_task_payload(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match &vm.current_task {
        Some((_, payload)) => payload.to_zval(),
        None => Zval::Null,
    }
}

fn fn_task_id(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match &vm.current_task {
        Some((id, _)) => Zval::Long(*id as i64),
        None => Zval::Null,
    }
}

fn fn_task_stats(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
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
    arr.set(
        Key::Str(ZStr::from("schedules")),
        Zval::Long(st.schedules as i64),
    );
    arr.set(
        Key::Str(ZStr::from("schedule_triggers")),
        Zval::Long(st.schedule_triggers as i64),
    );
    arr.set(
        Key::Str(ZStr::from("schedule_skipped_overlap")),
        Zval::Long(st.schedule_skipped_overlap as i64),
    );
    Zval::arr(arr)
}

fn parse_schedule_options(vm: &mut Vm, arr: &ZArray) -> Option<ScheduleOptions> {
    let dispatch = parse_dispatch_options(vm, arr)?;
    let mut opts = ScheduleOptions {
        dispatch,
        ..Default::default()
    };
    for (k, v) in arr.iter() {
        let Key::Str(ks) = &*k else {
            continue;
        };
        let dv = v.deref();
        match ks.as_bytes() {
            b"immediate" => opts.immediate = crate::vm::ops::truthy(&dv),
            b"overlap" => opts.overlap = crate::vm::ops::truthy(&dv),
            b"max_runs" => {
                let n = match dv {
                    Zval::Long(i) => i,
                    Zval::Double(d) => d as i64,
                    Zval::Bool(b) => b as i64,
                    other => crate::vm::ops::to_long(&other),
                };
                if n < 0 {
                    vm.throw_error(
                        "ValueError",
                        "phprs_task_schedule(): option 'max_runs' must be >= 0".to_string(),
                    );
                    return None;
                }
                opts.max_runs = n as u64;
            }
            _ => {}
        }
    }
    Some(opts)
}

fn fn_task_schedule(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Bool(false);
    };
    let name = match args.deref_value(0) {
        Some(Zval::Str(s)) => s.to_string_lossy(),
        _ => {
            vm.throw_error(
                "TypeError",
                "phprs_task_schedule(): Argument #1 ($name) must be of type string".to_string(),
            );
            return Zval::Bool(false);
        }
    };
    if name.is_empty() || name.contains('\0') {
        vm.throw_error(
            "ValueError",
            "phprs_task_schedule(): Argument #1 ($name) must be a non-empty string".to_string(),
        );
        return Zval::Bool(false);
    }

    let target = match args.deref_value(1) {
        Some(Zval::Str(s)) => s.to_string_lossy(),
        _ => {
            vm.throw_error(
                "TypeError",
                "phprs_task_schedule(): Argument #2 ($target) must be of type string".to_string(),
            );
            return Zval::Bool(false);
        }
    };
    if target.is_empty() || target.contains('\0') {
        vm.throw_error(
            "ValueError",
            "phprs_task_schedule(): Argument #2 ($target) must be a non-empty target".to_string(),
        );
        return Zval::Bool(false);
    }
    if target.to_ascii_lowercase().ends_with(".php")
        && !crate::sandbox::check_fs(vm, target.as_bytes(), false)
    {
        return Zval::Bool(false);
    }

    let (spec, spec_text) = match args.deref_value(2) {
        Some(Zval::Long(ms)) => {
            if ms < MIN_SCHEDULE_INTERVAL_MS as i64 {
                vm.throw_error(
                    "ValueError",
                    format!(
                        "phprs_task_schedule(): Argument #3 ($spec) interval must be >= {MIN_SCHEDULE_INTERVAL_MS}ms"
                    ),
                );
                return Zval::Bool(false);
            }
            (
                ScheduleSpec::Interval(Duration::from_millis(ms as u64)),
                format!("every {ms}ms"),
            )
        }
        Some(Zval::Str(s)) => match ScheduleSpec::parse_str(&s.to_string_lossy()) {
            Ok(pair) => pair,
            Err(msg) => {
                vm.throw_error("ValueError", format!("phprs_task_schedule(): {msg}"));
                return Zval::Bool(false);
            }
        },
        _ => {
            vm.throw_error(
                "TypeError",
                "phprs_task_schedule(): Argument #3 ($spec) must be of type int|string".to_string(),
            );
            return Zval::Bool(false);
        }
    };

    let payload = if has_arg(args, 3) {
        match SharedVal::from_zval(&arg(args, 3)) {
            Ok(sv) => sv,
            Err(msg) => {
                vm.throw_error(
                    "ValueError",
                    format!("phprs_task_schedule(): Argument #4 ($payload): {msg}"),
                );
                return Zval::Bool(false);
            }
        }
    } else {
        SharedVal::Null
    };

    let opts = match args.deref_value(4) {
        Some(Zval::Arr(arr)) => match parse_schedule_options(vm, &arr) {
            Some(o) => o,
            None => return Zval::Bool(false),
        },
        None | Some(Zval::Null) => ScheduleOptions::default(),
        _ => {
            vm.throw_error(
                "TypeError",
                "phprs_task_schedule(): Argument #5 ($options) must be of type array".to_string(),
            );
            return Zval::Bool(false);
        }
    };

    match queue.schedule(name, target, spec, spec_text, payload, opts) {
        Ok(created) => Zval::Bool(created),
        Err(msg) => {
            vm.throw_error("RuntimeException", format!("phprs_task_schedule(): {msg}"));
            Zval::Bool(false)
        }
    }
}

fn fn_task_unschedule(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Bool(false);
    };
    let name = match args.deref_value(0) {
        Some(Zval::Str(s)) => s.to_string_lossy(),
        _ => {
            vm.throw_error(
                "TypeError",
                "phprs_task_unschedule(): Argument #1 ($name) must be of type string".to_string(),
            );
            return Zval::Bool(false);
        }
    };
    Zval::Bool(queue.unschedule(&name))
}

fn fn_task_schedules(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(queue) = require_queue(vm) else {
        return Zval::Null;
    };
    let items = queue.schedules();
    let mut list = Vec::with_capacity(items.len());
    for s in items {
        let mut entry = ZArray::with_capacity(9);
        entry.set(
            Key::Str(ZStr::from("name")),
            Zval::Str(ZStr::from(s.name.as_str())),
        );
        entry.set(
            Key::Str(ZStr::from("target")),
            Zval::Str(ZStr::from(s.target.as_str())),
        );
        entry.set(
            Key::Str(ZStr::from("spec")),
            Zval::Str(ZStr::from(s.spec_text.as_str())),
        );
        entry.set(Key::Str(ZStr::from("runs")), Zval::Long(s.runs as i64));
        entry.set(
            Key::Str(ZStr::from("skipped_overlap")),
            Zval::Long(s.skipped_overlap as i64),
        );
        entry.set(
            Key::Str(ZStr::from("last_task_id")),
            match s.last_task_id {
                Some(id) => Zval::Long(id as i64),
                None => Zval::Null,
            },
        );
        entry.set(
            Key::Str(ZStr::from("next_in_ms")),
            Zval::Long(s.next_in_ms as i64),
        );
        entry.set(Key::Str(ZStr::from("overlap")), Zval::Bool(s.overlap));
        entry.set(
            Key::Str(ZStr::from("max_runs")),
            Zval::Long(s.max_runs as i64),
        );
        list.push(Zval::arr(entry));
    }
    Zval::arr(ZArray::from_list(list))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_calendar_handles_pre_epoch_leap_days_and_timestamp_bounds() {
        let hourly = CronExpr::parse("0 * * * *").unwrap();
        assert_eq!(hourly.next_timestamp_after(-1), Some(0));
        let sunday = CronExpr::parse("0 0 * * 0").unwrap();
        assert_eq!(sunday.next_timestamp_after(-86400), Some(259200));
        let leap = CronExpr::parse("0 0 29 2 *").unwrap();
        assert_eq!(leap.next_timestamp_after(1767225600), Some(1835395200));
        let either = CronExpr::parse("0 0 1 * 0").unwrap();
        assert_eq!(either.next_timestamp_after(1767225600), Some(1767484800));
        for bound in [i64::MIN, i64::MAX - 120, i64::MAX] {
            assert_eq!(hourly.next_timestamp_after(bound), None);
        }
    }

    #[test]
    fn cron_parser_and_next_timestamp_utc() {
        // 2026-01-01 00:00:00 UTC (Thursday, wday=4)
        let base = 1767225600i64;

        let every5 = CronExpr::parse("*/5 * * * *").unwrap();
        assert_eq!(every5.next_timestamp_after(base), Some(base + 300));
        assert_eq!(every5.next_timestamp_after(base + 1), Some(base + 300));
        assert_eq!(every5.next_timestamp_after(base + 299), Some(base + 300));

        // 03:30 UTC daily
        let daily = CronExpr::parse("30 3 * * *").unwrap();
        assert_eq!(
            daily.next_timestamp_after(base),
            Some(base + 3 * 3600 + 30 * 60)
        );

        // Sunday (7 == 0) at 00:00 -> 2026-01-04 00:00 UTC (+3 days)
        let sun = CronExpr::parse("0 0 * * 7").unwrap();
        assert_eq!(sun.next_timestamp_after(base), Some(base + 3 * 86_400));

        // @every parsing + validation
        let (spec, txt) = ScheduleSpec::parse_str("@every 250ms").unwrap();
        assert_eq!(spec, ScheduleSpec::Interval(Duration::from_millis(250)));
        assert_eq!(txt, "every 250ms");
        assert!(ScheduleSpec::parse_str("@every 5ms").is_err());
        assert!(CronExpr::parse("60 * * * *").is_err());
        assert!(CronExpr::parse("* * *").is_err());
    }
}
