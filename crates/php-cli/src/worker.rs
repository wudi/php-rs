//! A pool of OS threads, each owning one `Vm` and running one request at a
//! time — the shape php-fpm will need (a worker handles a request, then the
//! next one, with request-scoped state torn down in between).
//!
//! `Vm` is `!Send` (see the compile check at the bottom of this file), so a
//! `Vm` is *never* moved between threads: each thread builds its own and
//! keeps it for as long as the pool lives. Only plain data (`Job`/`Outcome`)
//! crosses a thread boundary.
//!
//! A request builds a fresh `Vm` — request startup — and calls
//! [`php_engine::reset_thread_state`] first, because the engine keeps its
//! object store, class table and GC roots in thread-locals. The thread is
//! reused; nothing else is.
//!
//! One request's output and error log are per request: [`build_vm`] redirects
//! both into buffers the request owns, so two workers' `error_log()` and
//! "Could not open input file" land in their own `Outcome`, never in each
//! other's and never in the process's stderr.
//!
//! Each worker has its own thread-local heap counters (`mem.rs`), so
//! `memory_limit` applies per request even when FPM workers run concurrently.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use php_engine::zval::ZStr;

/// One request: a script plus its `$argv` (argv[0] is the script path).
#[derive(Clone)]
pub struct Job {
    pub path: String,
    pub argv: Vec<String>,
    /// `-d name=value`, in command-line order.
    pub ini: Vec<(String, String)>,
}

/// What a request produced. `output` is what a SAPI would send as the body
/// (warnings included — the engine formats those into the output stream, like
/// Zend's display_errors). `stderr` is the request's error-log stream:
/// `error_log()` and "Could not open input file", which the reference writes
/// to fd 2. The differential harness compares them merged; a server would put
/// `stderr` in its log and `output` in the response.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub output: Vec<u8>,
    pub stderr: Vec<u8>,
    pub status: i32,
}

impl Outcome {
    /// stdout and stderr interleaved as the CLI writes them: stdout first,
    /// then the error log (they are separate buffers, so the true interleaving
    /// is gone — the differential tests never mix the two for one request).
    pub fn merged(&self) -> Vec<u8> {
        let mut m = self.output.clone();
        m.extend_from_slice(&self.stderr);
        m
    }
}

enum Msg {
    /// (index into the submitted slice, request)
    Run(usize, Job),
    Stop,
}

/// N threads, each with its own `Vm`. Dropping the pool stops and joins them.
pub struct Pool {
    jobs: Sender<Msg>,
    results: Receiver<(usize, Outcome)>,
    threads: Vec<std::thread::JoinHandle<()>>,
    size: usize,
}

impl Pool {
    pub fn new(n: usize) -> Pool {
        assert!(n > 0, "a worker pool needs at least one thread");
        let (jobs, job_rx) = channel::<Msg>();
        let (res_tx, results) = channel::<(usize, Outcome)>();
        let job_rx = Arc::new(std::sync::Mutex::new(job_rx));
        let mut threads = Vec::with_capacity(n);
        for id in 0..n {
            let rx = job_rx.clone();
            let tx = res_tx.clone();
            threads.push(
                std::thread::Builder::new()
                    .name(format!("php-worker-{id}"))
                    .spawn(move || worker_loop(rx, tx))
                    .expect("failed to start a worker thread"),
            );
        }
        Pool {
            jobs,
            results,
            threads,
            size: n,
        }
    }

    /// Run `jobs` across the pool; outcomes come back in submission order.
    /// The receiving worker echoes the job's index back, since any idle
    /// thread may pick a message up.
    pub fn run_all(&mut self, jobs: &[Job]) -> Vec<Outcome> {
        let mut out: Vec<Option<Outcome>> = (0..jobs.len()).map(|_| None).collect();
        let mut next = 0;
        let mut in_flight = 0;
        while next < jobs.len() || in_flight > 0 {
            while next < jobs.len() && in_flight < self.size {
                self.jobs
                    .send(Msg::Run(next, jobs[next].clone()))
                    .expect("worker pool shut down");
                next += 1;
                in_flight += 1;
            }
            let (i, outcome) = self.results.recv().expect("worker pool shut down");
            in_flight -= 1;
            out[i] = Some(outcome);
        }
        out.into_iter().map(Option::unwrap).collect()
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for _ in &self.threads {
            let _ = self.jobs.send(Msg::Stop);
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// A worker thread: run jobs until `Stop`, resetting the thread-local engine
/// state before each one.
fn worker_loop(jobs: Arc<std::sync::Mutex<Receiver<Msg>>>, results: Sender<(usize, Outcome)>) {
    loop {
        let (i, job) = match jobs.lock().unwrap().recv() {
            Ok(Msg::Run(i, j)) => (i, j),
            Ok(Msg::Stop) | Err(_) => break,
        };
        let outcome = run_job(&job);
        let _ = results.send((i, outcome));
    }
}

/// Request startup + run + shutdown, all on the calling thread.
pub fn run_job(job: &Job) -> Outcome {
    let _request = php_engine::RequestGuard::begin();
    let mut vm = build_vm(job);
    let status = vm.run_main(&job.path);
    let output = vm.take_output();
    let stderr = php_engine::Vm::take_stderr();
    Outcome {
        output,
        stderr,
        status,
    }
}

pub fn build_vm(job: &Job) -> php_engine::Vm<'static> {
    build_vm_for(job, "cli")
}

pub(crate) fn build_vm_for(job: &Job, sapi: &'static str) -> php_engine::Vm<'static> {
    let preload = crate::prepare_preload(sapi);
    let mut vm = php_engine::Vm::with_extensions(sapi, crate::native::registry())
        .expect("validated startup extension registry");
    crate::load_ini(&mut vm);
    crate::load_symbol_index(&mut vm);
    crate::load_sandbox(&mut vm);
    crate::load_shared_store(&mut vm);
    crate::load_http_pool(&mut vm);
    crate::load_task_queue(&mut vm);
    crate::apply_jit_config(&mut vm);
    vm.argv = job.argv.iter().map(|a| ZStr::from(a.as_str())).collect();
    // Zend applies ini values in registration order, not in `-d` order:
    // max_memory_limit is registered just before memory_limit and caps it,
    // and the mbstring handlers run before internal_encoding
    let rank = |k: &str| match k.trim() {
        "max_memory_limit" => 0,
        "error_reporting" => 1,
        "mbstring.detect_order" | "mbstring.http_input" | "mbstring.http_output" => 2,
        "mbstring.internal_encoding" => 4,
        _ => 3,
    };
    let mut ordered: Vec<&(String, String)> = job.ini.iter().collect();
    ordered.sort_by_key(|(k, _)| rank(k));
    for (k, v) in ordered {
        php_engine::builtins::errfuncs::startup_ini(&mut vm, k, v);
    }
    php_engine::builtins::errfuncs::startup_ini_finish(&mut vm);
    vm.capture_output();
    php_engine::Vm::capture_stderr();
    crate::apply_preload(&mut vm, preload);
    vm
}

// `Vm` must stay `!Send`: it holds `Rc`/`RefCell` zvals, objects, arrays and
// the class table, and it is the *point* of the design that one `Vm` lives on
// one thread. The pool only compiles because it never moves a `Vm`.
//
// The claim is checked by `tests/vm_is_not_send.rs`, which compiles this
// program with `rustc` and asserts it fails with E0277 (`Rc<Vec<u8>>` cannot
// be sent — that is the compiler's own report, not a comment):
//
//     fn assert_send<T: Send>() {}
//     fn main() { assert_send::<php_engine::Vm>(); }
//
// The non-`Send` members, innermost first:
//   * `ZStr(Rc<Vec<u8>>)`                    — zval.rs
//   * `ZArray` (holds `Zval`s), `Reference` (RefCell<Zval>), `ZRef`
//   * `ZObject` (RefCell props/dyn_props/extra/guards/slot_flags, Cell flags)
//   * `Resource` (RefCell<ResourceKind>), `Rc<Func>` (`RefCell<Vec<Zval>>`
//     statics), `Rc<ClassEntry>` (RefCell defaults, Cell statics_ready, ...)
//   * `OpArray` (`RefCell` fn_cache, literals of `Zval`)
//   * every `Vm` field built from those: frames, functions, classes,
//     constants, `ob`, error handlers, `default_context`, ...
//   * `BufWriter<Out>` is `Send`; it is the zvals that make `Vm` `!Send`.

#[cfg(test)]
mod sapi_construction_tests {
    #[test]
    fn fpm_installs_its_surface_before_startup_configuration() {
        let _request = php_engine::RequestGuard::begin();
        let mut vm = super::build_vm_for(
            &super::Job {
                path: String::new(),
                argv: Vec::new(),
                ini: vec![("disable_functions".into(), "fastcgi_finish_request".into())],
            },
            "fpm-fcgi",
        );
        assert_eq!(vm.sapi_name, "fpm-fcgi");
        assert!(
            matches!(vm.lookup_constant(b"PHP_SAPI", true), Some(php_engine::zval::Zval::Str(value)) if value.as_bytes() == b"fpm-fcgi")
        );
        assert!(vm.find_function(b"fastcgi_finish_request").is_none());
        assert!(vm.find_function(b"fpm_get_status").is_some());
    }
}
