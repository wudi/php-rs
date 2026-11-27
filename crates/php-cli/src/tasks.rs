//! Background PHP task worker pool (`phprs_task_*`).
//!
//! Spawns `N` dedicated OS threads that pull [`TaskJob`] items from a shared
//! [`TaskQueue`] and execute each task inside a fresh, isolated [`Vm`] hydrated
//! from the live `Super Preload` snapshot, `.phprs-idx` symbol index,
//! `SharedStore`, `HttpPool`, `SandboxPolicy`, and `PROCESS_JIT` code cache.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use php_engine::http_pool::HttpPool;
use php_engine::shared_store::{SharedStore, SharedVal};
use php_engine::task_queue::{TaskJob, TaskOutcome, TaskQueue};
use php_engine::zval::{ZStr, Zval};

/// Handle owning background PHP task worker threads; shuts down and drains on drop.
pub struct TaskWorkerPool {
    queue: Arc<TaskQueue>,
    threads: Vec<JoinHandle<()>>,
}

impl TaskWorkerPool {
    /// Start `num_workers` background PHP task threads bound to `queue`.
    ///
    /// Eagerly warms each worker's thread-local `Super Preload` snapshot before
    /// returning so the very first dispatched task executes with zero warmup delay.
    pub fn start(
        queue: Arc<TaskQueue>,
        num_workers: usize,
        ini: Vec<(String, String)>,
        docroot: Option<PathBuf>,
        shared_store: Option<Arc<SharedStore>>,
        http_pool: Option<Arc<HttpPool>>,
    ) -> Result<Self, String> {
        if num_workers == 0 {
            return Ok(Self {
                queue,
                threads: Vec::new(),
            });
        }
        queue.set_worker_count(num_workers);
        let warmup_errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let barrier = Arc::new(Barrier::new(num_workers + 1));
        let mut threads = Vec::with_capacity(num_workers);

        for id in 0..num_workers {
            let q = queue.clone();
            let ini_c = ini.clone();
            let doc_c = docroot.clone();
            let store_c = shared_store.clone();
            let pool_c = http_pool.clone();
            let errs = warmup_errors.clone();
            let bar = barrier.clone();
            threads.push(
                std::thread::Builder::new()
                    .name(format!("php-task-worker-{id}"))
                    .spawn(move || {
                        task_worker_main(q, ini_c, doc_c, store_c, pool_c, errs, bar);
                    })
                    .map_err(|e| format!("failed to spawn task worker {id}: {e}"))?,
            );
        }

        barrier.wait();
        if let Some(err) = warmup_errors.lock().unwrap().first().cloned() {
            queue.close();
            for t in threads {
                let _ = t.join();
            }
            return Err(err);
        }

        Ok(Self { queue, threads })
    }

    /// Gracefully close the queue, drain ready/in-flight tasks, and join all threads.
    pub fn shutdown(&mut self) {
        self.queue.close();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for TaskWorkerPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn task_worker_main(
    queue: Arc<TaskQueue>,
    ini: Vec<(String, String)>,
    docroot: Option<PathBuf>,
    shared_store: Option<Arc<SharedStore>>,
    http_pool: Option<Arc<HttpPool>>,
    warmup_errors: Arc<Mutex<Vec<String>>>,
    barrier: Arc<Barrier>,
) {
    {
        let _guard = php_engine::RequestGuard::begin();
        if let Err(err) = crate::prepare_preload("cli") {
            warmup_errors.lock().unwrap().push(err);
        }
    }
    barrier.wait();

    while let Some(job) = queue.pop_next() {
        let outcome = execute_task_job(
            &queue,
            &ini,
            docroot.as_deref(),
            shared_store.as_ref(),
            http_pool.as_ref(),
            &job,
        );
        queue.finish_job(job, outcome);
    }
}

fn format_exception(obj: &php_engine::object::ZObj) -> String {
    let ce = obj.ce();
    let cls = ce.name.c_str();
    let msg = ce
        .props
        .get(b"message".as_slice())
        .and_then(|p| obj.props.borrow().get(p.slot as usize).cloned())
        .and_then(|v| match v.deref() {
            Zval::Str(s) => Some(s.to_string_lossy()),
            _ => None,
        })
        .unwrap_or_default();
    if msg.is_empty() {
        cls
    } else {
        format!("{cls}: {msg}")
    }
}

fn execute_task_job(
    queue: &Arc<TaskQueue>,
    ini: &[(String, String)],
    docroot: Option<&Path>,
    shared_store: Option<&Arc<SharedStore>>,
    http_pool: Option<&Arc<HttpPool>>,
    job: &TaskJob,
) -> TaskOutcome {
    let started = Instant::now();
    let _request = php_engine::RequestGuard::begin();
    php_engine::mem::reset_request();

    let preload = crate::prepare_preload("cli");
    let mut vm = php_engine::Vm::with_extensions("cli", crate::native::registry())
        .expect("validated startup extension registry");
    crate::load_ini(&mut vm);
    crate::load_symbol_index(&mut vm);
    crate::load_sandbox(&mut vm);
    if let Some(store) = shared_store {
        vm.set_shared_store(store.clone());
    } else {
        crate::load_shared_store(&mut vm);
    }
    if let Some(pool) = http_pool {
        vm.set_http_pool(pool.clone());
    } else {
        crate::load_http_pool(&mut vm);
    }
    vm.set_task_queue(queue.clone());
    vm.set_current_task(job.id, job.payload.clone());
    crate::load_pdo_pool(&mut vm);
    crate::apply_jit_config(&mut vm);
    vm.cache_source = true;

    let mut all_ini: Vec<(String, String)> = ini.to_vec();
    if job.timeout_ms > 0 {
        let secs = job.timeout_ms.div_ceil(1000).max(1);
        all_ini.push(("max_execution_time".to_string(), secs.to_string()));
    }
    for (k, v) in &all_ini {
        php_engine::builtins::errfuncs::startup_ini(&mut vm, k, v);
    }
    php_engine::builtins::errfuncs::startup_ini_finish(&mut vm);
    vm.capture_output();
    php_engine::Vm::capture_stderr();
    crate::apply_preload(&mut vm, preload);

    let mut err_msg: Option<String> = None;
    let mut ret_val: Option<Zval> = None;

    if vm.bailout || vm.exit_status != 0 {
        err_msg = Some("task VM initialization failed".to_string());
    } else if job.target.to_ascii_lowercase().ends_with(".php") {
        let resolved = if Path::new(&job.target).is_absolute() {
            PathBuf::from(&job.target)
        } else if let Some(root) = docroot {
            root.join(&job.target)
        } else {
            PathBuf::from(&job.target)
        };
        let path_str = resolved.to_string_lossy().into_owned();
        if !resolved.is_file() {
            err_msg = Some(format!("task script not found: '{path_str}'"));
        } else {
            ret_val = vm.run_task_script(&path_str);
            if let Some(exc) = vm.exception.take() {
                err_msg = Some(format_exception(&exc));
            } else if vm.bailout || vm.exit_status != 0 {
                if let Some((_, ref msg, _, _)) = vm.last_error {
                    err_msg = Some(msg.clone());
                } else {
                    err_msg = Some(format!("task script exited with status {}", vm.exit_status));
                }
            }
        }
    } else if vm.start_request() {
        let cb = Zval::Str(ZStr::from(job.target.as_str()));
        let arg = job.payload.to_zval();
        ret_val = vm.call_value(&cb, vec![arg]);
        if let Some(exc) = vm.exception.take() {
            err_msg = Some(format_exception(&exc));
        } else if vm.bailout || vm.exit_status != 0 {
            if let Some((_, ref msg, _, _)) = vm.last_error {
                err_msg = Some(msg.clone());
            } else {
                err_msg = Some(format!("task callable '{}' failed", job.target));
            }
        }
    } else if let Some(exc) = vm.exception.take() {
        err_msg = Some(format_exception(&exc));
    } else {
        err_msg = Some("task request startup failed".to_string());
    }

    let result = match err_msg {
        Some(msg) => Err(msg),
        None => match ret_val {
            Some(v) => SharedVal::from_zval(&v).map_err(|e| format!("task return value: {e}")),
            None => Ok(SharedVal::Null),
        },
    };

    vm.shutdown();
    let output = vm.take_output();
    let stderr = php_engine::Vm::take_stderr();
    let result = match result {
        Ok(v) => Ok(v),
        Err(msg) => {
            let trimmed = String::from_utf8_lossy(&stderr).trim().to_string();
            if msg.starts_with("task script exited") && !trimmed.is_empty() {
                Err(trimmed)
            } else {
                Err(msg)
            }
        }
    };

    TaskOutcome {
        result,
        output,
        duration_us: started.elapsed().as_micros() as u64,
    }
}
