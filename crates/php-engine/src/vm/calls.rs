//! Calls: INIT_*/SEND_*/DO_FCALL, RECV, RETURN, callables, and calling
//! user code from builtins.

#![forbid(unsafe_code)]

use crate::array::{ArrayHandle, BoxArray};
use std::rc::Rc;

use super::objects::MethodLookup;
use super::{Call, Frame, Vm, fflags};
use crate::args::ArgumentValues;
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::class::ClassEntry;
use crate::compile::expr::{
    SEND_ARGS, SEND_FROM_CALL, SEND_TEMP_WRITE, SEND_THIS, SEND_USER, SEND_VAL_EX,
};
use crate::func::{Func, FuncBody, acc};
use crate::object::ZObj;
use crate::opcode::{Op, Opcode, Operand, fetch_class};
use crate::zval::{ZRef, ZStr, Zval};

/// Maximum frame depth before "Maximum call stack size" (approximation of
/// zend.max_allowed_stack_size).
const MAX_FRAMES: usize = 50_000;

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
fn pass_func() -> Rc<Func> {
    Rc::new(Func {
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
        statics: Rc::new(std::cell::RefCell::new(Vec::new())),
    })
}

// Only accept types that can be resolved without coercion, class lookup, or
// consulting the current scope. References use the full verification path.
#[inline]
pub(crate) fn accepts_plain_value(ty: &crate::types::TypeDecl, value: &Zval) -> bool {
    match value {
        Zval::Obj(object) => {
            ty.mask & (crate::types::mask::OBJECT | crate::types::mask::MIXED) != 0
                || matches!(ty.classes.as_slice(),
                    [crate::types::TypeClass::Name(name)]
                        if object.ce().lcname.eq_ignore_ascii_case(name)
                            && !name.eq_ignore_ascii_case(b"self")
                            && !name.eq_ignore_ascii_case(b"parent"))
        }
        Zval::Null
        | Zval::Bool(_)
        | Zval::Long(_)
        | Zval::Double(_)
        | Zval::Str(_)
        | Zval::Arr(_) => ty.accepts_scalar(value.ty()),
        Zval::Resource(_) => ty.mask & crate::types::mask::MIXED != 0,
        _ => false,
    }
}

impl Vm {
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
            let call = self.new_call(f);
            self.frames[fi].calls.push(call);
            return;
        }
        let Zval::Str(name) = self.lit(fi, i) else {
            return;
        };
        let mut f = self.find_function(&name);
        if f.is_none() && op.code == Opcode::InitNsFcallByName {
            if let Operand::Const(j) = op.op1 {
                if let Zval::Str(fb) = self.lit(fi, j) {
                    f = self.find_function(&fb);
                }
            }
        }
        match f {
            Some(f) => {
                if let Some(oa) = self.frames[fi].oa.as_ref() {
                    oa.set_op_cache(opi, crate::opcode::OpCache::Func(f.clone()));
                }
                let call = self.new_call(f);
                self.frames[fi].calls.push(call)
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

    pub(crate) fn op_init_dynamic_call(&mut self, fi: usize, op: &Op) {
        let v = self.rd(fi, op.op2);
        // ZEND_INIT_DYNAMIC_CALL checks EG(exception) right after resolving an
        // undefined CV: a throwing __get/error handler wins over "not callable"
        if self.exception.is_some() {
            return;
        }
        if let Some(mut call) = self.callable_to_call(fi, &v, true) {
            // ZEND_INIT_DYNAMIC_CALL: every kind, not only a plain name
            call.dynamic = true;
            self.frames[fi].calls.push(call);
        }
    }

    /// Resolve a callable value into a pending call (`zend_init_dynamic_call_*`).
    pub fn callable_to_call(
        &mut self,
        fi: usize,
        v: &Zval,
        for_dynamic_call: bool,
    ) -> Option<Call> {
        match v {
            Zval::Str(s) => {
                if let Some(p) = find_double_colon(s) {
                    let cname = ZStr::from_slice(&s[..p]);
                    let mname = &s[p + 2..];
                    let Some(ce) = self.callable_class(&cname) else {
                        self.lookup_class_or_error(&cname);
                        return None;
                    };
                    let mut c = self.static_call_for(fi, &ce, mname, None)?;
                    // self/parent/static callables keep the caller's late
                    // static scope (`zend_is_callable_check_class`)
                    self.forward_relative_scope(fi, &cname, &ce, &mut c);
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
                            self.error(
                                crate::vm::E::DEPRECATED,
                                format!(
                                    "Callables of the form [\"{}\", \"{}\"] are deprecated",
                                    o.class_name().c_str(),
                                    mname.to_string_lossy()
                                ),
                            );
                            let m2 = &mname[p + 2..];
                            return self.static_call_for(fi, &ce, m2, Some(o.clone()));
                        }
                        self.method_call_for(fi, &o, &mname)
                    }
                    Zval::Str(cname) => {
                        // "self"/"parent"/"static" resolve against this scope
                        let Some(ce) = self.callable_class(&cname) else {
                            self.lookup_class_or_error(&cname);
                            return None;
                        };
                        if let Some(p) = find_double_colon(&mname) {
                            // ["Class", "Parent::method"]: the member names
                            // its own class (`zend_is_callable_check_func`)
                            let cname = ZStr::from_slice(&mname[..p]);
                            // the member is relative to the first array member
                            let Some(parent) =
                                self.callable_class_in(&cname, true, Some(ce.clone()), fi)
                            else {
                                self.lookup_class_or_error(&cname);
                                return None;
                            };
                            self.error(
                                crate::vm::E::DEPRECATED,
                                format!(
                                    "Callables of the form [\"{}\", \"{}\"] are deprecated",
                                    ce.name.c_str(),
                                    mname.to_string_lossy()
                                ),
                            );
                            let c = self.static_call_for(fi, &parent, &mname[p + 2..], None)?;
                            return self.finish_dynamic_static(for_dynamic_call, c);
                        }
                        let mut c = self.static_call_for(fi, &ce, &mname, None)?;
                        self.forward_relative_scope(fi, &cname, &ce, &mut c);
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
                match o.ce().magic.invoke.clone() {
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
                self.callable_to_call(fi, &v, for_dynamic_call)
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
        if crate::builtins::serialize::is_incomplete_obj(o) {
            crate::builtins::serialize::incomplete_throw(self, o, "call a method");
            return None;
        }
        // SPL delegating iterators replace the standard handler entirely
        if crate::builtins::spl_iterators::precheck(self, o)
            || crate::builtins::spl_directory::get_method_check(self, o)
        {
            return None;
        }
        let ce = o.ce().clone();
        match self.find_instance_method_in_frame(&ce, name, fi) {
            MethodLookup::Found(f) => {
                // XMLReader::open()/XML() get a non-static override
                // (`xmlreader_get_method`), so `$reader->open()` reloads in place
                let wants_this = !f.is_static() || crate::builtins::ffi::wants_this(&f);
                #[cfg(feature = "ext-libxml")]
                let wants_this = wants_this || crate::builtins::xmlreader::wants_this(&f);
                let mut c = self.new_call(f);
                if wants_this {
                    c.this = Some(o.clone());
                }
                c.called_scope = Some(ce);
                Some(c)
            }
            MethodLookup::Magic(f) => {
                let mut c = self.new_call(f);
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
                    let mut c = self.new_call(f);
                    c.this = Some(o.clone());
                    c.called_scope = Some(ce);
                    return Some(c);
                }
                if let Some((inner, f, magic)) =
                    crate::builtins::spl_iterators::forward(self, o, name)
                {
                    let mut c = self.new_call(f);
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
        let mut c = self.new_call(f.clone());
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
        if let Some(t) = this {
            if t.ce().magic.call.is_some() && t.ce().instance_of(ce) {
                let callf = t.ce().magic.call.clone().unwrap();
                let mut c = self.new_call(callf);
                c.this = Some(t.clone());
                c.called_scope = Some(t.ce().clone());
                c.magic_name = Some(Self::trampoline_name(name));
                return Some(c);
            }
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
            let mut c = self.new_call(cs);
            c.called_scope = Some(ce.clone());
            c.magic_name = Some(Self::trampoline_name(name));
            return Some(c);
        }
        None
    }

    pub(crate) fn op_init_method_call(&mut self, fi: usize, op: &Op) {
        let opi = self.frames[fi].ip as usize - 1;
        // Monomorphic inline cache fast path for literal method names (`$this->m()` / `$o->m()`).
        if matches!(op.op2, Operand::Const(_)) {
            let cached_hit = {
                let frame = &self.frames[fi];
                let obj_ref: Option<&ZObj> = match op.op1 {
                    Operand::Unused => frame.this.as_ref(),
                    Operand::Cv(ci) => match &frame.slots[ci as usize] {
                        Zval::Obj(o) => Some(o),
                        _ => None,
                    },
                    _ => None,
                };
                if let (Some(o), Some(oa)) = (obj_ref, frame.oa.as_ref()) {
                    let scope_id = frame.scope.as_ref().map(|s| s.id);
                    match &*oa.op_cache[opi].borrow() {
                        crate::opcode::OpCache::Method {
                            ce_id,
                            scope_id: cached_scope,
                            func,
                            wants_this,
                        } if o.ce().id == *ce_id && *cached_scope == scope_id => Some((
                            func.clone(),
                            if *wants_this { Some(o.clone()) } else { None },
                            o.ce().clone(),
                        )),
                        _ => None,
                    }
                } else {
                    None
                }
            };
            if let Some((func, this, ce)) = cached_hit {
                let mut c = self.new_call(func);
                c.this = this;
                c.called_scope = Some(ce);
                self.frames[fi].calls.push(c);
                return;
            }
        }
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
        let n = self.rd(fi, op.op2);
        let Zval::Str(name) = n else {
            self.plain_error("Method name must be a string");
            return;
        };
        let o = match obj {
            Zval::Obj(o) => o,
            other => {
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
        if let Some(c) = self.method_call_for(fi, &o, &name) {
            if matches!(op.op2, Operand::Const(_))
                && c.magic_name.is_none()
                && !o.ce().has_internal_handlers
                && let Some(oa) = self.frames[fi].oa.as_ref()
            {
                let scope_id = self.frames[fi].scope.as_ref().map(|s| s.id);
                oa.set_op_cache(
                    opi,
                    crate::opcode::OpCache::Method {
                        ce_id: o.ce().id,
                        scope_id,
                        func: c.func.clone(),
                        wants_this: c.this.is_some(),
                    },
                );
            }
            self.frames[fi].calls.push(c);
        }
        // ZEND_INIT_METHOD_CALL hands a TMP/VAR receiver's reference to the call
        // frame (a plain `GC_DELREF` on the failure paths), so it never marks a
        // possible GC root: a `$f()->method()` temporary must not count.
        o.drop_borrow();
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
        let kind = op.ext & 0xff;
        let opi = self.frames[fi].ip as usize - 1;
        // Monomorphic inline cache for literal static method calls (`Foo::m()`, `self::m()`, `parent::m()`, `static::m()`).
        if matches!(op.op1, Operand::Const(_) | Operand::Unused)
            && matches!(op.op2, Operand::Const(_))
        {
            let hit = {
                let frame = &self.frames[fi];
                let expected_ce_id = match op.op1 {
                    Operand::Const(_) => None,
                    Operand::Unused => match kind {
                        fetch_class::SELF => frame.scope.as_ref().map(|s| s.id),
                        fetch_class::PARENT => frame
                            .scope
                            .as_ref()
                            .and_then(|s| s.parent.as_ref())
                            .map(|p| p.id),
                        _ => frame.called_scope.as_ref().map(|s| s.id),
                    },
                    _ => None,
                };
                let scope_id = frame.scope.as_ref().map(|s| s.id);
                if let Some(oa) = frame.oa.as_ref() {
                    match &*oa.op_cache[opi].borrow() {
                        crate::opcode::OpCache::StaticMethod {
                            ce_id,
                            scope_id: cached_scope,
                            ce,
                            func,
                        } if *cached_scope == scope_id
                            && expected_ce_id.is_none_or(|id| id == *ce_id) =>
                        {
                            Some((ce.clone(), func.clone()))
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            };
            if let Some((ce, func)) = hit {
                if func.is_static() {
                    let mut c = self.new_call(func);
                    if matches!(op.op1, Operand::Unused) && kind != fetch_class::STATIC {
                        if let Some(cs) = self.frames[fi].called_scope.clone() {
                            if cs.instance_of(&ce) {
                                c.called_scope = Some(cs);
                            } else {
                                c.called_scope = Some(ce);
                            }
                        } else {
                            c.called_scope = Some(ce);
                        }
                    } else {
                        c.called_scope = Some(ce);
                    }
                    self.frames[fi].calls.push(c);
                    return;
                } else if let Some(t) = self.frames[fi].this.clone()
                    && t.ce().instance_of(&ce)
                {
                    let mut c = self.new_call(func);
                    c.called_scope = Some(t.ce().clone());
                    c.this = Some(t);
                    self.frames[fi].calls.push(c);
                    return;
                }
            }
        }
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
                    let mut c = self.new_call(ctor);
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
        if matches!(op.op1, Operand::Const(_) | Operand::Unused)
            && matches!(op.op2, Operand::Const(_))
            && c.magic_name.is_none()
            && !ce.is_trait()
            && let Some(oa) = self.frames[fi].oa.as_ref()
        {
            let scope_id = self.frames[fi].scope.as_ref().map(|s| s.id);
            oa.set_op_cache(
                opi,
                crate::opcode::OpCache::StaticMethod {
                    ce_id: ce.id,
                    scope_id,
                    ce: ce.clone(),
                    func: c.func.clone(),
                },
            );
        }
        // parent::/self::/static:: forward the late static binding scope
        if c.func.is_static() && matches!(op.op1, Operand::Unused) && kind != fetch_class::STATIC {
            if let Some(cs) = self.frames[fi].called_scope.clone() {
                if cs.instance_of(&ce) {
                    c.called_scope = Some(cs);
                }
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

    pub(crate) fn op_new(&mut self, fi: usize, op: &Op, ip: usize) {
        let kind = op.ext & 0xff;
        let cached_ce = if matches!(op.op1, Operand::Const(_)) {
            self.frames[fi]
                .oa
                .as_ref()
                .and_then(|oa| match &*oa.op_cache[ip].borrow() {
                    crate::opcode::OpCache::Class(ce) => Some(ce.clone()),
                    _ => None,
                })
        } else {
            None
        };
        let ce = match cached_ce {
            Some(ce) => ce,
            None => {
                let Some(ce) = self.resolve_class_operand(fi, op.op1, kind) else {
                    return;
                };
                if matches!(op.op1, Operand::Const(_))
                    && let Some(oa) = self.frames[fi].oa.as_ref()
                {
                    oa.set_op_cache(ip, crate::opcode::OpCache::Class(ce.clone()));
                }
                ce
            }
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
                    let call = self.new_call(pass_func());
                    self.frames[fi].calls.push(call);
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
                let mut c = self.new_call(ctor);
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

    /// Common positional, by-value sends need neither name resolution nor a
    /// retained callee handle: cloning an initialized CV/literal or moving a
    /// non-Ref temporary cannot reenter PHP. References, undefined CVs and path
    /// operands use `op_send`.
    #[inline(always)]
    pub(crate) fn try_send_value(&mut self, fi: usize, op: &Op) -> bool {
        if op.op2 != Operand::Unused || self.exception.is_some() {
            return false;
        }
        let frame = &mut self.frames[fi];
        let Some(call) = frame.calls.last_mut() else {
            return false;
        };
        let argno = (op.ext & SEND_ARGS) as usize;
        if call.magic_name.is_some() || call.func.arg_by_ref(argno - 1) {
            return false;
        }
        let value = match op.op1 {
            Operand::Cv(i) => match unsafe { frame.slots.get_unchecked(i as usize) } {
                Zval::Undef | Zval::Ref(_) => return false,
                v => v.clone(),
            },
            Operand::Tmp(i) => {
                let slot = unsafe { frame.slots.get_unchecked_mut(i as usize) };
                if matches!(slot, Zval::Undef | Zval::Ref(_)) {
                    return false;
                }
                std::mem::replace(slot, Zval::Undef)
            }
            Operand::Const(i) => unsafe {
                frame
                    .oa
                    .as_ref()
                    .unwrap_unchecked()
                    .literals
                    .get_unchecked(i as usize)
                    .clone()
            },
            _ => return false,
        };
        call.args.push(value);
        true
    }

    pub(crate) fn op_send(&mut self, fi: usize, op: &Op) {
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
        let call = self.frames[fi].calls.last_mut().unwrap();
        match named {
            None => call.args.push(v),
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
        let path = std::mem::take(&mut self.frames[fi].path);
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
                match v {
                    Zval::Ref(r) => Zval::Ref(r),
                    v => v,
                }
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
            arr.map_entries_owned(|k, _| k.clone())
        };
        let Some(call) = self.frames[fi].calls.last() else {
            return true;
        };
        let func = call.func.clone();
        let magic = call.magic_name.is_some();
        let mut next_pos = call.args.len();
        let mut seen_named = call.has_named;
        let mut prepared = Vec::new();
        for idx in 0..keys.len() {
            let name = match &keys[idx] {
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
            let v = self.cv_unpack_value(fi, slot, idx, by_ref);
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

    fn cv_unpack_value(&mut self, fi: usize, slot: u32, idx: usize, by_ref: bool) -> Zval {
        let z = &mut self.frames[fi].slots[slot as usize];
        if let Zval::Ref(r) = z {
            let mut inner = r.borrow_mut();
            if let Zval::Arr(a) = &mut *inner {
                if by_ref {
                    let a = ArrayHandle::make_mut(a);
                    return Zval::Ref(a.update_at(idx, super::make_ref));
                }
                return a
                    .entry_at(idx)
                    .map(|(_, v)| v.deref())
                    .unwrap_or(Zval::Null);
            }
        }
        if let Zval::Arr(a) = z {
            if by_ref {
                let a = ArrayHandle::make_mut(a);
                return Zval::Ref(a.update_at(idx, super::make_ref));
            }
            return a
                .entry_at(idx)
                .map(|(_, v)| v.deref())
                .unwrap_or(Zval::Null);
        }
        Zval::Null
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
        let mut items: Vec<(Option<ZStr>, Zval)> = Vec::new();
        let mut from_traversable = false;
        match &v {
            Zval::Arr(a) => {
                for (k, v) in a.iter() {
                    match &*k {
                        Key::Int(_) => items.push((None, v.deref())),
                        Key::Str(s) => items.push((Some(s.clone()), v.deref())),
                    }
                }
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
            let v = if by_ref { Zval::Ref(ZRef::new(v)) } else { v };
            self.push_arg(fi, name, pidx, v);
            if self.exception.is_some() {
                return;
            }
        }
    }

    // ---- DO_FCALL -----------------------------------------------------------------------------------

    pub(crate) fn op_do_fcall(&mut self, fi: usize, op: &Op) {
        let Some(call) = self.frames[fi].calls.pop() else {
            return;
        };
        let unused = op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
        // A userland call enters through `ZEND_VM_ENTER_EX`: its interrupt
        // check fires before the callee's body, with the call frame on the VM
        // stack. An internal call checks after its handler instead, so its
        // output (e.g. a trigger_error warning) is still produced.
        if self.delayed_oom.is_some() && matches!(call.func.body, FuncBody::User(_)) {
            let mut f = Frame::new(call.func.clone(), None);
            f.args = call.args.clone().into();
            f.num_args = f.args.len() as u32;
            f.this = call.this.clone();
            f.call_line = self.frames[fi].line();
            self.frames.push(f);
            self.handle_delayed_oom();
            self.frames.pop();
            return;
        }
        self.do_call(fi, call, op.result, unused, false);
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
            let mut arr = ZArray::from_list(std::mem::take(&mut call.args));
            if let Some(named) = call.named.take() {
                for (k, v) in named.iter() {
                    arr.set(k.clone(), v.clone());
                }
            }
            call.args = vec![Zval::Str(name), Zval::arr(arr)];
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
                if !matches!(oa.fast_body, crate::opcode::FastBody::None)
                    && let Some(outcome) =
                        self.try_fast_user_call(fi, ret, unused, nested, &func, oa, &mut call, true)
                {
                    return outcome;
                }
                let oa = oa.clone();
                #[cfg(feature = "jit")]
                if self.jit_enabled {
                    if oa.jit_flags.get() & crate::opcode::JIT_NO_TIER1 == 0
                        && let Some(outcome) =
                            self.try_jit_function(fi, ret, unused, nested, &func, &oa, &mut call)
                    {
                        return outcome;
                    }
                    if matches!(oa.fast_body, crate::opcode::FastBody::PropGet { .. })
                        && let Some(outcome) = self.try_fast_user_call(
                            fi, ret, unused, nested, &func, &oa, &mut call, false,
                        )
                    {
                        return outcome;
                    }
                }
                let nparams = func.num_params();
                let n = call.args.len();
                let count = oa.num_slots as usize;
                let this = call.this.take();
                let called_scope = call.called_scope.take();
                // Fast class-scope resolution: when `$this` or `called_scope` matches
                // `func.scope` (~85% of OOP calls), reuse its `Rc<ClassEntry>` directly
                // instead of paying a TLS `class_by_id` lookup + `RefCell::borrow()`.
                let scope = match func.scope {
                    None => None,
                    Some(sid) => {
                        if let Some(ref o) = this
                            && o.ce().id == sid
                        {
                            Some(o.ce().clone())
                        } else if let Some(ref cs) = called_scope
                            && cs.id == sid
                        {
                            Some(cs.clone())
                        } else {
                            Some(crate::class::class_by_id(sid))
                        }
                    }
                };
                let mut f = if n <= nparams && oa.auto_globals.is_empty() {
                    let slots = if call.args.capacity() >= count {
                        let mut s = std::mem::take(&mut call.args);
                        s.resize_with(count, || Zval::Undef);
                        s
                    } else {
                        let mut s = self.zval_buf_pool.pop().unwrap_or_default();
                        if s.capacity() < count {
                            s.reserve(count - s.capacity());
                        }
                        s.extend(call.args.drain(..));
                        s.resize_with(count, || Zval::Undef);
                        self.recycle_args(std::mem::take(&mut call.args));
                        s
                    };
                    debug_assert_eq!(slots.len(), count);
                    let calls_buf = self.take_call_vec();
                    Frame::with_buffers_and_scope(func, Some(oa), scope, slots, calls_buf)
                } else {
                    let slots = self.take_slots(count);
                    let calls_buf = self.take_call_vec();
                    let mut f =
                        Frame::with_buffers_and_scope(func, Some(oa), scope, slots, calls_buf);
                    if let Some(ref frame_oa) = f.oa {
                        for &i in &frame_oa.auto_globals {
                            let r = self.var_ref(0, frame_oa.vars[i as usize].as_bytes());
                            f.slots[i as usize] = Zval::Ref(r);
                        }
                    }
                    let mut args = call.args.drain(..);
                    for i in 0..n.min(nparams) {
                        f.slots[i] = args.next().unwrap();
                    }
                    for v in args {
                        f.args.push(v);
                    }
                    self.recycle_args(std::mem::take(&mut call.args));
                    f
                };
                f.num_args = n as u32;
                f.named_extra = call.named.take();
                f.this = this;
                f.called_scope = called_scope.or_else(|| f.scope.clone());
                if let Some(c) = call.closure.take() {
                    self.setup_closure_frame(&mut f, c);
                }
                f.ret_op = ret;
                f.call_line = self.frames.get(fi).map(|x| x.line()).unwrap_or(0);
                if call.is_ctor {
                    f.flags |= fflags::CTOR;
                    f.ctor_this = f.this.clone();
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
                    f.flags |= fflags::NESTED;
                    let base = self.frames.len();
                    self.frames.push(f);
                    self.execute(base);
                    if self.exception.is_some() {
                        // a call that threw never delivers its return value, so
                        // the caller drops it now (it is not in any frame slot)
                        let v = std::mem::take(&mut self.nested_ret);
                        drop(v);
                    }
                    if self.exception.is_some() || self.exiting || self.bailout {
                        return None;
                    }
                    return Some(std::mem::take(&mut self.nested_ret));
                }
                self.frames.push(f);
                None
            }
            FuncBody::Builtin(_) | FuncBody::Native(_) => {
                let h = func.builtin_handler().unwrap();
                // Frameless fast path for pure, infallible-on-valid-ZPP builtins
                // (ZEND_FRAMELESS_ICALL style): skip internal Frame construction,
                // push, pop, and drop completely unless an exceptional post-condition
                // (OOM / timeout / async signal / dtor) fires.
                if func.flags & acc::FRAMELESS != 0
                    && call.named.is_none()
                    && !call.is_ctor
                    && call.this.is_none()
                    && !call.dynamic
                    && !self.exc_handler_call
                    && !self.error_handler_call
                    && self.sandbox.is_none()
                    && self.delayed_oom.is_none()
                {
                    let nparams = func.num_params();
                    let variadic = func.is_variadic();
                    let required = func.required as usize;
                    let n = call.args.len();
                    let extra_safe = match func.name.as_bytes() {
                        b"trim" | b"ltrim" | b"rtrim" => {
                            n == 1
                                || matches!(
                                    call.args.get(1),
                                    Some(Zval::Str(s))
                                        if !s.as_bytes().windows(2).any(|w| w == b"..")
                                )
                        }
                        b"str_replace" | b"str_ireplace" => {
                            n == 3
                                && matches!(call.args[0], Zval::Str(_))
                                && matches!(call.args[1], Zval::Str(_))
                                && matches!(call.args[2], Zval::Str(_))
                        }
                        _ => true,
                    };
                    if extra_safe && n >= required && (variadic || n <= nparams) {
                        let args_ok = (0..n).all(|i| {
                            let arg = &call.args[i];
                            if arg.is_undef() {
                                return false;
                            }
                            let p = if i < nparams {
                                &func.params[i]
                            } else {
                                func.params.last().unwrap()
                            };
                            match &p.ty {
                                None => true,
                                Some(t) => !p.by_ref && accepts_plain_value(t, arg),
                            }
                        });
                        let defaults_ok = args_ok
                            && (n..nparams).all(|i| {
                                matches!(
                                    func.params[i].default,
                                    Some(crate::constexpr::CExpr::Lit(_))
                                )
                            });
                        if defaults_ok {
                            for i in n..nparams {
                                if let Some(crate::constexpr::CExpr::Lit(v)) =
                                    &func.params[i].default
                                {
                                    call.args.push(v.clone());
                                }
                            }
                            let mut call_args = std::mem::take(&mut call.args);
                            let r = h(self, &mut call_args[..]);
                            // Cold exceptional checks: materialize internal frame lazily
                            // so OOM / timeout / signal / dtor traces remain byte-identical.
                            let need_frame = unsafe { (*self.pending_cell).get() } != 0
                                || self.delayed_oom.is_some()
                                || (self.timer.armed() && self.timer.expired())
                                || crate::builtins::pcntl::interrupt_pending();
                            if need_frame {
                                let mut f = Frame::with_buffers_and_scope(
                                    func,
                                    None,
                                    None,
                                    Vec::new(),
                                    Vec::new(),
                                );
                                f.flags |= fflags::INTERNAL;
                                if unused {
                                    f.flags |= fflags::RESULT_UNUSED;
                                }
                                f.num_args = n as u32;
                                f.args = call_args;
                                f.call_line = self.frames.get(fi).map(|x| x.line()).unwrap_or(0);
                                let idx = self.frames.len();
                                self.frames.push(f);
                                if self.delayed_oom.is_some() {
                                    self.handle_delayed_oom();
                                    return None;
                                }
                                if crate::mem::overflow_pending() {
                                    self.memory_overflow();
                                    self.report_oom_now();
                                    return None;
                                }
                                if self.timer.armed() && self.timer.expired() {
                                    self.execution_timeout();
                                    return None;
                                }
                                if crate::builtins::pcntl::interrupt_pending() {
                                    crate::builtins::pcntl::dispatch_interrupt(self);
                                    if self.exception.is_some() || self.exiting || self.bailout {
                                        self.frames.truncate(idx);
                                        return None;
                                    }
                                }
                                if crate::object::dtors_pending() {
                                    self.run_dtors_safe();
                                }
                                if self.frames.len() <= idx {
                                    return None;
                                }
                                call_args = std::mem::take(&mut self.frames[idx].args);
                                self.frames.truncate(idx);
                            }
                            let r = if unused && !nested {
                                drop(r);
                                Zval::Undef
                            } else {
                                r
                            };
                            if call_args
                                .iter()
                                .any(|v| matches!(v, Zval::Arr(_) | Zval::Obj(_) | Zval::Ref(_)))
                            {
                                crate::vm::gc::suppress_roots(|| call_args.clear());
                            } else {
                                call_args.clear();
                            }
                            self.recycle_args(call_args);
                            if self.exception.is_some() || self.exiting || self.bailout {
                                return None;
                            }
                            if nested {
                                return Some(r);
                            }
                            if !unused {
                                self.set(fi, ret, r);
                            }
                            return None;
                        }
                    }
                }
                // strictness is the immediate caller's `declare(strict_types)`.
                // An internal caller (`call_user_func`) has none, so the inner
                // call is weak even when user code above it is strict.
                let strict = self
                    .frames
                    .get(fi)
                    .and_then(|f| f.oa.as_ref())
                    .is_some_and(|o| o.strict_types);
                let args = std::mem::take(&mut call.args);
                let mut f = Frame::with_buffers(func.clone(), None, Vec::new(), Vec::new());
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
                f.args = args.into();
                f.named_extra = call.named.take();
                f.call_line = self.frames.get(fi).map(|x| x.line()).unwrap_or(0);
                if call.is_ctor {
                    // an internal constructor (`ReflectionClass::__construct`)
                    // that throws leaves the object only in the caller's temp
                    f.ctor_this = f.this.clone();
                }
                self.frames.push(f);
                let idx = self.frames.len() - 1;
                // ZPP runs inside the internal frame, so argument errors show it in traces.
                // Coerce in place: a trace only reads the args after ZPP fails,
                // and that path has already replaced them with the coerced ones.
                // Fast ZPP path for standard bundled builtins: skip per-name
                // override/deprecation scans when arity & types already match.
                let fast_ok =
                    if func.flags & acc::FAST_ZPP != 0 && self.frames[idx].named_extra.is_none() {
                        let nparams = func.num_params();
                        let variadic = func.is_variadic();
                        let required = func.required as usize;
                        let n = self.frames[idx].args.len();
                        if n >= required && (variadic || n <= nparams) {
                            let args_ok = (0..n).all(|i| {
                                let arg = &self.frames[idx].args[i];
                                if arg.is_undef() {
                                    return false;
                                }
                                let p = if i < nparams {
                                    &func.params[i]
                                } else {
                                    func.params.last().unwrap()
                                };
                                match &p.ty {
                                    None => true,
                                    Some(t) => !p.by_ref && accepts_plain_value(t, arg),
                                }
                            });
                            let defaults_ok = args_ok
                                && (n..nparams).all(|i| {
                                    matches!(
                                        func.params[i].default,
                                        Some(crate::constexpr::CExpr::Lit(_))
                                    )
                                });
                            if defaults_ok {
                                for i in n..nparams {
                                    if let Some(crate::constexpr::CExpr::Lit(v)) =
                                        &func.params[i].default
                                    {
                                        self.frames[idx].args.push(v.clone());
                                    }
                                }
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                if !fast_ok {
                    // leave `named_extra` on the frame: an argument error's trace
                    // is built inside ZPP and must still see those names
                    let named = self.frames[idx].named_extra.clone();
                    // a deprecation php-src raises above its ZPP (IntlCalendar::set
                    // past 2 args) must come before the arity/type errors
                    if self.bundled_function_semantics(&func) {
                        crate::builtins::pre_zpp_deprecation(
                            self,
                            &func,
                            self.frames[idx].args.len(),
                        );
                    }
                    if self.exception.is_some() || self.bailout {
                        if let Some(o) = self.frames.get(idx).and_then(|f| f.ctor_this.clone()) {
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
                if unsafe { (*self.pending_cell).get() } & crate::mem::PENDING_OVERFLOW != 0 {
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
                if self.exception.is_some() {
                    if let Some(o) = self.frames.get(idx).and_then(|f| f.ctor_this.clone()) {
                        self.release_failed_ctor(&o, fi);
                    }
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
                if unsafe { (*self.pending_cell).get() } & crate::mem::PENDING_DTORS != 0 {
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
                let ctor = self.frames[idx]
                    .this
                    .clone()
                    .filter(|_| self.frames[idx].ctor_this.is_some());
                // only a constructor frame keeps its args alive; an extra clone
                // here would postpone the args' release past `$this`'s
                let ctor_args = if self.frames[idx].ctor_this.is_some() {
                    self.frames[idx].args.to_values()
                } else {
                    ArgumentValues::default()
                };
                // `zend_vm_stack_free_args` runs before `OBJ_RELEASE(call->This)`
                // (zend_vm_def.h:4145-4152), and Frame drops `this` before `args`
                let mut call_args = std::mem::take(&mut self.frames[idx].args);
                if call_args
                    .iter()
                    .any(|v| matches!(v, Zval::Arr(_) | Zval::Obj(_) | Zval::Ref(_)))
                {
                    crate::vm::gc::suppress_roots(|| call_args.clear());
                } else {
                    call_args.clear();
                }
                self.recycle_args(call_args);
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

    /// Zero-frame fast execution for pre-classified tiny pure user functions and
    /// methods (`OpArray::fast_body`): getters, constant returners, setters,
    /// fluent setters, property predicates, array-property accessors, and pure
    /// DTO constructors.
    ///
    /// Executes directly inside `do_call` with zero `Frame` allocation/push/pop
    /// and without exiting the caller's `run_ops` or Tier-11 Hybrid JIT loop.
    /// Any exceptional or slow condition (wrong arity, type coercion/mismatch,
    /// `OpCache` cold miss, lazy/magic/ref property) returns `None` without side
    /// effects so the full `Frame` path runs byte-identically.
    #[allow(clippy::too_many_arguments)]
    fn try_fast_user_call(
        &mut self,
        fi: usize,
        ret: Operand,
        unused: bool,
        nested: bool,
        func: &Rc<Func>,
        oa: &crate::opcode::OpArray,
        call: &mut Call,
        pre_jit: bool,
    ) -> Option<Option<Zval>> {
        use crate::opcode::{FastBody, FastParam, FastSrc, OpCache};
        if call.closure.is_some()
            || call.named.is_some()
            || call.has_named
            || self.exc_handler_call
            || self.error_handler_call
            || self.delayed_oom.is_some()
            || (self.timer.armed() && self.timer.expired())
            || crate::builtins::pcntl::interrupt_pending()
            || func.flags
                & (acc::ABSTRACT
                    | acc::DEPRECATED
                    | acc::NODISCARD
                    | acc::CLOSURE
                    | acc::RETURN_REFERENCE
                    | acc::VARIADIC
                    | acc::HAS_HOOKS)
                != 0
        {
            return None;
        }
        // Preserve Tier-2 scalar int/float property-getter JIT specialization
        // (e.g. `Counter::get(): int` tested in `jit_shared_cache`).
        #[cfg(feature = "jit")]
        if pre_jit
            && self.jit_enabled
            && matches!(oa.fast_body, FastBody::PropGet { .. })
            && let Some(rt) = func.ret_type.as_ref()
            && rt.classes.is_empty()
            && (rt.mask == crate::types::mask::LONG || rt.mask == crate::types::mask::DOUBLE)
        {
            return None;
        }
        #[cfg(not(feature = "jit"))]
        let _ = pre_jit;

        let ret_type_ok = |val: &Zval, is_this: bool| -> bool {
            let Some(t) = func.ret_type.as_ref() else {
                return true;
            };
            if t.is_void() {
                return val.is_null();
            }
            if accepts_plain_value(t, val) {
                return true;
            }
            is_this
                && (t.mask & crate::types::mask::STATIC != 0
                    || t.classes.iter().any(|c| {
                        matches!(
                            c,
                            crate::types::TypeClass::Name(n) if n.eq_ignore_ascii_case(b"self")
                        )
                    }))
        };

        let validate_params = |params: &[FastParam], args: &[Zval]| -> bool {
            let n = args.len();
            if n < func.required as usize || n > params.len() || params.len() != func.params.len() {
                return false;
            }
            for (i, &fp) in params.iter().enumerate() {
                if func.params[i].by_ref {
                    return false;
                }
                if i < n {
                    let a = &args[i];
                    if a.is_undef() || a.is_ref() {
                        return false;
                    }
                    if let Some(t) = &func.params[i].ty
                        && !accepts_plain_value(t, a)
                    {
                        return false;
                    }
                } else {
                    let FastParam::Lit(def_lit) = fp else {
                        return false;
                    };
                    let dv = &oa.literals[def_lit as usize];
                    if let Some(t) = &func.params[i].ty
                        && !accepts_plain_value(t, dv)
                    {
                        return false;
                    }
                }
            }
            true
        };

        #[inline(always)]
        fn resolve_src_ref<'a>(
            oa: &'a crate::opcode::OpArray,
            src: FastSrc,
            params: &[FastParam],
            args: &'a [Zval],
        ) -> &'a Zval {
            match src {
                FastSrc::Param(pi) => {
                    let idx = pi as usize;
                    if idx < args.len() {
                        &args[idx]
                    } else {
                        let FastParam::Lit(def_lit) = params[idx] else {
                            unreachable!()
                        };
                        &oa.literals[def_lit as usize]
                    }
                }
                FastSrc::Lit(li) => &oa.literals[li as usize],
            }
        }

        let read_cached_prop = |o: &ZObj, prop_op: usize| -> Option<Zval> {
            if o.flags() & (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST)
                != 0
            {
                return None;
            }
            match &*oa.op_cache[prop_op].borrow() {
                OpCache::Prop {
                    ce_id,
                    scope_id,
                    slot,
                    ..
                } if o.ce().id == *ce_id && *scope_id == func.scope => {
                    let props = o.props.borrow();
                    let v = &props[*slot];
                    (!v.is_undef()).then(|| v.deref())
                }
                _ => None,
            }
        };

        let val: Zval = match &oa.fast_body {
            FastBody::None => return None,
            FastBody::ConstRet { lit } => {
                if !validate_params(&[], &call.args) {
                    return None;
                }
                if call.is_ctor {
                    if let Some(li) = *lit
                        && !oa.literals[li as usize].is_null()
                    {
                        return None;
                    }
                    Zval::Null
                } else {
                    let v = match *lit {
                        Some(li) => oa.literals[li as usize].clone(),
                        None => Zval::Null,
                    };
                    if !ret_type_ok(&v, false) {
                        return None;
                    }
                    v
                }
            }
            FastBody::ThisRet => {
                if call.is_ctor || !validate_params(&[], &call.args) {
                    return None;
                }
                let o = call.this.as_ref()?;
                let v = Zval::Obj(o.clone());
                if !ret_type_ok(&v, true) {
                    return None;
                }
                v
            }
            FastBody::ParamRet { param } => {
                if call.is_ctor || !validate_params(&[*param], &call.args) {
                    return None;
                }
                let vref = resolve_src_ref(oa, FastSrc::Param(0), &[*param], &call.args);
                if unused
                    && !nested
                    && matches!(vref, Zval::Obj(_) | Zval::Arr(_) | Zval::Resource(_))
                {
                    return None;
                }
                if !ret_type_ok(vref, false) {
                    return None;
                }
                if !call.args.is_empty() {
                    call.args.pop().unwrap()
                } else {
                    vref.clone()
                }
            }
            FastBody::PropGet { prop_op } => {
                if call.is_ctor || !validate_params(&[], &call.args) {
                    return None;
                }
                let o = call.this.as_ref()?;
                let v = read_cached_prop(o, *prop_op)?;
                if !ret_type_ok(&v, false) {
                    return None;
                }
                v
            }
            FastBody::PropNot { prop_op } => {
                if call.is_ctor || !validate_params(&[], &call.args) {
                    return None;
                }
                let o = call.this.as_ref()?;
                let pv = read_cached_prop(o, *prop_op)?;
                let v = Zval::Bool(!super::ops::truthy(&pv));
                if !ret_type_ok(&v, false) {
                    return None;
                }
                v
            }
            FastBody::PropCmpConst {
                prop_op,
                lit,
                invert,
            } => {
                if call.is_ctor || !validate_params(&[], &call.args) {
                    return None;
                }
                let o = call.this.as_ref()?;
                let pv = read_cached_prop(o, *prop_op)?;
                let cv = &oa.literals[*lit as usize];
                let same = match (&pv, cv) {
                    (Zval::Null, Zval::Null) => true,
                    (Zval::Bool(a), Zval::Bool(b)) => a == b,
                    (Zval::Long(a), Zval::Long(b)) => a == b,
                    (Zval::Double(a), Zval::Double(b)) => a == b,
                    (Zval::Str(a), Zval::Str(b)) => a == b,
                    (Zval::Obj(a), Zval::Obj(b)) => ZObj::ptr_eq(a, b),
                    (Zval::Arr(_), Zval::Arr(_)) | (Zval::Resource(_), Zval::Resource(_)) => {
                        return None;
                    }
                    _ => false,
                };
                let v = Zval::Bool(if *invert { !same } else { same });
                if !ret_type_ok(&v, false) {
                    return None;
                }
                v
            }
            FastBody::PropIsSet { prop_op, is_empty } => {
                if call.is_ctor || !validate_params(&[], &call.args) {
                    return None;
                }
                let o = call.this.as_ref()?;
                let pv = read_cached_prop(o, *prop_op)?;
                let r = if *is_empty {
                    !super::ops::truthy(&pv)
                } else {
                    !pv.is_null()
                };
                let v = Zval::Bool(r);
                if !ret_type_ok(&v, false) {
                    return None;
                }
                v
            }
            FastBody::PropDimGet {
                prop_op,
                key,
                is_mode,
                params,
            } => {
                if call.is_ctor || !validate_params(params, &call.args) {
                    return None;
                }
                let o = call.this.as_ref()?;
                if o.flags()
                    & (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST)
                    != 0
                {
                    return None;
                }
                let slot = match &*oa.op_cache[*prop_op].borrow() {
                    OpCache::Prop {
                        ce_id,
                        scope_id,
                        slot,
                        ..
                    } if o.ce().id == *ce_id && *scope_id == func.scope => *slot,
                    _ => return None,
                };
                let key_ref = resolve_src_ref(oa, *key, params, &call.args);
                let val = {
                    let props = o.props.borrow();
                    let Zval::Arr(a) = &props[slot] else {
                        return None;
                    };
                    let hit = match key_ref {
                        Zval::Long(idx) => a.get_int(*idx),
                        Zval::Str(name) => match crate::array::numeric_key(name) {
                            Some(idx) => a.get_int(idx),
                            None => a.get_str(name),
                        },
                        _ => return None,
                    };
                    match hit {
                        Some(v) => v.deref(),
                        None if *is_mode => Zval::Null,
                        None => return None,
                    }
                };
                if !ret_type_ok(&val, false) {
                    return None;
                }
                val
            }
            FastBody::PropDimCoalesce {
                prop_op,
                key,
                default,
                params,
            } => {
                if call.is_ctor || !validate_params(params, &call.args) {
                    return None;
                }
                let o = call.this.as_ref()?;
                if o.flags()
                    & (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST)
                    != 0
                {
                    return None;
                }
                let slot = match &*oa.op_cache[*prop_op].borrow() {
                    OpCache::Prop {
                        ce_id,
                        scope_id,
                        slot,
                        ..
                    } if o.ce().id == *ce_id && *scope_id == func.scope => *slot,
                    _ => return None,
                };
                let key_ref = resolve_src_ref(oa, *key, params, &call.args);
                let found = {
                    let props = o.props.borrow();
                    let Zval::Arr(a) = &props[slot] else {
                        return None;
                    };
                    let hit = match key_ref {
                        Zval::Long(idx) => a.get_int(*idx),
                        Zval::Str(name) => match crate::array::numeric_key(name) {
                            Some(idx) => a.get_int(idx),
                            None => a.get_str(name),
                        },
                        _ => return None,
                    };
                    hit.map(Zval::deref).filter(|v| !v.is_null())
                };
                let val = match found {
                    Some(v) => v,
                    None => resolve_src_ref(oa, *default, params, &call.args).clone(),
                };
                if !ret_type_ok(&val, false) {
                    return None;
                }
                val
            }
            FastBody::PropDimIsSet {
                prop_op,
                key,
                is_empty,
                params,
            } => {
                if call.is_ctor || !validate_params(params, &call.args) {
                    return None;
                }
                let o = call.this.as_ref()?;
                if o.flags()
                    & (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST)
                    != 0
                {
                    return None;
                }
                let slot = match &*oa.op_cache[*prop_op].borrow() {
                    OpCache::Prop {
                        ce_id,
                        scope_id,
                        slot,
                        ..
                    } if o.ce().id == *ce_id && *scope_id == func.scope => *slot,
                    _ => return None,
                };
                let key_ref = resolve_src_ref(oa, *key, params, &call.args);
                let r = {
                    let props = o.props.borrow();
                    let Zval::Arr(a) = &props[slot] else {
                        return None;
                    };
                    let hit = match key_ref {
                        Zval::Long(idx) => a.get_int(*idx),
                        Zval::Str(name) => match crate::array::numeric_key(name) {
                            Some(idx) => a.get_int(idx),
                            None => a.get_str(name),
                        },
                        _ => return None,
                    };
                    match hit {
                        Some(Zval::Ref(rf)) => {
                            let v = rf.get();
                            if *is_empty {
                                !super::ops::truthy(&v)
                            } else {
                                !v.is_null()
                            }
                        }
                        Some(v) => {
                            if *is_empty {
                                !super::ops::truthy(v)
                            } else {
                                !v.is_null()
                            }
                        }
                        None => *is_empty,
                    }
                };
                let val = Zval::Bool(r);
                if !ret_type_ok(&val, false) {
                    return None;
                }
                val
            }
            FastBody::PropAssigns {
                params,
                assigns,
                ret_this,
            } => {
                if (call.is_ctor && *ret_this) || !validate_params(params, &call.args) {
                    return None;
                }
                let o = call.this.as_ref()?;
                if o.flags()
                    & (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST)
                    != 0
                {
                    return None;
                }
                if !call.is_ctor {
                    if *ret_this {
                        if let Some(t) = func.ret_type.as_ref() {
                            let ok = t.mask
                                & (crate::types::mask::OBJECT
                                    | crate::types::mask::MIXED
                                    | crate::types::mask::STATIC)
                                != 0
                                || t.classes.iter().any(|c| {
                                    matches!(
                                        c,
                                        crate::types::TypeClass::Name(n)
                                            if n.eq_ignore_ascii_case(b"self")
                                                || o.ce().lcname.eq_ignore_ascii_case(n)
                                    )
                                });
                            if !ok {
                                return None;
                            }
                        }
                    } else if let Some(t) = func.ret_type.as_ref()
                        && !t.is_void()
                        && !accepts_plain_value(t, &Zval::Null)
                    {
                        return None;
                    }
                }
                // Validate every target property slot & type BEFORE any mutation.
                let mut resolved = smallvec::SmallVec::<[(usize, bool); 6]>::new();
                {
                    let props = o.props.borrow();
                    let sf = o.slot_flags.borrow();
                    for &(prop_op, src) in assigns.iter() {
                        let vref = resolve_src_ref(oa, src, params, &call.args);
                        match &*oa.op_cache[prop_op].borrow() {
                            OpCache::Prop {
                                ce_id,
                                scope_id,
                                slot,
                                info,
                                write_ok,
                            } if o.ce().id == *ce_id && *scope_id == func.scope => {
                                let slot = *slot;
                                let is_ro = info.is_readonly();
                                let allowed = *write_ok
                                    || (call.is_ctor
                                        && is_ro
                                        && func.scope == Some(info.ce)
                                        && props[slot].is_undef()
                                        && sf[slot] & crate::object::SLOT_RO_INIT == 0
                                        && !resolved.iter().any(|&(s, _)| s == slot));
                                if !allowed {
                                    return None;
                                }
                                if let Some(t) = &info.ty
                                    && !accepts_plain_value(t, vref)
                                {
                                    return None;
                                }
                                let cur = &props[slot];
                                if matches!(cur, Zval::Ref(_)) {
                                    return None;
                                }
                                // If overwriting `cur` could release the last reference to an object/array/resource
                                // and invoke `__destruct()`, keep the callee frame on the stack for exact traces.
                                let may_dtor = match cur {
                                    Zval::Obj(old_o) => old_o.refcount() <= 1,
                                    Zval::Arr(a) => !a.is_empty() && Rc::strong_count(a) <= 1,
                                    Zval::Resource(_) => true,
                                    _ => false,
                                };
                                if may_dtor {
                                    return None;
                                }
                                if cur.is_undef()
                                    && o.ce().magic.set.is_some()
                                    && sf[slot] & crate::object::SLOT_UNSET != 0
                                {
                                    return None;
                                }
                                resolved.push((slot, is_ro));
                            }
                            _ => return None,
                        }
                    }
                }
                // Count parameter uses so single-use params move zero-clone!
                let mut param_uses = [0u8; 6];
                for &(_, src) in assigns.iter() {
                    if let FastSrc::Param(pi) = src {
                        param_uses[pi as usize] += 1;
                    }
                }
                // If any passed argument is unused by `assigns` and could run a dtor on drop,
                // keep the normal callee frame on the stack for exact backtraces.
                for (i, a) in call.args.iter().enumerate() {
                    if param_uses[i] == 0
                        && matches!(a, Zval::Obj(_) | Zval::Arr(_) | Zval::Resource(_))
                    {
                        return None;
                    }
                }
                let mut old_vals = smallvec::SmallVec::<[Zval; 6]>::new();
                {
                    let mut props = o.props.borrow_mut();
                    let mut sf = o.slot_flags.borrow_mut();
                    let clear = crate::object::SLOT_UNSET | crate::object::SLOT_REINIT;
                    for (&(_, src), &(slot, is_ro)) in assigns.iter().zip(resolved.iter()) {
                        let val = match src {
                            FastSrc::Param(pi) => {
                                let idx = pi as usize;
                                if idx < call.args.len() {
                                    if param_uses[idx] == 1 {
                                        std::mem::replace(&mut call.args[idx], Zval::Undef)
                                    } else {
                                        call.args[idx].clone()
                                    }
                                } else {
                                    let FastParam::Lit(def_lit) = params[idx] else {
                                        unreachable!()
                                    };
                                    oa.literals[def_lit as usize].clone()
                                }
                            }
                            FastSrc::Lit(li) => oa.literals[li as usize].clone(),
                        };
                        if is_ro {
                            sf[slot] |= crate::object::SLOT_RO_INIT;
                        }
                        if sf[slot] & clear != 0 {
                            sf[slot] &= !clear;
                        }
                        old_vals.push(std::mem::replace(&mut props[slot], val));
                    }
                }
                drop(old_vals);
                if *ret_this {
                    Zval::Obj(call.this.take().unwrap())
                } else {
                    Zval::Null
                }
            }
        };

        // Drop unused return value before releasing `$this` and arguments.
        let val = if unused && !nested {
            drop(val);
            Zval::Undef
        } else {
            val
        };
        call.this = None;
        let mut args = std::mem::take(&mut call.args);
        args.clear();
        self.recycle_args(args);
        if unsafe { (*self.pending_cell).get() } & crate::mem::PENDING_DTORS != 0 {
            self.run_dtors_safe();
        }
        if self.exception.is_some() || self.exiting || self.bailout {
            return Some(None);
        }
        if nested {
            return Some(Some(val));
        }
        if call.is_ctor {
            return Some(None);
        }
        if !unused {
            self.set(fi, ret, val);
        }
        Some(None)
    }

    /// `zend_verify_constructor`'s promoted-parameter assignments for an
    /// internal constructor (whose body lives in Rust, so it never ran the
    /// compiled `$this->prop = $param` sequence).
    fn assign_promoted_params(&mut self, o: &ZObj, f: &Rc<Func>, args: &[Zval]) {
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

    fn run_dtors_safe(&mut self) {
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
        func: &Rc<Func>,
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

    pub(crate) fn bundled_function_semantics(&self, func: &Func) -> bool {
        if matches!(func.body, FuncBody::Native(_)) {
            return false;
        }
        if !self.extensions.has_custom_classes() && func.scope.is_some() {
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
        func: &Rc<Func>,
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
        // a stub `= UNKNOWN` default carries no arginfo `default_value`, so the
        // native ZPP's own ZEND_PARSE_PARAMETERS_START owns the arity
        let (min_args, max_args) = if bundled {
            crate::builtins::zpp_arity(func, n).unwrap_or((required, nparams))
        } else {
            (required, nparams)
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
        for i in n..(if own_zpp { n } else { nparams }) {
            let p = &func.params[i];
            match &p.default {
                // the `= UNKNOWN` cvalue sentinel is not a real default:
                // the arg stays absent and the body reads it as not passed
                // (array_keys' $filter_value, mt_rand()). Later positional
                // params must not be filled either — a pushed default would
                // shift the vec and turn has_arg(args, i) true for the
                // sentinel slot.
                Some(d) if matches!(d, crate::constexpr::CExpr::Const { name, .. } if name.as_bytes() == b"UNKNOWN") =>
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
        for i in 0..n.min(nparams) {
            if !self.frames[idx].args.is_defined(i) {
                let p = &func.params[i];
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
            if own_zpp {
                continue;
            }
            // ZPP's NUL check runs after the coercion, before the native body
            if bundled && crate::builtins::zpp_path_arg(func, i + 1) {
                if let Zval::Str(s) = self.frames[idx].args.deref_value(i).unwrap() {
                    if s.as_bytes().contains(&0) {
                        self.arg_value_error(i + 1, "must not contain any null bytes");
                        return false;
                    }
                }
            }
            // per-arg ZPP overrides (strtr's frameless forms, the raw-"zz"
            // hash_equals): the native side declares them, vm only applies
            let over = if bundled {
                crate::builtins::zpp_arg_override(func, i + 1, n)
            } else {
                None
            };
            let t = match (&over, &p.ty) {
                (Some(o), _) => o,
                (None, Some(d)) => d,
                (None, None) => continue,
            };
            // already the declared type: skip the coercion/error scaffolding
            if over.is_none() && t.accepts_scalar(self.frames[idx].args.value_type(i).unwrap()) {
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
                    if let Zval::Ref(reference) = &v {
                        if !matches!(nv, Zval::Ref(_)) {
                            let replacement = Self::recv_replacement(&reference.borrow(), nv);
                            if let Some(replacement) = replacement {
                                reference.set(replacement);
                            }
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
                    let old = self.frames[idx].args.replace(i, nv).unwrap().into_value();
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

    pub(crate) fn op_recv(&mut self, fi: usize, op: &Op) {
        let Operand::Const(li) = op.op1 else { return };
        let frame = &self.frames[fi];
        let argno = match &frame.oa.as_ref().unwrap().literals[li as usize] {
            Zval::Long(l) => *l as usize,
            _ => return,
        };
        let i = argno - 1;
        let num_args = frame.num_args as usize;
        if op.code != Opcode::RecvVariadic && i < num_args {
            let value = &frame.slots[i];
            if !value.is_undef()
                && frame.func.params[i]
                    .ty
                    .as_ref()
                    .is_none_or(|ty| accepts_plain_value(ty, value))
            {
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
                            let oa = self.frames[fi].oa.clone().unwrap();
                            let e = oa.cexprs[(op.ext - 1) as usize].clone();
                            let scope = self.frames[fi].scope.clone();
                            let called = self.frames[fi].called_scope.clone();
                            let Some(v) = self.eval_const_expr(&e, scope.as_ref(), called.as_ref())
                            else {
                                return;
                            };
                            v
                        }
                    };
                    self.frames[fi].slots[i] = v;
                    if !matches!(op.op2, Operand::Const(_)) {
                        if let Some(t) = func.params[i].ty.clone() {
                            self.verify_recv(fi, &func, i, &t, false);
                        }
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
                let named = self.frames[fi].named_extra.clone();
                let mut arr = ZArray::new();
                let p = func.params[i].clone();
                for (k, v) in extra.into_iter().enumerate() {
                    let v = match &p.ty {
                        Some(t) if !p.by_ref => {
                            let t = t.clone();
                            match self.coerce_user_arg(fi, &func, i + k, &t, v, strict_caller) {
                                Some(v) => v,
                                None => return,
                            }
                        }
                        _ => v,
                    };
                    arr.push(v);
                }
                if let Some(named) = named {
                    for (k, v) in named.iter() {
                        let v = match &p.ty {
                            Some(t) if !p.by_ref => {
                                let t = t.clone();
                                match self.coerce_user_arg(
                                    fi,
                                    &func,
                                    i,
                                    &t,
                                    v.clone(),
                                    strict_caller,
                                ) {
                                    Some(v) => v,
                                    None => return,
                                }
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
        func: &Rc<Func>,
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
        if self.frames[fi].flags & fflags::MAIN != 0 {
            self.main_finished = true;
            self.nested_ret = v;
            return;
        }
        let flags = self.frames[fi].flags;
        let ret = self.frames[fi].ret_op;
        if ret.is_unused() && flags & (fflags::NESTED | fflags::CTOR | fflags::GENERATOR) == 0 {
            // ZEND_RETURN drops an unused return value before leaving the
            // frame (zend_vm_def.h:4524), so a destructor it triggers still
            // sees this call on the backtrace.
            drop(v);
            if unsafe { (*self.pending_cell).get() } & crate::mem::PENDING_DTORS != 0 {
                self.run_dtors_safe();
            }
            if let Some(f) = self.frames.pop() {
                self.recycle_frame(f);
            }
            // popping the frame frees its locals, which may queue destructors
            if unsafe { (*self.pending_cell).get() } & crate::mem::PENDING_DTORS != 0 {
                self.run_dtors_safe();
            }
            return;
        }
        let f = self.frames.pop().unwrap();
        if f.flags & fflags::GENERATOR != 0 {
            self.generator_returned(f, v);
            return;
        }
        self.recycle_frame(f);
        if flags & fflags::NESTED != 0 {
            self.nested_ret = v;
        } else if flags & fflags::CTOR == 0 {
            if let Some(caller) = self.frames.last_mut() {
                match ret {
                    Operand::Tmp(i) | Operand::Cv(i) => caller.slots[i as usize] = v,
                    _ => {}
                }
            }
        }
        if unsafe { (*self.pending_cell).get() } & crate::mem::PENDING_DTORS != 0 {
            self.run_dtors_safe();
        }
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
        if accepts_plain_value(t, &raw) {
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
        for (i, v) in args.into_iter().enumerate() {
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
        if let Some(n) = self.frames.last().and_then(|f| f.named_extra.as_deref()) {
            for (k, v) in n.iter() {
                a.set(k.clone(), v.deref());
            }
        }
        a
    }

    /// Call a method function on an object (destructors, magic methods).
    pub fn call_method_func(&mut self, o: ZObj, f: Rc<Func>, args: Vec<Zval>) -> Option<Zval> {
        self.call_method_func_args(o, f, args)
    }

    pub(crate) fn call_method_func_values(
        &mut self,
        o: ZObj,
        f: Rc<Func>,
        args: ArgumentValues,
    ) -> Option<Zval> {
        self.call_method_func_args(o, f, args)
    }

    fn call_method_func_args(
        &mut self,
        o: ZObj,
        f: Rc<Func>,
        args: impl IntoIterator<Item = Zval>,
    ) -> Option<Zval> {
        let mut call = Call::new(f.clone());
        call.called_scope = Some(o.ce().clone());
        if !f.is_static() || crate::builtins::ffi::wants_this(&f) {
            call.this = Some(o);
        }
        self.invoke_call_args(call, args)
    }

    /// `call_method_func` when the argument list has string keys.
    pub fn call_method_func_named(&mut self, o: ZObj, f: Rc<Func>, args: &ZArray) -> Option<Zval> {
        let mut call = Call::new(f.clone());
        call.called_scope = Some(o.ce().clone());
        if !f.is_static() || crate::builtins::ffi::wants_this(&f) {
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
                        self.obj_method_callable(&ce, &m, scope.as_ref(), &o, suppress, fi)
                    }
                    Zval::Str(c) => {
                        let Some(ce) = self.callable_class_at(&c, suppress, fi) else {
                            return false;
                        };
                        match find_double_colon(&m) {
                            Some(p) => {
                                let cname = ZStr::from_slice(&m[..p]);
                                if !suppress {
                                    self.error(
                                        crate::vm::E::DEPRECATED,
                                        format!(
                                            "Callables of the form [\"{}\", \"{}\"] are deprecated",
                                            ce.name.c_str(),
                                            m.to_string_lossy()
                                        ),
                                    );
                                }
                                // the member names its own class, relative to
                                // the first member (`ce_org` in Zend)
                                match self.callable_class_in(&cname, true, Some(ce.clone()), fi) {
                                    Some(parent) => self.method_callable(
                                        &parent,
                                        &m[p + 2..],
                                        scope.as_ref(),
                                        None,
                                    ),
                                    None => false,
                                }
                            }
                            None => self.method_callable(&ce, &m, scope.as_ref(), None),
                        }
                    }
                    _ => false,
                }
            }
            Zval::Obj(o) => o.ce().lcname.as_bytes() == b"closure" || o.ce().magic.invoke.is_some(),
            Zval::Ref(r) => {
                let v = r.get();
                self.is_callable_at(&v, None, fi, suppress)
            }
            _ => false,
        }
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
        let rel = matches!(
            name.as_bytes().to_ascii_lowercase().as_slice(),
            b"self" | b"parent" | b"static"
        );
        if !rel {
            return;
        }
        if let Some(cs) = self.frames[fi].called_scope.clone()
            && cs.instance_of(lookup)
        {
            call.called_scope = Some(cs);
        }
    }

    /// `zend_is_callable_check_class` for a class-name string: "self",
    /// "parent" and "static" resolve against the calling scope (deprecated).
    pub(crate) fn callable_class(&mut self, name: &ZStr) -> Option<Rc<ClassEntry>> {
        self.callable_class_ex(name, false)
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
        suppress: bool,
        fi: usize,
    ) -> bool {
        let Some(p) = find_double_colon(m) else {
            return self.method_callable(ce, m, scope, Some(o));
        };
        let cname = ZStr::from_slice(&m[..p]);
        let mname = &m[p + 2..];
        if !suppress {
            self.error(
                crate::vm::E::DEPRECATED,
                format!(
                    "Callables of the form [\"{}\", \"{}\"] are deprecated",
                    ce.name.c_str(),
                    String::from_utf8_lossy(m)
                ),
            );
        }
        let Some(parent) = self.callable_class_in(&cname, true, Some(ce.clone()), fi) else {
            return false;
        };
        if !o.ce().instance_of(&parent) {
            return false;
        }
        self.method_callable(&parent, mname, scope, Some(o))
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
                        || crate::builtins::spl_iterators::forward(self, o, m).is_some()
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
