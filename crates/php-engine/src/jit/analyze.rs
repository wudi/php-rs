//! Monomorphic scalar type inference and eligibility analysis for Tier-1 JIT.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::compile::expr::{CAST_BOOL, CAST_DOUBLE, CAST_LONG};
use crate::func::{Func, acc};
use crate::opcode::{Op, OpArray, Opcode, Operand};
use crate::types::mask;
use crate::vm::paths::opcode_from_ext;
use crate::zval::Zval;

use super::{MAX_JIT_SLOTS, ScalarTy};

/// Abstract lattice state for one PHP CV/TMP slot during inference.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SlotState {
    Uninit,
    Known(ScalarTy),
    Conflict,
}

impl SlotState {
    fn join(self, other: ScalarTy) -> Self {
        match self {
            SlotState::Uninit => SlotState::Known(other),
            SlotState::Known(cur) if cur == other => SlotState::Known(cur),
            _ => SlotState::Conflict,
        }
    }
}

/// Analyzed self-call site inside a recursive scalar function.
#[derive(Clone, Debug)]
pub struct SelfCallSite {
    pub init_ip: usize,
    pub do_fcall_ip: usize,
    pub arg_ops: Vec<(usize, Operand, ScalarTy)>,
}

/// Verified compilation plan for a scalar loop region `[header_ip..=backedge_ip]`.
pub struct LoopPlan {
    pub header_ip: usize,
    pub backedge_ip: usize,
    /// Reachable IPs inside `[header_ip..=backedge_ip]`, sorted.
    pub reachable: Vec<usize>,
    /// Ordered active slots: `(php_slot, ScalarTy)`.
    pub slots: Vec<(u32, ScalarTy)>,
    /// Map from `php_slot` to compact index `0..slots.len()`.
    pub slot_index: HashMap<u32, usize>,
    /// Bitmask of compact slot indices that must be loaded from `frame.slots` at entry.
    pub live_in_mask: u64,
    /// Bitmask of compact slot indices written anywhere in the region.
    pub written_mask: u64,
    /// Bitmask of definitely-valid slots right before each reachable IP (indexed by `ip - header_ip`).
    pub def_before: Vec<u64>,
    /// External exit targets `(exit_ip, valid_mask)` reachable from the loop.
    pub exits: Vec<(u32, u64)>,
}

/// Verified compilation plan for a whole scalar PHP user function.
pub struct FuncPlan {
    pub param_tys: Vec<ScalarTy>,
    pub ret_ty: Option<ScalarTy>,
    pub ret_widen_float: bool,
    pub reachable: Vec<usize>,
    pub slots: Vec<(u32, ScalarTy)>,
    pub slot_index: HashMap<u32, usize>,
    pub def_before: Vec<u64>,
    pub self_calls: Vec<SelfCallSite>,
}

/// Analyze whether a natural loop `[header_ip..=backedge_ip]` is eligible for
/// Cranelift OSR compilation given the live `frame_slots` at `header_ip`.
pub fn analyze_loop(
    oa: &OpArray,
    header_ip: usize,
    backedge_ip: usize,
    frame_slots: &[Zval],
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

    let mut exit_ips = HashSet::<u32>::new();
    while let Some(ip) = queue.pop_front() {
        let op = &oa.ops[ip];
        if !is_loop_op_supported(op) {
            return None;
        }
        for next in successors(ip, op) {
            if next >= header_ip && next <= backedge_ip {
                let idx = next - header_ip;
                if !visited[idx] {
                    visited[idx] = true;
                    queue.push_back(next);
                }
            } else {
                exit_ips.insert(next as u32);
            }
        }
    }
    if exit_ips.is_empty() {
        // Infinite loop with no static exit is still fine — deopt on timeout/signal handles it.
    }

    let reachable: Vec<usize> = (0..region_len)
        .filter(|&i| visited[i])
        .map(|i| header_ip + i)
        .collect();

    // 2. Collect all slots touched (read or written) inside the region.
    let mut read_slots = HashSet::<u32>::new();
    let mut write_slots = HashSet::<u32>::new();
    for &ip in &reachable {
        let op = &oa.ops[ip];
        collect_op_reads(op, &mut read_slots);
        collect_op_writes(op, &mut write_slots);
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

    // 3. Seed live-in slots from current runtime `frame_slots` (for any slot that is read
    // and might not be unconditionally defined before its read, OR any CV currently scalar).
    let mut slot_states: HashMap<u32, SlotState> = HashMap::new();
    let mut live_in_slots = HashSet::<u32>::new();
    for &s in &all_slots {
        if let Some(v) = frame_slots.get(s as usize) {
            if let Some(ty) = ScalarTy::from_zval(v) {
                // Only treat CVs (or read TMPs that are already live) as live-in.
                if (s as usize) < oa.vars.len() || read_slots.contains(&s) {
                    slot_states.insert(s, SlotState::Known(ty));
                    live_in_slots.insert(s);
                } else {
                    slot_states.insert(s, SlotState::Uninit);
                }
            } else if matches!(v, Zval::Undef) {
                slot_states.insert(s, SlotState::Uninit);
            } else {
                // Non-scalar value (String, Array, Obj, Ref, Null) in slot:
                // Reject if read anywhere inside the loop!
                if read_slots.contains(&s) {
                    return None;
                }
                slot_states.insert(s, SlotState::Uninit);
            }
        } else {
            return None;
        }
    }

    // 4. Fixed-point monomorphic scalar type inference over reachable ops.
    infer_types_fixed_point(oa, &reachable, &mut slot_states, None)?;

    // 5. Build compact slot table and verify every touched slot has a concrete ScalarTy.
    let mut slots = Vec::with_capacity(all_slots.len());
    let mut slot_index = HashMap::with_capacity(all_slots.len());
    for &s in &all_slots {
        let SlotState::Known(ty) = *slot_states.get(&s)? else {
            return None;
        };
        let idx = slots.len();
        slots.push((s, ty));
        slot_index.insert(s, idx);
    }

    let mut live_in_mask = 0u64;
    let mut written_mask = 0u64;
    for &(s, _) in &slots {
        let idx = slot_index[&s];
        if live_in_slots.contains(&s) {
            live_in_mask |= 1u64 << idx;
        }
        if write_slots.contains(&s) {
            written_mask |= 1u64 << idx;
        }
    }

    // 6. Definite-initialization dataflow so we never read an Uninit slot or
    // write back an unassigned slot on deopt.
    let (def_before, exit_masks) = compute_def_before(
        oa,
        header_ip,
        backedge_ip,
        &reachable,
        &slot_index,
        live_in_mask,
    )?;

    let mut exits: Vec<(u32, u64)> = exit_masks.into_iter().collect();
    exits.sort_by_key(|&(ip, _)| ip);

    Some(LoopPlan {
        header_ip,
        backedge_ip,
        reachable,
        slots,
        slot_index,
        live_in_mask,
        written_mask,
        def_before,
        exits,
    })
}

/// Analyze whether a PHP user function is eligible for whole-function Cranelift
/// JIT compilation given the runtime scalar types of its incoming arguments.
pub fn analyze_function(
    oa: &OpArray,
    func: &Func,
    arg_tys: &[ScalarTy],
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
            & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT | acc::CTOR | acc::HAS_HOOKS)
            != 0
    {
        return None;
    }
    if func.params.len() != arg_tys.len() || arg_tys.len() > 8 {
        return None;
    }
    for (p, &aty) in func.params.iter().zip(arg_tys.iter()) {
        if p.by_ref || p.variadic || p.promoted != 0 {
            return None;
        }
        if let Some(ty) = &p.ty {
            if !param_type_accepts_exact(ty, aty) {
                return None;
            }
        }
    }

    // Check declared return type compatibility (if any).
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

    // 1. Discover reachable ops from ip=0 and parse self-call sequences.
    let self_lcname = if allow_self_call && func.scope.is_none() && !func.name.is_empty() {
        Some(func.name.to_ascii_lowercase())
    } else {
        None
    };

    let mut visited = vec![false; oa.ops.len()];
    let mut queue = VecDeque::new();
    visited[0] = true;
    queue.push_back(0usize);

    while let Some(ip) = queue.pop_front() {
        let op = &oa.ops[ip];
        if !is_func_op_supported(op) {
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

    // 2. Match self-call sequences (InitFcallByName/InitNsFcallByName .. SendVal/SendVar .. DoFcall)
    // Only allow straight-line (non-branching inside a pending call) self-calls to keep lowering simple & sound.
    let self_calls = match_self_calls(oa, &reachable, self_lcname.as_deref(), arg_tys.len())?;

    // Build quick lookup of DoFcall IPs that are matched self calls.
    let self_do_fcalls: HashSet<usize> = self_calls.iter().map(|c| c.do_fcall_ip).collect();
    for &ip in &reachable {
        if oa.ops[ip].code == Opcode::DoFcall && !self_do_fcalls.contains(&ip) {
            return None;
        }
    }

    // 3. Collect all slots touched in reachable ops.
    let mut all_slots_set = HashSet::<u32>::new();
    for i in 0..arg_tys.len() {
        all_slots_set.insert(i as u32);
    }
    for &ip in &reachable {
        let op = &oa.ops[ip];
        collect_op_reads(op, &mut all_slots_set);
        collect_op_writes(op, &mut all_slots_set);
    }
    let mut all_slots: Vec<u32> = all_slots_set.into_iter().collect();
    all_slots.sort_unstable();
    if all_slots.len() > MAX_JIT_SLOTS {
        return None;
    }

    // 4. Determine expected return type for self-calls (required if recursive).
    let expected_self_ret = if !self_calls.is_empty() {
        // For recursive functions, deduce return type from declared return type or base-case Return ops.
        infer_recursive_ret_ty(oa, &reachable, arg_tys, declared_ret_info)?
    } else {
        None
    };

    // 5. Seed parameter slots and run fixed-point scalar type inference.
    let mut slot_states: HashMap<u32, SlotState> = HashMap::new();
    for &s in &all_slots {
        slot_states.insert(s, SlotState::Uninit);
    }
    for (i, &ty) in arg_tys.iter().enumerate() {
        slot_states.insert(i as u32, SlotState::Known(ty));
    }

    let self_call_ctx = SelfCallInferCtx {
        do_fcall_ips: &self_do_fcalls,
        ret_ty: expected_self_ret,
        declared_ret_mask: declared_ret_info,
    };
    infer_types_fixed_point(oa, &reachable, &mut slot_states, Some(&self_call_ctx))?;

    // 6. Verify all self-call arguments match `arg_tys` and populate `SelfCallSite::arg_ops` types.
    let mut typed_self_calls = Vec::with_capacity(self_calls.len());
    for mut sc in self_calls {
        for (idx, (_send_ip, operand, ty_slot)) in sc.arg_ops.iter_mut().enumerate() {
            let inferred = operand_ty(oa, *operand, &slot_states)?;
            if inferred != arg_tys[idx] {
                return None;
            }
            *ty_slot = inferred;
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
                let mut t = operand_ty(oa, op.op1, &slot_states)?;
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
    for &s in &all_slots {
        let SlotState::Known(ty) = *slot_states.get(&s)? else {
            return None;
        };
        let idx = slots.len();
        slots.push((s, ty));
        slot_index.insert(s, idx);
    }

    let mut entry_mask = 0u64;
    for i in 0..arg_tys.len() {
        if let Some(&idx) = slot_index.get(&(i as u32)) {
            entry_mask |= 1u64 << idx;
        }
    }
    let (def_before, _) =
        compute_def_before(oa, 0, oa.ops.len() - 1, &reachable, &slot_index, entry_mask)?;

    Some(FuncPlan {
        param_tys: arg_tys.to_vec(),
        ret_ty,
        ret_widen_float,
        reachable,
        slots,
        slot_index,
        def_before,
        self_calls: typed_self_calls,
    })
}

fn param_type_accepts_exact(ty: &crate::types::TypeDecl, aty: ScalarTy) -> bool {
    if !ty.classes.is_empty() {
        return false;
    }
    if ty.mask & mask::MIXED != 0 {
        return true;
    }
    match aty {
        ScalarTy::Int => ty.mask & mask::LONG != 0,
        ScalarTy::Float => ty.mask & mask::DOUBLE != 0,
        ScalarTy::Bool => ty.mask & mask::BOOL == mask::BOOL,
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
    // Untyped recursive function (e.g. `function fib($n) { if ($n <= 1) return $n; ... }`):
    // check any Return op returning a parameter or literal!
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

    // Check if any call op exists at all.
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

    // Walk reachable ops in order; disallow branches while a call is open.
    struct Pending {
        init_ip: usize,
        args: Vec<(usize, Operand, ScalarTy)>,
    }
    let mut stack: Vec<Pending> = Vec::new();
    for &ip in reachable {
        let op = &oa.ops[ip];
        match op.code {
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                // Verify target name matches `self_name` (`op.op2` is the literal index).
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
                // Disallow named arguments in Tier-1 JIT self-calls.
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
            _ => {
                // Also ensure no jump lands inside a pending call sequence.
            }
        }
    }
    if !stack.is_empty() {
        return None;
    }

    // Verify no jump target lands strictly inside `(init_ip..=do_fcall_ip)`.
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

fn is_loop_op_supported(op: &Op) -> bool {
    use Opcode::*;
    match op.code {
        Nop | Free | Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor | BwNot
        | BoolNot | Bool | QmAssign | CopyTmp | IsIdentical | IsNotIdentical | IsEqual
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
        _ => false,
    }
}

fn is_func_op_supported(op: &Op) -> bool {
    if is_loop_op_supported(op) {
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

fn collect_op_reads(op: &Op, out: &mut HashSet<u32>) {
    use Opcode::*;
    let mut add = |o: Operand| {
        if let Operand::Cv(i) | Operand::Tmp(i) = o {
            out.insert(i);
        }
    };
    match op.code {
        Nop | Free | Jmp | Recv | RecvInit | InitFcallByName | InitNsFcallByName | DoFcall => {}
        Assign => add(op.op2),
        AssignOp | PreInc | PreDec | PostInc | PostDec => {
            add(op.op1);
            add(op.op2);
        }
        Return | VerifyReturnType | SendVal | SendVar | SendVarEx | JmpZ | JmpNz | JmpZEx
        | JmpNzEx | BwNot | BoolNot | Bool | Cast | QmAssign | CopyTmp => add(op.op1),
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
        _ => add(op.result),
    }
}

struct SelfCallInferCtx<'a> {
    do_fcall_ips: &'a HashSet<usize>,
    ret_ty: Option<ScalarTy>,
    declared_ret_mask: Option<u32>,
}

fn operand_ty(oa: &OpArray, o: Operand, states: &HashMap<u32, SlotState>) -> Option<ScalarTy> {
    match o {
        Operand::Const(c) => oa.literals.get(c as usize).and_then(ScalarTy::from_zval),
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
            // Only float-involved division has a static scalar result type in PHP.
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
    ty: ScalarTy,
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
    func_ctx: Option<&SelfCallInferCtx<'_>>,
) -> Option<()> {
    use Opcode::*;
    for _iter in 0..64 {
        let mut changed = false;
        let mut unresolved = false;
        for &ip in reachable {
            let op = &oa.ops[ip];
            match op.code {
                Nop | Free | Jmp | Return | InitFcallByName | InitNsFcallByName | SendVal
                | SendVar | SendVarEx => {}
                Recv | RecvInit => {
                    // Parameter slot was already seeded from arg_tys.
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
                        // Void return check (unreachable or void function)
                        if !op.result.is_unused() {
                            return None;
                        }
                        continue;
                    }
                    let Some(mut t) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if let Some(ctx) = func_ctx
                        && let Some(m) = ctx.declared_ret_mask
                    {
                        if m & mask::DOUBLE != 0 && m & mask::LONG == 0 && t == ScalarTy::Int {
                            t = ScalarTy::Float;
                        } else if !ret_mask_accepts(m, t) {
                            return None;
                        }
                    }
                    join_slot(states, op.result, t, &mut changed)?;
                }
                DoFcall => {
                    let ctx = func_ctx?;
                    if !ctx.do_fcall_ips.contains(&ip) {
                        return None;
                    }
                    if let Some(rty) = ctx.ret_ty {
                        join_slot(states, op.result, rty, &mut changed)?;
                    } else if !op.result.is_unused() {
                        return None;
                    }
                }
                Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor | IsIdentical
                | IsNotIdentical | IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual
                | Spaceship => {
                    let (Some(a), Some(b)) = (
                        operand_ty(oa, op.op1, states),
                        operand_ty(oa, op.op2, states),
                    ) else {
                        unresolved = true;
                        continue;
                    };
                    let rty = binary_result_ty(op.code, a, b)?;
                    join_slot(states, op.result, rty, &mut changed)?;
                }
                BwNot => {
                    let Some(a) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if a != ScalarTy::Int {
                        return None;
                    }
                    join_slot(states, op.result, ScalarTy::Int, &mut changed)?;
                }
                BoolNot | Bool => {
                    let Some(_) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    join_slot(states, op.result, ScalarTy::Bool, &mut changed)?;
                }
                Cast => {
                    let Some(a) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    let target = match op.ext {
                        CAST_LONG => {
                            // Only Int/Bool -> Int (Float -> Int may emit PHP 8.5 warning).
                            if a == ScalarTy::Float {
                                return None;
                            }
                            ScalarTy::Int
                        }
                        CAST_DOUBLE => ScalarTy::Float,
                        CAST_BOOL => ScalarTy::Bool,
                        _ => return None,
                    };
                    join_slot(states, op.result, target, &mut changed)?;
                }
                QmAssign | CopyTmp => {
                    let Some(a) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    join_slot(states, op.result, a, &mut changed)?;
                }
                Assign => {
                    let Some(v) = operand_ty(oa, op.op2, states) else {
                        unresolved = true;
                        continue;
                    };
                    join_slot(states, op.op1, v, &mut changed)?;
                    join_slot(states, op.result, v, &mut changed)?;
                }
                AssignOp => {
                    let (Some(a), Some(b)) = (
                        operand_ty(oa, op.op1, states),
                        operand_ty(oa, op.op2, states),
                    ) else {
                        unresolved = true;
                        continue;
                    };
                    let rty = binary_result_ty(opcode_from_ext(op.ext), a, b)?;
                    if rty != a {
                        // Target CV would change type (e.g. Int += Float -> Float); reject in Tier-1.
                        return None;
                    }
                    join_slot(states, op.op1, rty, &mut changed)?;
                    join_slot(states, op.result, rty, &mut changed)?;
                }
                PreInc | PreDec | PostInc | PostDec => {
                    let Some(a) = operand_ty(oa, op.op1, states) else {
                        unresolved = true;
                        continue;
                    };
                    if !matches!(a, ScalarTy::Int | ScalarTy::Float) {
                        return None;
                    }
                    join_slot(states, op.op1, a, &mut changed)?;
                    join_slot(states, op.result, a, &mut changed)?;
                }
                JmpZ | JmpNz => {
                    if operand_ty(oa, op.op1, states).is_none() {
                        unresolved = true;
                    }
                }
                JmpZEx | JmpNzEx => {
                    if operand_ty(oa, op.op1, states).is_none() {
                        unresolved = true;
                        continue;
                    }
                    join_slot(states, op.result, ScalarTy::Bool, &mut changed)?;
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
/// Also checks that every read operand is definitely initialized (never `Undef`).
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

    // Verify every read in every reachable op is definitely initialized!
    for &ip in reachable {
        let idx = ip - start_ip;
        let in_mask = def_in[idx];
        let mut reads = HashSet::new();
        collect_op_reads(&oa.ops[ip], &mut reads);
        for s in reads {
            let si = *slot_index.get(&s)?;
            if (in_mask & (1u64 << si)) == 0 {
                return None;
            }
        }
    }

    Some((def_in, exit_masks))
}
