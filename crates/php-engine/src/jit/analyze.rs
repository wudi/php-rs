//! Monomorphic scalar, packed-array, typed-object, and inlined-method
//! eligibility analysis for Tier-1 / Tier-2 Cranelift JIT.

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use crate::class::ClassId;
use crate::compile::expr::{CAST_BOOL, CAST_DOUBLE, CAST_LONG};
use crate::func::{Func, FuncBody, acc};
use crate::object::{ZObj, oflags};
use crate::opcode::{Op, OpArray, Opcode, Operand};
use crate::types::mask;
use crate::vm::paths::opcode_from_ext;
use crate::zval::Zval;

use super::{MAX_JIT_SLOTS, ScalarTy, ValTy};

const OBJ_UNSAFE_FLAGS: u32 =
    oflags::LAZY_UNINIT | oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::PROPS_FROZEN;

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

/// Verified property slot access on a known `ClassId`.
#[derive(Clone, Copy, Debug)]
pub struct PropAccess {
    pub class_id: u32,
    pub slot: u32,
    pub ty: ScalarTy,
}

/// Analyzed self-call site inside a recursive scalar function.
#[derive(Clone, Debug)]
pub struct SelfCallSite {
    pub init_ip: usize,
    pub do_fcall_ip: usize,
    pub arg_ops: Vec<(usize, Operand, ScalarTy)>,
}

/// Analyzed monomorphic straight-line method call inlined inside a hot loop.
#[derive(Clone)]
pub struct InlinedMethodSite {
    pub init_ip: usize,
    pub do_fcall_ip: usize,
    pub obj_op: Operand,
    pub class_id: u32,
    pub m_oa: Rc<OpArray>,
    pub arg_ops: Vec<(usize, Operand, ScalarTy)>,
    /// Local slots of `m_oa`: `(php_slot, ScalarTy)` (first `arg_ops.len()` are params).
    pub local_slots: Vec<(u32, ScalarTy)>,
    pub local_slot_index: HashMap<u32, usize>,
    /// Resolved `$this->prop` accesses inside `m_oa` keyed by method op index.
    pub prop_accesses: HashMap<usize, PropAccess>,
    pub ret_ty: Option<ScalarTy>,
    pub ret_widen_float: bool,
}

/// Verified compilation plan for a loop region `[header_ip..=backedge_ip]`.
pub struct LoopPlan {
    pub header_ip: usize,
    pub backedge_ip: usize,
    /// Reachable IPs inside `[header_ip..=backedge_ip]`, sorted.
    pub reachable: Vec<usize>,
    /// Ordered active slots: `(php_slot, ValTy)`.
    pub slots: Vec<(u32, ValTy)>,
    /// Map from `php_slot` to compact index `0..slots.len()`.
    pub slot_index: HashMap<u32, usize>,
    /// Bitmask of compact slot indices that must be loaded from `frame.slots` at entry.
    pub live_in_mask: u64,
    /// Bitmask of scalar compact slot indices written anywhere in the region.
    pub written_mask: u64,
    /// Bitmask of `PackedArr` slots mutated via `AssignDim` / `AssignDimOp`.
    pub arr_write_mask: u64,
    /// Bitmask of definitely-valid scalar slots right before each reachable IP.
    pub def_before: Vec<u64>,
    /// External exit targets `(exit_ip, valid_scalar_mask)` reachable from the loop.
    pub exits: Vec<(u32, u64)>,
    /// Resolved direct property accesses inside the loop keyed by IP.
    pub prop_accesses: HashMap<usize, PropAccess>,
    /// Monomorphic straight-line method calls inlined into the loop.
    pub inlined_methods: Vec<InlinedMethodSite>,
    /// Whether this loop depends on request-local `ClassId`s.
    pub uses_objects: bool,
}

/// Verified compilation plan for a whole PHP user function.
pub struct FuncPlan {
    pub param_tys: Vec<ValTy>,
    pub ret_ty: Option<ScalarTy>,
    pub ret_widen_float: bool,
    pub reachable: Vec<usize>,
    pub slots: Vec<(u32, ValTy)>,
    pub slot_index: HashMap<u32, usize>,
    pub arr_write_mask: u64,
    pub def_before: Vec<u64>,
    pub self_calls: Vec<SelfCallSite>,
    pub uses_objects: bool,
}

/// Resolve a declared, hook-free, scalar property slot on a live `ZObj`.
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
    let ty = ScalarTy::from_zval(val)?;
    if is_write
        && let Some(decl) = &prop.ty
        && !param_type_accepts_exact(decl, ValTy::Scalar(ty))
    {
        return None;
    }
    Some(PropAccess {
        class_id: ce.id,
        slot,
        ty,
    })
}

/// Analyze whether a natural loop `[header_ip..=backedge_ip]` is eligible for
/// Cranelift OSR compilation given the live `frame_slots` and `frame_scope`.
pub fn analyze_loop(
    oa: &OpArray,
    header_ip: usize,
    backedge_ip: usize,
    frame_slots: &[Zval],
    frame_scope: Option<ClassId>,
) -> Option<LoopPlan> {
    if header_ip > backedge_ip || backedge_ip >= oa.ops.len() {
        return None;
    }
    let region_len = backedge_ip - header_ip + 1;
    if region_len > 512 {
        return None;
    }

    // 1. Discover reachable ops inside [header_ip..=backedge_ip] and check opcode support.
    let mut visited = vec![false; region_len];
    let mut queue = VecDeque::new();
    visited[0] = true;
    queue.push_back(header_ip);

    while let Some(ip) = queue.pop_front() {
        let op = &oa.ops[ip];
        if !is_loop_op_supported(oa, ip, op) {
            return None;
        }
        for next in successors(ip, op) {
            if next >= header_ip && next <= backedge_ip {
                let idx = next - header_ip;
                if !visited[idx] {
                    visited[idx] = true;
                    queue.push_back(next);
                }
            }
        }
    }

    let reachable: Vec<usize> = (0..region_len)
        .filter(|&i| visited[i])
        .map(|i| header_ip + i)
        .collect();

    // 2. Match monomorphic straight-line method calls inside the loop (e.g. `$c->inc(1)`).
    let inlined_methods_raw = match_inlined_methods(oa, &reachable, frame_slots, frame_scope)?;
    let inlined_do_fcalls: HashMap<usize, usize> = inlined_methods_raw
        .iter()
        .enumerate()
        .map(|(idx, m)| (m.do_fcall_ip, idx))
        .collect();
    for &ip in &reachable {
        if oa.ops[ip].code == Opcode::DoFcall && !inlined_do_fcalls.contains_key(&ip) {
            return None;
        }
    }

    // 3. Collect all slots touched (read or written) inside the region.
    let mut read_slots = HashSet::<u32>::new();
    let mut write_slots = HashSet::<u32>::new();
    let mut arr_write_slots = HashSet::<u32>::new();
    let mut prop_accesses = HashMap::<usize, PropAccess>::new();

    for &ip in &reachable {
        let op = &oa.ops[ip];
        collect_op_reads(oa, ip, op, &mut read_slots);
        collect_op_writes(op, &mut write_slots);
        if matches!(op.code, Opcode::AssignDim | Opcode::AssignDimOp) {
            if let Operand::Cv(s) = op.op1 {
                arr_write_slots.insert(s);
            } else {
                return None;
            }
        }
        if matches!(
            op.code,
            Opcode::FetchObjR
                | Opcode::AssignObj
                | Opcode::AssignObjOp
                | Opcode::PreIncObj
                | Opcode::PostIncObj
                | Opcode::PreDecObj
                | Opcode::PostDecObj
        ) {
            let Operand::Cv(obj_slot) = op.op1 else {
                return None;
            };
            let Operand::Const(name_c) = op.op2 else {
                return None;
            };
            let Some(Zval::Str(prop_name)) = oa.literals.get(name_c as usize) else {
                return None;
            };
            let Some(Zval::Obj(obj)) = frame_slots.get(obj_slot as usize) else {
                return None;
            };
            let is_write = op.code != Opcode::FetchObjR;
            let access = resolve_prop_access(obj, prop_name.as_bytes(), frame_scope, is_write)?;
            prop_accesses.insert(ip, access);
        }
    }

    let mut all_slots: Vec<u32> = read_slots.union(&write_slots).copied().collect();
    all_slots.sort_unstable();
    if all_slots.len() > MAX_JIT_SLOTS {
        return None;
    }

    // Any slot written inside the loop must NOT currently be a PHP reference.
    for &s in &write_slots {
        if matches!(frame_slots.get(s as usize), Some(Zval::Ref(_))) {
            return None;
        }
    }
    // Container slots (PackedArr / Obj) cannot be overwritten directly in Tier-2.
    for &s in &arr_write_slots {
        if matches!(frame_slots.get(s as usize), Some(Zval::Ref(_))) {
            return None;
        }
    }

    // 4. Seed live-in slots from current runtime `frame_slots`.
    let mut slot_states: HashMap<u32, SlotState> = HashMap::new();
    let mut live_in_slots = HashSet::<u32>::new();
    for &s in &all_slots {
        let Some(v) = frame_slots.get(s as usize) else {
            return None;
        };
        if let Some(ty) = ValTy::from_zval(v) {
            // Only allow non-scalar containers (PackedArr / Obj) if never overwritten by Assign.
            if !ty.is_scalar() && write_slots.contains(&s) {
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

    // 5. Fixed-point monomorphic Tier-2 type inference over reachable ops.
    let infer_ctx = InferCtx {
        self_do_fcalls: None,
        self_ret_ty: None,
        declared_ret_mask: None,
        prop_accesses: &prop_accesses,
        inlined_methods: &inlined_methods_raw,
        inlined_do_fcalls: &inlined_do_fcalls,
    };
    infer_types_fixed_point(oa, &reachable, &mut slot_states, &infer_ctx)?;

    // 6. Verify inlined method calls' arguments against caller's inferred types and finalize them.
    let mut inlined_methods = Vec::with_capacity(inlined_methods_raw.len());
    for raw in inlined_methods_raw {
        let mut arg_tys = Vec::with_capacity(raw.arg_ops.len());
        let mut typed_args = Vec::with_capacity(raw.arg_ops.len());
        for &(send_ip, operand) in &raw.arg_ops {
            let ty = operand_ty(oa, operand, &slot_states)?.as_scalar()?;
            arg_tys.push(ty);
            typed_args.push((send_ip, operand, ty));
        }
        let site = finalize_inlined_method(raw, typed_args, &arg_tys)?;
        inlined_methods.push(site);
    }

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
    let mut scalar_mask = 0u64;
    for &(s, ty) in &slots {
        let idx = slot_index[&s];
        if live_in_slots.contains(&s) {
            live_in_mask |= 1u64 << idx;
        }
        if ty.is_scalar() {
            scalar_mask |= 1u64 << idx;
            if write_slots.contains(&s) {
                written_mask |= 1u64 << idx;
            }
        }
        if matches!(ty, ValTy::PackedArr(_)) && arr_write_slots.contains(&s) {
            arr_write_mask |= 1u64 << idx;
        }
    }

    // 8. Definite-initialization dataflow.
    let (mut def_before, exit_masks) = compute_def_before(
        oa,
        header_ip,
        backedge_ip,
        &reachable,
        &slot_index,
        live_in_mask,
    )?;
    // Mask writeback sets to scalar slots only (containers live in-place in frame.slots).
    for m in &mut def_before {
        *m &= scalar_mask;
    }
    let mut exits: Vec<(u32, u64)> = exit_masks
        .into_iter()
        .map(|(ip, m)| (ip, m & scalar_mask))
        .collect();
    exits.sort_by_key(|&(ip, _)| ip);

    Some(LoopPlan {
        header_ip,
        backedge_ip,
        reachable,
        slots,
        slot_index,
        live_in_mask,
        written_mask,
        arr_write_mask,
        def_before,
        exits,
        prop_accesses,
        inlined_methods,
        uses_objects,
    })
}

/// Analyze whether a PHP user function is eligible for whole-function Cranelift
/// JIT compilation given the runtime types of its incoming arguments (scalars or
/// packed arrays).
pub fn analyze_function(
    oa: &OpArray,
    func: &Func,
    arg_tys: &[ValTy],
    allow_self_call: bool,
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
    if func.params.len() != arg_tys.len() || arg_tys.len() > 8 {
        return None;
    }
    // Whole-function JIT supports Scalar and PackedArr parameters (no Obj params yet).
    for (p, &aty) in func.params.iter().zip(arg_tys.iter()) {
        if p.by_ref || p.variadic || p.promoted != 0 || matches!(aty, ValTy::Obj(_)) {
            return None;
        }
        if let Some(ty) = &p.ty
            && !param_type_accepts_exact(ty, aty)
        {
            return None;
        }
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

    // Self-recursion only enabled for pure-scalar parameter signatures.
    let all_scalar_args = arg_tys.iter().all(|t| t.is_scalar());
    let self_lcname =
        if allow_self_call && all_scalar_args && func.scope.is_none() && !func.name.is_empty() {
            Some(func.name.to_ascii_lowercase())
        } else {
            None
        };

    // 1. Discover reachable ops from ip=0.
    let mut visited = vec![false; oa.ops.len()];
    let mut queue = VecDeque::new();
    visited[0] = true;
    queue.push_back(0usize);

    while let Some(ip) = queue.pop_front() {
        let op = &oa.ops[ip];
        if !is_func_op_supported(oa, ip, op) {
            return None;
        }
        for next in successors(ip, op) {
            if next < oa.ops.len() && !visited[next] {
                visited[next] = true;
                queue.push_back(next);
            }
        }
    }

    let reachable: Vec<usize> = (0..oa.ops.len()).filter(|&i| visited[i]).collect();

    // 2. Match self-call sequences.
    let self_calls = match_self_calls(oa, &reachable, self_lcname.as_deref(), arg_tys.len())?;
    let self_do_fcalls: HashSet<usize> = self_calls.iter().map(|c| c.do_fcall_ip).collect();
    for &ip in &reachable {
        if oa.ops[ip].code == Opcode::DoFcall && !self_do_fcalls.contains(&ip) {
            return None;
        }
    }

    // 3. Collect all touched slots.
    let mut all_slots_set = HashSet::<u32>::new();
    let mut write_slots = HashSet::<u32>::new();
    let mut arr_write_slots = HashSet::<u32>::new();
    for i in 0..arg_tys.len() {
        all_slots_set.insert(i as u32);
    }
    for &ip in &reachable {
        let op = &oa.ops[ip];
        collect_op_reads(oa, ip, op, &mut all_slots_set);
        collect_op_writes(op, &mut all_slots_set);
        collect_op_writes(op, &mut write_slots);
        if matches!(op.code, Opcode::AssignDim | Opcode::AssignDimOp) {
            if let Operand::Cv(s) = op.op1 {
                arr_write_slots.insert(s);
            } else {
                return None;
            }
        }
    }
    // Disallow overwriting an array parameter slot via Assign.
    for (i, &aty) in arg_tys.iter().enumerate() {
        if !aty.is_scalar() && write_slots.contains(&(i as u32)) {
            // Note: Recv writes the parameter slot once at entry; check any other write.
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

    let empty_props = HashMap::new();
    let empty_inlined_do = HashMap::new();
    let infer_ctx = InferCtx {
        self_do_fcalls: Some(&self_do_fcalls),
        self_ret_ty: expected_self_ret,
        declared_ret_mask: declared_ret_info,
        prop_accesses: &empty_props,
        inlined_methods: &[],
        inlined_do_fcalls: &empty_inlined_do,
    };
    infer_types_fixed_point(oa, &reachable, &mut slot_states, &infer_ctx)?;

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

    // 7. Determine concrete function return type across all reachable Return ops.
    let mut ret_ty: Option<Option<ScalarTy>> = None;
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
                let mut t = operand_ty(oa, op.op1, &slot_states)?.as_scalar()?;
                if let Some(m) = declared_ret_info {
                    if m & mask::DOUBLE != 0 && m & mask::LONG == 0 && t == ScalarTy::Int {
                        t = ScalarTy::Float;
                        ret_widen_float = true;
                    } else if !ret_mask_accepts(m, t) {
                        return None;
                    }
                }
                Some(t)
            };
            match ret_ty {
                None => ret_ty = Some(r),
                Some(prev) if prev == r => {}
                _ => return None,
            }
        }
    }
    let ret_ty = ret_ty?;
    if !typed_self_calls.is_empty() && ret_ty != expected_self_ret {
        return None;
    }

    // 8. Build compact slot table.
    let mut slots = Vec::with_capacity(all_slots.len());
    let mut slot_index = HashMap::with_capacity(all_slots.len());
    let mut arr_write_mask = 0u64;
    let mut scalar_mask = 0u64;
    for &s in &all_slots {
        let SlotState::Known(ty) = *slot_states.get(&s)? else {
            return None;
        };
        let idx = slots.len();
        slots.push((s, ty));
        slot_index.insert(s, idx);
        if ty.is_scalar() {
            scalar_mask |= 1u64 << idx;
        }
        if matches!(ty, ValTy::PackedArr(_)) && arr_write_slots.contains(&s) {
            arr_write_mask |= 1u64 << idx;
        }
    }

    let mut entry_mask = 0u64;
    for i in 0..arg_tys.len() {
        if let Some(&idx) = slot_index.get(&(i as u32)) {
            entry_mask |= 1u64 << idx;
        }
    }
    let (mut def_before, _) =
        compute_def_before(oa, 0, oa.ops.len() - 1, &reachable, &slot_index, entry_mask)?;
    for m in &mut def_before {
        *m &= scalar_mask;
    }

    Some(FuncPlan {
        param_tys: arg_tys.to_vec(),
        ret_ty,
        ret_widen_float,
        reachable,
        slots,
        slot_index,
        arr_write_mask,
        def_before,
        self_calls: typed_self_calls,
        uses_objects: false,
    })
}

// ---- Monomorphic straight-line method call matching & finalization ------------------------------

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

fn match_inlined_methods(
    oa: &OpArray,
    reachable: &[usize],
    frame_slots: &[Zval],
    frame_scope: Option<ClassId>,
) -> Option<Vec<RawInlinedMethod>> {
    let mut sites = Vec::new();
    let has_method_call = reachable.iter().any(|&ip| {
        matches!(
            oa.ops[ip].code,
            Opcode::InitMethodCall
                | Opcode::SendVal
                | Opcode::SendVar
                | Opcode::SendVarEx
                | Opcode::DoFcall
        )
    });
    if !has_method_call {
        return Some(sites);
    }

    struct Pending {
        init_ip: usize,
        obj_op: Operand,
        obj: ZObj,
        method: Rc<Func>,
        m_oa: Rc<OpArray>,
        args: Vec<(usize, Operand)>,
        declared_ret_ty: Option<ScalarTy>,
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
                    obj_op: op.op1,
                    obj: obj.clone(),
                    method,
                    m_oa,
                    args: Vec::new(),
                    declared_ret_ty,
                });
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                if !op.op2.is_unused() {
                    return None;
                }
                let top = stack.last_mut()?;
                top.args.push((ip, op.op1));
            }
            Opcode::DoFcall => {
                let p = stack.pop()?;
                if p.args.len() != p.method.params.len() {
                    return None;
                }
                // Disallow unused return mismatch: void method must have unused result.
                if p.declared_ret_ty.is_none() && !op.result.is_unused() {
                    return None;
                }
                sites.push(RawInlinedMethod {
                    init_ip: p.init_ip,
                    do_fcall_ip: ip,
                    obj_op: p.obj_op,
                    obj: p.obj,
                    method: p.method,
                    m_oa: p.m_oa,
                    arg_ops: p.args,
                    declared_ret_ty: p.declared_ret_ty,
                });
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

    // Ensure no jump lands strictly inside `(init_ip..=do_fcall_ip)`.
    let reachable_set: HashSet<usize> = reachable.iter().copied().collect();
    let mut jump_targets = HashSet::<usize>::new();
    for &ip in reachable {
        let op = &oa.ops[ip];
        if matches!(
            op.code,
            Opcode::Jmp | Opcode::JmpZ | Opcode::JmpNz | Opcode::JmpZEx | Opcode::JmpNzEx
        ) {
            let t = op.jmp as usize;
            if reachable_set.contains(&t) {
                jump_targets.insert(t);
            }
        }
    }
    for s in &sites {
        for mid in (s.init_ip + 1)..=s.do_fcall_ip {
            if jump_targets.contains(&mid) {
                return None;
            }
        }
    }
    Some(sites)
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

    // Walk straight-line method body up to the first Return op; allow at most 1 property write
    // so any deopt happens BEFORE mutating the object (100% exact replay from init_ip).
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
                // Only `$this->prop` (`op.op1.is_unused()`)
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
                if !matches!(acc.ty, ScalarTy::Int | ScalarTy::Float) {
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

    // Collect local slots of the method and run monomorphic scalar inference.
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
    let ctx = InferCtx {
        self_do_fcalls: None,
        self_ret_ty: None,
        declared_ret_mask,
        prop_accesses: &prop_accesses,
        inlined_methods: &[],
        inlined_do_fcalls: &empty_inlined_do,
    };
    infer_types_fixed_point(m_oa, &body_ips, &mut states, &ctx)?;

    // Determine return type from the Return op.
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

    // Verify every local read is initialized before use.
    let mut entry_mask = 0u64;
    for i in 0..arg_tys.len() {
        if let Some(&idx) = local_slot_index.get(&(i as u32)) {
            entry_mask |= 1u64 << idx;
        }
    }
    let _ = compute_def_before(
        m_oa,
        0,
        *body_ips.last()?,
        &body_ips,
        &local_slot_index,
        entry_mask,
    )?;

    Some(InlinedMethodSite {
        init_ip: raw.init_ip,
        do_fcall_ip: raw.do_fcall_ip,
        obj_op: raw.obj_op,
        class_id: raw.obj.ce().id,
        m_oa: raw.m_oa,
        arg_ops: typed_args,
        local_slots,
        local_slot_index,
        prop_accesses,
        ret_ty,
        ret_widen_float,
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
        ValTy::PackedArr(_) => ty.mask & mask::ARRAY != 0,
        ValTy::Obj(_) => false,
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

fn match_self_calls(
    oa: &OpArray,
    reachable: &[usize],
    self_lcname: Option<&[u8]>,
    expected_arity: usize,
) -> Option<Vec<SelfCallSite>> {
    let mut sites = Vec::new();
    let reachable_set: HashSet<usize> = reachable.iter().copied().collect();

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
        return Some(sites);
    }
    let self_name = self_lcname?;

    struct Pending {
        init_ip: usize,
        args: Vec<(usize, Operand, ScalarTy)>,
    }
    let mut stack: Vec<Pending> = Vec::new();
    for &ip in reachable {
        let op = &oa.ops[ip];
        match op.code {
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                let Operand::Const(c) = op.op2 else {
                    return None;
                };
                let matched = match oa.literals.get(c as usize) {
                    Some(Zval::Str(s)) => s.as_bytes().eq_ignore_ascii_case(self_name),
                    _ => false,
                };
                if !matched {
                    return None;
                }
                stack.push(Pending {
                    init_ip: ip,
                    args: Vec::new(),
                });
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                if !op.op2.is_unused() {
                    return None;
                }
                let top = stack.last_mut()?;
                top.args.push((ip, op.op1, ScalarTy::Int));
            }
            Opcode::DoFcall => {
                let pending = stack.pop()?;
                if pending.args.len() != expected_arity {
                    return None;
                }
                sites.push(SelfCallSite {
                    init_ip: pending.init_ip,
                    do_fcall_ip: ip,
                    arg_ops: pending.args,
                });
            }
            Opcode::Jmp
            | Opcode::JmpZ
            | Opcode::JmpNz
            | Opcode::JmpZEx
            | Opcode::JmpNzEx
            | Opcode::Return => {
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

    let mut jump_targets = HashSet::<usize>::new();
    for &ip in reachable {
        let op = &oa.ops[ip];
        if matches!(
            op.code,
            Opcode::Jmp | Opcode::JmpZ | Opcode::JmpNz | Opcode::JmpZEx | Opcode::JmpNzEx
        ) {
            let t = op.jmp as usize;
            if reachable_set.contains(&t) {
                jump_targets.insert(t);
            }
        }
    }
    for s in &sites {
        for mid in (s.init_ip + 1)..=s.do_fcall_ip {
            if jump_targets.contains(&mid) {
                return None;
            }
        }
    }

    Some(sites)
}

fn is_scalar_or_arr_op_supported(oa: &OpArray, ip: usize, op: &Op) -> bool {
    use Opcode::*;
    match op.code {
        Nop | Free | OpData | Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor
        | BwNot | BoolNot | Bool | QmAssign | CopyTmp | IsIdentical | IsNotIdentical | IsEqual
        | IsNotEqual | IsSmaller | IsSmallerOrEqual | Spaceship | Jmp | JmpZ | JmpNz | JmpZEx
        | JmpNzEx => true,
        Cast => matches!(op.ext, CAST_LONG | CAST_DOUBLE | CAST_BOOL),
        Assign => matches!(op.op1, Operand::Cv(_)) && op.op2 != Operand::Path,
        AssignOp => {
            matches!(op.op1, Operand::Cv(_))
                && matches!(
                    opcode_from_ext(op.ext),
                    Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor
                )
        }
        PreInc | PreDec | PostInc | PostDec => {
            matches!(op.op1, Operand::Cv(_)) && op.result != op.op1
        }
        Count => op.ext == 0 && matches!(op.op1, Operand::Cv(_)),
        FetchDimR => matches!(op.op1, Operand::Cv(_)),
        AssignDim => {
            matches!(op.op1, Operand::Cv(_))
                && !op.op2.is_unused()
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
        _ => false,
    }
}

fn is_loop_op_supported(oa: &OpArray, ip: usize, op: &Op) -> bool {
    if is_scalar_or_arr_op_supported(oa, ip, op) {
        return true;
    }
    use Opcode::*;
    match op.code {
        FetchObjR => matches!(op.op1, Operand::Cv(_)) && matches!(op.op2, Operand::Const(_)),
        AssignObj => {
            matches!(op.op1, Operand::Cv(_))
                && matches!(op.op2, Operand::Const(_))
                && op.result.is_unused()
                && op.ext == 0
                && ip + 1 < oa.ops.len()
                && oa.ops[ip + 1].code == Opcode::OpData
        }
        AssignObjOp => {
            matches!(op.op1, Operand::Cv(_))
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
            matches!(op.op1, Operand::Cv(_)) && matches!(op.op2, Operand::Const(_))
        }
        InitMethodCall => matches!(op.op1, Operand::Cv(_)) && matches!(op.op2, Operand::Const(_)),
        SendVal | SendVar | SendVarEx | DoFcall => true,
        _ => false,
    }
}

fn is_func_op_supported(oa: &OpArray, ip: usize, op: &Op) -> bool {
    if is_scalar_or_arr_op_supported(oa, ip, op) {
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
        JmpZ | JmpNz | JmpZEx | JmpNzEx => vec![ip + 1, op.jmp as usize],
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
        InitMethodCall | Count | FetchObjR | Return | VerifyReturnType | SendVal | SendVar
        | SendVarEx | JmpZ | JmpNz | JmpZEx | JmpNzEx | BwNot | BoolNot | Bool | Cast
        | QmAssign | CopyTmp => add(op.op1),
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
        AssignDim | AssignDimOp | AssignObj | AssignObjOp | PreIncObj | PostIncObj | PreDecObj
        | PostDecObj => {
            // Mutates container in-place; only `op.result` (if any) writes a frame slot.
            add(op.result);
        }
        _ => add(op.result),
    }
}

struct InferCtx<'a> {
    self_do_fcalls: Option<&'a HashSet<usize>>,
    self_ret_ty: Option<ScalarTy>,
    declared_ret_mask: Option<u32>,
    prop_accesses: &'a HashMap<usize, PropAccess>,
    inlined_methods: &'a [RawInlinedMethod],
    inlined_do_fcalls: &'a HashMap<usize, usize>,
}

fn operand_ty(oa: &OpArray, o: Operand, states: &HashMap<u32, SlotState>) -> Option<ValTy> {
    match o {
        Operand::Const(c) => oa
            .literals
            .get(c as usize)
            .and_then(ScalarTy::from_zval)
            .map(ValTy::Scalar),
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
) -> Option<()> {
    use Opcode::*;
    for _iter in 0..64 {
        let mut changed = false;
        let mut unresolved = false;
        for &ip in reachable {
            let op = &oa.ops[ip];
            match op.code {
                Nop | Free | OpData | Jmp | Return | InitFcallByName | InitNsFcallByName
                | InitMethodCall | SendVal | SendVar | SendVarEx => {}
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
                    let mut t = vt.as_scalar()?;
                    if let Some(m) = ctx.declared_ret_mask {
                        if m & mask::DOUBLE != 0 && m & mask::LONG == 0 && t == ScalarTy::Int {
                            t = ScalarTy::Float;
                        } else if !ret_mask_accepts(m, t) {
                            return None;
                        }
                    }
                    join_slot(states, op.result, ValTy::Scalar(t), &mut changed)?;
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
                    return None;
                }
                Count => {
                    let Some(vt) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if !matches!(vt, ValTy::PackedArr(_)) {
                        return None;
                    }
                    join_slot(
                        states,
                        op.result,
                        ValTy::Scalar(ScalarTy::Int),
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
                    let ValTy::PackedArr(elem_ty) = arr_v else {
                        return None;
                    };
                    if idx_v != ValTy::Scalar(ScalarTy::Int) {
                        return None;
                    }
                    join_slot(states, op.result, ValTy::Scalar(elem_ty), &mut changed)?;
                }
                AssignDim => {
                    let data_op = oa.ops.get(ip + 1)?;
                    let (Some(arr_v), Some(idx_v), Some(val_v)) = (
                        operand_ty(oa, op.op1, states),
                        operand_ty(oa, op.op2, states),
                        operand_ty(oa, data_op.op1, states),
                    ) else {
                        unresolved = true;
                        continue;
                    };
                    let ValTy::PackedArr(elem_ty) = arr_v else {
                        return None;
                    };
                    if idx_v != ValTy::Scalar(ScalarTy::Int) || val_v != ValTy::Scalar(elem_ty) {
                        return None;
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
                    let ValTy::PackedArr(elem_ty) = arr_v else {
                        return None;
                    };
                    if idx_v != ValTy::Scalar(ScalarTy::Int) {
                        return None;
                    }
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
                    join_slot(states, op.result, ValTy::Scalar(acc.ty), &mut changed)?;
                }
                AssignObj => {
                    let acc = ctx.prop_accesses.get(&ip)?;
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
                    if val_v != ValTy::Scalar(acc.ty) {
                        return None;
                    }
                }
                AssignObjOp => {
                    let acc = ctx.prop_accesses.get(&ip)?;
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
                    if binary_result_ty(opcode_from_ext(op.ext), acc.ty, rhs_ty)? != acc.ty {
                        return None;
                    }
                }
                PreIncObj | PostIncObj | PreDecObj | PostDecObj => {
                    let acc = ctx.prop_accesses.get(&ip)?;
                    if !matches!(acc.ty, ScalarTy::Int | ScalarTy::Float) {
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
                    join_slot(states, op.result, ValTy::Scalar(acc.ty), &mut changed)?;
                }
                Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor | IsIdentical
                | IsNotIdentical | IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual
                | Spaceship => {
                    let (Some(av), Some(bv)) = (
                        operand_ty(oa, op.op1, states),
                        operand_ty(oa, op.op2, states),
                    ) else {
                        unresolved = true;
                        continue;
                    };
                    let (a, b) = (av.as_scalar()?, bv.as_scalar()?);
                    let rty = binary_result_ty(op.code, a, b)?;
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
                    av.as_scalar()?;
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
                    let a = av.as_scalar()?;
                    let target = match op.ext {
                        CAST_LONG => {
                            if a == ScalarTy::Float {
                                return None;
                            }
                            ScalarTy::Int
                        }
                        CAST_DOUBLE => ScalarTy::Float,
                        CAST_BOOL => ScalarTy::Bool,
                        _ => return None,
                    };
                    join_slot(states, op.result, ValTy::Scalar(target), &mut changed)?;
                }
                QmAssign | CopyTmp => {
                    let Some(av) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    av.as_scalar()?;
                    join_slot(states, op.result, av, &mut changed)?;
                }
                Assign => {
                    let Some(v) = operand_ty(oa, op.op2, states) else {
                        unresolved = true;
                        continue;
                    };
                    v.as_scalar()?;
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
                    let (a, b) = (av.as_scalar()?, bv.as_scalar()?);
                    let rty = binary_result_ty(opcode_from_ext(op.ext), a, b)?;
                    if rty != a {
                        return None;
                    }
                    join_slot(states, op.op1, ValTy::Scalar(rty), &mut changed)?;
                    join_slot(states, op.result, ValTy::Scalar(rty), &mut changed)?;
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
                    av.as_scalar()?;
                }
                JmpZEx | JmpNzEx => {
                    let Some(av) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    av.as_scalar()?;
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
                if next >= start_ip && next <= end_ip {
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
                    exit_masks
                        .entry(next as u32)
                        .and_modify(|m| *m &= out)
                        .or_insert(out);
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
