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
pub mod helpers;
pub mod hybrid;
pub mod lower;
pub mod runtime;
mod string_summary;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use cranelift_codegen::Context;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::Module;
use xxhash_rust::xxh3::Xxh3;

use crate::opcode::{OpArray, Operand};
use crate::zval::Zval;

/// Maximum number of active `foreach` iterators tracked in a single JIT unit.
pub const MAX_JIT_ITERS: usize = 4;

/// Maximum number of distinct `ClassId`s bound via `JitCtx::class_ids` in a single JIT unit.
pub const MAX_JIT_CLASSES: usize = 8;

/// Maximum number of mutable string buffer slots owned by `JitStrPool` in a single JIT unit.
pub const MAX_JIT_STR_BUFS: usize = 32;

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

/// Maximum polymorphic `(this_class_id, param_tys)` specializations cached per `OpArray`.
pub const MAX_FUNC_SPECIALIZATIONS: usize = 4;

/// Minimum deopts before the deopt-rate circuit breaker can disable a JIT unit.
pub const DEOPT_BREAKER_MIN_DEOPTS: u32 = 16;

/// Deopt ratio denominator: disable when `deopts * DEOPT_BREAKER_RATIO > execs` (>12.5%).
pub const DEOPT_BREAKER_RATIO: u32 = 8;

/// Cap entries in the thread-persistent worker JIT cache.
const MAX_PERSISTENT_CACHE_ENTRIES: usize = 2048;

/// Normal completion of a JIT function or OSR loop exit.
pub const STATUS_OK: u32 = 0;
/// Mid-execution deoptimization: `slots_buf` holds live values to write back
/// and execution must resume at `resume_ip` in `Vm::run_ops`.
pub const STATUS_DEOPT: u32 = 1;
/// Pure-function fallback: no observable side effects occurred; re-execute the
/// function call from entry in the interpreter (used by self-recursive JIT).
pub const STATUS_FALLBACK_ENTRY: u32 = 2;

static NEXT_VM_ID: AtomicU64 = AtomicU64::new(1);
static PROCESS_JIT_GENERATION: AtomicU64 = AtomicU64::new(1);
static GLOBAL_JIT_COMPILES: AtomicU64 = AtomicU64::new(0);
static GLOBAL_JIT_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static GLOBAL_JIT_EXECS: AtomicU64 = AtomicU64::new(0);
static GLOBAL_JIT_DEOPTS: AtomicU64 = AtomicU64::new(0);
static GLOBAL_JIT_SHARED_ENTRIES: AtomicUsize = AtomicUsize::new(0);
static GLOBAL_HYBRID_ENTRIES: AtomicUsize = AtomicUsize::new(0);

#[inline]
pub fn current_process_jit_gen() -> u64 {
    PROCESS_JIT_GENERATION.load(Ordering::Relaxed)
}

#[inline]
pub fn has_shared_hybrids() -> bool {
    GLOBAL_HYBRID_ENTRIES.load(Ordering::Relaxed) > 0
}

#[inline]
pub fn record_hybrid_execs(n: u64) {
    GLOBAL_JIT_EXECS.fetch_add(n, Ordering::Relaxed);
}

#[inline]
pub fn record_hybrid_cache_hit() {
    GLOBAL_JIT_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
}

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
    let _pause = crate::mem::pause();
    let mut guard = PROCESS_JIT.write().unwrap_or_else(|e| e.into_inner());
    guard.take();
    PROCESS_JIT_GENERATION.fetch_add(1, Ordering::Relaxed);
    GLOBAL_JIT_SHARED_ENTRIES.store(0, Ordering::Relaxed);
    GLOBAL_HYBRID_ENTRIES.store(0, Ordering::Relaxed);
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
    /// Pinned `*mut ZArray` for a packed array with expected scalar element type.
    PackedArr(ScalarTy),
    /// Pinned `*mut ZArray` for an associative (hash-indexed) array accessed by literal string keys.
    AssocArr,
    /// Pinned `*const ZObject` for an object with expected `ClassId`.
    Obj(u32),
    /// Dense packed `foreach` iterator backed by `JitCtx::iters[iter_id]`.
    FeIter(ScalarTy),
    /// Copied length and first byte for read-only string inspection; no owner pointer.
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
    /// Pinned `*const ZArray` (null when this iterator slot is inactive).
    pub arr: *const crate::array::ZArray,
    /// Current dense element index (`0..=len`).
    pub pos: i64,
    /// Cached array length (`arr.len()`).
    pub len: i64,
}

impl Default for JitIterBuf {
    fn default() -> Self {
        Self {
            arr: std::ptr::null(),
            pos: 0,
            len: 0,
        }
    }
}

/// Per-invocation pool of owned mutable string buffers stored inline on the stack
/// (`[Vec<u8>; MAX_JIT_STR_BUFS]` for zero-malloc creation and stable `*mut Vec<u8>`
/// addresses across the native JIT call) used by Tier-7 `Concat`, `AssignOp(Concat)`,
/// `RopeInit`, `RopeAdd`, and `(string)` casts.
///
/// Buffer byte storage allocates on the active PHP request heap (outside `mem::pause()`)
/// so string growth is accounted identically in `memory_get_usage()` and `memory_limit`.
#[repr(transparent)]
pub struct JitStrPool {
    pub bufs: [Vec<u8>; MAX_JIT_STR_BUFS],
}

impl JitStrPool {
    #[inline(always)]
    pub unsafe fn buf_ptr_raw(pool: *mut Self, id: usize) -> *mut Vec<u8> {
        debug_assert!(id < MAX_JIT_STR_BUFS);
        unsafe { (pool as *mut Vec<u8>).add(id) }
    }
}

/// Stack-owned partial `JitStrPool` that initializes and drops ONLY the first
/// `init_len` buffers (`0` bytes initialized/dropped when `total_str_bufs == 0`).
pub struct ScopedStrPool {
    pool: std::mem::MaybeUninit<JitStrPool>,
    init_len: usize,
}

impl ScopedStrPool {
    #[inline(always)]
    pub fn new(count: usize) -> Self {
        debug_assert!(count <= MAX_JIT_STR_BUFS);
        let mut pool = std::mem::MaybeUninit::<JitStrPool>::uninit();
        if count > 0 {
            let base = pool.as_mut_ptr() as *mut Vec<u8>;
            for i in 0..count {
                // SAFETY: `count <= MAX_JIT_STR_BUFS` and `JitStrPool` is `#[repr(transparent)]`.
                unsafe { base.add(i).write(Vec::new()) };
            }
        }
        Self {
            pool,
            init_len: count,
        }
    }

    #[inline(always)]
    pub fn as_mut_ptr(&mut self) -> *mut JitStrPool {
        if self.init_len == 0 {
            std::ptr::null_mut()
        } else {
            self.pool.as_mut_ptr()
        }
    }

    #[inline(always)]
    pub fn buf_mut(&mut self, id: usize) -> &mut Vec<u8> {
        debug_assert!(id < self.init_len);
        // SAFETY: `0..self.init_len` were initialized in `new`.
        unsafe { &mut *(self.pool.as_mut_ptr() as *mut Vec<u8>).add(id) }
    }

    #[inline(always)]
    pub fn buf_ptr(&mut self, id: usize) -> *mut Vec<u8> {
        debug_assert!(id < self.init_len);
        unsafe { (self.pool.as_mut_ptr() as *mut Vec<u8>).add(id) }
    }
}

impl Drop for ScopedStrPool {
    #[inline(always)]
    fn drop(&mut self) {
        if self.init_len > 0 {
            let base = self.pool.as_mut_ptr() as *mut Vec<u8>;
            for i in 0..self.init_len {
                // SAFETY: `0..self.init_len` were initialized in `new`.
                unsafe { std::ptr::drop_in_place(base.add(i)) };
            }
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
    /// Pointer to the active `OpArray::literals` slice for PROCESS_JIT-safe literal access.
    pub literals: *const Zval,
    /// Pointer to the active instance `$this` (`*const ZObject`) for standalone method JIT (null for free functions/loops).
    pub this_ptr: *const crate::object::ZObject,
    /// Pointer to stack-owned `JitStrPool` for Tier-7 mutable string buffers (null when unused).
    pub str_pool: *mut JitStrPool,
    /// Active PHP `precision` INI setting for exact `float -> string` formatting.
    pub precision: i32,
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
    /// `OpArray::literals` pointers for inlined helpers (`0..MAX_JIT_INLINED_LITS`),
    /// keeping inlined string/assoc-key machine code 100% `PROCESS_JIT`-safe across workers.
    pub inlined_literals: [*const Zval; MAX_JIT_INLINED_LITS],
    /// Active packed `foreach` iterator states (`0..MAX_JIT_ITERS`).
    pub iters: [JitIterBuf; MAX_JIT_ITERS],
}

impl JitCtx {
    #[inline]
    pub fn new(
        pcntl_interrupt: *const AtomicBool,
        timer_expired: *const AtomicBool,
        literals: *const Zval,
        this_ptr: *const crate::object::ZObject,
        str_pool: *mut JitStrPool,
        precision: i32,
        recursion_limit: i32,
    ) -> Self {
        Self {
            pcntl_interrupt,
            timer_expired,
            literals,
            this_ptr,
            str_pool,
            precision,
            recursion_limit,
            poll_countdown: JIT_POLL_INTERVAL as i32,
            status: STATUS_OK,
            resume_ip: 0,
            class_ids: [0; MAX_JIT_CLASSES],
            inlined_literals: [std::ptr::null(); MAX_JIT_INLINED_LITS],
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
pub struct CompiledLoop {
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
    /// Sorted PHP slot indices backed by exclusive `JitStrPool` buffers (`0..str_buf_slots.len()`).
    pub str_buf_slots: Vec<u32>,
    /// Total `JitStrPool` buffers needed (caller `str_buf_slots` + max inlined callee scratch).
    pub total_str_bufs: usize,
    /// Per-target-ip bitmask of scalar slots valid to write back on exit/deopt.
    pub exit_valid_masks: Vec<(u32, u64)>,
    /// Expected `$this` `ClassId` if the loop accesses `$this->prop`.
    pub this_class_id: Option<u32>,
    /// VM-local `ClassId` table copied into `JitCtx::class_ids` on loop entry.
    pub class_ids: [u32; MAX_JIT_CLASSES],
    /// `OpArray::literals` table copied into `JitCtx::inlined_literals` on loop entry.
    pub inlined_literals: [*const Zval; MAX_JIT_INLINED_LITS],
    /// Pinned inlined callee `OpArray` handles keeping `inlined_literals` valid.
    pub _inlined_oas: Vec<Rc<OpArray>>,
    pub uses_objects: bool,
    pub entry_fn: LoopEntryFn,
    /// Shared cross-request deopt-breaker flag for `PROCESS_JIT` entries.
    pub(crate) deopt_blacklisted: Option<Arc<AtomicBool>>,
    /// Keeps the backing shared `JITModule` executable pages mapped across reloads.
    pub(crate) _code_owner: Option<SharedCodeOwner>,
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
pub struct CompiledFunc {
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
    /// Sorted PHP slot indices backed by exclusive `JitStrPool` buffers (`0..str_buf_slots.len()`).
    pub str_buf_slots: Vec<u32>,
    /// Total `JitStrPool` buffers needed (caller `str_buf_slots` + max inlined callee scratch).
    pub total_str_bufs: usize,
    /// Per-deopt-ip bitmask of scalar slots valid to write back into a materialized frame.
    pub deopt_valid_masks: Vec<(u32, u64)>,
    /// Expected `$this` `ClassId` for compiled instance methods (`None` for free functions).
    pub this_class_id: Option<u32>,
    /// VM-local `ClassId` table copied into `JitCtx::class_ids` on function entry.
    pub class_ids: [u32; MAX_JIT_CLASSES],
    /// `OpArray::literals` table copied into `JitCtx::inlined_literals` on function entry.
    pub inlined_literals: [*const Zval; MAX_JIT_INLINED_LITS],
    /// Pinned inlined callee `OpArray` handles keeping `inlined_literals` valid.
    pub _inlined_oas: Vec<Rc<OpArray>>,
    pub uses_objects: bool,
    pub entry_fn: FuncEntryFn,
    /// Shared cross-request deopt-breaker flag for `PROCESS_JIT` entries.
    pub(crate) deopt_blacklisted: Option<Arc<AtomicBool>>,
    /// Keeps the backing shared `JITModule` executable pages mapped across reloads.
    pub(crate) _code_owner: Option<SharedCodeOwner>,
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

/// Cached function-level JIT specialization for one `(this_class_id, param_tys)` shape.
pub struct FuncSpecEntry {
    pub this_class_id: Option<u32>,
    pub param_tys: smallvec::SmallVec<[ValTy; 8]>,
    pub execs: u32,
    pub deopts: u32,
    pub state: FuncSpecState,
}

pub enum FuncSpecState {
    Compiled(Arc<CompiledFunc>),
    Unsupported,
}

/// Cached loop-level JIT state for one `(header_ip, backedge_ip)` pair.
pub struct LoopCacheEntry {
    pub header_ip: u32,
    pub backedge_ip: u32,
    pub hits: u32,
    pub execs: u32,
    pub deopts: u32,
    pub state: LoopJitState,
}

pub enum LoopJitState {
    Profiling,
    Compiled(Arc<CompiledLoop>),
    Unsupported,
}

/// Cached Tier-11 Hybrid JIT state attached to an `OpArray`.
#[derive(Default)]
pub enum HybridJitState {
    #[default]
    Unprofiled,
    Compiled(Arc<hybrid::CompiledHybrid>),
    Unsupported,
}

/// Per-`OpArray` JIT metadata, scoped to one `Vm` instance via `vm_id`.
///
/// VM-independent Tier-11 Hybrid state (`hybrid_hits`, `tier1_succeeded`, and
/// `PROCESS_JIT`-backed `CompiledHybrid` handles stamped with `gen_id`) persists
/// across requests on preloaded `OpArray`s so multi-request servers accumulate
/// hotness and reuse native code without recompiling or re-looking up.
#[derive(Default)]
pub struct OpArrayJit {
    pub vm_id: u64,
    pub call_count: u32,
    pub hybrid_hits: u32,
    pub tier1_succeeded: bool,
    pub has_backedge: Option<bool>,
    pub fingerprint: Option<u64>,
    pub func_specs: Vec<FuncSpecEntry>,
    pub loops: Vec<LoopCacheEntry>,
    pub hybrid: HybridJitState,
}

impl Drop for OpArrayJit {
    fn drop(&mut self) {
        let _pause = crate::mem::pause();
        self.func_specs.clear();
        self.func_specs.shrink_to_fit();
        self.loops.clear();
        self.loops.shrink_to_fit();
        self.hybrid = HybridJitState::Unprofiled;
    }
}

impl std::fmt::Debug for OpArrayJit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpArrayJit")
            .field("vm_id", &self.vm_id)
            .field("call_count", &self.call_count)
            .field("hybrid_hits", &self.hybrid_hits)
            .field("tier1_succeeded", &self.tier1_succeeded)
            .field("func_specs", &self.func_specs.len())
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
            self.func_specs.clear();
            self.loops.clear();
            match &self.hybrid {
                HybridJitState::Compiled(c)
                    if c.gen_id != 0 && c.gen_id == current_process_jit_gen() => {}
                HybridJitState::Unsupported => {}
                _ => {
                    self.hybrid = HybridJitState::Unprofiled;
                }
            }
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

/// Stable content fingerprint of an `OpArray` for cross-request worker JIT caching.
pub fn compute_op_array_fingerprint(oa: &OpArray) -> u64 {
    let mut h = Xxh3::new();
    h.update(oa.filename.as_bytes());
    h.update(&oa.line_start.to_le_bytes());
    h.update(&oa.num_slots.to_le_bytes());
    h.update(&[oa.strict_types as u8]);
    h.update(&(oa.ops.len() as u32).to_le_bytes());
    let hash_operand = |o: Operand, h: &mut Xxh3| {
        let (tag, idx) = match o {
            Operand::Unused => (0u8, 0u32),
            Operand::Const(i) => (1, i),
            Operand::Cv(i) => (2, i),
            Operand::Tmp(i) => (3, i),
            Operand::Path => (4, 0),
        };
        h.update(&[tag]);
        h.update(&idx.to_le_bytes());
    };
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
    pub hybrid_compiled: u64,
    pub cache_hits: u64,
    pub func_entries: u64,
    pub loop_osr_entries: u64,
    pub hybrid_entries: u64,
    pub deopts: u64,
    pub fallbacks: u64,
}

fn build_jit_module(opt_level: &str) -> Option<(JITModule, Context)> {
    let mut flag_builder = settings::builder();
    flag_builder.set("opt_level", opt_level).ok()?;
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

/// Per-`Vm` Cranelift JIT module & compiler state (used for request-scoped
/// object-specialized kernels and request-level statistics).
pub struct JitRuntime {
    pub vm_id: u64,
    module: Option<JITModule>,
    ctx: Option<Context>,
    fb_ctx: Option<FunctionBuilderContext>,
    hybrid_module: Option<JITModule>,
    hybrid_ctx: Option<Context>,
    hybrid_fb_ctx: Option<FunctionBuilderContext>,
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
            hybrid_module: None,
            hybrid_ctx: None,
            hybrid_fb_ctx: None,
            next_id: 0,
            stats: JitStats::default(),
            print_stats,
        })
    }

    fn ensure_local_module(
        &mut self,
    ) -> Option<(&mut JITModule, &mut Context, &mut FunctionBuilderContext)> {
        if self.module.is_none() {
            let (module, ctx) = build_jit_module("speed")?;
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

    fn ensure_local_hybrid_module(
        &mut self,
    ) -> Option<(&mut JITModule, &mut Context, &mut FunctionBuilderContext)> {
        if self.hybrid_module.is_none() {
            let (module, ctx) = build_jit_module("none")?;
            self.hybrid_module = Some(module);
            self.hybrid_ctx = Some(ctx);
            self.hybrid_fb_ctx = Some(FunctionBuilderContext::new());
        }
        Some((
            self.hybrid_module.as_mut()?,
            self.hybrid_ctx.as_mut()?,
            self.hybrid_fb_ctx.as_mut()?,
        ))
    }

    /// Compile a function plan: scalar, array, string, and OOP (`ClassId`-indirect)
    /// plans all share compiled machine code through the process-wide `PROCESS_JIT`
    /// cache so every worker thread and request reuses the exact same native code
    /// with 0 duplicate compilations.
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
                if shared.deopt_blacklisted.load(Ordering::Relaxed) {
                    return None;
                }
                self.stats.cache_hits += 1;
                return Some(bind_shared_func(shared, plan));
            }
            if let Some((shared, was_hit)) = persistent_compile_func(key, oa, plan) {
                if shared.deopt_blacklisted.load(Ordering::Relaxed) {
                    return None;
                }
                if was_hit {
                    self.stats.cache_hits += 1;
                } else {
                    self.stats.funcs_compiled += 1;
                }
                return Some(bind_shared_func(shared, plan));
            }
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
                if shared.deopt_blacklisted.load(Ordering::Relaxed) {
                    return None;
                }
                self.stats.cache_hits += 1;
                return Some(bind_shared_loop(shared, plan));
            }
            if let Some((shared, was_hit)) = persistent_compile_loop(key, oa, plan) {
                if shared.deopt_blacklisted.load(Ordering::Relaxed) {
                    return None;
                }
                if was_hit {
                    self.stats.cache_hits += 1;
                } else {
                    self.stats.loops_compiled += 1;
                }
                return Some(bind_shared_loop(shared, plan));
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        let (module, ctx, fb_ctx) = self.ensure_local_module()?;
        let compiled = Arc::new(lower::compile_loop(module, ctx, fb_ctx, oa, plan, id)?);
        self.stats.loops_compiled += 1;
        Some(compiled)
    }

    /// Compile or fetch a VM-independent Tier-11 Hybrid native function from `PROCESS_JIT`.
    pub fn compile_or_get_hybrid(
        &mut self,
        oa: &OpArray,
        oa_fp: u64,
    ) -> Option<Arc<hybrid::CompiledHybrid>> {
        let _pause = crate::mem::pause();
        if let Some(shared) = persistent_lookup_hybrid(oa_fp) {
            self.stats.cache_hits += 1;
            return Some(Arc::new(hybrid::CompiledHybrid {
                entry_fn: shared.entry_fn,
                gen_id: shared.gen_id,
                _code_owner: Some(shared.code_owner),
            }));
        }
        if let Some((shared, was_hit)) = persistent_compile_hybrid(oa_fp, oa) {
            if was_hit {
                self.stats.cache_hits += 1;
            } else {
                self.stats.hybrid_compiled += 1;
            }
            return Some(Arc::new(hybrid::CompiledHybrid {
                entry_fn: shared.entry_fn,
                gen_id: shared.gen_id,
                _code_owner: Some(shared.code_owner),
            }));
        }
        let id = self.next_id;
        self.next_id += 1;
        let (module, ctx, fb_ctx) = self.ensure_local_hybrid_module()?;
        let compiled = Arc::new(hybrid::compile_hybrid_op_array(
            module, ctx, fb_ctx, oa, id,
        )?);
        self.stats.hybrid_compiled += 1;
        Some(compiled)
    }
}

/// Fast lock-free-on-empty lookup of an already-compiled Tier-11 Hybrid artifact
/// in `PROCESS_JIT` without constructing a per-VM `JitRuntime`.
pub fn lookup_shared_hybrid(oa_fp: u64) -> Option<Arc<hybrid::CompiledHybrid>> {
    let shared = persistent_lookup_hybrid(oa_fp)?;
    Some(Arc::new(hybrid::CompiledHybrid {
        entry_fn: shared.entry_fn,
        gen_id: shared.gen_id,
        _code_owner: Some(shared.code_owner),
    }))
}

impl Drop for JitRuntime {
    fn drop(&mut self) {
        let _pause = crate::mem::pause();
        if self.print_stats
            && (self.stats.funcs_compiled > 0
                || self.stats.loops_compiled > 0
                || self.stats.hybrid_compiled > 0
                || self.stats.cache_hits > 0)
        {
            eprintln!(
                "[php-rs jit] funcs_compiled={} loops_compiled={} hybrid_compiled={} cache_hits={} func_entries={} loop_osr_entries={} hybrid_entries={} deopts={} fallbacks={}",
                self.stats.funcs_compiled,
                self.stats.loops_compiled,
                self.stats.hybrid_compiled,
                self.stats.cache_hits,
                self.stats.func_entries,
                self.stats.loop_osr_entries,
                self.stats.hybrid_entries,
                self.stats.deopts,
                self.stats.fallbacks,
            );
        }
        let compiles =
            self.stats.funcs_compiled + self.stats.loops_compiled + self.stats.hybrid_compiled;
        let execs =
            self.stats.func_entries + self.stats.loop_osr_entries + self.stats.hybrid_entries;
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
        self.hybrid_fb_ctx.take();
        self.hybrid_ctx.take();
        self.hybrid_module.take();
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

struct SendCompilerState {
    module: JITModule,
    ctx: Context,
    fb_ctx: FunctionBuilderContext,
    next_id: u64,
}

// SAFETY: `SendCompilerState` is always accessed exclusively through a `Mutex`
// during compilation, and finalized Cranelift machine-code pages are read-only
// and executable across all threads.
unsafe impl Send for SendCompilerState {}

impl Drop for SendCompilerState {
    fn drop(&mut self) {
        let _pause = crate::mem::pause();
    }
}

/// RAII owner handle embedded inside shared `CompiledFunc` / `CompiledLoop`
/// entries so the backing `JITModule` cannot be unmapped while any worker thread
/// still holds or executes a function pointer from it.
#[derive(Clone)]
pub(crate) struct SharedCodeOwner(#[allow(dead_code)] Arc<Mutex<Option<SendCompilerState>>>);

// SAFETY: `SharedCodeOwner` only holds an `Arc<Mutex<SendCompilerState>>` for
// lifetime pinning of finalized read+execute JIT memory pages.
unsafe impl Sync for SharedCodeOwner {}

/// VM-independent compiled function code artifact stored in `PROCESS_JIT`.
/// Bound cheaply to any request's VM-local `ClassId`s via `bind_shared_func`.
#[derive(Clone)]
struct SharedFuncCode {
    entry_fn: FuncEntryFn,
    is_recursive: bool,
    deopt_valid_masks: Vec<(u32, u64)>,
    deopt_blacklisted: Arc<AtomicBool>,
    code_owner: SharedCodeOwner,
}

/// VM-independent compiled OSR loop code artifact stored in `PROCESS_JIT`.
/// Bound cheaply to any request's VM-local `ClassId`s via `bind_shared_loop`.
#[derive(Clone)]
struct SharedLoopCode {
    entry_fn: LoopEntryFn,
    exit_valid_masks: Vec<(u32, u64)>,
    deopt_blacklisted: Arc<AtomicBool>,
    code_owner: SharedCodeOwner,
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
        inlined_literals: plan.inlined_literals_array(),
        _inlined_oas: plan.inlined_oas.clone(),
        uses_objects: plan.uses_objects,
        entry_fn: shared.entry_fn,
        deopt_blacklisted: Some(shared.deopt_blacklisted),
        _code_owner: Some(shared.code_owner),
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
        inlined_literals: plan.inlined_literals_array(),
        _inlined_oas: plan.inlined_oas.clone(),
        uses_objects: plan.uses_objects,
        entry_fn: shared.entry_fn,
        deopt_blacklisted: Some(shared.deopt_blacklisted),
        _code_owner: Some(shared.code_owner),
    })
}

#[derive(Clone)]
struct SharedHybridCode {
    entry_fn: hybrid::HybridEntryFn,
    gen_id: u64,
    code_owner: SharedCodeOwner,
}

struct ProcessJitGen {
    gen_id: u64,
    /// Lazily-initialized optimizing (`opt_level = "speed"`) compiler for Tier-1..10 unboxed kernels.
    compiler: Arc<Mutex<Option<SendCompilerState>>>,
    /// Lazily-initialized fast-baseline (`opt_level = "none"`) compiler for Tier-11 Hybrid functions.
    hybrid_compiler: Arc<Mutex<Option<SendCompilerState>>>,
    funcs: RwLock<HashMap<PersistentKey, SharedFuncCode>>,
    loops: RwLock<HashMap<PersistentKey, SharedLoopCode>>,
    hybrids: RwLock<HashMap<u64, SharedHybridCode>>,
}

static PROCESS_JIT: RwLock<Option<Arc<ProcessJitGen>>> = RwLock::new(None);

fn hash_scalar_ty(s: ScalarTy, h: &mut Xxh3) {
    match s {
        ScalarTy::Int => h.update(&[1]),
        ScalarTy::Float => h.update(&[2]),
        ScalarTy::Bool => h.update(&[3]),
    }
}

fn hash_prop_accesses(
    props: &HashMap<usize, analyze::PropAccess>,
    class_ids: &[u32],
    h: &mut Xxh3,
) {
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
        hash_val_ty(acc.ty, class_ids, h);
    }
}

fn hash_inlined_methods(methods: &[analyze::InlinedMethodSite], class_ids: &[u32], h: &mut Xxh3) {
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
        hash_prop_accesses(&site.prop_accesses, class_ids, h);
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
        h.update(&(site.plan.total_str_bufs as u32).to_le_bytes());
        h.update(&(site.plan.str_buf_slots.len() as u32).to_le_bytes());
        for &s in &site.plan.str_buf_slots {
            h.update(&s.to_le_bytes());
        }
        hash_assoc_accesses(&site.plan.assoc_accesses, class_ids, h);
        if !site.plan.cold_deopts.is_empty() {
            h.update(&(site.plan.cold_deopts.len() as u32).to_le_bytes());
            for &cip in &site.plan.cold_deopts {
                h.update(&(cip as u32).to_le_bytes());
            }
        }
        hash_inlined_funcs(&site.plan.inlined_funcs, class_ids, h);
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
    hash_assoc_accesses(&plan.assoc_accesses, &plan.class_ids, &mut h);
    hash_prop_accesses(&plan.prop_accesses, &plan.class_ids, &mut h);
    if !plan.cold_deopts.is_empty() {
        h.update(&(plan.cold_deopts.len() as u32).to_le_bytes());
        for &cip in &plan.cold_deopts {
            h.update(&(cip as u32).to_le_bytes());
        }
    }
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
    h.update(&(plan.exits.len() as u32).to_le_bytes());
    for &(eip, _) in &plan.exits {
        h.update(&eip.to_le_bytes());
    }
    hash_inlined_funcs(&plan.inlined_funcs, &plan.class_ids, &mut h);
    hash_assoc_accesses(&plan.assoc_accesses, &plan.class_ids, &mut h);
    hash_prop_accesses(&plan.prop_accesses, &plan.class_ids, &mut h);
    hash_inlined_methods(&plan.inlined_methods, &plan.class_ids, &mut h);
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
        gen_id: current_process_jit_gen(),
        compiler: Arc::new(Mutex::new(None)),
        hybrid_compiler: Arc::new(Mutex::new(None)),
        funcs: RwLock::new(HashMap::new()),
        loops: RwLock::new(HashMap::new()),
        hybrids: RwLock::new(HashMap::new()),
    });
    *guard = Some(generation.clone());
    Some(generation)
}

fn ensure_compiler_state<'a>(
    slot: &'a mut Option<SendCompilerState>,
    opt_level: &str,
) -> Option<&'a mut SendCompilerState> {
    if slot.is_none() {
        let (module, ctx) = build_jit_module(opt_level)?;
        *slot = Some(SendCompilerState {
            module,
            ctx,
            fb_ctx: FunctionBuilderContext::new(),
            next_id: 0,
        });
    }
    slot.as_mut()
}

fn persistent_lookup_func(key: PersistentKey) -> Option<SharedFuncCode> {
    let generation = {
        let guard = PROCESS_JIT.read().unwrap_or_else(|e| e.into_inner());
        guard.as_ref()?.clone()
    };
    let map = generation.funcs.read().unwrap_or_else(|e| e.into_inner());
    map.get(&key).cloned()
}

fn persistent_lookup_loop(key: PersistentKey) -> Option<SharedLoopCode> {
    let generation = {
        let guard = PROCESS_JIT.read().unwrap_or_else(|e| e.into_inner());
        guard.as_ref()?.clone()
    };
    let map = generation.loops.read().unwrap_or_else(|e| e.into_inner());
    map.get(&key).cloned()
}

fn persistent_compile_func(
    key: PersistentKey,
    oa: &OpArray,
    plan: &analyze::FuncPlan,
) -> Option<(SharedFuncCode, bool)> {
    let generation = get_or_init_process_jit()?;
    let mut comp = generation
        .compiler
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
    let comp = ensure_compiler_state(&mut comp, "speed")?;
    let id = comp.next_id;
    comp.next_id += 1;
    let SendCompilerState {
        module,
        ctx,
        fb_ctx,
        ..
    } = comp;
    let compiled = lower::compile_function(module, ctx, fb_ctx, oa, plan, id)?;
    let shared = SharedFuncCode {
        entry_fn: compiled.entry_fn,
        is_recursive: compiled.is_recursive,
        deopt_valid_masks: compiled.deopt_valid_masks,
        deopt_blacklisted: Arc::new(AtomicBool::new(false)),
        code_owner: SharedCodeOwner(generation.compiler.clone()),
    };
    let mut map = generation.funcs.write().unwrap_or_else(|e| e.into_inner());
    map.insert(key, shared.clone());
    GLOBAL_JIT_SHARED_ENTRIES.fetch_add(1, Ordering::Relaxed);
    Some((shared, false))
}

fn persistent_compile_loop(
    key: PersistentKey,
    oa: &OpArray,
    plan: &analyze::LoopPlan,
) -> Option<(SharedLoopCode, bool)> {
    let generation = get_or_init_process_jit()?;
    let mut comp = generation
        .compiler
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
    let comp = ensure_compiler_state(&mut comp, "speed")?;
    let id = comp.next_id;
    comp.next_id += 1;
    let SendCompilerState {
        module,
        ctx,
        fb_ctx,
        ..
    } = comp;
    let compiled = lower::compile_loop(module, ctx, fb_ctx, oa, plan, id)?;
    let shared = SharedLoopCode {
        entry_fn: compiled.entry_fn,
        exit_valid_masks: compiled.exit_valid_masks,
        deopt_blacklisted: Arc::new(AtomicBool::new(false)),
        code_owner: SharedCodeOwner(generation.compiler.clone()),
    };
    let mut map = generation.loops.write().unwrap_or_else(|e| e.into_inner());
    map.insert(key, shared.clone());
    GLOBAL_JIT_SHARED_ENTRIES.fetch_add(1, Ordering::Relaxed);
    Some((shared, false))
}

fn persistent_lookup_hybrid(oa_fp: u64) -> Option<SharedHybridCode> {
    let generation = {
        let guard = PROCESS_JIT.read().unwrap_or_else(|e| e.into_inner());
        guard.as_ref()?.clone()
    };
    let map = generation.hybrids.read().unwrap_or_else(|e| e.into_inner());
    map.get(&oa_fp).cloned()
}

fn persistent_compile_hybrid(oa_fp: u64, oa: &OpArray) -> Option<(SharedHybridCode, bool)> {
    let generation = get_or_init_process_jit()?;
    let mut comp = generation
        .hybrid_compiler
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(hit) = generation
        .hybrids
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&oa_fp)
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
            .len()
        + generation
            .hybrids
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len();
    if total >= MAX_PERSISTENT_CACHE_ENTRIES {
        return None;
    }
    let comp = ensure_compiler_state(&mut comp, "none")?;
    let id = comp.next_id;
    comp.next_id += 1;
    let SendCompilerState {
        module,
        ctx,
        fb_ctx,
        ..
    } = comp;
    let compiled = hybrid::compile_hybrid_op_array(module, ctx, fb_ctx, oa, id)?;
    let shared = SharedHybridCode {
        entry_fn: compiled.entry_fn,
        gen_id: generation.gen_id,
        code_owner: SharedCodeOwner(generation.hybrid_compiler.clone()),
    };
    let mut map = generation
        .hybrids
        .write()
        .unwrap_or_else(|e| e.into_inner());
    map.insert(oa_fp, shared.clone());
    GLOBAL_JIT_SHARED_ENTRIES.fetch_add(1, Ordering::Relaxed);
    GLOBAL_HYBRID_ENTRIES.fetch_add(1, Ordering::Relaxed);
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
