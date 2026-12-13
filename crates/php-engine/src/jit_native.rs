//! Owns executable code and the ABI boundary for the native compiler.

use std::sync::{Arc, Mutex};

use cranelift_codegen::{
    ir::{AbiParam, types},
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module};

use crate::jit::MAX_JIT_SLOTS;
use crate::jit::safe_scalar::{BlockFunction, Function, InlineCall};

type Poll = extern "C" fn() -> u8;
type Entry = unsafe extern "C" fn(*mut i64, Poll) -> u64;

struct Memory(Option<JITModule>);

impl Drop for Memory {
    fn drop(&mut self) {
        if let Some(module) = self.0.take() {
            // SAFETY: The last entry owning this module has been dropped.
            // Every invocation borrows its entry for the duration of the call.
            unsafe { module.free_memory() };
        }
    }
}

#[derive(Clone)]
pub(crate) struct NativeCode {
    entry: Entry,
    // JITModule is Send, but its compiler metadata is not Sync. The module
    // stays immutable after publication and execution requires no lock.
    _memory: Arc<Mutex<Memory>>,
}

impl NativeCode {
    pub(crate) fn compile_loop(
        graph: &BlockFunction,
        slot_count: usize,
        inlined: &[InlineCall],
    ) -> Option<Self> {
        Self::compile(slot_count, |builder| {
            graph.lower_native(builder, slot_count, inlined)
        })
    }

    pub(crate) fn compile_function(function: &Function, slot_count: usize) -> Option<Self> {
        Self::compile(slot_count, |builder| {
            function.lower_native(builder, slot_count)
        })
    }

    pub(crate) fn compile_functions(
        functions: &[(Arc<Function>, usize)],
    ) -> Option<Vec<Option<Self>>> {
        // Defining all entries before finalization lets Cranelift place
        // several functions on the same writable page before it becomes RX.
        let mut memory = Self::module()?;
        let module = memory.0.as_mut().expect("private JIT module");
        let ids = functions
            .iter()
            .enumerate()
            .map(|(index, (function, slot_count))| {
                Self::define(
                    module,
                    &format!("php_rs_native_entry_{index}"),
                    *slot_count,
                    |builder| function.lower_native(builder, *slot_count),
                )
            })
            .collect::<Result<Vec<_>, ()>>()
            .ok()?;
        let memory = Self::finalize(memory)?;
        Some(
            ids.into_iter()
                .map(|id| id.map(|id| Self::entry(&memory, id)))
                .collect(),
        )
    }

    fn compile(
        slot_count: usize,
        lower: impl FnOnce(&mut FunctionBuilder<'_>) -> Option<()>,
    ) -> Option<Self> {
        let mut memory = Self::module()?;
        let module = memory.0.as_mut().expect("private JIT module");
        let id = Self::define(module, "php_rs_native_entry", slot_count, lower).ok()??;
        let memory = Self::finalize(memory)?;
        Some(Self::entry(&memory, id))
    }

    fn module() -> Option<Memory> {
        let mut flags = settings::builder();
        flags.set("opt_level", "speed").ok()?;
        flags.set("is_pic", "false").ok()?;
        let isa = cranelift_native::builder()
            .ok()?
            .finish(settings::Flags::new(flags))
            .ok()?;
        let backend = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
        Some(Memory(Some(JITModule::new(backend))))
    }

    fn define(
        module: &mut JITModule,
        name: &str,
        slot_count: usize,
        lower: impl FnOnce(&mut FunctionBuilder<'_>) -> Option<()>,
    ) -> Result<Option<FuncId>, ()> {
        if slot_count > MAX_JIT_SLOTS {
            return Ok(None);
        }
        let config = module.target_config();
        let pointer = config.pointer_type();
        let mut context = module.make_context();
        context.func.signature.params = vec![AbiParam::new(pointer), AbiParam::new(pointer)];
        context.func.signature.returns = vec![AbiParam::new(types::I64)];
        let mut builder_context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        if lower(&mut builder).is_none() {
            return Ok(None);
        }
        builder.seal_all_blocks();
        builder.finalize(config);
        let id = module
            .declare_function(name, Linkage::Local, &context.func.signature)
            .map_err(|_| ())?;
        module.define_function(id, &mut context).map_err(|_| ())?;
        Ok(Some(id))
    }

    fn finalize(mut memory: Memory) -> Option<Arc<Mutex<Memory>>> {
        memory.0.as_mut()?.finalize_definitions().ok()?;
        Some(Arc::new(Mutex::new(memory)))
    }

    fn entry(memory: &Arc<Mutex<Memory>>, id: FuncId) -> Self {
        let owner = memory.lock().unwrap_or_else(|e| e.into_inner());
        let pointer = owner
            .0
            .as_ref()
            .expect("finalized JIT module")
            .get_finalized_function(id);
        // SAFETY: The function was finalized with Entry's target ABI and
        // signature. The module stays alive for every use of the entry.
        let entry = unsafe { std::mem::transmute::<*const u8, Entry>(pointer) };
        Self {
            entry,
            _memory: memory.clone(),
        }
    }

    pub(crate) fn execute(&self, slots: &mut [i64; MAX_JIT_SLOTS], poll: Poll) -> Result<u32, u32> {
        // SAFETY: Lowering bounds all loads and stores to the slot buffer. The
        // buffer and callback stay live for the complete native invocation.
        let result = unsafe { (self.entry)(slots.as_mut_ptr(), poll) };
        let ip = result as u32;
        if result >> 32 == 0 { Ok(ip) } else { Err(ip) }
    }
}
