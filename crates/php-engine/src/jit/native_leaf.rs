//! Admission and publication of native leaf functions within a JIT cache generation.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use super::{FunctionEntry, safe_scalar::Function};
use crate::jit_native::NativeCode;

/// Completed checked calls needed before paying for a native leaf compilation.
pub(super) const NATIVE_LEAF_THRESHOLD: u32 = 256;
pub(super) const BATCH_DEADLINE: u32 = NATIVE_LEAF_THRESHOLD + 32;
pub(super) const BATCH_SIZE: usize = 8;
const REJECTED: u32 = BATCH_DEADLINE + 1;

#[derive(Default)]
pub(super) struct NativeBatch {
    pending: Mutex<Vec<Weak<NativeLeaf>>>,
}

impl NativeBatch {
    fn promote(&self, leaf: &Arc<NativeLeaf>, first: bool) -> (u64, u64) {
        let leaves = {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let candidate = Arc::downgrade(leaf);
            if first {
                pending.retain(|entry| entry.strong_count() != 0);
                pending.push(candidate.clone());
            }
            // The deadline may race ahead of the worker adding this leaf. In
            // that case the worker that adds it also sees the deadline.
            if pending.len() < BATCH_SIZE
                && (leaf.completed.load(Ordering::Relaxed) < BATCH_DEADLINE
                    || !pending.iter().any(|entry| entry.ptr_eq(&candidate)))
            {
                return (0, 0);
            }
            std::mem::take(&mut *pending)
        };
        let leaves: Vec<_> = leaves
            .into_iter()
            .filter_map(|leaf| leaf.upgrade())
            .collect();
        let functions: Vec<_> = leaves
            .iter()
            .map(|leaf| {
                let code = leaf.checked.lock().unwrap_or_else(|e| e.into_inner());
                (
                    code.as_ref().expect("pending checked leaf").clone(),
                    leaf.slot_count,
                )
            })
            .collect();
        if leaves.len() > 1
            && let Some(batch) = NativeCode::compile_functions(&functions)
        {
            let compiled = leaves
                .iter()
                .zip(batch)
                .map(|(leaf, code)| u64::from(leaf.publish(code)))
                .sum();
            return (compiled, u64::from(compiled != 0));
        }
        let compiled = leaves
            .iter()
            .zip(functions)
            .map(|(leaf, (code, _))| u64::from(leaf.compile_single(&code)))
            .sum();
        (compiled, 0)
    }
}

pub(super) struct NativeLeaf {
    checked: Mutex<Option<Arc<Function>>>,
    native: OnceLock<NativeCode>,
    completed: AtomicU32,
    slot_count: usize,
    owner_pid: u32,
    batch: Option<Arc<NativeBatch>>,
}

impl NativeLeaf {
    pub(super) fn new(code: Function, slot_count: usize, batch: Option<Arc<NativeBatch>>) -> Self {
        Self {
            checked: Mutex::new(Some(Arc::new(code))),
            native: OnceLock::new(),
            completed: AtomicU32::new(0),
            slot_count,
            owner_pid: std::process::id(),
            batch,
        }
    }

    pub(super) fn native(&self) -> Option<&NativeCode> {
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

    /// Returns the number of published functions and shared code batches.
    pub(super) fn record_completion(
        self: &Arc<Self>,
        code: &Function,
        polled_back_edge: bool,
    ) -> (u64, u64) {
        let limit = if self.batch.is_some() {
            BATCH_DEADLINE
        } else {
            NATIVE_LEAF_THRESHOLD
        };
        // A completed back-edge poll already accounts for thousands of
        // iterations in this call. It can advance directly to promotion.
        let credit = if polled_back_edge { limit } else { 1 };
        let Ok(previous) = self
            .completed
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < limit).then_some((n + credit).min(limit))
            })
        else {
            return (0, 0);
        };
        let completed = (previous + credit).min(limit);
        let first = previous < NATIVE_LEAF_THRESHOLD && completed >= NATIVE_LEAF_THRESHOLD;
        if first || completed == BATCH_DEADLINE {
            return self.promote(code, first);
        }
        (0, 0)
    }

    #[cold]
    fn promote(self: &Arc<Self>, code: &Function, first: bool) -> (u64, u64) {
        // A fork child can execute the snapshot it inherited, but cannot
        // publish through a cache lock that belonged to another process.
        if self.owner_pid != std::process::id() {
            self.completed.store(REJECTED, Ordering::Relaxed);
            return (0, 0);
        }
        let _pause = crate::mem::pause();
        if let Some(batch) = &self.batch {
            return batch.promote(self, first);
        }
        (u64::from(self.compile_single(code)), 0)
    }

    fn compile_single(&self, code: &Function) -> bool {
        self.publish(NativeCode::compile_function(code, self.slot_count))
    }

    fn publish(&self, native: Option<NativeCode>) -> bool {
        let Some(native) = native else {
            self.completed.store(REJECTED, Ordering::Relaxed);
            return false;
        };
        assert!(self.native.set(native).is_ok());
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
