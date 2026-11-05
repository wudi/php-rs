//! Baseline JIT for pure functions over integers and booleans.
//!
//! A function is compiled when its whole body is a closed computation over
//! its untyped by-value parameters: integer/boolean arithmetic, comparisons,
//! assignment to its own variables, branches, and calls to itself. Every slot
//! then holds either an `int` or a `bool`, so a slot is a plain `i64` (a bool
//! is stored as 0/1) and the tag is derived statically at each program point.
//!
//! Anything the compiled subset cannot represent deoptimises the whole call
//! back to the interpreter: a non-int argument, a float result (division that
//! is not exact, or an overflow), a null returned by a recursive call, or the
//! native depth cap. That is sound because a compiled body is side-effect
//! free until it returns - it reads no globals, allocates nothing and calls
//! nothing but itself - so the interpreter re-runs it to the same effect.
//!
//! The static tag analysis is what keeps `true` and `1` apart: PHP's `===`,
//! `return` and `++` distinguish them even though both are one machine word.
//!
//! A loop back edge polls the interpreter's safepoint, so a long compiled loop
//! still answers a queued signal or the execution timer.

use std::collections::VecDeque;

use cranelift::codegen::ir::UserFuncName;
use cranelift::jit::{JITBuilder, JITModule};
use cranelift::module::{Linkage, Module, default_libcall_names};
use cranelift::prelude::*;

use crate::func::Func;
use crate::opcode::{OpArray, Opcode, Operand};
use crate::zval::Zval;

/// `OpArray::jit` sentinels. A code address is at least 4-byte aligned, so it
/// never collides with either.
pub(crate) const UNTRIED: usize = 0;
pub(crate) const INELIGIBLE: usize = 1;

/// Most parameters a compiled function may take (the caller builds the
/// argument vector on its stack).
pub(crate) const MAX_ARGS: usize = 8;

/// Result of a compiled call: an int in `out`, "run this call in the
/// interpreter", "returned null", or a bool (0/1) in `out`.
pub(crate) const ST_INT: u32 = 0;
pub(crate) const ST_DEOPT: u32 = 1;
pub(crate) const ST_NULL: u32 = 2;
pub(crate) const ST_BOOL: u32 = 3;

/// Native recursion is capped well below the process stack; past the cap the
/// call deoptimises and the interpreter applies its own limit.
const MAX_DEPTH: i64 = 8000;

/// Consecutive deopts after which the call site stops entering the compiled
/// body. A deopt replays the call from the start in the interpreter, so a
/// function that always bails out late (a value that divides to a float, say)
/// would otherwise cost the JIT run *and* the interpreted run on every call.
/// A success resets the count, so a function that only deopts for some inputs
/// keeps its compiled body.
const DEOPT_LIMIT: u32 = 4;

/// Possible tags of a slot: the bit set says which values may be there.
/// `M_UNDEF` is part of the set so that "may be uninitialized" survives a
/// merge, which is what makes a read of an unset variable reject the function
/// instead of silently reading 0.
const M_UNDEF: u8 = 1;
const M_INT: u8 = 2;
const M_BOOL: u8 = 4;

/// `extern "C" fn(args, out, depth, vm, polls) -> u32`
type JitFn = unsafe extern "C" fn(*const i64, *mut i64, u32, *const crate::vm::Vm, *mut u32) -> u32;

/// The interpreter's post-opcode safepoint, polled from compiled loop back
/// edges every [`crate::timer::POLL_INTERVAL`] iterations. A queued signal or
/// a fired execution deadline has to be reported at an opcode, which only the
/// interpreter can do, so answering nonzero deoptimises the call and replays
/// it there. Only asynchronous events are polled: the compiled body allocates
/// nothing, so the memory-limit and destructor flags cannot turn on inside it.
unsafe extern "C" fn safepoint(vm: *const crate::vm::Vm) -> i32 {
    let vm = unsafe { &*vm };
    (crate::builtins::pcntl::interrupt_queued() | (vm.timer.armed() && vm.timer.expired())) as i32
}

thread_local! {
    static ENGINE: std::cell::RefCell<Option<JITModule>> = const {
        std::cell::RefCell::new(None)
    };
}

impl OpArray {
    /// The compiled entry point, if this op array is (or can be) JITed.
    pub(crate) fn jit_entry(&self, func: &Func) -> Option<usize> {
        if self.jit_deopts.get() >= DEOPT_LIMIT {
            return None;
        }
        match self.jit.get() {
            UNTRIED => {
                let entry = if eligible(func, self) {
                    compile(func, self).unwrap_or(INELIGIBLE)
                } else {
                    INELIGIBLE
                };
                self.jit.set(entry);
                (entry > INELIGIBLE).then_some(entry)
            }
            INELIGIBLE => None,
            entry => Some(entry),
        }
    }
}

/// Run a compiled function. `args` holds one already-validated `Long` per
/// parameter and `out` receives the result when the status is `ST_INT`,
/// `ST_BOOL` or `ST_NULL`.
#[inline]
pub(crate) unsafe fn invoke(
    entry: usize,
    args: *const i64,
    out: &mut i64,
    vm: *const crate::vm::Vm,
) -> u32 {
    let f: JitFn = unsafe { std::mem::transmute(entry) };
    let mut polls = crate::timer::POLL_INTERVAL;
    unsafe { f(args, out as *mut i64, 0, vm, &mut polls) }
}

/// One operand of a compiled op: a literal int/bool or a slot.
#[derive(Clone, Copy)]
enum Src {
    Const(i64, u8),
    Slot(u32),
}

impl Src {
    fn slot(self) -> Option<u32> {
        match self {
            Src::Slot(k) => Some(k),
            Src::Const(..) => None,
        }
    }
}

/// A lowered op. Building these is also the eligibility check: any shape the
/// interpreter supports but this enum does not makes `build` return `None`.
#[derive(Clone, Copy)]
enum Inst {
    Nop,
    Recv {
        arg: u32,
        dst: u32,
    },
    Copy {
        src: Src,
        dst: Option<u32>,
    },
    Assign {
        src: Src,
        dst: u32,
        res: Option<u32>,
    },
    AssignOp {
        op: Opcode,
        lhs: u32,
        rhs: Src,
        res: Option<u32>,
    },
    Bin {
        op: Opcode,
        a: Src,
        b: Src,
        dst: Option<u32>,
    },
    Un {
        op: Opcode,
        a: Src,
        dst: Option<u32>,
    },
    Inc {
        dec: bool,
        post: bool,
        slot: u32,
        res: Option<u32>,
    },
    Cast {
        to_bool: bool,
        a: Src,
        dst: Option<u32>,
    },
    Jmp {
        target: u32,
    },
    JmpIf {
        nz: bool,
        a: Src,
        target: u32,
    },
    JmpEx {
        nz: bool,
        a: Src,
        target: u32,
        res: Option<u32>,
    },
    JmpSet {
        a: Src,
        target: u32,
        res: Option<u32>,
    },
    Coalesce {
        a: Src,
        target: u32,
        res: Option<u32>,
    },
    Return {
        src: Option<Src>,
    },
    Send {
        argno: u32,
        src: Src,
    },
    Call {
        dst: Option<u32>,
    },
}

/// A compilable op array.
struct Compiled {
    insts: Vec<Inst>,
    /// tags a slot may hold before each op (`None` = unreachable)
    masks: Vec<Option<Vec<u8>>>,
    nparams: usize,
    nslots: usize,
}

fn lit_long(oa: &OpArray, i: u32) -> Option<i64> {
    match oa.literals.get(i as usize) {
        Some(Zval::Long(v)) => Some(*v),
        _ => None,
    }
}

fn slot(oa: &OpArray, o: Operand) -> Option<u32> {
    match o {
        Operand::Cv(i) | Operand::Tmp(i) if (i as usize) < oa.num_slots as usize => Some(i),
        _ => None,
    }
}

fn opt_slot(oa: &OpArray, o: Operand) -> Option<Option<u32>> {
    match o {
        Operand::Unused => Some(None),
        _ => slot(oa, o).map(Some),
    }
}

/// A literal int or bool as an operand; every other constant is outside the
/// compiled subset (a slot cannot hold null, a float or a string).
fn src(oa: &OpArray, o: Operand) -> Option<Src> {
    match o {
        Operand::Const(i) => match oa.literals.get(i as usize)? {
            Zval::Long(v) => Some(Src::Const(*v, M_INT)),
            Zval::Bool(b) => Some(Src::Const(*b as i64, M_BOOL)),
            _ => None,
        },
        Operand::Cv(_) | Operand::Tmp(_) => Some(Src::Slot(slot(oa, o)?)),
        _ => None,
    }
}

/// Operators `AssignOp` may carry (`ext` is the `Opcode` discriminant).
const ASSIGN_OPS: &[Opcode] = &[
    Opcode::Add,
    Opcode::Sub,
    Opcode::Mul,
    Opcode::Div,
    Opcode::Mod,
    Opcode::Sl,
    Opcode::Sr,
    Opcode::BwOr,
    Opcode::BwAnd,
    Opcode::BwXor,
];

/// Cheap checks done before the body scan.
fn eligible(func: &Func, oa: &OpArray) -> bool {
    !func.is_closure()
        && !func.returns_ref()
        && !func.is_variadic()
        && func.ret_type.is_none()
        && func.params.len() <= MAX_ARGS
        && func.required as usize == func.params.len()
        && func.params.iter().all(|p| {
            p.ty.is_none() && !p.by_ref && !p.prefer_ref && !p.variadic && p.default.is_none()
        })
        && oa.auto_globals.is_empty()
        && oa.try_catch.is_empty()
        && !oa.is_generator
        && !oa.ops.is_empty()
}

/// The `DoFcall` that finishes the self-call opened at `start`, after checking
/// that the arguments between are exactly the parameters in order.
fn call_end(oa: &OpArray, name: &[u8], start: usize, nparams: usize) -> Option<usize> {
    let ops = &oa.ops;
    let op = &ops[start];
    if op.op1 != Operand::Unused || op.result != Operand::Unused {
        return None;
    }
    let Operand::Const(c) = op.op2 else {
        return None;
    };
    let Some(Zval::Str(s)) = oa.literals.get(c as usize) else {
        return None;
    };
    if !s.as_bytes().eq_ignore_ascii_case(name) {
        return None;
    }
    let mut seen = 0u64;
    let mut j = start + 1;
    while j < ops.len() {
        match ops[j].code {
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                if ops[j].op2 != Operand::Unused || ops[j].op1 == Operand::Path {
                    return None;
                }
                let argno = (ops[j].ext & 0xff) as usize;
                if argno == 0 || argno > nparams || seen & (1 << (argno - 1)) != 0 {
                    return None;
                }
                seen |= 1 << (argno - 1);
                j += 1;
            }
            Opcode::DoFcall => {
                // exactly the parameters, each once
                return (seen == (1u64 << nparams) - 1).then_some(j);
            }
            // a jump may not split the call setup, and an inner call would
            // need its own pending-call slot
            Opcode::Jmp
            | Opcode::JmpZ
            | Opcode::JmpNz
            | Opcode::JmpZEx
            | Opcode::JmpNzEx
            | Opcode::JmpSet
            | Opcode::Coalesce
            | Opcode::Return
            | Opcode::InitFcallByName
            | Opcode::InitNsFcallByName
            | Opcode::InitDynamicCall
            | Opcode::InitUserCall
            | Opcode::InitMethodCall
            | Opcode::InitStaticMethodCall
            | Opcode::New => return None,
            _ => j += 1,
        }
    }
    None
}

fn build(func: &Func, oa: &OpArray) -> Option<Vec<Inst>> {
    let ops = &oa.ops;
    let n = ops.len();
    let nparams = func.params.len();
    let mut middle = vec![false; n];
    let mut insts = Vec::with_capacity(n);
    let mut in_call = false;
    for (i, op) in ops.iter().enumerate() {
        let target = || -> Option<u32> { ((op.jmp as usize) < n).then_some(op.jmp) };
        let inst = match op.code {
            Opcode::Nop | Opcode::Free => Inst::Nop,
            Opcode::Recv => {
                let arg = match op.op1 {
                    Operand::Const(c) => lit_long(oa, c)?,
                    _ => return None,
                };
                if arg < 1 || arg as usize > nparams {
                    return None;
                }
                Inst::Recv {
                    arg: arg as u32,
                    dst: slot(oa, op.result)?,
                }
            }
            Opcode::QmAssign => Inst::Copy {
                src: src(oa, op.op1)?,
                dst: opt_slot(oa, op.result)?,
            },
            Opcode::Assign => Inst::Assign {
                src: src(oa, op.op2)?,
                dst: slot(oa, op.op1)?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::AssignOp => Inst::AssignOp {
                op: *ASSIGN_OPS.iter().find(|o| **o as u32 == op.ext)?,
                lhs: slot(oa, op.op1)?,
                rhs: src(oa, op.op2)?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Div
            | Opcode::Mod
            | Opcode::Sl
            | Opcode::Sr
            | Opcode::BwOr
            | Opcode::BwAnd
            | Opcode::BwXor
            | Opcode::BoolXor
            | Opcode::IsIdentical
            | Opcode::IsNotIdentical
            | Opcode::IsEqual
            | Opcode::IsNotEqual
            | Opcode::IsSmaller
            | Opcode::IsSmallerOrEqual
            | Opcode::Spaceship => Inst::Bin {
                op: op.code,
                a: src(oa, op.op1)?,
                b: src(oa, op.op2)?,
                dst: opt_slot(oa, op.result)?,
            },
            Opcode::BwNot | Opcode::BoolNot | Opcode::Bool => Inst::Un {
                op: op.code,
                a: src(oa, op.op1)?,
                dst: opt_slot(oa, op.result)?,
            },
            Opcode::PreInc | Opcode::PreDec | Opcode::PostInc | Opcode::PostDec => Inst::Inc {
                dec: matches!(op.code, Opcode::PreDec | Opcode::PostDec),
                post: matches!(op.code, Opcode::PostInc | Opcode::PostDec),
                slot: slot(oa, op.op1)?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::Cast => Inst::Cast {
                to_bool: match op.ext {
                    1 => true,
                    2 => false,
                    _ => return None,
                },
                a: src(oa, op.op1)?,
                dst: opt_slot(oa, op.result)?,
            },
            Opcode::Jmp => Inst::Jmp { target: target()? },
            Opcode::JmpZ | Opcode::JmpNz => Inst::JmpIf {
                nz: op.code == Opcode::JmpNz,
                a: src(oa, op.op1)?,
                target: target()?,
            },
            Opcode::JmpZEx | Opcode::JmpNzEx => Inst::JmpEx {
                nz: op.code == Opcode::JmpNzEx,
                a: src(oa, op.op1)?,
                target: target()?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::JmpSet => Inst::JmpSet {
                a: src(oa, op.op1)?,
                target: target()?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::Coalesce => Inst::Coalesce {
                a: src(oa, op.op1)?,
                target: target()?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::Return => Inst::Return {
                src: match op.op1 {
                    Operand::Unused => None,
                    Operand::Const(c)
                        if matches!(oa.literals.get(c as usize), Some(Zval::Null)) =>
                    {
                        None
                    }
                    o => Some(src(oa, o)?),
                },
            },
            Opcode::InitFcallByName => {
                let end = call_end(oa, func.name.as_bytes(), i, nparams)?;
                for m in &mut middle[i + 1..=end] {
                    *m = true;
                }
                in_call = true;
                Inst::Nop
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                if !in_call {
                    return None;
                }
                Inst::Send {
                    argno: op.ext & 0xff,
                    src: src(oa, op.op1)?,
                }
            }
            Opcode::DoFcall => {
                if !in_call {
                    return None;
                }
                in_call = false;
                Inst::Call {
                    dst: opt_slot(oa, op.result)?,
                }
            }
            _ => return None,
        };
        insts.push(inst);
    }
    if in_call {
        return None;
    }
    // a jump may not land inside a call's SEND..DO_FCALL
    for op in ops {
        if matches!(
            op.code,
            Opcode::Jmp
                | Opcode::JmpZ
                | Opcode::JmpNz
                | Opcode::JmpZEx
                | Opcode::JmpNzEx
                | Opcode::JmpSet
                | Opcode::Coalesce
        ) && middle.get(op.jmp as usize).copied().unwrap_or(false)
        {
            return None;
        }
    }
    Some(insts)
}

fn successors(inst: &Inst, i: usize, n: usize) -> Vec<usize> {
    let mut v = Vec::with_capacity(2);
    match *inst {
        Inst::Jmp { target } => v.push(target as usize),
        Inst::JmpIf { target, .. }
        | Inst::JmpEx { target, .. }
        | Inst::JmpSet { target, .. }
        | Inst::Coalesce { target, .. } => {
            v.push(target as usize);
            if i + 1 < n {
                v.push(i + 1);
            }
        }
        Inst::Return { .. } => {}
        _ => {
            if i + 1 < n {
                v.push(i + 1);
            }
        }
    }
    v
}

fn tag_of(m: &[u8], s: Src) -> u8 {
    match s {
        Src::Const(_, t) => t,
        Src::Slot(k) => m[k as usize],
    }
}

/// The single definite tag of an operand, if it has one.
fn tag_single(m: &[u8], s: Src) -> Option<u8> {
    match tag_of(m, s) {
        M_INT => Some(M_INT),
        M_BOOL => Some(M_BOOL),
        _ => None,
    }
}

fn bin_tag(op: Opcode) -> u8 {
    match op {
        Opcode::IsEqual
        | Opcode::IsNotEqual
        | Opcode::IsIdentical
        | Opcode::IsNotIdentical
        | Opcode::IsSmaller
        | Opcode::IsSmallerOrEqual
        | Opcode::BoolXor => M_BOOL,
        _ => M_INT,
    }
}

fn un_tag(op: Opcode) -> u8 {
    if op == Opcode::BwNot { M_INT } else { M_BOOL }
}

fn write_tags(inst: &Inst, m: &[u8], out: &mut [u8], call_tag: u8) {
    match *inst {
        Inst::Recv { dst, .. } => out[dst as usize] = M_INT,
        Inst::Copy { src, dst } => {
            if let Some(d) = dst {
                out[d as usize] = tag_of(m, src);
            }
        }
        Inst::Assign { src, dst, res } => {
            let t = tag_of(m, src);
            out[dst as usize] = t;
            if let Some(r) = res {
                out[r as usize] = t;
            }
        }
        Inst::AssignOp { lhs, res, .. } => {
            out[lhs as usize] = M_INT;
            if let Some(r) = res {
                out[r as usize] = M_INT;
            }
        }
        Inst::Bin { op, dst, .. } => {
            if let Some(d) = dst {
                out[d as usize] = bin_tag(op);
            }
        }
        Inst::Un { op, dst, .. } => {
            if let Some(d) = dst {
                out[d as usize] = un_tag(op);
            }
        }
        Inst::Inc { slot, res, .. } => {
            let t = m[slot as usize];
            out[slot as usize] = t;
            if let Some(r) = res {
                out[r as usize] = t;
            }
        }
        Inst::Cast { to_bool, dst, .. } => {
            if let Some(d) = dst {
                out[d as usize] = if to_bool { M_BOOL } else { M_INT };
            }
        }
        // `&&`/`||` store the truthiness, whatever the operand was
        Inst::JmpEx { res, .. } => {
            if let Some(r) = res {
                out[r as usize] = M_BOOL;
            }
        }
        // only written on the taken path, so `run` keeps the fall-through
        // edge on the pre-op state
        Inst::JmpSet { a, res, .. } => {
            if let Some(r) = res {
                out[r as usize] = tag_of(m, a);
            }
        }
        Inst::Coalesce { a, res, .. } => {
            if let Some(r) = res {
                out[r as usize] = tag_of(m, a);
            }
        }
        Inst::Call { dst } => {
            if let Some(d) = dst {
                out[d as usize] = call_tag;
            }
        }
        _ => {}
    }
}

fn reads(inst: &Inst) -> Vec<u32> {
    let mut v = Vec::new();
    match *inst {
        Inst::Copy { src, .. } | Inst::Assign { src, .. } => v.extend(src.slot()),
        Inst::AssignOp { lhs, rhs, .. } => {
            v.push(lhs);
            v.extend(rhs.slot());
        }
        Inst::Bin { a, b, .. } => {
            v.extend(a.slot());
            v.extend(b.slot());
        }
        Inst::Un { a, .. }
        | Inst::Cast { a, .. }
        | Inst::JmpIf { a, .. }
        | Inst::JmpEx { a, .. }
        | Inst::JmpSet { a, .. }
        | Inst::Coalesce { a, .. } => v.extend(a.slot()),
        Inst::Inc { slot, .. } => v.push(slot),
        Inst::Return { src: Some(s) } => v.extend(s.slot()),
        Inst::Send { src, .. } => v.extend(src.slot()),
        _ => {}
    }
    v
}

/// Propagate slot tags to a fixed point. The result is `None` when a read
/// could hit an uninitialized slot, or when the return paths disagree on the
/// return tag.
fn run(
    insts: &[Inst],
    succs: &[Vec<usize>],
    init: &[u8],
    call_tag: u8,
) -> Option<(Vec<Option<Vec<u8>>>, Option<u8>)> {
    let n = insts.len();
    let nslots = init.len();
    let mut masks: Vec<Option<Vec<u8>>> = vec![None; n];
    masks[0] = Some(init.to_vec());
    let mut work = VecDeque::from([0usize]);
    while let Some(i) = work.pop_front() {
        let cur = masks[i].clone()?;
        let mut out = cur.clone();
        write_tags(&insts[i], &cur, &mut out, call_tag);
        // JmpSet's result is only written on the branch that jumps
        let taken_only = matches!(insts[i], Inst::JmpSet { .. });
        for &s in &succs[i] {
            let flow = if taken_only && s == i + 1 { &cur } else { &out };
            match &mut masks[s] {
                None => {
                    masks[s] = Some(flow.clone());
                    work.push_back(s);
                }
                Some(m) => {
                    let mut changed = false;
                    for (c, o) in m.iter_mut().zip(flow) {
                        let u = *c | *o;
                        if u != *c {
                            *c = u;
                            changed = true;
                        }
                    }
                    if changed {
                        work.push_back(s);
                    }
                }
            }
        }
    }

    let mut ret: Option<u8> = None;
    for (i, inst) in insts.iter().enumerate() {
        let Some(m) = &masks[i] else {
            continue;
        };
        debug_assert_eq!(m.len(), nslots);
        for r in reads(inst) {
            if m[r as usize] & M_UNDEF != 0 {
                return None;
            }
        }
        match *inst {
            Inst::Return { src: Some(s) } => {
                let t = tag_single(m, s)?;
                match ret {
                    None => ret = Some(t),
                    Some(p) if p == t => {}
                    _ => return None,
                }
            }
            // these tell `true` from `1`, so the tag must be exact
            Inst::Bin {
                op: Opcode::IsIdentical | Opcode::IsNotIdentical,
                a,
                b,
                ..
            } => {
                tag_single(m, a)?;
                tag_single(m, b)?;
            }
            Inst::Inc { slot, .. } => {
                tag_single(m, Src::Slot(slot))?;
            }
            _ => {}
        }
    }
    Some((masks, ret))
}

fn analyze(func: &Func, oa: &OpArray) -> Option<Compiled> {
    let insts = build(func, oa)?;
    let n = insts.len();
    let nslots = oa.num_slots as usize;
    let succs: Vec<Vec<usize>> = insts
        .iter()
        .enumerate()
        .map(|(i, inst)| successors(inst, i, n))
        .collect();
    // a parameter slot is initialized by its RECV; nothing else is
    let mut init = vec![M_UNDEF; nslots];
    for inst in &insts {
        if let Inst::Recv { dst, .. } = inst {
            init[*dst as usize] = M_INT;
        }
    }
    // the only calls are self-calls, so their result has this function's own
    // return tag: try the two possibilities, in order
    let masks = [M_INT, M_BOOL]
        .iter()
        .find_map(|&tag| run(&insts, &succs, &init, tag).map(|(masks, _)| masks))?;
    Some(Compiled {
        insts,
        masks,
        nparams: func.params.len(),
        nslots,
    })
}

fn make_module() -> Option<JITModule> {
    let mut builder = settings::builder();
    builder.set("is_pic", "false").ok()?;
    builder.set("use_colocated_libcalls", "false").ok()?;
    let isa = cranelift::native::builder()
        .ok()?
        .finish(settings::Flags::new(builder))
        .ok()?;
    let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
    builder.symbol("php_jit_safepoint", safepoint as *const u8);
    Some(JITModule::new(builder))
}

fn compile(func: &Func, oa: &OpArray) -> Option<usize> {
    let c = analyze(func, oa)?;
    ENGINE.with(|engine| {
        let mut engine = engine.borrow_mut();
        if engine.is_none() {
            *engine = make_module();
        }
        lower(engine.as_mut()?, &c)
    })
}

/// One block per op that can be reached. Blocks created for jump targets are
/// filled when the linear walk gets to their op.
fn block_at(blocks: &mut [Option<Block>], bcx: &mut FunctionBuilder, i: usize) -> Block {
    match blocks[i] {
        Some(b) => b,
        None => {
            let b = bcx.create_block();
            blocks[i] = Some(b);
            b
        }
    }
}

fn lower(module: &mut JITModule, c: &Compiled) -> Option<usize> {
    let n = c.insts.len();
    let ptr_ty = module.target_config().pointer_type();
    let mut ctx = module.make_context();
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_ty));
    sig.params.push(AbiParam::new(ptr_ty));
    sig.params.push(AbiParam::new(types::I32));
    sig.params.push(AbiParam::new(ptr_ty));
    sig.params.push(AbiParam::new(ptr_ty));
    sig.returns.push(AbiParam::new(types::I32));
    ctx.func.signature = sig.clone();
    // A fresh name per compile: an address-derived one collides when an op
    // array is dropped (`eval`, re-includes) and a new one lands on its
    // address, and `define_function` then refuses the second definition.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let sym = format!(
        "php_jit_{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let fid = match module.declare_function(&sym, Linkage::Local, &sig) {
        Ok(v) => v,
        Err(_) => return None,
    };
    let mut ssig = module.make_signature();
    ssig.params.push(AbiParam::new(ptr_ty));
    ssig.returns.push(AbiParam::new(types::I32));
    let sfid = module
        .declare_function("php_jit_safepoint", Linkage::Import, &ssig)
        .ok()?;
    ctx.func.name = UserFuncName::user(0, fid.as_u32());

    {
        let mut fctx = FunctionBuilderContext::new();
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fctx);
        let deopt = bcx.create_block();
        let entry = bcx.create_block();
        bcx.switch_to_block(entry);
        bcx.append_block_params_for_function_params(entry);
        let params = bcx.block_params(entry).to_vec();
        let (args_ptr, out_ptr, depth, vm_ptr, counter) =
            (params[0], params[1], params[2], params[3], params[4]);

        let vars: Vec<Variable> = (0..c.nslots).map(|_| bcx.declare_var(types::I64)).collect();
        let zero = bcx.ins().iconst(types::I64, 0);
        for &v in &vars {
            bcx.def_var(v, zero);
        }

        let args_slot = bcx.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            (c.nparams.max(1) * 8) as u32,
            3,
        ));
        let out_slot =
            bcx.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        let args_base = bcx.ins().stack_addr(ptr_ty, args_slot, 0);
        let self_ref = module.declare_func_in_func(fid, &mut bcx.func);
        let safep = module.declare_func_in_func(sfid, &mut bcx.func);
        let flags = MemFlagsData::new();
        let poll = bcx.declare_var(types::I64);
        let interval = bcx
            .ins()
            .iconst(types::I64, crate::timer::POLL_INTERVAL as i64);
        bcx.def_var(poll, interval);

        let start = bcx.create_block();
        let too_deep = bcx
            .ins()
            .icmp_imm_u(IntCC::UnsignedGreaterThan, depth, MAX_DEPTH);
        bcx.ins().brif(too_deep, deopt, &[], start, &[]);

        let read = |bcx: &mut FunctionBuilder, s: Src| -> Value {
            match s {
                Src::Const(v, _) => bcx.ins().iconst(types::I64, v),
                Src::Slot(k) => bcx.use_var(vars[k as usize]),
            }
        };
        let mask_at =
            |i: usize, k: u32| -> u8 { c.masks[i].as_ref().map_or(M_INT, |m| m[k as usize]) };
        let tag_at = |i: usize, s: Src| -> u8 {
            match s {
                Src::Const(_, t) => t,
                Src::Slot(k) => mask_at(i, k),
            }
        };

        // A backward branch target heads a loop, so a safepoint poll there
        // runs once per iteration (a cycle must contain a backward edge).
        let mut loop_head = vec![false; n];
        for (i, inst) in c.insts.iter().enumerate() {
            let target = match *inst {
                Inst::Jmp { target }
                | Inst::JmpIf { target, .. }
                | Inst::JmpEx { target, .. }
                | Inst::JmpSet { target, .. }
                | Inst::Coalesce { target, .. } => target as usize,
                _ => continue,
            };
            if target <= i {
                loop_head[target] = true;
            }
        }

        let mut blocks: Vec<Option<Block>> = vec![None; n];
        blocks[0] = Some(start);
        let mut i = 0;
        while i < n {
            let b = block_at(&mut blocks, &mut bcx, i);
            bcx.switch_to_block(b);
            if loop_head[i] {
                poll_point(&mut bcx, deopt, poll, safep, vm_ptr);
            }
            let inst = c.insts[i];
            let next = i + 1;
            let mut terminated = false;
            match inst {
                Inst::Nop => {}
                Inst::Recv { arg, dst } => {
                    let v = bcx
                        .ins()
                        .load(types::I64, flags, args_ptr, ((arg - 1) * 8) as i32);
                    bcx.def_var(vars[dst as usize], v);
                }
                Inst::Copy { src, dst } => {
                    if let Some(d) = dst {
                        let v = read(&mut bcx, src);
                        bcx.def_var(vars[d as usize], v);
                    }
                }
                Inst::Assign { src, dst, res } => {
                    let v = read(&mut bcx, src);
                    bcx.def_var(vars[dst as usize], v);
                    if let Some(r) = res {
                        bcx.def_var(vars[r as usize], v);
                    }
                }
                Inst::AssignOp { op, lhs, rhs, res } => {
                    let a = bcx.use_var(vars[lhs as usize]);
                    let z = read(&mut bcx, rhs);
                    let v = binop(&mut bcx, deopt, op, a, z, M_INT, M_INT);
                    bcx.def_var(vars[lhs as usize], v);
                    if let Some(r) = res {
                        bcx.def_var(vars[r as usize], v);
                    }
                }
                Inst::Bin { op, a, b, dst } => {
                    let x = read(&mut bcx, a);
                    let z = read(&mut bcx, b);
                    let (ta, tb) = (tag_at(i, a), tag_at(i, b));
                    let v = binop(&mut bcx, deopt, op, x, z, ta, tb);
                    if let Some(d) = dst {
                        bcx.def_var(vars[d as usize], v);
                    }
                }
                Inst::Un { op, a, dst } => {
                    let x = read(&mut bcx, a);
                    let v = if op == Opcode::BwNot {
                        bcx.ins().bnot(x)
                    } else {
                        let cc = if op == Opcode::BoolNot {
                            IntCC::Equal
                        } else {
                            IntCC::NotEqual
                        };
                        let t = bcx.ins().icmp_imm_s(cc, x, 0);
                        bcx.ins().uextend(types::I64, t)
                    };
                    if let Some(d) = dst {
                        bcx.def_var(vars[d as usize], v);
                    }
                }
                Inst::Inc {
                    dec,
                    post,
                    slot,
                    res,
                } => {
                    let old = bcx.use_var(vars[slot as usize]);
                    if mask_at(i, slot) == M_BOOL {
                        // ++/-- leaves booleans untouched
                        if let Some(r) = res {
                            bcx.def_var(vars[r as usize], old);
                        }
                    } else {
                        let one = bcx.ins().iconst(types::I64, 1);
                        let (new, of) = if dec {
                            bcx.ins().ssub_overflow(old, one)
                        } else {
                            bcx.ins().sadd_overflow(old, one)
                        };
                        let cont = bcx.create_block();
                        bcx.ins().brif(of, deopt, &[], cont, &[]);
                        bcx.switch_to_block(cont);
                        bcx.def_var(vars[slot as usize], new);
                        if let Some(r) = res {
                            bcx.def_var(vars[r as usize], if post { old } else { new });
                        }
                    }
                }
                Inst::Cast { to_bool, a, dst } => {
                    let x = read(&mut bcx, a);
                    let v = if to_bool {
                        let t = bcx.ins().icmp_imm_s(IntCC::NotEqual, x, 0);
                        bcx.ins().uextend(types::I64, t)
                    } else {
                        x
                    };
                    if let Some(d) = dst {
                        bcx.def_var(vars[d as usize], v);
                    }
                }
                Inst::Jmp { target } => {
                    let t = block_at(&mut blocks, &mut bcx, target as usize);
                    bcx.ins().jump(t, &[]);
                    terminated = true;
                }
                Inst::JmpIf { nz, a, target } => {
                    let v = read(&mut bcx, a);
                    let cc = if nz { IntCC::NotEqual } else { IntCC::Equal };
                    let t = bcx.ins().icmp_imm_s(cc, v, 0);
                    let taken = block_at(&mut blocks, &mut bcx, target as usize);
                    let fall = if next < n {
                        block_at(&mut blocks, &mut bcx, next)
                    } else {
                        deopt
                    };
                    bcx.ins().brif(t, taken, &[], fall, &[]);
                    terminated = true;
                }
                Inst::JmpEx { nz, a, target, res } => {
                    let v = read(&mut bcx, a);
                    let truth = bcx.ins().icmp_imm_s(IntCC::NotEqual, v, 0);
                    if let Some(r) = res {
                        let b = bcx.ins().uextend(types::I64, truth);
                        bcx.def_var(vars[r as usize], b);
                    }
                    let cc = if nz { IntCC::NotEqual } else { IntCC::Equal };
                    let t = bcx.ins().icmp_imm_s(cc, v, 0);
                    let taken = block_at(&mut blocks, &mut bcx, target as usize);
                    let fall = if next < n {
                        block_at(&mut blocks, &mut bcx, next)
                    } else {
                        deopt
                    };
                    bcx.ins().brif(t, taken, &[], fall, &[]);
                    terminated = true;
                }
                Inst::JmpSet { a, target, res } => {
                    let v = read(&mut bcx, a);
                    let t = bcx.ins().icmp_imm_s(IntCC::NotEqual, v, 0);
                    let then_block = bcx.create_block();
                    let fall = if next < n {
                        block_at(&mut blocks, &mut bcx, next)
                    } else {
                        deopt
                    };
                    bcx.ins().brif(t, then_block, &[], fall, &[]);
                    bcx.switch_to_block(then_block);
                    if let Some(r) = res {
                        bcx.def_var(vars[r as usize], v);
                    }
                    let to = block_at(&mut blocks, &mut bcx, target as usize);
                    bcx.ins().jump(to, &[]);
                    terminated = true;
                }
                Inst::Coalesce { a, target, res } => {
                    // the operand is never null in the compiled subset
                    let v = read(&mut bcx, a);
                    if let Some(r) = res {
                        bcx.def_var(vars[r as usize], v);
                    }
                    let to = block_at(&mut blocks, &mut bcx, target as usize);
                    bcx.ins().jump(to, &[]);
                    terminated = true;
                }
                Inst::Return { src } => {
                    let (status, value) = match src {
                        None => (ST_NULL, None),
                        Some(s) => {
                            let tag = match s {
                                Src::Const(_, t) => t,
                                Src::Slot(k) => mask_at(i, k),
                            };
                            let status = if tag == M_BOOL { ST_BOOL } else { ST_INT };
                            (status, Some(s))
                        }
                    };
                    if let Some(s) = value {
                        let v = read(&mut bcx, s);
                        bcx.ins().store(flags, v, out_ptr, 0);
                    }
                    let r = bcx.ins().iconst(types::I32, status as i64);
                    bcx.ins().return_(&[r]);
                    terminated = true;
                }
                Inst::Send { argno, src } => {
                    let v = read(&mut bcx, src);
                    bcx.ins()
                        .store(flags, v, args_base, ((argno - 1) * 8) as i32);
                }
                Inst::Call { dst } => {
                    // a compiled recursion never returns to the dispatch loop,
                    // so it polls here as well as at a loop back edge
                    poll_call(&mut bcx, deopt, counter, safep, vm_ptr);
                    let o = bcx.ins().stack_addr(ptr_ty, out_slot, 0);
                    let deeper = bcx.ins().iadd_imm_s(depth, 1);
                    let call = bcx
                        .ins()
                        .call(self_ref, &[args_base, o, deeper, vm_ptr, counter]);
                    let status = bcx.inst_results(call)[0];
                    let bad = bcx.ins().icmp_imm_s(IntCC::Equal, status, ST_DEOPT as i64);
                    let null = bcx.ins().icmp_imm_s(IntCC::Equal, status, ST_NULL as i64);
                    let bad = bcx.ins().bor(bad, null);
                    let cont = bcx.create_block();
                    bcx.ins().brif(bad, deopt, &[], cont, &[]);
                    bcx.switch_to_block(cont);
                    if let Some(d) = dst {
                        let v = bcx.ins().stack_load(ptr_ty, types::I64, out_slot, 0);
                        bcx.def_var(vars[d as usize], v);
                    }
                }
            }
            if !terminated {
                if next < n {
                    let t = block_at(&mut blocks, &mut bcx, next);
                    bcx.ins().jump(t, &[]);
                } else {
                    // falling off the end returns null, as in the interpreter
                    bcx.ins().jump(deopt, &[]);
                }
            }
            i = next;
        }

        bcx.switch_to_block(deopt);
        let bad = bcx.ins().iconst(types::I32, ST_DEOPT as i64);
        bcx.ins().return_(&[bad]);

        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }

    module.define_function(fid, &mut ctx).ok()?;
    module.clear_context(&mut ctx);
    module.finalize_definitions().ok()?;
    Some(module.get_finalized_function(fid) as usize)
}

/// Poll the interpreter safepoint every `POLL_INTERVAL` calls or loop
/// iterations, and deoptimise when it reports a pending signal or deadline.
fn poll_point(
    bcx: &mut FunctionBuilder,
    deopt: Block,
    poll: Variable,
    safep: cranelift::codegen::ir::FuncRef,
    vm_ptr: Value,
) {
    let left = bcx.use_var(poll);
    let left = bcx.ins().iadd_imm_s(left, -1);
    bcx.def_var(poll, left);
    let due = bcx.ins().icmp_imm_s(IntCC::Equal, left, 0);
    let check = bcx.create_block();
    let body = bcx.create_block();
    bcx.ins().brif(due, check, &[], body, &[]);
    bcx.switch_to_block(check);
    let interval = bcx
        .ins()
        .iconst(types::I64, crate::timer::POLL_INTERVAL as i64);
    bcx.def_var(poll, interval);
    let call = bcx.ins().call(safep, &[vm_ptr]);
    let hit = bcx.inst_results(call)[0];
    let hit = bcx.ins().icmp_imm_s(IntCC::NotEqual, hit, 0);
    bcx.ins().brif(hit, deopt, &[], body, &[]);
    bcx.switch_to_block(body);
}

/// The call-site poll: the counter lives in the caller's stack frame and a
/// compiled recursion passes its address down, so a deep recursion keeps
/// counting (`depth` cannot serve - it only grows past the poll interval for
/// a recursion deeper than the native cap). Loops keep the counter in a
/// register instead: their iterations are the hot path.
fn poll_call(
    bcx: &mut FunctionBuilder,
    deopt: Block,
    counter: Value,
    safep: cranelift::codegen::ir::FuncRef,
    vm_ptr: Value,
) {
    let flags = MemFlagsData::new();
    let left = bcx.ins().load(types::I32, flags, counter, 0);
    let left = bcx.ins().iadd_imm_s(left, -1);
    bcx.ins().store(flags, left, counter, 0);
    let due = bcx.ins().icmp_imm_s(IntCC::Equal, left, 0);
    let check = bcx.create_block();
    let body = bcx.create_block();
    bcx.ins().brif(due, check, &[], body, &[]);
    bcx.switch_to_block(check);
    let reset = bcx
        .ins()
        .iconst(types::I32, crate::timer::POLL_INTERVAL as i64);
    bcx.ins().store(flags, reset, counter, 0);
    let call = bcx.ins().call(safep, &[vm_ptr]);
    let hit = bcx.inst_results(call)[0];
    let hit = bcx.ins().icmp_imm_s(IntCC::NotEqual, hit, 0);
    bcx.ins().brif(hit, deopt, &[], body, &[]);
    bcx.switch_to_block(body);
}

/// Emit `res`, continuing in a new block, and deoptimise when `of` is set.
fn checked(bcx: &mut FunctionBuilder, deopt: Block, res: Value, of: Value) -> Value {
    let cont = bcx.create_block();
    bcx.ins().brif(of, deopt, &[], cont, &[]);
    bcx.switch_to_block(cont);
    res
}

/// An integer/boolean binary op. `ta`/`tb` are the operands' static tags,
/// which only `===`/`!==` look at. Division, modulo, shifts and overflow jump
/// to `deopt`, where the interpreter produces the float/exception PHP would.
fn binop(
    bcx: &mut FunctionBuilder,
    deopt: Block,
    op: Opcode,
    a: Value,
    b: Value,
    ta: u8,
    tb: u8,
) -> Value {
    match op {
        Opcode::Add | Opcode::Sub | Opcode::Mul => {
            let (res, of) = match op {
                Opcode::Add => bcx.ins().sadd_overflow(a, b),
                Opcode::Sub => bcx.ins().ssub_overflow(a, b),
                _ => bcx.ins().smul_overflow(a, b),
            };
            checked(bcx, deopt, res, of)
        }
        Opcode::Div => {
            let zero = bcx.ins().icmp_imm_s(IntCC::Equal, b, 0);
            let c1 = bcx.create_block();
            bcx.ins().brif(zero, deopt, &[], c1, &[]);
            bcx.switch_to_block(c1);
            // INT_MIN / -1 is a float in PHP and traps in hardware
            let amin = bcx.ins().icmp_imm_s(IntCC::Equal, a, i64::MIN);
            let m1 = bcx.ins().icmp_imm_s(IntCC::Equal, b, -1);
            let both = bcx.ins().band(amin, m1);
            let c2 = bcx.create_block();
            bcx.ins().brif(both, deopt, &[], c2, &[]);
            bcx.switch_to_block(c2);
            let r = bcx.ins().srem(a, b);
            let inexact = bcx.ins().icmp_imm_s(IntCC::NotEqual, r, 0);
            let c3 = bcx.create_block();
            bcx.ins().brif(inexact, deopt, &[], c3, &[]);
            bcx.switch_to_block(c3);
            bcx.ins().sdiv(a, b)
        }
        Opcode::Mod => {
            let zero = bcx.ins().icmp_imm_s(IntCC::Equal, b, 0);
            let c1 = bcx.create_block();
            bcx.ins().brif(zero, deopt, &[], c1, &[]);
            bcx.switch_to_block(c1);
            // `x % -1` is 0, and srem would trap for INT_MIN
            let m1 = bcx.ins().icmp_imm_s(IntCC::Equal, b, -1);
            let neg = bcx.create_block();
            let pos = bcx.create_block();
            let join = bcx.create_block();
            let jp = bcx.append_block_param(join, types::I64);
            bcx.ins().brif(m1, neg, &[], pos, &[]);
            bcx.switch_to_block(neg);
            let zero = bcx.ins().iconst(types::I64, 0);
            bcx.ins().jump(join, &[zero.into()]);
            bcx.switch_to_block(pos);
            let r = bcx.ins().srem(a, b);
            bcx.ins().jump(join, &[r.into()]);
            bcx.switch_to_block(join);
            jp
        }
        Opcode::Sl | Opcode::Sr => {
            let neg = bcx.ins().icmp_imm_s(IntCC::SignedLessThan, b, 0);
            let c1 = bcx.create_block();
            bcx.ins().brif(neg, deopt, &[], c1, &[]);
            bcx.switch_to_block(c1);
            let big = bcx
                .ins()
                .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, b, 64);
            // ishl/sshr mask the count, so both are defined for any b
            let (shifted, wide) = if op == Opcode::Sl {
                let z = bcx.ins().iconst(types::I64, 0);
                (bcx.ins().ishl(a, b), z)
            } else {
                // PHP fills with the sign bit: all ones or all zeros
                let c63 = bcx.ins().iconst(types::I64, 63);
                (bcx.ins().sshr(a, b), bcx.ins().sshr(a, c63))
            };
            bcx.ins().select(big, wide, shifted)
        }
        Opcode::BwOr | Opcode::BwAnd | Opcode::BwXor => match op {
            Opcode::BwOr => bcx.ins().bor(a, b),
            Opcode::BwAnd => bcx.ins().band(a, b),
            _ => bcx.ins().bxor(a, b),
        },
        Opcode::BoolXor => {
            let x = bcx.ins().icmp_imm_s(IntCC::NotEqual, a, 0);
            let y = bcx.ins().icmp_imm_s(IntCC::NotEqual, b, 0);
            let z = bcx.ins().bxor(x, y);
            bcx.ins().uextend(types::I64, z)
        }
        Opcode::IsEqual | Opcode::IsNotEqual => {
            let cc = if op == Opcode::IsEqual {
                IntCC::Equal
            } else {
                IntCC::NotEqual
            };
            let t = bcx.ins().icmp(cc, a, b);
            bcx.ins().uextend(types::I64, t)
        }
        Opcode::IsIdentical | Opcode::IsNotIdentical => {
            if ta != tb {
                // an int and a bool are never identical
                bcx.ins()
                    .iconst(types::I64, (op == Opcode::IsNotIdentical) as i64)
            } else {
                let cc = if op == Opcode::IsIdentical {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let t = bcx.ins().icmp(cc, a, b);
                bcx.ins().uextend(types::I64, t)
            }
        }
        Opcode::IsSmaller | Opcode::IsSmallerOrEqual => {
            let cc = if op == Opcode::IsSmaller {
                IntCC::SignedLessThan
            } else {
                IntCC::SignedLessThanOrEqual
            };
            let t = bcx.ins().icmp(cc, a, b);
            bcx.ins().uextend(types::I64, t)
        }
        Opcode::Spaceship => {
            let lt = bcx.ins().icmp(IntCC::SignedLessThan, a, b);
            let gt = bcx.ins().icmp(IntCC::SignedGreaterThan, a, b);
            let lt = bcx.ins().uextend(types::I64, lt);
            let gt = bcx.ins().uextend(types::I64, gt);
            bcx.ins().isub(gt, lt)
        }
        _ => unreachable!("eligible binop"),
    }
}
