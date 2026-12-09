//! Checked compilation for hot PHP functions and loop regions.
//!
//! Compiled code uses typed PHP slots and request-local array, object, and
//! string owners. Guard failures restore live values and resume the interpreter
//! at the original opcode. Immutable compiled plans can be shared by workers.

#![forbid(unsafe_code)]

pub mod analyze;
mod array_owner;
mod helpers;
#[cfg(any(
    all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
    all(target_arch = "x86_64", target_os = "linux")
))]
mod native_leaf;
mod object_owner;
pub mod runtime;
pub(crate) mod safe_scalar;
mod safe_string;
mod string_owner;
mod string_summary;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use xxhash_rust::xxh3::Xxh3;

use crate::opcode::{OpArray, OpArrayRef, Operand};
use crate::zval::Zval;

/// Maximum number of active `foreach` iterators tracked in a single JIT unit.
pub const MAX_JIT_ITERS: usize = 4;

/// Maximum number of distinct `ClassId`s bound via `JitCtx::class_ids` in a single JIT unit.
pub const MAX_JIT_CLASSES: usize = 8;

/// Maximum number of mutable string buffer slots owned by execution-local string owners in a single JIT unit.
pub const MAX_JIT_STR_BUFS: usize = 32;

/// Maximum number of distinct inlined helper `OpArray::literals` slices bound per JIT unit.
pub const MAX_JIT_INLINED_LITS: usize = 8;

const MAX_INLINE_DEPTH: usize = 2;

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

/// Opt in to native scalar execution while the remaining checked plans migrate.
pub(crate) fn native_enabled() -> bool {
    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ENABLED.get_or_init(|| std::env::var_os("PHPRS_NATIVE_JIT").is_some_and(|v| v == "1"))
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    )))]
    false
}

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
/// Any worker thread currently executing a previously compiled `Rc<CompiledFunc>`
/// or `Rc<CompiledLoop>` keeps the checked instructions alive across reload.
pub fn clear_process_jit_cache() {
    if !process_jit_is_local() {
        return;
    }
    let _pause = crate::mem::pause();
    // Release the retired entries outside the global lookup lock.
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
#[derive(Clone, Copy, Default)]
pub struct JitIterBuf {
    /// Checked execution-local snapshot word (zero when inactive).
    pub arr: i64,
    /// Current dense element index (`0..=len`).
    pub pos: i64,
    /// Cached array length (`arr.len()`).
    pub len: i64,
}

/// Request-local execution state supplied by the VM.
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
    /// keeping checked code independent of request and worker class IDs.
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
    /// Request-local literal sources for inlined helpers.
    pub inlined_oas: Vec<OpArrayRef>,
    pub uses_objects: bool,
    pub uses_string_owners: bool,
    entry: LoopEntry,
}

#[derive(Clone)]
enum LoopEntry {
    Checked(Arc<safe_scalar::Loop>),
    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    Native(Arc<crate::jit_native::NativeCode>),
}

impl LoopEntry {
    fn execute(&self, slots: &mut [i64; MAX_JIT_SLOTS], ctx: &mut JitCtx) -> Result<u32, u32> {
        match self {
            Self::Checked(code) => {
                code.execute(slots, ctx, || helpers::phprs_jit_interrupt_requested() != 0)
            }
            #[cfg(any(
                all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
                all(target_arch = "x86_64", target_os = "linux")
            ))]
            Self::Native(code) => code.execute(slots, poll_native),
        }
    }

    #[cfg(test)]
    fn uses_blocks(&self) -> bool {
        self.is_native() || matches!(self, Self::Checked(code) if code.uses_blocks())
    }

    #[cfg(test)]
    fn uses_inlines(&self) -> bool {
        matches!(self, Self::Checked(code) if code.uses_inlines())
    }

    #[cfg(test)]
    fn uses_counter(&self) -> bool {
        matches!(self, Self::Checked(code) if code.uses_counter())
    }

    #[cfg(test)]
    fn uses_accumulation(&self) -> bool {
        matches!(self, Self::Checked(code) if code.uses_accumulation())
    }
    fn is_native(&self) -> bool {
        match self {
            Self::Checked(_) => false,
            #[cfg(any(
                all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
                all(target_arch = "x86_64", target_os = "linux")
            ))]
            Self::Native(_) => true,
        }
    }
}

#[cfg(any(
    all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
    all(target_arch = "x86_64", target_os = "linux")
))]
extern "C" fn poll_native() -> u8 {
    helpers::phprs_jit_interrupt_requested()
}

#[derive(Clone)]
enum FunctionEntry {
    Checked(Arc<safe_scalar::Function>),
    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    Tiered {
        checked: Arc<safe_scalar::Function>,
        leaf: Arc<native_leaf::NativeLeaf>,
    },
    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    Native(crate::jit_native::NativeCode),
}

#[cfg(test)]
impl FunctionEntry {
    fn checked(&self) -> &safe_scalar::Function {
        match self {
            Self::Checked(code) => code,
            #[cfg(any(
                all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
                all(target_arch = "x86_64", target_os = "linux")
            ))]
            Self::Tiered { checked, .. } => checked,
            #[cfg(any(
                all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
                all(target_arch = "x86_64", target_os = "linux")
            ))]
            Self::Native(_) => panic!("expected checked function"),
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
    /// Request-local literal sources for inlined helpers.
    pub inlined_oas: Vec<OpArrayRef>,
    pub uses_objects: bool,
    pub uses_string_owners: bool,
    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    native_back_edges: bool,
    entry: FunctionEntry,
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
    Compiled(Rc<CompiledFunc>),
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
    Compiled(Rc<CompiledLoop>),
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
    pub native_loop_entries: u64,
    pub native_func_entries: u64,
    pub native_funcs_compiled: u64,
    pub native_func_batches: u64,
    pub deopts: u64,
    pub fallbacks: u64,
}

/// Request-level checked compilation and execution statistics.
pub struct JitRuntime {
    pub vm_id: u64,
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
            stats: JitStats::default(),
            print_stats,
        })
    }

    /// Compile a function or bind a shared plan to the current request.
    pub fn compile_or_get_function(
        &mut self,
        oa: &OpArray,
        oa_fp: u64,
        plan: &analyze::FuncPlan,
        allow_persistent: bool,
    ) -> Option<Rc<CompiledFunc>> {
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
                    self.record_function_compile(&shared);
                }
                return Some(bind_shared_func(shared, plan));
            }
        }
        let compiled = compile_scalar_function(oa, plan, None)?;
        self.record_function_compile(&compiled);
        Some(bind_shared_func(compiled, plan))
    }

    fn record_function_compile(&mut self, _compiled: &SharedFuncCode) {
        self.stats.funcs_compiled += 1;
        #[cfg(any(
            all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
            all(target_arch = "x86_64", target_os = "linux")
        ))]
        if matches!(_compiled.entry, SharedFunctionEntry::Native(_)) {
            self.stats.native_funcs_compiled += 1;
        }
    }

    /// Compile a checked loop region or bind a shared plan to the current request.
    pub fn compile_or_get_loop(
        &mut self,
        oa: &OpArray,
        oa_fp: u64,
        plan: &analyze::LoopPlan,
        allow_persistent: bool,
    ) -> Option<Rc<CompiledLoop>> {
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
        let compiled = compile_scalar_loop(oa, plan)?;
        self.stats.loops_compiled += 1;
        Some(bind_shared_loop(compiled, plan))
    }
}

impl Drop for JitRuntime {
    fn drop(&mut self) {
        let _pause = crate::mem::pause();
        if self.print_stats
            && (self.stats.funcs_compiled > 0
                || self.stats.loops_compiled > 0
                || self.stats.cache_hits > 0
                || self.stats.native_funcs_compiled > 0)
        {
            eprintln!(
                "[php-rs jit] funcs_compiled={} loops_compiled={} cache_hits={} func_entries={} loop_osr_entries={} deopts={} fallbacks={} native_loop_entries={} native_func_entries={} native_funcs_compiled={} native_func_batches={}",
                self.stats.funcs_compiled,
                self.stats.loops_compiled,
                self.stats.cache_hits,
                self.stats.func_entries,
                self.stats.loop_osr_entries,
                self.stats.deopts,
                self.stats.fallbacks,
                self.stats.native_loop_entries,
                self.stats.native_func_entries,
                self.stats.native_funcs_compiled,
                self.stats.native_func_batches,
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
    }
}

// ---- Process-wide shared JIT code cache (`PROCESS_JIT`) ----------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PersistentKey {
    oa_fp: u64,
    entry_tag: u64,
    sig_hash: u64,
}

/// VM-independent compiled function code artifact stored in `PROCESS_JIT`.
/// Bound cheaply to any request's VM-local `ClassId`s via `bind_shared_func`.
#[derive(Clone)]
struct SharedFuncCode {
    entry: SharedFunctionEntry,
    is_recursive: bool,
    deopt_valid_masks: Vec<(u32, u64)>,
    uses_string_owners: bool,
}

#[derive(Clone)]
enum SharedFunctionEntry {
    Checked(Arc<safe_scalar::Function>),
    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    Tiered(Arc<native_leaf::NativeLeaf>),
    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    Native(crate::jit_native::NativeCode),
}

impl SharedFunctionEntry {
    fn bind(self) -> FunctionEntry {
        match self {
            Self::Checked(code) => FunctionEntry::Checked(code),
            #[cfg(any(
                all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
                all(target_arch = "x86_64", target_os = "linux")
            ))]
            Self::Tiered(leaf) => leaf.bind(),
            #[cfg(any(
                all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
                all(target_arch = "x86_64", target_os = "linux")
            ))]
            Self::Native(code) => FunctionEntry::Native(code),
        }
    }
}

fn compile_scalar_function(
    oa: &OpArray,
    plan: &analyze::FuncPlan,
    _generation: Option<&ProcessJitGen>,
) -> Option<SharedFuncCode> {
    let code = safe_scalar::Function::compile(oa, plan)?;
    let deopt_valid_masks = code.deopt_masks(plan);
    let uses_string_owners = code.uses_string_owners() || !plan.assoc_accesses.is_empty();
    let entry = match code {
        #[cfg(any(
            all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
            all(target_arch = "x86_64", target_os = "linux")
        ))]
        code if native_enabled() && code.can_lower_native(plan) => {
            if code.has_back_edge() {
                crate::jit_native::NativeCode::compile_function(&code, plan.slots.len())
                    .map(SharedFunctionEntry::Native)
                    .unwrap_or_else(|| SharedFunctionEntry::Checked(Arc::new(code)))
            } else {
                SharedFunctionEntry::Tiered(Arc::new(native_leaf::NativeLeaf::new(
                    code,
                    plan.slots.len(),
                    _generation.map(|generation| {
                        generation.native_batch.get_or_init(Arc::default).clone()
                    }),
                )))
            }
        }
        code => SharedFunctionEntry::Checked(Arc::new(code)),
    };
    Some(SharedFuncCode {
        entry,
        is_recursive: !plan.self_calls.is_empty(),
        deopt_valid_masks,
        uses_string_owners,
    })
}

/// VM-independent compiled OSR loop code artifact stored in `PROCESS_JIT`.
/// Bound cheaply to any request's VM-local `ClassId`s via `bind_shared_loop`.
#[derive(Clone)]
struct SharedLoopCode {
    entry: LoopEntry,
    exit_valid_masks: Vec<(u32, u64)>,
    uses_string_owners: bool,
}

fn compile_scalar_loop(oa: &OpArray, plan: &analyze::LoopPlan) -> Option<SharedLoopCode> {
    let code = safe_scalar::Loop::compile(oa, plan)?;
    let uses_string_owners = code.uses_string_owners() || !plan.assoc_accesses.is_empty();
    let exit_valid_masks = code.exit_masks(plan)?;
    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    if native_enabled()
        && let Some(native) = code.compile_native(plan)
    {
        return Some(SharedLoopCode {
            exit_valid_masks,
            entry: LoopEntry::Native(Arc::new(native)),
            uses_string_owners,
        });
    }
    Some(SharedLoopCode {
        exit_valid_masks,
        entry: LoopEntry::Checked(Arc::new(code)),
        uses_string_owners,
    })
}

fn bind_shared_func(shared: SharedFuncCode, plan: &analyze::FuncPlan) -> Rc<CompiledFunc> {
    Rc::new(CompiledFunc {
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
        inlined_oas: plan.inlined_oas.clone(),
        uses_objects: plan.uses_objects,
        uses_string_owners: shared.uses_string_owners,
        // Only functions with back edges are published directly. Tiered
        // functions have no poll sites, even after promotion.
        #[cfg(any(
            all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
            all(target_arch = "x86_64", target_os = "linux")
        ))]
        native_back_edges: matches!(shared.entry, SharedFunctionEntry::Native(_)),
        entry: shared.entry.bind(),
    })
}

fn bind_shared_loop(shared: SharedLoopCode, plan: &analyze::LoopPlan) -> Rc<CompiledLoop> {
    Rc::new(CompiledLoop {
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
        inlined_oas: plan.inlined_oas.clone(),
        uses_objects: plan.uses_objects,
        uses_string_owners: shared.uses_string_owners,
        entry: shared.entry,
    })
}

struct ProcessJitGen {
    compile_gate: Mutex<()>,
    funcs: RwLock<HashMap<PersistentKey, SharedFuncCode>>,
    loops: RwLock<HashMap<PersistentKey, SharedLoopCode>>,
    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    native_batch: std::sync::OnceLock<Arc<native_leaf::NativeBatch>>,
}

// A fork child compiles request-local code without accessing inherited locks.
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
        h.update(&(site.plan.total_str_bufs as u32).to_le_bytes());
        h.update(&(site.plan.str_buf_slots.len() as u32).to_le_bytes());
        for &s in &site.plan.str_buf_slots {
            h.update(&s.to_le_bytes());
        }
        hash_builtin_intrinsics(&site.plan.builtin_intrinsics, class_ids, h);
        hash_assoc_accesses(&site.plan.assoc_accesses, class_ids, h);
        hash_inlined_funcs(&site.plan.inlined_funcs, class_ids, h);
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
    hash_inlined_methods(&plan.inlined_methods, &mut h);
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
        compile_gate: Mutex::new(()),
        funcs: RwLock::new(HashMap::new()),
        loops: RwLock::new(HashMap::new()),
        #[cfg(any(
            all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
            all(target_arch = "x86_64", target_os = "linux")
        ))]
        native_batch: std::sync::OnceLock::new(),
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
    let shared = compile_scalar_function(oa, plan, Some(&generation))?;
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
    let shared = compile_scalar_loop(oa, plan)?;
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
