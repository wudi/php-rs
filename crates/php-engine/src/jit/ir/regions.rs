//! Loop-only operations whose interpreter state spans multiple bytecodes.
use super::*;
use Opcode::*;

type PrefixEntry = (u32, u32, Option<(u32, i64, i64)>);

#[derive(Default)]
pub(super) struct Regions {
    // The row is bound in the frame. The view cannot cross another binding.
    pub(super) row: Option<(usize, u32, Option<Operand>)>,
    bound: Option<ValueId>,
    cursors: BTreeMap<u32, (Cursor, ValueId, ValueId)>,
    pub(super) object: Option<(u32, u32)>,
    prefixes: BTreeMap<usize, PrefixEntry>,
}

impl Builder<'_, '_> {
    pub(super) fn regions(&mut self, ops: &[Op], written: &mut BTreeSet<u32>) -> Option<()> {
        for (i, op) in ops.iter().enumerate() {
            let ip = self.header + i;
            match op.code {
                FetchDimR if i <= 1 && matches!(op.result, Operand::Tmp(_)) => {
                    let Some(assign) = ops.get(i + 1) else {
                        continue;
                    };
                    if assign.code != Assign
                        || assign.op2 != op.result
                        || !assign.result.is_unused()
                    {
                        continue;
                    }
                    let Operand::Cv(cv) = assign.op1 else {
                        continue;
                    };
                    let Some(Zval::Arr(row)) = self.vm.frames[self.fi].slots.get(cv as usize)
                    else {
                        continue;
                    };
                    let packed = row.jit_packed_slice_ptr().is_some();
                    let mut column = None;
                    // Restrict the borrowed view to a single straight-line body.
                    // A side exit after the bind sees the new frame owner.
                    for (j, use_op) in ops.iter().enumerate() {
                        if j == i + 1 {
                            continue;
                        }
                        if j + 1 < ops.len()
                            && matches!(
                                use_op.code,
                                Jmp | JmpZ
                                    | JmpNz
                                    | JmpZEx
                                    | JmpNzEx
                                    | FeResetR
                                    | FeFetchR
                                    | FusedFeFetchAdd
                            )
                        {
                            return None;
                        }
                        if use_op.op2 == assign.op1 || use_op.result == assign.op1 {
                            return None;
                        }
                        if use_op.op1 != assign.op1 {
                            continue;
                        }
                        if j <= i || use_op.code != FetchDimR {
                            return None;
                        }
                        let key = match use_op.op2 {
                            Operand::Const(k) => self.oa.literals.get(k as usize)?,
                            Operand::Cv(k) if packed || !written.contains(&k) => {
                                self.vm.frames[self.fi].slots.get(k as usize)?
                            }
                            _ => return None,
                        };
                        abi::integer_column(row, key)?;
                        if packed {
                            if !matches!(key, Zval::Long(_)) {
                                return None;
                            }
                        } else if let Some(previous) = column {
                            // Equal literals may have separate table entries.
                            if previous != use_op.op2 {
                                let (Operand::Const(c), Operand::Const(_)) = (previous, use_op.op2)
                                else {
                                    return None;
                                };
                                match (self.oa.literals.get(c as usize)?, key) {
                                    (Zval::Long(a), Zval::Long(b)) if a == b => {}
                                    (Zval::Str(a), Zval::Str(b))
                                        if a.as_bytes() == b.as_bytes() => {}
                                    _ => return None,
                                }
                            }
                        } else {
                            column = Some(use_op.op2);
                        }
                    }
                    if self.regions.row.is_some() {
                        return None;
                    }
                    self.regions.row = Some((ip, cv, column));
                    written.remove(&cv);
                }
                Concat => {
                    let (Operand::Const(prefix), Operand::Tmp(tmp)) = (op.op1, op.result) else {
                        return None;
                    };
                    let Zval::Str(s) = self.oa.literals.get(prefix as usize)? else {
                        return None;
                    };
                    let assign = ops.get(i + 1)?;
                    let Operand::Cv(cv) = assign.op1 else {
                        return None;
                    };
                    if assign.code != Assign
                        || assign.op2 != op.result
                        || !assign.result.is_unused()
                    {
                        return None;
                    }
                    let counter = counter(self.oa, ip, s);
                    let span = if counter.is_some() { 8 } else { 2 };
                    if counter.is_some_and(|(array, ..)| array == cv) {
                        return None;
                    }
                    if i + span > ops.len() {
                        return None;
                    }
                    // Neither a deferred key nor a resizable table can also be
                    // an ordinary SSA operand or an invariant packed view.
                    for (j, other) in ops.iter().enumerate() {
                        if (i + 1..i + span).contains(&j) {
                            continue;
                        }
                        for arg in [other.op1, other.op2, other.result] {
                            if arg == assign.op1
                                || counter.is_some_and(|(map, ..)| arg == Operand::Cv(map))
                            {
                                return None;
                            }
                        }
                    }
                    self.entry_guard(Kind::GuardWritable(cv), Type::Any);
                    self.entry_guard(Kind::GuardTag(tmp, Type::Any), Type::Any);
                    for fused in &ops[i + 2..i + span] {
                        if let Operand::Tmp(t) = fused.result {
                            self.entry_guard(Kind::GuardTag(t, Type::Any), Type::Any);
                        }
                    }
                    let zero = self.constant(0, Type::Int);
                    self.slots.insert(Slot::Prefix(cv, prefix), zero);
                    self.slots.insert(Slot::PrefixWritten(cv), zero);
                    self.regions.prefixes.insert(ip, (cv, prefix, counter));
                    written.remove(&cv);
                }
                FeResetR => {
                    let (Operand::Cv(cv), Operand::Tmp(iter)) = (op.op1, op.result) else {
                        return None;
                    };
                    if written.contains(&cv)
                        || ops
                            .iter()
                            .any(|o| matches!(o.code, AssignDim | AssignDimOp | Concat))
                    {
                        return None;
                    }
                    let next = ops.get(i + 1)?;
                    if !matches!(next.code, FeFetchR | FusedFeFetchAdd)
                        || next.op1 != op.result
                        || next.jmp != op.jmp
                    {
                        return None;
                    }
                    let data =
                        self.entry_guard(Kind::PackedData(ArraySource::Local(cv)), Type::Any);
                    let len = self.push(Kind::PackedLen(data), Type::Int, None);
                    if self
                        .regions
                        .cursors
                        .insert(iter, (Cursor::Nested(cv), data, len))
                        .is_some()
                    {
                        return None;
                    }
                }
                FeFetchR | FusedFeFetchAdd if i == 0 => {
                    let (Operand::Tmp(iter), Operand::Cv(cv)) = (op.op1, op.op2) else {
                        return None;
                    };
                    let object =
                        if let Zval::Obj(obj) = self.vm.frames[self.fi].slots.get(cv as usize)? {
                            if !abi::ZvalAbi::get().zobj_fast_layout
                                || ops.iter().skip(1).any(|o| {
                                    (o.op1 == op.op2 && o.code != FetchObjR)
                                        || o.op2 == op.op2
                                        || o.result == op.op2
                                })
                            {
                                return None;
                            }
                            self.regions.object = Some((cv, obj.ce().id));
                            written.remove(&cv);
                            let empty = self.constant(0, Type::Any);
                            self.slots.insert(Slot::BorrowedObject(cv), empty);
                            Some(cv)
                        } else {
                            None
                        };
                    let data = self.entry_guard(
                        Kind::CursorData(iter, object, self.vm.frames[self.fi].scope()),
                        Type::Any,
                    );
                    let len = self.push(Kind::PackedLen(data), Type::Int, None);
                    let pos = self.push(Kind::CursorPos(data), Type::Int, None);
                    let cursor = Cursor::Active(object);
                    self.slots.insert(Slot::Cursor(iter, cursor), pos);
                    self.regions.cursors.insert(iter, (cursor, data, len));
                }
                _ => {}
            }
        }
        Some(())
    }

    pub(super) fn row_at(&self, ip: usize) -> bool {
        self.regions.row.is_some_and(|r| r.0 == ip)
    }

    pub(super) fn bind_row(&mut self, op: &Op, state: Snapshot) -> Option<()> {
        let (_, cv, column) = self.regions.row?;
        let (Operand::Cv(base), Operand::Tmp(tmp)) = (op.op1, op.result) else {
            return None;
        };
        if self.slots.contains_key(&Slot::Local(base)) {
            return None;
        }
        self.entry_guard(Kind::GuardTag(tmp, Type::Any), Type::Any);
        let data = self.entry_guard(Kind::PackedData(ArraySource::Local(base)), Type::Any);
        let len = self.push(Kind::PackedLen(data), Type::Int, None);
        let index = self.operand(op.op2)?;
        if self.graph.ty(index) != Type::Int {
            return None;
        }
        let ty = if column.is_some() {
            Type::Int
        } else {
            Type::Any
        };
        self.regions.bound = Some(self.push(
            Kind::BindRow {
                data,
                len,
                index,
                cv,
                column,
            },
            ty,
            Some(state),
        ));
        Some(())
    }

    pub(super) fn row_read(&mut self, key: Operand, state: Snapshot) -> Option<ValueId> {
        let (_, _, column) = self.regions.row?;
        let data = self.regions.bound?;
        if column.is_some() {
            return Some(data);
        }
        let index = self.operand(key)?;
        if self.graph.ty(index) != Type::Int {
            return None;
        }
        let len = self.push(Kind::PackedLen(data), Type::Int, None);
        Some(self.push(Kind::Fetch { data, len, index }, Type::Int, Some(state)))
    }

    pub(super) fn concat(&mut self, ip: usize, end: usize, state: Snapshot) -> Option<usize> {
        let (cv, prefix, counter) = *self.regions.prefixes.get(&ip)?;
        let suffix = self.operand(self.oa.ops[ip].op2)?;
        if self.graph.ty(suffix) != Type::Int {
            return None;
        }
        let next = ip + if counter.is_some() { 8 } else { 2 };
        if next > end {
            return None;
        }
        let status = counter.map(|(array, default, delta)| {
            self.push(
                Kind::Counter {
                    array,
                    prefix,
                    suffix,
                    default,
                    delta,
                },
                Type::Int,
                Some(state),
            )
        });
        let yes = self.constant(1, Type::Int);
        self.slots.insert(Slot::Prefix(cv, prefix), suffix);
        self.slots.insert(Slot::PrefixWritten(cv), yes);
        if let Some(status) = status {
            // Overflow is reported after a committed insertion. Never replay it.
            self.push(
                Kind::CheckCounter(status),
                Type::Any,
                Some(self.snapshot(next)),
            );
        }
        Some(next)
    }

    pub(super) fn foreach(&mut self, op: &Op, state: Snapshot) -> Option<()> {
        let Operand::Tmp(iter) = (if op.code == FeResetR {
            op.result
        } else {
            op.op1
        }) else {
            return None;
        };
        let (cursor, data, len) = *self.regions.cursors.get(&iter)?;
        let slot = Slot::Cursor(iter, cursor);
        if op.code == FeFree {
            if !matches!(cursor, Cursor::Nested(_)) {
                return None;
            }
            self.slots.remove(&slot)?;
            return Some(());
        }
        if op.code == FeResetR {
            let zero = self.constant(0, Type::Int);
            if self.slots.insert(slot, zero).is_some() {
                return None;
            }
            return Some(());
        }
        let pos = *self.slots.get(&slot)?;
        let cond = self.binary(IsSmaller, pos, len, state.clone())?;
        let done = self.edge(op.jmp as usize)?;
        // Exhaustion leaves both key and value unchanged. Only the success
        // edge may inspect an element and advance the cursor.
        let fetch = BlockId(self.graph.blocks.len());
        let b = &mut self.graph.blocks[self.block.0];
        b.branch = Some((cond, false, done));
        b.next = Some(Edge::Jump(fetch, vec![]));
        #[cfg(feature = "jit-profile")]
        self.graph.starts.push(state.ip);
        self.graph.blocks.push(Block::default());
        self.block = fetch;
        let one = self.constant(1, Type::Int);
        let next = self.binary(Add, pos, one, state.clone())?;
        if let Cursor::Active(Some(cv)) = cursor {
            let (_, ce) = self.regions.object?;
            let value = self.push(
                Kind::PackedObject(data, len, pos, ce),
                Type::Any,
                Some(state),
            );
            self.slots.insert(Slot::BorrowedObject(cv), value);
        } else {
            let value = self.push(
                Kind::Fetch {
                    data,
                    len,
                    index: pos,
                },
                Type::Int,
                Some(state),
            );
            self.result(op.op2, value)?;
        }
        self.result(op.result, pos)?;
        self.slots.insert(slot, next);
        Some(())
    }

    pub(super) fn object_read(&mut self, op: &Op, state: Snapshot) -> Option<ValueId> {
        let (cv, ce) = self.regions.object?;
        // A promoted write through another receiver could alias this row.
        let name = property_name(self.oa, op)?;
        if op.ext == 0 || self.properties.keys().any(|&(_, n)| n == name) {
            return None;
        }
        let obj = *self.slots.get(&Slot::BorrowedObject(cv))?;
        let scope = self.vm.frames[self.fi].scope();
        let slot = self.oa.property_cache.get(op.ext, ce, scope)?;
        let address = self.push(
            Kind::ObjectSlot(obj, slot.try_into().ok()?),
            Type::Any,
            Some(state.clone()),
        );
        Some(self.push(Kind::SlotLong(address), Type::Int, Some(state)))
    }
}

// Only fuse an entire coalescing update. The prefix must force a string key.
fn counter(oa: &OpArray, ip: usize, prefix: &ZStr) -> Option<(u32, i64, i64)> {
    let [_, assign, get, coalesce, default, add, set, data] = oa.ops.get(ip..ip + 8)? else {
        return None;
    };
    let Operand::Cv(array) = get.op1 else {
        return None;
    };
    let literal = |op| {
        let Operand::Const(i) = op else { return None };
        let Zval::Long(n) = oa.literals.get(i as usize)? else {
            return None;
        };
        Some(*n)
    };
    if prefix.len() > 40
        || matches!(prefix.first()?, b'0'..=b'9' | b'-')
        || get.code != FetchDimIs
        || get.ext > 1
        || get.op2 != assign.op1
        || coalesce.code != Coalesce
        || coalesce.op1 != get.result
        || coalesce.jmp as usize != ip + 5
        || default.code != QmAssign
        || default.result != coalesce.result
        || add.code != Add
        || set.code != AssignDim
        || set.op1 != get.op1
        || set.op2 != get.op2
        || !set.result.is_unused()
        || data.code != OpData
        || data.op1 != add.result
        || ![get.result, coalesce.result, add.result]
            .iter()
            .all(|o| matches!(o, Operand::Tmp(_)))
    {
        return None;
    }
    let delta = if add.op1 == coalesce.result {
        add.op2
    } else if add.op2 == coalesce.result {
        add.op1
    } else {
        return None;
    };
    Some((array, literal(default.op1)?, literal(delta)?))
}
