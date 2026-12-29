//! Bind fixed-arity callbacks and invoke them across repeated array rows and regex matches.

use crate::args::ArgumentValues;
use crate::class::ClassId;
use crate::func::{FuncRef, acc};
use crate::object::ZObj;
use crate::opcode::Operand;
use crate::vm::{self, Call, Frame, Vm, fflags};
use crate::zval::{ZStr, Zval};

/// A resolved closure needs no pending SEND buffer or named argument
/// storage. Keep the same receiver and closure owners as a resolved Call,
/// including across reentry. Other callables borrow the builtin's Call.
pub(crate) enum FixedCallback<'a, const N: usize> {
    Resolved {
        call: &'a Call,
        body: Option<&'a crate::opcode::OpArrayRef>,
        scope: Option<ClassId>,
    },
    Closure {
        func: FuncRef,
        this: Option<ZObj>,
        called_scope: Option<ClassId>,
        closure: ZObj,
        scope: Option<ClassId>,
        needs_setup: bool,
    },
}

struct CallbackBinding<'a> {
    func: &'a FuncRef,
    body: Option<&'a crate::opcode::OpArrayRef>,
    scope: Option<ClassId>,
    this: &'a Option<ZObj>,
    called_scope: Option<ClassId>,
    closure: Option<&'a ZObj>,
    needs_setup: bool,
}

/// A fixed callback can process many rows or matches. Cache only facts
/// about its binding, never the current VM state or an argument owner.
pub(crate) struct CallbackInvoker<'a, const N: usize> {
    callback: &'a FixedCallback<'a, N>,
    binding: CallbackBinding<'a>,
    slot_count: usize,
    extra: bool,
    entry: u32,
    transform: Option<(Option<u32>, crate::func::FastBuiltin)>,
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    frameless_scope: bool,
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    integer_candidate: bool,
}

impl<const N: usize> CallbackInvoker<'_, N> {
    #[inline]
    pub(crate) fn invoke(&self, vm: &mut Vm, args: [Zval; N]) -> Option<Zval> {
        vm.invoke_bound_callback(self, args)
    }

    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn callback(&self) -> &FixedCallback<'_, N> {
        self.callback
    }
}

impl<const N: usize> FixedCallback<'_, N> {
    #[inline]
    fn binding(&self) -> CallbackBinding<'_> {
        match self {
            Self::Resolved { call, body, scope } => CallbackBinding {
                func: &call.func,
                body: *body,
                scope: *scope,
                this: &call.this,
                called_scope: call.called_scope.or(*scope),
                closure: call.closure.as_ref(),
                needs_setup: call.closure.is_some(),
            },
            Self::Closure {
                func,
                this,
                called_scope,
                closure,
                scope,
                needs_setup,
            } => CallbackBinding {
                func,
                body: func.op_array(),
                scope: *scope,
                this,
                called_scope: called_scope.or(*scope),
                closure: Some(closure),
                needs_setup: *needs_setup,
            },
        }
    }

    /// The binding borrows the resolved owners, never the VM or a bucket.
    /// Keep it across rows, but recheck interrupts and stack space on entry.
    #[inline]
    pub(crate) fn invoker(&self) -> CallbackInvoker<'_, N> {
        let binding = self.binding();
        let transform = binding.body.and_then(|oa| {
            if N == 1
                && let crate::opcode::LeafPlan::StringUnaryTransform { key, builtin } =
                    oa.leaf_plan()
                && oa.statics.is_empty()
                && binding.func.flags & acc::FAKE_CLOSURE == 0
                && Vm::accepts_transform_input(
                    binding.func,
                    if key.is_some() {
                        crate::zval::Ty::Array
                    } else {
                        crate::zval::Ty::String
                    },
                )
            {
                Some((key, builtin))
            } else {
                None
            }
        });
        let (slot_count, extra, entry) = binding.body.map_or((0, false, 0), |oa| {
            (
                oa.num_slots as usize,
                N > binding.func.num_params(),
                binding.func.positional_entry(N as u32),
            )
        });
        CallbackInvoker {
            callback: self,
            slot_count,
            extra,
            entry,
            transform,
            // Materialization reconstructs the called scope from the
            // receiver or declaration. Forwarded scopes need a real frame.
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            frameless_scope: binding.this.is_some()
                || binding.called_scope.is_none()
                || binding.called_scope == binding.scope,
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            integer_candidate: (1..=4).contains(&N)
                && binding.this.is_none()
                && !binding.needs_setup
                && binding.func.scope.is_none()
                && binding.func.num_params() == N
                && binding.body.is_some_and(|oa| oa.statics.is_empty()),
            binding,
        }
    }

    pub(crate) fn resolved_call(&self) -> Option<&Call> {
        match self {
            Self::Resolved { call, .. } => Some(call),
            Self::Closure { .. } => None,
        }
    }
}

impl Vm<'_> {
    /// A wide map row can flow straight into positional slots if sending
    /// cannot invoke a warning handler. Otherwise snapshot the complete row
    /// before the first send, including aliases in later arrays.
    pub(crate) fn invoke_call_row(
        &mut self,
        call: &Call,
        row: impl ExactSizeIterator<Item = Zval>,
    ) -> Option<Zval> {
        if call.magic_name.is_none()
            && call.func.accepts_positional_values(row.len())
            && self.can_enter_direct_call()
        {
            self.invoke_call_args(crate::builtins::array::clone_call(call), row)
        } else {
            let args = ArgumentValues::from_exact_iter(row);
            self.invoke_call_values(crate::builtins::array::clone_call(call), args)
        }
    }

    /// Check the resolved target once for a run of scalar array elements.
    /// The evaluator checks the live VM state and value on every iteration.
    #[inline]
    pub(crate) fn unary_callback_builtin(&self, call: &Call) -> Option<crate::func::FastBuiltin> {
        let func = &call.func;
        let builtin = func.fast_builtin()?;
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return None;
        }
        (call.magic_name.is_none()
            && call.closure.is_none()
            && call.this.is_none()
            && func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) == 0
            && func.accepts_positional_values(1)
            && self.bundled_function_semantics(func))
        .then_some(builtin)
    }

    /// The argument source must be positional, with no magic trampoline.
    /// Each caller handles its own arity, receiver and extra-argument rules.
    #[inline]
    fn positional_user_body(func: &FuncRef, n: usize) -> Option<&crate::opcode::OpArrayRef> {
        let oa = func.op_array()?;
        (func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD | acc::VARIADIC) == 0
            && !oa.is_generator
            && oa.auto_globals.is_empty()
            && (n == 0 || func.accepts_positional_values(n)))
        .then_some(oa)
    }

    #[inline]
    fn direct_user_context(&self) -> bool {
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return false;
        }
        self.direct_call_context()
            && (self.stack_limit == 0 || crate::vm::stack_position() > self.stack_limit)
    }

    #[inline]
    fn direct_user_ready(&self) -> bool {
        self.direct_call_events_clear() && !self.exiting && !self.bailout && !self.abandoning
    }

    #[inline]
    pub(super) fn direct_user_body<'f>(
        &self,
        func: &'f FuncRef,
        n: usize,
    ) -> Option<&'f crate::opcode::OpArrayRef> {
        Self::positional_user_body(func, n)
            .filter(|_| self.direct_user_context() && self.direct_user_ready())
    }

    /// A fresh one-element array can be omitted when the callback only
    /// sends its string at index zero to a resolved unary transform. Check
    /// both signatures and the live function cache before eliding the read.
    pub(crate) fn transform_single_capture(
        &self,
        invoke: &CallbackInvoker<'_, 1>,
        bytes: &[u8],
    ) -> Option<Zval> {
        // The invoker already excluded trampolines and capturing bodies.
        // Recheck the live target and receiver after each callback.
        let (Some(key), builtin) = invoke.transform? else {
            return None;
        };
        let oa = invoke.binding.body?;
        if !matches!(oa.literals.get(key as usize), Some(Zval::Long(0)))
            || invoke
                .binding
                .this
                .as_ref()
                .is_some_and(|o| o.gc_idx.get() == 0)
        {
            return None;
        }
        self.live_string_transform(oa, builtin)?;
        if !crate::mem::has_string_result_headroom(bytes.len()) {
            return None;
        }
        // Use the same string owner as the materialized capture bucket.
        let value = Zval::Str(ZStr::from_slice_fast(bytes));
        // live_string_transform checked frame omission. Allocating the
        // capture can still exhaust headroom or leave an event pending.
        let bound = vm::calls_fast::unary_scalar_bound(builtin, bytes.len())?;
        if !self.direct_call_events_clear()
            || crate::mem::overflow_pending()
            || !crate::mem::has_string_result_headroom(bound)
        {
            return None;
        }
        self.eval_fast_fused_builtin(builtin, &[&value])
    }

    /// The caller has ruled out magic dispatch and unbuffered receivers.
    pub(crate) fn capture_transform(&self, func: &FuncRef) -> Option<crate::func::FastBuiltin> {
        self.checked_string_transform(func, crate::zval::Ty::Array)
    }

    // A map supplies a string directly. A regex callback receives an array
    // whose zero bucket is the whole match. Both require a live unary target.
    #[inline]
    pub(super) fn checked_string_transform(
        &self,
        func: &FuncRef,
        input: crate::zval::Ty,
    ) -> Option<crate::func::FastBuiltin> {
        use crate::opcode::LeafPlan;
        use crate::zval::Ty;

        // Most callbacks have a general body. Test the cached shape before
        // consulting the signature or the current builtin binding.
        let oa = func.op_array()?;
        let LeafPlan::StringUnaryTransform { key, builtin } = oa.leaf_plan() else {
            return None;
        };
        match (input, key) {
            (Ty::String, None) => {}
            (Ty::Array, Some(i)) if matches!(oa.literals.get(i as usize), Some(Zval::Long(0))) => {}
            _ => return None,
        }
        if !oa.statics.is_empty()
            || func.flags & acc::FAKE_CLOSURE != 0
            || Self::positional_user_body(func, 1).is_none()
            || !Self::accepts_transform_input(func, input)
        {
            return None;
        }
        self.live_string_transform(oa, builtin)
    }

    #[inline]
    pub(in crate::vm) fn accepts_transform_input(func: &FuncRef, input: crate::zval::Ty) -> bool {
        let [param] = func.params.as_slice() else {
            return false;
        };
        !func.returns_ref()
            && func.hook.is_none()
            && !param.by_ref
            && !param.variadic
            && param.default.is_none()
            && param.ty.as_ref().is_none_or(|ty| ty.accepts_scalar(input))
            && func
                .ret_type
                .as_ref()
                .is_none_or(|ty| ty.accepts_scalar(crate::zval::Ty::String))
    }

    // Recheck runtime bindings and limits after every possible reentry.
    fn live_string_transform(
        &self,
        oa: &crate::opcode::OpArrayRef,
        builtin: crate::func::FastBuiltin,
    ) -> Option<crate::func::FastBuiltin> {
        if self.frames.len() == self.frames.capacity()
            || !crate::kernel::stack::frame_slots_available(oa.num_slots as usize)
        {
            return None;
        }
        // The outer user callback and its unary builtin disappear together.
        // Validate the live dispatch state once, after recognizing the leaf.
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return None;
        }
        let inner = oa.cached_function(1)?;
        if inner.fast_builtin() != Some(builtin)
            || inner.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || !inner.accepts_positional_values(1)
            || !self.bundled_function_semantics(&inner)
            || !self.can_omit_direct_call()
        {
            return None;
        }
        Some(builtin)
    }

    #[inline]
    pub(crate) fn fixed_callback<'a, const N: usize>(
        &self,
        call: &'a Call,
    ) -> FixedCallback<'a, N> {
        let func = &call.func;
        let body = Self::positional_user_body(func, N)
            .filter(|_| call.magic_name.is_none() && N <= func.num_params() + 1);
        let scope = body.and(func.scope);
        FixedCallback::Resolved { call, body, scope }
    }

    /// A closure already owns its binding. Leave only potential bulk
    /// transforms to evaluators that require a resolved Call.
    #[inline]
    pub(crate) fn closure_callback<const N: usize>(
        &self,
        value: &Zval,
        needs_call: impl FnOnce(&crate::opcode::OpArrayRef) -> bool,
    ) -> Option<FixedCallback<'static, N>> {
        let Zval::Obj(closure) = value else {
            return None;
        };
        let extra = closure.extra.borrow();
        let crate::object::Extra::Closure(c) = &*extra else {
            return None;
        };
        // Require by-value parameters even when no prefix evaluator runs.
        let body = Self::positional_user_body(&c.func, N)?;
        if c.fake
            || c.magic_name.is_some()
            || c.extra_named
            || N > c.func.num_params() + 1
            || (body.statics.is_empty() && needs_call(body))
        {
            return None;
        }
        let scope = c.func.scope;
        Some(FixedCallback::Closure {
            func: c.func.clone(),
            this: c.this.clone(),
            called_scope: c.called_scope.as_ref().map(|ce| ce.id),
            closure: closure.clone(),
            // The receiver and called scope came from this very closure.
            // Only a missing declaration scope can need a further lookup.
            needs_setup: scope.is_none() && c.scope.is_some(),
            scope,
        })
    }

    #[inline]
    pub(crate) fn resolve_fixed_callback<'a, const N: usize>(
        &mut self,
        value: &Zval,
        fallback: &'a mut Option<Call>,
        needs_call: impl FnOnce(&crate::opcode::OpArrayRef) -> bool,
    ) -> Option<FixedCallback<'a, N>> {
        if let Some(callback) = self.closure_callback(value, needs_call) {
            return Some(callback);
        }
        self.resolve_callback_call(value, fallback)
    }

    // Keep the general callable resolver and the pending Call off the
    // stack of closures that already own their binding.
    #[inline(never)]
    fn resolve_callback_call<'a, const N: usize>(
        &mut self,
        value: &Zval,
        fallback: &'a mut Option<Call>,
    ) -> Option<FixedCallback<'a, N>> {
        let call = self.callable_to_call(self.caller_frame_idx(), value, false)?;
        Some(self.fixed_callback(fallback.insert(call)))
    }

    #[inline]
    pub(crate) fn invoke_call_fixed<const N: usize>(
        &mut self,
        call: &Call,
        args: [Zval; N],
    ) -> Option<Zval> {
        self.invoke_fixed_callback(&self.fixed_callback(call), args)
    }

    /// Each invocation still owns its frame and receiver, including while
    /// suspended in a fiber. An ineligible row follows ordinary SEND rules.
    #[inline]
    pub(crate) fn invoke_fixed_callback<const N: usize>(
        &mut self,
        callback: &FixedCallback<'_, N>,
        args: [Zval; N],
    ) -> Option<Zval> {
        callback.invoker().invoke(self, args)
    }

    fn invoke_bound_callback<const N: usize>(
        &mut self,
        invoker: &CallbackInvoker<'_, N>,
        args: [Zval; N],
    ) -> Option<Zval> {
        let binding = &invoker.binding;
        let func = binding.func;
        if let Some(oa) = binding.body
            && self.direct_user_context()
        {
            if let Some((key, builtin)) = invoker.transform
                && let [value @ (Zval::Str(_) | Zval::Arr(_))] = args.as_slice()
                && binding.this.as_ref().is_none_or(|o| o.gc_idx.get() != 0)
                && self.direct_user_ready()
                && let Some(result) = self.string_transform_leaf(
                    self.frames.len() - 1,
                    func,
                    Operand::Unused,
                    key,
                    builtin,
                    value,
                )
            {
                return Some(result);
            }
            // try_call_frameless_args checks the live event and exit state
            // itself before compiling or consuming any argument. Only the
            // interpreter paths need a separate readiness check.
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            let args = if invoker.frameless_scope {
                let mut args = args;
                if invoker.integer_candidate
                    && let Some(value) = oa.jit().integer_callback(self, func, oa, &mut args)
                {
                    return Some(value);
                }
                let closure_ptr = binding.closure.map_or(0, |c| c.as_ptr() as usize);
                match oa.jit().try_call_frameless_args(
                    self,
                    func,
                    oa,
                    binding.scope,
                    binding.this.as_ref(),
                    closure_ptr,
                    args,
                ) {
                    crate::jit::FramelessCallOutcome::Returned(v) => return Some(v),
                    crate::jit::FramelessCallOutcome::Unwound => return None,
                    crate::jit::FramelessCallOutcome::Skipped(args) => args,
                }
            } else {
                args
            };
            return if self.direct_user_ready() {
                self.invoke_fixed_frame(invoker, oa, args)
            } else {
                self.invoke_callback_fallback(invoker.callback, args)
            };
        }
        self.invoke_callback_fallback(invoker.callback, args)
    }

    // Only the general SEND path needs an owned Call and its unwind cleanup.
    #[inline(never)]
    fn invoke_callback_fallback<const N: usize>(
        &mut self,
        callback: &FixedCallback<'_, N>,
        args: [Zval; N],
    ) -> Option<Zval> {
        let call = match callback {
            FixedCallback::Resolved { call, .. } => *call,
            FixedCallback::Closure { closure, .. } => {
                // Interrupts, observers and stack checks require normal dispatch.
                let call = self.closure_call(closure)?;
                return self.invoke_call_args(call, args);
            }
        };
        // The builtin owns the resolved call. Exact unary scalar callbacks
        // need neither a cloned Call nor a heap argument buffer per row.
        if let [value] = args.as_slice()
            && let Some(builtin) = self.unary_callback_builtin(call)
            && let Some(result) = self.eval_unary_scalar(builtin, value)
        {
            return Some(result);
        }
        self.invoke_call_args(crate::builtins::array::clone_call(call), args)
    }

    // Keep frame construction and its unwind cleanup off the native stack
    // of callbacks that complete in the leaf evaluator or frameless JIT.
    #[inline(never)]
    fn invoke_fixed_frame<const N: usize>(
        &mut self,
        invoker: &CallbackInvoker<'_, N>,
        oa: &crate::opcode::OpArrayRef,
        args: [Zval; N],
    ) -> Option<Zval> {
        let binding = &invoker.binding;
        let count = invoker.slot_count;
        let mut slots = self.slot_pool.frame_with_args(
            count + usize::from(invoker.extra),
            args.into_iter().map(Zval::unref),
        );
        if invoker.extra {
            // Fixed callbacks admit at most one surplus argument.
            slots.swap(N - 1, count);
        }
        // The receive prefix is immutable, but a row can still have holes.
        let entry = slots[..invoker.entry as usize]
            .iter()
            .position(Zval::is_undef)
            .map_or(invoker.entry, |i| i as u32);
        let line = self.frames.last().unwrap().line();
        let mut cold = None;
        if invoker.extra && !Call::extra_scalar(&slots, count) {
            // Owning extras retire after the receiver, as in do_call.
            self.frame_pool
                .cold_mut(&mut cold)
                .args
                .push(slots.pop().unwrap());
        }
        let build = || {
            let mut frame = Frame::new_borrowed(binding.func, slots, binding.scope);
            frame.ip = entry;
            frame.num_args = N as u32;
            if invoker.extra && cold.is_none() {
                frame.flags |= fflags::EXTRA_SCALAR;
            }
            frame.cold = cold;
            frame.this = binding.this.clone();
            frame.set_called_scope(binding.called_scope);
            frame.call_line = line;
            frame
        };
        if binding.needs_setup {
            let mut frame = build();
            self.setup_closure_frame(&mut frame, binding.closure.unwrap().clone());
            return self.execute_nested_frame::<true>(Some(oa), || frame);
        }
        self.execute_nested_frame::<true>(Some(oa), || {
            let mut frame = build();
            frame.closure = binding.closure.cloned();
            frame
        })
    }
}

#[test]
fn callback_frames_preserve_captures_arguments_and_exception_order() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
            class Bound {
                public int $offset = 3;
                function mapper(&$seen) {
                    return function ($v) use (&$seen) {
                        static $count = 0;
                        $seen[] = ++$count;
                        if ($v === 7) throw new Exception('stop');
                        return func_get_args()[0] + $this->offset;
                    };
                }
            }
            $seen = [];
            $f = (new Bound)->mapper($seen);
            for ($i = 0; $i < 80; ++$i) $a = array_map($f, [1, 2]);
            try { array_map($f, [6, 7, 8]); }
            catch (Exception $e) { echo $e->getTrace()[1]['function'], '/'; }
            echo implode(',', $a), '/', end($seen), '/';
            $values = [4, 2, 3];
            usort($values, static fn($a, $b) => $a <=> $b);
            echo implode(',', $values), '/';
            echo implode(',', array_filter($values, static fn($v) => $v > 2));
            "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"array_map/4,5/162/2,3,4/3,4");
}
