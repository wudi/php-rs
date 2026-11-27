//! Monomorphic scalar, packed-array, packed-foreach, typed-object,
//! method-inlining, and cross-function scalar-inlining analyzer for
//! Cranelift Tier-1 / Tier-2 / Tier-3 JIT.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use crate::array::FastHashMap;
use crate::class::ClassId;
use crate::compile::expr::{CAST_BOOL, CAST_DOUBLE, CAST_LONG, CAST_STRING};
use crate::func::{BuiltinFn, Func, FuncBody, acc};
use crate::object::{ZObj, oflags};
use crate::opcode::{Op, OpArray, Opcode, Operand, path_base};
use crate::types::mask;
use crate::vm::iter::FeIter;
use crate::vm::paths::opcode_from_ext;
use crate::zval::{ZStr, Zval};

use super::{
    CompiledFeIter, MAX_JIT_CLASSES, MAX_JIT_INLINED_LITS, MAX_JIT_ITERS, MAX_JIT_SLOTS,
    MAX_JIT_STR_BUFS, ScalarTy, ValTy, compute_op_array_fingerprint,
};

const OBJ_UNSAFE_FLAGS: u32 =
    oflags::LAZY_UNINIT | oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::PROPS_FROZEN;

/// Maximum opcode length of a loop-free helper function eligible for inlining.
const MAX_INLINE_FUNC_OPS: usize = 64;

/// Abstract lattice state for one PHP CV/TMP slot during inference.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SlotState {
    Uninit,
    Known(ValTy),
    Conflict,
}

impl SlotState {
    fn join(self, other: ValTy) -> Self {
        match self {
            SlotState::Uninit => SlotState::Known(other),
            SlotState::Known(cur) if cur == other => SlotState::Known(cur),
            _ => SlotState::Conflict,
        }
    }
}

/// Verified property slot access on a known `ClassId` (indexed indirectly via
/// `JitCtx::class_ids[class_slot]` so OOP machine code is VM-independent).
#[derive(Clone, Copy, Debug)]
pub struct PropAccess {
    pub class_id: u32,
    pub class_slot: u8,
    pub slot: u32,
    pub ty: ValTy,
}

/// Verified associative-array literal-key access with compile-time precomputed hash.
#[derive(Clone, Copy, Debug)]
pub struct AssocAccess {
    pub lit_idx: u32,
    pub key_hash: u64,
    pub ty: ValTy,
}

/// Analyzed self-call site inside a recursive scalar function.
#[derive(Clone, Debug)]
pub struct SelfCallSite {
    pub init_ip: usize,
    pub do_fcall_ip: usize,
    pub arg_ops: Vec<(usize, Operand, ScalarTy)>,
}

/// Tier-4 native builtin call intrinsic kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum BuiltinIntrinsicKind {
    Abs,
    Intdiv,
    Min,
    Max,
    Sqrt,
    Floor,
    Ceil,
    Fmod,
    Sin,
    Cos,
    Exp,
    Log,
    IsNan,
    IsFinite,
    IsInfinite,
    Strlen,
    Ord,
    StrStartsWith,
    StrEndsWith,
    StrContains,
    Strcmp,
    ArrayKeyExists,
    ArraySum,
    Strspn,
    Strcspn,
    SubstrCount,
}

impl BuiltinIntrinsicKind {
    fn from_name_and_arity(lcname: &[u8], arity: usize) -> Option<Self> {
        match (lcname, arity) {
            (b"abs", 1) => Some(Self::Abs),
            (b"intdiv", 2) => Some(Self::Intdiv),
            (b"min", 2) => Some(Self::Min),
            (b"max", 2) => Some(Self::Max),
            (b"sqrt", 1) => Some(Self::Sqrt),
            (b"floor", 1) => Some(Self::Floor),
            (b"ceil", 1) => Some(Self::Ceil),
            (b"fmod", 2) => Some(Self::Fmod),
            (b"sin", 1) => Some(Self::Sin),
            (b"cos", 1) => Some(Self::Cos),
            (b"exp", 1) => Some(Self::Exp),
            (b"log", 1) => Some(Self::Log),
            (b"is_nan", 1) => Some(Self::IsNan),
            (b"is_finite", 1) => Some(Self::IsFinite),
            (b"is_infinite", 1) => Some(Self::IsInfinite),
            (b"strlen", 1) => Some(Self::Strlen),
            (b"ord", 1) => Some(Self::Ord),
            (b"str_starts_with", 2) => Some(Self::StrStartsWith),
            (b"str_ends_with", 2) => Some(Self::StrEndsWith),
            (b"str_contains", 2) => Some(Self::StrContains),
            (b"strcmp", 2) => Some(Self::Strcmp),
            (b"array_key_exists", 2) | (b"key_exists", 2) => Some(Self::ArrayKeyExists),
            (b"array_sum", 1) => Some(Self::ArraySum),
            (b"strspn", 2 | 3) => Some(Self::Strspn),
            (b"strcspn", 2 | 3) => Some(Self::Strcspn),
            (b"substr_count", 2) => Some(Self::SubstrCount),
            _ => None,
        }
    }

    fn infer_ret_ty(self, arg_tys: &[ValTy]) -> Option<ScalarTy> {
        match (self, arg_tys) {
            (Self::Abs, [ValTy::Scalar(ScalarTy::Int)]) => Some(ScalarTy::Int),
            (Self::Abs, [ValTy::Scalar(ScalarTy::Float)]) => Some(ScalarTy::Float),
            (Self::Intdiv, [ValTy::Scalar(ScalarTy::Int), ValTy::Scalar(ScalarTy::Int)]) => {
                Some(ScalarTy::Int)
            }
            (
                Self::Min | Self::Max,
                [ValTy::Scalar(ScalarTy::Int), ValTy::Scalar(ScalarTy::Int)],
            ) => Some(ScalarTy::Int),
            (
                Self::Min | Self::Max,
                [
                    ValTy::Scalar(ScalarTy::Float),
                    ValTy::Scalar(ScalarTy::Float),
                ],
            ) => Some(ScalarTy::Float),
            (
                Self::Sqrt
                | Self::Floor
                | Self::Ceil
                | Self::Sin
                | Self::Cos
                | Self::Exp
                | Self::Log,
                [ValTy::Scalar(ScalarTy::Int | ScalarTy::Float)],
            ) => Some(ScalarTy::Float),
            (
                Self::Fmod,
                [
                    ValTy::Scalar(ScalarTy::Int | ScalarTy::Float),
                    ValTy::Scalar(ScalarTy::Int | ScalarTy::Float),
                ],
            ) => Some(ScalarTy::Float),
            (
                Self::IsNan | Self::IsFinite | Self::IsInfinite,
                [ValTy::Scalar(ScalarTy::Int | ScalarTy::Float)],
            ) => Some(ScalarTy::Bool),
            (Self::Strlen | Self::Ord, [ValTy::Str]) => Some(ScalarTy::Int),
            (
                Self::StrStartsWith | Self::StrEndsWith | Self::StrContains,
                [ValTy::Str, ValTy::Str],
            ) => Some(ScalarTy::Bool),
            (Self::Strcmp, [ValTy::Str, ValTy::Str]) => Some(ScalarTy::Int),
            (
                Self::ArrayKeyExists,
                [ValTy::Str, ValTy::AssocArr | ValTy::PackedArr(_)]
                | [ValTy::Scalar(ScalarTy::Int), ValTy::PackedArr(_)],
            ) => Some(ScalarTy::Bool),
            (Self::ArraySum, [ValTy::PackedArr(ScalarTy::Int)]) => Some(ScalarTy::Int),
            (Self::ArraySum, [ValTy::PackedArr(ScalarTy::Float)]) => Some(ScalarTy::Float),
            (
                Self::Strspn | Self::Strcspn,
                [ValTy::Str, ValTy::Str] | [ValTy::Str, ValTy::Str, ValTy::Scalar(ScalarTy::Int)],
            ) => Some(ScalarTy::Int),
            (Self::SubstrCount, [ValTy::Str, ValTy::Str]) => Some(ScalarTy::Int),
            _ => None,
        }
    }
}

/// Argument source for a Tier-4 / Tier-5 builtin intrinsic call.
#[derive(Clone, Copy, Debug)]
pub enum BuiltinArg {
    Direct(Operand),
    /// `PathBegin $arr` + `PathDim PATH $key` + `SendVarEx PATH`
    Dim {
        begin_ip: usize,
        dim_ip: usize,
        arr_slot: u32,
        key_op: Operand,
    },
    /// `PathBegin ($this | $obj)` + `PathObj PATH 'prop'` + `SendVarEx PATH`
    Prop {
        begin_ip: usize,
        prop_ip: usize,
        obj_op: Operand,
    },
}

/// Analyzed Tier-4 / Tier-5 native builtin call site lowered directly to Cranelift IR / C-ABI helpers.
#[derive(Clone, Debug)]
pub struct BuiltinIntrinsicSite {
    pub init_ip: usize,
    pub do_fcall_ip: usize,
    pub kind: BuiltinIntrinsicKind,
    pub arg_ops: Vec<(usize, BuiltinArg, ValTy)>,
    pub ret_ty: ScalarTy,
    pub is_ns: bool,
}

/// Analyzed acyclic external user function call (scalar, string, assoc-array, or
/// builtin-intrinsic helper) inlined into a loop or function.
#[derive(Clone)]
pub struct InlinedFuncSite<C = Rc<OpArray>> {
    pub init_ip: usize,
    pub do_fcall_ip: usize,
    pub arg_ops: Vec<(usize, Operand, ValTy)>,
    pub callee_oa: C,
    pub callee_fp: u64,
    /// Zero-based callee source index; its execution-local literal table is index + 1.
    pub lit_slot: Option<u8>,
    pub plan: Box<FuncPlan<C>>,
}

/// Analyzed monomorphic straight-line method call inlined inside a hot loop.
#[derive(Clone)]
pub struct InlinedMethodSite<C = Rc<OpArray>> {
    pub init_ip: usize,
    pub do_fcall_ip: usize,
    pub obj_op: Operand,
    pub class_id: u32,
    pub class_slot: u8,
    pub m_oa: C,
    pub m_oa_fp: u64,
    pub arg_ops: Vec<(usize, Operand, ScalarTy)>,
    pub local_slots: Vec<(u32, ScalarTy)>,
    pub local_slot_index: HashMap<u32, usize>,
    pub prop_accesses: HashMap<usize, PropAccess>,
    pub ret_ty: Option<ScalarTy>,
    pub ret_widen_float: bool,
}

/// Verified compilation plan for a loop region `[header_ip..=backedge_ip]`.
#[derive(Clone)]
pub struct LoopPlan<C = Rc<OpArray>> {
    pub header_ip: usize,
    pub backedge_ip: usize,
    pub reachable: Vec<usize>,
    pub slots: Vec<(u32, ValTy)>,
    pub slot_index: HashMap<u32, usize>,
    pub live_in_mask: u64,
    pub written_mask: u64,
    pub arr_write_mask: u64,
    pub dense_arr_mask: u64,
    /// Packed `foreach` iterators mapped to `JitCtx::iters[0..fe_iters.len()]`.
    pub fe_iters: Vec<CompiledFeIter>,
    /// Map from PHP iterator TMP slot -> `0..fe_iters.len()`.
    pub fe_iter_index: HashMap<u32, usize>,
    /// Sorted PHP slot indices backed by exclusive execution-local string buffers.
    pub str_buf_slots: Vec<u32>,
    /// Map from PHP slot index -> `0..str_buf_slots.len()`.
    pub str_buf_index: HashMap<u32, usize>,
    /// Total execution-local string buffers required (caller `str_buf_slots` + max inlined callee scratch).
    pub total_str_bufs: usize,
    pub def_before: Vec<u64>,
    pub exits: Vec<(u32, u64)>,
    pub prop_accesses: HashMap<usize, PropAccess>,
    pub assoc_accesses: HashMap<usize, AssocAccess>,
    pub inlined_methods: Vec<InlinedMethodSite<C>>,
    pub inlined_funcs: Vec<InlinedFuncSite<C>>,
    /// Pinned inlined callee `OpArray` handles indexed by `InlinedFuncSite::lit_slot`.
    pub inlined_oas: Vec<C>,
    pub builtin_intrinsics: Vec<BuiltinIntrinsicSite>,
    pub this_class_id: Option<u32>,
    pub this_class_slot: Option<u8>,
    pub class_ids: Vec<u32>,
    pub uses_objects: bool,
    pub uses_ns_builtins: bool,
}

impl<C> LoopPlan<C> {
    pub fn class_ids_array(&self) -> [u32; MAX_JIT_CLASSES] {
        let mut arr = [0u32; MAX_JIT_CLASSES];
        for (dst, &src) in arr.iter_mut().zip(self.class_ids.iter()) {
            *dst = src;
        }
        arr
    }
}

/// Verified compilation plan for a whole PHP user function or instance method.
#[derive(Clone)]
pub struct FuncPlan<C = Rc<OpArray>> {
    pub param_tys: Vec<ValTy>,
    pub ret_ty: Option<ValTy>,
    pub ret_widen_float: bool,
    pub reachable: Vec<usize>,
    /// Tier-10 pruned cold branch entry IPs (e.g. `throw new ...` guards) lowered
    /// directly to `STATUS_DEOPT` stubs so the interpreter runs the cold path.
    pub cold_deopts: Vec<usize>,
    pub slots: Vec<(u32, ValTy)>,
    pub slot_index: HashMap<u32, usize>,
    pub arr_write_mask: u64,
    pub dense_arr_mask: u64,
    pub fe_iters: Vec<CompiledFeIter>,
    pub fe_iter_index: HashMap<u32, usize>,
    pub str_buf_slots: Vec<u32>,
    pub str_buf_index: HashMap<u32, usize>,
    pub total_str_bufs: usize,
    pub def_before: Vec<u64>,
    pub prop_accesses: HashMap<usize, PropAccess>,
    pub assoc_accesses: HashMap<usize, AssocAccess>,
    pub self_calls: Vec<SelfCallSite>,
    pub inlined_funcs: Vec<InlinedFuncSite<C>>,
    pub inlined_oas: Vec<C>,
    pub builtin_intrinsics: Vec<BuiltinIntrinsicSite>,
    pub this_class_id: Option<u32>,
    pub this_class_slot: Option<u8>,
    pub class_ids: Vec<u32>,
    pub uses_objects: bool,
    pub uses_ns_builtins: bool,
}

impl<C> FuncPlan<C> {
    pub fn class_ids_array(&self) -> [u32; MAX_JIT_CLASSES] {
        let mut arr = [0u32; MAX_JIT_CLASSES];
        for (dst, &src) in arr.iter_mut().zip(self.class_ids.iter()) {
            *dst = src;
        }
        arr
    }
}

fn intern_class_id(class_ids: &mut Vec<u32>, cid: u32) -> Option<u8> {
    if let Some(pos) = class_ids.iter().position(|&c| c == cid) {
        return Some(pos as u8);
    }
    if class_ids.len() >= MAX_JIT_CLASSES {
        return None;
    }
    let idx = class_ids.len() as u8;
    class_ids.push(cid);
    Some(idx)
}

fn intern_inlined_oa(inlined_oas: &mut Vec<Rc<OpArray>>, oa: &Rc<OpArray>) -> Option<u8> {
    if let Some(pos) = inlined_oas.iter().position(|e| Rc::ptr_eq(e, oa)) {
        return Some(pos as u8);
    }
    if inlined_oas.len() >= MAX_JIT_INLINED_LITS {
        return None;
    }
    let idx = inlined_oas.len() as u8;
    inlined_oas.push(oa.clone());
    Some(idx)
}

/// Recursively intern every inlined callee `OpArray` that reads string/assoc
/// literals into the root compilation unit's `inlined_oas` table (depth 1..=2).
fn assign_inlined_lit_slots(
    sites: &mut [InlinedFuncSite],
    inlined_oas: &mut Vec<Rc<OpArray>>,
) -> Option<()> {
    for site in sites {
        site.lit_slot = if callee_needs_literals(&site.callee_oa, &site.plan) {
            Some(intern_inlined_oa(inlined_oas, &site.callee_oa)?)
        } else {
            None
        };
        assign_inlined_lit_slots(&mut site.plan.inlined_funcs, inlined_oas)?;
    }
    Some(())
}

/// True if an inlined callee reads any string literal or associative-array key
/// from its execution-local literal table at runtime.
fn callee_needs_literals(oa: &OpArray, plan: &FuncPlan) -> bool {
    if !plan.assoc_accesses.is_empty() {
        return true;
    }
    let is_str_const = |o: Operand| -> bool {
        matches!(o, Operand::Const(c) if matches!(oa.literals.get(c as usize), Some(Zval::Str(_))))
    };
    plan.reachable.iter().any(|&ip| {
        let op = &oa.ops[ip];
        if matches!(
            op.code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName | Opcode::InitMethodCall
        ) {
            return false;
        }
        is_str_const(op.op1) || is_str_const(op.op2)
    })
}

/// Identify all PHP CV/TMP slots that require an exclusive mutable execution-local string owners
/// buffer (for `AssignOp(Concat)`, `Concat`, `RopeInit`, `RopeAdd`, `(string)` casts,
/// string-returning inlined helper results, and any slot receiving a copy from a
/// mutable buffer to guarantee PHP COW semantics).
///
/// Also returns `total_str_bufs = caller_bufs + max_callee_bufs` verified against
/// `MAX_JIT_STR_BUFS`.
fn collect_str_buf_slots(
    oa: &OpArray,
    reachable: &[usize],
    inlined_funcs: &[InlinedFuncSite],
) -> Option<(Vec<u32>, HashMap<u32, usize>, usize)> {
    let mut set = HashSet::<u32>::new();
    let slot_of = |o: Operand| -> Option<u32> {
        match o {
            Operand::Cv(i) | Operand::Tmp(i) => Some(i),
            _ => None,
        }
    };
    for &ip in reachable {
        let op = &oa.ops[ip];
        match op.code {
            Opcode::AssignOp if opcode_from_ext(op.ext) == Opcode::Concat => {
                if let Some(s) = slot_of(op.op1) {
                    set.insert(s);
                }
            }
            Opcode::Concat | Opcode::RopeInit | Opcode::RopeAdd => {
                if let Some(s) = slot_of(op.result) {
                    set.insert(s);
                }
            }
            Opcode::Cast if op.ext == CAST_STRING => {
                if let Some(s) = slot_of(op.result) {
                    set.insert(s);
                }
            }
            _ => {}
        }
    }
    // Every string-returning inlined helper copies its result into an owned caller
    // buffer so subsequent calls to inlined helpers can safely reuse callee scratch.
    for site in inlined_funcs {
        if site.plan.ret_ty == Some(ValTy::Str)
            && let Some(s) = slot_of(oa.ops[site.do_fcall_ip].result)
        {
            set.insert(s);
        }
    }
    let max_callee_bufs = inlined_funcs
        .iter()
        .map(|s| s.plan.total_str_bufs)
        .max()
        .unwrap_or(0);
    if set.is_empty() {
        if max_callee_bufs > MAX_JIT_STR_BUFS {
            return None;
        }
        return Some((Vec::new(), HashMap::new(), max_callee_bufs));
    }
    // Fixed-point COW closure: copying out of a mutable string buffer must copy
    // into an independent buffer so subsequent `.=` mutations never alias!
    loop {
        let mut changed = false;
        for &ip in reachable {
            let op = &oa.ops[ip];
            match op.code {
                Opcode::Assign => {
                    if let Some(src) = slot_of(op.op2)
                        && set.contains(&src)
                    {
                        if let Some(dst) = slot_of(op.op1)
                            && set.insert(dst)
                        {
                            changed = true;
                        }
                        if let Some(dst2) = slot_of(op.result)
                            && set.insert(dst2)
                        {
                            changed = true;
                        }
                    }
                }
                Opcode::QmAssign | Opcode::CopyTmp | Opcode::VerifyReturnType => {
                    if let Some(src) = slot_of(op.op1)
                        && set.contains(&src)
                        && let Some(dst) = slot_of(op.result)
                        && set.insert(dst)
                    {
                        changed = true;
                    }
                }
                _ => {}
            }
        }
        if !changed {
            break;
        }
    }
    let mut slots: Vec<u32> = set.into_iter().collect();
    slots.sort_unstable();
    let total_str_bufs = slots.len() + max_callee_bufs;
    if total_str_bufs > MAX_JIT_STR_BUFS {
        return None;
    }
    let index: HashMap<u32, usize> = slots
        .iter()
        .enumerate()
        .map(|(idx, &php_slot)| (php_slot, idx))
        .collect();
    Some((slots, index, total_str_bufs))
}

impl<C> InlinedFuncSite<C> {
    pub(super) fn try_map_code<D, E>(
        self,
        code: &mut impl FnMut(C) -> Result<D, E>,
    ) -> Result<InlinedFuncSite<D>, E> {
        Ok(InlinedFuncSite {
            init_ip: self.init_ip,
            do_fcall_ip: self.do_fcall_ip,
            arg_ops: self.arg_ops,
            callee_oa: code(self.callee_oa)?,
            callee_fp: self.callee_fp,
            lit_slot: self.lit_slot,
            plan: Box::new((*self.plan).try_map_code(code)?),
        })
    }
}

impl<C> InlinedMethodSite<C> {
    pub(super) fn try_map_code<D, E>(
        self,
        code: &mut impl FnMut(C) -> Result<D, E>,
    ) -> Result<InlinedMethodSite<D>, E> {
        Ok(InlinedMethodSite {
            init_ip: self.init_ip,
            do_fcall_ip: self.do_fcall_ip,
            obj_op: self.obj_op,
            class_id: self.class_id,
            class_slot: self.class_slot,
            m_oa: code(self.m_oa)?,
            m_oa_fp: self.m_oa_fp,
            arg_ops: self.arg_ops,
            local_slots: self.local_slots,
            local_slot_index: self.local_slot_index,
            prop_accesses: self.prop_accesses,
            ret_ty: self.ret_ty,
            ret_widen_float: self.ret_widen_float,
        })
    }
}

impl<C> LoopPlan<C> {
    pub(super) fn try_map_code<D, E>(
        self,
        code: &mut impl FnMut(C) -> Result<D, E>,
    ) -> Result<LoopPlan<D>, E> {
        Ok(LoopPlan {
            header_ip: self.header_ip,
            backedge_ip: self.backedge_ip,
            reachable: self.reachable,
            slots: self.slots,
            slot_index: self.slot_index,
            str_buf_slots: self.str_buf_slots,
            str_buf_index: self.str_buf_index,
            total_str_bufs: self.total_str_bufs,
            live_in_mask: self.live_in_mask,
            written_mask: self.written_mask,
            arr_write_mask: self.arr_write_mask,
            dense_arr_mask: self.dense_arr_mask,
            fe_iters: self.fe_iters,
            fe_iter_index: self.fe_iter_index,
            def_before: self.def_before,
            exits: self.exits,
            prop_accesses: self.prop_accesses,
            assoc_accesses: self.assoc_accesses,
            inlined_methods: self
                .inlined_methods
                .into_iter()
                .map(|site| site.try_map_code(code))
                .collect::<Result<_, E>>()?,
            inlined_funcs: self
                .inlined_funcs
                .into_iter()
                .map(|site| site.try_map_code(code))
                .collect::<Result<_, E>>()?,
            inlined_oas: self
                .inlined_oas
                .into_iter()
                .map(&mut *code)
                .collect::<Result<_, E>>()?,
            builtin_intrinsics: self.builtin_intrinsics,
            this_class_id: self.this_class_id,
            this_class_slot: self.this_class_slot,
            class_ids: self.class_ids,
            uses_objects: self.uses_objects,
            uses_ns_builtins: self.uses_ns_builtins,
        })
    }
}

impl<C> FuncPlan<C> {
    pub(super) fn try_map_code<D, E>(
        self,
        code: &mut impl FnMut(C) -> Result<D, E>,
    ) -> Result<FuncPlan<D>, E> {
        Ok(FuncPlan {
            param_tys: self.param_tys,
            ret_ty: self.ret_ty,
            ret_widen_float: self.ret_widen_float,
            reachable: self.reachable,
            slots: self.slots,
            slot_index: self.slot_index,
            str_buf_slots: self.str_buf_slots,
            str_buf_index: self.str_buf_index,
            total_str_bufs: self.total_str_bufs,
            arr_write_mask: self.arr_write_mask,
            dense_arr_mask: self.dense_arr_mask,
            fe_iters: self.fe_iters,
            fe_iter_index: self.fe_iter_index,
            def_before: self.def_before,
            prop_accesses: self.prop_accesses,
            assoc_accesses: self.assoc_accesses,
            self_calls: self.self_calls,
            inlined_funcs: self
                .inlined_funcs
                .into_iter()
                .map(|site| site.try_map_code(code))
                .collect::<Result<_, E>>()?,
            inlined_oas: self
                .inlined_oas
                .into_iter()
                .map(&mut *code)
                .collect::<Result<_, E>>()?,
            builtin_intrinsics: self.builtin_intrinsics,
            this_class_id: self.this_class_id,
            this_class_slot: self.this_class_slot,
            class_ids: self.class_ids,
            uses_objects: self.uses_objects,
            uses_ns_builtins: self.uses_ns_builtins,
        })
    }
}

fn resolve_assoc_access(
    arr: &crate::array::ZArray,
    lit_idx: u32,
    key_bytes: &[u8],
    is_write: bool,
) -> Option<AssocAccess> {
    // Reject canonical integer strings (PHP normalizes "123" to Key::Int(123)).
    if crate::array::numeric_key(key_bytes).is_some() {
        return None;
    }
    let key_hash = crate::array::ZArray::jit_hash_bytes(key_bytes);
    let val = arr.jit_get_str_hashed(key_bytes, key_hash)?;
    let ty = match val {
        Zval::Long(_) => ValTy::Scalar(ScalarTy::Int),
        Zval::Double(_) => ValTy::Scalar(ScalarTy::Float),
        Zval::Bool(_) => ValTy::Scalar(ScalarTy::Bool),
        Zval::Str(_) if !is_write => ValTy::Str,
        _ => return None,
    };
    Some(AssocAccess {
        lit_idx,
        key_hash,
        ty,
    })
}

fn resolve_prop_access(
    obj: &ZObj,
    prop_name: &[u8],
    scope: Option<ClassId>,
    is_write: bool,
) -> Option<PropAccess> {
    if (obj.flags() & OBJ_UNSAFE_FLAGS) != 0 {
        return None;
    }
    let ce = obj.ce();
    let prop = ce.props.get(prop_name)?;
    if prop.is_static() || prop.is_readonly() || prop.is_virtual() || prop.has_hooks() {
        return None;
    }
    let visible = prop.visibility() == acc::PUBLIC || scope == Some(prop.ce);
    if !visible {
        return None;
    }
    if is_write {
        let set_vis = prop.flags & acc::PPP_SET_MASK;
        if set_vis != 0 && set_vis != acc::PUBLIC_SET && scope != Some(prop.ce) {
            return None;
        }
    }
    let slot = prop.slot;
    if obj
        .slot_flags
        .borrow()
        .get(slot as usize)
        .copied()
        .unwrap_or(0)
        != 0
    {
        return None;
    }
    let props = obj.props.borrow();
    let val = props.get(slot as usize)?;
    let ty = match val {
        Zval::Str(_) if !is_write => ValTy::Str,
        other => ValTy::Scalar(ScalarTy::from_zval(other)?),
    };
    if is_write
        && let Some(decl) = &prop.ty
        && !param_type_accepts_exact(decl, ty)
    {
        return None;
    }
    Some(PropAccess {
        class_id: ce.id,
        class_slot: 0,
        slot,
        ty,
    })
}

fn resolve_named_func(
    oa: &OpArray,
    op: &Op,
    functions: &FastHashMap<ZStr, Rc<Func>>,
) -> Option<Rc<Func>> {
    let Operand::Const(c) = op.op2 else {
        return None;
    };
    let Some(Zval::Str(name)) = oa.literals.get(c as usize) else {
        return None;
    };
    if let Some(f) = functions.get(&name.to_ascii_lowercase()) {
        return Some(f.clone());
    }
    if op.code == Opcode::InitNsFcallByName
        && let Operand::Const(fb) = op.op1
        && let Some(Zval::Str(fb_name)) = oa.literals.get(fb as usize)
        && let Some(f) = functions.get(&fb_name.to_ascii_lowercase())
    {
        return Some(f.clone());
    }
    None
}

fn resolve_builtin_name(
    oa: &OpArray,
    op: &Op,
    functions: &FastHashMap<ZStr, Rc<Func>>,
    builtin_fns: &FastHashMap<Cow<'static, [u8]>, BuiltinFn>,
) -> Option<(Vec<u8>, bool)> {
    let is_non_builtin_override = |lc: &ZStr| {
        functions.get(lc).is_some_and(|f| match &f.body {
            FuncBody::Builtin(handler) => builtin_fns
                .get(lc.as_bytes())
                .is_none_or(|expected| !std::ptr::fn_addr_eq(*handler, *expected)),
            _ => true,
        })
    };
    let Operand::Const(c) = op.op2 else {
        return None;
    };
    let Some(Zval::Str(name)) = oa.literals.get(c as usize) else {
        return None;
    };
    let lc = name.to_ascii_lowercase();
    if is_non_builtin_override(&lc) {
        return None;
    }
    match op.code {
        Opcode::InitFcallByName => {
            if builtin_fns.contains_key(lc.as_bytes()) {
                Some((lc.to_vec(), false))
            } else {
                None
            }
        }
        Opcode::InitNsFcallByName => {
            let Operand::Const(fb) = op.op1 else {
                return None;
            };
            let Some(Zval::Str(fb_name)) = oa.literals.get(fb as usize) else {
                return None;
            };
            let fb_lc = fb_name.to_ascii_lowercase();
            if is_non_builtin_override(&fb_lc) || !builtin_fns.contains_key(fb_lc.as_bytes()) {
                return None;
            }
            Some((fb_lc.to_vec(), true))
        }
        _ => None,
    }
}

fn oa_has_backedge(oa: &OpArray) -> bool {
    oa.ops.iter().enumerate().any(|(ip, op)| {
        matches!(
            op.code,
            Opcode::Jmp | Opcode::JmpZ | Opcode::JmpNz | Opcode::JmpZEx | Opcode::JmpNzEx
        ) && (op.jmp as usize) <= ip
    })
}

/// Analyze whether a natural loop `[header_ip..=backedge_ip]` is eligible for
/// Cranelift OSR compilation given the live `frame_slots`, `frame_iters`,
/// `frame_this`, `frame_scope`, and VM `functions` table.
#[allow(clippy::too_many_arguments)]
pub fn analyze_loop(
    oa: &OpArray,
    header_ip: usize,
    backedge_ip: usize,
    frame_slots: &[Zval],
    frame_iters: &[(u32, FeIter)],
    frame_this: Option<&ZObj>,
    frame_scope: Option<ClassId>,
    functions: &FastHashMap<ZStr, Rc<Func>>,
    builtin_fns: &FastHashMap<Cow<'static, [u8]>, BuiltinFn>,
) -> Option<LoopPlan> {
    if header_ip > backedge_ip || backedge_ip >= oa.ops.len() {
        return None;
    }
    let region_len = backedge_ip - header_ip + 1;
    if region_len > 512 {
        return None;
    }

    // 1. Discover reachable ops inside [header_ip..=backedge_ip], pruning
    //    cold unsupported side branches (e.g. `if ($bad) throw new ...`) into loop exits.
    let mut visited = vec![false; region_len];
    let mut cold_exits = HashSet::<usize>::new();
    let mut queue = VecDeque::new();
    if !is_loop_op_supported(oa, header_ip, &oa.ops[header_ip]) {
        return None;
    }
    visited[0] = true;
    queue.push_back(header_ip);

    while let Some(ip) = queue.pop_front() {
        let op = &oa.ops[ip];
        for next in successors(ip, op) {
            if next >= header_ip && next <= backedge_ip {
                let idx = next - header_ip;
                if !visited[idx] && !cold_exits.contains(&next) {
                    let next_op = &oa.ops[next];
                    if is_loop_op_supported(oa, next, next_op) {
                        visited[idx] = true;
                        queue.push_back(next);
                    } else if next_op.code != Opcode::OpData {
                        cold_exits.insert(next);
                    } else {
                        return None;
                    }
                }
            }
        }
    }

    let reachable: Vec<usize> = (0..region_len)
        .filter(|&i| visited[i])
        .map(|i| header_ip + i)
        .collect();
    if !reachable.contains(&backedge_ip) {
        return None;
    }

    // 2. Match monomorphic method calls, external pure-scalar helpers, and Tier-4 builtins.
    let (inlined_methods_raw, pending_funcs_raw, pending_builtins_raw) = match_loop_calls(
        oa,
        &reachable,
        frame_slots,
        frame_scope,
        functions,
        builtin_fns,
    )?;
    let inlined_do_fcalls: HashMap<usize, usize> = inlined_methods_raw
        .iter()
        .enumerate()
        .map(|(idx, m)| (m.do_fcall_ip, idx))
        .collect();
    let func_do_fcalls: HashMap<usize, usize> = pending_funcs_raw
        .iter()
        .enumerate()
        .map(|(idx, f)| (f.do_fcall_ip, idx))
        .collect();
    let builtin_do_fcalls: HashMap<usize, usize> = pending_builtins_raw
        .iter()
        .enumerate()
        .map(|(idx, b)| (b.do_fcall_ip, idx))
        .collect();
    for &ip in &reachable {
        if oa.ops[ip].code == Opcode::DoFcall
            && !inlined_do_fcalls.contains_key(&ip)
            && !func_do_fcalls.contains_key(&ip)
            && !builtin_do_fcalls.contains_key(&ip)
        {
            return None;
        }
    }

    // 3. Collect touched slots, packed-foreach iterators, and direct object property accesses.
    let mut read_slots = HashSet::<u32>::new();
    let mut write_slots = HashSet::<u32>::new();
    let mut arr_write_slots = HashSet::<u32>::new();
    let mut dense_arr_slots = HashSet::<u32>::new();
    let mut prop_accesses = HashMap::<usize, PropAccess>::new();
    let mut assoc_accesses = HashMap::<usize, AssocAccess>::new();
    let mut fe_iters: Vec<CompiledFeIter> = Vec::new();
    let mut fe_iter_index: HashMap<u32, usize> = HashMap::new();
    let mut fe_reset_slots = HashSet::<u32>::new();
    let mut uses_this = false;

    for &ip in &reachable {
        let op = &oa.ops[ip];
        collect_op_reads(oa, ip, op, &mut read_slots);
        collect_op_writes(op, &mut write_slots);
        match op.code {
            Opcode::FetchDimR => {
                if let (Operand::Cv(arr_slot), Operand::Const(lit_c)) = (op.op1, op.op2)
                    && let Some(Zval::Str(key_str)) = oa.literals.get(lit_c as usize)
                    && let Some(Zval::Arr(arr)) = frame_slots.get(arr_slot as usize)
                    && !arr.is_packed()
                {
                    let acc = resolve_assoc_access(arr, lit_c, key_str.as_bytes(), false)?;
                    assoc_accesses.insert(ip, acc);
                }
            }
            Opcode::PathDim => {
                if ip >= 1
                    && let Operand::Cv(arr_slot) = oa.ops[ip - 1].op1
                    && let Operand::Const(lit_c) = op.op2
                    && let Some(Zval::Str(key_str)) = oa.literals.get(lit_c as usize)
                    && let Some(Zval::Arr(arr)) = frame_slots.get(arr_slot as usize)
                    && !arr.is_packed()
                {
                    let acc = resolve_assoc_access(arr, lit_c, key_str.as_bytes(), false)?;
                    assoc_accesses.insert(ip, acc);
                }
            }
            Opcode::IssetIsEmptyDimObj => {
                let (Operand::Cv(arr_slot), Operand::Const(lit_c)) = (op.op1, op.op2) else {
                    return None;
                };
                if (op.ext & 1) != 0 {
                    return None;
                }
                let Some(Zval::Str(key_str)) = oa.literals.get(lit_c as usize) else {
                    return None;
                };
                if crate::array::numeric_key(key_str.as_bytes()).is_some() {
                    return None;
                }
                let Some(Zval::Arr(arr)) = frame_slots.get(arr_slot as usize) else {
                    return None;
                };
                if arr.is_packed() {
                    return None;
                }
                assoc_accesses.insert(
                    ip,
                    AssocAccess {
                        lit_idx: lit_c,
                        key_hash: crate::array::ZArray::jit_hash_bytes(key_str.as_bytes()),
                        ty: ValTy::Scalar(ScalarTy::Bool),
                    },
                );
            }
            Opcode::AssignDim | Opcode::AssignDimOp => {
                if let Operand::Cv(s) = op.op1 {
                    arr_write_slots.insert(s);
                    if let Operand::Const(lit_c) = op.op2
                        && let Some(Zval::Str(key_str)) = oa.literals.get(lit_c as usize)
                        && let Some(Zval::Arr(arr)) = frame_slots.get(s as usize)
                        && !arr.is_packed()
                    {
                        let acc = resolve_assoc_access(arr, lit_c, key_str.as_bytes(), true)?;
                        assoc_accesses.insert(ip, acc);
                    }
                } else {
                    return None;
                }
            }
            Opcode::FeResetR => {
                let (Operand::Cv(arr_slot), Operand::Tmp(iter_slot)) = (op.op1, op.result) else {
                    return None;
                };
                dense_arr_slots.insert(arr_slot);
                fe_reset_slots.insert(iter_slot);
                if !fe_iter_index.contains_key(&iter_slot) {
                    if fe_iters.len() >= MAX_JIT_ITERS {
                        return None;
                    }
                    let Some(Zval::Arr(arr)) = frame_slots.get(arr_slot as usize) else {
                        return None;
                    };
                    if !arr.is_dense_packed() {
                        return None;
                    }
                    let elem_ty = arr.jit_packed_sample_scalar()?;
                    let idx = fe_iters.len();
                    fe_iters.push(CompiledFeIter {
                        iter_tmp_slot: iter_slot,
                        arr_php_slot: Some(arr_slot),
                        elem_ty,
                    });
                    fe_iter_index.insert(iter_slot, idx);
                }
            }
            Opcode::FeFetchR => {
                let Operand::Tmp(iter_slot) = op.op1 else {
                    return None;
                };
                if !fe_iter_index.contains_key(&iter_slot) {
                    if fe_iters.len() >= MAX_JIT_ITERS {
                        return None;
                    }
                    // Live iterator from outside the loop region!
                    let (_, it) = frame_iters.iter().find(|(s, _)| *s == iter_slot)?;
                    let FeIter::Arr { arr, .. } = it else {
                        return None;
                    };
                    if !arr.is_dense_packed() {
                        return None;
                    }
                    let elem_ty = arr.jit_packed_sample_scalar()?;
                    let idx = fe_iters.len();
                    fe_iters.push(CompiledFeIter {
                        iter_tmp_slot: iter_slot,
                        arr_php_slot: None,
                        elem_ty,
                    });
                    fe_iter_index.insert(iter_slot, idx);
                }
            }
            Opcode::PathObj => {
                let Operand::Const(name_c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(prop_name)) = oa.literals.get(name_c as usize) else {
                    return None;
                };
                let begin = oa.ops.get(ip.checked_sub(1)?)?;
                let obj = match begin.op1 {
                    Operand::Unused if begin.ext == path_base::THIS => {
                        uses_this = true;
                        frame_this?
                    }
                    Operand::Cv(obj_slot) if begin.ext == path_base::VAR => {
                        let Some(Zval::Obj(obj)) = frame_slots.get(obj_slot as usize) else {
                            return None;
                        };
                        obj
                    }
                    _ => return None,
                };
                let access = resolve_prop_access(obj, prop_name.as_bytes(), frame_scope, false)?;
                prop_accesses.insert(ip, access);
            }
            Opcode::FetchObjR
            | Opcode::AssignObj
            | Opcode::AssignObjOp
            | Opcode::PreIncObj
            | Opcode::PostIncObj
            | Opcode::PreDecObj
            | Opcode::PostDecObj => {
                let Operand::Const(name_c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(prop_name)) = oa.literals.get(name_c as usize) else {
                    return None;
                };
                let obj = match op.op1 {
                    Operand::Unused => {
                        uses_this = true;
                        frame_this?
                    }
                    Operand::Cv(obj_slot) => {
                        let Some(Zval::Obj(obj)) = frame_slots.get(obj_slot as usize) else {
                            return None;
                        };
                        obj
                    }
                    _ => return None,
                };
                let is_write = op.code != Opcode::FetchObjR;
                let access = resolve_prop_access(obj, prop_name.as_bytes(), frame_scope, is_write)?;
                prop_accesses.insert(ip, access);
            }
            _ => {}
        }
    }

    // Disallow mutating an array that is simultaneously being iterated via FeResetR in the same region.
    for s in &dense_arr_slots {
        if arr_write_slots.contains(s) {
            return None;
        }
    }

    let mut all_slots: Vec<u32> = read_slots.union(&write_slots).copied().collect();
    all_slots.sort_unstable();
    if all_slots.len() > MAX_JIT_SLOTS {
        return None;
    }

    for &s in &write_slots {
        if matches!(frame_slots.get(s as usize), Some(Zval::Ref(_))) {
            return None;
        }
    }
    for &s in &arr_write_slots {
        if matches!(frame_slots.get(s as usize), Some(Zval::Ref(_))) {
            return None;
        }
    }

    // 4. Seed live-in slots from current runtime `frame_slots` and `frame_iters`.
    let mut slot_states: HashMap<u32, SlotState> = HashMap::new();
    let mut live_in_slots = HashSet::<u32>::new();
    for &s in &all_slots {
        if let Some(&iid) = fe_iter_index.get(&s) {
            let elem_ty = fe_iters[iid].elem_ty;
            if fe_iters[iid].arr_php_slot.is_none() {
                slot_states.insert(s, SlotState::Known(ValTy::FeIter(elem_ty)));
                live_in_slots.insert(s);
            } else {
                slot_states.insert(s, SlotState::Uninit);
            }
            continue;
        }
        let Some(v) = frame_slots.get(s as usize) else {
            return None;
        };
        if let Some(ty) = ValTy::from_zval(v) {
            if !ty.is_writebackable() && write_slots.contains(&s) {
                return None;
            }
            if (s as usize) < oa.vars.len() || read_slots.contains(&s) {
                slot_states.insert(s, SlotState::Known(ty));
                live_in_slots.insert(s);
            } else {
                slot_states.insert(s, SlotState::Uninit);
            }
        } else if matches!(v, Zval::Undef) {
            slot_states.insert(s, SlotState::Uninit);
        } else {
            if read_slots.contains(&s) {
                return None;
            }
            slot_states.insert(s, SlotState::Uninit);
        }
    }

    // 5. Fixed-point type inference (resolving helper callees and Tier-4 builtins on demand).
    let mut resolved_funcs: HashMap<usize, InlinedFuncSite> = HashMap::new();
    let mut resolved_builtins: HashMap<usize, BuiltinIntrinsicSite> = HashMap::new();
    let loop_stack = [oa as *const OpArray];
    let infer_ctx = InferCtx {
        self_do_fcalls: None,
        self_ret_ty: None,
        declared_ret_mask: None,
        sample_slots: Some(frame_slots),
        inline_depth_remaining: 2,
        inlining_stack: &loop_stack,
        prop_accesses: &prop_accesses,
        assoc_accesses: &assoc_accesses,
        inlined_methods: &inlined_methods_raw,
        inlined_do_fcalls: &inlined_do_fcalls,
        pending_funcs: &pending_funcs_raw,
        func_do_fcalls: &func_do_fcalls,
        pending_builtins: &pending_builtins_raw,
        builtin_do_fcalls: &builtin_do_fcalls,
        functions,
        builtin_fns,
    };
    infer_types_fixed_point(
        oa,
        &reachable,
        &mut slot_states,
        &infer_ctx,
        &mut resolved_funcs,
        &mut resolved_builtins,
    )?;

    // 6. Finalize inlined methods, helper functions, and Tier-4 builtin intrinsics.
    let mut inlined_methods = Vec::with_capacity(inlined_methods_raw.len());
    for raw in inlined_methods_raw {
        let mut arg_tys = Vec::with_capacity(raw.arg_ops.len());
        let mut typed_args = Vec::with_capacity(raw.arg_ops.len());
        for &(send_ip, operand) in &raw.arg_ops {
            let ty = operand_ty(oa, operand, &slot_states)?.as_scalar()?;
            arg_tys.push(ty);
            typed_args.push((send_ip, operand, ty));
        }
        inlined_methods.push(finalize_inlined_method(raw, typed_args, &arg_tys)?);
    }
    let mut inlined_funcs: Vec<InlinedFuncSite> = resolved_funcs.into_values().collect();
    inlined_funcs.sort_by_key(|s| s.do_fcall_ip);
    let mut builtin_intrinsics: Vec<BuiltinIntrinsicSite> =
        resolved_builtins.into_values().collect();
    builtin_intrinsics.sort_by_key(|s| s.do_fcall_ip);
    let uses_ns_builtins = builtin_intrinsics.iter().any(|b| b.is_ns)
        || inlined_funcs.iter().any(|f| f.plan.uses_ns_builtins);

    // 7. Build compact slot table.
    let mut slots = Vec::with_capacity(all_slots.len());
    let mut slot_index = HashMap::with_capacity(all_slots.len());
    let mut uses_objects = !prop_accesses.is_empty() || !inlined_methods.is_empty();
    for &s in &all_slots {
        let SlotState::Known(ty) = *slot_states.get(&s)? else {
            return None;
        };
        if matches!(ty, ValTy::Obj(_)) {
            uses_objects = true;
        }
        let idx = slots.len();
        slots.push((s, ty));
        slot_index.insert(s, idx);
    }

    let mut live_in_mask = 0u64;
    let mut written_mask = 0u64;
    let mut arr_write_mask = 0u64;
    let mut dense_arr_mask = 0u64;
    let mut writeback_mask = 0u64;
    for &(s, ty) in &slots {
        let idx = slot_index[&s];
        if live_in_slots.contains(&s) {
            live_in_mask |= 1u64 << idx;
        }
        if ty.is_writebackable() {
            writeback_mask |= 1u64 << idx;
            if write_slots.contains(&s) {
                written_mask |= 1u64 << idx;
            }
        }
        if matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr) {
            if arr_write_slots.contains(&s) {
                arr_write_mask |= 1u64 << idx;
            }
            if dense_arr_slots.contains(&s) {
                dense_arr_mask |= 1u64 << idx;
            }
        }
    }

    // 8. Definite-initialization dataflow.
    let (mut def_before, exit_masks) = compute_def_before(
        oa,
        header_ip,
        backedge_ip,
        &reachable,
        &cold_exits,
        &slot_index,
        live_in_mask,
    )?;
    for m in &mut def_before {
        *m &= writeback_mask;
    }
    let mut exits: Vec<(u32, u64)> = exit_masks
        .into_iter()
        .map(|(ip, m)| (ip, m & writeback_mask))
        .collect();
    exits.sort_by_key(|&(ip, _)| ip);

    let this_class_id = if uses_this {
        frame_this.map(|o| o.ce().id)
    } else {
        None
    };
    let mut class_ids = Vec::new();
    let this_class_slot = match this_class_id {
        Some(cid) => Some(intern_class_id(&mut class_ids, cid)?),
        None => None,
    };
    for &(_s, ty) in &slots {
        if let ValTy::Obj(cid) = ty {
            intern_class_id(&mut class_ids, cid)?;
        }
    }
    let mut prop_ips: Vec<usize> = prop_accesses.keys().copied().collect();
    prop_ips.sort_unstable();
    for ip in prop_ips {
        let acc = prop_accesses.get_mut(&ip)?;
        acc.class_slot = intern_class_id(&mut class_ids, acc.class_id)?;
    }
    inlined_methods.sort_by_key(|m| m.do_fcall_ip);
    for site in &mut inlined_methods {
        site.class_slot = intern_class_id(&mut class_ids, site.class_id)?;
        let mut mips: Vec<usize> = site.prop_accesses.keys().copied().collect();
        mips.sort_unstable();
        for mip in mips {
            let acc = site.prop_accesses.get_mut(&mip)?;
            acc.class_slot = intern_class_id(&mut class_ids, acc.class_id)?;
        }
    }

    let mut inlined_oas: Vec<Rc<OpArray>> = Vec::new();
    assign_inlined_lit_slots(&mut inlined_funcs, &mut inlined_oas)?;

    let (str_buf_slots, str_buf_index, total_str_bufs) =
        collect_str_buf_slots(oa, &reachable, &inlined_funcs)?;

    Some(LoopPlan {
        header_ip,
        backedge_ip,
        reachable,
        slots,
        slot_index,
        live_in_mask,
        written_mask,
        arr_write_mask,
        dense_arr_mask,
        fe_iters,
        fe_iter_index,
        str_buf_slots,
        str_buf_index,
        total_str_bufs,
        def_before,
        exits,
        prop_accesses,
        assoc_accesses,
        inlined_methods,
        inlined_funcs,
        inlined_oas,
        builtin_intrinsics,
        this_class_id,
        this_class_slot,
        class_ids,
        uses_objects,
        uses_ns_builtins,
    })
}

/// Analyze whether a PHP user function or instance method is eligible for
/// whole-function Cranelift JIT compilation.
#[allow(clippy::too_many_arguments)]
pub fn analyze_function(
    oa: &OpArray,
    func: &Func,
    this_obj: Option<&ZObj>,
    arg_tys: &[ValTy],
    arg_vals: &[Zval],
    allow_self_call: bool,
    functions: &FastHashMap<ZStr, Rc<Func>>,
    builtin_fns: &FastHashMap<Cow<'static, [u8]>, BuiltinFn>,
) -> Option<FuncPlan> {
    let stack = [oa as *const OpArray];
    analyze_function_impl(
        oa,
        func,
        this_obj,
        arg_tys,
        Some(arg_vals),
        allow_self_call,
        2,
        &stack,
        functions,
        builtin_fns,
    )
}

#[allow(clippy::too_many_arguments)]
fn analyze_function_impl(
    oa: &OpArray,
    func: &Func,
    this_obj: Option<&ZObj>,
    arg_tys: &[ValTy],
    arg_vals: Option<&[Zval]>,
    allow_self_call: bool,
    inline_depth_remaining: u8,
    inlining_stack: &[*const OpArray],
    functions: &FastHashMap<ZStr, Rc<Func>>,
    builtin_fns: &FastHashMap<Cow<'static, [u8]>, BuiltinFn>,
) -> Option<FuncPlan> {
    if oa.ops.is_empty() || oa.ops.len() > 512 {
        return None;
    }
    if oa.is_generator
        || !oa.auto_globals.is_empty()
        || !oa.statics.is_empty()
        || !oa.try_catch.is_empty()
    {
        return None;
    }
    if func.is_variadic()
        || func.returns_ref()
        || func.is_closure()
        || func.flags
            & (acc::DEPRECATED
                | acc::NODISCARD
                | acc::ABSTRACT
                | acc::CTOR
                | acc::CLOSURE
                | acc::HAS_HOOKS)
            != 0
    {
        return None;
    }
    if arg_tys.len() < func.required as usize
        || arg_tys.len() > func.params.len()
        || arg_tys.len() > 8
    {
        return None;
    }
    for (i, (p, &aty)) in func.params.iter().zip(arg_tys.iter()).enumerate() {
        if p.by_ref || p.variadic || p.promoted != 0 || matches!(aty, ValTy::FeIter(_)) {
            return None;
        }
        if let ValTy::Obj(cid) = aty {
            let vals = arg_vals?;
            let Some(Zval::Obj(obj)) = vals.get(i) else {
                return None;
            };
            if obj.ce().id != cid {
                return None;
            }
            if let Some(ty) = &p.ty
                && !param_type_accepts_obj(ty, obj, func.scope)
            {
                return None;
            }
        } else if let Some(ty) = &p.ty
            && !param_type_accepts_exact(ty, aty)
        {
            return None;
        }
    }
    // Validate omitted optional parameters have plain literal defaults (`RecvInit` Const).
    let mut default_param_tys: Vec<(u32, ValTy)> = Vec::new();
    for i in arg_tys.len()..func.params.len() {
        let p = &func.params[i];
        if p.by_ref || p.variadic || p.promoted != 0 {
            return None;
        }
        let Some(crate::constexpr::CExpr::Lit(def_v)) = &p.default else {
            return None;
        };
        let dty = match def_v {
            Zval::Str(_) => ValTy::Str,
            other => ValTy::Scalar(ScalarTy::from_zval(other)?),
        };
        if let Some(ty) = &p.ty
            && !param_type_accepts_exact(ty, dty)
        {
            return None;
        }
        default_param_tys.push((i as u32, dty));
    }

    let declared_ret_info = match &func.ret_type {
        None => None,
        Some(ty) => {
            if !ty.classes.is_empty()
                || ty.mask & (mask::NEVER | mask::STATIC | mask::ITERABLE) != 0
            {
                return None;
            }
            Some(ty.mask)
        }
    };

    let all_scalar_args = arg_tys.iter().all(|t| t.is_scalar());
    let self_lcname = if allow_self_call
        && this_obj.is_none()
        && all_scalar_args
        && func.scope.is_none()
        && !func.name.is_empty()
    {
        Some(func.name.to_ascii_lowercase())
    } else {
        None
    };

    // 1. Discover reachable ops from ip=0, pruning cold unsupported branches
    //    (e.g. `if ($bad) throw new ...`) into `STATUS_DEOPT` stubs.
    let mut cold_set = HashSet::<usize>::new();
    let mut reachable = Vec::<usize>::new();
    let mut matched_calls = None;
    for _pass in 0..4 {
        let mut visited = vec![false; oa.ops.len()];
        let mut queue = VecDeque::new();
        if cold_set.contains(&0) || !is_func_op_supported(oa, 0, &oa.ops[0]) {
            return None;
        }
        visited[0] = true;
        queue.push_back(0usize);

        while let Some(ip) = queue.pop_front() {
            let op = &oa.ops[ip];
            for next in successors(ip, op) {
                if next < oa.ops.len() && !visited[next] && !cold_set.contains(&next) {
                    let next_op = &oa.ops[next];
                    if is_func_op_supported(oa, next, next_op) {
                        visited[next] = true;
                        queue.push_back(next);
                    } else if next != 0 && next_op.code != Opcode::OpData {
                        cold_set.insert(next);
                    } else {
                        return None;
                    }
                }
            }
        }

        reachable = (0..oa.ops.len()).filter(|&i| visited[i]).collect();
        // Verify every omitted default parameter has a Const `RecvInit`.
        for &(pslot, _) in &default_param_tys {
            let ok = reachable.iter().any(|&ip| {
                let op = &oa.ops[ip];
                op.code == Opcode::RecvInit
                    && op.result == Operand::Cv(pslot)
                    && matches!(op.op2, Operand::Const(_))
            });
            if !ok {
                return None;
            }
        }
        match match_func_calls(
            oa,
            &reachable,
            self_lcname.as_deref(),
            arg_tys.len(),
            inline_depth_remaining > 0,
            inlining_stack,
            functions,
            builtin_fns,
        ) {
            Ok(m) => {
                matched_calls = Some(m);
                break;
            }
            Err(Some(bad_init_ip)) if bad_init_ip != 0 && !cold_set.contains(&bad_init_ip) => {
                cold_set.insert(bad_init_ip);
            }
            Err(_) => return None,
        }
    }
    let (self_calls, pending_funcs_raw, pending_builtins_raw) = matched_calls?;
    // Disallow mixing self-recursion with external inlining or cold deopts.
    if !self_calls.is_empty() && (!pending_funcs_raw.is_empty() || !cold_set.is_empty()) {
        return None;
    }
    // Keep only cold targets actually entered from `reachable`, and ensure no cold target
    // lands inside a matched call span.
    let mut active_cold = HashSet::<usize>::new();
    for &ip in &reachable {
        for next in successors(ip, &oa.ops[ip]) {
            if cold_set.contains(&next) {
                active_cold.insert(next);
            }
        }
    }
    for &cip in &active_cold {
        let in_span = self_calls
            .iter()
            .map(|s| (s.init_ip, s.do_fcall_ip))
            .chain(pending_funcs_raw.iter().map(|s| (s.init_ip, s.do_fcall_ip)))
            .chain(
                pending_builtins_raw
                    .iter()
                    .map(|s| (s.init_ip, s.do_fcall_ip)),
            )
            .any(|(a, b)| cip > a && cip <= b);
        if in_span {
            return None;
        }
    }
    let mut cold_deopts: Vec<usize> = active_cold.iter().copied().collect();
    cold_deopts.sort_unstable();
    // Require at least one compiled `Return` so the function has a native hot path.
    if !reachable
        .iter()
        .any(|&ip| oa.ops[ip].code == Opcode::Return)
    {
        return None;
    }

    let self_do_fcalls: HashSet<usize> = self_calls.iter().map(|c| c.do_fcall_ip).collect();
    let func_do_fcalls: HashMap<usize, usize> = pending_funcs_raw
        .iter()
        .enumerate()
        .map(|(idx, f)| (f.do_fcall_ip, idx))
        .collect();
    let builtin_do_fcalls: HashMap<usize, usize> = pending_builtins_raw
        .iter()
        .enumerate()
        .map(|(idx, b)| (b.do_fcall_ip, idx))
        .collect();
    for &ip in &reachable {
        if oa.ops[ip].code == Opcode::DoFcall
            && !self_do_fcalls.contains(&ip)
            && !func_do_fcalls.contains_key(&ip)
            && !builtin_do_fcalls.contains_key(&ip)
        {
            return None;
        }
    }

    // 3. Collect all touched slots, direct object property accesses, and packed foreach iterators.
    let mut all_slots_set = HashSet::<u32>::new();
    let mut write_slots = HashSet::<u32>::new();
    let mut arr_write_slots = HashSet::<u32>::new();
    let mut dense_arr_slots = HashSet::<u32>::new();
    let mut prop_accesses = HashMap::<usize, PropAccess>::new();
    let mut assoc_accesses = HashMap::<usize, AssocAccess>::new();
    let mut fe_iters: Vec<CompiledFeIter> = Vec::new();
    let mut fe_iter_index: HashMap<u32, usize> = HashMap::new();

    for i in 0..arg_tys.len() {
        all_slots_set.insert(i as u32);
    }
    for &ip in &reachable {
        let op = &oa.ops[ip];
        collect_op_reads(oa, ip, op, &mut all_slots_set);
        collect_op_writes(op, &mut all_slots_set);
        collect_op_writes(op, &mut write_slots);
        match op.code {
            Opcode::FetchDimR => {
                if let (Operand::Cv(arr_slot), Operand::Const(lit_c)) = (op.op1, op.op2)
                    && let Some(Zval::Str(key_str)) = oa.literals.get(lit_c as usize)
                    && let Some(vals) = arg_vals
                    && let Some(Zval::Arr(arr)) = vals.get(arr_slot as usize)
                    && !arr.is_packed()
                {
                    let acc = resolve_assoc_access(arr, lit_c, key_str.as_bytes(), false)?;
                    assoc_accesses.insert(ip, acc);
                }
            }
            Opcode::PathDim => {
                if ip >= 1
                    && let Operand::Cv(arr_slot) = oa.ops[ip - 1].op1
                    && let Operand::Const(lit_c) = op.op2
                    && let Some(Zval::Str(key_str)) = oa.literals.get(lit_c as usize)
                    && let Some(vals) = arg_vals
                    && let Some(Zval::Arr(arr)) = vals.get(arr_slot as usize)
                    && !arr.is_packed()
                {
                    let acc = resolve_assoc_access(arr, lit_c, key_str.as_bytes(), false)?;
                    assoc_accesses.insert(ip, acc);
                }
            }
            Opcode::IssetIsEmptyDimObj => {
                let (Operand::Cv(arr_slot), Operand::Const(lit_c)) = (op.op1, op.op2) else {
                    return None;
                };
                if (op.ext & 1) != 0 {
                    return None;
                }
                let Some(Zval::Str(key_str)) = oa.literals.get(lit_c as usize) else {
                    return None;
                };
                if crate::array::numeric_key(key_str.as_bytes()).is_some() {
                    return None;
                }
                let Some(vals) = arg_vals else {
                    return None;
                };
                let Some(Zval::Arr(arr)) = vals.get(arr_slot as usize) else {
                    return None;
                };
                if arr.is_packed() {
                    return None;
                }
                assoc_accesses.insert(
                    ip,
                    AssocAccess {
                        lit_idx: lit_c,
                        key_hash: crate::array::ZArray::jit_hash_bytes(key_str.as_bytes()),
                        ty: ValTy::Scalar(ScalarTy::Bool),
                    },
                );
            }
            Opcode::AssignDim | Opcode::AssignDimOp => {
                if let Operand::Cv(s) = op.op1 {
                    arr_write_slots.insert(s);
                    if let Operand::Const(lit_c) = op.op2
                        && let Some(Zval::Str(key_str)) = oa.literals.get(lit_c as usize)
                        && let Some(vals) = arg_vals
                        && let Some(Zval::Arr(arr)) = vals.get(s as usize)
                        && !arr.is_packed()
                    {
                        let acc = resolve_assoc_access(arr, lit_c, key_str.as_bytes(), true)?;
                        assoc_accesses.insert(ip, acc);
                    }
                } else {
                    return None;
                }
            }
            Opcode::FeResetR => {
                let (Operand::Cv(arr_slot), Operand::Tmp(iter_slot)) = (op.op1, op.result) else {
                    return None;
                };
                if (arr_slot as usize) >= arg_tys.len() {
                    return None;
                }
                let ValTy::PackedArr(elem_ty) = arg_tys[arr_slot as usize] else {
                    return None;
                };
                dense_arr_slots.insert(arr_slot);
                if !fe_iter_index.contains_key(&iter_slot) {
                    if fe_iters.len() >= MAX_JIT_ITERS {
                        return None;
                    }
                    let idx = fe_iters.len();
                    fe_iters.push(CompiledFeIter {
                        iter_tmp_slot: iter_slot,
                        arr_php_slot: Some(arr_slot),
                        elem_ty,
                    });
                    fe_iter_index.insert(iter_slot, idx);
                }
            }
            Opcode::FeFetchR | Opcode::FeFree => {
                let Operand::Tmp(iter_slot) = op.op1 else {
                    return None;
                };
                if !fe_iter_index.contains_key(&iter_slot) {
                    return None;
                }
            }
            Opcode::PathObj => {
                let Operand::Const(name_c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(prop_name)) = oa.literals.get(name_c as usize) else {
                    return None;
                };
                let begin = oa.ops.get(ip.checked_sub(1)?)?;
                let obj = match begin.op1 {
                    Operand::Unused if begin.ext == path_base::THIS => this_obj?,
                    Operand::Cv(obj_slot) if begin.ext == path_base::VAR => {
                        let vals = arg_vals?;
                        let Some(Zval::Obj(obj)) = vals.get(obj_slot as usize) else {
                            return None;
                        };
                        obj
                    }
                    _ => return None,
                };
                let access = resolve_prop_access(obj, prop_name.as_bytes(), func.scope, false)?;
                prop_accesses.insert(ip, access);
            }
            Opcode::FetchObjR
            | Opcode::AssignObj
            | Opcode::AssignObjOp
            | Opcode::PreIncObj
            | Opcode::PostIncObj
            | Opcode::PreDecObj
            | Opcode::PostDecObj => {
                let Operand::Const(name_c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(prop_name)) = oa.literals.get(name_c as usize) else {
                    return None;
                };
                let obj = match op.op1 {
                    Operand::Unused => this_obj?,
                    Operand::Cv(obj_slot) => {
                        let vals = arg_vals?;
                        let Some(Zval::Obj(obj)) = vals.get(obj_slot as usize) else {
                            return None;
                        };
                        obj
                    }
                    _ => return None,
                };
                let is_write = op.code != Opcode::FetchObjR;
                let access = resolve_prop_access(obj, prop_name.as_bytes(), func.scope, is_write)?;
                prop_accesses.insert(ip, access);
            }
            _ => {}
        }
    }
    for s in &dense_arr_slots {
        if arr_write_slots.contains(s) {
            return None;
        }
    }
    // Disallow overwriting an array parameter slot via Assign.
    for (i, &aty) in arg_tys.iter().enumerate() {
        if !aty.is_writebackable() && write_slots.contains(&(i as u32)) {
            let non_recv_write = reachable.iter().any(|&ip| {
                let op = &oa.ops[ip];
                !matches!(op.code, Opcode::Recv | Opcode::RecvInit)
                    && matches!(op.op1, Operand::Cv(s) if s == i as u32 && matches!(op.code, Opcode::Assign | Opcode::AssignOp))
            });
            if non_recv_write {
                return None;
            }
        }
    }

    let mut all_slots: Vec<u32> = all_slots_set.into_iter().collect();
    all_slots.sort_unstable();
    if all_slots.len() > MAX_JIT_SLOTS {
        return None;
    }

    // 4. Expected return type for recursive self-calls.
    let expected_self_ret = if !self_calls.is_empty() {
        let scalar_args: Vec<ScalarTy> = arg_tys.iter().filter_map(|t| t.as_scalar()).collect();
        infer_recursive_ret_ty(oa, &reachable, &scalar_args, declared_ret_info)?
    } else {
        None
    };

    // 5. Seed parameter slots and run fixed-point type inference.
    let mut slot_states: HashMap<u32, SlotState> = HashMap::new();
    for &s in &all_slots {
        slot_states.insert(s, SlotState::Uninit);
    }
    for (i, &ty) in arg_tys.iter().enumerate() {
        slot_states.insert(i as u32, SlotState::Known(ty));
    }
    for &(pslot, dty) in &default_param_tys {
        slot_states.insert(pslot, SlotState::Known(dty));
    }

    let empty_inlined_do = HashMap::new();
    let mut resolved_funcs: HashMap<usize, InlinedFuncSite> = HashMap::new();
    let mut resolved_builtins: HashMap<usize, BuiltinIntrinsicSite> = HashMap::new();
    let infer_ctx = InferCtx {
        self_do_fcalls: Some(&self_do_fcalls),
        self_ret_ty: expected_self_ret,
        declared_ret_mask: declared_ret_info,
        sample_slots: arg_vals,
        inline_depth_remaining,
        inlining_stack,
        prop_accesses: &prop_accesses,
        assoc_accesses: &assoc_accesses,
        inlined_methods: &[],
        inlined_do_fcalls: &empty_inlined_do,
        pending_funcs: &pending_funcs_raw,
        func_do_fcalls: &func_do_fcalls,
        pending_builtins: &pending_builtins_raw,
        builtin_do_fcalls: &builtin_do_fcalls,
        functions,
        builtin_fns,
    };
    infer_types_fixed_point(
        oa,
        &reachable,
        &mut slot_states,
        &infer_ctx,
        &mut resolved_funcs,
        &mut resolved_builtins,
    )?;

    // 6. Verify all self-call arguments match `arg_tys`.
    let mut typed_self_calls = Vec::with_capacity(self_calls.len());
    for mut sc in self_calls {
        for (idx, (_send_ip, operand, ty_slot)) in sc.arg_ops.iter_mut().enumerate() {
            let inferred = operand_ty(oa, *operand, &slot_states)?;
            if inferred != arg_tys[idx] {
                return None;
            }
            *ty_slot = inferred.as_scalar()?;
        }
        typed_self_calls.push(sc);
    }
    let mut inlined_funcs: Vec<InlinedFuncSite> = resolved_funcs.into_values().collect();
    inlined_funcs.sort_by_key(|s| s.do_fcall_ip);
    let mut builtin_intrinsics: Vec<BuiltinIntrinsicSite> =
        resolved_builtins.into_values().collect();
    builtin_intrinsics.sort_by_key(|s| s.do_fcall_ip);
    let uses_ns_builtins = builtin_intrinsics.iter().any(|b| b.is_ns)
        || inlined_funcs.iter().any(|f| f.plan.uses_ns_builtins);

    // 7. Determine concrete function return type (scalar, string, or void).
    let mut ret_ty: Option<Option<ValTy>> = None;
    let mut ret_widen_float = false;
    for &ip in &reachable {
        let op = &oa.ops[ip];
        if op.code == Opcode::Return {
            let r = if op.op1.is_unused()
                || matches!(op.op1, Operand::Const(c) if matches!(oa.literals.get(c as usize), Some(Zval::Null)))
            {
                if declared_ret_info.is_some_and(|m| m & mask::VOID != 0) {
                    None
                } else {
                    return None;
                }
            } else {
                let vt = operand_ty(oa, op.op1, &slot_states)?;
                match vt {
                    ValTy::Scalar(mut t) => {
                        if let Some(m) = declared_ret_info {
                            if m & mask::DOUBLE != 0 && m & mask::LONG == 0 && t == ScalarTy::Int {
                                t = ScalarTy::Float;
                                ret_widen_float = true;
                            } else if !ret_mask_accepts(m, t) {
                                return None;
                            }
                        }
                        Some(ValTy::Scalar(t))
                    }
                    ValTy::Str => {
                        if let Some(m) = declared_ret_info
                            && (m & (mask::STRING | mask::MIXED)) == 0
                        {
                            return None;
                        }
                        Some(ValTy::Str)
                    }
                    _ => return None,
                }
            };
            match ret_ty {
                None => ret_ty = Some(r),
                Some(prev) if prev == r => {}
                _ => return None,
            }
        }
    }
    let ret_ty = ret_ty?;
    let mut inlined_oas: Vec<Rc<OpArray>> = Vec::new();
    assign_inlined_lit_slots(&mut inlined_funcs, &mut inlined_oas)?;
    let (str_buf_slots, str_buf_index, total_str_bufs) =
        collect_str_buf_slots(oa, &reachable, &inlined_funcs)?;
    if !typed_self_calls.is_empty()
        && (ret_ty != expected_self_ret.map(ValTy::Scalar) || total_str_bufs != 0)
    {
        return None;
    }

    // 8. Build compact slot table.
    let mut slots = Vec::with_capacity(all_slots.len());
    let mut slot_index = HashMap::with_capacity(all_slots.len());
    let mut arr_write_mask = 0u64;
    let mut dense_arr_mask = 0u64;
    let mut writeback_mask = 0u64;
    for &s in &all_slots {
        let SlotState::Known(ty) = *slot_states.get(&s)? else {
            return None;
        };
        let idx = slots.len();
        slots.push((s, ty));
        slot_index.insert(s, idx);
        if ty.is_writebackable() {
            writeback_mask |= 1u64 << idx;
        }
        if matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr) {
            if arr_write_slots.contains(&s) {
                arr_write_mask |= 1u64 << idx;
            }
            if dense_arr_slots.contains(&s) {
                dense_arr_mask |= 1u64 << idx;
            }
        }
    }

    let mut entry_mask = 0u64;
    for i in 0..arg_tys.len() {
        if let Some(&idx) = slot_index.get(&(i as u32)) {
            entry_mask |= 1u64 << idx;
        }
    }
    let empty_cold = HashSet::new();
    let (mut def_before, _) = compute_def_before(
        oa,
        0,
        oa.ops.len() - 1,
        &reachable,
        &empty_cold,
        &slot_index,
        entry_mask,
    )?;
    for m in &mut def_before {
        *m &= writeback_mask;
    }

    let uses_objects = this_obj.is_some()
        || !prop_accesses.is_empty()
        || arg_tys.iter().any(|t| matches!(t, ValTy::Obj(_)));
    let this_class_id = this_obj.map(|o| o.ce().id);
    let mut class_ids = Vec::new();
    let this_class_slot = match this_class_id {
        Some(cid) => Some(intern_class_id(&mut class_ids, cid)?),
        None => None,
    };
    for &ty in arg_tys {
        if let ValTy::Obj(cid) = ty {
            intern_class_id(&mut class_ids, cid)?;
        }
    }
    let mut prop_ips: Vec<usize> = prop_accesses.keys().copied().collect();
    prop_ips.sort_unstable();
    for ip in prop_ips {
        let acc = prop_accesses.get_mut(&ip)?;
        acc.class_slot = intern_class_id(&mut class_ids, acc.class_id)?;
    }

    Some(FuncPlan {
        param_tys: arg_tys.to_vec(),
        ret_ty,
        ret_widen_float,
        reachable,
        cold_deopts,
        slots,
        slot_index,
        arr_write_mask,
        dense_arr_mask,
        fe_iters,
        fe_iter_index,
        str_buf_slots,
        str_buf_index,
        total_str_bufs,
        def_before,
        prop_accesses,
        assoc_accesses,
        self_calls: typed_self_calls,
        inlined_funcs,
        inlined_oas,
        builtin_intrinsics,
        this_class_id,
        this_class_slot,
        class_ids,
        uses_objects,
        uses_ns_builtins,
    })
}

// ---- Call sequence matchers (methods, self-calls, and external pure-scalar helpers) ------------

struct RawInlinedMethod {
    init_ip: usize,
    do_fcall_ip: usize,
    obj_op: Operand,
    obj: ZObj,
    method: Rc<Func>,
    m_oa: Rc<OpArray>,
    arg_ops: Vec<(usize, Operand)>,
    declared_ret_ty: Option<ScalarTy>,
}

struct PendingFuncCall {
    init_ip: usize,
    do_fcall_ip: usize,
    callee: Rc<Func>,
    callee_oa: Rc<OpArray>,
    arg_ops: Vec<(usize, Operand)>,
}

struct PendingBuiltinCall {
    init_ip: usize,
    do_fcall_ip: usize,
    kind: BuiltinIntrinsicKind,
    is_ns: bool,
    arg_ops: Vec<(usize, BuiltinArg)>,
}

fn match_path_arg(oa: &OpArray, send_ip: usize) -> Option<BuiltinArg> {
    if send_ip < 2 {
        return None;
    }
    let begin = &oa.ops[send_ip - 2];
    let mid = &oa.ops[send_ip - 1];
    if begin.code != Opcode::PathBegin || mid.op1 != Operand::Path {
        return None;
    }
    if begin.ext == path_base::VAR
        && let Operand::Cv(arr_slot) = begin.op1
        && mid.code == Opcode::PathDim
    {
        return Some(BuiltinArg::Dim {
            begin_ip: send_ip - 2,
            dim_ip: send_ip - 1,
            arr_slot,
            key_op: mid.op2,
        });
    }
    if mid.code == Opcode::PathObj
        && matches!(mid.op2, Operand::Const(_))
        && ((begin.ext == path_base::THIS && begin.op1 == Operand::Unused)
            || (begin.ext == path_base::VAR && matches!(begin.op1, Operand::Cv(_))))
    {
        return Some(BuiltinArg::Prop {
            begin_ip: send_ip - 2,
            prop_ip: send_ip - 1,
            obj_op: begin.op1,
        });
    }
    None
}

fn check_inlineable_helper(callee: &Func) -> Option<Rc<OpArray>> {
    if callee.scope.is_some()
        || callee.is_variadic()
        || callee.returns_ref()
        || callee.is_closure()
        || callee.flags
            & (acc::DEPRECATED
                | acc::NODISCARD
                | acc::ABSTRACT
                | acc::CTOR
                | acc::CLOSURE
                | acc::HAS_HOOKS)
            != 0
    {
        return None;
    }
    let FuncBody::User(c_oa) = &callee.body else {
        return None;
    };
    if c_oa.ops.is_empty()
        || c_oa.ops.len() > MAX_INLINE_FUNC_OPS
        || c_oa.is_generator
        || !c_oa.auto_globals.is_empty()
        || !c_oa.statics.is_empty()
        || !c_oa.try_catch.is_empty()
        || oa_has_backedge(c_oa)
    {
        return None;
    }
    Some(c_oa.clone())
}

fn match_loop_calls(
    oa: &OpArray,
    reachable: &[usize],
    frame_slots: &[Zval],
    frame_scope: Option<ClassId>,
    functions: &FastHashMap<ZStr, Rc<Func>>,
    builtin_fns: &FastHashMap<Cow<'static, [u8]>, BuiltinFn>,
) -> Option<(
    Vec<RawInlinedMethod>,
    Vec<PendingFuncCall>,
    Vec<PendingBuiltinCall>,
)> {
    let mut method_sites = Vec::new();
    let mut func_sites = Vec::new();
    let mut builtin_sites = Vec::new();
    let has_call = reachable.iter().any(|&ip| {
        matches!(
            oa.ops[ip].code,
            Opcode::InitMethodCall
                | Opcode::InitFcallByName
                | Opcode::InitNsFcallByName
                | Opcode::SendVal
                | Opcode::SendVar
                | Opcode::SendVarEx
                | Opcode::DoFcall
        )
    });
    if !has_call {
        return Some((method_sites, func_sites, builtin_sites));
    }

    enum PendingKind {
        Method {
            obj_op: Operand,
            obj: ZObj,
            method: Rc<Func>,
            m_oa: Rc<OpArray>,
            declared_ret_ty: Option<ScalarTy>,
        },
        Helper {
            callee: Rc<Func>,
            callee_oa: Rc<OpArray>,
        },
        Builtin {
            lcname: Vec<u8>,
            is_ns: bool,
        },
    }
    struct Pending {
        init_ip: usize,
        kind: PendingKind,
        args: Vec<(usize, BuiltinArg)>,
    }

    let mut stack: Vec<Pending> = Vec::new();
    for &ip in reachable {
        let op = &oa.ops[ip];
        match op.code {
            Opcode::InitMethodCall => {
                let Operand::Cv(obj_slot) = op.op1 else {
                    return None;
                };
                let Operand::Const(name_c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(mname)) = oa.literals.get(name_c as usize) else {
                    return None;
                };
                let Some(Zval::Obj(obj)) = frame_slots.get(obj_slot as usize) else {
                    return None;
                };
                if (obj.flags() & OBJ_UNSAFE_FLAGS) != 0 {
                    return None;
                }
                let lc = mname.to_ascii_lowercase();
                let method = obj.ce().methods.get(&lc)?.clone();
                if method.flags
                    & (acc::STATIC
                        | acc::ABSTRACT
                        | acc::VARIADIC
                        | acc::RETURN_REFERENCE
                        | acc::DEPRECATED
                        | acc::NODISCARD
                        | acc::CTOR
                        | acc::CLOSURE
                        | acc::HAS_HOOKS)
                    != 0
                {
                    return None;
                }
                if method.visibility() != acc::PUBLIC && frame_scope != method.scope {
                    return None;
                }
                let m_oa = match &method.body {
                    FuncBody::User(o) => o.clone(),
                    _ => return None,
                };
                if m_oa.ops.is_empty()
                    || m_oa.ops.len() > 32
                    || m_oa.is_generator
                    || !m_oa.try_catch.is_empty()
                    || !m_oa.auto_globals.is_empty()
                    || !m_oa.statics.is_empty()
                {
                    return None;
                }
                let declared_ret_ty = match &method.ret_type {
                    None => None,
                    Some(ty) => {
                        if !ty.classes.is_empty() {
                            return None;
                        }
                        if ty.mask == mask::VOID {
                            None
                        } else if ty.mask == mask::LONG {
                            Some(ScalarTy::Int)
                        } else if ty.mask == mask::DOUBLE {
                            Some(ScalarTy::Float)
                        } else if ty.mask == mask::BOOL {
                            Some(ScalarTy::Bool)
                        } else {
                            return None;
                        }
                    }
                };
                stack.push(Pending {
                    init_ip: ip,
                    kind: PendingKind::Method {
                        obj_op: op.op1,
                        obj: obj.clone(),
                        method,
                        m_oa,
                        declared_ret_ty,
                    },
                    args: Vec::new(),
                });
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                if let Some(callee) = resolve_named_func(oa, op, functions)
                    && matches!(callee.body, FuncBody::User(_))
                {
                    let callee_oa = check_inlineable_helper(&callee)?;
                    stack.push(Pending {
                        init_ip: ip,
                        kind: PendingKind::Helper { callee, callee_oa },
                        args: Vec::new(),
                    });
                } else if let Some((lcname, is_ns)) =
                    resolve_builtin_name(oa, op, functions, builtin_fns)
                {
                    stack.push(Pending {
                        init_ip: ip,
                        kind: PendingKind::Builtin { lcname, is_ns },
                        args: Vec::new(),
                    });
                } else {
                    return None;
                }
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                if !op.op2.is_unused() {
                    return None;
                }
                let top = stack.last_mut()?;
                let arg = if op.op1 == Operand::Path {
                    if !matches!(top.kind, PendingKind::Builtin { .. }) {
                        return None;
                    }
                    match_path_arg(oa, ip)?
                } else {
                    BuiltinArg::Direct(op.op1)
                };
                top.args.push((ip, arg));
            }
            Opcode::DoFcall => {
                let p = stack.pop()?;
                match p.kind {
                    PendingKind::Method {
                        obj_op,
                        obj,
                        method,
                        m_oa,
                        declared_ret_ty,
                    } => {
                        if p.args.len() != method.params.len() {
                            return None;
                        }
                        if declared_ret_ty.is_none() && !op.result.is_unused() {
                            return None;
                        }
                        let mut direct_args = Vec::with_capacity(p.args.len());
                        for (sip, a) in p.args {
                            let BuiltinArg::Direct(opnd) = a else {
                                return None;
                            };
                            direct_args.push((sip, opnd));
                        }
                        method_sites.push(RawInlinedMethod {
                            init_ip: p.init_ip,
                            do_fcall_ip: ip,
                            obj_op,
                            obj,
                            method,
                            m_oa,
                            arg_ops: direct_args,
                            declared_ret_ty,
                        });
                    }
                    PendingKind::Helper { callee, callee_oa } => {
                        if p.args.len() != callee.params.len() {
                            return None;
                        }
                        let mut direct_args = Vec::with_capacity(p.args.len());
                        for (sip, a) in p.args {
                            let BuiltinArg::Direct(opnd) = a else {
                                return None;
                            };
                            direct_args.push((sip, opnd));
                        }
                        func_sites.push(PendingFuncCall {
                            init_ip: p.init_ip,
                            do_fcall_ip: ip,
                            callee,
                            callee_oa,
                            arg_ops: direct_args,
                        });
                    }
                    PendingKind::Builtin { lcname, is_ns } => {
                        let kind =
                            BuiltinIntrinsicKind::from_name_and_arity(&lcname, p.args.len())?;
                        builtin_sites.push(PendingBuiltinCall {
                            init_ip: p.init_ip,
                            do_fcall_ip: ip,
                            kind,
                            is_ns,
                            arg_ops: p.args,
                        });
                    }
                }
            }
            Opcode::Jmp | Opcode::JmpZ | Opcode::JmpNz | Opcode::JmpZEx | Opcode::JmpNzEx => {
                if !stack.is_empty() {
                    return None;
                }
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return None;
    }

    verify_no_interior_jumps(
        oa,
        reachable,
        method_sites
            .iter()
            .map(|s| (s.init_ip, s.do_fcall_ip))
            .chain(func_sites.iter().map(|s| (s.init_ip, s.do_fcall_ip)))
            .chain(builtin_sites.iter().map(|s| (s.init_ip, s.do_fcall_ip))),
    )?;
    Some((method_sites, func_sites, builtin_sites))
}

fn match_func_calls(
    oa: &OpArray,
    reachable: &[usize],
    self_lcname: Option<&[u8]>,
    expected_self_arity: usize,
    allow_callee_inlining: bool,
    inlining_stack: &[*const OpArray],
    functions: &FastHashMap<ZStr, Rc<Func>>,
    builtin_fns: &FastHashMap<Cow<'static, [u8]>, BuiltinFn>,
) -> Result<
    (
        Vec<SelfCallSite>,
        Vec<PendingFuncCall>,
        Vec<PendingBuiltinCall>,
    ),
    Option<usize>,
> {
    let mut self_sites = Vec::new();
    let mut helper_sites = Vec::new();
    let mut builtin_sites = Vec::new();

    let has_any_call = reachable.iter().any(|&ip| {
        matches!(
            oa.ops[ip].code,
            Opcode::InitFcallByName
                | Opcode::InitNsFcallByName
                | Opcode::SendVal
                | Opcode::SendVar
                | Opcode::SendVarEx
                | Opcode::DoFcall
        )
    });
    if !has_any_call {
        return Ok((self_sites, helper_sites, builtin_sites));
    }

    enum PendingKind {
        SelfCall,
        Helper {
            callee: Rc<Func>,
            callee_oa: Rc<OpArray>,
        },
        Builtin {
            lcname: Vec<u8>,
            is_ns: bool,
        },
    }
    struct Pending {
        init_ip: usize,
        kind: PendingKind,
        args: Vec<(usize, BuiltinArg)>,
    }

    let mut stack: Vec<Pending> = Vec::new();
    for &ip in reachable {
        let op = &oa.ops[ip];
        match op.code {
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                let Operand::Const(c) = op.op2 else {
                    return Err(Some(ip));
                };
                let is_self = self_lcname.is_some_and(|sname| {
                    matches!(oa.literals.get(c as usize), Some(Zval::Str(s)) if s.as_bytes().eq_ignore_ascii_case(sname))
                });
                if is_self {
                    stack.push(Pending {
                        init_ip: ip,
                        kind: PendingKind::SelfCall,
                        args: Vec::new(),
                    });
                } else if let Some((lcname, is_ns)) =
                    resolve_builtin_name(oa, op, functions, builtin_fns)
                {
                    stack.push(Pending {
                        init_ip: ip,
                        kind: PendingKind::Builtin { lcname, is_ns },
                        args: Vec::new(),
                    });
                } else if allow_callee_inlining {
                    let Some(callee) = resolve_named_func(oa, op, functions) else {
                        return Err(Some(ip));
                    };
                    // Guard against direct or mutual recursion along the active inlining chain.
                    if let FuncBody::User(c_oa) = &callee.body
                        && inlining_stack.contains(&(&**c_oa as *const OpArray))
                    {
                        return Err(Some(ip));
                    }
                    let Some(callee_oa) = check_inlineable_helper(&callee) else {
                        return Err(Some(ip));
                    };
                    stack.push(Pending {
                        init_ip: ip,
                        kind: PendingKind::Helper { callee, callee_oa },
                        args: Vec::new(),
                    });
                } else {
                    return Err(Some(ip));
                }
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                if !op.op2.is_unused() {
                    return Err(stack.last().map(|p| p.init_ip));
                }
                let Some(top) = stack.last_mut() else {
                    return Err(None);
                };
                let arg = if op.op1 == Operand::Path {
                    if !matches!(top.kind, PendingKind::Builtin { .. }) {
                        return Err(Some(top.init_ip));
                    }
                    let Some(a) = match_path_arg(oa, ip) else {
                        return Err(Some(top.init_ip));
                    };
                    a
                } else {
                    BuiltinArg::Direct(op.op1)
                };
                top.args.push((ip, arg));
            }
            Opcode::DoFcall => {
                let Some(p) = stack.pop() else {
                    return Err(None);
                };
                match p.kind {
                    PendingKind::SelfCall => {
                        if p.args.len() != expected_self_arity {
                            return Err(Some(p.init_ip));
                        }
                        let mut direct_args = Vec::with_capacity(p.args.len());
                        for (sip, a) in p.args {
                            let BuiltinArg::Direct(opnd) = a else {
                                return Err(Some(p.init_ip));
                            };
                            direct_args.push((sip, opnd, ScalarTy::Int));
                        }
                        self_sites.push(SelfCallSite {
                            init_ip: p.init_ip,
                            do_fcall_ip: ip,
                            arg_ops: direct_args,
                        });
                    }
                    PendingKind::Helper { callee, callee_oa } => {
                        if p.args.len() != callee.params.len() {
                            return Err(Some(p.init_ip));
                        }
                        let mut direct_args = Vec::with_capacity(p.args.len());
                        for (sip, a) in p.args {
                            let BuiltinArg::Direct(opnd) = a else {
                                return Err(Some(p.init_ip));
                            };
                            direct_args.push((sip, opnd));
                        }
                        helper_sites.push(PendingFuncCall {
                            init_ip: p.init_ip,
                            do_fcall_ip: ip,
                            callee,
                            callee_oa,
                            arg_ops: direct_args,
                        });
                    }
                    PendingKind::Builtin { lcname, is_ns } => {
                        let Some(kind) =
                            BuiltinIntrinsicKind::from_name_and_arity(&lcname, p.args.len())
                        else {
                            return Err(Some(p.init_ip));
                        };
                        builtin_sites.push(PendingBuiltinCall {
                            init_ip: p.init_ip,
                            do_fcall_ip: ip,
                            kind,
                            is_ns,
                            arg_ops: p.args,
                        });
                    }
                }
            }
            Opcode::Jmp
            | Opcode::JmpZ
            | Opcode::JmpNz
            | Opcode::JmpZEx
            | Opcode::JmpNzEx
            | Opcode::Return => {
                if !stack.is_empty() {
                    return Err(None);
                }
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(None);
    }

    if verify_no_interior_jumps(
        oa,
        reachable,
        self_sites
            .iter()
            .map(|s| (s.init_ip, s.do_fcall_ip))
            .chain(helper_sites.iter().map(|s| (s.init_ip, s.do_fcall_ip)))
            .chain(builtin_sites.iter().map(|s| (s.init_ip, s.do_fcall_ip))),
    )
    .is_none()
    {
        return Err(None);
    }
    Ok((self_sites, helper_sites, builtin_sites))
}

fn verify_no_interior_jumps(
    oa: &OpArray,
    reachable: &[usize],
    spans: impl Iterator<Item = (usize, usize)>,
) -> Option<()> {
    let reachable_set: HashSet<usize> = reachable.iter().copied().collect();
    let mut jump_targets = HashSet::<usize>::new();
    for &ip in reachable {
        let op = &oa.ops[ip];
        if matches!(
            op.code,
            Opcode::Jmp
                | Opcode::JmpZ
                | Opcode::JmpNz
                | Opcode::JmpZEx
                | Opcode::JmpNzEx
                | Opcode::FeResetR
                | Opcode::FeFetchR
        ) {
            let t = op.jmp as usize;
            if reachable_set.contains(&t) {
                jump_targets.insert(t);
            }
        }
    }
    for (init_ip, do_ip) in spans {
        for mid in (init_ip + 1)..=do_ip {
            if jump_targets.contains(&mid) {
                return None;
            }
        }
    }
    Some(())
}

fn finalize_inlined_method(
    raw: RawInlinedMethod,
    typed_args: Vec<(usize, Operand, ScalarTy)>,
    arg_tys: &[ScalarTy],
) -> Option<InlinedMethodSite> {
    let m_oa = &raw.m_oa;
    let method = &raw.method;
    let scope = method.scope;

    for (p, &aty) in method.params.iter().zip(arg_tys.iter()) {
        if p.by_ref || p.variadic || p.promoted != 0 {
            return None;
        }
        if let Some(ty) = &p.ty
            && !param_type_accepts_exact(ty, ValTy::Scalar(aty))
        {
            return None;
        }
    }

    let mut body_ips = Vec::new();
    let mut prop_accesses = HashMap::<usize, PropAccess>::new();
    let mut prop_writes = 0usize;
    let mut saw_return = false;

    for (mip, op) in m_oa.ops.iter().enumerate() {
        body_ips.push(mip);
        match op.code {
            Opcode::Nop
            | Opcode::Free
            | Opcode::OpData
            | Opcode::Recv
            | Opcode::RecvInit
            | Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Div
            | Opcode::Mod
            | Opcode::Sl
            | Opcode::Sr
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor
            | Opcode::BwNot
            | Opcode::BoolNot
            | Opcode::Bool
            | Opcode::QmAssign
            | Opcode::CopyTmp
            | Opcode::IsIdentical
            | Opcode::IsNotIdentical
            | Opcode::IsEqual
            | Opcode::IsNotEqual
            | Opcode::IsSmaller
            | Opcode::IsSmallerOrEqual
            | Opcode::Spaceship
            | Opcode::VerifyReturnType => {}
            Opcode::Cast => {
                if !matches!(op.ext, CAST_LONG | CAST_DOUBLE | CAST_BOOL) {
                    return None;
                }
            }
            Opcode::Assign => {
                if !matches!(op.op1, Operand::Cv(_)) || op.op2 == Operand::Path {
                    return None;
                }
            }
            Opcode::AssignOp => {
                if !matches!(op.op1, Operand::Cv(_))
                    || !matches!(
                        opcode_from_ext(op.ext),
                        Opcode::Add
                            | Opcode::Sub
                            | Opcode::Mul
                            | Opcode::Div
                            | Opcode::Mod
                            | Opcode::Sl
                            | Opcode::Sr
                            | Opcode::BwAnd
                            | Opcode::BwOr
                            | Opcode::BwXor
                    )
                {
                    return None;
                }
            }
            Opcode::PreInc | Opcode::PreDec | Opcode::PostInc | Opcode::PostDec => {
                if !matches!(op.op1, Operand::Cv(_)) || op.result == op.op1 {
                    return None;
                }
            }
            Opcode::FetchObjR => {
                if !op.op1.is_unused() {
                    return None;
                }
                let Operand::Const(c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(pname)) = m_oa.literals.get(c as usize) else {
                    return None;
                };
                let acc = resolve_prop_access(&raw.obj, pname.as_bytes(), scope, false)?;
                if !acc.ty.is_scalar() {
                    return None;
                }
                prop_accesses.insert(mip, acc);
            }
            Opcode::AssignObj | Opcode::AssignObjOp => {
                if !op.op1.is_unused() || !op.result.is_unused() {
                    return None;
                }
                if op.code == Opcode::AssignObj && op.ext != 0 {
                    return None;
                }
                if op.code == Opcode::AssignObjOp
                    && !matches!(
                        opcode_from_ext(op.ext),
                        Opcode::Add
                            | Opcode::Sub
                            | Opcode::Mul
                            | Opcode::Div
                            | Opcode::Mod
                            | Opcode::Sl
                            | Opcode::Sr
                            | Opcode::BwAnd
                            | Opcode::BwOr
                            | Opcode::BwXor
                    )
                {
                    return None;
                }
                if mip + 1 >= m_oa.ops.len() || m_oa.ops[mip + 1].code != Opcode::OpData {
                    return None;
                }
                let Operand::Const(c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(pname)) = m_oa.literals.get(c as usize) else {
                    return None;
                };
                let acc = resolve_prop_access(&raw.obj, pname.as_bytes(), scope, true)?;
                prop_accesses.insert(mip, acc);
                prop_writes += 1;
            }
            Opcode::PreIncObj | Opcode::PostIncObj | Opcode::PreDecObj | Opcode::PostDecObj => {
                if !op.op1.is_unused() {
                    return None;
                }
                let Operand::Const(c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(pname)) = m_oa.literals.get(c as usize) else {
                    return None;
                };
                let acc = resolve_prop_access(&raw.obj, pname.as_bytes(), scope, true)?;
                if !matches!(
                    acc.ty,
                    ValTy::Scalar(ScalarTy::Int) | ValTy::Scalar(ScalarTy::Float)
                ) {
                    return None;
                }
                prop_accesses.insert(mip, acc);
                prop_writes += 1;
            }
            Opcode::Return => {
                saw_return = true;
                break;
            }
            _ => return None,
        }
    }
    if !saw_return || prop_writes > 1 {
        return None;
    }

    let mut local_set = HashSet::<u32>::new();
    for i in 0..arg_tys.len() {
        local_set.insert(i as u32);
    }
    for &mip in &body_ips {
        let op = &m_oa.ops[mip];
        collect_op_reads(m_oa, mip, op, &mut local_set);
        collect_op_writes(op, &mut local_set);
    }
    let mut local_vec: Vec<u32> = local_set.into_iter().collect();
    local_vec.sort_unstable();
    if local_vec.len() > 32 {
        return None;
    }

    let mut states = HashMap::<u32, SlotState>::new();
    for &s in &local_vec {
        states.insert(s, SlotState::Uninit);
    }
    for (i, &ty) in arg_tys.iter().enumerate() {
        states.insert(i as u32, SlotState::Known(ValTy::Scalar(ty)));
    }

    let declared_ret_mask = method.ret_type.as_ref().map(|t| t.mask);
    let empty_inlined_do = HashMap::new();
    let empty_func_do = HashMap::new();
    let empty_builtin_do = HashMap::new();
    let empty_fns = FastHashMap::default();
    let empty_bfns = FastHashMap::default();
    let mut unused_resolved = HashMap::new();
    let mut unused_builtins = HashMap::new();
    let empty_assoc = HashMap::new();
    let ctx = InferCtx {
        self_do_fcalls: None,
        self_ret_ty: None,
        declared_ret_mask,
        sample_slots: None,
        inline_depth_remaining: 0,
        inlining_stack: &[],
        prop_accesses: &prop_accesses,
        assoc_accesses: &empty_assoc,
        inlined_methods: &[],
        inlined_do_fcalls: &empty_inlined_do,
        pending_funcs: &[],
        func_do_fcalls: &empty_func_do,
        pending_builtins: &[],
        builtin_do_fcalls: &empty_builtin_do,
        functions: &empty_fns,
        builtin_fns: &empty_bfns,
    };
    infer_types_fixed_point(
        m_oa,
        &body_ips,
        &mut states,
        &ctx,
        &mut unused_resolved,
        &mut unused_builtins,
    )?;

    let ret_op = &m_oa.ops[*body_ips.last()?];
    let mut ret_widen_float = false;
    let ret_ty = if ret_op.op1.is_unused()
        || matches!(ret_op.op1, Operand::Const(c) if matches!(m_oa.literals.get(c as usize), Some(Zval::Null)))
    {
        if raw.declared_ret_ty.is_some() {
            return None;
        }
        None
    } else {
        let mut t = operand_ty(m_oa, ret_op.op1, &states)?.as_scalar()?;
        if let Some(m) = declared_ret_mask {
            if m & mask::DOUBLE != 0 && m & mask::LONG == 0 && t == ScalarTy::Int {
                t = ScalarTy::Float;
                ret_widen_float = true;
            } else if !ret_mask_accepts(m, t) {
                return None;
            }
        }
        Some(t)
    };
    if let Some(decl_r) = raw.declared_ret_ty
        && ret_ty != Some(decl_r)
    {
        return None;
    }

    let mut local_slots = Vec::with_capacity(local_vec.len());
    let mut local_slot_index = HashMap::with_capacity(local_vec.len());
    for &s in &local_vec {
        let SlotState::Known(ValTy::Scalar(ty)) = *states.get(&s)? else {
            return None;
        };
        let idx = local_slots.len();
        local_slots.push((s, ty));
        local_slot_index.insert(s, idx);
    }

    let mut entry_mask = 0u64;
    for i in 0..arg_tys.len() {
        if let Some(&idx) = local_slot_index.get(&(i as u32)) {
            entry_mask |= 1u64 << idx;
        }
    }
    let empty_cold = HashSet::new();
    let _ = compute_def_before(
        m_oa,
        0,
        *body_ips.last()?,
        &body_ips,
        &empty_cold,
        &local_slot_index,
        entry_mask,
    )?;

    let m_oa_fp = compute_op_array_fingerprint(&raw.m_oa);
    Some(InlinedMethodSite {
        init_ip: raw.init_ip,
        do_fcall_ip: raw.do_fcall_ip,
        obj_op: raw.obj_op,
        class_id: raw.obj.ce().id,
        class_slot: 0,
        m_oa: raw.m_oa,
        m_oa_fp,
        arg_ops: typed_args,
        local_slots,
        local_slot_index,
        prop_accesses,
        ret_ty,
        ret_widen_float,
    })
}

fn param_type_accepts_obj(ty: &crate::types::TypeDecl, obj: &ZObj, scope: Option<ClassId>) -> bool {
    if ty.mask & (mask::MIXED | mask::OBJECT) != 0 {
        return true;
    }
    let ce = obj.ce();
    ty.classes.iter().any(|tc| match tc {
        crate::types::TypeClass::Name(n) => {
            if n.as_bytes().eq_ignore_ascii_case(b"self") {
                scope == Some(ce.id)
            } else {
                ce.name.as_bytes().eq_ignore_ascii_case(n.as_bytes())
            }
        }
        crate::types::TypeClass::Inter(_) => false,
    })
}

fn param_type_accepts_exact(ty: &crate::types::TypeDecl, aty: ValTy) -> bool {
    if !ty.classes.is_empty() {
        return false;
    }
    if ty.mask & mask::MIXED != 0 {
        return true;
    }
    match aty {
        ValTy::Scalar(ScalarTy::Int) => ty.mask & mask::LONG != 0,
        ValTy::Scalar(ScalarTy::Float) => ty.mask & mask::DOUBLE != 0,
        ValTy::Scalar(ScalarTy::Bool) => ty.mask & mask::BOOL == mask::BOOL,
        ValTy::PackedArr(_) | ValTy::AssocArr => ty.mask & mask::ARRAY != 0,
        ValTy::Str => ty.mask & mask::STRING != 0,
        ValTy::Obj(_) | ValTy::FeIter(_) => false,
    }
}

fn ret_mask_accepts(m: u32, ty: ScalarTy) -> bool {
    if m & mask::MIXED != 0 {
        return true;
    }
    match ty {
        ScalarTy::Int => m & mask::LONG != 0,
        ScalarTy::Float => m & mask::DOUBLE != 0,
        ScalarTy::Bool => m & mask::BOOL == mask::BOOL,
    }
}

fn infer_recursive_ret_ty(
    oa: &OpArray,
    reachable: &[usize],
    arg_tys: &[ScalarTy],
    declared_ret_mask: Option<u32>,
) -> Option<Option<ScalarTy>> {
    if let Some(m) = declared_ret_mask {
        if m == mask::LONG {
            return Some(Some(ScalarTy::Int));
        }
        if m == mask::DOUBLE {
            return Some(Some(ScalarTy::Float));
        }
        if m == mask::BOOL {
            return Some(Some(ScalarTy::Bool));
        }
    }
    for &ip in reachable {
        let op = &oa.ops[ip];
        if op.code == Opcode::Return {
            match op.op1 {
                Operand::Cv(i) if (i as usize) < arg_tys.len() => {
                    return Some(Some(arg_tys[i as usize]));
                }
                Operand::Const(c) => {
                    if let Some(ty) = oa.literals.get(c as usize).and_then(ScalarTy::from_zval) {
                        return Some(Some(ty));
                    }
                }
                _ => {}
            }
        }
    }
    None
}

fn is_scalar_or_arr_op_supported(oa: &OpArray, ip: usize, op: &Op) -> bool {
    use Opcode::*;
    match op.code {
        Nop | Free | OpData | Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor
        | BwNot | BoolNot | Bool | QmAssign | CopyTmp | IsIdentical | IsNotIdentical | IsEqual
        | IsNotEqual | IsSmaller | IsSmallerOrEqual | Spaceship | Case | CaseStrict | Jmp
        | JmpZ | JmpNz | JmpZEx | JmpNzEx => true,
        Cast => matches!(op.ext, CAST_LONG | CAST_DOUBLE | CAST_BOOL | CAST_STRING),
        Concat => matches!(op.result, Operand::Cv(_) | Operand::Tmp(_)) && op.result != op.op2,
        RopeInit => matches!(op.result, Operand::Cv(_) | Operand::Tmp(_)),
        RopeAdd => matches!(op.result, Operand::Cv(_) | Operand::Tmp(_)) && op.op1 == op.result,
        Assign => matches!(op.op1, Operand::Cv(_)) && op.op2 != Operand::Path,
        AssignOp => {
            matches!(op.op1, Operand::Cv(_))
                && (matches!(
                    opcode_from_ext(op.ext),
                    Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor
                ) || (opcode_from_ext(op.ext) == Concat && op.result.is_unused()))
        }
        PreInc | PreDec | PostInc | PostDec => {
            matches!(op.op1, Operand::Cv(_)) && op.result != op.op1
        }
        Count => op.ext <= 1 && matches!(op.op1, Operand::Cv(_)),
        TypeCheck => true,
        IssetIsEmptyDimObj => {
            (op.ext & 1) == 0
                && matches!(op.op1, Operand::Cv(_))
                && matches!(op.op2, Operand::Const(_))
        }
        PathBegin => {
            ip + 2 < oa.ops.len()
                && oa.ops[ip + 1].op1 == Operand::Path
                && oa.ops[ip + 2].code == Opcode::SendVarEx
                && oa.ops[ip + 2].op1 == Operand::Path
                && ((op.ext == path_base::VAR
                    && matches!(op.op1, Operand::Cv(_))
                    && oa.ops[ip + 1].code == Opcode::PathDim)
                    || (((op.ext == path_base::THIS && op.op1 == Operand::Unused)
                        || (op.ext == path_base::VAR && matches!(op.op1, Operand::Cv(_))))
                        && oa.ops[ip + 1].code == Opcode::PathObj
                        && matches!(oa.ops[ip + 1].op2, Operand::Const(_))))
        }
        PathDim => {
            op.op1 == Operand::Path
                && ip >= 1
                && oa.ops[ip - 1].code == Opcode::PathBegin
                && oa.ops[ip - 1].ext == path_base::VAR
                && matches!(oa.ops[ip - 1].op1, Operand::Cv(_))
                && ip + 1 < oa.ops.len()
                && oa.ops[ip + 1].code == Opcode::SendVarEx
                && oa.ops[ip + 1].op1 == Operand::Path
        }
        PathObj => {
            op.op1 == Operand::Path
                && matches!(op.op2, Operand::Const(_))
                && ip >= 1
                && oa.ops[ip - 1].code == Opcode::PathBegin
                && ((oa.ops[ip - 1].ext == path_base::THIS
                    && oa.ops[ip - 1].op1 == Operand::Unused)
                    || (oa.ops[ip - 1].ext == path_base::VAR
                        && matches!(oa.ops[ip - 1].op1, Operand::Cv(_))))
                && ip + 1 < oa.ops.len()
                && oa.ops[ip + 1].code == Opcode::SendVarEx
                && oa.ops[ip + 1].op1 == Operand::Path
        }
        FetchDimR => matches!(op.op1, Operand::Cv(_)),
        AssignDim => {
            matches!(op.op1, Operand::Cv(_))
                && op.result.is_unused()
                && ip + 1 < oa.ops.len()
                && oa.ops[ip + 1].code == Opcode::OpData
        }
        AssignDimOp => {
            matches!(op.op1, Operand::Cv(_))
                && !op.op2.is_unused()
                && op.result.is_unused()
                && ip + 1 < oa.ops.len()
                && oa.ops[ip + 1].code == Opcode::OpData
                && matches!(
                    opcode_from_ext(op.ext),
                    Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor
                )
        }
        FeResetR => matches!(op.op1, Operand::Cv(_)) && matches!(op.result, Operand::Tmp(_)),
        FeFetchR => {
            matches!(op.op1, Operand::Tmp(_))
                && matches!(op.op2, Operand::Cv(_) | Operand::Tmp(_))
                && matches!(op.result, Operand::Unused | Operand::Tmp(_))
        }
        FeFree => matches!(op.op1, Operand::Tmp(_)),
        _ => false,
    }
}

fn is_obj_prop_op_supported(oa: &OpArray, ip: usize, op: &Op) -> bool {
    use Opcode::*;
    let valid_recv = matches!(op.op1, Operand::Cv(_) | Operand::Unused);
    match op.code {
        FetchObjR => valid_recv && matches!(op.op2, Operand::Const(_)),
        AssignObj => {
            valid_recv
                && matches!(op.op2, Operand::Const(_))
                && op.result.is_unused()
                && op.ext == 0
                && ip + 1 < oa.ops.len()
                && oa.ops[ip + 1].code == Opcode::OpData
        }
        AssignObjOp => {
            valid_recv
                && matches!(op.op2, Operand::Const(_))
                && op.result.is_unused()
                && ip + 1 < oa.ops.len()
                && oa.ops[ip + 1].code == Opcode::OpData
                && matches!(
                    opcode_from_ext(op.ext),
                    Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor
                )
        }
        PreIncObj | PostIncObj | PreDecObj | PostDecObj => {
            valid_recv && matches!(op.op2, Operand::Const(_))
        }
        _ => false,
    }
}

fn is_loop_op_supported(oa: &OpArray, ip: usize, op: &Op) -> bool {
    if is_scalar_or_arr_op_supported(oa, ip, op) || is_obj_prop_op_supported(oa, ip, op) {
        return true;
    }
    use Opcode::*;
    match op.code {
        InitMethodCall => matches!(op.op1, Operand::Cv(_)) && matches!(op.op2, Operand::Const(_)),
        InitFcallByName | InitNsFcallByName => matches!(op.op2, Operand::Const(_)),
        SendVal | SendVar | SendVarEx | DoFcall => true,
        _ => false,
    }
}

fn is_func_op_supported(oa: &OpArray, ip: usize, op: &Op) -> bool {
    if is_scalar_or_arr_op_supported(oa, ip, op) || is_obj_prop_op_supported(oa, ip, op) {
        return true;
    }
    matches!(
        op.code,
        Opcode::Recv
            | Opcode::RecvInit
            | Opcode::VerifyReturnType
            | Opcode::Return
            | Opcode::InitFcallByName
            | Opcode::InitNsFcallByName
            | Opcode::SendVal
            | Opcode::SendVar
            | Opcode::SendVarEx
            | Opcode::DoFcall
    )
}

pub fn successors(ip: usize, op: &Op) -> Vec<usize> {
    use Opcode::*;
    match op.code {
        Jmp => vec![op.jmp as usize],
        JmpZ | JmpNz | JmpZEx | JmpNzEx | FeResetR | FeFetchR => vec![ip + 1, op.jmp as usize],
        Return => vec![],
        _ => vec![ip + 1],
    }
}

fn collect_op_reads(oa: &OpArray, ip: usize, op: &Op, out: &mut HashSet<u32>) {
    use Opcode::*;
    let mut add = |o: Operand| {
        if let Operand::Cv(i) | Operand::Tmp(i) = o {
            out.insert(i);
        }
    };
    match op.code {
        Nop | Free | OpData | Jmp | Recv | RecvInit | InitFcallByName | InitNsFcallByName
        | DoFcall => {}
        Assign => add(op.op2),
        AssignDim | AssignDimOp | AssignObj | AssignObjOp => {
            add(op.op1);
            add(op.op2);
            if let Some(data_op) = oa.ops.get(ip + 1) {
                add(data_op.op1);
            }
        }
        AssignOp | PreInc | PreDec | PostInc | PostDec | PreIncObj | PostIncObj | PreDecObj
        | PostDecObj => {
            add(op.op1);
            add(op.op2);
        }
        FeResetR | FeFetchR | FeFree | InitMethodCall | Count | TypeCheck | FetchObjR | Return
        | VerifyReturnType | SendVal | SendVar | SendVarEx | JmpZ | JmpNz | JmpZEx | JmpNzEx
        | BwNot | BoolNot | Bool | Cast | QmAssign | CopyTmp | RopeInit => add(op.op1),
        _ => {
            add(op.op1);
            add(op.op2);
        }
    }
}

fn collect_op_writes(op: &Op, out: &mut HashSet<u32>) {
    use Opcode::*;
    let mut add = |o: Operand| {
        if let Operand::Cv(i) | Operand::Tmp(i) = o {
            out.insert(i);
        }
    };
    match op.code {
        Assign | AssignOp | PreInc | PreDec | PostInc | PostDec => {
            add(op.op1);
            add(op.result);
        }
        FeFetchR => {
            // `op.op2` is the value CV/TMP, `op.result` is the optional key TMP.
            add(op.op2);
            add(op.result);
        }
        AssignDim | AssignDimOp | AssignObj | AssignObjOp | PreIncObj | PostIncObj | PreDecObj
        | PostDecObj => {
            add(op.result);
        }
        _ => add(op.result),
    }
}

struct InferCtx<'a> {
    self_do_fcalls: Option<&'a HashSet<usize>>,
    self_ret_ty: Option<ScalarTy>,
    declared_ret_mask: Option<u32>,
    sample_slots: Option<&'a [Zval]>,
    inline_depth_remaining: u8,
    inlining_stack: &'a [*const OpArray],
    prop_accesses: &'a HashMap<usize, PropAccess>,
    assoc_accesses: &'a HashMap<usize, AssocAccess>,
    inlined_methods: &'a [RawInlinedMethod],
    inlined_do_fcalls: &'a HashMap<usize, usize>,
    pending_funcs: &'a [PendingFuncCall],
    func_do_fcalls: &'a HashMap<usize, usize>,
    pending_builtins: &'a [PendingBuiltinCall],
    builtin_do_fcalls: &'a HashMap<usize, usize>,
    functions: &'a FastHashMap<ZStr, Rc<Func>>,
    builtin_fns: &'a FastHashMap<Cow<'static, [u8]>, BuiltinFn>,
}

/// True when `o` is a string literal that PHP 8 can never parse as a numeric
/// string, so loose `==` / `!=` / `switch` `Case` against any string equals `===`.
pub(crate) fn is_non_numeric_str_lit(oa: &OpArray, o: Operand) -> bool {
    let Operand::Const(c) = o else {
        return false;
    };
    let Some(Zval::Str(s)) = oa.literals.get(c as usize) else {
        return false;
    };
    let first = s
        .as_bytes()
        .iter()
        .copied()
        .find(|&b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c));
    matches!(first, Some(b) if !matches!(b, b'0'..=b'9' | b'+' | b'-' | b'.'))
}

fn operand_ty(oa: &OpArray, o: Operand, states: &HashMap<u32, SlotState>) -> Option<ValTy> {
    match o {
        Operand::Const(c) => match oa.literals.get(c as usize)? {
            Zval::Str(_) => Some(ValTy::Str),
            other => ScalarTy::from_zval(other).map(ValTy::Scalar),
        },
        Operand::Cv(i) | Operand::Tmp(i) => match states.get(&i).copied() {
            Some(SlotState::Known(ty)) => Some(ty),
            _ => None,
        },
        _ => None,
    }
}

fn binary_result_ty(code: Opcode, a: ScalarTy, b: ScalarTy) -> Option<ScalarTy> {
    use Opcode::*;
    match code {
        Add | Sub | Mul => match (a, b) {
            (ScalarTy::Int, ScalarTy::Int) => Some(ScalarTy::Int),
            (ScalarTy::Float, ScalarTy::Float)
            | (ScalarTy::Float, ScalarTy::Int)
            | (ScalarTy::Int, ScalarTy::Float) => Some(ScalarTy::Float),
            _ => None,
        },
        Div => match (a, b) {
            (ScalarTy::Float, ScalarTy::Float)
            | (ScalarTy::Float, ScalarTy::Int)
            | (ScalarTy::Int, ScalarTy::Float) => Some(ScalarTy::Float),
            _ => None,
        },
        Mod | Sl | Sr | BwAnd | BwOr | BwXor => match (a, b) {
            (ScalarTy::Int, ScalarTy::Int) => Some(ScalarTy::Int),
            _ => None,
        },
        IsIdentical | IsNotIdentical => Some(ScalarTy::Bool),
        IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual => match (a, b) {
            (ScalarTy::Int, ScalarTy::Int)
            | (ScalarTy::Float, ScalarTy::Float)
            | (ScalarTy::Int, ScalarTy::Float)
            | (ScalarTy::Float, ScalarTy::Int)
            | (ScalarTy::Bool, ScalarTy::Bool) => Some(ScalarTy::Bool),
            _ => None,
        },
        Spaceship => match (a, b) {
            (ScalarTy::Int, ScalarTy::Int)
            | (ScalarTy::Float, ScalarTy::Float)
            | (ScalarTy::Int, ScalarTy::Float)
            | (ScalarTy::Float, ScalarTy::Int)
            | (ScalarTy::Bool, ScalarTy::Bool) => Some(ScalarTy::Int),
            _ => None,
        },
        _ => None,
    }
}

fn join_slot(
    states: &mut HashMap<u32, SlotState>,
    o: Operand,
    ty: ValTy,
    changed: &mut bool,
) -> Option<()> {
    let slot = match o {
        Operand::Cv(i) | Operand::Tmp(i) => i,
        Operand::Unused => return Some(()),
        _ => return None,
    };
    let cur = states.get(&slot).copied().unwrap_or(SlotState::Uninit);
    let next = cur.join(ty);
    if next == SlotState::Conflict {
        return None;
    }
    if next != cur {
        states.insert(slot, next);
        *changed = true;
    }
    Some(())
}

fn infer_types_fixed_point(
    oa: &OpArray,
    reachable: &[usize],
    states: &mut HashMap<u32, SlotState>,
    ctx: &InferCtx<'_>,
    resolved_funcs: &mut HashMap<usize, InlinedFuncSite>,
    resolved_builtins: &mut HashMap<usize, BuiltinIntrinsicSite>,
) -> Option<()> {
    use Opcode::*;
    for _iter in 0..64 {
        let mut changed = false;
        let mut unresolved = false;
        for &ip in reachable {
            let op = &oa.ops[ip];
            match op.code {
                Nop | Free | OpData | Jmp | Return | InitFcallByName | InitNsFcallByName
                | InitMethodCall | SendVal | SendVar | SendVarEx | FeFree => {}
                Recv | RecvInit => {
                    if let Operand::Cv(i) = op.result {
                        if !matches!(states.get(&i), Some(SlotState::Known(_))) {
                            return None;
                        }
                    } else {
                        return None;
                    }
                }
                VerifyReturnType => {
                    if op.op1.is_unused() {
                        if !op.result.is_unused() {
                            return None;
                        }
                        continue;
                    }
                    let Some(vt) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    match vt {
                        ValTy::Scalar(mut t) => {
                            if let Some(m) = ctx.declared_ret_mask {
                                if m & mask::DOUBLE != 0
                                    && m & mask::LONG == 0
                                    && t == ScalarTy::Int
                                {
                                    t = ScalarTy::Float;
                                } else if !ret_mask_accepts(m, t) {
                                    return None;
                                }
                            }
                            join_slot(states, op.result, ValTy::Scalar(t), &mut changed)?;
                        }
                        ValTy::Str => {
                            if let Some(m) = ctx.declared_ret_mask
                                && (m & (mask::STRING | mask::MIXED)) == 0
                            {
                                return None;
                            }
                            join_slot(states, op.result, ValTy::Str, &mut changed)?;
                        }
                        _ => return None,
                    }
                }
                DoFcall => {
                    if let Some(self_set) = ctx.self_do_fcalls
                        && self_set.contains(&ip)
                    {
                        if let Some(rty) = ctx.self_ret_ty {
                            join_slot(states, op.result, ValTy::Scalar(rty), &mut changed)?;
                        } else if !op.result.is_unused() {
                            return None;
                        }
                        continue;
                    }
                    if let Some(&midx) = ctx.inlined_do_fcalls.get(&ip) {
                        let m = &ctx.inlined_methods[midx];
                        if let Some(rty) = m.declared_ret_ty {
                            join_slot(states, op.result, ValTy::Scalar(rty), &mut changed)?;
                        } else if !op.result.is_unused() {
                            return None;
                        }
                        continue;
                    }
                    if let Some(&fidx) = ctx.func_do_fcalls.get(&ip) {
                        let pf = &ctx.pending_funcs[fidx];
                        if let Some(site) = resolved_funcs.get(&ip) {
                            if let Some(rty) = site.plan.ret_ty {
                                join_slot(states, op.result, rty, &mut changed)?;
                            } else if !op.result.is_unused() {
                                return None;
                            }
                            continue;
                        }
                        // Resolve argument types (Scalar, Str, PackedArr, AssocArr); wait if not ready.
                        let mut arg_val_tys = Vec::with_capacity(pf.arg_ops.len());
                        let mut typed_args = Vec::with_capacity(pf.arg_ops.len());
                        let mut sample_arg_vals = Vec::with_capacity(pf.arg_ops.len());
                        let mut have_assoc_samples = true;
                        let mut ready = true;
                        for &(send_ip, operand) in &pf.arg_ops {
                            let Some(vt) = operand_ty(oa, operand, states) else {
                                ready = false;
                                break;
                            };
                            if matches!(vt, ValTy::Obj(_) | ValTy::FeIter(_)) {
                                return None;
                            }
                            if have_assoc_samples {
                                let sample = match operand {
                                    Operand::Const(c) => oa.literals.get(c as usize).cloned(),
                                    Operand::Cv(i) => {
                                        ctx.sample_slots.and_then(|s| s.get(i as usize)).cloned()
                                    }
                                    _ => None,
                                };
                                match sample {
                                    Some(v) => sample_arg_vals.push(v),
                                    None if matches!(vt, ValTy::AssocArr) => {
                                        have_assoc_samples = false;
                                    }
                                    None => sample_arg_vals.push(Zval::Undef),
                                }
                            }
                            arg_val_tys.push(vt);
                            typed_args.push((send_ip, operand, vt));
                        }
                        if !ready {
                            unresolved = true;
                            continue;
                        }
                        let callee_samples =
                            have_assoc_samples.then_some(sample_arg_vals.as_slice());
                        let callee_ptr = &*pf.callee_oa as *const OpArray;
                        if ctx.inlining_stack.contains(&callee_ptr) {
                            return None;
                        }
                        let mut next_stack = Vec::with_capacity(ctx.inlining_stack.len() + 1);
                        next_stack.extend_from_slice(ctx.inlining_stack);
                        next_stack.push(callee_ptr);
                        let plan = analyze_function_impl(
                            &pf.callee_oa,
                            &pf.callee,
                            None,
                            &arg_val_tys,
                            callee_samples,
                            false,
                            ctx.inline_depth_remaining.saturating_sub(1),
                            &next_stack,
                            ctx.functions,
                            ctx.builtin_fns,
                        )?;
                        // Require side-effect-free callee (no object/array mutations) so any
                        // deopt inside the inlined helper cleanly resumes at the root `init_ip`.
                        if plan.uses_objects
                            || !plan.fe_iters.is_empty()
                            || plan.arr_write_mask != 0
                            || plan.ret_ty.is_some_and(|r| !r.is_writebackable())
                        {
                            return None;
                        }
                        let rty = plan.ret_ty;
                        let callee_fp = compute_op_array_fingerprint(&pf.callee_oa);
                        resolved_funcs.insert(
                            ip,
                            InlinedFuncSite {
                                init_ip: pf.init_ip,
                                do_fcall_ip: ip,
                                arg_ops: typed_args,
                                callee_oa: pf.callee_oa.clone(),
                                callee_fp,
                                lit_slot: None,
                                plan: Box::new(plan),
                            },
                        );
                        if let Some(rty) = rty {
                            join_slot(states, op.result, rty, &mut changed)?;
                        } else if !op.result.is_unused() {
                            return None;
                        }
                        continue;
                    }
                    if let Some(&bidx) = ctx.builtin_do_fcalls.get(&ip) {
                        let pb = &ctx.pending_builtins[bidx];
                        if let Some(site) = resolved_builtins.get(&ip) {
                            join_slot(states, op.result, ValTy::Scalar(site.ret_ty), &mut changed)?;
                            continue;
                        }
                        let mut arg_val_tys = Vec::with_capacity(pb.arg_ops.len());
                        let mut typed_args = Vec::with_capacity(pb.arg_ops.len());
                        let mut ready = true;
                        for &(send_ip, arg) in &pb.arg_ops {
                            let vt = match arg {
                                BuiltinArg::Direct(operand) => {
                                    match operand_ty(oa, operand, states) {
                                        Some(vt) => vt,
                                        None => {
                                            ready = false;
                                            break;
                                        }
                                    }
                                }
                                BuiltinArg::Dim {
                                    dim_ip,
                                    arr_slot,
                                    key_op,
                                    ..
                                } => {
                                    let Some(arr_v) = operand_ty(oa, Operand::Cv(arr_slot), states)
                                    else {
                                        ready = false;
                                        break;
                                    };
                                    match arr_v {
                                        ValTy::AssocArr => ctx.assoc_accesses.get(&dim_ip)?.ty,
                                        ValTy::PackedArr(elem_ty) => {
                                            let Some(kv) = operand_ty(oa, key_op, states) else {
                                                ready = false;
                                                break;
                                            };
                                            if kv != ValTy::Scalar(ScalarTy::Int) {
                                                return None;
                                            }
                                            ValTy::Scalar(elem_ty)
                                        }
                                        _ => return None,
                                    }
                                }
                                BuiltinArg::Prop {
                                    prop_ip, obj_op, ..
                                } => {
                                    if !obj_op.is_unused() {
                                        let Some(ov) = operand_ty(oa, obj_op, states) else {
                                            ready = false;
                                            break;
                                        };
                                        if !matches!(ov, ValTy::Obj(_)) {
                                            return None;
                                        }
                                    }
                                    ctx.prop_accesses.get(&prop_ip)?.ty
                                }
                            };
                            arg_val_tys.push(vt);
                            typed_args.push((send_ip, arg, vt));
                        }
                        if !ready {
                            unresolved = true;
                            continue;
                        }
                        let ret_ty = pb.kind.infer_ret_ty(&arg_val_tys)?;
                        resolved_builtins.insert(
                            ip,
                            BuiltinIntrinsicSite {
                                init_ip: pb.init_ip,
                                do_fcall_ip: ip,
                                kind: pb.kind,
                                arg_ops: typed_args,
                                ret_ty,
                                is_ns: pb.is_ns,
                            },
                        );
                        join_slot(states, op.result, ValTy::Scalar(ret_ty), &mut changed)?;
                        continue;
                    }
                    return None;
                }
                PathBegin | PathDim | PathObj => {}
                FeResetR => {
                    let Some(av) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    let ValTy::PackedArr(elem_ty) = av else {
                        return None;
                    };
                    join_slot(states, op.result, ValTy::FeIter(elem_ty), &mut changed)?;
                }
                FeFetchR => {
                    let Some(iv) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    let ValTy::FeIter(elem_ty) = iv else {
                        return None;
                    };
                    join_slot(states, op.op2, ValTy::Scalar(elem_ty), &mut changed)?;
                    join_slot(
                        states,
                        op.result,
                        ValTy::Scalar(ScalarTy::Int),
                        &mut changed,
                    )?;
                }
                Count => {
                    let Some(vt) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if !matches!(vt, ValTy::PackedArr(_) | ValTy::AssocArr) {
                        return None;
                    }
                    join_slot(
                        states,
                        op.result,
                        ValTy::Scalar(ScalarTy::Int),
                        &mut changed,
                    )?;
                }
                IssetIsEmptyDimObj => {
                    let Some(arr_v) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if arr_v != ValTy::AssocArr || !ctx.assoc_accesses.contains_key(&ip) {
                        return None;
                    }
                    join_slot(
                        states,
                        op.result,
                        ValTy::Scalar(ScalarTy::Bool),
                        &mut changed,
                    )?;
                }
                TypeCheck => {
                    let Some(vt) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if matches!(vt, ValTy::FeIter(_)) {
                        return None;
                    }
                    join_slot(
                        states,
                        op.result,
                        ValTy::Scalar(ScalarTy::Bool),
                        &mut changed,
                    )?;
                }
                FetchDimR => {
                    let (Some(arr_v), Some(idx_v)) = (
                        operand_ty(oa, op.op1, states),
                        operand_ty(oa, op.op2, states),
                    ) else {
                        unresolved = true;
                        continue;
                    };
                    match arr_v {
                        ValTy::PackedArr(elem_ty) => {
                            if idx_v != ValTy::Scalar(ScalarTy::Int) {
                                return None;
                            }
                            join_slot(states, op.result, ValTy::Scalar(elem_ty), &mut changed)?;
                        }
                        ValTy::AssocArr => {
                            let acc = ctx.assoc_accesses.get(&ip)?;
                            join_slot(states, op.result, acc.ty, &mut changed)?;
                        }
                        _ => return None,
                    }
                }
                AssignDim => {
                    let data_op = oa.ops.get(ip + 1)?;
                    if op.op2.is_unused() {
                        // Packed-array push: `$arr[] = $val`
                        let (Some(arr_v), Some(val_v)) = (
                            operand_ty(oa, op.op1, states),
                            operand_ty(oa, data_op.op1, states),
                        ) else {
                            unresolved = true;
                            continue;
                        };
                        let ValTy::PackedArr(elem_ty) = arr_v else {
                            return None;
                        };
                        if val_v != ValTy::Scalar(elem_ty) {
                            return None;
                        }
                    } else {
                        let (Some(arr_v), Some(idx_v), Some(val_v)) = (
                            operand_ty(oa, op.op1, states),
                            operand_ty(oa, op.op2, states),
                            operand_ty(oa, data_op.op1, states),
                        ) else {
                            unresolved = true;
                            continue;
                        };
                        match arr_v {
                            ValTy::PackedArr(elem_ty) => {
                                if idx_v != ValTy::Scalar(ScalarTy::Int)
                                    || val_v != ValTy::Scalar(elem_ty)
                                {
                                    return None;
                                }
                            }
                            ValTy::AssocArr => {
                                let acc = ctx.assoc_accesses.get(&ip)?;
                                let elem_ty = acc.ty.as_scalar()?;
                                if val_v != ValTy::Scalar(elem_ty) {
                                    return None;
                                }
                            }
                            _ => return None,
                        }
                    }
                }
                AssignDimOp => {
                    let data_op = oa.ops.get(ip + 1)?;
                    let (Some(arr_v), Some(idx_v), Some(val_v)) = (
                        operand_ty(oa, op.op1, states),
                        operand_ty(oa, op.op2, states),
                        operand_ty(oa, data_op.op1, states),
                    ) else {
                        unresolved = true;
                        continue;
                    };
                    let elem_ty = match arr_v {
                        ValTy::PackedArr(elem_ty) => {
                            if idx_v != ValTy::Scalar(ScalarTy::Int) {
                                return None;
                            }
                            elem_ty
                        }
                        ValTy::AssocArr => {
                            let acc = ctx.assoc_accesses.get(&ip)?;
                            acc.ty.as_scalar()?
                        }
                        _ => return None,
                    };
                    let rhs_ty = val_v.as_scalar()?;
                    if binary_result_ty(opcode_from_ext(op.ext), elem_ty, rhs_ty)? != elem_ty {
                        return None;
                    }
                }
                FetchObjR => {
                    let acc = ctx.prop_accesses.get(&ip)?;
                    if !op.op1.is_unused() {
                        let Some(ov) = operand_ty(oa, op.op1, states) else {
                            unresolved = true;
                            continue;
                        };
                        if ov != ValTy::Obj(acc.class_id) {
                            return None;
                        }
                    }
                    join_slot(states, op.result, acc.ty, &mut changed)?;
                }
                AssignObj => {
                    let acc = ctx.prop_accesses.get(&ip)?;
                    let acc_scalar = acc.ty.as_scalar()?;
                    let data_op = oa.ops.get(ip + 1)?;
                    if !op.op1.is_unused() {
                        let Some(ov) = operand_ty(oa, op.op1, states) else {
                            unresolved = true;
                            continue;
                        };
                        if ov != ValTy::Obj(acc.class_id) {
                            return None;
                        }
                    }
                    let Some(val_v) = operand_ty(oa, data_op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if val_v != ValTy::Scalar(acc_scalar) {
                        return None;
                    }
                }
                AssignObjOp => {
                    let acc = ctx.prop_accesses.get(&ip)?;
                    let acc_scalar = acc.ty.as_scalar()?;
                    let data_op = oa.ops.get(ip + 1)?;
                    if !op.op1.is_unused() {
                        let Some(ov) = operand_ty(oa, op.op1, states) else {
                            unresolved = true;
                            continue;
                        };
                        if ov != ValTy::Obj(acc.class_id) {
                            return None;
                        }
                    }
                    let Some(val_v) = operand_ty(oa, data_op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    let rhs_ty = val_v.as_scalar()?;
                    if binary_result_ty(opcode_from_ext(op.ext), acc_scalar, rhs_ty)? != acc_scalar
                    {
                        return None;
                    }
                }
                PreIncObj | PostIncObj | PreDecObj | PostDecObj => {
                    let acc = ctx.prop_accesses.get(&ip)?;
                    let acc_scalar = acc.ty.as_scalar()?;
                    if !matches!(acc_scalar, ScalarTy::Int | ScalarTy::Float) {
                        return None;
                    }
                    if !op.op1.is_unused() {
                        let Some(ov) = operand_ty(oa, op.op1, states) else {
                            unresolved = true;
                            continue;
                        };
                        if ov != ValTy::Obj(acc.class_id) {
                            return None;
                        }
                    }
                    join_slot(states, op.result, ValTy::Scalar(acc_scalar), &mut changed)?;
                }
                Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor | IsIdentical
                | IsNotIdentical | IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual
                | Spaceship | Case | CaseStrict => {
                    let (Some(av), Some(bv)) = (
                        operand_ty(oa, op.op1, states),
                        operand_ty(oa, op.op2, states),
                    ) else {
                        unresolved = true;
                        continue;
                    };
                    let eff_code = match op.code {
                        CaseStrict => IsIdentical,
                        Case => IsEqual,
                        other => other,
                    };
                    let rty = if matches!(eff_code, IsIdentical | IsNotIdentical)
                        && (av == ValTy::Str || bv == ValTy::Str)
                        && (av.is_writebackable() && bv.is_writebackable())
                    {
                        ScalarTy::Bool
                    } else if matches!(eff_code, IsEqual | IsNotEqual)
                        && av == ValTy::Str
                        && bv == ValTy::Str
                        && (is_non_numeric_str_lit(oa, op.op1)
                            || is_non_numeric_str_lit(oa, op.op2))
                    {
                        ScalarTy::Bool
                    } else {
                        let (a, b) = (av.as_scalar()?, bv.as_scalar()?);
                        binary_result_ty(eff_code, a, b)?
                    };
                    join_slot(states, op.result, ValTy::Scalar(rty), &mut changed)?;
                }
                BwNot => {
                    let Some(av) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if av != ValTy::Scalar(ScalarTy::Int) {
                        return None;
                    }
                    join_slot(
                        states,
                        op.result,
                        ValTy::Scalar(ScalarTy::Int),
                        &mut changed,
                    )?;
                }
                BoolNot | Bool => {
                    let Some(av) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if !av.is_writebackable() {
                        return None;
                    }
                    join_slot(
                        states,
                        op.result,
                        ValTy::Scalar(ScalarTy::Bool),
                        &mut changed,
                    )?;
                }
                Cast => {
                    let Some(av) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if op.ext == CAST_STRING {
                        if !av.is_writebackable() {
                            return None;
                        }
                        join_slot(states, op.result, ValTy::Str, &mut changed)?;
                    } else {
                        let target = if op.ext == CAST_BOOL && av == ValTy::Str {
                            ScalarTy::Bool
                        } else {
                            let a = av.as_scalar()?;
                            match op.ext {
                                CAST_LONG => {
                                    if a == ScalarTy::Float {
                                        return None;
                                    }
                                    ScalarTy::Int
                                }
                                CAST_DOUBLE => ScalarTy::Float,
                                CAST_BOOL => ScalarTy::Bool,
                                _ => return None,
                            }
                        };
                        join_slot(states, op.result, ValTy::Scalar(target), &mut changed)?;
                    }
                }
                Concat => {
                    let (Some(av), Some(bv)) = (
                        operand_ty(oa, op.op1, states),
                        operand_ty(oa, op.op2, states),
                    ) else {
                        unresolved = true;
                        continue;
                    };
                    if !av.is_writebackable() || !bv.is_writebackable() {
                        return None;
                    }
                    join_slot(states, op.result, ValTy::Str, &mut changed)?;
                }
                RopeInit => {
                    let Some(av) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if !av.is_writebackable() {
                        return None;
                    }
                    join_slot(states, op.result, ValTy::Str, &mut changed)?;
                }
                RopeAdd => {
                    let (Some(av), Some(bv)) = (
                        operand_ty(oa, op.op1, states),
                        operand_ty(oa, op.op2, states),
                    ) else {
                        unresolved = true;
                        continue;
                    };
                    if av != ValTy::Str || !bv.is_writebackable() {
                        return None;
                    }
                    join_slot(states, op.result, ValTy::Str, &mut changed)?;
                }
                QmAssign | CopyTmp => {
                    let Some(av) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if !av.is_writebackable() {
                        return None;
                    }
                    join_slot(states, op.result, av, &mut changed)?;
                }
                Assign => {
                    let Some(v) = operand_ty(oa, op.op2, states) else {
                        unresolved = true;
                        continue;
                    };
                    if !v.is_writebackable() {
                        return None;
                    }
                    join_slot(states, op.op1, v, &mut changed)?;
                    join_slot(states, op.result, v, &mut changed)?;
                }
                AssignOp => {
                    let (Some(av), Some(bv)) = (
                        operand_ty(oa, op.op1, states),
                        operand_ty(oa, op.op2, states),
                    ) else {
                        unresolved = true;
                        continue;
                    };
                    let bin = opcode_from_ext(op.ext);
                    if bin == Concat {
                        if av != ValTy::Str || !bv.is_writebackable() || !op.result.is_unused() {
                            return None;
                        }
                        join_slot(states, op.op1, ValTy::Str, &mut changed)?;
                    } else {
                        let (a, b) = (av.as_scalar()?, bv.as_scalar()?);
                        let rty = binary_result_ty(bin, a, b)?;
                        if rty != a {
                            return None;
                        }
                        join_slot(states, op.op1, ValTy::Scalar(rty), &mut changed)?;
                        join_slot(states, op.result, ValTy::Scalar(rty), &mut changed)?;
                    }
                }
                PreInc | PreDec | PostInc | PostDec => {
                    let Some(av) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    let a = av.as_scalar()?;
                    if !matches!(a, ScalarTy::Int | ScalarTy::Float) {
                        return None;
                    }
                    join_slot(states, op.op1, ValTy::Scalar(a), &mut changed)?;
                    join_slot(states, op.result, ValTy::Scalar(a), &mut changed)?;
                }
                JmpZ | JmpNz => {
                    let Some(av) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if !av.is_writebackable() {
                        return None;
                    }
                }
                JmpZEx | JmpNzEx => {
                    let Some(av) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if !av.is_writebackable() {
                        return None;
                    }
                    join_slot(
                        states,
                        op.result,
                        ValTy::Scalar(ScalarTy::Bool),
                        &mut changed,
                    )?;
                }
                _ => return None,
            }
        }
        if !changed {
            return if unresolved { None } else { Some(()) };
        }
    }
    None
}

/// Forward definite-initialization analysis (`IN[b] = intersect(OUT[pred])`).
fn compute_def_before(
    oa: &OpArray,
    start_ip: usize,
    end_ip: usize,
    reachable: &[usize],
    cold_exits: &HashSet<usize>,
    slot_index: &HashMap<u32, usize>,
    entry_mask: u64,
) -> Option<(Vec<u64>, HashMap<u32, u64>)> {
    let len = end_ip - start_ip + 1;
    let all_ones = if slot_index.len() == 64 {
        u64::MAX
    } else {
        (1u64 << slot_index.len()) - 1
    };
    let mut def_in = vec![all_ones; len];
    let mut has_pred = vec![false; len];
    def_in[0] = entry_mask;
    has_pred[0] = true;

    let mut exit_masks: HashMap<u32, u64> = HashMap::new();

    for _ in 0..64 {
        let mut changed = false;
        for &ip in reachable {
            let idx = ip - start_ip;
            if !has_pred[idx] {
                continue;
            }
            let op = &oa.ops[ip];
            let mut out = def_in[idx];
            let mut writes = HashSet::new();
            collect_op_writes(op, &mut writes);
            for s in writes {
                if let Some(&si) = slot_index.get(&s) {
                    out |= 1u64 << si;
                }
            }
            for next in successors(ip, op) {
                if next >= start_ip && next <= end_ip && !cold_exits.contains(&next) {
                    let nidx = next - start_ip;
                    let new_in = if !has_pred[nidx] {
                        has_pred[nidx] = true;
                        out
                    } else {
                        def_in[nidx] & out
                    };
                    if new_in != def_in[nidx] {
                        def_in[nidx] = new_in;
                        changed = true;
                    }
                } else {
                    // On `FeFetchR`'s exit edge (`next == op.jmp`), the current iteration did NOT
                    // assign `$v`/`$k`, so exit uses `def_in[idx]` rather than `out`!
                    let edge_mask = if op.code == Opcode::FeFetchR && next == op.jmp as usize {
                        def_in[idx]
                    } else {
                        out
                    };
                    exit_masks
                        .entry(next as u32)
                        .and_modify(|m| *m &= edge_mask)
                        .or_insert(edge_mask);
                }
            }
        }
        if !changed {
            break;
        }
    }

    for &ip in reachable {
        let idx = ip - start_ip;
        let in_mask = def_in[idx];
        let mut reads = HashSet::new();
        collect_op_reads(oa, ip, &oa.ops[ip], &mut reads);
        for s in reads {
            let si = *slot_index.get(&s)?;
            if (in_mask & (1u64 << si)) == 0 {
                return None;
            }
        }
    }

    Some((def_in, exit_masks))
}
