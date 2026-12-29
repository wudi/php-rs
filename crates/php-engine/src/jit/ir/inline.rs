//! Inline straight-line, by-value callees into the caller's SSA block.
//! Callee locals never escape. A failed check resumes at the outer INIT,
//! before any sends or pending call state have been installed.
use super::*;
use crate::compile::stmt::{STATIC_ASSIGN_INIT, STATIC_BIND_REF, STATIC_IDX_MASK};
use crate::func::FuncRef;
use crate::object::{Extra, ZObj};
use Opcode::*;

#[derive(Clone)]
enum Local {
    Scalar(ValueId),
    Array(ValueId),
    Closure(FuncRef),
}
impl Local {
    fn scalar(&self) -> Option<ValueId> {
        if let Self::Scalar(x) = self {
            Some(*x)
        } else {
            None
        }
    }
}

fn closure(obj: &ZObj) -> Option<FuncRef> {
    let extra = obj.extra.try_borrow().ok()?;
    let Extra::Closure(cl) = &*extra else {
        return None;
    };
    (!cl.fake && cl.magic_name.is_none() && cl.this.is_none()).then(|| cl.func.clone())
}

fn sends(ops: &[Op], init: usize) -> Option<usize> {
    let mut ip = init + 1;
    while let Some(op) = ops.get(ip) {
        if op.code == DoFcall {
            return Some(ip);
        }
        if !matches!(op.code, SendVal | SendVar | SendVarEx) || !op.op2.is_unused() {
            return None;
        }
        ip += 1;
    }
    None
}

fn integer(oa: &OpArray, key: Operand) -> Option<i64> {
    let Operand::Const(c) = key else { return None };
    let Zval::Long(n) = oa.literals.get(c as usize)? else {
        return None;
    };
    Some(*n)
}

impl Builder<'_, '_> {
    pub(super) fn inline_call(
        &mut self,
        ip: usize,
        end: usize,
        state: &Snapshot,
    ) -> Option<(usize, ValueId)> {
        let oa = self.oa;
        let op = &oa.ops[ip];
        let last = sends(&oa.ops[..end], ip)?;
        let frame = &self.vm.frames[self.fi];
        let mut receiver = None;
        let mut captures = None;
        let func = match op.code {
            InitFcallByName | InitNsFcallByName => {
                let f = oa.cached_function(ip)?;
                self.entry_guard(Kind::VerifyCall(ip, f.as_ptr() as usize), Type::Any);
                f
            }
            InitDynamicCall => {
                let Operand::Cv(cv) = op.op2 else { return None };
                if self.slots.contains_key(&Slot::Local(cv)) {
                    return None;
                }
                let Zval::Obj(obj) = frame.slots.get(cv as usize)? else {
                    return None;
                };
                let f = closure(obj)?;
                self.entry_guard(
                    Kind::VerifyClosure(cv, f.as_ptr() as usize, None),
                    Type::Any,
                );
                captures = Some((cv, obj.clone()));
                f
            }
            InitMethodCall => {
                if !abi::ZvalAbi::get().zobj_fast_layout || !self.properties.is_empty() {
                    return None;
                }
                let cv = receiver_key(op.op1)?;
                let obj = match cv {
                    None => frame.this.as_ref()?,
                    Some(cv) if !self.slots.contains_key(&Slot::Local(cv)) => {
                        let Zval::Obj(o) = frame.slots.get(cv as usize)? else {
                            return None;
                        };
                        o
                    }
                    _ => return None,
                };
                let site = op.ext & !crate::opcode::METHOD_NAME_LOWERCASE;
                if site == 0 || !matches!(op.op2, Operand::Const(_)) {
                    return None;
                }
                let ce = obj.ce();
                let idx = oa.method_cache.get_scoped(site, ce.id, frame.scope())?;
                let (_, f) = ce.methods.get_index(idx)?;
                if f.flags & acc::STATIC != 0 {
                    return None;
                }
                let value = self.entry_guard(Kind::Receiver(cv, ce.id, frame.scope()), Type::Any);
                receiver = Some((value, ce.id));
                f.clone()
            }
            _ => return None,
        };
        let mut args = Vec::new();
        for send in &oa.ops[ip + 1..last] {
            let arg = self.operand(send.op1)?;
            if !matches!(self.graph.ty(arg), Type::Int | Type::Float | Type::Bool) {
                return None;
            }
            args.push(arg);
        }
        let ret = self.inline_body(&func, &args, receiver, captures, state, 0)?;
        let Local::Array(value) = ret else {
            return Some((last, ret.scalar()?));
        };
        // Scalar replacement is valid only when the temporary array is
        // immediately consumed by a read of index zero or a dead write.
        let tmp = oa.ops[last].result;
        let Operand::Tmp(t) = tmp else { return None };
        self.entry_guard(Kind::GuardTag(t, Type::Any), Type::Any);
        let tail = &oa.ops[last + 1..end];
        let first = tail.first()?;
        if first.op1 != tmp {
            return None;
        }
        let used = match first.code {
            FetchDimR if integer(oa, first.op2) == Some(0) => 1,
            PathBegin | AssignDim => {
                let offset = usize::from(first.code == PathBegin);
                if offset == 1 && (first.ext != path_base::VAR || tail.get(1)?.op1 != Operand::Path)
                {
                    return None;
                }
                let dim = tail.get(offset)?;
                let data = tail.get(offset + 1)?;
                if dim.code != AssignDim || !dim.result.is_unused() || data.code != OpData {
                    return None;
                }
                integer(oa, dim.op2)?;
                self.operand(data.op1)?;
                offset + 2
            }
            _ => return None,
        };
        if tail[used..]
            .iter()
            .take_while(|o| o.result != tmp)
            .any(|o| o.op1 == tmp || o.op2 == tmp)
        {
            return None;
        }
        Some((last + used, value))
    }

    fn inline_value(
        &mut self,
        oa: &OpArray,
        locals: &BTreeMap<u32, Local>,
        src: Operand,
    ) -> Option<Local> {
        match src {
            Operand::Cv(i) | Operand::Tmp(i) => locals.get(&i).cloned(),
            Operand::Const(i) => Some(match oa.literals.get(i as usize)? {
                Zval::Long(n) => Local::Scalar(self.constant(*n as u64, Type::Int)),
                Zval::Double(f) => Local::Scalar(self.constant(f.to_bits(), Type::Float)),
                Zval::Bool(v) => Local::Scalar(self.constant(u64::from(*v), Type::Bool)),
                Zval::Arr(a) if a.len() == 1 => {
                    let n = a.query_int(0, |v| {
                        if let Zval::Long(n) = v {
                            Some(*n)
                        } else {
                            None
                        }
                    })??;
                    Local::Array(self.constant(n as u64, Type::Int))
                }
                _ => return None,
            }),
            _ => None,
        }
    }

    fn inline_type(&mut self, x: Local, mask: u32) -> Option<Local> {
        if mask & mask::MIXED != 0 {
            return Some(x);
        }
        match x {
            Local::Array(_) if mask & mask::ARRAY != 0 => Some(x),
            Local::Scalar(v) => match self.graph.ty(v) {
                Type::Int if mask & mask::LONG != 0 => Some(x),
                Type::Float if mask & mask::DOUBLE != 0 => Some(x),
                Type::Bool if mask & mask::BOOL == mask::BOOL => Some(x),
                Type::Int if mask & mask::DOUBLE != 0 => Some(Local::Scalar(self.push(
                    Kind::ToFloat(v),
                    Type::Float,
                    None,
                ))),
                _ => None,
            },
            _ => None,
        }
    }

    fn inline_body(
        &mut self,
        func: &FuncRef,
        args: &[ValueId],
        receiver: Option<(ValueId, u32)>,
        captures: Option<(u32, ZObj)>,
        state: &Snapshot,
        depth: usize,
    ) -> Option<Local> {
        let oa = func.op_array()?;
        if depth > 2
            || func.is_variadic()
            || func.returns_ref()
            || func.hook.is_some()
            || func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
            || oa.is_generator
            || !oa.try_catch.is_empty()
            || !oa.auto_globals.is_empty()
            || oa.ops.len() > 28
            || args.len() < func.params.len()
            || (captures.is_none() && !oa.statics.is_empty())
        {
            return None;
        }
        let mut locals = BTreeMap::new();
        for (i, p) in func.params.iter().enumerate() {
            if p.by_ref || p.prefer_ref {
                return None;
            }
            let mut x = Local::Scalar(args[i]);
            if let Some(ty) = &p.ty {
                x = self.inline_type(x, ty.mask)?
            }
            locals.insert(i as u32, x);
        }
        let mut ip = 0;
        while let Some(op) = oa.ops.get(ip) {
            let mut dst = op.result;
            let value = match op.code {
                Recv | Nop | Free => {
                    ip += 1;
                    continue;
                }
                BindStatic if op.ext & (STATIC_BIND_REF | STATIC_ASSIGN_INIT) == 0 => {
                    let (cv, obj) = captures.as_ref()?;
                    let extra = obj.extra.try_borrow().ok()?;
                    let Extra::Closure(cl) = &*extra else {
                        return None;
                    };
                    let idx = (op.ext & STATIC_IDX_MASK) as usize;
                    let statics = cl.statics.try_borrow().ok()?;
                    let (kind, bits, value) = match statics.get(idx)? {
                        Zval::Long(n) => (
                            0,
                            *n as u64,
                            Local::Scalar(self.constant(*n as u64, Type::Int)),
                        ),
                        Zval::Double(n) => (
                            1,
                            n.to_bits(),
                            Local::Scalar(self.constant(n.to_bits(), Type::Float)),
                        ),
                        Zval::Obj(inner) => {
                            let f = closure(inner)?;
                            if !f.op_array()?.statics.is_empty() {
                                return None;
                            }
                            (2, f.as_ptr() as u64, Local::Closure(f))
                        }
                        _ => return None,
                    };
                    self.entry_guard(
                        Kind::VerifyClosure(*cv, func.as_ptr() as usize, Some((idx, kind, bits))),
                        Type::Any,
                    );
                    dst = op.op1;
                    value
                }
                InitFcallByName | InitNsFcallByName | InitDynamicCall if depth < 2 => {
                    let f = if op.code == InitDynamicCall {
                        let Local::Closure(f) = self.inline_value(oa, &locals, op.op2)? else {
                            return None;
                        };
                        f
                    } else {
                        oa.cached_function(ip)?
                    };
                    let last = sends(&oa.ops, ip)?;
                    let mut sub = Vec::new();
                    for send in &oa.ops[ip + 1..last] {
                        sub.push(self.inline_value(oa, &locals, send.op1)?.scalar()?);
                    }
                    ip = last;
                    dst = oa.ops[ip].result;
                    self.inline_body(&f, &sub, None, None, state, depth + 1)?
                }
                FetchObjR | FetchObjIs if op.op1.is_unused() && op.ext != 0 => {
                    let (obj, ce) = receiver?;
                    let slot = oa.property_cache.get(op.ext, ce, func.scope)?;
                    let ptr = self.push(
                        Kind::ObjectSlot(obj, slot.try_into().ok()?),
                        Type::Any,
                        Some(state.clone()),
                    );
                    Local::Scalar(self.push(Kind::SlotLong(ptr), Type::Int, Some(state.clone())))
                }
                InitArray if op.ext == 0 && op.op2.is_unused() => {
                    let v = self.inline_value(oa, &locals, op.op1)?.scalar()?;
                    if self.graph.ty(v) != Type::Int {
                        return None;
                    }
                    Local::Array(v)
                }
                FetchDimR if integer(oa, op.op2) == Some(0) => {
                    let Local::Array(v) = self.inline_value(oa, &locals, op.op1)? else {
                        return None;
                    };
                    Local::Scalar(v)
                }
                Assign | AssignOp => {
                    let Operand::Cv(cv) = op.op1 else { return None };
                    let mut rhs = self.inline_value(oa, &locals, op.op2)?.scalar()?;
                    if op.code == AssignOp {
                        let lhs = locals.get(&cv)?.scalar()?;
                        rhs = self.binary(
                            crate::vm::paths::opcode_from_ext(op.ext),
                            lhs,
                            rhs,
                            state.clone(),
                        )?;
                    }
                    locals.insert(cv, Local::Scalar(rhs));
                    Local::Scalar(rhs)
                }
                PreInc | PostInc | PreDec | PostDec => {
                    let Operand::Cv(cv) = op.op1 else { return None };
                    let old = locals.get(&cv)?.scalar()?;
                    if !matches!(self.graph.ty(old), Type::Int | Type::Float) {
                        return None;
                    }
                    let one = self.constant(1, Type::Int);
                    let new = self.binary(
                        if matches!(op.code, PreInc | PostInc) {
                            Add
                        } else {
                            Sub
                        },
                        old,
                        one,
                        state.clone(),
                    )?;
                    locals.insert(cv, Local::Scalar(new));
                    Local::Scalar(if matches!(op.code, PostInc | PostDec) {
                        old
                    } else {
                        new
                    })
                }
                Add | Sub | Mul | Div | Mod | BwAnd | BwOr | BwXor | Sl | Sr => {
                    let x = self.inline_value(oa, &locals, op.op1)?.scalar()?;
                    let y = self.inline_value(oa, &locals, op.op2)?.scalar()?;
                    Local::Scalar(self.binary(op.code, x, y, state.clone())?)
                }
                Cast => {
                    let x = self.inline_value(oa, &locals, op.op1)?.scalar()?;
                    let v = match (op.ext, self.graph.ty(x)) {
                        (CAST_LONG, Type::Int) | (CAST_DOUBLE, Type::Float) => x,
                        (CAST_LONG, Type::Float) => {
                            self.push(Kind::ToInt(x), Type::Int, Some(state.clone()))
                        }
                        (CAST_DOUBLE, Type::Int) => self.push(Kind::ToFloat(x), Type::Float, None),
                        _ => return None,
                    };
                    Local::Scalar(v)
                }
                QmAssign | CopyTmp => self.inline_value(oa, &locals, op.op1)?,
                Return | VerifyReturnType => {
                    let mut x = self.inline_value(oa, &locals, op.op1)?;
                    if let Some(ty) = &func.ret_type {
                        x = self.inline_type(x, ty.mask)?
                    }
                    if op.code == Return {
                        return Some(x);
                    }
                    x
                }
                _ => return None,
            };
            match dst {
                Operand::Tmp(t) | Operand::Cv(t) => {
                    locals.insert(t, value);
                }
                Operand::Unused => {}
                _ => return None,
            }
            ip += 1;
        }
        None
    }
}
