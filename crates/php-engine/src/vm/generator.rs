//! Generators (`zend_generators.c`). A suspended generator owns its frame;
//! resuming pushes the frame back onto the stack and runs a nested execute
//! until the next YIELD (which moves the frame back) or the end.

use crate::array::ArrayHandle;

use super::{Frame, Vm, fflags};
use crate::array::Key;
use crate::object::{Extra, IterHandle, ZObj};
use crate::opcode::{Op, Opcode, Operand};
use crate::zval::Zval;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum GenState {
    /// created, body not started
    Created,
    Suspended,
    Running,
    Finished,
}

pub enum Delegate {
    Array { arr: ArrayHandle, pos: usize },
    Gen(ZObj),
    Iter { obj: ZObj, started: bool },
}

pub struct GeneratorData {
    pub frame: Option<Frame>,
    /// `zend_generator->func`: survives the frame so
    /// `ReflectionGenerator::getFunction` works after termination
    pub func: Option<crate::func::FuncRef>,
    pub state: GenState,
    pub value: Zval,
    pub key: Zval,
    pub largest_int_key: i64,
    /// slot receiving the value of the current `yield` expression
    pub send_target: Operand,
    pub retval: Zval,
    pub delegate: Option<Delegate>,
    /// ZEND_GENERATOR_DO_INIT: the next resumption must not advance a delegate
    /// that already has a value
    pub do_init: bool,
    /// the generator advanced beyond its first yield (rewind forbidden)
    pub advanced: bool,
    /// returned normally (getReturn allowed)
    pub returned: bool,
    /// the generator that `yield from`ed into this one (`node.parent`)
    pub parent: Option<crate::object::WeakZObj>,
    /// the generator this one delegates to (`node.child`)
    pub child: Option<crate::object::WeakZObj>,
    /// ZEND_GENERATOR_FORCED_CLOSE: running finally blocks from the dtor
    pub forced_close: bool,
    /// exception injected by `Generator::throw` into this generator
    /// (`zend_generator_throw_exception` targets the innermost one)
    pub pending_throw: Option<ZObj>,
    /// the Closure object this generator was invoked as. Released with the
    /// generator object, not when its frame finishes (`zend_generator_free_storage`)
    pub closure: Option<ZObj>,
}

/// `ZEND_GENERATOR_FORCED_CLOSE` on generators parked on a fiber that is
/// being destroyed. Their `finally` still runs, but `yield` / `yield from`
/// in it is an error (GH-9916).
pub fn mark_frames_forced_close(frames: &[Frame]) {
    for f in frames {
        let Some(mut g) = f.generator().and_then(|w| w.upgrade()).map(ZObj::from_rc) else {
            continue;
        };
        loop {
            let parent = with_gen(&g, |gd| {
                gd.forced_close = true;
                gd.parent
                    .as_ref()
                    .and_then(|w| w.upgrade())
                    .map(ZObj::from_rc)
            })
            .flatten();
            let Some(p) = parent else { break };
            g = p;
        }
    }
}

fn with_gen<R>(o: &ZObj, f: impl FnOnce(&mut GeneratorData) -> R) -> Option<R> {
    match &mut *o.extra.borrow_mut() {
        Extra::Generator(g) => Some(f(g)),
        _ => None,
    }
}

impl Vm<'_> {
    pub fn is_generator(o: &ZObj) -> bool {
        matches!(&*o.extra.borrow(), Extra::Generator(_))
    }

    /// GENERATOR_CREATE: turn the running frame into a generator object.
    pub(crate) fn op_generator_create(&mut self, fi: usize) {
        let mut f = self.frames.pop().unwrap();
        debug_assert_eq!(fi, self.frames.len());
        let ret = f.ret_op;
        let nested = f.flags & fflags::NESTED != 0;
        f.flags &= !(fflags::NESTED | fflags::CTOR | fflags::RESULT_UNUSED);
        f.flags |= fflags::GENERATOR;
        let ce = self.find_class_noload(b"generator").unwrap();
        let data = GeneratorData {
            frame: None,
            func: Some(f.func.clone()),
            state: GenState::Created,
            value: Zval::Null,
            key: Zval::Null,
            largest_int_key: -1,
            send_target: Operand::Unused,
            retval: Zval::Null,
            delegate: None,
            do_init: false,
            advanced: false,
            returned: false,
            parent: None,
            child: None,
            forced_close: false,
            pending_throw: None,
            closure: f.closure.clone(),
        };
        let o = ZObj::new(ce, Vec::new(), Extra::Generator(Box::new(data)));
        o.set_flag(crate::object::oflags::NATIVE_DTOR);
        f.cold_mut().generator = Some(o.downgrade());
        with_gen(&o, |g| g.frame = Some(f));
        if nested {
            self.nested_ret = Zval::Obj(o);
        } else if let Some(caller) = self.frames.last_mut()
            && let Operand::Tmp(i) | Operand::Cv(i) = ret
        {
            caller.slots[i as usize] = Zval::Obj(o);
        }
    }

    /// The generator a suspended `yield from` is waiting on (`node.child`).
    fn delegate_gen(o: &ZObj) -> Option<ZObj> {
        with_gen(o, |g| match &g.delegate {
            Some(Delegate::Gen(inner)) if g.state == GenState::Suspended => Some(inner.clone()),
            _ => None,
        })
        .flatten()
    }

    /// `zend_generator_update_current`: step a delegating generator past its
    /// `yield from` once the delegate has finished. `fi` is the parent's frame
    /// on the VM stack (`None` while it is parked in the generator).
    fn promote_delegate(&mut self, parent: &ZObj, inner: &ZObj, fi: Option<usize>) {
        let (returned, retval) =
            with_gen(inner, |g| (g.returned, g.retval.clone())).unwrap_or((true, Zval::Null));
        let target = with_gen(parent, |p| {
            p.delegate = None;
            p.child = None;
            p.send_target
        })
        .unwrap_or(Operand::Unused);
        if self.exception.is_some() {
            return; // the delegate's exception is rethrown in the parent
        }
        if !returned {
            self.throw_error(
                "ClosedGeneratorException",
                "Generator yielded from aborted, no return value available",
            );
            return;
        }
        if let Operand::Tmp(i) | Operand::Cv(i) = target {
            match fi {
                Some(fi) => self.frames[fi].slots[i as usize] = retval,
                None => {
                    with_gen(parent, |p| {
                        if let Some(f) = p.frame.as_mut() {
                            f.slots[i as usize] = retval;
                        }
                    });
                }
            }
        }
        // `ZVAL_COPY(&new_root->value, &new_root_parent->value)`: a delegating
        // generator keeps showing the last element of its finished delegate
        let value = with_gen(inner, |g| g.value.clone()).unwrap_or(Zval::Null);
        with_gen(parent, |p| p.value = value);
    }

    /// Temporarily splice parked `yield from` parent generator frames onto
    /// `self.frames` for `debug_backtrace()` / exception stack traces.
    pub(crate) fn splice_parked_gen_parents(&mut self) -> Vec<(usize, ZObj)> {
        if !self.frames.iter().any(|f| f.flags & fflags::GENERATOR != 0) {
            return Vec::new();
        }
        let mut spliced = Vec::new();
        let mut i = 0;
        while i < self.frames.len() {
            if self.frames[i].flags & fflags::GENERATOR != 0
                && let Some(mut cur) = Self::frame_gen(&self.frames[i])
            {
                let mut chain: Vec<(ZObj, Frame)> = Vec::new();
                loop {
                    let parent = with_gen(&cur, |gd| {
                        gd.parent
                            .as_ref()
                            .and_then(|w| w.upgrade())
                            .map(ZObj::from_rc)
                    })
                    .flatten();
                    let Some(p) = parent else { break };
                    let frame = with_gen(&p, |gd| gd.frame.take()).flatten();
                    let Some(mut f) = frame else { break };
                    f.flags |= fflags::NESTED | fflags::GENERATOR;
                    chain.push((p.clone(), f));
                    cur = p;
                }
                while let Some((p, f)) = chain.pop() {
                    self.frames.push(f);
                    self.frames[i..].rotate_right(1);
                    spliced.push((i, p));
                    i += 1;
                }
            }
            i += 1;
        }
        spliced
    }

    /// Restore temporarily spliced `yield from` parent frames back into their
    /// `GeneratorData`.
    pub(crate) fn restore_parked_gen_parents(&mut self, mut spliced: Vec<(usize, ZObj)>) {
        while let Some((idx, g)) = spliced.pop() {
            if idx < self.frames.len() {
                let f = self.frames.remove(idx);
                with_gen(&g, |gd| gd.frame = Some(f));
            }
        }
    }

    /// Resume a generator once (`zend_generator_resume`). The `yield from`
    /// chain is walked iteratively without lifting parent frames onto
    /// `self.frames` on every `yield`; parents stay parked in `GeneratorData`
    /// and are only pushed when a delegate finishes or a backtrace is built.
    pub fn gen_resume(&mut self, o: &ZObj, send: Option<Zval>, throw: Option<ZObj>) {
        let _ = self.gen_resume_inner(o, send, throw);
    }

    fn gen_resume_inner(
        &mut self,
        o: &ZObj,
        mut send: Option<Zval>,
        mut throw: Option<ZObj>,
    ) -> Option<ZObj> {
        let mut cur = o.clone();
        let mut cur_on_stack = false;
        // Parked delegating parents (outer to inner; last one delegates to `cur`).
        let mut parents: smallvec::SmallVec<[ZObj; 4]> = smallvec::SmallVec::new();
        loop {
            // Single borrow to step into a suspended `yield from` generator delegate
            // (or promote it once finished) without moving parent frames.
            enum DelegateStep {
                None,
                Promote(ZObj),
                RunningErr,
                DoInitStop,
                StepInto(ZObj),
            }
            let step = with_gen(&cur, |g| {
                let Some(Delegate::Gen(inner)) = &g.delegate else {
                    return DelegateStep::None;
                };
                if g.state != GenState::Suspended {
                    return DelegateStep::None;
                }
                let inner_state = Self::gen_state(inner);
                if inner_state == GenState::Finished {
                    return DelegateStep::Promote(inner.clone());
                }
                if inner_state == GenState::Running {
                    return DelegateStep::RunningErr;
                }
                let do_init = std::mem::take(&mut g.do_init);
                if do_init && inner_state != GenState::Created {
                    return DelegateStep::DoInitStop;
                }
                DelegateStep::StepInto(inner.clone())
            })
            .unwrap_or(DelegateStep::None);
            match step {
                DelegateStep::None => {}
                DelegateStep::Promote(inner) => {
                    if !cur_on_stack {
                        let Some(mut f) = with_gen(&cur, |gd| gd.frame.take()).flatten() else {
                            break;
                        };
                        f.flags |= fflags::NESTED | fflags::GENERATOR;
                        self.frames.push(f);
                        cur_on_stack = true;
                    }
                    let fi = Some(self.frames.len() - 1);
                    self.promote_delegate(&cur, &inner, fi);
                }
                DelegateStep::RunningErr => {
                    self.plain_error("Cannot resume an already running generator");
                    break;
                }
                DelegateStep::DoInitStop => break,
                DelegateStep::StepInto(inner) => {
                    if cur_on_stack {
                        if let Some(f) = self.frames.pop() {
                            with_gen(&cur, |gd| gd.frame = Some(f));
                        }
                        cur_on_stack = false;
                    }
                    parents.push(cur);
                    cur = inner;
                    continue;
                }
            }
            // Single borrow to validate state, mark Running, take frame + pending_throw + metadata.
            enum ResumePrep {
                Finished,
                Running,
                Ready {
                    target: Operand,
                    frame: Option<Frame>,
                    array_delegate: bool,
                    pending: Option<ZObj>,
                },
            }
            let prep = with_gen(&cur, |g| match g.state {
                GenState::Finished => ResumePrep::Finished,
                GenState::Running => ResumePrep::Running,
                _ => {
                    g.state = GenState::Running;
                    let target = g.send_target;
                    let frame = if cur_on_stack { None } else { g.frame.take() };
                    let array_delegate = !cur_on_stack
                        && g.delegate
                            .as_ref()
                            .is_some_and(|d| !matches!(d, Delegate::Gen(_)));
                    let pending = g.pending_throw.take();
                    ResumePrep::Ready {
                        target,
                        frame,
                        array_delegate,
                        pending,
                    }
                }
            })
            .unwrap_or(ResumePrep::Finished);
            let (target, opt_frame, array_delegate, pending) = match prep {
                ResumePrep::Finished => {
                    if let Some(ex) = throw.take() {
                        self.throw(ex);
                    }
                    break;
                }
                ResumePrep::Running => {
                    self.plain_error("Cannot resume an already running generator");
                    break;
                }
                ResumePrep::Ready {
                    target,
                    frame,
                    array_delegate,
                    pending,
                } => (target, frame, array_delegate, pending),
            };
            let fi = if cur_on_stack {
                self.frames.len() - 1
            } else {
                let Some(mut frame) = opt_frame else {
                    break;
                };
                // suspended on an array / iterator delegate: the stored ip is
                // the next op, but Zend's opline points at the YIELD_FROM
                // itself and resumes by re-polling the delegate
                if array_delegate {
                    let at = frame.ip as usize;
                    if let Some(oa) = &frame.oa
                        && at > 0
                        && matches!(oa.ops[at - 1].code, Opcode::YieldFrom)
                    {
                        frame.ip = at as u32 - 1;
                    }
                }
                frame.flags |= fflags::NESTED | fflags::GENERATOR;
                self.frames.push(frame);
                self.frames.len() - 1
            };
            cur_on_stack = false;
            if let Some(v) = send.take()
                && let Operand::Tmp(i) | Operand::Cv(i) = target
            {
                self.frames[fi].slots[i as usize] = v;
            }
            if let Some(ex) = throw.take().or(pending) {
                self.throw(ex);
                // `zend_generator_throw_exception` frees an array / iterator
                // delegate while the generator frame is current, so a destructor
                // it runs is attributed to the `yield from` (GH-14387)
                self.discard_yield_values(&cur);
            }
            self.execute(fi);
            // Single borrow to finalize state and check for a fresh yield-from delegate.
            let (finished, has_gen_delegate) = with_gen(&cur, |g| {
                if g.state == GenState::Running {
                    // still running = exception escaped / exit: mark finished
                    g.state = GenState::Finished;
                    g.frame = None;
                }
                let fin = g.state == GenState::Finished;
                let has_del = !fin && matches!(g.delegate, Some(Delegate::Gen(_)));
                (fin, has_del)
            })
            .unwrap_or((true, false));
            // exit()/fatal: Zend's zend_bailout longjmps out of the delegate's
            // frame, so the delegating parent never looks at the aborted
            // delegate and no ClosedGeneratorException is raised
            if self.bailout || self.exiting {
                break;
            }
            if !finished {
                // yielded a value, or parked on a fresh `yield from` whose
                // delegate the next iteration steps into
                if has_gen_delegate {
                    continue;
                }
                return Some(cur);
            }
            // the delegate returned (or unwound with an exception, which
            // `promote_delegate` leaves pending): lift its parked delegating
            // parent onto the stack and carry on in it
            let Some(parent) = parents.pop() else {
                break;
            };
            let Some(mut pf) = with_gen(&parent, |gd| gd.frame.take()).flatten() else {
                break;
            };
            pf.flags |= fflags::NESTED | fflags::GENERATOR;
            self.frames.push(pf);
            let pfi = Some(self.frames.len() - 1);
            self.promote_delegate(&parent, &cur, pfi);
            cur = parent;
            cur_on_stack = true;
            send = None;
            throw = None;
        }
        if cur_on_stack && let Some(f) = self.frames.pop() {
            with_gen(&cur, |gd| gd.frame = Some(f));
        }
        None
    }

    /// Drop an array or Traversable being `yield from`ed. A generator
    /// delegate is left alone: only `generator->values` is freed.
    fn discard_yield_values(&mut self, o: &ZObj) {
        let values = with_gen(o, |g| match g.delegate {
            Some(Delegate::Array { .. } | Delegate::Iter { .. }) => g.delegate.take(),
            _ => None,
        })
        .flatten();
        if values.is_none() {
            return;
        }
        // `line()` is `ops[ip - 1]`. The resume ip points at YIELD_FROM, so
        // step once while the destructors run and then restore it.
        let ip = self.frames.last().map(|f| f.ip);
        if let Some(f) = self.frames.last_mut() {
            f.ip = f.ip.saturating_add(1);
        }
        drop(values);
        self.run_dtors();
        if let (Some(ip), Some(f)) = (ip, self.frames.last_mut()) {
            f.ip = ip;
        }
    }

    /// Run the generator to its first yield if it hasn't started.
    pub fn gen_ensure_initialized(&mut self, o: &ZObj) {
        let st = with_gen(o, |g| g.state).unwrap_or(GenState::Finished);
        if st == GenState::Created {
            self.gen_resume(o, None, None);
        }
    }

    /// `ZEND_ACC_RETURN_REFERENCE` of the generator's function
    /// (zend_generator_get_iterator's by-reference check).
    pub fn gen_yields_by_ref(o: &ZObj) -> bool {
        with_gen(o, |g| {
            g.func
                .as_ref()
                .is_some_and(|f| f.flags & crate::func::acc::RETURN_REFERENCE != 0)
        })
        .unwrap_or(false)
    }

    pub fn gen_state(o: &ZObj) -> GenState {
        with_gen(o, |g| g.state).unwrap_or(GenState::Finished)
    }

    pub fn gen_current(o: &ZObj) -> (Zval, Zval) {
        Self::gen_current_opt(o, true)
    }

    pub(crate) fn gen_current_opt(o: &ZObj, want_key: bool) -> (Zval, Zval) {
        // `Generator::current`/`key` read `zend_generator_get_current`: the
        // leaf of the yield-from tree, so an outer generator sees advances
        // another consumer made on the shared inner generator
        let leaf = Self::gen_innermost(o);
        with_gen(&leaf, |g| {
            (
                g.value.clone(),
                if want_key { g.key.clone() } else { Zval::Null },
            )
        })
        .unwrap_or((Zval::Null, Zval::Null))
    }

    /// Combined `next() + valid() + current()/key()` for `foreach` on a Generator.
    /// Reuses the leaf generator returned by `gen_resume_inner` to avoid a second
    /// `yield from` chain walk and skips cloning `key` when unused.
    pub(crate) fn gen_next_and_current(
        &mut self,
        o: &ZObj,
        want_key: bool,
    ) -> Option<(Zval, Zval)> {
        let needs_init = with_gen(o, |g| {
            if g.state == GenState::Created {
                true
            } else {
                g.advanced = true;
                false
            }
        })
        .unwrap_or(false);
        if needs_init {
            let _ = self.gen_resume_inner(o, None, None);
            if self.exception.is_some() {
                return None;
            }
            with_gen(o, |g| g.advanced = true);
        }
        let leaf = self.gen_resume_inner(o, None, None);
        if self.exception.is_some() {
            return None;
        }
        if let Some(leaf) = leaf {
            return with_gen(&leaf, |g| {
                (
                    if want_key { g.key.clone() } else { Zval::Null },
                    g.value.clone(),
                )
            });
        }
        if Self::gen_state(o) == GenState::Finished {
            return None;
        }
        let (v, k) = Self::gen_current_opt(o, want_key);
        Some((k, v))
    }

    /// The generator function and its bound `$this` (ReflectionGenerator).
    pub fn gen_func(o: &ZObj) -> Option<crate::func::FuncRef> {
        with_gen(o, |g| g.func.clone()).flatten()
    }

    /// `zend_generator_get_current`: follow `yield from` down to the innermost
    /// generator that is currently suspended.
    pub fn gen_innermost(o: &ZObj) -> ZObj {
        let mut cur = o.clone();
        // the child link survives while the delegate runs (the delegate
        // itself is taken out of `delegate` during a resume); a `yield from`
        // cycle cannot be created (`Impossible to yield from ...`), and the
        // chain is heap-allocated, so its depth is unbounded
        while let Some(next) =
            with_gen(&cur, |g| g.child.as_ref().and_then(|w| w.upgrade())).flatten()
        {
            let next = ZObj::from_rc(next);
            if Self::gen_state(&next) == GenState::Finished {
                break;
            }
            cur = next;
        }
        cur
    }

    /// A generator's own frame: live on the stack while it runs, parked in the
    /// generator while it is suspended (`generator->execute_data`).
    fn gen_frame_of(vm: &Vm, g: &ZObj) -> Option<Frame> {
        if let Some(f) = vm.frames.iter().find(|f| {
            f.generator()
                .and_then(|w| w.upgrade())
                .is_some_and(|r| ZObj::ptr_eq(&ZObj::from_rc(r), g))
        }) {
            return Some(f.clone());
        }
        with_gen(g, |d| d.frame.clone()).flatten()
    }

    /// The generator's call stack, innermost frame first: each `yield from`
    /// parent contributes the frame it suspended at
    /// (`generator->execute_data->prev_execute_data`), ending with the root.
    pub fn gen_stack(vm: &Vm, o: &ZObj) -> Vec<Frame> {
        // `ReflectionGenerator::getTrace`: from the innermost delegate out to
        // the reflected generator itself, outermost first (the VM's frame
        // stack order).
        let mut chain = Vec::new();
        let mut cur = Self::gen_innermost(o);
        for _ in 0..1000 {
            let Some(frame) = Self::gen_frame_of(vm, &cur) else {
                break;
            };
            let stop = ZObj::ptr_eq(&cur, o);
            chain.push(frame);
            if stop {
                break;
            }
            let Some(parent) =
                with_gen(&cur, |d| d.parent.as_ref().and_then(|w| w.upgrade())).flatten()
            else {
                break;
            };
            cur = ZObj::from_rc(parent);
        }
        chain.reverse();
        chain
    }

    /// `generator->execute_data`: the reflected generator's own frame.
    pub fn gen_frame(vm: &Vm, o: &ZObj) -> Option<Frame> {
        Self::gen_frame_of(vm, o)
    }

    pub fn gen_this(o: &ZObj) -> Option<ZObj> {
        with_gen(o, |g| g.frame.as_ref().and_then(|f| f.this.clone())).flatten()
    }

    pub fn gen_retval(o: &ZObj) -> Option<Zval> {
        with_gen(o, |g| {
            if g.returned {
                Some(g.retval.clone())
            } else {
                None
            }
        })
        .flatten()
    }

    /// The generator this one is `yield from`ing is finished and never
    /// returned (`retval` is undef). Resuming surfaces ClosedGeneratorException.
    fn gen_delegate_aborted(o: &ZObj) -> bool {
        let Some(inner) = with_gen(o, |g| match &g.delegate {
            Some(Delegate::Gen(inner)) => Some(inner.clone()),
            _ => None,
        })
        .flatten() else {
            return false;
        };
        Self::gen_state(&inner) == GenState::Finished
            && !with_gen(&inner, |g| g.returned).unwrap_or(true)
    }

    /// `zend_generator_get_current` may resume when the delegated generator
    /// was aborted. `current`/`key`/`valid` are otherwise pure reads.
    pub fn gen_refresh_current(&mut self, o: &ZObj) {
        let st = Self::gen_state(o);
        if st == GenState::Finished || st == GenState::Running {
            return;
        }
        if Self::gen_delegate_aborted(o) {
            self.gen_resume(o, None, None);
            return;
        }
        // `zend_generator_get_current` promotes a delegating generator whose
        // leaf returned: it becomes the current element (update_current)
        if let Some(inner) = Self::delegate_gen(o)
            && Self::gen_state(&inner) == GenState::Finished
        {
            self.promote_delegate(o, &inner, None);
        }
    }

    /// Generator::next().
    pub fn gen_next(&mut self, o: &ZObj) {
        let needs_init = with_gen(o, |g| {
            if g.state == GenState::Created {
                true
            } else {
                g.advanced = true;
                false
            }
        })
        .unwrap_or(false);
        if needs_init {
            self.gen_resume(o, None, None);
            if self.exception.is_some() {
                return;
            }
            with_gen(o, |g| g.advanced = true);
        }
        self.gen_resume(o, None, None);
    }

    /// The generator owning frame `f` (if alive).
    fn frame_gen(f: &Frame) -> Option<ZObj> {
        f.generator().and_then(|w| w.upgrade()).map(ZObj::from_rc)
    }

    /// YIELD.
    pub(crate) fn op_yield(&mut self, fi: usize, op: &Op) {
        let by_ref = op.ext & 1 != 0;
        let value = match op.op1 {
            Operand::Unused => Zval::Null,
            o => {
                if by_ref {
                    match self.rd_raw(fi, o) {
                        // constants, temponaries and by-value call results are
                        // not yieldable by reference: notice, then plain copy
                        v @ Zval::Ref(_) => v,
                        v => {
                            self.notice("Only variable references should be yielded by reference");
                            if self.exception.is_some() {
                                return;
                            }
                            v
                        }
                    }
                } else {
                    self.rd(fi, o)
                }
            }
        };
        let key = match op.op2 {
            Operand::Unused => None,
            o => Some(self.rd(fi, o)),
        };
        if self.exception.is_some() {
            return;
        }
        let Some(g) = Self::frame_gen(&self.frames[fi]) else {
            self.frames.pop();
            return;
        };
        let forced = with_gen(&g, |gd| gd.forced_close).unwrap_or(false);
        if forced {
            self.plain_error("Cannot yield from finally in a force-closed generator");
            return;
        }
        let mut f = self.frames.pop().unwrap();
        f.flags &= !fflags::NESTED;
        // the yield expression evaluates to null unless a value is sent
        if let Operand::Tmp(i) | Operand::Cv(i) = op.result {
            f.slots[i as usize] = Zval::Null;
        }
        with_gen(&g, |gd| {
            match key {
                Some(k) => {
                    if let Zval::Long(l) = k
                        && l > gd.largest_int_key
                    {
                        gd.largest_int_key = l;
                    }
                    gd.key = k;
                }
                None => {
                    gd.largest_int_key += 1;
                    gd.key = Zval::Long(gd.largest_int_key);
                }
            }
            gd.value = value;
            gd.send_target = op.result;
            gd.state = GenState::Suspended;
            gd.frame = Some(f);
        });
    }

    /// `zend_generator_dtor_storage`: a suspended generator being destroyed
    /// runs the finally block enclosing its current position.
    pub(crate) fn generator_dtor(&mut self, o: &ZObj) {
        // A suspended generator whose frame is not parked in it is running on
        // a (fiber) stack: that stack's unwinding closes it, and its `finally`
        // must still run (gh15275). The shutdown dtor pass reaches the
        // generator before the fiber that holds its frame.
        if with_gen(o, |g| g.state == GenState::Suspended && g.frame.is_none()).unwrap_or(false) {
            return;
        }
        let frame = with_gen(o, |g| {
            g.delegate = None;
            if g.state == GenState::Suspended {
                g.frame.take()
            } else {
                None
            }
        })
        .flatten();
        let Some(mut frame) = frame else {
            self.gen_close(o);
            return;
        };
        // `new D($gen, yield)` allocated D before the yield. The constructor
        // never ran, so closing the generator must not call D::__destruct
        // (GH-9750).
        Self::mark_unfinished_ctors(&frame);
        let oa = frame.oa.clone().unwrap();
        let op_num = frame.ip;
        let mut cur: Option<usize> = None;
        for (i, tc) in oa.try_catch.iter().enumerate() {
            if op_num < tc.try_op {
                break;
            }
            if op_num < tc.catch_op || op_num < tc.finally_end {
                cur = Some(i);
            }
        }
        while let Some(i) = cur {
            let tc = oa.try_catch[i];
            if op_num < tc.finally_op {
                if let Operand::Tmp(t) = oa.ops[tc.finally_end as usize].op1 {
                    frame.slots[t as usize] = Zval::Undef;
                }
                // zend_generator_cleanup_unfinished_execution: temps whose
                // live range ends before the finally are released now. A
                // fast_call slot of an enclosing try stays: its FAST_RET is
                // past this finally and still holds the pending exception
                // (bug #71604).
                Self::cleanup_live_temps(&mut frame, tc.finally_op);
                // zval_ptr_dtor runs synchronously, so those destructors have
                // finished before the finally block's first op
                self.run_dtors_keep_exception();
                frame.ip = tc.finally_op;
                with_gen(o, |g| {
                    g.frame = Some(frame);
                    g.forced_close = true;
                    g.send_target = Operand::Unused;
                });
                let saved = self.exception.take();
                self.gen_resume(o, None, None);
                if let Some(prev) = saved {
                    match self.exception.clone() {
                        Some(cur) => super::errors::set_previous(&cur, &prev),
                        None => self.exception = Some(prev),
                    }
                }
                self.gen_close(o);
                self.report_shutdown_exception();
                return;
            } else if op_num < tc.finally_end
                && let Operand::Tmp(t) = oa.ops[tc.finally_end as usize].op1
            {
                frame.slots[t as usize] = Zval::Undef;
            }
            cur = i.checked_sub(1);
        }
        // A generator without an enclosing finally still owns unfinished
        // calls. Retire their arguments in Zend's inner-to-outer stack order
        // before releasing the rest of the parked frame.
        while let Some(call) = frame.calls.pop() {
            drop(call);
        }
        drop(frame);
        self.gen_close(o);
    }

    /// A `NEW` whose `DO_FCALL` has not run yet. `zend_object_store_ctor_failed`
    /// skips the destructor.
    fn mark_unfinished_ctors(frame: &Frame) {
        let Some(oa) = &frame.oa else { return };
        let op_num = frame.ip;
        for op in &oa.ops {
            if op.code != Opcode::New || op_num >= op.jmp {
                continue;
            }
            let Operand::Tmp(t) = op.result else { continue };
            if let Some(Zval::Obj(o)) = frame.slots.get(t as usize) {
                o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
            }
        }
        for c in &frame.calls {
            if c.is_ctor
                && let Some(o) = &c.this
            {
                o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
            }
        }
    }

    /// Release the temps a suspended generator frame still holds
    /// (`cleanup_live_vars`: its live ranges are exactly the slots the op
    /// array has defined at this point). CVs stay, as Zend keeps them until
    /// `zend_generator_close` frees the frame.
    fn cleanup_live_temps(frame: &mut Frame, finally_op: u32) {
        let Some(oa) = frame.oa.clone() else { return };
        let op_num = frame.ip as usize;
        for (&t, &def) in &oa.tmp_def {
            if def >= op_num {
                continue;
            }
            // `cleanup_live_vars`: free only a range that ends at or before
            // the finally. A temp the finally (or an enclosing FAST_RET)
            // still reads is live.
            let mut last = def;
            for (i, op) in oa.ops.iter().enumerate() {
                if matches!(op.op1, Operand::Tmp(x) if x == t)
                    || matches!(op.op2, Operand::Tmp(x) if x == t)
                    || matches!(op.result, Operand::Tmp(x) if x == t)
                {
                    last = i;
                }
            }
            if last >= finally_op as usize {
                continue;
            }
            if let Some(v) = frame.slots.get_mut(t as usize)
                && !v.is_undef()
            {
                *v = Zval::Undef;
            }
        }
        // ZEND_LIVE_LOOP: an abandoned foreach releases its iterator (and the
        // array it walks) here, so its elements' destructors run before the
        // finally block, not after it (bug #71980). A loop whose FE_FREE is
        // past the finally is still running and stays.
        let bound = frame.ip.saturating_sub(1);
        let iter_tmps: Vec<u32> = frame
            .iters()
            .iter()
            .filter(|(t, _)| {
                // live range `[FeResetR, FeFree)` still covering the op
                let start = oa.ops.iter().position(|op| {
                    matches!(op.result, Operand::Tmp(r) if r == *t)
                        && matches!(op.code, Opcode::FeResetR | Opcode::FeResetRw)
                });
                let end = oa.ops.iter().position(|op| {
                    op.code == Opcode::FeFree && matches!(op.op1, Operand::Tmp(r) if r == *t)
                });
                matches!((start, end), (Some(s), Some(e))
                    if s as u32 <= bound && bound < e as u32 && (e as u32) <= finally_op)
            })
            .map(|(t, _)| *t)
            .collect();
        for t in iter_tmps {
            if let Some(cold) = frame.cold.as_deref_mut() {
                cold.iters.retain(|(s, _)| *s != t);
            }
            if let Some(v) = frame.slots.get_mut(t as usize) {
                *v = Zval::Undef;
            }
        }
        // cleanup_unfinished_calls: args already pushed for a call the
        // generator never made (`var_dump(new Dtor, yield)`)
        while let Some(call) = frame.calls.pop() {
            drop(call);
        }
    }

    fn report_shutdown_exception(&mut self) {
        if self.exception.is_some() && self.frames.len() <= 1 && self.in_shutdown {
            self.uncaught_exception();
        }
    }

    /// `zend_generator_close`.
    fn gen_close(&mut self, o: &ZObj) {
        let f = with_gen(o, |g| {
            g.state = GenState::Finished;
            g.value = Zval::Null;
            g.key = Zval::Null;
            g.delegate = None;
            g.child = None;
            g.parent = None;
            g.frame.clone()
        })
        .flatten();
        // zend_generator_close cleans the frame up before freeing it, so a
        // destructor the finally block left pending runs here (bug #71980)
        drop(f);
        if crate::object::dtors_pending() {
            self.run_dtors();
        }
        let f = with_gen(o, |g| g.frame.take()).flatten();
        drop(f);
    }

    /// FAST_RET with neither a return address nor an exception: a forced
    /// close finished a finally block; continue outward or end the generator.
    pub(crate) fn finish_forced_finally(&mut self, fi: usize, op: &Op, ip: u32) {
        let oa = self.frames[fi].oa.clone().unwrap();
        let outer = if op.ext == 0 {
            None
        } else {
            Some(op.ext as usize - 1)
        };
        if !self.dispatch_try_catch_finally(fi, &oa, outer, ip) {
            let f = self.frames.pop().unwrap();
            self.generator_frame_unwound(f);
        }
    }

    pub(crate) fn in_forced_close(&self, fi: usize) -> bool {
        match Self::frame_gen(&self.frames[fi]) {
            Some(g) => with_gen(&g, |gd| gd.forced_close).unwrap_or(false),
            None => false,
        }
    }

    /// GENERATOR_RETURN.
    pub(crate) fn op_generator_return(&mut self, fi: usize, op: &Op) {
        let v = self.rd(fi, op.op1);
        let f = self.frames.pop().unwrap();
        self.generator_returned(f, v);
    }

    pub(crate) fn generator_returned(&mut self, f: Frame, v: Zval) {
        let mut placeholder = false;
        if let Some(g) = Self::frame_gen(&f) {
            // a `yield from` still suspended on this generator keeps the last
            // yielded value (`zend_generator_update_current` copies it before
            // the finished generator drops its own)
            let (value, key, parent) = with_gen(&g, |gd| {
                (
                    gd.value.clone(),
                    gd.key.clone(),
                    gd.parent.as_ref().and_then(|w| w.upgrade()),
                )
            })
            .unwrap_or((Zval::Null, Zval::Null, None));
            let parent = parent.map(ZObj::from_rc);
            if let Some(p) = &parent {
                with_gen(p, |pd| {
                    if let Some(Delegate::Gen(inner)) = &pd.delegate
                        && ZObj::ptr_eq(inner, &g)
                    {
                        pd.value = value;
                        pd.key = key;
                    }
                });
            }
            // ZEND_GENERATOR_RETURN leaves EG(current_execute_data) on the
            // delegator's `execute_fake` placeholder while the delegate's
            // frame (and its CVs' destructors) is cleaned up
            placeholder = parent.as_ref().is_some_and(|p| {
                self.frames
                    .last()
                    .and_then(Self::frame_gen)
                    .is_some_and(|g| ZObj::ptr_eq(&g, p))
            });
            if placeholder && let Some(p) = self.frames.last_mut() {
                p.flags |= fflags::PLACEHOLDER;
            }
            with_gen(&g, |gd| {
                gd.retval = v;
                gd.returned = true;
                gd.state = GenState::Finished;
                // `value`/`key` keep the last yielded element: a delegating
                // generator whose leaf returned reads them (update_current
                // copies them into the new root)
                gd.delegate = None;
                gd.child = None;
                gd.parent = None;
            });
        }
        drop(f);
        if crate::object::dtors_pending() {
            self.run_dtors();
        }
        if placeholder && let Some(p) = self.frames.last_mut() {
            p.flags &= !fflags::PLACEHOLDER;
        }
    }

    /// A generator frame was unwound by an exception / exit.
    pub(crate) fn generator_frame_unwound(&mut self, f: Frame) {
        if let Some(g) = Self::frame_gen(&f) {
            with_gen(&g, |gd| {
                gd.state = GenState::Finished;
                gd.value = Zval::Null;
                gd.key = Zval::Null;
                gd.delegate = None;
                gd.child = None;
                gd.parent = None;
            });
        }
        drop(f);
    }

    /// YIELD FROM: delegate to an array / Traversable / generator.
    pub(crate) fn op_yield_from(&mut self, fi: usize, op: &Op) {
        let ip = self.frames[fi].ip - 1;
        let Some(g) = Self::frame_gen(&self.frames[fi]) else {
            return;
        };
        let has_delegate = with_gen(&g, |gd| gd.delegate.is_some()).unwrap();
        if !has_delegate {
            if self.in_forced_close(fi) {
                self.plain_error("Cannot use \"yield from\" in a force-closed generator");
                return;
            }
            let v = self.rd(fi, op.op1);
            let d = match v {
                Zval::Arr(a) => Delegate::Array { arr: a, pos: 0 },
                Zval::Obj(o) if Self::is_generator(&o) => {
                    if crate::object::ZObj::ptr_eq(&o, &g) {
                        self.plain_error(
                            "Impossible to yield from the Generator being currently run",
                        );
                        return;
                    }
                    if Self::gen_state(&o) == GenState::Finished && Self::gen_retval(&o).is_none() {
                        self.plain_error("Generator passed to yield from was aborted without proper return and is unable to continue");
                        return;
                    }
                    Delegate::Gen(o)
                }
                Zval::Obj(o) if o.ce().is_subclass_of_name(b"traversable") => {
                    let it = match self.get_iterator(&o) {
                        Some(i) => i,
                        None => return,
                    };
                    // zend_generator_iterator_* resume a Generator directly, so
                    // driving one through Generator->next() would put frames in
                    // the trace that Zend never has; delegate to it instead
                    if Self::is_generator(&it) {
                        Delegate::Gen(it)
                    } else {
                        Delegate::Iter {
                            obj: it,
                            started: false,
                        }
                    }
                }
                _ => {
                    self.plain_error("Can use \"yield from\" only with arrays and Traversables");
                    return;
                }
            };
            if let Delegate::Gen(inner) = &d {
                with_gen(inner, |gd| gd.parent = Some(g.downgrade()));
                with_gen(&g, |gd| gd.child = Some(inner.downgrade()));
            }
            with_gen(&g, |gd| gd.delegate = Some(d));
        } else if let Operand::Tmp(_) = op.op1 {
            // operand was consumed on first execution
        }
        // advance the delegate and yield its current element
        let d = with_gen(&g, |gd| gd.delegate.take()).unwrap().unwrap();
        let (next, d): (Option<(Zval, Zval)>, Option<Delegate>) = match d {
            Delegate::Array { arr, mut pos } => {
                pos = arr.valid_pos(pos);
                match arr.entry_at(pos) {
                    Some((k, v)) => {
                        let item = (k.to_zval(), v.deref());
                        (
                            Some(item),
                            Some(Delegate::Array {
                                arr: arr.clone(),
                                pos: pos + 1,
                            }),
                        )
                    }
                    None => (None, None),
                }
            }
            Delegate::Gen(inner) => {
                if Self::gen_state(&inner) == GenState::Finished {
                    // already returned: the expression is its return value
                    // (the handler's `Z_ISUNDEF(new_gen->retval)` check)
                    let rv = Self::gen_retval(&inner).unwrap_or(Zval::Null);
                    self.set(fi, op.result, rv);
                    return;
                }
                // Park the delegating generator on the child and let
                // `gen_resume` step into it, instead of recursing here.
                with_gen(&g, |gd| {
                    gd.delegate = Some(Delegate::Gen(inner.clone()));
                    gd.do_init = true;
                    gd.send_target = op.result;
                    gd.state = GenState::Suspended;
                });
                self.frames[fi].ip = ip + 1;
                let mut f = self.frames.pop().unwrap();
                f.flags &= !fflags::NESTED;
                with_gen(&g, |gd| gd.frame = Some(f));
                return;
            }
            Delegate::Iter { obj, started } => {
                if !started {
                    self.call_traversable_method(&obj, b"rewind");
                } else {
                    self.call_traversable_method(&obj, b"next");
                }
                if self.exception.is_some() {
                    return;
                }
                let valid = self.call_traversable_method(&obj, b"valid");
                if self.exception.is_some() {
                    return;
                }
                if !valid.is_some_and(|v| super::ops::truthy(&v)) {
                    (None, None)
                } else {
                    let v = self
                        .call_traversable_method(&obj, b"current")
                        .unwrap_or(Zval::Null);
                    let k = self
                        .call_traversable_method(&obj, b"key")
                        .unwrap_or(Zval::Null);
                    if self.exception.is_some() {
                        return;
                    }
                    (Some((k, v)), Some(Delegate::Iter { obj, started: true }))
                }
            }
        };
        match next {
            None => {
                // delegation done: yield from evaluates to null (arrays/iterators)
                self.set(fi, op.result, Zval::Null);
            }
            Some((k, v)) => {
                with_gen(&g, |gd| gd.delegate = d);
                // `opline` stays on the YIELD_FROM op; `gen_resume` steps back
                // onto it, so the stored ip is already the next op
                self.frames[fi].ip = ip + 1;
                let mut f = self.frames.pop().unwrap();
                f.flags &= !fflags::NESTED;
                with_gen(&g, |gd| {
                    gd.value = v;
                    gd.key = k;
                    gd.send_target = op.result;
                    gd.state = GenState::Suspended;
                    gd.frame = Some(f);
                });
            }
        }
    }

    /// Resolve IteratorAggregate chains to an Iterator object.
    pub fn get_iterator(&mut self, o: &ZObj) -> Option<ZObj> {
        let mut cur = o.clone();
        let mut guard = 0;
        loop {
            if cur.ce().is_subclass_of_name(b"iterator")
                || Self::is_generator(&cur)
                || crate::builtins::classes::has_native_iterator(&cur)
            {
                return Some(cur);
            }
            if crate::builtins::datetime::uses_native_period_iterator(&cur) {
                return crate::builtins::datetime::native_period_iterator(self, cur);
            }
            if cur.ce().is_subclass_of_name(b"iteratoraggregate") {
                let r =
                    self.call_method_by_name(&Zval::Obj(cur.clone()), b"getiterator", vec![])?;
                match r {
                    Zval::Obj(n) if n.ce().is_subclass_of_name(b"traversable") => {
                        cur = n;
                    }
                    _ => {
                        if self.exception.is_none() {
                            self.throw_error(
                                "Exception",
                                format!(
                                    "Objects returned by {}::getIterator() must be traversable or implement interface Iterator",
                                    cur.class_name().c_str()
                                ),
                            );
                        }
                        return None;
                    }
                }
                guard += 1;
                if guard > 1000 {
                    return None;
                }
                continue;
            }
            return Some(cur);
        }
    }

    fn call_traversable_method(&mut self, iterator: &ZObj, method: &[u8]) -> Option<Zval> {
        if crate::builtins::datetime::is_native_period_iterator(iterator) {
            crate::builtins::datetime::period_iter_call(self, iterator, method)
        } else {
            self.call_method_by_name(&Zval::Obj(iterator.clone()), method, vec![])
        }
    }

    /// Iterate any Traversable, calling `f(vm, key, value)`; stop when it returns false.
    pub fn iterate_object(&mut self, o: &ZObj, f: &mut dyn FnMut(&mut Vm, Zval, Zval) -> bool) {
        self.iterate_object_with_key(o, |_| true, f);
    }

    /// A consumer may need the current value without calling a user-defined `key()`.
    pub(crate) fn iterate_object_with_key(
        &mut self,
        o: &ZObj,
        wants_key: impl Fn(&Zval) -> bool,
        f: &mut dyn FnMut(&mut Vm, Zval, Zval) -> bool,
    ) {
        let Some(it) = self.get_iterator(o) else {
            return;
        };
        if Self::is_generator(&it) {
            // `zend_generator_get_iterator` + `zend_generator_rewind`
            if Self::gen_state(&it) == GenState::Finished {
                self.throw_error("Exception", "Cannot traverse an already closed generator");
                return;
            }
            let _wrapper = IterHandle::take();
            if Self::gen_state(&it) != GenState::Created && Self::gen_mark_advanced_peek(&it) {
                self.throw_error(
                    "Exception",
                    "Cannot rewind a generator that was already run",
                );
                return;
            }
            self.gen_ensure_initialized(&it);
            let mut first = true;
            loop {
                if self.exception.is_some() {
                    return;
                }
                if !first {
                    self.gen_next(&it);
                    if self.exception.is_some() {
                        return;
                    }
                }
                first = false;
                if Self::gen_state(&it) == GenState::Finished {
                    return;
                }
                let (v, k) = Self::gen_current(&it);
                if !f(self, k, v) {
                    return;
                }
            }
        }
        if let Some(()) = crate::builtins::classes::native_iterate(self, &it, f) {
            return;
        }
        self.call_traversable_method(&it, b"rewind");
        loop {
            if self.exception.is_some() {
                return;
            }
            let valid = self.call_traversable_method(&it, b"valid");
            if self.exception.is_some() || !valid.is_some_and(|v| super::ops::truthy(&v)) {
                return;
            }
            let v = self
                .call_traversable_method(&it, b"current")
                .unwrap_or(Zval::Null);
            if self.exception.is_some() {
                return;
            }
            let k = if wants_key(&v) {
                self.call_traversable_method(&it, b"key")
                    .unwrap_or(Zval::Null)
            } else {
                Zval::Null
            };
            if self.exception.is_some() {
                return;
            }
            if !f(self, k, v) {
                return;
            }
            self.call_traversable_method(&it, b"next");
        }
    }
}

#[allow(dead_code)]
fn _key(_: Key) {}
