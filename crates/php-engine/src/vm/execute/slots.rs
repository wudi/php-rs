//! Operand access, temporary ownership, assignments and variable paths.

use crate::array::ArrayHandle;
use crate::opcode::{Op, Opcode, Operand, path_base};
use crate::vm::{PathBase, Vm, fflags};
use crate::zval::{ZStr, Zval};

#[inline(always)]
pub(crate) fn slot_is_safe_overwrite(slot: &Zval) -> bool {
    matches!(
        slot,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
    )
}

/// Shared arrays retain their elements. A shared object already in the GC
/// buffer cannot enqueue a destructor or trigger a new root collection.
#[inline(always)]
pub(crate) fn can_release_slot(slot: &Zval) -> bool {
    match slot {
        Zval::Arr(a) => ArrayHandle::strong_count(a) > 1,
        Zval::Obj(o) => o.is_buffered_and_shared(),
        _ => slot_is_safe_overwrite(slot),
    }
}

#[inline(always)]
pub(super) fn slot_has_no_owner(slot: &Zval) -> bool {
    matches!(
        slot,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    )
}

#[inline(always)]
pub(super) fn write_slot_fast(slot: &mut Zval, val: Zval) {
    if slot_has_no_owner(slot) {
        std::mem::forget(std::mem::replace(slot, val));
    } else {
        *slot = val;
    }
}

/// Like zval_ptr_dtor_nogc, release the outer handle without registering
/// a possible root. A final release still destroys nested values normally.
pub(super) fn release_operand_nogc(value: Zval) {
    match value {
        Zval::Obj(object) => object.drop_borrow(),
        Zval::Ref(reference) => reference.drop_borrow(),
        value => drop(value),
    }
}

#[inline(always)]
pub(super) fn immediate_assignment(slots: &[Zval], next: &Op, tmp: u32) -> Option<u32> {
    if next.code == Opcode::Assign
        && next.op2 == Operand::Tmp(tmp)
        && next.result.is_unused()
        && let Operand::Cv(dst) = next.op1
        && can_release_slot(&slots[dst as usize])
    {
        Some(dst)
    } else {
        None
    }
}

/// The caller has validated the temporary and produced a non-reference value.
/// An immediately consumed result can move straight to an ordinary local.
#[inline(always)]
pub(super) fn store_temporary(
    slots: &mut [Zval],
    ops: &[Op],
    ip: usize,
    tmp: u32,
    value: Zval,
) -> usize {
    if let Some(next) = ops.get(ip + 1)
        && let Some(dst) = immediate_assignment(slots, next, tmp)
    {
        write_slot_fast(&mut slots[tmp as usize], Zval::Undef);
        write_slot_fast(&mut slots[dst as usize], value);
        ip + 2
    } else {
        write_slot_fast(&mut slots[tmp as usize], value);
        ip + 1
    }
}

impl Vm<'_> {
    #[inline(always)]
    pub(crate) fn lit(&self, fi: usize, i: u32) -> Zval {
        self.frames[fi].oa().unwrap().literals[i as usize].clone()
    }

    pub(crate) fn undefined_cv(&mut self, fi: usize, i: u32) {
        let name = self.frames[fi].oa().unwrap().vars[i as usize].clone();
        // an auto-global that was unset is reported as a global variable
        // (execute.c:undefined_offset_names / `$GLOBALS` fetch)
        if crate::compile::walk::is_auto_global(name.as_bytes()) {
            self.warn(format!(
                "Undefined global variable ${}",
                name.to_string_lossy()
            ));
        } else {
            self.warn(format!("Undefined variable ${}", name.to_string_lossy()));
        }
    }

    /// BP_VAR_R read (dereferenced).
    #[inline(always)]
    pub(crate) fn rd(&mut self, fi: usize, o: Operand) -> Zval {
        match o {
            Operand::Const(i) => self.lit(fi, i),
            Operand::Cv(i) => {
                let attached = self.frames[fi].flags & fflags::ATTACHED != 0;
                let (v, undef) = match &self.frames[fi].slots[i as usize] {
                    Zval::Undef => (Zval::Null, true),
                    // an attached CV aliases the caller's storage; while that
                    // cell is UNDEF the variable is still undefined
                    Zval::Ref(r) => {
                        let v = r.get();
                        let undef = attached && v.is_undef();
                        (v, undef)
                    }
                    v => (v.clone(), false),
                };
                if undef {
                    self.undefined_cv(fi, i);
                    return Zval::Null;
                }
                v
            }
            Operand::Tmp(i) => std::mem::take(&mut self.frames[fi].slots[i as usize]).unref(),
            Operand::Unused | Operand::Path => Zval::Null,
        }
    }

    /// BP_VAR_IS read: no undefined warning.
    #[inline]
    pub(crate) fn rd_is(&mut self, fi: usize, o: Operand) -> Zval {
        match o {
            Operand::Cv(i) => self.frames[fi].slots[i as usize].deref(),
            o => self.rd(fi, o),
        }
    }

    /// Raw read: keeps references (TMPs taken).
    #[inline]
    pub(crate) fn rd_raw(&mut self, fi: usize, o: Operand) -> Zval {
        match o {
            Operand::Const(i) => self.lit(fi, i),
            Operand::Cv(i) => self.frames[fi].slots[i as usize].clone(),
            Operand::Tmp(i) => std::mem::take(&mut self.frames[fi].slots[i as usize]),
            _ => Zval::Null,
        }
    }

    /// Read without consuming a TMP.
    #[inline]
    pub(crate) fn peek(&mut self, fi: usize, o: Operand) -> Zval {
        match o {
            Operand::Const(i) => self.lit(fi, i),
            Operand::Cv(i) | Operand::Tmp(i) => self.frames[fi].slots[i as usize].deref(),
            _ => Zval::Null,
        }
    }

    /// Include and eval share a cell with the same named variable in
    /// their caller. Count those transparent handles without cloning the
    /// cell. A second name or a typed property is a real PHP reference.
    pub(super) fn match_subject_is_reference(&self, mut fi: usize, operand: Operand) -> bool {
        let Zval::Ref(cell) = self.slot(fi, operand) else {
            return false;
        };
        let Operand::Cv(mut cv) = operand else {
            return true;
        };
        if cell.has_sources() || self.frames[fi].flags & fflags::ATTACHED == 0 {
            return true;
        }
        let mut holders = 1;
        while fi > 0 && self.frames[fi].flags & fflags::ATTACHED != 0 {
            let code = self.frames[fi].oa().unwrap();
            let name = code.vars[cv as usize].as_bytes();
            let caller = if code.auto_globals.contains(&cv) {
                0
            } else {
                fi - 1
            };
            if self.var_read(
                caller,
                name,
                |v| matches!(v, Zval::Ref(r) if crate::zval::ZRef::ptr_eq(r, cell)),
            ) != Some(true)
            {
                break;
            }
            holders += 1;
            let (owner, Some(slot)) = self.var_owner(caller, name) else {
                break;
            };
            fi = owner;
            cv = slot;
        }
        holders == 1 || cell.refcount() > holders
    }

    /// Borrow of a CV/TMP slot, no dereference and no warning.
    #[inline(always)]
    pub(super) fn slot(&self, fi: usize, o: Operand) -> &Zval {
        match o {
            Operand::Cv(i) | Operand::Tmp(i) => &self.frames[fi].slots[i as usize],
            _ => &Zval::Undef,
        }
    }

    /// Borrow a plain integer operand without warnings, reference following or
    /// temporary ownership. Other types retain the ordinary operand read path.
    #[inline(always)]
    pub(super) fn int_operand(&self, fi: usize, operand: Operand) -> Option<i64> {
        let value = match operand {
            Operand::Cv(_) | Operand::Tmp(_) => self.slot(fi, operand),
            Operand::Const(i) => &self.frames[fi].oa().unwrap().literals[i as usize],
            _ => return None,
        };
        match value {
            Zval::Long(n) => Some(*n),
            _ => None,
        }
    }

    /// Borrow a plain numeric operand (Long or Double) as `(f64, is_double)`.
    #[inline(always)]
    pub(super) fn num_operand(&self, fi: usize, operand: Operand) -> Option<(f64, bool)> {
        let value = match operand {
            Operand::Cv(_) | Operand::Tmp(_) => self.slot(fi, operand),
            Operand::Const(i) => &self.frames[fi].oa().unwrap().literals[i as usize],
            _ => return None,
        };
        match value {
            Zval::Double(d) => Some((*d, true)),
            Zval::Long(n) => Some((*n as f64, false)),
            _ => None,
        }
    }

    #[inline(always)]
    pub(super) fn borrowed_string(&self, fi: usize, operand: Operand) -> Option<&ZStr> {
        let value = match operand {
            Operand::Cv(_) => self.slot(fi, operand),
            Operand::Const(i) => &self.frames[fi].oa().unwrap().literals[i as usize],
            _ => return None,
        };
        match value {
            Zval::Str(s) => Some(s),
            _ => None,
        }
    }

    #[inline(always)]
    pub(crate) fn set(&mut self, fi: usize, o: Operand, v: Zval) {
        #[cfg(feature = "vm-profile")]
        if matches!(o, Operand::Tmp(_)) {
            crate::vm_profile::count(|c| &c.tmp_writes);
        }
        match o {
            Operand::Tmp(i) | Operand::Cv(i) => {
                write_slot_fast(&mut self.frames[fi].slots[i as usize], v);
            }
            _ => {}
        }
    }

    /// Assign by value to a variable slot (assign_to_variable).
    #[inline(always)]
    pub(crate) fn assign_to_slot(
        &mut self,
        slot: impl Into<crate::vm::location::Slot>,
        v: Zval,
    ) -> Zval {
        let slot = slot.into();
        self.assign_to_location(
            v,
            |vm| {
                slot.read(vm, |value| match value {
                    Zval::Ref(reference) => Some(reference.clone()),
                    _ => None,
                })
            },
            |vm, value| slot.replace(vm, value),
        )
    }

    /// A direct property write already has a borrowed live object. Do not add
    /// a PHP owner solely to address its declared slot across type checks.
    pub(crate) fn assign_to_declared_slot(
        &mut self,
        object: &crate::object::ZObj,
        index: usize,
        value: Zval,
    ) -> Zval {
        self.assign_to_location(
            value,
            |_| match &object.props.borrow()[index] {
                Zval::Ref(reference) => Some(reference.clone()),
                _ => None,
            },
            |_, value| std::mem::replace(&mut object.props.borrow_mut()[index], value),
        )
    }

    /// A direct dynamic write does not retain the bucket across a callback:
    /// the reference branch retains the reference instead, and the plain
    /// branch replaces immediately. Keep its caller's existing object pin,
    /// without allocating metadata for an escaping location.
    pub(crate) fn assign_to_dynamic_slot(
        &mut self,
        object: &crate::object::ZObj,
        position: usize,
        value: Zval,
    ) -> Zval {
        self.assign_to_location(
            value,
            |_| {
                object
                    .dyn_props
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .query_entry_at(position, |_, value| match value {
                        Zval::Ref(reference) => Some(reference.clone()),
                        _ => None,
                    })
                    .flatten()
            },
            |_, value| {
                object
                    .dyn_props
                    .borrow_mut()
                    .as_mut()
                    .unwrap()
                    .replace_at(position, value)
            },
        )
    }

    /// ASSIGN_DIM already owns a separated header and its RHS. A plain
    /// element replacement is immediate; a reference captures that reference
    /// before coercion. Neither path needs an escaping bucket descriptor.
    pub(crate) fn assign_to_array_slot(
        &mut self,
        array: &crate::array::ZArray,
        position: usize,
        value: Zval,
    ) -> Zval {
        self.assign_to_location(
            value,
            |_| {
                array
                    .query_entry_at(position, |_, value| match value {
                        Zval::Ref(reference) => Some(reference.clone()),
                        _ => None,
                    })
                    .flatten()
            },
            |_, value| array.native_replace_at(position, value),
        )
    }

    fn assign_to_location<R>(
        &mut self,
        value: Zval,
        reference: impl FnOnce(&Vm) -> Option<crate::zval::ZRef>,
        replace: impl FnOnce(&mut Vm, Zval) -> R,
    ) -> Zval {
        let value = value.unref();
        if let Some(reference) = reference(self) {
            if reference.has_sources() {
                return self.assign_to_typed_ref(&reference, value);
            }
            drop(reference.set(value.clone()));
        } else {
            drop(replace(self, value.clone()));
        }
        value
    }

    pub(super) fn op_path_begin(&mut self, fi: usize, op: &Op) {
        let kind = op.ext & 0xff;
        let base = match kind {
            path_base::VAR => match op.op1 {
                Operand::Cv(i) => PathBase::Slot(i),
                Operand::Tmp(i) => {
                    let v = std::mem::take(&mut self.frames[fi].slots[i as usize]);
                    PathBase::Value(v)
                }
                o => PathBase::Value(self.rd(fi, o)),
            },
            path_base::THIS => PathBase::This,
            path_base::STATIC_PROP => {
                match self.static_prop_cell(fi, op, (op.ext >> 8) & 0xff, false) {
                    Some((cell, info)) => PathBase::Static(cell, info),
                    None => PathBase::None,
                }
            }
            path_base::VAR_VAR => {
                let n = self.rd(fi, op.op1);
                match self.to_zstr(&n) {
                    Some(s) => PathBase::VarVar(s),
                    None => PathBase::None,
                }
            }
            path_base::GLOBAL => {
                let n = self.rd(fi, op.op1);
                match self.to_zstr(&n) {
                    Some(s) => PathBase::Global(s),
                    None => PathBase::None,
                }
            }
            _ => PathBase::None,
        };
        let p = &mut self.frame_cold_mut(fi).path;
        p.base = base;
        p.segs.clear();
    }

    /// Variable-variable / $GLOBALS read by name. `global` marks a
    /// FETCH_GLOBAL read (the warning names the global variable).
    pub(crate) fn fetch_var_by_name(
        &mut self,
        target: usize,
        name: &[u8],
        is: bool,
        global: bool,
    ) -> Zval {
        if name == b"GLOBALS" && target == 0 {
            return Zval::arr(self.frame_symbols(0));
        }
        if name == b"this"
            && let Some(t) = &self.frames[target].this
        {
            return Zval::Obj(t.clone());
        }
        match self.var_read(target, name, Zval::deref) {
            Some(v) => v,
            None => {
                if !is {
                    self.warn(format!(
                        "Undefined {}variable ${}",
                        if global { "global " } else { "" },
                        String::from_utf8_lossy(name)
                    ));
                }
                Zval::Null
            }
        }
    }

    pub(super) fn op_make_ref(&mut self, fi: usize, op: &Op) {
        match op.op1 {
            Operand::Cv(i) => {
                let r = crate::vm::make_ref(&mut self.frames[fi].slots[i as usize]);
                self.set(fi, op.result, Zval::Ref(r));
            }
            Operand::Path => {
                if let Some(r) = self.path_make_ref(fi) {
                    self.set(fi, op.result, Zval::Ref(r));
                }
            }
            o => {
                // `MAKE_REF` on a VAR copies it as-is unless it is an
                // indirect (vm_def.h:9288); a by-ref list fetch already
                // left the element's reference in the slot
                let v = self.rd_raw(fi, o);
                self.set(fi, op.result, v);
            }
        }
    }
}
