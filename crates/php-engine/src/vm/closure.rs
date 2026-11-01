//! Closures (`zend_closures.c`) and static/global/lexical variable binding.

use std::cell::RefCell;
use std::rc::Rc;

use super::{Call, Frame, Vm};
use crate::class::ClassEntry;
use crate::compile::expr::{BIND_IMPLICIT, BIND_REF};
use crate::compile::stmt::{
    STATIC_ASSIGN_INIT, STATIC_BIND_IMPLICIT, STATIC_BIND_REF, STATIC_IDX_MASK, STATIC_INIT_OR_JMP,
};
use crate::func::{Func, acc};
use crate::object::{Extra, ZObj};
use crate::opcode::{Op, Operand};
use crate::zval::{ZStr, Zval};

/// Static variable storage: `op_array.static_variables_ptr`. A real closure
/// duplicates the function's table; a fake closure shares it with the
/// function it was made from (zend_create_closure_ex).
pub type Statics = Rc<RefCell<Vec<Zval>>>;

pub struct ClosureData {
    pub func: Rc<Func>,
    pub this: Option<ZObj>,
    pub scope: Option<Rc<ClassEntry>>,
    pub called_scope: Option<Rc<ClassEntry>>,
    /// use() variables and static variables of this closure object
    pub statics: Statics,
    /// created from a callable (first-class callable syntax / fromCallable)
    pub fake: bool,
    /// for `__call` trampolines: the method name
    pub magic_name: Option<ZStr>,
}

/// The line a closure was defined on, which a `use ($undefined)` warning
/// reports (`zend_compile_closure_binding` keeps the closure's line).
pub fn closure_lexical_line(c: &ZObj) -> u32 {
    Vm::closure_data(c, |d| d.func.line_start).unwrap_or(0)
}

impl Vm {
    pub fn closure_ce(&mut self) -> Rc<ClassEntry> {
        self.find_class_noload(b"closure").expect("Closure class")
    }

    pub fn closure_data<R>(o: &ZObj, f: impl FnOnce(&ClosureData) -> R) -> Option<R> {
        match &*o.extra.borrow() {
            Extra::Closure(c) => Some(f(c)),
            _ => None,
        }
    }

    pub fn new_closure(&mut self, data: ClosureData) -> ZObj {
        let ce = self.closure_ce();
        // `zend_create_closure_ex` copies the function and sets CLOSURE on the
        // copy, so every Closure object's body carries it
        let mut f = (*data.func).clone();
        f.flags |= acc::CLOSURE;
        if data.fake {
            f.flags |= acc::FAKE_CLOSURE;
        }
        let data = ClosureData {
            func: Rc::new(f),
            ..data
        };
        ZObj::new(ce, Vec::new(), Extra::Closure(Box::new(data)))
    }

    /// `zend_create_closure_ex`'s static-variable table: a real closure
    /// duplicates the function's, a fake closure reuses the function's own.
    /// `zend_eval_const_expr` folds a literal initializer into the table at
    /// compile time, so it is there before the body ever runs.
    fn initial_statics(&mut self, f: &Func, fake: bool) -> Statics {
        let Some(oa) = f.op_array() else {
            return if fake {
                f.statics.clone()
            } else {
                Rc::new(RefCell::new(Vec::new()))
            };
        };
        if fake {
            if f.statics.borrow().len() < oa.statics.len() {
                f.statics.borrow_mut().resize(oa.statics.len(), Zval::Undef);
            }
            return f.statics.clone();
        }
        let mut v = Vec::with_capacity(oa.statics.len());
        for d in &oa.statics {
            let init =
                d.init.as_ref().filter(|_| !d.bound).and_then(|e| {
                    crate::builtins::reflection::fold_cexpr_scoped(self, e, false, None)
                });
            v.push(init.unwrap_or(Zval::Undef));
        }
        Rc::new(RefCell::new(v))
    }

    /// DECLARE_LAMBDA_FUNCTION.
    pub(crate) fn create_closure_from_decl(&mut self, fi: usize, f: Rc<Func>) -> ZObj {
        let fr = &self.frames[fi];
        let is_static = f.flags & acc::STATIC_CLOSURE != 0;
        let this = if is_static { None } else { fr.this.clone() };
        let scope = fr.scope.clone();
        let called = if is_static {
            fr.called_scope.clone()
        } else {
            fr.called_scope
                .clone()
                .or_else(|| this.as_ref().map(|t| t.ce().clone()))
        };
        let mut nf = (*f).clone();
        nf.scope = scope.as_ref().map(|s| s.id);
        if scope.is_some() {
            // zend_create_closure_ex: a scoped closure is public
            nf.flags |= acc::PUBLIC;
        }
        let statics = self.initial_statics(&nf, false);
        self.new_closure(ClosureData {
            func: Rc::new(nf),
            this,
            scope,
            called_scope: called,
            statics,
            fake: false,
            magic_name: None,
        })
    }

    /// A static closure from a constant expression.
    pub(crate) fn create_closure_static(
        &mut self,
        f: Rc<Func>,
        scope: Option<Rc<ClassEntry>>,
    ) -> ZObj {
        let mut nf = (*f).clone();
        nf.scope = scope.as_ref().map(|s| s.id);
        if scope.is_some() {
            nf.flags |= acc::PUBLIC;
        }
        let statics = self.initial_statics(&nf, false);
        self.new_closure(ClosureData {
            func: Rc::new(nf),
            this: None,
            scope: scope.clone(),
            called_scope: scope,
            statics,
            fake: false,
            magic_name: None,
        })
    }

    /// `zend_create_fake_closure`: a closure bound to `scope`/`called`.
    pub fn make_fake_closure(
        &mut self,
        f: Rc<Func>,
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
        });
        Zval::Obj(o)
    }

    /// Closure object for a prepared call (first-class callable syntax).
    pub(crate) fn closure_from_call(&mut self, call: Call) -> Option<ZObj> {
        if let Some(c) = &call.closure {
            return Some(c.clone());
        }
        // `zend_closure_from_frame`: a Closure's own `__invoke` trampoline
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
        Some(self.new_closure(ClosureData {
            func: f,
            this: call.this,
            scope: scope.clone(),
            called_scope: call.called_scope.or(scope),
            statics,
            fake: true,
            magic_name: call.magic_name,
        }))
    }

    /// `zend_get_callable_name_ex` for a Closure object: the function's own
    /// name, or `Scope::method` for a closure created from a method
    /// (ZEND_ACC_FAKE_CLOSURE with a scope, zend_API.c:4135).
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
        call.called_scope = c.called_scope.clone();
        call.magic_name = c.magic_name.clone();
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
            f.scope = d.scope.clone();
            if f.this.is_none() {
                f.this = d.this.clone();
            }
            if f.called_scope.is_none() {
                f.called_scope = d.called_scope.clone();
            }
        }
        f.closure = Some(c);
    }

    /// BIND_LEXICAL: copy (or reference) a variable into the closure.
    pub(crate) fn op_bind_lexical(&mut self, fi: usize, op: &Op) {
        let Operand::Tmp(t) = op.op1 else { return };
        let Zval::Obj(c) = self.frames[fi].slots[t as usize].clone() else {
            return;
        };
        let idx = (op.ext >> 2) as usize;
        let Operand::Cv(cv) = op.op2 else { return };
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
                    let name = self.frames[fi].oa.as_ref().unwrap().vars[cv as usize].clone();
                    let file = self.frames[fi]
                        .oa
                        .as_ref()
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
    }

    /// BIND_STATIC (static vars and closure uses).
    pub(crate) fn op_bind_static(&mut self, fi: usize, op: &Op) {
        let idx = (op.ext & STATIC_IDX_MASK) as usize;
        let Operand::Cv(cv) = op.op1 else { return };
        let storage: Statics;
        let closure = self.frames[fi].closure.clone();
        let st_ptr: *const RefCell<Vec<Zval>> = match &closure {
            Some(c) => match &*c.extra.borrow() {
                Extra::Closure(d) => Rc::as_ptr(&d.statics),
                _ => return,
            },
            None => {
                storage = self.frames[fi].func.statics.clone();
                Rc::as_ptr(&storage)
            }
        };
        // keep the closure / storage alive for the duration
        let st = unsafe { &*st_ptr };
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
            st.borrow_mut()[idx] = v;
            self.bind_static_slot(fi, cv, st, idx, op.ext);
            return;
        }
        let is_undef = st.borrow()[idx].is_undef();
        if is_undef {
            if op.ext & (STATIC_BIND_IMPLICIT) != 0 {
                return;
            }
            if closure.is_some() && op.ext & STATIC_BIND_REF == 0 {
                // by-value use of an undefined variable was bound as null
                st.borrow_mut()[idx] = Zval::Null;
            } else {
                let oa = self.frames[fi].oa.clone().unwrap();
                let init = oa.statics.get(idx).and_then(|s| s.init.clone());
                let v = match init {
                    Some(e) => {
                        let scope = self.frames[fi].scope.clone();
                        let called = self.frames[fi].called_scope.clone();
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
        drop(closure);
    }

    fn bind_static_slot(
        &mut self,
        fi: usize,
        cv: u32,
        st: &RefCell<Vec<Zval>>,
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
            let v = match v {
                Zval::Ref(r) => Zval::Ref(r),
                v => v,
            };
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
        // ZEND_BIND_GLOBAL defines an UNDEF global as NULL (zend_vm_def.h:8725)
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
                let slot = self.var_slot(fi, &name);
                *slot = Zval::Ref(r);
            }
        }
    }
}
