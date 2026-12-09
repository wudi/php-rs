//! Owns executable code and the ABI boundary for the native compiler.

use std::sync::Mutex;

use cranelift_codegen::{
    ir::{AbiParam, types},
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

use crate::jit::MAX_JIT_SLOTS;
use crate::jit::safe_scalar::{BlockFunction, Function};

type Poll = extern "C" fn() -> u8;
type Entry = unsafe extern "C" fn(*mut i64, Poll) -> u64;

struct Memory(Option<JITModule>);

impl Drop for Memory {
    fn drop(&mut self) {
        if let Some(module) = self.0.take() {
            // SAFETY: The entry pointer never escapes NativeCode. All callers
            // borrow that owner across the call, so no invocation can remain.
            unsafe { module.free_memory() };
        }
    }
}

pub(crate) struct NativeCode {
    entry: Entry,
    // JITModule is Send, but its compiler metadata is not Sync. The module
    // stays immutable after publication and execution requires no lock.
    _memory: Mutex<Memory>,
}

impl NativeCode {
    pub(crate) fn compile_loop(graph: &BlockFunction, slot_count: usize) -> Option<Self> {
        Self::compile(slot_count, |builder| {
            graph.lower_native(builder, slot_count)
        })
    }

    pub(crate) fn compile_function(function: &Function, slot_count: usize) -> Option<Self> {
        Self::compile(slot_count, |builder| {
            function.lower_native(builder, slot_count)
        })
    }

    fn compile(
        slot_count: usize,
        lower: impl FnOnce(&mut FunctionBuilder<'_>) -> Option<()>,
    ) -> Option<Self> {
        if slot_count > MAX_JIT_SLOTS {
            return None;
        }
        let mut flags = settings::builder();
        flags.set("opt_level", "speed").ok()?;
        flags.set("is_pic", "false").ok()?;
        let isa = cranelift_native::builder()
            .ok()?
            .finish(settings::Flags::new(flags))
            .ok()?;
        let backend = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
        let mut memory = Memory(Some(JITModule::new(backend)));
        let module = memory.0.as_mut().expect("private JIT module");
        let config = module.target_config();
        let pointer = config.pointer_type();
        let mut context = module.make_context();
        context.func.signature.params = vec![AbiParam::new(pointer), AbiParam::new(pointer)];
        context.func.signature.returns = vec![AbiParam::new(types::I64)];
        let id = module
            .declare_function(
                "php_rs_native_entry",
                Linkage::Local,
                &context.func.signature,
            )
            .ok()?;
        let mut builder_context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        lower(&mut builder)?;
        builder.seal_all_blocks();
        builder.finalize(config);
        module.define_function(id, &mut context).ok()?;
        module.finalize_definitions().ok()?;
        let pointer = module.get_finalized_function(id);
        // SAFETY: The function was finalized with Entry's target ABI and
        // signature. The module stays alive for every use of the entry.
        let entry = unsafe { std::mem::transmute::<*const u8, Entry>(pointer) };
        Some(Self {
            entry,
            _memory: Mutex::new(memory),
        })
    }

    pub(crate) fn execute(&self, slots: &mut [i64; MAX_JIT_SLOTS], poll: Poll) -> Result<u32, u32> {
        // SAFETY: Lowering bounds all loads and stores to the slot buffer. The
        // buffer and callback stay live for the complete native invocation.
        let result = unsafe { (self.entry)(slots.as_mut_ptr(), poll) };
        let ip = result as u32;
        if result >> 32 == 0 { Ok(ip) } else { Err(ip) }
    }
}
