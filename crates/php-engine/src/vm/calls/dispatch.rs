//! Dispatch DO_FCALL and prepared calls, including builtin fast paths and frame teardown.

use super::MAX_FRAMES;
use crate::args::{ArgumentValues, Arguments};
use crate::array::{ArrayHandle, Key, ZArray};
use crate::class::ClassId;
use crate::func::{BuiltinFn, FuncBody, FuncRef, acc};
use crate::object::ZObj;
use crate::opcode::{Op, Operand};
use crate::vm::{self, Call, Frame, Vm, fflags};
use crate::zval::{ZStr, Zval};

/// Keep only scalar options while attempting a frameless builtin.
#[derive(Clone, Copy)]
enum CallbackPlan {
    Map,
    Filter(i64),
    Replace { limit: i64, flags: i64 },
}

/// Only these handlers can finish from the checked SEND buffer. Other
/// builtins can install their frame immediately after prefix validation.
#[derive(Clone, Copy)]
enum BuiltinPlan {
    Callback(CallbackPlan),
    ParseQuery,
    ReplacePair,
    MatchAll,
    LiteralReplace,
}

/// Keep exact closure inputs across frame installation. Other callbacks
/// snapshot their arguments from the frame after signature validation.
enum BuiltinDispatch {
    Return(Zval),
    Map(ZObj, ArrayHandle),
    Filter(ArrayHandle, ZObj, i64),
    Callback(CallbackPlan),
    Frame(Option<usize>),
}

/// A global builtin with positional arguments has no receiver, named
/// arguments or closure to carry through parameter checking and reentry.
pub(super) struct PositionalBuiltin {
    func: FuncRef,
    args: crate::value_buffer::ValueBuffer,
    dynamic: bool,
}

impl PositionalBuiltin {
    #[inline]
    pub(super) fn reservation(func: &FuncRef) -> usize {
        func.num_params().clamp(4, 8)
    }

    /// A supplied variadic tail has no defaults to materialize. Reuse the
    /// fixed signature checks, but recheck parser overrides at the actual
    /// arity. Leave conversions and callable validation to the framed parser.
    #[inline(never)]
    fn plain_variadic_args(func: &FuncRef, args: &[Zval]) -> bool {
        let n = args.len();
        let fixed = func.num_params();
        debug_assert!(func.is_variadic() && n > fixed);
        if !func.plain_builtin_arity(fixed) || crate::builtins::zpp_arity(func, n).is_some() {
            return false;
        }
        args.iter().enumerate().all(|(i, value)| {
            let param = &func.params[i.min(fixed)];
            !matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
                && (i < fixed || !crate::builtins::zpp_path_arg(func, i + 1))
                && crate::builtins::zpp_arg_override(func, i + 1, n).is_none()
                && param
                    .ty
                    .as_ref()
                    .is_none_or(|ty| ty.accepts_scalar(value.ty()))
        })
    }

    /// Inspect the contiguous arguments before installing the internal frame.
    /// Stop at the first coercion: a callback may change later references.
    #[inline]
    fn checked_prefix(
        func: &FuncRef,
        args: &[Zval],
        vm: &Vm,
        method: &mut Option<FuncRef>,
    ) -> Option<usize> {
        let n = args.len();
        if func.is_variadic() && n > func.num_params() {
            return Self::plain_variadic_args(func, args).then_some(n);
        }
        if !func.plain_builtin_arity(n) {
            return None;
        }
        for (i, (value, param)) in args.iter().zip(&func.params).enumerate() {
            if value.is_undef() {
                return None;
            }
            let Some(ty) = &param.ty else { continue };
            // An exact builtin arm also satisfies a union with named classes.
            // Only unmatched objects need class resolution. References still
            // need the type of their current target.
            let accepted = crate::types::mask::MIXED | vm::typecheck::plain_type_mask(value);
            if ty.mask & accepted != 0 || (value.is_ref() && ty.accepts_scalar(value.ty())) {
                continue;
            }
            if ty.mask & crate::types::mask::CALLABLE != 0
                && match value {
                    Zval::Obj(o) => {
                        o.ce().lcname.as_bytes() == b"closure" || o.ce().magic.invoke.is_some()
                    }
                    Zval::Arr(a) => {
                        *method = vm.plain_method_target(a);
                        method.is_some()
                    }
                    _ => false,
                }
            {
                continue;
            }
            // A hole anywhere requires full argument preparation. Do not
            // inspect the remaining types until this coercion has run.
            return (!args[i + 1..].iter().any(Zval::is_undef)).then_some(i);
        }
        Some(n)
    }

    /// Inspect the handler once, without reading through references or
    /// retaining any inputs. A plan is usable only after validation.
    #[inline]
    fn builtin_plan(&self, handler: BuiltinFn) -> Option<BuiltinPlan> {
        use crate::builtins::{array, pcre, string};

        let option = |i: usize| {
            self.args
                .get(i)
                .or_else(|| match &self.func.params.get(i)?.default {
                    Some(crate::constexpr::CExpr::Lit(value)) => Some(value),
                    _ => None,
                })
        };
        match &*self.args {
            [_, _] if std::ptr::fn_addr_eq(handler, array::array_map as BuiltinFn) => {
                Some(BuiltinPlan::Callback(CallbackPlan::Map))
            }
            [_, ..] if std::ptr::fn_addr_eq(handler, array::array_filter as BuiltinFn) => {
                // The snapshot supplies null for an omitted callback.
                if self.args.len() == 1 && !matches!(option(1)?, Zval::Null) {
                    return None;
                }
                let Zval::Long(mode) = option(2)? else {
                    return None;
                };
                Some(BuiltinPlan::Callback(CallbackPlan::Filter(*mode)))
            }
            [_, _, _, ..]
                if std::ptr::fn_addr_eq(handler, pcre::preg_replace_callback as BuiltinFn) =>
            {
                let (Zval::Long(limit), Zval::Long(flags)) = (option(3)?, option(5)?) else {
                    return None;
                };
                Some(BuiltinPlan::Callback(CallbackPlan::Replace {
                    limit: *limit,
                    flags: *flags,
                }))
            }
            [_, _] if std::ptr::fn_addr_eq(handler, string::parse_str as BuiltinFn) => {
                Some(BuiltinPlan::ParseQuery)
            }
            [_, _] if std::ptr::fn_addr_eq(handler, array::array_replace as BuiltinFn) => {
                Some(BuiltinPlan::ReplacePair)
            }
            [_, _, _, _] if std::ptr::fn_addr_eq(handler, pcre::preg_match_all as BuiltinFn) => {
                Some(BuiltinPlan::MatchAll)
            }
            [_, _, _, ..] if std::ptr::fn_addr_eq(handler, pcre::preg_replace as BuiltinFn) => {
                Some(BuiltinPlan::LiteralReplace)
            }
            _ => None,
        }
    }

    /// A checked signature has only non-reentrant literal defaults. Finish
    /// the contiguous SEND buffer before sharing it with the handler. When
    /// growth could allocate, defer it until the frame is visible to errors.
    #[inline]
    fn fill_reserved_defaults(&mut self) -> bool {
        let n = self.args.len();
        let fixed = self.func.num_params();
        if n >= fixed {
            return true;
        }
        if fixed > self.args.capacity() {
            return false;
        }
        for param in &self.func.params[n..fixed] {
            self.args.push(crate::args::literal_default(param));
        }
        true
    }
}

impl Vm<'_> {
    pub(crate) fn op_do_fcall(&mut self, fi: usize, op: &Op) {
        let Some(call) = self.frames[fi].calls.last() else {
            return;
        };
        let unused = op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
        if let FuncBody::Builtin(handler) = call.func.body
            && call.magic_name.is_none()
            && !call.has_named
            && call.named.is_none()
            && call.func.flags & (acc::DEPRECATED | acc::NODISCARD) == 0
            && self.frames.len() < MAX_FRAMES
            && (self.stack_limit == 0 || crate::vm::stack_position() > self.stack_limit)
        {
            // Scoped builtins always run their parameter parser in a frame.
            // The stack and attribute guards above already cover ordinary
            // method calls, including constructors. Named and magic calls
            // still need the argument checks in do_call.
            if call.func.scope.is_some() {
                let call = self.frames[fi].calls.pop().unwrap();
                self.enter_bound_builtin(fi, call, (op.result, unused, op.line), false);
                return;
            }
            if self.can_dispatch_unnamed_builtin(call) {
                if let Some(value) = self.prepared_positional_result(&call.func, &call.args) {
                    self.frames[fi].calls.drop_last();
                    self.finish_prepared_builtin(fi, op, value);
                    return;
                }
                // Preserve the SEND buffer intact for the single signature
                // walk. Callable validation runs in the caller's scope.
                let Call {
                    func,
                    args,
                    dynamic,
                    ..
                } = self.frames[fi].calls.pop().unwrap();
                self.dispatch_positional_builtin(
                    fi,
                    op,
                    PositionalBuiltin {
                        func,
                        args,
                        dynamic,
                    },
                    handler,
                );
                return;
            }
        }
        self.dispatch_pending_call(fi, op.result, unused);
    }

    /// Dispatch a resolved global call after all sends have completed. The
    /// caller owns the arguments and has already advanced past DO_FCALL.
    #[cfg(any(
        test,
        all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    ))]
    pub(crate) fn dispatch_direct_positional_builtin(
        &mut self,
        fi: usize,
        op: &Op,
        func: FuncRef,
        args: crate::value_buffer::ValueBuffer,
    ) {
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        let observable = !self.can_skip_dispatch_for_coverage();
        #[cfg(not(any(feature = "ext-pcov", feature = "ext-xdebug")))]
        let observable = false;

        // With no receiver, constructor or closure binding, these cover
        // can_dispatch_unnamed_builtin plus depth, stack and event checks.
        if let FuncBody::Builtin(handler) = func.body
            && func.scope.is_none()
            && func.flags & (acc::DEPRECATED | acc::NODISCARD) == 0
            && func.hook.is_none()
            && !observable
            && self.can_omit_direct_call()
            && self.bundled_function_semantics(&func)
            && args
                .iter()
                .all(|v| !matches!(v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)))
        {
            if let Some(value) = self.prepared_positional_result(&func, &args) {
                drop(func);
                drop(args);
                self.finish_prepared_builtin(fi, op, value);
                return;
            }
            let builtin = PositionalBuiltin {
                func,
                args,
                dynamic: false,
            };
            self.dispatch_positional_builtin(fi, op, builtin, handler);
            return;
        }
        let unused = op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
        self.do_call(fi, Call::with_args(func, args), op.result, unused, false);
    }

    /// The builtin arity cache is independent of user reference plans.
    /// Include variadic reference positions in the mask for this call only.
    fn adjacent_reference_args(
        frame: &mut Frame,
        func: &FuncRef,
        sends: &[Op],
        count: usize,
    ) -> Option<ArgumentValues> {
        const { assert!(crate::opcode::MAX_ADJACENT_ARGS <= u8::BITS) };
        let mut mask = 0;
        for i in 0..sends.len() {
            mask |= u8::from(func.arg_by_ref(i)) << i;
        }
        if !frame.can_bind_sends(sends, mask) {
            return None;
        }
        // Reserve before binding. From the first alias onward DO_FCALL
        // must run, including on arity, type and handler errors.
        let mut values = ArgumentValues::try_stack_capacity(count)?;
        values.resize_undef(sends.len());
        frame.bind_sends(sends, mask, &mut values);
        Some(values)
    }

    /// Adjacent sends have no observable work between INIT and DO_FCALL
    /// when SEND needs no diagnostics and the stack reservation fits.
    /// Use the cached function owner directly and never publish a pending Call.
    #[inline(never)]
    pub(in crate::vm) fn try_adjacent_positional_builtin(
        &mut self,
        fi: usize,
        end: usize,
        op: &Op,
        func: FuncRef,
        sends: &[Op],
    ) -> bool {
        let count = PositionalBuiltin::reservation(&func);
        if sends.len() > count
            || func.scope.is_some()
            || self.bailout
            || self.exiting
            || self.abandoning
            || self.main_finished
            || self.const_expr_loc.is_some()
            || !self.can_omit_prefix_frame()
            || !self.bundled_function_semantics(&func)
        {
            return false;
        }
        let by_value = func.accepts_positional_values(sends.len());
        let frame = &mut self.frames[fi];
        let literals = &frame.oa().unwrap().literals;
        let read = |send: &Op| match send.op1 {
            Operand::Cv(i) => &frame.slots[i as usize],
            Operand::Const(i) => &literals[i as usize],
            _ => unreachable!(),
        };
        if func.flags & acc::FAST_STRING_QUERY != 0 {
            if !by_value {
                return false;
            }
            let Some(result) = vm::calls_fast::borrowed_string_query(&func, sends.iter().map(read))
            else {
                return false;
            };
            self.frames[fi].ip = end as u32 + 1;
            self.finish_prepared_builtin(fi, op, result);
            return true;
        }
        let handler = func.builtin_handler().unwrap();
        if by_value
            && let [first, second] = sends
            && std::ptr::fn_addr_eq(handler, crate::builtins::array::array_replace as BuiltinFn)
            && let (Zval::Arr(first), Zval::Arr(second)) = (read(first), read(second))
        {
            // A local or literal still owns the first array. No SEND owner
            // is needed when the replacement always separates it.
            let result = crate::builtins::array::replace_two(first, second, false);
            self.frames[fi].ip = end as u32 + 1;
            self.finish_prepared_builtin(fi, op, result);
            return true;
        }
        // A nullary call has no SEND reservation. Leave any defaults to
        // the internal frame, just as for an empty pending call.
        let values = if sends.is_empty() {
            ArgumentValues::new()
        } else if !by_value {
            let Some(values) = Self::adjacent_reference_args(frame, &func, sends, count) else {
                return false;
            };
            values
        } else {
            for send in sends {
                if let Operand::Cv(i) = send.op1
                    && matches!(
                        frame.slots[i as usize],
                        Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)
                    )
                {
                    return false;
                }
            }
            let Some(mut values) = ArgumentValues::try_stack_capacity(count) else {
                return false;
            };
            values.resize_undef(sends.len());
            for (slot, send) in values.iter_mut().zip(sends) {
                debug_assert!(slot.is_undef());
                std::mem::forget(std::mem::replace(slot, read(send).clone()));
            }
            values
        };
        let call = PositionalBuiltin {
            func,
            args: crate::value_buffer::ValueBuffer::from_values(values),
            dynamic: false,
        };
        // Diagnostics and callbacks must see the DO_FCALL line and resume IP.
        self.frames[fi].ip = end as u32 + 1;
        self.dispatch_positional_builtin(fi, op, call, handler);
        true
    }

    /// Install one internal frame for either kind of handler. Checked
    /// callbacks supply their own optional arguments and need no defaults.
    #[inline(never)]
    fn dispatch_positional_builtin(
        &mut self,
        fi: usize,
        op: &Op,
        mut call: PositionalBuiltin,
        handler: BuiltinFn,
    ) {
        let n = call.args.len();
        let unused = op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
        let idx = self.frames.len();
        let result = match self.positional_dispatch(&call, handler) {
            BuiltinDispatch::Return(value) => {
                return self.finish_direct_builtin(fi, op, call, value);
            }
            BuiltinDispatch::Frame(checked) => {
                let deferred_defaults = checked.is_some() && !call.fill_reserved_defaults();
                let frame = self.push_builtin_frame(fi, call, None, (op.line, unused), n);
                if deferred_defaults {
                    Self::fill_builtin_defaults(frame);
                }
                let mut args = if checked == Some(n) {
                    // No conversion can move the frame before the handler.
                    frame.builtin_args_mut().share()
                } else {
                    if !self.finish_positional_checks(idx, checked, n) {
                        self.frames.pop();
                        return;
                    }
                    self.frames[idx].builtin_args_mut().share()
                };
                handler(self, &mut args)
            }
            callback => self.invoke_positional_callback(fi, op, call, callback),
        };
        self.finish_builtin_frame(fi, idx, (op.result, unused), false, None, result);
    }

    /// Classify exact inputs before the general parameter walk. Keep the
    /// resolved method local: a framed conversion can reenter PHP.
    #[inline]
    fn positional_dispatch(&self, call: &PositionalBuiltin, handler: BuiltinFn) -> BuiltinDispatch {
        let plan = call.builtin_plan(handler);
        let mut method = None;
        let checked = match (plan, &*call.args) {
            (Some(BuiltinPlan::ReplacePair), [Zval::Arr(first), Zval::Arr(second)]) => {
                return if self.can_omit_direct_call() {
                    BuiltinDispatch::Return(crate::builtins::array::replace_pair(first, second))
                } else {
                    BuiltinDispatch::Frame(Some(2))
                };
            }
            // Null callbacks have no callable to resolve. The plan has
            // already checked the filter mode and omitted defaults.
            (Some(BuiltinPlan::Callback(CallbackPlan::Map)), [Zval::Null, Zval::Arr(_)])
            | (
                Some(BuiltinPlan::Callback(CallbackPlan::Filter(_))),
                [Zval::Arr(_)]
                | [Zval::Arr(_), Zval::Null]
                | [Zval::Arr(_), Zval::Null, Zval::Long(_)],
            ) if call.func.plain_builtin_arity(call.args.len()) => Some(call.args.len()),
            (Some(BuiltinPlan::Callback(CallbackPlan::Map)), [Zval::Obj(cb), Zval::Arr(input)])
                if call.func.plain_builtin_arity(2)
                    && let Some(entry) = self.map_callback_entry(cb, input) =>
            {
                return entry;
            }
            (
                Some(BuiltinPlan::Callback(CallbackPlan::Filter(mode))),
                [Zval::Arr(input), Zval::Obj(cb)]
                | [Zval::Arr(input), Zval::Obj(cb), Zval::Long(_)],
            ) if call.func.plain_builtin_arity(call.args.len())
                && matches!(*cb.extra.borrow(), crate::object::Extra::Closure(_)) =>
            {
                return BuiltinDispatch::Filter(input.clone(), cb.clone(), mode);
            }
            _ => PositionalBuiltin::checked_prefix(&call.func, &call.args, self, &mut method),
        };
        if let Some(plan) = plan
            && checked == Some(call.args.len())
        {
            if let Some(value) = self.checked_builtin_result(call, method, plan) {
                return BuiltinDispatch::Return(value);
            }
            if let BuiltinPlan::Callback(callback) = plan {
                return BuiltinDispatch::Callback(callback);
            }
        }
        BuiltinDispatch::Frame(checked)
    }

    #[inline(never)]
    fn finish_direct_builtin(
        &mut self,
        fi: usize,
        op: &Op,
        mut call: PositionalBuiltin,
        value: Zval,
    ) {
        // Retire unused results before arguments. A scalar result may
        // also have allocated an output array.
        let unused = op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
        let value = (self.safepoint.get() & crate::safepoint::OVERFLOW == 0)
            .then_some(value)
            .map(|v| if unused { Zval::Undef } else { v });
        if crate::args::clear_builtin_values(&mut call.args) {
            call.args.clamp_frame_len(0);
            drop(call);
        } else {
            vm::gc::suppress_roots(|| drop(call));
        }
        if let Operand::Tmp(dst) = op.result
            && let Some(value) = value
        {
            let slot = &mut self.frames[fi].slots[dst as usize];
            if vm::execute::slot_is_safe_overwrite(slot) {
                #[cfg(feature = "vm-profile")]
                crate::vm_profile::count(|c| &c.tmp_writes);
                // Only a string owns storage among the guarded values.
                match std::mem::replace(slot, value) {
                    Zval::Str(text) => drop(text),
                    scalar => std::mem::forget(scalar),
                }
                return;
            }
            self.set(fi, op.result, value);
            return;
        }
        self.store_builtin_result(fi, op.result, value);
    }

    #[inline]
    fn finish_prepared_builtin(&mut self, fi: usize, op: &Op, value: Zval) {
        let unused = op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
        let value = self
            .guard_builtin_oom(value)
            .map(|v| if unused { Zval::Undef } else { v });
        self.store_builtin_result(fi, op.result, value);
    }

    #[inline]
    fn store_builtin_result(&mut self, fi: usize, result: Operand, value: Option<Zval>) {
        if let Some(value) = value {
            self.set(fi, result, value);
        } else {
            self.set(fi, result, Zval::Undef);
            self.memory_overflow();
            self.report_oom_now();
        }
    }

    /// No argument borrow survives a callback, even when it suspends
    /// or replaces a slot. The frame retains the original arguments.
    #[inline(never)]
    fn invoke_positional_callback(
        &mut self,
        fi: usize,
        op: &Op,
        call: PositionalBuiltin,
        dispatch: BuiltinDispatch,
    ) -> Zval {
        // Keep callback payloads off the ordinary handler's frame setup path.
        let n = call.args.len();
        let unused = op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
        let frame = self.push_builtin_frame(fi, call, None, (op.line, unused), n);
        let plan = match dispatch {
            BuiltinDispatch::Map(cb, input) => {
                return crate::builtins::array::map_single(self, [Zval::Obj(cb), Zval::Arr(input)]);
            }
            BuiltinDispatch::Filter(input, cb, mode) => {
                return crate::builtins::array::filter_values(
                    self,
                    [Zval::Arr(input), Zval::Obj(cb)],
                    mode,
                );
            }
            BuiltinDispatch::Callback(plan) => plan,
            BuiltinDispatch::Return(_) | BuiltinDispatch::Frame(_) => unreachable!(),
        };
        let args = frame.builtin_args_mut();
        match plan {
            CallbackPlan::Map => {
                let values = args.deref_prefix();
                crate::builtins::array::map_single(self, values)
            }
            CallbackPlan::Filter(mode) => {
                let values = args.deref_prefix();
                crate::builtins::array::filter_values(self, values, mode)
            }
            CallbackPlan::Replace { limit, flags } => {
                let values = args.deref_prefix();
                // Only the optional count is writable. Read its live slot
                // after the last callback, including on exceptional return.
                let count = (n > 4).then(|| args.share());
                crate::builtins::pcre::replace_callback_values(
                    self,
                    values,
                    limit,
                    flags,
                    count.as_ref(),
                )
            }
        }
    }

    #[inline(never)]
    fn dispatch_pending_call(&mut self, fi: usize, ret: Operand, unused: bool) {
        let call = self.frames[fi].calls.pop().unwrap();
        // A userland call enters through `VM_ENTER_EX`: its interrupt
        // check fires before the callee's body, with the call frame on the VM
        // stack. An internal call checks after its handler instead, so its
        // output (e.g. a trigger_error warning) is still produced.
        if self.delayed_oom.is_some() && matches!(call.func.body, FuncBody::User(_)) {
            self.op_do_fcall_delayed_oom(fi, call);
            return;
        }
        self.do_call(fi, call, ret, unused, false);
    }

    // Keep the function owner and coercion machinery off the stack of
    // exact calls. The frame can move if a conversion reenters PHP.
    #[inline(never)]
    fn finish_positional_checks(&mut self, idx: usize, checked: Option<usize>, n: usize) -> bool {
        let frame = &self.frames[idx];
        let strict = frame.flags & fflags::STRICT_CALLER != 0;
        let func = frame.func_ref();
        if let Some(start) = checked {
            self.coerce_builtin_args(&func, idx, start..n, strict, true)
        } else {
            crate::builtins::pre_zpp_deprecation(self, &func, n);
            self.exception.is_none()
                && !self.bailout
                && self.prepare_builtin_args(&func, idx, None, strict, true)
        }
    }

    /// These handlers need the complete positional signature check, including
    /// callable visibility. Keep the caller on top until that check finishes.
    fn checked_builtin_result(
        &self,
        call: &PositionalBuiltin,
        method: Option<FuncRef>,
        plan: BuiltinPlan,
    ) -> Option<Zval> {
        use crate::builtins::{array, pcre, string};
        use BuiltinPlan::Callback;

        let can_omit = || self.can_omit_direct_call();
        match (plan, &*call.args) {
            (BuiltinPlan::ParseQuery, [Zval::Str(query), Zval::Ref(out)])
                if can_omit()
                    && !out.has_sources()
                    && vm::execute::slot_is_safe_overwrite(&out.borrow()) =>
            {
                let result = string::short_query(self, query)?;
                out.set(Zval::arr(result));
                Some(Zval::Null)
            }
            (Callback(CallbackPlan::Map), [Zval::Null, Zval::Arr(input)]) if can_omit() => {
                Some(Zval::Arr(input.clone()))
            }
            (
                Callback(CallbackPlan::Filter(_)),
                [Zval::Arr(input)]
                | [Zval::Arr(input), Zval::Null]
                | [Zval::Arr(input), Zval::Null, Zval::Long(_)],
            ) if can_omit()
                && input.used() <= 64
                && input.has_only_scalars()
                && crate::mem::has_reference_headroom() =>
            {
                array::filter_scalars(input)
            }
            (
                BuiltinPlan::MatchAll,
                [
                    Zval::Str(pattern),
                    Zval::Str(subject),
                    Zval::Ref(out),
                    Zval::Long(flags),
                ],
            ) if can_omit()
                && !out.has_sources()
                && vm::execute::slot_is_safe_overwrite(&out.borrow())
                && crate::mem::has_reference_headroom()
                && pcre::empty_match_set(self, pattern, subject, *flags) =>
            {
                out.set(Zval::new_arr());
                Some(Zval::Long(0))
            }
            (
                BuiltinPlan::LiteralReplace,
                [
                    Zval::Str(pattern),
                    Zval::Str(replacement),
                    Zval::Str(subject),
                    tail @ ..,
                ],
            ) if can_omit() => {
                let count = match tail {
                    [] | [Zval::Long(-1)] => None,
                    [Zval::Long(-1), Zval::Ref(r)]
                        if !r.has_sources() && vm::execute::slot_is_safe_overwrite(&r.borrow()) =>
                    {
                        Some(r)
                    }
                    _ => return None,
                };
                let (result, replaced) =
                    pcre::cached_literal_replace(self, pattern, replacement, subject)?;
                if let Some(r) = count {
                    r.set(Zval::Long(replaced as i64));
                }
                Some(Zval::Str(result))
            }
            (
                Callback(CallbackPlan::Replace { limit, flags }),
                [Zval::Str(pattern), callback, Zval::Str(subject), ..],
            ) => {
                let count = match call.args.get(4) {
                    None => None,
                    Some(Zval::Ref(r))
                        if !r.has_sources() && vm::execute::slot_is_safe_overwrite(&r.borrow()) =>
                    {
                        Some(r)
                    }
                    _ => return None,
                };
                // Only a transform needs the function. A plain miss still
                // validates the callback, including visibility and binding.
                let transform = |target: &FuncRef| {
                    if flags == 0 && limit != 0 && subject.len() <= pcre::SHORT_SUBJECT {
                        self.capture_transform(target)
                    } else {
                        None
                    }
                };
                let builtin = match callback {
                    Zval::Arr(_) => transform(&method?),
                    Zval::Obj(o) => {
                        let extra = o.extra.borrow();
                        let crate::object::Extra::Closure(c) = &*extra else {
                            return None;
                        };
                        if c.fake
                            || c.magic_name.is_some()
                            || c.this.as_ref().is_some_and(|this| this.gc_idx.get() == 0)
                        {
                            return None;
                        }
                        transform(&c.func)
                    }
                    _ => return None,
                };
                let (result, replaced) = if let Some(builtin) = builtin {
                    pcre::cached_callback_replace(self, pattern, subject, builtin, limit)?
                } else {
                    // A recognized transform checked both entries. A plain
                    // miss still needs the builtin frame omission guards.
                    if !can_omit() || !pcre::replacement_misses(self, pattern, subject) {
                        return None;
                    }
                    (Zval::Str(subject.clone()), 0)
                };
                if let Some(r) = count {
                    r.set(Zval::Long(replaced as i64));
                }
                // The framed handler releases its resolved closure before
                // argument teardown suppresses insertion of new GC roots.
                if let Zval::Obj(o) = callback
                    && o.gc_idx.get() == 0
                {
                    o.note_possible_root();
                }
                Some(result)
            }
            _ => None,
        }
    }

    /// Exact map inputs need only closure validation. Release the borrow
    /// before processing rows or installing a frame for the general handler.
    #[inline]
    fn map_callback_entry(&self, callback: &ZObj, input: &ArrayHandle) -> Option<BuiltinDispatch> {
        let builtin = {
            let extra = callback.extra.borrow();
            let crate::object::Extra::Closure(c) = &*extra else {
                return None;
            };
            if c.fake
                || c.magic_name.is_some()
                || c.extra_named
                || c.this.as_ref().is_some_and(|o| o.gc_idx.get() == 0)
            {
                None
            } else if input.is_empty() && self.can_omit_direct_call() {
                // No invocation can observe the internal frame. The resolved
                // closure would have been released before argument cleanup.
                drop(extra);
                callback.note_possible_root();
                return Some(BuiltinDispatch::Return(Zval::Arr(input.clone())));
            } else {
                #[cfg(all(
                    not(target_os = "wasi"),
                    any(target_arch = "aarch64", target_arch = "x86_64")
                ))]
                if c.this.is_none()
                    && c.scope.is_none()
                    && c.called_scope.is_none()
                    && let Some(result) = self.map_integer_closure(&c.func, input)
                {
                    drop(extra);
                    callback.note_possible_root();
                    return Some(BuiltinDispatch::Return(result));
                }
                self.checked_string_transform(&c.func, crate::zval::Ty::String)
            }
        };
        if let Some(result) = builtin.and_then(|b| self.map_string_closure(callback, input, b)) {
            return Some(BuiltinDispatch::Return(result));
        }
        Some(BuiltinDispatch::Map(callback.clone(), input.clone()))
    }

    /// Stage a short packed map in local storage. A type miss or integer
    /// overflow can restart at row zero because only pure entries run here.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    fn map_integer_closure(&self, func: &FuncRef, input: &ZArray) -> Option<Zval> {
        let oa = func.op_array()?;
        let map = oa.jit().integer_mapper(self)?;
        let n = input.len();
        if !(1..=8).contains(&n)
            || !input.is_packed()
            || input.used() != n
            || !oa.statics.is_empty()
            || func.num_params() != 1
            || func.scope.is_some()
            || func.hook.is_some()
            || func.flags & (acc::FAKE_CLOSURE | acc::DEPRECATED | acc::NODISCARD) != 0
            || !func.accepts_positional_values(1)
            || !self.can_omit_direct_call()
            || self.frames.len() + 1 >= self.frames.capacity().min(MAX_FRAMES)
            || !crate::kernel::stack::frame_slots_available(oa.num_slots as usize)
        {
            return None;
        }
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return None;
        }
        let mut rows = [const { Zval::Undef }; 8];
        // The integer entry has no VM or array access. Borrow the packed
        // table once and release it before allocating or falling back.
        let mut next = rows[..n].iter_mut();
        input
            .try_for_each_entry(|_, value| {
                let Zval::Long(x) = value else { return Err(()) };
                *next.next().ok_or(())? = map(*x).ok_or(())?;
                Ok(())
            })
            .ok()?;
        if !crate::mem::has_reference_headroom() {
            return None;
        }
        let result = ZArray::from_exact_values(rows.into_iter().take(n));
        crate::mem::has_reference_headroom().then(|| Zval::arr(result))
    }

    /// A complete, non-reentrant map needs neither an internal frame nor
    /// a resolved callback per row. Only speculate on short dense lists.
    /// A partial prefix contains strings only and cannot have invoked PHP.
    fn map_string_closure(
        &self,
        callback: &ZObj,
        input: &ZArray,
        builtin: crate::func::FastBuiltin,
    ) -> Option<Zval> {
        let len = input.len();
        if !(1..=64).contains(&len)
            || !input.is_packed()
            || input.used() != len
            || self.frames.len() + 1 >= self.frames.capacity().min(MAX_FRAMES)
        {
            return None;
        }
        // Resolve the string operation once. Every row is an exact string,
        // so it needs neither argument classification nor general dispatch.
        use crate::builtins::string::{url_decode_string, url_encode};
        use crate::func::FastBuiltin;
        let transform: fn(&ZStr) -> ZStr = match builtin {
            FastBuiltin::Strtolower => ZStr::to_ascii_lowercase,
            FastBuiltin::Strtoupper => ZStr::ascii_uppercase,
            FastBuiltin::Rawurldecode => |s| url_decode_string(s, false),
            FastBuiltin::Urldecode => |s| url_decode_string(s, true),
            FastBuiltin::Rawurlencode => |s| ZStr::from_buffer(url_encode(s, true)),
            FastBuiltin::Urlencode => |s| ZStr::from_buffer(url_encode(s, false)),
            _ => return None,
        };
        let row = |i| {
            input.query_int(i, |value| {
                let Zval::Str(text) = value else { return None };
                let bound = vm::calls_fast::unary_scalar_bound(builtin, text.len())?;
                // checked_string_transform validated the frame context.
                // Only events and available memory can change between rows.
                if !self.direct_call_events_clear()
                    || !crate::mem::has_string_result_headroom(bound)
                {
                    return None;
                }
                Some(Zval::Str(transform(text)))
            })?
        };
        // Check the bucket allocation after any eagerly transformed strings.
        // The result owner below needs its own check after the buckets exist.
        fn packed(rows: impl ExactSizeIterator<Item = Zval>) -> Option<ZArray> {
            crate::mem::has_reference_headroom().then(|| ZArray::from_exact_values(rows))
        }

        // Resolve tiny maps before reserving any buckets. A failed row can
        // fall back immediately, without constructing a partial result.
        let output = match len {
            1 => packed(std::iter::once(row(0)?))?,
            2 => packed([row(0)?, row(1)?].into_iter())?,
            _ => {
                // Longer maps stream directly into the final allocation.
                // On a miss finish initializing the private table and discard it.
                let mut complete = true;
                let output = packed((0..len).map(|i| {
                    if complete && let Some(result) = row(i as i64) {
                        return result;
                    }
                    complete = false;
                    Zval::Null
                }))?;
                if !complete {
                    return None;
                }
                output
            }
        };
        if !crate::mem::has_reference_headroom() {
            return None;
        }
        let result = Zval::arr(output);
        // The ordinary handler releases its resolved closure before the
        // argument buffer is dropped with GC root insertion suppressed.
        callback.note_possible_root();
        Some(result)
    }

    #[cold]
    #[inline(never)]
    fn op_do_fcall_delayed_oom(&mut self, fi: usize, call: Call) {
        // The diagnostic frame has no opcode slots, even for a user call.
        let mut func = call.func;
        let diagnostic = FuncRef::make_mut(&mut func);
        if let Some(name) = call.magic_name {
            diagnostic.name = name;
        }
        diagnostic.body = FuncBody::None;
        let scope = func.scope;
        let mut f = Frame::with_slots_and_scope(func, Default::default(), scope);
        f.num_args = call.args.len() as u32;
        f.cold_mut().args = call.args.into();
        f.this = call.this;
        f.call_line = self.frames[fi].line();
        self.frames.push(f);
        self.handle_delayed_oom();
        self.frames.pop();
    }

    /// Execute a prepared call. User functions push a frame (unless
    /// `nested`, in which case the frame runs to completion here and the
    /// result is returned via `nested_ret`).
    pub(crate) fn do_call(
        &mut self,
        fi: usize,
        mut call: Call,
        ret: Operand,
        unused: bool,
        nested: bool,
    ) -> Option<Zval> {
        // the __call/__callStatic trampoline's function_name is the requested
        // method (std_get_method), which the diagnostics report
        let magic_name = call.magic_name.clone();
        // `Closure::fromCallable` of a magic method wraps
        // `closure_call_magic`, which passes no `fci.named_params`: a
        // named argument is rejected even though the real `__call` is
        // variadic (closures.c:303)
        if call.extra_named
            && let Some(named) = &call.named
            && let Some(key) = named.keys().next()
            && let Key::Str(k) = &*key
        {
            let m = format!("Unknown named parameter ${}", k.to_string_lossy());
            self.plain_error(m);
            return None;
        }
        if let Some(name) = call.magic_name.take() {
            // __call / __callStatic trampoline: the argument list keeps each
            // argument's reference (`ZVAL_COPY_VALUE` of the caller's args)
            let mut arr = ZArray::from_owned_list(std::mem::take(&mut call.args).into_values());
            if let Some(named) = call.named.take() {
                for (k, v) in named.iter() {
                    arr.set(k.clone(), v.clone());
                }
            }
            call.args = crate::value_buffer::ValueBuffer::with_capacity(2);
            call.args.push(Zval::Str(name));
            call.args.push(Zval::arr(arr));
        }
        let func = &call.func;
        if func.flags & (acc::DEPRECATED | acc::NODISCARD) != 0 {
            self.function_attribute_diagnostics(func, unused, magic_name.as_ref());
            if self.exception.is_some() {
                return None;
            }
        }
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            crate::vm::stack_size_error(self);
            return None;
        }
        if self.frames.len() >= MAX_FRAMES {
            // generator frames are heap-allocated execute_data in PHP, not
            // C stack: a `yield from` chain never reaches the stack limit
            let depth = self
                .frames
                .iter()
                .filter(|f| f.flags & fflags::GENERATOR == 0)
                .count();
            if depth >= MAX_FRAMES {
                self.plain_error(
                    "Maximum call stack size of 8339456 bytes reached. Infinite recursion?",
                );
                return None;
            }
        }
        match &func.body {
            FuncBody::User(oa) => {
                // abstract/interface methods keep their (empty) op_array so
                // reflection can still report them as user-defined
                if func.flags & acc::ABSTRACT != 0 {
                    // an abstract magic trampoline is named by the requested
                    // method (GH-17718)
                    let disp = match &magic_name {
                        Some(n) => format!(
                            "{}::{}",
                            func.scope
                                .map(|s| crate::class::class_by_id(s).name.c_str())
                                .unwrap_or_default(),
                            n.to_string_lossy()
                        ),
                        None => vm::errors::func_display_name(func),
                    };
                    self.plain_error(format!("Cannot call abstract method {disp}()"));
                    return None;
                }
                #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
                let can_optimize = self.can_skip_dispatch_for_coverage();
                #[cfg(not(any(feature = "ext-pcov", feature = "ext-xdebug")))]
                let can_optimize = true;
                if can_optimize
                    && !nested
                    && let Some(value) = oa.constant_return()
                    && self.can_return_constant(fi, ret, &call)
                {
                    let value = value.clone();
                    // RETURN retires the receiver before writing to the caller.
                    if call.implicit_this
                        && let Some(receiver) = call.this.take()
                    {
                        receiver.drop_borrow();
                    }
                    drop(call);
                    self.set(fi, ret, value);
                    return None;
                }
                let nparams = func.num_params();
                let n = call.args.len();
                let called_scope = call.called_scope;
                let scope = func.scope;
                // Positional/named parameter slots already have the compiler's
                // CV order. Move their exclusively owned buffer into the frame
                // instead of allocating a second vector and moving each zval.
                let extra_scalar = n > nparams
                    && !call.has_named
                    && call.named.is_none()
                    && magic_name.is_none()
                    && !oa.is_generator
                    && call.has_extra_scalar(nparams);
                let anchored = magic_name.is_none() && self.anchors_call(&call);
                let mut f = if (n <= nparams || extra_scalar) && oa.auto_globals.is_empty() {
                    let slots = if extra_scalar {
                        Call::take_slots_with_extra(&mut call.args, oa.num_slots as usize)
                    } else {
                        call.args.take_frame_slots(oa.num_slots as usize)
                    };
                    let entry = if nested
                        && n != 0
                        && can_optimize
                        && !call.has_named
                        && call.named.is_none()
                        && magic_name.is_none()
                        && !call.func.is_variadic()
                        && !oa.is_generator
                    {
                        call.func.prepared_entry(n as u32, &slots)
                    } else {
                        0
                    };
                    let mut f = Frame::for_call(call.func, slots, scope, anchored);
                    f.ip = entry;
                    if extra_scalar {
                        f.flags |= fflags::EXTRA_SCALAR;
                    }
                    f
                } else {
                    let slots = crate::value_buffer::ValueBuffer::undef(oa.num_slots as usize);
                    let mut f = Frame::for_call(call.func, slots, scope, anchored);
                    let oa = f.func.op_array().unwrap();
                    for &i in &oa.auto_globals {
                        let r = self.var_ref(0, oa.vars[i as usize].as_bytes());
                        f.slots[i as usize] = Zval::Ref(r);
                    }
                    if oa.auto_globals.is_empty() {
                        self.frame_pool.cold_mut(&mut f.cold).args =
                            Arguments::take_extras(call.args, &mut f.slots[..nparams]);
                    } else {
                        let mut args = call.args.into_iter();
                        for i in 0..n.min(nparams) {
                            f.slots[i] = args.next().unwrap();
                        }
                        if n > nparams {
                            self.frame_pool.cold_mut(&mut f.cold).args =
                                ArgumentValues::from_exact_iter(args).into();
                        }
                    }
                    f
                };
                f.num_args = n as u32;
                if let Some(named) = call.named.take() {
                    self.frame_pool.cold_mut(&mut f.cold).named_extra = Some(named);
                }
                f.this = call.this.take();
                if call.implicit_this && f.oa().is_some_and(|oa| !oa.is_generator) {
                    f.flags |= fflags::BORROWED_THIS;
                }
                f.set_called_scope(called_scope.or(f.scope()));
                if let Some(c) = call.closure.take() {
                    self.setup_closure_frame(&mut f, c);
                }
                f.ret_op = ret;
                f.call_line = self.frames.get(fi).map(|x| x.line()).unwrap_or(0);
                if call.is_ctor {
                    f.flags |= fflags::CTOR;
                }
                if unused {
                    f.flags |= fflags::RESULT_UNUSED;
                }
                if self.exc_handler_call {
                    f.flags |= fflags::EXC_HANDLER;
                    self.exc_handler_call = false;
                }
                if self.error_handler_call {
                    f.flags |= fflags::ERROR_HANDLER;
                    self.error_handler_call = false;
                }
                if nested {
                    return self.execute_nested_frame::<false>(None, || f);
                }
                self.frames.push(f);
                None
            }
            FuncBody::Builtin(_) | FuncBody::Native(_) => {
                // The opcode path already tried these arguments before
                // moving them off the pending call stack.
                if nested && let Some(value) = self.prepared_builtin_result(&call) {
                    drop(call);
                    return Some(value);
                }
                let line = self.frames.get(fi).map_or(0, Frame::line);
                self.enter_bound_builtin(fi, call, (ret, unused, line), nested)
            }
            FuncBody::None => {
                self.plain_error(format!(
                    "Cannot call abstract method {}()",
                    vm::errors::func_display_name(func)
                ));
                None
            }
        }
    }

    /// Install the receiver and all call metadata in the final frame before
    /// any parameter diagnostics can inspect the stack or reenter PHP.
    #[inline(never)]
    fn enter_bound_builtin(
        &mut self,
        fi: usize,
        call: Call,
        (ret, unused, line): (Operand, bool, u32),
        nested: bool,
    ) -> Option<Zval> {
        let func = call.func.clone();
        let scope = func.scope;
        let bundled = self.bundled_function_semantics(&func);
        let checked = if bundled && func.scope.is_none() && !call.has_named && call.named.is_none()
        {
            PositionalBuiltin::checked_prefix(&func, &call.args, self, &mut None)
        } else {
            None
        };
        let n = call.args.len();
        let idx = self.frames.len();
        let exc_handler = std::mem::take(&mut self.exc_handler_call);
        let error_handler = std::mem::take(&mut self.error_handler_call);
        let frame = self.push_builtin_frame(
            fi,
            PositionalBuiltin {
                func: call.func,
                args: call.args,
                dynamic: call.dynamic,
            },
            scope,
            (line, unused),
            n,
        );
        if exc_handler {
            frame.flags |= fflags::EXC_HANDLER;
        }
        if error_handler {
            frame.flags |= fflags::ERROR_HANDLER;
        }
        frame.this = call.this;
        frame.set_called_scope(call.called_scope.or(frame.scope()));
        frame.closure = call.closure;
        if let Some(named) = call.named {
            frame.cold_mut().named_extra = Some(named);
        }
        if call.is_ctor {
            frame.flags |= fflags::CTOR;
        }
        let strict = frame.flags & fflags::STRICT_CALLER != 0;
        // Coerce in place and leave extra names on the frame so a trace
        // taken during parameter parsing sees all arguments and conversions.
        let named = frame.named_extra().cloned();
        // Declaration-specific deprecations precede arity and type errors.
        if bundled {
            crate::builtins::pre_zpp_deprecation(self, &func, n);
        }
        if self.exception.is_some() || self.bailout {
            if let Some(o) = self.frames.get(idx).and_then(|f| f.ctor_this().cloned()) {
                self.release_failed_ctor(&o, fi);
            }
            self.frames.pop();
            return None;
        }
        let ok = if let Some(start) = checked {
            Self::fill_builtin_defaults(&mut self.frames[idx]);
            start == n || self.coerce_builtin_args(&func, idx, start..n, strict, bundled)
        } else {
            self.prepare_builtin_args(&func, idx, named.as_deref(), strict, bundled)
        };
        if !ok {
            self.frames.pop();
            return None;
        }
        if self.sandbox.is_some() {
            let scope_name = self.frames[idx]
                .scope()
                .and_then(|id| crate::class::query_class_by_id(id, |ce| ce.name.clone()));
            if !crate::sandbox::check_builtin(self, func.name.as_bytes(), scope_name.as_deref()) {
                self.frames.pop();
                return None;
            }
        }
        let result = self.invoke_builtin_handler(idx, func.builtin_handler().unwrap());
        self.finish_builtin_frame(
            fi,
            idx,
            (ret, unused),
            nested,
            call.is_ctor.then_some(&func),
            result,
        )
    }

    /// Prepare the arguments before stack growth. The positional path can
    /// then initialize the whole internal frame in its final stack slot.
    #[inline(always)]
    fn push_builtin_frame(
        &mut self,
        fi: usize,
        PositionalBuiltin {
            func,
            args,
            dynamic,
        }: PositionalBuiltin,
        scope: Option<ClassId>,
        (call_line, unused): (u32, bool),
        supplied: usize,
    ) -> &mut Frame {
        // Only the immediate caller's declare(strict_types) applies.
        let caller = self.frames.get(fi);
        let strict = caller.and_then(|f| f.oa()).is_some_and(|o| o.strict_types);
        let mut flags = fflags::INTERNAL;
        if dynamic {
            flags |= fflags::DYNAMIC;
        }
        if strict {
            flags |= fflags::STRICT_CALLER;
        }
        // USED_RET() as the builtin sees it (array_splice's GH-16649 path)
        if unused {
            flags |= fflags::RESULT_UNUSED;
        }
        // Backtraces and handlers must distinguish omitted arguments from
        // explicitly supplied values equal to their defaults.
        let num_args = supplied as u32;
        let args = if let Some(mut pooled) = self.args_pool.pop() {
            pooled.refill_from_buffer(args);
            pooled
        } else {
            args.into()
        };
        let state: &mut vm::VmState = self;
        state.frames.push_with(|| {
            let mut frame = Frame::with_slots_and_scope(func, Default::default(), scope);
            frame.flags = flags;
            frame.num_args = num_args;
            state.frame_pool.cold_mut(&mut frame.cold).args = args;
            frame.call_line = call_line;
            frame
        });
        self.frames.last_mut().unwrap()
    }

    #[inline]
    fn fill_builtin_defaults(frame: &mut Frame) {
        let n = frame.num_args as usize;
        let fixed = frame.func.num_params();
        if n < fixed {
            frame
                .cold
                .as_deref_mut()
                .unwrap()
                .args
                .push_defaults(&frame.func.params[n..fixed]);
        }
    }

    #[inline]
    fn invoke_builtin_handler(&mut self, idx: usize, handler: BuiltinFn) -> Zval {
        let mut args = self.frames[idx].builtin_args_mut().share();
        handler(self, &mut args)
    }

    /// All handlers return with the internal frame still visible. Keep
    /// the interrupt checks and release order identical for both paths.
    // Specialize the positional caller without the constructor and nested
    // return paths. Interrupt dispatch stays out of line.
    #[inline(always)]
    fn finish_builtin_frame(
        &mut self,
        fi: usize,
        idx: usize,
        (ret, unused): (Operand, bool),
        nested: bool,
        ctor_func: Option<&FuncRef>,
        r: Zval,
    ) -> Option<Zval> {
        // The VM word mirrors both heap overflow and queued destructors.
        // Keep the frame visible until all pending events have run in order.
        if (self.safepoint.get() != 0
            || self.delayed_oom.is_some()
            || self.exception.is_some()
            || (self.timer.armed() && self.timer.expired())
            || crate::builtins::pcntl::interrupt_requested())
            && !self.handle_builtin_interrupts(fi, idx)
        {
            return None;
        }
        // `DO_FCALL_SPEC_RETVAL_UNUSED_HANDLER` frees the return
        // value before releasing `$this` (vm_execute.h:2062/2067)
        let r = if unused && !nested {
            drop(r);
            Zval::Undef
        } else {
            r
        };
        // Reentry may have unwound the frame. Detach the live argument
        // store once, keeping the receiver in place until it is retired.
        let frame = self.frames.get_mut(idx)?;
        let args = std::mem::take(frame.builtin_args_mut());
        if let Some(func) = ctor_func
            && let Some(receiver) = frame.ctor_this().cloned()
        {
            self.retire_builtin_ctor(idx, args, receiver, func);
        } else {
            self.retire_builtin_frame(idx, args);
        }
        if self.exception.is_some() || self.exiting || self.bailout {
            return None;
        }
        if nested {
            return Some(r);
        }
        if ctor_func.is_some() {
            return None;
        }
        self.set(fi, ret, r);
        None
    }

    #[inline(never)]
    fn handle_builtin_interrupts(&mut self, fi: usize, idx: usize) -> bool {
        // `VM_FCALL_INTERRUPT_CHECK` runs after the internal
        // call, with its frame still on the stack for the trace. An
        // earlier queued OOM is reported here, not before the call.
        if self.delayed_oom.is_some() {
            self.handle_delayed_oom();
            return false;
        }
        // PHP's bailout aborts inside the builtin, so its frame is
        // still there for the fatal error's trace
        if self.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
            self.memory_overflow();
            self.report_oom_now();
            return false;
        }
        // `VM_FCALL_INTERRUPT_CHECK`: the check runs before the
        // call frame is freed, so a timeout raised here still shows
        // the builtin in the trace
        if self.timer.armed() && self.timer.expired() {
            self.execution_timeout();
            return false;
        }
        // an internal constructor that threw releases the object held
        // only by the caller's NEW temp
        if self.exception.is_some()
            && let Some(o) = self.frames.get(idx).and_then(|f| f.ctor_this().cloned())
        {
            self.release_failed_ctor(&o, fi);
        }
        // `VM_FCALL_INTERRUPT_CHECK` after the internal call
        // returns (and after every user-function call completes).
        // It runs before the call frame is freed, so a handler the
        // signal dispatcher runs still sees this builtin in its trace
        // (vm_def.h:4142).
        if crate::builtins::pcntl::interrupt_pending() {
            crate::builtins::pcntl::dispatch_interrupt(self);
            if self.exception.is_some() || self.exiting || self.bailout {
                self.frames.truncate(idx);
                return false;
            }
        }
        // A destructor queued by this builtin (`headers_sent` replacing
        // a by-ref argument) runs before the frame is popped, so its
        // trace caller is `[internal function]` and the builtin stays
        // on the stack (gh17442).
        if self.safepoint.get() & crate::safepoint::DTORS != 0 {
            self.run_dtors_safe();
        }
        true
    }

    /// Only constructor calls keep argument values past frame retirement.
    /// Drop the receiver before the saved arguments, as on ordinary return.
    #[inline(never)]
    fn retire_builtin_ctor(
        &mut self,
        idx: usize,
        mut args: Arguments,
        receiver: ZObj,
        func: &FuncRef,
    ) {
        let saved = args.take_or_copy_values();
        let scope = self.frames[idx].scope();
        self.retire_builtin_frame(idx, args);
        self.assign_promoted_params(&receiver, func, &saved, scope);
        drop(receiver);
    }

    #[inline(always)]
    fn retire_builtin_frame(&mut self, idx: usize, args: Arguments) {
        // vm_stack_free_args precedes OBJ_RELEASE(call->This).
        args.retire_builtin(&mut self.args_pool);
        if self.frames.len() == idx + 1 {
            let state = &mut **self;
            state
                .frame_pool
                .recycle_builtin_storage(&mut state.frames[idx]);
            self.pop_or_recycle_frame_used(idx, usize::MAX);
        } else {
            // An interrupted callback can leave an entire suffix to unwind.
            self.frames.truncate(idx);
        }
    }

    /// `verify_constructor`'s promoted-parameter assignments for an
    /// internal constructor (whose body lives in Rust, so it never ran the
    /// compiled `$this->prop = $param` sequence).
    fn assign_promoted_params(
        &mut self,
        o: &ZObj,
        f: &FuncRef,
        args: &[Zval],
        scope: Option<ClassId>,
    ) {
        for (i, p) in f.params.iter().enumerate() {
            if p.promoted == 0 {
                continue;
            }
            let Some(v) = args.get(i) else { continue };
            let scope = scope.map(crate::class::class_by_id);
            self.write_property_scoped(o, &p.name, v.clone(), scope.as_ref(), false);
        }
    }

    /// `object_store_ctor_failed` cleanup for the NEW result temp.
    pub(crate) fn release_failed_ctor(&mut self, o: &ZObj, fi: usize) {
        o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
        if let Some(caller) = self.frames.get_mut(fi) {
            for v in &mut caller.slots {
                if matches!(v, Zval::Obj(x) if crate::object::ZObj::ptr_eq(x, o)) {
                    *v = Zval::Undef;
                }
            }
            let Some(args) = caller.args() else { return };
            for i in 0..args.len() {
                if args.get(i).is_some_and(
                    |v| matches!(&*v, Zval::Obj(x) if crate::object::ZObj::ptr_eq(x, o)),
                ) {
                    drop(args.replace(i, Zval::Undef));
                }
            }
        }
    }

    pub(crate) fn run_dtors_safe(&mut self) {
        let saved = self.exception.take();
        self.run_dtors();
        if let Some(prev) = saved {
            match self.exception.clone() {
                Some(cur) => vm::errors::set_previous(&cur, &prev),
                None => self.exception = Some(prev),
            }
        }
    }

    /// #[\Deprecated] and #[\NoDiscard] handling at call time.
    pub(crate) fn function_attribute_diagnostics(
        &mut self,
        func: &FuncRef,
        unused: bool,
        magic_name: Option<&ZStr>,
    ) {
        // a callback runs without a caller (`deprecated_function` reports
        // "in Unknown on line 0" when the execute_data has no opline)
        let bare = self.exc_handler_call
            || self
                .frames
                .last()
                .is_some_and(|f| f.flags & fflags::EXC_HANDLER != 0);
        if func.flags & acc::DEPRECATED != 0 {
            let (kind, name) = match func.scope {
                Some(id) => (
                    "Method",
                    format!(
                        "{}::{}",
                        crate::class::class_by_id(id).name.c_str(),
                        magic_name
                            .map(|n| n.to_string_lossy())
                            .unwrap_or_else(|| func.name.to_string_lossy())
                    ),
                ),
                None => ("Function", func.name.to_string_lossy()),
            };
            // the suffix goes through the Deprecated constructor
            let scope = func.scope.map(crate::class::class_by_id);
            let suffix = crate::vm::classes::deprecation_suffix(self, &func.attrs, scope.as_ref());
            if self.exception.is_some() {
                return;
            }
            let (since, message) = suffix.unwrap_or_default();
            let mut msg = format!("{kind} {name}() is deprecated");
            if !since.is_empty() {
                msg.push_str(&format!(" since {since}"));
            }
            if !message.is_empty() {
                msg.push_str(&format!(", {message}"));
            }
            let level = if func.is_user() {
                vm::E::USER_DEPRECATED
            } else {
                vm::E::DEPRECATED
            };
            self.report_at(level, msg, bare);
        }
        if func.flags & acc::NODISCARD != 0 && unused {
            let attr = func
                .attrs
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case(b"NoDiscard"));
            let mut message = String::new();
            if let Some(a) = attr {
                let scope = func.scope.map(crate::class::class_by_id);
                let o = crate::builtins::reflection::nodiscard_object(self, a, scope.as_ref());
                if self.exception.is_some() {
                    return;
                }
                if let Some(o) = o
                    && let Some(p) = o.ce().props.get(b"message".as_slice())
                    && let Some(Zval::Str(msg)) = o.props.borrow().get(p.slot as usize)
                {
                    message = msg.to_string_lossy();
                }
            }
            let (kind, name) = match func.scope {
                Some(id) => (
                    "method",
                    format!(
                        "{}::{}",
                        crate::class::class_by_id(id).name.c_str(),
                        magic_name
                            .map(|n| n.to_string_lossy())
                            .unwrap_or_else(|| func.name.to_string_lossy())
                    ),
                ),
                None => ("function", func.name.to_string_lossy()),
            };
            let mut msg = format!(
                "The return value of {kind} {name}() should either be used or intentionally ignored by casting it as (void)"
            );
            if !message.is_empty() {
                msg.push_str(&format!(", {message}"));
            }
            let level = if func.is_user() {
                vm::E::USER_WARNING
            } else {
                vm::E::WARNING
            };
            self.report_at(level, msg, bare);
        }
    }

    /// `INIT_USER_CALL` reports the resolved function's #\NoDiscard when
    /// the caller discards the result (`builtin_flags` is the running
    /// call_user_func frame, which records exactly that). Only a literal
    /// callee name compiles to that opcode; a dynamic call skips the check.
    pub(crate) fn nodiscard_at_init_call(&mut self, call: &Call, builtin_flags: Option<u32>) {
        let Some(flags) = builtin_flags else { return };
        if flags & fflags::RESULT_UNUSED == 0 || flags & fflags::DYNAMIC != 0 {
            return;
        }
        let func = call.func.clone();
        if func.flags & acc::NODISCARD != 0 {
            self.function_attribute_diagnostics(&func, true, None);
        }
    }

    /// A diagnostic from an internal callback has no caller location:
    /// `php_error_docref` then reports "Unknown on line 0".
    fn report_at(&mut self, level: i64, msg: String, bare: bool) {
        if bare {
            self.error_at(level, &msg, ZStr::from("Unknown"), 0);
        } else {
            self.error(level, msg);
        }
    }
}
