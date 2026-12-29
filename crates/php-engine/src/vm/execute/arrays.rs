//! Array construction, destructuring, iteration and counting.

use super::slots::write_slot_fast;
use super::{DimCtx, slot_is_safe_overwrite};
use crate::array::ArrayHandle;
use crate::opcode::{Op, Opcode, Operand};
use crate::vm::Vm;
use crate::zval::Zval;

/// Construct a by-value element without materializing the intermediate
/// array in a second owner. Leave diagnostic and reference reads to rd().
pub(super) fn try_array_element(slots: &mut [Zval], literals: &[Zval], op: &Op) -> bool {
    use crate::array::Key;

    let Operand::Tmp(dst) = op.result else {
        return false;
    };
    let init = op.code == Opcode::InitArray;
    let target = &slots[dst as usize];
    if init {
        if !slot_is_safe_overwrite(target) {
            return false;
        }
    } else if !matches!(target, Zval::Arr(_)) {
        return false;
    }
    let key = match op.op2 {
        Operand::Unused => None,
        Operand::Const(i) => match &literals[i as usize] {
            Zval::Long(k) => Some(Key::Int(*k)),
            Zval::Str(k) => Some(Key::from_zstr(k)),
            _ => return false,
        },
        _ => return false,
    };
    let value = match op.op1 {
        Operand::Const(i) => literals[i as usize].clone(),
        Operand::Cv(i) if !matches!(slots[i as usize], Zval::Undef | Zval::Ref(_)) => {
            slots[i as usize].clone()
        }
        Operand::Tmp(i) if i != dst && !slots[i as usize].is_ref() => {
            std::mem::take(&mut slots[i as usize])
        }
        _ => return false,
    };
    if init && key.is_none() && op.ext == 0 {
        let array = crate::array::ZArray::from_exact_values(std::iter::once(value));
        write_slot_fast(&mut slots[dst as usize], Zval::arr(array));
        return true;
    }
    if init {
        write_slot_fast(
            &mut slots[dst as usize],
            Zval::arr(crate::array::ZArray::for_literal((op.ext >> 1) as usize)),
        );
    }
    let Zval::Arr(array) = &mut slots[dst as usize] else {
        unreachable!();
    };
    let array = ArrayHandle::make_mut(array);
    if let Some(key) = key {
        array.set(key, value);
    } else if let Err(value) = array.native_push(value) {
        // A saturated next index can still be occupied. Restore the operand
        // before letting the ordinary handler issue the error.
        if let Operand::Tmp(i) = op.op1 {
            slots[i as usize] = value;
        }
        return false;
    }
    true
}

impl Vm<'_> {
    pub(crate) fn op_add_array_element(&mut self, fi: usize, op: &Op) {
        if op.code == Opcode::InitArray {
            self.set(
                fi,
                op.result,
                Zval::arr(crate::array::ZArray::for_literal((op.ext >> 1) as usize)),
            );
            if op.op1.is_unused() {
                return;
            }
        }
        let val = if op.ext & 1 != 0 {
            self.rd_raw(fi, op.op1)
        } else {
            self.rd(fi, op.op1)
        };
        let key = match op.op2 {
            Operand::Unused => None,
            o => Some(self.rd(fi, o)),
        };
        let key = match key {
            Some(k) => match self.dim_to_key(&k, DimCtx::ArrayLiteral) {
                Some(k) => Some(k),
                None => return,
            },
            None => None,
        };
        let Operand::Tmp(t) = op.result else { return };
        let mut arr = std::mem::take(&mut self.frames[fi].slots[t as usize]);
        if let Zval::Arr(a) = &mut arr {
            let a = ArrayHandle::make_mut(a);
            match key {
                Some(k) => {
                    a.set(k, val);
                }
                None => {
                    if a.push(val).is_none() {
                        self.plain_error("Cannot add element to the array as the next element is already occupied");
                    }
                }
            }
        }
        self.frames[fi].slots[t as usize] = arr;
    }

    pub(super) fn op_add_array_unpack(&mut self, fi: usize, op: &Op) {
        let v = self.rd(fi, op.op1);
        let Operand::Tmp(t) = op.result else { return };
        let mut items: Vec<(Option<crate::array::Key>, Zval)> = Vec::new();
        match &v {
            Zval::Arr(a) => {
                if let Zval::Arr(dest) = &mut self.frames[fi].slots[t as usize]
                    && let Some(array) = ArrayHandle::get_mut(dest)
                    && array.unpack_packed(a)
                {
                    return;
                }
                // Snapshot before replacing string keys, which can release
                // objects. Array keys have already undergone normalization.
                items = a.map_entries(|key, value| {
                    let key = (!key.is_int()).then(|| key.clone());
                    (key, crate::array::unref_copy(value))
                });
            }
            Zval::Obj(o) if o.ce().is_subclass_of_name(b"traversable") => {
                let o = o.clone();
                let mut err = false;
                self.iterate_object(&o, &mut |vm, k, v| {
                    // Traversable yields are read by value before advancing
                    // the iterator, even when a generator yields references.
                    let v = v.unref();
                    match k {
                        Zval::Long(_) => items.push((None, v)),
                        Zval::Str(s) => match crate::array::Key::from_zstr(&s) {
                            crate::array::Key::Int(_) => items.push((None, v)),
                            other => items.push((Some(other), v)),
                        },
                        _ => {
                            vm.plain_error(
                                "Keys must be of type int|string during array unpacking",
                            );
                            err = true;
                            return false;
                        }
                    }
                    true
                });
                if err || self.exception.is_some() {
                    return;
                }
            }
            _ => {
                self.plain_error(format!(
                    "Only arrays and Traversables can be unpacked, {} given",
                    v.value_name()
                ));
                return;
            }
        }
        let mut arr = std::mem::take(&mut self.frames[fi].slots[t as usize]);
        if let Zval::Arr(a) = &mut arr {
            let a = ArrayHandle::make_mut(a);
            for (k, v) in items {
                match k {
                    Some(k) => {
                        a.set(k, v);
                    }
                    None => {
                        if a.push(v).is_none() {
                            self.plain_error("Cannot add element to the array as the next element is already occupied");
                            break;
                        }
                    }
                }
            }
        }
        self.frames[fi].slots[t as usize] = arr;
    }

    pub(crate) fn op_fetch_list(&mut self, fi: usize, op: &Op) {
        let by_ref = op.ext & 1 != 0;
        let key = self.rd(fi, op.op2);
        if by_ref {
            // `FETCH_LIST_W` / `FETCH_DIM_W` in list context: the
            // element slot becomes a reference inside the container; the
            // following MAKE_REF hands that reference on.
            let Some(k) = self.dim_to_key(&key, DimCtx::Write) else {
                return;
            };
            let container = match op.op1 {
                Operand::Tmp(i) | Operand::Cv(i) => self.frames[fi].slots[i as usize].clone(),
                o => self.peek(fi, o),
            };
            if let Zval::Obj(o) = container.deref() {
                // `fetch_dimension_address` object branch: read_dimension
                // in write mode; a non-reference result already carried the
                // indirect-modification notice
                let v = self.array_access_get_w(&o, Some(&key), crate::vm::paths::FetchMode::Ref);
                if self.exception.is_some() {
                    return;
                }
                let r = match v {
                    Zval::Ref(r) => Zval::Ref(r),
                    Zval::Undef => return,
                    v => Zval::Ref(crate::zval::ZRef::new(v)),
                };
                self.set(fi, op.result, r);
                return;
            }
            // `FETCH_LIST_W` on a VAR that is not a reference only warns, then
            // falls back to a plain by-value read (`vm_def.h:2452`)
            if let Zval::Ref(r) = &container {
                // `fetch_dimension_address`: a reference to null/false is
                // auto-vivified into an array; anything else errors
                let inner_kind = r.borrow().deref();
                let mut inner = r.borrow_mut();
                if matches!(inner_kind, Zval::Null | Zval::Bool(false) | Zval::Undef) {
                    *inner = Zval::new_arr();
                }
                if let Zval::Arr(a) = &mut *inner {
                    let a = ArrayHandle::make_mut(a);
                    let (p, _) = a.lookup_or_insert(k, Zval::Null);
                    let er = a.update_at(p, crate::vm::make_ref);
                    drop(inner);
                    self.set(fi, op.result, Zval::Ref(er));
                } else {
                    drop(inner);
                    // `wrong_string_offset_error` for FETCH_LIST_W; an
                    // object container reports the object error
                    if matches!(inner_kind, Zval::Str(_)) {
                        self.plain_error("Cannot create references to/from string offsets");
                    } else if let Zval::Obj(o) = &inner_kind {
                        self.plain_error(format!(
                            "Cannot use object of type {} as array",
                            o.class_name().c_str()
                        ));
                    } else {
                        self.plain_error("Cannot use a scalar value as an array");
                    }
                }
                return;
            }
            self.notice("Attempting to set reference to non referenceable value");
            if self.exception.is_some() {
                return;
            }
        }
        let container = self.peek(fi, op.op1);
        let v = match &container {
            Zval::Arr(_) => self.fetch_dim_read(&container, &key, false),
            Zval::Obj(_) => self.fetch_dim_read(&container, &key, false),
            v => {
                // a string container is not read either (`!is_list &&` guards
                // the string branch of fetch_dimension_address_read)
                // `is_list && Z_TYPE_P(container) > IS_NULL` warns per element
                let d = v.deref();
                if !matches!(d, Zval::Null | Zval::Undef) {
                    self.warn(format!("Cannot use {} as array", d.type_name()));
                }
                Zval::Null
            }
        };
        if self.exception.is_none() {
            self.set(fi, op.result, v);
        }
    }
}

/// Recycled frames retain their iterator capacity. Check for a free
/// cursor before moving a temporary array into the snapshot.
#[inline(never)]
pub(super) fn start_array_iteration(
    slots: &mut [Zval],
    literals: &[Zval],
    op: &Op,
    ip: usize,
    cold: &mut Option<Box<crate::vm::FrameCold>>,
    recycle: impl FnOnce() -> Option<Box<crate::vm::FrameCold>>,
) -> Option<usize> {
    let Operand::Tmp(iter) = op.result else {
        return None;
    };
    let source = match op.op1 {
        Operand::Cv(i) | Operand::Tmp(i) => &slots[i as usize],
        Operand::Const(i) => &literals[i as usize],
        _ => return None,
    };
    let Zval::Arr(arr) = source else {
        return None;
    };
    if arr.is_empty() {
        if let Operand::Tmp(i) = op.op1 {
            if ArrayHandle::strong_count(arr) == 1 {
                return None;
            }
            slots[i as usize] = Zval::Undef;
        }
        return Some(op.jmp as usize);
    }
    if !slot_is_safe_overwrite(&slots[iter as usize]) {
        return None;
    }
    if cold.is_none() {
        *cold = recycle();
    }
    let iters = &mut cold.as_deref_mut()?.iters;
    if iters.len() == iters.capacity() || iters.iter().any(|(id, _)| *id == iter) {
        return None;
    }
    let arr = if let Operand::Tmp(i) = op.op1 {
        let Zval::Arr(value) = std::mem::take(&mut slots[i as usize]) else {
            unreachable!()
        };
        value
    } else {
        arr.clone()
    };
    iters.push((iter, crate::vm::iter::FeIter::Arr { arr, pos: 0 }));
    write_slot_fast(&mut slots[iter as usize], Zval::Long(0));
    Some(ip + 1)
}

#[inline(always)]
pub(super) fn fused_foreach_add(
    slots: &[Zval],
    cold: Option<&mut crate::vm::FrameCold>,
    ops: &[Op],
    ip: usize,
) -> Option<(u32, u32, u32, i64, i64)> {
    let fetch = ops.get(ip)?;
    let add = ops.get(ip + 1)?;
    let Operand::Tmp(iter) = fetch.op1 else {
        return None;
    };
    let Operand::Cv(dst) = fetch.op2 else {
        return None;
    };
    let Operand::Cv(acc) = add.op1 else {
        return None;
    };
    let Operand::Tmp(add_temp) = add.result else {
        return None;
    };
    if dst == acc
        || dst == add_temp
        || acc == add_temp
        || !slot_is_safe_overwrite(slots.get(dst as usize)?)
        || !slot_is_safe_overwrite(slots.get(add_temp as usize)?)
    {
        return None;
    }
    let cold = cold?;
    let (next, value) = {
        let (id, iterator) = cold.iters.last_mut()?;
        if *id != iter {
            return None;
        }
        let crate::vm::iter::FeIter::Arr { arr, pos } = iterator else {
            return None;
        };
        let (next, _, value) = arr.next_valid_entry(*pos, false)?;
        let Zval::Long(value) = value else {
            return None;
        };
        (next, value)
    };
    let Zval::Long(current) = slots.get(acc as usize)? else {
        return None;
    };
    let sum = current.checked_add(value)?;
    let (id, crate::vm::iter::FeIter::Arr { pos, .. }) = cold.iters.last_mut()? else {
        return None;
    };
    if *id != iter {
        return None;
    }
    *pos = next;
    Some((dst, add_temp, acc, value, sum))
}

#[inline(always)]
pub(super) fn fused_count_add(slots: &mut [Zval], ops: &[Op], ip: usize) -> Option<()> {
    let count = &ops[ip];
    let add = &ops[ip + 1];
    let assign = &ops[ip + 2];
    let Operand::Cv(array_slot) = count.op1 else {
        return None;
    };
    let Operand::Tmp(count_temp) = count.result else {
        return None;
    };
    let (Operand::Cv(acc), Operand::Tmp(add_temp)) = (add.op1, add.result) else {
        return None;
    };
    if add.op2 != count.result
        || assign.op1 != add.op1
        || assign.op2 != add.result
        || count_temp == add_temp
        || count_temp == acc
        || add_temp == acc
        || !slot_is_safe_overwrite(slots.get(count_temp as usize)?)
        || !slot_is_safe_overwrite(slots.get(add_temp as usize)?)
    {
        return None;
    }
    let Zval::Arr(array) = slots.get(array_slot as usize)? else {
        return None;
    };
    let Zval::Long(current) = slots.get(acc as usize)? else {
        return None;
    };
    let size = i64::try_from(array.len()).ok()?;
    let sum = current.checked_add(size)?;
    write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
    write_slot_fast(&mut slots[count_temp as usize], Zval::Undef);
    write_slot_fast(&mut slots[add_temp as usize], Zval::Undef);
    Some(())
}

#[inline]
pub(super) fn array_count(value: &Zval) -> Option<i64> {
    match value {
        Zval::Arr(a) => Some(a.len() as i64),
        Zval::Ref(r) => array_count(&r.borrow()),
        _ => None,
    }
}

/// COUNT has no internal-function argument frame. Transfer the receiver
/// handle to Countable::count(); the opcode retains any TMP/VAR separately.
/// The normal count() builtin keeps its own argument/frame lifetime policy.
pub(super) fn count_value(vm: &mut Vm, value: Zval, name: &str) -> Option<i64> {
    #[cfg(not(target_os = "wasi"))]
    if let Zval::Obj(object) = &value
        && let Some(count) = crate::builtins::ffi::count(vm, object)
    {
        return count;
    }
    match value {
        Zval::Arr(a) => Some(a.len() as i64),
        Zval::Obj(o) if o.ce().is_subclass_of_name(b"countable") => {
            let method = o.ce().methods.get(b"count".as_slice()).cloned();
            let result = match method {
                Some(f) => vm.call_method_func(o, f, Vec::new()),
                None => vm.call_method_by_name(&Zval::Obj(o), b"count", Vec::new()),
            };
            result.map(|r| vm.to_long_cast(&r))
        }
        other => {
            vm.type_error(format!(
                "{name}(): Argument #1 ($value) must be of type Countable|array, {} given",
                other.value_name()
            ));
            None
        }
    }
}
