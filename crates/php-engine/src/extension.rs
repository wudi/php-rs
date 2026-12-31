//! Rust extension authoring API. This API does not define a native binary ABI.
//!
//! Definitions can be shared between workers. Request state and retained PHP
//! values belong to one VM and cannot be sent to another thread.

#![deny(unsafe_code)]

pub mod declarations;
#[allow(unsafe_code, reason = "dynamic C extension loading and callbacks")]
pub mod native;
mod process;
pub use crate::builtins::BuiltinClass as NativeClassHandlers;
pub use declarations::{
    ClassDefinition, ConstantArrayItem, ConstantDefinition, ConstantDeprecation, ConstantKey,
    ConstantValue, FunctionDefinition, IniAccess, IniDefinition, IniModify, IniStage,
};
pub(crate) use process::ProcessStates;
pub use process::{ProcessContext, ProcessData, ProcessInit, ProcessState, ProcessStateError};

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

pub use crate::builtins::extensions::{
    Dependency, DependencyKind, ExtensionDefinition, ExtensionRegistry, FunctionTable, InfoRows,
    ModuleInfo, RegistryError, RequestStartError,
};
use crate::zval::Zval;

/// An explicit strong request root, owned by the state that created it.
/// Copies identify the same root; releasing any copy invalidates every copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RetainedValue {
    owner: u64,
    id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateError {
    UnknownModule(String),
    Closed,
    InvalidHandle,
    AlreadyInitialized,
    TypeMismatch,
    Exhausted,
}

impl std::fmt::Display for StateError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownModule(name) => write!(out, "extension {name:?} is not loaded"),
            Self::Closed => out.write_str("extension request state is closed"),
            Self::InvalidHandle => {
                out.write_str("retained value is released or belongs to another state")
            }
            Self::AlreadyInitialized => {
                out.write_str("extension request data is already initialized")
            }
            Self::TypeMismatch => out.write_str("extension request data has a different type"),
            Self::Exhausted => out.write_str("extension request handle space exhausted"),
        }
    }
}

impl std::error::Error for StateError {}

/// Per-module, per-VM native data and explicit PHP roots.
///
/// Retained values are external GC roots, not object payload edges. An object
/// payload that owns PHP values instead implements `object::NativeData::trace`.
/// Native data stored with `initialize` must keep PHP values in this root set,
/// rather than in the type-erased data itself. Clone the returned `Rc<T>` before
/// calling PHP: no state borrow needs to span callback reentry.
///
/// A cloned state or native-data handle may outlive the VM. Shutdown clears all
/// PHP roots and closes this state; subsequent access returns `StateError::Closed`.
/// Native data is freed when its last `Rc` is released, so object payloads may
/// keep native resources alive until their own finalization. Native `Drop` must
/// not execute PHP.
pub struct RequestState {
    owner: u64,
    active: Cell<bool>,
    next: Cell<u64>,
    roots: RefCell<HashMap<u64, Zval>>,
    data: RefCell<Option<Rc<dyn Any>>>,
}

impl RequestState {
    fn new() -> Result<Self, StateError> {
        static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
        let owner = NEXT_OWNER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| StateError::Exhausted)?;
        Ok(Self {
            owner,
            active: Cell::new(true),
            next: Cell::new(1),
            roots: RefCell::new(HashMap::new()),
            data: RefCell::new(None),
        })
    }

    pub fn is_closed(&self) -> bool {
        !self.active.get()
    }

    fn check(&self) -> Result<(), StateError> {
        if self.active.get() {
            Ok(())
        } else {
            Err(StateError::Closed)
        }
    }

    fn check_handle(&self, handle: RetainedValue) -> Result<(), StateError> {
        self.check()?;
        if handle.owner == self.owner {
            Ok(())
        } else {
            Err(StateError::InvalidHandle)
        }
    }

    pub fn initialize<T: Any>(&self, data: T) -> Result<Rc<T>, StateError> {
        self.check()?;
        // Check before borrowing mutably so a rejected value is also dropped
        // outside the cell's borrow (its native finalizer may inspect state).
        if self.data.borrow().is_some() {
            return Err(StateError::AlreadyInitialized);
        }
        let data = Rc::new(data);
        *self.data.borrow_mut() = Some(data.clone());
        Ok(data)
    }

    pub fn data<T: Any>(&self) -> Result<Option<Rc<T>>, StateError> {
        self.check()?;
        let data = self.data.borrow().clone();
        data.map(|data| data.downcast().map_err(|_| StateError::TypeMismatch))
            .transpose()
    }

    pub fn retain(&self, value: Zval) -> Result<RetainedValue, StateError> {
        self.check()?;
        let id = self.next.get();
        self.next
            .set(id.checked_add(1).ok_or(StateError::Exhausted)?);
        self.roots.borrow_mut().insert(id, value);
        Ok(RetainedValue {
            owner: self.owner,
            id,
        })
    }

    /// Clone a root's value before calling PHP; the root set stays unborrowed.
    pub fn get(&self, handle: RetainedValue) -> Result<Zval, StateError> {
        self.check_handle(handle)?;
        self.roots
            .borrow()
            .get(&handle.id)
            .cloned()
            .ok_or(StateError::InvalidHandle)
    }

    pub fn replace(&self, handle: RetainedValue, value: Zval) -> Result<(), StateError> {
        self.check_handle(handle)?;
        let previous = {
            let mut roots = self.roots.borrow_mut();
            let slot = roots.get_mut(&handle.id).ok_or(StateError::InvalidHandle)?;
            std::mem::replace(slot, value)
        };
        drop(previous);
        Ok(())
    }

    pub fn release(&self, handle: RetainedValue) -> Result<(), StateError> {
        self.check_handle(handle)?;
        let previous = self
            .roots
            .borrow_mut()
            .remove(&handle.id)
            .ok_or(StateError::InvalidHandle)?;
        drop(previous);
        Ok(())
    }

    fn close(&self) {
        if !self.active.replace(false) {
            return;
        }
        let roots = std::mem::take(&mut *self.roots.borrow_mut());
        let data = self.data.borrow_mut().take();
        // Values can release object payloads that still use the native data.
        // Mark closed and release both borrows before running any finalizer.
        drop(roots);
        drop(data);
    }
}

#[derive(Default)]
pub(crate) struct RequestStates {
    closed: bool,
    states: Vec<(usize, &'static str, Rc<RequestState>)>,
}

impl RequestStates {
    pub(crate) fn get(
        &mut self,
        name: &'static str,
        order: usize,
    ) -> Result<Rc<RequestState>, StateError> {
        if self.closed {
            return Err(StateError::Closed);
        }
        if let Some((_, _, state)) = self.states.iter().find(|(slot, _, _)| *slot == order) {
            return Ok(state.clone());
        }
        let state = Rc::new(RequestState::new()?);
        self.states.push((order, name, state.clone()));
        self.states.sort_by_key(|(order, _, _)| *order);
        Ok(state)
    }

    pub(crate) fn close(&mut self) {
        self.closed = true;
        for (_, _, state) in self.states.iter().rev() {
            state.close();
        }
        self.states.clear();
    }
}

impl Drop for RequestStates {
    fn drop(&mut self) {
        // Unrun VMs, early returns and Rust unwinding must invalidate roots too.
        // This fallback executes no PHP; RequestGuard then dismantles cycles.
        for (_, _, state) in self.states.iter().rev() {
            state.close();
        }
    }
}
