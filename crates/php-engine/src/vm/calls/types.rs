//! Check parameter and return types, including cached class matches and RECV defaults.

use super::accepts_received_value;
use crate::array::ZArray;
use crate::class::{ClassEntry, ClassId};
use crate::func::FuncRef;
use crate::object::ZObj;
use crate::opcode::{Op, Opcode, Operand};
use crate::vm::{self, Vm};
use crate::zval::{ZStr, Zval};

/// SEND has already established the alias. An exact builtin type needs
/// neither a value copy nor a write back through the reference. Leave
/// coercion, class resolution and callable checks to verify_recv.
#[inline]
pub(crate) fn reference_matches_mask(value: &Zval, mask: u32) -> bool {
    let Zval::Ref(reference) = value else {
        return false;
    };
    let inner = reference.borrow();
    !inner.is_undef() && vm::typecheck::plain_type_mask(&inner) & mask != 0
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
    !value.is_undef() && ty.mask & vm::typecheck::plain_type_mask(value) != 0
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
    /// A successful RECV_INIT can reuse a scalar class constant. Keep only
    /// the declaration index and match the lexical scope on every read.
    pub(in crate::vm) fn cached_parameter_default(
        oa: &crate::opcode::OpArray,
        scope: Option<ClassId>,
        op: &Op,
    ) -> Option<Zval> {
        let scope = scope?;
        let index = oa.class_constant_cache.get(op.jmp, scope)?;
        let (parent, _) = op.lexical_default(&oa.cexprs)?;
        crate::class::query_class_by_id(scope, |scope| {
            let class = if parent {
                scope.parent.as_deref()?
            } else {
                scope
            };
            let (_, constant) = class.consts.get_index(index)?;
            Some(constant.value.borrow().clone())
        })?
    }

    fn eval_parameter_default(&mut self, fi: usize, op: &Op) -> Option<Zval> {
        let frame = &self.frames[fi];
        let oa = frame.oa().unwrap();
        if op.jmp != 0
            && let Some(value) = Self::cached_parameter_default(oa, frame.scope(), op)
        {
            return Some(value);
        }
        let oa = oa.clone();
        let scope = frame.scope_entry();
        let called = frame.called_scope_entry();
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
        let argno = match frame.oa().unwrap().literals[li as usize] {
            Zval::Long(l) => l as usize,
            _ => return,
        };
        let i = argno - 1;
        let num_args = frame.num_args as usize;
        if op.code != Opcode::RecvVariadic && i < num_args {
            let value = &frame.slots[i];
            if !value.is_undef()
                && frame.func.params[i].ty.as_ref().is_none_or(|ty| {
                    let cache = frame.oa().and_then(|o| o.param_ce_cache.get(i));
                    accepts_received_value(ty, value, cache)
                })
            {
                return;
            }
        }
        if op.code == Opcode::RecvVariadic && frame.named_extra().is_none() {
            let param = &frame.func.params[i];
            let empty = crate::args::Arguments::new();
            let args = frame.args().unwrap_or(&empty);
            // Exact positional values need no coercion snapshot. Copy their
            // handles straight into the array, retaining the frame arguments
            // for func_get_args and backtraces. A miss leaves every slot intact.
            if param.ty.as_ref().is_none_or(|ty| {
                let cache = frame.oa().unwrap().param_ce_cache.get(i);
                let count = args.len();
                !param.by_ref
                    && args.matching_prefix(count, |value| {
                        accepts_plain_value_cached(ty, value, cache)
                    }) == count
            }) {
                let values = args.to_packed_array();
                self.frames[fi].slots[i] = Zval::arr(values);
                return;
            }
        }
        let func = frame.func_ref();
        let strict_caller = fi > 0 && self.frames[fi - 1].oa().is_some_and(|o| o.strict_types);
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
                            vm::errors::func_display_name(&func),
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
                let extra = self.frames[fi]
                    .args()
                    .map(|args| args.to_values())
                    .unwrap_or_default();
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
                                drop(self.frames[fi].args().unwrap().replace(k, checked.clone()));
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

    pub(super) fn recv_replacement(current: &Zval, checked: Zval) -> Option<Zval> {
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
        let func = self.frames[fi].func_ref();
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
            let file = cf.oa().unwrap().filename.to_string_lossy();
            let line = cf.line();
            format!(
                "Too few arguments to function {}(), {n} passed in {file} on line {line} and {exact} {req} expected",
                vm::errors::func_display_name(&func)
            )
        } else {
            format!(
                "Too few arguments to function {}(), {n} passed and {exact} {req} expected",
                vm::errors::func_display_name(&func)
            )
        };
        self.throw_error("ArgumentCountError", msg);
    }

    pub(crate) fn op_verify_return_type(&mut self, fi: usize, op: &Op) {
        if self.frames[fi].func.ret_type.is_none() {
            let v = self.rd_raw(fi, op.op1);
            self.set(fi, op.result, v);
            return;
        }
        if op.op1.is_unused() {
            let func = self.frames[fi].func_ref();
            let t = func.ret_type.as_ref().unwrap();
            // implicit return
            if t.is_never() {
                self.type_error(format!(
                    "{}(): never-returning {} must not implicitly return",
                    vm::errors::func_display_name(&func),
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
                    vm::errors::func_display_name(&func),
                    self.type_display(t, &func, fi)
                ));
            }
            return;
        }
        let strict = self.frames[fi].oa().is_some_and(|o| o.strict_types);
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
        let ret_cache = frame.oa().map(|o| &o.ret_ce_cache);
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
        let func = frame.func_ref();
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
}
