//! Direct calls to functions, dynamic callees and closures.

use super::{
    Frame, FuncBody, FuncRef, FusedCallee, Op, OpArray, Opcode, Operand, Vm, ZArray, Zval, acc,
    fflags, fused_operands, plain_arguments, positional_slots,
};

impl Vm<'_> {
    #[inline(always)]
    pub(crate) fn try_direct_fused_dynamic_call(
        &mut self,
        fi: usize,
        cursor: &mut crate::vm::execute::DispatchCursor<'_>,
    ) -> bool {
        if cursor.op.jmp == 0 {
            return cursor.try_adjacent_call(cursor.op.ext, |ip, site| {
                self.try_closure_with_receiver(fi, ip, site)
            });
        }
        cursor.try_adjacent_call(cursor.op.jmp, |ip, site| {
            self.try_dynamic_call_at(fi, ip, site)
        })
    }

    /// The compiler proved each FETCH_THIS is immediately consumed by a
    /// positional SEND. For a trailing receiver we can copy it directly to
    /// the callee, keeping owning surplus arguments in normal frame storage.
    fn try_closure_with_receiver(&mut self, fi: usize, ip: usize, site: &[Op]) -> bool {
        let [init, prefix @ .., fetch, send, call] = site else {
            return false;
        };
        let (Operand::Cv(index), Opcode::FetchThis, Operand::Tmp(tmp)) =
            (init.op2, fetch.code, fetch.result)
        else {
            return false;
        };
        if send.op1 != fetch.result
            || !self.can_enter_direct_call()
            || !self.can_omit_prefix_frame()
        {
            return false;
        }
        let state = &mut **self;
        let caller = &state.frames[fi];
        let (Zval::Obj(obj), Some(receiver)) = (&caller.slots[index as usize], &caller.this) else {
            return false;
        };
        if !caller.slots[tmp as usize].is_undef() {
            return false;
        }
        let data = obj.extra.borrow();
        let crate::object::Extra::Closure(c) = &*data else {
            return false;
        };
        let func = &c.func;
        let FuncBody::User(oa) = &func.body else {
            return false;
        };
        let nargs = prefix.len() + 1;
        let fixed = func.num_params().min(nargs);
        if c.fake
            || c.extra_named
            || c.magic_name.is_some()
            || !func.is_closure()
            || func.is_variadic()
            || oa.is_generator
            || !oa.auto_globals.is_empty()
            || func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || fixed > oa.num_slots as usize
            || !func.accepts_positional_values(nargs)
            || !plain_arguments(caller, func, prefix)
        {
            return false;
        }
        let mut frame = Frame::new_borrowed(
            func,
            positional_slots(
                caller,
                &prefix[..fixed.min(prefix.len())],
                oa.num_slots as usize,
            ),
            c.scope.as_ref().map(|ce| ce.id),
        );
        frame.set_called_scope(c.called_scope.as_ref().map(|ce| ce.id).or(frame.scope()));
        frame.this = c.this.clone();
        frame.closure = Some(obj.clone());
        frame.ip = func.positional_entry(nargs as u32);
        drop(data);
        if fixed == nargs {
            frame.slots[fixed - 1] = Zval::Obj(receiver.clone());
        } else {
            let args = &mut state.frame_pool.cold_mut(&mut frame.cold).args;
            for arg in &prefix[fixed..] {
                let value = match arg.op1 {
                    Operand::Cv(i) => &caller.slots[i as usize],
                    Operand::Const(i) => &caller.oa().unwrap().literals[i as usize],
                    _ => unreachable!(),
                };
                args.push(value.clone());
            }
            args.push(Zval::Obj(receiver.clone()));
        }
        frame.num_args = nargs as u32;
        frame.flags |= fflags::DYNAMIC;
        if call.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
            frame.flags |= fflags::RESULT_UNUSED;
        }
        frame.ret_op = call.result;
        frame.call_line = call.line;
        self.frames[fi].ip = (ip + site.len()) as u32;
        self.frames.push(frame);
        true
    }

    fn try_dynamic_call_at(&mut self, fi: usize, ip: usize, site: &[Op]) -> bool {
        let [op, sends @ .., _] = site else {
            unreachable!()
        };
        let frame = &self.frames[fi];
        if !self.can_enter_direct_call() {
            return false;
        }
        let (Operand::Cv(i) | Operand::Tmp(i)) = op.op2 else {
            return false;
        };
        let (func, scope, this, called_scope) = match &frame.slots[i as usize] {
            Zval::Str(name) if matches!(op.op2, Operand::Cv(_)) => {
                let Some(oa) = frame.oa() else { return false };
                let Some(func) = self.resolved_frame_func(oa, ip, Some(name)) else {
                    return false;
                };
                (func, None, None, None)
            }
            Zval::Obj(obj) => {
                let extra = obj.extra.borrow();
                let crate::object::Extra::Closure(c) = &*extra else {
                    return false;
                };
                if c.magic_name.is_some() {
                    return false;
                }
                // A real frame retains the closure and releases it on return.
                // Keep that first release after each collection, since it can
                // register a GC root. A temporary may also be the last owner.
                if let [_, call] = site
                    && matches!(op.op2, Operand::Cv(_))
                    && obj.gc_idx.get() != 0
                    && !c.fake
                    && !c.extra_named
                    && c.this.is_none()
                    && c.scope.is_none()
                    && c.called_scope.is_none()
                    && c.func.is_closure()
                    && !c.func.is_variadic()
                    && c.func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) == 0
                    && let Some(oa) = c.func.op_array()
                    && oa.num_slots == 0
                    && oa.auto_globals.is_empty()
                    && let Some(value) = oa.constant_return()
                    && self.can_omit_literal_result(fi, &c.func, call.result)
                {
                    let value = value.clone();
                    drop(extra);
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.literal_closure_hits);
                    self.finish_direct_result(fi, ip + 1, call, value);
                    return true;
                }
                (
                    crate::vm::FrameFunc::borrowed(&c.func),
                    c.scope.as_ref().map(|ce| ce.id),
                    c.this.clone(),
                    c.called_scope.as_ref().map(|ce| ce.id),
                )
            }
            _ => return false,
        };
        let func = func.as_func_ref();
        let FuncBody::User(callee_oa) = &func.body else {
            return false;
        };
        if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || func.is_variadic()
            || !callee_oa.auto_globals.is_empty()
        {
            return false;
        }
        if let [_, call] = site
            && matches!(frame.slots[i as usize], Zval::Str(_))
            && let Some(value) = callee_oa.constant_return()
            && !func.is_closure()
            && self.can_omit_literal_result(fi, func, call.result)
        {
            self.finish_direct_result(fi, ip + 1, call, value.clone());
            return true;
        }
        if !func.accepts_positional_values(sends.len()) {
            return false;
        }
        let Some(extra_scalar) = fused_operands(
            frame,
            func.num_params(),
            sends,
            callee_oa.num_slots as usize,
        ) else {
            return false;
        };
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            return false;
        }

        let called_scope = called_scope.or(scope);
        let caller = &mut self.frames[fi];
        let closure = match &caller.slots[i as usize] {
            Zval::Str(_) => None,
            Zval::Obj(o) if matches!(op.op2, Operand::Cv(_)) => Some(o.clone()),
            Zval::Obj(_) => {
                let Zval::Obj(o) = std::mem::take(&mut caller.slots[i as usize]) else {
                    unreachable!()
                };
                Some(o)
            }
            _ => unreachable!(),
        };

        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        let this = if this.is_some() || called_scope.is_none() || called_scope == scope {
            let closure_ptr = closure.as_ref().map_or(0, |c| c.as_ptr() as usize);
            match callee_oa.jit().try_call_frameless_sends(
                self,
                fi,
                ip + site.len(),
                func,
                callee_oa,
                scope,
                this,
                false,
                closure_ptr,
                sends,
            ) {
                crate::jit::FramelessCallOutcome::Returned(ret) => {
                    drop(closure);
                    let end = ip + site.len() - 1;
                    self.finish_direct_result(fi, end, &site[site.len() - 1], ret);
                    return true;
                }
                crate::jit::FramelessCallOutcome::Unwound => {
                    drop(closure);
                    self.frames[fi].ip = (ip + site.len()) as u32;
                    return true;
                }
                crate::jit::FramelessCallOutcome::Skipped(receiver) => receiver,
            }
        } else {
            this
        };
        let callee = FusedCallee {
            func,
            scope,
            called_scope,
            this,
            closure,
        };
        if extra_scalar {
            self.push_fused_frame::<true>(fi, ip, site, callee);
        } else {
            self.push_fused_frame::<false>(fi, ip, site, callee);
        }
        if extra_scalar {
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.fused_extra_arg_calls);
        }
        true
    }

    #[inline(always)]
    pub(crate) fn try_direct_fused_fcall(
        &mut self,
        fi: usize,
        cursor: &mut crate::vm::execute::DispatchCursor<'_>,
    ) -> bool {
        if cursor.op.ext == 4 && cursor.try_adjacent_call(4, |ip, _| self.try_split_first(fi, ip)) {
            return true;
        }
        cursor.try_adjacent_call(cursor.op.jmp, |ip, site| self.try_function_at(fi, ip, site))
    }

    fn try_function_at(&mut self, fi: usize, ip: usize, site: &[Op]) -> bool {
        let [_, sends @ .., call] = site else {
            unreachable!()
        };
        if !self.can_enter_direct_call() {
            return false;
        }
        let Some(resolved) = self.frames[fi]
            .oa()
            .and_then(|oa| self.resolved_frame_func(oa, ip, None))
        else {
            return false;
        };
        let func = resolved.as_func_ref();
        if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0 {
            return false;
        }
        match &func.body {
            FuncBody::User(callee_oa) => {
                if !callee_oa.auto_globals.is_empty() || func.is_variadic() {
                    return false;
                }
                if sends.is_empty()
                    && func.ret_type.is_none()
                    && !func.returns_ref()
                    && matches!(
                        callee_oa.leaf_plan(),
                        crate::opcode::LeafPlan::ScalarArrayReturn { .. }
                    )
                    && let [_, call] = site
                    && self.can_omit_literal_result(fi, func, call.result)
                    && self.elide_scalar_array_dimension_write(fi, ip, call)
                {
                    return true;
                }
                if sends.is_empty()
                    && let Some(value) =
                        self.scalar_array_return_value(fi, func, callee_oa, call.result)
                {
                    self.finish_direct_result(fi, ip + 1, call, value);
                    return true;
                }
                if let [_, call] = site
                    && let Some(value) = callee_oa.constant_return()
                    && !func.is_closure()
                    && self.can_omit_literal_result(fi, func, call.result)
                {
                    self.finish_direct_result(fi, ip + 1, call, value.clone());
                    return true;
                }
                let leaf_plan = callee_oa.leaf_plan();
                let numeric_leaf = matches!(
                    leaf_plan,
                    crate::opcode::LeafPlan::BinaryNumeric { .. }
                        | crate::opcode::LeafPlan::LocalBinaryNumeric { .. }
                        | crate::opcode::LeafPlan::LocalChainNumeric { .. }
                        | crate::opcode::LeafPlan::NumericChain { .. }
                        | crate::opcode::LeafPlan::ComposedChainNumeric { .. }
                );
                if numeric_leaf
                    && leaf_plan.accepts_value_args(sends.len())
                    && let Some(value) = self.try_value_leaf(fi, func, sends, call.result)
                {
                    self.finish_direct_result(fi, ip + site.len() - 1, call, value);
                    return true;
                }
                // Validate sends once for both the leaf and frame paths.
                // An ineligible reference must go back to ordinary SEND.
                // A single surplus scalar is kept in the frame tail. It is
                // an actual argument (and must remain visible to
                // func_get_args/backtrace), but must not occupy a CV/local.
                if let Some(plan) = func.adjacent_references(sends.len()) {
                    return self.try_reference_frame(fi, ip, site, func, None, plan);
                }
                let frame = &self.frames[fi];
                let Some(extra_scalar) = fused_operands(
                    frame,
                    func.num_params(),
                    sends,
                    callee_oa.num_slots as usize,
                ) else {
                    // Ordinary SEND can dereference a CV for a value-only
                    // signature and still enter the callee without a frame.
                    return false;
                };
                if !numeric_leaf
                    && leaf_plan.accepts_value_args(sends.len())
                    && let Some(value) = self.try_value_leaf(fi, func, sends, call.result)
                {
                    self.finish_direct_result(fi, ip + site.len() - 1, call, value);
                    return true;
                }
                if let crate::opcode::LeafPlan::ArrayKeyLookup { missing } = callee_oa.leaf_plan()
                    && let Some(value) = self.array_key_prefix(
                        fi,
                        func,
                        sends,
                        missing.map(|i| &callee_oa.literals[i as usize]),
                    )
                {
                    let end = ip + site.len() - 1;
                    self.finish_direct_result(fi, end, &site[site.len() - 1], value);
                    return true;
                }
                if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
                    return false;
                }
                let scope = func.scope;
                #[cfg(all(
                    not(target_os = "wasi"),
                    any(target_arch = "aarch64", target_arch = "x86_64")
                ))]
                if !extra_scalar {
                    if let Some(ret) = callee_oa
                        .jit()
                        .try_call_sends(self, fi, func, callee_oa, None, sends)
                    {
                        let end = ip + site.len() - 1;
                        self.finish_direct_result(fi, end, &site[site.len() - 1], ret);
                        return true;
                    }
                    match callee_oa.jit().try_call_frameless_sends(
                        self,
                        fi,
                        ip + site.len(),
                        func,
                        callee_oa,
                        scope,
                        None,
                        false,
                        0,
                        sends,
                    ) {
                        crate::jit::FramelessCallOutcome::Returned(ret) => {
                            let end = ip + site.len() - 1;
                            self.finish_direct_result(fi, end, &site[site.len() - 1], ret);
                            return true;
                        }
                        crate::jit::FramelessCallOutcome::Unwound => {
                            self.frames[fi].ip = (ip + site.len()) as u32;
                            return true;
                        }
                        crate::jit::FramelessCallOutcome::Skipped(_) => {}
                    }
                }
                let called_scope = scope;
                let callee = FusedCallee {
                    func,
                    scope,
                    called_scope,
                    this: None,
                    closure: None,
                };
                if extra_scalar {
                    self.push_fused_frame::<true>(fi, ip, site, callee);
                } else {
                    self.push_fused_frame::<false>(fi, ip, site, callee);
                }
                if extra_scalar {
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.fused_extra_arg_calls);
                }
                true
            }
            FuncBody::Builtin(_) => {
                self.try_direct_fused_builtin(fi, ip, site, resolved.to_func_ref())
            }
            FuncBody::Native(_) | FuncBody::None => false,
        }
    }

    #[inline]
    fn scalar_array_return_value(
        &self,
        fi: usize,
        func: &FuncRef,
        callee_oa: &OpArray,
        result: Operand,
    ) -> Option<Zval> {
        if func.is_closure()
            || func.returns_ref()
            || !func.params.is_empty()
            || func.ret_type.is_some()
            || callee_oa.num_slots != 0
            || callee_oa.is_generator
            || !self.can_omit_literal_result(fi, func, result)
        {
            return None;
        }
        let Op {
            code: Opcode::Return,
            op1: Operand::Const(index),
            ..
        } = callee_oa.ops.first()?
        else {
            return None;
        };
        let Zval::Arr(array) = callee_oa.literals.get(*index as usize)? else {
            return None;
        };
        if array.len() != 1 {
            return None;
        }
        let value = array.get_int(0)?;
        if !matches!(
            &*value,
            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
        ) {
            return None;
        }
        Some(Zval::arr(ZArray::from_list(vec![value.to_value()])))
    }

    #[inline]
    fn elide_scalar_array_dimension_write(&mut self, fi: usize, ip: usize, call: &Op) -> bool {
        let caller = self.frames[fi].oa().unwrap();
        let Some(dim) = caller.ops.get(ip + 2) else {
            return false;
        };
        let Some(data) = caller.ops.get(ip + 3) else {
            return false;
        };
        let key_zero = matches!(
            dim.op2,
            Operand::Const(index)
                if matches!(caller.literals.get(index as usize), Some(Zval::Long(0)))
        );
        if dim.code != Opcode::AssignDim
            || dim.op1 != call.result
            || !key_zero
            || !dim.result.is_unused()
            || data.code != Opcode::OpData
        {
            return false;
        }
        let value = match data.op1 {
            Operand::Cv(i) => self.frames[fi].slots.get(i as usize),
            Operand::Const(i) => caller.literals.get(i as usize),
            _ => None,
        };
        if !value.is_some_and(|value| {
            !value.is_undef() && crate::vm::execute::slot_is_safe_overwrite(value)
        }) {
            return false;
        }
        let Operand::Tmp(result) = call.result else {
            return false;
        };
        self.frames[fi].slots[result as usize] = Zval::Undef;
        self.frames[fi].ip = (ip + 4) as u32;
        true
    }
}
