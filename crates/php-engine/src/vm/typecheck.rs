//! Type declarations at runtime: `zend_check_type`, weak/strict scalar
//! coercion (`zend_verify_scalar_type_hint`), and the arg/return/property
//! error messages.

use std::rc::Rc;

use super::Vm;
use super::ops::{Num, NumInfo, fits_long, is_numeric_str};
use crate::class::{ClassEntry, PropInfo};
use crate::func::Func;
use crate::types::{TypeClass, TypeDecl, mask};
use crate::zval::{ZRef, ZStr, Zval};

pub(crate) struct TypeCtx {
    pub scope: Option<Rc<ClassEntry>>,
    pub called: Option<Rc<ClassEntry>>,
    pub strict: bool,
    /// internal function arg: (arg number, param name, function)
    pub internal: Option<(usize, ZStr, std::rc::Rc<crate::func::Func>)>,
    /// the declared arginfo type, when a ZPP override replaced it: the null
    /// deprecation still names the declaration ("array|string")
    pub declared: Option<String>,
}

impl Vm {
    fn class_matches(&mut self, o: &crate::object::ZObj, n: &ZStr, ctx: &TypeCtx) -> bool {
        let lc = n.to_ascii_lowercase();
        let ce = match lc.as_bytes() {
            b"self" => ctx.scope.clone(),
            b"parent" => ctx.scope.as_ref().and_then(|s| s.parent.clone()),
            _ => {
                if o.ce().lcname == lc {
                    return true;
                }
                self.find_class_noload(n)
            }
        };
        ce.is_some_and(|c| o.ce().instance_of(&c))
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
                            let o2 = o.clone();
                            if ns.iter().all(|n| self.class_matches(&o2, n, ctx)) {
                                return true;
                            }
                        }
                    }
                }
                if m & mask::STATIC != 0 {
                    if let Some(c) = &ctx.called {
                        if o.ce().instance_of(c) {
                            return true;
                        }
                    }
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
                m & mask::CALLABLE != 0 && self.is_callable_ex(v, None, true)
            }
            Zval::Arr(_) => {
                if m & mask::ARRAY != 0 {
                    return true;
                }
                m & mask::CALLABLE != 0 && self.is_callable_ex(v, None, true)
            }
            Zval::Resource(_) => m & mask::RESOURCE != 0,
            Zval::Ref(r) => {
                let x = r.get();
                self.type_accepts(&x, t, ctx)
            }
        }
    }

    /// `zend_verify_scalar_type_hint`: Ok(coerced) or Err (no exception raised
    /// unless a deprecation handler threw).
    pub(crate) fn coerce_scalar(&mut self, v: &Zval, m: u32, ctx: &TypeCtx) -> Option<Zval> {
        if ctx.strict {
            // only int -> float widening
            if let Zval::Long(l) = v {
                if m & mask::DOUBLE != 0 {
                    return Some(Zval::Double(*l as f64));
                }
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
        if m & mask::STRING != 0 {
            match v {
                Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) => {
                    return self.to_zstr(v).map(Zval::Str);
                }
                Zval::Obj(o)
                    if o.ce().magic.tostring.is_some()
                        || crate::builtins::classes::has_string_cast(o) =>
                {
                    let o = o.clone();
                    return self.object_to_string(&o).map(Zval::Str);
                }
                _ => {}
            }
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

    /// `zend_parse_arg_long_weak`: Some(Some(l)) ok, Some(None) not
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
            .or_else(|| self.frames.get(fi).and_then(|f| f.scope.clone()));
        let sn = scope.as_ref().map(|s| s.name.to_vec());
        let pn = scope
            .as_ref()
            .and_then(|s| s.parent.as_ref())
            .map(|p| p.name.to_vec());
        let called = self
            .frames
            .get(fi)
            .and_then(|f| f.called_scope.clone())
            .map(|c| c.name.to_vec());
        t.to_string_resolved(sn.as_deref(), pn.as_deref(), called.as_deref(), false)
    }

    /// ZPP coercion for builtin args.
    pub(crate) fn coerce_arg(
        &mut self,
        v: &Zval,
        t: &TypeDecl,
        strict: bool,
        internal: bool,
        func: &Rc<Func>,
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
                if self.exception.is_none() {
                    // callable params report Zend's fcall-init diagnostics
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
        func: &Rc<Func>,
        i: usize,
        t: &TypeDecl,
        v: Zval,
        strict: bool,
    ) -> Option<Zval> {
        let scope = func
            .scope
            .map(crate::class::class_by_id)
            .or_else(|| self.frames[fi].scope.clone());
        let ctx = TypeCtx {
            scope,
            called: self.frames[fi].called_scope.clone(),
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
                        cf.oa.as_ref().unwrap().filename.to_string_lossy(),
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
        func: &Rc<Func>,
        t: &TypeDecl,
        v: Zval,
        strict: bool,
    ) -> Option<Zval> {
        if t.is_void() {
            return Some(v);
        }
        let scope = func
            .scope
            .map(crate::class::class_by_id)
            .or_else(|| self.frames[fi].scope.clone());
        let ctx = TypeCtx {
            scope,
            called: self.frames[fi].called_scope.clone(),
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
                self.type_error(format!(
                    "{}(): Return value must be of type {need}, {} returned",
                    super::errors::func_display_name(func),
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
        let decl = crate::class::class_by_id(info.ce);
        let ctx = TypeCtx {
            scope: Some(decl.clone()),
            called: None,
            strict,
            internal: None,

            declared: None,
        };
        match self.verify_type(v, t, &ctx) {
            Ok(v) => Some(v),
            Err(v) => {
                if self.exception.is_none() {
                    let sn = decl.name.to_vec();
                    let pn = decl.parent.as_ref().map(|p| p.name.to_vec());
                    self.type_error(format!(
                        "Cannot assign {} to property {}::${} of type {}",
                        v.value_name(),
                        decl.name.c_str(),
                        info.name.to_string_lossy(),
                        t.to_string_resolved(Some(&sn), pn.as_deref(), None, false)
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
        if let Zval::Double(_) = v {
            if t.mask & mask::LONG != 0 && t.mask & mask::DOUBLE == 0 {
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
        }
        self.coerce_prop_value(info, t, v)
    }

    pub(crate) fn coerce_ref_incdec(&mut self, r: &ZRef, v: Zval, inc: bool) -> Option<Zval> {
        if let Zval::Double(_) = v {
            let sources = r.0.sources.borrow();
            for info in sources.iter() {
                if let Some(t) = &info.ty {
                    if t.mask & mask::LONG != 0 && t.mask & mask::DOUBLE == 0 {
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
        }
        let res = self.assign_to_typed_ref(r, v);
        if self.exception.is_some() {
            None
        } else {
            Some(res)
        }
    }

    /// Assignment through a reference bound to typed properties.
    pub(crate) fn assign_to_typed_ref(&mut self, r: &ZRef, v: Zval) -> Zval {
        let sources: Vec<Rc<PropInfo>> = r.0.sources.borrow().clone();
        let strict = self.frame_strict(self.user_frame_idx().unwrap_or(0));
        let mut v = v;
        for info in &sources {
            let Some(t) = &info.ty else { continue };
            let decl = crate::class::class_by_id(info.ce);
            let ctx = TypeCtx {
                scope: Some(decl.clone()),
                called: None,
                strict,
                internal: None,

                declared: None,
            };
            match self.verify_type(v, t, &ctx) {
                Ok(nv) => v = nv,
                Err(bad) => {
                    if self.exception.is_none() {
                        self.type_error(format!(
                            "Cannot assign {} to reference held by property {}::${} of type {}",
                            bad.value_name(),
                            decl.name.c_str(),
                            info.name.to_string_lossy(),
                            t.to_string_plain()
                        ));
                    }
                    return r.get();
                }
            }
        }
        r.set(v.clone());
        v
    }
}
