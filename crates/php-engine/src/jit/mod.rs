//! Cranelift Tier-1 / Tier-2 native JIT compiler (`php-jit`).
//!
//! - **Tier 1**: Monomorphic scalar PHP functions (including direct native
//!   self-recursion) and hot scalar loop regions (via OSR on backward jumps).
//! - **Tier 2**: Packed `ZArray` indexing (`FetchDimR`, `AssignDim`,
//!   `AssignDimOp`, `Count`), typed `ZObject` property fast paths (`FetchObjR`,
//!   `AssignObj`, `AssignObjOp`, `*IncObj`/`*DecObj`), monomorphic method
//!   inlining inside hot loops, and a thread-persistent worker JIT cache so
//!   worker/FPM threads never recompile pure scalar/array kernels across
//!   requests.
//!
//! Correctness invariant: every guard failure (overflow, div/mod by zero,
//! invalid shift, NaN-to-bool PHP 8.5 warning, non-packed or out-of-bounds
//! array element, mismatched `ClassId`, lazy/ref/unset object property,
//! timeout, async `pcntl` signal, or recursion limit) branches to a cold
//! deoptimization stub and resumes the exact interpreter opcode.

pub mod analyze;
mod array_owner;
mod compiler_service;
pub mod helpers;
pub mod lower;
mod object_owner;
pub mod runtime;
mod safe_scalar;
mod safe_string;
mod string_owner;
mod string_summary;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use cranelift_codegen::Context;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::Module;
use xxhash_rust::xxh3::Xxh3;

use crate::opcode::{OpArray, OpArrayRef, Operand};
use crate::zval::Zval;

/// Maximum number of active `foreach` iterators tracked in a single JIT unit.
pub const MAX_JIT_ITERS: usize = 4;

/// Maximum number of distinct `ClassId`s bound via `JitCtx::class_ids` in a single JIT unit.
pub const MAX_JIT_CLASSES: usize = 8;

/// Maximum number of mutable string buffer slots owned by execution-local string owners in a single JIT unit.
pub const MAX_JIT_STR_BUFS: usize = 24;

/// Maximum number of distinct inlined helper `OpArray::literals` slices bound per JIT unit.
pub const MAX_JIT_INLINED_LITS: usize = 8;

/// Maximum number of active slots tracked in a single JIT compilation unit.
pub const MAX_JIT_SLOTS: usize = 64;

/// Number of loop back-edge iterations between interrupt/timeout polls inside
/// JIT code.
pub const JIT_POLL_INTERVAL: i64 = 4096;

/// Call count before a loop-free scalar/array function is JIT-compiled.
pub const FUNC_JIT_THRESHOLD: u32 = 16;

/// Loop back-edge hits before a natural loop region triggers OSR compilation.
pub const LOOP_OSR_THRESHOLD: u32 = 32;

/// Cap entries in the thread-persistent worker JIT cache.
const MAX_PERSISTENT_CACHE_ENTRIES: usize = 512;

/// Normal completion of a JIT function or OSR loop exit.
pub const STATUS_OK: u32 = 0;
/// Mid-execution deoptimization: `slots_buf` holds live values to write back
/// and execution must resume at `resume_ip` in `Vm::run_ops`.
pub const STATUS_DEOPT: u32 = 1;
/// Pure-function fallback: no observable side effects occurred; re-execute the
/// function call from entry in the interpreter (used by self-recursive JIT).
pub const STATUS_FALLBACK_ENTRY: u32 = 2;

static NEXT_VM_ID: AtomicU64 = AtomicU64::new(1);
static GLOBAL_JIT_COMPILES: AtomicU64 = AtomicU64::new(0);
static GLOBAL_JIT_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static GLOBAL_JIT_EXECS: AtomicU64 = AtomicU64::new(0);
static GLOBAL_JIT_DEOPTS: AtomicU64 = AtomicU64::new(0);
static GLOBAL_JIT_SHARED_ENTRIES: AtomicUsize = AtomicUsize::new(0);

/// Process-wide aggregate JIT metrics (updated once per VM teardown with zero
/// hot-loop overhead; exposed via `php-rs serve --metrics`).
#[derive(Clone, Copy, Debug, Default)]
pub struct GlobalJitStats {
    pub compilations: u64,
    pub cache_hits: u64,
    pub executions: u64,
    pub deopts: u64,
    pub shared_cache_entries: usize,
}

pub fn global_stats() -> GlobalJitStats {
    GlobalJitStats {
        compilations: GLOBAL_JIT_COMPILES.load(Ordering::Relaxed),
        cache_hits: GLOBAL_JIT_CACHE_HITS.load(Ordering::Relaxed),
        executions: GLOBAL_JIT_EXECS.load(Ordering::Relaxed),
        deopts: GLOBAL_JIT_DEOPTS.load(Ordering::Relaxed),
        shared_cache_entries: GLOBAL_JIT_SHARED_ENTRIES.load(Ordering::Relaxed),
    }
}

/// Swap out the process-wide shared JIT code cache (used on `SIGHUP` hot reload).
///
/// Any worker thread currently executing a previously compiled `Arc<CompiledFunc>`
/// or `Arc<CompiledLoop>` retains its own `SharedCodeOwner` guard, keeping the
/// old `JITModule`'s executable memory mapped until all in-flight calls finish.
pub fn clear_process_jit_cache() {
    if !process_jit_is_local() {
        return;
    }
    let _pause = crate::mem::pause();
    // Retire backend/cache metadata outside the global lookup lock. The
    // default SystemMemoryProvider retains mappings on Drop; reclamation must
    // still honor every executing entrypoint before any free_memory call.
    let retired = {
        let mut guard = PROCESS_JIT.write().unwrap_or_else(|e| e.into_inner());
        let retired = guard.take();
        GLOBAL_JIT_SHARED_ENTRIES.store(0, Ordering::Relaxed);
        retired
    };
    drop(retired);
}

/// Unboxed scalar type tracked by the JIT.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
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

/// Extended Tier-2 / Tier-3 / Tier-4 / Tier-5 value type for a JIT-tracked PHP slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum ValTy {
    Scalar(ScalarTy),
    /// Checked execution-local owner word for a packed array of scalar elements.
    PackedArr(ScalarTy),
    /// Checked execution-local owner word for literal-key associative access.
    AssocArr,
    /// Checked execution-local object word with expected `ClassId`.
    Obj(u32),
    /// Dense packed `foreach` iterator backed by `JitCtx::iters[iter_id]`.
    FeIter(ScalarTy),
    /// Copied inspection metadata; byte access/writeback adds a scoped owner index.
    Str,
}

impl ValTy {
    #[inline]
    pub fn as_scalar(self) -> Option<ScalarTy> {
        match self {
            ValTy::Scalar(s) => Some(s),
            _ => None,
        }
    }

    #[inline]
    pub fn is_scalar(self) -> bool {
        matches!(self, ValTy::Scalar(_))
    }

    /// True for value types that can be assigned to local CV/TMP slots and
    /// materialized back into `Frame::slots` on loop exit or deoptimization.
    #[inline]
    pub fn is_writebackable(self) -> bool {
        matches!(self, ValTy::Scalar(_) | ValTy::Str)
    }

    /// Infer a Tier-2 / Tier-4 / Tier-5 value type from a live runtime `Zval`.
    #[inline]
    pub fn from_zval(v: &Zval) -> Option<Self> {
        match v {
            Zval::Long(_) => Some(ValTy::Scalar(ScalarTy::Int)),
            Zval::Double(_) => Some(ValTy::Scalar(ScalarTy::Float)),
            Zval::Bool(_) => Some(ValTy::Scalar(ScalarTy::Bool)),
            Zval::Arr(a) => Some(
                a.jit_packed_sample_scalar()
                    .map(ValTy::PackedArr)
                    .unwrap_or(ValTy::AssocArr),
            ),
            Zval::Obj(o) => Some(ValTy::Obj(o.ce().id)),
            Zval::Str(_) => Some(ValTy::Str),
            _ => None,
        }
    }
}

/// Live dense-packed `foreach` iterator state shared between VM and JIT code.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct JitIterBuf {
    /// Checked execution-local snapshot word (zero when inactive).
    pub arr: i64,
    /// Current dense element index (`0..=len`).
    pub pos: i64,
    /// Cached array length (`arr.len()`).
    pub len: i64,
}

impl Default for JitIterBuf {
    fn default() -> Self {
        Self {
            arr: 0,
            pos: 0,
            len: 0,
        }
    }
}

/// Shared execution context passed by pointer from the VM into JIT code.
#[repr(C)]
pub struct JitCtx {
    /// Checked word for the active instance `$this`, or zero when unused.
    pub this_word: i64,
    /// Remaining recursive call depth before falling back to the interpreter.
    pub recursion_limit: i32,
    /// Poll countdown shared across recursive calls.
    pub poll_countdown: i32,
    /// Output status (`STATUS_OK`, `STATUS_DEOPT`, or `STATUS_FALLBACK_ENTRY`).
    pub status: u32,
    /// Target opcode IP for OSR exit or deopt resumption.
    pub resume_ip: u32,
    /// VM-local `ClassId` table indexed by compile-time `PropAccess::class_slot`,
    /// keeping OOP machine code 100% `ClassId`-independent across requests and workers.
    pub class_ids: [u32; MAX_JIT_CLASSES],
    /// Active packed `foreach` iterator states (`0..MAX_JIT_ITERS`).
    pub iters: [JitIterBuf; MAX_JIT_ITERS],
}

impl JitCtx {
    #[inline]
    pub fn new(this_word: i64, recursion_limit: i32) -> Self {
        Self {
            this_word,
            recursion_limit,
            poll_countdown: JIT_POLL_INTERVAL as i32,
            status: STATUS_OK,
            resume_ip: 0,
            class_ids: [0; MAX_JIT_CLASSES],
            iters: [JitIterBuf::default(); MAX_JIT_ITERS],
        }
    }
}

/// Native entry signature for compiled OSR loops:
/// `(slots_buf, ctx) -> target_ip`.
pub type LoopEntryFn = unsafe extern "C" fn(*mut i64, *mut JitCtx) -> u32;

/// Native entry signature for compiled functions:
/// `(slots_buf, ctx) -> raw_return_bits`.
pub type FuncEntryFn = unsafe extern "C" fn(*mut i64, *mut JitCtx) -> i64;

#[derive(Clone)]
enum LoopEntry {
    Native(LoopEntryFn),
    Scalar(Arc<safe_scalar::Loop>),
}

#[derive(Clone)]
enum FunctionEntry {
    Native(FuncEntryFn),
    ScalarLeaf(Arc<safe_scalar::Function>),
}

/// Metadata for one packed `foreach` iterator tracked in `JitCtx::iters[iter_id]`.
#[derive(Clone, Copy, Debug)]
pub struct CompiledFeIter {
    /// PHP TMP slot index of the iterator (`FeResetR.result` / `FeFetchR.op1`).
    pub iter_tmp_slot: u32,
    /// If created inside the JIT unit via `FeResetR $arr`, the PHP slot holding `$arr`;
    /// `None` when the iterator was already live in `frame.iters` on OSR loop entry.
    pub arr_php_slot: Option<u32>,
    /// Expected scalar element type of the dense packed array.
    pub elem_ty: ScalarTy,
}

/// A compiled OSR loop region.
#[derive(Clone)]
pub struct CompiledLoop<C = OpArrayRef> {
    pub header_ip: u32,
    pub backedge_ip: u32,
    /// `(php_slot_index, ValTy)` ordered to match `slots_buf`.
    pub slots: Vec<(u32, ValTy)>,
    /// Bitmask of entries in `slots` that must match types on entry.
    pub live_in_mask: u64,
    /// Bitmask of scalar entries in `slots` written anywhere in the region.
    pub written_mask: u64,
    /// Bitmask of `PackedArr` entries mutated via `AssignDim`/`AssignDimOp`
    /// (separated via `Rc::make_mut` once before entering JIT).
    pub arr_write_mask: u64,
    /// Bitmask of `PackedArr` entries that must be dense packed (no holes).
    pub dense_arr_mask: u64,
    /// Packed `foreach` iterators bound to `JitCtx::iters[0..fe_iters.len()]`.
    pub fe_iters: Vec<CompiledFeIter>,
    /// Sorted PHP slot indices backed by exclusive execution-local string buffers (`0..str_buf_slots.len()`).
    pub str_buf_slots: Vec<u32>,
    /// Total execution-local string buffers needed (caller `str_buf_slots` + max inlined callee scratch).
    pub total_str_bufs: usize,
    /// Per-target-ip bitmask of scalar slots valid to write back on exit/deopt.
    pub exit_valid_masks: Vec<(u32, u64)>,
    /// Expected `$this` `ClassId` if the loop accesses `$this->prop`.
    pub this_class_id: Option<u32>,
    /// VM-local `ClassId` table copied into `JitCtx::class_ids` on loop entry.
    pub class_ids: [u32; MAX_JIT_CLASSES],
    /// Request-local inlined literal sources; compiler replies erase these bindings.
    pub _inlined_oas: Vec<C>,
    pub uses_objects: bool,
    pub uses_string_owners: bool,
    entry: LoopEntry,
    /// Keeps the backing shared `JITModule` executable pages mapped across reloads.
    pub(crate) _code_owner: Option<SharedCodeOwner>,
}

impl<C> CompiledLoop<C> {
    fn without_inlined_oas(self) -> CompiledLoop<()> {
        CompiledLoop {
            header_ip: self.header_ip,
            backedge_ip: self.backedge_ip,
            slots: self.slots,
            live_in_mask: self.live_in_mask,
            written_mask: self.written_mask,
            arr_write_mask: self.arr_write_mask,
            dense_arr_mask: self.dense_arr_mask,
            fe_iters: self.fe_iters,
            str_buf_slots: self.str_buf_slots,
            total_str_bufs: self.total_str_bufs,
            exit_valid_masks: self.exit_valid_masks,
            this_class_id: self.this_class_id,
            class_ids: self.class_ids,
            _inlined_oas: self._inlined_oas.into_iter().map(|_| ()).collect(),
            uses_objects: self.uses_objects,
            uses_string_owners: self.uses_string_owners,
            entry: self.entry,
            _code_owner: self._code_owner,
        }
    }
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

/// A compiled user function.
#[derive(Clone)]
pub struct CompiledFunc<C = OpArrayRef> {
    pub param_tys: Vec<ValTy>,
    pub ret_ty: Option<ValTy>,
    pub is_recursive: bool,
    /// `(php_slot_index, ValTy)` ordered to match `slots_buf`.
    pub slots: Vec<(u32, ValTy)>,
    /// Bitmask of `PackedArr` slots mutated in-place inside the function.
    pub arr_write_mask: u64,
    /// Bitmask of `PackedArr` parameter slots that must be dense packed (no holes).
    pub dense_arr_mask: u64,
    /// Packed `foreach` iterators bound to `JitCtx::iters[0..fe_iters.len()]`.
    pub fe_iters: Vec<CompiledFeIter>,
    /// Sorted PHP slot indices backed by exclusive execution-local string buffers (`0..str_buf_slots.len()`).
    pub str_buf_slots: Vec<u32>,
    /// Total execution-local string buffers needed (caller `str_buf_slots` + max inlined callee scratch).
    pub total_str_bufs: usize,
    /// Per-deopt-ip bitmask of scalar slots valid to write back into a materialized frame.
    pub deopt_valid_masks: Vec<(u32, u64)>,
    /// Expected `$this` `ClassId` for compiled instance methods (`None` for free functions).
    pub this_class_id: Option<u32>,
    /// VM-local `ClassId` table copied into `JitCtx::class_ids` on function entry.
    pub class_ids: [u32; MAX_JIT_CLASSES],
    /// Request-local inlined literal sources; compiler replies erase these bindings.
    pub _inlined_oas: Vec<C>,
    pub uses_objects: bool,
    pub uses_string_owners: bool,
    entry: FunctionEntry,
    /// Keeps the backing shared `JITModule` executable pages mapped across reloads.
    pub(crate) _code_owner: Option<SharedCodeOwner>,
}

impl<C> CompiledFunc<C> {
    fn without_inlined_oas(self) -> CompiledFunc<()> {
        CompiledFunc {
            param_tys: self.param_tys,
            ret_ty: self.ret_ty,
            is_recursive: self.is_recursive,
            slots: self.slots,
            arr_write_mask: self.arr_write_mask,
            dense_arr_mask: self.dense_arr_mask,
            fe_iters: self.fe_iters,
            str_buf_slots: self.str_buf_slots,
            total_str_bufs: self.total_str_bufs,
            deopt_valid_masks: self.deopt_valid_masks,
            this_class_id: self.this_class_id,
            class_ids: self.class_ids,
            _inlined_oas: self._inlined_oas.into_iter().map(|_| ()).collect(),
            uses_objects: self.uses_objects,
            uses_string_owners: self.uses_string_owners,
            entry: self.entry,
            _code_owner: self._code_owner,
        }
    }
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
    Compiled(Arc<CompiledFunc>),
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
    Compiled(Arc<CompiledLoop>),
    Unsupported,
}

/// Per-`OpArray` JIT metadata, scoped to one `Vm` instance via `vm_id`.
#[derive(Default)]
pub struct OpArrayJit {
    pub vm_id: u64,
    pub call_count: u32,
    pub has_backedge: Option<bool>,
    pub fingerprint: Option<u64>,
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

    pub fn fingerprint(&mut self, oa: &OpArray) -> u64 {
        if let Some(fp) = self.fingerprint {
            return fp;
        }
        let fp = compute_op_array_fingerprint(oa);
        self.fingerprint = Some(fp);
        fp
    }
}

fn hash_operand(o: Operand, h: &mut Xxh3) {
    let (tag, idx) = match o {
        Operand::Unused => (0u8, 0u32),
        Operand::Const(i) => (1, i),
        Operand::Cv(i) => (2, i),
        Operand::Tmp(i) => (3, i),
        Operand::Path => (4, 0),
    };
    h.update(&[tag]);
    h.update(&idx.to_le_bytes());
}

/// Stable content fingerprint of an `OpArray` for cross-request worker JIT caching.
pub fn compute_op_array_fingerprint(oa: &OpArray) -> u64 {
    let mut h = Xxh3::new();
    h.update(oa.filename.as_bytes());
    h.update(&oa.line_start.to_le_bytes());
    h.update(&oa.num_slots.to_le_bytes());
    h.update(&[oa.strict_types as u8]);
    h.update(&(oa.ops.len() as u32).to_le_bytes());

    for op in &oa.ops {
        h.update(&[op.code as u8]);
        hash_operand(op.op1, &mut h);
        hash_operand(op.op2, &mut h);
        hash_operand(op.result, &mut h);
        h.update(&op.ext.to_le_bytes());
        h.update(&op.jmp.to_le_bytes());
    }
    h.update(&(oa.literals.len() as u32).to_le_bytes());
    for lit in &oa.literals {
        match lit {
            Zval::Long(n) => {
                h.update(&[1]);
                h.update(&n.to_le_bytes());
            }
            Zval::Double(d) => {
                h.update(&[2]);
                h.update(&d.to_bits().to_le_bytes());
            }
            Zval::Bool(b) => {
                h.update(&[3, *b as u8]);
            }
            Zval::Str(s) => {
                h.update(&[4]);
                h.update(&(s.len() as u32).to_le_bytes());
                h.update(s.as_bytes());
            }
            Zval::Null => h.update(&[5]),
            _ => h.update(&[6]),
        }
    }
    h.digest()
}

/// Runtime JIT diagnostics counters (printed when `PHPRS_JIT_STATS=1` or `--jit-stats`).
#[derive(Default, Clone, Debug)]
pub struct JitStats {
    pub funcs_compiled: u64,
    pub loops_compiled: u64,
    pub cache_hits: u64,
    pub func_entries: u64,
    pub loop_osr_entries: u64,
    pub deopts: u64,
    pub fallbacks: u64,
}

fn build_jit_module() -> Option<(JITModule, Context)> {
    let mut flag_builder = settings::builder();
    flag_builder.set("opt_level", "speed").ok()?;
    flag_builder.set("use_colocated_libcalls", "false").ok()?;
    let isa_builder = cranelift_native::builder().ok()?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .ok()?;
    let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    helpers::register_symbols(&mut builder);
    let module = JITModule::new(builder);
    let ctx = module.make_context();
    Some((module, ctx))
}

/// Per-`Vm` local fallback compiler state and request-level statistics.
/// Eligible scalar and class-indirected object kernels use the shared service.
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
        let print_stats = std::env::var("PHPRS_JIT_STATS")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        Some(Self {
            vm_id,
            module: None,
            ctx: None,
            fb_ctx: None,
            next_id: 0,
            stats: JitStats::default(),
            print_stats,
        })
    }

    fn ensure_local_module(
        &mut self,
    ) -> Option<(&mut JITModule, &mut Context, &mut FunctionBuilderContext)> {
        if self.module.is_none() {
            let (module, ctx) = build_jit_module()?;
            self.module = Some(module);
            self.ctx = Some(ctx);
            self.fb_ctx = Some(FunctionBuilderContext::new());
        }
        Some((
            self.module.as_mut()?,
            self.ctx.as_mut()?,
            self.fb_ctx.as_mut()?,
        ))
    }

    /// Compile a function plan. Workers can share either checked integer code
    /// or native code through the process-wide `PROCESS_JIT` cache.
    pub fn compile_or_get_function(
        &mut self,
        oa: &OpArray,
        oa_fp: u64,
        plan: &analyze::FuncPlan,
        allow_persistent: bool,
    ) -> Option<Arc<CompiledFunc>> {
        let _pause = crate::mem::pause();
        if allow_persistent && !plan.uses_ns_builtins && plan.class_ids.len() <= MAX_JIT_CLASSES {
            let key = make_func_cache_key(oa_fp, plan);
            if let Some(shared) = persistent_lookup_func(key) {
                self.stats.cache_hits += 1;
                return Some(bind_shared_func(shared, plan));
            }
            if let Some((shared, was_hit)) = persistent_compile_func(key, oa, plan) {
                if was_hit {
                    self.stats.cache_hits += 1;
                } else {
                    self.stats.funcs_compiled += 1;
                }
                return Some(bind_shared_func(shared, plan));
            }
        }
        if let Some(compiled) = compile_scalar_leaf(oa, plan) {
            self.stats.funcs_compiled += 1;
            return Some(bind_shared_func(compiled, plan));
        }
        let id = self.next_id;
        self.next_id += 1;
        let (module, ctx, fb_ctx) = self.ensure_local_module()?;
        let compiled = Arc::new(lower::compile_function(module, ctx, fb_ctx, oa, plan, id)?);
        self.stats.funcs_compiled += 1;
        Some(compiled)
    }

    /// Compile a loop plan: scalar, array, string, and OOP (`ClassId`-indirect,
    /// including inlined methods) loops share compiled machine code through the
    /// process-wide `PROCESS_JIT` cache across all worker threads and requests.
    pub fn compile_or_get_loop(
        &mut self,
        oa: &OpArray,
        oa_fp: u64,
        plan: &analyze::LoopPlan,
        allow_persistent: bool,
    ) -> Option<Arc<CompiledLoop>> {
        let _pause = crate::mem::pause();
        if allow_persistent && !plan.uses_ns_builtins && plan.class_ids.len() <= MAX_JIT_CLASSES {
            let key = make_loop_cache_key(oa_fp, plan);
            if let Some(shared) = persistent_lookup_loop(key) {
                self.stats.cache_hits += 1;
                return Some(bind_shared_loop(shared, plan));
            }
            if let Some((shared, was_hit)) = persistent_compile_loop(key, oa, plan) {
                if was_hit {
                    self.stats.cache_hits += 1;
                } else {
                    self.stats.loops_compiled += 1;
                }
                return Some(bind_shared_loop(shared, plan));
            }
        }
        if let Some(compiled) = compile_scalar_loop(oa, plan) {
            self.stats.loops_compiled += 1;
            return Some(bind_shared_loop(compiled, plan));
        }
        let id = self.next_id;
        self.next_id += 1;
        let (module, ctx, fb_ctx) = self.ensure_local_module()?;
        let compiled = Arc::new(lower::compile_loop(module, ctx, fb_ctx, oa, plan, id)?);
        self.stats.loops_compiled += 1;
        Some(compiled)
    }
}

impl Drop for JitRuntime {
    fn drop(&mut self) {
        let _pause = crate::mem::pause();
        if self.print_stats
            && (self.stats.funcs_compiled > 0
                || self.stats.loops_compiled > 0
                || self.stats.cache_hits > 0)
        {
            eprintln!(
                "[php-rs jit] funcs_compiled={} loops_compiled={} cache_hits={} func_entries={} loop_osr_entries={} deopts={} fallbacks={}",
                self.stats.funcs_compiled,
                self.stats.loops_compiled,
                self.stats.cache_hits,
                self.stats.func_entries,
                self.stats.loop_osr_entries,
                self.stats.deopts,
                self.stats.fallbacks,
            );
        }
        let compiles = self.stats.funcs_compiled + self.stats.loops_compiled;
        let execs = self.stats.func_entries + self.stats.loop_osr_entries;
        if compiles > 0 {
            GLOBAL_JIT_COMPILES.fetch_add(compiles, Ordering::Relaxed);
        }
        if self.stats.cache_hits > 0 {
            GLOBAL_JIT_CACHE_HITS.fetch_add(self.stats.cache_hits, Ordering::Relaxed);
        }
        if execs > 0 {
            GLOBAL_JIT_EXECS.fetch_add(execs, Ordering::Relaxed);
        }
        if self.stats.deopts > 0 {
            GLOBAL_JIT_DEOPTS.fetch_add(self.stats.deopts, Ordering::Relaxed);
        }
        self.fb_ctx.take();
        self.ctx.take();
        self.module.take();
    }
}

// ---- Process-wide shared JIT code cache (`PROCESS_JIT`) ----------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PersistentKey {
    oa_fp: u64,
    entry_tag: u64,
    sig_hash: u64,
}

/// Pins the thread-confined backend while any shared entry can execute.
/// The current default provider retains mappings even after backend Drop;
/// executable reclamation remains a separate, explicit backend contract.
#[derive(Clone)]
pub(crate) struct SharedCodeOwner(#[allow(dead_code)] Arc<compiler_service::CompilerService>);

/// VM-independent compiled function code artifact stored in `PROCESS_JIT`.
/// Bound cheaply to any request's VM-local `ClassId`s via `bind_shared_func`.
#[derive(Clone)]
struct SharedFuncCode {
    entry: FunctionEntry,
    is_recursive: bool,
    deopt_valid_masks: Vec<(u32, u64)>,
    uses_string_owners: bool,
    code_owner: Option<SharedCodeOwner>,
}

fn compile_scalar_leaf(oa: &OpArray, plan: &analyze::FuncPlan) -> Option<SharedFuncCode> {
    let code = safe_scalar::Function::compile(oa, plan)?;
    let deopt_valid_masks = code.deopt_masks(plan);
    let uses_string_owners = code.uses_string_owners() || !plan.assoc_accesses.is_empty();
    Some(SharedFuncCode {
        entry: FunctionEntry::ScalarLeaf(Arc::new(code)),
        is_recursive: !plan.self_calls.is_empty(),
        deopt_valid_masks,
        uses_string_owners,
        code_owner: None,
    })
}

/// VM-independent compiled OSR loop code artifact stored in `PROCESS_JIT`.
/// Bound cheaply to any request's VM-local `ClassId`s via `bind_shared_loop`.
#[derive(Clone)]
struct SharedLoopCode {
    entry: LoopEntry,
    exit_valid_masks: Vec<(u32, u64)>,
    uses_string_owners: bool,
    code_owner: Option<SharedCodeOwner>,
}

fn compile_scalar_loop(oa: &OpArray, plan: &analyze::LoopPlan) -> Option<SharedLoopCode> {
    let code = safe_scalar::Loop::compile(oa, plan)?;
    let uses_string_owners = code.uses_string_owners() || !plan.assoc_accesses.is_empty();
    Some(SharedLoopCode {
        exit_valid_masks: code.exit_masks(plan)?,
        entry: LoopEntry::Scalar(Arc::new(code)),
        uses_string_owners,
        code_owner: None,
    })
}

fn bind_shared_func(shared: SharedFuncCode, plan: &analyze::FuncPlan) -> Arc<CompiledFunc> {
    Arc::new(CompiledFunc {
        param_tys: plan.param_tys.clone(),
        ret_ty: plan.ret_ty,
        is_recursive: shared.is_recursive,
        slots: plan.slots.clone(),
        arr_write_mask: plan.arr_write_mask,
        dense_arr_mask: plan.dense_arr_mask,
        fe_iters: plan.fe_iters.clone(),
        str_buf_slots: plan.str_buf_slots.clone(),
        total_str_bufs: plan.total_str_bufs,
        deopt_valid_masks: shared.deopt_valid_masks,
        this_class_id: plan.this_class_id,
        class_ids: plan.class_ids_array(),
        _inlined_oas: plan.inlined_oas.clone(),
        uses_objects: plan.uses_objects,
        uses_string_owners: shared.uses_string_owners,
        entry: shared.entry,
        _code_owner: shared.code_owner,
    })
}

fn bind_shared_loop(shared: SharedLoopCode, plan: &analyze::LoopPlan) -> Arc<CompiledLoop> {
    Arc::new(CompiledLoop {
        header_ip: plan.header_ip as u32,
        backedge_ip: plan.backedge_ip as u32,
        slots: plan.slots.clone(),
        live_in_mask: plan.live_in_mask,
        written_mask: plan.written_mask,
        arr_write_mask: plan.arr_write_mask,
        dense_arr_mask: plan.dense_arr_mask,
        fe_iters: plan.fe_iters.clone(),
        str_buf_slots: plan.str_buf_slots.clone(),
        total_str_bufs: plan.total_str_bufs,
        exit_valid_masks: shared.exit_valid_masks,
        this_class_id: plan.this_class_id,
        class_ids: plan.class_ids_array(),
        _inlined_oas: plan.inlined_oas.clone(),
        uses_objects: plan.uses_objects,
        uses_string_owners: shared.uses_string_owners,
        entry: shared.entry,
        _code_owner: shared.code_owner,
    })
}

struct ProcessJitGen {
    compiler: OnceLock<Arc<compiler_service::CompilerService>>,
    compile_gate: Mutex<()>,
    funcs: RwLock<HashMap<PersistentKey, SharedFuncCode>>,
    loops: RwLock<HashMap<PersistentKey, SharedLoopCode>>,
}

impl ProcessJitGen {
    // Called under compile_gate. Integer artifacts do not start the native
    // worker, and a failed native startup may be retried.
    fn native_compiler(&self) -> Option<&Arc<compiler_service::CompilerService>> {
        if self.compiler.get().is_none() {
            let compiler = Arc::new(compiler_service::CompilerService::new()?);
            let _ = self.compiler.set(compiler);
        }
        self.compiler.get()
    }
}

// A fork child must not touch inherited locks or a queue whose compiler thread
// no longer exists. It can still execute inherited code and compile locally.
static PROCESS_JIT_PID: AtomicU32 = AtomicU32::new(0);

fn process_jit_is_local() -> bool {
    let pid = std::process::id();
    match PROCESS_JIT_PID.compare_exchange(0, pid, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => true,
        Err(owner) => owner == pid,
    }
}

static PROCESS_JIT: RwLock<Option<Arc<ProcessJitGen>>> = RwLock::new(None);

fn hash_scalar_ty(s: ScalarTy, h: &mut Xxh3) {
    match s {
        ScalarTy::Int => h.update(&[1]),
        ScalarTy::Float => h.update(&[2]),
        ScalarTy::Bool => h.update(&[3]),
    }
}

fn hash_prop_accesses(props: &HashMap<usize, analyze::PropAccess>, h: &mut Xxh3) {
    h.update(&(props.len() as u32).to_le_bytes());
    if props.is_empty() {
        return;
    }
    let mut entries: Vec<(usize, analyze::PropAccess)> =
        props.iter().map(|(&ip, &acc)| (ip, acc)).collect();
    entries.sort_unstable_by_key(|&(ip, _)| ip);
    for (ip, acc) in entries {
        h.update(&(ip as u32).to_le_bytes());
        h.update(&[acc.class_slot]);
        h.update(&acc.slot.to_le_bytes());
        hash_scalar_ty(acc.ty, h);
    }
}

fn hash_inlined_methods(methods: &[analyze::InlinedMethodSite], h: &mut Xxh3) {
    h.update(&(methods.len() as u32).to_le_bytes());
    for site in methods {
        h.update(&(site.init_ip as u32).to_le_bytes());
        h.update(&(site.do_fcall_ip as u32).to_le_bytes());
        h.update(&[site.class_slot, site.ret_widen_float as u8]);
        h.update(&site.m_oa_fp.to_le_bytes());
        match site.ret_ty {
            None => h.update(&[0]),
            Some(s) => {
                h.update(&[1]);
                hash_scalar_ty(s, h);
            }
        }
        hash_prop_accesses(&site.prop_accesses, h);
    }
}

fn hash_assoc_accesses(
    assoc: &HashMap<usize, analyze::AssocAccess>,
    class_ids: &[u32],
    h: &mut Xxh3,
) {
    if assoc.is_empty() {
        return;
    }
    let mut entries: Vec<(usize, analyze::AssocAccess)> =
        assoc.iter().map(|(&ip, &acc)| (ip, acc)).collect();
    entries.sort_unstable_by_key(|&(ip, _)| ip);
    for (ip, acc) in entries {
        h.update(&(ip as u32).to_le_bytes());
        h.update(&acc.lit_idx.to_le_bytes());
        hash_val_ty(acc.ty, class_ids, h);
    }
}

fn hash_inlined_funcs(funcs: &[analyze::InlinedFuncSite], class_ids: &[u32], h: &mut Xxh3) {
    h.update(&(funcs.len() as u32).to_le_bytes());
    for site in funcs {
        h.update(&(site.init_ip as u32).to_le_bytes());
        h.update(&(site.do_fcall_ip as u32).to_le_bytes());
        h.update(&site.callee_fp.to_le_bytes());
        match site.lit_slot {
            None => h.update(&[0]),
            Some(slot) => h.update(&[1, slot]),
        }
        h.update(&(site.arg_ops.len() as u32).to_le_bytes());
        for &(_, _, ty) in &site.arg_ops {
            hash_val_ty(ty, class_ids, h);
        }
        h.update(&[site.plan.ret_widen_float as u8]);
        match site.plan.ret_ty {
            None => h.update(&[0]),
            Some(vt) => {
                h.update(&[1]);
                hash_val_ty(vt, class_ids, h);
            }
        }
        h.update(&(site.plan.str_buf_slots.len() as u32).to_le_bytes());
        for &s in &site.plan.str_buf_slots {
            h.update(&s.to_le_bytes());
        }
        hash_builtin_intrinsics(&site.plan.builtin_intrinsics, class_ids, h);
        hash_assoc_accesses(&site.plan.assoc_accesses, class_ids, h);
    }
}

fn hash_builtin_intrinsics(
    sites: &[analyze::BuiltinIntrinsicSite],
    class_ids: &[u32],
    h: &mut Xxh3,
) {
    // Hash the lowering contract explicitly rather than relying on intrinsic
    // classification remaining derivable from source and slot types forever.
    h.update(&(sites.len() as u32).to_le_bytes());
    for site in sites {
        h.update(&(site.init_ip as u32).to_le_bytes());
        h.update(&(site.do_fcall_ip as u32).to_le_bytes());
        h.update(&[site.kind as u8, site.is_ns as u8]);
        hash_scalar_ty(site.ret_ty, h);
        h.update(&(site.arg_ops.len() as u32).to_le_bytes());
        for &(ip, arg, ty) in &site.arg_ops {
            h.update(&(ip as u32).to_le_bytes());
            match arg {
                analyze::BuiltinArg::Direct(operand) => {
                    h.update(&[0]);
                    hash_operand(operand, h);
                }
                analyze::BuiltinArg::Dim {
                    begin_ip,
                    dim_ip,
                    arr_slot,
                    key_op,
                } => {
                    h.update(&[1]);
                    h.update(&(begin_ip as u32).to_le_bytes());
                    h.update(&(dim_ip as u32).to_le_bytes());
                    h.update(&arr_slot.to_le_bytes());
                    hash_operand(key_op, h);
                }
            }
            hash_val_ty(ty, class_ids, h);
        }
    }
}

fn make_func_cache_key(oa_fp: u64, plan: &analyze::FuncPlan) -> PersistentKey {
    let mut h = Xxh3::new();
    match plan.this_class_slot {
        None => h.update(&[0]),
        Some(slot) => h.update(&[1, slot]),
    }
    h.update(&[
        !plan.self_calls.is_empty() as u8,
        plan.ret_widen_float as u8,
    ]);
    match plan.ret_ty {
        None => h.update(&[0]),
        Some(vt) => {
            h.update(&[1]);
            hash_val_ty(vt, &plan.class_ids, &mut h);
        }
    }
    h.update(&plan.arr_write_mask.to_le_bytes());
    h.update(&plan.dense_arr_mask.to_le_bytes());
    h.update(&(plan.total_str_bufs as u32).to_le_bytes());
    h.update(&(plan.str_buf_slots.len() as u32).to_le_bytes());
    for &s in &plan.str_buf_slots {
        h.update(&s.to_le_bytes());
    }
    h.update(&(plan.param_tys.len() as u32).to_le_bytes());
    for &t in &plan.param_tys {
        hash_val_ty(t, &plan.class_ids, &mut h);
    }
    h.update(&(plan.slots.len() as u32).to_le_bytes());
    for &(php_slot, ty) in &plan.slots {
        h.update(&php_slot.to_le_bytes());
        hash_val_ty(ty, &plan.class_ids, &mut h);
    }
    hash_inlined_funcs(&plan.inlined_funcs, &plan.class_ids, &mut h);
    hash_builtin_intrinsics(&plan.builtin_intrinsics, &plan.class_ids, &mut h);
    hash_assoc_accesses(&plan.assoc_accesses, &plan.class_ids, &mut h);
    hash_prop_accesses(&plan.prop_accesses, &mut h);
    PersistentKey {
        oa_fp,
        entry_tag: 0,
        sig_hash: h.digest(),
    }
}

fn make_loop_cache_key(oa_fp: u64, plan: &analyze::LoopPlan) -> PersistentKey {
    let mut h = Xxh3::new();
    match plan.this_class_slot {
        None => h.update(&[0]),
        Some(slot) => h.update(&[1, slot]),
    }
    h.update(&plan.live_in_mask.to_le_bytes());
    h.update(&plan.written_mask.to_le_bytes());
    h.update(&plan.arr_write_mask.to_le_bytes());
    h.update(&plan.dense_arr_mask.to_le_bytes());
    h.update(&(plan.total_str_bufs as u32).to_le_bytes());
    h.update(&(plan.str_buf_slots.len() as u32).to_le_bytes());
    for &s in &plan.str_buf_slots {
        h.update(&s.to_le_bytes());
    }
    h.update(&(plan.slots.len() as u32).to_le_bytes());
    for &(php_slot, ty) in &plan.slots {
        h.update(&php_slot.to_le_bytes());
        hash_val_ty(ty, &plan.class_ids, &mut h);
    }
    hash_inlined_funcs(&plan.inlined_funcs, &plan.class_ids, &mut h);
    hash_builtin_intrinsics(&plan.builtin_intrinsics, &plan.class_ids, &mut h);
    hash_assoc_accesses(&plan.assoc_accesses, &plan.class_ids, &mut h);
    hash_prop_accesses(&plan.prop_accesses, &mut h);
    hash_inlined_methods(&plan.inlined_methods, &mut h);
    let entry_tag = (1u64 << 63) | ((plan.header_ip as u64) << 31) | (plan.backedge_ip as u64);
    PersistentKey {
        oa_fp,
        entry_tag,
        sig_hash: h.digest(),
    }
}

fn hash_val_ty(t: ValTy, class_ids: &[u32], h: &mut Xxh3) {
    match t {
        ValTy::Scalar(ScalarTy::Int) => h.update(&[1]),
        ValTy::Scalar(ScalarTy::Float) => h.update(&[2]),
        ValTy::Scalar(ScalarTy::Bool) => h.update(&[3]),
        ValTy::PackedArr(ScalarTy::Int) => h.update(&[4]),
        ValTy::PackedArr(ScalarTy::Float) => h.update(&[5]),
        ValTy::PackedArr(ScalarTy::Bool) => h.update(&[6]),
        ValTy::Obj(cid) => {
            let slot = class_ids
                .iter()
                .position(|&c| c == cid)
                .unwrap_or(u8::MAX as usize) as u8;
            h.update(&[7, slot]);
        }
        ValTy::FeIter(ScalarTy::Int) => h.update(&[8]),
        ValTy::FeIter(ScalarTy::Float) => h.update(&[9]),
        ValTy::FeIter(ScalarTy::Bool) => h.update(&[10]),
        ValTy::Str => h.update(&[11]),
        ValTy::AssocArr => h.update(&[12]),
    }
}

fn get_or_init_process_jit() -> Option<Arc<ProcessJitGen>> {
    if !process_jit_is_local() {
        return None;
    }
    {
        let guard = PROCESS_JIT.read().unwrap_or_else(|e| e.into_inner());
        if let Some(g) = guard.as_ref() {
            return Some(g.clone());
        }
    }
    let mut guard = PROCESS_JIT.write().unwrap_or_else(|e| e.into_inner());
    if let Some(g) = guard.as_ref() {
        return Some(g.clone());
    }
    let generation = Arc::new(ProcessJitGen {
        compiler: OnceLock::new(),
        compile_gate: Mutex::new(()),
        funcs: RwLock::new(HashMap::new()),
        loops: RwLock::new(HashMap::new()),
    });
    *guard = Some(generation.clone());
    Some(generation)
}

fn persistent_lookup_func(key: PersistentKey) -> Option<SharedFuncCode> {
    if !process_jit_is_local() {
        return None;
    }
    let generation = {
        let guard = PROCESS_JIT.read().unwrap_or_else(|e| e.into_inner());
        guard.as_ref()?.clone()
    };
    let map = generation.funcs.read().unwrap_or_else(|e| e.into_inner());
    map.get(&key).cloned()
}

fn persistent_lookup_loop(key: PersistentKey) -> Option<SharedLoopCode> {
    if !process_jit_is_local() {
        return None;
    }
    let generation = {
        let guard = PROCESS_JIT.read().unwrap_or_else(|e| e.into_inner());
        guard.as_ref()?.clone()
    };
    let map = generation.loops.read().unwrap_or_else(|e| e.into_inner());
    map.get(&key).cloned()
}

fn record_shared_entry(generation: &Arc<ProcessJitGen>) {
    if !process_jit_is_local() {
        return;
    }
    // An old generation may finish compilation after reload. Only the current
    // generation contributes to the current-cache gauge, under the same lock
    // that orders clearing it. No map lock spans this lookup.
    let current = PROCESS_JIT.read().unwrap_or_else(|e| e.into_inner());
    if current
        .as_ref()
        .is_some_and(|active| Arc::ptr_eq(active, generation))
    {
        GLOBAL_JIT_SHARED_ENTRIES.fetch_add(1, Ordering::Relaxed);
    }
}

fn persistent_compile_func(
    key: PersistentKey,
    oa: &OpArray,
    plan: &analyze::FuncPlan,
) -> Option<(SharedFuncCode, bool)> {
    let generation = get_or_init_process_jit()?;
    let _compile = generation
        .compile_gate
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // Double-checked lookup: another worker may have compiled this key while we waited.
    if let Some(hit) = generation
        .funcs
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return Some((hit, true));
    }
    let total = generation
        .funcs
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .len()
        + generation
            .loops
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len();
    if total >= MAX_PERSISTENT_CACHE_ENTRIES {
        return None;
    }
    let shared = if let Some(compiled) = compile_scalar_leaf(oa, plan) {
        compiled
    } else {
        let compiler = generation.native_compiler()?;
        let compiled = compiler.function(oa, plan)?;
        SharedFuncCode {
            entry: compiled.entry,
            is_recursive: compiled.is_recursive,
            deopt_valid_masks: compiled.deopt_valid_masks,
            uses_string_owners: compiled.uses_string_owners,
            code_owner: Some(SharedCodeOwner(compiler.clone())),
        }
    };
    generation
        .funcs
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, shared.clone());
    record_shared_entry(&generation);
    Some((shared, false))
}

fn persistent_compile_loop(
    key: PersistentKey,
    oa: &OpArray,
    plan: &analyze::LoopPlan,
) -> Option<(SharedLoopCode, bool)> {
    let generation = get_or_init_process_jit()?;
    let _compile = generation
        .compile_gate
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(hit) = generation
        .loops
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return Some((hit, true));
    }
    let total = generation
        .funcs
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .len()
        + generation
            .loops
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len();
    if total >= MAX_PERSISTENT_CACHE_ENTRIES {
        return None;
    }
    let shared = if let Some(compiled) = compile_scalar_loop(oa, plan) {
        compiled
    } else {
        let compiler = generation.native_compiler()?;
        let compiled = compiler.region(oa, plan)?;
        SharedLoopCode {
            entry: compiled.entry,
            exit_valid_masks: compiled.exit_valid_masks,
            uses_string_owners: compiled.uses_string_owners,
            code_owner: Some(SharedCodeOwner(compiler.clone())),
        }
    };
    generation
        .loops
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, shared.clone());
    record_shared_entry(&generation);
    Some((shared, false))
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
