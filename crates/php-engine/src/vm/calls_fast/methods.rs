//! Adjacent constructors, instance methods, reflection queries and static calls.

use super::{
    ClassId, ConstructorArgs, FuncBody, FuncRef, FusedCallee, Op, OpArray, Opcode, Operand, Vm,
    ZObj, Zval, acc, accepts_plain_object, accepts_plain_value_cached, plain_operands,
};
use crate::class::cflags;
use crate::opcode::METHOD_NAME_LOWERCASE;

impl Vm<'_> {
    /// Promoted and explicit assignments share the same bytecode. Prove
    /// the whole body before writing anything, including the source CV of
    /// each assignment. A cold property cache runs the original handlers.
    pub(in crate::vm) fn init_constructor_properties(
        &self,
        fi: usize,
        ctor: &FuncRef,
        oa: &OpArray,
        receiver: &ZObj,
        args: ConstructorArgs<'_>,
    ) -> Option<()> {
        let n = match args {
            ConstructorArgs::Sends(sends) => sends.len(),
            ConstructorArgs::Prepared(values) => values.len(),
        };
        let (ret, body) = oa.ops.split_last()?;
        let (receives, assignments) = body.split_at_checked(n)?;
        let (assignments, remainder) = assignments.as_chunks::<2>();
        if n != ctor.params.len()
            || n > crate::opcode::MAX_ADJACENT_ARGS as usize
            || assignments.len() > n
            || !remainder.is_empty()
            || ret.code != Opcode::Return
            || ret.ext & crate::opcode::IMPLICIT_RETURN == 0
            || ctor.is_variadic()
            || ctor.ret_type.is_some()
            || oa.is_generator
            || receiver.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0
        {
            return None;
        }
        self.check_leaf_frame(fi, ctor, Operand::Unused)?;
        if n == 0 {
            return Some(());
        }
        let caller = &self.frames[fi];
        let mut values = [&Zval::Undef; crate::opcode::MAX_ADJACENT_ARGS as usize];
        let values = &mut values[..n];
        for (i, param) in ctor.params.iter().enumerate() {
            let recv = &receives[i];
            if param.by_ref || recv.code != Opcode::Recv || recv.result != Operand::Cv(i as u32) {
                return None;
            }
            let value = match args {
                ConstructorArgs::Prepared(args) => &args[i],
                ConstructorArgs::Sends(sends) => match sends[i].op1 {
                    Operand::Cv(cv) => &caller.slots[cv as usize],
                    Operand::Const(index) => &caller.oa()?.literals[index as usize],
                    _ => return None,
                },
            };
            if matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
                || param.ty.as_ref().is_some_and(|ty| {
                    !accepts_plain_value_cached(ty, value, oa.param_ce_cache.get(i))
                })
            {
                return None;
            }
            values[i] = value;
        }
        let mut writes = [(0, &Zval::Undef); crate::opcode::MAX_ADJACENT_ARGS as usize];
        let writes = &mut writes[..assignments.len()];
        let mut props = receiver.props.borrow_mut();
        for (i, [assign, data]) in assignments.iter().enumerate() {
            let Operand::Cv(cv) = data.op1 else {
                return None;
            };
            let value = *values.get(cv as usize)?;
            if assign.code != Opcode::AssignObj
                || !assign.op1.is_unused()
                || !matches!(assign.op2, Operand::Const(_))
                || !assign.result.is_unused()
                || assign.ext != 0
                || assign.jmp == 0
                || data.code != Opcode::OpData
            {
                return None;
            }
            // Only the ordinary writer can populate this class/scope pair.
            // It excludes readonly, hooked and inaccessible destinations.
            let (slot, accepted) =
                oa.property_cache
                    .get_write(assign.jmp, receiver.ce().id, ctor.scope)?;
            if receiver.slot_flag(slot) != 0
                || !accepted.accepts(value)
                || !crate::vm::execute::can_release_slot(&props[slot])
                || writes[..i].iter().any(|&(prev, _)| prev == slot)
            {
                return None;
            }
            writes[i] = (slot, value);
        }
        for &(slot, value) in writes.iter() {
            props[slot] = value.clone();
        }
        drop(props);
        // Prepared arguments retire normally. Adjacent sends borrowed their
        // CVs, so mirror the missing argument releases in parameter order.
        if matches!(args, ConstructorArgs::Sends(_)) {
            for &value in values.iter() {
                if let Zval::Obj(o) = value
                    && o.gc_idx.get() == 0
                {
                    o.note_possible_root();
                }
            }
        }
        Some(())
    }

    #[inline(always)]
    pub(crate) fn try_direct_fused_method_call(
        &mut self,
        fi: usize,
        cursor: &mut crate::vm::execute::DispatchCursor<'_>,
    ) -> bool {
        cursor.try_adjacent_call(cursor.op.jmp, |ip, site| self.try_method_at(fi, ip, site))
    }

    pub(super) fn try_method_at(&mut self, fi: usize, ip: usize, site: &[Op]) -> bool {
        let [op, sends @ .., call] = site else {
            unreachable!()
        };
        let end = ip + site.len() - 1;
        if !self.can_enter_direct_call() {
            return false;
        }
        let nargs = sends.len();
        let frame = &self.frames[fi];
        let Some(recv_ref) = frame.method_receiver(op.op1) else {
            return false;
        };
        let ce = recv_ref.ce();
        if ce.has_internal_handlers {
            return self.try_reflection_method(fi, end, site);
        }
        let cache_slot = op.ext & !METHOD_NAME_LOWERCASE;
        let caller_oa = frame.oa().unwrap();
        let caller_scope = frame.scope();
        let Some(index) = caller_oa
            .method_cache
            .get_scoped(cache_slot, ce.id, caller_scope)
        else {
            return false;
        };
        let Some((_, func)) = ce.methods.get_index(index) else {
            return false;
        };
        let FuncBody::User(callee_oa) = &func.body else {
            return false;
        };
        if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD | acc::VARIADIC) != 0
            || !callee_oa.auto_globals.is_empty()
            || nargs > func.params.len()
        {
            return false;
        }
        let mut nonempty_ip = 0;
        let result = 'leaf: {
            if let Some(const_val) = callee_oa.constant_return() {
                if nargs != 0
                    || matches!(op.op1, Operand::Tmp(_))
                    || !self.can_omit_prefix_frame()
                    || func.returns_ref()
                    || func.hook.is_some()
                    || func.flags & acc::CTOR != 0
                {
                    // A temporary receiver must retire at a real RETURN.
                    break 'leaf None;
                }
                break 'leaf Some(const_val.clone());
            }
            // Ordinary methods do not need the temporary receiver checks or
            // the argument and return guards of a frameless leaf.
            let plan = callee_oa.leaf_plan();
            if matches!(plan, crate::opcode::LeafPlan::None) {
                break 'leaf None;
            }
            let recv_is_safe_tmp = match op.op1 {
                Operand::Tmp(_) => {
                    ce.magic.dtor.is_none()
                        && recv_ref.flags() & crate::object::oflags::NATIVE_DTOR == 0
                }
                _ => true,
            };
            if !recv_is_safe_tmp || func.returns_ref() {
                break 'leaf None;
            }
            if plan.accepts_value_args(nargs)
                && (ce.is_final() || func.flags & (acc::FINAL | acc::PRIVATE) != 0)
                && let Some(value) = self.try_value_leaf(fi, func, sends, call.result)
            {
                break 'leaf Some(value);
            }
            // Use the same type checks as RECV and VERIFY_RETURN_TYPE.
            // A failed check leaves every operand available for normal dispatch.
            // adjacent_call_end admits only ordered positional sends from
            // literals and locals. Read a single argument once, before any
            // property mutation or retirement of a temporary receiver.
            let argument = || {
                let param = func.params.first()?;
                if param.by_ref {
                    return None;
                }
                let value = match sends[0].op1 {
                    Operand::Const(i) => &caller_oa.literals[i as usize],
                    Operand::Cv(i) => match &frame.slots[i as usize] {
                        Zval::Undef | Zval::Ref(_) => return None,
                        v => v,
                    },
                    _ => return None,
                };
                param
                    .ty
                    .as_ref()
                    .is_none_or(|ty| {
                        accepts_plain_value_cached(ty, value, callee_oa.param_ce_cache.first())
                    })
                    .then_some(value)
            };
            let accepts_return = |value: &Zval| {
                func.ret_type.as_ref().is_none_or(|ty| {
                    accepts_plain_value_cached(ty, value, Some(&callee_oa.ret_ce_cache))
                })
            };
            let returns_receiver = || {
                func.ret_type.as_ref().is_none_or(|ty| {
                    // A cached instance call sets called_scope to the actual
                    // receiver. Keep scope-dependent answers out of the cache.
                    if ty.mask & crate::types::mask::STATIC != 0 {
                        return true;
                    }
                    if let [crate::types::TypeClass::Name(name)] = ty.classes.as_slice()
                        && name.eq_ignore_ascii_case(b"self")
                        && let Some(scope) = func.scope
                    {
                        return ce.id == scope || ce.instance_of_id(scope);
                    }
                    accepts_plain_object(ty, ce, Some(&callee_oa.ret_ce_cache))
                })
            };
            match plan {
                crate::opcode::LeafPlan::EmptyPropertyReturn {
                    cache_slot,
                    literal,
                    nonempty_entry,
                } if nargs == 0
                    && !matches!(op.op1, Operand::Tmp(_))
                    && recv_ref.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(slot) = callee_oa.property_cache.get(cache_slot, ce.id, func.scope)
                        && let Zval::Arr(array) = &recv_ref.props.borrow()[slot]
                        && func.params.is_empty()
                        && !func.is_static()
                        && func.flags & acc::CTOR == 0
                        && (ce.is_final() || func.flags & (acc::FINAL | acc::PRIVATE) != 0)
                        && func.ret_type.as_ref().is_none_or(|ty| {
                            ty.is_void()
                                && matches!(callee_oa.literals[literal as usize], Zval::Null)
                        })
                        && self.check_leaf_frame(fi, func, call.result).is_some()
                    {
                        if array.is_empty() {
                            #[cfg(feature = "vm-profile")]
                            crate::vm_profile::count(|c| &c.empty_property_returns);
                            break 'leaf Some(callee_oa.literals[literal as usize].clone());
                        }
                        // The count and comparison have no live result past
                        // the branch. Preserve the real frame for the tail.
                        nonempty_ip = u32::from(nonempty_entry);
                    }
                }
                crate::opcode::LeafPlan::GetThisProp {
                    cache_slot: prop_slot,
                    verify_ret,
                } if nargs == 0
                    && recv_ref.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(slot) = callee_oa.property_cache.get(prop_slot, ce.id, func.scope)
                        && let Some(val) = crate::vm::objects::defined_property(recv_ref, slot)
                        && !val.is_ref()
                        && (!verify_ret || accepts_return(&val))
                    {
                        break 'leaf Some(val);
                    }
                }
                crate::opcode::LeafPlan::GetThisPropIsConst {
                    cache_slot: prop_slot,
                    const_idx,
                    identical,
                    verify_ret,
                } if nargs == 0
                    && recv_ref.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(slot) = callee_oa.property_cache.get(prop_slot, ce.id, func.scope) {
                        let cmp_val = &callee_oa.literals[const_idx as usize];
                        if let Some(same) =
                            crate::vm::objects::strict_property_identity(recv_ref, slot, cmp_val)
                        {
                            let val = Zval::Bool(same == identical);
                            if !verify_ret || accepts_return(&val) {
                                break 'leaf Some(val);
                            }
                        }
                    }
                }
                plan @ (crate::opcode::LeafPlan::IssetThisPropDim {
                    cache_slot: prop_slot,
                    verify_ret,
                }
                | crate::opcode::LeafPlan::GetThisPropDimCoalesce {
                    cache_slot: prop_slot,
                    verify_ret,
                    ..
                }) if nargs == 1
                    && recv_ref.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(key) = argument()
                        && let Some(slot) =
                            callee_oa.property_cache.get(prop_slot, ce.id, func.scope)
                    {
                        let value = {
                            let props = recv_ref.props.borrow();
                            match (&props[slot], plan) {
                                (
                                    Zval::Arr(arr),
                                    crate::opcode::LeafPlan::IssetThisPropDim { .. },
                                ) => crate::vm::execute::query_plain_dimension_isset(arr, key)
                                    .map(Zval::Bool),
                                (
                                    Zval::Arr(arr),
                                    crate::opcode::LeafPlan::GetThisPropDimCoalesce {
                                        default_const_idx,
                                        ..
                                    },
                                ) => crate::vm::execute::query_plain_dimension_get(arr, key).map(
                                    |found| match found {
                                        Some(v) if !v.is_null() => v,
                                        _ => callee_oa.literals[default_const_idx as usize].clone(),
                                    },
                                ),
                                _ => None,
                            }
                        };
                        if let Some(val) = value
                            && (!verify_ret || accepts_return(&val))
                        {
                            break 'leaf Some(val);
                        }
                    }
                }
                crate::opcode::LeafPlan::ReturnThis { verify_ret } if nargs == 0 => {
                    if !verify_ret || returns_receiver() {
                        let val = Zval::Obj(recv_ref.clone());
                        break 'leaf Some(val);
                    }
                }
                crate::opcode::LeafPlan::SetThisProp {
                    write_slot,
                    return_this,
                    verify_ret,
                } if nargs == 1
                    && !matches!(op.op1, Operand::Tmp(_))
                    && recv_ref.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(rhs) = argument()
                        && let Some((slot, accepted)) = callee_oa
                            .property_cache
                            .get_write(write_slot, ce.id, func.scope)
                        && recv_ref.slot_flag(slot) == 0
                        && accepted.accepts(rhs)
                        && (!return_this || !verify_ret || returns_receiver())
                    {
                        let mut props = recv_ref.props.borrow_mut();
                        if crate::vm::execute::can_release_slot(&props[slot]) {
                            props[slot] = rhs.clone();
                            drop(props);
                            // A normal return releases the argument CV before
                            // the receiver. The new property keeps it alive.
                            if let Zval::Obj(value) = rhs
                                && value.gc_idx.get() == 0
                            {
                                value.note_possible_root();
                            }
                            let used = call.ext & crate::compile::stmt::RESULT_UNUSED == 0;
                            let result = if return_this && used {
                                Zval::Obj(recv_ref.clone())
                            } else {
                                Zval::Null
                            };
                            break 'leaf Some(result);
                        }
                    }
                }
                _ => {}
            }
            None
        };
        if let Some(value) = result {
            // Only a local would release an extra receiver handle on return.
            // An implicit $this is borrowed. A temporary owns the actual value.
            match op.op1 {
                Operand::Cv(_) if recv_ref.gc_idx.get() == 0 => recv_ref.note_possible_root(),
                Operand::Tmp(i) => self.frames[fi].slots[i as usize] = Zval::Undef,
                _ => {}
            }
            self.finish_direct_result(fi, end, call, value);
            return true;
        }
        // Omitted arguments are handled by RECV in the callee. An empty
        // SEND list needs no parameter plan, even for reference defaults.
        if nargs != 0 {
            if let Some(plan) = func.adjacent_references(nargs) {
                return self.try_reference_frame(
                    fi,
                    ip,
                    site,
                    crate::vm::FrameFunc::borrowed(func).as_func_ref(),
                    Some(ce.id),
                    plan,
                );
            }
            if !plain_operands(frame, sends) {
                return false;
            }
        }
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            return false;
        }

        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        if nonempty_ip == 0
            && let Some(ret) =
                callee_oa
                    .jit()
                    .try_call_sends(self, fi, func, callee_oa, Some(recv_ref), sends)
        {
            match op.op1 {
                Operand::Cv(_) if recv_ref.gc_idx.get() == 0 => recv_ref.note_possible_root(),
                Operand::Tmp(i) => self.frames[fi].slots[i as usize] = Zval::Undef,
                _ => {}
            }
            self.finish_direct_result(fi, end, call, ret);
            return true;
        }

        // Everything validated: try frameless JIT, else execute zero-Call direct user frame push.
        let method = crate::vm::FrameFunc::borrowed(func);
        let func = method.as_func_ref();
        let scope = func.scope;
        let this = Some(if let Operand::Tmp(i) = op.op1 {
            let slot = &mut self.frames[fi].slots[i as usize];
            let Zval::Obj(object) = std::mem::take(slot) else {
                unreachable!()
            };
            object
        } else {
            recv_ref.clone()
        });

        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        let this = if nonempty_ip == 0 {
            let callee_oa = func.op_array().unwrap();
            match callee_oa.jit().try_call_frameless_sends(
                self,
                fi,
                ip + site.len(),
                func,
                callee_oa,
                scope,
                this,
                op.op1.is_unused(),
                0,
                sends,
            ) {
                crate::jit::FramelessCallOutcome::Returned(ret) => {
                    self.finish_direct_result(fi, end, call, ret);
                    return true;
                }
                crate::jit::FramelessCallOutcome::Unwound => {
                    self.frames[fi].ip = (end + 1) as u32;
                    return true;
                }
                crate::jit::FramelessCallOutcome::Skipped(receiver) => receiver,
            }
        } else {
            this
        };
        self.push_fused_frame::<false>(
            fi,
            ip,
            site,
            FusedCallee {
                func,
                scope,
                called_scope: this.as_ref().map(|o| o.ce().id),
                this,
                closure: None,
            },
        );
        if nonempty_ip != 0 {
            self.frames[fi + 1].ip = nonempty_ip;
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.nonempty_property_resumes);
        }
        true
    }

    /// Only internal reflection queries need argument staging. Keep their
    /// native-data checks and scratch values out of ordinary method calls.
    #[cold]
    #[inline(never)]
    fn try_reflection_method(&mut self, fi: usize, end: usize, site: &[Op]) -> bool {
        let [op, sends @ .., call] = site else {
            unreachable!()
        };
        if sends.len() > 2 || !self.can_omit_prefix_frame() {
            return false;
        }
        let frame = &self.frames[fi];
        let Some(receiver) = frame.method_receiver(op.op1) else {
            return false;
        };
        // Internal handlers never populate the ordinary method cache.
        // Resolve the literal against the native class, leaving overrides
        // and any receiver without reflection data to normal lookup.
        if !receiver.ce().is_internal() || !crate::builtins::reflection::is_reflection(receiver) {
            return false;
        }
        let Operand::Const(id) = op.op2 else {
            return false;
        };
        let Zval::Str(literal) = &frame.oa().unwrap().literals[id as usize] else {
            return false;
        };
        let mut buffer = [0; 64];
        let lower = crate::vm::lowercase_lookup_name(literal, &mut buffer);
        let ce = receiver.ce().clone();
        let Some((name, func)) = ce.methods.get_key_value(lower.as_ref()) else {
            return false;
        };
        if !matches!(func.body, FuncBody::Builtin(_))
            || func.flags
                & (acc::PPP_MASK | acc::STATIC | acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD)
                != acc::PUBLIC
            || !func.accepts_positional_values(sends.len())
            || !self.bundled_function_semantics(func)
        {
            return false;
        }
        let mut values = [Zval::Undef, Zval::Undef];
        for (dst, send) in values.iter_mut().zip(sends) {
            if !matches!(
                send.code,
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
            ) || !send.op2.is_unused()
            {
                return false;
            }
            let value = match send.op1 {
                Operand::Cv(i) | Operand::Tmp(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa().unwrap().literals[i as usize],
                _ => return false,
            };
            // The supported queries only take a string, null or flags.
            // A failed probe must not release a temporary object or array.
            if !matches!(value, Zval::Str(_) | Zval::Long(_) | Zval::Null) {
                return false;
            }
            *dst = value.clone();
        }
        // A nonzero attribute filter can autoload its class even when
        // there are no attributes. Its handler must run in a real frame.
        if sends.len() == 2 && !matches!(values[1], Zval::Long(0)) {
            return false;
        }
        let receiver = receiver.clone();
        let refs = [&values[0], &values[1]];
        let result = crate::builtins::reflection::fast_method(
            self,
            &receiver,
            ce.lcname.as_bytes(),
            name.as_bytes(),
            &refs[..sends.len()],
        );
        let Some(value) = result else {
            receiver.drop_borrow();
            return false;
        };
        if matches!(op.op1, Operand::Cv(_)) {
            drop(receiver);
        } else {
            receiver.drop_borrow();
        }
        for operand in std::iter::once(op).chain(sends) {
            if let Operand::Tmp(i) = operand.op1 {
                self.frames[fi].slots[i as usize] = Zval::Undef;
            }
        }
        self.finish_direct_result(fi, end, call, value);
        true
    }

    #[inline(always)]
    pub(crate) fn try_direct_fused_static_method_call(
        &mut self,
        fi: usize,
        cursor: &mut crate::vm::execute::DispatchCursor<'_>,
        id: ClassId,
        flags: u32,
        func: &FuncRef,
    ) -> bool {
        cursor.try_adjacent_call(cursor.op.class_call_span(), |ip, site| {
            self.try_static_method_at(fi, ip, site, id, flags, func)
        })
    }

    fn try_static_method_at(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        id: ClassId,
        flags: u32,
        func: &FuncRef,
    ) -> bool {
        let [_, sends @ .., call] = site else {
            unreachable!()
        };
        if !self.can_enter_direct_call()
            || !func.is_static()
            || flags & cflags::TRAIT != 0
            || func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || func.is_variadic()
        {
            return false;
        }
        let nargs = sends.len();
        let FuncBody::User(callee_oa) = &func.body else {
            return false;
        };
        if !callee_oa.auto_globals.is_empty() {
            return false;
        }
        if nargs > func.params.len() {
            return false;
        }
        if let Some(const_val) = callee_oa.constant_return()
            && nargs == 0
            && self.can_omit_prefix_frame()
            && !func.returns_ref()
            && func.hook.is_none()
        {
            self.finish_direct_result(fi, ip + site.len() - 1, call, const_val.clone());
            return true;
        }
        let frame = &self.frames[fi];
        if let Some(plan) = func.adjacent_references(nargs) {
            return self.try_reference_frame(fi, ip, site, func, Some(id), plan);
        }
        if !plain_operands(frame, sends) {
            return false;
        }
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            return false;
        }

        // The named static cache selected this exact method. Its successful
        // array test neither consults late static binding nor calls the OR tail.
        let plan = callee_oa.leaf_plan();
        if plan.accepts_value_args(sends.len())
            && (flags & cflags::FINAL != 0
                || func.flags & (acc::FINAL | acc::PRIVATE) != 0
                || (func.scope == Some(id)
                    && matches!(plan, crate::opcode::LeafPlan::ArrayPredicate { .. })))
            && let Some(value) = self.try_value_leaf(fi, func, sends, call.result)
        {
            self.finish_direct_result(fi, ip + site.len() - 1, call, value);
            return true;
        }
        if let crate::opcode::LeafPlan::ArrayKeyLookup { missing } = callee_oa.leaf_plan()
            && (flags & cflags::FINAL != 0 || func.flags & (acc::FINAL | acc::PRIVATE) != 0)
            && let Some(value) = self.array_key_prefix(
                fi,
                func,
                sends,
                missing.map(|i| &callee_oa.literals[i as usize]),
            )
        {
            self.finish_direct_result(fi, ip + site.len() - 1, call, value);
            return true;
        }

        let scope = func.scope;
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        if func.scope == Some(id) {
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
                    self.finish_direct_result(fi, ip + site.len() - 1, call, ret);
                    return true;
                }
                crate::jit::FramelessCallOutcome::Unwound => {
                    self.frames[fi].ip = (ip + site.len()) as u32;
                    return true;
                }
                crate::jit::FramelessCallOutcome::Skipped(_) => {}
            }
        }

        self.push_fused_frame::<false>(
            fi,
            ip,
            site,
            FusedCallee {
                func,
                scope,
                called_scope: Some(id),
                this: None,
                closure: None,
            },
        );
        true
    }
}
