//! Fast-path and fused direct call dispatch (`try_direct_fused_*`,
//! `eval_fast_fused_builtin`, `prepared_builtin_result`).

#![forbid(unsafe_code)]

use std::rc::Rc;

use super::calls::{MAX_FRAMES, accepts_plain_object, accepts_plain_value_cached};
use super::{Call, Frame, Vm, fflags};
use crate::array::{ArrayHandle, Key, ZArray};
use crate::builtins::string::{explode_value, substr_value};
use crate::class::ClassEntry;
use crate::func::{FastBuiltin, FuncBody, FuncRef, acc};
use crate::object::ZObj;
use crate::opcode::{METHOD_NAME_LOWERCASE, Op, Opcode, Operand};
use crate::zval::{ZStr, Zval};

impl super::execute::DispatchCursor<'_> {
    /// Only commit the call and its sends once the handler succeeds.
    /// A miss resumes at INIT with all operands and the timer intact.
    #[inline(always)]
    pub(super) fn try_adjacent_call(
        &mut self,
        span: u32,
        run: impl FnOnce(usize, &[Op]) -> bool,
    ) -> bool {
        if !self.can_fuse || span == 0 || self.timeout_countdown <= span {
            return false;
        }
        let end = self.ip + span as usize;
        if !run(self.ip, &self.ops[self.ip..=end]) {
            return false;
        }
        self.timeout_countdown -= span;
        self.ip = end;
        self.op = &self.ops[end];
        true
    }
}

/// Flat captures and offset pairs can be released without entering PHP.
/// Stop at the first non-scalar child of a pair, including references.
fn can_replace_matches(value: &Zval) -> bool {
    use super::execute::{can_release_slot, slot_is_safe_overwrite};

    let Zval::Arr(array) = value else {
        return can_release_slot(value);
    };
    ArrayHandle::strong_count(array) > 1
        || array
            .try_for_each_entry(|_, entry| match entry {
                Zval::Arr(pair) => pair.try_for_each_entry(|_, item| {
                    slot_is_safe_overwrite(item).then_some(()).ok_or(())
                }),
                _ => slot_is_safe_overwrite(entry).then_some(()).ok_or(()),
            })
            .is_ok()
}

/// A validated user call whose adjacent SENDs can fill the callee's
/// parameter slots directly. No pending Call owns these operands.
struct FusedCallee {
    func: FuncRef,
    oa: super::OpArrayRef,
    scope: Option<Rc<ClassEntry>>,
    called_scope: Option<Rc<ClassEntry>>,
    this: Option<ZObj>,
    closure: Option<ZObj>,
}

/// `adjacent_call_end` has proved the send kinds, positions and absence
/// of argument expressions. Only the resolved signature and live locals
/// can still require ordinary SEND processing.
#[inline(always)]
pub(super) fn plain_arguments(frame: &Frame, func: &FuncRef, sends: &[Op]) -> bool {
    if !func.accepts_positional_values(sends.len()) {
        return false;
    }
    for send in sends {
        match send.op1 {
            Operand::Cv(i) if !matches!(frame.slots[i as usize], Zval::Undef | Zval::Ref(_)) => {}
            Operand::Const(_) => {}
            _ => return false,
        }
    }
    true
}

/// A frame is fresh and each destination is visited exactly once. Discard
/// only the initial Undef, never a previously installed PHP value.
#[inline(always)]
pub(super) fn positional_slots(
    caller: &Frame,
    sends: &[Op],
    count: usize,
) -> crate::value_buffer::ValueBuffer {
    let mut slots = crate::value_buffer::ValueBuffer::undef(count);
    if sends.is_empty() {
        return slots;
    }
    let literals = &caller.oa.as_ref().unwrap().literals;
    for (dst, send) in slots[..sends.len()].iter_mut().zip(sends) {
        let value = match send.op1 {
            Operand::Cv(i) => &caller.slots[i as usize],
            Operand::Const(i) => &literals[i as usize],
            _ => unreachable!(),
        };
        debug_assert!(dst.is_undef());
        std::mem::forget(std::mem::replace(dst, value.clone()));
    }
    slots
}

#[inline]
fn fast_substr_compare(
    main: &[u8],
    str2: &[u8],
    offset: i64,
    length: Option<i64>,
    case_insensitive: bool,
) -> Option<Zval> {
    let main_len = main.len();
    let start = if offset < 0 {
        main_len.saturating_add_signed(offset as isize)
    } else {
        let s = offset as usize;
        if s > main_len {
            return None; // ValueError in PHP 8
        }
        s
    };
    let rem = main_len - start;
    let cmp_len = match length {
        None => rem.max(str2.len()),
        Some(l) if l < 0 => return None, // ValueError in PHP 8
        Some(l) => l as usize,
    };
    let a = &main[start..start + rem.min(cmp_len)];
    let b = &str2[..str2.len().min(cmp_len)];
    let v = if case_insensitive {
        let mut diff = 0i64;
        for (&x, &y) in a.iter().zip(b.iter()) {
            let d = (x.to_ascii_lowercase() as i64) - (y.to_ascii_lowercase() as i64);
            if d != 0 {
                diff = d;
                break;
            }
        }
        if diff == 0 {
            match a.len().cmp(&b.len()) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }
        } else {
            diff
        }
    } else {
        let mut diff = 0i64;
        for (&x, &y) in a.iter().zip(b.iter()) {
            if x != y {
                diff = (x as i64) - (y as i64);
                break;
            }
        }
        if diff == 0 {
            match a.len().cmp(&b.len()) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }
        } else {
            diff
        }
    };
    Some(Zval::Long(v))
}

impl Vm<'_> {
    #[inline]
    fn finish_direct_result(&mut self, fi: usize, end: usize, call: &Op, value: Zval) {
        self.frames[fi].ip = end as u32 + 1;
        if call.ext & crate::compile::stmt::RESULT_UNUSED == 0 {
            self.set(fi, call.result, value);
        }
    }

    #[inline(always)]
    pub(super) fn can_enter_direct_call(&self) -> bool {
        self.delayed_oom.is_none()
            && self.exception.is_none()
            && !self.exc_handler_call
            && !self.error_handler_call
            && self.safepoint.get() == 0
            && !crate::builtins::pcntl::interrupt_requested()
            && self.frames.len() < MAX_FRAMES
    }

    #[inline(always)]
    pub(crate) fn try_direct_fused_method_call(
        &mut self,
        fi: usize,
        cursor: &mut super::execute::DispatchCursor<'_>,
    ) -> bool {
        cursor.try_adjacent_call(cursor.op.jmp, |ip, site| self.try_method_at(fi, ip, site))
    }

    fn try_method_at(&mut self, fi: usize, ip: usize, site: &[Op]) -> bool {
        let [op, sends @ .., call] = site else {
            unreachable!()
        };
        let end = ip + site.len() - 1;
        if !self.can_enter_direct_call() {
            return false;
        }
        let nargs = sends.len();
        let frame = &self.frames[fi];
        let recv_ref = match op.op1 {
            Operand::Unused => match &frame.this {
                Some(t) => t,
                None => return false,
            },
            Operand::Cv(i) | Operand::Tmp(i) => match &frame.slots[i as usize] {
                Zval::Obj(o) => o,
                _ => return false,
            },
            _ => return false,
        };
        let ce = recv_ref.ce();
        if ce.has_internal_handlers {
            return false;
        }
        let cache_slot = op.ext & !METHOD_NAME_LOWERCASE;
        let caller_oa = frame.oa.as_ref().unwrap();
        let caller_scope = frame.scope.as_ref().map(|s| s.id);
        let Some(index) = caller_oa
            .method_cache
            .get_scoped(cache_slot, ce.id, caller_scope)
        else {
            return false;
        };
        let Some((method_lcname, func)) = ce.methods.get_index(index) else {
            return false;
        };
        if matches!(func.body, FuncBody::Builtin(_))
            && ce.lcname.as_bytes().starts_with(b"reflection")
            && nargs <= 2
            && func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) == 0
            && self.sandbox.is_none()
            && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
        {
            let mut plain_ok = true;
            for send in sends {
                if !matches!(
                    send.code,
                    Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                ) || send.op2 != Operand::Unused
                {
                    plain_ok = false;
                    break;
                }
                match send.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => {
                        if matches!(frame.slots[i as usize], Zval::Undef | Zval::Ref(_)) {
                            plain_ok = false;
                            break;
                        }
                    }
                    Operand::Const(_) => {}
                    _ => {
                        plain_ok = false;
                        break;
                    }
                }
            }
            if plain_ok {
                let obj = recv_ref.clone();
                let ce_lc = ce.lcname.clone();
                let m_lc = method_lcname.clone();
                let mut arg_vals: [Zval; 2] = [Zval::Undef, Zval::Undef];
                let literals = &caller_oa.literals;
                for (k, send) in sends.iter().enumerate() {
                    arg_vals[k] = match send.op1 {
                        Operand::Cv(i) | Operand::Tmp(i) => frame.slots[i as usize].clone(),
                        Operand::Const(i) => literals[i as usize].clone(),
                        _ => unreachable!(),
                    };
                }
                let arg_refs: [&Zval; 2] = [&arg_vals[0], &arg_vals[1]];
                if let Some(val) = crate::builtins::reflection::fast_method(
                    self,
                    &obj,
                    ce_lc.as_bytes(),
                    m_lc.as_bytes(),
                    &arg_refs[..nargs],
                ) {
                    obj.drop_borrow();
                    if let Operand::Tmp(ti) = op.op1 {
                        self.frames[fi].slots[ti as usize] = Zval::Undef;
                    }
                    for send in sends {
                        if let Operand::Tmp(ti) = send.op1 {
                            self.frames[fi].slots[ti as usize] = Zval::Undef;
                        }
                    }
                    self.finish_direct_result(fi, end, call, val);
                    return true;
                }
                obj.drop_borrow();
            }
            return false;
        }
        let FuncBody::User(callee_oa) = &func.body else {
            return false;
        };
        if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || !callee_oa.auto_globals.is_empty()
            || func.is_variadic()
            || nargs > func.params.len()
        {
            return false;
        }
        let result = 'leaf: {
            if let Some(const_val) = callee_oa.constant_return() {
                if nargs != 0 || matches!(op.op1, Operand::Tmp(_)) {
                    return false;
                }
                break 'leaf Some(const_val.clone());
            }
            // Zero-frame execution for compile-time classified trivial leaf methods.
            let recv_is_safe_tmp = match op.op1 {
                Operand::Tmp(_) => {
                    recv_ref.ce().magic.dtor.is_none()
                        && recv_ref.flags() & crate::object::oflags::NATIVE_DTOR == 0
                }
                _ => true,
            };
            if !recv_is_safe_tmp || func.returns_ref() {
                break 'leaf None;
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
            match callee_oa.leaf_plan() {
                crate::opcode::LeafPlan::GetThisProp {
                    cache_slot: prop_slot,
                    verify_ret,
                } if nargs == 0
                    && recv_ref.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(slot) = callee_oa.property_cache.get(prop_slot, ce.id, func.scope)
                        && let Some(val) = super::objects::defined_property(recv_ref, slot)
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
                    && recv_ref.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(slot) = callee_oa.property_cache.get(prop_slot, ce.id, func.scope) {
                        let cmp_val = &callee_oa.literals[const_idx as usize];
                        if let Some(same) =
                            super::objects::strict_property_identity(recv_ref, slot, cmp_val)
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
                    && recv_ref.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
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
                                ) => super::execute::query_plain_dimension_isset(arr, key)
                                    .map(Zval::Bool),
                                (
                                    Zval::Arr(arr),
                                    crate::opcode::LeafPlan::GetThisPropDimCoalesce {
                                        default_const_idx,
                                        ..
                                    },
                                ) => super::execute::query_plain_dimension_get(arr, key).map(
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
                    && recv_ref.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(rhs) = argument()
                        && let Some((slot, accepted)) = callee_oa
                            .property_cache
                            .get_write(write_slot, ce.id, func.scope)
                        && recv_ref.slot_flags.borrow()[slot] == 0
                        && accepted.accepts(rhs)
                        && (!return_this || !verify_ret || returns_receiver())
                    {
                        let mut props = recv_ref.props.borrow_mut();
                        if super::execute::can_release_slot(&props[slot]) {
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
        if !plain_arguments(frame, func, sends) {
            return false;
        }
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            return false;
        }

        // Everything validated: execute zero-Call direct user frame push.
        let func = func.clone();
        let callee_oa = callee_oa.clone();
        let ce_rc = ce.clone();
        let scope = func
            .scope
            .map(|sid| self.resolve_scope_ce(fi, sid, Some(&ce_rc)));
        let this = Some(if let Operand::Tmp(i) = op.op1 {
            let slot = &mut self.frames[fi].slots[i as usize];
            let Zval::Obj(object) = std::mem::take(slot) else {
                unreachable!()
            };
            object
        } else {
            recv_ref.clone()
        });
        self.push_fused_frame(
            fi,
            ip,
            site,
            FusedCallee {
                func,
                oa: callee_oa,
                scope,
                called_scope: Some(ce_rc),
                this,
                closure: None,
            },
        );
        true
    }

    #[inline(always)]
    pub(crate) fn try_direct_fused_static_method_call(
        &mut self,
        fi: usize,
        cursor: &mut super::execute::DispatchCursor<'_>,
        ce: &Rc<ClassEntry>,
        func: &FuncRef,
    ) -> bool {
        cursor.try_adjacent_call(cursor.op.class_call_span(), |ip, site| {
            self.try_static_method_at(fi, ip, site, ce, func)
        })
    }

    fn try_static_method_at(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        ce: &Rc<ClassEntry>,
        func: &FuncRef,
    ) -> bool {
        let [_, sends @ .., call] = site else {
            unreachable!()
        };
        if !self.can_enter_direct_call()
            || !func.is_static()
            || ce.is_trait()
            || func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || func.is_variadic()
        {
            return false;
        }
        let FuncBody::User(callee_oa) = &func.body else {
            return false;
        };
        if !callee_oa.auto_globals.is_empty() {
            return false;
        }
        let nargs = sends.len();
        if nargs > func.params.len() {
            return false;
        }
        if let Some(const_val) = callee_oa.constant_return() {
            if nargs != 0 {
                return false;
            }
            self.finish_direct_result(fi, ip + site.len() - 1, call, const_val.clone());
            return true;
        }
        let frame = &self.frames[fi];
        if !plain_arguments(frame, func, sends) {
            return false;
        }
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            return false;
        }

        let func = func.clone();
        let callee_oa = callee_oa.clone();
        let ce_rc = ce.clone();
        let scope = func
            .scope
            .map(|sid| self.resolve_scope_ce(fi, sid, Some(&ce_rc)));
        self.push_fused_frame(
            fi,
            ip,
            site,
            FusedCallee {
                func,
                oa: callee_oa,
                scope,
                called_scope: Some(ce_rc),
                this: None,
                closure: None,
            },
        );
        true
    }

    #[inline(always)]
    pub(crate) fn try_direct_fused_dynamic_call(
        &mut self,
        fi: usize,
        cursor: &mut super::execute::DispatchCursor<'_>,
    ) -> bool {
        cursor.try_adjacent_call(cursor.op.jmp, |ip, site| {
            self.try_dynamic_call_at(fi, ip, site)
        })
    }

    fn try_dynamic_call_at(&mut self, fi: usize, ip: usize, site: &[Op]) -> bool {
        let [op, sends @ .., _] = site else {
            unreachable!()
        };
        let frame = &self.frames[fi];
        if !self.can_enter_direct_call() {
            return false;
        }
        let nargs = sends.len();
        let (Operand::Cv(i) | Operand::Tmp(i)) = op.op2 else {
            return false;
        };
        let (func, scope, this, called_scope) = match &frame.slots[i as usize] {
            Zval::Str(name) if matches!(op.op2, Operand::Cv(_)) => {
                let Some(oa) = &frame.oa else { return false };
                let Some(func) = oa.cached_dynamic_function(ip, name) else {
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
                (
                    c.func.clone(),
                    c.scope.clone(),
                    c.this.clone(),
                    c.called_scope.clone(),
                )
            }
            _ => return false,
        };
        let FuncBody::User(callee_oa) = &func.body else {
            return false;
        };
        if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || func.is_variadic()
            || !callee_oa.auto_globals.is_empty()
        {
            return false;
        }
        if nargs > func.num_params() {
            return false;
        }
        if callee_oa.constant_return().is_some() {
            return false;
        }
        if !plain_arguments(frame, &func, sends) {
            return false;
        }
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            return false;
        }

        let callee_oa = callee_oa.clone();
        let called_scope = called_scope.or_else(|| scope.clone());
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
        self.push_fused_frame(
            fi,
            ip,
            site,
            FusedCallee {
                func,
                oa: callee_oa,
                scope,
                called_scope,
                this,
                closure,
            },
        );
        true
    }

    #[inline(always)]
    pub(crate) fn try_direct_fused_fcall(
        &mut self,
        fi: usize,
        cursor: &mut super::execute::DispatchCursor<'_>,
    ) -> bool {
        cursor.try_adjacent_call(cursor.op.jmp, |ip, site| self.try_function_at(fi, ip, site))
    }

    /// A property path may be passed by reference or trigger user code.
    /// Only borrow defined scalar values for a confirmed by-value builtin.
    /// On failure the ordinary INIT and all argument reads still run.
    #[inline(never)]
    pub(super) fn try_property_builtin(
        &mut self,
        fi: usize,
        cursor: &mut super::execute::DispatchCursor<'_>,
    ) -> bool {
        cursor.try_adjacent_call(cursor.op.ext, |ip, site| {
            let Some(value) = self.property_builtin_result(fi, ip, site) else {
                return false;
            };
            let end = site.len() - 1;
            self.finish_direct_result(fi, ip + end, &site[end], value);
            true
        })
    }

    fn property_builtin_result(&self, fi: usize, ip: usize, site: &[Op]) -> Option<Zval> {
        if !self.can_enter_direct_call()
            || self.sandbox.is_some()
            || crate::builtins::pcntl::asynchronous_interrupts_enabled()
            || (self.timer.armed() && self.timer.expired())
            || (self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit)
        {
            return None;
        }
        let frame = &self.frames[fi];
        if let Some(cold) = &frame.cold
            && (!matches!(cold.path.base, super::PathBase::None) || !cold.path.segs.is_empty())
        {
            return None;
        }
        let oa = frame.oa.as_ref()?;
        let func = oa.cached_function(ip)?;
        let builtin = func.fast_builtin()?;
        if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || !self.bundled_function_semantics(&func)
        {
            return None;
        }
        let scope = frame.scope.as_ref().map(|ce| ce.id);
        // property_call_span checked the path shapes and positional sends.
        // Keep each borrow alive only until the builtin returns.
        let mut guards = [const { None }; 5];
        let mut args = [&Zval::Undef; 5];
        let mut pos = 1;
        let mut count = 0;
        for (guard, arg) in guards.iter_mut().zip(&mut args) {
            let op = &site[pos];
            *arg = if op.code == Opcode::PathBegin {
                let object =
                    super::objects::property_receiver(frame.this.as_ref(), &frame.slots, op.op1)?;
                let slot =
                    super::objects::path_property_slot(object, scope, oa, &site[pos + 1], false)?;
                pos += 3;
                &guard.insert(object.props.borrow())[slot]
            } else {
                pos += 1;
                match op.op1 {
                    Operand::Cv(i) => &frame.slots[i as usize],
                    Operand::Const(i) => &oa.literals[i as usize],
                    _ => return None,
                }
            };
            if arg.is_undef() || !super::execute::slot_is_safe_overwrite(arg) {
                return None;
            }
            count += 1;
            if pos == site.len() - 1 {
                break;
            }
        }
        if !func.accepts_positional_values(count) {
            return None;
        }
        self.eval_fast_fused_builtin(builtin, &args[..count])
    }

    fn try_function_at(&mut self, fi: usize, ip: usize, site: &[Op]) -> bool {
        let [_, sends @ .., _] = site else {
            unreachable!()
        };
        if !self.can_enter_direct_call() {
            return false;
        }
        let nargs = sends.len();
        let Some(func) = self.frames[fi]
            .oa
            .as_ref()
            .and_then(|oa| oa.cached_function(ip))
        else {
            return false;
        };
        if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0 {
            return false;
        }
        let frame = &self.frames[fi];
        match &func.body {
            FuncBody::User(callee_oa) => {
                if !callee_oa.auto_globals.is_empty()
                    || func.is_variadic()
                    || nargs > func.params.len()
                    || !plain_arguments(frame, &func, sends)
                    || callee_oa.constant_return().is_some()
                {
                    return false;
                }
                if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
                    return false;
                }
                let callee_oa = callee_oa.clone();
                let scope = func.scope.map(crate::class::class_by_id);
                let called_scope = scope.clone();
                self.push_fused_frame(
                    fi,
                    ip,
                    site,
                    FusedCallee {
                        func,
                        oa: callee_oa,
                        scope,
                        called_scope,
                        this: None,
                        closure: None,
                    },
                );
                true
            }
            FuncBody::Builtin(_) => self.try_direct_fused_builtin(fi, ip, site, &func),
            FuncBody::Native(_) | FuncBody::None => false,
        }
    }

    // Keep builtin argument scratch space off the user function call path.
    #[inline(never)]
    fn try_direct_fused_builtin(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        func: &FuncRef,
    ) -> bool {
        let [_, sends @ .., call] = site else {
            unreachable!()
        };
        let end = ip + site.len() - 1;
        let nargs = sends.len();
        // adjacent_call_end checked the argument order and restricted
        // sources to locals and constants. Only SEND_VAR_EX can supply
        // the writable output of this builtin.
        if (3..=5).contains(&nargs)
            && func.fast_builtin() == Some(FastBuiltin::PregMatch)
            && sends[2].code == Opcode::SendVarEx
            && let Operand::Cv(matches_cv) = sends[2].op1
            && self.sandbox.is_none()
            && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
            && self.bundled_function_semantics(func)
            && (!self.timer.armed() || !self.timer.expired())
        {
            let frame = &self.frames[fi];
            let lits = &frame.oa.as_ref().unwrap().literals;
            let resolve_zstr = |opnd: Operand| -> Option<&ZStr> {
                let v = match opnd {
                    Operand::Cv(i) => &frame.slots[i as usize],
                    Operand::Const(i) => &lits[i as usize],
                    _ => return None,
                };
                match v {
                    Zval::Str(s) => Some(s),
                    _ => None,
                }
            };
            let resolve_long = |idx: usize, def: i64| -> Option<i64> {
                if nargs < idx {
                    return Some(def);
                }
                let s = &sends[idx - 1];
                let v = match s.op1 {
                    Operand::Cv(i) => &frame.slots[i as usize],
                    Operand::Const(i) => &lits[i as usize],
                    _ => return None,
                };
                match v {
                    Zval::Long(n) => Some(*n),
                    _ => None,
                }
            };
            // A destructor can inspect or change the output before
            // PCRE fills it. Leave that release to the builtin frame.
            let matches_ok = match &frame.slots[matches_cv as usize] {
                Zval::Ref(r) => !r.has_sources() && can_replace_matches(&r.borrow()),
                value => can_replace_matches(value),
            };
            if matches_ok
                && let Some(pat) = resolve_zstr(sends[0].op1)
                && let Some(subj) = resolve_zstr(sends[1].op1)
                && let Some(flags) = resolve_long(4, 0)
                && let Some(offset) = resolve_long(5, 0)
                && let Some((ret_val, matches_arr)) = crate::builtins::pcre::fast_preg_match_matches(
                    self,
                    pat,
                    subj.as_bytes(),
                    flags,
                    offset,
                )
            {
                let old_m = match &mut self.frames[fi].slots[matches_cv as usize] {
                    Zval::Ref(r) => r.set(Zval::arr(matches_arr)),
                    slot => std::mem::replace(slot, Zval::arr(matches_arr)),
                };
                drop(old_m);
                self.finish_direct_result(fi, end, call, ret_val);
                return true;
            }
        }
        let frame = &self.frames[fi];
        let Some(builtin) = func.fast_builtin() else {
            return false;
        };
        if nargs > 5
            || self.sandbox.is_some()
            || !func.accepts_positional_values(nargs)
            || !self.bundled_function_semantics(func)
            || (self.timer.armed() && self.timer.expired())
        {
            return false;
        }
        let literals = &frame.oa.as_ref().unwrap().literals;
        let mut arg_refs: [&Zval; 5] = [&Zval::Undef; 5];
        for (dst, send) in arg_refs.iter_mut().zip(sends) {
            *dst = match send.op1 {
                Operand::Cv(i) => match &frame.slots[i as usize] {
                    Zval::Undef | Zval::Ref(_) => return false,
                    value => value,
                },
                Operand::Const(i) => &literals[i as usize],
                _ => return false,
            };
        }
        let Some(val) = self.eval_fast_fused_builtin(builtin, &arg_refs[..nargs]) else {
            return false;
        };
        if let Some(val) = self.guard_builtin_oom(val) {
            self.finish_direct_result(fi, end, call, val);
        } else {
            self.finish_direct_result(fi, end, call, Zval::Null);
            self.memory_overflow();
            self.report_oom_now();
        }
        true
    }

    /// Unified post-builtin OOM guard shared across fast fused and prepared
    /// builtin return paths so an allocation overflow is never committed.
    #[inline]
    pub(super) fn guard_builtin_oom(&self, val: Zval) -> Option<Zval> {
        if matches!(
            val,
            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
        ) {
            return Some(val);
        }
        if crate::mem::overflow_pending() {
            drop(val);
            None
        } else {
            Some(val)
        }
    }

    #[inline(never)]
    pub(crate) fn eval_fast_fused_builtin(
        &self,
        builtin: FastBuiltin,
        args: &[&Zval],
    ) -> Option<Zval> {
        match (builtin, args) {
            (FastBuiltin::PregMatch, [Zval::Str(pat), Zval::Str(subj)]) => {
                crate::builtins::pcre::fast_preg_match_2(self, pat, subj.as_bytes())
            }
            (FastBuiltin::Strlen, [Zval::Str(s)]) => Some(Zval::Long(s.len() as i64)),
            (FastBuiltin::StrContains, [Zval::Str(h), Zval::Str(n)]) => {
                let nb = n.as_bytes();
                let found = match nb {
                    [] => true,
                    [b0] => memchr::memchr(*b0, h.as_bytes()).is_some(),
                    _ => memchr::memmem::find(h.as_bytes(), nb).is_some(),
                };
                Some(Zval::Bool(found))
            }
            (FastBuiltin::StrStartsWith, [Zval::Str(h), Zval::Str(n)]) => {
                Some(Zval::Bool(h.as_bytes().starts_with(n.as_bytes())))
            }
            (FastBuiltin::StrEndsWith, [Zval::Str(h), Zval::Str(n)]) => {
                Some(Zval::Bool(h.as_bytes().ends_with(n.as_bytes())))
            }
            (FastBuiltin::Strpos, [Zval::Str(h), Zval::Str(n)]) => {
                let nb = n.as_bytes();
                match nb {
                    [] => Some(Zval::Long(0)),
                    [b0] => match memchr::memchr(*b0, h.as_bytes()) {
                        Some(p) => Some(Zval::Long(p as i64)),
                        None => Some(Zval::Bool(false)),
                    },
                    _ => match memchr::memmem::find(h.as_bytes(), nb) {
                        Some(p) => Some(Zval::Long(p as i64)),
                        None => Some(Zval::Bool(false)),
                    },
                }
            }
            (FastBuiltin::Strpos, [Zval::Str(h), Zval::Str(n), Zval::Long(off)]) => {
                let hb = h.as_bytes();
                let start = if *off < 0 {
                    hb.len().checked_add_signed(*off as isize)?
                } else {
                    let s = *off as usize;
                    if s > hb.len() {
                        return None;
                    }
                    s
                };
                let nb = n.as_bytes();
                match nb {
                    [] => Some(Zval::Long(start as i64)),
                    [b0] => match memchr::memchr(*b0, &hb[start..]) {
                        Some(p) => Some(Zval::Long((start + p) as i64)),
                        None => Some(Zval::Bool(false)),
                    },
                    _ => match memchr::memmem::find(&hb[start..], nb) {
                        Some(p) => Some(Zval::Long((start + p) as i64)),
                        None => Some(Zval::Bool(false)),
                    },
                }
            }
            (
                FastBuiltin::Strspn | FastBuiltin::Strcspn,
                [Zval::Str(s), Zval::Str(mask), rest @ ..],
            ) => {
                let (offset, length) = match rest {
                    [] => (0, None),
                    [Zval::Long(n)] | [Zval::Long(n), Zval::Null] => (*n, None),
                    [Zval::Long(n), Zval::Long(len)] => (*n, Some(*len)),
                    _ => return None,
                };
                let size = crate::builtins::string::byte_span(
                    s.as_bytes(),
                    mask.as_bytes(),
                    offset,
                    length,
                    builtin == FastBuiltin::Strspn,
                );
                Some(Zval::Long(size as i64))
            }
            (FastBuiltin::SubstrCompare, [Zval::Str(h), Zval::Str(n), Zval::Long(off)]) => {
                fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, None, false)
            }
            (
                FastBuiltin::SubstrCompare,
                [Zval::Str(h), Zval::Str(n), Zval::Long(off), Zval::Long(len)],
            ) => fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, Some(*len), false),
            (
                FastBuiltin::SubstrCompare,
                [
                    Zval::Str(h),
                    Zval::Str(n),
                    Zval::Long(off),
                    Zval::Null,
                    Zval::Bool(ci),
                ],
            ) => fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, None, *ci),
            (
                FastBuiltin::SubstrCompare,
                [
                    Zval::Str(h),
                    Zval::Str(n),
                    Zval::Long(off),
                    Zval::Long(len),
                    Zval::Bool(ci),
                ],
            ) => fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, Some(*len), *ci),
            (FastBuiltin::Ord, [Zval::Str(s)]) if s.len() == 1 => {
                Some(Zval::Long(s.as_bytes()[0] as i64))
            }
            (FastBuiltin::Strrpos, [Zval::Str(h), Zval::Str(n)]) => {
                let nb = n.as_bytes();
                let hb = h.as_bytes();
                match nb {
                    [] => Some(Zval::Long(hb.len() as i64)),
                    [b0] => match memchr::memrchr(*b0, hb) {
                        Some(p) => Some(Zval::Long(p as i64)),
                        None => Some(Zval::Bool(false)),
                    },
                    _ => match memchr::memmem::rfind(hb, nb) {
                        Some(p) => Some(Zval::Long(p as i64)),
                        None => Some(Zval::Bool(false)),
                    },
                }
            }
            (FastBuiltin::Substr, [Zval::Str(s), Zval::Long(off)]) => {
                Some(substr_value(s, *off, None))
            }
            (FastBuiltin::Substr, [Zval::Str(s), Zval::Long(off), Zval::Null]) => {
                Some(substr_value(s, *off, None))
            }
            (FastBuiltin::Substr, [Zval::Str(s), Zval::Long(off), Zval::Long(len)]) => {
                Some(substr_value(s, *off, Some(*len)))
            }
            (FastBuiltin::Strtolower, [Zval::Str(s)]) => Some(Zval::Str(s.to_ascii_lowercase())),
            (FastBuiltin::Strtoupper, [Zval::Str(s)]) => Some(Zval::Str(s.ascii_uppercase())),
            (FastBuiltin::HtmlSpecialChars, args) => {
                crate::builtins::html::fast_specialchars(self, args)
            }
            (FastBuiltin::Trim, [Zval::Str(s)]) => {
                let b = s.as_bytes();
                let start = b
                    .iter()
                    .position(|&c| !matches!(c, b' ' | b'\n' | b'\r' | b'\t' | 0x0b | 0))
                    .unwrap_or(b.len());
                let end = b[start..]
                    .iter()
                    .rposition(|&c| !matches!(c, b' ' | b'\n' | b'\r' | b'\t' | 0x0b | 0))
                    .map_or(start, |p| start + p + 1);
                if start == 0 && end == b.len() {
                    Some(Zval::Str(s.clone()))
                } else {
                    Some(Zval::Str(ZStr::from_slice(&b[start..end])))
                }
            }
            (FastBuiltin::Ltrim, [Zval::Str(s)]) => {
                let b = s.as_bytes();
                let start = b
                    .iter()
                    .position(|&c| !matches!(c, b' ' | b'\n' | b'\r' | b'\t' | 0x0b | 0))
                    .unwrap_or(b.len());
                if start == 0 {
                    Some(Zval::Str(s.clone()))
                } else {
                    Some(Zval::Str(ZStr::from_slice(&b[start..])))
                }
            }
            (FastBuiltin::Rtrim, [Zval::Str(s)]) => {
                let b = s.as_bytes();
                let end = b
                    .iter()
                    .rposition(|&c| !matches!(c, b' ' | b'\n' | b'\r' | b'\t' | 0x0b | 0))
                    .map_or(0, |p| p + 1);
                if end == b.len() {
                    Some(Zval::Str(s.clone()))
                } else {
                    Some(Zval::Str(ZStr::from_slice(&b[..end])))
                }
            }
            (FastBuiltin::Count, [Zval::Arr(a)]) | (FastBuiltin::Sizeof, [Zval::Arr(a)]) => {
                Some(Zval::Long(a.len() as i64))
            }
            (FastBuiltin::ArrayKeyExists, [Zval::Long(i), Zval::Arr(a)])
            | (FastBuiltin::KeyExists, [Zval::Long(i), Zval::Arr(a)]) => {
                Some(Zval::Bool(a.contains_key(&Key::Int(*i))))
            }
            (FastBuiltin::ArrayKeyExists, [Zval::Str(s), Zval::Arr(a)])
            | (FastBuiltin::KeyExists, [Zval::Str(s), Zval::Arr(a)]) => {
                Some(Zval::Bool(a.contains_key(&Key::from_zstr(s))))
            }
            (FastBuiltin::ArrayValues, [Zval::Arr(a)]) => {
                Some(crate::builtins::array::array_values_from(a.clone()))
            }
            (FastBuiltin::ArrayKeys, [Zval::Arr(a)]) => {
                let mut out = ZArray::with_capacity(a.len());
                a.for_each_entry(|k, _| match k {
                    Key::Int(i) => {
                        out.push(Zval::Long(*i));
                    }
                    Key::Str(s) => {
                        out.push(Zval::Str(s.clone()));
                    }
                });
                Some(Zval::arr(out))
            }
            (FastBuiltin::ArrayMerge, [Zval::Arr(a), Zval::Arr(b)])
                if !a.is_empty() && !b.is_empty() =>
            {
                let mut out = ZArray::with_capacity(a.len() + b.len());
                a.for_each_entry(|k, v| {
                    let v = crate::array::unref_copy(v);
                    match k {
                        Key::Int(_) => {
                            out.push(v);
                        }
                        Key::Str(_) => out.set(k.clone(), v),
                    }
                });
                b.for_each_entry(|k, v| {
                    let v = crate::array::unref_copy(v);
                    match k {
                        Key::Int(_) => {
                            out.push(v);
                        }
                        Key::Str(_) => out.set(k.clone(), v),
                    }
                });
                Some(Zval::arr(out))
            }
            (FastBuiltin::ArrayKeyFirst, [Zval::Arr(a)]) => {
                let mut first = Zval::Null;
                let _ = a.try_for_each_entry(|k, _| {
                    first = match k {
                        Key::Int(i) => Zval::Long(*i),
                        Key::Str(s) => Zval::Str(s.clone()),
                    };
                    Err(())
                });
                Some(first)
            }
            (FastBuiltin::ArrayKeyLast, [Zval::Arr(a)]) => match a.iter().next_back() {
                Some((k, _)) => match &*k {
                    Key::Int(i) => Some(Zval::Long(*i)),
                    Key::Str(s) => Some(Zval::Str(s.clone())),
                },
                None => Some(Zval::Null),
            },
            (FastBuiltin::InArray, [needle, Zval::Arr(a), Zval::Bool(true)]) => {
                let found = match needle {
                    Zval::Str(ns) => a
                        .try_for_each_entry(|_, v| {
                            if matches!(v.deref(), Zval::Str(vs) if vs.as_bytes() == ns.as_bytes())
                            {
                                Err(())
                            } else {
                                Ok(())
                            }
                        })
                        .is_err(),
                    Zval::Long(nl) => a
                        .try_for_each_entry(|_, v| {
                            if matches!(v.deref(), Zval::Long(vl) if vl == *nl) {
                                Err(())
                            } else {
                                Ok(())
                            }
                        })
                        .is_err(),
                    Zval::Bool(nb) => a
                        .try_for_each_entry(|_, v| {
                            if matches!(v.deref(), Zval::Bool(vb) if vb == *nb) {
                                Err(())
                            } else {
                                Ok(())
                            }
                        })
                        .is_err(),
                    Zval::Null => a
                        .try_for_each_entry(|_, v| {
                            if matches!(v.deref(), Zval::Null) {
                                Err(())
                            } else {
                                Ok(())
                            }
                        })
                        .is_err(),
                    _ => return None,
                };
                Some(Zval::Bool(found))
            }
            (FastBuiltin::Explode, [Zval::Str(sep), Zval::Str(s)]) if !sep.is_empty() => {
                Some(explode_value(sep, s, i64::MAX))
            }
            (FastBuiltin::Explode, [Zval::Str(sep), Zval::Str(s), Zval::Long(limit)])
                if !sep.is_empty() =>
            {
                Some(explode_value(sep, s, *limit))
            }
            (FastBuiltin::Implode, [Zval::Str(glue), Zval::Arr(a)])
            | (FastBuiltin::Join, [Zval::Str(glue), Zval::Arr(a)]) => {
                if a.is_empty() {
                    return Some(Zval::Str(ZStr::empty()));
                }
                let mut out = Vec::new();
                let gb = glue.as_bytes();
                let mut first = true;
                let ok = a
                    .try_for_each_entry(|_, v| {
                        if !first && !gb.is_empty() {
                            out.extend_from_slice(gb);
                        }
                        first = false;
                        match v.deref() {
                            Zval::Str(s) => out.extend_from_slice(s.as_bytes()),
                            Zval::Long(l) => {
                                let mut buf = itoa::Buffer::new();
                                out.extend_from_slice(buf.format(l).as_bytes());
                            }
                            Zval::Null | Zval::Bool(false) => {}
                            Zval::Bool(true) => out.push(b'1'),
                            _ => return Err(()),
                        }
                        Ok(())
                    })
                    .is_ok();
                if !ok {
                    return None;
                }
                Some(Zval::Str(ZStr::from(out)))
            }
            (
                FastBuiltin::StrReplace,
                [Zval::Str(search), Zval::Str(replace), Zval::Str(subject)],
            ) if subject.len() <= 65536 && replace.len() <= 65536 => {
                let sb = search.as_bytes();
                let hb = subject.as_bytes();
                if sb.is_empty() || sb.len() > hb.len() {
                    return Some(Zval::Str(subject.clone()));
                }
                let rb = replace.as_bytes();
                if sb.len() == 1 {
                    let needle = sb[0];
                    if !hb.contains(&needle) {
                        return Some(Zval::Str(subject.clone()));
                    }
                    let mut out = Vec::with_capacity(hb.len());
                    for &b in hb {
                        if b == needle {
                            out.extend_from_slice(rb);
                        } else {
                            out.push(b);
                        }
                    }
                    Some(Zval::Str(ZStr::from(out)))
                } else {
                    let Some(first) = hb.windows(sb.len()).position(|w| w == sb) else {
                        return Some(Zval::Str(subject.clone()));
                    };
                    let mut out = Vec::with_capacity(hb.len());
                    out.extend_from_slice(&hb[..first]);
                    out.extend_from_slice(rb);
                    let mut pos = first + sb.len();
                    while let Some(rel) = hb[pos..].windows(sb.len()).position(|w| w == sb) {
                        out.extend_from_slice(&hb[pos..pos + rel]);
                        out.extend_from_slice(rb);
                        pos += rel + sb.len();
                    }
                    out.extend_from_slice(&hb[pos..]);
                    Some(Zval::Str(ZStr::from(out)))
                }
            }
            (FastBuiltin::FunctionExists, [Zval::Str(s)]) => {
                let raw = s.as_bytes().strip_prefix(b"\\").unwrap_or(s.as_bytes());
                let lc = raw.to_ascii_lowercase();
                Some(Zval::Bool(
                    self.functions.contains_key(lc.as_slice())
                        || self.builtin_fns.contains_key(lc.as_slice()),
                ))
            }
            (FastBuiltin::IsCallable, [Zval::Obj(o)]) if o.ce().magic.invoke.is_some() => {
                Some(Zval::Bool(true))
            }
            (FastBuiltin::GetClass, [Zval::Obj(o)]) => Some(Zval::Str(o.ce().name.clone())),
            (FastBuiltin::ClassExists, [Zval::Str(s)])
            | (FastBuiltin::ClassExists, [Zval::Str(s), Zval::Bool(_)]) => {
                let raw = s.as_bytes().strip_prefix(b"\\").unwrap_or(s.as_bytes());
                let lc = raw.to_ascii_lowercase();
                self.classes.get(lc.as_slice()).map(|ce| {
                    Zval::Bool(
                        ce.flags & (crate::class::cflags::INTERFACE | crate::class::cflags::TRAIT)
                            == 0,
                    )
                })
            }
            (FastBuiltin::InterfaceExists, [Zval::Str(s)])
            | (FastBuiltin::InterfaceExists, [Zval::Str(s), Zval::Bool(_)]) => {
                let raw = s.as_bytes().strip_prefix(b"\\").unwrap_or(s.as_bytes());
                let lc = raw.to_ascii_lowercase();
                self.classes
                    .get(lc.as_slice())
                    .map(|ce| Zval::Bool(ce.flags & crate::class::cflags::INTERFACE != 0))
            }
            (FastBuiltin::MethodExists, [Zval::Obj(o), Zval::Str(m)])
                if !o.ce().has_internal_handlers && o.ce().lcname.as_bytes() != b"closure" =>
            {
                let lc = m.as_bytes().to_ascii_lowercase();
                Some(Zval::Bool(o.ce().methods.contains_key(lc.as_slice())))
            }
            (FastBuiltin::MethodExists, [Zval::Str(c), Zval::Str(m)]) => {
                let raw = c.as_bytes().strip_prefix(b"\\").unwrap_or(c.as_bytes());
                let clc = raw.to_ascii_lowercase();
                if clc.as_slice() == b"closure" {
                    return None;
                }
                if let Some(ce) = self.classes.get(clc.as_slice())
                    && !ce.has_internal_handlers
                {
                    let mlc = m.as_bytes().to_ascii_lowercase();
                    Some(Zval::Bool(ce.methods.get(mlc.as_slice()).is_some_and(
                        |f| f.flags & acc::PRIVATE == 0 || f.scope == Some(ce.id),
                    )))
                } else {
                    None
                }
            }
            (FastBuiltin::Rawurlencode, [Zval::Str(s)]) => {
                let enc = crate::builtins::string::url_encode(s.as_bytes(), true);
                Some(Zval::Str(ZStr::from_slice(&enc)))
            }
            (FastBuiltin::Urlencode, [Zval::Str(s)]) => {
                let enc = crate::builtins::string::url_encode(s.as_bytes(), false);
                Some(Zval::Str(ZStr::from_slice(&enc)))
            }
            (FastBuiltin::ArraySearch, [needle, Zval::Arr(a), Zval::Bool(true)])
                if matches!(
                    needle,
                    Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Str(_) | Zval::Obj(_)
                ) =>
            {
                let mut res = Zval::Bool(false);
                for (k, v) in a.iter() {
                    let elem = v.deref();
                    let eq = match (needle, &elem) {
                        (Zval::Null, Zval::Null) => true,
                        (Zval::Bool(x), Zval::Bool(y)) => x == y,
                        (Zval::Long(x), Zval::Long(y)) => x == y,
                        (Zval::Str(x), Zval::Str(y)) => x == y,
                        (Zval::Obj(x), Zval::Obj(y)) => x.handle() == y.handle(),
                        _ => false,
                    };
                    if eq {
                        res = match &*k {
                            crate::array::Key::Int(i) => Zval::Long(*i),
                            crate::array::Key::Str(s) => Zval::Str(s.clone()),
                        };
                        break;
                    }
                }
                Some(res)
            }
            (FastBuiltin::ArrayFirst, [Zval::Arr(a)]) => {
                Some(a.first().map(|(_, v)| v.deref()).unwrap_or(Zval::Null))
            }
            (FastBuiltin::ArrayLast, [Zval::Arr(a)]) => {
                Some(a.last().map(|(_, v)| v.deref()).unwrap_or(Zval::Null))
            }
            (FastBuiltin::IsA, [Zval::Obj(o), Zval::Str(c)])
            | (FastBuiltin::IsA, [Zval::Obj(o), Zval::Str(c), Zval::Bool(_)]) => {
                let raw = c.as_bytes().strip_prefix(b"\\").unwrap_or(c.as_bytes());
                let lc = raw.to_ascii_lowercase();
                let ok = self
                    .classes
                    .get(lc.as_slice())
                    .is_some_and(|target| o.ce().instance_of(target));
                Some(Zval::Bool(ok))
            }
            (FastBuiltin::IsA, [Zval::Str(obj_c), Zval::Str(c), Zval::Bool(true)]) => {
                let raw_o = obj_c
                    .as_bytes()
                    .strip_prefix(b"\\")
                    .unwrap_or(obj_c.as_bytes());
                let lc_o = raw_o.to_ascii_lowercase();
                let ce = self.classes.get(lc_o.as_slice())?;
                let raw_t = c.as_bytes().strip_prefix(b"\\").unwrap_or(c.as_bytes());
                let lc_t = raw_t.to_ascii_lowercase();
                let ok = self
                    .classes
                    .get(lc_t.as_slice())
                    .is_some_and(|target| ce.instance_of(target));
                Some(Zval::Bool(ok))
            }
            (FastBuiltin::IsSubclassOf, [Zval::Obj(o), Zval::Str(c)])
            | (FastBuiltin::IsSubclassOf, [Zval::Obj(o), Zval::Str(c), Zval::Bool(_)]) => {
                let raw = c.as_bytes().strip_prefix(b"\\").unwrap_or(c.as_bytes());
                let lc = raw.to_ascii_lowercase();
                let ok = self
                    .classes
                    .get(lc.as_slice())
                    .is_some_and(|target| o.ce().id != target.id && o.ce().instance_of(target));
                Some(Zval::Bool(ok))
            }
            (FastBuiltin::IsSubclassOf, [Zval::Str(obj_c), Zval::Str(c), Zval::Bool(true)]) => {
                let raw_o = obj_c
                    .as_bytes()
                    .strip_prefix(b"\\")
                    .unwrap_or(obj_c.as_bytes());
                let lc_o = raw_o.to_ascii_lowercase();
                let ce = self.classes.get(lc_o.as_slice())?;
                let raw_t = c.as_bytes().strip_prefix(b"\\").unwrap_or(c.as_bytes());
                let lc_t = raw_t.to_ascii_lowercase();
                let ok = self
                    .classes
                    .get(lc_t.as_slice())
                    .is_some_and(|target| ce.id != target.id && ce.instance_of(target));
                Some(Zval::Bool(ok))
            }
            (FastBuiltin::Trim, [Zval::Str(s), Zval::Str(chars)]) => {
                let cb = chars.as_bytes();
                if cb.contains(&b'.') {
                    return None; // range syntax like "a..z"
                }
                let b = s.as_bytes();
                let start = b.iter().position(|c| !cb.contains(c)).unwrap_or(b.len());
                let end = b[start..]
                    .iter()
                    .rposition(|c| !cb.contains(c))
                    .map_or(start, |p| start + p + 1);
                if start == 0 && end == b.len() {
                    Some(Zval::Str(s.clone()))
                } else {
                    Some(Zval::Str(ZStr::from_slice(&b[start..end])))
                }
            }
            (FastBuiltin::Ltrim, [Zval::Str(s), Zval::Str(chars)]) => {
                let cb = chars.as_bytes();
                if cb.contains(&b'.') {
                    return None;
                }
                let b = s.as_bytes();
                let start = b.iter().position(|c| !cb.contains(c)).unwrap_or(b.len());
                if start == 0 {
                    Some(Zval::Str(s.clone()))
                } else {
                    Some(Zval::Str(ZStr::from_slice(&b[start..])))
                }
            }
            (FastBuiltin::Rtrim, [Zval::Str(s), Zval::Str(chars)]) => {
                let cb = chars.as_bytes();
                if cb.contains(&b'.') {
                    return None;
                }
                let b = s.as_bytes();
                let end = b.iter().rposition(|c| !cb.contains(c)).map_or(0, |p| p + 1);
                if end == b.len() {
                    Some(Zval::Str(s.clone()))
                } else {
                    Some(Zval::Str(ZStr::from_slice(&b[..end])))
                }
            }
            (FastBuiltin::Strtr, [Zval::Str(s), Zval::Str(from), Zval::Str(to)]) => {
                let fb = from.as_bytes();
                let tb = to.as_bytes();
                let n = fb.len().min(tb.len());
                let sb = s.as_bytes();
                if n == 0 || sb.is_empty() {
                    return Some(Zval::Str(s.clone()));
                }
                if n == 1 {
                    let fc = fb[0];
                    let tc = tb[0];
                    if fc == tc || !sb.contains(&fc) {
                        return Some(Zval::Str(s.clone()));
                    }
                    let mut out = sb.to_vec();
                    for b in &mut out {
                        if *b == fc {
                            *b = tc;
                        }
                    }
                    return Some(Zval::Str(ZStr::from(out)));
                }
                let mut map = [0u8; 256];
                for (i, slot) in map.iter_mut().enumerate() {
                    *slot = i as u8;
                }
                for i in 0..n {
                    map[fb[i] as usize] = tb[i];
                }
                let mut changed = false;
                for &b in sb {
                    if map[b as usize] != b {
                        changed = true;
                        break;
                    }
                }
                if !changed {
                    return Some(Zval::Str(s.clone()));
                }
                let out: Vec<u8> = sb.iter().map(|&b| map[b as usize]).collect();
                Some(Zval::Str(ZStr::from(out)))
            }
            (FastBuiltin::MbStrlen | FastBuiltin::MbCheckEncoding, [Zval::Str(s)]) => {
                crate::builtins::mbstring::fast_utf8_query(
                    self,
                    s,
                    None,
                    builtin == FastBuiltin::MbCheckEncoding,
                )
            }
            (
                FastBuiltin::MbStrlen | FastBuiltin::MbCheckEncoding,
                [Zval::Str(s), Zval::Str(enc)],
            ) => crate::builtins::mbstring::fast_utf8_query(
                self,
                s,
                Some(enc),
                builtin == FastBuiltin::MbCheckEncoding,
            ),
            (FastBuiltin::MbStrtolower | FastBuiltin::MbStrtoupper, [Zval::Str(s)]) => {
                crate::builtins::mbstring::fast_case(
                    self,
                    s,
                    None,
                    builtin == FastBuiltin::MbStrtoupper,
                )
            }
            (
                FastBuiltin::MbStrtolower | FastBuiltin::MbStrtoupper,
                [Zval::Str(s), Zval::Str(enc)],
            ) => crate::builtins::mbstring::fast_case(
                self,
                s,
                Some(enc),
                builtin == FastBuiltin::MbStrtoupper,
            ),
            (FastBuiltin::ArrayPad, [Zval::Arr(a), Zval::Long(size), val]) => {
                let len = a.len();
                let target = size.unsigned_abs() as usize;
                if target <= len {
                    return Some(Zval::Arr(a.clone()));
                }
                if target > 4096 {
                    return None;
                }
                let pad = target - len;
                let mut out = ZArray::with_capacity(target);
                if *size < 0 {
                    for _ in 0..pad {
                        out.push((*val).clone());
                    }
                    a.for_each_entry(|k, v| match k {
                        Key::Int(_) => {
                            out.push(v.clone());
                        }
                        Key::Str(_) => out.set(k.clone(), v.clone()),
                    });
                } else {
                    a.for_each_entry(|k, v| match k {
                        Key::Int(_) => {
                            out.push(v.clone());
                        }
                        Key::Str(_) => out.set(k.clone(), v.clone()),
                    });
                    for _ in 0..pad {
                        out.push((*val).clone());
                    }
                }
                Some(Zval::arr(out))
            }
            (FastBuiltin::IsScalar, [v]) => Some(Zval::Bool(matches!(
                v,
                Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
            ))),
            (FastBuiltin::IsNumeric, [v]) => match v {
                Zval::Long(_) | Zval::Double(_) => Some(Zval::Bool(true)),
                Zval::Null | Zval::Bool(_) | Zval::Arr(_) | Zval::Obj(_) => Some(Zval::Bool(false)),
                _ => None,
            },
            (FastBuiltin::IsString, [v]) => Some(Zval::Bool(matches!(v, Zval::Str(_)))),
            (FastBuiltin::IsArray, [v]) => Some(Zval::Bool(matches!(v, Zval::Arr(_)))),
            (FastBuiltin::IsNull, [v]) => Some(Zval::Bool(matches!(v, Zval::Null))),
            (FastBuiltin::IsInt, [v])
            | (FastBuiltin::IsInteger, [v])
            | (FastBuiltin::IsLong, [v]) => Some(Zval::Bool(matches!(v, Zval::Long(_)))),
            (FastBuiltin::IsBool, [v]) => Some(Zval::Bool(matches!(v, Zval::Bool(_)))),
            (FastBuiltin::IsObject, [v]) => Some(Zval::Bool(matches!(v, Zval::Obj(_)))),
            (FastBuiltin::IsFloat, [v]) | (FastBuiltin::IsDouble, [v]) => {
                Some(Zval::Bool(matches!(v, Zval::Double(_))))
            }
            _ => None,
        }
    }

    /// All fallback checks precede this point. Fill the final slot buffer
    /// before reserving the frame so no borrow of the caller spans growth.
    #[inline(always)]
    fn push_fused_frame(&mut self, fi: usize, ip: usize, site: &[Op], callee: FusedCallee) {
        let [init, sends @ .., call] = site else {
            unreachable!()
        };
        let dynamic = init.code == Opcode::InitDynamicCall;
        let implicit_this =
            init.code == Opcode::InitMethodCall && init.op1.is_unused() && !callee.oa.is_generator;
        let slots = positional_slots(&self.frames[fi], sends, callee.oa.num_slots as usize);
        self.frames[fi].ip = (ip + site.len()) as u32;

        let entry = callee.func.positional_entry(sends.len() as u32);
        self.frames.push_with(|| {
            let mut f =
                Frame::with_slots_and_scope(callee.func, Some(callee.oa), slots, callee.scope);
            f.ip = entry;
            f.called_scope = callee.called_scope;
            f.this = callee.this;
            if implicit_this {
                f.flags |= fflags::BORROWED_THIS;
            }
            f.num_args = sends.len() as u32;
            f.ret_op = call.result;
            f.call_line = call.line;
            if call.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                f.flags |= fflags::RESULT_UNUSED;
            }
            if dynamic {
                f.flags |= fflags::DYNAMIC;
            }
            f.closure = callee.closure;
            f
        });
    }

    #[inline(always)]
    /// Only exact arguments can be handled without entering a builtin frame.
    /// Keep the pending call intact until the operation has accepted them.
    pub(super) fn prepared_builtin_result(&self, call: &Call) -> Option<Zval> {
        let func = &call.func;
        if call.has_named
            || call.named.is_some()
            || call.closure.is_some()
            || call.this.is_some()
            || call.is_ctor
            || self.exc_handler_call
            || self.error_handler_call
            || self.exception.is_some()
            || self.bailout
            || self.exiting
            || self.delayed_oom.is_some()
            || self.safepoint.get() != 0
            || self.sandbox.is_some()
            || crate::builtins::pcntl::asynchronous_interrupts_enabled()
        {
            return None;
        }
        let args = &call.args;
        if args.len() <= 5
            && let Some(builtin) = func.fast_builtin()
            && self.bundled_function_semantics(func)
            && (!self.timer.armed() || !self.timer.expired())
        {
            let mut refs = [&Zval::Undef; 5];
            for (dst, value) in refs.iter_mut().zip(args) {
                if matches!(value, Zval::Undef | Zval::Ref(_)) {
                    return None;
                }
                *dst = value;
            }
            if let Some(value) = self.eval_fast_fused_builtin(builtin, &refs[..args.len()]) {
                return Some(value);
            }
        }
        if func.flags & acc::FAST_STRING_QUERY != 0
            && let Some(value) =
                crate::builtins::string::fast_string_query(func.name.as_bytes(), args)
            && (!self.timer.armed() || !self.timer.expired())
        {
            return Some(value);
        }
        None
    }
}
