//! Form basic blocks, specialize entry arguments from the current activation
//! and rename slots into SSA. Only CVs can be live around the loop backedge.

use std::collections::{BTreeMap, BTreeSet};

use super::graph::*;
use crate::func::{FastBuiltin, acc};
use crate::jit::abi;
use crate::opcode::{Op, OpArray, Opcode, Operand, path_base};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

type Slots = BTreeMap<u32, ValueId>;

// Only interned one-byte strings can be freely replaced on an exit, even
// when the original value was never overwritten along the selected path.
pub(super) extern "C" fn interned_byte(z: &Zval) -> u64 {
    if let Zval::Str(s) = z
        && let &[byte] = s.as_bytes()
        && ZStr::ptr_eq(s, &ZStr::one_byte(byte))
    {
        return u64::from(byte);
    }
    256
}

fn specialize(z: &Zval) -> Option<Type> {
    Some(match z {
        Zval::Long(_) => Type::Int,
        Zval::Double(_) => Type::Float,
        Zval::Bool(_) => Type::Bool,
        Zval::Str(_) => Type::StrPtr,
        _ => return None,
    })
}

// PathObj uses jmp for its read cache and a Path receiver. FetchObjR uses
// ext and Unused. Both resolve the current frame's receiver on every entry.
pub(super) extern "C" fn resolve(vm: &Vm<'_>, fi: usize, oa: &OpArray, ip: usize) -> *const Zval {
    let op = &oa.ops[ip];
    if op.code == Opcode::FetchObjR {
        // SAFETY: the builder accepts only literal reads of the active $this.
        return unsafe { abi::jit_resolve_declared_prop(vm, fi, oa, ip, 0) };
    }
    let frame = &vm.frames[fi];
    let Some(obj) = &frame.this else {
        return std::ptr::null();
    };
    let ce = obj.ce().id;
    let Some(slot) = oa
        .property_cache
        .get(op.jmp, ce, frame.scope.as_ref().map(|s| s.id))
    else {
        return std::ptr::null();
    };
    // SAFETY: the frame owns the receiver. Check lazy/frozen state before
    // borrowing its declared tail, just as for a direct property read.
    unsafe {
        let ptr = abi::jit_check_obj_class(vm, fi, 0, 1, ce);
        if ptr.is_null() {
            return std::ptr::null();
        }
        abi::jit_obj_prop_ptr(ptr, slot)
    }
}

struct Builder<'a, 'vm> {
    vm: &'a Vm<'vm>,
    fi: usize,
    oa: &'a OpArray,
    graph: Graph,
    starts: BTreeMap<usize, BlockId>,
    incoming: Vec<Option<Slots>>,
    slots: Slots,
    block: BlockId,
    header: usize,
    has_backedge: bool,
}

pub(super) fn build(
    vm: &Vm<'_>,
    fi: usize,
    oa: &OpArray,
    header: usize,
    end: usize,
) -> Option<Graph> {
    use Opcode::*;
    let ops = oa.ops.get(header..=end)?;
    if ops.is_empty() || ops.len() > 256 {
        return None;
    }
    let mut leaders = BTreeSet::from([header]);
    let mut written = BTreeSet::new();
    for (index, op) in ops.iter().enumerate() {
        match op.code {
            Jmp | JmpZ | JmpNz | JmpZEx | JmpNzEx => {
                let dest = op.jmp as usize;
                let ip = header + index;
                // Each activation has a single polling header. Nested cycles
                // belong to the existing nested-loop compiler.
                if (header..=ip).contains(&dest) && dest != header {
                    return None;
                }
                if (header..=end).contains(&dest) {
                    leaders.insert(dest);
                }
                if ip < end {
                    leaders.insert(ip + 1);
                }
            }
            Assign | AssignOp | PreInc | PreDec | PostInc | PostDec => {
                if let Operand::Cv(cv) = op.op1 {
                    written.insert(cv);
                }
            }
            _ => {}
        }
    }
    if written.len() > 32 {
        return None;
    }
    let mut b = Builder {
        vm,
        fi,
        oa,
        header,
        starts: leaders
            .iter()
            .enumerate()
            .map(|(i, &ip)| (ip, BlockId(i)))
            .collect(),
        graph: Graph::default(),
        block: BlockId(0),
        incoming: vec![None; leaders.len()],
        slots: Slots::new(),
        has_backedge: false,
    };
    b.graph.blocks.resize_with(leaders.len(), Block::default);
    for cv in written {
        let z = vm.frames[fi].slots.get(cv as usize)?;
        let ty = specialize(z)?;
        let value = if ty == Type::StrPtr {
            if interned_byte(z) > 255 {
                return None;
            }
            b.entry_guard(Kind::LoadByte(cv), Type::Byte)
        } else {
            b.load(cv, ty)
        };
        b.slots.insert(cv, value);
    }
    b.graph.entry.body = std::mem::take(&mut b.graph.blocks[0].body);
    b.graph.entry.next = Some(b.edge(header)?);
    b.has_backedge = false;
    let mut leaders = leaders.into_iter().peekable();
    while let Some(start) = leaders.next() {
        b.block = b.starts[&start];
        let Some(slots) = b.incoming[b.block.0].clone() else {
            continue;
        };
        b.slots = slots;
        if start == header {
            b.graph.poll = b.snapshot(header);
        }
        b.lower(start, leaders.peek().copied().unwrap_or(end + 1))?;
    }
    b.has_backedge.then_some(b.graph)
}

impl Builder<'_, '_> {
    fn push(&mut self, kind: Kind, ty: Type, exit: Option<Snapshot>) -> ValueId {
        let id = self.graph.value(kind, ty, exit);
        self.graph.blocks[self.block.0].body.push(id);
        id
    }

    fn snapshot(&self, ip: usize) -> Snapshot {
        Snapshot {
            ip,
            slots: self.slots.iter().map(|(&s, &v)| (s, v)).collect(),
        }
    }

    fn entry_guard(&mut self, kind: Kind, ty: Type) -> ValueId {
        self.push(
            kind,
            ty,
            Some(Snapshot {
                ip: self.header,
                slots: vec![],
            }),
        )
    }

    fn edge(&mut self, ip: usize) -> Option<Edge> {
        let Some(&dest) = self.starts.get(&ip) else {
            return Some(Edge::Exit(self.snapshot(ip)));
        };
        if ip == self.header {
            self.has_backedge = true;
        }
        if let Some(params) = &self.incoming[dest.0] {
            if params.len() != self.slots.len() {
                return None;
            }
            for (&slot, &id) in params {
                if self.graph.ty(*self.slots.get(&slot)?) != self.graph.ty(id) {
                    return None;
                }
            }
        } else {
            let mut params = Slots::new();
            for (&slot, &id) in &self.slots {
                let param = self.graph.value(Kind::Param, self.graph.ty(id), None);
                params.insert(slot, param);
                self.graph.blocks[dest.0].params.push(param);
            }
            self.incoming[dest.0] = Some(params);
        }
        Some(Edge::Jump(dest, self.slots.values().copied().collect()))
    }

    fn load(&mut self, cv: u32, ty: Type) -> ValueId {
        self.entry_guard(Kind::GuardTag(cv, ty), Type::Any);
        self.push(Kind::LoadSlot(cv), ty, None)
    }

    fn constant(&mut self, bits: u64, ty: Type) -> ValueId {
        self.push(Kind::Const(bits), ty, None)
    }

    fn operand(&mut self, src: Operand) -> Option<ValueId> {
        match src {
            Operand::Cv(cv) => {
                if let Some(&v) = self.slots.get(&cv) {
                    return Some(v);
                }
                let ty = specialize(self.vm.frames[self.fi].slots.get(cv as usize)?)?;
                Some(self.load(cv, ty))
            }
            Operand::Tmp(t) => self.slots.remove(&t),
            Operand::Const(c) => Some(match self.oa.literals.get(c as usize)? {
                Zval::Long(n) => self.constant(*n as u64, Type::Int),
                Zval::Bool(b) => self.constant(u64::from(*b), Type::Bool),
                Zval::Double(f) => self.constant(f.to_bits(), Type::Float),
                Zval::Str(_) => self.push(Kind::Literal(c), Type::StrPtr, None),
                _ => return None,
            }),
            _ => None,
        }
    }

    fn result(&mut self, dst: Operand, v: ValueId) -> Option<()> {
        match dst {
            Operand::Unused => {}
            Operand::Tmp(t) => {
                // Reusing a slot with a live owner would skip its destructor.
                self.vm.frames[self.fi].slots.get(t as usize)?;
                self.entry_guard(Kind::GuardTag(t, Type::Any), Type::Any);
                self.slots.insert(t, v);
            }
            Operand::Cv(cv) if self.graph.ty(*self.slots.get(&cv)?) == self.graph.ty(v) => {
                self.slots.insert(cv, v);
            }
            _ => return None,
        }
        Some(())
    }

    fn property(&mut self, ip: usize) -> Option<ValueId> {
        let op = &self.oa.ops[ip];
        if !matches!(op.op2, Operand::Const(_)) {
            return None;
        }
        let ptr = resolve(self.vm, self.fi, self.oa, ip);
        // SAFETY: no VM callbacks or owner changes between resolution and inspection.
        let ty = specialize(unsafe { ptr.as_ref()? })?;
        matches!(ty, Type::Int | Type::StrPtr).then(|| self.entry_guard(Kind::Property(ip), ty))
    }

    fn unary(&mut self, code: Opcode, x: ValueId) -> Option<ValueId> {
        use Opcode::*;
        let ty = match (code, self.graph.ty(x)) {
            (BwNot, Type::Int) => Type::Int,
            (Bool | BoolNot, Type::Int | Type::Bool | Type::Byte) => Type::Bool,
            _ => return None,
        };
        Some(self.push(Kind::Unary(code, x), ty, None))
    }

    fn byte_literal(&mut self, x: ValueId) -> Option<ValueId> {
        let Kind::Literal(c) = self.graph.values[x.0].kind else {
            return None;
        };
        let Zval::Str(s) = self.oa.literals.get(c as usize)? else {
            return None;
        };
        let &[byte] = s.as_bytes() else { return None };
        Some(self.constant(u64::from(byte), Type::Byte))
    }

    fn binary(
        &mut self,
        code: Opcode,
        mut x: ValueId,
        mut y: ValueId,
        state: Snapshot,
    ) -> Option<ValueId> {
        use Opcode::*;
        let strict = matches!(code, IsIdentical | IsNotIdentical);
        if self.graph.ty(x) == Type::Byte && self.graph.ty(y) == Type::StrPtr {
            y = self.byte_literal(y)?;
        }
        if self.graph.ty(y) == Type::Byte && self.graph.ty(x) == Type::StrPtr {
            x = self.byte_literal(x)?;
        }
        let ty = self.graph.ty(x);
        if ty != self.graph.ty(y) {
            if strict {
                return Some(self.constant(u64::from(code == IsNotIdentical), Type::Bool));
            }
            return None;
        }
        let (out, guard) = match (code, ty) {
            (Add | Sub | Mul | Mod | Sl | Sr, Type::Int) => (ty, Some(state)),
            (Add | Sub | Mul, Type::Float) | (BwAnd | BwOr | BwXor, Type::Int) => (ty, None),
            (IsSmaller | IsSmallerOrEqual, Type::Int)
            | (
                IsIdentical | IsNotIdentical | IsEqual | IsNotEqual,
                Type::Int | Type::Bool | Type::Byte,
            ) => (Type::Bool, None),
            _ => return None,
        };
        Some(self.push(Kind::Binary(code, x, y), out, guard))
    }

    fn lower(&mut self, mut ip: usize, end: usize) -> Option<()> {
        use Opcode::*;
        let block = self.block.0;
        while ip < end {
            let op = &self.oa.ops[ip];
            let state = self.snapshot(ip);
            let mut result = op.result;
            let v = match op.code {
                Nop => {
                    ip += 1;
                    continue;
                }
                Free => {
                    self.operand(op.op1)?;
                    ip += 1;
                    continue;
                }
                Jmp => {
                    self.graph.blocks[block].next = Some(self.edge(op.jmp as usize)?);
                    return Some(());
                }
                JmpZ | JmpNz | JmpZEx | JmpNzEx => {
                    let x = self.operand(op.op1)?;
                    let test = if self.graph.ty(x) == Type::Bool {
                        x
                    } else {
                        self.unary(Bool, x)?
                    };
                    let extended = matches!(op.code, JmpZEx | JmpNzEx);
                    if extended {
                        self.result(result, test)?;
                    }
                    let taken = self.edge(op.jmp as usize)?;
                    if extended && let Operand::Tmp(t) = result {
                        self.slots.remove(&t);
                    }
                    self.graph.blocks[block].branch =
                        Some((test, matches!(op.code, JmpNz | JmpNzEx), taken));
                    self.graph.blocks[block].next = Some(self.edge(ip + 1)?);
                    return Some(());
                }
                PreInc | PostInc | PreDec | PostDec => {
                    let old = self.operand(op.op1)?;
                    if self.graph.ty(old) != Type::Int {
                        return None;
                    }
                    let one = self.constant(1, Type::Int);
                    let code = if matches!(op.code, PreInc | PostInc) {
                        Add
                    } else {
                        Sub
                    };
                    let new = self.binary(code, old, one, state)?;
                    self.result(op.op1, new)?;
                    if matches!(op.code, PostInc | PostDec) {
                        old
                    } else {
                        new
                    }
                }
                Assign | AssignOp => {
                    let rhs = self.operand(op.op2)?;
                    let v = if op.code == Assign {
                        self.push(Kind::Copy(rhs), self.graph.ty(rhs), None)
                    } else {
                        let lhs = self.operand(op.op1)?;
                        self.binary(crate::vm::paths::opcode_from_ext(op.ext), lhs, rhs, state)?
                    };
                    self.result(op.op1, v)?;
                    v
                }
                QmAssign | CopyTmp => {
                    let x = if let (CopyTmp, Operand::Tmp(t)) = (op.code, op.op1) {
                        *self.slots.get(&t)?
                    } else {
                        self.operand(op.op1)?
                    };
                    self.push(Kind::Copy(x), self.graph.ty(x), None)
                }
                Bool | BoolNot | BwNot => {
                    let x = self.operand(op.op1)?;
                    self.unary(op.code, x)?
                }
                Add | Sub | Mul | Mod | Sl | Sr | BwAnd | BwOr | BwXor | IsEqual | IsNotEqual
                | IsIdentical | IsNotIdentical | IsSmaller | IsSmallerOrEqual => {
                    let x = self.operand(op.op1)?;
                    let y = self.operand(op.op2)?;
                    self.binary(op.code, x, y, state)?
                }
                FetchObjR if op.op1.is_unused() && op.ext != 0 => self.property(ip)?,
                Strlen => {
                    let x = self.operand(op.op1)?;
                    if self.graph.ty(x) != Type::StrPtr {
                        return None;
                    }
                    self.push(Kind::Len(x), Type::Int, None)
                }
                FetchDimR => {
                    let index = self.operand(op.op2)?;
                    if self.graph.ty(index) != Type::Int {
                        return None;
                    }
                    let (data, len, ty) = if let Operand::Cv(cv) = op.op1
                        && let Some(Zval::Arr(arr)) = self.vm.frames[self.fi].slots.get(cv as usize)
                    {
                        // Leave row binding, float arrays and other layouts to
                        // the specialized loop tier. Never trust a sample at run time.
                        if self.slots.contains_key(&cv)
                            || arr.jit_packed_slice_ptr().is_none()
                            || !arr
                                .query(&crate::array::Key::Int(0), |z| matches!(z, Zval::Long(_)))?
                        {
                            return None;
                        }
                        let data = self.entry_guard(Kind::PackedData(cv), Type::Any);
                        let len = self.push(Kind::PackedLen(data), Type::Int, None);
                        (data, len, Type::Int)
                    } else {
                        let s = self.operand(op.op1)?;
                        if self.graph.ty(s) != Type::StrPtr {
                            return None;
                        }
                        let len = self.push(Kind::Len(s), Type::Int, None);
                        let data = self.push(Kind::Data(s), Type::Any, None);
                        (data, len, Type::Byte)
                    };
                    self.push(Kind::Fetch { data, len, index }, ty, Some(state))
                }
                InitFcallByName | InitNsFcallByName => {
                    let checkpoint = self.graph.blocks[block].body.len();
                    let Some((last, v)) = self.call(ip, end, &state) else {
                        // An unknown call on a cold arm need not prevent the
                        // other arm from reaching the native backedge.
                        self.graph.blocks[block].body.truncate(checkpoint);
                        self.graph.blocks[block].next = Some(Edge::Exit(state));
                        return Some(());
                    };
                    ip = last;
                    result = self.oa.ops[ip].result;
                    v
                }
                _ => {
                    // A cold branch may leave the region before an effect.
                    self.graph.blocks[block].next = Some(Edge::Exit(state));
                    return Some(());
                }
            };
            self.result(result, v)?;
            ip += 1;
        }
        self.graph.blocks[block].next = Some(self.edge(end)?);
        Some(())
    }

    fn call(&mut self, init: usize, end: usize, state: &Snapshot) -> Option<(usize, ValueId)> {
        use Opcode::*;
        let func = self.oa.cached_function(init)?;
        if func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
            || func.hook.is_some()
            || !self.vm.bundled_function_semantics(&func)
        {
            return None;
        }
        let builtin = func.fast_builtin()?;
        let mut args = Vec::new();
        let mut ip = init + 1;
        while ip < end {
            let op: &Op = &self.oa.ops[ip];
            match op.code {
                DoFcall => break,
                SendVal | SendVar | SendVarEx if op.op2.is_unused() => {
                    args.push(self.operand(op.op1)?)
                }
                PathBegin if op.ext == path_base::THIS && op.op1.is_unused() && ip + 2 < end => {
                    let prop = &self.oa.ops[ip + 1];
                    let send = &self.oa.ops[ip + 2];
                    if prop.code != PathObj
                        || prop.jmp == 0
                        || send.code != SendVarEx
                        || send.op1 != Operand::Path
                        || !send.op2.is_unused()
                    {
                        return None;
                    }
                    args.push(self.property(ip + 1)?);
                    ip += 2;
                }
                FetchObjR if op.op1.is_unused() && op.ext != 0 => {
                    let v = self.property(ip)?;
                    self.result(op.result, v)?;
                }
                _ => return None,
            }
            ip += 1;
        }
        if ip == end || !func.accepts_positional_values(args.len()) {
            return None;
        }
        self.entry_guard(Kind::VerifyCall(init, func.as_ptr() as usize), Type::Any);
        let [s, rest @ ..] = args.as_slice() else {
            return None;
        };
        if self.graph.ty(*s) != Type::StrPtr {
            return None;
        }
        if builtin == FastBuiltin::Strlen && rest.is_empty() {
            return Some((ip, self.push(Kind::Len(*s), Type::Int, None)));
        }
        let [pattern, numeric @ ..] = rest else {
            return None;
        };
        if numeric.iter().any(|&x| self.graph.ty(x) != Type::Int) {
            return None;
        }
        let (search, pattern) = match builtin {
            FastBuiltin::Strpos
                if numeric.len() <= 1 && self.graph.ty(*pattern) == Type::StrPtr =>
            {
                (Search::Position, *pattern)
            }
            FastBuiltin::Strspn | FastBuiltin::Strcspn if numeric.len() <= 2 => {
                let Kind::Literal(c) = self.graph.values[pattern.0].kind else {
                    return None;
                };
                let Zval::Str(chars) = &self.oa.literals[c as usize] else {
                    return None;
                };
                let mut mask = [0u64; 4];
                for &c in chars.as_bytes() {
                    mask[usize::from(c >> 6)] |= 1 << (c & 63);
                }
                (
                    Search::Span {
                        accept: builtin == FastBuiltin::Strspn,
                    },
                    self.push(Kind::Mask(mask), Type::Any, None),
                )
            }
            _ => return None,
        };
        // The entire init/send/do span is effect-free. A helper miss replays
        // INIT so the interpreter can construct the normal pending call.
        let kind = Kind::Scan(
            search,
            *s,
            pattern,
            numeric.first().copied(),
            numeric.get(1).copied(),
        );
        Some((ip, self.push(kind, Type::Int, Some(state.clone()))))
    }
}
