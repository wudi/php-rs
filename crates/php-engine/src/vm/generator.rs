//! Generators (`generators.c`). A suspended generator owns its frame;
//! resuming pushes the frame back onto the stack and runs a nested execute
//! until the next YIELD (which moves the frame back) or the end.

use crate::array::ArrayHandle;

use super::{Frame, Vm, fflags};
use crate::array::Key;
use crate::object::{Extra, IterHandle, WeakZObj, ZObj, ZObject};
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
    /// `generator->func`: survives the frame so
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
    /// GENERATOR_DO_INIT: the next resumption must not advance a delegate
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
    /// GENERATOR_FORCED_CLOSE: running finally blocks from the dtor
    pub forced_close: bool,
    /// exception injected by `Generator::throw` into this generator
    /// (`generator_throw_exception` targets the innermost one)
    pub pending_throw: Option<ZObj>,
    /// the Closure object this generator was invoked as. Released with the
    /// generator object, not when its frame finishes (`generator_free_storage`)
    pub closure: Option<ZObj>,
}

/// `GENERATOR_FORCED_CLOSE` on generators parked on a fiber that is
/// being destroyed. Their `finally` still runs, but `yield` / `yield from`
/// in it is an error (GH-9916).
pub fn mark_frames_forced_close(frames: &[Frame]) {
    for f in frames {
        let Some(g) = f.generator().and_then(|w| w.upgrade()).map(ZObj::from_rc) else {
            continue;
        };
        with_gen(&g, |gd| gd.forced_close = true);
    }
}

fn with_gen<R>(o: &ZObject, f: impl FnOnce(&mut GeneratorData) -> R) -> Option<R> {
    match &mut *o.extra.borrow_mut() {
        Extra::Generator(g) => Some(f(g)),
        _ => None,
    }
}

/// A single request-local shortcut for a fully parked delegation chain.
/// The suspended generators own the logical caller chain. These weak
/// endpoints are valid only until a participant resumes or a link changes.
/// A non-delegating generator other than the leaf cannot be on the chain.
pub(super) struct ParkedChain {
    root: WeakZObj,
    leaf: WeakZObj,
}

/// A main-stack resume pins the root and leaf in gen_resume_inner. The
/// strong delegate links between them own the suspended callers and slots.
/// The insertion point is relative to the main stack, before the leaf.
pub(super) struct ActiveDelegation {
    chain: ParkedChain,
    base: usize,
}

// Keep short template delegation chains inline. Deep chains can still spill.
type Parents = smallvec::SmallVec<[ZObj; 8]>;

fn plain(v: &Zval) -> bool {
    matches!(
        v,
        Zval::Null | Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Str(_)
    )
}

/// Evaluate a short chain ending in the yield key. Each temporary is
/// consumed by the next instruction, so no intermediate slot stays live.
/// The fetch has not committed yet. Read its new key and never read the
/// previous iteration's value CV.
fn computed_array_key(
    frame: &Frame,
    mut ip: usize,
    key_cv: Operand,
    value_cv: Operand,
    key: &Key,
) -> Option<(usize, i64)> {
    let (Operand::Cv(_), Key::Int(index)) = (key_cv, key) else {
        return None;
    };
    let oa = frame.oa()?;
    let mut input = key_cv;
    let mut number = *index;
    let fetch = oa.ops.get(ip)?;
    if fetch.code == Opcode::FetchObjR {
        let (Operand::Unused, Operand::Const(_), Operand::Tmp(dst)) =
            (fetch.op1, fetch.op2, fetch.result)
        else {
            return None;
        };
        let object = frame.this.as_ref()?;
        if !frame.slots[dst as usize].is_undef()
            || object.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0
        {
            return None;
        }
        let scope = frame.scope();
        let slot = oa.property_cache.get(fetch.ext, object.ce().id, scope)?;
        let Zval::Long(base) = object.props.borrow()[slot] else {
            return None;
        };
        input = fetch.result;
        number = base;
        ip += 1;
    }
    for _ in 0..2 {
        let op = oa.ops.get(ip)?;
        let (Opcode::Add | Opcode::Sub, Operand::Tmp(dst)) = (op.code, op.result) else {
            return None;
        };
        if !frame.slots[dst as usize].is_undef() {
            return None;
        }
        let other = if op.op1 == input {
            op.op2
        } else if op.op2 == input {
            op.op1
        } else {
            return None;
        };
        let rhs = if other == key_cv {
            *index
        } else if other == value_cv {
            return None;
        } else {
            super::execute::local_or_literal_int(&frame.slots, &oa.literals, other)?
        };
        number = match op.code {
            Opcode::Add => number.checked_add(rhs)?,
            _ if op.op1 == input => number.checked_sub(rhs)?,
            _ => rhs.checked_sub(number)?,
        };
        ip += 1;
        input = op.result;
        let next = oa.ops.get(ip)?;
        if next.code == Opcode::Yield && next.op2 == input {
            return Some((ip, number));
        }
    }
    None
}

#[cfg(test)]
thread_local! {
    static PARKED_ARRAY_YIELDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl GeneratorData {
    fn publish_yield(&mut self, key: Option<Zval>, value: Zval, target: Operand) {
        match key {
            Some(k) => {
                if let Zval::Long(l) = k
                    && l > self.largest_int_key
                {
                    self.largest_int_key = l;
                }
                self.key = k;
            }
            None => {
                self.largest_int_key += 1;
                self.key = Zval::Long(self.largest_int_key);
            }
        }
        self.value = value;
        self.send_target = target;
        self.state = GenState::Suspended;
    }

    /// Read an immediately available yield without running PHP. Neither the
    /// read nor replacing the previous key/value may invoke user code.
    fn yield_parked(&mut self) -> bool {
        if self.forced_close
            || self.pending_throw.is_some()
            || !(plain(&self.value)
                || matches!(&self.value, Zval::Obj(o) if o.is_buffered_and_shared()))
            || !plain(&self.key)
        {
            return false;
        }
        let Some(frame) = self.frame.as_mut() else {
            return false;
        };
        if let Some(Delegate::Array { arr, pos }) = &mut self.delegate {
            // YIELD_FROM leaves ip at the following instruction until the
            // delegate is exhausted. Keep its snapshot and cursor in place.
            let next = arr.valid_pos(*pos);
            let Some(Some((key, value))) = arr.query_entry_at(next, |key, value| {
                (plain(value) || matches!(value, Zval::Obj(_)))
                    .then(|| (key.to_zval(), value.clone()))
            }) else {
                return false;
            };
            self.key = key;
            self.value = value;
            *pos = next + 1;
            return true;
        }
        if self.delegate.is_some() {
            return false;
        }
        let Some(oa) = frame.func.op_array() else {
            return false;
        };
        let mut ip = frame.ip as usize;
        // A discarded yield expression has a FREE for its null send slot.
        // Validate the whole sequence before changing either slot or ip.
        let free = match oa.ops.get(ip) {
            Some(op) if op.code == Opcode::Free => {
                let Operand::Tmp(i) = op.op1 else {
                    return false;
                };
                if !matches!(frame.slots[i as usize], Zval::Null) {
                    return false;
                }
                ip += 1;
                Some(i as usize)
            }
            _ => None,
        };
        let Some(op) = oa.ops.get(ip) else {
            return false;
        };
        if op.code == Opcode::Jmp {
            let jump = op.jmp as usize;
            if self.yield_array_loop(jump, free) {
                return true;
            }
            return self.yield_int_loop(ip, free);
        }
        if matches!(op.code, Opcode::Add | Opcode::Sub | Opcode::Mul) {
            if self.yield_numeric(ip, free) {
                return true;
            }
            return self.yield_int_loop(ip, free);
        }
        if matches!(
            op.code,
            Opcode::PreInc
                | Opcode::PostInc
                | Opcode::PreDec
                | Opcode::PostDec
                | Opcode::Assign
                | Opcode::AssignOp
        ) {
            return self.yield_int_loop(ip, free);
        }
        if op.code != Opcode::Yield || op.ext & 1 != 0 {
            return false;
        }
        let result = match op.result {
            Operand::Unused => None,
            Operand::Tmp(i) if matches!(frame.slots[i as usize], Zval::Undef | Zval::Null) => {
                Some(i as usize)
            }
            _ => return false,
        };
        let read = |operand| {
            match operand {
                Operand::Const(i) => Some(&oa.literals[i as usize]),
                Operand::Cv(i) => Some(&frame.slots[i as usize]),
                _ => None,
            }
            .filter(|v| plain(v))
        };
        let value = match op.op1 {
            Operand::Unused => Zval::Null,
            operand => {
                let Some(v) = read(operand) else { return false };
                v.clone()
            }
        };
        let key = match op.op2 {
            Operand::Unused => None,
            operand => {
                let Some(k) = read(operand) else { return false };
                Some(k.clone())
            }
        };
        if let Some(i) = free {
            frame.slots[i] = Zval::Undef;
        }
        if let Some(i) = result {
            frame.slots[i] = Zval::Null;
        }
        frame.ip = ip as u32 + 1;
        let target = op.result;
        self.publish_yield(key, value, target);
        true
    }

    #[inline(never)]
    fn yield_numeric(&mut self, numeric_ip: usize, free: Option<usize>) -> bool {
        let frame = self.frame.as_mut().unwrap();
        let oa = frame.func.op_array().unwrap();
        let numeric = &oa.ops[numeric_ip];
        let Operand::Tmp(tmp) = numeric.result else {
            return false;
        };
        if !matches!(frame.slots.get(tmp as usize), Some(Zval::Undef)) {
            return false;
        }
        // Share normal arithmetic, including overflow promotion. Exclude
        // consuming operands, references, conversions and extension calls.
        let input = |operand| match operand {
            Operand::Cv(i) => frame.slots.get(i as usize),
            Operand::Const(i) => oa.literals.get(i as usize),
            _ => None,
        };
        let (Some(left), Some(right)) = (input(numeric.op1), input(numeric.op2)) else {
            return false;
        };
        let Some(value) = super::ops::plain_numeric_result(numeric.code, left, right) else {
            return false;
        };
        let ip = numeric_ip + 1;
        let Some(op) = oa.ops.get(ip) else {
            return false;
        };
        if op.code != Opcode::Yield
            || op.ext & 1 != 0
            || op.op1 != Operand::Tmp(tmp)
            || op.result == Operand::Tmp(tmp)
        {
            return false;
        }
        let result = match op.result {
            Operand::Unused => None,
            Operand::Tmp(i) if matches!(frame.slots[i as usize], Zval::Undef | Zval::Null) => {
                Some(i as usize)
            }
            _ => return false,
        };
        let read = |operand| {
            match operand {
                Operand::Const(i) => Some(&oa.literals[i as usize]),
                Operand::Cv(i) => Some(&frame.slots[i as usize]),
                _ => None,
            }
            .filter(|v| plain(v))
        };
        let key = match op.op2 {
            Operand::Unused => None,
            operand => {
                let Some(v) = read(operand) else { return false };
                Some(v.clone())
            }
        };
        #[cfg(feature = "vm-profile")]
        if numeric.code == Opcode::Add && matches!(value, Zval::Long(_)) {
            crate::vm_profile::count(|c| &c.parked_integer_adds);
        } else {
            crate::vm_profile::count(|c| &c.parked_other_numeric);
        }
        if let Some(i) = free {
            frame.slots[i] = Zval::Undef;
        }
        if let Some(i) = result {
            frame.slots[i] = Zval::Null;
        }
        frame.ip = ip as u32 + 1;
        let target = op.result;
        self.publish_yield(key, value, target);
        true
    }

    /// Recognize a back edge to a by-value array fetch followed by a
    /// yield of its value and optional key. Validate the entire step
    /// before committing the iterator position, CVs or suspension point.
    fn yield_array_loop(&mut self, fetch_ip: usize, free: Option<usize>) -> bool {
        let frame = self.frame.as_mut().unwrap();
        let ops = &frame.oa().unwrap().ops;
        let Some(fetch) = ops.get(fetch_ip) else {
            return false;
        };
        let (Opcode::FeFetchR, Operand::Tmp(iter), Operand::Cv(value_cv)) =
            (fetch.code, fetch.op1, fetch.op2)
        else {
            return false;
        };
        // The CV and the previous yield may release two owners of the
        // same object. Leave final releases and GC registration to the VM.
        let old = &frame.slots[value_cv as usize];
        if !(plain(old)
            || matches!(old, Zval::Obj(o) if o.is_buffered_and_shared() && o.refcount() > 2))
        {
            return false;
        }
        let mut ip = fetch_ip + 1;
        let key_cv = match fetch.result {
            Operand::Unused => Operand::Unused,
            Operand::Tmp(key) => {
                let Some(assign) = ops.get(ip) else {
                    return false;
                };
                let Operand::Cv(dest) = assign.op1 else {
                    return false;
                };
                if assign.code != Opcode::Assign
                    || assign.op2 != fetch.result
                    || !assign.result.is_unused()
                    || dest == value_cv
                    || !frame.slots[key as usize].is_undef()
                    || !plain(&frame.slots[dest as usize])
                {
                    return false;
                }
                ip += 1;
                assign.op1
            }
            _ => return false,
        };
        let Some((slot, super::iter::FeIter::Arr { arr, pos })) = frame.iters().last() else {
            return false;
        };
        if *slot != iter {
            return false;
        }
        let next = arr.valid_pos(*pos);
        let Some(Some((ip, result, key, yielded, value))) =
            arr.query_entry_at(next, |key, value| {
                if !plain(value) && !matches!(value, Zval::Obj(_)) {
                    return None;
                }
                let (ip, yielded) = if ops.get(ip)?.code == Opcode::Yield {
                    if ops[ip].op2 != key_cv {
                        return None;
                    }
                    (ip, (!key_cv.is_unused()).then(|| key.to_zval()))
                } else {
                    let (ip, number) = computed_array_key(frame, ip, key_cv, fetch.op2, key)?;
                    (ip, Some(Zval::Long(number)))
                };
                let op = &ops[ip];
                if op.ext & 1 != 0 || op.op1 != fetch.op2 {
                    return None;
                }
                let result = match op.result {
                    Operand::Unused => None,
                    Operand::Tmp(i)
                        if matches!(frame.slots[i as usize], Zval::Undef | Zval::Null) =>
                    {
                        Some(i as usize)
                    }
                    _ => return None,
                };
                // Clone an object only after every guard has succeeded.
                let key = (!key_cv.is_unused()).then(|| key.to_zval());
                Some((ip, result, key, yielded, value.clone()))
            })
        else {
            return false;
        };
        let target = ops[ip].result;
        let super::iter::FeIter::Arr { pos, .. } =
            &mut frame.cold_mut().iters.last_mut().unwrap().1
        else {
            unreachable!()
        };
        *pos = next + 1;
        if let Some(i) = free {
            frame.slots[i] = Zval::Undef;
        }
        frame.slots[value_cv as usize] = value.clone();
        if let (Operand::Cv(i), Some(key)) = (key_cv, key) {
            frame.slots[i as usize] = key;
        }
        if let Some(i) = result {
            frame.slots[i] = Zval::Null;
        }
        frame.ip = ip as u32 + 1;
        #[cfg(test)]
        PARKED_ARRAY_YIELDS.set(PARKED_ARRAY_YIELDS.get() + 1);
        self.publish_yield(yielded, value, target);
        true
    }

    /// Advance a parked generator across a short straight-line pure-integer loop
    /// step (e.g. `for ($group = 0; $group < $groups; $group++) { $base = ...; yield $base; }`)
    /// directly in place without lifting the frame or invalidating `parked_chain`.
    /// Validates and stages every write before committing at `Opcode::Yield`.
    #[inline(never)]
    fn yield_int_loop(&mut self, start_ip: usize, free: Option<usize>) -> bool {
        let frame = self.frame.as_mut().unwrap();
        let oa = frame.func.op_array().unwrap();
        let ops = &oa.ops;
        let literals = &oa.literals;

        let mut cv_writes: smallvec::SmallVec<[(u32, i64); 4]> = smallvec::SmallVec::new();
        let mut tmp_vals: smallvec::SmallVec<[(u32, i64); 6]> = smallvec::SmallVec::new();
        let mut ip = start_ip;

        let read_int =
            |operand: Operand, cv_writes: &[(u32, i64)], tmp_vals: &[(u32, i64)]| -> Option<i64> {
                match operand {
                    Operand::Const(i) => match literals.get(i as usize)? {
                        Zval::Long(n) => Some(*n),
                        _ => None,
                    },
                    Operand::Cv(c) => {
                        if let Some(&(_, v)) = cv_writes.iter().rev().find(|&&(k, _)| k == c) {
                            return Some(v);
                        }
                        match frame.slots.get(c as usize)? {
                            Zval::Long(n) => Some(*n),
                            _ => None,
                        }
                    }
                    Operand::Tmp(t) => tmp_vals
                        .iter()
                        .rev()
                        .find(|&&(k, _)| k == t)
                        .map(|&(_, v)| v),
                    _ => None,
                }
            };

        let set_cv =
            |cv_writes: &mut smallvec::SmallVec<[(u32, i64); 4]>, c: u32, v: i64| -> bool {
                let Some(slot) = frame.slots.get(c as usize) else {
                    return false;
                };
                if !matches!(
                    slot,
                    Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                ) {
                    return false;
                }
                if let Some(entry) = cv_writes.iter_mut().find(|(k, _)| *k == c) {
                    entry.1 = v;
                } else {
                    cv_writes.push((c, v));
                }
                true
            };

        let set_tmp =
            |tmp_vals: &mut smallvec::SmallVec<[(u32, i64); 6]>, t: u32, v: i64| -> bool {
                let Some(slot) = frame.slots.get(t as usize) else {
                    return false;
                };
                if !slot.is_undef() && free != Some(t as usize) {
                    return false;
                }
                if let Some(entry) = tmp_vals.iter_mut().find(|(k, _)| *k == t) {
                    entry.1 = v;
                } else {
                    tmp_vals.push((t, v));
                }
                true
            };

        for _ in 0..16 {
            let Some(op) = ops.get(ip) else {
                return false;
            };
            match op.code {
                Opcode::Nop => {
                    ip += 1;
                }
                Opcode::Free => {
                    let Operand::Tmp(t) = op.op1 else {
                        return false;
                    };
                    if !tmp_vals.iter().any(|&(k, _)| k == t) {
                        return false;
                    }
                    ip += 1;
                }
                Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
                    let Operand::Cv(c) = op.op1 else {
                        return false;
                    };
                    let Some(cur) = read_int(op.op1, &cv_writes, &tmp_vals) else {
                        return false;
                    };
                    let next = if matches!(op.code, Opcode::PreInc | Opcode::PostInc) {
                        cur.checked_add(1)
                    } else {
                        cur.checked_sub(1)
                    };
                    let Some(next) = next else { return false };
                    if !set_cv(&mut cv_writes, c, next) {
                        return false;
                    }
                    if let Operand::Tmp(r) = op.result {
                        let out = if matches!(op.code, Opcode::PostInc | Opcode::PostDec) {
                            cur
                        } else {
                            next
                        };
                        if !set_tmp(&mut tmp_vals, r, out) {
                            return false;
                        }
                    }
                    ip += 1;
                }
                Opcode::Add
                | Opcode::Sub
                | Opcode::Mul
                | Opcode::BwAnd
                | Opcode::BwOr
                | Opcode::BwXor => {
                    let Operand::Tmp(r) = op.result else {
                        return false;
                    };
                    let (Some(a), Some(b)) = (
                        read_int(op.op1, &cv_writes, &tmp_vals),
                        read_int(op.op2, &cv_writes, &tmp_vals),
                    ) else {
                        return false;
                    };
                    let res = match op.code {
                        Opcode::Add => a.checked_add(b),
                        Opcode::Sub => a.checked_sub(b),
                        Opcode::Mul => a.checked_mul(b),
                        Opcode::BwAnd => Some(a & b),
                        Opcode::BwOr => Some(a | b),
                        Opcode::BwXor => Some(a ^ b),
                        _ => None,
                    };
                    let Some(res) = res else { return false };
                    if !set_tmp(&mut tmp_vals, r, res) {
                        return false;
                    }
                    ip += 1;
                }
                Opcode::Assign => {
                    let Operand::Cv(c) = op.op1 else {
                        return false;
                    };
                    let Some(val) = read_int(op.op2, &cv_writes, &tmp_vals) else {
                        return false;
                    };
                    if !set_cv(&mut cv_writes, c, val) {
                        return false;
                    }
                    if let Operand::Tmp(r) = op.result
                        && !set_tmp(&mut tmp_vals, r, val)
                    {
                        return false;
                    }
                    ip += 1;
                }
                Opcode::AssignOp => {
                    let Operand::Cv(c) = op.op1 else {
                        return false;
                    };
                    let (Some(a), Some(b)) = (
                        read_int(op.op1, &cv_writes, &tmp_vals),
                        read_int(op.op2, &cv_writes, &tmp_vals),
                    ) else {
                        return false;
                    };
                    let res = match super::paths::opcode_from_ext(op.ext) {
                        Opcode::Add => a.checked_add(b),
                        Opcode::Sub => a.checked_sub(b),
                        Opcode::Mul => a.checked_mul(b),
                        _ => None,
                    };
                    let Some(res) = res else { return false };
                    if !set_cv(&mut cv_writes, c, res) {
                        return false;
                    }
                    if let Operand::Tmp(r) = op.result
                        && !set_tmp(&mut tmp_vals, r, res)
                    {
                        return false;
                    }
                    ip += 1;
                }
                Opcode::IsSmaller
                | Opcode::IsSmallerOrEqual
                | Opcode::IsIdentical
                | Opcode::IsNotIdentical
                | Opcode::IsEqual
                | Opcode::IsNotEqual => {
                    let Operand::Tmp(r) = op.result else {
                        return false;
                    };
                    let (Some(a), Some(b)) = (
                        read_int(op.op1, &cv_writes, &tmp_vals),
                        read_int(op.op2, &cv_writes, &tmp_vals),
                    ) else {
                        return false;
                    };
                    let bres = match op.code {
                        Opcode::IsSmaller => a < b,
                        Opcode::IsSmallerOrEqual => a <= b,
                        Opcode::IsIdentical | Opcode::IsEqual => a == b,
                        Opcode::IsNotIdentical | Opcode::IsNotEqual => a != b,
                        _ => false,
                    };
                    if !set_tmp(&mut tmp_vals, r, i64::from(bres)) {
                        return false;
                    }
                    ip += 1;
                }
                Opcode::Jmp => {
                    ip = op.jmp as usize;
                }
                Opcode::JmpZ | Opcode::JmpNz => {
                    let Some(cond) = read_int(op.op1, &cv_writes, &tmp_vals) else {
                        return false;
                    };
                    let take = if op.code == Opcode::JmpNz {
                        cond != 0
                    } else {
                        cond == 0
                    };
                    ip = if take { op.jmp as usize } else { ip + 1 };
                }
                Opcode::Yield => {
                    if op.ext & 1 != 0 {
                        return false;
                    }
                    let result = match op.result {
                        Operand::Unused => None,
                        Operand::Tmp(i)
                            if matches!(frame.slots[i as usize], Zval::Undef | Zval::Null) =>
                        {
                            Some(i as usize)
                        }
                        _ => return false,
                    };
                    let value = match op.op1 {
                        Operand::Unused => Zval::Null,
                        operand => {
                            let Some(v) = read_int(operand, &cv_writes, &tmp_vals) else {
                                return false;
                            };
                            Zval::Long(v)
                        }
                    };
                    let key = match op.op2 {
                        Operand::Unused => None,
                        operand => {
                            let Some(k) = read_int(operand, &cv_writes, &tmp_vals) else {
                                return false;
                            };
                            Some(Zval::Long(k))
                        }
                    };
                    if let Some(i) = free {
                        frame.slots[i] = Zval::Undef;
                    }
                    for (c, v) in cv_writes {
                        frame.slots[c as usize] = Zval::Long(v);
                    }
                    if let Some(i) = result {
                        frame.slots[i] = Zval::Null;
                    }
                    frame.ip = ip as u32 + 1;
                    let target = op.result;
                    self.publish_yield(key, value, target);
                    return true;
                }
                _ => return false,
            }
        }
        false
    }

    fn next_plain(&mut self, want_key: bool) -> Option<(Zval, Zval)> {
        if self.state != GenState::Suspended || !self.yield_parked() {
            return None;
        }
        Some((
            if want_key {
                self.key.clone()
            } else {
                Zval::Null
            },
            self.value.clone(),
        ))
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
        // Every subsequent yield moves this same independently owned frame.
        f.ensure_owned_func();
        let ce = self.find_class_noload(b"generator").unwrap();
        let data = GeneratorData {
            frame: None,
            func: Some(f.func_ref()),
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
        let o = ZObj::new_empty(ce, Extra::Generator(Box::new(data)));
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

    /// `generator_update_current`: step a delegating generator past its
    /// `yield from` once the delegate has finished. `fi` is the parent's frame
    /// on the VM stack (`None` while it is parked in the generator).
    fn promote_delegate(&mut self, parent: &ZObj, inner: &ZObj, fi: Option<usize>) {
        self.parked_chain = None;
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

    /// Preserve the parked instruction pointer until the leaf knows whether
    /// it will continue execution or handle an injected exception.
    fn lift_frame(&mut self, g: &mut GeneratorData, _parent: bool) -> bool {
        let Some(frame) = g.frame.as_mut() else {
            return false;
        };
        frame.flags |= fflags::NESTED | fflags::GENERATOR;
        self.frames.push_with(|| g.frame.take().unwrap());
        #[cfg(feature = "vm-profile")]
        if _parent {
            crate::vm_profile::count(|c| &c.generator_parents_lifted);
        }
        true
    }

    fn lift_parent(&mut self, owner: &ZObj) -> bool {
        with_gen(owner, |g| self.lift_frame(g, true)) == Some(true)
    }

    /// Follow the root's actual delegates. A shared leaf's reverse link
    /// can name a different caller. Move frames without cloning slots.
    #[cold]
    fn lift_delegated_callers(&mut self, active: &ActiveDelegation, parents: &mut Parents) {
        // The leaf may have just been popped for return or unwind.
        // Fiber traces splice the main stack back in before reaching here.
        debug_assert!(active.base <= self.frames.len());
        let mut owner = ZObj::from_rc(active.chain.root.upgrade().expect("active root"));
        while owner.as_ptr() != active.chain.leaf.as_ptr() {
            let next = Self::delegate_gen(&owner).expect("active delegate");
            assert!(self.lift_parent(&owner), "active parent must own its frame");
            #[cfg(feature = "vm-profile")]
            {
                crate::vm_profile::count(|c| &c.generator_parent_edges);
                crate::vm_profile::count(|c| &c.generator_observer_frames);
            }
            parents.push(owner);
            owner = next;
        }
        drop(owner);
        self.frames[active.base..].rotate_right(parents.len());
    }

    // Keep the stack restoration code out of the dispatch loop's unwind path.
    #[inline(never)]
    pub(super) fn with_delegated_callers<R>(&mut self, observe: impl FnOnce(&mut Self) -> R) -> R {
        let Some(active) = self.active_delegation.take() else {
            return observe(self);
        };
        let mut parents = Parents::new();
        self.lift_delegated_callers(&active, &mut parents);
        let result = observe(self);
        self.frames[active.base..].rotate_left(parents.len());
        self.unlift_frames(&mut parents);
        self.active_delegation = Some(active);
        result
    }

    /// On the main stack the only pop down to this depth during execute
    /// is the active leaf itself. Its destructors run in the parent scope.
    pub(super) fn popped_direct_leaf(&self) -> bool {
        self.active_delegation.as_ref().is_some_and(|active| {
            self.frames.len() == active.base && self.ext.fiber_chain.is_empty()
        })
    }

    fn can_yield_parked(&self) -> bool {
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return false;
        }
        self.safepoint.get() == 0
            && self.exception.is_none()
            && !self.bailout
            && !self.exiting
            && !self.abandoning
            && self.delayed_oom.is_none()
            && self.const_expr_loc.is_none()
            && (!self.timer.armed() || !self.timer.expired())
            && !crate::builtins::pcntl::interrupt_requested()
    }

    /// FE_FETCH_R can keep its iterator in place while no PHP can run.
    /// Only the outer generator advances for rewind checks. A shared leaf
    /// still owns its current value and cursor, never a cached copy of them.
    pub(super) fn gen_fetch_parked(&self, root: &ZObj, want_key: bool) -> Option<(Zval, Zval)> {
        let result = self.gen_fetch_parked_inner(root, want_key);
        #[cfg(feature = "vm-profile")]
        if result.is_some() {
            crate::vm_profile::count(|c| &c.parked_hits);
        } else {
            crate::vm_profile::count(|c| &c.parked_misses);
        }
        result
    }

    fn gen_fetch_parked_inner(&self, root: &ZObj, want_key: bool) -> Option<(Zval, Zval)> {
        if !self.can_yield_parked() {
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.parked_disabled);
            return None;
        }
        let result = with_gen(root, |g| {
            if g.state != GenState::Suspended || g.frame.is_none() || g.do_init {
                #[cfg(feature = "vm-profile")]
                crate::vm_profile::count(|c| &c.parked_absent);
                return None;
            }
            let item = if matches!(g.delegate, Some(Delegate::Gen(_))) {
                let Some(chain) = self.parked_chain.as_ref() else {
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.parked_missing_chain);
                    return None;
                };
                if chain.root.as_ptr() != root.as_ptr() {
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.parked_invalid_root);
                    return None;
                }
                let Some(leaf) = chain.leaf.upgrade() else {
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.parked_unavailable);
                    return None;
                };
                let Some((_state, next)) = with_gen(&leaf, |inner| {
                    let state = inner.state;
                    let next = inner.next_plain(want_key);
                    (state, next)
                }) else {
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.parked_unavailable);
                    return None;
                };
                let Some(next) = next else {
                    #[cfg(feature = "vm-profile")]
                    if _state != GenState::Suspended {
                        crate::vm_profile::count(|c| &c.parked_absent);
                    } else {
                        self.profile_leaf_failure(&leaf);
                    }
                    return None;
                };
                next
            } else {
                let Some(item) = g.next_plain(want_key) else {
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.parked_absent);
                    return None;
                };
                item
            };
            g.advanced = true;
            Some(item)
        });
        #[cfg(feature = "vm-profile")]
        if result.is_none() && !Self::is_generator(root) {
            crate::vm_profile::count(|c| &c.parked_unavailable);
        }
        result?
    }

    #[cfg(feature = "vm-profile")]
    fn profile_leaf_failure(&self, leaf: &ZObject) {
        // Read-only diagnosis: the shortcut is already known to have failed.
        // A non-yield instruction explains an intervening miss; supported
        // shapes that failed their guards remain invalid leaves.
        let intervening = with_gen(leaf, |g| {
            let Some(frame) = g.frame.as_ref() else {
                return false;
            };
            let Some(oa) = frame.oa() else {
                return false;
            };
            let mut ip = frame.ip as usize;
            if oa.ops.get(ip).is_some_and(|op| op.code == Opcode::Free) {
                ip += 1;
            }
            !oa.ops.get(ip).is_some_and(|op| {
                matches!(
                    op.code,
                    Opcode::Yield | Opcode::Jmp | Opcode::Add | Opcode::Sub | Opcode::Mul
                )
            })
        })
        .unwrap_or(false);
        crate::vm_profile::count_select(
            intervening,
            |c| &c.parked_intervening,
            |c| &c.parked_invalid_leaf,
        );
    }

    /// Put lifted frames back into their generators before returning to the
    /// caller, which must only see its own frames.
    fn unlift_frames(&mut self, stacked: &mut Parents) {
        let frames = &mut self.frames;
        while let Some(g) = stacked.pop() {
            with_gen(&g, |gd| {
                assert!(gd.frame.is_none(), "lifted parent already owns a frame");
                // Keep the empty case separate so the frame can move
                // directly into its vacant slot without an Option spill.
                if let Some(frame) = frames.pop() {
                    gd.frame = Some(frame);
                }
            });
        }
    }

    /// A regular YIELD can also precede a plain yield. Remember the
    /// delegation only after all parents have parked their frames again.
    fn park_yield(&mut self, stacked: &mut Parents, root: &ZObj, leaf: &ZObj) {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.generator_yields);
        self.unlift_frames(stacked);
        if !ZObj::ptr_eq(root, leaf) {
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.parked_publications);
            self.parked_chain = Some(ParkedChain {
                root: root.downgrade(),
                leaf: leaf.downgrade(),
            });
        }
    }

    /// Resume a generator once (`generator_resume`). The `yield from`
    /// chain is walked iteratively and its frames are lifted onto the VM
    /// stack instead of recursing on the Rust stack, so the depth is not
    /// limited by the native stack (yield_from_deep_recursion.phpt).
    pub fn gen_resume(&mut self, o: &ZObj, send: Option<Zval>, throw: Option<ZObj>) {
        self.gen_resume_inner(o, send, throw);
    }

    /// Try the direct yield and prepare a bounded scalar prefix under the
    /// same borrow. Release it before running any instructions on the VM.
    fn resume_parked_leaf(&mut self, leaf: &ZObject) -> bool {
        enum Action {
            Yielded,
            Prefix(crate::opcode::OpArrayRef),
        }
        let fi = self.frames.len();
        let action = with_gen(leaf, |g| {
            if g.state != GenState::Suspended {
                return None;
            }
            if g.yield_parked() {
                return Some(Action::Yielded);
            }
            #[cfg(feature = "ext-parallel")]
            if self.parallel_interrupt.is_some() {
                return None;
            }
            if fi == self.frames.capacity()
                || self.timer.armed()
                || crate::builtins::pcntl::asynchronous_interrupts_enabled()
                || g.forced_close
                || g.pending_throw.is_some()
                || g.delegate.is_some()
                || !plain(&g.value)
                || !plain(&g.key)
            {
                return None;
            }
            let frame = g.frame.as_ref()?;
            let oa = frame.oa()?;
            // A discarded yield typically leaves a FREE before the next
            // expression. Moving the frame just for that FREE cannot help
            // when the expression immediately needs the full caller chain.
            // Only look ahead here. run_ops still checks every op from ip.
            let ip = frame.ip as usize;
            let first = oa.ops.get(ip)?;
            let next = if first.code == Opcode::Free {
                oa.ops.get(ip + 1)?
            } else {
                first
            };
            if !super::execute::parked_scalar(next, &frame.slots, &oa.literals) {
                return None;
            }
            let oa = oa.clone();
            self.frames.push_with(|| g.frame.take().unwrap());
            Some(Action::Prefix(oa))
        });
        let oa = match action.flatten() {
            Some(Action::Yielded) => return true,
            Some(Action::Prefix(oa)) => oa,
            None => return false,
        };
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.parked_prefix_entries);
        self.run_ops::<true>(fi, fi, oa);
        let frame = self.frames.pop().expect("parked generator frame");
        let yielded = with_gen(leaf, |g| {
            g.frame = Some(frame);
            self.can_yield_parked() && g.yield_parked()
        }) == Some(true);
        #[cfg(feature = "vm-profile")]
        if yielded {
            crate::vm_profile::count(|c| &c.parked_prefix_yields);
        }
        yielded
    }

    /// Run until the frame is popped. A generator that did not yield or
    /// return explicitly was unwound by an escaped exception or exit.
    fn execute_generator(&mut self, fi: usize, cur: &ZObj) -> (bool, bool) {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.generator_full_resumes);
        self.execute(fi);
        with_gen(cur, |g| {
            if g.state == GenState::Running {
                g.state = GenState::Finished;
                g.frame = None;
            }
            let finished = g.state == GenState::Finished;
            let delegated = !finished && matches!(g.delegate, Some(Delegate::Gen(_)));
            (finished, delegated)
        })
        .unwrap_or((true, false))
    }

    /// Enter a cached leaf after the parked operations declined it. On a
    /// yield the same weak endpoints are reusable. A return, escaping
    /// exception or new generator delegate needs normal descent from the
    /// root to promote the result or follow the new link.
    fn yield_from_direct_leaf(&mut self, leaf: &ZObj) -> bool {
        // Fiber suspension transfers ownership of a physical stack.
        // Nested delegations also retain their physical callers.
        if self.active_delegation.is_some() || !self.ext.fiber_chain.is_empty() || self.in_shutdown
        {
            return false;
        }
        let base = self.frames.len();
        let entered = with_gen(leaf, |g| {
            if g.state != GenState::Suspended
                || g.delegate.is_some()
                || g.pending_throw.is_some()
                || g.forced_close
                || !self.lift_frame(g, false)
            {
                return false;
            }
            g.state = GenState::Running;
            true
        });
        if entered != Some(true) {
            return false;
        }
        let chain = self.parked_chain.take().expect("validated delegation");
        self.active_delegation = Some(ActiveDelegation { chain, base });
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.generator_direct_resumes);
        let (finished, delegated) = self.execute_generator(base, leaf);
        let active = self.active_delegation.take().expect("active delegation");
        if finished || delegated || self.bailout || self.exiting {
            return false;
        }
        #[cfg(feature = "vm-profile")]
        {
            crate::vm_profile::count(|c| &c.generator_yields);
            crate::vm_profile::count(|c| &c.parked_publications);
        }
        self.parked_chain = Some(active.chain);
        true
    }

    fn gen_resume_inner(
        &mut self,
        o: &ZObj,
        mut send: Option<Zval>,
        mut throw: Option<ZObj>,
    ) -> Option<ZObj> {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.generator_resumes);
        let mut lift_on_descent = false;
        if let Some(chain) = &self.parked_chain {
            let root = chain.root.as_ptr() == o.as_ptr();
            let participant = root
                || chain.leaf.as_ptr() == o.as_ptr()
                || with_gen(o, |g| matches!(g.delegate, Some(Delegate::Gen(_)))) != Some(false);
            // Explicit next() can resume the logical leaf just like foreach.
            if send.is_none()
                && throw.is_none()
                && root
                && self.can_yield_parked()
                && with_gen(o, |g| {
                    g.state == GenState::Suspended
                        && g.frame.is_some()
                        && !g.do_init
                        && !g.forced_close
                        && g.pending_throw.is_none()
                        && matches!(g.delegate, Some(Delegate::Gen(_)))
                }) == Some(true)
                && let Some(leaf) = chain.leaf.upgrade()
            {
                if self.resume_parked_leaf(&leaf) {
                    #[cfg(feature = "vm-profile")]
                    {
                        crate::vm_profile::count(|c| &c.lazy_resumes);
                        crate::vm_profile::count(|c| &c.generator_yields);
                    }
                    return Some(ZObj::from_rc(leaf));
                }
                let leaf = ZObj::from_rc(leaf);
                if self.yield_from_direct_leaf(&leaf) {
                    return Some(leaf);
                }
                if self.bailout || self.exiting {
                    return None;
                }
                lift_on_descent = true;
            }
            // Every interior node owns a Gen delegate. A separate generator
            // may run without invalidating these endpoints. Reentrant link
            // changes and destruction invalidate them at their own sites.
            if participant {
                self.parked_chain = None;
            }
        }
        let mut cur = o.clone();
        // Only the prefix [..lifted] is on the VM stack. A plain yield can
        // leave the remaining parents parked.
        let mut stacked = Parents::new();
        let mut lifted = 0;
        'resume: loop {
            let already = stacked.last().is_some_and(|s| ZObj::ptr_eq(s, &cur));
            enum Step {
                Descend(ZObj),
                Promote(ZObj),
                Running,
                Finished,
                Stop,
                Yielded,
                Enter,
            }
            let step = with_gen(&cur, |g| {
                match g.state {
                    GenState::Finished => return Step::Finished,
                    GenState::Running => return Step::Running,
                    GenState::Suspended if let Some(Delegate::Gen(inner)) = &g.delegate => {
                        let state = Self::gen_state(inner);
                        match state {
                            GenState::Finished => return Step::Promote(inner.clone()),
                            GenState::Running => return Step::Running,
                            _ => {}
                        }
                        if std::mem::take(&mut g.do_init) && state != GenState::Created {
                            return Step::Stop;
                        }
                        if !already && g.frame.is_none() {
                            // A reentrant next() can reach a materialized
                            // ancestor more than one edge above the leaf.
                            if Self::gen_state(&Self::gen_innermost(inner)) == GenState::Running {
                                return Step::Running;
                            }
                            return Step::Stop;
                        }
                        let next = inner.clone();
                        // Defer stack growth to the normal materialization
                        // point. Only a contiguous prefix may be lifted.
                        if lift_on_descent
                            && !already
                            && self.frames.len() < self.frames.capacity()
                            && self.lift_frame(g, true)
                        {
                            lifted += 1;
                            #[cfg(feature = "vm-profile")]
                            crate::vm_profile::count(|c| &c.generator_parents_lifted_inline);
                        }
                        return Step::Descend(next);
                    }
                    _ => {}
                }
                if !lift_on_descent
                    && !already
                    && send.is_none()
                    && throw.is_none()
                    && self.can_yield_parked()
                    && g.yield_parked()
                {
                    return Step::Yielded;
                }
                Step::Enter
            })
            .unwrap_or(Step::Finished);
            match step {
                Step::Descend(inner) => {
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.generator_parent_edges);
                    if !already {
                        stacked.push(cur);
                    }
                    cur = inner;
                    continue;
                }
                Step::Yielded => {
                    stacked.truncate(lifted);
                    self.park_yield(&mut stacked, o, &cur);
                    return Some(cur);
                }
                Step::Running => {
                    // The failed resume has no PHP frames of its own.
                    // Report against the original, still running chain.
                    stacked.truncate(lifted);
                    self.unlift_frames(&mut stacked);
                    self.plain_error("Cannot resume an already running generator");
                    return None;
                }
                Step::Stop => break,
                _ => {}
            }
            lift_on_descent = false;
            while lifted < stacked.len() {
                if !self.lift_parent(&stacked[lifted]) {
                    break 'resume;
                }
                lifted += 1;
            }
            match step {
                Step::Finished => {
                    if let Some(ex) = throw.take() {
                        self.throw(ex);
                    }
                    break;
                }
                Step::Promote(inner) => {
                    if !already {
                        if !self.lift_parent(&cur) {
                            break;
                        }
                        stacked.push(cur.clone());
                        lifted += 1;
                    }
                    self.promote_delegate(&cur, &inner, Some(self.frames.len() - 1));
                    continue;
                }
                Step::Enter => {}
                _ => unreachable!(),
            }
            let Some((target, pending, repoll)) = with_gen(&cur, |g| {
                if !already && !self.lift_frame(g, false) {
                    return None;
                }
                g.state = GenState::Running;
                let repoll = matches!(
                    g.delegate,
                    Some(Delegate::Array { .. } | Delegate::Iter { .. })
                );
                Some((g.send_target, g.pending_throw.take(), repoll))
            })
            .flatten() else {
                break;
            };
            let fi = self.frames.len() - 1;
            if let Some(v) = send.take()
                && let Operand::Tmp(i) | Operand::Cv(i) = target
            {
                self.frames[fi].slots[i as usize] = v;
            }
            // The executing leaf is already owned by cur. Keep only its
            // parents in stacked while PHP runs.
            if already {
                stacked.pop();
            }
            if let Some(ex) = throw.take().or(pending) {
                self.throw(ex);
                // `generator_throw_exception` frees an array / iterator
                // delegate while the generator frame is current, so a destructor
                // it runs is attributed to the `yield from` (GH-14387)
                self.discard_yield_values(&cur);
            } else if repoll {
                // Only normal iteration re-executes YIELD_FROM. Both line()
                // and exception dispatch identify the throwing op as ip - 1.
                let frame = &mut self.frames[fi];
                debug_assert_eq!(
                    frame.oa().unwrap().ops[frame.ip as usize - 1].code,
                    Opcode::YieldFrom
                );
                frame.ip -= 1;
            }
            let (finished, has_gen_delegate) = self.execute_generator(fi, &cur);
            lifted = stacked.len();
            // exit()/fatal: PHP's bailout longjmps out of the delegate's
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
                self.park_yield(&mut stacked, o, &cur);
                return Some(cur);
            }
            // the delegate returned (or unwound with an exception, which
            // `promote_delegate` leaves pending): carry on in its delegating
            // parent, whose frame is the top one now
            let Some(parent) = stacked.last().cloned() else {
                break;
            };
            let fi = Some(self.frames.len() - 1);
            self.promote_delegate(&parent, &cur, fi);
            cur = parent;
            send = None;
            throw = None;
        }
        stacked.truncate(lifted);
        self.unlift_frames(&mut stacked);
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
        drop(values);
        self.run_dtors();
    }

    /// Run the generator to its first yield if it hasn't started.
    pub fn gen_ensure_initialized(&mut self, o: &ZObj) {
        let st = with_gen(o, |g| g.state).unwrap_or(GenState::Finished);
        if st == GenState::Created {
            self.gen_resume(o, None, None);
        }
    }

    /// `ACC_RETURN_REFERENCE` of the generator's function
    /// (generator_get_iterator's by-reference check).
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
        // `Generator::current`/`key` read `generator_get_current`: the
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

    /// `generator_get_current`: follow `yield from` down to the innermost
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

    /// `generator_get_current` may resume when the delegated generator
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
        // `generator_get_current` promotes a delegating generator whose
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
        let mut extra = g.extra.borrow_mut();
        let Extra::Generator(gd) = &mut *extra else {
            unreachable!()
        };
        if gd.forced_close {
            drop(extra);
            self.plain_error("Cannot yield from finally in a force-closed generator");
            return;
        }
        let frame = &mut self.frames[fi];
        frame.flags &= !fflags::NESTED;
        // The yield expression evaluates to null unless a value is sent.
        if let Operand::Tmp(i) | Operand::Cv(i) = op.result {
            frame.slots[i as usize] = Zval::Null;
        }
        gd.frame = self.frames.pop();
        gd.publish_yield(key, value, op.result);
    }

    /// Releasing an old ReflectionGenerator can destroy its already
    /// finished subject while a different chain is suspended. A finished
    /// generator has no delegate, so it cannot be an interior caller.
    fn invalidate_closing_chain(&mut self, owner: &ZObj) {
        if self.parked_chain.as_ref().is_some_and(|chain| {
            chain.root.as_ptr() == owner.as_ptr()
                || chain.leaf.as_ptr() == owner.as_ptr()
                || Self::gen_state(owner) != GenState::Finished
        }) {
            self.parked_chain = None;
        }
    }

    /// `generator_dtor_storage`: a suspended generator being destroyed
    /// runs the finally block enclosing its current position.
    pub(crate) fn generator_dtor(&mut self, o: &ZObj) {
        self.invalidate_closing_chain(o);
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
        let oa = frame.oa().cloned().unwrap();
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
                // generator_cleanup_unfinished_execution: temps whose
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
        // calls. Retire their arguments in PHP's inner-to-outer stack order
        // before releasing the rest of the parked frame.
        while let Some(call) = frame.calls.pop() {
            drop(call);
        }
        drop(frame);
        self.gen_close(o);
    }

    /// A `NEW` whose `DO_FCALL` has not run yet. `object_store_ctor_failed`
    /// skips the destructor.
    fn mark_unfinished_ctors(frame: &Frame) {
        let Some(oa) = frame.oa() else { return };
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
    /// array has defined at this point). CVs stay, as PHP keeps them until
    /// `generator_close` frees the frame.
    fn cleanup_live_temps(frame: &mut Frame, finally_op: u32) {
        let Some(oa) = frame.oa().cloned() else {
            return;
        };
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
        // LIVE_LOOP: an abandoned foreach releases its iterator (and the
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

    /// `generator_close`.
    fn gen_close(&mut self, o: &ZObj) {
        self.invalidate_closing_chain(o);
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
        // generator_close cleans the frame up before freeing it, so a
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
        let oa = self.frames[fi].oa().cloned().unwrap();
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
        let mut delegator = None;
        if let Some(g) = Self::frame_gen(&f) {
            // An interior node must promote its delegate (which clears
            // the hint) before returning. An unrelated leaf can finish.
            if self.parked_chain.as_ref().is_some_and(|chain| {
                chain.leaf.as_ptr() == g.as_ptr() || chain.root.as_ptr() == g.as_ptr()
            }) {
                self.parked_chain = None;
            }
            // a `yield from` still suspended on this generator keeps the last
            // yielded value (`generator_update_current` copies it before
            // the finished generator drops its own)
            let (value, key) = with_gen(&g, |gd| {
                delegator = gd.parent.take();
                (gd.value.clone(), gd.key.clone())
            })
            .unwrap_or((Zval::Null, Zval::Null));
            if let Some(parent) = delegator.as_ref().and_then(|w| w.upgrade()) {
                let p = &ZObj::from_rc(parent);
                with_gen(p, |pd| {
                    if let Some(Delegate::Gen(inner)) = &pd.delegate
                        && ZObj::ptr_eq(inner, &g)
                    {
                        pd.value = value;
                        pd.key = key;
                    }
                });
            }
            let plain_end = with_gen(&g, |gd| {
                gd.retval = v;
                gd.returned = true;
                gd.state = GenState::Finished;
                // `value`/`key` keep the last yielded element: a delegating
                // generator whose leaf returned reads them (update_current
                // copies them into the new root)
                gd.delegate = None;
                gd.child = None;
                gd.frame.is_none() && plain(&gd.value) && plain(&gd.key)
            })
            .unwrap_or(false);
            if plain_end {
                g.clear_flag(crate::object::oflags::NATIVE_DTOR);
            }
        }
        drop(f);
        if crate::object::dtors_pending() {
            if self.popped_direct_leaf() {
                self.with_delegated_callers(|vm| vm.generator_return_dtors(delegator));
            } else {
                self.generator_return_dtors(delegator);
            }
        }
    }

    // GENERATOR_RETURN leaves the delegator's execute_fake placeholder
    // visible during cleanup. A shared leaf can name another delegator.
    fn generator_return_dtors(&mut self, delegator: Option<WeakZObj>) {
        let placeholder = self
            .frames
            .last()
            .and_then(Frame::generator)
            .zip(delegator.as_ref())
            .is_some_and(|(g, p)| WeakZObj::ptr_eq(g, p));
        if placeholder && let Some(p) = self.frames.last_mut() {
            p.flags |= fflags::PLACEHOLDER;
        }
        self.run_dtors();
        if placeholder && let Some(p) = self.frames.last_mut() {
            p.flags &= !fflags::PLACEHOLDER;
        }
    }

    /// A generator frame was unwound by an exception / exit.
    pub(crate) fn generator_frame_unwound(&mut self, f: Frame) {
        self.parked_chain = None;
        if let Some(g) = Self::frame_gen(&f) {
            let plain_end = with_gen(&g, |gd| {
                gd.state = GenState::Finished;
                gd.value = Zval::Null;
                gd.key = Zval::Null;
                gd.delegate = None;
                gd.child = None;
                gd.parent = None;
                gd.frame.is_none()
            })
            .unwrap_or(false);
            if plain_end {
                g.clear_flag(crate::object::oflags::NATIVE_DTOR);
            }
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
                    // generator_iterator_* resume a Generator directly, so
                    // driving one through Generator->next() would put frames in
                    // the trace that PHP never has; delegate to it instead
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
                // Reject indirect cycles before publishing either link. A
                // suspended delegate can already lead to the running frame.
                if ZObj::ptr_eq(inner, &g)
                    || (Self::gen_state(inner) == GenState::Suspended
                        && ZObj::ptr_eq(&Self::gen_innermost(inner), &g))
                {
                    self.plain_error("Impossible to yield from the Generator being currently run");
                    return;
                }
                self.parked_chain = None;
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

    fn call_get_iterator(&mut self, receiver: &ZObj) -> Option<Zval> {
        // Keep a PHP owner across the call, including materialization. Its
        // release can register a GC root even on a frameless return.
        let obj = Zval::Obj(receiver.clone());
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        {
            use crate::func::acc;
            use crate::jit::FramelessCallOutcome;
            let ce = receiver.ce();
            #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
            let observed = !self.can_skip_dispatch_for_coverage();
            #[cfg(not(any(feature = "ext-pcov", feature = "ext-xdebug")))]
            let observed = false;
            if !ce.has_internal_handlers
                && let Some(func) = ce.find_method(b"getiterator")
                && let Some(oa) = func.op_array()
                && func.scope == Some(ce.id)
                && func.flags
                    & (acc::PPP_MASK
                        | acc::STATIC
                        | acc::CHANGED
                        | acc::ABSTRACT
                        | acc::DEPRECATED
                        | acc::NODISCARD
                        | acc::RETURN_REFERENCE
                        | acc::CLOSURE)
                    == acc::PUBLIC
                && func.params.is_empty()
                && func.hook.is_none()
                && !oa.is_generator
                && oa.auto_globals.is_empty()
                && ce
                    .parent
                    .as_ref()
                    .is_none_or(|p| p.find_method(b"getiterator").is_none())
                && !observed
                && self.const_expr_loc.is_none()
                && self.direct_call_context()
                && self.can_omit_prefix_frame()
                && crate::jit::enabled()
            {
                match oa.jit().try_call_frameless_args(
                    self,
                    func,
                    oa,
                    Some(ce.id),
                    Some(receiver),
                    0,
                    [],
                ) {
                    FramelessCallOutcome::Returned(value) => return Some(value),
                    FramelessCallOutcome::Unwound => return None,
                    FramelessCallOutcome::Skipped([]) => {}
                }
            }
        }
        self.call_method_by_name(&obj, b"getiterator", vec![])
    }

    /// Resolve IteratorAggregate chains to an Iterator object.
    pub fn get_iterator(&mut self, o: &ZObj) -> Option<ZObj> {
        let mut cur = o.clone();
        let mut guard = 0;
        loop {
            if cur.ce().is_subclass_of_name(b"iterator") {
                return Some(cur);
            }
            // This flag includes inherited handlers on user subclasses.
            if cur.ce().has_internal_handlers {
                if Self::is_generator(&cur) || crate::builtins::classes::has_native_iterator(&cur) {
                    return Some(cur);
                }
                if crate::builtins::datetime::uses_native_period_iterator(&cur) {
                    return crate::builtins::datetime::native_period_iterator(self, cur);
                }
            }
            if cur.ce().is_subclass_of_name(b"iteratoraggregate") {
                let r = self.call_get_iterator(&cur)?;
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
            // `generator_get_iterator` + `generator_rewind`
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

#[cfg(test)]
mod tests {
    use super::PARKED_ARRAY_YIELDS;

    fn run(source: &str) -> String {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let status = vm.run_stdin_source(source.as_bytes());
        let output = String::from_utf8(vm.take_output()).unwrap();
        assert_eq!(status, 0, "{output}");
        output
    }

    #[test]
    fn resumed_generator_keeps_its_frame_across_calls_and_delegation() {
        let out = run(r#"<?php
            class Steps {
                function twice($n) { return $n * 2; }
                function walk($values) {
                    $sum = 0;
                    try {
                        foreach ($values as $i => $n) {
                            try {
                                $sent = yield $i => $this->twice($n);
                                $sum += $sent ?? $n;
                            } catch (RuntimeException $e) {
                                yield 'caught' => $e->getMessage();
                            }
                        }
                        yield from ['tail' => $sum];
                        return $sum + 1;
                    } finally { echo 'F'; }
                }
            }
            function relay($it) { return yield from $it; }
            $steps = new Steps;
            $g = $steps->walk(range(1, 48));
            foreach ($g as $k => $v) {
                if (is_int($k) && $v !== 2 * ($k + 1)) echo 'bad';
            }
            echo $g->getReturn(), '|';
            $g = relay($steps->walk([2, 3, 4]));
            echo $g->current(), $g->send(10), $g->throw(new RuntimeException('x')), $g->key();
            echo $g->send(9);
            $g->next();
            echo $g->key(), $g->current();
            $g->next();
            echo $g->getReturn(), '|';
            $g = $steps->walk([5]);
            echo $g->current();
            unset($g);
        "#);
        assert_eq!(out, "F1177|46xcaught8tail14F15|10F");
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        if crate::jit::enabled() {
            assert!(super::super::execute::GENERATOR_JIT_RESUMES.get() > 1);
        }
    }

    #[test]
    fn parked_array_keys_use_live_offsets_and_fetched_indices() {
        let before = PARKED_ARRAY_YIELDS.get();
        let out = run(r#"<?php
            class Rows {
                public int $base = 5;
                function rows($a) {
                    foreach ($a as $i => $v) yield $this->base + $i + 1 => $v;
                    yield $i;
                }
            }
            function rows($a, $base) {
                foreach ($a as $i => $v) yield $base - $i + 2 => $v;
            }
            $rows = new Rows;
            foreach ($rows->rows([2=>'a', 6=>'b', 9=>'c']) as $k => $v) {
                echo "$k:$v ";
                ++$rows->base;
            }
            foreach (rows([4, 5, 6], 10) as $k => $v) echo "$k:$v ";
        "#);
        assert_eq!(out, "8:a 13:b 17:c 18:9 12:4 11:5 10:6 ");
        assert_eq!(PARKED_ARRAY_YIELDS.get() - before, 4);
    }

    #[test]
    fn parked_objects_keep_identity_and_release_in_order() {
        let before = PARKED_ARRAY_YIELDS.get();
        let out = run(r#"<?php
            class Item {
                function __construct(public int $id) {}
                function __destruct() { echo "drop$this->id "; }
            }
            function items($a) {
                foreach ($a as $i => $v) yield $i + 1 => $v;
            }
            $one = new Item(1);
            $two = new Item(2);
            $a = [0, $one, $one, $two];
            $it = items($a);
            foreach ($it as $k => $v) {
                if ($v !== $a[$k - 1]) echo 'bad';
                echo $k;
            }
            unset($a, $one, $two);
            echo '|';
            unset($v);
        "#);
        assert_eq!(out, "1234drop1 |drop2 ");
        assert!(PARKED_ARRAY_YIELDS.get() > before);
    }

    #[test]
    fn parked_array_misses_replay_the_unconsumed_fetch() {
        let out = run(r#"<?php
            function rows($a, $base) {
                foreach ($a as $i => $v) yield $base + $i => $v;
            }
            $a = [0=>'a', 1=>'b', -1=>'c', 'bad'=>'d'];
            try {
                foreach (rows($a, PHP_INT_MAX) as $k => $v) echo gettype($k), $v;
            } catch (TypeError $e) { echo 'caught'; }
            function values($a) {
                foreach ($a as $i => $v) yield $i + $v => $v;
            }
            foreach (values([1, 5, 7]) as $k => $v) echo "$k:$v ";
        "#);
        assert_eq!(out, "integeradoublebintegerccaught1:1 6:5 9:7 ");
    }
}
