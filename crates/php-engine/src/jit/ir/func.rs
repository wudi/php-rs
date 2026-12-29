//! Whole functions use the same block parameters, checked arithmetic and
//! register allocator as OSR. Only unboxed inputs cross the native boundary.
//! No emitted call can run PHP callbacks or invalidate a borrowed view.

use super::{cfg::Cfg, emit, graph::*, opt, regalloc};
use crate::array::ArrayHandle;
use crate::array_storage::ArraySlot;
use crate::class::{ClassEntry, ClassId};
use crate::func::{FuncRef, acc};
use crate::jit::abi::ZvalAbi;
use crate::object::{ZObj, ZObject};
use crate::opcode::{Op, OpArray, Opcode, Operand};
use crate::types::mask;
use crate::zval::Zval;
use std::collections::{BTreeMap, BTreeSet};

#[path = "factory.rs"]
mod factory;

/// Two-word result in the platform C ABI.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct FuncRet {
    /// `0` = success (`value` valid), `1` = deopt / fallback to interpreter.
    pub(crate) status: i64,
    pub(crate) value: i64,
}

/// Pure integer function: `(depth_rem, timeout_rem, a0, a1, a2, a3) -> FuncRet`.
pub(crate) type IntFuncEntry = unsafe extern "C" fn(i64, i64, i64, i64, i64, i64) -> FuncRet;

/// Packed integer-array-by-ref function:
/// `(depth_rem, timeout_rem, arr_ptr, arr_len, a1, a2) -> FuncRet`.
pub(crate) type RefArrayFuncEntry =
    unsafe extern "C" fn(i64, i64, *mut ArraySlot<Zval>, usize, i64, i64) -> FuncRet;

/// Object method returning `int` with 0..=2 `int` args:
/// `(depth_rem, timeout_rem, this_obj, a0, a1) -> FuncRet`.
pub(crate) type ObjMethodEntry =
    unsafe extern "C" fn(i64, i64, *const ZObject, i64, i64) -> FuncRet;

/// Object method taking 1 read-only packed array of objects and returning `int`:
/// `(depth_rem, timeout_rem, this_obj, arr_ptr, arr_len) -> FuncRet`.
pub(crate) type ObjMethodArrayEntry =
    unsafe extern "C" fn(i64, i64, *const ZObject, *const ArraySlot<Zval>, usize) -> FuncRet;

/// Recursive binary-tree object factory: `(depth_rem, timeout_rem, n) -> FuncRet`
/// where `value` is a raw owned `ZObj` handle (`usize`).
pub(crate) type ObjFactoryEntry = unsafe extern "C" fn(i64, i64, i64) -> FuncRet;

#[derive(Clone, Copy)]
pub(crate) enum CompiledFunc {
    IntFunc {
        entry: IntFuncEntry,
        num_params: u8,
        returns_void: bool,
        returns_bool: bool,
    },
    RefArrayIntFunc {
        entry: RefArrayFuncEntry,
        /// Number of trailing integer parameters after param 0 (`array &$a`).
        num_int_params: u8,
        returns_void: bool,
    },
    ObjMethodInt {
        entry: ObjMethodEntry,
        expected_ce_id: ClassId,
        num_params: u8,
    },
    ObjMethodArrayInt {
        entry: ObjMethodArrayEntry,
        expected_ce_id: ClassId,
    },
    ObjFactoryInt {
        entry: ObjFactoryEntry,
    },
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Target {
    Recursive,
    Direct(ObjMethodEntry),
    Property(u32),
    Constant(i64),
}

#[derive(Debug, Default)]
pub(super) struct Function {
    pub receiver: Option<ClassId>,
    pub factory: bool,
    pub pics: Vec<Vec<(ClassId, Target)>>,
    #[cfg(feature = "jit-profile")]
    pub tier: &'static str,
    #[cfg(feature = "jit-profile")]
    pub starts: Vec<usize>,
}

/// Only the outer call takes a snapshot. Recursive children share the same
/// fixed array and propagate failure all the way out before PHP replays it.
pub(in crate::jit) fn call_packed(
    entry: RefArrayFuncEntry,
    val: &mut Zval,
    depth: i64,
    budget: i64,
    args: [i64; 2],
) -> Option<FuncRet> {
    let mut inner;
    let value = if let Zval::Ref(r) = val {
        inner = r.0.val.try_borrow_mut().ok()?;
        &mut *inner
    } else {
        val
    };
    let Zval::Arr(arr) = value else { return None };
    let (ptr, len) = ArrayHandle::get_mut(arr)?.jit_packed_slice_ptr()?;
    let abi = ZvalAbi::get();
    if !abi.slot_size_16 {
        return None;
    }
    // The replay buffer is private JIT storage. The unboxed array entry
    // cannot allocate PHP values or call out to user code.
    let _pause = crate::mem::pause();
    let mut saved = Vec::new();
    saved.try_reserve_exact(len).ok()?;
    // SAFETY: the array is exclusive for the whole call. Only inline longs
    // may be overwritten, and stores cannot resize the backing allocation.
    let slots = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
    for slot in slots.iter() {
        if unsafe { *std::ptr::from_ref(slot).cast::<u8>() } != abi.slot_tag_long {
            return None;
        }
        let Zval::Long(n) = slot.live_value()? else {
            return None;
        };
        saved.push(*n);
    }
    let ret = unsafe { entry(depth, budget, slots.as_mut_ptr(), len, args[0], args[1]) };
    if ret.status != 0 {
        for (slot, n) in slots.iter_mut().zip(saved) {
            *slot.exclusive_mut() = Zval::Long(n);
        }
    }
    Some(ret)
}

fn literal(oa: &OpArray, op: Operand) -> Option<&Zval> {
    let Operand::Const(i) = op else { return None };
    oa.literals.get(i as usize)
}

fn name(oa: &OpArray, op: Operand) -> Option<&[u8]> {
    let Zval::Str(s) = literal(oa, op)? else {
        return None;
    };
    Some(s.as_bytes())
}

fn recursive(func: &FuncRef, oa: &OpArray, ip: usize) -> bool {
    if let Some(target) = oa.cached_function(ip) {
        return FuncRef::ptr_eq(&target, func);
    }
    func.scope.is_none()
        && name(oa, oa.ops[ip].op2).is_some_and(|n| n.eq_ignore_ascii_case(func.name.as_bytes()))
}

fn property(ce: &ClassEntry, oa: &OpArray, op: &Op, scope: Option<ClassId>) -> Option<u32> {
    if op.ext != 0
        && let Some(slot) = oa.property_cache.get(op.ext, ce.id, scope)
    {
        return slot.try_into().ok();
    }
    let info = ce.props.get(name(oa, op.op2)?)?;
    if info.is_static()
        || info.has_hooks()
        || (info.flags & acc::PUBLIC == 0 && scope != Some(info.ce))
    {
        return None;
    }
    Some(info.slot)
}

fn leaf(ce: &ClassEntry, func: &FuncRef) -> Option<Target> {
    let oa = func.op_array()?;
    if oa.is_generator || !oa.try_catch.is_empty() {
        return None;
    }
    let mut prop = None;
    for op in &oa.ops {
        match op.code {
            Opcode::Nop | Opcode::Free => {}
            Opcode::FetchObjR | Opcode::FetchObjIs if op.op1.is_unused() && prop.is_none() => {
                prop = Some((op.result, property(ce, oa, op, func.scope)?));
            }
            Opcode::VerifyReturnType => {
                if let Some((src, slot)) = prop {
                    if op.op1 != src {
                        return None;
                    }
                    prop = Some((op.result, slot));
                } else if matches!(literal(oa, op.op1), Some(Zval::Long(_))) {
                    continue;
                } else {
                    return None;
                }
            }
            Opcode::Return => {
                if let Some((src, slot)) = prop {
                    return (op.op1 == src).then_some(Target::Property(slot));
                }
                let Zval::Long(n) = literal(oa, op.op1)? else {
                    return None;
                };
                return Some(Target::Constant(*n));
            }
            _ => return None,
        }
    }
    None
}

// Sibling sites calling the same literal method share observed targets. A
// cold site can recurse only on the very class and function being compiled.
fn pic(func: &FuncRef, oa: &OpArray, ce: &ClassEntry, init: &Op) -> Option<Vec<(ClassId, Target)>> {
    if init.ext & !crate::opcode::METHOD_NAME_LOWERCASE == 0 {
        return None;
    }
    let method = name(oa, init.op2)?;
    let mut arms = Vec::new();
    for op in &oa.ops {
        if op.code != Opcode::InitMethodCall
            || !name(oa, op.op2).is_some_and(|n| n.eq_ignore_ascii_case(method))
        {
            continue;
        }
        let site = op.ext & !crate::opcode::METHOD_NAME_LOWERCASE;
        if site == 0 {
            continue;
        }
        for (id, index) in oa.method_cache.entries_at(site) {
            if oa.method_cache.get_scoped(site, id, func.scope) != Some(index)
                || arms.iter().any(|&(seen, _)| seen == id)
            {
                continue;
            }
            let class = crate::class::class_by_id(id);
            let Some((_, target)) = class.methods.get_index(index) else {
                continue;
            };
            if !target.params.is_empty()
                || target.is_variadic()
                || target.flags
                    & (acc::STATIC
                        | acc::RETURN_REFERENCE
                        | acc::DEPRECATED
                        | acc::ABSTRACT
                        | acc::NODISCARD)
                    != 0
                || target
                    .ret_type
                    .as_ref()
                    .is_some_and(|rt| rt.mask & mask::LONG == 0)
            {
                continue;
            }
            let arm = if id == ce.id && FuncRef::ptr_eq(target, func) {
                Some(Target::Recursive)
            } else {
                leaf(&class, target).or_else(|| {
                    target
                        .op_array()?
                        .jit()
                        .compiled_obj_method_zero_arg(id)
                        .map(Target::Direct)
                })
            };
            if let Some(arm) = arm {
                arms.push((id, arm));
            }
        }
    }
    if func.params.is_empty()
        && !arms.iter().any(|&(id, _)| id == ce.id)
        && ce
            .find_method(&method.to_ascii_lowercase())
            .is_some_and(|f| FuncRef::ptr_eq(f, func))
    {
        arms.push((ce.id, Target::Recursive));
    }
    (!arms.is_empty()).then_some(arms)
}

pub(in crate::jit) fn compile_func(
    func: &FuncRef,
    oa: &OpArray,
    this: Option<&ZObj>,
) -> Option<CompiledFunc> {
    let n = func.params.len();
    if func.is_variadic()
        || func.required as usize != n
        || n > 4
        || func.flags & (acc::RETURN_REFERENCE | acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT)
            != 0
        || oa.is_generator
        || !oa.try_catch.is_empty()
        || !oa.auto_globals.is_empty()
        || !oa.statics.is_empty()
        || oa.ops.is_empty()
        || oa.ops.len() > 160
    {
        return None;
    }
    let abi = ZvalAbi::get();
    let ce = this.map(|obj| &**obj.ce());
    let by_ref = func.params.first().is_some_and(|p| p.by_ref);
    let rows = ce.is_some() && oa.ops.iter().any(|op| op.code == Opcode::FeResetR);
    let array = rows || by_ref;
    if (ce.is_some() && (!abi.zobj_fast_layout || n > 2 || by_ref))
        || (rows && (n != 1 || abi.slot_tag_obj == 0))
        || (by_ref && !(2..=3).contains(&n))
        || (array && !abi.slot_size_16)
    {
        return None;
    }
    for (i, p) in func.params.iter().enumerate() {
        let mask = if array && i == 0 {
            mask::ARRAY
        } else {
            mask::LONG
        };
        if p.by_ref != (by_ref && i == 0) || p.ty.as_ref().is_some_and(|ty| ty.mask & mask == 0) {
            return None;
        }
    }
    let returns_void = func
        .ret_type
        .as_ref()
        .is_some_and(|rt| rt.mask == mask::VOID);
    let factory =
        ce.is_none() && !array && n == 1 && oa.ops.iter().any(|op| op.code == Opcode::New);
    let (mut graph, returns_bool) = if factory {
        (factory::build(func, oa)?, false)
    } else {
        let (g, boolean) = build(func, oa, ce, array, returns_void)?;
        let mask = if boolean { mask::BOOL } else { mask::LONG };
        if (boolean && (array || ce.is_some()))
            || (returns_void && ce.is_some())
            || (!returns_void
                && func
                    .ret_type
                    .as_ref()
                    .is_some_and(|rt| rt.mask & mask != mask))
        {
            return None;
        }
        (g, boolean)
    };
    opt::optimize(&mut graph);
    let plan = regalloc::allocate(&graph)?;
    let ptr = emit::emit_function(&graph, &plan, func, oa)?;
    let num_params = n as u8;
    // SAFETY: each signature below matches the entry words selected above.
    // The published code and any embedded class pointers are request-local.
    unsafe {
        Some(if let Some(ce) = ce {
            let expected_ce_id = ce.id;
            if rows {
                CompiledFunc::ObjMethodArrayInt {
                    entry: std::mem::transmute::<*const u8, ObjMethodArrayEntry>(ptr),
                    expected_ce_id,
                }
            } else {
                CompiledFunc::ObjMethodInt {
                    entry: std::mem::transmute::<*const u8, ObjMethodEntry>(ptr),
                    expected_ce_id,
                    num_params,
                }
            }
        } else if factory {
            CompiledFunc::ObjFactoryInt {
                entry: std::mem::transmute::<*const u8, ObjFactoryEntry>(ptr),
            }
        } else if by_ref {
            CompiledFunc::RefArrayIntFunc {
                entry: std::mem::transmute::<*const u8, RefArrayFuncEntry>(ptr),
                num_int_params: num_params - 1,
                returns_void,
            }
        } else {
            CompiledFunc::IntFunc {
                entry: std::mem::transmute::<*const u8, IntFuncEntry>(ptr),
                num_params,
                returns_void,
                returns_bool,
            }
        })
    }
}

fn jump(i: usize) -> Edge {
    Edge::Jump(BlockId(i), Vec::new())
}

fn restart() -> Edge {
    Edge::Exit(Snapshot::default())
}

fn argument(g: &mut Graph, index: u8, ty: Type) -> ValueId {
    let v = g.value(Kind::FuncArg(index), ty, None);
    g.entry.body.push(v);
    v
}

struct Builder<'a> {
    oa: &'a OpArray,
    func: &'a FuncRef,
    ce: Option<&'a ClassEntry>,
    this: Option<ValueId>,
    array: Option<(ValueId, ValueId)>,
    rows: Option<(Operand, Operand, ClassId)>,
    g: Graph,
    cfg: Cfg,
    rank: Vec<usize>,
    defs: Vec<BTreeMap<u32, ValueId>>,
    pending: Vec<(usize, u32, Type)>,
    block: usize,
    returns_void: bool,
    boolean: Option<bool>,
    recursive: bool,
}

fn row_layout(func: &FuncRef, oa: &OpArray) -> Option<(Operand, Operand, ClassId)> {
    use Opcode::*;
    let mut fetches = oa
        .ops
        .iter()
        .filter(|op| matches!(op.code, FeFetchR | FusedFeFetchAdd));
    let fetch = fetches.next()?;
    if fetches.next().is_some()
        || !matches!(fetch.op2, Operand::Cv(1..))
        || !matches!(fetch.op1, Operand::Tmp(_))
        || fetch.result == fetch.op2
    {
        return None;
    }
    let op = oa.ops.iter().find(|op| {
        matches!(op.code, FetchObjR | FetchObjIs) && op.op1 == fetch.op2 && op.ext != 0
    })?;
    let (id, _) = oa.property_cache.recent_for_scope(op.ext, func.scope)?;
    Some((fetch.op1, fetch.op2, id))
}

fn build(
    func: &FuncRef,
    oa: &OpArray,
    ce: Option<&ClassEntry>,
    array: bool,
    returns_void: bool,
) -> Option<(Graph, bool)> {
    use Opcode::*;
    let ops = &oa.ops;
    let mut leaders = BTreeSet::from([0, ops.len()]);
    let mut polls = BTreeSet::new();
    for (ip, op) in ops.iter().enumerate() {
        if matches!(
            op.code,
            Jmp | JmpZ | JmpNz | JmpZEx | JmpNzEx | FeResetR | FeFetchR | FusedFeFetchAdd
        ) {
            let to = op.jmp as usize;
            if to >= ops.len() {
                return None;
            }
            leaders.extend([to, ip + 1]);
            if to <= ip {
                polls.insert(to);
            }
        } else if op.code == Return {
            leaders.insert(ip + 1);
        }
    }
    // A synthetic predecessor supplies the initial CV definitions even for
    // a loop targeting the first opcode.
    let starts: Vec<_> = std::iter::once(0).chain(leaders).collect();
    let n = starts.len() - 1;
    let mut g = Graph {
        function: Some(Function {
            receiver: ce.map(|c| c.id),
            #[cfg(feature = "jit-profile")]
            starts: starts[..n].to_vec(),
            #[cfg(feature = "jit-profile")]
            tier: match (ce, array) {
                (None, _) => "function",
                (_, true) => "array_method",
                _ => "object_method",
            },
            ..Function::default()
        }),
        ..Graph::default()
    };
    g.blocks.resize_with(n, Block::default);
    g.entry.next = Some(jump(0));
    g.blocks[0].next = Some(jump(1));
    let mut cold = None;
    for i in 1..n {
        let start = starts[i];
        let end = starts[i + 1];
        let b = &mut g.blocks[i];
        let op = &ops[end - 1];
        // A cold, unresolved call behind a leading guard can replay the
        // entire call. The CFG excludes that arm from all reaching definitions.
        if ce.is_none()
            && !array
            && start == func.params.len() + 2
            && matches!(ops[start - 1].code, JmpZ | JmpNz)
            && matches!(ops[start].code, InitFcallByName | InitNsFcallByName)
            && oa.cached_function(start).is_none()
            && !recursive(func, oa, start)
        {
            b.next = Some(restart());
            cold = Some(i);
            continue;
        }
        let target = || {
            starts[1..n]
                .binary_search(&(op.jmp as usize))
                .ok()
                .map(|j| jump(j + 1))
        };
        match op.code {
            Jmp => b.next = Some(target()?),
            Return => {}
            _ => {
                if matches!(
                    op.code,
                    JmpZ | JmpNz | JmpZEx | JmpNzEx | FeResetR | FeFetchR | FusedFeFetchAdd
                ) {
                    // The condition is filled when the block is renamed.
                    b.branch = Some((ValueId(0), matches!(op.code, JmpNz | JmpNzEx), target()?));
                }
                b.next = Some(if i + 1 < n { jump(i + 1) } else { restart() });
            }
        }
    }
    let cfg = Cfg::new(&g);
    let mut rank = vec![usize::MAX; n];
    for (r, &i) in cfg.order.iter().enumerate() {
        rank[i] = r;
    }
    for (i, b) in g.blocks.iter_mut().enumerate() {
        if cfg.idom[i].is_none() {
            *b = Block::default();
        }
    }

    let this = ce.map(|_| argument(&mut g, 0, Type::Any));
    let mut word = u8::from(this.is_some());
    let rows = if array && ce.is_some() {
        Some(row_layout(func, oa)?)
    } else {
        None
    };
    let view = array.then(|| {
        let pair = (
            argument(&mut g, word, Type::Any),
            argument(&mut g, word + 1, Type::Int),
        );
        word += 2;
        pair
    });
    let mut defs = vec![BTreeMap::new(); n];
    for i in usize::from(array)..func.params.len() {
        defs[0].insert(i as u32, argument(&mut g, word, Type::Int));
        word += 1;
    }
    let mut b = Builder {
        oa,
        func,
        ce,
        this,
        array: view,
        rows,
        g,
        cfg,
        rank,
        defs,
        pending: vec![],
        block: 0,
        returns_void,
        boolean: None,
        recursive: false,
    };
    for i in b.cfg.order.clone().into_iter().skip(1) {
        if Some(i) == cold {
            continue;
        }
        b.block = i;
        let start = starts[i];
        if polls.contains(&start) {
            b.push(Kind::Poll, Type::Any, true);
        }
        if start > 0 && matches!(ops[start - 1].code, FeFetchR | FusedFeFetchAdd) {
            if b.cfg.preds[i] != [i - 1] {
                return None;
            }
            b.advance(&ops[start - 1])?;
        }
        b.lower(start, starts[i + 1])?;
    }
    b.seal()?;
    let boolean = b.boolean?;
    if boolean && b.recursive {
        return None;
    }
    Some((b.g, boolean))
}

enum Call {
    ThisFunction(Vec<ValueId>),
    Method(ValueId, usize),
}

impl Builder<'_> {
    fn push(&mut self, kind: Kind, ty: Type, checked: bool) -> ValueId {
        let v = self.g.value(kind, ty, checked.then(Snapshot::default));
        self.g.blocks[self.block].body.push(v);
        v
    }

    // Read only live-in slots. A preceding RPO predecessor fixes the type,
    // then seal() checks the other paths, including as-yet unseen latches.
    fn read_at(&mut self, i: usize, slot: u32) -> Option<ValueId> {
        if let Some(&v) = self.defs[i].get(&slot) {
            return Some(v);
        }
        let &p = self.cfg.preds[i]
            .iter()
            .find(|&&p| self.rank[p] < self.rank[i])?;
        let mut v = self.read_at(p, slot)?;
        if self.cfg.preds[i].len() > 1 {
            let ty = self.g.ty(v);
            v = self.g.value(Kind::Param, ty, None);
            self.g.blocks[i].params.push(v);
            self.pending.push((i, slot, ty));
        }
        self.defs[i].insert(slot, v);
        Some(v)
    }

    fn seal(&mut self) -> Option<()> {
        let mut k = 0;
        while k < self.pending.len() {
            let (i, slot, ty) = self.pending[k];
            k += 1;
            let mut preds = self.cfg.preds[i].clone();
            preds.dedup();
            for p in preds {
                if self.cfg.idom[p].is_none() {
                    continue;
                }
                let v = self.read_at(p, slot)?;
                if self.g.ty(v) != ty {
                    return None;
                }
                let b = &mut self.g.blocks[p];
                for edge in b.branch.iter_mut().map(|x| &mut x.2).chain(&mut b.next) {
                    if let Edge::Jump(dest, args) = edge
                        && dest.0 == i
                    {
                        args.push(v);
                    }
                }
            }
        }
        Some(())
    }

    fn raw(&mut self, op: Operand) -> Option<ValueId> {
        match op {
            Operand::Cv(i) | Operand::Tmp(i) => self.read_at(self.block, i),
            Operand::Const(_) => match literal(self.oa, op)? {
                Zval::Long(n) => Some(self.push(Kind::Const(*n as u64), Type::Int, false)),
                Zval::Bool(b) => Some(self.push(Kind::Const(u64::from(*b)), Type::Bool, false)),
                _ => None,
            },
            _ => None,
        }
    }

    fn value(&mut self, op: Operand) -> Option<ValueId> {
        let v = self.raw(op)?;
        if self.g.ty(v) != Type::Any {
            return Some(v);
        }
        matches!(op, Operand::Tmp(_)).then(|| self.push(Kind::SlotLong(v), Type::Int, true))
    }

    fn integer(&mut self, op: Operand) -> Option<ValueId> {
        let v = self.value(op)?;
        (self.g.ty(v) == Type::Int).then_some(v)
    }

    fn result(&mut self, op: Operand, v: ValueId) -> Option<()> {
        match op {
            Operand::Unused => return Some(()),
            Operand::Cv(0) if self.array.is_some() => return None,
            Operand::Cv(_) if self.rows.is_some_and(|(_, row, _)| row == op) => return None,
            Operand::Cv(i) | Operand::Tmp(i) => {
                self.defs[self.block].insert(i, v);
            }
            _ => return None,
        }
        Some(())
    }

    fn binary(&mut self, code: Opcode, x: ValueId, y: ValueId) -> Option<ValueId> {
        use Opcode::*;
        let (ty, checked) = match code {
            Add | Sub | Mul | Sl | Sr | Mod => (Type::Int, true),
            BwAnd | BwOr | BwXor => (Type::Int, false),
            IsIdentical | IsNotIdentical | IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual => {
                (Type::Bool, false)
            }
            _ => return None,
        };
        Some(self.push(Kind::Binary(code, x, y), ty, checked))
    }

    fn advance(&mut self, fetch: &Op) -> Option<()> {
        let (iter, Operand::Cv(row), ce) = self.rows? else {
            return None;
        };
        let (data, len) = self.array?;
        let pos = self.integer(iter)?;
        let obj = self.push(Kind::PackedObject(data, len, pos, ce), Type::Any, true);
        self.defs[self.block].insert(row, obj);
        self.result(fetch.result, pos)?;
        let one = self.push(Kind::Const(1), Type::Int, false);
        let next = self.binary(Opcode::Add, pos, one)?;
        self.result(iter, next)
    }

    fn lower(&mut self, mut ip: usize, end: usize) -> Option<()> {
        use Opcode::*;
        let oa = self.oa;
        let mut calls = Vec::new();
        while ip < end {
            let op = &oa.ops[ip];
            let (x, y) = (op.op1, op.op2);
            let result = match op.code {
                Recv | Nop | Free | Jmp => None,
                VerifyReturnType if x.is_unused() => None,
                VerifyReturnType | QmAssign | CopyTmp => Some(self.value(x)?),
                Assign => {
                    let v = self.value(y)?;
                    self.result(x, v)?;
                    Some(v)
                }
                AssignOp => {
                    let lhs = self.integer(x)?;
                    let rhs = self.integer(y)?;
                    let v = self.binary(crate::vm::paths::opcode_from_ext(op.ext), lhs, rhs)?;
                    self.result(x, v)?;
                    Some(v)
                }
                PreInc | PostInc | PreDec | PostDec => {
                    let old = self.integer(x)?;
                    let one = self.push(Kind::Const(1), Type::Int, false);
                    let code = if matches!(op.code, PreInc | PostInc) {
                        Add
                    } else {
                        Sub
                    };
                    let v = self.binary(code, old, one)?;
                    self.result(x, v)?;
                    Some(if matches!(op.code, PostInc | PostDec) {
                        old
                    } else {
                        v
                    })
                }
                Bool | BoolNot => {
                    let v = self.value(x)?;
                    Some(self.push(Kind::Unary(op.code, v), Type::Bool, false))
                }
                BwNot => {
                    let v = self.integer(x)?;
                    Some(self.push(Kind::Unary(BwNot, v), Type::Int, false))
                }
                IsIdentical | IsNotIdentical
                    if matches!(literal(oa, x), Some(Zval::Null))
                        || matches!(literal(oa, y), Some(Zval::Null)) =>
                {
                    let src = if matches!(literal(oa, x), Some(Zval::Null)) {
                        y
                    } else {
                        x
                    };
                    let slot = self.raw(src)?;
                    if !matches!(src, Operand::Tmp(_)) || self.g.ty(slot) != Type::Any {
                        return None;
                    }
                    let null = self.push(Kind::SlotNull(slot), Type::Bool, false);
                    Some(if op.code == IsIdentical {
                        null
                    } else {
                        self.push(Kind::Unary(BoolNot, null), Type::Bool, false)
                    })
                }
                Add
                | Sub
                | Mul
                | Mod
                | BwAnd
                | BwOr
                | BwXor
                | Sl
                | Sr
                | IsSmaller
                | IsSmallerOrEqual
                | IsIdentical
                | IsNotIdentical
                | IsEqual
                | IsNotEqual
                | FusedBitAndFetchDim
                | FusedBitAndFetchDimAdd => {
                    let code = match op.code {
                        FusedBitAndFetchDim | FusedBitAndFetchDimAdd => BwAnd,
                        code => code,
                    };
                    let lhs = self.integer(x)?;
                    let rhs = self.integer(y)?;
                    Some(self.binary(code, lhs, rhs)?)
                }
                JmpZ | JmpNz | JmpZEx | JmpNzEx => {
                    let v = self.value(x)?;
                    self.g.blocks[self.block].branch.as_mut()?.0 = v;
                    matches!(op.code, JmpZEx | JmpNzEx)
                        .then(|| self.push(Kind::Unary(Bool, v), Type::Bool, false))
                }
                FetchDimR | FetchDimIs | AssignDim if self.ce.is_none() && x == Operand::Cv(0) => {
                    let (data, len) = self.array?;
                    let index = self.integer(y)?;
                    if op.code == AssignDim {
                        ip += 1;
                        if ip >= end || oa.ops[ip].code != OpData || !op.result.is_unused() {
                            return None;
                        }
                        let value = self.integer(oa.ops[ip].op1)?;
                        self.push(
                            Kind::Store {
                                data,
                                len,
                                index,
                                value,
                            },
                            Type::Any,
                            true,
                        );
                        None
                    } else {
                        Some(self.push(Kind::Fetch { data, len, index }, Type::Int, true))
                    }
                }
                FeResetR if x == Operand::Cv(0) && self.rows?.0 == op.result => {
                    self.g.blocks[self.block].branch.as_mut()?.0 = self.array?.1;
                    Some(self.push(Kind::Const(0), Type::Int, false))
                }
                FeFetchR | FusedFeFetchAdd if self.rows?.0 == x => {
                    let pos = self.integer(x)?;
                    let test = self.binary(IsSmaller, pos, self.array?.1)?;
                    self.g.blocks[self.block].branch.as_mut()?.0 = test;
                    None
                }
                FeFree if self.rows?.0 == x => None,
                FetchObjR | FetchObjIs => {
                    let (obj, slot) = if x.is_unused() {
                        (self.this?, property(self.ce?, oa, op, self.func.scope)?)
                    } else {
                        let (_, row, id) = self.rows?;
                        if x != row || op.ext == 0 {
                            return None;
                        }
                        let slot = oa.property_cache.get(op.ext, id, self.func.scope)?;
                        (self.raw(row)?, u32::try_from(slot).ok()?)
                    };
                    Some(self.push(Kind::ObjectSlot(obj, slot), Type::Any, true))
                }
                InitFcallByName | InitNsFcallByName
                    if self.ce.is_none() && recursive(self.func, oa, ip) =>
                {
                    calls.push(Call::ThisFunction(Vec::new()));
                    None
                }
                InitMethodCall if matches!(x, Operand::Tmp(_)) => {
                    let slot = self.raw(x)?;
                    if self.g.ty(slot) != Type::Any {
                        return None;
                    }
                    let arms = pic(self.func, oa, self.ce?, op)?;
                    let sites = &mut self.g.function.as_mut()?.pics;
                    calls.push(Call::Method(slot, sites.len()));
                    sites.push(arms);
                    None
                }
                SendVal | SendVar | SendVarEx | SendRef if y.is_unused() => {
                    let Call::ThisFunction(args) = calls.last_mut()? else {
                        return None;
                    };
                    // Bind at SEND, before another argument can overwrite a CV
                    // or reuse the same temporary in a nested call.
                    if let Some((data, len)) = self.array
                        && args.is_empty()
                    {
                        if x != Operand::Cv(0) {
                            return None;
                        }
                        args.extend([data, len]);
                    } else {
                        args.push(self.integer(x)?);
                    }
                    None
                }
                DoFcall => {
                    let kind = match calls.pop()? {
                        Call::ThisFunction(args) => {
                            if args.len()
                                != self.func.params.len() + usize::from(self.array.is_some())
                            {
                                return None;
                            }
                            let mut words = [None; 4];
                            for (word, v) in words.iter_mut().zip(args) {
                                *word = Some(v);
                            }
                            self.recursive = true;
                            Kind::CallSelf(words, None)
                        }
                        Call::Method(slot, site) => Kind::CallMethod(slot, site),
                    };
                    let v = self.push(kind, Type::Int, true);
                    if self.returns_void
                        && !op.result.is_unused()
                        && op.ext & crate::compile::stmt::RESULT_UNUSED == 0
                    {
                        return None;
                    }
                    Some(v)
                }
                Return => {
                    if !self.returns_void && op.ext == crate::opcode::IMPLICIT_RETURN {
                        self.g.blocks[self.block].next = Some(restart());
                    } else {
                        let v = if self.returns_void {
                            if !x.is_unused() && !matches!(literal(oa, x), Some(Zval::Null)) {
                                return None;
                            }
                            self.push(Kind::Const(0), Type::Int, false)
                        } else {
                            self.value(x)?
                        };
                        let boolean = self.g.ty(v) == Type::Bool;
                        if self
                            .boolean
                            .replace(boolean)
                            .is_some_and(|old| old != boolean)
                        {
                            return None;
                        }
                        self.g.blocks[self.block].next = Some(Edge::FuncRet(v));
                    }
                    None
                }
                _ => return None,
            };
            if let Some(v) = result {
                self.result(op.result, v)?;
            }
            ip += 1;
        }
        calls.is_empty().then_some(())
    }
}
