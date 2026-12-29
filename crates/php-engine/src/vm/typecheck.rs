//! Type declarations at runtime: `check_type`, weak/strict scalar
//! coercion (`verify_scalar_type_hint`), and the arg/return/property
//! error messages.

use super::Vm;
use super::fflags;
use super::ops::{Num, NumInfo, fits_long, is_numeric_str};
use crate::class::{ClassEntry, ClassId, PropInfo, PropInfoRef, query_class_by_id};
use crate::func::{Func, FuncRef};
use crate::types::{TypeClass, TypeDecl, mask};
use crate::zval::{ZRef, ZStr, Zval};

/// Builtin type bit without dereferencing or coercing the value. A caller
/// that distinguishes missing arguments from null must exclude Undef first.
#[inline]
pub(super) fn plain_type_mask(value: &Zval) -> u32 {
    plain_type_mask_pub(value)
}

#[inline]
pub(crate) fn plain_type_mask_pub(value: &Zval) -> u32 {
    match value {
        Zval::Undef | Zval::Null => mask::NULL,
        Zval::Bool(false) => mask::FALSE,
        Zval::Bool(true) => mask::TRUE,
        Zval::Long(_) => mask::LONG,
        Zval::Double(_) => mask::DOUBLE,
        Zval::Str(_) => mask::STRING,
        Zval::Arr(_) => mask::ARRAY,
        Zval::Obj(_) => mask::OBJECT,
        Zval::Resource(_) => mask::RESOURCE,
        Zval::Ref(_) | Zval::Indirect(_) => 0,
    }
}

/// `i_verify_type_assignable_zval`'s answer for a reference source.
pub(crate) enum RefAssign {
    Accept,
    Coerce,
    Reject,
}

/// `throw_auto_init_in_prop_error`: a `[]` write would turn the
/// uninitialized property into an array, which its type forbids.
pub(crate) fn auto_init_array_error(vm: &mut Vm, info: &PropInfo) {
    let decl = crate::class::class_by_id(info.ce);
    vm.type_error(format!(
        "Cannot auto-initialize an array inside property {}::${} of type {}",
        decl.name.c_str(),
        info.name.to_string_lossy(),
        info.ty
            .as_ref()
            .map(|t| t.to_string_plain())
            .unwrap_or_default()
    ));
}

/// `throw_auto_init_in_ref_error`: the same through a reference.
pub(crate) fn auto_init_array_in_ref_error(vm: &mut Vm, info: &PropInfo) {
    let decl = crate::class::class_by_id(info.ce);
    vm.type_error(format!(
        "Cannot auto-initialize an array inside a reference held by property {}::${} of type {}",
        decl.name.c_str(),
        info.name.to_string_lossy(),
        info.ty
            .as_ref()
            .map(|t| t.to_string_plain())
            .unwrap_or_default()
    ));
}

pub(crate) struct TypeCtx {
    pub scope: Option<ClassId>,
    pub called: Option<ClassId>,
    pub strict: bool,
    /// internal function arg: (arg number, param name, function)
    pub internal: Option<(usize, ZStr, crate::func::FuncRef)>,
    /// the declared arginfo type, when a ZPP override replaced it: the null
    /// deprecation still names the declaration ("array|string")
    pub declared: Option<String>,
}

#[inline]
pub(crate) fn matches_class_id(actual: &ClassEntry, id: ClassId) -> bool {
    actual.id == id || query_class_by_id(id, |class| actual.instance_of(class)).unwrap_or(false)
}

impl Vm<'_> {
    fn class_matches(&mut self, o: &crate::object::ZObj, n: &ZStr, ctx: &TypeCtx) -> bool {
        let name = n.as_bytes();
        let actual = o.ce();
        if name.eq_ignore_ascii_case(b"self") {
            return ctx.scope.is_some_and(|id| matches_class_id(actual, id));
        }
        if name.eq_ignore_ascii_case(b"parent") {
            return ctx.scope.is_some_and(|id| {
                query_class_by_id(id, |scope| {
                    scope
                        .parent
                        .as_ref()
                        .is_some_and(|parent| actual.instance_of(parent))
                })
                .unwrap_or(false)
            });
        }
        actual.lcname.eq_ignore_ascii_case(name)
            || self
                .find_class_noload(name)
                .is_some_and(|class| actual.instance_of(&class))
    }

    /// Does `v` satisfy `t` without coercion?
    pub(crate) fn type_accepts(&mut self, v: &Zval, t: &TypeDecl, ctx: &TypeCtx) -> bool {
        if t.is_mixed() {
            return true;
        }
        let m = t.mask;
        match v {
            Zval::Obj(o) => {
                if m & mask::OBJECT != 0 {
                    return true;
                }
                for c in &t.classes {
                    match c {
                        TypeClass::Name(n) => {
                            if self.class_matches(o, n, ctx) {
                                return true;
                            }
                        }
                        TypeClass::Inter(ns) => {
                            if ns.iter().all(|n| self.class_matches(o, n, ctx)) {
                                return true;
                            }
                        }
                    }
                }
                if m & mask::STATIC != 0
                    && let Some(id) = ctx.called
                    && matches_class_id(o.ce(), id)
                {
                    return true;
                }
                if m & mask::ITERABLE != 0 && o.ce().is_subclass_of_name(b"traversable") {
                    return true;
                }
                if m & mask::CALLABLE != 0
                    && (o.ce().lcname.as_bytes() == b"closure" || o.ce().magic.invoke.is_some())
                {
                    return true;
                }
                false
            }
            Zval::Undef | Zval::Null => m & mask::NULL != 0,
            Zval::Bool(true) => m & mask::TRUE != 0,
            Zval::Bool(false) => m & mask::FALSE != 0,
            Zval::Long(_) => m & mask::LONG != 0,
            Zval::Double(_) => m & mask::DOUBLE != 0,
            Zval::Str(_) => {
                if m & mask::STRING != 0 {
                    return true;
                }
                // check_type_slow: a callable-typed parameter resolves the
                // value too, emitting the self/parent/static deprecation. An
                // internal function suppresses it (IS_CALLABLE_SUPPRESS_DEPRECATIONS),
                // its ZPP reports it once instead.
                m & mask::CALLABLE != 0 && self.is_callable_ex(v, None, ctx.internal.is_some())
            }
            Zval::Arr(_) => {
                if m & mask::ARRAY != 0 {
                    return true;
                }
                m & mask::CALLABLE != 0 && self.is_callable_ex(v, None, ctx.internal.is_some())
            }
            Zval::Resource(_) => m & mask::RESOURCE != 0,
            Zval::Indirect(_) => false,
            Zval::Ref(r) => {
                let x = r.get();
                self.type_accepts(&x, t, ctx)
            }
        }
    }

    /// `verify_scalar_type_hint`: Ok(coerced) or Err (no exception raised
    /// unless a deprecation handler threw).
    pub(crate) fn coerce_scalar(&mut self, v: &Zval, m: u32, ctx: &TypeCtx) -> Option<Zval> {
        if ctx.strict {
            // only int -> float widening
            if let Zval::Long(l) = v
                && m & mask::DOUBLE != 0
            {
                return Some(Zval::Double(*l as f64));
            }
            return None;
        }
        let scalar_bits = mask::LONG | mask::DOUBLE | mask::STRING | mask::BOOL;
        if m & scalar_bits == 0 {
            return None;
        }
        if let Zval::Undef | Zval::Null = v {
            let Some((argno, pname, func)) = &ctx.internal else {
                return None;
            };
            // null to a scalar parameter of an internal function; the message
            // shows the declared arginfo type, arrays included ("array|string")
            let tname = ctx
                .declared
                .clone()
                .unwrap_or_else(|| TypeDecl::simple(m).to_string_plain());
            let fname = crate::vm::errors::func_display_name(func);
            let pname = pname.to_string_lossy();
            self.deprecated(format!(
                "{fname}(): Passing null to parameter #{argno} (${pname}) of type {tname} is deprecated"
            ));
            if self.exception.is_some() {
                return None;
            }
            if m & mask::LONG != 0 {
                return Some(Zval::Long(0));
            }
            if m & mask::DOUBLE != 0 {
                return Some(Zval::Double(0.0));
            }
            if m & mask::STRING != 0 {
                return Some(Zval::empty_str());
            }
            return Some(Zval::Bool(false));
        }
        if m & mask::LONG != 0 {
            if m & mask::DOUBLE != 0 {
                if let Zval::Str(s) = v {
                    match is_numeric_str(s, false) {
                        Some(NumInfo {
                            num: Num::Long(l), ..
                        }) => return Some(Zval::Long(l)),
                        Some(NumInfo {
                            num: Num::Double(d),
                            ..
                        }) => return Some(Zval::Double(d)),
                        None => {}
                    }
                } else if let Some(l) = self.parse_arg_long_weak(v)? {
                    return Some(Zval::Long(l));
                }
            } else if let Some(l) = self.parse_arg_long_weak(v)? {
                return Some(Zval::Long(l));
            }
        }
        if m & mask::DOUBLE != 0 {
            match v {
                Zval::Long(l) => return Some(Zval::Double(*l as f64)),
                Zval::Str(s) => {
                    if let Some(info) = is_numeric_str(s, false) {
                        return Some(Zval::Double(match info.num {
                            Num::Long(l) => l as f64,
                            Num::Double(d) => d,
                        }));
                    }
                }
                Zval::Bool(b) => return Some(Zval::Double(*b as i64 as f64)),
                _ => {}
            }
        }
        if m & mask::STRING != 0
            && let Some(string) = self.coerce_string_weak(v, true)
        {
            return Some(Zval::Str(string));
        }
        if m & mask::BOOL == mask::BOOL {
            match v {
                Zval::Long(_) | Zval::Double(_) | Zval::Str(_) => {
                    return Some(Zval::Bool(self.is_true(v)));
                }
                _ => {}
            }
        }
        None
    }

    /// ZPP keeps a separate copy during an object cast. Dedicated opcodes
    /// can supply that copy themselves alongside the original operand.
    pub(crate) fn coerce_string_weak(&mut self, value: &Zval, copy_object: bool) -> Option<ZStr> {
        match value {
            Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) => self.to_zstr(value),
            Zval::Obj(object)
                if object.ce().magic.tostring.is_some()
                    || crate::builtins::classes::has_string_cast(object) =>
            {
                if copy_object {
                    self.object_to_string(&object.clone())
                } else {
                    self.object_to_string(object)
                }
            }
            _ => None,
        }
    }

    /// `parse_arg_long_weak`: Some(Some(l)) ok, Some(None) not
    /// convertible, None exception.
    pub(crate) fn parse_arg_long_weak(&mut self, v: &Zval) -> Option<Option<i64>> {
        Some(match v {
            Zval::Double(d) => {
                if d.is_nan() || !fits_long(*d) {
                    return Some(None);
                }
                let l = *d as i64;
                if l as f64 != *d {
                    self.deprecated(format!(
                        "Implicit conversion from float {} to int loses precision",
                        super::fmt::format_double_repr(*d, -1)
                    ));
                    if self.exception.is_some() {
                        return None;
                    }
                }
                Some(l)
            }
            Zval::Str(s) => match is_numeric_str(s, false) {
                Some(NumInfo {
                    num: Num::Long(l), ..
                }) => Some(l),
                Some(NumInfo {
                    num: Num::Double(d),
                    ..
                }) => {
                    if d.is_nan() || !fits_long(d) {
                        return Some(None);
                    }
                    let l = d as i64;
                    if l as f64 != d {
                        self.deprecated(format!(
                            "Implicit conversion from float-string \"{}\" to int loses precision",
                            String::from_utf8_lossy(s)
                        ));
                        if self.exception.is_some() {
                            return None;
                        }
                    }
                    Some(l)
                }
                None => None,
            },
            Zval::Bool(b) => Some(*b as i64),
            _ => None,
        })
    }

    /// Check + coerce. Some(value) on success; None on failure (no
    /// exception raised by this function itself).
    pub(crate) fn verify_type(
        &mut self,
        v: Zval,
        t: &TypeDecl,
        ctx: &TypeCtx,
    ) -> Result<Zval, Zval> {
        if self.type_accepts(&v, t, ctx) {
            return Ok(v);
        }
        if self.exception.is_some() {
            return Err(v);
        }
        match self.coerce_scalar(&v, t.mask, ctx) {
            Some(nv) => Ok(nv),
            None => Err(v),
        }
    }

    pub(crate) fn type_display(&self, t: &TypeDecl, func: &Func, fi: usize) -> String {
        let scope = func
            .scope
            .map(crate::class::class_by_id)
            .or_else(|| self.frames.get(fi).and_then(|f| f.scope_entry()));
        let sn = scope.as_ref().map(|s| s.name.to_vec());
        let pn = scope
            .as_ref()
            .and_then(|s| s.parent.as_ref())
            .map(|p| p.name.to_vec());
        let called = self
            .frames
            .get(fi)
            .and_then(|f| f.called_scope_entry())
            .map(|c| c.name.to_vec());
        t.to_string_resolved(sn.as_deref(), pn.as_deref(), called.as_deref(), false)
    }

    /// PHP's `call_user_func`/`_array` special compile becomes INIT_USER_CALL,
    /// which raises its callback TypeError even with an exception pending;
    /// ordinary ZPP suppresses it (API.c:372). A dynamic call takes the
    /// plain INIT_DYNAMIC_CALL path, so it does not chain.
    fn cuf_direct(&self, func: &Func) -> bool {
        let n = func.name.as_bytes();
        self.bundled_function_semantics(func)
            && func.scope.is_none()
            && (n.eq_ignore_ascii_case(b"call_user_func")
                || n.eq_ignore_ascii_case(b"call_user_func_array"))
            && self
                .frames
                .last()
                .is_some_and(|f| f.flags & fflags::DYNAMIC == 0)
    }

    /// ZPP coercion for builtin args.
    #[allow(
        clippy::too_many_arguments,
        reason = "Parameter coercion uses the target signature and caller context"
    )]
    pub(crate) fn coerce_arg(
        &mut self,
        v: &Zval,
        t: &TypeDecl,
        strict: bool,
        internal: bool,
        func: &FuncRef,
        argno: usize,
        declared: Option<String>,
    ) -> Option<Zval> {
        // variadic arguments have no individual arg_info, so no name
        let pname = func.arg_name(argno).cloned().unwrap_or_else(ZStr::empty);
        let ctx = TypeCtx {
            scope: None,
            called: None,
            strict,
            internal: if internal {
                // the display name is formatted only on the paths that need
                // it; formatting it here was most of the builtin call cost
                Some((argno, pname.clone(), func.clone()))
            } else {
                None
            },
            declared,
        };
        match self.verify_type(v.clone(), t, &ctx) {
            Ok(v) => Some(v),
            Err(v) => {
                // Callable validation may itself invoke a deprecation handler
                // that throws. ZPP still raises its callback TypeError and
                // chains that exception, but has no diagnostic reason left.
                if internal
                    && t.mask & crate::types::mask::CALLABLE != 0
                    && self.exception.is_some()
                    && self.cuf_direct(func)
                {
                    let what = if t.allows_null() {
                        "must be a valid callback or null"
                    } else {
                        "must be a valid callback"
                    };
                    self.arg_type_error(argno, &format!("{what}, (null)"));
                    return None;
                }
                if self.exception.is_none() {
                    // callable params report PHP's fcall-init diagnostics
                    if internal && t.mask & crate::types::mask::CALLABLE != 0 {
                        crate::builtins::funcs::callback_type_error(
                            self,
                            &v,
                            argno,
                            t.allows_null(),
                        );
                        return None;
                    }
                    let fname = super::errors::func_display_name(func);
                    let pn = if pname.is_empty() {
                        String::new()
                    } else {
                        format!(" (${})", pname.to_string_lossy())
                    };
                    // ZPP 'A' accepts objects but still names the type "array"
                    let mut need = t.to_string_plain();
                    let ab = crate::types::mask::ARRAY | crate::types::mask::OBJECT;
                    if internal && t.classes.is_empty() && t.mask & !crate::types::mask::NULL == ab
                    {
                        need = if t.allows_null() { "?array" } else { "array" }.into();
                    }
                    if self.bundled_function_semantics(func) {
                        #[cfg(feature = "ext-intl")]
                        crate::builtins::intl::zpp_failed(self, func);
                    }
                    self.type_error(format!(
                        "{fname}(): Argument #{argno}{pn} must be of type {need}, {} given",
                        v.value_name()
                    ));
                }
                None
            }
        }
    }

    /// RECV type verification for user functions.
    pub(crate) fn coerce_user_arg(
        &mut self,
        fi: usize,
        func: &FuncRef,
        i: usize,
        t: &TypeDecl,
        v: Zval,
        strict: bool,
    ) -> Option<Zval> {
        let ctx = TypeCtx {
            scope: func.scope.or(self.frames[fi].scope()),
            called: self.frames[fi].called_scope(),
            strict,
            internal: None,

            declared: None,
        };
        match self.verify_type(v, t, &ctx) {
            Ok(v) => Some(v),
            Err(v) => {
                if self.exception.is_some() {
                    return None;
                }
                let need = self.type_display(t, func, fi);
                let pname = match func.arg_name(i + 1) {
                    Some(p) => format!(" (${})", p.to_string_lossy()),
                    None => String::new(),
                };
                let mut msg = format!(
                    "{}(): Argument #{}{pname} must be of type {need}, {} given",
                    super::errors::func_display_name(func),
                    i + 1,
                    v.value_name()
                );
                if fi > 0 && self.frames[fi - 1].is_user() {
                    let cf = &self.frames[fi - 1];
                    msg.push_str(&format!(
                        ", called in {} on line {}",
                        cf.oa().unwrap().filename.to_string_lossy(),
                        cf.line()
                    ));
                }
                self.type_error(msg);
                None
            }
        }
    }

    pub(crate) fn coerce_return(
        &mut self,
        fi: usize,
        func: &FuncRef,
        t: &TypeDecl,
        v: Zval,
        strict: bool,
    ) -> Option<Zval> {
        if t.is_void() {
            return Some(v);
        }
        let ctx = TypeCtx {
            scope: func.scope.or(self.frames[fi].scope()),
            called: self.frames[fi].called_scope(),
            strict,
            internal: None,

            declared: None,
        };
        match self.verify_type(v, t, &ctx) {
            Ok(v) => Some(v),
            Err(v) => {
                // VERIFY_RETURN_TYPE reports the failed return even when a
                // conversion threw. Vm::throw chains that exception as previous.
                if self.bailout || self.unwind_exit_pending() {
                    return None;
                }
                let need = self.type_display(t, func, fi);
                self.type_error(format!(
                    "{}(): Return value must be of type {need}, {} returned",
                    super::errors::func_full_display_name(func),
                    v.value_name()
                ));
                None
            }
        }
    }

    pub(crate) fn coerce_prop_value(
        &mut self,
        info: &PropInfo,
        t: &TypeDecl,
        v: Zval,
    ) -> Option<Zval> {
        let strict = self.frame_strict(self.user_frame_idx().unwrap_or(0));
        self.coerce_prop_value_strict(info, t, v, strict)
    }

    pub(crate) fn coerce_prop_value_strict(
        &mut self,
        info: &PropInfo,
        t: &TypeDecl,
        v: Zval,
        strict: bool,
    ) -> Option<Zval> {
        let ctx = TypeCtx {
            scope: Some(info.ce),
            called: None,
            strict,
            internal: None,

            declared: None,
        };
        match self.verify_type(v, t, &ctx) {
            Ok(v) => Some(v),
            Err(v) => {
                if self.exception.is_none() {
                    let decl = crate::class::class_by_id(info.ce);
                    self.type_error(format!(
                        "Cannot assign {} to property {}::${} of type {}",
                        v.value_name(),
                        decl.name.c_str(),
                        info.name.to_string_lossy(),
                        t.to_string_plain()
                    ));
                }
                None
            }
        }
    }

    pub(crate) fn coerce_prop_incdec(
        &mut self,
        info: &PropInfo,
        t: &TypeDecl,
        v: Zval,
        inc: bool,
    ) -> Option<Zval> {
        if let Zval::Double(_) = v
            && t.mask & mask::LONG != 0
            && t.mask & mask::DOUBLE == 0
        {
            let decl = crate::class::class_by_id(info.ce);
            self.type_error(format!(
                "Cannot {} property {}::${} of type {} past its {} value",
                if inc { "increment" } else { "decrement" },
                decl.name.c_str(),
                info.name.to_string_lossy(),
                t.to_string_plain(),
                if inc { "maximal" } else { "minimal" }
            ));
            return None;
        }
        self.coerce_prop_value(info, t, v)
    }

    pub(crate) fn coerce_ref_incdec(&mut self, r: &ZRef, v: Zval, inc: bool) -> Option<Zval> {
        if let Zval::Double(_) = v {
            let sources = r.0.sources.borrow();
            for info in sources.iter() {
                if let Some(t) = &info.ty
                    && t.mask & mask::LONG != 0
                    && t.mask & mask::DOUBLE == 0
                {
                    let decl = crate::class::class_by_id(info.ce);
                    self.type_error(format!(
                            "Cannot {} a reference held by property {}::${} of type {} past its {} value",
                            if inc { "increment" } else { "decrement" },
                            decl.name.c_str(),
                            info.name.to_string_lossy(),
                            t.to_string_plain(),
                            if inc { "maximal" } else { "minimal" }
                        ));
                    return None;
                }
            }
        }
        let res = self.assign_to_typed_ref(r, v);
        if self.exception.is_some() {
            None
        } else {
            Some(res)
        }
    }

    /// Assignment through a reference bound to typed properties
    /// (`verify_ref_assignable_zval`): the value must satisfy each bound
    /// type and coerce to the same value for all of them.
    pub(crate) fn assign_to_typed_ref(&mut self, r: &ZRef, v: Zval) -> Zval {
        let strict = self.frame_strict(self.user_frame_idx().unwrap_or(0));
        self.assign_to_typed_ref_strict(r, v, strict)
    }

    /// `assign_to_typed_ref_ex`: `strict` is the assigning code's
    /// `strict_types` flag (CATCH always passes true).
    pub(crate) fn assign_to_typed_ref_strict(&mut self, r: &ZRef, v: Zval, strict: bool) -> Zval {
        let sources: Vec<PropInfoRef> = r.0.sources.borrow().clone();
        let mut coerced: Option<Zval> = None;
        let mut first: Option<PropInfoRef> = None;
        let mut value = v;
        for info in &sources {
            let Some(t) = &info.ty else { continue };
            let ctx = TypeCtx {
                scope: Some(info.ce),
                called: None,
                strict,
                internal: None,
                declared: None,
            };
            match self.ref_assignable(&value, t, strict, &ctx) {
                RefAssign::Reject => {
                    self.ref_assign_type_error(info, t, &value);
                    return r.get();
                }
                RefAssign::Accept => {
                    if first.is_none() {
                        first = Some(info.clone());
                    } else if coerced.is_some() {
                        // a previous property needed coercion, this one does not
                        let p1 = first.clone().unwrap();
                        self.conflicting_coercion_error(&p1, info, &value);
                        return r.get();
                    }
                }
                RefAssign::Coerce => {
                    let tmp = self.weak_scalar(&value, t.mask);
                    if let Some(prev) = &coerced {
                        match tmp {
                            Some(nv) if super::ops::is_identical(self, &nv, prev) => {}
                            _ => {
                                let p1 = first.clone().unwrap();
                                self.conflicting_coercion_error(&p1, info, &value);
                                return r.get();
                            }
                        }
                    } else if first.is_some() {
                        // an earlier property accepted the value as-is
                        let p1 = first.clone().unwrap();
                        self.conflicting_coercion_error(&p1, info, &value);
                        return r.get();
                    } else {
                        match tmp {
                            Some(nv) => {
                                first = Some(info.clone());
                                coerced = Some(nv);
                            }
                            None => {
                                self.ref_assign_type_error(info, t, &value);
                                return r.get();
                            }
                        }
                    }
                }
            }
        }
        if let Some(nv) = coerced {
            value = nv;
        }
        r.set(value.clone());
        value
    }

    /// `throw_ref_type_error_zval`.
    pub(crate) fn ref_assign_type_error(&mut self, info: &PropInfoRef, t: &TypeDecl, v: &Zval) {
        // A rejected null cannot have thrown during coercion. A pending
        // exception from reading the RHS is chained to the reference error.
        if self.exception.is_some() && !matches!(v, Zval::Null) {
            return;
        }
        let decl = crate::class::class_by_id(info.ce);
        self.type_error(format!(
            "Cannot assign {} to reference held by property {}::${} of type {}",
            v.value_name(),
            decl.name.c_str(),
            info.name.to_string_lossy(),
            t.to_string_plain()
        ));
    }

    /// `verify_property_type_error`: the plain "Cannot assign ... to
    /// property ..." form.
    pub(crate) fn prop_assign_type_error(&mut self, info: &PropInfoRef, t: &TypeDecl, v: &Zval) {
        if self.exception.is_some() {
            return;
        }
        let decl = crate::class::class_by_id(info.ce);
        self.type_error(format!(
            "Cannot assign {} to property {}::${} of type {}",
            v.value_name(),
            decl.name.c_str(),
            info.name.to_string_lossy(),
            t.to_string_plain()
        ));
    }

    pub(crate) fn weak_ref_scalar(&mut self, v: &Zval, m: u32) -> Option<Zval> {
        self.weak_scalar(v, m)
    }

    /// `i_verify_type_assignable_zval`.
    pub(crate) fn ref_assignable(
        &mut self,
        v: &Zval,
        t: &TypeDecl,
        strict: bool,
        c: &TypeCtx,
    ) -> RefAssign {
        if self.type_accepts(v, t, c) {
            return RefAssign::Accept;
        }
        if strict {
            return if t.mask & mask::DOUBLE != 0 && matches!(v, Zval::Long(_)) {
                RefAssign::Coerce
            } else {
                RefAssign::Reject
            };
        }
        if matches!(v, Zval::Null | Zval::Undef) {
            return RefAssign::Reject;
        }
        if t.mask & (mask::LONG | mask::DOUBLE | mask::STRING) == 0
            && t.mask & mask::BOOL != mask::BOOL
        {
            return RefAssign::Reject;
        }
        RefAssign::Coerce
    }

    /// `verify_weak_scalar_type_hint`: coerce to one of the scalar bits,
    /// ignoring strict_types (typed reference assignment is always weak here).
    fn weak_scalar(&mut self, v: &Zval, m: u32) -> Option<Zval> {
        let ctx = TypeCtx {
            scope: None,
            called: None,
            strict: false,
            internal: None,
            declared: None,
        };
        self.coerce_scalar(v, m, &ctx)
    }

    /// `throw_ref_type_error_type`: a reference already held by another
    /// typed property cannot be bound to `info`.
    pub(crate) fn ref_type_error_type(&mut self, held: &PropInfo, info: &PropInfoRef, v: &Zval) {
        if self.exception.is_some() {
            return;
        }
        let d1 = crate::class::class_by_id(held.ce);
        let d2 = crate::class::class_by_id(info.ce);
        self.type_error(format!(
            "Reference with value of type {} held by property {}::${} of type {} is not compatible with property {}::${} of type {}",
            v.type_name(),
            d1.name.c_str(),
            held.name.to_string_lossy(),
            held.ty.as_ref().map(|t| t.to_string_plain()).unwrap_or_default(),
            d2.name.c_str(),
            info.name.to_string_lossy(),
            info.ty.as_ref().map(|t| t.to_string_plain()).unwrap_or_default()
        ));
    }

    /// `magic_get_property_type_inconsistency_error`.
    pub(crate) fn __get_type_inconsistency_error(
        &mut self,
        info: &PropInfoRef,
        t: &TypeDecl,
        v: &Zval,
    ) {
        if self.exception.is_some() {
            return;
        }
        let decl = crate::class::class_by_id(info.ce);
        self.type_error(format!(
            "Value of type {} returned from {}::__get() must be compatible with unset property {}::${} of type {}",
            v.type_name(),
            decl.name.c_str(),
            decl.name.c_str(),
            info.name.to_string_lossy(),
            t.to_string_plain()
        ));
    }

    /// `throw_conflicting_coercion_error`.
    fn conflicting_coercion_error(&mut self, p1: &PropInfoRef, p2: &PropInfoRef, v: &Zval) {
        if self.exception.is_some() {
            return;
        }
        let d1 = crate::class::class_by_id(p1.ce);
        let d2 = crate::class::class_by_id(p2.ce);
        self.type_error(format!(
            "Cannot assign {} to reference held by property {}::${} of type {} and property {}::${} of type {}, as this would result in an inconsistent type conversion",
            v.value_name(),
            d1.name.c_str(),
            p1.name.to_string_lossy(),
            p1.ty.as_ref().map(|t| t.to_string_plain()).unwrap_or_default(),
            d2.name.c_str(),
            p2.name.to_string_lossy(),
            p2.ty.as_ref().map(|t| t.to_string_plain()).unwrap_or_default()
        ));
    }
}
