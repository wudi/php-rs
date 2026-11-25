//! Registry-owned native state shared by reusable requests and worker threads.
use std::any::Any;
use std::marker::PhantomData;
use std::sync::Arc;

use super::{ExtensionDefinition, ExtensionRegistry};

/// Immutable registration callback, called once per registry in dependency order.
/// It has no VM and must not access PHP values or request-local engine stores.
pub type ProcessInit = fn(&ProcessContext<'_>) -> Result<ProcessData, String>;

struct Data {
    value: Option<Box<dyn Any + Send + Sync>>,
}
impl Drop for Data {
    fn drop(&mut self) {
        // Final ownership can be released on any worker thread. Persistent
        // allocations and native resource destruction are outside its PHP heap.
        let _persistent = crate::mem::pause();
        drop(self.value.take());
    }
}

/// Type-erased persistent module data. PHP values cannot cross this boundary.
///
/// ```compile_fail
/// use php_engine::extension::ProcessData;
/// use php_engine::zval::Zval;
/// let _ = ProcessData::new(|| Zval::Null);
/// ```
#[derive(Clone)]
pub struct ProcessData(Arc<Data>);
impl ProcessData {
    /// Construct native data outside request memory accounting. The data's Drop
    /// must release native resources only; it must not execute PHP.
    pub fn new<T: Any + Send + Sync>(initialize: impl FnOnce() -> T) -> Self {
        let _persistent = crate::mem::pause();
        Self(Arc::new(Data {
            value: Some(Box::new(initialize())),
        }))
    }
    fn typed<T: Any + Send + Sync>(&self) -> Result<ProcessState<T>, ProcessStateError> {
        if !self.0.value.as_ref().is_some_and(|value| value.is::<T>()) {
            return Err(ProcessStateError::TypeMismatch);
        }
        Ok(ProcessState {
            data: self.clone(),
            marker: PhantomData,
        })
    }
}

/// A typed shared native-state handle. It can outlive its registry and requests.
/// Last-owner Drop, rather than request shutdown, releases the native resource.
pub struct ProcessState<T: Any + Send + Sync> {
    data: ProcessData,
    marker: PhantomData<T>,
}
impl<T: Any + Send + Sync> Clone for ProcessState<T> {
    fn clone(&self) -> Self {
        Self {
            data: self.data.clone(),
            marker: PhantomData,
        }
    }
}
impl<T: Any + Send + Sync> ProcessState<T> {
    /// Access native data without charging persistent allocations to PHP's heap.
    /// Use native synchronization for mutation. Do not execute PHP in this
    /// closure: release native locks and leave this scope before calling PHP.
    pub fn with<R>(&self, operation: impl FnOnce(&T) -> R) -> R {
        let _persistent = crate::mem::pause();
        operation(self.data.0.value.as_ref().unwrap().downcast_ref().unwrap())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessStateError {
    UnknownModule(String),
    TypeMismatch,
}
impl std::fmt::Display for ProcessStateError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownModule(name) => write!(out, "extension {name:?} is not loaded"),
            Self::TypeMismatch => out.write_str("extension persistent data has a different type"),
        }
    }
}
impl std::error::Error for ProcessStateError {}

/// Initialization sees only persistent metadata and already initialized state.
/// Declare dependencies to guarantee another module is initialized first.
pub struct ProcessContext<'a> {
    pub(crate) registry: &'a ExtensionRegistry,
    pub(crate) module: &'a ExtensionDefinition,
}
impl ProcessContext<'_> {
    pub fn module(&self) -> &ExtensionDefinition {
        self.module
    }
    pub fn state<T: Any + Send + Sync>(
        &self,
        module: &[u8],
    ) -> Result<Option<ProcessState<T>>, ProcessStateError> {
        self.registry.process_state(module)
    }
}

#[derive(Default)]
pub(crate) struct ProcessStates(Vec<(&'static str, ProcessData)>);
impl ProcessStates {
    pub(crate) fn insert(&mut self, module: &'static str, data: ProcessData) {
        self.0.push((module, data));
    }
    pub(crate) fn get<T: Any + Send + Sync>(
        &self,
        module: &'static str,
    ) -> Result<Option<ProcessState<T>>, ProcessStateError> {
        self.0
            .iter()
            .find(|(name, _)| *name == module)
            .map(|(_, data)| data.typed())
            .transpose()
    }
}
impl Drop for ProcessStates {
    fn drop(&mut self) {
        let _persistent = crate::mem::pause();
        // Dependencies remain owned until their dependents have been released.
        while let Some((_, data)) = self.0.pop() {
            drop(data);
        }
    }
}
