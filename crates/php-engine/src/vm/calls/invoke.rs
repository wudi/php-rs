//! Run nested PHP calls and instance methods on behalf of native callers.

use super::{accepts_plain_value_cached, param_suffix};
use crate::args::ArgumentValues;
use crate::array::{BoxArray, Key, ZArray};
use crate::func::{FuncBody, FuncRef, acc};
use crate::object::ZObj;
use crate::opcode::Operand;
use crate::vm::{self, Call, Frame, Vm, fflags};
use crate::zval::{ZRef, ZStr, Zval};

impl Vm<'_> {
    /// Call a callable value with arguments (`call_user_function`).
    /// Returns None if an exception was thrown or the value isn't callable.
    pub fn call_value(&mut self, cb: &Zval, args: Vec<Zval>) -> Option<Zval> {
        if self.frames.is_empty() {
            return None;
        }
        let fi = self.caller_frame_idx();
        let call = self.callable_to_call(fi, cb, false)?;
        self.invoke_call(call, args)
    }

    /// Call with named arguments (array with string keys = named).
    pub fn call_value_named(&mut self, cb: &Zval, args: &ZArray) -> Option<Zval> {
        let fi = self.caller_frame_idx();
        let call = self.callable_to_call(fi, cb, false)?;
        self.invoke_call_named(call, args)
    }

    /// Run a prepared call with positional/named arguments.
    pub fn invoke_call_named(&mut self, mut call: Call, args: &ZArray) -> Option<Zval> {
        // call_function refuses a call while an OOM is pending, even
        // before the allocating opcode has published its delayed error.
        if self.safepoint.get() & crate::safepoint::OVERFLOW != 0 || self.abandoning {
            return None;
        }
        self.handle_delayed_oom();
        if self.bailout {
            return None;
        }
        // Magic trampolines collect reference wrappers from the source array.
        if call.magic_name.is_none() && call.append_value_list(&mut self.slot_pool, args) {
            let fi = self.frames.len() - 1;
            return self.do_call(fi, call, Operand::Unused, false, true);
        }
        for entry in args.entry_cursors() {
            let Some(key) = entry.key_read() else {
                continue;
            };
            match &*key {
                Key::Int(_) => {
                    if call.has_named {
                        self.plain_error("Cannot use positional argument after named argument");
                        return None;
                    }
                    let i = call.args.len();
                    let value = self.named_array_argument(&entry, &call, i)?;
                    call.args.push(value);
                }
                Key::Str(name) => {
                    call.has_named = true;
                    let pidx = if call.magic_name.is_some() {
                        None
                    } else {
                        Self::param_index(&call.func, name)
                    };
                    match pidx {
                        Some(i) => {
                            if i < call.args.len() && !call.args[i].is_undef() {
                                self.plain_error(format!(
                                    "Named parameter ${} overwrites previous argument",
                                    name.to_string_lossy()
                                ));
                                return None;
                            }
                            while call.args.len() <= i {
                                call.args.push(Zval::Undef);
                            }
                            call.args[i] = self.named_array_argument(&entry, &call, i)?;
                        }
                        None => {
                            if call.magic_name.is_none() && !call.func.is_variadic() {
                                self.plain_error(format!(
                                    "Unknown named parameter ${}",
                                    name.to_string_lossy()
                                ));
                                return None;
                            }
                            let value = if call.magic_name.is_some() {
                                entry.query(|_, v| v.deref())?
                            } else {
                                self.named_array_argument(&entry, &call, call.func.num_params())?
                            };
                            call.named
                                .get_or_insert_with(|| BoxArray::new(ZArray::new()))
                                .set(Key::Str(name.clone()), value);
                        }
                    }
                }
            }
        }
        let fi = self.frames.len() - 1;
        self.do_call(fi, call, Operand::Unused, false, true)
    }

    /// Prepare one native argument with no immutable bucket version retained
    /// through a by-reference diagnostic's PHP error handler.
    fn named_array_argument(
        &mut self,
        entry: &crate::array::EntryCursor<'_>,
        call: &Call,
        i: usize,
    ) -> Option<Zval> {
        let by_ref = call.magic_name.is_none() && call.func.arg_by_ref(i);
        let prefer = by_ref && call.func.arg_prefer_ref(i);
        let prepared = entry.query(|_, v| {
            if by_ref {
                match v {
                    Zval::Ref(r) => Some(Zval::Ref(r.clone())),
                    v if prefer => Some(v.clone()),
                    _ => None,
                }
            } else if call.magic_name.is_some() {
                Some(v.clone())
            } else {
                Some(v.deref())
            }
        })?;
        if let Some(value) = prepared {
            return Some(value);
        }
        let fname = vm::errors::func_display_name(&call.func);
        self.warn(format!(
            "{fname}(): Argument #{}{} must be passed by reference, value given",
            i + 1,
            param_suffix(&call.func, i + 1)
        ));
        entry.query(|_, v| Zval::Ref(ZRef::new(v.clone())))
    }

    /// Invoke a prepared call with positional args, running to completion.
    pub fn invoke_call(&mut self, call: Call, args: Vec<Zval>) -> Option<Zval> {
        self.invoke_call_args(call, args)
    }

    /// Keep an explicitly owned snapshot alive through positional preparation.
    pub(crate) fn invoke_call_values(&mut self, call: Call, args: ArgumentValues) -> Option<Zval> {
        self.invoke_call_args(call, args)
    }

    /// Reserve the frame stack entry before constructing a direct callback
    /// or setter. The initializer must not borrow the VM across stack growth.
    #[inline(always)]
    pub(super) fn execute_nested_frame<const DIRECT: bool>(
        &mut self,
        _callback_body: Option<&crate::opcode::OpArrayRef>,
        init: impl FnOnce() -> Frame,
    ) -> Option<Zval> {
        let base = self.frames.len();
        self.frames.push_with(|| {
            let mut frame = init();
            frame.flags |= fflags::NESTED;
            frame
        });
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        if DIRECT && let Some(result) = self.run_nested_method(base, _callback_body) {
            return self.finish_nested_result(result);
        }
        self.execute(base);
        if self.exception.is_none() && (self.exiting || self.bailout) {
            return None;
        }
        let result = std::mem::take(&mut self.nested_ret);
        self.finish_nested_result(result)
    }

    /// Fresh instance methods and fixed callbacks have already passed the
    /// direct user call checks. Keep NESTED for returns through slow opcodes.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    fn run_nested_method(
        &mut self,
        base: usize,
        callback_body: Option<&crate::opcode::OpArrayRef>,
    ) -> Option<Zval> {
        use crate::jit::MethodRunOutcome;

        // Match the native recursion and materialization limits in run_jit_child.
        if self.depth >= 24
            || self.jit_materialization_depth >= 12
            || !self.nested_ret.is_null()
            || self.const_expr_loc.is_some()
            || !self.can_omit_direct_call()
        {
            return None;
        }
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return None;
        }
        let frame = &self.frames[base];
        let oa = callback_body.or_else(|| frame.oa())?;
        if oa.is_generator || frame.func.returns_ref() || frame.func.flags & acc::CTOR != 0 {
            return None;
        }
        let entry = oa.jit().fast_method_entry(frame.scope())?;
        let start = frame.ip as usize;
        let num_slots = oa.num_slots;
        let saved_nested = std::mem::take(&mut self.nested_ret);
        let mut countdown = crate::timer::POLL_INTERVAL;
        self.depth += 1;
        // Fixed callbacks own the body for the entire operation. Other
        // entries can use the declaration pin across a slow opcode exit.
        let mut run = |vm: &mut Self, body: &crate::opcode::OpArrayRef| {
            body.jit()
                .run_compiled_method(vm, base, entry, start, &mut countdown)
        };
        let outcome = match callback_body {
            Some(body) => {
                debug_assert!(crate::opcode::OpArrayRef::ptr_eq(
                    self.frames[base].oa().unwrap(),
                    body
                ));
                run(self, body)
            }
            None => self.with_jit_body(base, run).flatten(),
        };
        match outcome {
            Some(MethodRunOutcome::Returned(output)) => {
                self.retire_compiled_frame(base, (num_slots - output.untouched) as usize);
                if self.safepoint.get() & crate::safepoint::DTORS != 0 {
                    self.run_dtors_safe();
                }
                self.depth -= 1;
                drop(std::mem::replace(&mut self.nested_ret, saved_nested));
                return Some(output.value);
            }
            Some(MethodRunOutcome::ResumeAt(ip)) if self.frames.len() > base => {
                self.frames[base].ip = ip as u32;
                if countdown == 0 {
                    self.timer_tick_at(true);
                }
            }
            _ => {}
        }
        self.depth -= 1;
        // FrameDone may have delivered into nested_ret or left a child
        // awaiting exception dispatch. Never replay an already completed call.
        if self.frames.len() > base {
            self.execute(base);
        }
        Some(std::mem::replace(&mut self.nested_ret, saved_nested))
    }

    #[inline]
    fn finish_nested_result(&mut self, result: Zval) -> Option<Zval> {
        if self.exception.is_some() {
            // Most interrupted returns release the result here. A fiber
            // entry owns its result even when a local destructor throws.
            #[cfg(not(target_os = "wasi"))]
            if !result.is_undef()
                && self
                    .frames
                    .last()
                    .is_some_and(|f| f.flags & fflags::FIBER_ENTRY != 0)
            {
                crate::builtins::fiber::retain_interrupted_result(self, result);
                return None;
            }
            return None;
        }
        if self.exiting || self.bailout {
            return None;
        }
        Some(result)
    }

    pub(super) fn invoke_call_args(
        &mut self,
        mut call: Call,
        args: impl IntoIterator<Item = Zval>,
    ) -> Option<Zval> {
        // call_function refuses a call while an OOM is pending, even
        // before the allocating opcode has published its delayed error, and
        // does not enter another PHP call once one has been handled.
        if self.safepoint.get() & crate::safepoint::OVERFLOW != 0 || self.bailout || self.abandoning
        {
            return None;
        }
        self.handle_delayed_oom();
        if self.bailout {
            return None;
        }
        // An exact positional argument list can occupy the leading slots
        // of its own frame. Keep escaping and variadic calls on the normal
        // argument path. A parameter warning may start another nested call.
        let args = args.into_iter();
        if let FuncBody::User(oa) = &call.func.body
            && call.args.capacity() == 0
            && call.magic_name.is_none()
            && !call.has_named
            && !call.func.is_variadic()
            && oa.auto_globals.is_empty()
            && !oa.is_generator
            && let (n, Some(max)) = args.size_hint()
            && n != 0
            && n == max
            && n <= call.func.num_params() + 1
        {
            let extra = usize::from(n > call.func.num_params());
            call.args = self.slot_pool.pending(oa.num_slots as usize + extra);
        } else if matches!(call.func.body, FuncBody::Builtin(_))
            && call.args.capacity() == 0
            && call.magic_name.is_none()
            && args.size_hint().0 != 0
        {
            call.install_reservation(call.positional_reservation(&mut self.slot_pool));
        }
        for (i, v) in args.enumerate() {
            let by_ref = call.magic_name.is_none() && call.func.arg_by_ref(i);
            // a @prefer-ref parameter takes a plain value without a warning
            let prefer = by_ref && call.func.arg_prefer_ref(i);
            let v = if by_ref {
                match v {
                    Zval::Ref(r) => Zval::Ref(r),
                    v if prefer => v,
                    v => {
                        // `call_function`: a by-value argument for a
                        // by-ref parameter warns and is wrapped in a reference
                        let fname = vm::errors::func_display_name(&call.func);
                        self.warn(format!(
                            "{fname}(): Argument #{}{} must be passed by reference, value given",
                            i + 1,
                            param_suffix(&call.func, i + 1)
                        ));
                        Zval::Ref(ZRef::new(v))
                    }
                }
            } else {
                v.unref()
            };
            call.args.push(v);
        }
        let fi = self.frames.len() - 1;
        self.do_call(fi, call, Operand::Unused, false, true)
    }

    /// Positional values plus the running builtin's extra named parameters
    /// (`Z_PARAM_VARIADIC_WITH_NAMED`).
    pub fn with_extra_named<I>(&self, positional: I) -> ZArray
    where
        I: IntoIterator,
        I::Item: std::borrow::Borrow<Zval>,
    {
        let mut a = ZArray::new();
        for (i, v) in positional.into_iter().enumerate() {
            let value: &Zval = std::borrow::Borrow::borrow(&v);
            a.set(Key::Int(i as i64), value.clone());
        }
        if let Some(n) = self
            .frames
            .last()
            .and_then(|f| f.named_extra().map(|b| &**b))
        {
            for (k, v) in n.iter() {
                a.set(k.clone(), v.deref());
            }
        }
        a
    }

    /// An omitted optional parameter still executes RECV_INIT in the callee.
    /// Only the supplied prefix needs to accept positional values.
    #[inline]
    fn direct_instance_body<'a>(
        &self,
        func: &'a FuncRef,
        n: usize,
    ) -> Option<&'a crate::opcode::OpArrayRef> {
        if func.is_static() || n < func.required as usize || n > func.params.len() {
            return None;
        }
        self.direct_user_body(func, n)
    }

    /// VM clients such as iterators already resolved the method. A cached
    /// read can return directly if retiring the receiver cannot run a
    /// destructor or enqueue a new root. Never copy a value on a type miss.
    fn nested_method_result(
        &self,
        receiver: &ZObj,
        func: &FuncRef,
        oa: &crate::opcode::OpArrayRef,
    ) -> Option<Zval> {
        use crate::opcode::LeafPlan;

        let literal = oa.constant_return();
        let plan = oa.leaf_plan();
        if literal.is_none()
            && !matches!(
                plan,
                LeafPlan::GetThisProp { .. } | LeafPlan::GetThisPropIsConst { .. }
            )
        {
            return None;
        }
        if !func.params.is_empty()
            || func.flags & (acc::CTOR | acc::CLOSURE | acc::RETURN_REFERENCE) != 0
            || func.hook.is_some()
            || !receiver.is_buffered_and_shared()
            || self.const_expr_loc.is_some()
            || self.frames.len() == self.frames.capacity()
            || !self.can_omit_prefix_frame()
            || !crate::kernel::stack::frame_slots_available(oa.num_slots as usize)
        {
            return None;
        }
        if let Some(value) = literal {
            return Some(value.clone());
        }
        if receiver.flags() & vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0 {
            return None;
        }
        let slot = |key| oa.property_cache.get(key, receiver.ce().id, func.scope);
        let accepts = |value: &Zval| {
            func.ret_type
                .as_ref()
                .is_none_or(|ty| accepts_plain_value_cached(ty, value, Some(&oa.ret_ce_cache)))
        };
        match plan {
            LeafPlan::GetThisProp {
                cache_slot,
                verify_ret,
            } => {
                let props = receiver.props.borrow();
                let value = &props[slot(cache_slot)?];
                if matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
                    return None;
                }
                (!verify_ret || accepts(value)).then(|| value.clone())
            }
            LeafPlan::GetThisPropIsConst {
                cache_slot,
                const_idx,
                identical,
                verify_ret,
            } => {
                let same = vm::objects::strict_property_identity(
                    receiver,
                    slot(cache_slot)?,
                    &oa.literals[const_idx as usize],
                )?;
                let value = Zval::Bool(same == identical);
                (!verify_ret || accepts(&value)).then_some(value)
            }
            _ => None,
        }
    }

    #[inline]
    fn enter_instance_method(
        &mut self,
        o: ZObj,
        func: FuncRef,
        args: impl ExactSizeIterator<Item = Zval>,
    ) -> Option<Zval> {
        let fi = self.frames.len() - 1;
        let scope = func.scope;
        let oa = func.op_array().unwrap();
        let n = args.len() as u32;
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        let native = !func.returns_ref()
            && func.hook.is_none()
            && self.const_expr_loc.is_none()
            && self.can_omit_prefix_frame()
            && crate::jit::enabled();
        // An empty SEND list needs no pending Call or initialized argument
        // buffer. IP zero keeps the synchronous caller at its current line.
        // The SEND entry reads the caller's op array and takes ownership of
        // the receiver. Keep trait aliases on the identity-checked entry.
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        let (o, native) = if n == 0
            && native
            && self.frames[fi].oa().is_some()
            && func.trait_scope.is_none()
            && func.flags & (acc::CLOSURE | acc::FAKE_CLOSURE | acc::CTOR) == 0
        {
            match oa.jit().try_call_frameless_sends(
                self,
                fi,
                0,
                &func,
                oa,
                scope,
                Some(o),
                false,
                0,
                &[],
            ) {
                crate::jit::FramelessCallOutcome::Returned(value) => return Some(value),
                crate::jit::FramelessCallOutcome::Unwound => return None,
                crate::jit::FramelessCallOutcome::Skipped(receiver) => (receiver.unwrap(), false),
            }
        } else {
            (o, native)
        };
        let slots = if n == 0 {
            drop(args);
            crate::value_buffer::ValueBuffer::undef(oa.num_slots as usize)
        } else {
            self.slot_pool
                .frame_with_args(oa.num_slots as usize, args.map(Zval::unref))
        };
        // Synchronous method clients own their receiver. Use the pending
        // call ABI so a side exit transfers that owner into the nested frame
        // exactly once. A declined entry reuses the same initialized locals.
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        let (o, func, slots) = if native && slots.is_on_stack() {
            // Methods reached only from the VM have no compiled caller to
            // warm their entry. Count these calls before probing the same
            // reserved-slot ABI used by ordinary pending method calls.
            oa.jit()
                .maybe_compile_frameless(self, &func, oa, scope, Some(&o));
            let mut call = Call::new(func);
            call.called_scope = Some(o.ce().id);
            call.this = Some(o);
            call.args = slots;
            call.args.clamp_frame_len(n as usize);
            match crate::jit::OpArrayJit::try_call_pending(self, &mut call) {
                crate::jit::FramelessCallOutcome::Returned(value) => return Some(value),
                crate::jit::FramelessCallOutcome::Unwound => return None,
                crate::jit::FramelessCallOutcome::Skipped(()) => {
                    call.args
                        .resize_undef(call.func.op_array().unwrap().num_slots as usize);
                    (call.this.unwrap(), call.func, call.args)
                }
            }
        } else {
            (o, func, slots)
        };
        let entry = if n == 0 {
            0
        } else {
            func.prepared_entry(n, &slots)
        };
        let line = self.frames[fi].line();
        self.execute_nested_frame::<true>(None, || {
            let mut frame = Frame::with_slots_and_scope(func, slots, scope);
            frame.ip = entry;
            frame.num_args = n;
            frame.set_called_scope(Some(o.ce().id));
            frame.this = Some(o);
            frame.call_line = line;
            frame
        })
    }

    pub(in crate::vm) fn call_set_hook(
        &mut self,
        o: &ZObj,
        setter: &FuncRef,
        value: Zval,
    ) -> Option<()> {
        if self.direct_instance_body(setter, 1).is_some() {
            // The writer keeps the receiver alive. A side exit materializes
            // the hook before reentry, including its scope and backing write.
            // An unbuffered receiver needs the ordinary frame's GC notification.
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            let value = if o.gc_idx.get() != 0
                && o.flags() & vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0
                && setter.scope == Some(o.ce().id)
                && self.const_expr_loc.is_none()
                && self.can_omit_prefix_frame()
            {
                let oa = setter.op_array().unwrap();
                match oa.jit().try_call_frameless_args(
                    self,
                    setter,
                    oa,
                    Some(o.ce().id),
                    Some(o),
                    0,
                    [value],
                ) {
                    crate::jit::FramelessCallOutcome::Returned(result) => {
                        drop(result);
                        return Some(());
                    }
                    crate::jit::FramelessCallOutcome::Unwound => return None,
                    crate::jit::FramelessCallOutcome::Skipped([value]) => value,
                }
            } else {
                value
            };
            return self
                .enter_instance_method(o.clone(), setter.clone(), std::iter::once(value))
                .map(drop);
        }
        self.call_method_func_args(o.clone(), setter.clone(), [value])
            .map(drop)
    }

    /// Call a method function on an object (destructors, magic methods).
    pub fn call_method_func(&mut self, o: ZObj, f: FuncRef, args: Vec<Zval>) -> Option<Zval> {
        self.call_exact_method(o, f, args.into_iter())
    }

    pub(crate) fn call_method_func_values(
        &mut self,
        o: ZObj,
        f: FuncRef,
        args: ArgumentValues,
    ) -> Option<Zval> {
        self.call_exact_method(o, f, args.into_iter())
    }

    #[inline]
    fn call_exact_method(
        &mut self,
        o: ZObj,
        f: FuncRef,
        args: impl ExactSizeIterator<Item = Zval>,
    ) -> Option<Zval> {
        if let Some(oa) = self.direct_instance_body(&f, args.len()) {
            if args.len() == 0
                && let Some(value) = self.nested_method_result(&o, &f, oa)
            {
                return Some(value);
            }
            return self.enter_instance_method(o, f, args);
        }
        self.call_method_func_args(o, f, args)
    }

    pub(in crate::vm) fn call_method_func_args(
        &mut self,
        o: ZObj,
        f: FuncRef,
        args: impl IntoIterator<Item = Zval>,
    ) -> Option<Zval> {
        let mut call = Call::new(f);
        call.called_scope = Some(o.ce().id);
        if Self::method_wants_this(&call.func) {
            call.this = Some(o);
        }
        self.invoke_call_args(call, args)
    }

    /// `call_method_func` when the argument list has string keys.
    pub fn call_method_func_named(&mut self, o: ZObj, f: FuncRef, args: &ZArray) -> Option<Zval> {
        let mut call = Call::new(f.clone());
        call.called_scope = Some(o.ce().id);
        if Self::method_wants_this(&f) {
            call.this = Some(o);
        }
        self.invoke_call_named(call, args)
    }

    /// Call a method by name with normal visibility rules from the current scope.
    pub fn call_method_by_name(
        &mut self,
        obj: &Zval,
        lcname: &[u8],
        args: Vec<Zval>,
    ) -> Option<Zval> {
        let Zval::Obj(o) = obj else { return None };
        let f = o.ce().methods.get(lcname).cloned();
        match f {
            Some(f) => self.call_method_func(o.clone(), f, args),
            None => {
                if let Some(c) = o.ce().magic.call.clone() {
                    let mut call = Call::new(c);
                    call.this = Some(o.clone());
                    call.called_scope = Some(o.ce().id);
                    call.magic_name = Some(ZStr::from_slice(lcname));
                    return self.invoke_call(call, args);
                }
                let mut m = b"Call to undefined method ".to_vec();
                m.extend_from_slice(crate::zval::prefix_nul(o.class_name().as_bytes()));
                m.extend_from_slice(b"::");
                m.extend_from_slice(lcname);
                m.extend_from_slice(b"()");
                self.throw_error_bytes("Error", &m);
                None
            }
        }
    }
}
