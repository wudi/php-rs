//! Prepare positional, named, by-reference and unpacked arguments for pending calls.

use super::dispatch::PositionalBuiltin;
use super::param_suffix;
use crate::args::ArgumentValues;
use crate::array::{ArrayHandle, ArraySnapshot, BoxArray, Key, ZArray};
use crate::compile::expr::{
    SEND_ARGS, SEND_FROM_CALL, SEND_TEMP_WRITE, SEND_THIS, SEND_USER, SEND_VAL_EX,
};
use crate::func::{Func, FuncBody};
use crate::opcode::{Op, Opcode, Operand};
use crate::vm::{self, Call, Vm};
use crate::zval::{ZRef, ZStr, Zval};

impl Call {
    /// A plain CV can supply either a snapshot or a writable alias. Keep
    /// special sends and reference diagnostics in op_send.
    #[inline]
    pub(in crate::vm) fn try_send_positional(
        &mut self,
        pool: &mut crate::value_buffer::SlotPool,
        slots: &mut [Zval],
        literals: &[Zval],
        op: &Op,
    ) -> bool {
        let argno = (op.ext & SEND_ARGS) as usize;
        if argno == 0 || self.magic_name.is_some() {
            return false;
        }
        // Most sends fall inside the declaration's by-value prefix. Only
        // positions at or after its first reference need the parameter table.
        if !self.func.accepts_positional_values(argno) && self.func.arg_by_ref(argno - 1) {
            return self.send_positional_reference(pool, slots, op, argno);
        }
        let value = match op.op1 {
            Operand::Cv(i) => match &slots[i as usize] {
                Zval::Ref(r) if op.code == Opcode::SendVarEx && op.ext == argno as u32 => {
                    let inner = r.borrow();
                    if inner.is_undef() {
                        return false;
                    }
                    inner.clone()
                }
                Zval::Undef | Zval::Ref(_) | Zval::Indirect(_) => return false,
                value => value.clone(),
            },
            Operand::Const(i) => literals[i as usize].clone(),
            Operand::Tmp(i) => {
                let slot = &mut slots[i as usize];
                if matches!(slot, Zval::Undef | Zval::Ref(_)) {
                    return false;
                }
                std::mem::take(slot)
            }
            _ => return false,
        };
        self.push_positional(pool, value);
        true
    }

    /// Only a plain variable send can bind a writable alias. In particular
    /// an undefined CV can be initialized here without a read diagnostic.
    #[inline(never)]
    fn send_positional_reference(
        &mut self,
        pool: &mut crate::value_buffer::SlotPool,
        slots: &mut [Zval],
        op: &Op,
        argno: usize,
    ) -> bool {
        let Operand::Cv(i) = op.op1 else { return false };
        if op.code != Opcode::SendVarEx || op.ext != argno as u32 {
            return false;
        }
        let reference = match &mut slots[i as usize] {
            Zval::Ref(r) => r.clone(),
            Zval::Indirect(_) => return false,
            slot if crate::mem::has_reference_headroom() => vm::make_ref(slot),
            _ => return false,
        };
        self.push_positional(pool, Zval::Ref(reference));
        true
    }

    /// Only a positional value from a user call can bypass the temporary.
    /// Leave named arguments and reference diagnostics to the SEND handler.
    #[inline]
    pub(in crate::vm) fn accepts_return_value(&self, send: &Op) -> bool {
        let argno = send.ext & SEND_ARGS;
        send.op2.is_unused()
            && send.ext == (SEND_FROM_CALL | argno)
            && argno != 0
            && self.magic_name.is_none()
            && !self.func.arg_by_ref(argno as usize - 1)
    }

    #[inline(always)]
    pub(crate) fn push_positional(
        &mut self,
        pool: &mut crate::value_buffer::SlotPool,
        value: Zval,
    ) {
        if self.args.capacity() != 0 {
            self.args.push(value);
        } else {
            self.push_first_positional(pool, value);
        }
    }

    /// Initialize the first slot while the reservation is still local.
    /// Later sends need neither the allocation path nor a buffer move.
    #[inline(never)]
    fn push_first_positional(&mut self, pool: &mut crate::value_buffer::SlotPool, value: Zval) {
        let mut args = self.positional_reservation(pool);
        args.push(value);
        self.install_reservation(args);
    }

    /// The first SEND can write straight into the final reservation. A
    /// zero-capacity ValueBuffer has no stack range, allocation or owner.
    #[inline(always)]
    pub(super) fn install_reservation(&mut self, args: crate::value_buffer::ValueBuffer) {
        debug_assert_eq!(self.args.capacity(), 0);
        std::mem::forget(std::mem::replace(&mut self.args, args));
    }

    #[inline]
    pub(super) fn positional_reservation(
        &self,
        pool: &mut crate::value_buffer::SlotPool,
    ) -> crate::value_buffer::ValueBuffer {
        match &self.func.body {
            FuncBody::User(oa) if oa.auto_globals.is_empty() && !self.func.is_variadic() => {
                let count = oa.num_slots as usize;
                if self.magic_name.is_none() && !oa.is_generator {
                    pool.pending(count)
                } else {
                    pool.acquire(count)
                }
            }
            FuncBody::Builtin(_) if self.magic_name.is_none() => {
                // Include literal defaults. A full stack uses ordinary SEND growth.
                let count = PositionalBuiltin::reservation(&self.func);
                ArgumentValues::try_stack_capacity(count)
                    .map(crate::value_buffer::ValueBuffer::from_values)
                    .unwrap_or_default()
            }
            _ => Default::default(),
        }
    }

    /// A positional list sent entirely by value needs no key snapshot or
    /// per-element parameter lookup. Finish reservation before borrowing
    /// the buckets. Reference diagnostics can reenter PHP.
    pub(super) fn append_value_list(
        &mut self,
        pool: &mut crate::value_buffer::SlotPool,
        array: &ZArray,
    ) -> bool {
        let n = array.len();
        if self.has_named
            || !self.func.accepts_positional_values(self.args.len() + n)
            || !array.is_list()
        {
            return false;
        }
        if n != 0 && self.args.capacity() == 0 {
            self.install_reservation(self.positional_reservation(pool));
        }
        self.args.reserve(n);
        array.for_each_entry(|_, value| self.args.push(value.deref()));
        true
    }
}

impl Vm<'_> {
    pub(super) fn param_index(f: &Func, name: &[u8]) -> Option<usize> {
        f.params
            .iter()
            .position(|p| !p.variadic && p.name.as_bytes() == name)
    }

    /// Extra names stay in the named table but take their passing mode
    /// and diagnostic number from the variadic parameter (execute.c:5540).
    fn send_index(func: &Func, fixed: Option<usize>) -> usize {
        fixed.unwrap_or_else(|| func.num_params())
    }

    /// Consume a direct property path without allocating path segments.
    /// No operand is moved before the final access and ownership checks.
    pub(in crate::vm) fn try_property_path(
        &mut self,
        fi: usize,
        ops: &[Op],
        ip: usize,
    ) -> Option<u32> {
        use crate::opcode::path_base;
        let begin = &ops[ip];
        let property = ops.get(ip + 1)?;
        let use_op = ops.get(ip + 2)?;
        if property.code != Opcode::PathObj
            || use_op.op1 != Operand::Path
            || !matches!(use_op.code, Opcode::SendVarEx | Opcode::AssignDim)
        {
            return None;
        }
        let state = &mut **self;
        if state.exception.is_some() || state.safepoint.get() != 0 || state.delayed_oom.is_some() {
            return None;
        }
        let frame = &mut state.frames[fi];
        if let Some(cold) = &frame.cold
            && (!matches!(cold.path.base, vm::PathBase::None) || !cold.path.segs.is_empty())
        {
            return None;
        }
        // CVs precede all temporaries. Keep the receiver borrowed while
        // moving a temporary RHS only after the bucket has been checked.
        let data = if use_op.code == Opcode::AssignDim {
            let data = ops.get(ip + 3)?;
            if !use_op.result.is_unused() || data.code != Opcode::OpData {
                return None;
            }
            data.op1
        } else {
            Operand::Unused
        };
        let split = match data {
            Operand::Tmp(i) => i as usize,
            _ => frame.slots.len(),
        };
        let scope = frame.scope();
        let (locals, temps) = frame.slots.split_at_mut(split);
        let object = match (begin.ext, begin.op1) {
            (path_base::THIS, Operand::Unused) => frame.this.as_ref()?,
            (path_base::VAR, Operand::Cv(i)) => match &locals[i as usize] {
                Zval::Obj(o) => o,
                _ => return None,
            },
            _ => return None,
        };
        let oa = frame.func.op_array()?;
        let literals = &oa.literals;
        if use_op.code == Opcode::SendVarEx {
            let call = frame.calls.last_mut()?;
            let argno = (use_op.ext & SEND_ARGS) as usize;
            if !use_op.op2.is_unused()
                || use_op.ext & SEND_FROM_CALL != 0
                || argno == 0
                || call.magic_name.is_some()
                || call.func.arg_by_ref(argno - 1)
            {
                return None;
            }
            let index = vm::objects::path_property_slot(object, scope, oa, property, false)?;
            let value = vm::objects::defined_property(object, index)?;
            call.push_positional(&mut state.slot_pool, value);
            return Some(3);
        }

        let index = vm::execute::local_or_literal_int(locals, literals, use_op.op2);
        if index.is_none() && !use_op.op2.is_unused() {
            return None;
        }
        // CVs and literals stay borrowed. A temporary belongs to this write,
        // but must remain in its slot until the destination accepts it.
        let borrowed = match data {
            Operand::Cv(i) => Some(&locals[i as usize]),
            Operand::Const(i) => Some(&literals[i as usize]),
            Operand::Tmp(_) => None,
            _ => return None,
        };
        if matches!(
            borrowed.unwrap_or_else(|| &temps[0]),
            Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)
        ) {
            return None;
        }
        let slot = vm::objects::path_property_slot(object, scope, oa, property, true)?;
        let mut props = object.props.borrow_mut();
        let Zval::Arr(array) = &mut props[slot] else {
            return None;
        };
        let array = ArrayHandle::get_mut(array)?;
        let take_value = || match borrowed {
            Some(value) => value.clone(),
            None => std::mem::take(&mut temps[0]),
        };
        let Some(index) = index else {
            let appended = array.push_reserved(take_value);
            // Leave misses to the ordinary handler to avoid counting them twice.
            #[cfg(feature = "vm-profile")]
            if appended {
                crate::vm_profile::count(|c| &c.guarded_declared_append_attempts);
                crate::vm_profile::count(|c| &c.guarded_declared_append_hits);
            }
            return appended.then_some(4);
        };
        if let Some(Zval::Long(value)) = borrowed
            && let Ok(offset) = usize::try_from(index)
            && array.overwrite_packed_scalar(offset, Zval::Long(*value))
        {
            return Some(4);
        }
        let displaced = array.replace_existing_int(index, |old| {
            vm::execute::can_release_slot(old).then(take_value)
        })?;
        drop(props);
        drop(displaced);
        Some(4)
    }

    /// Return the SEND index for a local offset or a declared property
    /// followed by an offset. The original instructions remain valid entries.
    #[inline]
    pub(crate) fn dimension_send_end(ops: &[Op], ip: usize) -> Option<usize> {
        use crate::opcode::path_base;
        let begin = &ops[ip];
        let local = begin.ext == path_base::VAR && matches!(begin.op1, Operand::Cv(_));
        let next = ops.get(ip + 1)?;
        let end = if next.code == Opcode::PathObj
            && matches!(next.op2, Operand::Const(_))
            && (local || begin.ext == path_base::THIS)
        {
            ip + 3
        } else if local {
            ip + 2
        } else {
            return None;
        };
        let send = ops.get(end)?;
        let dim = &ops[end - 1];
        (dim.code == Opcode::PathDim
            && matches!(
                dim.op2,
                Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
            )
            && send.code == Opcode::SendVarEx
            && send.op1 == Operand::Path
            && send.op2 == Operand::Unused
            && send.ext & SEND_FROM_CALL == 0)
            .then_some(end)
    }

    /// A successful read cannot issue a diagnostic or invoke user code.
    /// Keep a temporary key live until every guard has passed.
    #[inline]
    pub(crate) fn try_send_dimension(
        &mut self,
        fi: usize,
        ops: &[Op],
        ip: usize,
        end: usize,
    ) -> bool {
        debug_assert_eq!(Self::dimension_send_end(ops, ip), Some(end));
        let state = &mut **self;
        if state.exception.is_some() || state.safepoint.get() != 0 || state.delayed_oom.is_some() {
            return false;
        }
        let frame = &mut state.frames[fi];
        if let Some(cold) = &frame.cold
            && (!matches!(cold.path.base, vm::PathBase::None) || !cold.path.segs.is_empty())
        {
            return false;
        }
        let scope = frame.scope();
        let Some(call) = frame.calls.last_mut() else {
            return false;
        };
        let argno = (ops[end].ext & SEND_ARGS) as usize;
        if argno == 0 || call.magic_name.is_some() || call.func.arg_by_ref(argno - 1) {
            return false;
        }
        let key_op = ops[end - 1].op2;
        let key = match key_op {
            Operand::Const(i) => &frame.func.op_array().unwrap().literals[i as usize],
            Operand::Cv(i) => &frame.slots[i as usize],
            Operand::Tmp(i) => match &frame.slots[i as usize] {
                v @ (Zval::Long(_) | Zval::Str(_)) => v,
                _ => return false,
            },
            _ => return false,
        };
        let value = if end == ip + 2 {
            let Operand::Cv(src) = ops[ip].op1 else {
                return false;
            };
            vm::execute::DimensionRead::Read.query(&frame.slots[src as usize], key)
        } else {
            let object = match ops[ip].op1 {
                Operand::Cv(i) => match &frame.slots[i as usize] {
                    Zval::Obj(o) => o,
                    _ => return false,
                },
                Operand::Unused => match &frame.this {
                    Some(o) => o,
                    None => return false,
                },
                _ => return false,
            };
            let Some(slot) = vm::objects::path_property_slot(
                object,
                scope,
                frame.func.op_array().unwrap(),
                &ops[ip + 1],
                false,
            ) else {
                return false;
            };
            let props = object.props.borrow();
            vm::execute::DimensionRead::Read.query(&props[slot], key)
        };
        let Some(value) = value else { return false };
        if let Operand::Tmp(i) = key_op {
            frame.slots[i as usize] = Zval::Undef;
        }
        call.push_positional(&mut state.slot_pool, value);
        true
    }

    #[inline]
    pub(crate) fn try_send_value(&mut self, fi: usize, op: &Op) -> bool {
        if op.op2 != Operand::Unused || self.exception.is_some() {
            return false;
        }
        let state = &mut **self;
        let frame = &mut state.frames[fi];
        let Some(call) = frame.calls.last_mut() else {
            return false;
        };
        let literals = &frame.func.op_array().unwrap().literals;
        call.try_send_positional(&mut state.slot_pool, &mut frame.slots, literals, op)
    }

    pub(crate) fn op_send(&mut self, fi: usize, op: &Op) {
        if self.try_send_value(fi, op) {
            return;
        }
        let argno = (op.ext & SEND_ARGS) as usize;
        let named: Option<ZStr> = match op.op2 {
            Operand::Const(i) => match self.lit(fi, i) {
                Zval::Str(s) => Some(s),
                _ => None,
            },
            _ => None,
        };
        let Some(call) = self.frames[fi].calls.last() else {
            return;
        };
        let func = call.func.clone();
        let is_magic = call.magic_name.is_some();
        // the parameter this arg binds to (by-ref decision)
        let pidx: Option<usize> = match &named {
            Some(n) => {
                if is_magic {
                    None
                } else {
                    Self::param_index(&func, n)
                }
            }
            None => Some(argno - 1),
        };
        let by_ref = !is_magic && func.arg_by_ref(Self::send_index(&func, pidx));
        if by_ref && op.ext & SEND_TEMP_WRITE != 0 {
            self.plain_error("Cannot use temporary expression in write context");
            return;
        }
        // SEND_VAR_NO_REF / _EX: a temporary reaching a by-ref parameter
        // is wrapped in a reference with a Notice instead of an Error
        // (vm_def.h:4988, 5019)
        let no_ref = op.code == Opcode::SendVarEx
            && op.ext & (SEND_FROM_CALL | SEND_THIS) == 0
            && by_ref
            && !pidx.is_some_and(|i| func.arg_prefer_ref(i));
        let v = match op.code {
            Opcode::SendVal => {
                let v = self.rd(fi, op.op1);
                let prefer = pidx.is_some_and(|i| func.arg_prefer_ref(i));
                if by_ref && op.ext & SEND_USER != 0 {
                    // SEND_USER: a real by-ref parameter warns and is
                    // wrapped. @prefer-ref (`array_multisort`) takes the value.
                    if !pidx.is_some_and(|i| func.arg_prefer_ref(i)) {
                        self.warn(format!(
                            "{}(): Argument #{}{} must be passed by reference, value given",
                            vm::errors::func_display_name(&func),
                            argno,
                            param_suffix(&func, argno)
                        ));
                        self.push_arg(fi, named, pidx, Zval::Ref(ZRef::new(v)));
                        return;
                    }
                    self.push_arg(fi, named, pidx, v);
                    return;
                }
                if by_ref && !prefer && op.ext & SEND_VAL_EX != 0 {
                    // a named arg that missed every parameter lands in the
                    // variadic, which is arg #num_args+1 (execute.c:5543)
                    let shown = pidx.map(|i| i + 1).unwrap_or_else(|| {
                        if named.is_some() {
                            func.num_params() + 1
                        } else {
                            argno
                        }
                    });
                    let pname = param_suffix(&func, shown);
                    self.plain_error(format!(
                        "{}(): Argument #{}{} could not be passed by reference",
                        vm::errors::func_display_name(&func),
                        shown,
                        pname
                    ));
                    return;
                }
                v
            }
            _ => {
                if op.ext & SEND_FROM_CALL != 0 {
                    let v = self.rd_raw(fi, op.op1);
                    if by_ref {
                        match v {
                            // a by-ref return stays a reference
                            Zval::Ref(r) => Zval::Ref(r),
                            v if pidx.is_some_and(|i| func.arg_prefer_ref(i)) => v,
                            // SEND_VAR_NO_REF/_EX: a call result is an
                            // IS_VAR, so a value return is wrapped in a
                            // reference with a Notice (vm_def.h:4989)
                            v => {
                                self.notice("Only variables should be passed by reference");
                                Zval::Ref(ZRef::new(v))
                            }
                        }
                    } else {
                        v.unref()
                    }
                } else if by_ref {
                    match op.op1 {
                        Operand::Cv(i) => {
                            Zval::Ref(vm::make_ref(&mut self.frames[fi].slots[i as usize]))
                        }
                        Operand::Path => match self.path_make_ref(fi) {
                            Some(r) => Zval::Ref(r),
                            None => return,
                        },
                        o => match self.rd_raw(fi, o) {
                            Zval::Ref(r) => Zval::Ref(r),
                            v => {
                                if no_ref {
                                    self.notice("Only variables should be passed by reference");
                                }
                                Zval::Ref(ZRef::new(v))
                            }
                        },
                    }
                } else {
                    match op.op1 {
                        Operand::Path => self.path_read(fi),
                        o => self.rd(fi, o),
                    }
                }
            }
        };
        if self.exception.is_some() {
            return;
        }
        self.push_arg(fi, named, pidx, v);
    }

    fn push_arg(&mut self, fi: usize, named: Option<ZStr>, pidx: Option<usize>, v: Zval) {
        let state = &mut **self;
        let call = state.frames[fi].calls.last_mut().unwrap();
        match named {
            None => call.push_positional(&mut state.slot_pool, v),
            Some(n) => {
                call.has_named = true;
                match pidx {
                    Some(i) => {
                        if i < call.args.len() && !call.args[i].is_undef() {
                            let m = format!(
                                "Named parameter ${} overwrites previous argument",
                                n.to_string_lossy()
                            );
                            self.plain_error(m);
                            return;
                        }
                        let call = self.frames[fi].calls.last_mut().unwrap();
                        while call.args.len() <= i {
                            call.args.push(Zval::Undef);
                        }
                        call.args[i] = v;
                    }
                    None => {
                        let call = self.frames[fi].calls.last_mut().unwrap();
                        // `get_arg_offset_by_name`: every variadic
                        // function collects an unknown name (the
                        // USER_ARG_INFO test there only skips the cache).
                        // ZPP later rejects names an internal variadic does
                        // not forward.
                        let ok = call.magic_name.is_some() || call.func.is_variadic();
                        if !ok {
                            let m = format!("Unknown named parameter ${}", n.to_string_lossy());
                            self.plain_error(m);
                            return;
                        }
                        let named = call
                            .named
                            .get_or_insert_with(|| BoxArray::new(ZArray::new()));
                        if named.contains_key(&Key::Str(n.clone())) {
                            let m = format!(
                                "Named parameter ${} overwrites previous argument",
                                n.to_string_lossy()
                            );
                            self.plain_error(m);
                            return;
                        }
                        named.set(Key::Str(n), v);
                    }
                }
            }
        }
    }

    /// Read the pending path with BP_VAR_R semantics (FUNC_ARG by value).
    pub(crate) fn path_read(&mut self, fi: usize) -> Zval {
        let path = self.frames[fi].take_path();
        // FETCH_DIM_FUNC_ARG with UNUSED op2 rejects [] for reading
        // before evaluating an undefined CV base (optimize_func_calls_001).
        if matches!(path.segs.first(), Some(vm::Seg::Dim(None))) {
            self.plain_error("Cannot use [] for reading");
            return Zval::Null;
        }
        let mut borrowed = matches!(path.base, vm::PathBase::Slot(_) | vm::PathBase::This);
        let mut cur = match path.base {
            vm::PathBase::Slot(i) => {
                let v = &self.frames[fi].slots[i as usize];
                if v.is_undef() {
                    self.undefined_cv(fi, i);
                    Zval::Null
                } else {
                    v.deref()
                }
            }
            vm::PathBase::Value(v) => v.unref(),
            vm::PathBase::This => match self.this_or_error(fi) {
                Some(t) => Zval::Obj(t),
                None => return Zval::Null,
            },
            vm::PathBase::Static(cell, info) => {
                // FETCH_STATIC_PROP_FUNC_ARG dispatches to the R handler,
                // which rejects an unset typed static (`execute.c:3809`)
                let v = cell.borrow().deref();
                if v.is_undef() && info.ty.is_some() {
                    self.uninit_static_prop(&info);
                    return Zval::Null;
                }
                v
            }
            vm::PathBase::VarVar(n) => self.fetch_var_by_name(fi, &n, false, false),
            vm::PathBase::Global(n) => self.fetch_var_by_name(0, &n, false, true),
            vm::PathBase::None => return Zval::Null,
        };
        for seg in path.segs {
            let next = match seg {
                vm::Seg::Dim(Some(k)) => Some(self.fetch_dim_read(&cur, &k, false)),
                vm::Seg::Dim(None) => {
                    self.plain_error("Cannot use [] for reading");
                    None
                }
                vm::Seg::DimCv(i) => {
                    // container `cur` is already a copy; the undefined-offset
                    // warning runs against that copy, not the live variable
                    let k = self.rd(fi, Operand::Cv(i));
                    self.exception
                        .is_none()
                        .then(|| self.fetch_dim_read(&cur, &k, false))
                }
                vm::Seg::Obj(n) => self
                    .to_zstr(&n)
                    .map(|name| self.fetch_obj_read(fi, &cur, &name, false)),
            };
            // The variable or $this only pins its receiver across the first
            // fetch. Subsequent path values are owned PHP temporaries.
            if borrowed && let Zval::Obj(o) = cur {
                o.drop_borrow();
            }
            borrowed = false;
            let Some(next) = next else { return Zval::Null };
            cur = next;
            if self.exception.is_some() {
                return Zval::Null;
            }
        }
        // The by-value send takes ownership of the dereferenced result.
        cur.unref()
    }

    /// `SEND_ARRAY`: spread a call_user_func_array() argument array.
    pub(crate) fn op_send_array(&mut self, fi: usize, op: &Op) {
        let v = self.rd(fi, op.op1).deref();
        let Zval::Arr(a) = v else {
            self.type_error(format!(
                "call_user_func_array(): Argument #2 ($args) must be of type array, {} given",
                v.value_name()
            ));
            return;
        };
        // Retiring the intermediate copies of objects or references can
        // register GC roots. Only omit those copies for scalar lists.
        if a.has_only_scalars() && self.unpack_value_list(fi, &a) {
            return;
        }
        // `fcall_info_args_ex` copies each element as it stands, so a
        // reference element is passed on as a reference (`ZVAL_COPY`)
        let items: Vec<(Option<ZStr>, Zval)> = a
            .iter()
            .map(|(k, v)| match &*k {
                Key::Int(_) => (None, v.clone()),
                Key::Str(s) => (Some(s.clone()), v.clone()),
            })
            .collect();
        for (name, v) in items {
            let Some(call) = self.frames[fi].calls.last() else {
                return;
            };
            let func = call.func.clone();
            if name.is_none() && call.has_named {
                self.plain_error("Cannot use positional argument after named argument");
                return;
            }
            let pidx = match &name {
                Some(n) => Self::param_index(&func, n),
                None => Some(call.args.len()),
            };
            let index = Self::send_index(&func, pidx);
            let by_ref = call.magic_name.is_none() && func.arg_by_ref(index);
            let prefer = by_ref && func.arg_prefer_ref(index);
            let v = if by_ref && !prefer && !v.is_ref() {
                // a by-value element for a by-ref parameter warns and is
                // wrapped (vm_def.h:5540)
                self.warn(format!(
                    "{}(): Argument #{}{} must be passed by reference, value given",
                    vm::errors::func_display_name(&func),
                    index + 1,
                    param_suffix(&func, index + 1)
                ));
                Zval::Ref(ZRef::new(v))
            } else if by_ref {
                v
            } else if call.magic_name.is_some() {
                // the trampoline collects the caller's slots unchanged
                // (`copy_parameters_array`), references included
                v
            } else {
                v.deref()
            };
            self.push_arg(fi, name, pidx, v);
            if self.exception.is_some() {
                return;
            }
        }
    }

    fn unpack_value_list(&mut self, fi: usize, array: &ZArray) -> bool {
        let state = &mut **self;
        state.frames[fi]
            .calls
            .last_mut()
            .is_some_and(|call| call.append_value_list(&mut state.slot_pool, array))
    }

    /// Unpack a CV array, turning by-ref arguments into references to the
    /// elements (`SEPARATE_ARRAY` + `ZVAL_MAKE_REF`). Returns false when the
    /// slot is not an array so the caller uses the ordinary read.
    fn unpack_cv_array(&mut self, fi: usize, slot: u32) -> bool {
        let keys: ArraySnapshot<Key> = {
            let z = &self.frames[fi].slots[slot as usize];
            let arr = match z {
                Zval::Arr(a) => a.clone(),
                Zval::Ref(r) => match r.get() {
                    Zval::Arr(a) => a,
                    _ => return false,
                },
                _ => return false,
            };
            if self.unpack_value_list(fi, &arr) {
                return true;
            }
            arr.map_entries_owned(|k, _| k.clone())
        };
        let Some(call) = self.frames[fi].calls.last() else {
            return true;
        };
        let func = call.func.clone();
        let magic = call.magic_name.is_some();
        let mut next_pos = call.args.len();
        let mut seen_named = call.has_named;
        let mut prepared = ArraySnapshot::new();
        for key in keys {
            let name = match &key {
                Key::Int(_) => None,
                Key::Str(s) => Some(s.clone()),
            };
            if name.is_none() && seen_named {
                self.plain_error(
                    "Cannot use positional argument after named argument during unpacking",
                );
                return true;
            }
            let pidx = match &name {
                Some(n) => Self::param_index(&func, n),
                None => Some(next_pos),
            };
            let by_ref = !magic && func.arg_by_ref(Self::send_index(&func, pidx));
            let v = self.cv_unpack_value(fi, slot, &key, by_ref);
            if name.is_some() {
                seen_named = true;
            } else {
                next_pos += 1;
            }
            prepared.push((name, pidx, v));
        }
        for (name, pidx, v) in prepared {
            self.push_arg(fi, name, pidx, v);
            if self.exception.is_some() {
                return true;
            }
        }
        true
    }

    fn cv_unpack_value(&mut self, fi: usize, slot: u32, key: &Key, by_ref: bool) -> Zval {
        // The ordinal in the key snapshot is not a bucket position after
        // unset. Resolve the key in the current array, including after COW.
        let z = &mut self.frames[fi].slots[slot as usize];
        if !by_ref {
            return match z.deref() {
                Zval::Arr(a) => a.query(key, Zval::deref).unwrap_or(Zval::Null),
                _ => Zval::Null,
            };
        }
        let mut inner;
        let value = if let Zval::Ref(r) = z {
            inner = r.borrow_mut();
            &mut *inner
        } else {
            z
        };
        let Zval::Arr(a) = value else {
            return Zval::Null;
        };
        ArrayHandle::make_mut(a)
            .update(key, vm::make_ref)
            .map_or(Zval::Null, Zval::Ref)
    }

    pub(crate) fn op_send_unpack(&mut self, fi: usize, op: &Op) {
        // a CV array passed to a by-ref parameter is separated and the
        // element itself becomes the reference (`ZVAL_MAKE_REF`)
        if let Operand::Cv(slot) = op.op1
            && self.unpack_cv_array(fi, slot)
        {
            return;
        }
        let v = self.rd(fi, op.op1);
        let mut items = ArraySnapshot::new();
        let mut from_traversable = false;
        match &v {
            Zval::Arr(a) => {
                if self.unpack_value_list(fi, a) {
                    return;
                }
                // Keep reference wrappers until the parameter mode is known.
                items = a.map_entries_owned(|key, value| {
                    let name = match key {
                        Key::Int(_) => None,
                        Key::Str(s) => Some(s.clone()),
                    };
                    (name, value.clone())
                });
            }
            Zval::Obj(o) if o.ce().is_subclass_of_name(b"traversable") => {
                from_traversable = true;
                let o = o.clone();
                let mut bad = false;
                self.iterate_object(&o, &mut |vm, k, v| {
                    match k {
                        Zval::Long(_) => items.push((None, v)),
                        Zval::Str(s) => {
                            if crate::array::numeric_key(s.as_bytes()).is_some() {
                                items.push((None, v));
                            } else {
                                items.push((Some(s), v));
                            }
                        }
                        _ => {
                            vm.plain_error(
                                "Keys must be of type int|string during argument unpacking",
                            );
                            bad = true;
                            return false;
                        }
                    }
                    true
                });
                if bad || self.exception.is_some() {
                    return;
                }
            }
            _ => {
                self.type_error(format!(
                    "Only arrays and Traversables can be unpacked, {} given",
                    v.value_name()
                ));
                return;
            }
        }
        for (name, v) in items {
            let Some(call) = self.frames[fi].calls.last() else {
                return;
            };
            let func = call.func.clone();
            if name.is_none() && call.has_named {
                self.plain_error(
                    "Cannot use positional argument after named argument during unpacking",
                );
                return;
            }
            let pidx = match &name {
                Some(n) => Self::param_index(&func, n),
                None => Some(call.args.len()),
            };
            let index = Self::send_index(&func, pidx);
            let by_ref = call.magic_name.is_none() && func.arg_by_ref(index);
            // a Traversable cannot alias its current value; a real by-ref
            // parameter warns and receives a fresh reference
            if from_traversable && by_ref && !func.arg_prefer_ref(index) {
                let n = index + 1;
                self.warn(format!(
                    "Cannot pass by-reference argument {n} of {}() by unpacking a Traversable, passing by-value instead",
                    vm::errors::func_display_name(&func)
                ));
            }
            let value = if !by_ref {
                v.unref()
            } else if !from_traversable && v.is_ref() {
                v
            } else {
                Zval::Ref(ZRef::new(v.unref()))
            };
            self.push_arg(fi, name, pidx, value);
            if self.exception.is_some() {
                return;
            }
        }
    }
}
