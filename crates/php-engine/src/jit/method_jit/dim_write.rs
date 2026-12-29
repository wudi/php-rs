//! Array writes and removals. Guard the entire path before consuming
//! any temporary, and resume after the committed write and any OP_DATA.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, MJ_SCR3, MJ_SLOTS, MJ_THIS,
    MJ_THIS_PROPS, MJ_VM, OFF_SCRATCH_ZVAL, ObjDimPic, Opcode, Operand, PinnedTables, RET0, RET1,
    SP, SlowSite, Zval, ZvalAbi, bind_fused_interior, emit_drop_slot_already_guarded,
    emit_guard_obj_slot_writable, emit_guard_safe_overwrite_or_str, emit_guard_scalar_slot,
    emit_load_long_or_slow, emit_operand_ptr, emit_read_owned_value, emit_store_undef,
    is_readable_op, jit_assign_dim, jit_assign_obj_dim_pic, load_fi_or_depth, make_slow, path_base,
    prop_write::Writes, resolve_this_prop_write,
};
use crate::array::{ArrayHandle, Key};
use crate::compile::expr::{DEC_POST, DEC_PRE, INC_POST, INC_PRE};

/// An object dimension can miss the array writer even when the declared
/// property lookup succeeded. Only take a native map with an object key:
/// this path never calls a user offset handler or converts an operand.
fn native_map(vm: &super::Vm<'_>, fi: usize, ip: usize) -> Option<super::ZObj> {
    use super::acc;
    let frame = &vm.frames[fi];
    let oa = frame.oa()?;
    let [base, prop, dim, rest @ ..] = oa.ops.get(ip..)? else {
        return None;
    };
    let (Operand::Const(name), Operand::Cv(key) | Operand::Tmp(key)) = (prop.op2, dim.op2) else {
        return None;
    };
    if !matches!(frame.slots[key as usize], Zval::Obj(_))
        || dim.ext != 0
        || vm.frames.len() != fi + 1
        || vm.timer.armed()
        || vm.main_finished
        || vm.const_expr_loc.is_some()
        || vm.jit_has_pending_events()
        || crate::builtins::pcntl::asynchronous_interrupts_enabled()
        || frame.cold.as_ref().is_some_and(|c| {
            !matches!(c.path.base, crate::vm::PathBase::None) || !c.path.segs.is_empty()
        })
    {
        return None;
    }
    if dim.code == Opcode::AssignDim {
        let data = rest.first()?;
        let rhs = match data.op1 {
            Operand::Cv(i) | Operand::Tmp(i) => &frame.slots[i as usize],
            Operand::Const(i) => &oa.literals[i as usize],
            _ => return None,
        };
        if data.code != Opcode::OpData
            || rhs.is_undef()
            || !crate::vm::execute::slot_is_safe_overwrite(rhs)
        {
            return None;
        }
    } else if dim.code != Opcode::UnsetDim {
        return None;
    }
    let obj = match base.op1 {
        Operand::Unused => frame.this.as_ref()?,
        Operand::Cv(i) => match &frame.slots[i as usize] {
            Zval::Obj(obj) => obj,
            _ => return None,
        },
        _ => return None,
    };
    let Zval::Str(name) = &oa.literals[name as usize] else {
        return None;
    };
    let ce = obj.ce();
    let info = ce.props.get(name)?;
    let slot = info.slot as usize;
    if ce.has_internal_property_handlers
        || obj.flags() & super::BLOCKED_OBJ_FLAGS != 0
        || info.flags
            & (acc::STATIC | acc::CHANGED | acc::DEPRECATED | acc::PRIVATE_SET | acc::PROTECTED_SET)
            != 0
        || (info.visibility() != acc::PUBLIC && frame.scope() != Some(info.ce))
        || info.has_hooks()
        || info.is_readonly()
        || info.is_virtual()
        || obj.slot_flag(slot) != 0
    {
        return None;
    }
    let props = obj.props.try_borrow().ok()?;
    let Zval::Obj(map) = props.get(slot)? else {
        return None;
    };
    crate::builtins::classobj::is_weakmap(map).then(|| map.clone())
}

/// Keep the frame at the dimension opcode for allocation and destructor
/// events. Once a map operation commits, never replay the property path.
pub(super) extern "C" fn property_dimension(
    vm: &mut super::Vm<'_>,
    fi: usize,
    ip: usize,
) -> crate::jit::abi::SlowOpResult {
    let Some(map) = native_map(vm, fi, ip) else {
        return crate::jit::abi::jit_property_dimension(vm, fi, ip);
    };
    #[cfg(test)]
    MAP_WRITES.set(MAP_WRITES.get() + 1);
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip + 2, move |vm, fi, cursor| {
        let key = vm.rd(fi, cursor.op.op2);
        if cursor.op.code == Opcode::UnsetDim {
            crate::builtins::classobj::unset_dim(vm, &map, &key);
        } else {
            let value = vm.rd_raw(fi, cursor.ops[ip + 3].op1);
            crate::builtins::classobj::set_dim(vm, &map, Some(key), value.clone());
            vm.set(fi, cursor.op.result, value);
        }
        true
    });
    crate::jit::abi::SlowOpResult { next_ip, status }
}

enum Container {
    Local(u32),
    This(usize),
    Property(u32, *const crate::zval::ZStr),
}

impl Container {
    /// The property table is separate from the caller's key and result slots.
    fn emit_direct(&self, a: &mut Assembler, slow: super::Label) {
        match *self {
            Self::Local(slot) => a.slot_addr(ARG0, MJ_SLOTS, slot),
            Self::This(slot) => {
                a.cbz(MJ_THIS_PROPS, slow);
                emit_guard_obj_slot_writable(a, ZvalAbi::get(), MJ_THIS, slot, slow);
                a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
            }
            Self::Property(..) => unreachable!(),
        }
    }
}

/// Name and scope are fixed at this site. Cache only the declaration,
/// never object state or a pointer into a receiver's property table.
struct IncDecProperty {
    scope: Option<super::ClassId>,
    kind: u32,
    cached: std::cell::Cell<Option<(super::ClassId, usize)>>,
}

extern "C" fn incdec_property(
    receiver: &Zval,
    key: &Zval,
    result: Option<&mut Zval>,
    plan: &IncDecProperty,
    name: &crate::zval::ZStr,
    vm: &mut super::Vm<'_>,
) -> usize {
    let Zval::Obj(obj) = receiver else { return 0 };
    let ce = obj.ce();
    if obj.flags() & super::BLOCKED_OBJ_FLAGS != 0 || ce.has_internal_property_handlers {
        return 0;
    }
    let slot = if let Some((id, slot)) = plan.cached.get()
        && id == ce.id
    {
        slot
    } else {
        let scope = plan.scope.map(crate::class::class_by_id);
        let crate::vm::objects::PropLookup::Slot(slot, info) =
            vm.prop_lookup_inner(ce, name.as_bytes(), scope.as_ref(), true)
        else {
            return 0;
        };
        if info.is_readonly()
            || info.is_virtual()
            || info.flags & super::acc::DEPRECATED != 0
            || !super::Vm::has_set_access(&info, scope.as_ref())
            || info
                .ty
                .as_ref()
                .is_some_and(|ty| ty.mask & crate::types::mask::ARRAY == 0)
        {
            return 0;
        }
        plan.cached.set(Some((ce.id, slot)));
        slot
    };
    if obj.slot_flag(slot) != 0 {
        return 0;
    }
    let Ok(mut props) = obj.props.try_borrow_mut() else {
        return 0;
    };
    let Some(container) = props.get_mut(slot) else {
        return 0;
    };
    incdec(container, key, result, plan.kind)
}

#[cfg(test)]
thread_local! {
    static MAP_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INCDECS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static UPDATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Keep the reference cell borrowed only for the callback-free array write.
/// Mutating elements of an existing array preserves its `array` type and any
/// typed property sources; a busy cell or non-array falls back to the VM.
#[inline]
pub(super) fn with_array_container_mut<T>(
    container: &mut Zval,
    update: impl FnOnce(&mut ArrayHandle) -> Option<T>,
) -> Option<T> {
    match container {
        Zval::Arr(owner) => update(owner),
        Zval::Ref(r) => {
            let mut inner = r.0.val.try_borrow_mut().ok()?;
            let Zval::Arr(owner) = &mut *inner else {
                return None;
            };
            update(owner)
        }
        _ => None,
    }
}

/// Probe shared arrays before separating them. Only a plain, existing
/// integer can change, and a rejected operation must leave its owner intact.
#[inline]
fn update_long(
    owner: &mut ArrayHandle,
    key: &Key,
    apply: impl FnOnce(i64) -> Option<i64>,
) -> Option<(i64, i64)> {
    if let Some(array) = ArrayHandle::get_mut(owner) {
        return array.try_update_unshared(key, |slot| {
            let Zval::Long(value) = slot else { return None };
            let old = *value;
            *value = apply(old)?;
            Some((old, *value))
        });
    }
    let old = owner.query(key, |slot| match slot {
        Zval::Long(n) => Some(*n),
        _ => None,
    })??;
    let new = apply(old)?;
    owner
        .try_set_shared_releasable(
            key.clone(),
            || Zval::Long(new),
            |old| matches!(old, Zval::Long(_)),
        )
        .then_some((old, new))
}

extern "C" fn incdec(
    container: &mut Zval,
    key: &Zval,
    result: Option<&mut Zval>,
    kind: u32,
) -> usize {
    if result
        .as_deref()
        .is_some_and(|v| !crate::vm::execute::slot_is_safe_overwrite(v))
    {
        return 0;
    }
    let key = match key {
        Zval::Long(i) => Key::Int(*i),
        Zval::Str(s) => Key::from_zstr(s),
        _ => return 0,
    };
    let delta = if matches!(kind, INC_PRE | INC_POST) {
        1
    } else {
        -1
    };
    let Some((old, new)) = with_array_container_mut(container, |owner| {
        update_long(owner, &key, |n| n.checked_add(delta))
    }) else {
        return 0;
    };
    #[cfg(test)]
    INCDECS.set(INCDECS.get() + 1);
    if let Some(dst) = result {
        let value = if matches!(kind, INC_PRE | DEC_PRE) {
            new
        } else {
            old
        };
        crate::jit::abi::overwrite_scalar_slot(dst, Zval::Long(value));
    }
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

extern "C" fn bitwise<const OP: u32>(container: &mut Zval, key: &Key, rhs: i64) -> usize {
    let apply = |old: i64| {
        Some(if OP == Opcode::BwOr as u32 {
            old | rhs
        } else if OP == Opcode::BwAnd as u32 {
            old & rhs
        } else {
            old ^ rhs
        })
    };
    if with_array_container_mut(container, |owner| update_long(owner, key, apply)).is_none() {
        return 0;
    }
    #[cfg(test)]
    UPDATES.set(UPDATES.get() + 1);
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

/// An existing global can live in a main-frame CV or in the symbol table.
/// Borrow only a unique array and insert a new string key. Do not create a
/// symbol, promote a value or displace an owner on a rejected path.
extern "C" fn insert_global(
    vm: &mut super::Vm<'_>,
    fi: usize,
    name: &Key,
    index: u32,
    value: &Zval,
) -> usize {
    let Key::Str(name_str) = name else { return 0 };
    let Some((main, callers)) = vm.frames.split_first_mut() else {
        return 0;
    };
    let Some(frame) = fi.checked_sub(1).and_then(|i| callers.get(i)) else {
        return 0;
    };
    if frame.cold.as_ref().is_some_and(|cold| {
        !matches!(cold.path.base, crate::vm::PathBase::None) || !cold.path.segs.is_empty()
    }) {
        return 0;
    }
    let Zval::Str(key) = &frame.slots[index as usize] else {
        return 0;
    };
    if crate::array::numeric_key(key).is_some() {
        return 0;
    }
    let insert = |slot: &mut Zval| {
        with_array_container_mut(slot, |owner| {
            ArrayHandle::get_mut(owner)?
                .try_set_zstr_releasable(key, || crate::kernel::vec::clone_slot(value), |_| false)
                .then_some(())
        })
    };
    let written = if let Some(i) = main.oa().and_then(|oa| oa.var_index(name_str)) {
        insert(&mut main.slots[i as usize])
    } else {
        main.cold
            .as_deref_mut()
            .and_then(|c| c.sym.as_mut())
            .and_then(|symbols| symbols.try_update_unshared(name, insert))
    };
    if written.is_none() {
        return 0;
    }
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

impl Writes<'_, '_> {
    fn container(&self, ip: usize) -> Option<(Container, usize)> {
        let oa = self.control.oa;
        let start = &oa.ops[ip];
        if start.code != Opcode::PathBegin {
            let Operand::Cv(slot) = start.op1 else {
                return None;
            };
            return Some((Container::Local(slot), ip));
        }
        let prop = oa.ops.get(ip + 1)?;
        let dim = oa.ops.get(ip + 2)?;
        if prop.code != Opcode::PathObj
            || dim.op1 != Operand::Path
            || !matches!(
                dim.code,
                Opcode::AssignDim | Opcode::UnsetDim | Opcode::IncDecDim
            )
            || self.control.targets[ip + 1]
            || self.control.targets[ip + 2]
        {
            return None;
        }
        let container = match (start.ext, start.op1) {
            (path_base::VAR, Operand::Cv(cv)) => {
                let Operand::Const(i) = prop.op2 else {
                    return None;
                };
                let Zval::Str(name) = oa.literals.get(i as usize)? else {
                    return None;
                };
                // The caller's immutable literal pool outlives the emitted code.
                Container::Property(cv, name)
            }
            (path_base::THIS, Operand::Unused) => {
                let abi = ZvalAbi::get();
                let (slot, tags, _) = resolve_this_prop_write(
                    self.vm,
                    oa,
                    abi,
                    self.scope_id,
                    self.expected_this_ce,
                    prop.jmp,
                    prop.op2,
                    &oa.literals,
                    false,
                )?;
                if tags & (1 << abi.tag_arr) == 0 {
                    return None;
                }
                if dim.code == Opcode::IncDecDim
                    && let Some(scope) = self.scope_id
                {
                    let ce = crate::class::class_by_id(scope);
                    let info = ce.slots.get(slot)?;
                    if info.flags & super::acc::DEPRECATED != 0
                        || (info.visibility() == super::acc::PRIVATE && info.ce != scope)
                    {
                        return None;
                    }
                }
                Container::This(slot)
            }
            _ => return None,
        };
        Some((container, ip + 2))
    }

    pub(super) fn dimension(
        &self,
        a: &mut Assembler,
        ip: usize,
        slow_sites: &mut Vec<SlowSite>,
        tables: &mut PinnedTables,
    ) -> Option<usize> {
        let abi = ZvalAbi::get();
        let oa = self.control.oa;
        let start = &oa.ops[ip];
        if start.code == Opcode::PathBegin
            && start.ext == path_base::GLOBAL
            && !self.control.mode.is_frameless()
        {
            let [dim, data, ..] = oa.ops.get(ip + 1..)? else {
                return None;
            };
            let (Operand::Const(n), Operand::Cv(key), Operand::Const(v)) =
                (start.op1, dim.op2, data.op1)
            else {
                return None;
            };
            let Zval::Str(name) = oa.literals.get(n as usize)? else {
                return None;
            };
            if dim.code != Opcode::AssignDim
                || dim.ext != 0
                || dim.op1 != Operand::Path
                || !dim.result.is_unused()
                || data.code != Opcode::OpData
                || self.control.targets[ip + 1]
                || self.control.targets[ip + 2]
                || !super::is_inline_literal_copyable(oa.literals.get(v as usize)?)
            {
                return None;
            }
            let slow = make_slow(a, slow_sites, ip, ip + 3);
            a.mov(ARG0, MJ_VM);
            load_fi_or_depth(a, ARG1);
            a.mov_imm64(ARG2, tables.pin(Key::Str(name.clone())) as u64);
            a.mov_imm64(ARG3, key as u64);
            emit_operand_ptr(a, data.op1, ARG4);
            a.call_abs(CALL_TMP, insert_global as *const () as usize);
            a.cbz(RET0, slow);
            self.finish_dimension(a, slow_sites, ip, ip + 1, ip + 3);
            return Some(ip + 3);
        }
        let (container, at) = self.container(ip)?;
        let dim = &oa.ops[at];
        let key = dim.op2;
        if dim.code == Opcode::IncDecDim {
            // A CV receiver must not double as the key. Results are
            // temporaries, disjoint from every CV and property table.
            if !is_readable_op(key)
                || key == start.op1
                || key == dim.result
                || !matches!(dim.result, Operand::Unused | Operand::Tmp(_))
                || !matches!(dim.ext, INC_PRE | INC_POST | DEC_PRE | DEC_POST)
            {
                return None;
            }
            let slow = make_slow(a, slow_sites, ip, at + 1);
            let helper = match container {
                Container::Property(cv, name) => {
                    let plan = tables.pin(IncDecProperty {
                        scope: self.scope_id,
                        kind: dim.ext,
                        cached: std::cell::Cell::new(None),
                    });
                    a.slot_addr(ARG0, MJ_SLOTS, cv);
                    a.mov_imm64(ARG3, plan as u64);
                    a.mov_imm64(ARG4, name as u64);
                    a.mov(ARG5, MJ_VM);
                    incdec_property as *const ()
                }
                Container::This(_) | Container::Local(_) => {
                    container.emit_direct(a, slow);
                    a.mov_imm64(ARG3, dim.ext.into());
                    incdec as *const ()
                }
            };
            emit_operand_ptr(a, key, ARG1);
            if let Operand::Tmp(dst) = dim.result {
                a.slot_addr(ARG2, MJ_SLOTS, dst);
            } else {
                a.mov_imm64(ARG2, 0);
            }
            a.call_abs(CALL_TMP, helper as usize);
            a.cbz(RET0, slow);
            // A hit proves the key was an integer or a string.
            self.consume_key(a, key);
            self.finish_dimension(a, slow_sites, ip, at, at + 1);
            return Some(at + 1);
        }
        let rhs = if dim.code == Opcode::UnsetDim {
            if !is_readable_op(key) || !dim.result.is_unused() {
                return None;
            }
            None
        } else {
            let data = oa.ops.get(at + 1)?;
            if data.code != Opcode::OpData
                || self.control.targets[at + 1]
                || !is_readable_op(data.op1)
                || (!key.is_unused() && !is_readable_op(key))
                || (matches!(key, Operand::Tmp(_)) && key == data.op1)
            {
                return None;
            }
            Some(data.op1)
        };
        let next = at + 1 + usize::from(rhs.is_some());
        if dim.code == Opcode::AssignDimOp {
            let (Container::Local(cv), Operand::Const(index), Operand::Unused) =
                (container, key, dim.result)
            else {
                return None;
            };
            let helper = match dim.ext {
                x if x == Opcode::BwOr as u32 => bitwise::<{ Opcode::BwOr as u32 }> as *const (),
                x if x == Opcode::BwAnd as u32 => bitwise::<{ Opcode::BwAnd as u32 }> as *const (),
                x if x == Opcode::BwXor as u32 => bitwise::<{ Opcode::BwXor as u32 }> as *const (),
                _ => return None,
            };
            let offset = match oa.literals.get(index as usize)? {
                Zval::Long(i) => Key::Int(*i),
                Zval::Str(s) => Key::from_zstr(s),
                _ => return None,
            };
            let rhs = rhs?;
            let slow = make_slow(a, slow_sites, ip, next);
            emit_load_long_or_slow(a, abi, &oa.literals, rhs, ARG2, MJ_SCR3, slow);
            a.slot_addr(ARG0, MJ_SLOTS, cv);
            a.mov_imm64(ARG1, tables.pin(offset) as u64);
            a.call_abs(CALL_TMP, helper as usize);
            a.cbz(RET0, slow);
            if let Operand::Tmp(slot) = rhs {
                emit_store_undef(a, abi, MJ_SLOTS, slot);
            }
        } else {
            if dim.ext != 0 || !matches!(dim.result, Operand::Unused | Operand::Tmp(_)) {
                return None;
            }
            let slow = make_slow(a, slow_sites, ip, next);
            if let Operand::Tmp(t) = key {
                emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
            }
            if let Operand::Tmp(dst) = dim.result
                && Some(dim.result) != rhs
                && dim.result != key
            {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            let move_rhs = dim.result.is_unused() && matches!(rhs, Some(Operand::Tmp(_)));
            let key_ptr = |a: &mut Assembler, reg| {
                if key.is_unused() {
                    a.mov_imm64(reg, 0);
                } else {
                    emit_operand_ptr(a, key, reg);
                }
            };
            let helper = match container {
                Container::Property(cv, name) => {
                    let pic = tables.pin(ObjDimPic::default()) as u64;
                    a.slot_addr(ARG0, MJ_SLOTS, cv);
                    a.mov_imm64(ARG1, name as u64);
                    a.mov_imm64(ARG2, self.scope_id.map_or(0, |id| u64::from(id) + 1));
                    key_ptr(a, ARG3);
                    if let Some(value) = rhs {
                        emit_operand_ptr(a, value, ARG4);
                    } else {
                        a.mov_imm64(ARG4, 0);
                    }
                    a.mov_imm64(ARG5, pic | (u64::from(move_rhs) << 63));
                    jit_assign_obj_dim_pic as *const ()
                }
                Container::This(_) | Container::Local(_) => {
                    container.emit_direct(a, slow);
                    key_ptr(a, ARG1);
                    if let Some(value) = rhs {
                        emit_operand_ptr(a, value, ARG2);
                        a.mov_imm64(ARG3, u64::from(move_rhs));
                        jit_assign_dim::<false> as *const ()
                    } else {
                        a.mov_imm64(ARG2, 0);
                        a.mov_imm64(ARG3, 0);
                        jit_assign_dim::<true> as *const ()
                    }
                }
            };
            a.call_abs(CALL_TMP, helper as usize);
            a.cbz(RET0, slow);
            self.consume_key(a, key);
            // The assignment helper rejected undefined and referenced RHS
            // values. For a used result it copied the RHS into the bucket.
            // Transfer a TMP to the result, or leave an aliased TMP in place.
            if let (Operand::Tmp(dst), Some(value)) = (dim.result, rhs)
                && dim.result != value
            {
                a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                emit_read_owned_value(
                    a,
                    abi,
                    &oa.literals,
                    value,
                    RET0,
                    RET1,
                    self.control.clone_slot,
                );
                a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
            }
        }
        self.finish_dimension(a, slow_sites, ip, at, next);
        Some(next)
    }

    fn consume_key(&self, a: &mut Assembler, key: Operand) {
        if let Operand::Tmp(t) = key {
            let abi = ZvalAbi::get();
            a.str(RET0, SP, OFF_SCRATCH_ZVAL);
            emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, self.control.drop_slot);
            emit_store_undef(a, abi, MJ_SLOTS, t);
            a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
        }
    }

    fn finish_dimension(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
        at: usize,
        next: usize,
    ) {
        let ok = a.label();
        a.cmp_imm(RET0, 1);
        a.b_cond(Cond::Eq, ok);
        if self.control.mode.is_frameless() {
            let resume = make_slow(a, slow_sites, next, next + 1);
            a.b(resume);
        } else {
            a.mov(ARG0, MJ_VM);
            load_fi_or_depth(a, ARG1);
            a.mov_imm64(ARG2, at as u64);
            a.call_abs(
                CALL_TMP,
                crate::jit::abi::jit_frame_op::<{ crate::jit::abi::NOTE_OVERFLOW }> as *const ()
                    as usize,
            );
            a.mov_imm64(RET0, next as u64);
            a.b(self.control.exit_interp);
        }
        a.bind(ok);
        if ip != at {
            bind_fused_interior(
                a,
                self.control.mode,
                slow_sites,
                self.control.labels,
                ip + 1..next,
            );
        } else if next == ip + 2 {
            a.bind(self.control.labels[ip + 1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_keyed_dimensions_keep_results_weak_ownership_and_fallbacks() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let before = MAP_WRITES.get();
        assert_eq!(
            vm.run_direct(
                r#"
            class Box {
                public $items;
                function put($k, $n) {
                    static $calls = 0; ++$calls;
                    return $this->items[$k] = $n + 1;
                }
                function remove($box, $k) {
                    static $calls = 0; ++$calls;
                    unset($box->items[$k]);
                }
            }
            $b = new Box;
            $b->items = new WeakMap;
            $k = new stdClass;
            for ($i=0; $i<160; ++$i) {
                $n = $b->put($k, $i);
                $b->remove($b, $k);
            }
            echo $n, count($b->items), '|';
            echo $b->put($k, 2), $b->items[$k];
            unset($k);
            echo count($b->items), '|';
            try { $b->put(0, 1); } catch (TypeError $e) { echo 'key'; }
            $b->items = [];
            echo $b->put('k', 3), $b->items['k'];
            $b->remove($b, 'k');
            echo count($b->items);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"1600|330|key440");
        assert!(MAP_WRITES.get() - before > 160);
    }

    fn property_source(source: &str, framed: bool, this: bool) -> String {
        source
            .replace(
                "/* frame */",
                if framed {
                    "static $calls = 0; ++$calls;"
                } else {
                    ""
                },
            )
            .replace("$o->items", if this { "$this->items" } else { "$o->items" })
    }

    // Direct calls only send values. Exercise the frameless lowering of a
    // required reference parameter with its already-bound CVs, recording
    // any side exit instead of asking the VM to materialize a caller.
    #[test]
    fn frameless_reference_parameter_body_guards_before_consuming_operands() {
        use super::super::{EmitMode, FRAME_RAW_END, ScalarOps, align_frame_size, emit_code};
        use crate::{array::ZArray, zval::ZRef};

        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            class Holder { public array $items = []; }
            function edit(&$a, $k, $v) {
                ++$a[$k]; $a[$k]--; --$a[$k]; $a[$k]++;
                unset($a[$k]); $a[$k] = $v; $a[] = $v;
            }
        "#
            ),
            0
        );
        let func = &vm.functions[b"edit".as_slice()];
        let oa = func.op_array().unwrap();
        let mut a = Assembler::new();
        let frame = align_frame_size(FRAME_RAW_END);
        a.emit_func_prologue(frame);
        a.mov(MJ_SLOTS, ARG0);
        let miss = a.label();
        let control = ScalarOps {
            oa,
            mode: EmitMode::Frameless {
                meta_ptr: 0,
                num_slots: oa.num_slots,
                num_fe_iters: 0,
            },
            labels: &(0..oa.ops.len()).map(|_| a.label()).collect::<Vec<_>>(),
            targets: &vec![false; oa.ops.len()],
            dispatch: miss,
            exit_interp: miss,
            exit_frame_done: miss,
            clone_slot: miss,
            drop_slot: miss,
        };
        let writes = Writes {
            control: &control,
            vm: &vm,
            func,
            scope_id: None,
            expected_this_ce: None,
        };
        let mut slow = Vec::new();
        let mut tables = PinnedTables::default();
        let mut ip = oa
            .ops
            .iter()
            .position(|op| op.code == Opcode::IncDecDim)
            .unwrap();
        while oa.ops[ip].code != Opcode::Return {
            ip = writes
                .dimension(&mut a, ip, &mut slow, &mut tables)
                .unwrap();
        }
        a.mov_imm64(RET0, 1);
        a.emit_func_epilogue(frame);
        a.bind(miss);
        for site in slow {
            a.bind(site.label);
        }
        a.mov_imm64(RET0, 0);
        a.emit_func_epilogue(frame);
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: the emitted fragment only addresses the three CVs and
        // reports a boolean hit. Its tables and code outlive all calls.
        assert_eq!(oa.num_slots, 3);
        let edit: extern "C" fn(&mut [Zval; 3]) -> usize = unsafe { std::mem::transmute(entry) };
        for (key, offset) in [
            (Zval::Long(0), Key::Int(0)),
            (Zval::str("0"), Key::Int(0)),
            (Zval::str("key"), Key::from("key")),
        ] {
            let orig =
                ArrayHandle::new(ZArray::from_entries(vec![(offset.clone(), Zval::Long(3))]));
            let r = ZRef::new(Zval::Arr(orig.clone()));
            let mut slots = [Zval::Ref(r.clone()), key, Zval::Long(7)];
            let held = r.borrow();
            assert_eq!(edit(&mut slots), 0);
            drop(held);
            assert_eq!(edit(&mut slots), 1);
            assert_eq!(
                orig.query(&offset, |v| matches!(v, Zval::Long(3))),
                Some(true)
            );
            assert!(matches!(&*r.borrow(), Zval::Arr(a) if a.len() == 2 &&
                a.query(&offset, |v| matches!(v, Zval::Long(7))) == Some(true)));
            let old_key = std::mem::replace(&mut slots[1], Zval::Ref(r.clone()));
            assert_eq!(edit(&mut slots), 0);
            slots[1] = old_key;
            r.set(Zval::Arr(orig.clone()));
            let mut alias = Zval::Ref(r.clone());
            // SAFETY: the key and RHS are separate live slots. Neither
            // rejection may consume the RHS or separate the array.
            let [container, key_slot, _] = &mut slots;
            unsafe {
                assert_eq!(
                    jit_assign_dim::<false>(container, key_slot, &mut alias, 1),
                    0
                );
                assert_eq!(
                    jit_assign_dim::<false>(container, std::ptr::null(), &mut alias, 1),
                    0
                );
            }
            assert!(matches!(alias, Zval::Ref(_)));
            // Mutating an existing array through a typed property reference
            // preserves its `array` type and sources while separating from
            // shared snapshots.
            r.bind_property_source(&vm.classes[b"holder".as_slice()].slots[0]);
            assert!(r.has_sources());
            assert_eq!(edit(&mut slots), 1);
            assert!(r.has_sources());
            assert_eq!(
                orig.query(&offset, |v| matches!(v, Zval::Long(3))),
                Some(true)
            );
            assert!(
                matches!(&*r.borrow(), Zval::Arr(a) if !ArrayHandle::ptr_eq(a, &orig)
                && a.len() == 2
                && a.query(&offset, |v| matches!(v, Zval::Long(7))) == Some(true))
            );
            // A non-array typed reference still falls back without consuming RHS.
            r.set(Zval::Null);
            let [container, key, rhs] = &mut slots;
            // SAFETY: the three operands are live, distinct slots.
            unsafe {
                assert_eq!(jit_assign_dim::<false>(container, key, rhs, 1), 0);
                assert_eq!(crate::jit::abi::jit_unset_dim(container, key), 0);
            }
            assert!(matches!(rhs, Zval::Long(7)));
            assert!(matches!(&*r.borrow(), Zval::Null));
        }
    }

    fn reference_source(source: &str, global: bool, framed: bool, param: &str) -> String {
        source
            .replace("/* param */", if global { "" } else { param })
            .replace("/* arg */", if global { "" } else { "$a," })
            .replace("/* bind */", if global { "global $a;" } else { "" })
            .replace(
                "/* frame */",
                if framed {
                    "static $calls = 0; ++$calls;"
                } else {
                    ""
                },
            )
    }

    #[test]
    fn reference_writes_preserve_aliases_and_snapshots() {
        use crate::jit::{FramelessState, MethodState};

        for (global, framed) in [(true, false), (true, true), (false, true)] {
            let _request = crate::RequestGuard::begin();
            let mut vm = super::super::Vm::new();
            vm.capture_output();
            let before = (
                INCDECS.get(),
                crate::jit::abi::test_reference_writes(),
                UPDATES.get(),
            );
            let source = reference_source(
                r#"
                function steps(/* param */ $k, $num, $value) {
                    /* frame */
                    /* bind */
                    $p = ++$a[$k];
                    $q = $a[$num]++;
                    $r = --$a[2];
                    $s = $a['02']--;
                    $a['mask'] |= 8;
                    $a['mask'] &= 11;
                    $a['mask'] ^= 2;
                    $a['keep'] = $value;
                    $a[] = $value;
                    unset($a[$num]);
                    $a[1] = $value;
                    unset($a['drop']);
                    $a[$num] = $value + 1;
                    unset($a[3]);
                    return $p * 1000 + $q * 100 + $r * 10 + $s;
                }
                $orig = ['x'=>1, 1=>3, 2=>5, '02'=>6, 'mask'=>1, 'drop'=>7];
                $a = $orig;
                $alias =& $a;
                for ($i=0; $i<160; ++$i) {
                    $a = $orig;
                    $n = steps(/* arg */ 'x', '1', 8);
                }
                echo $n, ':', implode(',', $alias), ':', implode(',', $orig);
            "#,
                global,
                framed,
                "array &$a,",
            );
            assert_eq!(vm.run_direct(&source), 0);
            assert_eq!(vm.take_output(), b"2346:2,4,5,11,8,9:1,3,5,6,1,7");
            let hits = (
                INCDECS.get() - before.0,
                crate::jit::abi::test_reference_writes() - before.1,
                UPDATES.get() - before.2,
            );
            assert!(
                hits.0 > 400 && hits.1 > 700 && hits.2 > 300,
                "global={global} framed={framed} hits={hits:?}"
            );
            let jit = vm.functions[b"steps".as_slice()].op_array().unwrap().jit();
            if framed {
                assert!(matches!(
                    *jit.method_state.borrow(),
                    MethodState::Compiled(_)
                ));
            } else {
                let state = jit.frameless_state.borrow();
                let FramelessState::Compiled(f) = &*state else {
                    panic!()
                };
                assert_eq!(f.meta.exit_score.get(), 0);
            }
        }
    }

    #[test]
    fn reference_misses_preserve_diagnostics_and_typed_sources() {
        for (global, framed) in [(true, false), (true, true), (false, true)] {
            let _request = crate::RequestGuard::begin();
            let mut vm = super::super::Vm::new();
            vm.capture_output();
            let source = reference_source(
                r#"
                function up(/* param */ $k) { /* frame */ /* bind */ return $a[$k]++; }
                function down(/* param */ $k) { /* frame */ /* bind */ return --$a[$k]; }
                function selfKey(/* param */ $run) {
                    /* frame */ /* bind */
                    if ($run) ++$a[$a];
                }
                function change(/* param */ $k) {
                    /* frame */ /* bind */
                    $a[$k] = 9;
                    unset($a[0]);
                    $a[] = 7;
                }
                $a = [3, 4];
                for ($i=0; $i<150; ++$i) {
                    $a = [3, 4];
                    up(/* arg */ 0);
                    down(/* arg */ 1);
                    change(/* arg */ 'x');
                    selfKey(/* arg */ false);
                }
                set_error_handler(function($n, $s) { echo $s, '|'; return true; });
                echo (int)is_null(up(/* arg */ 'missing')), $a['missing'], '|';
                $a = [PHP_INT_MAX, PHP_INT_MIN];
                echo (int)(up(/* arg */ 0) === PHP_INT_MAX), (int)is_float($a[0]),
                     (int)is_float(down(/* arg */ 1)), '|';
                $a = 5;
                try { up(/* arg */ 0); } catch (Throwable $e) { echo $e->getMessage(), '|'; }
                $a = [8];
                try { selfKey(/* arg */ true); } catch (TypeError $e) { echo 'bad key|'; }
                $v =& $a[0];
                echo up(/* arg */ 0), $v, '|';
                class Watch {
                    function __destruct() {
                        global $a;
                        echo $a['x'], $a[0], '|';
                        throw new Exception();
                    }
                }
                $a = [5, 'x'=>new Watch];
                try { change(/* arg */ 'x'); } catch (Exception $e) { echo count($a), '|'; }
                class Holder { public array $a = [4,5]; }
                $obj = new Holder;
                $a =& $obj->a;
                echo up(/* arg */ 0), $obj->a[0], '|';
                change(/* arg */ 'x');
                echo implode(',', $obj->a), '|';
                try { $a = 42; } catch (TypeError $e) { echo 'typed'; }
            "#,
                global,
                framed,
                "&$a,",
            );
            assert_eq!(vm.run_direct(&source), 0);
            assert_eq!(vm.take_output(), br#"Undefined array key "missing"|11|111|Cannot use a scalar value as an array|bad key|89|95|2|45|5,9,7|typed"#);
        }
    }

    #[test]
    fn property_incdec_hits_both_tiers_and_separates_the_property() {
        use crate::jit::{FramelessState, MethodState};
        for (framed, this) in [(false, true), (false, false), (true, true), (true, false)] {
            let _request = crate::RequestGuard::begin();
            let mut vm = super::super::Vm::new();
            vm.capture_output();
            let before = INCDECS.get();
            let source = property_source(
                r#"
            class Counters {
                public array $items;
                function steps($o, $k, $numeric) {
                    /* frame */
                    $p = ++$o->items[$k];
                    $q = --$o->items[$numeric];
                    $r = $o->items['02']++;
                    $s = $o->items[$k . '']--;
                    ++$o->items[1];
                    $o->items['02']--;
                    $o->items[$k]++;
                    --$o->items[1];
                    return $p*1000 + $q*100 + $r*10 + $s;
                }
            }
            $a = ['name' => 3, 1 => 7, '02' => 5];
            $c = new Counters;
            for ($i = 0; $i < 160; ++$i) {
                $c->items = $a;
                $n = $c->steps($c, 'name', '1');
            }
            echo $n, ':', implode('', $c->items), ':', implode('', $a);
            "#,
                framed,
                this,
            );
            assert_eq!(vm.run_direct(&source), 0);
            assert_eq!(vm.take_output(), b"4654:465:375");
            let hits = INCDECS.get() - before;
            assert!(hits > 8 * 100, "framed={framed} this={this} hits={hits}");
            let jit = vm.classes[b"counters".as_slice()].methods[b"steps".as_slice()]
                .op_array()
                .unwrap()
                .jit();
            if framed {
                assert!(matches!(
                    *jit.method_state.borrow(),
                    MethodState::Compiled(_)
                ));
            } else {
                let state = jit.frameless_state.borrow();
                let FramelessState::Compiled(f) = &*state else {
                    panic!()
                };
                assert_eq!(f.meta.exit_score.get(), 0);
            }
        }
    }

    #[test]
    fn property_incdec_misses_resume_before_the_path() {
        for (framed, this) in [(false, true), (false, false), (true, true), (true, false)] {
            let _request = crate::RequestGuard::begin();
            let mut vm = super::super::Vm::new();
            vm.capture_output();
            let source = property_source(
                r#"
            class Counters {
                public array $items = [1];
                function up($o, $k) { /* frame */ return $o->items[$k]++; }
                function down($o, $k) { /* frame */ return --$o->items[$k]; }
            }
            $c = new Counters;
            for ($i = 0; $i < 160; ++$i) {
                $c->up($c, 0);
                $c->down($c, 0);
            }
            set_error_handler(function($n, $s) { echo $s, '|'; return true; });
            echo (int)is_null($c->up($c, 'missing')), $c->items['missing'], '|';
            $c->items = [PHP_INT_MAX, PHP_INT_MIN, 1.5, '12', null];
            echo (int)($c->up($c, 0) === PHP_INT_MAX), (int)is_float($c->items[0]),
                (int)is_float($c->down($c, 1)), '|';
            foreach ([2,3,4] as $k) echo $c->up($c, $k), ':', $c->items[$k], '|';
            $c->items = [8];
            $alias =& $c->items[0];
            echo $c->up($c, 0), $alias, $c->down($c, 0), '|';
            $array =& $c->items;
            $array = [3];
            echo $c->up($c, 0), $array[0], '|';
            unset($c->items);
            try { $c->up($c, 0); } catch (Error $e) { echo $e->getMessage(); }
            "#,
                framed,
                this,
            );
            assert_eq!(vm.run_direct(&source), 0);
            assert_eq!(
                vm.take_output(),
                concat!(
                    r#"Undefined array key "missing"|11|111|1.5:2.5|12:13|:1|898|34|"#,
                    "Typed property Counters::$items must not be accessed before initialization"
                )
                .as_bytes()
            );
        }
    }

    #[test]
    fn property_incdec_respects_write_access_and_hooks() {
        for framed in [false, true] {
            let _request = crate::RequestGuard::begin();
            let mut vm = super::super::Vm::new();
            vm.capture_output();
            let source = property_source(
                r#"
            trait Step {
                function up($o) { /* frame */ return ++$o->items[0]; }
                function local() { /* frame */ return ++$this->items[0]; }
            }
            class Plain { use Step; public array $items = [0]; }
            class Scalar { use Step; public int $items = 1; }
            class Locked {
                use Step;
                public readonly array $items;
                function __construct() { $this->items = [0]; }
            }
            class Hooked {
                public static bool $trace = true;
                use Step;
                public array $items { get { if (self::$trace) echo 'get-'; return [1]; } }
            }
            class Hidden { private array $items = [1]; }
            $plain = new Plain;
            for ($i = 0; $i < 120; ++$i) $plain->up($plain);
            foreach ([new Scalar, new Locked, new Hooked, new Hidden] as $o) {
                try { echo $plain->up($o); } catch (Throwable $e) { echo $e->getMessage(); }
                echo '|';
            }
            foreach ([new Scalar, new Locked, new Hooked] as $o) {
                Hooked::$trace = false;
                for ($i = 0; $i < 80; ++$i) {
                    try { $o->local(); } catch (Throwable $e) {}
                }
                Hooked::$trace = true;
                try { echo $o->local(); } catch (Throwable $e) { echo $e->getMessage(); }
                echo '|';
            }
            "#,
                framed,
                false,
            );
            assert_eq!(vm.run_direct(&source), 0);
            let errors = concat!(
                "Cannot use a scalar value as an array|",
                "Cannot indirectly modify readonly property Locked::$items|",
                "get-Indirect modification of Hooked::$items is not allowed|"
            );
            let expected =
                format!("{errors}Cannot access private property Hidden::$items|{errors}");
            assert_eq!(vm.take_output(), expected.as_bytes());
        }
    }

    #[test]
    fn incdec_keeps_both_method_tiers_and_separates_once() {
        use crate::jit::{FramelessState, MethodState};

        for framed in [false, true] {
            let _request = crate::RequestGuard::begin();
            let mut vm = super::super::Vm::new();
            vm.capture_output();
            let before = INCDECS.get();
            let source = r#"
                function steps($a, $k, $numeric) {
                    /* frame */
                    $p = ++$a[$k];
                    $q = --$a[$numeric];
                    $r = $a['02']++;
                    $s = $a[$k . '']--;
                    ++$a[1];
                    $a['02']--;
                    $a[$k]++;
                    --$a[1];
                    return $p*1000000 + $q*100000 + $r*10000 + $s*1000
                        + $a['name']*100 + $a[1]*10 + $a['02'];
                }
                $a = ['name' => 3, 1 => 7, '02' => 5];
                for ($i = 0; $i < 160; ++$i) $n = steps($a, 'name', '1');
                echo $n, ':', $a['name'], $a[1], $a['02'];
            "#
            .replace(
                "/* frame */",
                if framed {
                    "static $calls = 0; ++$calls;"
                } else {
                    ""
                },
            );
            assert_eq!(vm.run_direct(&source), 0);
            assert_eq!(vm.take_output(), b"4654465:375");
            assert!(INCDECS.get() - before > 8 * 100);
            let jit = vm.functions[b"steps".as_slice()].op_array().unwrap().jit();
            if framed {
                assert!(matches!(
                    *jit.method_state.borrow(),
                    MethodState::Compiled(_)
                ));
            } else {
                let state = jit.frameless_state.borrow();
                let FramelessState::Compiled(f) = &*state else {
                    panic!()
                };
                assert_eq!(f.meta.exit_score.get(), 0);
            }
        }
    }

    #[test]
    fn incdec_misses_preserve_handlers_overflow_and_references() {
        for framed in [false, true] {
            let _request = crate::RequestGuard::begin();
            let mut vm = super::super::Vm::new();
            vm.capture_output();
            let source = r#"
                function up($a, $k) {
                    /* frame */
                    $old = $a[$k]++;
                    return [$old, $a[$k]];
                }
                function down($a, $k) {
                    /* frame */
                    return --$a[$k];
                }
                for ($i = 0; $i < 160; ++$i) {
                    up([1], 0);
                    down([1], 0);
                }
                set_error_handler(function($level, $message) {
                    echo $level, '-', $message, '|';
                    return true;
                });
                [$old, $new] = up([], 'absent');
                echo (int)is_null($old), $new, '|';
                [$old, $new] = up([PHP_INT_MAX], 0);
                echo (int)($old === PHP_INT_MAX), (int)is_float($new),
                    (int)is_float(down([PHP_INT_MIN], 0)), '|';
                foreach ([null, 'a', 1.5] as $v) {
                    [$old, $new] = up([$v], 0);
                    echo (int)($old === $v), $new, '|';
                }
                $a = [9];
                $alias =& $a[0];
                [$old, $new] = up($a, 0);
                echo $old, '-', $new, '-', $alias, '-', down($a, 0), '-', $alias;
            "#
            .replace(
                "/* frame */",
                if framed {
                    "static $calls = 0; ++$calls;"
                } else {
                    ""
                },
            );
            assert_eq!(vm.run_direct(&source), 0);
            assert_eq!(
                vm.take_output(),
                concat!(
                    r#"2-Undefined array key "absent"|11|111|11|"#,
                    "8192-Increment on non-numeric string is deprecated, use str_increment() instead|",
                    "1b|12.5|9-10-10-9-9"
                ).as_bytes()
            );
        }
    }

    #[test]
    fn incdec_rejections_never_separate_or_consume_the_result() {
        use crate::{array::ZArray, zval::ZRef};
        let _request = crate::RequestGuard::begin();
        let arr = ArrayHandle::new(ZArray::from_list(vec![
            Zval::Long(i64::MAX),
            Zval::Long(i64::MIN),
            Zval::Null,
            Zval::Ref(ZRef::new(Zval::Long(3))),
            Zval::Long(4),
        ]));
        let mut container = Zval::Arr(arr.clone());
        let mut dst = Zval::Long(17);
        for (index, kind) in [
            (0, INC_PRE),
            (1, DEC_POST),
            (2, INC_POST),
            (3, INC_PRE),
            (5, DEC_PRE),
        ] {
            assert_eq!(
                incdec(&mut container, &Zval::Long(index), Some(&mut dst), kind),
                0
            );
            assert!(matches!(dst, Zval::Long(17)));
        }
        dst = Zval::new_arr();
        assert_eq!(
            incdec(&mut container, &Zval::Long(4), Some(&mut dst), INC_PRE),
            0
        );
        assert!(matches!(dst, Zval::Arr(_)));
        assert!(matches!(container, Zval::Arr(ref a) if ArrayHandle::ptr_eq(a, &arr)));
    }

    #[test]
    fn compiled_bitwise_updates_separate_and_preserve_references() {
        let _request = crate::RequestGuard::begin();
        let mut vm = super::super::Vm::new();
        vm.capture_output();
        let before = UPDATES.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function updateBits($a, $n) {
                $a['mask'] |= 8;
                $a['mask'] &= $n;
                $a['1'] ^= $n + 1;
                return $a;
            }
            $orig = ['mask' => 3, 1 => 2];
            for ($i = 0; $i < 160; ++$i) $new = updateBits($orig, 10);
            echo $orig['mask'], $orig[1], ':', $new['mask'], $new[1], ':';
            $orig['mask'] =& $ref;
            $ref = 1;
            updateBits($orig, 10);
            echo $ref;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"32:109:8");
        assert!(UPDATES.get() - before > 300);
    }
}
