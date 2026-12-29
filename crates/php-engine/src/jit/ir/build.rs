//! Form basic blocks, specialize entry arguments from the current activation
//! and rename slots into SSA. Incoming edges agree on the representation of
//! every live slot, even when a condition precedes its body in traversal.

use std::collections::{BTreeMap, BTreeSet};

use super::graph::*;
use crate::compile::expr::{CAST_BOOL, CAST_DOUBLE, CAST_LONG};
use crate::func::{FastBuiltin, acc};
use crate::jit::abi;
use crate::opcode::{FUSE_NEXT_BRANCH, Op, OpArray, Opcode, Operand, path_base};
use crate::types::mask;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

#[path = "inline.rs"]
mod inline;
#[path = "regions.rs"]
mod regions;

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
    if matches!(op.code, Opcode::AssignStaticProp | Opcode::FetchStaticPropR) {
        return static_cell(vm, fi, oa, ip, write).unwrap_or(std::ptr::null());
    }
    let (receiver, site) = if write != 0 {
        (op.op1, op.jmp & !crate::opcode::INTEGER_PROPERTY_UPDATE)
    } else if op.code == Opcode::IssetIsEmptyPropObj {
        (op.op1, 0)
    } else if let Some(pair) = read_site(oa, ip) {
        pair
    } else {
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
    let scope = frame.scope();
    if op.code == Opcode::AssignObj && write != 0 {
        // A dynamic bucket is stable only for an existing plain property.
        // A held read must not be silently separated by a speculative write.
        let bucket = unsafe { abi::jit_resolve_dynamic_prop(vm, fi, oa, ip) };
        if let Some(bucket) = unsafe { bucket.as_mut() } {
            return bucket.unshared_mut().map_or(std::ptr::null(), |z| z);
        }
    }
    if write != 0 {
        // The cache includes class, live scope, setter access and the type
        // proof. A carried bool must be valid for both true and false.
        if site == 0
            || !oa
                .property_cache
                .get_write(site, obj.ce().id, scope)
                .is_some_and(|(slot, accepted)| {
                    let info = &obj.ce().slots[slot];
                    !info.is_readonly()
                        && !info.has_hooks()
                        && !info.is_virtual()
                        && accepted.mask & write == write
                })
        {
            return std::ptr::null();
        }
        // SAFETY: only a guarded literal receiver of this frame is eligible.
        return unsafe { abi::jit_resolve_declared_prop(vm, fi, oa, ip, write) };
    }
    let slot = if site == 0 {
        // ISSET has no read cache. Only an ordinary, public declaration
        // can bypass visibility resolution and magic access here.
        let Operand::Const(c) = op.op2 else {
            return std::ptr::null();
        };
        let Zval::Str(name) = &oa.literals[c as usize] else {
            return std::ptr::null();
        };
        let ce = obj.ce();
        let Some(info) = ce.props.get(name) else {
            return std::ptr::null();
        };
        if ce.is_internal()
            || ce.has_internal_property_handlers
            || info.has_hooks()
            || info.is_virtual()
            || info.flags & (acc::STATIC | acc::CHANGED | acc::PUBLIC) != acc::PUBLIC
        {
            return std::ptr::null();
        }
        info.slot as usize
    } else if let Some(slot) = oa.property_cache.get(site, obj.ce().id, scope) {
        slot
    } else {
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
    regions: regions::Regions,
    statics: BTreeMap<StaticKey<'a>, Slot>,
    starts: BTreeMap<usize, BlockId>,
    incoming: Vec<Option<Slots>>,
    slots: Slots,
    // A validated write cache authorizes plain reads of the same literal
    // on this receiver and scope. No hook or reference can run in the region.
    properties: BTreeMap<(Option<u32>, &'a [u8]), Slot>,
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
            // A definition inside an inner cycle can be reached repeatedly
            // during the first outer trip. Use a real incoming value there.
            return op.code == Assign
                && op.op1 == dst
                && op.op2 != dst
                && furthest <= header + i
                && !ops[i..].iter().any(|op| {
                    matches!(op.code, Jmp | JmpZ | JmpNz | JmpZEx | JmpNzEx)
                        && (header + 1..=header + i).contains(&(op.jmp as usize))
                });
        }
        if matches!(
            op.code,
            Jmp | JmpZ | JmpNz | JmpZEx | JmpNzEx | FeResetR | FeFetchR | FusedFeFetchAdd
        ) {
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
    if ops.is_empty() || ops.len() > super::MAX_LOOP_OPS {
        return None;
    }
    let mut leaders = BTreeSet::from([header]);
    let mut written = BTreeSet::new();
    let mut polls = BTreeSet::new();
    for (index, op) in ops.iter().enumerate() {
        match op.code {
            FeFetchR | FusedFeFetchAdd => {
                let Operand::Cv(cv) = op.op2 else { return None };
                written.insert(cv);
                if let Operand::Cv(key) = op.result {
                    if key == cv {
                        return None;
                    }
                    written.insert(key);
                } else if !matches!(op.result, Operand::Unused | Operand::Tmp(_)) {
                    return None;
                }
                let dest = op.jmp as usize;
                if (header..=end).contains(&dest) {
                    leaders.insert(dest);
                }
            }
            Jmp | JmpZ | JmpNz | JmpZEx | JmpNzEx => {
                let dest = op.jmp as usize;
                let ip = header + index;
                if dest > header && dest <= ip {
                    polls.insert(dest);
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
        regions: regions::Regions::default(),
        statics: BTreeMap::new(),
        block: BlockId(0),
        incoming: vec![None; leaders.len()],
        slots: Slots::new(),
        properties: BTreeMap::new(),
        reads: BTreeMap::new(),
        has_backedge: false,
        pending: BTreeMap::new(),
    };
    b.graph.blocks.resize_with(leaders.len(), Block::default);
    b.regions(ops, &mut written)?;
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
        // A conditional assignment to an undefined CV (or one holding a
        // reference or object) need not poison the other paths. With no
        // promoted slot, result() exits before replacing its owner.
        let Some(ty) = specialize(z) else { continue };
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
        if op.code == AssignStaticProp
            && let Some(key) = static_key(oa, op)
            // Inherited names can share one cell. Leave the second access
            // to the interpreter after committing the first.
            && !b.statics.keys().any(|k| k.2 == key.2)
        {
            let ip = header + i;
            let Some(ty) = (unsafe { resolve(vm, fi, oa, ip, 0).as_ref() }).and_then(specialize)
            else {
                continue;
            };
            let mask = match ty {
                Type::Int => mask::LONG,
                Type::Float => mask::DOUBLE,
                Type::Bool => mask::BOOL,
                _ => continue,
            };
            if !resolve(vm, fi, oa, ip, mask).is_null() {
                let initial = b.entry_guard(Kind::Property(ip, mask), ty);
                let slot = Slot::Property(initial);
                b.statics.insert(key, slot);
                b.slots.insert(slot, initial);
            }
        }
        if matches!(
            op.code,
            AssignObj | AssignObjOp | PreIncObj | PreDecObj | PostIncObj | PostDecObj
        ) && (op.jmp != 0 || op.code == AssignObj)
            && let Some(receiver) = receiver_key(op.op1)
            && !receiver.is_some_and(|cv| b.slots.contains_key(&Slot::Local(cv)))
            && let Some(name) = property_name(oa, op)
            && !b.properties.contains_key(&(receiver, name))
        {
            let ip = header + i;
            let Some((ty, mask)) = [
                (Type::Int, mask::LONG),
                (Type::Bool, mask::BOOL),
                (Type::Float, mask::DOUBLE),
                (Type::StrPtr, mask::STRING),
            ]
            .into_iter()
            .find(|&(ty, mask)| {
                let ptr = resolve(vm, fi, oa, ip, mask);
                // SAFETY: the frame holds the object throughout inspection.
                unsafe { ptr.as_ref() }.and_then(specialize) == Some(ty)
            }) else {
                continue;
            };
            // Distinct operands can refer to the same receiver on a later
            // activation. Never promote the same name twice independently.
            if b.properties.keys().any(|&(_, n)| n == name) {
                continue;
            }
            let initial = b.entry_guard(Kind::Property(ip, mask), ty);
            let slot = Slot::Property(initial);
            b.properties.insert((receiver, name), slot);
            // A string property can alternate between full strings, slices
            // and individual bytes. Carry one borrowed view across joins.
            let value = if ty.is_string() {
                b.string_view(initial)
            } else {
                initial
            };
            b.slots.insert(slot, value);
        }
    }
    b.graph.entry.body = std::mem::take(&mut b.graph.blocks[0].body);
    b.graph.entry.next = Some(b.edge(header)?);
    b.has_backedge = false;
    let leaders: Vec<_> = leaders.into_iter().collect();
    #[cfg(feature = "jit-profile")]
    {
        b.graph.starts = leaders.clone();
    }
    let mut done = vec![false; leaders.len()];
    // A pre-tested inner loop enters its condition first. Process a block
    // once its first incoming edge fixes the types of its parameters.
    while let Some(i) = (0..leaders.len()).find(|&i| !done[i] && b.incoming[i].is_some()) {
        done[i] = true;
        let start = leaders[i];
        b.block = BlockId(i);
        b.slots = b.incoming[i].clone()?;
        if start == header {
            b.graph.poll = b.snapshot(header);
        } else if polls.contains(&start) {
            b.push(Kind::Poll, Type::Any, Some(b.snapshot(start)));
        }
        b.lower(start, leaders.get(i + 1).copied().unwrap_or(end + 1))?;
    }
    (b.has_backedge && b.pending.is_empty()).then_some(b.graph)
}

type StaticKey<'a> = (u32, Option<&'a [u8]>, &'a [u8]);

fn static_key<'a>(oa: &'a OpArray, op: &Op) -> Option<StaticKey<'a>> {
    let class = match op.op1 {
        Operand::Const(c) => {
            let Zval::Str(name) = oa.literals.get(c as usize)? else {
                return None;
            };
            Some(name.as_bytes())
        }
        Operand::Unused => None,
        _ => return None,
    };
    Some((op.ext & 0xff, class, property_name(oa, op)?))
}

// Require the interpreter's proof of visibility, setter access and type.
// Relative names are rebound against the current frame on every entry.
fn static_cell(vm: &Vm<'_>, fi: usize, oa: &OpArray, ip: usize, write: u32) -> Option<*const Zval> {
    use crate::opcode::fetch_class;
    let op = &oa.ops[ip];
    if op.jmp == 0 {
        return None;
    }
    let frame = &vm.frames[fi];
    let scope = frame.scope();
    if matches!(op.op1, Operand::Const(_)) {
        let (_, _, mask) = oa.property_cache.named_static(op.jmp, scope)?;
        if mask & write != write {
            return None;
        }
        // SAFETY: the op and current frame belong to this activation.
        return Some(unsafe { abi::jit_resolve_static_prop(vm, fi, oa, ip, write) });
    }
    let ce = match op.ext & 0xff {
        fetch_class::SELF => frame.scope_entry()?,
        fetch_class::PARENT => frame.scope_entry()?.parent.clone()?,
        fetch_class::STATIC => frame.called_scope_entry()?,
        _ => return None,
    };
    let (index, accepted) = oa.property_cache.get_write(op.jmp, ce.id, scope)?;
    if !ce.statics_ready.get() || accepted.mask & write != write {
        return None;
    }
    let cell = ce.statics.get(index)?;
    let mut slot = cell.try_borrow_mut().ok()?;
    // The request owns the cell. No opcode in the region can replace it.
    Some(&mut *slot as *mut Zval)
}

fn receiver_key(op: Operand) -> Option<Option<u32>> {
    match op {
        Operand::Unused => Some(None),
        Operand::Cv(cv) => Some(Some(cv)),
        _ => None,
    }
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
        if let Some(params) = &self.incoming[dest.0] {
            // A different representation at a join cannot use this block's
            // parameters. Resume at the target with this edge's own values.
            if params.len() != self.slots.len()
                || params.iter().any(|(slot, &id)| {
                    self.slots
                        .get(slot)
                        .is_none_or(|&v| self.graph.ty(v) != self.graph.ty(id))
                })
            {
                return Some(Edge::Exit(self.snapshot(ip)));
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
        self.has_backedge |= ip == self.header;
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
        let receiver = receiver_key(if op.code == Opcode::IssetIsEmptyPropObj {
            op.op1
        } else {
            read_site(self.oa, ip)?.0
        })?;
        if receiver.is_some_and(|cv| {
            self.slots.contains_key(&Slot::Local(cv))
                || self.slots.contains_key(&Slot::BorrowedObject(cv))
        }) {
            return None;
        }
        if let Some(slot) = self.properties.get(&(receiver, name)) {
            return self.slots.get(slot).copied();
        }
        if self.properties.keys().any(|&(_, n)| n == name) {
            return None;
        }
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
                (
                    Opcode::FetchObjR,
                    Operand::Tmp(t),
                    Opcode::FetchDimR | Opcode::Count | Opcode::IssetIsEmptyDimObj,
                ) if next.op1 == op.result => {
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
            if next.code == Opcode::IssetIsEmptyDimObj {
                return self.packed_test(source, index, next.ext & 1 != 0, state.clone());
            }
            return self.packed_fetch(source, arr, index, state.clone());
        }
        Some(self.entry_guard(Kind::Property(ip, 0), specialize(sample)?))
    }

    fn unary(&mut self, code: Opcode, x: ValueId, state: Option<Snapshot>) -> Option<ValueId> {
        use Opcode::*;
        let (ty, guard) = match (code, self.graph.ty(x)) {
            (Bool | BoolNot, Type::StrPtr | Type::Slice) => {
                let bytes = self.bytes(x)?;
                let truth = self.push(Kind::StringBool(bytes), Type::Bool, None);
                return if code == Bool {
                    Some(truth)
                } else {
                    self.unary(BoolNot, truth, None)
                };
            }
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
        self.predicate(op.op1, op.ext)
    }

    fn predicate(&mut self, src: Operand, mask_bits: u32) -> Option<ValueId> {
        let x = self.operand(src)?;
        let bits = match self.graph.ty(x) {
            Type::Int => mask::LONG,
            Type::Float => mask::DOUBLE,
            Type::Bool => {
                if mask_bits & mask::MIXED == 0 {
                    match mask_bits & mask::BOOL {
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
        Some(self.constant(u64::from(mask_bits & (bits | mask::MIXED) != 0), Type::Bool))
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
        // numeric. Among single bytes only identical digits compare equal.
        let code = if matches!(code, IsEqual | IsNotEqual)
            && self.graph.ty(x).is_string()
            && self.graph.ty(y).is_string()
            && ([x, y]
                .into_iter()
                .all(|v| self.graph.ty(v) == Type::Byte || self.byte_literal(v).is_some())
                || [x, y]
                    .into_iter()
                    .any(|v| self.byte_literal(v).is_some_and(|b| !b.is_ascii_digit())))
        {
            if code == IsEqual {
                IsIdentical
            } else {
                IsNotIdentical
            }
        } else {
            code
        };
        if self.graph.ty(x).is_string()
            && self.graph.ty(y).is_string()
            && matches!(code, IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual)
        {
            let predicate = match code {
                IsEqual => StringPredicate::Equal,
                IsNotEqual => StringPredicate::NotEqual,
                IsSmaller => StringPredicate::Less,
                _ => StringPredicate::LessEqual,
            };
            let kind = Kind::StringTest {
                haystack: self.bytes(x)?,
                needle: self.bytes(y)?,
                predicate,
            };
            return Some(self.push(kind, Type::Bool, None));
        }
        if code == BoolXor {
            let x = self.unary(Bool, x, Some(state.clone()))?;
            let y = self.unary(Bool, y, Some(state))?;
            return Some(self.push(Kind::Binary(IsNotIdentical, x, y), Type::Bool, None));
        }
        if matches!(
            code,
            Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor
        ) {
            for operand in [&mut x, &mut y] {
                if self.graph.ty(*operand) == Type::Bool {
                    *operand = self.push(Kind::ToInt(*operand), Type::Int, None);
                }
            }
        }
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
            (Add | Sub | Mul | Div | Mod | Sl | Sr, Type::Int) => (ty, Some(state)),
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

    fn string_view(&mut self, value: ValueId) -> ValueId {
        if self.graph.ty(value) == Type::Slice {
            return value;
        }
        let zero = self.constant(0, Type::Int);
        self.push(Kind::Slice(value, zero, None), Type::Slice, None)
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
            || abi::jit_array_count(self.vm.frames[self.fi].slots.get(cv as usize)?) < 0
        {
            return None;
        }
        // PackedLen includes holes left by unset. COUNT needs the live count.
        Some(self.entry_guard(Kind::ArrayCount(ArraySource::Local(cv)), Type::Int))
    }

    fn dimension(&mut self, base: Operand, key: Operand, state: Snapshot) -> Option<ValueId> {
        // Argument paths must use the current binding too. A packed view
        // loaded from the frame at entry would still point to the prior row.
        if self
            .regions
            .row
            .is_some_and(|(_, cv, _)| base == Operand::Cv(cv))
        {
            return self.row_read(key, state);
        }
        let index = self.operand(key)?;
        if self.graph.ty(index) != Type::Int {
            return None;
        }
        if let Operand::Cv(cv) = base
            && !self.slots.contains_key(&Slot::Local(cv))
        {
            let inner;
            let sample = match self.vm.frames[self.fi].slots.get(cv as usize)? {
                Zval::Ref(r) => {
                    inner = r.0.val.try_borrow().ok()?;
                    &*inner
                }
                value => value,
            };
            if let Zval::Arr(arr) = sample {
                return self.packed_fetch(ArraySource::Local(cv), arr, index, state);
            }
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
        if self.graph.ty(index) != Type::Int {
            return None;
        }
        let data = self.entry_guard(Kind::PackedData(source), Type::Any);
        let len = self.push(Kind::PackedLen(data), Type::Int, None);
        Some(self.push(Kind::Fetch { data, len, index }, ty, Some(state)))
    }

    fn packed_test(
        &mut self,
        source: ArraySource,
        index: ValueId,
        empty: bool,
        state: Snapshot,
    ) -> Option<ValueId> {
        if self.graph.ty(index) != Type::Int {
            return None;
        }
        let data = self.entry_guard(Kind::PackedData(source), Type::Any);
        let len = self.push(Kind::PackedLen(data), Type::Int, None);
        Some(self.push(
            Kind::PackedTest {
                data,
                len,
                index,
                empty,
            },
            Type::Bool,
            Some(state),
        ))
    }

    fn store_dimension(
        &mut self,
        start: usize,
        end: usize,
        state: Snapshot,
    ) -> Option<(usize, ValueId)> {
        use Opcode::*;
        let ops = &self.oa.ops[start..end];
        let (offset, source) = match (ops[0].code, ops[0].op1) {
            (AssignDim | AssignDimOp, Operand::Cv(cv))
                if !self.slots.contains_key(&Slot::Local(cv)) =>
            {
                if !matches!(
                    self.vm.frames[self.fi].slots.get(cv as usize)?,
                    Zval::Arr(_) | Zval::Ref(_)
                ) {
                    return None;
                }
                (0, ArraySource::Local(cv))
            }
            (PathBegin, base)
                if ops.get(1)?.code == PathObj && ops.get(2)?.op1 == Operand::Path =>
            {
                let (receiver, _) = read_site(self.oa, start + 1)?;
                if receiver != base
                    || receiver_key(base)?
                        .is_some_and(|cv| self.slots.contains_key(&Slot::Local(cv)))
                {
                    return None;
                }
                property_name(self.oa, &ops[1])?;
                (2, ArraySource::Property(start + 1))
            }
            _ => return None,
        };
        let op = &ops[offset];
        let rhs = ops.get(offset + 1)?;
        if !matches!(op.code, AssignDim | AssignDimOp) || rhs.code != OpData {
            return None;
        }
        let index = self.operand(op.op2)?;
        let mut value = self.operand(rhs.op1)?;
        if self.graph.ty(index) != Type::Int {
            return None;
        }
        let data = self.entry_guard(Kind::WritableData(source), Type::Any);
        let len = self.push(Kind::PackedLen(data), Type::Int, None);
        if op.code == AssignDimOp {
            let old = self.push(
                Kind::Fetch { data, len, index },
                Type::Int,
                Some(state.clone()),
            );
            value = self.binary(
                crate::vm::paths::opcode_from_ext(op.ext),
                old,
                value,
                state.clone(),
            )?;
        }
        if !matches!(self.graph.ty(value), Type::Int | Type::Bool | Type::Float) {
            return None;
        }
        self.push(
            Kind::Store {
                data,
                len,
                index,
                value,
            },
            Type::Any,
            Some(state),
        );
        Some((start + offset + 1, value))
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
        if !matches!(self.graph.ty(old), Type::Int | Type::Float) {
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

    fn update_property(&mut self, ip: &mut usize, end: usize, state: Snapshot) -> Option<ValueId> {
        use Opcode::*;
        let op = &self.oa.ops[*ip];
        let slot = *self
            .properties
            .get(&(receiver_key(op.op1)?, property_name(self.oa, op)?))?;
        let old = self.slots[&slot];
        let new = if matches!(op.code, AssignObj | AssignObjOp) {
            *ip += 1;
            let data = self.oa.ops.get(*ip)?;
            if *ip >= end || data.code != OpData {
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
        let stored = if self.graph.ty(old) == Type::Slice && self.graph.ty(new).is_string() {
            self.string_view(new)
        } else if self.graph.ty(old) == self.graph.ty(new) {
            new
        } else {
            return None;
        };
        self.slots.insert(slot, stored);
        Some(if matches!(op.code, PostIncObj | PostDecObj) {
            old
        } else {
            new
        })
    }

    fn lower(&mut self, mut ip: usize, end: usize) -> Option<()> {
        while ip < end {
            let block = self.block.0;
            let state = self.snapshot(ip);
            let checkpoint = self.graph.blocks[block].body.len();
            let pending = self.pending.len();
            let Some(next) = self.lower_step(ip, end, state.clone()) else {
                // The entire operation (including an argument list or path)
                // is speculative. Discard only its instructions. Earlier
                // stores have committed and must never be replayed.
                if self.block.0 != block
                    || self.pending.len() != pending
                    || self.graph.blocks[block].branch.is_some()
                {
                    return None;
                }
                self.graph.blocks[block].body.truncate(checkpoint);
                self.graph.blocks[block].next = Some(Edge::Exit(state));
                return Some(());
            };
            if self.graph.blocks[block].next.is_some() && self.block.0 == block {
                return Some(());
            }
            ip = next;
        }
        self.graph.blocks[self.block.0].next = Some(self.edge(end)?);
        Some(())
    }

    fn lower_step(&mut self, mut ip: usize, end: usize, state: Snapshot) -> Option<usize> {
        use Opcode::*;
        let block = self.block.0;
        let op = &self.oa.ops[ip];
        let mut result = op.result;
        let v = match op.code {
            FeResetR | FeFetchR | FusedFeFetchAdd | FeFree => {
                self.foreach(op, state)?;
                return Some(ip + 1);
            }
            Concat => {
                return self.concat(ip, end, state);
            }
            FetchDimR if self.row_at(ip) && ip + 1 < end => {
                self.bind_row(op, state)?;
                return Some(ip + 2);
            }
            FetchObjR
                if self
                    .regions
                    .object
                    .is_some_and(|(cv, _)| op.op1 == Operand::Cv(cv)) =>
            {
                self.object_read(op, state)?
            }
            AssignStaticProp | FetchStaticPropR => {
                let key = static_key(self.oa, op)?;
                if let Some(&slot) = self.statics.get(&key) {
                    let old = self.slots[&slot];
                    if op.code == AssignStaticProp {
                        ip += 1;
                        let rhs = self.oa.ops.get(ip)?;
                        if ip >= end || rhs.code != OpData {
                            return None;
                        }
                        let value = self.operand(rhs.op1)?;
                        if self.graph.ty(value) != self.graph.ty(old) {
                            return None;
                        }
                        self.slots.insert(slot, value);
                        value
                    } else {
                        old
                    }
                } else if op.code == FetchStaticPropR && !self.statics.keys().any(|k| k.2 == key.2)
                {
                    let ptr = resolve(self.vm, self.fi, self.oa, ip, 0);
                    let ty = specialize(unsafe { ptr.as_ref()? })?;
                    self.entry_guard(Kind::Property(ip, 0), ty)
                } else {
                    return None;
                }
            }
            FusedBitAndFetchDim | FusedBitAndFetchDimAdd => {
                let x = self.operand(op.op1)?;
                let y = self.operand(op.op2)?;
                self.binary(BwAnd, x, y, state)?
            }
            Nop => {
                return Some(ip + 1);
            }
            Free => {
                self.operand(op.op1)?;
                return Some(ip + 1);
            }
            Jmp => {
                self.graph.blocks[block].next = Some(self.edge(op.jmp as usize)?);
                return Some(end);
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
                    return Some(end);
                }
                let taken = self.edge(op.jmp as usize)?;
                if extended && let Operand::Tmp(t) = result {
                    self.slots.remove(&Slot::Local(t));
                }
                self.graph.blocks[block].branch = Some((test, sense, taken));
                self.graph.blocks[block].next = Some(self.edge(ip + 1)?);
                return Some(end);
            }
            PreInc | PostInc | PreDec | PostDec => self.increment(op, state)?,
            AssignObj | AssignObjOp | PreIncObj | PostIncObj | PreDecObj | PostDecObj
                if op.code != AssignObj || op.ext == 0 =>
            {
                self.update_property(&mut ip, end, state)?
            }
            PathBegin | AssignDim | AssignDimOp => {
                let (last, v) = self.store_dimension(ip, end, state)?;
                result = self.oa.ops[last - 1].result;
                ip = last;
                v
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
            Case | CaseStrict => {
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
            Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor | BoolXor | IsEqual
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
            IssetIsEmptyCv | IssetIsEmptyPropObj => {
                let empty = op.ext & 1 != 0;
                if let Operand::Cv(cv) = op.op1
                    && op.code == IssetIsEmptyCv
                    && !self.slots.contains_key(&Slot::Local(cv))
                {
                    self.entry_guard(Kind::IssetLocal(cv, empty), Type::Bool)
                } else {
                    let x = if op.code == IssetIsEmptyCv {
                        self.operand(op.op1)?
                    } else {
                        self.property(&mut ip, end, &state)?
                    };
                    if empty {
                        self.unary(BoolNot, x, Some(state))?
                    } else {
                        self.constant(1, Type::Bool)
                    }
                }
            }
            IssetIsEmptyDimObj if op.ext & !(1 | FUSE_NEXT_BRANCH) == 0 => {
                let empty = op.ext & 1 != 0;
                let index = self.operand(op.op2)?;
                if self.graph.ty(index) != Type::Int {
                    return None;
                }
                if let Operand::Cv(cv) = op.op1
                    && !self.slots.contains_key(&Slot::Local(cv))
                    && matches!(
                        self.vm.frames[self.fi].slots.get(cv as usize)?,
                        Zval::Arr(_)
                    )
                {
                    self.packed_test(ArraySource::Local(cv), index, empty, state)?
                } else {
                    let s = self.operand(op.op1)?;
                    let len = self.length(s)?;
                    if empty {
                        let checked =
                            self.push(Kind::CheckedOffset { len, index }, Type::Int, Some(state));
                        let byte = if self.graph.ty(s) == Type::Byte {
                            s
                        } else {
                            let data = self.push(Kind::Data(s), Type::Any, None);
                            self.push(
                                Kind::Fetch {
                                    data,
                                    len,
                                    index: checked,
                                },
                                Type::Byte,
                                None,
                            )
                        };
                        self.unary(BoolNot, byte, None)?
                    } else {
                        self.push(Kind::IssetOffset { len, index }, Type::Bool, None)
                    }
                }
            }
            Count => self.array_count(op.op1)?,
            FetchDimR => self.dimension(op.op1, op.op2, state)?,
            InitFcallByName | InitNsFcallByName | InitMethodCall | InitDynamicCall => {
                let call = if matches!(op.code, InitFcallByName | InitNsFcallByName)
                    && self
                        .oa
                        .cached_function(ip)
                        .is_some_and(|f| f.fast_builtin().is_some())
                {
                    self.call(ip, end, &state, 0)
                } else {
                    self.inline_call(ip, end, &state)
                };
                let (last, v) = call?;
                ip = last;
                result = self.oa.ops[ip].result;
                v
            }
            _ => return None,
        };
        self.result(result, v)?;
        Some(ip + 1)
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
        if init + 2 < end
            && self.oa.ops[init + 2].code == DoFcall
            && func.accepts_positional_values(1)
        {
            let send = &self.oa.ops[init + 1];
            if matches!(send.code, SendVal | SendVar | SendVarEx) && send.op2.is_unused() {
                let result = if matches!(builtin, FastBuiltin::Count | FastBuiltin::Sizeof) {
                    Some(self.array_count(send.op1)?)
                } else if let Some(mask) = builtin.typecheck_mask() {
                    Some(self.predicate(send.op1, mask)?)
                } else {
                    None
                };
                if let Some(value) = result {
                    self.entry_guard(Kind::VerifyCall(init, func.as_ptr() as usize), Type::Any);
                    return Some((init + 2, value));
                }
            }
        }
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
                PreIncObj | PostIncObj | PreDecObj | PostDecObj => {
                    let v = self.update_property(&mut ip, end, state.clone())?;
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
                predicate: if builtin == FastBuiltin::StrStartsWith {
                    StringPredicate::Prefix
                } else {
                    StringPredicate::Contains
                },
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
            FastBuiltin::Strspn | FastBuiltin::Strcspn
                if numeric.len() <= 2
                    && self.graph.ty(*pattern) == Type::StrPtr
                    && matches!(
                        self.graph.values[pattern.0].kind,
                        Kind::LoadSlot(_) | Kind::Property(_, 0)
                    ) =>
            {
                // Only an unmodified CV or guarded read-only property may
                // supply a mask prepared once per native activation.
                (
                    Search::Span {
                        accept: builtin == FastBuiltin::Strspn,
                    },
                    *pattern,
                )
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
        // The short scans with unboxed offsets clamp every signed range.
        let infallible =
            search == Search::AcceptBytes || (search == Search::StopBytes && !numeric.is_empty());
        let exit = (!infallible).then(|| state.clone());
        Some((ip, self.push(kind, Type::Int, exit)))
    }
}

// A path cache records an offset, not the scalar write type proof. Check
// the declaration before asking the ABI for the unique packed view.
pub(super) extern "C" fn writable_property_array(
    vm: &Vm<'_>,
    fi: usize,
    oa: &OpArray,
    ip: usize,
) -> abi::PackedView {
    let miss = abi::PackedView {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    let Some((receiver, site)) = read_site(oa, ip) else {
        return miss;
    };
    let frame = &vm.frames[fi];
    let obj = match receiver {
        Operand::Unused => frame.this.as_ref(),
        Operand::Cv(cv) => match frame.slots.get(cv as usize) {
            Some(Zval::Obj(obj)) => Some(obj),
            _ => None,
        },
        _ => None,
    };
    let Some(obj) = obj else { return miss };
    let scope = frame.scope();
    let Some(slot) = oa.property_cache.get(site, obj.ce().id, scope) else {
        return miss;
    };
    let ce = obj.ce();
    let info = &ce.slots[slot];
    if info.is_readonly()
        || info.has_hooks()
        || info.is_virtual()
        || ce.is_internal()
        || info.flags & (acc::PRIVATE_SET | acc::PROTECTED_SET) != 0
    {
        return miss;
    }
    // SAFETY: read_site checked the PathBegin/PathObj pair in the live frame.
    unsafe { abi::jit_resolve_prop_packed_write(vm, fi, oa, ip - 1) }
}
