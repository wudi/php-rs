//! Calls: INIT_*/SEND_*/DO_FCALL, RECV, RETURN, callables, and calling
//! user code from builtins.

#![forbid(unsafe_code)]

use crate::array::{ArrayHandle, BoxArray};
use std::rc::Rc;

use super::calls_fast::{ConstructorArgs, plain_arguments, positional_slots};
use super::objects::MethodLookup;
use super::{Call, Frame, Vm, fflags};
use crate::args::{ArgumentValues, Arguments};
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::class::ClassEntry;
use crate::compile::expr::{
    SEND_ARGS, SEND_FROM_CALL, SEND_TEMP_WRITE, SEND_THIS, SEND_USER, SEND_VAL_EX,
};
use crate::func::{BuiltinFn, Func, FuncBody, FuncRef, acc};
use crate::object::ZObj;
use crate::opcode::{METHOD_NAME_LOWERCASE, Op, Opcode, Operand, fetch_class};
use crate::zval::{ZRef, ZStr, Zval};

impl Frame {
    /// A relative site can be shared by traits or rebound closures. Key
    /// visibility by lexical scope and dispatch by the late-bound class.
    /// Only cache self:: when lookup and forwarding select the same class.
    #[inline]
    pub(super) fn cached_static_method(&self, op: &Op) -> Option<(Rc<ClassEntry>, usize)> {
        let cache = &self.oa.as_ref()?.static_method_cache;
        if op.op1.is_unused() {
            let ce = self.called_scope.as_ref()?;
            let scope = self.scope.as_ref()?.id;
            let index = cache.get_scoped(op.jmp, ce.id, Some(scope))?;
            Some((ce.clone(), index))
        } else {
            let (cid, index) = cache.get_named(op.jmp)?;
            let ce = self
                .called_scope
                .as_ref()
                .filter(|ce| ce.id == cid)
                .or_else(|| self.scope.as_ref().filter(|ce| ce.id == cid))
                .cloned()
                .unwrap_or_else(|| crate::class::class_by_id(cid));
            Some((ce, index))
        }
    }

    fn cache_static_method(&self, op: &Op, ce: &ClassEntry, name: &[u8], func: &FuncRef) {
        let scope = if op.op1.is_unused() {
            let (Some(scope), Some(called)) = (&self.scope, &self.called_scope) else {
                return;
            };
            if called.id != ce.id {
                return;
            }
            Some(scope.id)
        } else if func.flags & acc::PUBLIC != 0 {
            None
        } else {
            return;
        };
        // Visibility resolution can select an ancestor's private method
        // instead of the method occupying this class's table entry.
        let mut buffer = [0; 64];
        let lc = super::lowercase_lookup_name(name, &mut buffer);
        if let Some((index, _, method)) = ce.methods.get_full(lc.as_ref())
            && FuncRef::ptr_eq(method, func)
            && let Some(oa) = &self.oa
        {
            oa.static_method_cache
                .insert_scoped(op.jmp, ce.id, scope, index);
        }
    }
}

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

enum DirectConstructor<'a> {
    Initialized,
    Frame(&'a super::OpArrayRef),
}

/// A global builtin with positional arguments has no receiver, named
/// arguments or closure to carry through parameter checking and reentry.
struct PositionalBuiltin {
    func: FuncRef,
    args: crate::value_buffer::ValueBuffer,
    dynamic: bool,
}

impl PositionalBuiltin {
    #[inline]
    fn reservation(func: &FuncRef) -> usize {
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
            let accepted = crate::types::mask::MIXED | super::typecheck::plain_type_mask(value);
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

impl Call {
    /// Both prepared JIT entry and ordinary positional dispatch require
    /// the same user body and argument shape.
    #[inline(always)]
    pub(crate) fn positional_user_body(&self) -> Option<&crate::opcode::OpArrayRef> {
        let oa = self.func.op_array()?;
        if self.has_named
            || self.named.is_some()
            || self.magic_name.is_some()
            || self.func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || !oa.auto_globals.is_empty()
        {
            return None;
        }
        Some(oa)
    }

    /// A surplus scalar has no destructor or reference identity. Keep it
    /// after the opcode slots for func_get_args and backtraces. Values
    /// with ownership stay in Arguments to preserve frame destruction order.
    #[inline]
    fn has_extra_scalar(&self, nparams: usize) -> bool {
        !self.func.is_variadic() && Self::extra_scalar(&self.args, nparams)
    }

    #[inline]
    pub(crate) fn extra_scalar(args: &[Zval], nparams: usize) -> bool {
        args.len() == nparams + 1
            && matches!(
                args[nparams],
                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
            )
    }

    #[inline]
    fn take_slots_with_extra(&mut self, num_slots: usize) -> crate::value_buffer::ValueBuffer {
        let extra = self.args.len() - 1;
        let mut slots = self.args.take_frame_slots(num_slots + 1);
        slots.swap(extra, num_slots);
        slots
    }

    /// A plain CV can supply either a snapshot or a writable alias. Keep
    /// special sends and reference diagnostics in op_send.
    #[inline]
    pub(super) fn try_send_positional(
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
            slot if crate::mem::has_reference_headroom() => super::make_ref(slot),
            _ => return false,
        };
        self.push_positional(pool, Zval::Ref(reference));
        true
    }

    /// Only a positional value from a user call can bypass the temporary.
    /// Leave named arguments and reference diagnostics to the SEND handler.
    #[inline]
    pub(super) fn accepts_return_value(&self, send: &Op) -> bool {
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
    fn install_reservation(&mut self, args: crate::value_buffer::ValueBuffer) {
        debug_assert_eq!(self.args.capacity(), 0);
        std::mem::forget(std::mem::replace(&mut self.args, args));
    }

    #[inline]
    fn positional_reservation(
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
    fn append_value_list(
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

/// A resolved closure needs no pending SEND buffer or named argument
/// storage. Keep the same receiver and closure owners as a resolved Call,
/// including across reentry. Other callables borrow the builtin's Call.
pub(crate) enum FixedCallback<'a, const N: usize> {
    Resolved {
        call: &'a Call,
        body: Option<&'a crate::opcode::OpArrayRef>,
        scope: Option<Rc<ClassEntry>>,
    },
    Closure {
        func: FuncRef,
        this: Option<ZObj>,
        called_scope: Option<Rc<ClassEntry>>,
        closure: ZObj,
        scope: Option<Rc<ClassEntry>>,
        needs_setup: bool,
    },
}

struct CallbackBinding<'a> {
    func: &'a FuncRef,
    body: Option<&'a crate::opcode::OpArrayRef>,
    scope: &'a Option<Rc<ClassEntry>>,
    this: &'a Option<ZObj>,
    called_scope: Option<&'a Rc<ClassEntry>>,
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
                scope,
                this: &call.this,
                called_scope: call.called_scope.as_ref().or(scope.as_ref()),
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
                scope,
                this,
                called_scope: called_scope.as_ref().or(scope.as_ref()),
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
                || binding.called_scope.map(|c| c.id) == binding.scope.as_ref().map(|s| s.id),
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

/// Maximum frame depth before "Maximum call stack size" (approximation of
/// the configured stack limit).
pub(super) const MAX_FRAMES: usize = 50_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CallableCheck {
    Quiet,
    Warn,
    NativeMethod,
}

/// " ($name)" for an argument error, empty when the arg has no arg_info
/// (never for the variadic tail, execute_API.c:643).
fn param_suffix(func: &Func, arg_num: usize) -> String {
    match func.arg_name(arg_num) {
        Some(p) => format!(" (${})", p.to_string_lossy()),
        None => String::new(),
    }
}

/// `pass_function`: the dummy callee of `new` on a class with no
/// constructor. Positional arguments are accepted and discarded; a named
/// argument is "Unknown named parameter".
fn pass_func() -> FuncRef {
    FuncRef::new(Func {
        name: ZStr::empty(),
        scope: None,
        flags: acc::USER_ARG_INFO,
        params: Vec::new(),
        required: 0,
        ret_type: None,
        body: FuncBody::Builtin(|_, _| Zval::Null),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    })
}

impl super::FramePool {
    /// Borrow just the cold field so an iterator can update slots while
    /// installing its cursor, even when the buffer needs to grow first.
    #[inline]
    pub(crate) fn cold_mut<'a>(
        &mut self,
        cold: &'a mut Option<Box<super::FrameCold>>,
    ) -> &'a mut super::FrameCold {
        cold.get_or_insert_with(|| self.cold.pop().unwrap_or_default())
    }

    #[inline(never)]
    fn recycle_cold_frame(&mut self, mut cold: Box<super::FrameCold>) {
        if self.cold.len() < 32 && cold.prev.is_none() {
            cold.path = Default::default();
            cold.sym = None;
            cold.sym_before_cvs = 0;
            cold.generator = None;
            cold.iters.clear();
            cold.named_extra = None;
            cold.silence.clear();
            self.cold.push(cold);
        }
    }
}

/// SEND has already established the alias. An exact builtin type needs
/// neither a value copy nor a write back through the reference. Leave
/// coercion, class resolution and callable checks to verify_recv.
#[inline]
pub(crate) fn reference_matches_mask(value: &Zval, mask: u32) -> bool {
    let Zval::Ref(reference) = value else {
        return false;
    };
    let inner = reference.borrow();
    !inner.is_undef() && super::typecheck::plain_type_mask(&inner) & mask != 0
}

#[inline]
pub(super) fn accepts_received_value(
    ty: &crate::types::TypeDecl,
    value: &Zval,
    cache: Option<&std::cell::Cell<u32>>,
) -> bool {
    match value {
        Zval::Ref(_) => reference_matches_mask(value, ty.mask),
        _ => accepts_plain_value_cached(ty, value, cache),
    }
}

/// An exact builtin member satisfies a union even when the declaration
/// also contains class names. Coercion and references stay in the VM.
#[inline]
pub(crate) fn accepts_plain_value_cached(
    ty: &crate::types::TypeDecl,
    value: &Zval,
    cache: Option<&std::cell::Cell<u32>>,
) -> bool {
    if let Zval::Obj(object) = value {
        return accepts_plain_object(ty, object.ce(), cache);
    }
    !value.is_undef() && ty.mask & super::typecheck::plain_type_mask(value) != 0
}

#[inline]
pub(crate) fn accepts_plain_object(
    ty: &crate::types::TypeDecl,
    ce: &ClassEntry,
    cache: Option<&std::cell::Cell<u32>>,
) -> bool {
    if ty.mask & crate::types::mask::OBJECT != 0 {
        return true;
    }
    if let Some(c) = cache
        && ce.id != 0
        && c.get() == ce.id
    {
        return true;
    }
    let ok = accepts_class_member(ty, ce);
    if ok
        && let Some(c) = cache
        && ce.id != 0
    {
        c.set(ce.id);
    }
    ok
}

// Only accept classes that can be resolved without consulting the scope.
#[inline(never)]
fn accepts_class_member(ty: &crate::types::TypeDecl, ce: &ClassEntry) -> bool {
    use crate::types::TypeClass;

    // Resolve the declared bytes once per union member. A successful
    // exact match needs neither the lowercase name nor a folding pass.
    #[inline]
    fn named(ce: &ClassEntry, name: &ZStr) -> bool {
        let bytes = name.as_bytes();
        if (bytes.len() == 4 && bytes.eq_ignore_ascii_case(b"self"))
            || (bytes.len() == 6 && bytes.eq_ignore_ascii_case(b"parent"))
        {
            return false;
        }
        let matches = |class: &ClassEntry| {
            let candidate = &class.name;
            if candidate.len() != bytes.len() {
                return false;
            }
            if ZStr::ptr_eq(candidate, name) {
                return true;
            }
            let actual = candidate.as_bytes();
            actual == bytes || actual.eq_ignore_ascii_case(bytes)
        };
        let mut class = ce;
        loop {
            if matches(class) {
                return true;
            }
            let Some(parent) = class.parent.as_deref() else {
                break;
            };
            class = parent;
        }
        // The linked interface list already includes inherited interfaces.
        ce.interfaces.iter().any(|interface| matches(interface))
    }

    if ty.mask & crate::types::mask::CALLABLE != 0 && ce.magic.invoke.is_some() {
        return true;
    }
    ty.classes.iter().any(|member| match member {
        TypeClass::Name(name) => named(ce, name),
        TypeClass::Inter(names) => names.iter().all(|name| named(ce, name)),
    })
}

impl Vm<'_> {
    // ---- class operands ------------------------------------------------------------------------

    /// Resolve a class operand: Unused + kind (self/parent/static), a
    /// const name, or a dynamic value (string / object).
    pub(crate) fn resolve_class_operand(
        &mut self,
        fi: usize,
        o: Operand,
        kind: u32,
    ) -> Option<Rc<ClassEntry>> {
        match o {
            Operand::Unused => match kind {
                fetch_class::SELF => match self.frames[fi].scope.clone() {
                    Some(s) => Some(s),
                    None => {
                        self.plain_error("Cannot access \"self\" when no class scope is active");
                        None
                    }
                },
                fetch_class::PARENT => match self.frames[fi].scope.clone() {
                    Some(s) => {
                        match s.parent.clone() {
                            Some(p) => Some(p),
                            None => {
                                self.plain_error("Cannot access \"parent\" when current class scope has no parent");
                                None
                            }
                        }
                    }
                    None => {
                        self.plain_error("Cannot access \"parent\" when no class scope is active");
                        None
                    }
                },
                _ => match self.frames[fi].called_scope.clone() {
                    Some(s) => Some(s),
                    None => {
                        self.plain_error("Cannot access \"static\" when no class scope is active");
                        None
                    }
                },
            },
            Operand::Const(i) => {
                let n = self.lit(fi, i);
                let Zval::Str(name) = n else { return None };
                self.lookup_class_or_error(&name)
            }
            o => {
                let v = self.rd(fi, o);
                // the operand read may have run a throwing error handler
                if self.exception.is_some() {
                    return None;
                }
                match v {
                    Zval::Obj(ob) => Some(ob.ce().clone()),
                    Zval::Str(s) => self.lookup_class_or_error(&s),
                    _ => {
                        self.plain_error("Class name must be a valid object or a string");
                        None
                    }
                }
            }
        }
    }

    pub fn lookup_class_or_error(&mut self, name: &[u8]) -> Option<Rc<ClassEntry>> {
        match self.find_class(name) {
            Some(c) => Some(c),
            None => {
                if self.exception.is_none() {
                    let mut m = b"Class \"".to_vec();
                    m.extend_from_slice(name.strip_prefix(b"\\").unwrap_or(name));
                    m.extend_from_slice(b"\" not found");
                    self.throw_error_bytes("Error", &m);
                }
                None
            }
        }
    }

    // ---- INIT -------------------------------------------------------------------------------------

    pub(crate) fn op_init_fcall(&mut self, fi: usize, op: &Op) {
        let Operand::Const(i) = op.op2 else { return };
        // a hit never goes stale: declared functions are never removed
        let opi = self.frames[fi].ip as usize - 1;
        if let Some(f) = self.frames[fi]
            .oa
            .as_ref()
            .and_then(|oa| oa.cached_function(opi))
        {
            self.push_call_with(fi, || Call::new(f));
            return;
        }
        let Zval::Str(name) = self.lit(fi, i) else {
            return;
        };
        let mut f = self.find_function(&name);
        if f.is_none()
            && op.code == Opcode::InitNsFcallByName
            && let Operand::Const(j) = op.op1
            && let Zval::Str(fb) = self.lit(fi, j)
        {
            f = self.find_function(&fb);
        }
        match f {
            Some(f) => {
                if let Some(oa) = self.frames[fi].oa.as_ref() {
                    oa.set_cached_function(opi, f.clone());
                }
                self.push_call_with(fi, || Call::new(f))
            }
            None => {
                let mut m = b"Call to undefined function ".to_vec();
                m.extend_from_slice(&name);
                m.extend_from_slice(b"()");
                self.throw_error_bytes("Error", &m);
            }
        }
    }

    /// `INIT_USER_CALL` (`compile_init_user_func`): the callee is a
    /// runtime callable, so it runs in the caller's frame instead of adding an
    /// internal `call_user_func` frame to the trace.
    pub(crate) fn op_init_user_call(&mut self, fi: usize, op: &Op) {
        let Operand::Const(i) = op.op2 else { return };
        let Zval::Str(name) = self.lit(fi, i) else {
            return;
        };
        let v = self.rd(fi, op.op1);
        if self.exception.is_some() {
            return;
        }
        // ZPP's is_callable (suppressed); the resolver below emits the
        // once-per-call "Use of self/parent/static" deprecation
        if !self.is_callable_at(&v, None, fi, true) {
            let reason = crate::builtins::funcs::validate_reason(self, &v, 1)
                .unwrap_or_else(|| "no array or string given".to_string());
            self.type_error(format!(
                "{}(): Argument #1 ($callback) must be a valid callback, {reason}",
                name.to_string_lossy()
            ));
            return;
        }
        let call = self.callable_to_call(fi, &v, false);
        if self.exception.is_some() {
            // the resolution's deprecation handler threw: is_callable_ex
            // has no error text to report
            self.type_error(format!(
                "{}(): Argument #1 ($callback) must be a valid callback, (null)",
                name.to_string_lossy()
            ));
            return;
        }
        let Some(mut call) = call else { return };
        call.dynamic = true;
        self.push_call(fi, call);
    }

    pub(crate) fn op_init_dynamic_call(&mut self, fi: usize, op: &Op) {
        let frame = &self.frames[fi];
        let ip = frame.ip as usize - 1;
        if let Operand::Cv(i) = op.op2
            && let Zval::Str(name) = &frame.slots[i as usize]
            && self.exception.is_none()
            && let Some(oa) = &frame.oa
            && let Some(func) = oa.cached_dynamic_function(ip, name)
        {
            let mut call = Call::new(func);
            call.dynamic = true;
            self.push_call(fi, call);
            return;
        }
        let v = self.rd(fi, op.op2);
        // INIT_DYNAMIC_CALL checks EG(exception) right after resolving an
        // undefined CV: a throwing __get/error handler wins over "not callable"
        if self.exception.is_some() {
            return;
        }
        if let Some(mut call) = self.callable_to_call(fi, &v, true) {
            if matches!(op.op2, Operand::Cv(_))
                && matches!(&v, Zval::Str(_))
                && call.func.scope.is_none()
                && matches!(call.func.body, FuncBody::User(_))
                && call.magic_name.is_none()
                && call.called_scope.is_none()
                && let Some(oa) = &self.frames[fi].oa
                && let Some(previous) = oa.set_cached_function(ip, call.func.clone())
            {
                let mut fallback = oa.dynamic_call_fallback.borrow_mut();
                if fallback.is_empty() {
                    fallback.resize(oa.ops.len(), None);
                }
                fallback[ip] = Some(previous.downgrade());
            }
            // INIT_DYNAMIC_CALL: every kind, not only a plain name
            call.dynamic = true;
            self.push_call(fi, call);
        }
    }

    /// Resolve a callable value into a pending call (`init_dynamic_call_*`).
    pub fn callable_to_call(
        &mut self,
        fi: usize,
        v: &Zval,
        for_dynamic_call: bool,
    ) -> Option<Call> {
        self.resolve_callable(fi, v, for_dynamic_call, false)
    }

    /// Resolve a callback invoked through PHP's `call_method`. A
    /// receiver supplies the called scope, otherwise the lookup class does.
    #[cfg(all(unix, feature = "ext-ev"))]
    pub(crate) fn callable_to_method_call(&mut self, fi: usize, v: &Zval) -> Option<Call> {
        // PECL checks callability before publishing the callback. This is
        // where PHP reports relative-name deprecations, even on failure.
        if !self.check_callable_at(v, None, fi, CallableCheck::NativeMethod)
            || self.callable_registration_interrupted()
        {
            return None;
        }
        self.resolve_callable(fi, v, false, true)
    }

    // A closure already carries the resolved function, receiver and scope.
    // Keep it out of the name lookup and diagnostic paths for callback rows.
    #[inline]
    fn resolve_callable(
        &mut self,
        fi: usize,
        v: &Zval,
        for_dynamic_call: bool,
        use_lookup_scope: bool,
    ) -> Option<Call> {
        if let Zval::Obj(o) = v
            && let Some(call) = self.closure_call(o)
        {
            return Some(call);
        }
        self.resolve_other_callable(fi, v, for_dynamic_call, use_lookup_scope)
    }

    fn resolve_other_callable(
        &mut self,
        fi: usize,
        v: &Zval,
        for_dynamic_call: bool,
        use_lookup_scope: bool,
    ) -> Option<Call> {
        match v {
            Zval::Str(s) => {
                if let Some(p) = find_double_colon(s) {
                    let cname = ZStr::from_slice(&s[..p]);
                    let mname = &s[p + 2..];
                    let Some(ce) = self.callable_class_ex(&cname, use_lookup_scope) else {
                        self.lookup_class_or_error(&cname);
                        return None;
                    };
                    let c =
                        self.resolve_named_callable(fi, &cname, &ce, mname, use_lookup_scope)?;
                    return self.finish_dynamic_static(for_dynamic_call, c);
                }
                match self.find_function(s) {
                    Some(f) => {
                        let mut c = Call::new(f);
                        c.dynamic = true;
                        Some(c)
                    }
                    None => {
                        let mut m = b"Call to undefined function ".to_vec();
                        m.extend_from_slice(s.strip_prefix(b"\\").unwrap_or(s));
                        m.extend_from_slice(b"()");
                        self.throw_error_bytes("Error", &m);
                        None
                    }
                }
            }
            Zval::Arr(a) => {
                if a.len() != 2 {
                    self.plain_error("Array callback must have exactly two elements");
                    return None;
                }
                let (Some(target), Some(m)) =
                    (a.query_int(0, Zval::deref), a.query_int(1, Zval::deref))
                else {
                    self.plain_error("Array callback has to contain indices 0 and 1");
                    return None;
                };
                if !matches!(target, Zval::Obj(_) | Zval::Str(_)) {
                    self.plain_error("First array member is not a valid class name or object");
                    return None;
                }
                let Zval::Str(mname) = m else {
                    self.plain_error("Second array member is not a valid method");
                    return None;
                };
                match target {
                    Zval::Obj(o) => {
                        if let Some(p) = find_double_colon(&mname) {
                            // [$obj, 'Parent::method']: the member names its
                            // own class (`is_callable_check_func`)
                            let cname = ZStr::from_slice(&mname[..p]);
                            // the member is relative to the object's class
                            let Some(ce) =
                                self.callable_class_in(&cname, true, Some(o.ce().clone()), fi)
                            else {
                                self.lookup_class_or_error(&cname);
                                return None;
                            };
                            if !use_lookup_scope {
                                self.warn_qualified_callable(o.ce(), &mname);
                            }
                            let m2 = &mname[p + 2..];
                            return self.static_call_for(fi, &ce, m2, Some(o.clone()));
                        }
                        self.method_call_for(fi, &o, &mname)
                    }
                    Zval::Str(cname) => {
                        // "self"/"parent"/"static" resolve against this scope
                        let Some(ce) = self.callable_class_ex(&cname, use_lookup_scope) else {
                            self.lookup_class_or_error(&cname);
                            return None;
                        };
                        if let Some(p) = find_double_colon(&mname) {
                            // ["Class", "Parent::method"]: the member names
                            // its own class (`is_callable_check_func`)
                            let qualifier = ZStr::from_slice(&mname[..p]);
                            // the member is relative to the first array member
                            let Some(parent) =
                                self.callable_class_in(&qualifier, true, Some(ce.clone()), fi)
                            else {
                                self.lookup_class_or_error(&qualifier);
                                return None;
                            };
                            if use_lookup_scope && !ce.instance_of(&parent) {
                                return None;
                            }
                            if !use_lookup_scope {
                                self.warn_qualified_callable(&ce, &mname);
                            }
                            let c = self.static_call_for(fi, &parent, &mname[p + 2..], None)?;
                            if use_lookup_scope
                                && c.this.is_some()
                                && c.magic_name.is_none()
                                && !self.callable_binds_this(fi, &cname, &ce)
                                && !self.callable_binds_this(fi, &qualifier, &parent)
                            {
                                return None;
                            }
                            return self.finish_dynamic_static(for_dynamic_call, c);
                        }
                        let c =
                            self.resolve_named_callable(fi, &cname, &ce, &mname, use_lookup_scope)?;
                        self.finish_dynamic_static(for_dynamic_call, c)
                    }
                    _ => {
                        self.plain_error("First array member is not a valid class name or object");
                        None
                    }
                }
            }
            Zval::Obj(o) => {
                let invoke = o.ce().magic.invoke.clone();
                #[cfg(not(target_os = "wasi"))]
                let invoke = crate::builtins::ffi::pointer_invoke_method(o).or(invoke);
                match invoke {
                    Some(f) => {
                        let mut c = Call::new(f);
                        c.this = Some(o.clone());
                        c.called_scope = Some(o.ce().clone());
                        Some(c)
                    }
                    None => {
                        self.plain_error(format!(
                            "Object of type {} is not callable",
                            o.class_name().c_str()
                        ));
                        None
                    }
                }
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.resolve_callable(fi, &v, for_dynamic_call, use_lookup_scope)
            }
            other => {
                self.plain_error(format!(
                    "Value of type {} is not callable",
                    other.type_name()
                ));
                None
            }
        }
    }

    fn resolve_named_callable(
        &mut self,
        fi: usize,
        name: &ZStr,
        ce: &Rc<ClassEntry>,
        method: &[u8],
        use_lookup_scope: bool,
    ) -> Option<Call> {
        let mut call = self.static_call_for(fi, ce, method, None)?;
        if use_lookup_scope {
            // is_callable_check_class only binds an ambient instance
            // to an explicit class name if the registering scope extends it.
            if call.this.is_some()
                && call.magic_name.is_none()
                && !self.callable_binds_this(fi, name, ce)
            {
                return None;
            }
        } else {
            self.forward_relative_scope(fi, name, ce, &mut call);
        }
        Some(call)
    }

    fn callable_binds_this(&self, fi: usize, name: &ZStr, lookup: &Rc<ClassEntry>) -> bool {
        Self::is_relative_callable_class(name)
            || self.scope_of(fi).is_some_and(|scope| {
                scope.instance_of(lookup)
                    && self.frames[fi]
                        .this
                        .as_ref()
                        .is_some_and(|this| this.ce().instance_of(&scope))
            })
    }

    fn is_relative_callable_class(name: &ZStr) -> bool {
        name.eq_ignore_ascii_case(b"self")
            || name.eq_ignore_ascii_case(b"parent")
            || name.eq_ignore_ascii_case(b"static")
    }

    /// A dynamic `Class::method` or `['Class', 'method']` call never forwards
    /// `$this`. A non-static result, including a `__call` trampoline, is an
    /// error (`init_dynamic_call_string` / `_array`).
    fn finish_dynamic_static(&mut self, dynamic: bool, c: Call) -> Option<Call> {
        if dynamic && !c.func.is_static() {
            let shown = match &c.magic_name {
                Some(m) => {
                    let scope = c
                        .func
                        .scope
                        .map(|id| crate::class::class_by_id(id).name.to_string_lossy())
                        .unwrap_or_default();
                    format!("{scope}::{}", m.to_string_lossy())
                }
                None => super::errors::func_display_name(&c.func),
            };
            self.plain_error(format!(
                "Non-static method {shown}() cannot be called statically"
            ));
            return None;
        }
        Some(c)
    }

    /// INIT_METHOD_CALL semantics for an object and method name.
    pub(crate) fn method_call_for(&mut self, fi: usize, o: &ZObj, name: &[u8]) -> Option<Call> {
        if o.ce().has_internal_handlers && self.invalid_method_receiver(o) {
            return None;
        }
        self.resolve_instance_call(fi, o, name, 0)
    }

    fn invalid_method_receiver(&mut self, o: &ZObj) -> bool {
        if crate::builtins::serialize::is_incomplete_obj(o) {
            crate::builtins::serialize::incomplete_throw(self, o, "call a method");
            return true;
        }
        // SPL delegating iterators replace the standard handler entirely
        crate::builtins::spl_iterators::precheck(self, o)
            || crate::builtins::spl_directory::get_method_check(self, o)
    }

    #[inline]
    fn init_literal_method_call(&mut self, fi: usize, o: ZObj, op: &Op) {
        let ce = o.ce();
        if ce.has_internal_handlers && self.invalid_method_receiver(&o) {
            o.drop_borrow();
            return;
        }
        let cache_slot = op.ext & !METHOD_NAME_LOWERCASE;
        let frame = &self.frames[fi];
        let oa = frame.oa.as_ref().unwrap();
        let caller_scope = frame.scope.as_ref().map(|s| s.id);
        if let Some(index) = oa.method_cache.get_scoped(cache_slot, ce.id, caller_scope)
            && let Some((_, function)) = ce.methods.get_index(index)
        {
            // A cache hit keeps the original receiver. Build the pending
            // call in its final slot, after any call-buffer growth.
            let func = function.clone();
            self.push_call_with(fi, || {
                let mut call = Call::new(func);
                call.implicit_this = op.op1.is_unused();
                call.called_scope = Some(o.ce().clone());
                call.this = Some(o);
                call
            });
            return;
        }
        self.init_uncached_literal_method(fi, o, op);
    }

    #[inline(never)]
    fn init_uncached_literal_method(&mut self, fi: usize, o: ZObj, op: &Op) {
        let Some(name) = self.read_method_name(fi, op.op2) else {
            o.drop_borrow();
            return;
        };
        let call = self.resolve_instance_call(fi, &o, &name, op.ext);
        o.drop_borrow();
        if let Some(mut c) = call {
            // A handler may forward the call to a different object.
            c.implicit_this = op.op1.is_unused()
                && c.this
                    .as_ref()
                    .zip(self.frames[fi].this.as_ref())
                    .is_some_and(|(target, caller)| ZObj::ptr_eq(target, caller));
            self.push_call(fi, c);
        }
    }

    fn instance_call(f: FuncRef, o: &ZObj, ce: Rc<ClassEntry>, wants_this: bool) -> Call {
        let mut c = Call::new(f);
        if wants_this {
            c.this = Some(o.clone());
        }
        c.called_scope = Some(ce);
        c
    }

    fn method_wants_this(f: &FuncRef) -> bool {
        #[cfg(not(target_os = "wasi"))]
        if crate::builtins::ffi::wants_this(f) {
            return true;
        }
        !f.is_static()
    }

    fn resolve_instance_call(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &[u8],
        cache_info: u32,
    ) -> Option<Call> {
        let ce = o.ce().clone();
        // FFI resolves C symbols before its builtin methods (for example, memset).
        #[cfg(not(target_os = "wasi"))]
        if ce.lcname.as_bytes() == b"ffi"
            && let Some(function) =
                crate::builtins::ffi::declared_method(o, &ZStr::from_slice(name))
        {
            let mut call = Call::new(function);
            call.this = Some(o.clone());
            call.called_scope = Some(ce);
            return Some(call);
        }
        match self.find_instance_method_in_frame(&ce, name, fi, cache_info) {
            MethodLookup::Found(f) => {
                // XMLReader::open()/XML() get a non-static override
                // (`xmlreader_get_method`), so `$reader->open()` reloads in place
                let wants_this = Self::method_wants_this(&f);
                #[cfg(feature = "ext-libxml")]
                let wants_this = wants_this || crate::builtins::xmlreader::wants_this(&f);
                Some(Self::instance_call(f, o, ce, wants_this))
            }
            MethodLookup::Magic(f) => {
                let mut c = Call::new(f);
                c.this = Some(o.clone());
                c.called_scope = Some(ce);
                c.magic_name = Some(Self::trampoline_name(name));
                Some(c)
            }
            MethodLookup::NotFound => {
                // object handlers may still answer (`closure_get_method`)
                if let Some(f) =
                    crate::builtins::classes::get_method_hook(self, o, &ZStr::from_slice(name))
                {
                    let mut c = Call::new(f);
                    c.this = Some(o.clone());
                    c.called_scope = Some(ce);
                    return Some(c);
                }
                if self.exception.is_some() {
                    return None;
                }
                if let Some((inner, f, magic)) = crate::builtins::spl_iterators::forward(o, name) {
                    let mut c = Call::new(f);
                    if magic {
                        c.magic_name = Some(Self::trampoline_name(name));
                    }
                    if !c.func.is_static() {
                        c.this = Some(inner.clone());
                    }
                    c.called_scope = Some(inner.ce().clone());
                    return Some(c);
                }
                let mut m = b"Call to undefined method ".to_vec();
                m.extend_from_slice(&ce.name);
                m.extend_from_slice(b"::");
                m.extend_from_slice(name);
                m.extend_from_slice(b"()");
                self.throw_error_bytes("Error", &m);
                None
            }
            MethodLookup::Inaccessible(f) => {
                let scope = self.scope_of(fi);
                self.method_access_error(&f, scope.as_ref());
                None
            }
            MethodLookup::Abstract(f) => {
                // an abstract `__callStatic` trampoline reports the requested
                // method, not the trampoline
                let disp = if f.name.as_bytes().eq_ignore_ascii_case(b"__callstatic") {
                    format!("{}::{}", ce.name.c_str(), String::from_utf8_lossy(name))
                } else {
                    super::errors::func_display_name(&f)
                };
                self.plain_error(format!("Cannot call abstract method {disp}()"));
                None
            }
        }
    }

    /// INIT_STATIC_METHOD_CALL semantics (`std_get_static_method`).
    pub(crate) fn static_call_for(
        &mut self,
        fi: usize,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        obj: Option<ZObj>,
    ) -> Option<Call> {
        let scope = self.scope_of(fi);
        // Dropping an unnecessary receiver clone adds a possible GC root.
        // Static methods never take ownership of the caller's $this.
        let receiver = |vm: &Self| obj.or_else(|| vm.frames[fi].this.clone());
        let mut buffer = [0; 64];
        let lc = super::lowercase_lookup_name(name, &mut buffer);
        let f = ce.methods.get(lc.as_ref()).cloned();
        let f = match f {
            Some(f) => {
                // visibility
                let lookup = if f.flags & (acc::PRIVATE | acc::PROTECTED) != 0 {
                    self.find_method_lowercase(ce, &lc, scope.as_ref(), true)
                } else if f.is_abstract() {
                    MethodLookup::Abstract(f.clone())
                } else {
                    MethodLookup::Found(f.clone())
                };
                match lookup {
                    MethodLookup::Found(f) => f,
                    MethodLookup::Magic(_) | MethodLookup::Inaccessible(_) => {
                        // __callStatic/__call fallback for inaccessible methods
                        let this = receiver(self);
                        if let Some(c) = self.magic_static_call(ce, name, this.as_ref()) {
                            return Some(c);
                        }
                        self.method_access_error(&f, scope.as_ref());
                        return None;
                    }
                    MethodLookup::Abstract(f) => {
                        // an abstract `__callStatic` trampoline reports the
                        // method that was asked for, not the trampoline
                        let disp = if f.name.as_bytes().eq_ignore_ascii_case(b"__callstatic")
                            || f.name.as_bytes().eq_ignore_ascii_case(b"__call")
                        {
                            format!("{}::{}", ce.name.c_str(), String::from_utf8_lossy(name))
                        } else {
                            super::errors::func_display_name(&f)
                        };
                        self.plain_error(format!("Cannot call abstract method {disp}()"));
                        return None;
                    }
                    MethodLookup::NotFound => unreachable!(),
                }
            }
            None => {
                let this = receiver(self);
                if let Some(c) = self.magic_static_call(ce, name, this.as_ref()) {
                    return Some(c);
                }
                // a throwing deprecation inside the fallback ends the lookup
                // (`std_get_static_method` returns NULL, handler raises)
                if self.exception.is_some() {
                    return None;
                }
                let mut m = b"Call to undefined method ".to_vec();
                m.extend_from_slice(&ce.name);
                m.extend_from_slice(b"::");
                m.extend_from_slice(name);
                m.extend_from_slice(b"()");
                self.throw_error_bytes("Error", &m);
                return None;
            }
        };
        // `std_get_static_method` (object_handlers.c:2070) runs this
        // check on whichever fbc it found, so the message names the trait's
        // own method; a throwing error handler aborts the call
        if ce.is_trait() {
            self.deprecated(format!(
                "Calling static trait method {}::{} is deprecated, it should only be called on a class using the trait",
                f.scope
                    .map(|s| crate::class::class_by_id(s).name.to_string_lossy())
                    .unwrap_or_else(|| ce.name.to_string_lossy()),
                f.name.to_string_lossy()
            ));
            if self.exception.is_some() {
                return None;
            }
        }
        let mut c = Call::new(f.clone());
        if f.is_static() {
            c.called_scope = Some(ce.clone());
        } else {
            match receiver(self) {
                Some(t) if t.ce().instance_of(ce) => {
                    c.called_scope = Some(t.ce().clone());
                    c.this = Some(t);
                }
                _ => {
                    self.plain_error(format!(
                        "Non-static method {}() cannot be called statically",
                        super::errors::func_display_name(&f)
                    ));
                    return None;
                }
            }
        }
        Some(c)
    }

    fn magic_static_call(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        this: Option<&ZObj>,
    ) -> Option<Call> {
        // get_static_method_fallback: the top-most __call() of the current
        // object wins over the named class's __call()
        if let Some(t) = this
            && t.ce().magic.call.is_some()
            && t.ce().instance_of(ce)
        {
            let callf = t.ce().magic.call.clone().unwrap();
            let mut c = Call::new(callf);
            c.this = Some(t.clone());
            c.called_scope = Some(t.ce().clone());
            c.magic_name = Some(Self::trampoline_name(name));
            return Some(c);
        }
        if let Some(cs) = ce.magic.callstatic.clone() {
            // the check that names the trait runs on whatever fbc the fallback
            // returns, so `Foo::bar()` through a trait's `__callStatic` still
            // reports Foo::bar (object_handlers.c:2070)
            if ce.is_trait() {
                self.deprecated(format!(
                    "Calling static trait method {}::{} is deprecated, it should only be called on a class using the trait",
                    ce.name.to_string_lossy(),
                    String::from_utf8_lossy(name)
                ));
                if self.exception.is_some() {
                    return None;
                }
            }
            let mut c = Call::new(cs);
            c.called_scope = Some(ce.clone());
            c.magic_name = Some(Self::trampoline_name(name));
            return Some(c);
        }
        None
    }

    #[inline(always)]
    pub(crate) fn resolve_scope_ce(
        &self,
        fi: usize,
        sid: crate::class::ClassId,
        called_scope: Option<&Rc<ClassEntry>>,
    ) -> Rc<ClassEntry> {
        if let Some(cs) = called_scope {
            if cs.id == sid {
                return cs.clone();
            }
            let mut cur = cs.parent.as_ref();
            while let Some(p) = cur {
                if p.id == sid {
                    return p.clone();
                }
                cur = p.parent.as_ref();
            }
        }
        if let Some(caller_scope) = self.frames.get(fi).and_then(|f| f.scope.as_ref())
            && caller_scope.id == sid
        {
            return caller_scope.clone();
        }
        crate::class::class_by_id(sid)
    }

    #[inline(always)]
    pub(crate) fn try_fast_do_fcall_user(&mut self, fi: usize, op: &Op) -> bool {
        let Some(call) = self.frames.get(fi).and_then(|frame| frame.calls.last()) else {
            return false;
        };
        // Builtins perform their own interrupt checks in op_do_fcall.
        let Some(oa) = call.positional_user_body() else {
            return false;
        };
        if !self.can_enter_pending_user(fi, op, call, oa) {
            return false;
        }
        self.enter_pending_user(fi, op);
        true
    }

    /// Check the live VM state after classifying the pending user call.
    #[inline(always)]
    pub(crate) fn can_enter_pending_user(
        &self,
        fi: usize,
        op: &Op,
        call: &Call,
        oa: &crate::opcode::OpArrayRef,
    ) -> bool {
        self.can_enter_direct_call()
            // Leave an eligible omission to the normal return shortcut.
            && !(oa.constant_return().is_some() && self.can_return_constant(fi, op.result, call))
            && (self.stack_limit == 0 || crate::vm::stack_position() > self.stack_limit)
    }

    // Builtins also probe the user path. Only reserve space for a Call
    // and its possible frame after all dispatch guards have succeeded.
    #[inline(never)]
    pub(crate) fn enter_pending_user(&mut self, fi: usize, op: &Op) {
        let mut call = self.frames[fi].calls.pop().unwrap();
        let FuncBody::User(oa) = &call.func.body else {
            unreachable!()
        };
        if call.is_ctor
            && call.closure.is_none()
            && let Some(receiver) = &call.this
            && self
                .init_constructor_properties(
                    fi,
                    &call.func,
                    oa,
                    receiver,
                    ConstructorArgs::Prepared(&call.args),
                )
                .is_some()
        {
            // As on RETURN, retire argument CVs before the receiver.
            drop(call.args);
            drop(call.this.take());
            if !op.result.is_unused() {
                self.set(fi, op.result, Zval::Null);
            }
            return;
        }
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        if !call.is_ctor
            && call.closure.is_none()
            && let Some(ret) =
                oa.jit()
                    .try_call_func(self, &call.func, oa, call.this.as_ref(), &mut call.args)
        {
            if call.implicit_this
                && let Some(receiver) = call.this.take()
            {
                receiver.drop_borrow();
            }
            if !op.result.is_unused() {
                self.set(fi, op.result, ret);
            }
            return;
        }
        let oa = oa.clone();
        let scope = call
            .func
            .scope
            .map(|sid| self.resolve_scope_ce(fi, sid, call.called_scope.as_ref()));
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        let can_frameless_pending =
            if op.result.is_unused() || op.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                true
            } else if let Operand::Tmp(dst) = op.result {
                self.frames[fi].slots[dst as usize].is_undef()
            } else {
                false
            };
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        if can_frameless_pending && !call.is_ctor && !call.dynamic && call.closure.is_none() {
            // A call with no SEND has no reservation yet. Keep the logical
            // argument count at zero until either entry takes the locals.
            if call.args.is_empty()
                && call.args.capacity() == 0
                && !oa.is_generator
                && let Some(values) = ArgumentValues::try_stack_capacity(oa.num_slots as usize)
            {
                call.args = crate::value_buffer::ValueBuffer::from_values(values);
            }
            match oa
                .jit()
                .try_call_pending(self, &mut call, &oa, scope.as_ref())
            {
                crate::jit::FramelessCallOutcome::Returned(value) => {
                    drop(call);
                    if op.result.is_unused() || op.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                        drop(value);
                        if self.safepoint.get() & crate::safepoint::DTORS != 0 {
                            self.run_dtors_safe();
                        }
                    } else {
                        self.set(fi, op.result, value);
                    }
                    return;
                }
                crate::jit::FramelessCallOutcome::Unwound => return,
                crate::jit::FramelessCallOutcome::Skipped(()) => {}
            }
        }
        self.install_pending_frame(call, oa, scope, op);
    }

    // Keep frame assembly, extra argument storage and closure setup off the
    // native stack while a compiled pending call runs or materializes.
    #[inline(never)]
    fn install_pending_frame(
        &mut self,
        mut call: Call,
        oa: crate::opcode::OpArrayRef,
        scope: Option<Rc<ClassEntry>>,
        op: &Op,
    ) {
        let num_slots = oa.num_slots as usize;
        let nparams = call.func.num_params();
        let n = call.args.len();
        let called_scope = call.called_scope.take();
        let mut extra_args = None;
        let mut extra_scalar = false;
        let slots = if n == 0 && call.args.is_on_stack() && call.args.capacity() == num_slots {
            // take_frame_slots normally allocates fresh storage for an
            // empty prefix. Reuse the reservation on a compiled entry miss.
            call.args.resize_undef(num_slots);
            call.args
        } else if n <= nparams {
            call.args.take_frame_slots(num_slots)
        } else if !oa.is_generator && call.has_extra_scalar(nparams) {
            extra_scalar = true;
            call.take_slots_with_extra(num_slots)
        } else {
            let mut slots = crate::value_buffer::ValueBuffer::undef(num_slots);
            extra_args = Some(Arguments::take_extras(call.args, &mut slots[..nparams]));
            slots
        };
        let implicit_this = call.implicit_this && !oa.is_generator;
        let entry = if n == 0 {
            0
        } else {
            call.func.prepared_entry(n as u32, &slots)
        };
        let configure = |f: &mut Frame| {
            f.ip = entry;
            if extra_scalar {
                f.flags |= fflags::EXTRA_SCALAR;
            } else if let Some(extra) = extra_args {
                f.args = extra;
            }
            f.num_args = n as u32;
            f.this = call.this;
            if implicit_this {
                f.flags |= fflags::BORROWED_THIS;
            }
            f.called_scope = called_scope.or_else(|| f.scope.clone());
            f.ret_op = op.result;
            f.call_line = op.line;
            if op.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                f.flags |= fflags::RESULT_UNUSED;
            }
            if call.dynamic {
                f.flags |= fflags::DYNAMIC;
            }
            if call.is_ctor {
                f.flags |= fflags::CTOR;
            }
        };
        let Some(closure) = call.closure else {
            self.frames.push_with(|| {
                let mut f = Frame::with_slots_and_scope(call.func, Some(oa), slots, scope);
                configure(&mut f);
                f
            });
            return;
        };
        let mut f = Frame::with_slots_and_scope(call.func, Some(oa), slots, scope);
        configure(&mut f);
        self.setup_closure_frame(&mut f, closure);
        self.frames.push(f);
    }

    #[inline]
    pub(crate) fn frame_cold_mut(&mut self, fi: usize) -> &mut super::FrameCold {
        let state: &mut super::VmState = self;
        state.frame_pool.cold_mut(&mut state.frames[fi].cold)
    }

    #[inline(always)]
    pub(crate) fn push_call(&mut self, fi: usize, call: Call) {
        self.push_call_with(fi, || call);
    }

    #[inline(always)]
    fn push_call_with(&mut self, fi: usize, init: impl FnOnce() -> Call) {
        let state: &mut super::VmState = self;
        state.frames[fi]
            .calls
            .push_pooled_with(&mut state.frame_pool.calls, init);
    }

    #[inline]
    pub(crate) fn pop_or_recycle_frame(&mut self) {
        let fi = self.frames.len() - 1;
        self.pop_or_recycle_frame_used(fi, self.frames[fi].slots.len());
    }

    #[inline(never)]
    pub(crate) fn pop_or_recycle_frame_used(&mut self, fi: usize, used: usize) {
        let state: &mut super::VmState = self;
        let top = state.frames.len() == fi + 1;
        let frame = &mut state.frames[fi];
        // Read both retirement flags before releasing the receiver. The
        // stack allocator must erase an extra scalar on reuse too.
        let used = if frame.flags & fflags::EXTRA_SCALAR != 0 {
            frame.slots.len()
        } else {
            used
        };
        let has_payload = frame.args.has_storage() | frame.closure.is_some();
        frame.release_borrowed_this();
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::retire(frame, used);
        // A leaf has no payload. Only an allocated buffer needs a second
        // capacity check after recycling, since the pool can be full.
        let retained_calls = if frame.calls.capacity() != 0 {
            frame.calls.recycle_into(&mut state.frame_pool.calls);
            frame.calls.capacity() != 0
        } else {
            false
        };
        if top & frame.cold.is_none() & (frame.slots.is_on_stack() | (frame.slots.capacity() == 0))
        {
            if retained_calls | has_payload {
                // Keep the full drop glue in place for frames with payloads.
                // truncate detaches the frame before releasing its owners.
                frame.slots.clamp_frame_len(used);
                state.frames.truncate(fi);
            } else {
                state.frames.pop().unwrap().retire_plain(used);
            }
            return;
        }
        self.recycle_frame_storage(fi, used);
    }

    #[inline(never)]
    fn recycle_frame_storage(&mut self, fi: usize, used: usize) {
        if let Some(cold) = self.frames[fi].cold.take() {
            self.frame_pool.recycle_cold_frame(cold);
        }
        self.frames[fi].slots.clamp_frame_len(used);
        if self.frames[fi].slots.is_on_stack() {
            self.frames.truncate(fi);
            return;
        }
        let slots = std::mem::take(&mut self.frames[fi].slots);
        self.frames.truncate(fi);
        self.slot_pool.recycle(slots);
    }

    pub(crate) fn op_init_method_call(&mut self, fi: usize, op: &Op) {
        let obj = match op.op1 {
            Operand::Unused => match self.this_or_error(fi) {
                Some(t) => Zval::Obj(t),
                None => return,
            },
            o => self.rd(fi, o),
        };
        // INIT_METHOD_CALL re-checks EG(exception) after reading an
        // undefined CV: a throwing error handler wins over the null-deref
        // message ("Undefined variable $foo", not "on null")
        if self.exception.is_some() {
            return;
        }
        let o = match obj {
            Zval::Obj(o) => o,
            other => {
                let Some(name) = self.read_method_name(fi, op.op2) else {
                    return;
                };
                let t = match &other {
                    Zval::Undef | Zval::Null => "null".to_string(),
                    v => v.value_name(),
                };
                let mut m = b"Call to a member function ".to_vec();
                m.extend_from_slice(&name);
                m.extend_from_slice(format!("() on {t}").as_bytes());
                self.throw_error_bytes("Error", &m);
                return;
            }
        };
        if op.ext != 0 {
            self.init_literal_method_call(fi, o, op);
            return;
        }
        let Some(name) = self.read_method_name(fi, op.op2) else {
            o.drop_borrow();
            return;
        };
        if let Some(mut c) = self.method_call_for(fi, &o, &name) {
            c.implicit_this = op.op1.is_unused()
                && c.this
                    .as_ref()
                    .is_some_and(|target| ZObj::ptr_eq(target, &o));
            self.push_call(fi, c);
        }
        // INIT_METHOD_CALL hands a TMP/VAR receiver's reference to the call
        // frame (a plain `GC_DELREF` on the failure paths), so it never marks a
        // possible GC root: a `$f()->method()` temporary must not count.
        o.drop_borrow();
    }

    fn read_method_name(&mut self, fi: usize, operand: Operand) -> Option<ZStr> {
        let Zval::Str(name) = self.rd(fi, operand) else {
            self.plain_error("Method name must be a string");
            return None;
        };
        Some(name)
    }

    /// `get_call_trampoline_func`: the trampoline's `function_name` is the
    /// requested method truncated at its first NUL byte (bug46238), and that
    /// is what `__call`/`__callStatic` receives as `$name`.
    fn trampoline_name(name: &[u8]) -> ZStr {
        ZStr::from_slice(crate::zval::prefix_nul(name))
    }

    pub(crate) fn op_init_static_method_call(&mut self, fi: usize, op: &Op) {
        if op.ext & crate::opcode::PARENT_HOOK != 0 {
            return self.init_parent_hook_call(fi, op);
        }
        if op.jmp != 0
            && let Some((ce, midx)) = self.frames[fi].cached_static_method(op)
            && let Some((_, func)) = ce.methods.get_index(midx)
        {
            let mut c = Call::new(func.clone());
            c.called_scope = Some(ce);
            self.push_call(fi, c);
            return;
        }
        let kind = op.ext & 0xff;
        let Some(ce) = self.resolve_class_operand(fi, op.op1, kind) else {
            return;
        };
        let n = self.rd(fi, op.op2);
        // INIT_STATIC_METHOD_CALL checks EG(exception) after reading the
        // method name (an undefined CV whose error handler threw wins)
        if self.exception.is_some() {
            return;
        }
        let Zval::Str(name) = n else {
            self.plain_error("Method name must be a string");
            return;
        };
        // `compile_static_call` turns a literal `__construct` name into
        // an UNUSED op2, and the handler then calls `ce->constructor`
        // (vm_def.h:3825): no `__callStatic` fallback
        if name.as_bytes().eq_ignore_ascii_case(b"__construct") {
            match ce.magic.ctor.clone() {
                None => {
                    self.plain_error("Cannot call constructor");
                }
                Some(ctor) => {
                    let mut c = Call::new(ctor);
                    // `INIT_STATIC_METHOD_CALL`'s constructor branch
                    // keeps `EX(This)` when it is an instance of the class
                    // (`parent::__construct()` from a child ctor)
                    let this = self.frames[fi].this.clone();
                    // a private constructor is only callable on the object's
                    // own class (vm_def.h:3831)
                    if let Some(t) = &this
                        && Some(t.ce().id) != c.func.scope
                        && c.func.flags & acc::PRIVATE != 0
                    {
                        self.plain_error(format!(
                            "Cannot call private {}::__construct()",
                            ce.name.to_string_lossy()
                        ));
                        return;
                    }
                    if let Some(t) = &this
                        && t.ce().instance_of(&ce)
                        && !c.func.is_static()
                    {
                        c.called_scope = Some(t.ce().clone());
                        c.this = Some(t.clone());
                    } else {
                        c.called_scope = Some(ce.clone());
                    }
                    self.push_call(fi, c);
                }
            }
            return;
        }
        let looked_up = self.static_call_for(fi, &ce, &name, None);
        // `std_get_static_method` hands back NULL after a throwing
        // deprecation, and INIT_STATIC_METHOD_CALL then stops without a
        // second "undefined method" error
        if self.exception.is_some() {
            return;
        }
        let Some(mut c) = looked_up else {
            return;
        };
        if op.jmp != 0
            && !ce.is_trait()
            && c.func.is_static()
            && c.magic_name.is_none()
            && c.this.is_none()
            && c.func.flags & (acc::DEPRECATED | acc::ABSTRACT) == 0
        {
            self.frames[fi].cache_static_method(op, &ce, &name, &c.func);
        }
        // parent::/self::/static:: forward the late static binding scope
        if c.func.is_static() && matches!(op.op1, Operand::Unused) && kind != fetch_class::STATIC {
            if let Some(cs) = self.frames[fi].called_scope.clone()
                && cs.instance_of(&ce)
            {
                c.called_scope = Some(cs);
            }
        } else if c.func.is_static()
            && matches!(op.op1, Operand::Unused)
            && kind == fetch_class::STATIC
        {
            c.called_scope = Some(ce.clone());
        }
        self.push_call(fi, c);
    }

    /// `INIT_PARENT_PROPERTY_HOOK_CALL`: `parent::$prop::get()/set()` in a
    /// property hook. The parent's hook runs, or - when the parent has none -
    /// its backing slot is read/written directly.
    fn init_parent_hook_call(&mut self, fi: usize, op: &Op) {
        let is_set = op.ext & 1 != 0;
        let scope = self.frames[fi].func.scope;
        let Some(parent) = scope.and_then(|s| self.resolve_scope_ce(fi, s, None).parent.clone())
        else {
            self.plain_error("Cannot use \"parent\" when current class scope has no parent");
            return;
        };
        let n = self.rd(fi, op.op1);
        let Some(name) = self.to_zstr(&n) else {
            return;
        };
        let Some(info) = parent.props.get(&name).cloned() else {
            self.plain_error(format!(
                "Undefined property {}::${}",
                parent.name.to_string_lossy(),
                name.to_string_lossy()
            ));
            return;
        };
        if info.flags & acc::PRIVATE != 0 {
            self.plain_error(format!(
                "Cannot access private property {}::${}",
                parent.name.to_string_lossy(),
                name.to_string_lossy()
            ));
            return;
        }
        let mut c = match info.hooks[is_set as usize].clone() {
            Some(h) => Call::new(h),
            None => {
                let f = crate::builtins::parent_hook::trampoline_func(info.ce, &info.name, is_set);
                Call::new(f)
            }
        };
        c.this = self.frames[fi].this.clone();
        c.called_scope = Some(parent);
        self.push_call(fi, c);
    }

    /// Check the argument slots after allocation and class initialization.
    /// If either scheduled work, resume at the normal NEW event boundary
    /// with the object and the pending constructor already installed.
    fn direct_constructor<'a>(
        &self,
        fi: usize,
        cursor: &super::execute::DispatchCursor<'_>,
        ctor: &'a FuncRef,
        receiver: &ZObj,
    ) -> Option<DirectConstructor<'a>> {
        // Internal constructors always need their parameter parser.
        let FuncBody::User(oa) = &ctor.body else {
            return None;
        };
        let len = cursor.op.class_call_span();
        if len == 0
            || cursor.timeout_countdown <= len
            || ctor.flags
                & (acc::PRIVATE
                    | acc::PROTECTED
                    | acc::ABSTRACT
                    | acc::DEPRECATED
                    | acc::NODISCARD
                    | acc::VARIADIC)
                != 0
            || (len - 1) as usize > ctor.params.len()
            || !oa.auto_globals.is_empty()
            || !self.direct_call_context()
            || self.delayed_oom.is_some()
            || self.abandoning
            || !self.can_fuse_next_op(fi, cursor)
        {
            return None;
        }
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            return None;
        }
        let sends = &cursor.ops[cursor.ip + 1..cursor.ip + len as usize];
        // The initializer checks every parameter and operand before its
        // first write. Only a real frame needs the separate SEND walk.
        if sends.len() == ctor.params.len()
            && oa.ops.len() <= 3 * sends.len() + 1
            && self
                .init_constructor_properties(fi, ctor, oa, receiver, ConstructorArgs::Sends(sends))
                .is_some()
        {
            return Some(DirectConstructor::Initialized);
        }
        (sends.is_empty() || plain_arguments(&self.frames[fi], ctor, sends))
            .then_some(DirectConstructor::Frame(oa))
    }

    // Keep autoload and operand diagnostics out of a cached NEW.
    #[inline(never)]
    fn resolve_new_class(&mut self, fi: usize, ip: usize, op: &Op) -> Option<Rc<ClassEntry>> {
        let ce = self.resolve_class_operand(fi, op.op1, op.ext & 0xff)?;
        if matches!(op.op1, Operand::Const(_))
            && let Some(oa) = self.frames[fi].oa.as_ref()
        {
            oa.set_cached_class(ip, &ce);
        }
        Some(ce)
    }

    #[inline(never)]
    fn check_ctor_visibility(&mut self, fi: usize, ctor: &FuncRef, o: &ZObj) -> bool {
        let scope = self.scope_of(fi);
        let ok = if ctor.flags & acc::PRIVATE != 0 {
            scope.as_ref().map(|s| s.id) == ctor.scope
        } else {
            ctor.scope.is_some_and(|s| {
                super::objects::check_protected(
                    &self.resolve_scope_ce(fi, s, Some(o.ce())),
                    scope.as_ref(),
                )
            })
        };
        if !ok {
            self.release_failed_ctor(o, fi);
            let from = match &scope {
                Some(s) => format!("scope {}", s.name.c_str()),
                None => "global scope".into(),
            };
            self.plain_error(format!(
                "Call to {} {}() from {from}",
                super::objects::visibility_str(ctor.flags),
                super::errors::func_display_name(ctor)
            ));
        }
        ok
    }

    pub(crate) fn op_new(&mut self, fi: usize, cursor: &mut super::execute::DispatchCursor<'_>) {
        let op = cursor.op;
        let ip = cursor.ip;
        let ce = if matches!(op.op1, Operand::Const(_))
            && let Some(ce) = self.frames[fi].oa.as_ref().unwrap().cached_class(ip)
        {
            ce
        } else {
            let Some(ce) = self.resolve_new_class(fi, ip, op) else {
                return;
            };
            ce
        };
        // Match instantiate's ordinary allocation guard on every hit.
        // Native allocation and deferred defaults still go through it.
        let o = if ce.plain_instantiation && ce.defaults_ready.get() && ce.statics_ready.get() {
            let o = ZObj::from_defaults_owned(ce);
            if self.exception.is_some() {
                return;
            }
            o
        } else {
            let Some(o) = self.instantiate(&ce) else {
                return;
            };
            o
        };
        // A constructor's `$this` is a second handle, and dropping it roots
        // the object (PHP does the same). With no constructor the result is
        // the only handle: cloning and then dropping this one would root an
        // object PHP leaves unrooted (`bug70805` fills the buffer two early).
        match &o.ce().magic.ctor {
            None => {
                self.set(fi, op.result, Zval::Obj(o));
                // `pass_function`: no constructor still evaluates the
                // arguments. Zero arguments skip straight past DO_FCALL.
                let next_is_call = op.class_call_span() == 1
                    || cursor
                        .ops
                        .get(ip + 1)
                        .is_some_and(|o| o.code == Opcode::DoFcall);
                if next_is_call {
                    self.frames[fi].ip = op.jmp;
                } else {
                    let pass = pass_func();
                    self.push_call_with(fi, || Call::new(pass));
                }
            }
            Some(ctor) => {
                self.set(fi, op.result, Zval::Obj(o.clone()));
                if ctor.flags & (acc::PRIVATE | acc::PROTECTED) != 0
                    && !self.check_ctor_visibility(fi, ctor, &o)
                {
                    return;
                }
                if let Some(plan) = self.direct_constructor(fi, cursor, ctor, &o) {
                    let len = op.class_call_span();
                    let end = ip + len as usize;
                    let sends = &cursor.ops[ip + 1..end];
                    let call = &cursor.ops[end];
                    self.frames[fi].ip = end as u32 + 1;
                    cursor.op = call;
                    cursor.ip = end;
                    cursor.timeout_countdown -= len;
                    let DirectConstructor::Frame(oa) = plan else {
                        return;
                    };
                    // Only a real frame needs its own function and code owners.
                    let oa = oa.clone();
                    let ctor = ctor.clone();
                    let slots = positional_slots(&self.frames[fi], sends, oa.num_slots as usize);
                    let ce = o.ce().clone();
                    let scope = ctor
                        .scope
                        .map(|sid| self.resolve_scope_ce(fi, sid, Some(&ce)));
                    self.frames.push_with(|| {
                        let mut frame = Frame::with_slots_and_scope(ctor, Some(oa), slots, scope);
                        frame.num_args = len - 1;
                        if frame.num_args != 0 {
                            frame.ip = frame.func.positional_entry(frame.num_args);
                        }
                        frame.this = Some(o);
                        frame.called_scope = Some(ce);
                        frame.flags |= fflags::CTOR;
                        frame.ret_op = call.result;
                        frame.call_line = call.line;
                        if call.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                            frame.flags |= fflags::RESULT_UNUSED;
                        }
                        frame
                    });
                    return;
                }
                let ctor = ctor.clone();
                let ce = o.ce().clone();
                self.push_call_with(fi, || {
                    let mut call = Call::new(ctor);
                    call.this = Some(o);
                    call.called_scope = Some(ce);
                    call.is_ctor = true;
                    call
                });
            }
        }
    }

    // ---- SEND -------------------------------------------------------------------------------------

    fn param_index(f: &Func, name: &[u8]) -> Option<usize> {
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
    pub(super) fn try_property_path(&mut self, fi: usize, ops: &[Op], ip: usize) -> Option<u32> {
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
            && (!matches!(cold.path.base, super::PathBase::None) || !cold.path.segs.is_empty())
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
        let (locals, temps) = frame.slots.split_at_mut(split);
        let object = match (begin.ext, begin.op1) {
            (path_base::THIS, Operand::Unused) => frame.this.as_ref()?,
            (path_base::VAR, Operand::Cv(i)) => match &locals[i as usize] {
                Zval::Obj(o) => o,
                _ => return None,
            },
            _ => return None,
        };
        let oa = frame.oa.as_ref()?;
        let literals = &oa.literals;
        let scope = frame.scope.as_ref().map(|scope| scope.id);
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
            let index = super::objects::path_property_slot(object, scope, oa, property, false)?;
            let value = super::objects::defined_property(object, index)?;
            call.push_positional(&mut state.slot_pool, value);
            return Some(3);
        }

        let index = super::execute::local_or_literal_int(locals, literals, use_op.op2);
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
        let slot = super::objects::path_property_slot(object, scope, oa, property, true)?;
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
            super::execute::can_release_slot(old).then(take_value)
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
            && (!matches!(cold.path.base, super::PathBase::None) || !cold.path.segs.is_empty())
        {
            return false;
        }
        let Some(call) = frame.calls.last_mut() else {
            return false;
        };
        let argno = (ops[end].ext & SEND_ARGS) as usize;
        if argno == 0 || call.magic_name.is_some() || call.func.arg_by_ref(argno - 1) {
            return false;
        }
        let key_op = ops[end - 1].op2;
        let key = match key_op {
            Operand::Const(i) => &frame.oa.as_ref().unwrap().literals[i as usize],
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
            super::execute::DimensionRead::Read.query(&frame.slots[src as usize], key)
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
            let Some(slot) = super::objects::path_property_slot(
                object,
                frame.scope.as_ref().map(|s| s.id),
                frame.oa.as_ref().unwrap(),
                &ops[ip + 1],
                false,
            ) else {
                return false;
            };
            let props = object.props.borrow();
            super::execute::DimensionRead::Read.query(&props[slot], key)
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
        let literals = &frame.oa.as_ref().unwrap().literals;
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
                            super::errors::func_display_name(&func),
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
                    let pname = match func.arg_name(shown) {
                        Some(p) => format!(" (${})", p.to_string_lossy()),
                        None => String::new(),
                    };
                    self.plain_error(format!(
                        "{}(): Argument #{}{} could not be passed by reference",
                        super::errors::func_display_name(&func),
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
                            Zval::Ref(super::make_ref(&mut self.frames[fi].slots[i as usize]))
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
        if matches!(path.segs.first(), Some(super::Seg::Dim(None))) {
            self.plain_error("Cannot use [] for reading");
            return Zval::Null;
        }
        let mut borrowed = matches!(path.base, super::PathBase::Slot(_) | super::PathBase::This);
        let mut cur = match path.base {
            super::PathBase::Slot(i) => {
                let v = &self.frames[fi].slots[i as usize];
                if v.is_undef() {
                    self.undefined_cv(fi, i);
                    Zval::Null
                } else {
                    v.deref()
                }
            }
            super::PathBase::Value(v) => v.unref(),
            super::PathBase::This => match self.this_or_error(fi) {
                Some(t) => Zval::Obj(t),
                None => return Zval::Null,
            },
            super::PathBase::Static(cell, info) => {
                // FETCH_STATIC_PROP_FUNC_ARG dispatches to the R handler,
                // which rejects an unset typed static (`execute.c:3809`)
                let v = cell.borrow().deref();
                if v.is_undef() && info.ty.is_some() {
                    self.uninit_static_prop(&info);
                    return Zval::Null;
                }
                v
            }
            super::PathBase::VarVar(n) => self.fetch_var_by_name(fi, &n, false, false),
            super::PathBase::Global(n) => self.fetch_var_by_name(0, &n, false, true),
            super::PathBase::None => return Zval::Null,
        };
        for seg in path.segs {
            let next = match seg {
                super::Seg::Dim(Some(k)) => Some(self.fetch_dim_read(&cur, &k, false)),
                super::Seg::Dim(None) => {
                    self.plain_error("Cannot use [] for reading");
                    None
                }
                super::Seg::DimCv(i) => {
                    // container `cur` is already a copy; the undefined-offset
                    // warning runs against that copy, not the live variable
                    let k = self.rd(fi, Operand::Cv(i));
                    self.exception
                        .is_none()
                        .then(|| self.fetch_dim_read(&cur, &k, false))
                }
                super::Seg::Obj(n) => self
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
                    super::errors::func_display_name(&func),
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
            .update(key, super::make_ref)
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
                    super::errors::func_display_name(&func)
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

    // ---- DO_FCALL -----------------------------------------------------------------------------------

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
    pub(super) fn try_adjacent_positional_builtin(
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
        let literals = &frame.oa.as_ref().unwrap().literals;
        let read = |send: &Op| match send.op1 {
            Operand::Cv(i) => &frame.slots[i as usize],
            Operand::Const(i) => &literals[i as usize],
            _ => unreachable!(),
        };
        if func.flags & acc::FAST_STRING_QUERY != 0 {
            if !by_value {
                return false;
            }
            let Some(result) =
                super::calls_fast::borrowed_string_query(&func, sends.iter().map(read))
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
                    frame.args.share()
                } else {
                    if !self.finish_positional_checks(idx, checked, n) {
                        self.frames.pop();
                        return;
                    }
                    self.frames[idx].args.share()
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
            super::gc::suppress_roots(|| drop(call));
        }
        if let Operand::Tmp(dst) = op.result
            && let Some(value) = value
        {
            let slot = &mut self.frames[fi].slots[dst as usize];
            if super::execute::slot_is_safe_overwrite(slot) {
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
        let args = &mut frame.args;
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
        let func = frame.func.clone();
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
                    && super::execute::slot_is_safe_overwrite(&out.borrow()) =>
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
                && super::execute::slot_is_safe_overwrite(&out.borrow())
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
                        if !r.has_sources()
                            && super::execute::slot_is_safe_overwrite(&r.borrow()) =>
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
                        if !r.has_sources()
                            && super::execute::slot_is_safe_overwrite(&r.borrow()) =>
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
                || c.this.as_ref().is_some_and(|o| o.gc_idx.get() == 0)
            {
                None
            } else {
                self.checked_string_transform(&c.func, crate::zval::Ty::String)
            }
        };
        if let Some(result) = builtin.and_then(|b| self.map_string_closure(callback, input, b)) {
            return Some(BuiltinDispatch::Return(result));
        }
        Some(BuiltinDispatch::Map(callback.clone(), input.clone()))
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
                let bound = super::calls_fast::unary_scalar_bound(builtin, text.len())?;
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
        let func = if let Some(name) = &call.magic_name {
            let mut f = (*call.func).clone();
            f.name = name.clone();
            FuncRef::new(f)
        } else {
            call.func.clone()
        };
        let scope = func
            .scope
            .map(|id| self.resolve_scope_ce(fi, id, call.called_scope.as_ref()));
        let mut f = Frame::with_slots_and_scope(func, None, Default::default(), scope);
        f.args = call.args.into();
        f.num_args = f.args.len() as u32;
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
                        None => super::errors::func_display_name(func),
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
                let oa = oa.clone();
                let nparams = func.num_params();
                let n = call.args.len();
                let called_scope = call.called_scope.take();
                let scope = func
                    .scope
                    .map(|sid| self.resolve_scope_ce(fi, sid, called_scope.as_ref()));
                // Positional/named parameter slots already have the compiler's
                // CV order. Move their exclusively owned buffer into the frame
                // instead of allocating a second vector and moving each zval.
                let extra_scalar = n > nparams
                    && !call.has_named
                    && call.named.is_none()
                    && magic_name.is_none()
                    && !oa.is_generator
                    && call.has_extra_scalar(nparams);
                let mut f = if (n <= nparams || extra_scalar) && oa.auto_globals.is_empty() {
                    let slots = if extra_scalar {
                        call.take_slots_with_extra(oa.num_slots as usize)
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
                    let mut f = Frame::with_slots_and_scope(call.func, Some(oa), slots, scope);
                    f.ip = entry;
                    if extra_scalar {
                        f.flags |= fflags::EXTRA_SCALAR;
                    }
                    f
                } else {
                    let mut f = Frame::with_slots_and_scope(
                        call.func,
                        Some(oa.clone()),
                        crate::value_buffer::ValueBuffer::undef(oa.num_slots as usize),
                        scope,
                    );
                    for &i in &oa.auto_globals {
                        let r = self.var_ref(0, oa.vars[i as usize].as_bytes());
                        f.slots[i as usize] = Zval::Ref(r);
                    }
                    if oa.auto_globals.is_empty() {
                        f.args = Arguments::take_extras(call.args, &mut f.slots[..nparams]);
                    } else {
                        let mut args = call.args.into_iter();
                        for i in 0..n.min(nparams) {
                            f.slots[i] = args.next().unwrap();
                        }
                        f.args = ArgumentValues::from_exact_iter(args).into();
                    }
                    f
                };
                f.num_args = n as u32;
                if let Some(named) = call.named.take() {
                    f.cold_mut().named_extra = Some(named);
                }
                f.this = call.this.take();
                if call.implicit_this && f.oa.as_ref().is_some_and(|oa| !oa.is_generator) {
                    f.flags |= fflags::BORROWED_THIS;
                }
                f.called_scope = called_scope.or_else(|| f.scope.clone());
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
                    super::errors::func_display_name(func)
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
        let scope = func.scope.map(|id| {
            let called = call
                .called_scope
                .as_ref()
                .or_else(|| call.this.as_ref().map(ZObj::ce));
            self.resolve_scope_ce(fi, id, called)
        });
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
        frame.called_scope = call.called_scope.or_else(|| frame.scope.clone());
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
            let scope_name = self.frames[idx].scope.as_ref().map(|ce| ce.name.clone());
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
        scope: Option<Rc<ClassEntry>>,
        (call_line, unused): (u32, bool),
        supplied: usize,
    ) -> &mut Frame {
        // Only the immediate caller's declare(strict_types) applies.
        let caller = self.frames.get(fi);
        let strict = caller
            .and_then(|f| f.oa.as_ref())
            .is_some_and(|o| o.strict_types);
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
        self.frames.push_with(|| {
            let mut frame = Frame::with_slots_and_scope(func, None, Default::default(), scope);
            frame.flags = flags;
            frame.num_args = num_args;
            frame.args = args;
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
            frame.args.push_defaults(&frame.func.params[n..fixed]);
        }
    }

    #[inline]
    fn invoke_builtin_handler(&mut self, idx: usize, handler: BuiltinFn) -> Zval {
        let mut args = self.frames[idx].args.share();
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
        let args = std::mem::take(&mut frame.args);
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
        let scope = self.frames[idx].scope.take();
        self.retire_builtin_frame(idx, args);
        self.assign_promoted_params(&receiver, func, &saved, scope.as_ref());
        drop(receiver);
    }

    #[inline(always)]
    fn retire_builtin_frame(&mut self, idx: usize, args: Arguments) {
        // vm_stack_free_args precedes OBJ_RELEASE(call->This).
        args.retire_builtin(&mut self.args_pool);
        if self.frames.len() == idx + 1 {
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
        scope: Option<&Rc<ClassEntry>>,
    ) {
        for (i, p) in f.params.iter().enumerate() {
            if p.promoted == 0 {
                continue;
            }
            let Some(v) = args.get(i) else { continue };
            self.write_property_scoped(o, &p.name, v.clone(), scope, false);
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
            for i in 0..caller.args.len() {
                if caller.args.get(i).is_some_and(
                    |v| matches!(&*v, Zval::Obj(x) if crate::object::ZObj::ptr_eq(x, o)),
                ) {
                    drop(caller.args.replace(i, Zval::Undef));
                }
            }
        }
    }

    pub(crate) fn run_dtors_safe(&mut self) {
        let saved = self.exception.take();
        self.run_dtors();
        if let Some(prev) = saved {
            match self.exception.clone() {
                Some(cur) => super::errors::set_previous(&cur, &prev),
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
                super::E::USER_DEPRECATED
            } else {
                super::E::DEPRECATED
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
                super::E::USER_WARNING
            } else {
                super::E::WARNING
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

    /// `Z_PARAM_VARIADIC_WITH_NAMED`: these builtins forward unknown names.
    fn consumes_extra_named(func: &Func) -> bool {
        let n = func.name.as_bytes();
        if func.scope.is_none() && n.eq_ignore_ascii_case(b"call_user_func") {
            return true;
        }
        let Some(scope) = func.scope else {
            return false;
        };
        let ce = crate::class::class_by_id(scope);
        let lc = ce.lcname.as_bytes();
        (lc == b"closure"
            && (n.eq_ignore_ascii_case(b"call") || n.eq_ignore_ascii_case(b"__invoke")))
            || (lc == b"reflectionfunction" && n.eq_ignore_ascii_case(b"invoke"))
            || (lc == b"reflectionmethod" && n.eq_ignore_ascii_case(b"invoke"))
            || (lc == b"reflectionclass" && n.eq_ignore_ascii_case(b"newinstance"))
    }

    #[inline(always)]
    pub(crate) fn bundled_function_semantics(&self, func: &Func) -> bool {
        if matches!(func.body, FuncBody::Native(_)) {
            return false;
        }
        if func.scope.is_none() {
            return !self.extensions.is_custom_function(func.name.as_bytes());
        }
        if !self.extensions.has_custom_classes() {
            return true;
        }
        if func.trait_scope.is_some()
            && func.declaration_origin().is_some_and(|(scope, _)| {
                self.extensions
                    .class_definition(crate::class::class_by_id(scope).lcname.as_bytes())
                    .is_some()
            })
        {
            return false;
        }
        match func.scope {
            Some(scope) => self
                .extensions
                .class_definition(crate::class::class_by_id(scope).lcname.as_bytes())
                .is_none(),
            None => !self.extensions.is_custom_function(func.name.as_bytes()),
        }
    }

    /// Fold only registered integers. The request table takes precedence,
    /// but only entries from the immutable startup table can be reused.
    fn builtin_flags(&self, expr: &crate::constexpr::CExpr, stable: &mut bool) -> Option<i64> {
        use crate::constexpr::CExpr;
        match expr {
            CExpr::Binary(php_ast::BinOp::BitOr, left, right, _) => {
                Some(self.builtin_flags(left, stable)? | self.builtin_flags(right, stable)?)
            }
            CExpr::Lit(Zval::Long(value)) => Some(*value),
            CExpr::Const { name, .. } => {
                let key = name.strip_prefix(b"\\").unwrap_or(name);
                let entry = if let Some(local) = self.constants.get(key) {
                    *stable = false;
                    local
                } else if let Some(builtin) = self.builtin_constants.map.get(key) {
                    builtin
                } else {
                    // A namespace may need canonicalization. Keep this rare
                    // case on the ordinary lookup path.
                    *stable = false;
                    self.find_constant_entry(name)?
                };
                let Zval::Long(value) = entry.value else {
                    return None;
                };
                Some(value)
            }
            _ => None,
        }
    }

    /// The declaration owns the expression. A weak owner distinguishes
    /// reused addresses and forces a fresh identity on FuncRef::make_mut.
    /// Keep no PHP values or function bodies alive between requests.
    fn builtin_integer_default(
        &self,
        func: &FuncRef,
        index: usize,
        expr: &crate::constexpr::CExpr,
    ) -> Option<i64> {
        struct Entry {
            request: u64,
            constants: std::rc::Weak<super::BuiltinConstants>,
            local_count: usize,
            func: crate::func::WeakFuncRef,
            index: usize,
            value: i64,
        }
        const SLOTS: usize = 16;
        thread_local! {
            static DEFAULTS: std::cell::RefCell<[Option<Entry>; SLOTS]> =
                const { std::cell::RefCell::new([const { None }; SLOTS]) };
        }
        let slot = ((func.as_ptr() as usize >> 4) ^ index) % SLOTS;
        DEFAULTS.with_borrow_mut(|entries| {
            if let Some(hit) = &entries[slot]
                && hit.request == self.request_identity
                && hit.index == index
                && hit.local_count == self.constants.len()
                && hit.constants.as_ptr() == Rc::as_ptr(&self.builtin_constants)
                && hit
                    .func
                    .upgrade()
                    .is_some_and(|f| FuncRef::ptr_eq(&f, func))
            {
                return Some(hit.value);
            }

            // define_constant_ex rejects shadowing startup entries. Recheck
            // after preload inserts request constants. Custom registries
            // install directly into the request table and never qualify.
            let mut stable = true;
            let value = self.builtin_flags(expr, &mut stable)?;
            if stable {
                entries[slot] = Some(Entry {
                    request: self.request_identity,
                    constants: Rc::downgrade(&self.builtin_constants),
                    local_count: self.constants.len(),
                    func: func.downgrade(),
                    index,
                    value,
                });
            }
            Some(value)
        })
    }

    /// Internal defaults suppress constant deprecations. Leave lazy
    /// registration and missing names to the evaluator outside cache borrows.
    fn builtin_default(&mut self, func: &FuncRef, index: usize) -> Option<Zval> {
        use crate::constexpr::CExpr;
        let default = func.params[index].default.as_ref()?;
        match default {
            CExpr::Lit(value) => Some(value.clone()),
            CExpr::Array(items, _) if items.is_empty() => Some(Zval::new_arr()),
            CExpr::Const { .. } | CExpr::Binary(php_ast::BinOp::BitOr, ..)
                if self.exception.is_none()
                    && let Some(value) = self.builtin_integer_default(func, index, default) =>
            {
                Some(Zval::Long(value))
            }
            CExpr::Const { name, .. } if let Some(entry) = self.find_constant_entry(name) => {
                Some(entry.value.clone())
            }
            _ => {
                let saved = std::mem::replace(&mut self.const_eval_silent, true);
                let value = self.eval_const_expr(default, None, None);
                self.const_eval_silent = saved;
                value
            }
        }
    }

    /// ZPP for builtins: argument count, named-arg defaults, type coercion.
    /// Coerces the args of frame `idx` in place (no per-call clone).
    fn prepare_builtin_args(
        &mut self,
        func: &FuncRef,
        idx: usize,
        named: Option<&ZArray>,
        strict: bool,
        bundled: bool,
    ) -> bool {
        let nparams = func.num_params();
        let variadic = func.is_variadic();
        let required = func.required as usize;
        // The frame records the supplied count before any defaults are appended.
        let n = self.frames[idx].num_args as usize;
        // formatted lazily: only the error paths below need it
        let fname = || super::errors::func_display_name(func);
        // a builtin that runs its own ZPP (ReflectionMethod::invoke*)
        let own_zpp = bundled && crate::builtins::zpp_skipped(func);
        #[cfg(all(unix, feature = "ext-ev"))]
        let own_zpp = own_zpp || (!bundled && crate::builtins::ev::uses_native_parameters(func));
        // An `UNKNOWN` parameter default leaves arity validation to the
        // native handler's parameter parser.
        let (min_args, max_args) = if bundled {
            crate::builtins::zpp_arity(func, n).unwrap_or((required, nparams))
        } else {
            #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
            {
                crate::builtins::redis_zpp_arity(self, func).unwrap_or((required, nparams))
            }
            #[cfg(not(all(not(target_os = "wasi"), feature = "ext-redis")))]
            {
                (required, nparams)
            }
        };
        if func.flags & acc::USER_ARG_INFO == 0
            && !own_zpp
            && (n < min_args || (!variadic && n > max_args))
        {
            let (bound, count) = if !variadic && min_args == max_args {
                ("exactly", min_args)
            } else if n < min_args {
                ("at least", min_args)
            } else {
                ("at most", max_args)
            };
            if bundled {
                #[cfg(feature = "ext-intl")]
                crate::builtins::intl::zpp_failed(self, func);
            }
            self.throw_error(
                "ArgumentCountError",
                format!(
                    "{}() expects {bound} {count} argument{}, {n} given",
                    fname(),
                    if count == 1 { "" } else { "s" }
                ),
            );
            return false;
        }
        // named-arg gaps + defaults past the passed args: a defaulted param
        // beyond args.len() must be filled too (vm callers of
        // INIT_FUNC with defaults; addFromString's FL_OVERWRITE hid this
        // as ER_EXISTS before). invoke/invokeArgs parse their own args.
        let defaults_end = if own_zpp || !bundled && min_args < required {
            n
        } else {
            nparams
        };
        let mut i = n;
        while i < defaults_end {
            let p = &func.params[i];
            let first = match &p.default {
                Some(crate::constexpr::CExpr::Lit(value)) => value.clone(),
                // the `= UNKNOWN` cvalue sentinel is not a real default:
                // the arg stays absent and the body reads it as not passed
                // (array_keys' $filter_value, mt_rand()). Later positional
                // params must not be filled either — a pushed default would
                // shift the vec and turn has_arg(args, i) true for the
                // sentinel slot.
                Some(crate::constexpr::CExpr::Const { name, .. })
                    if name.as_bytes() == b"UNKNOWN" =>
                {
                    break;
                }
                Some(_) => {
                    let Some(v) = self.builtin_default(func, i) else {
                        return false;
                    };
                    v
                }
                None => {
                    self.throw_error(
                        "ArgumentCountError",
                        format!(
                            "{}(): Argument #{} (${}) not passed",
                            fname(),
                            i + 1,
                            p.name.to_string_lossy()
                        ),
                    );
                    return false;
                }
            };
            i += 1;
            // Append the following literals with the resolved value, but
            // publish the entire run before any expression can reenter.
            let start = i;
            while i < defaults_end
                && matches!(
                    func.params[i].default,
                    Some(crate::constexpr::CExpr::Lit(_))
                )
            {
                i += 1;
            }
            self.frames[idx]
                .args
                .push_default_run(Some(first), &func.params[start..i]);
        }
        if n == 0 && named.is_none() {
            return true;
        }
        // A hole can run a default expression and invalidate earlier type
        // checks. Only reuse the prefix when all supplied slots were defined.
        let supplied = n.min(nparams);
        let (defined, checked) =
            if bundled && !own_zpp && func.flags & acc::CUSTOM_ARGUMENT_CHECK == 0 {
                Self::builtin_prefix(&self.frames[idx].args, func, n, supplied)
            } else {
                (
                    self.frames[idx]
                        .args
                        .matching_prefix(supplied, |v| !v.is_undef()),
                    0,
                )
            };
        if (defined < supplied || named.is_some())
            && !self.prepare_builtin_named(func, idx, defined..supplied, named, bundled)
        {
            return false;
        }
        own_zpp || checked == n || self.coerce_builtin_args(func, idx, checked..n, strict, bundled)
    }

    // Only named arguments can leave gaps or supply undeclared names.
    // A gap can evaluate PHP, so read each remaining slot again in order.
    #[inline(never)]
    fn prepare_builtin_named(
        &mut self,
        func: &FuncRef,
        idx: usize,
        remaining: std::ops::Range<usize>,
        named: Option<&ZArray>,
        bundled: bool,
    ) -> bool {
        let fname = || super::errors::func_display_name(func);
        for i in remaining {
            let p = &func.params[i];
            if !self.frames[idx].args.is_defined(i) {
                if crate::builtins::zpp_unknown_default(p) {
                    self.throw_error(
                        "ArgumentCountError",
                        format!(
                            "{}(): Argument #{} (${}) must be passed explicitly, because the default value is not known",
                            fname(),
                            i + 1,
                            p.name.to_string_lossy()
                        ),
                    );
                    return false;
                }
                match &p.default {
                    Some(_) => {
                        let Some(v) = self.builtin_default(func, i) else {
                            return false;
                        };
                        drop(self.frames[idx].args.replace(i, v));
                    }
                    None => {
                        self.throw_error(
                            "ArgumentCountError",
                            format!(
                                "{}(): Argument #{} (${}) not passed",
                                fname(),
                                i + 1,
                                p.name.to_string_lossy()
                            ),
                        );
                        return false;
                    }
                }
            }
        }
        // `Z_PARAM_VARIADIC` rejects a name nobody declares
        // (`unexpected_extra_named_error`). `Z_PARAM_VARIADIC_WITH_NAMED`
        // (call_user_func, Closure::call, Reflection invoke/newInstance)
        // collects those names and forwards them.
        if let Some(named) = named
            && !named.is_empty()
            && !(bundled && Self::consumes_extra_named(func))
        {
            for (k, _) in named.iter() {
                let Key::Str(name) = &*k else { continue };
                let known = func
                    .params
                    .iter()
                    .any(|p| p.name.as_bytes().eq_ignore_ascii_case(name.as_bytes()));
                if !known {
                    self.throw_error(
                        "ArgumentCountError",
                        format!("{}() does not accept unknown named parameters", fname()),
                    );
                    return false;
                }
            }
        }
        true
    }

    /// Framed parsers still need to find named holes after appending defaults.
    /// Check exact types under the same borrow, stopping at the first special
    /// parser or conversion. Later arguments may change during that conversion.
    fn builtin_prefix(args: &Arguments, func: &Func, n: usize, supplied: usize) -> (usize, usize) {
        let mut checked = 0;
        let mut exact = true;
        let defined = args.matching_prefix(supplied, |value| {
            if value.is_undef() {
                return false;
            }
            if exact {
                let i = checked;
                // ty() reads the live target of a reference. An exact
                // match needs no coercion or write through that alias.
                exact = func.params[i]
                    .ty
                    .as_ref()
                    .is_none_or(|ty| ty.accepts_scalar(value.ty()))
                    && !crate::builtins::zpp_path_arg(func, i + 1)
                    && crate::builtins::zpp_arg_override(func, i + 1, n).is_none();
                if exact {
                    checked += 1;
                }
            }
            true
        });
        (defined, if defined == supplied { checked } else { 0 })
    }

    /// Coerce the supplied arguments in order, leaving defaults untouched.
    /// Keep the full supplied count for arity-dependent parameter overrides.
    fn coerce_builtin_args(
        &mut self,
        func: &FuncRef,
        idx: usize,
        remaining: std::ops::Range<usize>,
        strict: bool,
        bundled: bool,
    ) -> bool {
        let n = remaining.end;
        let nparams = func.num_params();
        let variadic = func.is_variadic();
        #[cfg(all(unix, feature = "ext-ev"))]
        let preserve_ev_scalars = !bundled
            && self.frames[idx].scope.as_ref().is_some_and(|class| {
                self.extensions.class_owner(class.lcname.as_bytes()) == Some("ev")
            });
        let custom_argument_check = if func.flags & acc::CUSTOM_ARGUMENT_CHECK != 0 {
            self.extensions.custom_argument_check(func.name.as_bytes())
        } else {
            None
        };
        for i in remaining {
            let p = if i < nparams {
                &func.params[i]
            } else if variadic {
                func.params.last().unwrap()
            } else {
                continue;
            };
            // by-ref args are still type-checked (ZPP derefs them), but the
            // coerced value must not replace the referenced slot
            let by_ref = p.by_ref;
            if custom_argument_check.is_some_and(|check| check(p)) {
                continue;
            }
            // ZPP's NUL check runs after the coercion, before the native body
            if bundled
                && crate::builtins::zpp_path_arg(func, i + 1)
                && let Zval::Str(s) = self.frames[idx].args.deref_value(i).unwrap()
                && s.as_bytes().contains(&0)
            {
                self.arg_value_error(i + 1, "must not contain any null bytes");
                return false;
            }
            // per-arg ZPP overrides (strtr's frameless forms, the raw-"zz"
            // hash_equals): the native side declares them, vm only applies
            let over = if bundled {
                crate::builtins::zpp_arg_override(func, i + 1, n)
            } else {
                #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
                let redis = crate::builtins::redis_zpp_arg_override(self, func, i + 1);
                #[cfg(not(all(not(target_os = "wasi"), feature = "ext-redis")))]
                let redis = None;
                redis
            };
            let t = match (&over, &p.ty) {
                (Some(o), _) => o,
                (None, Some(d)) => d,
                (None, None) => continue,
            };
            #[cfg(all(unix, feature = "ext-ev"))]
            let ev_path =
                preserve_ev_scalars && i == 0 && crate::builtins::ev::has_path_argument(func);
            #[cfg(not(all(unix, feature = "ext-ev")))]
            let ev_path = false;
            // already the declared type: skip the coercion/error scaffolding
            let val_ty = self.frames[idx].args.value_type(i).unwrap();
            if !ev_path
                && over.is_none()
                && (t.accepts_scalar(val_ty)
                    || (val_ty == crate::zval::Ty::Array
                        && t.mask & crate::types::mask::ARRAY != 0))
            {
                continue;
            }
            // the declared arginfo type, for the null deprecation message
            // ("ReflectionClass|string"); only needed when passing null.
            let declared = if matches!(val_ty, crate::zval::Ty::Null | crate::zval::Ty::Undef) {
                p.ty.as_ref().map(|d| d.to_string_plain())
            } else {
                None
            };
            // the frame keeps the arg: a trace rendered by the type error
            // below reads it
            let v = self.frames[idx].args.copy_value(i).unwrap();
            let declared_native_ref = by_ref && !bundled;
            let dereferenced;
            let checked = if declared_native_ref
                && matches!(&v, Zval::Ref(reference) if !reference.has_sources())
            {
                dereferenced = v.deref();
                &dereferenced
            } else {
                &v
            };
            match self.coerce_arg(checked, t, strict, true, func, i + 1, declared) {
                Some(nv) if declared_native_ref => {
                    if let Zval::Ref(reference) = &v
                        && !matches!(nv, Zval::Ref(_))
                    {
                        let replacement = Self::recv_replacement(&reference.borrow(), nv);
                        if let Some(replacement) = replacement {
                            reference.set(replacement);
                        }
                    }
                }
                Some(nv) if !by_ref => {
                    // coercion that keeps the same object cloned only to
                    // type-check. Replacing the slot drops the previous zval;
                    // that delref must not buffer a root (Fiber::__construct).
                    let same = matches!(
                        (&v, &nv),
                        (Zval::Obj(a), Zval::Obj(b)) if crate::object::ZObj::ptr_eq(a, b)
                    );
                    #[cfg(all(unix, feature = "ext-ev"))]
                    let preserve = preserve_ev_scalars
                        && matches!(&nv, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_));
                    let invalid_path =
                        ev_path && matches!(&nv, Zval::Str(path) if path.as_bytes().contains(&0));
                    let old = self.frames[idx].args.replace(i, nv).unwrap().into_value();
                    if invalid_path {
                        // The exception trace sees the string produced by ZPP.
                        drop(old);
                        self.arg_value_error(i + 1, "must not contain any null bytes");
                        return false;
                    }
                    #[cfg(all(unix, feature = "ext-ev"))]
                    if preserve {
                        let original = if old.is_ref() { old.deref() } else { old };
                        // PHP's numeric and boolean ZPP writes to a C local.
                        // Preserve the source value in this native frame's slots.
                        let slots = &mut self.frames[idx].slots;
                        slots.resize_undef(i + 1);
                        slots[i] = original;
                        continue;
                    }
                    if same {
                        if let Zval::Obj(o) = old {
                            o.drop_borrow();
                        }
                        if let Zval::Obj(o) = v {
                            o.drop_borrow();
                        }
                        continue;
                    }
                    drop(old);
                }
                Some(_) => {}
                None => return false,
            }
        }
        true
    }

    // ---- RECV / RETURN --------------------------------------------------------------------------------

    /// A successful RECV_INIT can reuse a scalar class constant. Keep only
    /// the declaration index and match the lexical scope on every read.
    pub(super) fn cached_parameter_default(
        oa: &crate::opcode::OpArray,
        scope: Option<&ClassEntry>,
        op: &Op,
    ) -> Option<Zval> {
        let scope = scope?;
        let index = oa.class_constant_cache.get(op.jmp, scope.id)?;
        let (parent, _) = op.lexical_default(&oa.cexprs)?;
        let class = if parent {
            scope.parent.as_deref()?
        } else {
            scope
        };
        let (_, constant) = class.consts.get_index(index)?;
        Some(constant.value.borrow().clone())
    }

    fn eval_parameter_default(&mut self, fi: usize, op: &Op) -> Option<Zval> {
        let frame = &self.frames[fi];
        let oa = frame.oa.as_ref().unwrap();
        if op.jmp != 0
            && let Some(value) = Self::cached_parameter_default(oa, frame.scope.as_deref(), op)
        {
            return Some(value);
        }
        let oa = oa.clone();
        let scope = frame.scope.clone();
        let called = frame.called_scope.clone();
        let expr = &oa.cexprs[(op.ext - 1) as usize];
        let value = self.eval_const_expr(expr, scope.as_ref(), called.as_ref())?;
        // Publish only after successful evaluation, including any deprecation
        // handler. A rebound closure can own a separate runtime cache in PHP.
        if op.jmp != 0
            && self.exception.is_none()
            && let Some(scope) = scope.as_deref()
            && let Some((parent, name)) = op.lexical_default(&oa.cexprs)
            && let Some(class) = (if parent {
                scope.parent.as_deref()
            } else {
                Some(scope)
            })
            && let Some((index, _, constant)) = class.consts.get_full(name.as_bytes())
            && !constant.value.borrow().is_undef()
            && (constant.attrs.is_empty() || !self.frames[fi].func.is_closure())
            && match &value {
                Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Null => true,
                Zval::Str(s) => s.is_interned(),
                _ => false,
            }
        {
            oa.class_constant_cache.insert(op.jmp, scope.id, index);
        }
        Some(value)
    }

    #[inline]
    pub(crate) fn op_recv(&mut self, fi: usize, op: &Op) {
        let Operand::Const(li) = op.op1 else { return };
        let frame = &self.frames[fi];
        let argno = match frame.oa.as_ref().unwrap().literals[li as usize] {
            Zval::Long(l) => l as usize,
            _ => return,
        };
        let i = argno - 1;
        let num_args = frame.num_args as usize;
        if op.code != Opcode::RecvVariadic && i < num_args {
            let value = &frame.slots[i];
            if !value.is_undef()
                && frame.func.params[i].ty.as_ref().is_none_or(|ty| {
                    let cache = frame.oa.as_deref().and_then(|o| o.param_ce_cache.get(i));
                    accepts_received_value(ty, value, cache)
                })
            {
                return;
            }
        }
        if op.code == Opcode::RecvVariadic && frame.named_extra().is_none() {
            let param = &frame.func.params[i];
            // Exact positional values need no coercion snapshot. Copy their
            // handles straight into the array, retaining the frame arguments
            // for func_get_args and backtraces. A miss leaves every slot intact.
            if param.ty.as_ref().is_none_or(|ty| {
                let cache = frame.oa.as_ref().unwrap().param_ce_cache.get(i);
                let count = frame.args.len();
                !param.by_ref
                    && frame.args.matching_prefix(count, |value| {
                        accepts_plain_value_cached(ty, value, cache)
                    }) == count
            }) {
                let values = frame.args.to_packed_array();
                self.frames[fi].slots[i] = Zval::arr(values);
                return;
            }
        }
        let func = frame.func.clone();
        let strict_caller = fi > 0
            && self.frames[fi - 1]
                .oa
                .as_ref()
                .is_some_and(|o| o.strict_types);
        match op.code {
            Opcode::Recv => {
                if i >= num_args {
                    self.missing_arg_error(fi);
                    return;
                }
                if self.frames[fi].slots[i].is_undef() {
                    self.throw_error(
                        "ArgumentCountError",
                        format!(
                            "{}(): Argument #{argno} (${}) not passed",
                            super::errors::func_display_name(&func),
                            func.params[i].name.to_string_lossy()
                        ),
                    );
                    return;
                }
                if let Some(t) = func.params[i].ty.clone() {
                    self.verify_recv(fi, &func, i, &t, strict_caller);
                }
            }
            Opcode::RecvInit => {
                let passed = i < num_args && !self.frames[fi].slots[i].is_undef();
                if !passed {
                    let v = match op.op2 {
                        Operand::Const(j) => self.lit(fi, j),
                        _ => {
                            let Some(v) = self.eval_parameter_default(fi, op) else {
                                return;
                            };
                            v
                        }
                    };
                    self.frames[fi].slots[i] = v;
                    if !matches!(op.op2, Operand::Const(_))
                        && let Some(t) = func.params[i].ty.clone()
                    {
                        self.verify_recv(fi, &func, i, &t, false);
                    }
                } else if let Some(t) = func.params[i].ty.clone() {
                    self.verify_recv(fi, &func, i, &t, strict_caller);
                }
            }
            _ => {
                // variadic: collect the remaining args. The frame keeps them
                // too, like PHP's extra-arg slots (`func_get_args` reads them).
                let extra = self.frames[fi].args.to_values();
                // keep the names on the frame so backtraces still list them
                let named = self.frames[fi].named_extra().cloned();
                let mut arr = ZArray::with_capacity(extra.len());
                let p = func.params[i].clone();
                for (k, v) in extra.into_iter().enumerate() {
                    let v = match &p.ty {
                        Some(t) if !p.by_ref => {
                            let before = v.ty();
                            let Some(checked) =
                                self.coerce_user_arg(fi, &func, i + k, t, v, strict_caller)
                            else {
                                return;
                            };
                            // PHP checks the frame slot in place. Argument
                            // inspection must see the coerced scalar too.
                            if checked.ty() != before {
                                drop(self.frames[fi].args.replace(k, checked.clone()));
                            }
                            checked
                        }
                        _ => v,
                    };
                    arr.push(v);
                }
                if let Some(named) = named {
                    // Named extras share the argument number following
                    // the last positional argument.
                    let named_index = i + arr.len();
                    for (k, v) in named.iter() {
                        let v = match &p.ty {
                            Some(t) if !p.by_ref => {
                                let Some(checked) = self.coerce_user_arg(
                                    fi,
                                    &func,
                                    named_index,
                                    t,
                                    v.clone(),
                                    strict_caller,
                                ) else {
                                    return;
                                };
                                if checked.ty() != v.ty()
                                    && let Some(args) =
                                        self.frames[fi].cold_mut().named_extra.as_mut()
                                {
                                    args.set(k.clone(), checked.clone());
                                }
                                checked
                            }
                            _ => v.clone(),
                        };
                        arr.set(k.clone(), v);
                    }
                }
                self.frames[fi].slots[i] = Zval::arr(arr);
            }
        }
    }

    fn verify_recv(
        &mut self,
        fi: usize,
        func: &FuncRef,
        i: usize,
        t: &crate::types::TypeDecl,
        strict: bool,
    ) {
        let v = self.frames[fi].slots[i].clone();
        if let Zval::Ref(r) = v {
            let inner = r.get();
            if let Some(nv) = self.coerce_user_arg(fi, func, i, t, inner, strict) {
                let replacement = Self::recv_replacement(&r.borrow(), nv);
                if let Some(replacement) = replacement {
                    r.set(replacement);
                }
            }
            r.drop_borrow();
            return;
        }
        if let Some(nv) = self.coerce_user_arg(fi, func, i, t, v, strict)
            && let Some(nv) = Self::recv_replacement(&self.frames[fi].slots[i], nv)
        {
            self.frames[fi].slots[i] = nv;
        }
    }

    fn recv_replacement(current: &Zval, checked: Zval) -> Option<Zval> {
        match checked {
            Zval::Obj(object) if matches!(current, Zval::Obj(old) if ZObj::ptr_eq(old, &object)) => {
                // Type checking only borrowed this object. Keep the actual
                // argument slot and release our temporary handle without GC.
                object.drop_borrow();
                None
            }
            value => Some(value),
        }
    }

    fn missing_arg_error(&mut self, fi: usize) {
        let func = self.frames[fi].func.clone();
        let n = self.frames[fi].num_args;
        let req = func.required;
        let exact = if req as usize == func.num_params() {
            "exactly"
        } else {
            "at least"
        };
        let caller_user = fi > 0 && self.frames[fi - 1].is_user();
        let msg = if caller_user {
            let cf = &self.frames[fi - 1];
            let file = cf.oa.as_ref().unwrap().filename.to_string_lossy();
            let line = cf.line();
            format!(
                "Too few arguments to function {}(), {n} passed in {file} on line {line} and {exact} {req} expected",
                super::errors::func_display_name(&func)
            )
        } else {
            format!(
                "Too few arguments to function {}(), {n} passed and {exact} {req} expected",
                super::errors::func_display_name(&func)
            )
        };
        self.throw_error("ArgumentCountError", msg);
    }

    fn can_return_constant(&self, fi: usize, ret: Operand, call: &Call) -> bool {
        #[cfg(feature = "ext-parallel")]
        if self.parallel_interrupt.is_some() {
            return false;
        }
        if call.is_ctor
            || call.closure.is_some()
            || call.func.hook.is_some()
            || call.func.flags & (acc::CTOR | acc::CLOSURE | acc::RETURN_REFERENCE) != 0
            || !call.func.params.is_empty()
            || call.args.capacity() != 0
            || call.named.is_some()
            || self.exc_handler_call
            || self.error_handler_call
            || self.frames.len() == self.frames.capacity()
            || self.delayed_oom.is_some()
            || self.safepoint.get() != 0
            || self.exception.is_some()
            || self.bailout
            || self.exiting
            || self.timer.armed()
            || crate::builtins::pcntl::asynchronous_interrupts_enabled()
        {
            return false;
        }
        // A last owner may destroy the receiver, and registering a new root
        // can queue a collection. Both need the original return boundary.
        if call
            .this
            .as_ref()
            .is_some_and(|object| object.refcount() == 1 || object.gc_idx.get() == 0)
        {
            return false;
        }
        match ret {
            Operand::Unused => true,
            Operand::Cv(slot) | Operand::Tmp(slot) => matches!(
                &self.frames[fi].slots[slot as usize],
                Zval::Undef
                    | Zval::Null
                    | Zval::Bool(_)
                    | Zval::Long(_)
                    | Zval::Double(_)
                    | Zval::Str(_)
            ),
            _ => false,
        }
    }

    pub(crate) fn op_return(&mut self, fi: usize, op: &Op) {
        let by_ref = op.code == Opcode::ReturnByRef;
        let v = if by_ref {
            match self.rd_raw(fi, op.op1) {
                Zval::Ref(r) => Zval::Ref(r),
                v => {
                    if !matches!(op.op1, Operand::Cv(_)) {
                        self.notice("Only variable references should be returned by reference");
                    }
                    match op.op1 {
                        Operand::Cv(i) => {
                            Zval::Ref(super::make_ref(&mut self.frames[fi].slots[i as usize]))
                        }
                        _ => Zval::Ref(ZRef::new(v)),
                    }
                }
            }
        } else {
            self.rd(fi, op.op1)
        };
        self.leave_frame(fi, v);
    }

    /// Pop frame `fi` (the top) and deliver its return value.
    pub(crate) fn leave_frame(&mut self, fi: usize, v: Zval) {
        debug_assert_eq!(fi + 1, self.frames.len());
        let frame = &self.frames[fi];
        let flags = frame.flags;
        if flags & fflags::MAIN != 0 {
            self.main_finished = true;
            self.nested_ret = v;
            return;
        }
        let ret = frame.ret_op;
        if flags & fflags::GENERATOR != 0 {
            let frame = self.frames.pop().unwrap();
            self.generator_returned(frame, v);
            return;
        }
        let check_dtors = |vm: &mut Self| {
            if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                vm.run_dtors_safe();
            }
        };
        if ret.is_unused() && flags & fflags::NESTED == 0 {
            // RETURN drops an unused result before the locals, while
            // the callee is visible on the backtrace (vm_def.h:4524).
            // A constructor also finishes leaving the frame if this throws.
            // The caller's live NEW range cleans up the failed construction.
            drop(v);
            check_dtors(self);
            // Free locals in place, after the return value's destructor.
            self.pop_or_recycle_frame();
            check_dtors(self);
            return;
        }
        // Normal returns need only the frame's flags and destination. Drop
        // the frame in its stack slot before writing into the caller.
        self.pop_or_recycle_frame();
        if flags & fflags::NESTED != 0 {
            // A local destructor can reenter the VM and use nested_ret
            // itself. Keep this result on the calling stack until it returns.
            check_dtors(self);
            self.nested_ret = v;
            return;
        }
        if flags & fflags::CTOR == 0
            && let Some(caller) = self.frames.last_mut()
        {
            match ret {
                Operand::Tmp(i) | Operand::Cv(i) => caller.slots[i as usize] = v,
                _ => {}
            }
        }
        check_dtors(self);
    }

    pub(crate) fn op_verify_return_type(&mut self, fi: usize, op: &Op) {
        if self.frames[fi].func.ret_type.is_none() {
            let v = self.rd_raw(fi, op.op1);
            self.set(fi, op.result, v);
            return;
        }
        if op.op1.is_unused() {
            let func = self.frames[fi].func.clone();
            let t = func.ret_type.as_ref().unwrap();
            // implicit return
            if t.is_never() {
                self.type_error(format!(
                    "{}(): never-returning {} must not implicitly return",
                    super::errors::func_display_name(&func),
                    if func.scope.is_some() {
                        "method"
                    } else {
                        "function"
                    }
                ));
            // VERIFY_RETURN_TYPE is not emitted for void functions, so any
            // other implicit return is an error -- nullable and mixed included,
            // since "none returned" is not null (execute.c:1501)
            } else if !t.is_void() {
                self.type_error(format!(
                    "{}(): Return value must be of type {}, none returned",
                    super::errors::func_display_name(&func),
                    self.type_display(t, &func, fi)
                ));
            }
            return;
        }
        let strict = self.frames[fi].oa.as_ref().is_some_and(|o| o.strict_types);
        // An undefined CV warns here, before the type check. A handler that
        // throws stops the return (`ZVAL_UNDEFINED_OP1` in VERIFY_RETURN_TYPE).
        let undef_cv = match op.op1 {
            Operand::Cv(i) if self.frames[fi].slots[i as usize].is_undef() => Some(i),
            _ => None,
        };
        let raw = match undef_cv {
            Some(i) => {
                self.undefined_cv(fi, i);
                if self.exception.is_some() {
                    return;
                }
                Zval::Null
            }
            None => self.rd_raw(fi, op.op1),
        };
        let frame = &self.frames[fi];
        let t = frame.func.ret_type.as_ref().unwrap();
        let ret_cache = frame.oa.as_deref().map(|o| &o.ret_ce_cache);
        if accepts_plain_value_cached(t, &raw, ret_cache) {
            // PHP's VERIFY_RETURN_TYPE checks the CV in place without
            // materializing it, so the subsequent RETURN reads the still-undef
            // CV a second time (GH-16499).
            if let Some(i) = undef_cv
                && self.frames[fi].slots[i as usize].is_undef()
            {
                self.undefined_cv(fi, i);
                if self.exception.is_some() {
                    return;
                }
            }
            self.set(fi, op.result, raw);
            return;
        }
        let func = frame.func.clone();
        let t = func.ret_type.as_ref().unwrap();
        let (is_ref, v) = match &raw {
            Zval::Ref(r) => (Some(r.clone()), r.get()),
            v => (None, v.clone()),
        };
        if let Some(nv) = self.coerce_return(fi, &func, t, v, strict) {
            match is_ref {
                Some(r) if func.returns_ref() => {
                    r.set(nv);
                    self.set(fi, op.result, Zval::Ref(r));
                }
                _ => self.set(fi, op.result, nv),
            }
        }
    }

    // ---- calling from native code ---------------------------------------------------------------------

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
        let fname = super::errors::func_display_name(&call.func);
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
    fn execute_nested_frame<const DIRECT: bool>(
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
        let oa = frame.oa.as_ref()?;
        if oa.is_generator || frame.func.returns_ref() || frame.func.flags & acc::CTOR != 0 {
            return None;
        }
        let entry = oa
            .jit()
            .fast_method_entry(frame.scope.as_ref().map(|ce| ce.id))?;
        let start = frame.ip as usize;
        // A slow opcode can pop the frame while native code is active.
        // A fixed callback already keeps the body alive across that exit.
        let owned;
        let oa = if let Some(body) = callback_body {
            debug_assert!(crate::opcode::OpArrayRef::ptr_eq(oa, body));
            body
        } else {
            owned = oa.clone();
            &owned
        };
        let saved_nested = std::mem::take(&mut self.nested_ret);
        let mut countdown = crate::timer::POLL_INTERVAL;
        self.depth += 1;
        match oa
            .jit()
            .run_compiled_method(self, base, entry, start, &mut countdown)
        {
            Some(MethodRunOutcome::Returned(output)) => {
                self.retire_compiled_frame(base, (oa.num_slots - output.untouched) as usize);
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
    fn direct_user_body<'f>(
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
        let bound = super::calls_fast::unary_scalar_bound(builtin, bytes.len())?;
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
    fn checked_string_transform(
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
    pub(super) fn accepts_transform_input(func: &FuncRef, input: crate::zval::Ty) -> bool {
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
        let scope = body.and(func.scope).map(|sid| {
            self.resolve_scope_ce(self.frames.len() - 1, sid, call.called_scope.as_ref())
        });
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
        let scope = c
            .func
            .scope
            .map(|sid| self.resolve_scope_ce(self.frames.len() - 1, sid, c.called_scope.as_ref()));
        Some(FixedCallback::Closure {
            func: c.func.clone(),
            this: c.this.clone(),
            called_scope: c.called_scope.clone(),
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
                let closure_ptr = binding.closure.map_or(0, |c| c.as_ptr() as usize);
                match oa.jit().try_call_frameless_args(
                    self,
                    func,
                    oa,
                    binding.scope.clone(),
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
        let build = || {
            let mut frame = Frame::with_slots_and_scope(
                binding.func.clone(),
                Some(oa.clone()),
                slots,
                binding.scope.clone(),
            );
            frame.ip = entry;
            frame.num_args = N as u32;
            if invoker.extra {
                if Call::extra_scalar(&frame.slots, count) {
                    frame.flags |= fflags::EXTRA_SCALAR;
                } else {
                    // Owning extras retire after the receiver, as in do_call.
                    frame.args.push(frame.slots.pop().unwrap());
                }
            }
            frame.this = binding.this.clone();
            frame.called_scope = binding.called_scope.cloned();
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

    fn invoke_call_args(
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
                        let fname = super::errors::func_display_name(&call.func);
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
    fn direct_instance_body(&self, func: &FuncRef, n: usize) -> Option<crate::opcode::OpArrayRef> {
        if func.is_static() || n < func.required as usize || n > func.params.len() {
            return None;
        }
        self.direct_user_body(func, n).cloned()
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
        if receiver.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0 {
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
                let same = super::objects::strict_property_identity(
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
        oa: crate::opcode::OpArrayRef,
        args: impl ExactSizeIterator<Item = Zval>,
    ) -> Option<Zval> {
        let fi = self.frames.len() - 1;
        let scope = func
            .scope
            .map(|sid| self.resolve_scope_ce(fi, sid, Some(o.ce())));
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
            && self.frames[fi].oa.is_some()
            && func.trait_scope.is_none()
            && func.flags & (acc::CLOSURE | acc::FAKE_CLOSURE | acc::CTOR) == 0
        {
            match oa.jit().try_call_frameless_sends(
                self,
                fi,
                0,
                &func,
                &oa,
                scope.clone(),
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
                .maybe_compile_frameless(self, &func, &oa, scope.as_ref(), Some(&o));
            let mut call = Call::new(func);
            call.called_scope = Some(o.ce().clone());
            call.this = Some(o);
            call.args = slots;
            call.args.clamp_frame_len(n as usize);
            match oa
                .jit()
                .try_call_pending(self, &mut call, &oa, scope.as_ref())
            {
                crate::jit::FramelessCallOutcome::Returned(value) => return Some(value),
                crate::jit::FramelessCallOutcome::Unwound => return None,
                crate::jit::FramelessCallOutcome::Skipped(()) => {
                    call.args.resize_undef(oa.num_slots as usize);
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
            let mut frame = Frame::with_slots_and_scope(func, Some(oa), slots, scope);
            frame.ip = entry;
            frame.num_args = n;
            frame.called_scope = Some(o.ce().clone());
            frame.this = Some(o);
            frame.call_line = line;
            frame
        })
    }

    pub(super) fn call_set_hook(&mut self, o: &ZObj, setter: &FuncRef, value: Zval) -> Option<()> {
        if let Some(oa) = self.direct_instance_body(setter, 1) {
            // The writer keeps the receiver alive. A side exit materializes
            // the hook before reentry, including its scope and backing write.
            // An unbuffered receiver needs the ordinary frame's GC notification.
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            let value = if o.gc_idx.get() != 0
                && o.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0
                && setter.scope == Some(o.ce().id)
                && self.const_expr_loc.is_none()
                && self.can_omit_prefix_frame()
            {
                match oa.jit().try_call_frameless_args(
                    self,
                    setter,
                    &oa,
                    Some(o.ce().clone()),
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
                .enter_instance_method(o.clone(), setter.clone(), oa, std::iter::once(value))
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
                && let Some(value) = self.nested_method_result(&o, &f, &oa)
            {
                return Some(value);
            }
            return self.enter_instance_method(o, f, oa, args);
        }
        self.call_method_func_args(o, f, args)
    }

    pub(super) fn call_method_func_args(
        &mut self,
        o: ZObj,
        f: FuncRef,
        args: impl IntoIterator<Item = Zval>,
    ) -> Option<Zval> {
        let mut call = Call::new(f);
        call.called_scope = Some(o.ce().clone());
        if Self::method_wants_this(&call.func) {
            call.this = Some(o);
        }
        self.invoke_call_args(call, args)
    }

    /// `call_method_func` when the argument list has string keys.
    pub fn call_method_func_named(&mut self, o: ZObj, f: FuncRef, args: &ZArray) -> Option<Zval> {
        let mut call = Call::new(f.clone());
        call.called_scope = Some(o.ce().clone());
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
                    call.called_scope = Some(o.ce().clone());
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

    /// `is_callable_ex` (syntax_only = false). Returns the callable
    /// name for error messages via `name_out`.
    pub fn is_callable(&mut self, v: &Zval, name_out: Option<&mut ZStr>) -> bool {
        let fi = self.caller_frame_idx();
        self.is_callable_at(v, name_out, fi, false)
    }

    /// `suppress` is `IS_CALLABLE_SUPPRESS_DEPRECATIONS`: ZPP checks an
    /// internal parameter's callable type, and the later conversion reports
    /// the deprecation once.
    pub fn is_callable_ex(
        &mut self,
        v: &Zval,
        name_out: Option<&mut ZStr>,
        suppress: bool,
    ) -> bool {
        let fi = self.caller_frame_idx();
        self.is_callable_at(v, name_out, fi, suppress)
    }

    /// `is_callable_at_frame`: `fi` is the frame whose scope resolves
    /// "self"/"parent"/"static" and private access.
    pub fn is_callable_at(
        &mut self,
        v: &Zval,
        name_out: Option<&mut ZStr>,
        fi: usize,
        suppress: bool,
    ) -> bool {
        let check = if suppress {
            CallableCheck::Quiet
        } else {
            CallableCheck::Warn
        };
        self.check_callable_at(v, name_out, fi, check)
    }

    /// Recognize only definite successes of the internal callable type check.
    /// The handler still resolves the callback from its live arguments after
    /// any later coercions. A normal check drops a receiver copy, which can
    /// register a new GC root, so leave unbuffered receivers to that path.
    #[inline(never)]
    fn plain_method_target(&self, array: &ZArray) -> Option<FuncRef> {
        if array.len() != 2 {
            return None;
        }
        array.query_int(0, |v| {
            let Zval::Obj(receiver) = v else { return None };
            let ce = receiver.ce();
            if receiver.gc_idx.get() == 0 || ce.has_internal_handlers {
                return None;
            }
            // Both queries are read-only. Qualified names still go through
            // the full callable parser, including its deprecations.
            let method = array.query_int(1, |v| {
                let Zval::Str(name) = v else { return None };
                let bytes = name.as_bytes();
                let mut buffer = [0; 64];
                if bytes.len() > buffer.len() || bytes.contains(&b':') {
                    return None;
                }
                let lower = super::lowercase_lookup_name(bytes, &mut buffer);
                ce.methods.get(lower.as_ref())
            })??;
            // CHANGED can select a different private method in the caller.
            // The pending builtin's caller is still the top frame here.
            (method.flags & (acc::ABSTRACT | acc::CHANGED) == 0
                && (method.flags & acc::PUBLIC != 0
                    || (!self.main_finished
                        && method.scope.is_some()
                        && method.scope
                            == self
                                .frames
                                .last()
                                .and_then(|f| f.scope.as_ref().map(|s| s.id)))))
            .then(|| method.clone())
        })?
    }

    fn check_callable_at(
        &mut self,
        v: &Zval,
        name_out: Option<&mut ZStr>,
        fi: usize,
        check: CallableCheck,
    ) -> bool {
        let suppress = check == CallableCheck::Quiet;
        let scope = self.scope_of(fi);
        if let Some(n) = name_out {
            *n = callable_name(v);
        }
        match v {
            Zval::Str(s) => {
                if let Some(p) = find_double_colon(s) {
                    let cname = ZStr::from_slice(&s[..p]);
                    let Some(ce) = self.callable_class_at(&cname, suppress, fi) else {
                        return false;
                    };
                    if check == CallableCheck::NativeMethod
                        && self.callable_registration_interrupted()
                    {
                        return false;
                    }
                    return self.method_callable(&ce, &s[p + 2..], scope.as_ref(), None);
                }
                self.find_function(s).is_some()
            }
            Zval::Arr(a) => {
                if a.len() != 2 {
                    return false;
                }
                let (Some(t), Some(Zval::Str(m))) =
                    (a.query_int(0, Zval::deref), a.query_int(1, Zval::deref))
                else {
                    return false;
                };
                match t {
                    Zval::Obj(o) => {
                        let ce = o.ce().clone();
                        self.obj_method_callable(&ce, &m, scope.as_ref(), &o, check, fi)
                    }
                    Zval::Str(c) => {
                        let Some(ce) = self.callable_class_at(&c, suppress, fi) else {
                            return false;
                        };
                        if check == CallableCheck::NativeMethod
                            && self.callable_registration_interrupted()
                        {
                            return false;
                        }
                        match find_double_colon(&m) {
                            Some(p) => self
                                .qualified_callable_class(&ce, &m, p, fi, check)
                                .is_some_and(|parent| {
                                    self.method_callable(&parent, &m[p + 2..], scope.as_ref(), None)
                                }),
                            None => self.method_callable(&ce, &m, scope.as_ref(), None),
                        }
                    }
                    _ => false,
                }
            }
            Zval::Obj(o) => {
                o.ce().lcname.as_bytes() == b"closure" || o.ce().magic.invoke.is_some() || {
                    #[cfg(not(target_os = "wasi"))]
                    {
                        crate::builtins::ffi::is_callable_pointer(o)
                    }
                    #[cfg(target_os = "wasi")]
                    {
                        false
                    }
                }
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.check_callable_at(&v, None, fi, check)
            }
            _ => false,
        }
    }

    fn callable_registration_interrupted(&self) -> bool {
        self.exception.is_some() || self.bailout || self.exiting || self.abandoning
    }

    /// self/parent/static callables look the method up on the resolved class
    /// but keep the caller's late static scope when it is an instance of that
    /// class (`is_callable_check_class`).
    fn forward_relative_scope(
        &self,
        fi: usize,
        name: &ZStr,
        lookup: &Rc<ClassEntry>,
        call: &mut Call,
    ) {
        if !Self::is_relative_callable_class(name) {
            return;
        }
        if let Some(cs) = self.frames[fi].called_scope.clone()
            && cs.instance_of(lookup)
        {
            call.called_scope = Some(cs);
        }
    }

    /// `suppress_deprecation` skips the E_DEPRECATED (ZPP's is_callable check
    /// emits it once; a second conversion must stay quiet).
    pub(crate) fn callable_class_ex(
        &mut self,
        name: &ZStr,
        suppress: bool,
    ) -> Option<Rc<ClassEntry>> {
        let fi = self.caller_frame_idx();
        self.callable_class_at(name, suppress, fi)
    }

    /// `callable_class_ex` in the scope of frame `fi`.
    pub(crate) fn callable_class_at(
        &mut self,
        name: &ZStr,
        suppress: bool,
        fi: usize,
    ) -> Option<Rc<ClassEntry>> {
        let scope = self.scope_of(fi);
        self.callable_class_in(name, suppress, scope, fi)
    }

    /// `is_callable_check_class` with an explicit scope: an array
    /// callable's member ("parent::m") resolves against the first member's
    /// class, not the caller's.
    pub(crate) fn callable_class_in(
        &mut self,
        name: &ZStr,
        suppress: bool,
        scope: Option<Rc<ClassEntry>>,
        fi: usize,
    ) -> Option<Rc<ClassEntry>> {
        let what = match name.as_bytes().to_ascii_lowercase().as_slice() {
            b"self" => "self",
            b"parent" => "parent",
            b"static" => "static",
            _ => return self.find_class(name),
        };
        let scope = scope?;
        // the deprecation is only reported once the name resolves
        // (is_callable_check_class checks "parent" first)
        let resolved = match what {
            "self" => Some(scope),
            "parent" => scope.parent.clone(),
            _ => self.frames[fi].called_scope.clone().or(Some(scope)),
        };
        if !suppress && resolved.is_some() {
            self.error(
                crate::vm::E::DEPRECATED,
                format!("Use of \"{what}\" in callables is deprecated"),
            );
        }
        resolved
    }

    /// `[$obj, "Parent::method"]`: the member names its own class, which the
    /// object must be an instance of.
    fn obj_method_callable(
        &mut self,
        ce: &Rc<ClassEntry>,
        m: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
        o: &ZObj,
        check: CallableCheck,
        fi: usize,
    ) -> bool {
        let Some(p) = find_double_colon(m) else {
            return self.method_callable(ce, m, scope, Some(o));
        };
        let mname = &m[p + 2..];
        let Some(parent) = self.qualified_callable_class(ce, m, p, fi, check) else {
            return false;
        };
        if !o.ce().instance_of(&parent) {
            return false;
        }
        self.method_callable(&parent, mname, scope, Some(o))
    }

    fn qualified_callable_class(
        &mut self,
        ce: &Rc<ClassEntry>,
        method: &ZStr,
        separator: usize,
        fi: usize,
        check: CallableCheck,
    ) -> Option<Rc<ClassEntry>> {
        if check == CallableCheck::Warn {
            self.warn_qualified_callable(ce, method);
        }
        let name = ZStr::from_slice(&method[..separator]);
        let parent = self.callable_class_in(&name, true, Some(ce.clone()), fi)?;
        if check == CallableCheck::NativeMethod {
            // is_callable_check_func checks the class relationship
            // before reporting the deprecated form, even if the method is missing.
            if !ce.instance_of(&parent) {
                return None;
            }
            self.warn_qualified_callable(ce, method);
            if self.callable_registration_interrupted() {
                return None;
            }
        }
        Some(parent)
    }

    fn warn_qualified_callable(&mut self, ce: &ClassEntry, method: &ZStr) {
        self.error(
            crate::vm::E::DEPRECATED,
            format!(
                "Callables of the form [\"{}\", \"{}\"] are deprecated",
                ce.name.c_str(),
                method.to_string_lossy()
            ),
        );
    }

    fn method_callable(
        &mut self,
        ce: &Rc<ClassEntry>,
        m: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        obj: Option<&ZObj>,
    ) -> bool {
        let mut buffer = [0; 64];
        let lc = super::lowercase_lookup_name(m, &mut buffer);
        match ce.methods.get(lc.as_ref()) {
            Some(f) => {
                if f.is_abstract() {
                    return false;
                }
                if obj.is_none() && !f.is_static() {
                    // non-static method callable statically only with a compatible $this
                    let fi = self.caller_frame_idx();
                    match &self.frames[fi].this {
                        Some(t) if t.ce().instance_of(ce) => {}
                        _ => return false,
                    }
                }
                matches!(
                    self.resolve_known_method(ce, &lc, f, scope),
                    MethodLookup::Found(_) | MethodLookup::Magic(_)
                )
            }
            None => match obj {
                // the object handlers answer before `__call` does
                // (`fcc->object->handlers->get_method`, API.c:4013)
                Some(o) => {
                    crate::builtins::classes::get_method_hook(self, o, &ZStr::from_slice(m))
                        .is_some()
                        || crate::builtins::spl_iterators::forward(o, m).is_some()
                        || ce.magic.call.is_some()
                }
                // `get_static_method_fallback`: a `__call` on the calling
                // frame's `$this` answers when it is an instance of the class,
                // then `__callstatic`
                None => {
                    let fi = self.caller_frame_idx();
                    if ce.magic.call.is_some()
                        && self.frames[fi]
                            .this
                            .as_ref()
                            .is_some_and(|t| t.ce().instance_of(ce) && t.ce().magic.call.is_some())
                    {
                        return true;
                    }
                    ce.magic.callstatic.is_some()
                }
            },
        }
    }

    pub(crate) fn op_callable_convert(&mut self, fi: usize, op: &Op) {
        let Some(call) = self.frames[fi].calls.pop() else {
            return;
        };
        let c = self.closure_from_call(call);
        if let Some(c) = c {
            self.set(fi, op.result, Zval::Obj(c));
        }
    }
}

pub fn find_double_colon(s: &[u8]) -> Option<usize> {
    s.windows(2).position(|w| w == b"::")
}

/// `get_callable_name_ex`.
pub fn callable_name(v: &Zval) -> ZStr {
    match v {
        Zval::Str(s) => s.clone(),
        Zval::Arr(a) => {
            let t = a.query_int(0, Zval::deref);
            let m = a.query_int(1, Zval::deref);
            match (t, m) {
                (Some(Zval::Obj(o)), Some(Zval::Str(m))) => {
                    let mut s = o.class_name().to_vec();
                    s.extend_from_slice(b"::");
                    s.extend_from_slice(&m);
                    ZStr::new(s)
                }
                (Some(Zval::Str(c)), Some(Zval::Str(m))) => {
                    let mut s = c.to_vec();
                    s.extend_from_slice(b"::");
                    s.extend_from_slice(&m);
                    ZStr::new(s)
                }
                _ => ZStr::from("Array"),
            }
        }
        Zval::Obj(o) => {
            // `get_callable_name_ex`: a closure names its own function
            // (the `{closure:...}` display name), anything else its __invoke
            // (API.c:4135)
            if o.ce().lcname.as_bytes() == b"closure"
                && let Some(n) = Vm::closure_func_name(o)
            {
                return n;
            }
            let mut s = o.class_name().to_vec();
            s.extend_from_slice(b"::__invoke");
            ZStr::new(s)
        }
        Zval::Ref(r) => callable_name(&r.borrow()),
        // `zval_get_string_func`: scalars print, null and resources give ""
        Zval::Long(l) => ZStr::from(l.to_string()),
        // shortcut: the default precision, upgrade if an ini_set(precision)
        // test needs the configured one here
        Zval::Double(d) => ZStr::from(crate::vm::fmt::format_double_prec(*d, 14)),
        Zval::Bool(true) => ZStr::from("1"),
        Zval::Resource(r) => ZStr::from(format!("Resource id #{}", r.id)),
        _ => ZStr::from(""),
    }
}

#[cfg(test)]
mod adjacent_call_tests {
    use super::*;
    use crate::vm::execute::DispatchCursor;

    #[test]
    fn repeated_string_callbacks_handle_binary_inputs_and_resume_at_coercions() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let status = vm.run_direct(
            r#"
            $map = static fn($s) => strtoupper($s);
            $change = static fn($match) => strtoupper($match[0]);
            foreach ([['x', 'y'], ['a', "b\0c", 'd'], ['z', 12]] as $input) {
                echo implode('-', array_map($map, $input)), '/';
                echo preg_replace_callback('/[a-z]+/', $change, 'a1bc', -1, $n), $n, '/';
            }
            echo preg_replace_callback('/[a-z]+/', $change, str_repeat('a', 65), 1, $n), $n;
            "#,
        );
        assert_eq!(status, 0);
        let mut expected = b"X-Y/A1BC2/A-B\0C-D/A1BC2/Z-12/A1BC2/".to_vec();
        expected.extend_from_slice(&[b'A'; 65]);
        expected.push(b'1');
        assert_eq!(vm.take_output(), expected);
    }

    #[test]
    fn retirement_reuses_the_shell_and_releases_every_php_owner() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let func = vm.dummy_func();
        let ce = vm.find_class(b"stdClass").unwrap();
        let receiver = ZObj::from_defaults(&ce);
        let weak = receiver.downgrade();
        let mut frame = Frame::with_slots_and_scope(
            func.clone(),
            None,
            crate::value_buffer::ValueBuffer::undef(1),
            Some(ce.clone()),
        );
        frame.slots[0] = Zval::Obj(receiver.clone());
        frame.this = Some(receiver.clone());
        frame.closure = Some(receiver.clone());
        frame.called_scope = Some(ce);
        frame.args.push(Zval::Obj(receiver.clone()));
        frame.cold_mut().path.base = super::super::PathBase::Value(Zval::Obj(receiver));
        frame.calls.push(Call::new(func.clone()));
        frame.calls.drop_last();
        let capacity = frame.calls.capacity();
        vm.frames.push(frame);
        let address = vm.frames.as_ptr();
        vm.pop_or_recycle_frame();
        assert!(vm.frames.is_empty());
        assert_eq!(weak.strong_count(), 0);
        assert_eq!(vm.frame_pool.cold.len(), 1);
        assert_eq!(vm.frame_pool.calls.len(), 1);
        assert_eq!(vm.frame_pool.calls[0].capacity(), capacity);

        vm.frames.push(Frame::with_slots_and_scope(
            func.clone(),
            None,
            Default::default(),
            None,
        ));
        assert_eq!(vm.frames.as_ptr(), address);
        assert!(vm.frame().calls.is_empty());
        assert!(vm.frame().args.is_empty());
        assert!(vm.frame().slots.is_empty());
        assert!(vm.frame().this.is_none() && vm.frame().closure.is_none());
        assert!(matches!(
            vm.frame_cold_mut(0).path.base,
            super::super::PathBase::None
        ));
        vm.pop_or_recycle_frame();

        // An ordinary frame with only a pending call also releases all its owners.
        vm.frames.push(Frame::new(func.clone(), None));
        let object = ZObj::from_defaults(&vm.find_class(b"stdClass").unwrap());
        let weak = object.downgrade();
        let mut pending = Call::new(func);
        pending.this = Some(object);
        vm.push_call(0, pending);
        vm.pop_or_recycle_frame();
        assert_eq!(weak.strong_count(), 0);
        assert!(vm.frames.is_empty());
    }

    #[test]
    fn plain_retirement_with_a_full_call_pool_releases_pending_owners() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let func = vm.dummy_func();
        let receiver = ZObj::from_defaults(&vm.find_class(b"stdClass").unwrap());
        // Fill the pool without borrowing a buffer back on the next push.
        for _ in 0..32 {
            let mut frame = Frame::new(func.clone(), None);
            frame.calls.push(Call::new(func.clone()));
            frame.calls.drop_last();
            vm.frames.push(frame);
            vm.pop_or_recycle_frame();
        }
        assert_eq!(vm.frame_pool.calls.len(), 32);
        let mut frame = Frame::new(func.clone(), None);
        frame.flags = fflags::BORROWED_THIS | fflags::EXTRA_SCALAR;
        frame.this = Some(receiver.clone());
        frame.slots = crate::value_buffer::ValueBuffer::undef(1);
        frame.slots[0] = Zval::Long(5);
        let mut pending = Call::new(func);
        pending.this = Some(receiver.clone());
        frame.calls.push(pending);
        vm.frames.push(frame);
        vm.pop_or_recycle_frame_used(0, 0);
        assert_eq!(receiver.refcount(), 1);
        assert_eq!(vm.frame_pool.calls.len(), 32);
        assert!(vm.frames.is_empty());
        assert!(crate::value_buffer::ValueBuffer::undef(1)[0].is_undef());
    }

    #[test]
    fn plain_retirement_releases_extras_and_resets_the_stack_tail() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let func = vm.dummy_func();
        let text = ZStr::from_slice(b"live");
        let mut frame = Frame::with_slots_and_scope(
            func.clone(),
            None,
            crate::value_buffer::ValueBuffer::undef(3),
            None,
        );
        frame.slots[0] = Zval::Str(text.clone());
        frame.slots[2] = Zval::Long(17);
        frame.flags |= fflags::EXTRA_SCALAR;
        vm.frames.push(frame);
        vm.pop_or_recycle_frame_used(0, 1);
        assert_eq!(text.rc_count(), 1);

        let slots = crate::value_buffer::ValueBuffer::undef(3);
        assert!(slots.iter().all(Zval::is_undef));
        let mut frame = Frame::with_slots_and_scope(func, None, slots, None);
        frame.args.push(Zval::Str(text.clone()));
        vm.frames.push(frame);
        vm.pop_or_recycle_frame_used(0, 0);
        assert_eq!(text.rc_count(), 1);
        assert!(vm.frames.is_empty());
    }

    #[test]
    fn empty_argument_views_and_closures_retain_owners_until_retirement() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let class = vm.find_class(b"stdClass").unwrap();
        let object = ZObj::from_defaults(&class);
        let text = ZStr::from_slice(b"hidden");
        for with_closure in [false, true] {
            let mut frame = Frame::new(vm.dummy_func(), None);
            if with_closure {
                frame.closure = Some(object.clone());
                frame.this = Some(object.clone());
                assert_eq!(object.refcount(), 3);
            } else {
                frame.args = Arguments::from([Zval::Str(text.clone())]).slice(1..);
                assert!(frame.args.is_empty());
                assert_eq!(text.rc_count(), 2);
            }
            vm.frames.push(frame);
            vm.pop_or_recycle_frame_used(0, 0);
            assert_eq!(text.rc_count(), 1);
            assert_eq!(object.refcount(), 1);
            assert!(vm.frames.is_empty());
        }
    }

    #[test]
    fn recycled_frames_stay_out_of_the_live_stack_during_transfers() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let func = vm.dummy_func();
        for i in 0..6 {
            let mut frame = Frame::new(func.clone(), None);
            frame.ip = i;
            vm.frames.push(frame);
        }
        vm.pop_or_recycle_frame();
        vm.pop_or_recycle_frame();
        assert_eq!(
            vm.frames.iter().map(|f| f.ip).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        assert_eq!(vm.frames.pop().unwrap().ip, 3);
        assert_eq!(vm.frames.len(), 3);
        vm.frames.push(Frame::new(func, None));
        assert_eq!(vm.frame().ip, 0);
    }

    #[test]
    fn retiring_promoted_builtin_arguments_keeps_reads_and_clears_the_tail() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let text = ZStr::from_slice(b"read");
        let alias = ZRef::new(Zval::Long(5));
        for promoted in 1..=3 {
            let mut values = ArgumentValues::try_stack_capacity(3).unwrap();
            values.push(Zval::Str(text.clone()));
            values.push(Zval::Long(7));
            values.push(Zval::Ref(alias.clone()));
            let args = Arguments::from(values);
            let read = args.at(0);
            let handle = args.slot_handle(promoted - 1).unwrap();
            args.retire_builtin(&mut vm.args_pool);
            assert!(handle.replace(Zval::Null).is_err());
            assert!(matches!(&*read, Zval::Str(s) if ZStr::ptr_eq(s, &text)));
            assert_eq!(alias.refcount(), 1);
            assert_eq!(alias.0.gc_idx.get(), 0);
            assert!(vm.args_pool.last().unwrap().is_empty());
            assert!(
                crate::value_buffer::ValueBuffer::undef(3)
                    .iter()
                    .all(Zval::is_undef)
            );
            drop(read);
            assert_eq!(text.rc_count(), 1);
        }
    }

    #[test]
    fn constructors_preserve_references_and_evaluate_unused_arguments() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                "class Holder {
                public $value;
                function __construct($v) { $this->value = $v; }
            }
            class Linked {
                function __construct(&$v) { ++$v; }
            }
            class EmptyObject {}
            function exercise($n) {
                $a = new Holder($n);
                $alias =& $n;
                $b = new Holder($alias);
                new Linked($n);
                new EmptyObject(++$n);
                echo $a->value, $b->value, $n;
            }
            exercise(1); exercise(2);"
            ),
            0
        );
        assert_eq!(vm.take_output(), b"113224");
    }

    #[test]
    fn direct_positional_builtin_preserves_pending_calls_and_frame_checks() {
        use crate::value_buffer::ValueBuffer;
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let strlen = vm.find_function(b"strlen").unwrap();
        let map = vm.find_function(b"array_map").unwrap();
        let mut caller =
            Frame::with_slots_and_scope(strlen.clone(), None, ValueBuffer::undef(1), None);
        caller.calls.push(Call::new(map.clone()));
        vm.frames.push(caller);
        let op = Op::new(
            Opcode::DoFcall,
            Operand::Unused,
            Operand::Unused,
            Operand::Tmp(0),
            1,
        );

        let mut args = ValueBuffer::with_capacity(1);
        args.push(Zval::from("abc"));
        vm.dispatch_direct_positional_builtin(0, &op, strlen.clone(), args);
        assert!(matches!(vm.frames[0].slots[0], Zval::Long(3)));

        vm.frames[0].slots[0] = Zval::from("old");
        let mut args = ValueBuffer::with_capacity(2);
        args.push(Zval::Null);
        args.push(Zval::new_arr());
        vm.dispatch_direct_positional_builtin(0, &op, map.clone(), args);
        assert!(matches!(vm.frames[0].slots[0], Zval::Arr(_)));
        // Neither the prepared query nor the null callback needed a frame.
        assert!(vm.args_pool.is_empty());

        let mut args = ValueBuffer::with_capacity(1);
        args.push(Zval::Ref(ZRef::new(Zval::from("text"))));
        vm.dispatch_direct_positional_builtin(0, &op, strlen.clone(), args);
        assert!(matches!(vm.frames[0].slots[0], Zval::Long(4)));
        assert!(!vm.args_pool.is_empty());

        vm.error_handler_call = true;
        vm.dispatch_direct_positional_builtin(0, &op, strlen, ValueBuffer::new());
        assert!(!vm.error_handler_call);
        assert_eq!(
            vm.exception.as_ref().unwrap().ce().name.as_bytes(),
            b"ArgumentCountError"
        );
        assert_eq!(vm.frames.len(), 1);
        assert_eq!(vm.frames[0].calls.len(), 1);
        assert!(FuncRef::ptr_eq(&vm.frames[0].calls[0].func, &map));
    }

    #[test]
    fn integer_defaults_follow_the_declaration_and_live_constant_table() {
        use crate::constexpr::CExpr;
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut func = vm.find_function(b"htmlspecialchars").unwrap();
        let key = ZStr::from("ENT_QUOTES");
        let mut entry = vm.builtin_constants.map[&key].clone();
        let read = |vm: &mut Vm, f: &FuncRef| match vm.builtin_default(f, 1) {
            Some(Zval::Long(n)) => n,
            _ => panic!("expected an integer default"),
        };
        let original = read(&mut vm, &func);
        assert_eq!(read(&mut vm, &func), original);
        entry.value = Zval::Long(1024);
        vm.constants.insert(key.clone(), entry);
        assert_eq!(read(&mut vm, &func), 1024 | (original & !3));
        vm.constants.get_mut(&key).unwrap().value = Zval::Long(2048);
        assert_eq!(read(&mut vm, &func), 2048 | (original & !3));
        vm.constants.remove(&key);
        assert_eq!(read(&mut vm, &func), original);
        FuncRef::make_mut(&mut func).params[1].default = Some(CExpr::Const {
            name: key,
            fallback: None,
            line: 1,
        });
        assert_eq!(read(&mut vm, &func), 3);
    }

    #[test]
    fn only_a_completed_call_advances_the_cursor_and_timer() {
        let op = |code| Op::new(code, Operand::Unused, Operand::Unused, Operand::Unused, 1);
        let ops = [
            op(Opcode::Nop),
            op(Opcode::InitFcallByName),
            op(Opcode::SendVal),
            op(Opcode::DoFcall),
            op(Opcode::Return),
        ];
        let mut cursor = DispatchCursor {
            ops: &ops,
            op: &ops[1],
            ip: 1,
            timeout_countdown: 2,
            can_fuse: true,
            fast_pure: false,
            direct_fuse_tried: false,
        };
        assert!(!cursor.try_adjacent_call(2, |_, _| panic!("timer due")));
        cursor.timeout_countdown = 3;
        cursor.can_fuse = false;
        assert!(!cursor.try_adjacent_call(2, |_, _| panic!("stepping")));
        cursor.can_fuse = true;
        assert!(!cursor.try_adjacent_call(0, |_, _| panic!("no span")));
        assert!(!cursor.try_adjacent_call(2, |_, _| false));
        assert_eq!((cursor.ip, cursor.timeout_countdown), (1, 3));
        assert!(std::ptr::eq(cursor.op, &ops[1]));
        assert!(cursor.try_adjacent_call(2, |ip, site| {
            assert_eq!(ip, 1);
            assert!(std::ptr::eq(site, &ops[1..=3]));
            true
        }));
        assert_eq!((cursor.ip, cursor.timeout_countdown), (3, 1));
        assert!(std::ptr::eq(cursor.op, &ops[3]));
    }
}
