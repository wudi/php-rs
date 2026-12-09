//! Admission and publication of native leaf functions within a JIT cache generation.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::{FunctionEntry, safe_scalar::Function};
use crate::jit_native::NativeCode;

/// Completed checked calls needed before paying for a native leaf compilation.
pub(super) const NATIVE_LEAF_THRESHOLD: u32 = 256;
const REJECTED: u32 = NATIVE_LEAF_THRESHOLD + 1;

pub(super) struct NativeLeaf {
    checked: Mutex<Option<Arc<Function>>>,
    native: OnceLock<Arc<NativeCode>>,
    completed: AtomicU32,
    slot_count: usize,
    owner_pid: u32,
}

impl NativeLeaf {
    pub(super) fn new(code: Function, slot_count: usize) -> Self {
        Self {
            checked: Mutex::new(Some(Arc::new(code))),
            native: OnceLock::new(),
            completed: AtomicU32::new(0),
            slot_count,
            owner_pid: std::process::id(),
        }
    }

    pub(super) fn native(&self) -> Option<&Arc<NativeCode>> {
        self.native.get()
    }

    pub(super) fn bind(self: &Arc<Self>) -> FunctionEntry {
        if let Some(native) = self.native() {
            return FunctionEntry::Native(native.clone());
        }
        // Binding runs in the cache's owning process. Execution keeps the
        // checked snapshot or the published entry without taking this lock.
        let checked = self.checked.lock().unwrap_or_else(|e| e.into_inner());
        match checked.as_ref() {
            Some(code) if self.completed.load(Ordering::Relaxed) == REJECTED => {
                FunctionEntry::Checked(code.clone())
            }
            Some(code) => FunctionEntry::Tiered {
                checked: code.clone(),
                leaf: self.clone(),
            },
            None => FunctionEntry::Native(self.native().expect("published native leaf").clone()),
        }
    }

    pub(super) fn record_completion(&self, code: &Function) -> bool {
        let previous = self
            .completed
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < NATIVE_LEAF_THRESHOLD).then_some(n + 1)
            });
        previous == Ok(NATIVE_LEAF_THRESHOLD - 1) && self.promote(code)
    }

    #[cold]
    fn promote(&self, code: &Function) -> bool {
        // A fork child can execute the snapshot it inherited, but cannot
        // publish through a cache lock that belonged to another process.
        if self.owner_pid != std::process::id() {
            self.completed.store(REJECTED, Ordering::Relaxed);
            return false;
        }
        let _pause = crate::mem::pause();
        let Some(native) = NativeCode::compile_function(code, self.slot_count) else {
            self.completed.store(REJECTED, Ordering::Relaxed);
            return false;
        };
        assert!(self.native.set(Arc::new(native)).is_ok());
        // Publish first so a concurrent binder always finds an entry. Calls
        // already holding checked code keep it alive until they return.
        let retired = self
            .checked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(retired);
        true
    }
}
