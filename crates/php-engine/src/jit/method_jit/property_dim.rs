//! Borrow a declared array property for an immediately following dimension
//! operation. The normal opcodes remain available at every resume point.

use super::array_dim::{emit_string_offset, integer_offset_candidate};
use super::guarded_read::{Membership, same_key, ternary_result};
use super::{
    ARG0, ARG1, ARG2, ARG3, Assembler, CALL_TMP, Cond, Label, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3,
    MJ_SCR5, MJ_SLOTS, MJ_THIS, MJ_THIS_PROPS, OFF_CV_PROPS, RET0, Reg, SP, ZvalAbi,
    emit_guard_obj_slot_writable, emit_guard_scalar_slot, emit_operand_ptr, emit_store_bool_const,
    emit_store_undef,
};
use crate::array::{ArrayHandle, numeric_key};
use crate::class::ClassId;
use crate::jit::abi::query;
use crate::jit::abi::{jit_guarded_dim, overwrite_scalar_slot};
use crate::opcode::{Op, OpArray, Opcode, Operand, path_base};
use crate::zval::Zval;

fn literal_name(oa: &OpArray, operand: Operand) -> Option<&crate::zval::ZStr> {
    let Operand::Const(i) = operand else {
        return None;
    };
    let Zval::Str(name) = oa.literals.get(i as usize)? else {
        return None;
    };
    Some(name)
}

/// An isset() followed by a short-circuit branch may test the same
/// property and key that the next expression reads. Only cross boolean
/// copies, never an operation that can change the array or the key.
fn guarded_fetch(oa: &OpArray, ip: usize) -> Option<usize> {
    let ops = &oa.ops;
    let name = literal_name(oa, ops[ip].op2)?;
    let test = &ops[ip + 1];
    if test.code != Opcode::IssetIsEmptyDimObj || test.ext & 1 != 0 {
        return None;
    }
    let mut condition = test.result;
    let mut at = ip + 2;
    while let Some(copy) = ops.get(at)
        && matches!(copy.code, Opcode::QmAssign | Opcode::Bool)
        && copy.op1 == condition
        && matches!(copy.result, Operand::Tmp(_))
    {
        condition = copy.result;
        at += 1;
    }
    let [branch, prop, fetch, _, ..] = ops.get(at..)? else {
        return None;
    };
    if branch.op1 != condition
        || branch.jmp as usize <= at + 2
        || !matches!(
            (branch.code, branch.result),
            (Opcode::JmpZ, Operand::Unused) | (Opcode::JmpZEx, Operand::Tmp(_))
        )
        || prop.code != Opcode::FetchObjR
        || !prop.op1.is_unused()
        || !matches!(prop.result, Operand::Tmp(_))
        || literal_name(oa, prop.op2)? != name
        || fetch.code != Opcode::FetchDimR
        || fetch.op1 != prop.result
        || !same_key(&oa.literals, test.op2, fetch.op2)
        || !matches!(fetch.result, Operand::Tmp(_))
        || branch.result == fetch.result
    {
        return None;
    }
    Some(at + 2)
}

/// Recognize `$v = $this->a[$k]; unset($this->a[$k]); $this->a[$k] = $v;`.
/// Require a declared writable property and distinct local variables. In
/// particular, assigning to the key itself would change the unset operand.
fn reinsert(oa: &OpArray, ip: usize, scope: crate::class::ClassId) -> Option<u32> {
    let [
        read,
        dim,
        save,
        begin1,
        prop1,
        unset,
        begin2,
        prop2,
        assign,
        data,
        ..,
    ] = &oa.ops[ip..]
    else {
        return None;
    };
    let (Operand::Cv(key), Operand::Cv(value)) = (dim.op2, save.op1) else {
        return None;
    };
    let name = literal_name(oa, read.op2)?;
    let same_path = |begin: &Op, prop: &Op| {
        begin.code == Opcode::PathBegin
            && begin.ext == path_base::THIS
            && begin.op1.is_unused()
            && prop.code == Opcode::PathObj
            && prop.op1 == Operand::Path
            && literal_name(oa, prop.op2) == Some(name)
    };
    if read.code != Opcode::FetchObjR
        || dim.code != Opcode::FetchDimR
        || key == value
        || save.code != Opcode::Assign
        || save.op2 != dim.result
        || !save.result.is_unused()
        || !same_path(begin1, prop1)
        || !same_path(begin2, prop2)
        || unset.code != Opcode::UnsetDim
        || unset.op1 != Operand::Path
        || unset.op2 != dim.op2
        || !unset.result.is_unused()
        || assign.code != Opcode::AssignDim
        || assign.op1 != Operand::Path
        || assign.op2 != dim.op2
        || assign.ext != 0
        || !assign.result.is_unused()
        || data.code != Opcode::OpData
        || data.op1 != save.op1
    {
        return None;
    }
    crate::class::query_class_by_id(scope, |ce| {
        let info = ce.props.get(name)?;
        (info.ce == ce.id
            && !info.has_hooks()
            && !info.is_readonly()
            && !info.is_static()
            && !info.is_virtual())
        .then_some(value)
    })?
}

const REINSERTED: usize = 1;
const SAVED: usize = 2;

/// Only an interior string bucket with spare capacity can move in one
/// probe. In particular, deleting the tail clamps cursors and can trim
/// preceding holes. Save the read on other hits and resume at the unset.
extern "C" fn read_reinsert(container: &mut Zval, key: &Zval, dst: &mut Zval) -> usize {
    if !crate::vm::execute::slot_is_safe_overwrite(dst) {
        return 0;
    }
    if let Zval::Str(name) = key
        && numeric_key(name).is_none()
        && let Some(value) = super::dim_write::with_array_container_mut(container, |owner| {
            ArrayHandle::get_mut(owner)?.try_reinsert_zstr(name)
        })
    {
        overwrite_scalar_slot(dst, value);
        return REINSERTED;
    }
    save_before_unset(container, key, dst)
}

#[inline(never)]
fn save_before_unset(container: &Zval, key: &Zval, dst: &mut Zval) -> usize {
    let mut out = std::mem::MaybeUninit::uninit();
    if jit_guarded_dim::<false>(container, key, &mut out) != 1 {
        return 0;
    }
    // SAFETY: a hit initialized the output with a by-value read.
    let value = unsafe { out.assume_init() };
    if matches!(value, Zval::Undef | Zval::Indirect(_) | Zval::Ref(_)) {
        return 0;
    }
    overwrite_scalar_slot(dst, value);
    #[cfg(test)]
    SAVED_READS.set(SAVED_READS.get() + 1);
    SAVED
}

pub(super) fn emit(
    a: &mut Assembler,
    abi: &ZvalAbi,
    oa: &OpArray,
    scope: Option<crate::class::ClassId>,
    ip: usize,
    slot: usize,
    labels: &[Label],
) {
    // A validated reinsert consumes the entire read/write sequence. Avoid
    // probing a string offset and guarding the same result before that write.
    let move_key = scope.and_then(|id| Some((id, reinsert(oa, ip, id)?, *labels.get(ip + 10)?)));
    if move_key.is_none() {
        emit_property_offset(a, abi, oa, ip, (MJ_THIS_PROPS, slot as u32), scope, labels);
    }
    let [read, dim, ..] = &oa.ops[ip..] else {
        return;
    };
    let (Operand::Tmp(tmp), Operand::Tmp(dst)) = (read.result, dim.result) else {
        return;
    };
    if dim.op1 != read.result
        || !matches!(dim.op2, Operand::Cv(_) | Operand::Const(_))
        || ip + 2 >= labels.len()
    {
        return;
    }
    let helper = match dim.code {
        Opcode::FetchDimR | Opcode::FetchDimIs => {
            query::read(dim.code == Opcode::FetchDimIs, false)
        }
        Opcode::IssetIsEmptyDimObj if dim.ext & 1 == 0 => {
            query::dimension::<{ query::ISSET }> as *const ()
        }
        Opcode::IssetIsEmptyDimObj => query::dimension::<{ query::EMPTY }> as *const (),
        _ => return,
    };
    let fallback = a.label();
    // The caller has checked the receiver, property table and first TMP.
    // Undefined properties and references still need the normal fetch.
    // The writable reinsert bridge checks the live array tag itself.
    if move_key.is_none() {
        a.ldrb_slot(MJ_SCR0, MJ_THIS_PROPS, slot as u32, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_arr as u16);
        a.b_cond(Cond::Ne, fallback);
    }
    if tmp != dst {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, fallback);
    }
    if let Some(fetch) = guarded_fetch(oa, ip) {
        // The first two slots were guarded above. A short-circuit
        // expression can reuse a boolean TMP from an earlier condition.
        let mut checked = vec![tmp, dst];
        for op in &oa.ops[ip + 2..=fetch] {
            if let Operand::Tmp(t) = op.result
                && !checked.contains(&t)
            {
                checked.push(t);
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, t, fallback);
            }
        }
        a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
        emit_operand_ptr(a, dim.op2, ARG1);
        emit_operand_ptr(a, oa.ops[fetch].result, ARG2);
        a.call_abs(
            CALL_TMP,
            query::dimension::<{ query::NON_NULL }> as *const () as usize,
        );
        a.cbz(RET0, fallback);
        let missing = a.label();
        a.cmp_imm(RET0, 1);
        a.b_cond(Cond::Ne, missing);
        let branch_result = oa.ops[fetch - 2].result;
        for t in checked {
            if Operand::Tmp(t) != branch_result && Operand::Tmp(t) != oa.ops[fetch].result {
                emit_store_undef(a, abi, MJ_SLOTS, t);
            }
        }
        if let Operand::Tmp(t) = branch_result {
            emit_store_bool_const(a, abi, MJ_SLOTS, t, true);
        }
        a.b(labels[fetch + 1]);
        a.bind(missing);
        if tmp != dst {
            emit_store_undef(a, abi, MJ_SLOTS, tmp);
        }
        emit_store_bool_const(a, abi, MJ_SLOTS, dst, false);
        a.b(labels[ip + 2]);
    } else if let Some((scope, local, done)) = move_key {
        // A subclass can change the write visibility or install a setter.
        a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
        a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
        a.cmp_u32(MJ_SCR0, scope, MJ_SCR1);
        a.b_cond(Cond::Ne, fallback);
        // The property read already rejected blocked object flags. Only
        // overflow slots need to test another bit in the object header.
        if slot < 8 {
            super::properties::emit_guard_inline_flags(a, abi, MJ_THIS, slot, fallback);
        } else {
            emit_guard_obj_slot_writable(a, abi, MJ_THIS, slot, fallback);
        }
        a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
        emit_operand_ptr(a, dim.op2, ARG1);
        a.slot_addr(ARG2, MJ_SLOTS, local);
        a.call_abs(CALL_TMP, read_reinsert as *const () as usize);
        a.cbz(RET0, fallback);
        emit_store_undef(a, abi, MJ_SLOTS, dst);
        if tmp != dst {
            emit_store_undef(a, abi, MJ_SLOTS, tmp);
        }
        a.cmp_imm(RET0, REINSERTED as u16);
        a.b_cond(Cond::Eq, done);
        a.b(labels[ip + 3]);
    } else {
        a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
        emit_operand_ptr(a, dim.op2, ARG1);
        a.slot_addr(ARG2, MJ_SLOTS, dst);
        a.call_abs(CALL_TMP, helper as usize);
        a.cbz(RET0, fallback);
        if tmp != dst {
            emit_store_undef(a, abi, MJ_SLOTS, tmp);
        }
        a.b(labels[ip + 2]);
    }
    a.bind(fallback);
}

#[cfg(test)]
thread_local! {
    static SAVED_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MAPPED_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static KEY_ASSIGNMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Only an integer or string offset can succeed. Commit the mapped
/// owner directly to the CV without general destruction of the old key.
#[inline(always)]
fn map_key<const ISSET: bool>(container: &Zval, key: &mut Zval) -> usize {
    // Keep the old key live through its own probe. The bridge writes only
    // on a hit and handles reference buckets outside the plain copy path.
    let mut mapped = std::mem::MaybeUninit::uninit();
    let status = jit_guarded_dim::<ISSET>(container, key, &mut mapped);
    if status != 1 {
        return status;
    }
    // SAFETY: status 1 transfers exactly one initialized value.
    match unsafe { mapped.assume_init() } {
        Zval::Undef | Zval::Ref(_) | Zval::Indirect(_) => 0,
        value => {
            #[cfg(test)]
            KEY_ASSIGNMENTS.set(KEY_ASSIGNMENTS.get() + 1);
            overwrite_scalar_slot(key, value);
            1
        }
    }
}

extern "C" fn replace_key<const ISSET: bool>(container: &Zval, key: &mut Zval) -> usize {
    map_key::<ISSET>(container, key)
}

/// After replacing the key, failure of the second read must resume at
/// that read, never at the initial probe. An undefined offset, for example,
/// may run a warning handler that observes the updated local.
const MAPPED_HIT: usize = 3;

extern "C" fn replace_and_read<const ISSET: bool>(
    container: &Zval,
    key: &mut Zval,
    source: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> usize {
    let status = map_key::<ISSET>(container, key);
    if status != 1 {
        return status;
    }
    // The first borrow has ended even when the properties share a table.
    // Use the ABI's direct slot copy, including its cold reference read.
    if jit_guarded_dim::<false>(source, key, out) != 1 {
        return 1;
    }
    #[cfg(test)]
    MAPPED_READS.set(MAPPED_READS.get() + 1);
    MAPPED_HIT
}

struct MappedRead {
    slot: u32,
    dst: u32,
    done: Label,
}

impl MappedRead {
    /// Reuse only the same two guarded temporaries. Both property reads
    /// must use the plain property table proven by the method prologue.
    fn analyze(oa: &OpArray, scope: Option<ClassId>, ip: usize, labels: &[Label]) -> Option<Self> {
        let [first, read, assign, prop, fetch, ..] = oa.ops.get(ip..)? else {
            return None;
        };
        let Operand::Tmp(dst) = fetch.result else {
            return None;
        };
        if !first.op1.is_unused()
            || prop.code != Opcode::FetchObjR
            || !prop.op1.is_unused()
            || prop.result != first.result
            || fetch.code != Opcode::FetchDimR
            || fetch.ext != 0
            || fetch.op1 != prop.result
            || fetch.op2 != assign.op1
            || fetch.result != read.result
            || fetch.result == prop.result
        {
            return None;
        }
        let slot = super::declared_this_prop_slot(scope, prop.op2, &oa.literals)?;
        Some(Self {
            slot: slot as u32,
            dst,
            done: *labels.get(ip + 5)?,
        })
    }
}

/// Identify the true edge of a property membership test. Only boolean
/// conversions may separate the probe and the branch. In particular a
/// negated test can jump over arbitrary code on the *other* edge.
struct PropertyProbe {
    key: Operand,
    isset: bool,
    // None forwards the value directly to the key CV.
    value: Option<u32>,
    mapped: Option<MappedRead>,
    shared_with_this: Option<(ClassId, u32)>,
    unused: Vec<u32>,
    hit: Label,
    missing: Label,
}

impl PropertyProbe {
    fn analyze(oa: &OpArray, scope: Option<ClassId>, ip: usize, labels: &[Label]) -> Option<Self> {
        let ops = &oa.ops;
        let prop = &ops[ip];
        if !matches!(prop.op2, Operand::Const(_)) {
            return None;
        }
        let test = &ops[ip + 1];
        let (key, isset) = match test.code {
            Opcode::ArrayKeyExists if test.op2 == prop.result => (test.op1, false),
            Opcode::IssetIsEmptyDimObj if test.ext & 1 == 0 && test.op1 == prop.result => {
                (test.op2, true)
            }
            _ => return None,
        };
        if !matches!(key, Operand::Cv(_) | Operand::Const(_)) {
            return None;
        }
        let Membership {
            branch: at,
            hit: read,
            miss: missing,
        } = Membership::analyze(ops, ip + 1)?;
        let [again, fetch, ..] = ops.get(read..)? else {
            return None;
        };
        if again.code != Opcode::FetchObjR
            || !same_key(&oa.literals, prop.op2, again.op2)
            || fetch.code != Opcode::FetchDimR
            || fetch.op1 != again.result
            || !same_key(&oa.literals, key, fetch.op2)
        {
            return None;
        }
        // A local and $this may share a copy-on-write array. Prove the
        // implicit read independently, then compare the live handles.
        let shared_with_this = if again.op1 == prop.op1 {
            None
        } else if matches!(prop.op1, Operand::Cv(_)) && again.op1.is_unused() {
            let id = scope?;
            let ce = crate::class::class_by_id(id);
            let info = ce.props.get(literal_name(oa, again.op2)?)?;
            if info.ce != id
                || info.is_static()
                || info.is_virtual()
                || info.has_hooks()
                || ce.has_internal_property_handlers
                || info.flags & super::acc::DEPRECATED != 0
            {
                return None;
            }
            Some((id, info.slot))
        } else {
            return None;
        };
        let Operand::Tmp(value) = fetch.result else {
            return None;
        };
        let replace = matches!(key, Operand::Cv(_))
            && ops.get(read + 2).is_some_and(|assign| {
                assign.code == Opcode::Assign
                    && assign.op1 == key
                    && assign.op2 == fetch.result
                    && assign.result.is_unused()
            });
        let mapped = if shared_with_this.is_none() && replace && again.result == prop.result {
            MappedRead::analyze(oa, scope, read, labels)
        } else {
            None
        };
        let ternary = ternary_result(ops, read + 1);
        // Straight-line isset on $this already has a short-circuit lowering.
        if ternary.is_none()
            && !replace
            && isset
            && prop.op1.is_unused()
            && read == at + 1
            && guarded_fetch(oa, ip).is_some()
        {
            return None;
        }
        let mut unused = Vec::new();
        for op in ops[ip + 1..at].iter().chain([again, fetch]) {
            let Operand::Tmp(tmp) = op.result else {
                return None;
            };
            if op.result != prop.result && !unused.contains(&tmp) {
                unused.push(tmp);
            }
        }
        let (value, hit) = ternary.unwrap_or((value, read + 2 + usize::from(replace)));
        if ternary.is_some() && Operand::Tmp(value) != prop.result && !unused.contains(&value) {
            unused.push(value);
        }
        Some(Self {
            key,
            isset,
            value: (!replace).then_some(value),
            mapped,
            shared_with_this,
            unused,
            hit: *labels.get(hit)?,
            missing: *labels.get(missing)?,
        })
    }

    fn emit(&self, a: &mut Assembler, abi: &ZvalAbi, base: Reg, slot: u32, tmp: u32) {
        let fallback = a.label();
        if let Some((class, other)) = self.shared_with_this {
            a.cbz(MJ_THIS_PROPS, fallback);
            a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
            a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
            a.cmp_u32(MJ_SCR0, class, MJ_SCR1);
            a.b_cond(Cond::Ne, fallback);
            a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
            a.mov_imm64(MJ_SCR1, super::BLOCKED_OBJ_FLAGS as u64);
            a.tst_w(MJ_SCR0, MJ_SCR1);
            a.b_cond(Cond::Ne, fallback);
            for (table, index) in [(base, slot), (MJ_THIS_PROPS, other)] {
                a.ldrb_slot(MJ_SCR0, table, index, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.tag_arr.into());
                a.b_cond(Cond::Ne, fallback);
            }
            a.ldr_slot_payload(MJ_SCR0, base, slot, MJ_SCR3);
            a.ldr_slot_payload(MJ_SCR1, MJ_THIS_PROPS, other, MJ_SCR3);
            a.cmp(MJ_SCR0, MJ_SCR1);
            a.b_cond(Cond::Ne, fallback);
        }
        // No skipped instruction may own a live temporary. A missing key
        // never writes the destination, even if it aliases the first TMP.
        for &t in &self.unused {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, t, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
            a.b_cond(Cond::Ne, fallback);
        }
        a.slot_addr(ARG0, base, slot);
        emit_operand_ptr(a, self.key, ARG1);
        let helper = if let Some(value) = self.value {
            a.slot_addr(ARG2, MJ_SLOTS, value);
            if self.isset {
                query::dimension::<{ query::NON_NULL }> as *const ()
            } else {
                query::dimension::<{ query::GUARDED }> as *const ()
            }
        } else if let Some(read) = &self.mapped {
            a.slot_addr(ARG2, base, read.slot);
            a.slot_addr(ARG3, MJ_SLOTS, read.dst);
            if self.isset {
                replace_and_read::<true> as *const ()
            } else {
                replace_and_read::<false> as *const ()
            }
        } else if self.isset {
            replace_key::<true> as *const ()
        } else {
            replace_key::<false> as *const ()
        };
        a.call_abs(CALL_TMP, helper as usize);
        if base == MJ_SCR5 {
            a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
        }
        a.cbz(RET0, fallback);
        if Some(tmp) != self.value {
            emit_store_undef(a, abi, MJ_SLOTS, tmp);
        }
        if let Some(read) = &self.mapped {
            a.cmp_imm(RET0, MAPPED_HIT as u16);
            a.b_cond(Cond::Eq, read.done);
        }
        a.cmp_imm(RET0, 1);
        a.b_cond(Cond::Eq, self.hit);
        if Some(tmp) == self.value {
            emit_store_undef(a, abi, MJ_SLOTS, tmp);
        }
        a.b(self.missing);
        a.bind(fallback);
    }
}

/// Forward a non-null array element directly to the result of ?? or ??=.
/// The null edge enters the original fallback expression, which may have
/// arbitrary side effects. Keep both bytecode entries for independent entry,
/// unsupported offsets and non-array containers.
pub(super) fn emit_coalesced_offset(
    a: &mut Assembler,
    abi: &ZvalAbi,
    ops: &[Op],
    ip: usize,
    labels: &[Label],
    base: Reg,
    slot: u32,
) {
    let [dim, test, _, ..] = &ops[ip..] else {
        return;
    };
    let (Operand::Tmp(tmp), Operand::Tmp(dst)) = (dim.result, test.result) else {
        return;
    };
    if dim.code != Opcode::FetchDimIs
        || dim.ext != 0
        || !matches!(dim.op2, Operand::Cv(_) | Operand::Const(_))
        || test.code != Opcode::Coalesce
        || test.op1 != dim.result
        || test.jmp as usize <= ip + 1
        || test.jmp as usize >= labels.len()
    {
        return;
    }
    // Skipped temporaries must already be empty. The property path has
    // guarded its first slot as scalar, so clear it after a committed read.
    let property = match dim.op1 {
        Operand::Tmp(t) if t != dst => Some(t),
        Operand::Tmp(_) => return,
        _ => None,
    };
    let miss = a.label();
    if tmp != dst && property != Some(tmp) {
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, tmp, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
        a.b_cond(Cond::Ne, miss);
    }
    emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, miss);
    a.slot_addr(ARG0, base, slot);
    emit_operand_ptr(a, dim.op2, ARG1);
    a.slot_addr(ARG2, MJ_SLOTS, dst);
    a.call_abs(
        CALL_TMP,
        query::dimension::<{ query::NON_NULL }> as *const () as usize,
    );
    if base == MJ_SCR5 {
        a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
    }
    a.cbz(RET0, miss);
    if let Some(t) = property {
        emit_store_undef(a, abi, MJ_SLOTS, t);
    }
    a.cmp_imm(RET0, 1);
    a.b_cond(Cond::Eq, labels[test.jmp as usize]);
    if tmp == dst {
        emit_store_undef(a, abi, MJ_SLOTS, tmp);
    }
    a.b(labels[ip + 2]);
    a.bind(miss);
}

/// Borrow the guarded property through a callback-free read. The caller
/// has already checked the property temporary. Keep both original opcode
/// entries for misses, including uninitialized, hooked and reference reads.
pub(super) fn emit_property_offset(
    a: &mut Assembler,
    abi: &ZvalAbi,
    oa: &OpArray,
    ip: usize,
    (base, slot): (Reg, u32),
    scope: Option<ClassId>,
    labels: &[Label],
) {
    let [read, dim, _, ..] = &oa.ops[ip..] else {
        return;
    };
    let (Operand::Tmp(tmp), Operand::Tmp(dst)) = (read.result, dim.result) else {
        return;
    };
    if let Some(probe) = PropertyProbe::analyze(oa, scope, ip, labels) {
        probe.emit(a, abi, base, slot, tmp);
        return;
    }
    if !matches!(dim.code, Opcode::FetchDimR | Opcode::FetchDimIs)
        || dim.op1 != read.result
        || dim.op2 == read.result
        || dim.ext != 0
    {
        return;
    }
    emit_coalesced_offset(a, abi, &oa.ops, ip + 1, labels, base, slot);
    let string = integer_offset_candidate(&oa.literals, dim.op2);
    // The existing property_dim lowering covers implicit array receivers.
    let array = base == MJ_SCR5 && matches!(dim.op2, Operand::Cv(_) | Operand::Const(_));
    if !string && !array {
        return;
    }
    let fallback = a.label();
    let hit = a.label();
    if dst != tmp {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, fallback);
    }
    a.ldrb_slot(MJ_SCR0, base, slot, MJ_SCR3);
    if array {
        let other = a.label();
        a.cmp_w_imm(MJ_SCR0, abi.tag_arr as u16);
        a.b_cond(Cond::Ne, other);
        a.slot_addr(ARG0, base, slot);
        emit_operand_ptr(a, dim.op2, ARG1);
        a.slot_addr(ARG2, MJ_SLOTS, dst);
        a.call_abs(
            CALL_TMP,
            query::read(dim.code == Opcode::FetchDimIs, false) as usize,
        );
        a.cbnz(RET0, hit);
        a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
        a.b(fallback);
        a.bind(other);
    }
    if string {
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
        a.b_cond(Cond::Hs, fallback);
        a.ldr_slot_payload(MJ_SCR2, base, slot, MJ_SCR3);
        emit_string_offset(a, abi, &oa.literals, dim.op2, dst, fallback);
    } else {
        a.b(fallback);
    }
    a.bind(hit);
    if tmp != dst {
        emit_store_undef(a, abi, MJ_SLOTS, tmp);
    }
    a.b(labels[ip + 2]);
    a.bind(fallback);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::ZArray;
    use crate::zval::ZRef;

    #[test]
    fn reinsert_only_commits_to_an_independent_plain_local() {
        let _request = crate::RequestGuard::begin();
        let table = ZArray::from_unique_str_keys(
            8,
            [("one".into(), Zval::Long(1)), ("two".into(), Zval::Long(2))],
        );
        let mut container = Zval::Arr(ArrayHandle::new(table));
        let key = Zval::Str("one".into());
        let mut alias = Zval::Ref(ZRef::new(Zval::Null));
        assert_eq!(read_reinsert(&mut container, &key, &mut alias), 0);
        let shared = container.clone();
        let mut dst = Zval::Str("old".into());
        assert_eq!(read_reinsert(&mut container, &key, &mut dst), SAVED);
        assert!(matches!(dst, Zval::Long(1)));
        assert!(matches!(&shared, Zval::Arr(a) if a.find_str_pos(b"one") == Some(0)));
        drop(shared);
        assert_eq!(read_reinsert(&mut container, &key, &mut dst), 1);
        assert!(matches!(dst, Zval::Long(1)));
        let Zval::Arr(array) = container else {
            unreachable!()
        };
        assert_eq!(array.find_str_pos(b"one"), Some(2));
    }

    #[test]
    fn reinsert_preserves_a_reference_and_rejects_busy_storage() {
        let _request = crate::RequestGuard::begin();
        let table = ZArray::from_unique_str_keys(
            8,
            [("a".into(), Zval::str("first")), ("z".into(), Zval::Null)],
        );
        let cell = ZRef::new(Zval::arr(table));
        let mut container = Zval::Ref(cell.clone());
        let key = Zval::str("a");
        let mut dst = Zval::Null;
        let busy = cell.0.val.borrow_mut();
        assert_eq!(read_reinsert(&mut container, &key, &mut dst), 0);
        drop(busy);
        assert!(matches!(dst, Zval::Null));
        assert_eq!(read_reinsert(&mut container, &key, &mut dst), REINSERTED);
        assert!(matches!(&dst, Zval::Str(s) if s.as_bytes() == b"first"));
        assert!(matches!(&*cell.borrow(), Zval::Arr(a) if a.find_str_pos(b"a") == Some(2)));
    }

    #[test]
    fn reinsert_resumes_at_unset_for_tail_integer_shared_and_reference_buckets() {
        for framed in [false, true] {
            let _request = crate::RequestGuard::begin();
            let mut vm = crate::Vm::new();
            vm.capture_output();
            let before = SAVED_READS.get();
            let source = r#"
                class Table {
                    public array $items = ['a'=>1, 'z'=>2];
                    function move($k) {
                        /* frame */
                        $v = $this->items[$k];
                        unset($this->items[$k]);
                        $this->items[$k] = $v;
                        return $v;
                    }
                }
                $t = new Table;
                for ($i=0; $i<160; ++$i) $v = $t->move('z');
                echo $v, ':', implode('', array_keys($t->items)), '|';
                end($t->items);
                next($t->items);
                echo (int)(key($t->items) === null), $t->move('z'), key($t->items), '|';
                $t->items = [4=>'four', '04'=>'str', 'last'=>5];
                $copy = $t->items;
                echo $t->move('4'), ':', implode(',', array_keys($t->items)), ':',
                     implode(',', array_keys($copy)), '|';
                echo $t->move('04'), $t->move(4), '|';
                $t->items[] = 8;
                echo array_key_last($t->items), '|';
                $ref = 6;
                $t->items['link'] =& $ref;
                echo $t->move('link');
                $ref = 9;
                echo $t->items['link'], $ref, '|';
                set_error_handler(function ($n, $s) { echo $s; return true; });
                $t->move('absent');
                echo ':', (int)array_key_exists('absent', $t->items);
            "#
            .replace(
                "/* frame */",
                if framed { "static $n = 0; ++$n;" } else { "" },
            );
            assert_eq!(vm.run_direct(&source), 0);
            assert_eq!(vm.take_output(), br#"2:az|12z|four:04,last,4:4,04,last|strfour|5|669|Undefined array key "absent":1"#);
            assert!(SAVED_READS.get() - before > 100, "framed={framed}");
        }
    }

    #[test]
    fn mapped_reads_preserve_numeric_offsets_and_both_reference_owners() {
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let name = ZRef::new(Zval::str("01"));
        let value = ZRef::new(Zval::str("text"));
        let keys = Zval::arr(ZArray::from_list(vec![
            Zval::Ref(name.clone()),
            Zval::Long(1),
        ]));
        let source = Zval::arr(ZArray::from_entries(vec![
            (crate::array::Key::from("01"), Zval::Ref(value.clone())),
            (crate::array::Key::Int(1), Zval::Null),
        ]));
        let mut key = Zval::Long(0);
        let mut out = std::mem::MaybeUninit::uninit();
        assert_eq!(
            replace_and_read::<true>(&keys, &mut key, &source, &mut out),
            MAPPED_HIT
        );
        name.set(Zval::Long(1));
        value.set(Zval::Long(2));
        assert!(matches!(key, Zval::Str(s) if s.as_bytes() == b"01"));
        // SAFETY: MAPPED_HIT initialized a by-value result.
        assert!(matches!(unsafe { out.assume_init() }, Zval::Str(s) if s.as_bytes() == b"text"));
        let mut key = Zval::str("1");
        let mut out = std::mem::MaybeUninit::uninit();
        assert_eq!(
            replace_and_read::<false>(&keys, &mut key, &source, &mut out),
            MAPPED_HIT
        );
        assert!(matches!(key, Zval::Long(1)));
        // SAFETY: a null second value is still a successful read.
        assert!(matches!(unsafe { out.assume_init() }, Zval::Null));
    }

    #[test]
    fn shared_property_probe_stops_at_copy_on_write() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let before = KEY_ASSIGNMENTS.get();
        assert_eq!(
            vm.run_direct(
                r#"
            class Index {
                public array $names = ['a'=>'original'];
                function lookup($other, $key) {
                    if (isset($other->names[$key])) {
                        $key = $this->names[$key];
                    }
                    return $key;
                }
            }
            $index = new Index;
            $other = clone $index;
            for ($i = 0; $i < 160; $i++) $s = $index->lookup($other, 'a');
            echo $s;
            $other->names['a'] = 'changed';
            echo ':', $index->lookup($other, 'a');
            unset($other->names['a']);
            echo ':', $index->lookup($other, 'a');
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"original:original:a");
        assert!(KEY_ASSIGNMENTS.get() - before > 100);
    }

    #[test]
    fn compiled_negative_guard_replaces_only_a_plain_key() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let before = KEY_ASSIGNMENTS.get();
        assert_eq!(
            vm.run_direct(
                r#"
            class Aliases {
                public array $names = ['a' => 'b', 'b' => null];
                function lookup($k) {
                    if (!isset($this->names[$k])) return 'missing';
                    $k = $this->names[$k];
                    return $k;
                }
            }
            $map = new Aliases;
            for ($i = 0; $i < 150; $i++) $s = $map->lookup('a');
            echo $s, ':', $map->lookup('b'), ':', $map->lookup('c');
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"b:missing:missing");
        assert!(KEY_ASSIGNMENTS.get() - before > 100);
    }

    #[test]
    fn mapped_read_commits_the_key_before_resuming_a_failed_second_lookup() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let before = MAPPED_READS.get();
        assert_eq!(
            vm.run_direct(
                r#"
            class Index {
                public array $keys = ['a' => 'b', 'x' => 'unknown'];
                public array $data = ['b' => 'ok'];
                function lookup($k) {
                    if (!isset($this->keys[$k])) return 'missing';
                    $k = $this->keys[$k];
                    return $this->data[$k];
                }
            }
            $map = new Index;
            for ($i = 0; $i < 150; $i++) $s = $map->lookup('a');
            echo $s, ':', $map->lookup('absent'), ':';
            set_error_handler(function ($n, $message) { echo $message; });
            $map->lookup('x');
        "#
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            br#"ok:missing:Undefined array key "unknown""#
        );
        assert!(MAPPED_READS.get() - before > 100);
    }

    #[test]
    fn mapped_reads_allow_shared_tables_and_preserve_the_second_miss() {
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let table = Zval::arr(ZArray::from_exact_values(
            [Zval::str("1"), Zval::Ref(ZRef::new(Zval::Long(9)))].into_iter(),
        ));
        let mut key = Zval::str("0");
        let mut out = std::mem::MaybeUninit::uninit();
        assert_eq!(
            replace_and_read::<true>(&table, &mut key, &table, &mut out),
            MAPPED_HIT
        );
        // SAFETY: only MAPPED_HIT initializes the result.
        assert!(matches!(unsafe { out.assume_init() }, Zval::Long(9)));
        assert!(matches!(&key, Zval::Str(s) if s.as_bytes() == b"1"));
        let mut out = std::mem::MaybeUninit::new(Zval::Long(42));
        assert_eq!(
            replace_and_read::<true>(&table, &mut key, &table, &mut out),
            1
        );
        assert!(matches!(key, Zval::Long(9)));
        // SAFETY: the initialized output is left intact on a miss.
        assert!(matches!(unsafe { out.assume_init() }, Zval::Long(42)));
    }

    #[test]
    fn guarded_key_assignment_preserves_misses_and_dereferences_hits() {
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let array = Zval::arr(ZArray::from_exact_values(
            [Zval::Null, Zval::Ref(ZRef::new(Zval::str("mapped")))].into_iter(),
        ));
        let mut key = Zval::Long(0);
        assert_eq!(replace_key::<true>(&array, &mut key), 2);
        assert!(matches!(key, Zval::Long(0)));
        assert_eq!(replace_key::<false>(&array, &mut key), 1);
        assert!(key.is_null());
        key = Zval::str("1");
        assert_eq!(replace_key::<true>(&array, &mut key), 1);
        assert_eq!(replace_key::<false>(&array, &mut key), 2);
        assert!(matches!(&key, Zval::Str(s) if s.as_bytes() == b"mapped"));
        key = Zval::Ref(ZRef::new(Zval::Long(1)));
        assert_eq!(replace_key::<true>(&array, &mut key), 0);
        assert!(matches!(key, Zval::Ref(_)));
    }
}
