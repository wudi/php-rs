//! Validate PHP callables and resolve their target, receiver and scope.

use std::rc::Rc;

use crate::array::ZArray;
use crate::class::ClassEntry;
use crate::func::{FuncRef, acc};
use crate::object::ZObj;
use crate::opcode::Op;
use crate::vm::objects::MethodLookup;
use crate::vm::{self, Call, Vm};
use crate::zval::{ZStr, Zval};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CallableCheck {
    Quiet,
    Warn,
    NativeMethod,
}

impl Vm<'_> {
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
                        c.called_scope = Some(o.ce().id);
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
                None => vm::errors::func_display_name(&c.func),
            };
            self.plain_error(format!(
                "Non-static method {shown}() cannot be called statically"
            ));
            return None;
        }
        Some(c)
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
    pub(super) fn plain_method_target(&self, array: &ZArray) -> Option<FuncRef> {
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
                let lower = vm::lowercase_lookup_name(bytes, &mut buffer);
                ce.methods.get(lower.as_ref())
            })??;
            // CHANGED can select a different private method in the caller.
            // The pending builtin's caller is still the top frame here.
            (method.flags & (acc::ABSTRACT | acc::CHANGED) == 0
                && (method.flags & acc::PUBLIC != 0
                    || (!self.main_finished
                        && method.scope.is_some()
                        && method.scope == self.frames.last().and_then(|f| f.scope()))))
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
        if let Some(cs) = self.frames[fi].called_scope()
            && crate::class::query_class_by_id(cs, |class| class.instance_of(lookup))
                .unwrap_or(false)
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
            _ => self.frames[fi].called_scope_entry().or(Some(scope)),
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
        let lc = vm::lowercase_lookup_name(m, &mut buffer);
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
