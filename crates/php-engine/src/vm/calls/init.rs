//! Resolve class operands and initialize pending function, method and constructor calls.

use std::rc::Rc;

use crate::class::{ClassEntry, ClassId};
use crate::func::{Func, FuncBody, FuncRef, acc};
use crate::object::ZObj;
use crate::opcode::{METHOD_NAME_LOWERCASE, Op, Opcode, Operand, fetch_class};
use crate::vm::calls_fast::{ConstructorArgs, plain_arguments, positional_slots};
use crate::vm::objects::MethodLookup;
use crate::vm::{self, Call, Frame, Vm, fflags};
use crate::zval::{ZStr, Zval};

impl Frame {
    /// A relative site can be shared by traits or rebound closures. Key
    /// visibility by lexical scope and dispatch by the late-bound class.
    /// Only cache self:: when lookup and forwarding select the same class.
    #[inline]
    pub(crate) fn cached_static_method(&self, op: &Op) -> Option<(ClassId, u32, vm::FrameFunc)> {
        let cache = &self.oa()?.static_method_cache;
        let (id, index) = if op.op1.is_unused() {
            let id = self.called_scope()?;
            (id, cache.get_scoped(op.jmp, id, Some(self.scope()?))?)
        } else {
            cache.get_named(op.jmp)?
        };
        crate::class::query_class_by_id(id, |ce| {
            Some((
                id,
                ce.flags,
                vm::FrameFunc::borrowed(ce.methods.get_index(index)?.1),
            ))
        })?
    }

    fn cache_static_method(&self, op: &Op, ce: &ClassEntry, name: &[u8], func: &FuncRef) {
        let scope = if op.op1.is_unused() {
            let (Some(scope), Some(called)) = (self.scope(), self.called_scope()) else {
                return;
            };
            if called != ce.id {
                return;
            }
            Some(scope)
        } else if func.flags & acc::PUBLIC != 0 {
            None
        } else {
            return;
        };
        // Visibility resolution can select an ancestor's private method
        // instead of the method occupying this class's table entry.
        let mut buffer = [0; 64];
        let lc = vm::lowercase_lookup_name(name, &mut buffer);
        if let Some((index, _, method)) = ce.methods.get_full(lc.as_ref())
            && FuncRef::ptr_eq(method, func)
            && let Some(oa) = self.oa()
        {
            oa.static_method_cache
                .insert_scoped(op.jmp, ce.id, scope, index);
        }
    }
}

enum DirectConstructor<'a> {
    Initialized,
    Frame(&'a vm::OpArrayRef),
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

impl Vm<'_> {
    #[inline(always)]
    pub(crate) fn push_call(&mut self, fi: usize, call: Call) {
        self.push_call_with(fi, || call);
    }

    #[inline(always)]
    fn push_call_with(&mut self, fi: usize, init: impl FnOnce() -> Call) {
        let state: &mut vm::VmState = self;
        state.frames[fi]
            .calls
            .push_pooled_with(&mut state.frame_pool.calls, init);
    }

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
                fetch_class::SELF => match self.frames[fi].scope_entry() {
                    Some(s) => Some(s),
                    None => {
                        self.plain_error("Cannot access \"self\" when no class scope is active");
                        None
                    }
                },
                fetch_class::PARENT => match self.frames[fi].scope_entry() {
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
                _ => match self.frames[fi].called_scope_entry() {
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
        if let Some(f) = self.frames[fi].oa().and_then(|oa| oa.cached_function(opi)) {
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
                if let Some(oa) = self.frames[fi].oa() {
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
            && let Some(oa) = frame.oa()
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
                && let Some(oa) = self.frames[fi].oa()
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
        let oa = frame.oa().unwrap();
        let caller_scope = frame.scope();
        if let Some(index) = oa.method_cache.get_scoped(cache_slot, ce.id, caller_scope)
            && let Some((_, function)) = ce.methods.get_index(index)
        {
            // A cache hit keeps the original receiver. Build the pending
            // call in its final slot, after any call-buffer growth.
            let func = function.clone();
            self.push_call_with(fi, || {
                let mut call = Call::new(func);
                call.implicit_this = op.op1.is_unused();
                call.called_scope = Some(o.ce().id);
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

    fn instance_call(f: FuncRef, o: &ZObj, wants_this: bool) -> Call {
        let mut c = Call::new(f);
        if wants_this {
            c.this = Some(o.clone());
        }
        c.called_scope = Some(o.ce().id);
        c
    }

    pub(super) fn method_wants_this(f: &FuncRef) -> bool {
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
        let ce = o.ce();
        // FFI resolves C symbols before its builtin methods (for example, memset).
        #[cfg(not(target_os = "wasi"))]
        if ce.lcname.as_bytes() == b"ffi"
            && let Some(function) =
                crate::builtins::ffi::declared_method(o, &ZStr::from_slice(name))
        {
            let mut call = Call::new(function);
            call.this = Some(o.clone());
            call.called_scope = Some(ce.id);
            return Some(call);
        }
        match self.find_instance_method_in_frame(ce, name, fi, cache_info) {
            MethodLookup::Found(f) => {
                // XMLReader::open()/XML() get a non-static override
                // (`xmlreader_get_method`), so `$reader->open()` reloads in place
                let wants_this = Self::method_wants_this(&f);
                #[cfg(feature = "ext-libxml")]
                let wants_this = wants_this || crate::builtins::xmlreader::wants_this(&f);
                Some(Self::instance_call(f, o, wants_this))
            }
            MethodLookup::Magic(f) => {
                let mut c = Call::new(f);
                c.this = Some(o.clone());
                c.called_scope = Some(ce.id);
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
                    c.called_scope = Some(ce.id);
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
                    c.called_scope = Some(inner.ce().id);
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
                    vm::errors::func_display_name(&f)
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
        let lc = vm::lowercase_lookup_name(name, &mut buffer);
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
                            vm::errors::func_display_name(&f)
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
            c.called_scope = Some(ce.id);
        } else {
            match receiver(self) {
                Some(t) if t.ce().instance_of(ce) => {
                    c.called_scope = Some(t.ce().id);
                    c.this = Some(t);
                }
                _ => {
                    self.plain_error(format!(
                        "Non-static method {}() cannot be called statically",
                        vm::errors::func_display_name(&f)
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
            c.called_scope = Some(t.ce().id);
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
            c.called_scope = Some(ce.id);
            c.magic_name = Some(Self::trampoline_name(name));
            return Some(c);
        }
        None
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
            && let Some((id, _, func)) = self.frames[fi].cached_static_method(op)
        {
            self.push_call_with(fi, || Call {
                called_scope: Some(id),
                ..Call::new(func.to_func_ref())
            });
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
                        c.called_scope = Some(t.ce().id);
                        c.this = Some(t.clone());
                    } else {
                        c.called_scope = Some(ce.id);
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
            if let Some(cs) = self.frames[fi].called_scope()
                && crate::class::query_class_by_id(cs, |class| class.instance_of(&ce))
                    .unwrap_or(false)
            {
                c.called_scope = Some(cs);
            }
        } else if c.func.is_static()
            && matches!(op.op1, Operand::Unused)
            && kind == fetch_class::STATIC
        {
            c.called_scope = Some(ce.id);
        }
        self.push_call(fi, c);
    }

    /// `INIT_PARENT_PROPERTY_HOOK_CALL`: `parent::$prop::get()/set()` in a
    /// property hook. The parent's hook runs, or - when the parent has none -
    /// its backing slot is read/written directly.
    fn init_parent_hook_call(&mut self, fi: usize, op: &Op) {
        let is_set = op.ext & 1 != 0;
        let scope = self.frames[fi].func.scope;
        let Some(parent) = scope
            .and_then(|s| crate::class::query_class_by_id(s, |ce| ce.parent.clone()).flatten())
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
        c.called_scope = Some(parent.id);
        self.push_call(fi, c);
    }

    /// Check the argument slots after allocation and class initialization.
    /// If either scheduled work, resume at the normal NEW event boundary
    /// with the object and the pending constructor already installed.
    fn direct_constructor<'a>(
        &self,
        fi: usize,
        cursor: &vm::execute::DispatchCursor<'_>,
        ctor: &'a FuncRef,
        receiver: &ZObj,
        len: u32,
    ) -> Option<DirectConstructor<'a>> {
        // Internal constructors always need their parameter parser.
        let FuncBody::User(oa) = &ctor.body else {
            return None;
        };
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
            && let Some(oa) = self.frames[fi].oa()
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
                vm::objects::check_protected(&crate::class::class_by_id(s), scope.as_ref())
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
                vm::objects::visibility_str(ctor.flags),
                vm::errors::func_display_name(ctor)
            ));
        }
        ok
    }

    /// The receiver is already visible in the NEW result. Defer the first
    /// reservation until SEND so nested arguments can use the whole VM stack.
    #[inline]
    fn push_constructor(&mut self, fi: usize, receiver: ZObj) {
        self.push_call_with(fi, || {
            let ce = receiver.ce();
            let ctor = ce.magic.ctor.as_ref().unwrap().clone();
            Call {
                called_scope: Some(ce.id),
                this: Some(receiver),
                is_ctor: true,
                ..Call::new(ctor)
            }
        });
    }

    /// Non-adjacent NEW sites must publish the receiver before running any
    /// argument expression. Leave visibility, autoload and native allocation
    /// to op_new. No guard can fail after allocating the object.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn begin_cached_constructor(&mut self, fi: usize, ip: usize) -> bool {
        let frame = &self.frames[fi];
        let Some(oa) = frame.oa() else { return false };
        let op = &oa.ops[ip];
        let Operand::Tmp(dst) = op.result else {
            return false;
        };
        if !matches!(op.op1, Operand::Const(_))
            || !frame.slots[dst as usize].is_undef()
            || self.exception.is_some()
        {
            return false;
        }
        let Some(ce) = oa.cached_class(ip) else {
            return false;
        };
        if !ce.plain_instantiation
            || !ce.defaults_ready.get()
            || !ce.statics_ready.get()
            || !ce
                .magic
                .ctor
                .as_ref()
                .is_some_and(|ctor| ctor.visibility() == acc::PUBLIC && ctor.is_user())
        {
            return false;
        }
        self.frames[fi].ip = ip as u32 + 1;
        let receiver = ZObj::from_defaults_owned(ce);
        if self.exception.is_none() {
            self.frames[fi].slots[dst as usize] = Zval::Obj(receiver.clone());
            self.push_constructor(fi, receiver);
        }
        true
    }

    /// A prepared positional call has already evaluated its arguments in
    /// SEND order. Share the VM's property and parameter guards with the JIT.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn init_prepared_constructor(
        &self,
        fi: usize,
        call: &Call,
        body: &vm::OpArrayRef,
    ) -> bool {
        call.args.len() == call.func.params.len()
            && body.ops.len() <= 3 * call.args.len() + 1
            && call.this.as_ref().is_some_and(|receiver| {
                self.init_constructor_properties(
                    fi,
                    &call.func,
                    body,
                    receiver,
                    ConstructorArgs::Prepared(&call.args),
                )
                .is_some()
            })
    }

    pub(crate) fn op_new(&mut self, fi: usize, cursor: &mut vm::execute::DispatchCursor<'_>) {
        let op = cursor.op;
        let ip = cursor.ip;
        let ce = if matches!(op.op1, Operand::Const(_))
            && let Some(ce) = self.frames[fi].oa().unwrap().cached_class(ip)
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
                // Only literal class names have a precomputed span. After
                // resolving a relative or dynamic class the same positional
                // proof applies to its live constructor.
                let len = if matches!(op.op1, Operand::Const(_)) {
                    op.class_call_span()
                } else {
                    crate::opcode::adjacent_call_end(cursor.ops, ip)
                        .map_or(0, |end| (end - ip) as u32)
                };
                if let Some(plan) = self.direct_constructor(fi, cursor, ctor, &o, len) {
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
                    let slots = positional_slots(&self.frames[fi], sends, oa.num_slots as usize);
                    let scope = ctor.scope;
                    let id = o.ce().id;
                    self.frames.push_with(|| {
                        let mut frame =
                            Frame::new_borrowed(o.ce().magic.ctor.as_ref().unwrap(), slots, scope);
                        frame.num_args = len - 1;
                        if frame.num_args != 0 {
                            frame.ip = frame.func.as_func_ref().positional_entry(frame.num_args);
                        }
                        frame.this = Some(o);
                        frame.set_called_scope(Some(id));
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
                self.push_constructor(fi, o);
            }
        }
    }
}
