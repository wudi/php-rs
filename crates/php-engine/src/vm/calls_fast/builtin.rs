//! Stage builtin arguments and commit results only after the guards succeed.

use super::fast_spec::{FastBuiltinSpec, MAX_INPUTS};
use super::query::{send_value, with_query_args};
use super::{
    ArrayHandle, Call, FastBuiltin, FuncRef, Op, Opcode, Operand, Vm, ZStr, Zval,
    unary_scalar_bound,
};

/// Flat captures and offset pairs can be released without entering PHP.
/// Stop at the first non-scalar child of a pair, including references.
pub(crate) fn can_replace_matches(value: &Zval) -> bool {
    use crate::vm::execute::{can_release_slot, slot_is_safe_overwrite};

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

impl Vm<'_> {
    /// An argument path may be passed by reference or trigger user code.
    /// Only borrow defined scalar values for a confirmed by-value builtin.
    /// On failure the ordinary INIT and all argument reads still run.
    #[inline(never)]
    pub(in crate::vm) fn try_path_builtin(
        &mut self,
        fi: usize,
        cursor: &mut crate::vm::execute::DispatchCursor<'_>,
    ) -> bool {
        cursor.try_adjacent_call(cursor.op.ext, |ip, site| {
            if matches!(
                site[1].code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            ) {
                return self.try_split_first(fi, ip);
            }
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
            || !self.builtin_events_clear()
            || (self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit)
        {
            return None;
        }
        let frame = &self.frames[fi];
        if let Some(cold) = &frame.cold
            && (!matches!(cold.path.base, crate::vm::PathBase::None) || !cold.path.segs.is_empty())
        {
            return None;
        }
        let oa = frame.oa()?;
        let func = oa.cached_function(ip)?;
        let builtin = func.fast_builtin()?;
        if !FastBuiltinSpec::eligible(&func) || !self.bundled_function_semantics(&func) {
            return None;
        }
        let scope = frame.scope();
        // property_call_span checked the path shapes and positional sends.
        // Keep each borrow alive only until the builtin returns.
        let mut guards = [const { None }; MAX_INPUTS];
        let mut args = [&Zval::Undef; MAX_INPUTS];
        let mut pos = 1;
        let mut count = 0;
        for (guard, arg) in guards.iter_mut().zip(&mut args) {
            let op = &site[pos];
            *arg = if op.code == Opcode::PathBegin {
                let object = crate::vm::objects::property_receiver(
                    frame.this.as_ref(),
                    &frame.slots,
                    op.op1,
                )?;
                let slot = crate::vm::objects::path_property_slot(
                    object,
                    scope,
                    oa,
                    &site[pos + 1],
                    false,
                )?;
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
            if arg.is_undef() || !crate::vm::execute::slot_is_safe_overwrite(arg) {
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

    /// On a clean PCRE miss no callback runs. Require an ordinary, already
    /// rooted closure so skipping callable resolution cannot omit a GC root
    /// or a diagnostic. Let SEND create the count reference on the first call.
    fn replacement_without_callback(&self, fi: usize, sends: &[Op]) -> Option<Zval> {
        if !self.can_omit_prefix_frame() {
            return None;
        }
        let frame = &self.frames[fi];
        let literals = &frame.oa()?.literals;
        let read = |send: &Op| match send.op1 {
            Operand::Cv(i) => Some(&frame.slots[i as usize]),
            Operand::Const(i) => Some(&literals[i as usize]),
            _ => None,
        };
        let (Zval::Str(pattern), Zval::Obj(callback), Zval::Str(subject)) =
            (read(&sends[0])?, read(&sends[1])?, read(&sends[2])?)
        else {
            return None;
        };
        if callback.gc_idx.get() == 0
            || !matches!(&*callback.extra.borrow(), crate::object::Extra::Closure(c)
                if !c.fake && c.this.is_none())
            || sends
                .get(3)
                .is_some_and(|s| !matches!(read(s), Some(Zval::Long(_))))
            || sends
                .get(5)
                .is_some_and(|s| !matches!(read(s), Some(Zval::Long(_))))
        {
            return None;
        }
        let count = if let Some(send) = sends.get(4) {
            let (Opcode::SendVarEx, Operand::Cv(_), Zval::Ref(r)) =
                (send.code, send.op1, read(send)?)
            else {
                return None;
            };
            if r.has_sources() || !crate::vm::execute::slot_is_safe_overwrite(&r.borrow()) {
                return None;
            }
            Some(r)
        } else {
            None
        };
        if !crate::builtins::pcre::replacement_misses(self, pattern, subject) {
            return None;
        }
        if let Some(count) = count {
            count.set(Zval::Long(0));
        }
        Some(Zval::Str(subject.clone()))
    }

    // Keep builtin argument scratch space off the user function call path.
    #[inline(never)]
    pub(super) fn try_direct_fused_builtin(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        func: FuncRef,
    ) -> bool {
        let [_, sends @ .., call] = site else {
            unreachable!()
        };
        let end = ip + site.len() - 1;
        let nargs = sends.len();
        let Some(builtin) = func.fast_builtin() else {
            if FastBuiltinSpec::can_probe_replacement(&func, nargs)
                && self.bundled_function_semantics(&func)
                && let Some(value) = self.replacement_without_callback(fi, sends)
            {
                self.finish_direct_result(fi, end, call, value);
                return true;
            }
            return self.try_adjacent_positional_builtin(fi, end, call, func, sends);
        };
        if self.sandbox.is_some()
            || !self.builtin_events_clear()
            || !self.bundled_function_semantics(&func)
        {
            return false;
        }
        // adjacent_call_end checked the argument order and restricted
        // sources to locals and constants. Only SEND_VAR_EX can supply
        // the writable output of this builtin.
        if builtin.spec().accepts_captures(nargs)
            && sends[2].code == Opcode::SendVarEx
            && let Operand::Cv(matches_cv) = sends[2].op1
        {
            let frame = &self.frames[fi];
            let lits = &frame.oa().unwrap().literals;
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
        if !func.accepts_positional_values(nargs) {
            return false;
        }
        let literals = &frame.oa().unwrap().literals;
        let value = with_query_args(
            sends,
            |send| send_value(send, &frame.slots, literals),
            |args| self.eval_fast_fused_builtin(builtin, args),
        );
        let Some(val) = value else { return false };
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
    pub(in crate::vm) fn guard_builtin_oom(&self, val: Zval) -> Option<Zval> {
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

    /// A callback row or array bucket can supply a scalar directly. Keep
    /// coercions, references and anything that could reenter PHP on the
    /// ordinary call path. Leave room for both argument and result storage.
    pub(crate) fn eval_unary_scalar(&self, builtin: FastBuiltin, value: &Zval) -> Option<Zval> {
        if value.is_undef()
            || !crate::vm::execute::slot_is_safe_overwrite(value)
            || !self.can_omit_direct_call()
            || crate::mem::overflow_pending()
        {
            return None;
        }
        let len = match value {
            Zval::Str(s) => s.len(),
            _ => 0,
        };
        if !crate::mem::has_string_result_headroom(unary_scalar_bound(builtin, len)?) {
            return None;
        }
        self.eval_fast_fused_builtin(builtin, &[value])
    }

    #[inline]
    fn builtin_events_clear(&self) -> bool {
        !crate::builtins::pcntl::asynchronous_interrupts_enabled()
            && (!self.timer.armed() || !self.timer.expired())
    }

    /// Both callers have excluded named arguments before testing binding
    /// and handler state. Nested calls must establish these guards too.
    #[inline(always)]
    pub(in crate::vm) fn can_dispatch_unnamed_builtin(&self, call: &Call) -> bool {
        call.closure.is_none()
            && call.this.is_none()
            && call.called_scope.is_none()
            && !call.is_ctor
            && !self.exc_handler_call
            && !self.error_handler_call
            && self.exception.is_none()
            && !self.bailout
            && self.sandbox.is_none()
            && self.bundled_function_semantics(&call.func)
    }

    #[inline]
    pub(in crate::vm) fn prepared_builtin_result(&self, call: &Call) -> Option<Zval> {
        if call.has_named || call.named.is_some() || !self.can_dispatch_unnamed_builtin(call) {
            return None;
        }
        self.prepared_positional_result(&call.func, &call.args)
    }

    /// Keep the pending call intact until the operation accepts its inputs.
    #[inline(always)]
    pub(in crate::vm) fn prepared_positional_result(
        &self,
        func: &FuncRef,
        args: &[Zval],
    ) -> Option<Zval> {
        let builtin = func.fast_builtin();
        if (builtin.is_none() && !FastBuiltinSpec::has_string_handler(func))
            || self.exiting
            || self.delayed_oom.is_some()
            || self.safepoint.get() != 0
            || !self.builtin_events_clear()
        {
            return None;
        }
        self.eval_prepared_query(func, builtin, args)
    }

    // Ordinary framed calls need neither the query operand scratch space
    // nor the inlined scalar evaluator on their native stack.
    #[inline(never)]
    fn eval_prepared_query(
        &self,
        func: &FuncRef,
        builtin: Option<FastBuiltin>,
        args: &[Zval],
    ) -> Option<Zval> {
        if let Some(builtin) = builtin
            && let Some(value) = with_query_args(args, Some, |args| {
                self.eval_fast_fused_builtin(builtin, args)
            })
        {
            return Some(value);
        }
        if let Some(spec) = FastBuiltinSpec::string_query(func, builtin, args.len())
            && let Some(value) = crate::builtins::string::fast_string_query(spec.name, args)
            && (!self.timer.armed() || !self.timer.expired())
        {
            return Some(value);
        }
        None
    }
}
