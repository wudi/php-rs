//! Fold resolved constants and lexical defaults without invoking user code.

use super::{
    ClassId, Op, OpArray, Operand, TypeDecl, Vm, Zval, acc, fetch_class, is_inline_literal_copyable,
};

/// Only the VM publishes these sites, after evaluating a lexical default.
/// Preserve the cache's declaring scope and leave coercion to RECV_INIT.
pub(super) fn cached_lexical_default(
    oa: &OpArray,
    scope: Option<ClassId>,
    op: &Op,
    ty: Option<&TypeDecl>,
) -> Option<Zval> {
    let id = scope?;
    let index = oa.class_constant_cache.get(op.jmp, id)?;
    let (parent, name) = op.lexical_default(&oa.cexprs)?;
    let scope = crate::class::class_by_id(id);
    let class = if parent {
        scope.parent.as_ref()?
    } else {
        &scope
    };
    let (key, constant) = class.consts.get_index(index)?;
    let value = constant.value.try_borrow().ok()?;
    (key == name
        && is_inline_literal_copyable(&value)
        && ty.is_none_or(|ty| crate::vm::calls::accepts_plain_value_cached(ty, &value, None)))
    .then(|| value.clone())
}

pub(super) fn resolve_folded_class_const(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope_id: Option<ClassId>,
    op: &Op,
) -> Option<Zval> {
    if !op.op1.is_unused() {
        if let Some(v) = oa
            .class_constant_cache
            .get_named_const_value(op.jmp, scope_id)
        {
            return Some(v);
        }
        if let (Operand::Const(class_ci), Operand::Const(name_ci)) = (op.op1, op.op2)
            && let (Some(Zval::Str(cname)), Some(Zval::Str(kname))) = (
                oa.literals.get(class_ci as usize),
                oa.literals.get(name_ci as usize),
            )
            && let Some(ce) = vm.classes.get(&cname.to_ascii_lowercase())
            && !vm.unresolved_variance.contains(&ce.id)
        {
            let c = ce.consts.get(kname)?;
            if c.flags & acc::DEPRECATED != 0 {
                return None;
            }
            if c.flags & (acc::PRIVATE | acc::PROTECTED) != 0 && scope_id != Some(c.ce) {
                return None;
            }
            let v = c.value.try_borrow().ok()?;
            return if v.is_undef() { None } else { Some(v.clone()) };
        }
        None
    } else if (op.ext & 0xff) == fetch_class::SELF {
        let cid = scope_id?;
        if op.jmp != 0
            && let Some(v) = oa
                .class_constant_cache
                .get_const_value(op.jmp, cid, scope_id)
        {
            return Some(v);
        }
        if let Operand::Const(ci) = op.op2
            && let Some(Zval::Str(name)) = oa.literals.get(ci as usize)
        {
            return crate::class::query_class_by_id(cid, |ce| {
                let c = ce.consts.get(name)?;
                if c.flags & acc::DEPRECATED != 0 {
                    return None;
                }
                let v = c.value.try_borrow().ok()?;
                if v.is_undef() { None } else { Some(v.clone()) }
            })
            .flatten();
        }
        None
    } else {
        None
    }
}

pub(super) fn resolve_folded_global_const(vm: &Vm<'_>, op: &Op, literals: &[Zval]) -> Option<Zval> {
    let Operand::Const(ci) = op.op1 else {
        return None;
    };
    let Zval::Str(raw) = literals.get(ci as usize)? else {
        return None;
    };
    let name = raw.as_bytes().strip_prefix(b"\\").unwrap_or(raw.as_bytes());
    let entry = vm.get_constant_entry(name).or_else(|| {
        let p = name.iter().rposition(|&b| b == b'\\')?;
        let mut k = name[..p].to_ascii_lowercase();
        k.extend_from_slice(&name[p..]);
        vm.get_constant_entry(k.as_slice())
    })?;
    if !entry.attrs.is_empty() {
        return None;
    }
    if let Some(p) = name.iter().rposition(|&b| b == b'\\') {
        let mut k = name[..p].to_ascii_lowercase();
        k.extend_from_slice(&name[p..]);
        if crate::builtins::declarations::deprecated_const(&k).is_some() {
            return None;
        }
    } else if crate::builtins::declarations::deprecated_const(name).is_some() {
        return None;
    }
    if is_inline_literal_copyable(&entry.value) || matches!(entry.value, Zval::Arr(_)) {
        Some(entry.value.clone())
    } else {
        None
    }
}

impl super::Reads<'_, '_> {
    pub(super) fn constant(
        &self,
        a: &mut super::Assembler,
        ip: usize,
        slow_sites: &mut Vec<super::SlowSite>,
        pinned_consts: &mut Vec<Zval>,
        tables: &mut super::PinnedTables,
    ) {
        use super::{
            ARG0, ARG1, ARG2, ARG3, CALL_TMP, MJ_SCR3, MJ_SLOTS, MJ_VM, Opcode, RET0, RET1,
            ZvalAbi, emit_guard_scalar_slot, emit_load_const_cloned, make_slow,
        };
        let abi = ZvalAbi::get();
        let oa = self.control.oa;
        let op = &oa.ops[ip];
        let Operand::Tmp(dst) = op.result else {
            return self.control.slow(a, ip);
        };
        let global = op.code == Opcode::FetchConstant;
        let folded = if global {
            resolve_folded_global_const(self.vm, op, &oa.literals)
        } else {
            resolve_folded_class_const(self.vm, oa, self.scope_id, op)
                .filter(|val| is_inline_literal_copyable(val) || matches!(val, Zval::Arr(_)))
        };
        if let Some(val) = folded {
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            emit_load_const_cloned(a, abi, &val, RET0, RET1, self.control.clone_slot);
            a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
            if !matches!(
                val,
                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
            ) {
                pinned_consts.push(val);
            }
        } else if global
            && let Operand::Const(ci) = op.op1
            && let Some(Zval::Str(primary)) = oa.literals.get(ci as usize)
        {
            let fallback = if let Operand::Const(ci) = op.op2
                && let Some(Zval::Str(name)) = oa.literals.get(ci as usize)
            {
                tables.pin(name.clone()) as u64
            } else {
                0
            };
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            a.mov(ARG0, MJ_VM);
            a.mov_imm64(ARG1, tables.pin(primary.clone()) as u64);
            a.mov_imm64(ARG2, fallback);
            a.slot_addr(ARG3, MJ_SLOTS, dst);
            a.call_abs(
                CALL_TMP,
                crate::jit::abi::jit_fetch_constant as *const () as usize,
            );
            a.cbz(RET0, slow);
        } else {
            self.control.slow(a, ip);
        }
    }
}
