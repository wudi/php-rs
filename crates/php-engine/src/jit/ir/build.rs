//! Form basic blocks, specialize entry arguments from the current activation
//! and rename slots into SSA. Only CVs can be live around the loop backedge.

use std::collections::{BTreeMap, BTreeSet};

use super::graph::*;
use crate::compile::expr::{CAST_BOOL, CAST_DOUBLE, CAST_LONG};
use crate::func::{FastBuiltin, acc};
use crate::jit::abi;
use crate::opcode::{FUSE_NEXT_BRANCH, Op, OpArray, Opcode, Operand, path_base};
use crate::types::mask;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

type Slots = BTreeMap<Slot, ValueId>;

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

// A direct path takes its receiver from the preceding PathBegin. Both
// forms use the live frame and the current visibility scope on every entry.
fn read_site(oa: &OpArray, ip: usize) -> Option<(Operand, u32)> {
    let op = &oa.ops[ip];
    match op.code {
        Opcode::FetchObjR if op.ext != 0 => Some((op.op1, op.ext)),
        Opcode::PathObj if op.jmp != 0 => {
            let begin = oa.ops.get(ip.checked_sub(1)?)?;
            match (begin.code, begin.ext, begin.op1) {
                (Opcode::PathBegin, path_base::THIS, Operand::Unused)
                | (Opcode::PathBegin, path_base::VAR, Operand::Cv(_)) => Some((begin.op1, op.jmp)),
                _ => None,
            }
        }
        _ => None,
    }
}

pub(super) extern "C" fn resolve(
    vm: &Vm<'_>,
    fi: usize,
    oa: &OpArray,
    ip: usize,
    write: u32,
) -> *const Zval {
    let op = &oa.ops[ip];
    let frame = &vm.frames[fi];
    if write != 0 {
        // The ABI tests intersection. A bool carried around the loop may
        // take either value, so a literal true/false declaration is too narrow.
        if write == mask::BOOL {
            let site = op.jmp & !crate::opcode::INTEGER_PROPERTY_UPDATE;
            let scope = frame.scope.as_ref().map(|s| s.id);
            if !frame.this.as_ref().is_some_and(|o| {
                oa.property_cache
                    .get_write(site, o.ce().id, scope)
                    .is_some_and(|(_, t)| t.mask & write == write)
            }) {
                return std::ptr::null();
            }
        }
        // SAFETY: only literal properties of the active $this are eligible.
        return unsafe { abi::jit_resolve_declared_prop(vm, fi, oa, ip, write) };
    }
    let Some((receiver, site)) = read_site(oa, ip) else {
        return std::ptr::null();
    };
    let obj = match receiver {
        Operand::Unused => frame.this.as_ref(),
        Operand::Cv(cv) => match frame.slots.get(cv as usize) {
            Some(Zval::Obj(obj)) => Some(obj),
            _ => None,
        },
        _ => None,
    };
    let Some(obj) = obj else {
        return std::ptr::null();
    };
    let scope = frame.scope.as_ref().map(|s| s.id);
    let Some(slot) = oa.property_cache.get(site, obj.ce().id, scope) else {
        return std::ptr::null();
    };
    if obj.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0
        || obj.slot_flag(slot) != 0
    {
        return std::ptr::null();
    }
    // SAFETY: the frame owns the receiver and the region cannot move it.
    unsafe { abi::jit_obj_prop_ptr(obj.as_ptr(), slot) }
}

struct Builder<'a, 'vm> {
    vm: &'a Vm<'vm>,
    fi: usize,
    oa: &'a OpArray,
    graph: Graph,
    starts: BTreeMap<usize, BlockId>,
    incoming: Vec<Option<Slots>>,
    slots: Slots,
    // A validated write cache authorizes plain reads of the same literal
    // on this receiver and scope. No hook or reference can run in the region.
    properties: BTreeMap<&'a [u8], Slot>,
    reads: BTreeMap<(Option<u32>, &'a [u8]), usize>,
    block: BlockId,
    header: usize,
    has_backedge: bool,
    // Entry placeholders for CVs defined before any read or backedge.
    pending: BTreeMap<u32, ValueId>,
}

// Allow forward branches before the definition (for example a strict
// strpos failure test), provided no in-loop target skips the assignment.
fn overwritten_before_read(ops: &[Op], header: usize, cv: u32) -> bool {
    use Opcode::*;
    let dst = Operand::Cv(cv);
    let mut furthest = header;
    for (i, op) in ops.iter().enumerate() {
        if op.op1 == dst || op.op2 == dst {
            return op.code == Assign && op.op1 == dst && op.op2 != dst && furthest <= header + i;
        }
        if matches!(op.code, Jmp | JmpZ | JmpNz | JmpZEx | JmpNzEx) {
            let target = op.jmp as usize;
            if target == header {
                return false;
            }
            if target < header + ops.len() {
                furthest = furthest.max(target);
            }
        }
    }
    false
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
        properties: BTreeMap::new(),
        reads: BTreeMap::new(),
        has_backedge: false,
        pending: BTreeMap::new(),
    };
    b.graph.blocks.resize_with(leaders.len(), Block::default);
    for cv in written {
        let z = vm.frames[fi].slots.get(cv as usize)?;
        // A plain assignment before any read defines the representation.
        // Until then, the header parameter is observable only on side exits.
        if overwritten_before_read(ops, header, cv) {
            let initial = b.constant(0, Type::Any);
            b.pending.insert(cv, initial);
            b.slots.insert(Slot::Local(cv), initial);
            continue;
        }
        let ty = specialize(z)?;
        let value = if ty == Type::StrPtr && interned_byte(z) <= 255 {
            b.entry_guard(Kind::LoadByte(cv), Type::Byte)
        } else {
            b.load(cv, ty)
        };
        b.slots.insert(Slot::Local(cv), value);
    }
    // Seed loop-carried properties before creating the header parameters.
    // Uncached writes on cold arms will end those arms at the write opcode.
    for (i, op) in ops.iter().enumerate() {
        if matches!(
            op.code,
            AssignObj | AssignObjOp | PreIncObj | PreDecObj | PostIncObj | PostDecObj
        ) && op.op1.is_unused()
            && op.jmp != 0
            && let Some(name) = property_name(oa, op)
            && !b.properties.contains_key(name)
        {
            let ip = header + i;
            let ptr = resolve(vm, fi, oa, ip, mask::LONG | mask::BOOL);
            // SAFETY: the frame holds the object and there are no intervening effects.
            let (ty, mask) = match unsafe { ptr.as_ref() } {
                Some(Zval::Long(_)) => (Type::Int, mask::LONG),
                Some(Zval::Bool(_)) => (Type::Bool, mask::BOOL),
                _ => continue,
            };
            if resolve(vm, fi, oa, ip, mask).is_null() {
                continue;
            }
            let initial = b.entry_guard(Kind::Property(ip, mask), ty);
            let slot = Slot::Property(initial);
            b.properties.insert(name, slot);
            b.slots.insert(slot, initial);
        }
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
    (b.has_backedge && b.pending.is_empty()).then_some(b.graph)
}

fn property_name<'a>(oa: &'a OpArray, op: &Op) -> Option<&'a [u8]> {
    let Operand::Const(c) = op.op2 else {
        return None;
    };
    let Zval::Str(s) = oa.literals.get(c as usize)? else {
        return None;
    };
    Some(s.as_bytes())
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
                if let Some(&v) = self.slots.get(&Slot::Local(cv)) {
                    return (self.graph.ty(v) != Type::Any).then_some(v);
                }
                let ty = specialize(self.vm.frames[self.fi].slots.get(cv as usize)?)?;
                Some(self.load(cv, ty))
            }
            Operand::Tmp(t) => self.slots.remove(&Slot::Local(t)),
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

    fn borrow_operand(&mut self, src: Operand) -> Option<ValueId> {
        match src {
            Operand::Tmp(t) => self.slots.get(&Slot::Local(t)).copied(),
            _ => self.operand(src),
        }
    }

    fn result(&mut self, dst: Operand, v: ValueId) -> Option<()> {
        match dst {
            Operand::Unused => {}
            Operand::Tmp(t) => {
                // Reusing a slot with a live owner would skip its destructor.
                self.vm.frames[self.fi].slots.get(t as usize)?;
                self.entry_guard(Kind::GuardTag(t, Type::Any), Type::Any);
                self.slots.insert(Slot::Local(t), v);
            }
            Operand::Cv(cv) => {
                let old = *self.slots.get(&Slot::Local(cv))?;
                let ty = self.graph.ty(v);
                if let Some(initial) = self.pending.remove(&cv) {
                    // A scalar commit uses a raw store. String commits instead
                    // replace (and drop) the old inert or string value.
                    let guard = if ty.is_string() {
                        Kind::GuardWritable(cv)
                    } else {
                        Kind::GuardTag(cv, Type::Any)
                    };
                    self.entry_guard(guard, Type::Any);
                    self.graph.values[initial.0].ty = ty;
                    // All incoming edges built so far precede this definition.
                    // Carry the previous value through intermediate blocks too.
                    for params in self.incoming.iter().flatten() {
                        let param = params[&Slot::Local(cv)];
                        debug_assert_eq!(self.graph.ty(param), Type::Any);
                        self.graph.values[param.0].ty = ty;
                        self.graph.previous.push(param);
                    }
                } else if self.graph.ty(old) != ty {
                    return None;
                }
                self.slots.insert(Slot::Local(cv), v);
            }
            _ => return None,
        }
        Some(())
    }

    fn property(&mut self, at: &mut usize, end: usize, state: &Snapshot) -> Option<ValueId> {
        let ip = *at;
        let op = &self.oa.ops[ip];
        let name = property_name(self.oa, op)?;
        let receiver = match read_site(self.oa, ip)?.0 {
            Operand::Unused => {
                if let Some(slot) = self.properties.get(name) {
                    return self.slots.get(slot).copied();
                }
                None
            }
            // A CV could alias $this on any entry. Do not hoist a read
            // across a promoted write, even if today's receivers differ.
            Operand::Cv(cv)
                if self.properties.is_empty() && !self.slots.contains_key(&Slot::Local(cv)) =>
            {
                Some(cv)
            }
            _ => return None,
        };
        // FetchObjR and argument paths have different cache sites but borrow
        // the same declared slot for this receiver, literal name and scope.
        let ip = self.reads.get(&(receiver, name)).copied().unwrap_or(ip);
        let ptr = resolve(self.vm, self.fi, self.oa, ip, 0);
        // SAFETY: no VM callbacks or owner changes between resolution and inspection.
        let sample = unsafe { ptr.as_ref()? };
        self.reads.insert((receiver, name), ip);
        if let Zval::Arr(arr) = sample {
            // Fuse the immediate consumer. No snapshot may contain a borrowed
            // array temporary. On a miss replay the fetch or the outer INIT.
            let next = self.oa.ops.get(*at + 1).filter(|_| *at + 1 < end)?;
            match (op.code, op.result, next.code) {
                (Opcode::FetchObjR, Operand::Tmp(t), Opcode::FetchDimR | Opcode::Count)
                    if next.op1 == op.result =>
                {
                    self.entry_guard(Kind::GuardTag(t, Type::Any), Type::Any);
                }
                (Opcode::PathObj, _, Opcode::PathDim) => {}
                _ => return None,
            }
            *at += 1;
            let source = ArraySource::Property(ip);
            if next.code == Opcode::Count {
                return Some(self.entry_guard(Kind::ArrayCount(source), Type::Int));
            }
            let index = self.operand(next.op2)?;
            return self.packed_fetch(source, arr, index, state.clone());
        }
        Some(self.entry_guard(Kind::Property(ip, 0), specialize(sample)?))
    }

    fn unary(&mut self, code: Opcode, x: ValueId, state: Option<Snapshot>) -> Option<ValueId> {
        use Opcode::*;
        let (ty, guard) = match (code, self.graph.ty(x)) {
            (BwNot, Type::Int) => (Type::Int, None),
            (Bool | BoolNot, Type::Int | Type::Bool | Type::Byte) => (Type::Bool, None),
            // PHP 8.5 emits a warning when coercing NAN to bool.
            (Bool | BoolNot, Type::Float) => (Type::Bool, Some(state?)),
            _ => return None,
        };
        Some(self.push(Kind::Unary(code, x), ty, guard))
    }

    fn cast(&mut self, op: &Op, state: Snapshot) -> Option<ValueId> {
        let x = self.operand(op.op1)?;
        let ty = self.graph.ty(x);
        match (op.ext, ty) {
            (CAST_BOOL, _) => self.unary(Opcode::Bool, x, Some(state)),
            (CAST_LONG, Type::Int) | (CAST_DOUBLE, Type::Float) => Some(x),
            (CAST_LONG, Type::Float | Type::Bool | Type::Byte) => {
                let guard = (ty == Type::Float).then_some(state);
                Some(self.push(Kind::ToInt(x), Type::Int, guard))
            }
            (CAST_DOUBLE, Type::Int | Type::Bool | Type::Byte) => {
                let n = if ty == Type::Byte {
                    self.push(Kind::ToInt(x), Type::Int, None)
                } else {
                    x
                };
                Some(self.push(Kind::ToFloat(n), Type::Float, None))
            }
            _ => None,
        }
    }

    fn type_check(&mut self, op: &Op) -> Option<ValueId> {
        let x = self.operand(op.op1)?;
        let bits = match self.graph.ty(x) {
            Type::Int => mask::LONG,
            Type::Float => mask::DOUBLE,
            Type::Bool => {
                if op.ext & mask::MIXED == 0 {
                    match op.ext & mask::BOOL {
                        mask::TRUE => return Some(x),
                        mask::FALSE => return self.unary(Opcode::BoolNot, x, None),
                        _ => {}
                    }
                }
                mask::BOOL
            }
            Type::Byte | Type::StrPtr | Type::Slice => mask::STRING,
            Type::Any => return None,
        };
        Some(self.constant(u64::from(op.ext & (bits | mask::MIXED) != 0), Type::Bool))
    }

    fn byte_literal(&self, x: ValueId) -> Option<u8> {
        let Kind::Literal(c) = self.graph.values[x.0].kind else {
            return None;
        };
        let Zval::Str(s) = self.oa.literals.get(c as usize)? else {
            return None;
        };
        let &[byte] = s.as_bytes() else { return None };
        Some(byte)
    }

    // A length guard makes the following single unaligned load safe even
    // when the string ends at a page boundary.
    fn literal_eq(&mut self, s: ValueId, lit: ValueId) -> Option<ValueId> {
        let Kind::Literal(c) = self.graph.values[lit.0].kind else {
            return None;
        };
        let Zval::Str(text) = &self.oa.literals[c as usize] else {
            return None;
        };
        let width = text.len();
        if !matches!(width, 0 | 1 | 2 | 4 | 8) {
            return None;
        }
        let len = self.length(s)?;
        if width == 0 {
            let zero = self.constant(0, Type::Int);
            return Some(self.push(
                Kind::Binary(Opcode::IsIdentical, len, zero),
                Type::Bool,
                None,
            ));
        }
        let mut bytes = [0; 8];
        bytes[..width].copy_from_slice(text.as_bytes());
        let data = self.push(Kind::Data(s), Type::Any, None);
        let kind = Kind::LiteralEq {
            data,
            len,
            width: width as u8,
            bits: u64::from_le_bytes(bytes),
        };
        Some(self.push(kind, Type::Bool, None))
    }

    fn binary(
        &mut self,
        code: Opcode,
        mut x: ValueId,
        mut y: ValueId,
        state: Snapshot,
    ) -> Option<ValueId> {
        use Opcode::*;
        // Loose string comparison is numeric only if both strings are
        // numeric. A single byte can be numeric only for an ASCII digit.
        let code = if matches!(code, IsEqual | IsNotEqual)
            && self.graph.ty(x).is_string()
            && self.graph.ty(y).is_string()
            && [x, y]
                .into_iter()
                .any(|v| self.byte_literal(v).is_some_and(|b| !b.is_ascii_digit()))
        {
            if code == IsEqual {
                IsIdentical
            } else {
                IsNotIdentical
            }
        } else {
            code
        };
        let strict = matches!(code, IsIdentical | IsNotIdentical);
        if strict
            && self.graph.ty(x) == Type::Byte
            && let Some(byte) = self.byte_literal(y)
        {
            y = self.constant(u64::from(byte), Type::Byte);
        }
        if strict
            && self.graph.ty(y) == Type::Byte
            && let Some(byte) = self.byte_literal(x)
        {
            x = self.constant(u64::from(byte), Type::Byte);
        }
        let (tx, ty) = (self.graph.ty(x), self.graph.ty(y));
        if strict && tx.is_string() && ty.is_string() && (tx, ty) != (Type::Byte, Type::Byte) {
            // A literal still represented by a pointer here has length != 1.
            if (tx == Type::Byte && matches!(self.graph.values[y.0].kind, Kind::Literal(_)))
                || (ty == Type::Byte && matches!(self.graph.values[x.0].kind, Kind::Literal(_)))
            {
                return Some(self.constant(u64::from(code == IsNotIdentical), Type::Bool));
            }
            let eq = if let Some(eq) = self.literal_eq(x, y).or_else(|| self.literal_eq(y, x)) {
                eq
            } else {
                let left = self.bytes(x)?;
                let right = self.bytes(y)?;
                self.push(Kind::StringEq(left, right), Type::Bool, None)
            };
            return if code == IsIdentical {
                Some(eq)
            } else {
                self.unary(BoolNot, eq, None)
            };
        }
        if !strict {
            match (tx, ty) {
                (Type::Bool, Type::Int)
                    if matches!(code, IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual) =>
                {
                    y = self.unary(Bool, y, None)?
                }
                (Type::Int, Type::Bool)
                    if matches!(code, IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual) =>
                {
                    x = self.unary(Bool, x, None)?
                }
                (Type::Float, Type::Int) => y = self.push(Kind::ToFloat(y), Type::Float, None),
                (Type::Int, Type::Float) => x = self.push(Kind::ToFloat(x), Type::Float, None),
                _ => {}
            }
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
            (Div, Type::Float) => (ty, Some(state)),
            (IsSmaller | IsSmallerOrEqual, Type::Int | Type::Float | Type::Bool)
            | (
                IsIdentical | IsNotIdentical | IsEqual | IsNotEqual,
                Type::Int | Type::Bool | Type::Byte | Type::Float,
            ) => (Type::Bool, None),
            _ => return None,
        };
        Some(self.push(Kind::Binary(code, x, y), out, guard))
    }

    fn length(&mut self, s: ValueId) -> Option<ValueId> {
        match self.graph.ty(s) {
            Type::Byte => Some(self.constant(1, Type::Int)),
            Type::StrPtr | Type::Slice => Some(self.push(Kind::Len(s), Type::Int, None)),
            _ => None,
        }
    }

    fn bytes(&mut self, s: ValueId) -> Option<Bytes> {
        if self.graph.ty(s) == Type::Byte {
            return Some(Bytes::Byte(s));
        }
        let len = self.length(s)?;
        let data = self.push(Kind::Data(s), Type::Any, None);
        Some(Bytes::View { data, len })
    }

    fn array_count(&mut self, src: Operand) -> Option<ValueId> {
        let Operand::Cv(cv) = src else { return None };
        if self.slots.contains_key(&Slot::Local(cv))
            || !matches!(
                self.vm.frames[self.fi].slots.get(cv as usize)?,
                Zval::Arr(_)
            )
        {
            return None;
        }
        // PackedLen includes holes left by unset. COUNT needs the live count.
        Some(self.entry_guard(Kind::ArrayCount(ArraySource::Local(cv)), Type::Int))
    }

    fn dimension(&mut self, base: Operand, key: Operand, state: Snapshot) -> Option<ValueId> {
        let index = self.operand(key)?;
        if self.graph.ty(index) != Type::Int {
            return None;
        }
        if let Operand::Cv(cv) = base
            && !self.slots.contains_key(&Slot::Local(cv))
            && let Zval::Arr(arr) = self.vm.frames[self.fi].slots.get(cv as usize)?
        {
            return self.packed_fetch(ArraySource::Local(cv), arr, index, state);
        }
        let s = self.operand(base)?;
        self.string_byte(s, index, state)
    }

    fn packed_fetch(
        &mut self,
        source: ArraySource,
        arr: &crate::array::ZArray,
        index: ValueId,
        state: Snapshot,
    ) -> Option<ValueId> {
        // The sample chooses a representation only. The entry rebinds the
        // view and each read checks the actual slot before borrowing it.
        arr.jit_packed_slice_ptr()?;
        let ty = arr.query(&crate::array::Key::Int(0), specialize)??;
        if self.graph.ty(index) != Type::Int || !matches!(ty, Type::Int | Type::StrPtr) {
            return None;
        }
        let data = self.entry_guard(Kind::PackedData(source), Type::Any);
        let len = self.push(Kind::PackedLen(data), Type::Int, None);
        Some(self.push(Kind::Fetch { data, len, index }, ty, Some(state)))
    }

    fn string_byte(&mut self, s: ValueId, index: ValueId, state: Snapshot) -> Option<ValueId> {
        if self.graph.ty(index) != Type::Int {
            return None;
        }
        let Bytes::View { data, len } = self.bytes(s)? else {
            return None;
        };
        Some(self.push(Kind::Fetch { data, len, index }, Type::Byte, Some(state)))
    }

    fn increment(&mut self, op: &Op, state: Snapshot) -> Option<ValueId> {
        use Opcode::*;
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
        Some(if matches!(op.code, PostInc | PostDec) {
            old
        } else {
            new
        })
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
                        self.unary(Bool, x, Some(state))?
                    };
                    let extended = matches!(op.code, JmpZEx | JmpNzEx);
                    if extended {
                        self.result(result, test)?;
                    }
                    let sense = matches!(op.code, JmpNz | JmpNzEx);
                    if let Kind::Const(bits) = self.graph.values[test.0].kind {
                        let taken = (bits != 0) == sense;
                        if !taken
                            && extended
                            && let Operand::Tmp(t) = result
                        {
                            self.slots.remove(&Slot::Local(t));
                        }
                        let target = if taken { op.jmp as usize } else { ip + 1 };
                        self.graph.blocks[block].next = Some(self.edge(target)?);
                        return Some(());
                    }
                    let taken = self.edge(op.jmp as usize)?;
                    if extended && let Operand::Tmp(t) = result {
                        self.slots.remove(&Slot::Local(t));
                    }
                    self.graph.blocks[block].branch = Some((test, sense, taken));
                    self.graph.blocks[block].next = Some(self.edge(ip + 1)?);
                    return Some(());
                }
                PreInc | PostInc | PreDec | PostDec => self.increment(op, state)?,
                AssignObj | AssignObjOp | PreIncObj | PostIncObj | PreDecObj | PostDecObj
                    if op.op1.is_unused() && (op.code != AssignObj || op.ext == 0) =>
                {
                    let Some(&slot) =
                        property_name(self.oa, op).and_then(|n| self.properties.get(n))
                    else {
                        self.graph.blocks[block].next = Some(Edge::Exit(state));
                        return Some(());
                    };
                    let old = self.slots[&slot];
                    let new = if matches!(op.code, AssignObj | AssignObjOp) {
                        ip += 1;
                        let data = self.oa.ops.get(ip)?;
                        if ip >= end || data.code != OpData {
                            return None;
                        }
                        let rhs = self.operand(data.op1)?;
                        if op.code == AssignObj {
                            rhs
                        } else {
                            self.binary(crate::vm::paths::opcode_from_ext(op.ext), old, rhs, state)?
                        }
                    } else {
                        let one = self.constant(1, Type::Int);
                        let code = if matches!(op.code, PreIncObj | PostIncObj) {
                            Add
                        } else {
                            Sub
                        };
                        self.binary(code, old, one, state)?
                    };
                    if self.graph.ty(old) != self.graph.ty(new) {
                        return None;
                    }
                    self.slots.insert(slot, new);
                    if matches!(op.code, PostIncObj | PostDecObj) {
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
                    let x = if op.code == CopyTmp {
                        self.borrow_operand(op.op1)?
                    } else {
                        self.operand(op.op1)?
                    };
                    self.push(Kind::Copy(x), self.graph.ty(x), None)
                }
                Case | CaseStrict if matches!(op.op2, Operand::Const(_)) => {
                    // Each label borrows the same subject until the final FREE.
                    let x = self.borrow_operand(op.op1)?;
                    let y = self.operand(op.op2)?;
                    let cmp = if op.code == CaseStrict {
                        IsIdentical
                    } else {
                        IsEqual
                    };
                    self.binary(cmp, x, y, state)?
                }
                Cast => self.cast(op, state)?,
                TypeCheck => self.type_check(op)?,
                Bool | BoolNot | BwNot => {
                    let x = self.operand(op.op1)?;
                    self.unary(op.code, x, Some(state))?
                }
                Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor | IsEqual
                | IsNotEqual | IsIdentical | IsNotIdentical | IsSmaller | IsSmallerOrEqual => {
                    let x = self.operand(op.op1)?;
                    let y = self.operand(op.op2)?;
                    self.binary(op.code, x, y, state)?
                }
                FetchObjR if op.ext != 0 => {
                    let v = self.property(&mut ip, end, &state)?;
                    result = self.oa.ops[ip].result;
                    v
                }
                Strlen => {
                    let x = self.operand(op.op1)?;
                    self.length(x)?
                }
                IssetIsEmptyDimObj if matches!(op.ext, 0 | FUSE_NEXT_BRANCH) => {
                    let s = self.operand(op.op1)?;
                    let index = self.operand(op.op2)?;
                    if self.graph.ty(index) != Type::Int {
                        return None;
                    }
                    let len = self.length(s)?;
                    self.push(Kind::IssetOffset { len, index }, Type::Bool, None)
                }
                Count => self.array_count(op.op1)?,
                FetchDimR => self.dimension(op.op1, op.op2, state)?,
                InitFcallByName | InitNsFcallByName => {
                    let checkpoint = self.graph.blocks[block].body.len();
                    let Some((last, v)) = self.call(ip, end, &state, 0) else {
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

    // A positional send can carry a path even for a by-value builtin.
    // Resolve its base before indexing, with no VM path left pending on exit.
    fn path_argument(
        &mut self,
        start: usize,
        end: usize,
        state: &Snapshot,
    ) -> Option<(usize, ValueId)> {
        use Opcode::*;
        let ops = &self.oa.ops[start..end];
        let mut i = 1;
        let mut value = match ops[0].ext {
            path_base::VAR if ops.get(i)?.code == PathDim => {
                let value = self.dimension(ops[0].op1, ops[i].op2, state.clone())?;
                i += 1;
                value
            }
            path_base::THIS | path_base::VAR if ops.get(i)?.code == PathObj && ops[i].jmp != 0 => {
                let mut at = start + i;
                let value = self.property(&mut at, end, state)?;
                i = at + 1 - start;
                value
            }
            _ => return None,
        };
        if ops.get(i)?.code == PathDim {
            let index = self.operand(ops[i].op2)?;
            value = self.string_byte(value, index, state.clone())?;
            i += 1;
        }
        let send = ops.get(i)?;
        (send.code == SendVarEx && send.op1 == Operand::Path && send.op2.is_unused())
            .then_some((start + i, value))
    }

    fn call(
        &mut self,
        init: usize,
        end: usize,
        state: &Snapshot,
        depth: usize,
    ) -> Option<(usize, ValueId)> {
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
                InitFcallByName | InitNsFcallByName if depth < 8 => {
                    // A nested miss replays the outer INIT, including argument effects.
                    let (last, v) = self.call(ip, end, state, depth + 1)?;
                    self.result(self.oa.ops[last].result, v)?;
                    ip = last;
                }
                FetchDimR => {
                    let v = self.dimension(op.op1, op.op2, state.clone())?;
                    self.result(op.result, v)?;
                }
                Cast | Bool | BoolNot | BwNot | TypeCheck | Strlen | Count => {
                    let v = match op.code {
                        Count => self.array_count(op.op1)?,
                        Cast => self.cast(op, state.clone())?,
                        TypeCheck => self.type_check(op)?,
                        _ => {
                            let x = self.operand(op.op1)?;
                            if op.code == Strlen {
                                self.length(x)?
                            } else {
                                self.unary(op.code, x, Some(state.clone()))?
                            }
                        }
                    };
                    self.result(op.result, v)?;
                }
                // Changes during argument evaluation are still private SSA
                // values. Any miss replays INIT with its pre-increment state.
                PreInc | PostInc | PreDec | PostDec => {
                    let v = self.increment(op, state.clone())?;
                    self.result(op.result, v)?;
                }
                Add | Sub | Mul | Mod | Sl | Sr | BwAnd | BwOr | BwXor => {
                    let x = self.operand(op.op1)?;
                    let y = self.operand(op.op2)?;
                    let v = self.binary(op.code, x, y, state.clone())?;
                    self.result(op.result, v)?;
                }
                SendVal | SendVar | SendVarEx if op.op2.is_unused() => {
                    args.push(self.operand(op.op1)?)
                }
                PathBegin => {
                    let (last, value) = self.path_argument(ip, end, state)?;
                    args.push(value);
                    ip = last;
                }
                FetchObjR if op.ext != 0 => {
                    let v = self.property(&mut ip, end, state)?;
                    self.result(self.oa.ops[ip].result, v)?;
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
        if builtin == FastBuiltin::Strlen && rest.is_empty() {
            return Some((ip, self.length(*s)?));
        }
        if builtin == FastBuiltin::Ord && rest.is_empty() && self.graph.ty(*s).is_string() {
            // PHP 8.5 diagnoses both empty and multi-byte arguments.
            let guard = (self.graph.ty(*s) != Type::Byte).then(|| state.clone());
            let bytes = self.bytes(*s)?;
            return Some((ip, self.push(Kind::Ord(bytes), Type::Int, guard)));
        }
        if matches!(builtin, FastBuiltin::Strtoupper | FastBuiltin::Strtolower)
            && rest.is_empty()
            && self.graph.ty(*s) == Type::Byte
        {
            let kind = Kind::AsciiCase {
                byte: *s,
                upper: builtin == FastBuiltin::Strtoupper,
            };
            return Some((ip, self.push(kind, Type::Byte, None)));
        }
        let [pattern, numeric @ ..] = rest else {
            return None;
        };
        if matches!(
            builtin,
            FastBuiltin::StrStartsWith | FastBuiltin::StrContains
        ) && numeric.is_empty()
        {
            let kind = Kind::StringTest {
                haystack: self.bytes(*s)?,
                needle: self.bytes(*pattern)?,
                prefix: builtin == FastBuiltin::StrStartsWith,
            };
            return Some((ip, self.push(kind, Type::Bool, None)));
        }
        let (numeric, insensitive) = if builtin == FastBuiltin::SubstrCompare
            && let [_, _, flag] = numeric
            && self.graph.ty(*flag) == Type::Bool
        {
            (&numeric[..2], Some(*flag))
        } else {
            (numeric, None)
        };
        if numeric.iter().any(|&x| self.graph.ty(x) != Type::Int) {
            return None;
        }
        if builtin == FastBuiltin::Substr
            && matches!(self.graph.ty(*s), Type::StrPtr | Type::Slice)
            && numeric.len() <= 1
            && self.graph.ty(*pattern) == Type::Int
        {
            if let [length] = numeric
                && self.graph.values[length.0].kind == Kind::Const(1)
                && !matches!(self.graph.values[pattern.0].kind, Kind::Const(n) if (n as i64) < 0)
            {
                // A whole-string result must keep its original owner. The
                // unsigned fetch guard replays INIT for negative or past-end
                // offsets, including any increments in the argument list.
                let len = self.length(*s)?;
                self.push(Kind::GuardSubstring(len), Type::Any, Some(state.clone()));
                let data = self.push(Kind::Data(*s), Type::Any, None);
                let kind = Kind::Fetch {
                    data,
                    len,
                    index: *pattern,
                };
                return Some((ip, self.push(kind, Type::Byte, Some(state.clone()))));
            }
            let kind = Kind::Slice(*s, *pattern, numeric.first().copied());
            return Some((ip, self.push(kind, Type::Slice, None)));
        }
        if self.graph.ty(*s) != Type::StrPtr {
            return None;
        }
        let (search, pattern) = match builtin {
            FastBuiltin::SubstrCompare
                if (1..=2).contains(&numeric.len()) && self.graph.ty(*pattern) == Type::StrPtr =>
            {
                (Search::Compare { insensitive }, *pattern)
            }
            FastBuiltin::Strpos
                if numeric.len() <= 1
                    && matches!(self.graph.ty(*pattern), Type::StrPtr | Type::Byte) =>
            {
                let needle = match self.byte_literal(*pattern) {
                    Some(byte) => self.constant(u64::from(byte), Type::Byte),
                    None => *pattern,
                };
                (Search::Position, needle)
            }
            FastBuiltin::Strspn | FastBuiltin::Strcspn if numeric.len() <= 2 => {
                let Kind::Literal(c) = self.graph.values[pattern.0].kind else {
                    return None;
                };
                let Zval::Str(chars) = &self.oa.literals[c as usize] else {
                    return None;
                };
                let mut mask = [0u64; 4];
                let mut packed = 0u64;
                let mut count = 0;
                for &c in chars.as_bytes() {
                    let word = &mut mask[usize::from(c >> 6)];
                    let bit = 1 << (c & 63);
                    if *word & bit == 0 {
                        *word |= bit;
                        if count < 3 {
                            packed |= u64::from(c) << (8 * count);
                        }
                        count += 1;
                    }
                }
                if (1..=3).contains(&count) {
                    let search = if builtin == FastBuiltin::Strspn {
                        Search::AcceptBytes
                    } else {
                        Search::StopBytes
                    };
                    (search, self.constant(packed | (count << 24), Type::Any))
                } else {
                    (
                        Search::Span {
                            accept: builtin == FastBuiltin::Strspn,
                        },
                        self.push(Kind::Mask(mask), Type::Any, None),
                    )
                }
            }
            _ => return None,
        };
        if search == Search::Position
            && ip + 1 < end
            && let Operand::Tmp(t) = self.oa.ops[ip].result
            && let cmp = &self.oa.ops[ip + 1]
            && matches!(cmp.code, IsIdentical | IsNotIdentical)
            && let (Operand::Tmp(tmp), Operand::Const(c)) | (Operand::Const(c), Operand::Tmp(tmp)) =
                (cmp.op1, cmp.op2)
            && tmp == t
            && matches!(self.oa.literals.get(c as usize), Some(Zval::Bool(false)))
        {
            self.entry_guard(Kind::GuardTag(t, Type::Any), Type::Any);
            let found = self.push(
                Kind::Scan(Search::Found, *s, pattern, numeric.first().copied(), None),
                Type::Bool,
                Some(state.clone()),
            );
            let result = if cmp.code == IsIdentical {
                self.unary(BoolNot, found, None)?
            } else {
                found
            };
            return Some((ip + 1, result));
        }
        // Replay INIT on a miss so the interpreter reconstructs the pending
        // call and evaluates its arguments exactly once.
        let kind = Kind::Scan(
            search,
            *s,
            pattern,
            numeric.first().copied(),
            numeric.get(1).copied(),
        );
        // The packed span helpers take unboxed integers and clamp every
        // offset and length. Only the entry guards can fail for these scans.
        let exit =
            (!matches!(search, Search::AcceptBytes | Search::StopBytes)).then(|| state.clone());
        Some((ip, self.push(kind, Type::Int, exit)))
    }
}
