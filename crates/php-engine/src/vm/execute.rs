//! The dispatch loop and simple opcode handlers (`zend_vm_def.h`).

#![forbid(unsafe_code)]

use crate::array::ArrayHandle;
use std::rc::Rc;

use super::{E, PathBase, Seg, Vm, fflags};
use crate::compile::expr::{SC_EMPTY, SC_EXPR, SC_ISSET};
use crate::opcode::{Op, OpArray, Opcode, Operand, fetch_class, path_base};
use crate::zval::{ZStr, Zval};

impl Vm<'_> {
    // ---- operand access ---------------------------------------------------------------------

    #[inline(always)]
    pub(crate) fn lit(&self, fi: usize, i: u32) -> Zval {
        self.frames[fi].oa.as_ref().unwrap().literals[i as usize].clone()
    }

    pub(crate) fn undefined_cv(&mut self, fi: usize, i: u32) {
        let name = self.frames[fi].oa.as_ref().unwrap().vars[i as usize].clone();
        // an auto-global that was unset is reported as a global variable
        // (zend_execute.c:zend_undefined_offset_names / `$GLOBALS` fetch)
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

    /// Borrow of a CV/TMP slot, no dereference and no warning.
    #[inline(always)]
    fn slot(&self, fi: usize, o: Operand) -> &Zval {
        match o {
            Operand::Cv(i) | Operand::Tmp(i) => &self.frames[fi].slots[i as usize],
            _ => &Zval::Undef,
        }
    }

    /// Borrow a plain integer operand without warnings, reference following or
    /// temporary ownership. Other types retain the ordinary operand read path.
    #[inline(always)]
    fn int_operand(&self, fi: usize, operand: Operand) -> Option<i64> {
        let value = match operand {
            Operand::Cv(_) | Operand::Tmp(_) => self.slot(fi, operand),
            Operand::Const(i) => &self.frames[fi].oa.as_ref().unwrap().literals[i as usize],
            _ => return None,
        };
        match value {
            Zval::Long(n) => Some(*n),
            _ => None,
        }
    }

    /// Borrow a plain numeric operand (Long or Double) as `(f64, is_double)`.
    #[inline(always)]
    fn num_operand(&self, fi: usize, operand: Operand) -> Option<(f64, bool)> {
        let value = match operand {
            Operand::Cv(_) | Operand::Tmp(_) => self.slot(fi, operand),
            Operand::Const(i) => &self.frames[fi].oa.as_ref().unwrap().literals[i as usize],
            _ => return None,
        };
        match value {
            Zval::Double(d) => Some((*d, true)),
            Zval::Long(n) => Some((*n as f64, false)),
            _ => None,
        }
    }

    #[inline(always)]
    pub(crate) fn set(&mut self, fi: usize, o: Operand, v: Zval) {
        match o {
            Operand::Tmp(i) | Operand::Cv(i) => self.frames[fi].slots[i as usize] = v,
            _ => {}
        }
    }

    /// Assign by value to a variable slot (zend_assign_to_variable).
    #[inline(always)]
    pub(crate) fn assign_to_slot(
        &mut self,
        slot: impl Into<super::location::Slot>,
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

    pub(crate) fn this_or_error(&mut self, fi: usize) -> Option<crate::object::ZObj> {
        match &self.frames[fi].this {
            Some(t) => Some(t.clone()),
            None => {
                self.plain_error("Using $this when not in object context");
                None
            }
        }
    }

    // ---- the loop -----------------------------------------------------------------------------

    /// Run until the frame stack shrinks to `base` frames.
    pub fn execute(&mut self, base: usize) {
        self.depth += 1;
        while self.frames.len() > base {
            if self.abandoning {
                self.bailout = true;
                self.exiting = true;
            }
            if self.main_finished
                && self
                    .frames
                    .last()
                    .is_some_and(|f| f.flags & fflags::MAIN != 0)
            {
                break;
            }
            if self.exiting || self.bailout {
                while self.frames.len() > base
                    && !self
                        .frames
                        .last()
                        .is_some_and(|f| f.flags & fflags::MAIN != 0)
                {
                    self.pop_frame_silent();
                }
                break;
            }
            if self.exception.is_some() {
                // control moved to a catch/finally op, which runs with the
                // exception still pending (like ZEND_HANDLE_EXCEPTION)
                if !self.handle_exception(base) {
                    break;
                }
            }
            let fi = self.frames.len() - 1;
            let oa = match &self.frames[fi].oa {
                Some(o) => o.clone(),
                None => break,
            };
            self.run_ops(fi, &oa);
        }
        self.depth -= 1;
    }

    fn run_ops(&mut self, fi: usize, oa: &Rc<OpArray>) {
        // Tier-11 Hybrid JIT: zero-`RefCell` fast dispatch for compiled/unsupported frames.
        #[cfg(feature = "jit")]
        if self.jit_enabled {
            let fast_fn = oa.hybrid_fast_fn.get();
            if fast_fn > 1 {
                if oa.hybrid_fast_gen.get() == crate::jit::current_process_jit_gen()
                    && self.enter_hybrid_fast(fi, oa, fast_fn)
                {
                    return;
                }
                if self.try_jit_hybrid(fi, oa, false) {
                    return;
                }
            } else if fast_fn == 0 && self.frames[fi].ip == 0 && self.try_jit_hybrid(fi, oa, false)
            {
                return;
            }
        }
        let ops = &oa.ops;
        // Hoist TLS address and interrupt flag pointer once per frame so the
        // hot opcode loop never calls `_tlv_get_addr` per instruction.
        let pending_cell = crate::mem::vm_pending_cell_ptr();
        let pcntl_flag = crate::builtins::pcntl::interrupt_flag_ptr();
        // `ZEND_VM_LOOP_INTERRUPT_CHECK` for the execution timer: counting
        // down a local keeps the per-op cost to one predictable branch
        let mut timeout_countdown = crate::timer::POLL_INTERVAL;
        loop {
            let ip = self.frames[fi].ip as usize;
            let op = &ops[ip];
            // Usually the current location is just this op array and the
            // previous ip. Only materialize the override on the ultra-rare
            // const-expr or post-main path.
            let has_override = self.const_expr_loc.is_some()
                || (self.main_finished && self.frames[fi].flags & fflags::MAIN != 0);
            let location_override = if has_override {
                Some(self.current_location())
            } else {
                None
            };
            let next_seq_ip = ip as u32 + 1;
            self.frames[fi].ip = next_seq_ip;
            // `ZEND_VM_FCALL_INTERRUPT_CHECK` / `ZEND_VM_ENTER_EX`: a PHP
            // call is the next safepoint for an OOM queued by an earlier op
            self.dispatch(fi, op, ip);
            // Fast exit check for frame push/pop or shutdown/main finish.
            if self.frames.len() != fi + 1
                || (self.main_finished
                    && self
                        .frames
                        .get(fi)
                        .is_some_and(|f| f.flags & fflags::MAIN != 0))
            {
                return;
            }
            // Single L1 load covers both queued destructors and memory overflow.
            // SAFETY: `pending_cell` points to this thread's `COUNTERS[VM_PENDING_I]`.
            let pending = unsafe { (*pending_cell).get() };
            if pending != 0 && pending & crate::mem::PENDING_DTORS != 0 {
                self.run_dtors();
                if self.exception.is_some()
                    || self.exiting
                    || self.bailout
                    || self.frames.len() != fi + 1
                {
                    return;
                }
            }
            if self.exception.is_some() {
                if op.code == Opcode::Catch && op.ext & 1 == 0 {
                    continue;
                }
                return;
            }
            if self.exiting || self.bailout {
                return;
            }
            // `ZEND_VM_ENTER_EX`: the interrupt check runs after every opcode
            // handler; pcntl's dispatcher delivers what its C handler queued
            // (only asynchronous handling sets EG(vm_interrupt))
            if unsafe { (*pcntl_flag).load(std::sync::atomic::Ordering::Relaxed) } {
                crate::builtins::pcntl::dispatch_interrupt(self);
                if self.exception.is_some()
                    || self.exiting
                    || self.bailout
                    || self.frames.len() != fi + 1
                {
                    return;
                }
            }
            if unsafe { (*pending_cell).get() } & crate::mem::PENDING_OVERFLOW != 0 {
                self.memory_overflow();
                // Zend's hybrid VM has no interrupt check between ordinary
                // opcodes: a VM allocation's OOM stays pending until a PHP
                // call, a taken jump or the end of the main script.
                // SAVE_OPLINE handlers report their own line. Ordinary ops
                // preserve the pre-dispatch EX(opline), including overrides.
                let before = if matches!(
                    op.code,
                    Opcode::AssignDim
                        | Opcode::AssignDimOp
                        | Opcode::Clone
                        | Opcode::DoFcall
                        | Opcode::New
                        | Opcode::AssignOp
                ) {
                    (oa.filename.clone(), op.line)
                } else {
                    location_override.unwrap_or_else(|| {
                        let line = oa
                            .ops
                            .get(ip.saturating_sub(1))
                            .map_or(oa.line_start, |previous| previous.line);
                        (oa.filename.clone(), line)
                    })
                };
                self.queue_delayed_oom_at(before);
            }
            let cur_ip = self.frames[fi].ip;
            // `ZEND_VM_SET_OPCODE`: every taken jump checks the interrupt,
            // so a queued OOM is reported before the jump's target runs. A
            // `JMP` to the very next opcode still goes through SET_OPCODE.
            if self.delayed_oom.is_some()
                && (cur_ip != next_seq_ip || matches!(op.code, Opcode::Jmp | Opcode::FastCall))
            {
                self.handle_delayed_oom();
                return;
            }
            // Tier-1 Cranelift OSR on taken loop back-edges: check `cur_ip <= ip`
            // first so straight-line opcodes pay only one register compare.
            #[cfg(feature = "jit")]
            if cur_ip <= ip as u32
                && self.jit_enabled
                && self.frames[fi].flags & fflags::ATTACHED == 0
            {
                let target_ip = cur_ip as usize;
                if self.try_jit_loop(fi, oa, target_ip, ip) {
                    if self.exception.is_some()
                        || self.exiting
                        || self.bailout
                        || self.frames.len() != fi + 1
                    {
                        return;
                    }
                    continue;
                }
            }
            // a fired deadline is reported here, at the op about to run
            timeout_countdown -= 1;
            if timeout_countdown == 0 {
                timeout_countdown = crate::timer::POLL_INTERVAL;
                if !self.timer_tick() {
                    return;
                }
            }
        }
    }

    /// Pop the top frame without running anything (exit/fatal unwinding).
    pub(crate) fn pop_frame_silent(&mut self) {
        if let Some(f) = self.frames.pop() {
            if f.flags & fflags::GENERATOR != 0 {
                self.generator_frame_unwound(f);
            } else {
                self.recycle_frame(f);
            }
        }
    }

    /// ZEND_HANDLE_EXCEPTION for the top frame and its callers down to
    /// `base`. Returns true if execution continues (caught), false if the
    /// exception propagates to native code.
    pub(crate) fn handle_exception(&mut self, base: usize) -> bool {
        loop {
            if self.frames.len() <= base {
                return false;
            }
            let fi = self.frames.len() - 1;
            if self.frames[fi].oa.is_none() {
                return false;
            }
            let mut throw_op = self.frames[fi].ip.saturating_sub(1);
            let oa = self.frames[fi].oa.clone().unwrap();
            // ZEND_HANDLE_EXCEPTION: a loop var freed on return carries the
            // distance to the loop's own FE_FREE, because an exception from
            // destroying it is logically thrown at the end of the loop
            if let Some(op) = oa.ops.get(throw_op as usize) {
                if (op.code == Opcode::Free || op.code == Opcode::FeFree) && op.ext & 1 != 0 {
                    throw_op += op.jmp;
                }
            }
            let mut current: Option<usize> = None;
            for (i, tc) in oa.try_catch.iter().enumerate() {
                if tc.try_op > throw_op {
                    break;
                }
                if throw_op < tc.catch_op || throw_op < tc.finally_end {
                    current = Some(i);
                }
            }
            // abandon calls being set up in this frame
            // Zend follows EX(call)->prev_execute_data: release the innermost
            // unfinished call first, including its already evaluated args.
            while let Some(call) = self.frames[fi].calls.pop() {
                drop(call);
            }
            self.free_live_new(fi, &oa, throw_op as u32);
            // `zend_cleanup_live_vars` release of a NEW result whose TMPVAR
            // range still covers the throwing op (the object lives past its
            // DO_FCALL, as in `new A() + new B()`). Its `OBJ_RELEASE` runs the
            // destructor before the catch block (bug #29368).
            let to_catch = current.is_some_and(|i| throw_op < oa.try_catch[i].catch_op);
            if to_catch {
                self.free_new_tmpvars(fi, &oa, throw_op as u32);
                self.run_dtors_keep_exception();
            }
            if self.dispatch_try_catch_finally(fi, &oa, current, throw_op) {
                return true;
            }
            // uncaught: `cleanup_live_vars(..., 0)` frees the loops still
            // running, so a generator's finally runs before the error is
            // reported (bug #69740)
            self.cleanup_uncaught_loops(fi, &oa, throw_op);
            if self.frames[fi].flags & fflags::MAIN != 0 {
                // the global scope survives until shutdown
                return false;
            }
            // uncaught in this frame: leave it
            self.unwind_silence(fi, 0);
            let f = self.frames.pop().unwrap();
            let nested = f.flags & fflags::NESTED != 0;
            if let Some(o) = &f.ctor_this {
                // zend_object_store_ctor_failed: skip the destructor
                // the NEW result temp is released with the unwound frame, so
                // the handle is free again (object store reuse order)
                // the NEW result temp lives in the ctor's caller frame
                self.release_failed_ctor(o, fi.saturating_sub(1));
            }
            if f.flags & fflags::GENERATOR != 0 {
                self.generator_frame_unwound(f);
            } else {
                self.recycle_frame(f);
            }
            self.run_dtors_keep_exception();
            if nested {
                return false;
            }
        }
    }

    /// `zend_cleanup_live_vars` for the `ZEND_LIVE_TMPVAR` ranges a `NEW`
    /// result also owns: Zend records a second range from the `DO_FCALL` to
    /// the temp's last read, so the constructed object is released when the
    /// throwing op sits inside it (only reached on the way to a catch block).
    fn free_new_tmpvars(&mut self, fi: usize, oa: &OpArray, op_num: u32) {
        let frame = &mut self.frames[fi];
        let mut dead: Vec<u32> = Vec::new();
        // the range runs from the DO_FCALL through the last read
        for r in &oa.new_live {
            if r.start > op_num {
                break;
            }
            if r.call > op_num || op_num >= r.end {
                continue;
            }
            dead.push(r.slot);
        }
        dead.sort_unstable();
        for t in dead {
            if let Some(slot) = frame.slots.get_mut(t as usize) {
                let v = std::mem::take(slot);
                drop(v);
            }
        }
    }

    /// `zend_cleanup_live_vars` for the ZEND_LIVE_NEW ranges that cover the
    /// throwing op: the object never finished construction, so its destructor
    /// is skipped but the handle is released right away.
    ///
    /// The ranges are static (`op_array.live_range` in Zend): a NEW op's
    /// range runs from the op after it through its DO_FCALL (`New.jmp`), so
    /// the list is read off the op array rather than recorded per execution.
    fn free_live_new(&mut self, fi: usize, oa: &OpArray, op_num: u32) {
        // `zend_cleanup_live_vars` releases every live NEW object before the
        // handler runs, so a destructor the release queues must run *before*
        // the catch block: `Foo::__destruct` prints ahead of "Caught".
        let mut freed: Vec<crate::object::ZObj> = Vec::new();
        {
            let frame = &mut self.frames[fi];
            for r in &oa.new_live {
                if r.start > op_num {
                    // ranges start after their NEW op: later ones cannot cover it
                    break;
                }
                if op_num >= r.call {
                    continue;
                }
                if let Zval::Obj(o) = std::mem::take(&mut frame.slots[r.slot as usize]) {
                    o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
                    // `OBJ_RELEASE`: the handle goes back to the store right
                    // away, so the address can be reused by a later NEW
                    freed.push(o);
                }
            }
        }
        drop(freed);
    }

    /// `zend_dispatch_try_catch_finally_helper`. Returns true if control
    /// moved to a catch/finally block.
    pub(crate) fn dispatch_try_catch_finally(
        &mut self,
        fi: usize,
        oa: &Rc<OpArray>,
        mut cur: Option<usize>,
        op_num: u32,
    ) -> bool {
        while let Some(i) = cur {
            let tc = oa.try_catch[i];
            if op_num < tc.finally_end || op_num < tc.catch_op {
                self.unwind_silence(fi, tc.try_op);
            }
            if op_num < tc.catch_op && self.exception.is_some() {
                self.cleanup_live_loops(fi, oa, tc.try_op, op_num);
                // cleanup_live_vars frees the abandoned live vars before the
                // jump, so a destructor it triggers throws before ZEND_CATCH
                self.run_dtors_keep_exception();
                self.frames[fi].ip = tc.catch_op;
                return true;
            } else if op_num < tc.finally_op {
                if self.exiting {
                    cur = i.checked_sub(1);
                    continue;
                }
                // `cleanup_live_vars(op_num, finally_op)` before the jump: a
                // foreach started in the try is released (and its array
                // destroyed) before the finally body runs.
                self.cleanup_live_loops(fi, oa, tc.try_op, op_num);
                self.run_dtors_keep_exception();
                let fc = oa.ops[tc.finally_end as usize].op1;
                let ex = self.exception.take();
                let v = match ex {
                    Some(e) => Zval::Obj(e),
                    None => Zval::Undef,
                };
                self.set(fi, fc, v);
                self.frames[fi].ip = tc.finally_op;
                return true;
            } else if op_num < tc.finally_end {
                let fc = oa.ops[tc.finally_end as usize].op1;
                let pending = match fc {
                    Operand::Tmp(t) => std::mem::take(&mut self.frames[fi].slots[t as usize]),
                    _ => Zval::Undef,
                };
                if let Zval::Obj(prev) = pending {
                    match &self.exception {
                        // an unwinding graceful exit discards the pending exception
                        Some(ex) if ex.flags() & crate::object::oflags::GRACEFUL_EXIT != 0 => {}
                        Some(ex) => {
                            let ex = ex.clone();
                            super::errors::set_previous(&ex, &prev);
                        }
                        None => self.exception = Some(prev),
                    }
                }
            }
            cur = i.checked_sub(1);
        }
        false
    }

    /// `cleanup_live_vars(op_num, 0)`: an uncaught exception abandons every
    /// loop whose body contains the throwing op.
    fn cleanup_uncaught_loops(&mut self, fi: usize, oa: &Rc<OpArray>, throw_op: u32) {
        let live: Vec<u32> = self.frames[fi]
            .iters
            .iter()
            .filter(|(t, _)| {
                let reset = oa.ops.iter().position(|op| {
                    matches!(op.result, Operand::Tmp(r) if r == *t)
                        && matches!(op.code, Opcode::FeResetR | Opcode::FeResetRw)
                });
                let end = oa.ops.iter().position(|op| {
                    op.code == Opcode::FeFree && matches!(op.op1, Operand::Tmp(r) if r == *t)
                });
                matches!(
                    (reset, end),
                    (Some(r), Some(e)) if (r as u32) <= throw_op && throw_op < e as u32
                )
            })
            .map(|(t, _)| *t)
            .collect();
        if live.is_empty() {
            return;
        }
        for t in live {
            self.frames[fi].iters.retain(|(s, _)| *s != t);
            self.frames[fi].slots[t as usize] = Zval::Undef;
        }
        self.run_dtors_keep_exception();
    }

    /// `cleanup_live_vars(op_num, catch_op_num)` for ZEND_LIVE_LOOP: jumping
    /// out of a try block abandons the loops started inside it, so their
    /// iterators are released (running destructors) before the catch body
    /// starts.
    fn cleanup_live_loops(&mut self, fi: usize, oa: &Rc<OpArray>, try_op: u32, throw_op: u32) {
        // a loop started inside the try whose FE_FREE lies past the throwing
        // op is the one being jumped out of
        let live: Vec<u32> = self.frames[fi]
            .iters
            .iter()
            .filter(|(t, _)| {
                let reset = oa.ops.iter().position(|op| {
                    matches!(op.result, Operand::Tmp(r) if r == *t)
                        && matches!(op.code, Opcode::FeResetR | Opcode::FeResetRw)
                });
                let end = oa.ops.iter().position(|op| {
                    op.code == Opcode::FeFree && matches!(op.op1, Operand::Tmp(r) if r == *t)
                });
                matches!((reset, end), (Some(r), Some(e))
                    if r as u32 >= try_op && r as u32 <= throw_op && e as u32 > throw_op)
            })
            .map(|(t, _)| *t)
            .collect();
        if live.is_empty() {
            return;
        }
        for t in live {
            self.frames[fi].iters.retain(|(s, _)| *s != t);
            self.frames[fi].slots[t as usize] = Zval::Undef;
        }
        self.run_dtors_keep_exception();
    }

    /// Restore error_reporting for `@` operators of frame `fi` that began
    /// at or after op `from` (live-range cleanup on exception).
    pub(crate) fn unwind_silence(&mut self, fi: usize, from: u32) {
        let fatal_only = E::ERROR
            | E::CORE_ERROR
            | E::COMPILE_ERROR
            | E::USER_ERROR
            | E::RECOVERABLE_ERROR
            | E::PARSE;
        while let Some(&(at, old)) = self.frames[fi].silence.last() {
            if at < from {
                break;
            }
            self.frames[fi].silence.pop();
            if self.error_reporting & !fatal_only == 0 && old & !fatal_only != 0 {
                self.error_reporting = old;
            }
        }
    }

    pub(crate) fn run_dtors_keep_exception(&mut self) {
        if crate::object::dtors_pending() {
            let saved = self.exception.take();
            self.run_dtors();
            if let Some(prev) = saved {
                match self.exception.clone() {
                    Some(cur) => super::errors::set_previous(&cur, &prev),
                    None => self.exception = Some(prev),
                }
            }
        }
    }

    // ---- dispatch ---------------------------------------------------------------------------------

    #[inline(always)]
    pub(crate) fn dispatch(&mut self, fi: usize, op: &Op, ip: usize) {
        use Opcode::*;
        match op.code {
            Nop => {}
            Ticks => self.run_ticks(op.ext),
            Add | Sub | Mul | Div | Mod | Sl | Sr | Concat | BwOr | BwAnd | BwXor | Pow
            | BoolXor | IsIdentical | IsNotIdentical | IsEqual | IsNotEqual | IsSmaller
            | IsSmallerOrEqual | Spaceship => {
                // Zend's integer-specialized handlers need no conversion or
                // refcount work, including when an operand is a literal.
                if let (Some(x), Some(y)) =
                    (self.int_operand(fi, op.op1), self.int_operand(fi, op.op2))
                {
                    let r = match op.code {
                        Add => x.checked_add(y).map(Zval::Long),
                        Sub => x.checked_sub(y).map(Zval::Long),
                        Mul => x.checked_mul(y).map(Zval::Long),
                        BwAnd => Some(Zval::Long(x & y)),
                        BwOr => Some(Zval::Long(x | y)),
                        BwXor => Some(Zval::Long(x ^ y)),
                        IsIdentical | IsEqual => Some(Zval::Bool(x == y)),
                        IsNotIdentical | IsNotEqual => Some(Zval::Bool(x != y)),
                        IsSmaller => Some(Zval::Bool(x < y)),
                        IsSmallerOrEqual => Some(Zval::Bool(x <= y)),
                        Spaceship => Some(Zval::Long(x.cmp(&y) as i64)),
                        _ => None,
                    };
                    if let Some(r) = r {
                        self.set(fi, op.result, r);
                        return;
                    }
                }
                // Numeric float fast path (at least one operand is Double, other is Long or Double).
                if let (Some((x, xd)), Some((y, yd))) =
                    (self.num_operand(fi, op.op1), self.num_operand(fi, op.op2))
                    && (xd || yd)
                {
                    let r = match op.code {
                        Add => Some(Zval::Double(x + y)),
                        Sub => Some(Zval::Double(x - y)),
                        Mul => Some(Zval::Double(x * y)),
                        Div if y != 0.0 => Some(Zval::Double(x / y)),
                        IsEqual => Some(Zval::Bool(x == y)),
                        IsNotEqual => Some(Zval::Bool(x != y)),
                        IsIdentical if xd && yd => Some(Zval::Bool(x == y)),
                        IsNotIdentical if xd && yd => Some(Zval::Bool(x != y)),
                        IsSmaller => Some(Zval::Bool(x < y)),
                        IsSmallerOrEqual => Some(Zval::Bool(x <= y)),
                        Spaceship => Some(Zval::Long(if x == y {
                            0
                        } else if x < y {
                            -1
                        } else {
                            1
                        })),
                        _ => None,
                    };
                    if let Some(r) = r {
                        self.set(fi, op.result, r);
                        return;
                    }
                }
                // Zero-clone strict comparison fast path for plain scalars, null,
                // strings, and objects (avoids cloning CVs/consts and calling `binary_op`).
                if matches!(op.code, IsIdentical | IsNotIdentical) {
                    let frame = &self.frames[fi];
                    let lits = &frame.oa.as_ref().unwrap().literals;
                    let borrow_op = |o: Operand| -> Option<&Zval> {
                        match o {
                            Operand::Const(i) => lits.get(i as usize),
                            Operand::Cv(i) | Operand::Tmp(i) => {
                                let v = unsafe { frame.slots.get_unchecked(i as usize) };
                                if matches!(v, Zval::Undef | Zval::Ref(_)) {
                                    None
                                } else {
                                    Some(v)
                                }
                            }
                            _ => None,
                        }
                    };
                    if let (Some(a), Some(b)) = (borrow_op(op.op1), borrow_op(op.op2)) {
                        let fast_same = match (a, b) {
                            (Zval::Null, Zval::Null) => Some(true),
                            (Zval::Bool(x), Zval::Bool(y)) => Some(x == y),
                            (Zval::Long(x), Zval::Long(y)) => Some(x == y),
                            (Zval::Double(x), Zval::Double(y)) => Some(x == y),
                            (Zval::Str(x), Zval::Str(y)) => Some(x == y),
                            (Zval::Obj(x), Zval::Obj(y)) => Some(crate::object::ZObj::ptr_eq(x, y)),
                            (Zval::Arr(_), Zval::Arr(_))
                            | (Zval::Resource(_), Zval::Resource(_)) => None,
                            _ => Some(false),
                        };
                        if let Some(same) = fast_same {
                            if let Operand::Tmp(t) = op.op1 {
                                self.frames[fi].slots[t as usize] = Zval::Undef;
                            }
                            if let Operand::Tmp(t) = op.op2 {
                                self.frames[fi].slots[t as usize] = Zval::Undef;
                            }
                            self.set(fi, op.result, Zval::Bool(same == (op.code == IsIdentical)));
                            return;
                        }
                    }
                }
                let a = self.rd(fi, op.op1);
                let b = self.rd(fi, op.op2);
                // ZEND_FAST_CONCAT transfers an exclusive temporary's buffer
                // into the result instead of keeping two full copies alive.
                if op.code == Concat
                    && matches!(op.op1, Operand::Tmp(_))
                    && let (Zval::Str(x), Zval::Str(y)) = (&a, &b)
                    && !x.is_interned()
                    && x.rc_count() == 1
                {
                    let valid = x.is_valid_utf8() && y.is_valid_utf8();
                    let Zval::Str(x) = a else { unreachable!() };
                    let mut bytes = x.into_buffer();
                    // zend_string_extend requests the exact new length, not
                    // Vec's geometric capacity (observable at memory_limit).
                    bytes.reserve_exact(y.len());
                    bytes.extend_from_slice(y);
                    let value = if valid {
                        ZStr::from_valid_utf8_buffer(bytes)
                    } else {
                        ZStr::from_buffer(bytes)
                    };
                    self.set(fi, op.result, Zval::Str(value));
                    return;
                }
                let r = self.binary_op(op.code, &a, &b);
                if self.exception.is_none() {
                    self.set(fi, op.result, r);
                }
            }
            BwNot => {
                let a = self.rd(fi, op.op1);
                let r = self.bw_not(&a);
                self.set(fi, op.result, r);
            }
            BoolNot => {
                let fast = match op.op1 {
                    Operand::Tmp(i) | Operand::Cv(i) => {
                        match unsafe { self.frames[fi].slots.get_unchecked(i as usize) } {
                            Zval::Bool(b) => Some(!*b),
                            Zval::Null => Some(true),
                            Zval::Long(n) => Some(*n == 0),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let r = match fast {
                    Some(b) => b,
                    None => {
                        let a = self.rd(fi, op.op1);
                        !self.is_true(&a)
                    }
                };
                self.set(fi, op.result, Zval::Bool(r));
            }
            Bool => {
                let fast = match op.op1 {
                    Operand::Tmp(i) | Operand::Cv(i) => {
                        match unsafe { self.frames[fi].slots.get_unchecked(i as usize) } {
                            Zval::Bool(b) => Some(*b),
                            Zval::Null => Some(false),
                            Zval::Long(n) => Some(*n != 0),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let r = match fast {
                    Some(b) => b,
                    None => {
                        let a = self.rd(fi, op.op1);
                        self.is_true(&a)
                    }
                };
                self.set(fi, op.result, Zval::Bool(r));
            }
            Cast => {
                let a = self.rd(fi, op.op1);
                let r = self.cast(op.ext, &a);
                if self.exception.is_none() {
                    self.set(fi, op.result, r);
                }
            }
            QmAssign => {
                let a = self.rd(fi, op.op1);
                self.set(fi, op.result, a);
            }
            CopyTmp => {
                // ZEND_COPY_TMP is ZVAL_COPY: a reference stays a reference
                // so a later dim/prop write still goes through it
                let a = match op.op1 {
                    Operand::Const(i) => self.lit(fi, i),
                    Operand::Cv(i) | Operand::Tmp(i) => self.frames[fi].slots[i as usize].clone(),
                    _ => Zval::Null,
                };
                self.set(fi, op.result, a);
            }
            Free => {
                if let Operand::Tmp(t) = op.op1 {
                    let v = std::mem::take(&mut self.frames[fi].slots[t as usize]);
                    drop(v);
                }
            }
            Assign => {
                // `$cv = v` with the result unused is the hottest assignment
                // shape; `assign_to_slot` would clone `v` only to return it.
                if op.result.is_unused() && op.op2 != Operand::Path {
                    if let Operand::Cv(i) = op.op1 {
                        let plain = !matches!(self.frames[fi].slots[i as usize], Zval::Ref(_));
                        if plain {
                            let v = self.rd(fi, op.op2);
                            if self.exception.is_some() {
                                return;
                            }
                            let slot = &mut self.frames[fi].slots[i as usize];
                            drop(std::mem::replace(slot, v.unref()));
                            return;
                        }
                    }
                }
                self.op_assign(fi, op)
            }
            AssignOp => {
                // Fast path for `$cv op= scalar` with unused result (the hottest loop accumulator).
                if op.result.is_unused()
                    && let Operand::Cv(i) = op.op1
                {
                    let code = op.ext;
                    if let Some(y) = self.int_operand(fi, op.op2)
                        && let Zval::Long(l) = &mut self.frames[fi].slots[i as usize]
                    {
                        let next = if code == Add as u32 {
                            l.checked_add(y)
                        } else if code == Sub as u32 {
                            l.checked_sub(y)
                        } else if code == Mul as u32 {
                            l.checked_mul(y)
                        } else if code == BwAnd as u32 {
                            Some(*l & y)
                        } else if code == BwOr as u32 {
                            Some(*l | y)
                        } else if code == BwXor as u32 {
                            Some(*l ^ y)
                        } else {
                            None
                        };
                        if let Some(n) = next {
                            *l = n;
                            return;
                        }
                    } else if let Some((y, _)) = self.num_operand(fi, op.op2)
                        && let Zval::Double(d) = &mut self.frames[fi].slots[i as usize]
                    {
                        let next = if code == Add as u32 {
                            Some(*d + y)
                        } else if code == Sub as u32 {
                            Some(*d - y)
                        } else if code == Mul as u32 {
                            Some(*d * y)
                        } else if code == Div as u32 && y != 0.0 {
                            Some(*d / y)
                        } else {
                            None
                        };
                        if let Some(n) = next {
                            *d = n;
                            return;
                        }
                    }
                }
                self.op_assign_op(fi, op)
            }
            AssignRef => self.op_assign_ref(fi, op),
            AssignDim | AssignDimOp => self.op_assign_dim(fi, op, ip),
            AssignObj | AssignObjOp => self.op_assign_obj(fi, op, ip),
            AssignStaticProp | AssignStaticPropOp => self.op_assign_static_prop(fi, op, ip),
            OpData => {}
            PreInc | PreDec | PostInc | PostDec => {
                // Zend's SPEC_CV in-place increment: a plain int CV needs no
                // reference following, warning, or overflow path.
                let fast = match op.op1 {
                    // a post-inc whose result *is* the CV would need the old
                    // value left in place; leave that to the generic path
                    Operand::Cv(i) if op.result != op.op1 => {
                        match &mut self.frames[fi].slots[i as usize] {
                            Zval::Long(l) => {
                                let inc = matches!(op.code, PreInc | PostInc);
                                let n = if inc {
                                    l.checked_add(1)
                                } else {
                                    l.checked_sub(1)
                                };
                                n.map(|n| (*l, n))
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                match fast {
                    Some((old, new)) => {
                        let v = if matches!(op.code, PreInc | PreDec) {
                            Zval::Long(new)
                        } else {
                            Zval::Long(old)
                        };
                        let Operand::Cv(i) = op.op1 else {
                            unreachable!()
                        };
                        self.set(fi, Operand::Cv(i), Zval::Long(new));
                        self.set(fi, op.result, v);
                    }
                    None => self.op_incdec_var(fi, op),
                }
            }
            PreIncObj | PreDecObj | PostIncObj | PostDecObj => self.op_incdec_obj(fi, op, ip),
            PreIncStaticProp | PreDecStaticProp | PostIncStaticProp | PostDecStaticProp => {
                self.op_incdec_static_prop(fi, op)
            }
            IncDecDim => self.op_incdec_dim(fi, op),

            Jmp => self.frames[fi].ip = op.jmp,
            JmpZ | JmpNz => {
                let nz = op.code == JmpNz;
                // Fast truthiness check on TMP/CV bool/int/null avoids `rd` clone & `is_true`.
                let taken = match op.op1 {
                    Operand::Tmp(i) | Operand::Cv(i) => {
                        match &self.frames[fi].slots[i as usize] {
                            Zval::Bool(b) => Some(*b == nz),
                            Zval::Long(l) => Some((*l != 0) == nz),
                            Zval::Null => Some(!nz),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let taken = match taken {
                    Some(t) => t,
                    None => {
                        let a = self.rd(fi, op.op1);
                        self.is_true(&a) == nz
                    }
                };
                if taken {
                    self.frames[fi].ip = op.jmp;
                }
            }
            JmpZEx | JmpNzEx => {
                let fast = match op.op1 {
                    Operand::Tmp(i) | Operand::Cv(i) => {
                        match unsafe { self.frames[fi].slots.get_unchecked(i as usize) } {
                            Zval::Bool(b) => Some(*b),
                            Zval::Long(l) => Some(*l != 0),
                            Zval::Null => Some(false),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let t = match fast {
                    Some(t) => t,
                    None => {
                        let a = self.rd(fi, op.op1);
                        self.is_true(&a)
                    }
                };
                self.set(fi, op.result, Zval::Bool(t));
                if t == (op.code == JmpNzEx) {
                    self.frames[fi].ip = op.jmp;
                }
            }
            JmpSet => {
                let a = self.rd(fi, op.op1);
                if self.is_true(&a) {
                    self.set(fi, op.result, a);
                    self.frames[fi].ip = op.jmp;
                }
            }
            Coalesce => {
                let a = self.rd_is(fi, op.op1);
                if !a.is_null() {
                    self.set(fi, op.result, a);
                    self.frames[fi].ip = op.jmp;
                }
            }
            JmpNull => {
                let v = match op.op1 {
                    Operand::Cv(i) => {
                        let v = self.frames[fi].slots[i as usize].deref();
                        if v.is_undef() && op.ext == SC_EXPR {
                            self.undefined_cv(fi, i);
                        }
                        v
                    }
                    Operand::Unused => Zval::Bool(true),
                    o => self.peek(fi, o),
                };
                if v.is_null() {
                    if let Operand::Tmp(t) = op.op1 {
                        self.frames[fi].slots[t as usize] = Zval::Undef;
                    }
                    let r = match op.ext & 3 {
                        SC_ISSET => Zval::Bool(false),
                        SC_EMPTY => Zval::Bool(true),
                        _ => Zval::Null,
                    };
                    self.set(fi, op.result, r);
                    self.frames[fi].ip = op.jmp;
                }
            }
            Case => {
                let a = self.peek(fi, op.op1);
                let b = self.rd(fi, op.op2);
                let r = self.is_equal(&a, &b);
                self.set(fi, op.result, Zval::Bool(r));
            }
            CaseStrict => {
                let a = self.peek(fi, op.op1);
                let b = self.rd(fi, op.op2);
                let r = super::ops::is_identical(self, &a, &b);
                self.set(fi, op.result, Zval::Bool(r));
            }
            MatchError => {
                // zend_match_unhandled_error: scalars and enum cases are
                // printed, unless args are ignored or a string is cut to
                // nothing. Everything else is "of type ...".
                let v = self.peek(fi, op.op1).deref();
                let max_len = self.exception_param_max_len;
                let ignore = self.ini_on(b"zend.exception_ignore_args");
                let mut msg = b"Unhandled match case ".to_vec();
                let typed = ignore
                    || (matches!(v, Zval::Str(_)) && max_len == 0)
                    || !match_value_text(self, &mut msg, &v, max_len.max(0) as usize);
                if typed {
                    msg.extend_from_slice(b"of type ");
                    match &v {
                        Zval::Obj(o) => msg.extend_from_slice(o.class_name().c_str().as_bytes()),
                        other => msg.extend_from_slice(other.type_name().as_bytes()),
                    }
                }
                self.throw_error_bytes("UnhandledMatchError", &msg);
            }

            InitArray | AddArrayElement => self.op_add_array_element(fi, op),
            AddArrayUnpack => self.op_add_array_unpack(fi, op),
            RopeInit => {
                let v = self.rd(fi, op.op1);
                if let Some(s) = self.to_zstr(&v) {
                    self.set(fi, op.result, Zval::Str(s));
                }
            }
            RopeAdd => {
                let acc = self.rd(fi, op.op1);
                let v = self.rd(fi, op.op2);
                let Some(s) = self.to_zstr(&v) else { return };
                let mut acc = match acc {
                    Zval::Str(a) => a,
                    _ => ZStr::empty(),
                };
                acc.make_mut().extend_from_slice(&s);
                self.set(fi, op.result, Zval::Str(acc));
            }

            FetchR | FetchIs => {
                let n = self.rd(fi, op.op1);
                let Some(name) = self.to_zstr(&n) else { return };
                let target = if op.ext & 1 != 0 { 0 } else { fi };
                let v = self.fetch_var_by_name(target, &name, op.code == FetchIs, op.ext & 1 != 0);
                self.set(fi, op.result, v);
            }
            FetchDimR | FetchDimIs | FetchDimFuncArg => {
                if let Operand::Cv(ai) = op.op1
                    && let Zval::Arr(a) = &self.frames[fi].slots[ai as usize]
                {
                    let key_ref = match op.op2 {
                        Operand::Const(ki) => {
                            Some(&self.frames[fi].oa.as_ref().unwrap().literals[ki as usize])
                        }
                        Operand::Cv(ki) => Some(&self.frames[fi].slots[ki as usize]),
                        _ => None,
                    };
                    let fast = match key_ref {
                        Some(Zval::Long(idx)) => Some(a.get_int(*idx).map(Zval::deref)),
                        Some(Zval::Str(name)) => {
                            let hit = match crate::array::numeric_key(name) {
                                Some(idx) => a.get_int(idx),
                                None => a.get_str(name),
                            };
                            Some(hit.map(Zval::deref))
                        }
                        _ => None,
                    };
                    match fast {
                        Some(Some(val)) => {
                            self.set(fi, op.result, val);
                            return;
                        }
                        Some(None) if op.code == FetchDimIs => {
                            self.set(fi, op.result, Zval::Null);
                            return;
                        }
                        _ => {}
                    }
                }
                let c = if op.code == FetchDimIs {
                    self.rd_is(fi, op.op1)
                } else {
                    self.rd(fi, op.op1)
                };
                let d = self.rd(fi, op.op2);
                let r = self.fetch_dim_read(&c, &d, op.code == FetchDimIs);
                if self.exception.is_none() {
                    self.set(fi, op.result, r);
                }
            }
            FetchObjR | FetchObjIs | FetchObjFuncArg => {
                let is = op.code == FetchObjIs;
                // Monomorphic inline cache fast path for `$this->prop` / `$obj->prop`
                // with a literal property name: zero `$this`/`ce`/`scope`/`name` refcount bumps.
                if matches!(op.op2, Operand::Const(_)) {
                    let cached_val = {
                        let frame = &self.frames[fi];
                        let obj_ref = match op.op1 {
                            Operand::Unused => frame.this.as_ref(),
                            Operand::Cv(ci) => match &frame.slots[ci as usize] {
                                Zval::Obj(o) => Some(o),
                                _ => None,
                            },
                            _ => None,
                        };
                        if let (Some(o), Some(oa)) = (obj_ref, frame.oa.as_ref()) {
                            let scope_id = frame.scope.as_ref().map(|s| s.id);
                            if o.flags()
                                & (crate::object::oflags::LAZY_PROXY
                                    | crate::object::oflags::LAZY_GHOST)
                                == 0
                            {
                                match &*oa.op_cache[ip].borrow() {
                                    crate::opcode::OpCache::Prop {
                                        ce_id,
                                        scope_id: cached_scope,
                                        slot,
                                        ..
                                    } if o.ce().id == *ce_id && *cached_scope == scope_id => {
                                        let props = o.props.borrow();
                                        let v = &props[*slot];
                                        (!v.is_undef()).then(|| v.deref())
                                    }
                                    _ => None,
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    };
                    if let Some(val) = cached_val {
                        self.set(fi, op.result, val);
                        return;
                    }
                }
                // Zend's SPEC_CV/SPEC_CONST FETCH_OBJ_R borrows the receiver.
                // A Rust handle pins it across hooks that can replace the CV.
                if !is {
                    if let (Operand::Cv(i), Operand::Const(li)) = (op.op1, op.op2) {
                        let scope = self.frames[fi].scope.clone();
                        let obj = self.frames[fi].slots[i as usize].clone();
                        if let Zval::Obj(o) = obj {
                            let name = self.lit(fi, li);
                            if let Zval::Str(name) = name {
                                if let Some(entry) =
                                    self.prop_cache_entry(o.ce(), &name, scope.as_ref())
                                    && let Some(oa) = self.frames[fi].oa.as_ref()
                                {
                                    oa.set_op_cache(ip, entry);
                                }
                                let r = self.read_property(&o, &name, scope.as_ref(), false);
                                if self.exception.is_none() {
                                    self.set(fi, op.result, r);
                                }
                                o.drop_borrow();
                                return;
                            }
                        }
                    }
                }
                let obj = match op.op1 {
                    Operand::Unused => match self.this_or_error(fi) {
                        Some(t) => Zval::Obj(t),
                        None => return,
                    },
                    o => {
                        if is {
                            self.rd_is(fi, o)
                        } else {
                            self.rd(fi, o)
                        }
                    }
                };
                let n = self.rd(fi, op.op2);
                if let Some(name) = self.to_zstr(&n) {
                    if matches!(op.op2, Operand::Const(_))
                        && let Zval::Obj(o) = &obj
                    {
                        let scope = self.frames[fi].scope.clone();
                        if let Some(entry) = self.prop_cache_entry(o.ce(), &name, scope.as_ref())
                            && let Some(oa) = self.frames[fi].oa.as_ref()
                        {
                            oa.set_op_cache(ip, entry);
                        }
                    }
                    let r = self.fetch_obj_read(fi, &obj, &name, is);
                    if self.exception.is_none() {
                        // ZEND_FETCH_OBJ_R always dereferences its result: only
                        // the `MakeRef` path needs the `&get` reference itself
                        self.set(fi, op.result, r.unref());
                    }
                }
                if matches!(op.op1, Operand::Cv(_) | Operand::Unused)
                    && let Zval::Obj(o) = obj
                {
                    o.drop_borrow();
                }
            }
            FetchStaticPropR | FetchStaticPropIs | FetchStaticPropFuncArg => {
                let is = op.code == FetchStaticPropIs;
                if let Some((cell, info)) =
                    self.static_prop_cell(fi, op.op1, op.op2, op.ext & 0xff, is)
                {
                    let v = cell.borrow().deref();
                    if v.is_undef() && !is && info.ty.is_some() {
                        // uninitialized typed static property
                        self.uninit_static_prop(&info);
                        return;
                    }
                    self.set(fi, op.result, v);
                } else if is && self.exception.is_none() {
                    self.set(fi, op.result, Zval::Null);
                }
            }
            FetchListR => self.op_fetch_list(fi, op),
            FetchConstant => self.op_fetch_constant(fi, op),
            FetchClassConstant => self.op_fetch_class_constant(fi, op),
            FetchClassName => self.op_fetch_class_name(fi, op),
            FetchThis => {
                if let Some(t) = self.this_or_error(fi) {
                    self.set(fi, op.result, Zval::Obj(t));
                }
            }
            FetchClass => {}

            PathBegin => self.op_path_begin(fi, op),
            PathDim => {
                // A CV offset is read when the path is resolved, after the
                // container value is known. Anything else has already run.
                match op.op2 {
                    Operand::Unused => self.frames[fi].path.segs.push(Seg::Dim(None)),
                    Operand::Cv(i) => self.frames[fi].path.segs.push(Seg::DimCv(i)),
                    o => {
                        let k = self.rd(fi, o);
                        self.frames[fi].path.segs.push(Seg::Dim(Some(k)));
                    }
                }
            }
            PathObj => {
                let n = self.rd(fi, op.op2);
                self.frames[fi].path.segs.push(Seg::Obj(n));
            }

            UnsetCv => {
                if let Operand::Cv(i) = op.op1 {
                    // an include's CVs are references into the caller's symbol
                    // table, so unsetting one unsets the caller's variable
                    // (zend_detach_symbol_table)
                    let nested = self.frames[fi].flags & fflags::NESTED != 0 && fi > 0;
                    if nested {
                        let name = self.frames[fi]
                            .oa
                            .as_ref()
                            .and_then(|oa| oa.vars.get(i as usize))
                            .cloned();
                        if let Some(n) = name {
                            self.var_unset(fi - 1, n.as_bytes());
                            // the frame's own alias must go too, or a later
                            // read in the same include still sees the value
                            self.frames[fi].slots[i as usize] = Zval::Undef;
                        }
                    } else {
                        let old = std::mem::take(&mut self.frames[fi].slots[i as usize]);
                        drop(old);
                    }
                }
            }
            UnsetVar => {
                let n = self.rd(fi, op.op1);
                let Some(name) = self.to_zstr(&n) else { return };
                let target = if op.ext & 1 != 0 { 0 } else { fi };
                if name.as_bytes() == b"this" && target == fi {
                    self.plain_error("Cannot unset $this");
                    return;
                }
                self.var_unset(target, &name);
            }
            UnsetDim => self.op_unset_dim(fi, op),
            UnsetObj => self.op_unset_obj(fi, op),
            UnsetStaticProp => {
                // `zend_std_unset_static_property` (zend_object_handlers.c:2187)
                // never consults the property table: every static unset fails
                // with the same message, visibility and declaration included
                let Some(ce) = self.resolve_class_operand(fi, op.op1, op.ext & 0xff) else {
                    return;
                };
                let n = self.rd(fi, op.op2);
                let Some(name) = self.to_zstr(&n) else { return };
                self.plain_error(format!(
                    "Attempt to unset static property {}::${}",
                    ce.name.c_str(),
                    String::from_utf8_lossy(&name)
                ));
            }
            IssetIsEmptyCv => {
                let is_empty = op.ext & 1 != 0;
                let r = if let Operand::Cv(i) = op.op1 {
                    match &self.frames[fi].slots[i as usize] {
                        Zval::Ref(rf) => {
                            let v = rf.get();
                            if is_empty {
                                !super::ops::truthy(&v)
                            } else {
                                !v.is_null()
                            }
                        }
                        v => {
                            if is_empty {
                                !super::ops::truthy(v)
                            } else {
                                !v.is_null()
                            }
                        }
                    }
                } else {
                    let v = self.peek(fi, op.op1);
                    if is_empty {
                        !super::ops::truthy(&v)
                    } else {
                        !v.is_null()
                    }
                };
                self.set(fi, op.result, Zval::Bool(r));
            }
            IssetIsEmptyVar => {
                let n = self.rd(fi, op.op1);
                let Some(name) = self.to_zstr(&n) else { return };
                let target = if op.ext & 2 != 0 { 0 } else { fi };
                let v = if name.as_bytes() == b"GLOBALS" && target == 0 && op.ext & 2 != 0 {
                    Zval::arr(self.frame_symbols(0))
                } else {
                    self.var_get(target, &name)
                        .map(|v| v.deref())
                        .unwrap_or(Zval::Null)
                };
                let r = if op.ext & 1 != 0 {
                    !super::ops::truthy(&v)
                } else {
                    !v.is_null()
                };
                self.set(fi, op.result, Zval::Bool(r));
            }
            IssetIsEmptyDimObj => {
                let is_empty = op.ext & 1 != 0;
                if let Operand::Cv(ai) = op.op1
                    && let Zval::Arr(a) = &self.frames[fi].slots[ai as usize]
                {
                    let key_ref = match op.op2 {
                        Operand::Const(ki) => {
                            Some(&self.frames[fi].oa.as_ref().unwrap().literals[ki as usize])
                        }
                        Operand::Cv(ki) => Some(&self.frames[fi].slots[ki as usize]),
                        _ => None,
                    };
                    let hit = match key_ref {
                        Some(Zval::Long(idx)) => Some(a.get_int(*idx)),
                        Some(Zval::Str(name)) => Some(match crate::array::numeric_key(name) {
                            Some(idx) => a.get_int(idx),
                            None => a.get_str(name),
                        }),
                        _ => None,
                    };
                    if let Some(found) = hit {
                        let r = match found {
                            Some(Zval::Ref(rf)) => {
                                let v = rf.get();
                                if is_empty {
                                    !super::ops::truthy(&v)
                                } else {
                                    !v.is_null()
                                }
                            }
                            Some(v) => {
                                if is_empty {
                                    !super::ops::truthy(v)
                                } else {
                                    !v.is_null()
                                }
                            }
                            None => is_empty,
                        };
                        self.set(fi, op.result, Zval::Bool(r));
                        return;
                    }
                }
                let c = self.rd_is(fi, op.op1);
                let d = self.rd(fi, op.op2);
                let r = self.isset_dim(&c, &d, is_empty);
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(r));
                }
            }
            IssetIsEmptyPropObj => {
                let is_empty = op.ext & 1 != 0;
                if matches!(op.op2, Operand::Const(_)) {
                    let cached_res = {
                        let frame = &self.frames[fi];
                        let obj_ref = match op.op1 {
                            Operand::Unused => frame.this.as_ref(),
                            Operand::Cv(ci) => match &frame.slots[ci as usize] {
                                Zval::Obj(o) => Some(o),
                                _ => None,
                            },
                            _ => None,
                        };
                        if let (Some(o), Some(oa)) = (obj_ref, frame.oa.as_ref()) {
                            let scope_id = frame.scope.as_ref().map(|s| s.id);
                            if o.flags()
                                & (crate::object::oflags::LAZY_PROXY
                                    | crate::object::oflags::LAZY_GHOST)
                                == 0
                            {
                                match &*oa.op_cache[ip].borrow() {
                                    crate::opcode::OpCache::Prop {
                                        ce_id,
                                        scope_id: cached_scope,
                                        slot,
                                        ..
                                    } if o.ce().id == *ce_id && *cached_scope == scope_id => {
                                        let props = o.props.borrow();
                                        let v = &props[*slot];
                                        if !v.is_undef() {
                                            let d = v.deref();
                                            if is_empty {
                                                if matches!(d, Zval::Obj(_))
                                                    || matches!(d, Zval::Double(f) if f.is_nan())
                                                {
                                                    None
                                                } else {
                                                    Some(!super::ops::truthy(&d))
                                                }
                                            } else {
                                                Some(!d.is_null())
                                            }
                                        } else {
                                            None
                                        }
                                    }
                                    _ => None,
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    };
                    if let Some(r) = cached_res {
                        self.set(fi, op.result, Zval::Bool(r));
                        return;
                    }
                }
                let obj = match op.op1 {
                    Operand::Unused => match &self.frames[fi].this {
                        Some(t) => Zval::Obj(t.clone()),
                        None => {
                            self.plain_error("Using $this when not in object context");
                            return;
                        }
                    },
                    o => self.rd_is(fi, o),
                };
                // a non-object never looks at the name, so `$a-> $array`
                // does not warn about converting that array to a string
                let r = match &obj {
                    Zval::Obj(o) => {
                        let n = self.rd(fi, op.op2);
                        let Some(name) = self.to_zstr(&n) else { return };
                        if matches!(op.op2, Operand::Const(_)) {
                            let scope = self.frames[fi].scope.clone();
                            if let Some(entry) =
                                self.prop_cache_entry(o.ce(), &name, scope.as_ref())
                                && let Some(oa) = self.frames[fi].oa.as_ref()
                            {
                                oa.set_op_cache(ip, entry);
                            }
                        }
                        self.isset_property(fi, o, &name, is_empty)
                    }
                    _ => {
                        let _ = self.rd(fi, op.op2);
                        is_empty
                    }
                };
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(r));
                }
            }
            IssetIsEmptyStaticProp => {
                let is_empty = op.ext & 1 != 0;
                let r = match self.static_prop_cell(fi, op.op1, op.op2, (op.ext >> 8) & 0xff, true)
                {
                    Some((cell, _)) => {
                        let v = cell.borrow().deref();
                        if is_empty {
                            !super::ops::truthy(&v)
                        } else {
                            !v.is_null()
                        }
                    }
                    None => is_empty,
                };
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(r));
                }
            }
            IssetIsEmptyThis => {
                let has = self.frames[fi].this.is_some();
                self.set(
                    fi,
                    op.result,
                    Zval::Bool(if op.ext & 1 != 0 { !has } else { has }),
                );
            }

            InitFcallByName | InitNsFcallByName => self.op_init_fcall(fi, op),
            InitUserCall => self.op_init_user_call(fi, op),
            InitDynamicCall => self.op_init_dynamic_call(fi, op),
            InitMethodCall => self.op_init_method_call(fi, op),
            InitStaticMethodCall => self.op_init_static_method_call(fi, op),
            New => self.op_new(fi, op, ip),
            SendVal | SendVarEx => {
                if !self.try_send_value(fi, op) {
                    self.op_send(fi, op);
                }
            }
            SendVar | SendRef => self.op_send(fi, op),
            CheckFuncArg => {}
            SendUnpack => self.op_send_unpack(fi, op),
            SendArray => self.op_send_array(fi, op),
            CheckUndefArgs => {}
            DoFcall => self.op_do_fcall(fi, op),
            CallableConvert => self.op_callable_convert(fi, op),
            Recv | RecvInit | RecvVariadic => self.op_recv(fi, op),
            Return | ReturnByRef => self.op_return(fi, op),
            VerifyReturnType => self.op_verify_return_type(fi, op),
            GeneratorCreate => self.op_generator_create(fi),
            GeneratorReturn => self.op_generator_return(fi, op),
            Yield => self.op_yield(fi, op),
            YieldFrom => self.op_yield_from(fi, op),
            BindStatic => self.op_bind_static(fi, op),
            BindGlobal => self.op_bind_global(fi, op),
            BindLexical => self.op_bind_lexical(fi, op),

            Throw => {
                let v = self.rd(fi, op.op1);
                // ZEND_THROW re-checks after the operand read (an undefined CV
                // whose error handler threw is reported instead)
                if self.exception.is_some() {
                    return;
                }
                match v {
                    Zval::Obj(o) if o.ce().is_subclass_of_name(b"throwable") => self.throw(o),
                    // `zend_throw_exception_object` (zend_exceptions.c:1029):
                    // an object that is not a Throwable gets its own message
                    Zval::Obj(_) => self.throw_error(
                        "Error",
                        "Cannot throw objects that do not implement Throwable",
                    ),
                    _ => self.plain_error("Can only throw objects"),
                }
            }
            Catch => self.op_catch(fi, op, ip),
            FastCall => {
                self.set(fi, op.result, Zval::Long(ip as i64));
                self.frames[fi].ip = op.jmp;
            }
            FastRet => {
                let fc = match op.op1 {
                    Operand::Tmp(t) => std::mem::take(&mut self.frames[fi].slots[t as usize]),
                    _ => Zval::Undef,
                };
                match fc {
                    Zval::Long(n) => self.frames[fi].ip = n as u32 + 1,
                    Zval::Obj(ex) => {
                        self.exception = Some(ex);
                        let oa = self.frames[fi].oa.clone().unwrap();
                        let outer = if op.ext == 0 {
                            None
                        } else {
                            Some(op.ext as usize - 1)
                        };
                        if !self.dispatch_try_catch_finally(fi, &oa, outer, ip as u32) {
                            // uncaught: leave the frame
                            self.unwind_current_frame(fi);
                        }
                    }
                    _ => {
                        if self.frames[fi].flags & fflags::GENERATOR != 0 {
                            self.finish_forced_finally(fi, op, ip as u32);
                        }
                    }
                }
            }
            DiscardException => {
                if let Operand::Tmp(t) = op.op1 {
                    self.frames[fi].slots[t as usize] = Zval::Undef;
                }
            }

            FeResetR | FeResetRw => self.op_fe_reset(fi, op),
            FeFetchR | FeFetchRw => self.op_fe_fetch(fi, op),
            FeFree => {
                if let Operand::Tmp(t) = op.op1 {
                    self.frames[fi].iters.retain(|(s, _)| *s != t);
                    self.frames[fi].slots[t as usize] = Zval::Undef;
                }
            }

            InstanceOf => {
                let v = self.rd(fi, op.op1);
                if self.exception.is_some() {
                    return;
                }
                // zend_fetch_class with a self/parent/static operand (or a
                // literal class name) is resolved even when the left side is
                // not an object; a dynamic class operand is only read for one
                let r = match &v {
                    Zval::Obj(o) => match self.instanceof_target(fi, op.op2, op.ext) {
                        Some(ce) => o.ce().instance_of(&ce),
                        None => false,
                    },
                    _ => {
                        if let Operand::Const(_) | Operand::Unused = op.op2 {
                            let _ = self.instanceof_target(fi, op.op2, op.ext);
                        }
                        false
                    }
                };
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(r));
                }
            }
            Clone => {
                let v = self.rd(fi, op.op1);
                // ZEND_CLONE checks EG(exception) after reading OP1
                if self.exception.is_some() {
                    return;
                }
                // keep the operand zval alive during the clone: ZEND_CLONE's
                // handler holds a zval reference, and a lazy object's
                // "released during initialization" check counts it
                match &v {
                    Zval::Obj(o) => {
                        // the operand zval is a real reference during the
                        // handler; `rd` moved a TMP out, so v *is* that one
                        // reference and the lazy release check needs one more
                        let _guard = o.clone();
                        if let Some(c) = self.clone_object(o) {
                            self.set(fi, op.result, Zval::Obj(c));
                        }
                    }
                    v => self.type_error(format!(
                        "clone(): Argument #1 ($object) must be of type object, {} given",
                        v.value_name()
                    )),
                }
            }
            DeclareClass => {
                let oa = self.frames[fi].oa.clone().unwrap();
                let decl = oa.classes[op.ext as usize].clone();
                self.declare_class(&decl, false);
            }
            DeclareAnonClass => {
                let oa = self.frames[fi].oa.clone().unwrap();
                let decl = oa.classes[op.ext as usize].clone();
                let lc = decl.name.to_ascii_lowercase();
                let ce = match self.classes.get(&lc) {
                    Some(c) => Some(c.clone()),
                    None => self.declare_class(&decl, false),
                };
                if let Some(ce) = ce {
                    self.set(fi, op.result, Zval::Str(ce.name.clone()));
                }
            }
            DeclareFunction => {
                let oa = self.frames[fi].oa.clone().unwrap();
                let f = oa.funcs[op.ext as usize].clone();
                self.declare_function(f);
            }
            DeclareLambdaFunction => {
                let oa = self.frames[fi].oa.clone().unwrap();
                let f = oa.funcs[op.ext as usize].clone();
                let c = self.create_closure_from_decl(fi, f);
                self.set(fi, op.result, Zval::Obj(c));
            }
            DeclareConst => {
                let name = self.rd(fi, op.op1);
                let oa = self.frames[fi].oa.clone().unwrap();
                let e = oa.cexprs[op.ext as usize].clone();
                let scope = self.frames[fi].scope.clone();
                let Some(v) = self.eval_const_expr(&e, scope.as_ref(), None) else {
                    return;
                };
                let Zval::Str(name) = name else { return };
                let attrs = oa
                    .const_attrs
                    .get(op.jmp as usize)
                    .cloned()
                    .unwrap_or_default();
                if !self.define_constant_ex(name.clone(), v, false, attrs) {
                    self.warn(format!(
                        "Constant {} already defined, this will be an error in PHP 9",
                        name.to_string_lossy()
                    ));
                }
            }
            TypeCheck => {
                // Borrow a defined CV/literal: Zend does not incref/decref it
                // merely to inspect its tag (notably, do not add GC roots).
                let result = match op.op1 {
                    Operand::Cv(i)
                        if {
                            let frame = &self.frames[fi];
                            let value = &frame.slots[i as usize];
                            !value.is_undef()
                                && !(frame.flags & fflags::ATTACHED != 0
                                    && matches!(value, Zval::Ref(r) if r.borrow().is_undef()))
                        } =>
                    {
                        type_check(&self.frames[fi].slots[i as usize], op.ext)
                    }
                    Operand::Const(i) => type_check(
                        &self.frames[fi].oa.as_ref().unwrap().literals[i as usize],
                        op.ext,
                    ),
                    Operand::Tmp(_) => {
                        // FREE_OP1 releases the reference container, if any,
                        // rather than cloning and dropping its referenced value.
                        let value = self.rd_raw(fi, op.op1);
                        type_check(&value, op.ext)
                    }
                    _ => {
                        let value = self.rd(fi, op.op1);
                        type_check(&value, op.ext)
                    }
                };
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(result));
                }
            }
            Count => {
                // Arrays (including references to arrays) need no clone or call
                // frame. Object counting may reenter PHP, so transfer an owned
                // receiver handle while retaining TMP/VAR operands until FREE_OP1.
                let size = match op.op1 {
                    Operand::Cv(i) => array_count(&self.frames[fi].slots[i as usize]),
                    Operand::Const(i) => {
                        array_count(&self.frames[fi].oa.as_ref().unwrap().literals[i as usize])
                    }
                    _ => None,
                };
                if let Some(size) = size {
                    self.set(fi, op.result, Zval::Long(size));
                } else {
                    let temporary =
                        matches!(op.op1, Operand::Tmp(_)).then(|| self.rd_raw(fi, op.op1));
                    let value = match &temporary {
                        Some(v) => v.deref(),
                        None => self.rd(fi, op.op1),
                    };
                    let name = if op.ext == 0 { "count" } else { "sizeof" };
                    let size = count_value(self, value, name).unwrap_or(0);
                    self.set(fi, op.result, Zval::Long(size));
                    drop(temporary);
                }
            }
            GetClass | GetCalledClass | GetType | Strlen | Defined => {}
            FuncNumArgs => {
                let n = self.frames[fi].num_args as i64;
                self.set(fi, op.result, Zval::Long(n));
            }
            FuncGetArgs => {
                let a = self.frame_args_positional(fi);
                self.set(fi, op.result, Zval::arr(a));
            }

            IncludeOrEval => self.op_include_or_eval(fi, op),
            Echo => {
                let v = self.rd(fi, op.op1);
                match &v {
                    Zval::Str(s) => {
                        let s = s.clone();
                        self.echo_bytes(&s);
                    }
                    v => {
                        if let Some(s) = self.to_zstr(v) {
                            self.echo_bytes(&s);
                        }
                    }
                }
            }
            Exit => {
                // `exit`/`die` share ZEND_FUNCTION(exit)'s argument handling,
                // including the fractional-float deprecation (ZPP's "l").
                let args: Vec<Zval> = if op.op1.is_unused() {
                    Vec::new()
                } else {
                    vec![self.rd(fi, op.op1)]
                };
                crate::builtins::errfuncs::exit_fn(self, &mut crate::args::Arguments::from(args));
                // an output handler that throws aborts the exit
                if self.exception.is_some() {
                    return;
                }
            }
            BeginSilence => {
                let old = self.error_reporting;
                self.set(fi, op.result, Zval::Long(old));
                self.frames[fi].silence.push((ip as u32, old));
                self.error_reporting &= E::ERROR
                    | E::CORE_ERROR
                    | E::COMPILE_ERROR
                    | E::USER_ERROR
                    | E::RECOVERABLE_ERROR
                    | E::PARSE;
            }
            EndSilence => {
                let old = super::ops::to_long(&self.peek(fi, op.op1));
                self.frames[fi].silence.pop();
                let fatal_only = E::ERROR
                    | E::CORE_ERROR
                    | E::COMPILE_ERROR
                    | E::USER_ERROR
                    | E::RECOVERABLE_ERROR
                    | E::PARSE;
                if self.error_reporting & !fatal_only == 0 && old & !fatal_only != 0 {
                    self.error_reporting = old;
                }
            }
            MakeRef => self.op_make_ref(fi, op),
            AssertCheck => {
                if self.assertions != 1 {
                    self.frames[fi].ip = op.jmp;
                }
            }
        }
    }

    /// Leave the current frame with an exception (FAST_RET rethrow).
    fn unwind_current_frame(&mut self, _fi: usize) {
        // the main loop picks up the pending exception
    }

    fn op_catch(&mut self, fi: usize, op: &Op, ip: usize) {
        let Some(ex) = self.exception.clone() else {
            return;
        };
        let cname = self.lit(
            fi,
            match op.op1 {
                Operand::Const(i) => i,
                _ => return,
            },
        );
        let Zval::Str(cname) = cname else { return };
        let matches = ex.flags() & crate::object::oflags::GRACEFUL_EXIT == 0
            && match self.find_class_noload(&cname) {
                Some(ce) => ex.ce().instance_of(&ce),
                None => false,
            };
        if !matches {
            if op.ext & 1 == 0 {
                // try the next catch clause
                self.frames[fi].ip = op.jmp;
            }
            // last catch: the exception stays pending; HANDLE_EXCEPTION
            // continues from this op (catches of this try are skipped)
            let _ = ip;
            return;
        }
        self.exception = None;
        if let Operand::Cv(i) = op.result {
            let slot = super::location::Slot::frame(self, fi, i as usize);
            // ZEND_CATCH assigns strictly: no coercion is allowed here
            let typed = {
                slot.read(self, |value| match value {
                    Zval::Ref(r) if r.has_sources() => Some(r.clone()),
                    _ => None,
                })
            };
            if let Some(r) = typed {
                self.assign_to_typed_ref_strict(&r, Zval::Obj(ex), true);
                return;
            }
            self.assign_to_slot(slot, Zval::Obj(ex));
        }
    }

    /// `zend_get_attribute_object`'s dummy frame: a user frame that is not a
    /// function call, used only so traces report the attribute's file/line.
    /// The attribute-call frame also carries the attribute's strict_types flag.
    pub(crate) fn push_trampoline_frame_strict(
        &mut self,
        file: ZStr,
        line: u32,
        strict: bool,
    ) -> bool {
        let func = self.dummy_func();
        let mut oa = crate::opcode::OpArray {
            filename: file,
            strict_types: strict,
            ..Default::default()
        };
        oa.ops.push(crate::opcode::Op::new(
            crate::opcode::Opcode::Nop,
            crate::opcode::Operand::Unused,
            crate::opcode::Operand::Unused,
            crate::opcode::Operand::Unused,
            line,
        ));
        let mut f = crate::vm::Frame::new(func, Some(Rc::new(oa)));
        f.flags |= fflags::TRAMPOLINE;
        f.ip = 1;
        f.call_line = line;
        self.frames.push(f);
        true
    }

    pub(crate) fn dummy_func(&self) -> Rc<crate::func::Func> {
        Rc::new(crate::func::Func {
            name: ZStr::empty(),
            scope: None,
            flags: 0,
            params: Vec::new(),
            required: 0,
            ret_type: None,
            body: crate::func::FuncBody::None,
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        })
    }

    fn op_add_array_element(&mut self, fi: usize, op: &Op) {
        if op.code == Opcode::InitArray {
            self.set(fi, op.result, Zval::new_arr());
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

    fn op_add_array_unpack(&mut self, fi: usize, op: &Op) {
        let v = self.rd(fi, op.op1);
        let Operand::Tmp(t) = op.result else { return };
        let mut items: Vec<(Option<crate::array::Key>, Zval)> = Vec::new();
        match &v {
            Zval::Arr(a) => {
                for (k, v) in a.iter() {
                    // int keys, including numeric strings, are reindexed
                    match &*k {
                        crate::array::Key::Int(_) => items.push((None, v.deref())),
                        crate::array::Key::Str(s) => match crate::array::Key::from_zstr(s) {
                            crate::array::Key::Int(_) => items.push((None, v.deref())),
                            other => items.push((Some(other), v.deref())),
                        },
                    }
                }
            }
            Zval::Obj(o) if o.ce().is_subclass_of_name(b"traversable") => {
                let o = o.clone();
                let mut err = false;
                self.iterate_object(&o, &mut |vm, k, v| {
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

    fn op_fetch_list(&mut self, fi: usize, op: &Op) {
        let by_ref = op.ext & 1 != 0;
        let key = self.rd(fi, op.op2);
        if by_ref {
            // `ZEND_FETCH_LIST_W` / `ZEND_FETCH_DIM_W` in list context: the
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
                // `zend_fetch_dimension_address` object branch: read_dimension
                // in write mode; a non-reference result already carried the
                // indirect-modification notice
                let v = self.array_access_get_w(&o, Some(&key), super::paths::FetchMode::Ref);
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
            // falls back to a plain by-value read (`zend_vm_def.h:2452`)
            if let Zval::Ref(r) = &container {
                // `zend_fetch_dimension_address`: a reference to null/false is
                // auto-vivified into an array; anything else errors
                let inner_kind = r.borrow().deref();
                let mut inner = r.borrow_mut();
                if matches!(inner_kind, Zval::Null | Zval::Bool(false) | Zval::Undef) {
                    *inner = Zval::new_arr();
                }
                if let Zval::Arr(a) = &mut *inner {
                    let a = ArrayHandle::make_mut(a);
                    let (p, _) = a.lookup_or_insert(k, Zval::Null);
                    let er = a.update_at(p, super::make_ref);
                    drop(inner);
                    self.set(fi, op.result, Zval::Ref(er));
                } else {
                    drop(inner);
                    // `zend_wrong_string_offset_error` for FETCH_LIST_W; an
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
                // the string branch of zend_fetch_dimension_address_read)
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

    fn op_fetch_constant(&mut self, fi: usize, op: &Op) {
        let opi = self.frames[fi].ip as usize - 1;
        let cached = self.frames[fi]
            .oa
            .as_ref()
            .and_then(|oa| match &*oa.op_cache[opi].borrow() {
                crate::opcode::OpCache::Const(v) => Some(v.clone()),
                _ => None,
            });
        if let Some(v) = cached {
            self.set(fi, op.result, v);
            return;
        }
        let name = self.lit(
            fi,
            match op.op1 {
                Operand::Const(i) => i,
                _ => return,
            },
        );
        let Zval::Str(name) = name else { return };
        if let Some(v) = self.lookup_constant(&name, false) {
            if matches!(
                v,
                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
            ) && let Some(oa) = self.frames[fi].oa.as_ref()
            {
                oa.set_op_cache(opi, crate::opcode::OpCache::Const(v.clone()));
            }
            self.set(fi, op.result, v);
            return;
        }
        if let Operand::Const(i) = op.op2 {
            if let Zval::Str(fb) = self.lit(fi, i) {
                if let Some(v) = self.lookup_constant(&fb, false) {
                    if matches!(
                        v,
                        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                    ) && let Some(oa) = self.frames[fi].oa.as_ref()
                    {
                        oa.set_op_cache(opi, crate::opcode::OpCache::Const(v.clone()));
                    }
                    self.set(fi, op.result, v);
                    return;
                }
            }
        }
        if self.exception.is_none() {
            self.plain_error(format!("Undefined constant \"{}\"", name.to_string_lossy()));
        }
    }

    fn op_fetch_class_constant(&mut self, fi: usize, op: &Op) {
        let opi = self.frames[fi].ip as usize - 1;
        let kind = op.ext & 0xff;
        if matches!(op.op1, Operand::Const(_) | Operand::Unused)
            && matches!(op.op2, Operand::Const(_))
        {
            let cached_val = {
                let frame = &self.frames[fi];
                let scope_id = frame.scope.as_ref().map(|s| s.id);
                if let Some(oa) = frame.oa.as_ref() {
                    match &*oa.op_cache[opi].borrow() {
                        crate::opcode::OpCache::StaticClassConst {
                            scope_id: cached_scope,
                            c,
                        } if *cached_scope == scope_id => {
                            let v = c.value.borrow();
                            (!v.is_undef()).then(|| v.clone())
                        }
                        crate::opcode::OpCache::ClassConst {
                            ce_id,
                            scope_id: cached_scope,
                            c,
                        } if *cached_scope == scope_id => {
                            let cur_ce_id = match kind {
                                fetch_class::SELF => frame.scope.as_ref().map(|s| s.id),
                                fetch_class::PARENT => frame
                                    .scope
                                    .as_ref()
                                    .and_then(|s| s.parent.as_ref())
                                    .map(|p| p.id),
                                _ => frame.called_scope.as_ref().map(|s| s.id),
                            };
                            if cur_ce_id == Some(*ce_id) {
                                let v = c.value.borrow();
                                (!v.is_undef()).then(|| v.clone())
                            } else {
                                None
                            }
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            };
            if let Some(v) = cached_val {
                self.set(fi, op.result, v);
                return;
            }
        }
        let Some(ce) = self.resolve_class_operand(fi, op.op1, kind) else {
            return;
        };
        let n = self.rd(fi, op.op2);
        let Zval::Str(name) = n else {
            self.type_error(format!(
                "Cannot use value of type {} as class constant name",
                n.value_name()
            ));
            return;
        };
        // `Foo::{$name}` with "class" (any case) is the class name itself
        if name.as_bytes().eq_ignore_ascii_case(b"class") {
            self.set(fi, op.result, Zval::Str(ce.name.clone()));
            return;
        }
        if let Some(v) = self.class_constant(fi, &ce, &name, false) {
            if matches!(op.op1, Operand::Const(_) | Operand::Unused)
                && matches!(op.op2, Operand::Const(_))
                && ce.flags & crate::class::cflags::TRAIT == 0
                && let Some(c) = ce.consts.get(name.as_bytes()).cloned()
                && c.flags & (crate::func::acc::DEPRECATED | crate::func::acc::CASE) == 0
                && !c.value.borrow().is_undef()
                && let Some(oa) = self.frames[fi].oa.as_ref()
            {
                let scope_id = self.frames[fi].scope.as_ref().map(|s| s.id);
                let entry = if matches!(op.op1, Operand::Const(_)) {
                    crate::opcode::OpCache::StaticClassConst { scope_id, c }
                } else {
                    crate::opcode::OpCache::ClassConst {
                        ce_id: ce.id,
                        scope_id,
                        c,
                    }
                };
                oa.set_op_cache(opi, entry);
            }
            self.set(fi, op.result, v);
        }
    }

    fn op_fetch_class_name(&mut self, fi: usize, op: &Op) {
        match op.op1 {
            Operand::Unused => {
                let ce = match op.ext {
                    fetch_class::SELF => self.frames[fi].scope.clone(),
                    fetch_class::PARENT => {
                        match self.frames[fi].scope.clone() {
                            Some(s) => match s.parent.clone() {
                                Some(p) => Some(p),
                                None => {
                                    self.plain_error("Cannot use \"parent\" when current class scope has no parent");
                                    return;
                                }
                            },
                            None => None,
                        }
                    }
                    _ => self.frames[fi].called_scope.clone(),
                };
                match ce {
                    Some(c) => self.set(fi, op.result, Zval::Str(c.name.clone())),
                    None => {
                        let w = match op.ext {
                            fetch_class::SELF => "self",
                            fetch_class::PARENT => "parent",
                            _ => "static",
                        };
                        self.plain_error(format!("Cannot use \"{w}\" in the global scope"));
                    }
                }
            }
            o => {
                let v = self.rd(fi, o);
                match v {
                    Zval::Obj(ob) => self.set(fi, op.result, Zval::Str(ob.class_name().clone())),
                    other => {
                        self.type_error(format!("Cannot use \"::class\" on {}", other.value_name()))
                    }
                }
            }
        }
    }

    fn op_path_begin(&mut self, fi: usize, op: &Op) {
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
                match self.static_prop_cell(fi, op.op1, op.op2, (op.ext >> 8) & 0xff, false) {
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
        let p = &mut self.frames[fi].path;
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
        if name == b"this" {
            if let Some(t) = &self.frames[target].this {
                return Zval::Obj(t.clone());
            }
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

    pub(crate) fn instanceof_target(
        &mut self,
        fi: usize,
        o: Operand,
        ext: u32,
    ) -> Option<Rc<crate::class::ClassEntry>> {
        match (o, ext) {
            (Operand::Unused, fetch_class::SELF) => match self.frames[fi].scope.clone() {
                Some(s) => Some(s),
                None => {
                    self.plain_error("Cannot access \"self\" when no class scope is active");
                    None
                }
            },
            (Operand::Unused, fetch_class::PARENT) => match self.frames[fi].scope.clone() {
                Some(s) => match s.parent.clone() {
                    Some(p) => Some(p),
                    None => {
                        self.plain_error(
                            "Cannot access \"parent\" when current class scope has no parent",
                        );
                        None
                    }
                },
                None => {
                    self.plain_error("Cannot access \"parent\" when no class scope is active");
                    None
                }
            },
            (Operand::Unused, _) => match self.frames[fi].called_scope.clone() {
                Some(s) => Some(s),
                None => {
                    self.plain_error("Cannot access \"static\" when no class scope is active");
                    None
                }
            },
            (Operand::Const(i), _) => {
                let n = self.lit(fi, i);
                match n {
                    Zval::Str(s) => self.find_class_noload(&s),
                    _ => None,
                }
            }
            (o, _) => {
                let v = self.rd(fi, o);
                // ZEND_NEW / ZEND_INIT_STATIC_METHOD_CALL / ZEND_FETCH_CLASS
                // all re-check EG(exception) after reading the operand: an
                // undefined CV whose error handler threw wins over "Class name
                // must be a valid object or a string"
                if self.exception.is_some() {
                    return None;
                }
                match v {
                    Zval::Obj(ob) => Some(ob.ce().clone()),
                    Zval::Str(s) => self.find_class_noload(&s),
                    _ => {
                        self.plain_error("Class name must be a valid object or a string");
                        None
                    }
                }
            }
        }
    }

    fn op_make_ref(&mut self, fi: usize, op: &Op) {
        match op.op1 {
            Operand::Cv(i) => {
                let r = super::make_ref(&mut self.frames[fi].slots[i as usize]);
                self.set(fi, op.result, Zval::Ref(r));
            }
            Operand::Path => {
                if let Some(r) = self.path_make_ref(fi) {
                    self.set(fi, op.result, Zval::Ref(r));
                }
            }
            o => {
                // `ZEND_MAKE_REF` on a VAR copies it as-is unless it is an
                // indirect (zend_vm_def.h:9288); a by-ref list fetch already
                // left the element's reference in the slot
                let v = self.rd_raw(fi, o);
                self.set(fi, op.result, v);
            }
        }
    }

    /// Echo raw bytes to the output layer.
    pub fn echo_bytes(&mut self, b: &[u8]) {
        self.output_write(b);
    }
}

/// Context for dim key conversion diagnostics.
#[derive(Clone, Copy, PartialEq)]
pub enum DimCtx {
    Read,
    /// FETCH_DIM_IS (`$a[$k] ?? d`): `slow_index_convert` diagnostics, so an
    /// invalid type still reports the plain "on array" wording
    ReadIs,
    Write,
    ArrayLiteral,
    Isset,
    Unset,
    /// the offset ZEND_UNSET_DIM deletes: null becomes "" without the warning
    UnsetFinal,
}

impl Vm<'_> {
    /// `zend_find_array_dim_slow` / `slow_index_convert`'s refcount guard
    /// (zend_execute.c:3243): converting these offset types raises a warning,
    /// and that warning's error handler can replace or unset the array.
    /// Zend takes an extra reference across the conversion and gives up when
    /// the container's own reference went away meanwhile. An immutable
    /// (literal) table cannot be freed, so there the lookup just proceeds and
    /// misses (`falsetoarray_003`).
    ///
    /// `None` means the container is gone; the caller reports the miss
    /// without consulting its now-stale snapshot.
    pub(crate) fn dim_key_guarded(
        &mut self,
        a: &ArrayHandle,
        d: &Zval,
        ctx: DimCtx,
    ) -> Option<crate::array::Key> {
        // Integer offsets cannot invoke a conversion diagnostic or destroy
        // the container through an error handler.
        if let Zval::Long(index) = d {
            return Some(crate::array::Key::Int(*index));
        }
        let guards = !crate::vm::gc::is_immutable(a)
            && matches!(
                d.deref(),
                Zval::Double(_) | Zval::Null | Zval::Undef | Zval::Resource(_)
            );
        let before = ArrayHandle::strong_count(a);
        let k = self.dim_to_key(d, ctx)?;
        if guards && ArrayHandle::strong_count(a) < before {
            return None;
        }
        Some(k)
    }

    /// Array offset → key, with PHP 8.5 diagnostics. None = exception thrown.
    pub(crate) fn dim_to_key(&mut self, d: &Zval, ctx: DimCtx) -> Option<crate::array::Key> {
        use crate::array::Key;
        Some(match d {
            Zval::Long(l) => Key::Int(*l),
            Zval::Str(s) => Key::from_zstr(s),
            Zval::Undef | Zval::Null => {
                // `slow_index_convert` warns for every type but BP_VAR_W/RW,
                // including BP_VAR_IS and the BP_VAR_UNSET fetches that build
                // an unset path; only ZEND_UNSET_DIM's own offset skips it
                if ctx != DimCtx::UnsetFinal {
                    self.deprecated(
                        "Using null as an array offset is deprecated, use an empty string instead",
                    );
                }
                Key::Str(ZStr::empty())
            }
            Zval::Bool(b) => Key::Int(*b as i64),
            Zval::Double(f) => {
                // both slow_index_convert and slow_index_convert_w, and
                // ZEND_UNSET_DIM, use zend_dval_to_lval_safe
                Key::Int(self.dval_to_lval_safe(*f))
            }
            Zval::Ref(r) => {
                let v = r.get();
                return self.dim_to_key(&v, ctx);
            }
            Zval::Resource(r) => {
                // zend_fetch_dimension_address_inner: a resource offset warns
                // and casts to its id instead of erroring.
                self.warn(format!(
                    "Resource ID#{} used as offset, casting to integer ({})",
                    r.id, r.id
                ));
                Key::Int(r.id)
            }
            other => {
                if ctx == DimCtx::Isset {
                    self.type_error(format!(
                        "Cannot access offset of type {} in isset or empty",
                        other.value_name()
                    ));
                } else if ctx == DimCtx::UnsetFinal {
                    // ZEND_UNSET_DIM's own offset (`zend_illegal_array_offset_unset`);
                    // an intermediate path segment goes through
                    // slow_index_convert and reports the access wording
                    self.type_error(format!(
                        "Cannot unset offset of type {} on array",
                        other.value_name()
                    ));
                } else {
                    self.type_error(format!(
                        "Cannot access offset of type {} on array",
                        other.value_name()
                    ));
                }
                return None;
            }
        })
    }

    /// FETCH_DIM_R / FETCH_DIM_IS on a value.
    pub fn fetch_dim_read(&mut self, c: &Zval, d: &Zval, is: bool) -> Zval {
        match c {
            Zval::Arr(a) => {
                // Plain string offsets cannot call an error handler during
                // key conversion. Borrow the string for the successful lookup.
                if let Zval::Str(name) = d {
                    let index = crate::array::numeric_key(name);
                    let hit = match index {
                        Some(index) => a.query_int(index, Zval::deref),
                        None => a.query_str(name, Zval::deref),
                    };
                    if let Some(value) = hit {
                        return value;
                    }
                    if !is {
                        let key = match index {
                            Some(index) => crate::array::Key::Int(index),
                            None => crate::array::Key::Str(name.clone()),
                        };
                        self.undefined_key(&key);
                    }
                    return Zval::Null;
                }
                let k = match self.dim_key_guarded(
                    a,
                    d,
                    if is { DimCtx::ReadIs } else { DimCtx::Read },
                ) {
                    Some(k) => Some(k),
                    // a thrown exception leaves the result unset
                    None if self.exception.is_some() => return Zval::Undef,
                    // the modifier destroyed the table: Zend's slow path
                    // returns the uninitialized slot, i.e. a silent miss
                    None => None,
                };
                let hit = k.as_ref().and_then(|k| a.query(k, Zval::deref));
                match hit {
                    Some(v) => v,
                    None => {
                        if !is && let Some(k) = &k {
                            self.undefined_key(k);
                        }
                        Zval::Null
                    }
                }
            }
            Zval::Str(s) => self.fetch_string_offset(s, d, is),
            Zval::Obj(o) => {
                let o = o.clone();
                self.array_access_get(&o, d, is)
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.fetch_dim_read(&v, d, is)
            }
            other => {
                if !is {
                    let t = match other {
                        Zval::Undef | Zval::Null => "null".to_string(),
                        v => v.value_name(),
                    };
                    self.warn(format!("Trying to access array offset on {t}"));
                }
                Zval::Null
            }
        }
    }

    pub(crate) fn undefined_key(&mut self, k: &crate::array::Key) {
        match k {
            crate::array::Key::Int(i) => self.warn(format!("Undefined array key {i}")),
            crate::array::Key::Str(s) => {
                let mut m = b"Undefined array key \"".to_vec();
                m.extend_from_slice(s);
                m.push(b'"');
                let (f, l) = self.current_location();
                self.error_at_bytes(E::WARNING, &m, f, l);
            }
        }
    }

    /// String offset read (`zend_fetch_dimension_str`).
    fn fetch_string_offset(&mut self, s: &ZStr, d: &Zval, is: bool) -> Zval {
        let off = match self.string_offset(d, is, false) {
            Some(o) => o,
            None => return if is { Zval::Null } else { Zval::Undef },
        };
        let len = s.len() as i64;
        let real = if off < 0 { len + off } else { off };
        if real < 0 || real >= len {
            if !is {
                self.warn(format!("Uninitialized string offset {off}"));
                return Zval::empty_str();
            }
            return Zval::Null;
        }
        Zval::Str(ZStr::one_byte(s[real as usize]))
    }

    /// Convert a string offset (`zend_check_dimension_interned/str offset`).
    /// None on error (exception thrown, or IS mode non-numeric).
    pub(crate) fn string_offset(&mut self, d: &Zval, is: bool, write: bool) -> Option<i64> {
        match d {
            Zval::Long(l) => Some(*l),
            Zval::Str(st) => {
                if let Some(info) = super::ops::is_numeric_str(st, true) {
                    if let super::ops::Num::Long(l) = info.num {
                        // trailing data warns in every mode but BP_VAR_UNSET
                        if info.trailing {
                            let mut m = b"Illegal string offset \"".to_vec();
                            m.extend_from_slice(st);
                            m.push(b'"');
                            let (f, line) = self.current_location();
                            self.error_at_bytes(E::WARNING, &m, f, line);
                        }
                        return Some(l);
                    }
                }
                if is {
                    return None;
                }
                self.type_error(format!(
                    "Cannot access offset of type {} on string",
                    d.value_name()
                ));
                None
            }
            Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Double(_) => {
                if is {
                    return match d {
                        Zval::Double(f) => Some(*f as i64),
                        Zval::Bool(b) => Some(*b as i64),
                        _ => Some(0),
                    };
                }
                let _ = write;
                self.warn("String offset cast occurred");
                Some(match d {
                    Zval::Double(f) => super::ops::dval_to_lval_silent(*f),
                    Zval::Bool(b) => *b as i64,
                    _ => 0,
                })
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.string_offset(&v, is, write)
            }
            other => {
                // `zend_fetch_dimension_address_read` reports an illegal
                // offset type even in BP_VAR_IS (`??` and nested fetches)
                self.type_error(format!(
                    "Cannot access offset of type {} on string",
                    other.value_name()
                ));
                None
            }
        }
    }

    /// isset()/empty() on a dimension.
    pub fn isset_dim(&mut self, c: &Zval, d: &Zval, empty: bool) -> bool {
        match c {
            Zval::Arr(a) => {
                // `zend_fetch_dimension_address_inner` under BP_VAR_IS still
                // runs `slow_index_convert`, so its diagnostics fire
                let k = match d {
                    Zval::Arr(_) | Zval::Obj(_) => {
                        self.type_error(format!(
                            "Cannot access offset of type {} in isset or empty",
                            d.value_name()
                        ));
                        return false;
                    }
                    _ => match self.dim_key_guarded(a, d, DimCtx::Isset) {
                        Some(k) => k,
                        // nothing can be there: `isset` is false, `empty` true
                        None => return empty,
                    },
                };
                a.query(&k, |v| {
                    if empty {
                        !super::ops::truthy(v)
                    } else {
                        !v.deref().is_null()
                    }
                })
                .unwrap_or(empty)
            }
            Zval::Str(s) => {
                let off = match d {
                    Zval::Long(l) => Some(*l),
                    Zval::Str(st) => match super::ops::is_numeric_str(st, false) {
                        Some(super::ops::NumInfo {
                            num: super::ops::Num::Long(l),
                            ..
                        }) => Some(l),
                        _ => None,
                    },
                    // `zval_get_long_ex(..., is_strict: true)` deprecates a
                    // fractional float. `isset($str[-1.1])` still sees index -1
                    Zval::Double(f) => Some(self.dval_to_lval_safe(*f)),
                    Zval::Bool(b) => Some(*b as i64),
                    Zval::Null | Zval::Undef => Some(0),
                    _ => None,
                };
                let Some(off) = off else { return empty };
                let len = s.len() as i64;
                let real = if off < 0 { len + off } else { off };
                if real < 0 || real >= len {
                    return empty;
                }
                if empty {
                    s[real as usize] == b'0'
                } else {
                    true
                }
            }
            Zval::Obj(o) => {
                let o = o.clone();
                // `zend_std_has_dimension` errors for a non-ArrayAccess class
                // instead of treating the element as missing
                let r = self.array_access_isset(&o, d, empty);
                if self.exception.is_some() {
                    return false;
                }
                r
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.isset_dim(&v, d, empty)
            }
            _ => empty,
        }
    }
}

/// `smart_str_append_zval` for a match subject. Returns false when the
/// value has no printed form (arrays, resources, non-enum objects).
fn match_value_text(vm: &Vm, s: &mut Vec<u8>, v: &Zval, max_len: usize) -> bool {
    match v {
        Zval::Undef
        | Zval::Null
        | Zval::Bool(_)
        | Zval::Long(_)
        | Zval::Double(_)
        | Zval::Str(_) => {
            super::errors::append_scalar(vm, s, v, max_len);
            true
        }
        Zval::Obj(o) if o.ce().is_enum() => {
            s.extend_from_slice(o.class_name().c_str().as_bytes());
            s.extend_from_slice(b"::");
            s.extend_from_slice(crate::builtins::enums::case_name(o).as_bytes());
            true
        }
        _ => false,
    }
}

impl super::ops::NumInfo {}

/// ZEND_TYPE_CHECK rejects closed resources for the resource-only predicate.
/// Our Tmp represents both Zend TMP and VAR; reference-producing operations
/// (e.g. a by-reference return) retain their VAR semantics in that slot.
fn type_check(value: &Zval, mask: u32) -> bool {
    match value {
        Zval::Ref(r) => type_check(&r.borrow(), mask),
        Zval::Resource(r) => {
            mask & crate::types::mask::RESOURCE != 0
                && (mask != crate::types::mask::RESOURCE || !r.is_closed())
        }
        value => crate::types::TypeDecl::simple(mask).accepts_scalar(value.ty()),
    }
}

fn array_count(value: &Zval) -> Option<i64> {
    match value {
        Zval::Arr(a) => Some(a.len() as i64),
        Zval::Ref(r) => array_count(&r.borrow()),
        _ => None,
    }
}

/// ZEND_COUNT has no internal-function argument frame. Transfer the receiver
/// handle to Countable::count(); the opcode retains any TMP/VAR separately.
/// The normal count() builtin keeps its own argument/frame lifetime policy.
fn count_value(vm: &mut Vm, value: Zval, name: &str) -> Option<i64> {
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
