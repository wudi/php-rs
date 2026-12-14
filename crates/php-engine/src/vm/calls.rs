//! Calls: INIT_*/SEND_*/DO_FCALL, RECV, RETURN, callables, and calling
//! user code from builtins.

#![forbid(unsafe_code)]

use crate::array::{ArrayHandle, BoxArray};
use std::rc::Rc;

use super::objects::MethodLookup;
use super::{Call, Frame, Vm, fflags};
use crate::args::ArgumentValues;
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::builtins::string::{explode_value, substr_value};
use crate::class::ClassEntry;
use crate::compile::expr::{
    SEND_ARGS, SEND_FROM_CALL, SEND_TEMP_WRITE, SEND_THIS, SEND_USER, SEND_VAL_EX,
};
use crate::func::{FastBuiltin, Func, FuncBody, FuncRef, acc};
use crate::object::ZObj;
use crate::opcode::{METHOD_NAME_LOWERCASE, Op, Opcode, Operand, fetch_class};
use crate::zval::{ZRef, ZStr, Zval};

impl super::execute::DispatchCursor<'_> {
    /// Only commit the call and its sends once the handler succeeds.
    /// A miss resumes at INIT with all operands and the timer intact.
    #[inline(always)]
    fn try_adjacent_call(&mut self, span: u32, run: impl FnOnce(usize, &[Op]) -> bool) -> bool {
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
fn plain_arguments(frame: &Frame, func: &FuncRef, sends: &[Op]) -> bool {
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
fn positional_slots(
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

impl Call {
    /// A surplus scalar has no destructor or reference identity. Keep it
    /// after the opcode slots for func_get_args and backtraces. Values
    /// with ownership stay in Arguments to preserve frame destruction order.
    #[inline]
    fn has_extra_scalar(&self, nparams: usize) -> bool {
        !self.func.is_variadic() && Self::extra_scalar(&self.args, nparams)
    }

    #[inline]
    fn extra_scalar(args: &[Zval], nparams: usize) -> bool {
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

    /// An existing CV reference can supply either its value or its handle.
    /// Leave creating a reference and diagnosing invalid sends to op_send.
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
        let by_ref = self.func.arg_by_ref(argno - 1);
        let value = match op.op1 {
            Operand::Cv(i) => match &slots[i as usize] {
                Zval::Ref(r) if op.code == Opcode::SendVarEx && op.ext == argno as u32 => {
                    if by_ref {
                        Zval::Ref(r.clone())
                    } else {
                        let inner = r.borrow();
                        if inner.is_undef() {
                            return false;
                        }
                        inner.clone()
                    }
                }
                Zval::Undef | Zval::Ref(_) => return false,
                v if !by_ref => v.clone(),
                _ => return false,
            },
            _ if by_ref => return false,
            Operand::Tmp(i) => match &slots[i as usize] {
                Zval::Undef | Zval::Ref(_) => return false,
                _ => std::mem::replace(&mut slots[i as usize], Zval::Undef),
            },
            Operand::Const(i) => literals[i as usize].clone(),
            _ => return false,
        };
        self.push_positional(pool, value);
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
    pub(super) fn push_positional(
        &mut self,
        pool: &mut crate::value_buffer::SlotPool,
        value: Zval,
    ) {
        if self.args.capacity() == 0
            && let FuncBody::User(oa) = &self.func.body
            && oa.auto_globals.is_empty()
            && !self.func.is_variadic()
        {
            let count = oa.num_slots as usize;
            self.args = if self.magic_name.is_none() && !oa.is_generator {
                pool.pending(count)
            } else {
                pool.acquire(count)
            };
        }
        self.args.push(value);
    }
}

/// Maximum frame depth before "Maximum call stack size" (approximation of
/// zend.max_allowed_stack_size).
const MAX_FRAMES: usize = 50_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CallableCheck {
    Quiet,
    Warn,
    NativeMethod,
}

/// " ($name)" for an argument error, empty when the arg has no arg_info
/// (never for the variadic tail, zend_execute_API.c:643).
fn param_suffix(func: &Func, arg_num: usize) -> String {
    match func.arg_name(arg_num) {
        Some(p) => format!(" (${})", p.to_string_lossy()),
        None => String::new(),
    }
}

/// `zend_pass_function`: the dummy callee of `new` on a class with no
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
            (a.len() as i64) - (b.len() as i64)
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
            (a.len() as i64) - (b.len() as i64)
        } else {
            diff
        }
    };
    Some(Zval::Long(v))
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
fn accepts_plain_object(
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
    if ty.mask & crate::types::mask::CALLABLE != 0 && ce.magic.invoke.is_some() {
        return true;
    }
    for member in &ty.classes {
        if let crate::types::TypeClass::Name(name) = member {
            let nbytes = name.as_bytes();
            if ce.lcname.as_bytes().len() == nbytes.len() && ce.lcname.eq_ignore_ascii_case(nbytes)
            {
                return true;
            }
            if (nbytes.len() == 4 && nbytes.eq_ignore_ascii_case(b"self"))
                || (nbytes.len() == 6 && nbytes.eq_ignore_ascii_case(b"parent"))
            {
                continue;
            }
            let mut cur = ce.parent.as_deref();
            while let Some(p) = cur {
                if p.lcname.as_bytes().len() == nbytes.len()
                    && p.lcname.eq_ignore_ascii_case(nbytes)
                {
                    return true;
                }
                cur = p.parent.as_deref();
            }
            if ce.interfaces.iter().any(|ic| {
                ic.lcname.as_bytes().len() == nbytes.len() && ic.lcname.eq_ignore_ascii_case(nbytes)
            }) {
                return true;
            }
        }
    }
    false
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
            self.push_call(fi, Call::new(f));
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
                    *oa.fn_cache[opi].borrow_mut() = Some(f.clone());
                    oa.fn_cache_dirty.set(true);
                }
                self.push_call(fi, Call::new(f))
            }
            None => {
                let mut m = b"Call to undefined function ".to_vec();
                m.extend_from_slice(&name);
                m.extend_from_slice(b"()");
                self.throw_error_bytes("Error", &m);
            }
        }
    }

    /// `ZEND_INIT_USER_CALL` (`zend_compile_init_user_func`): the callee is a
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
            // the resolution's deprecation handler threw: zend_is_callable_ex
            // has no error text to report
            self.type_error(format!(
                "{}(): Argument #1 ($callback) must be a valid callback, (null)",
                name.to_string_lossy()
            ));
            return;
        }
        let Some(mut call) = call else { return };
        call.dynamic = true;
        self.frames[fi].calls.push(call);
    }

    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    #[inline]
    pub(crate) fn cached_dynamic_leaf(&self, fi: usize, ip: usize, name: &ZStr) -> Option<FuncRef> {
        #[cfg(feature = "jit")]
        if self.jit_profile_calls {
            return None;
        }
        let func = self.frames[fi]
            .oa
            .as_ref()?
            .cached_dynamic_function(ip, name)?;
        let oa = func.op_array()?;
        if oa.fast_abi_code.get() <= 1
            || !oa.is_dynamic_leaf()
            || self.frames.len() >= MAX_FRAMES
            || crate::builtins::pcntl::interrupt_requested()
            || (self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit)
        {
            return None;
        }
        Some(func)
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
        // ZEND_INIT_DYNAMIC_CALL checks EG(exception) right after resolving an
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
            {
                if let Some(previous) = oa.fn_cache[ip].replace(Some(call.func.clone())) {
                    let mut fallback = oa.dynamic_call_fallback.borrow_mut();
                    if fallback.is_empty() {
                        fallback.resize(oa.ops.len(), None);
                    }
                    fallback[ip] = Some(previous);
                }
                oa.fn_cache_dirty.set(true);
            }
            // ZEND_INIT_DYNAMIC_CALL: every kind, not only a plain name
            call.dynamic = true;
            self.push_call(fi, call);
        }
    }

    /// Resolve a callable value into a pending call (`zend_init_dynamic_call_*`).
    pub fn callable_to_call(
        &mut self,
        fi: usize,
        v: &Zval,
        for_dynamic_call: bool,
    ) -> Option<Call> {
        self.resolve_callable(fi, v, for_dynamic_call, false)
    }

    /// Resolve a callback invoked through Zend's `zend_call_method`. A
    /// receiver supplies the called scope, otherwise the lookup class does.
    #[cfg(all(unix, feature = "ext-ev"))]
    pub(crate) fn callable_to_method_call(&mut self, fi: usize, v: &Zval) -> Option<Call> {
        // PECL checks callability before publishing the callback. This is
        // where Zend reports relative-name deprecations, even on failure.
        if !self.check_callable_at(v, None, fi, CallableCheck::NativeMethod)
            || self.callable_registration_interrupted()
        {
            return None;
        }
        self.resolve_callable(fi, v, false, true)
    }

    fn resolve_callable(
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
                let (Some(target), Some(m)) = (a.get_int(0), a.get_int(1)) else {
                    self.plain_error("Array callback has to contain indices 0 and 1");
                    return None;
                };
                let target = target.deref();
                let Zval::Str(mname) = m.deref() else {
                    self.plain_error("Second array member is not a valid method");
                    return None;
                };
                match target {
                    Zval::Obj(o) => {
                        if let Some(p) = find_double_colon(&mname) {
                            // [$obj, 'Parent::method']: the member names its
                            // own class (`zend_is_callable_check_func`)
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
                            // its own class (`zend_is_callable_check_func`)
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
                if let Some(c) = self.closure_call(o) {
                    return Some(c);
                }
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
            // zend_is_callable_check_class only binds an ambient instance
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
    /// error (`zend_init_dynamic_call_string` / `_array`).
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
        if self.invalid_method_receiver(o) {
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

    fn literal_method_call_for(&mut self, fi: usize, o: ZObj, op: &Op) -> Option<Call> {
        let ce = o.ce();
        if ce.has_internal_handlers && self.invalid_method_receiver(&o) {
            o.drop_borrow();
            return None;
        }
        let cache_slot = op.ext & !METHOD_NAME_LOWERCASE;
        let frame = &self.frames[fi];
        let oa = frame.oa.as_ref().unwrap();
        let caller_scope = frame.scope.as_ref().map(|s| s.id);
        if let Some(index) = oa.method_cache.get_scoped(cache_slot, ce.id, caller_scope)
            && let Some((_, function)) = ce.methods.get_index(index)
        {
            let mut c = Call::new(function.clone());
            c.called_scope = Some(ce.clone());
            c.this = Some(o);
            return Some(c);
        }
        let Some(name) = self.read_method_name(fi, op.op2) else {
            o.drop_borrow();
            return None;
        };
        let call = self.resolve_instance_call(fi, &o, &name, op.ext);
        o.drop_borrow();
        call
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
                // object handlers may still answer (`zend_closure_get_method`)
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

    /// INIT_STATIC_METHOD_CALL semantics (`zend_std_get_static_method`).
    pub(crate) fn static_call_for(
        &mut self,
        fi: usize,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        obj: Option<ZObj>,
    ) -> Option<Call> {
        let scope = self.scope_of(fi);
        let this = obj.or_else(|| self.frames[fi].this.clone());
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
                if let Some(c) = self.magic_static_call(ce, name, this.as_ref()) {
                    return Some(c);
                }
                // a throwing deprecation inside the fallback ends the lookup
                // (`zend_std_get_static_method` returns NULL, handler raises)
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
        // `zend_std_get_static_method` (zend_object_handlers.c:2070) runs this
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
            match this {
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
            // reports Foo::bar (zend_object_handlers.c:2070)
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

    #[inline]
    fn finish_direct_result(&mut self, fi: usize, end: usize, call: &Op, value: Zval) {
        self.frames[fi].ip = end as u32 + 1;
        if call.ext & crate::compile::stmt::RESULT_UNUSED == 0 {
            self.set(fi, call.result, value);
        }
    }

    #[inline(always)]
    fn can_enter_direct_call(&self) -> bool {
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
            #[cfg(feature = "jit")]
            if self.jit_enabled && self.jit_profile_calls {
                return false;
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
        #[cfg(feature = "jit")]
        if self.jit_enabled && callee_oa.has_integer_loops {
            return false;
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
        #[cfg(feature = "jit")]
        if self.jit_enabled && callee_oa.has_integer_loops {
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
        #[cfg(feature = "jit")]
        if self.jit_enabled && (self.jit_profile_calls || callee_oa.has_integer_loops) {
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
                #[cfg(feature = "jit")]
                if self.jit_enabled && (self.jit_profile_calls || callee_oa.has_integer_loops) {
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
        self.finish_direct_result(fi, end, call, val);
        true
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
                a.for_each_entry(|k, v| match k {
                    Key::Int(_) => {
                        out.push(v.clone());
                    }
                    Key::Str(_) => out.set(k.clone(), v.clone()),
                });
                b.for_each_entry(|k, v| match k {
                    Key::Int(_) => {
                        out.push(v.clone());
                    }
                    Key::Str(_) => out.set(k.clone(), v.clone()),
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

        let entry = if self.is_jit_enabled() {
            0
        } else {
            callee.func.positional_entry(sends.len() as u32)
        };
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
        if let Some(caller_scope) = &self.frames[fi].scope
            && caller_scope.id == sid
        {
            return caller_scope.clone();
        }
        crate::class::class_by_id(sid)
    }

    #[inline]
    pub(crate) fn try_fast_do_fcall_user(&mut self, fi: usize, op: &Op) -> bool {
        #[cfg(feature = "jit")]
        if self.jit_enabled && self.jit_profile_calls {
            return false;
        }
        if self.delayed_oom.is_some()
            || self.exception.is_some()
            || self.exc_handler_call
            || self.error_handler_call
            || self.safepoint.get() != 0
            || crate::builtins::pcntl::interrupt_requested()
            || self.frames.len() >= MAX_FRAMES
        {
            return false;
        }
        let ok = {
            let Some(call) = self.frames[fi].calls.last() else {
                return false;
            };
            !call.has_named
                && call.named.is_none()
                && call.magic_name.is_none()
                && call.func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) == 0
                && matches!(
                    &call.func.body,
                    FuncBody::User(oa)
                        if oa.auto_globals.is_empty()
                            && oa.constant_return().is_none()
                )
        };
        if !ok {
            return false;
        }
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            return false;
        }
        let mut call = self.frames[fi].calls.pop().unwrap();
        let FuncBody::User(oa) = &call.func.body else {
            unreachable!()
        };
        let oa = oa.clone();
        let num_slots = oa.num_slots as usize;
        let nparams = call.func.num_params();
        let n = call.args.len();
        let called_scope = call.called_scope.take();
        let scope = call
            .func
            .scope
            .map(|sid| self.resolve_scope_ce(fi, sid, called_scope.as_ref()));
        let mut extra_args = None;
        let mut extra_scalar = false;
        let slots = if n <= nparams {
            call.args.take_frame_slots(num_slots)
        } else if !self.is_jit_enabled() && !oa.is_generator && call.has_extra_scalar(nparams) {
            extra_scalar = true;
            call.take_slots_with_extra(num_slots)
        } else if nparams == 0 && call.func.is_variadic() {
            // No fixed parameters consume the leading values. Transfer the
            // entire positional buffer to the frame's extra arguments.
            extra_args = Some(crate::args::Arguments::from(std::mem::take(&mut call.args)));
            crate::value_buffer::ValueBuffer::undef(num_slots)
        } else {
            let mut s = crate::value_buffer::ValueBuffer::undef(num_slots);
            let mut args = std::mem::take(&mut call.args).into_iter();
            for i in 0..nparams {
                s[i] = args.next().unwrap();
            }
            let mut extra = crate::args::Arguments::new();
            for v in args {
                extra.push(v);
            }
            extra_args = Some(extra);
            s
        };
        let implicit_this = call.implicit_this && !oa.is_generator;
        let entry = if n == 0 || self.is_jit_enabled() {
            0
        } else {
            call.func.prepared_entry(n as u32, &slots)
        };
        let build = || {
            let mut f = Frame::with_slots_and_scope(call.func, Some(oa), slots, scope);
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
            f
        };
        if call.closure.is_none() {
            self.frames.push_with(build);
            return true;
        }
        let mut f = build();
        if let Some(c) = call.closure {
            self.setup_closure_frame(&mut f, c);
        }
        self.frames.push(f);
        true
    }

    #[inline]
    pub(crate) fn frame_cold_mut(&mut self, fi: usize) -> &mut super::FrameCold {
        if self.frames[fi].cold.is_none()
            && let Some(cold) = self.cold_frame_pool.pop()
        {
            self.frames[fi].cold = Some(cold);
        }
        self.frames[fi].cold_mut()
    }

    #[inline(always)]
    pub(crate) fn push_call(&mut self, fi: usize, call: Call) {
        self.frames[fi].calls.push(call);
    }

    #[inline]
    pub(crate) fn pop_or_recycle_frame(&mut self, fi: usize) {
        let used = self.frames[fi]
            .oa
            .as_ref()
            .map_or(usize::MAX, |o| o.num_slots as usize);
        self.pop_or_recycle_frame_used(fi, used);
    }

    #[inline(always)]
    pub(crate) fn pop_or_recycle_frame_used(&mut self, fi: usize, used: usize) {
        let frame = &mut self.frames[fi];
        frame.release_borrowed_this();
        // The stack allocator must erase the extra slot on reuse too.
        let used = if frame.flags & fflags::EXTRA_SCALAR != 0 {
            frame.slots.len()
        } else {
            used
        };
        if frame.cold.is_none() && frame.slots.is_on_stack() {
            frame.slots.clamp_stack_len(used);
            self.frames.truncate(fi);
            return;
        }
        self.recycle_frame_storage(fi, used);
    }

    fn recycle_frame_storage(&mut self, fi: usize, used: usize) {
        if let Some(mut cold) = self.frames[fi].cold.take()
            && self.cold_frame_pool.len() < 32
            && cold.prev.is_none()
        {
            cold.path = Default::default();
            cold.sym = None;
            cold.sym_before_cvs = 0;
            cold.generator = None;
            cold.iters.clear();
            cold.named_extra = None;
            cold.silence.clear();
            self.cold_frame_pool.push(cold);
        }
        if self.frames[fi].slots.is_on_stack() {
            self.frames[fi].slots.clamp_stack_len(used);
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
        // ZEND_INIT_METHOD_CALL re-checks EG(exception) after reading an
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
            if let Some(mut c) = self.literal_method_call_for(fi, o, op) {
                c.implicit_this = op.op1.is_unused()
                    && c.this
                        .as_ref()
                        .zip(self.frames[fi].this.as_ref())
                        .is_some_and(|(target, caller)| ZObj::ptr_eq(target, caller));
                self.frames[fi].calls.push(c);
            }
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
            self.frames[fi].calls.push(c);
        }
        // ZEND_INIT_METHOD_CALL hands a TMP/VAR receiver's reference to the call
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

    /// `zend_get_call_trampoline_func`: the trampoline's `function_name` is the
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
            && let Some((cid, midx)) = self.frames[fi]
                .oa
                .as_ref()
                .and_then(|oa| oa.static_method_cache.get_named(op.jmp))
        {
            let ce = crate::class::class_by_id(cid);
            if let Some((_, func)) = ce.methods.get_index(midx) {
                let mut c = Call::new(func.clone());
                c.called_scope = Some(ce);
                self.frames[fi].calls.push(c);
                return;
            }
        }
        let kind = op.ext & 0xff;
        let Some(ce) = self.resolve_class_operand(fi, op.op1, kind) else {
            return;
        };
        let n = self.rd(fi, op.op2);
        // ZEND_INIT_STATIC_METHOD_CALL checks EG(exception) after reading the
        // method name (an undefined CV whose error handler threw wins)
        if self.exception.is_some() {
            return;
        }
        let Zval::Str(name) = n else {
            self.plain_error("Method name must be a string");
            return;
        };
        // `zend_compile_static_call` turns a literal `__construct` name into
        // an UNUSED op2, and the handler then calls `ce->constructor`
        // (zend_vm_def.h:3825): no `__callStatic` fallback
        if name.as_bytes().eq_ignore_ascii_case(b"__construct") {
            match ce.magic.ctor.clone() {
                None => {
                    self.plain_error("Cannot call constructor");
                }
                Some(ctor) => {
                    let mut c = Call::new(ctor);
                    // `ZEND_INIT_STATIC_METHOD_CALL`'s constructor branch
                    // keeps `EX(This)` when it is an instance of the class
                    // (`parent::__construct()` from a child ctor)
                    let this = self.frames[fi].this.clone();
                    // a private constructor is only callable on the object's
                    // own class (zend_vm_def.h:3831)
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
                    self.frames[fi].calls.push(c);
                }
            }
            return;
        }
        let looked_up = self.static_call_for(fi, &ce, &name, None);
        // `zend_std_get_static_method` hands back NULL after a throwing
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
            && c.func.flags & acc::PUBLIC != 0
            && c.func.flags & (acc::DEPRECATED | acc::ABSTRACT) == 0
            && let Some(midx) = ce
                .methods
                .get_index_of(name.as_bytes().to_ascii_lowercase().as_slice())
            && let Some(oa) = self.frames[fi].oa.as_ref()
        {
            oa.static_method_cache.insert(op.jmp, ce.id, midx);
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
        self.frames[fi].calls.push(c);
    }

    /// `ZEND_INIT_PARENT_PROPERTY_HOOK_CALL`: `parent::$prop::get()/set()` in a
    /// property hook. The parent's hook runs, or - when the parent has none -
    /// its backing slot is read/written directly.
    fn init_parent_hook_call(&mut self, fi: usize, op: &Op) {
        let is_set = op.ext & 1 != 0;
        let scope = self.frames[fi].func.scope;
        let Some(parent) = scope.and_then(|s| crate::class::class_by_id(s).parent.clone()) else {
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
        self.frames[fi].calls.push(c);
    }

    /// Check the argument slots after allocation and class initialization.
    /// If either scheduled work, resume at the normal NEW event boundary
    /// with the object and the pending constructor already installed.
    fn direct_constructor(
        &self,
        fi: usize,
        cursor: &super::execute::DispatchCursor<'_>,
        ctor: &FuncRef,
    ) -> Option<super::OpArrayRef> {
        let len = cursor.op.class_call_span();
        if len == 0
            || cursor.timeout_countdown <= len
            || !self.can_fuse_next_op(fi, cursor)
            || self.delayed_oom.is_some()
            || self.exc_handler_call
            || self.error_handler_call
            || self.abandoning
            || self.frames.len() >= MAX_FRAMES
            || ctor.flags
                & (acc::PRIVATE | acc::PROTECTED | acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD)
                != 0
            || ctor.is_variadic()
            || (len - 1) as usize > ctor.params.len()
        {
            return None;
        }
        let FuncBody::User(oa) = &ctor.body else {
            return None;
        };
        #[cfg(feature = "jit")]
        if self.jit_enabled && self.jit_profile_calls {
            return None;
        }
        let sends = &cursor.ops[cursor.ip + 1..cursor.ip + len as usize];
        if !oa.auto_globals.is_empty()
            || oa.constant_return().is_some()
            || !plain_arguments(&self.frames[fi], ctor, sends)
            || (self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit)
        {
            return None;
        }
        Some(oa.clone())
    }

    pub(crate) fn op_new(&mut self, fi: usize, cursor: &mut super::execute::DispatchCursor<'_>) {
        let op = cursor.op;
        let ip = cursor.ip;
        let kind = op.ext & 0xff;
        let ce = if let Operand::Const(_) = op.op1 {
            let cached = {
                let oa = self.frames[fi].oa.as_ref().unwrap();
                oa.instanceof_cache
                    .borrow()
                    .get(ip)
                    .and_then(|c| c.as_ref().cloned())
            };
            if let Some(c) = cached {
                c
            } else {
                let Some(c) = self.resolve_class_operand(fi, op.op1, kind) else {
                    return;
                };
                if let Some(oa) = self.frames[fi].oa.as_ref() {
                    let mut ic = oa.instanceof_cache.borrow_mut();
                    if ic.len() <= ip {
                        ic.resize(oa.ops.len(), None);
                    }
                    ic[ip] = Some(c.clone());
                }
                c
            }
        } else {
            let Some(c) = self.resolve_class_operand(fi, op.op1, kind) else {
                return;
            };
            c
        };
        let Some(o) = self.instantiate(&ce) else {
            return;
        };
        // A constructor's `$this` is a second handle, and dropping it roots
        // the object (PHP does the same). With no constructor the result is
        // the only handle: cloning and then dropping this one would root an
        // object PHP leaves unrooted (`bug70805` fills the buffer two early).
        match ce.magic.ctor.clone() {
            None => {
                self.set(fi, op.result, Zval::Obj(o));
                // `zend_pass_function`: no constructor still evaluates the
                // arguments. Zero arguments skip straight past DO_FCALL.
                let next_is_call = self.frames[fi].oa.as_ref().is_some_and(|oa| {
                    oa.ops
                        .get(ip + 1)
                        .is_some_and(|o| o.code == Opcode::DoFcall)
                });
                if next_is_call {
                    self.frames[fi].ip = op.jmp;
                } else {
                    self.frames[fi].calls.push(Call::new(pass_func()));
                }
            }
            Some(ctor) => {
                self.set(fi, op.result, Zval::Obj(o.clone()));
                if ctor.flags & (acc::PRIVATE | acc::PROTECTED) != 0 {
                    let scope = self.scope_of(fi);
                    let ok = if ctor.flags & acc::PRIVATE != 0 {
                        scope.as_ref().map(|s| s.id) == ctor.scope
                    } else {
                        ctor.scope.is_some_and(|s| {
                            super::objects::check_protected(
                                &crate::class::class_by_id(s),
                                scope.as_ref(),
                            )
                        })
                    };
                    if !ok {
                        self.release_failed_ctor(&o, fi);
                        let from = match &scope {
                            Some(s) => format!("scope {}", s.name.c_str()),
                            None => "global scope".into(),
                        };
                        self.plain_error(format!(
                            "Call to {} {}() from {from}",
                            super::objects::visibility_str(ctor.flags),
                            super::errors::func_display_name(&ctor)
                        ));
                        return;
                    }
                }
                if let Some(oa) = self.direct_constructor(fi, cursor, &ctor) {
                    let len = op.class_call_span();
                    let end = ip + len as usize;
                    let sends = &cursor.ops[ip + 1..end];
                    let slots = positional_slots(&self.frames[fi], sends, oa.num_slots as usize);
                    let call = &cursor.ops[end];
                    let scope = ctor
                        .scope
                        .map(|sid| self.resolve_scope_ce(fi, sid, Some(&ce)));
                    let mut frame = Frame::with_slots_and_scope(ctor, Some(oa), slots, scope);
                    frame.num_args = len - 1;
                    if !self.is_jit_enabled() {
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
                    self.frames[fi].ip = end as u32 + 1;
                    cursor.op = call;
                    cursor.ip = end;
                    cursor.timeout_countdown -= len;
                    self.frames.push(frame);
                    return;
                }
                let mut c = Call::new(ctor);
                c.this = Some(o);
                c.called_scope = Some(ce);
                c.is_ctor = true;
                self.frames[fi].calls.push(c);
            }
        }
    }

    // ---- SEND -------------------------------------------------------------------------------------

    fn param_index(f: &Func, name: &[u8]) -> Option<usize> {
        f.params
            .iter()
            .position(|p| !p.variadic && p.name.as_bytes() == name)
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

        let index = super::execute::local_or_literal_int(locals, literals, use_op.op2)?;
        let slot = super::objects::path_property_slot(object, scope, oa, property, true)?;
        let mut props = object.props.borrow_mut();
        let Zval::Arr(array) = &mut props[slot] else {
            return None;
        };
        let array = ArrayHandle::get_mut(array)?;
        if let Some(value) = super::execute::local_or_literal_int(locals, literals, data)
            && let Ok(offset) = usize::try_from(index)
            && array.overwrite_packed_scalar(offset, Zval::Long(value))
        {
            return Some(4);
        }
        let displaced = array.replace_existing_int(index, |old| {
            if !super::execute::can_release_slot(old) {
                return None;
            }
            let value = match data {
                Operand::Cv(i) => &locals[i as usize],
                Operand::Const(i) => &literals[i as usize],
                Operand::Tmp(_) => &temps[0],
                _ => return None,
            };
            if matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
                return None;
            }
            Some(if matches!(data, Operand::Tmp(_)) {
                std::mem::take(&mut temps[0])
            } else {
                value.clone()
            })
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
        let by_ref = !is_magic
            && match pidx {
                Some(i) => func.arg_by_ref(i),
                None => {
                    named.is_some()
                        && func.is_variadic()
                        && func.params.last().is_some_and(|p| p.by_ref)
                }
            };
        if by_ref && op.ext & SEND_TEMP_WRITE != 0 {
            self.plain_error("Cannot use temporary expression in write context");
            return;
        }
        // ZEND_SEND_VAR_NO_REF / _EX: a temporary reaching a by-ref parameter
        // is wrapped in a reference with a Notice instead of an Error
        // (zend_vm_def.h:4988, 5019)
        let no_ref = op.code == Opcode::SendVarEx
            && op.ext & (SEND_FROM_CALL | SEND_THIS) == 0
            && by_ref
            && !pidx.is_some_and(|i| func.arg_prefer_ref(i));
        let v = match op.code {
            Opcode::SendVal => {
                let v = self.rd(fi, op.op1);
                let prefer = pidx.is_some_and(|i| func.arg_prefer_ref(i));
                if by_ref && op.ext & SEND_USER != 0 {
                    // ZEND_SEND_USER: a real by-ref parameter warns and is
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
                    // variadic, which is arg #num_args+1 (zend_execute.c:5543)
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
                            // ZEND_SEND_VAR_NO_REF/_EX: a call result is an
                            // IS_VAR, so a value return is wrapped in a
                            // reference with a Notice (zend_vm_def.h:4989)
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
                        // `zend_get_arg_offset_by_name`: every variadic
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
                // ZEND_FETCH_STATIC_PROP_FUNC_ARG dispatches to the R handler,
                // which rejects an unset typed static (`zend_execute.c:3809`)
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
            // fetch. Subsequent path values are owned Zend temporaries.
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

    /// `ZEND_SEND_ARRAY`: spread a call_user_func_array() argument array.
    pub(crate) fn op_send_array(&mut self, fi: usize, op: &Op) {
        let v = self.rd(fi, op.op1).deref();
        let Zval::Arr(a) = v else {
            self.type_error(format!(
                "call_user_func_array(): Argument #2 ($args) must be of type array, {} given",
                v.value_name()
            ));
            return;
        };
        // `zend_fcall_info_args_ex` copies each element as it stands, so a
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
            let by_ref = call.magic_name.is_none() && pidx.is_some_and(|i| func.arg_by_ref(i));
            let prefer = by_ref && pidx.is_some_and(|i| func.arg_prefer_ref(i));
            let v = if by_ref && !prefer && !v.is_ref() {
                // a by-value element for a by-ref parameter warns and is
                // wrapped (zend_vm_def.h:5540)
                self.warn(format!(
                    "{}(): Argument #{}{} must be passed by reference, value given",
                    super::errors::func_display_name(&func),
                    pidx.map_or(0, |i| i + 1),
                    param_suffix(&func, pidx.map_or(0, |i| i + 1))
                ));
                Zval::Ref(ZRef::new(v))
            } else if by_ref {
                v
            } else if call.magic_name.is_some() {
                // the trampoline collects the caller's slots unchanged
                // (`zend_copy_parameters_array`), references included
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

    /// A list has no named keys. If every destination takes a value, copy
    /// directly into the pending call without a key or argument snapshot.
    fn unpack_value_list(&mut self, fi: usize, array: &ZArray) -> bool {
        let state = &mut **self;
        let Some(call) = state.frames[fi].calls.last_mut() else {
            return false;
        };
        if call.has_named
            || !array.is_list()
            || !call
                .func
                .accepts_positional_values(call.args.len() + array.len())
        {
            return false;
        }
        // Variadic sends have no fixed frame reservation. The list
        // length is known, so grow the argument buffer only once.
        if call.func.is_variadic() {
            call.args.reserve(array.len());
        }
        // push_positional only grows argument storage. It cannot invoke PHP.
        array.for_each_entry(|_, value| {
            call.push_positional(&mut state.slot_pool, value.deref());
        });
        true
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
            let by_ref = !magic && pidx.is_some_and(|i| func.arg_by_ref(i));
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
            let by_ref = call.magic_name.is_none() && pidx.is_some_and(|i| func.arg_by_ref(i));
            // a Traversable cannot alias its current value; a real by-ref
            // parameter warns and receives a fresh reference
            if from_traversable && by_ref && pidx.is_some_and(|i| !func.arg_prefer_ref(i)) {
                let n = pidx.map(|i| i + 1).unwrap_or(1);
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

    #[inline(always)]
    /// Only exact arguments can be handled without entering a builtin frame.
    /// Keep the pending call intact until the operation has accepted them.
    fn prepared_builtin_result(&self, call: &Call) -> Option<Zval> {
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

    pub(crate) fn op_do_fcall(&mut self, fi: usize, op: &Op) {
        let Some(call) = self.frames[fi].calls.last() else {
            return;
        };
        let unused = op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
        if matches!(call.func.body, FuncBody::Builtin(_))
            && call.magic_name.is_none()
            && call.func.flags & (acc::DEPRECATED | acc::NODISCARD) == 0
            && self.frames.len() < MAX_FRAMES
            && (self.stack_limit == 0 || crate::vm::stack_position() > self.stack_limit)
            && let Some(value) = self.prepared_builtin_result(call)
        {
            drop(self.frames[fi].calls.pop());
            self.set(fi, op.result, if unused { Zval::Undef } else { value });
            return;
        }
        let call = self.frames[fi].calls.pop().unwrap();
        // A userland call enters through `ZEND_VM_ENTER_EX`: its interrupt
        // check fires before the callee's body, with the call frame on the VM
        // stack. An internal call checks after its handler instead, so its
        // output (e.g. a trigger_error warning) is still produced.
        if self.delayed_oom.is_some() && matches!(call.func.body, FuncBody::User(_)) {
            self.op_do_fcall_delayed_oom(fi, call);
            return;
        }
        self.do_call(fi, call, op.result, unused, false);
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
        let mut f = Frame::new(func, None);
        f.args = call.args.clone().into();
        f.num_args = f.args.len() as u32;
        f.this = call.this.clone();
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
        // method (zend_std_get_method), which the diagnostics report
        let magic_name = call.magic_name.clone();
        // `Closure::fromCallable` of a magic method wraps
        // `zend_closure_call_magic`, which passes no `fci.named_params`: a
        // named argument is rejected even though the real `__call` is
        // variadic (zend_closures.c:303)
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
        let func = call.func.clone();
        if func.flags & (acc::DEPRECATED | acc::NODISCARD) != 0 {
            self.function_attribute_diagnostics(&func, unused, magic_name.as_ref());
            if self.exception.is_some() {
                return None;
            }
        }
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            crate::vm::stack_size_error(self);
            return None;
        }
        if self.frames.len() >= MAX_FRAMES {
            // generator frames are heap-allocated execute_data in Zend, not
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
                        None => super::errors::func_display_name(&func),
                    };
                    self.plain_error(format!("Cannot call abstract method {disp}()"));
                    return None;
                }
                // A standalone JIT entry costs more than copying a literal.
                // The caller's JIT can still inline this body.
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
                #[cfg(feature = "jit")]
                if can_optimize
                    && self.jit_enabled
                    && (!cfg!(all(target_arch = "aarch64", target_os = "macos"))
                        || oa.has_integer_loops
                        || self.jit_print_stats
                        || self.jit_profile_calls)
                    && let Some(outcome) =
                        self.try_jit_function(fi, ret, unused, nested, &func, oa, &mut call)
                {
                    return outcome;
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
                    && !self.is_jit_enabled()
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
                        && !self.is_jit_enabled()
                        && !call.has_named
                        && call.named.is_none()
                        && magic_name.is_none()
                        && !func.is_variadic()
                        && !oa.is_generator
                    {
                        func.prepared_entry(n as u32, &slots)
                    } else {
                        0
                    };
                    let mut f = Frame::with_slots_and_scope(func.clone(), Some(oa), slots, scope);
                    f.ip = entry;
                    if extra_scalar {
                        f.flags |= fflags::EXTRA_SCALAR;
                    }
                    f
                } else {
                    let mut f = Frame::with_slots_and_scope(
                        func.clone(),
                        Some(oa.clone()),
                        crate::value_buffer::ValueBuffer::undef(oa.num_slots as usize),
                        scope,
                    );
                    for &i in &oa.auto_globals {
                        let r = self.var_ref(0, oa.vars[i as usize].as_bytes());
                        f.slots[i as usize] = Zval::Ref(r);
                    }
                    let mut args = std::mem::take(&mut call.args).into_iter();
                    for i in 0..n.min(nparams) {
                        f.slots[i] = args.next().unwrap();
                    }
                    for v in args {
                        f.args.push(v);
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
                    return self.execute_nested_frame(f);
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
                let h = func.builtin_handler().unwrap();
                // strictness is the immediate caller's `declare(strict_types)`.
                // An internal caller (`call_user_func`) has none, so the inner
                // call is weak even when user code above it is strict.
                let strict = self
                    .frames
                    .get(fi)
                    .and_then(|f| f.oa.as_ref())
                    .is_some_and(|o| o.strict_types);
                let args = std::mem::take(&mut call.args);
                let mut f = Frame::new(func.clone(), None);
                f.flags |= fflags::INTERNAL;
                if call.dynamic {
                    f.flags |= fflags::DYNAMIC;
                }
                if self.exc_handler_call {
                    f.flags |= fflags::EXC_HANDLER;
                    self.exc_handler_call = false;
                }
                if self.error_handler_call {
                    f.flags |= fflags::ERROR_HANDLER;
                    self.error_handler_call = false;
                }
                if strict {
                    f.flags |= fflags::STRICT_CALLER;
                }
                // USED_RET() as the builtin sees it (array_splice's GH-16649 path)
                if unused {
                    f.flags |= fflags::RESULT_UNUSED;
                }
                f.this = call.this.take();
                f.called_scope = call.called_scope.take().or_else(|| f.scope.clone());
                if let Some(c) = call.closure.take() {
                    f.closure = Some(c);
                }
                f.num_args = args.len() as u32;
                if !args.is_empty()
                    && let Some(mut pooled) = self.args_pool.pop()
                {
                    pooled.refill_from_buffer(args);
                    f.args = pooled;
                } else {
                    f.args = args.into();
                }
                if let Some(named) = call.named.take() {
                    f.cold_mut().named_extra = Some(named);
                }
                f.call_line = self.frames.get(fi).map(|x| x.line()).unwrap_or(0);
                if call.is_ctor {
                    // an internal constructor (`ReflectionClass::__construct`)
                    // that throws leaves the object only in the caller's temp
                    f.flags |= fflags::CTOR;
                }
                self.frames.push(f);
                let idx = self.frames.len() - 1;
                // ZPP runs inside the internal frame, so argument errors show it in traces.
                // Coerce in place: a trace only reads the args after ZPP fails,
                // and that path has already replaced them with the coerced ones.
                // leave `named_extra` on the frame: an argument error's trace
                // is built inside ZPP and must still see those names
                let named = self.frames[idx].named_extra().cloned();
                // a deprecation php-src raises above its ZPP (IntlCalendar::set
                // past 2 args) must come before the arity/type errors
                if self.bundled_function_semantics(&func) {
                    crate::builtins::pre_zpp_deprecation(self, &func, self.frames[idx].args.len());
                }
                if self.exception.is_some() || self.bailout {
                    if let Some(o) = self.frames.get(idx).and_then(|f| f.ctor_this().cloned()) {
                        self.release_failed_ctor(&o, fi);
                    }
                    self.frames.pop();
                    return None;
                }
                let ok = self.prepare_builtin_args(&func, idx, named.as_deref(), strict);
                if !ok {
                    self.frames.pop();
                    return None;
                }
                if self.sandbox.is_some() {
                    let scope_name = func
                        .scope
                        .map(|cid| crate::class::class_by_id(cid).name.clone());
                    if !crate::sandbox::check_builtin(
                        self,
                        func.name.as_bytes(),
                        scope_name.as_deref(),
                    ) {
                        self.frames.pop();
                        return None;
                    }
                }
                let mut args = self.frames[idx].args.share();
                let r = h(self, &mut args);
                drop(args);
                // `ZEND_VM_FCALL_INTERRUPT_CHECK` runs after the internal
                // call, with its frame still on the stack for the trace. An
                // earlier queued OOM is reported here, not before the call.
                if self.delayed_oom.is_some() {
                    self.handle_delayed_oom();
                    return None;
                }
                // Zend's bailout aborts inside the builtin, so its frame is
                // still there for the fatal error's trace
                if crate::mem::overflow_pending() {
                    self.memory_overflow();
                    self.report_oom_now();
                    return None;
                }
                // `ZEND_VM_FCALL_INTERRUPT_CHECK`: the check runs before the
                // call frame is freed, so a timeout raised here still shows
                // the builtin in the trace
                if self.timer.armed() && self.timer.expired() {
                    self.execution_timeout();
                    return None;
                }
                // an internal constructor that threw releases the object held
                // only by the caller's NEW temp
                if self.exception.is_some()
                    && let Some(o) = self.frames.get(idx).and_then(|f| f.ctor_this().cloned())
                {
                    self.release_failed_ctor(&o, fi);
                }
                // `ZEND_VM_FCALL_INTERRUPT_CHECK` after the internal call
                // returns (and after every user-function call completes).
                // It runs before the call frame is freed, so a handler the
                // signal dispatcher runs still sees this builtin in its trace
                // (zend_vm_def.h:4142).
                if crate::builtins::pcntl::interrupt_pending() {
                    crate::builtins::pcntl::dispatch_interrupt(self);
                    if self.exception.is_some() || self.exiting || self.bailout {
                        self.frames.truncate(idx);
                        return None;
                    }
                }
                // A destructor queued by this builtin (`headers_sent` replacing
                // a by-ref argument) runs before the frame is popped, so its
                // trace caller is `[internal function]` and the builtin stays
                // on the stack (gh17442).
                if crate::object::dtors_pending() {
                    self.run_dtors_safe();
                }
                if self.frames.len() <= idx {
                    return None;
                }
                // `ZEND_DO_FCALL_SPEC_RETVAL_UNUSED_HANDLER` frees the return
                // value before releasing `$this` (zend_vm_execute.h:2062/2067)
                let r = if unused && !nested {
                    drop(r);
                    Zval::Undef
                } else {
                    r
                };
                // drop the internal frame in place (the handler left it on
                // top): popping it copies the whole frame out first
                let ctor = self.frames[idx].ctor_this().cloned();
                // only a constructor frame keeps its args alive; an extra clone
                // here would postpone the args' release past `$this`'s
                let ctor_args = if ctor.is_some() {
                    self.frames[idx].args.to_values()
                } else {
                    ArgumentValues::default()
                };
                // `zend_vm_stack_free_args` runs before `OBJ_RELEASE(call->This)`
                // (zend_vm_def.h:4145-4152), and Frame drops `this` before `args`
                let mut call_args = std::mem::take(&mut self.frames[idx].args);
                if self.args_pool.len() < 16 {
                    let recycled = crate::vm::gc::suppress_roots(|| call_args.clear_for_pool());
                    if recycled {
                        self.args_pool.push(call_args);
                    } else {
                        crate::vm::gc::suppress_roots(|| drop(call_args));
                    }
                } else {
                    crate::vm::gc::suppress_roots(|| drop(call_args));
                }
                self.frames.truncate(idx);
                if let Some(o) = ctor {
                    self.assign_promoted_params(&o, &func, &ctor_args);
                }
                if self.exception.is_some() || self.exiting || self.bailout {
                    return None;
                }
                if nested {
                    return Some(r);
                }
                if call.is_ctor {
                    return None;
                }
                self.set(fi, ret, r);
                None
            }
            FuncBody::None => {
                self.plain_error(format!(
                    "Cannot call abstract method {}()",
                    super::errors::func_display_name(&func)
                ));
                None
            }
        }
    }

    /// `zend_verify_constructor`'s promoted-parameter assignments for an
    /// internal constructor (whose body lives in Rust, so it never ran the
    /// compiled `$this->prop = $param` sequence).
    fn assign_promoted_params(&mut self, o: &ZObj, f: &FuncRef, args: &[Zval]) {
        for (i, p) in f.params.iter().enumerate() {
            if p.promoted == 0 {
                continue;
            }
            let Some(v) = args.get(i) else { continue };
            let scope = f.scope.map(crate::class::class_by_id);
            self.write_property_scoped(o, &p.name, v.clone(), scope.as_ref(), false);
        }
    }

    /// `zend_object_store_ctor_failed` cleanup for the NEW result temp.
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
        // a callback runs without a caller (`zend_deprecated_function` reports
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

    /// `ZEND_INIT_USER_CALL` reports the resolved function's #\NoDiscard when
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

    /// ZPP for builtins: argument count, named-arg defaults, type coercion.
    /// Coerces the args of frame `idx` in place (no per-call clone).
    fn prepare_builtin_args(
        &mut self,
        func: &FuncRef,
        idx: usize,
        named: Option<&ZArray>,
        strict: bool,
    ) -> bool {
        let nparams = func.num_params();
        let variadic = func.is_variadic();
        let required = func.required as usize;
        let n = self.frames[idx].args.len();
        // formatted lazily: only the error paths below need it
        let fname = || super::errors::func_display_name(func);
        // a builtin that runs its own ZPP (ReflectionMethod::invoke*)
        let bundled = self.bundled_function_semantics(func);
        let own_zpp = bundled && crate::builtins::zpp_skipped(func);
        #[cfg(all(unix, feature = "ext-ev"))]
        let own_zpp = own_zpp || (!bundled && crate::builtins::ev::uses_native_parameters(func));
        #[cfg(all(unix, feature = "ext-ev"))]
        let preserve_ev_scalars = !bundled
            && func.scope.is_some_and(|scope| {
                let class = crate::class::class_by_id(scope);
                self.extensions.class_owner(class.lcname.as_bytes()) == Some("ev")
            });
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
        if func.flags & acc::USER_ARG_INFO == 0 && !own_zpp {
            if n < min_args {
                let exact = !variadic && min_args == max_args;
                if bundled {
                    #[cfg(feature = "ext-intl")]
                    crate::builtins::intl::zpp_failed(self, func);
                }
                self.throw_error(
                    "ArgumentCountError",
                    format!(
                        "{}() expects {} {min_args} argument{}, {n} given",
                        fname(),
                        if exact { "exactly" } else { "at least" },
                        if min_args == 1 { "" } else { "s" }
                    ),
                );
                return false;
            }
            if !variadic && n > max_args {
                let exact = min_args == max_args;
                if bundled {
                    #[cfg(feature = "ext-intl")]
                    crate::builtins::intl::zpp_failed(self, func);
                }
                self.throw_error(
                    "ArgumentCountError",
                    format!(
                        "{}() expects {} {max_args} argument{}, {n} given",
                        fname(),
                        if exact { "exactly" } else { "at most" },
                        if max_args == 1 { "" } else { "s" }
                    ),
                );
                return false;
            }
        }
        // named-arg gaps + defaults past the passed args: a defaulted param
        // beyond args.len() must be filled too (zend_vm callers of
        // ZEND_INIT_FUNC with defaults; addFromString's FL_OVERWRITE hid this
        // as ER_EXISTS before). invoke/invokeArgs parse their own args.
        let defaults_end = if own_zpp || !bundled && min_args < required {
            n
        } else {
            nparams
        };
        for (i, p) in func.params.iter().enumerate().take(defaults_end).skip(n) {
            match &p.default {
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
                Some(d) => {
                    let d = d.clone();
                    // a builtin's default is baked into its arginfo at
                    // compile time in C, so evaluating it warns nothing
                    // (date_sunrise's SUNFUNCS_RET_STRING default)
                    let saved = std::mem::replace(&mut self.const_eval_silent, true);
                    let v = self.eval_const_expr(&d, None, None);
                    self.const_eval_silent = saved;
                    let Some(v) = v else {
                        return false;
                    };
                    self.frames[idx].args.push(v);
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
        for (i, p) in func.params.iter().enumerate().take(n.min(nparams)) {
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
                    Some(d) => {
                        let d = d.clone();
                        let saved = std::mem::replace(&mut self.const_eval_silent, true);
                        let v = self.eval_const_expr(&d, None, None);
                        self.const_eval_silent = saved;
                        let Some(v) = v else {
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
        // (`zend_unexpected_extra_named_error`). `Z_PARAM_VARIADIC_WITH_NAMED`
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
        let custom_argument_check = if func.flags & acc::CUSTOM_ARGUMENT_CHECK != 0 {
            self.extensions.custom_argument_check(func.name.as_bytes())
        } else {
            None
        };
        // coercion
        for i in 0..n {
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
            if own_zpp || custom_argument_check.is_some_and(|check| check(p)) {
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
            if !ev_path
                && over.is_none()
                && t.accepts_scalar(self.frames[idx].args.value_type(i).unwrap())
            {
                continue;
            }
            // the declared arginfo type, for the null deprecation message
            // ("ReflectionClass|string"); only reached for args that need
            // coercion
            let declared = p.ty.as_ref().map(|d| d.to_string_plain());
            // the frame keeps the arg: a trace rendered by the type error
            // below reads it
            let v = self.frames[idx].args.at(i).to_value();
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
                        // Zend's numeric and boolean ZPP writes to a C local.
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
                    accepts_plain_value_cached(ty, value, cache)
                })
            {
                return;
            }
        }
        if op.code == Opcode::RecvVariadic
            && frame.func.params[i].ty.is_none()
            && frame.named_extra().is_none()
        {
            // Keep the original arguments for func_get_args and backtraces.
            // No coercion or named-key insertion can invoke PHP here.
            let values = frame.args.to_packed_array();
            self.frames[fi].slots[i] = Zval::arr(values);
            return;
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
                // too, like Zend's extra-arg slots (`func_get_args` reads them).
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
                            // Zend checks the frame slot in place. Argument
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
            // ZEND_RETURN drops an unused result before the locals, while
            // the callee is visible on the backtrace (zend_vm_def.h:4524).
            // A constructor also finishes leaving the frame if this throws.
            // The caller's live NEW range cleans up the failed construction.
            drop(v);
            check_dtors(self);
            // Free locals in place, after the return value's destructor.
            self.pop_or_recycle_frame(fi);
            check_dtors(self);
            return;
        }
        // Normal returns need only the frame's flags and destination. Drop
        // the frame in its stack slot before writing into the caller.
        self.pop_or_recycle_frame(fi);
        if flags & fflags::NESTED != 0 {
            self.nested_ret = v;
        } else if flags & fflags::CTOR == 0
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
            // since "none returned" is not null (zend_execute.c:1501)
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
        let raw = match op.op1 {
            Operand::Cv(i) if self.frames[fi].slots[i as usize].is_undef() => {
                self.undefined_cv(fi, i);
                if self.exception.is_some() {
                    return;
                }
                Zval::Null
            }
            o => self.rd_raw(fi, o),
        };
        let frame = &self.frames[fi];
        let t = frame.func.ret_type.as_ref().unwrap();
        let ret_cache = frame.oa.as_deref().map(|o| &o.ret_ce_cache);
        if accepts_plain_value_cached(t, &raw, ret_cache) {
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
        // zend_call_function refuses a call while an OOM is pending, even
        // before the allocating opcode has published its delayed error.
        if crate::mem::overflow_pending() || self.abandoning {
            return None;
        }
        self.handle_delayed_oom();
        if self.bailout {
            return None;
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
                            let value = entry.query(|_, v| v.deref())?;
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

    fn execute_nested_frame(&mut self, mut frame: Frame) -> Option<Zval> {
        frame.flags |= fflags::NESTED;
        let base = self.frames.len();
        self.frames.push(frame);
        self.execute(base);
        if self.exception.is_some() {
            // A throwing call never delivers a result. Retire the value
            // here because it no longer belongs to a frame slot.
            drop(std::mem::take(&mut self.nested_ret));
        }
        if self.exception.is_some() || self.exiting || self.bailout {
            return None;
        }
        Some(std::mem::take(&mut self.nested_ret))
    }

    /// The builtin keeps the resolved callback across rows. A positional
    /// user frame can take the row directly when no send can issue a
    /// reference diagnostic. Each invocation still owns its frame and
    /// receiver, including while suspended in a fiber.
    pub(crate) fn invoke_call_fixed<const N: usize>(
        &mut self,
        call: &Call,
        args: [Zval; N],
    ) -> Option<Zval> {
        let func = &call.func;
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        let direct = self.can_skip_dispatch_for_coverage();
        #[cfg(not(any(feature = "ext-pcov", feature = "ext-xdebug")))]
        let direct = true;
        if direct
            && !self.is_jit_enabled()
            && let FuncBody::User(oa) = &func.body
            && call.magic_name.is_none()
            && func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) == 0
            && !func.is_variadic()
            && !oa.is_generator
            && oa.auto_globals.is_empty()
            && func.accepts_positional_values(N)
            && (N <= func.num_params() || Call::extra_scalar(&args, func.num_params()))
            && self.can_enter_direct_call()
            && !self.exiting
            && !self.bailout
            && !self.abandoning
            && !crate::mem::overflow_pending()
            && (self.stack_limit == 0 || crate::vm::stack_position() > self.stack_limit)
        {
            let fi = self.frames.len() - 1;
            let scope = func
                .scope
                .map(|sid| self.resolve_scope_ce(fi, sid, call.called_scope.as_ref()));
            let extra = N > func.num_params();
            let count = oa.num_slots as usize;
            let capacity = count + usize::from(extra);
            let mut slots = self.slot_pool.pending(capacity);
            for value in args {
                slots.push(value.unref());
            }
            slots.resize_undef(capacity);
            if extra {
                slots.swap(func.num_params(), count);
            }
            let entry = func.prepared_entry(N as u32, &slots);
            let mut frame =
                Frame::with_slots_and_scope(func.clone(), Some(oa.clone()), slots, scope);
            frame.ip = entry;
            frame.num_args = N as u32;
            if extra {
                frame.flags |= fflags::EXTRA_SCALAR;
            }
            frame.this = call.this.clone();
            frame.called_scope = call.called_scope.clone().or_else(|| frame.scope.clone());
            if let Some(closure) = &call.closure {
                self.setup_closure_frame(&mut frame, closure.clone());
            }
            frame.call_line = self.frames[fi].line();
            return self.execute_nested_frame(frame);
        }
        self.invoke_call_args(crate::builtins::array::clone_call(call), args)
    }

    fn invoke_call_args(
        &mut self,
        mut call: Call,
        args: impl IntoIterator<Item = Zval>,
    ) -> Option<Zval> {
        // zend_call_function refuses a call while an OOM is pending, even
        // before the allocating opcode has published its delayed error, and
        // does not enter another PHP call once one has been handled.
        if crate::mem::overflow_pending() || self.bailout || self.abandoning {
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
                        // `zend_call_function`: a by-value argument for a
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
        #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
        if self.is_jit_enabled()
            && self.exception.is_none()
            && !self.exiting
            && !self.bailout
            && self.delayed_oom.is_none()
            && self.safepoint.get() == 0
            && !self.exc_handler_call
            && !self.error_handler_call
            && !call.has_named
            && call.named.is_none()
            && call.magic_name.is_none()
            && !call.is_ctor
            && call.func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) == 0
            && !call.func.is_variadic()
            && call.args.len() <= call.func.num_params()
            && let FuncBody::User(oa) = &call.func.body
            && oa.fast_abi_code.get() != 1
            && call
                .args
                .iter()
                .all(|v| !matches!(v, Zval::Undef | Zval::Ref(_)))
        {
            let this_ptr = call.this.as_ref().map_or(std::ptr::null(), |o| o.as_ptr());
            if let Some(res) = crate::fast_jit::try_invoke_fast_abi(
                self,
                &call.func,
                oa,
                this_ptr,
                call.closure.as_ref(),
                &call.args,
            ) {
                return Some(res);
            }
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

    /// Call a method function on an object (destructors, magic methods).
    pub fn call_method_func(&mut self, o: ZObj, f: FuncRef, args: Vec<Zval>) -> Option<Zval> {
        self.call_method_func_args(o, f, args)
    }

    pub(crate) fn call_method_func_values(
        &mut self,
        o: ZObj,
        f: FuncRef,
        args: ArgumentValues,
    ) -> Option<Zval> {
        self.call_method_func_args(o, f, args)
    }

    fn call_method_func_args(
        &mut self,
        o: ZObj,
        f: FuncRef,
        args: impl IntoIterator<Item = Zval>,
    ) -> Option<Zval> {
        let mut call = Call::new(f.clone());
        call.called_scope = Some(o.ce().clone());
        if Self::method_wants_this(&f) {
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

    /// `zend_is_callable_ex` (syntax_only = false). Returns the callable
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

    /// `zend_is_callable_at_frame`: `fi` is the frame whose scope resolves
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

    fn check_callable_at(
        &mut self,
        v: &Zval,
        name_out: Option<&mut ZStr>,
        fi: usize,
        check: CallableCheck,
    ) -> bool {
        let suppress = check == CallableCheck::Quiet;
        let scope = self.scope_of(fi);
        let name = callable_name(v);
        if let Some(n) = name_out {
            *n = name;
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
    /// class (`zend_is_callable_check_class`).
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

    /// `zend_is_callable_check_class` with an explicit scope: an array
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
        // (zend_is_callable_check_class checks "parent" first)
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
            // zend_is_callable_check_func checks the class relationship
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
        let lc = m.to_ascii_lowercase();
        match ce.methods.get(lc.as_slice()).cloned() {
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
                match self.find_method(ce, m, scope) {
                    MethodLookup::Found(_) => true,
                    MethodLookup::Magic(_) => true,
                    // an inaccessible method is not callable from here
                    _ => false,
                }
            }
            None => match obj {
                // the object handlers answer before `__call` does
                // (`fcc->object->handlers->get_method`, zend_API.c:4013)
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

/// `zend_get_callable_name_ex`.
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
            // `zend_get_callable_name_ex`: a closure names its own function
            // (the `{closure:...}` display name), anything else its __invoke
            // (zend_API.c:4135)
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
