//! Cranelift Tier-1 native JIT compiler (`php-jit`).
//!
//! Compiles hot monomorphic scalar PHP functions (including self-recursive
//! kernels like Fibonacci) and hot scalar loop regions (via On-Stack
//! Replacement on backward jumps) directly into native machine code using
//! Cranelift SSA IR.
//!
//! Correctness invariant: every operation that can diverge from unboxed native
//! arithmetic (signed integer overflow -> float promotion, division/modulo by
//! zero, negative or >=64-bit shift, NaN-to-bool PHP 8.5 warning, execution
//! timeout, async `pcntl` signals, or recursion stack limits) branches to a
//! cold deoptimization stub that spills live registers back to the VM and
//! resumes the exact interpreter opcode. Thus `php -n` semantics stay
//! byte-for-byte identical.

pub mod analyze;
pub mod lower;
pub mod runtime;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use cranelift_codegen::Context;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::Module;

use crate::opcode::OpArray;
use crate::zval::Zval;

/// Maximum number of active scalar slots tracked in a single Tier-1 JIT unit.
pub const MAX_JIT_SLOTS: usize = 64;

/// Number of loop back-edge iterations between interrupt/timeout polls inside
/// JIT code.
pub const JIT_POLL_INTERVAL: i64 = 4096;

/// Call count before a loop-free scalar function is JIT-compiled.
pub const FUNC_JIT_THRESHOLD: u32 = 16;

/// Loop back-edge hits before a natural loop region triggers OSR compilation.
pub const LOOP_OSR_THRESHOLD: u32 = 32;

/// Normal completion of a JIT function or OSR loop exit.
pub const STATUS_OK: u32 = 0;
/// Mid-execution deoptimization: `slots_buf` holds live values to write back
/// and execution must resume at `resume_ip` in `Vm::run_ops`.
pub const STATUS_DEOPT: u32 = 1;
/// Pure-function fallback: no observable side effects occurred; re-execute the
/// function call from entry in the interpreter (used by self-recursive JIT).
pub const STATUS_FALLBACK_ENTRY: u32 = 2;

static NEXT_VM_ID: AtomicU64 = AtomicU64::new(1);

/// Unboxed scalar type tracked by the Tier-1 JIT.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScalarTy {
    Int,
    Float,
    Bool,
}

impl ScalarTy {
    #[inline]
    pub fn from_zval(v: &Zval) -> Option<Self> {
        match v {
            Zval::Long(_) => Some(ScalarTy::Int),
            Zval::Double(_) => Some(ScalarTy::Float),
            Zval::Bool(_) => Some(ScalarTy::Bool),
            _ => None,
        }
    }

    #[inline]
    pub fn encode_zval(self, v: &Zval) -> Option<i64> {
        match (self, v) {
            (ScalarTy::Int, Zval::Long(n)) => Some(*n),
            (ScalarTy::Float, Zval::Double(d)) => Some(d.to_bits() as i64),
            (ScalarTy::Bool, Zval::Bool(b)) => Some(*b as i64),
            _ => None,
        }
    }

    #[inline]
    pub fn decode_zval(self, raw: i64) -> Zval {
        match self {
            ScalarTy::Int => Zval::Long(raw),
            ScalarTy::Float => Zval::Double(f64::from_bits(raw as u64)),
            ScalarTy::Bool => Zval::Bool(raw != 0),
        }
    }
}

/// Shared execution context passed by pointer from the VM into JIT code.
#[repr(C)]
pub struct JitCtx {
    /// Pointer to `pcntl::INTERRUPT` atomic bool.
    pub pcntl_interrupt: *const AtomicBool,
    /// Pointer to `timer` expired atomic bool (or static `false` if unarmed).
    pub timer_expired: *const AtomicBool,
    /// Remaining recursive call depth before falling back to the interpreter.
    pub recursion_limit: i32,
    /// Poll countdown shared across recursive calls.
    pub poll_countdown: i32,
    /// Output status (`STATUS_OK`, `STATUS_DEOPT`, or `STATUS_FALLBACK_ENTRY`).
    pub status: u32,
    /// Target opcode IP for OSR exit or deopt resumption.
    pub resume_ip: u32,
}

impl JitCtx {
    #[inline]
    pub fn new(
        pcntl_interrupt: *const AtomicBool,
        timer_expired: *const AtomicBool,
        recursion_limit: i32,
    ) -> Self {
        Self {
            pcntl_interrupt,
            timer_expired,
            recursion_limit,
            poll_countdown: JIT_POLL_INTERVAL as i32,
            status: STATUS_OK,
            resume_ip: 0,
        }
    }
}

/// Native entry signature for compiled OSR loops:
/// `(slots_buf, ctx) -> target_ip`.
pub type LoopEntryFn = unsafe extern "C" fn(*mut i64, *mut JitCtx) -> u32;

/// Native entry signature for compiled scalar functions:
/// `(slots_buf, ctx) -> raw_return_bits`.
pub type FuncEntryFn = unsafe extern "C" fn(*mut i64, *mut JitCtx) -> i64;

/// A compiled OSR loop region.
#[derive(Clone)]
pub struct CompiledLoop {
    pub header_ip: u32,
    pub backedge_ip: u32,
    /// `(php_slot_index, scalar_type)` ordered to match `slots_buf`.
    pub slots: Vec<(u32, ScalarTy)>,
    /// Bitmask of entries in `slots` that must match types on entry.
    pub live_in_mask: u64,
    /// Bitmask of entries in `slots` written anywhere in the region.
    pub written_mask: u64,
    /// Per-target-ip bitmask of slots that are valid to write back on exit/deopt.
    pub exit_valid_masks: Vec<(u32, u64)>,
    pub entry_fn: LoopEntryFn,
}

impl CompiledLoop {
    #[inline]
    pub fn valid_mask_for_ip(&self, ip: u32) -> u64 {
        for &(tip, mask) in &self.exit_valid_masks {
            if tip == ip {
                return mask;
            }
        }
        self.live_in_mask | self.written_mask
    }
}

/// A compiled scalar user function.
#[derive(Clone)]
pub struct CompiledFunc {
    pub param_tys: Vec<ScalarTy>,
    pub ret_ty: Option<ScalarTy>,
    pub is_recursive: bool,
    /// `(php_slot_index, scalar_type)` ordered to match `slots_buf` for
    /// non-recursive deopt writeback.
    pub slots: Vec<(u32, ScalarTy)>,
    /// Per-deopt-ip bitmask of slots valid to write back into a materialized frame.
    pub deopt_valid_masks: Vec<(u32, u64)>,
    pub entry_fn: FuncEntryFn,
}

impl CompiledFunc {
    #[inline]
    pub fn valid_mask_for_ip(&self, ip: u32) -> u64 {
        for &(tip, mask) in &self.deopt_valid_masks {
            if tip == ip {
                return mask;
            }
        }
        0
    }
}

/// Cached function-level JIT state attached to an `OpArray`.
#[derive(Default)]
pub enum FuncJitState {
    #[default]
    Unprofiled,
    Compiled(std::rc::Rc<CompiledFunc>),
    Unsupported,
}

/// Cached loop-level JIT state for one `(header_ip, backedge_ip)` pair.
pub struct LoopCacheEntry {
    pub header_ip: u32,
    pub backedge_ip: u32,
    pub hits: u32,
    pub state: LoopJitState,
}

pub enum LoopJitState {
    Profiling,
    Compiled(std::rc::Rc<CompiledLoop>),
    Unsupported,
}

/// Per-`OpArray` JIT metadata, scoped to one `Vm` instance via `vm_id`.
#[derive(Default)]
pub struct OpArrayJit {
    pub vm_id: u64,
    pub call_count: u32,
    pub has_backedge: Option<bool>,
    pub func: FuncJitState,
    pub loops: Vec<LoopCacheEntry>,
}

impl Drop for OpArrayJit {
    fn drop(&mut self) {
        let _pause = crate::mem::pause();
        self.func = FuncJitState::Unprofiled;
        self.loops.clear();
        self.loops.shrink_to_fit();
    }
}

impl std::fmt::Debug for OpArrayJit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpArrayJit")
            .field("vm_id", &self.vm_id)
            .field("call_count", &self.call_count)
            .field("loops", &self.loops.len())
            .finish()
    }
}

impl OpArrayJit {
    #[inline]
    pub fn ensure_vm(&mut self, vm_id: u64) {
        if self.vm_id != vm_id {
            self.vm_id = vm_id;
            self.call_count = 0;
            self.func = FuncJitState::Unprofiled;
            self.loops.clear();
        }
    }

    pub fn op_array_has_backedge(&mut self, oa: &OpArray) -> bool {
        if let Some(b) = self.has_backedge {
            return b;
        }
        let found = oa.ops.iter().enumerate().any(|(ip, op)| {
            matches!(
                op.code,
                crate::opcode::Opcode::Jmp
                    | crate::opcode::Opcode::JmpZ
                    | crate::opcode::Opcode::JmpNz
                    | crate::opcode::Opcode::JmpZEx
                    | crate::opcode::Opcode::JmpNzEx
            ) && (op.jmp as usize) <= ip
        });
        self.has_backedge = Some(found);
        found
    }
}

/// Runtime JIT diagnostics counters (printed when `PHPRS_JIT_STATS=1`).
#[derive(Default, Clone, Debug)]
pub struct JitStats {
    pub funcs_compiled: u64,
    pub loops_compiled: u64,
    pub func_entries: u64,
    pub loop_osr_entries: u64,
    pub deopts: u64,
    pub fallbacks: u64,
}

/// Per-`Vm` Cranelift JIT module & compiler state (lazily allocated on first
/// hot function or loop so cold scripts pay zero initialization cost).
pub struct JitRuntime {
    pub vm_id: u64,
    module: Option<JITModule>,
    ctx: Option<Context>,
    fb_ctx: Option<FunctionBuilderContext>,
    next_id: u64,
    pub stats: JitStats,
    pub print_stats: bool,
}

impl JitRuntime {
    pub fn new(vm_id: u64) -> Option<Self> {
        let _pause = crate::mem::pause();
        let mut flag_builder = settings::builder();
        flag_builder.set("opt_level", "speed").ok()?;
        // Cranelift JIT requires PIC off or default on some hosts; use_colocated_libcalls
        // false keeps host symbol relocations safe on macOS arm64 & Linux x86_64.
        flag_builder.set("use_colocated_libcalls", "false").ok()?;
        let isa_builder = cranelift_native::builder().ok()?;
        let isa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .ok()?;
        let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
        let module = JITModule::new(builder);
        let ctx = module.make_context();
        let print_stats = std::env::var("PHPRS_JIT_STATS")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        Some(Self {
            vm_id,
            module: Some(module),
            ctx: Some(ctx),
            fb_ctx: Some(FunctionBuilderContext::new()),
            next_id: 0,
            stats: JitStats::default(),
            print_stats,
        })
    }

    pub fn compile_function_plan(
        &mut self,
        oa: &OpArray,
        plan: &analyze::FuncPlan,
    ) -> Option<CompiledFunc> {
        let _pause = crate::mem::pause();
        let id = self.next_id;
        self.next_id += 1;
        let compiled = lower::compile_function(
            self.module.as_mut()?,
            self.ctx.as_mut()?,
            self.fb_ctx.as_mut()?,
            oa,
            plan,
            id,
        )?;
        self.stats.funcs_compiled += 1;
        Some(compiled)
    }

    pub fn compile_loop_plan(
        &mut self,
        oa: &OpArray,
        plan: &analyze::LoopPlan,
    ) -> Option<CompiledLoop> {
        let _pause = crate::mem::pause();
        let id = self.next_id;
        self.next_id += 1;
        let compiled = lower::compile_loop(
            self.module.as_mut()?,
            self.ctx.as_mut()?,
            self.fb_ctx.as_mut()?,
            oa,
            plan,
            id,
        )?;
        self.stats.loops_compiled += 1;
        Some(compiled)
    }
}

impl Drop for JitRuntime {
    fn drop(&mut self) {
        let _pause = crate::mem::pause();
        if self.print_stats && (self.stats.funcs_compiled > 0 || self.stats.loops_compiled > 0) {
            eprintln!(
                "[php-rs jit] funcs_compiled={} loops_compiled={} func_entries={} loop_osr_entries={} deopts={} fallbacks={}",
                self.stats.funcs_compiled,
                self.stats.loops_compiled,
                self.stats.func_entries,
                self.stats.loop_osr_entries,
                self.stats.deopts,
                self.stats.fallbacks,
            );
        }
        self.fb_ctx.take();
        self.ctx.take();
        self.module.take();
    }
}

/// Allocate a fresh monotonic VM identifier for JIT cache scoping.
pub fn next_vm_id() -> u64 {
    NEXT_VM_ID.fetch_add(1, Ordering::Relaxed)
}

/// Default JIT enablement from environment (`PHPRS_JIT=0|false|off` disables).
pub fn default_enabled() -> bool {
    match std::env::var("PHPRS_JIT") {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
}
