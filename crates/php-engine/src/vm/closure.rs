//! Closures (`closures.c`) and static/global/lexical variable binding.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::fmt;
use std::ops::Deref;
use std::rc::Rc;

use super::{Call, Frame, Vm};
use crate::class::ClassEntry;
use crate::compile::expr::{BIND_IMPLICIT, BIND_REF};
use crate::compile::stmt::{
    STATIC_ASSIGN_INIT, STATIC_BIND_IMPLICIT, STATIC_BIND_REF, STATIC_IDX_MASK, STATIC_INIT_OR_JMP,
};
use crate::func::{Func, FuncBody, FuncRef, ParamInfo, acc};
use crate::heap_allocation::FixedHeader;
use crate::kernel::rc::KernelRc;
use crate::object::{Extra, ZObj};
use crate::opcode::{Op, Operand};
use crate::types::{TypeDecl, mask};
use crate::value_buffer::ValueBuffer;
use crate::zval::{ZStr, Zval};

// Keep the old Rc request while charging the slot buffer independently.
const STATICS_REQUEST: usize = size_of::<RefCell<Vec<Zval>>>() + 2 * size_of::<usize>();

struct StaticVariables {
    values: RefCell<ValueBuffer>,
    _allocation: FixedHeader<STATICS_REQUEST>,
}

/// Static variable storage: `op_array.static_variables_ptr`. A real closure
/// duplicates the function's table; a fake closure shares it with the
/// function it was made from (create_closure_ex).
#[derive(Clone)]
pub struct Statics(KernelRc<StaticVariables>);

impl Statics {
    fn new(values: ValueBuffer) -> Self {
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        Self(KernelRc::new(StaticVariables {
            values: RefCell::new(values),
            _allocation: allocation,
        }))
    }

    pub(crate) fn duplicate(&self) -> Self {
        let source = self.borrow();
        // A static slot can be the only owner of the reference created by
        // BIND_STATIC. PHP copies its value when duplicating the table.
        let values = crate::args::ArgumentValues::from_exact_iter(
            source.iter().map(crate::builtins::array::dup_value),
        );
        Self::new(ValueBuffer::from_values(values))
    }

    pub(crate) fn identity(&self) -> usize {
        KernelRc::as_ptr(&self.0) as usize
    }
}

impl Default for Statics {
    fn default() -> Self {
        Self::new(ValueBuffer::new())
    }
}

impl fmt::Debug for Statics {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0.values, formatter)
    }
}

impl Deref for Statics {
    type Target = RefCell<ValueBuffer>;

    fn deref(&self) -> &Self::Target {
        &self.0.values
    }
}

pub struct ClosureData {
    pub func: FuncRef,
    pub this: Option<ZObj>,
    pub scope: Option<Rc<ClassEntry>>,
    pub called_scope: Option<Rc<ClassEntry>>,
    /// use() variables and static variables of this closure object
    pub statics: Statics,
    /// created from a callable (first-class callable syntax / fromCallable)
    pub fake: bool,
    /// for `__call` trampolines: the method name
    pub magic_name: Option<ZStr>,
    /// `Closure::fromCallable` of a magic method: the wrapper cannot forward
    /// a named argument (`closure_call_magic` passes no named_params)
    pub extra_named: bool,
}

const CLOSURE_REQUEST: usize = 64;

pub struct ClosurePayload {
    data: ClosureData,
    _allocation: FixedHeader<CLOSURE_REQUEST>,
}

/// Slab-backed handle for `Extra::Closure` (8 bytes, zero OS malloc/free).
#[repr(transparent)]
pub struct ClosureHandle(KernelRc<ClosurePayload>);

impl Deref for ClosureHandle {
    type Target = ClosureData;

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        &self.0.data
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<Statics>() == size_of::<usize>());
    assert!(size_of::<ClosureData>() == CLOSURE_REQUEST);
    assert!(size_of::<ClosureHandle>() == size_of::<usize>());
};

impl ClosurePayload {
    pub(crate) fn boxed(data: ClosureData) -> ClosureHandle {
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        ClosureHandle(KernelRc::new(Self {
            data,
            _allocation: allocation,
        }))
    }
}

impl Deref for ClosurePayload {
    type Target = ClosureData;

    fn deref(&self) -> &ClosureData {
        &self.data
    }
}

/// The line a closure was defined on, which a `use ($undefined)` warning
/// reports (`compile_closure_binding` keeps the closure's line).
pub fn closure_lexical_line(c: &ZObj) -> u32 {
    Vm::closure_data(c, |d| d.func.line_start).unwrap_or(0)
}

impl Vm<'_> {
    #[inline]
    pub fn closure_ce(&mut self) -> Rc<ClassEntry> {
        if let Some(ce) = &self.closure_ce_cache {
            return ce.clone();
        }
        self.cache_closure_ce()
    }

    #[cold]
    fn cache_closure_ce(&mut self) -> Rc<ClassEntry> {
        let ce = self.find_class_noload(b"closure").expect("Closure class");
        self.closure_ce_cache = Some(ce.clone());
        ce
    }

    pub fn closure_data<R>(o: &ZObj, f: impl FnOnce(&ClosureData) -> R) -> Option<R> {
        match &*o.extra.borrow() {
            Extra::Closure(c) => Some(f(c)),
            _ => None,
        }
    }

    #[cfg(feature = "ext-parallel")]
    pub(crate) fn complete_transferred_closure(
        object: &ZObj,
        bound: Option<ZObj>,
        values: Vec<Zval>,
    ) {
        let mut extra = object.extra.borrow_mut();
        let Extra::Closure(closure) = &mut *extra else {
            unreachable!("transfer allocated a Closure shell");
        };
        let closure = KernelRc::get_mut(&mut closure.0).expect("unique closure payload");
        closure.data.this = bound;
        let mut statics = closure.data.statics.borrow_mut();
        for value in values {
            statics.push(value);
        }
    }

    pub fn new_closure(&mut self, data: ClosureData) -> ZObj {
        // `create_closure_ex` copies the function and sets CLOSURE on the
        // copy, so every Closure object's body carries it. Skip the clone when
        // the caller already prepared the flags on a fresh FuncRef.
        let need_closure = data.func.flags & acc::CLOSURE == 0;
        let need_fake = data.fake && data.func.flags & acc::FAKE_CLOSURE == 0;
        let data = if need_closure || need_fake {
            let mut f = (*data.func).clone();
            f.flags |= acc::CLOSURE;
            if data.fake {
                f.flags |= acc::FAKE_CLOSURE;
            }
            ClosureData {
                func: FuncRef::new(f),
                ..data
            }
        } else {
            data
        };
        self.allocate_closure(data)
    }

    fn allocate_closure(&mut self, data: ClosureData) -> ZObj {
        debug_assert!(data.func.is_closure());
        ZObj::new(
            self.closure_ce(),
            Vec::new(),
            Extra::Closure(ClosurePayload::boxed(data)),
        )
    }

    /// `create_closure_ex`'s static-variable table: a real closure
    /// duplicates the function's, a fake closure reuses the function's own.
    /// `eval_const_expr` folds a literal initializer into the table at
    /// compile time, so it is there before the body ever runs.
    fn initial_statics(&mut self, f: &Func, fake: bool) -> Statics {
        let Some(oa) = f.op_array() else {
            return if fake {
                f.statics.clone()
            } else {
                Statics::default()
            };
        };
        if fake {
            if f.statics.borrow().len() < oa.statics.len() {
                f.statics.borrow_mut().resize(oa.statics.len(), Zval::Undef);
            }
            return f.statics.clone();
        }
        let mut v = ValueBuffer::with_capacity(oa.statics.len());
        for d in &oa.statics {
            let init =
                d.init.as_ref().filter(|_| !d.bound).and_then(|e| {
                    crate::builtins::reflection::fold_cexpr_scoped(self, e, false, None)
                });
            v.push(init.unwrap_or(Zval::Undef));
        }
        Statics::new(v)
    }

    /// DECLARE_LAMBDA_FUNCTION.
    pub(crate) fn create_closure_from_decl(&mut self, fi: usize, f: FuncRef) -> ZObj {
        self.declared_closure(fi, &f, |vm, func| vm.initial_statics(func, false))
    }

    /// Validate before allocating. Undefined lexical variables need the
    /// normal bind handler, which can reenter PHP. A single capture can
    /// carry its checked value directly into the fresh static table.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) fn create_closure_for_send(
        &mut self,
        fi: usize,
        f: &FuncRef,
        captures: &[(usize, usize)],
        tmp: usize,
    ) -> Option<ZObj> {
        let slots = &self.frames[fi].slots;
        let body = f.op_array()?;
        if !slots[tmp].is_undef() || body.statics.len() != captures.len() {
            return None;
        }
        debug_assert!(body.statics.iter().all(|slot| slot.bound));
        let single = match *captures {
            [] => None,
            [(src, 0)] => {
                let value = &slots[src];
                if matches!(value, Zval::Undef | Zval::Indirect(_) | Zval::Ref(_)) {
                    return None;
                }
                Some(value.clone())
            }
            _ => return self.create_multi_capture_for_send(fi, f, captures),
        };
        Some(self.declared_closure(fi, f, |_, func| match single {
            Some(value) => {
                let values = crate::args::ArgumentValues::from_exact_iter(std::iter::once(value));
                Statics::new(ValueBuffer::from_values(values))
            }
            // Only the unwritable empty table is shared. Each declaration
            // still creates an independent closure object.
            None => func.statics.clone(),
        }))
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(never)]
    fn create_multi_capture_for_send(
        &mut self,
        fi: usize,
        f: &FuncRef,
        captures: &[(usize, usize)],
    ) -> Option<ZObj> {
        let slots = &self.frames[fi].slots;
        for (i, &(src, dst)) in captures.iter().enumerate() {
            if dst != i || matches!(slots[src], Zval::Undef | Zval::Indirect(_) | Zval::Ref(_)) {
                return None;
            }
        }
        Some(self.declared_closure(fi, f, |vm, _| {
            let slots = &vm.frames[fi].slots;
            let values = crate::args::ArgumentValues::from_exact_iter(
                captures.iter().map(|&(src, _)| slots[src].clone()),
            );
            Statics::new(ValueBuffer::from_values(values))
        }))
    }

    #[inline(always)]
    fn declared_closure(
        &mut self,
        fi: usize,
        f: &FuncRef,
        init: impl FnOnce(&mut Self, &Func) -> Statics,
    ) -> ZObj {
        let fr = &self.frames[fi];
        let this = if f.flags & acc::STATIC_CLOSURE != 0 {
            None
        } else {
            fr.this.clone()
        };
        let scope = fr.scope_entry();
        let called_scope = fr
            .called_scope_entry()
            .or_else(|| this.as_ref().map(|o| o.ce().clone()));
        let func = self.scoped_closure_func(f, fr.scope());
        let statics = init(self, &func);
        self.allocate_closure(ClosureData {
            func,
            this,
            scope,
            called_scope,
            statics,
            fake: false,
            magic_name: None,
            extra_named: false,
        })
    }

    #[inline]
    fn scoped_closure_func(
        &mut self,
        f: &FuncRef,
        target_scope: Option<crate::class::ClassId>,
    ) -> FuncRef {
        if f.scope == target_scope
            && f.flags & acc::CLOSURE != 0
            && (target_scope.is_none() || f.flags & acc::PUBLIC != 0)
        {
            return f.clone();
        }
        self.resolve_closure_scope(f, target_scope)
    }

    #[inline(never)]
    fn resolve_closure_scope(
        &mut self,
        f: &FuncRef,
        target_scope: Option<crate::class::ClassId>,
    ) -> FuncRef {
        if let Some(sid) = target_scope {
            let key = (std::ptr::from_ref(&**f) as usize, sid);
            if let Some(cached) = self.scoped_closure_cache.get(&key) {
                cached.clone()
            } else {
                let mut nf = (**f).clone();
                nf.scope = Some(sid);
                nf.flags |= acc::CLOSURE | acc::PUBLIC;
                let created = FuncRef::new(nf);
                if self.scoped_closure_cache.len() < 4096 {
                    self.scoped_closure_cache.insert(key, created.clone());
                }
                created
            }
        } else {
            let mut nf = (**f).clone();
            nf.scope = None;
            nf.flags |= acc::CLOSURE;
            FuncRef::new(nf)
        }
    }

    /// A static closure from a constant expression.
    pub(crate) fn create_closure_static(
        &mut self,
        f: FuncRef,
        scope: Option<Rc<ClassEntry>>,
    ) -> ZObj {
        let mut nf = (*f).clone();
        nf.scope = scope.as_ref().map(|s| s.id);
        if scope.is_some() {
            nf.flags |= acc::PUBLIC;
        }
        let statics = self.initial_statics(&nf, false);
        self.new_closure(ClosureData {
            func: FuncRef::new(nf),
            this: None,
            scope: scope.clone(),
            called_scope: scope,
            statics,
            fake: false,
            magic_name: None,
            extra_named: false,
        })
    }

    /// `create_fake_closure`: a closure bound to `scope`/`called`.
    pub fn make_fake_closure(
        &mut self,
        f: FuncRef,
        scope: Option<Rc<ClassEntry>>,
        called: Option<Rc<ClassEntry>>,
        this: Option<ZObj>,
    ) -> Zval {
        let statics = self.initial_statics(&f, true);
        let o = self.new_closure(ClosureData {
            func: f,
            this,
            scope,
            called_scope: called,
            statics,
            fake: true,
            magic_name: None,
            extra_named: false,
        });
        Zval::Obj(o)
    }

    /// Closure object for a prepared call (first-class callable syntax).
    pub(crate) fn closure_from_call(&mut self, call: Call) -> Option<ZObj> {
        self.closure_from_call_ex(call, true)
    }

    /// `keep_variadic` is `closure_from_frame` (first-class callables)
    /// versus `create_closure_from_callable` (`Closure::fromCallable`),
    /// which copies only the static/deprecated flags and no arginfo.
    pub(crate) fn closure_from_call_ex(&mut self, call: Call, keep_variadic: bool) -> Option<ZObj> {
        if let Some(c) = &call.closure {
            return Some(c.clone());
        }
        // `closure_from_frame`: a Closure's own `__invoke` trampoline
        // yields the same closure, not one wrapping it
        if let Some(t) = &call.this
            && t.ce().lcname.as_bytes() == b"closure"
            && call.func.name.as_bytes().eq_ignore_ascii_case(b"__invoke")
        {
            return Some(t.clone());
        }
        let f = call.func.clone();
        let scope = f.scope.map(crate::class::class_by_id);
        let statics = self.initial_statics(&f, true);
        // `closure_from_frame` on a `__call`/`__callStatic` trampoline:
        // the closure wraps an internal `closure_call_magic` function
        // whose only argument is the variadic `$arguments` array. The
        // `Closure::fromCallable` form copies no variadic flag and cannot
        // accept a named argument (see `extra_named`).
        let mut extra_named = false;
        let f = match &call.magic_name {
            Some(name) => {
                extra_named = !keep_variadic;
                Self::magic_trampoline_func(&call.func, name, call.this.is_some(), keep_variadic)
            }
            None => f,
        };
        Some(self.new_closure(ClosureData {
            func: f,
            this: call.this,
            scope: scope.clone(),
            called_scope: call.called_scope.map(crate::class::class_by_id).or(scope),
            statics,
            fake: true,
            magic_name: call.magic_name,
            extra_named,
        }))
    }

    /// `closure_call_magic`'s function: an internal, variadic
    /// `$arguments` wrapper named after the requested method
    /// (closures.c:876).
    fn magic_trampoline_func(
        f: &FuncRef,
        name: &ZStr,
        has_this: bool,
        keep_variadic: bool,
    ) -> FuncRef {
        // `trampoline_arg_info`: one variadic `$arguments` of type mixed
        let mut p = ParamInfo::new("arguments");
        p.variadic = true;
        p.ty = Some(TypeDecl::simple(mask::MIXED | mask::ANY));
        let mut flags = acc::PUBLIC | acc::USER_ARG_INFO
            // `get_call_trampoline_func` copies these from __call/__callStatic
            | (f.flags
                & (acc::RETURN_REFERENCE | acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD));
        let mut params = Vec::new();
        // `closure_from_frame` wraps an internal variadic function, so a
        // named argument reaches the variadic; `create_closure_from_callable`
        // copies no variadic flag and rejects one
        if keep_variadic {
            flags |= acc::VARIADIC;
            params.push(p);
        }
        if !has_this && f.is_static() {
            flags |= acc::STATIC;
        }
        FuncRef::new(Func {
            name: name.clone(),
            scope: f.scope,
            flags,
            params,
            required: 0,
            ret_type: None,
            body: FuncBody::Builtin(crate::builtins::funcs::closure_call_magic),
            // attributes outlive the trampoline (object_handlers.c:1786)
            attrs: f.attrs.clone(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        })
    }

    /// `get_callable_name_ex` for a Closure object: the function's own
    /// name, or `Scope::method` for a closure created from a method
    /// (ACC_FAKE_CLOSURE with a scope, API.c:4135).
    pub fn closure_func_name(o: &ZObj) -> Option<ZStr> {
        let (fake, scope, name) = Self::closure_data(o, |c| {
            (
                c.func.flags & acc::FAKE_CLOSURE != 0,
                c.func.scope.map(crate::class::class_by_id),
                c.func.name.clone(),
            )
        })?;
        if fake && let Some(s) = scope {
            let mut out = s.name.to_vec();
            out.extend_from_slice(b"::");
            out.extend_from_slice(name.as_bytes());
            return Some(ZStr::new(out));
        }
        Some(name)
    }

    /// The call a Closure object represents.
    pub(crate) fn closure_call(&mut self, o: &ZObj) -> Option<Call> {
        let e = o.extra.borrow();
        let Extra::Closure(c) = &*e else { return None };
        let mut call = Call::new(c.func.clone());
        call.this = c.this.clone();
        call.called_scope = c.called_scope.as_ref().map(|ce| ce.id);
        call.magic_name = c.magic_name.clone();
        call.extra_named = c.extra_named;
        if !c.fake || c.func.is_user() {
            call.closure = Some(o.clone());
        }
        drop(e);
        if call.magic_name.is_some() {
            call.closure = None;
        }
        Some(call)
    }

    pub(crate) fn setup_closure_frame(&mut self, f: &mut Frame, c: ZObj) {
        if let Extra::Closure(d) = &*c.extra.borrow() {
            if f.scope().is_none() {
                f.set_scope(d.scope.as_ref().map(|ce| ce.id));
            }
            if f.this.is_none() {
                f.this = d.this.clone();
            }
            if f.called_scope().is_none() {
                f.set_called_scope(d.called_scope.as_ref().map(|ce| ce.id));
            }
        }
        f.closure = Some(c);
    }

    /// BIND_LEXICAL: copy (or reference) a variable into the closure.
    pub(crate) fn op_bind_lexical(&mut self, fi: usize, op: &Op) {
        let Operand::Tmp(t) = op.op1 else { return };
        // a read of the closure must not buffer it (`ZObj::drop_borrow`):
        // BIND_LEXICAL does not incref the object
        let Zval::Obj(c) = self.frames[fi].slots[t as usize].clone() else {
            return;
        };
        let idx = (op.ext >> 2) as usize;
        let Operand::Cv(cv) = op.op2 else {
            c.drop_borrow();
            return;
        };
        let v = if op.ext & BIND_REF != 0 {
            Zval::Ref(super::make_ref(&mut self.frames[fi].slots[cv as usize]))
        } else if op.ext & BIND_IMPLICIT != 0 {
            let v = self.frames[fi].slots[cv as usize].deref();
            if v.is_undef() {
                return;
            }
            v
        } else {
            match &self.frames[fi].slots[cv as usize] {
                Zval::Undef => {
                    // the warning names the closure's own line, not the call
                    let name = self.frames[fi].oa().unwrap().vars[cv as usize].clone();
                    let file = self.frames[fi]
                        .oa()
                        .map(|o| o.filename.clone())
                        .unwrap_or_default();
                    self.error_at(
                        super::E::WARNING,
                        &format!("Undefined variable ${}", name.to_string_lossy()),
                        file,
                        // the closure's own definition line (BIND_LEXICAL
                        // sits on the following line)
                        closure_lexical_line(&c),
                    );
                    Zval::Null
                }
                v => v.deref(),
            }
        };
        if let Extra::Closure(d) = &*c.extra.borrow() {
            let mut s = d.statics.borrow_mut();
            if s.len() <= idx {
                s.resize(idx + 1, Zval::Undef);
            }
            s[idx] = v;
        }
        c.drop_borrow();
    }

    /// BIND_STATIC (static vars and closure uses).
    pub(crate) fn op_bind_static(&mut self, fi: usize, op: &Op) {
        let idx = (op.ext & STATIC_IDX_MASK) as usize;
        let Operand::Cv(cv) = op.op1 else { return };
        // The frame already owns this closure. The clone is only a read, so
        // releasing it must not buffer a GC root (a rooted closure is a black
        // hole and reorders destructor collection).
        let closure = self.frames[fi].closure.clone();
        let is_closure = closure.is_some();
        let storage = match closure {
            Some(c) => {
                let storage = match &*c.extra.borrow() {
                    Extra::Closure(d) => Some(d.statics.clone()),
                    _ => None,
                };
                c.drop_borrow();
                let Some(storage) = storage else { return };
                storage
            }
            None => self.frames[fi].func.statics.clone(),
        };
        // Own the table independently; no borrow of the closure survives PHP
        // reentry while evaluating an initializer.
        let st = &*storage;
        {
            let mut s = st.borrow_mut();
            if s.len() <= idx {
                s.resize(idx + 1, Zval::Undef);
            }
        }
        if op.ext & STATIC_INIT_OR_JMP != 0 {
            let initialized = !st.borrow()[idx].is_undef();
            if !initialized {
                return;
            }
            self.bind_static_slot(fi, cv, st, idx, op.ext);
            self.frames[fi].ip = op.jmp;
            return;
        }
        if op.ext & STATIC_ASSIGN_INIT != 0 {
            let v = self.rd(fi, op.op2);
            // A recursive initializer may have initialized the same static
            // while this frame was evaluating its expression. The first
            // completed initialization wins.
            if st.borrow()[idx].is_undef() {
                st.borrow_mut()[idx] = v;
            }
            self.bind_static_slot(fi, cv, st, idx, op.ext);
            return;
        }
        let is_undef = st.borrow()[idx].is_undef();
        if is_undef {
            if op.ext & (STATIC_BIND_IMPLICIT) != 0 {
                return;
            }
            if is_closure && op.ext & STATIC_BIND_REF == 0 {
                // by-value use of an undefined variable was bound as null
                st.borrow_mut()[idx] = Zval::Null;
            } else {
                let oa = self.frames[fi].oa().cloned().unwrap();
                let init = oa.statics.get(idx).and_then(|s| s.init.clone());
                let v = match init {
                    Some(e) => {
                        let scope = self.frames[fi].scope_entry();
                        let called = self.frames[fi].called_scope_entry();
                        match self.eval_const_expr(&e, scope.as_ref(), called.as_ref()) {
                            Some(v) => v,
                            None => return,
                        }
                    }
                    None => Zval::Null,
                };
                st.borrow_mut()[idx] = v;
            }
        }
        self.bind_static_slot(fi, cv, st, idx, op.ext);
    }

    fn bind_static_slot(
        &mut self,
        fi: usize,
        cv: u32,
        st: &RefCell<ValueBuffer>,
        idx: usize,
        ext: u32,
    ) {
        if ext & STATIC_BIND_REF != 0 {
            if self.frames[fi].flags & super::fflags::EVAL != 0
                && let Zval::Ref(r) = self.frames[fi].slots[cv as usize].clone()
                && !st.borrow()[idx].is_ref()
            {
                r.set(st.borrow()[idx].clone());
                st.borrow_mut()[idx] = Zval::Ref(r);
                return;
            }
            let r = {
                let mut s = st.borrow_mut();
                super::make_ref(&mut s[idx])
            };
            let old = std::mem::replace(&mut self.frames[fi].slots[cv as usize], Zval::Ref(r));
            drop(old);
        } else {
            let v = st.borrow()[idx].clone();
            let v = v;
            let old = std::mem::replace(&mut self.frames[fi].slots[cv as usize], v);
            drop(old);
        }
    }

    /// BIND_GLOBAL.
    pub(crate) fn op_bind_global(&mut self, fi: usize, op: &Op) {
        let name = match op.op2 {
            Operand::Const(i) => self.lit(fi, i),
            o => self.rd(fi, o),
        };
        let Some(name) = self.to_zstr(&name) else {
            return;
        };
        let r = self.var_ref(0, &name);
        // BIND_GLOBAL defines an UNDEF global as NULL (vm_def.h:8725)
        if r.get().is_undef() {
            r.set(Zval::Null);
        }
        match op.op1 {
            Operand::Cv(cv) => {
                if fi == 0 {
                    // global statement in the global scope binds to itself
                    let slot = &mut self.frames[0].slots[cv as usize];
                    if !matches!(slot, Zval::Ref(x) if crate::zval::ZRef::ptr_eq(x, &r)) {
                        *slot = Zval::Ref(r);
                    }
                    return;
                }
                let old = std::mem::replace(&mut self.frames[fi].slots[cv as usize], Zval::Ref(r));
                drop(old);
            }
            _ => {
                // global $$x: bind the local variable of that name
                drop(self.var_replace(fi, &name, Zval::Ref(r)));
            }
        }
    }
}
