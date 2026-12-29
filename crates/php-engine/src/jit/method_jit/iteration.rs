//! Select by-value iterator entries and their continuations in both method tiers.
//! A framed cursor remains in the VM across all calls and side exits.

use super::foreach::{
    CachedFetch, Pair, emit_fe_fetch_inline, emit_fe_key_assignment, emit_finish_iterator,
    emit_framed_fetch, fe_key_assignment,
};
use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, ClassId, Cond, FE_ITER_STRIDE,
    HashMap, InlinedLeafCall, Label, MJ_SCR0, MJ_SCR1, MJ_SCR3, MJ_SLOTS, MJ_VM, OFF_FE_ITERS,
    OFF_SCRATCH_ZVAL, OpArray, Opcode, Operand, PackedList, PinnedTables, RET0, RET1, SP, SlowSite,
    VirtualArg, VirtualBuiltinCall, Vm, Zval, ZvalAbi, emit_guard_scalar_slot,
    emit_load_operand_tag, emit_operand_ptr, load_fi_or_depth, make_dtor_exit, make_slow,
};
use crate::jit::abi::{
    self, jit_explode_singleton, jit_fe_fetch_r, jit_fe_free_framed, jit_fe_reset_r_framed,
    jit_fe_reset_r_inline,
};

pub(super) struct Iteration<'a, 'vm> {
    pub(super) vm: &'a Vm<'vm>,
    pub(super) oa: &'a OpArray,
    pub(super) scope_id: Option<ClassId>,
    pub(super) op_labels: &'a [Label],
    pub(super) jump_targets: &'a [bool],
    pub(super) inlined_leaf_calls: &'a HashMap<usize, InlinedLeafCall>,
    pub(super) inline: Option<&'a [u32]>,
    pub(super) drop_slot: Label,
    pub(super) cache_cursor: bool,
}

impl Iteration<'_, '_> {
    /// Only a successful framed fetch can precheck the next leaf's context.
    pub(super) fn emit(
        &self,
        a: &mut Assembler,
        ip: usize,
        slow_sites: &mut Vec<SlowSite>,
        pinned_tables: &mut PinnedTables,
    ) -> Option<(usize, Label)> {
        let abi = ZvalAbi::get();
        let ops = &self.oa.ops;
        let op = &ops[ip];
        let op_labels = self.op_labels;
        if self.cache_cursor && matches!(op.code, Opcode::FeResetR | Opcode::FeFree) {
            super::foreach::invalidate_cursor(a);
        }
        let slot = if op.code == Opcode::FeResetR {
            op.result
        } else {
            op.op1
        };
        let Operand::Tmp(iter) = slot else {
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            a.b(slow);
            return None;
        };
        let offset = if let Some(tmps) = self.inline {
            let Some(index) = tmps.iter().position(|&t| t == iter) else {
                let slow = make_slow(a, slow_sites, ip, ip + 1);
                a.b(slow);
                return None;
            };
            Some(OFF_FE_ITERS + index as u32 * FE_ITER_STRIDE)
        } else {
            None
        };
        if op.code == Opcode::FeFree
            && let Some(off) = offset
        {
            emit_finish_iterator(a, abi, off, iter);
            return None;
        }
        let slow = make_slow(a, slow_sites, ip, ip + 1);
        if op.code == Opcode::FeFree {
            a.mov(ARG0, MJ_VM);
            load_fi_or_depth(a, ARG1);
            a.mov_imm64(ARG2, iter as u64);
            // RESET jumps to its matching FREE. Only a FREE inside an
            // enclosing by-value loop can expose another array snapshot.
            if self.cache_cursor
                && ops[..ip].iter().any(|outer| {
                    outer.code == Opcode::FeResetR
                        && outer.result != slot
                        && outer.jmp as usize > ip
                })
            {
                super::foreach::emit_nested_free(a);
            } else if self.cache_cursor {
                a.call_abs(CALL_TMP, super::foreach::free_cached as *const () as usize);
            } else {
                a.call_abs(CALL_TMP, jit_fe_free_framed as *const () as usize);
            }
            a.cbz(RET0, slow);
            return None;
        }
        if op.jmp as usize >= ops.len() {
            a.b(slow);
            return None;
        }
        if op.code == Opcode::FeResetR {
            self.emit_reset(a, ip, iter, offset, slow, pinned_tables);
            return None;
        }
        let (Operand::Cv(dst) | Operand::Tmp(dst)) = op.op2 else {
            a.b(slow);
            return None;
        };
        if !matches!(op.result, Operand::Unused | Operand::Tmp(_)) {
            a.b(slow);
            return None;
        }
        let assignment = fe_key_assignment(ops, ip);
        let pair = assignment
            .filter(|&(key, cv)| {
                matches!(op.op2, Operand::Cv(_))
                    && key != iter
                    && key != dst
                    && key != cv
                    && cv != iter
                    && cv != dst
            })
            .map(|(tmp, cv)| Pair {
                tmp,
                cv,
                assign: op_labels[ip + 1],
                next: op_labels[ip + 2],
            });

        if let Some(fe_off) = offset {
            let dtor_exit = make_dtor_exit(a, slow_sites, ip + 1);
            emit_fe_fetch_inline(
                a,
                abi,
                fe_off,
                dst,
                matches!(op.op2, Operand::Tmp(_)),
                op.result,
                pair,
                op_labels[op.jmp as usize],
                slow,
                dtor_exit,
                self.drop_slot,
            );
            emit_fe_key_assignment(a, abi, ops, ip, op_labels, None);
            return None;
        }
        let next = ip + 1 + usize::from(assignment.is_some());
        let leaf = self
            .inlined_leaf_calls
            .get(&next)
            .filter(|leaf| leaf.max_slots <= 128 && ops[next].code == Opcode::InitMethodCall);
        let check_leaf = leaf.is_some();
        let mut checked_leaf = None;
        // A cached array scan needs no fetch call. Let the following
        // leaf guard its own context. Keep the combined bridge for other
        // loops that would need to call the VM for each fetch anyway.
        let direct_pair = pair.is_some()
            && (self.cache_cursor
                || leaf.is_none_or(|l| l.receiver == super::UserCallReceiver::Cv(dst)));
        let direct_value = (self.cache_cursor || !check_leaf)
            && op.result.is_unused()
            && matches!(op.op2, Operand::Cv(_))
            && dst != iter;
        if direct_pair || direct_value {
            let cache = self.cache_cursor.then(|| CachedFetch {
                drop_slot: self.drop_slot,
                dtor_exit: make_dtor_exit(a, slow_sites, ip + 1),
            });
            emit_framed_fetch(a, iter, dst, pair, op_labels[op.jmp as usize], slow, cache);
            return None;
        }
        if self.cache_cursor {
            super::foreach::emit_singleton_eof(a, abi, iter, op_labels[op.jmp as usize]);
        }
        a.mov(ARG0, MJ_VM);
        load_fi_or_depth(a, ARG1);

        if matches!(op.op2, Operand::Tmp(_))
            && ip + 1 < ops.len()
            && let Some(list) = PackedList::analyze(self.vm, self.oa, self.scope_id, abi, ip + 1)
            && let Some(plan) = list.fetch_plan(op, &self.jump_targets[ip + 1..list.end])
        {
            let plan = pinned_tables.pin(plan);
            a.mov_imm64(ARG2, plan as u64);
            a.call_abs(CALL_TMP, abi::jit_fe_fetch_list as *const () as usize);
            a.cmp_imm(RET0, 3);
            a.b_cond(Cond::Eq, op_labels[list.end]);
        } else {
            a.mov_imm64(ARG2, iter as u64);
            a.mov_imm64(ARG3, dst as u64);
            let helper = if let Some(pair) = &pair {
                debug_assert!(check_leaf);
                a.mov_imm64(ARG4, pair.tmp as u64);
                a.mov_imm64(ARG5, pair.cv as u64);
                abi::jit_fe_fetch_pair::<true> as *const ()
            } else {
                let key = match op.result {
                    Operand::Tmp(k) => k,
                    _ => u32::MAX,
                };
                a.mov_imm64(ARG4, key as u64);
                a.mov_imm64(ARG5, u64::from(matches!(op.op2, Operand::Tmp(_))));
                if check_leaf {
                    jit_fe_fetch_r::<true> as *const ()
                } else {
                    jit_fe_fetch_r::<false> as *const ()
                }
            };
            a.call_abs(CALL_TMP, helper as usize);
            if check_leaf {
                checked_leaf = Some((next, a.label()));
            }
            if pair.is_some() {
                // The hot edge has committed both writes. A
                // leaf miss resumes after them with its guard.
                let bound = checked_leaf.map_or(op_labels[next], |(_, label)| label);
                a.cbz(RET0, bound);
            }
            if check_leaf {
                a.cmp_imm(RET0, 3);
                a.b_cond(Cond::Eq, op_labels[ip + 1 + usize::from(pair.is_some())]);
            }
        }
        a.cmp_imm(RET0, 1);
        a.b_cond(Cond::Eq, op_labels[op.jmp as usize]);
        if pair.is_some() {
            a.b(slow);
        } else {
            a.cmp_imm(RET0, 2);
            a.b_cond(Cond::Eq, slow);
            let checked = checked_leaf.map(|(_, label)| label);
            emit_fe_key_assignment(a, abi, ops, ip, op_labels, checked);
        }

        checked_leaf
    }
    fn emit_reset(
        &self,
        a: &mut Assembler,
        ip: usize,
        iter: u32,
        offset: Option<u32>,
        slow: Label,
        pinned_tables: &mut PinnedTables,
    ) {
        let abi = ZvalAbi::get();
        let ops = &self.oa.ops;
        let op = &ops[ip];
        let op_labels = self.op_labels;
        let literal = matches!(op.op1, Operand::Const(i)
            if matches!(self.oa.literals.get(i as usize), Some(Zval::Arr(_))));
        if !literal && !matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_)) {
            a.b(slow);
            return;
        }
        let source = |a: &mut Assembler, ptr, temporary| {
            if literal {
                // RESET takes a mutable source. Give it an owned temporary
                // after all guards. Both reset helpers consume even an empty
                // array here because the literal pool retains another owner.
                emit_operand_ptr(a, op.op1, MJ_SCR3);
                a.ldp(RET0, RET1, MJ_SCR3, 0);
                super::emit_retain_plain(a, abi, 1 << abi.tag_arr);
                a.stp(RET0, RET1, SP, OFF_SCRATCH_ZVAL as i32);
                a.add_imm(ptr, SP, OFF_SCRATCH_ZVAL as u16);
            } else {
                emit_operand_ptr(a, op.op1, ptr);
            }
            a.mov_imm64(temporary, u64::from(!matches!(op.op1, Operand::Cv(_))));
        };
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, iter, slow);
        if let Some(fe_off) = offset {
            // A live snapshot must be retired by its original owner.
            a.ldr(MJ_SCR0, SP, fe_off);
            a.cbnz(MJ_SCR0, slow);
            source(a, ARG0, ARG1);
            a.add_imm(ARG2, SP, fe_off as u16);
            a.call_abs(CALL_TMP, jit_fe_reset_r_inline as *const () as usize);
            a.cmp_imm(RET0, 2);
            a.b_cond(Cond::Eq, slow);
            a.cmp_imm(RET0, 1);
            a.b_cond(Cond::Eq, op_labels[op.jmp as usize]);
            a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
            a.mov_imm64(MJ_SCR1, 0);
            a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, iter, MJ_SCR3);
        } else {
            // Objects and references need the VM reset handler.
            if !literal {
                emit_load_operand_tag(a, &self.oa.literals, op.op1, MJ_SCR0, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.tag_arr.into());
                a.b_cond(Cond::Ne, slow);
            }
            source(a, ARG2, ARG3);
            a.mov(ARG0, MJ_VM);
            load_fi_or_depth(a, ARG1);
            let first = ops
                .get(ip + 1)
                .filter(|fetch| {
                    fetch.code == Opcode::FeFetchR && fetch.op1 == op.result && ip + 2 < ops.len()
                })
                .and_then(abi::FirstFetch::new);
            let end = op.jmp as usize;
            let matching_free =
                ops[end].code == Opcode::FeFree && ops[end].op1 == op.result && end + 1 < ops.len();
            let fused = first.is_some();
            if self.cache_cursor {
                // Exception handlers locate abandoned loops through the
                // cold iterator vector. Keep a real cursor inside a try.
                let singleton = if fused && self.oa.try_catch.is_empty() {
                    super::foreach::Singleton::new(&ops[ip + 1])
                } else {
                    None
                };
                let plan = pinned_tables.pin(super::foreach::ResetFetch {
                    first,
                    iter,
                    singleton,
                    #[cfg(test)]
                    pair: fused && !ops[ip + 1].result.is_unused(),
                });
                super::foreach::emit_cached_reset(a, plan, matching_free);
            } else {
                a.mov_imm64(ARG4, iter as u64);
                a.mov_imm64(ARG5, first.map_or(0, |site| pinned_tables.pin(site) as u64));
                let helper = if matching_free {
                    jit_fe_reset_r_framed::<true> as *const ()
                } else {
                    jit_fe_reset_r_framed::<false> as *const ()
                };
                a.call_abs(CALL_TMP, helper as usize);
            }
            if matching_free {
                a.cmp_imm(RET0, 4);
                a.b_cond(Cond::Eq, op_labels[end + 1]);
            }
            if fused {
                let regular = a.label();
                a.cmp_imm(RET0, 3);
                a.b_cond(Cond::Ne, regular);
                emit_fe_key_assignment(a, abi, ops, ip + 1, op_labels, None);
                a.b(op_labels[ip + 2]);
                a.bind(regular);
            }
            a.cmp_imm(RET0, 2);
            a.b_cond(Cond::Eq, slow);
            a.cmp_imm(RET0, 1);
            a.b_cond(Cond::Eq, op_labels[op.jmp as usize]);
        }
    }
}

/// For a one-piece split, the first iteration consumes the entire array.
/// Keep the original code at every label: the ternary's other arm, loop
/// backedges, and splits with actual delimiters still use those instructions.
pub(super) fn emit_split_loop(
    a: &mut Assembler,
    oa: &OpArray,
    call: &VirtualBuiltinCall,
    fe_tmps: &[u32],
    labels: &[Label],
) {
    let [
        VirtualArg::Op(Operand::Const(sep)),
        VirtualArg::Op(Operand::Cv(src)),
    ] = call.args.as_slice()
    else {
        return;
    };
    let Some(Zval::Str(sep)) = oa.literals.get(*sep as usize) else {
        return;
    };
    let [delimiter] = sep.as_bytes() else { return };
    let ops = &oa.ops;
    let invoke = &ops[call.do_ip];
    if call.do_ip != call.init_ip + 3
        || !matches!(invoke.result, Operand::Tmp(_))
        || invoke.ext & crate::compile::stmt::RESULT_UNUSED != 0
    {
        return;
    }
    let mut ip = call.do_ip + 1;
    let mut result = invoke.result;
    if let Some(copy) = ops.get(ip)
        && copy.code == Opcode::QmAssign
        && copy.op1 == result
        && matches!(copy.result, Operand::Tmp(_))
    {
        ip += 1;
        result = copy.result;
    }
    // Either FE_RESET_R consumes the split directly, or a local holds it
    // until unset($local[$key]) removes the only bucket. No PHP code can
    // observe the intermediate array in either sequence.
    let remaining = match ops.get(ip) {
        Some(op) if op.code == Opcode::Assign && op.op2 == result && op.result.is_unused() => {
            let Operand::Cv(array) = op.op1 else { return };
            ip += 1;
            Some(array)
        }
        _ => None,
    };
    let Some([reset, fetch, ..]) = ops.get(ip..) else {
        return;
    };
    let (Operand::Tmp(iter), Operand::Cv(value)) = (reset.result, fetch.op2) else {
        return;
    };
    if reset.code != Opcode::FeResetR
        || reset.op1 != remaining.map_or(result, Operand::Cv)
        || fetch.code != Opcode::FeFetchR
        || fetch.op1 != reset.result
        || !matches!(fetch.result, Operand::Tmp(_) | Operand::Unused)
    {
        return;
    }
    ip += 2;
    let key_dst = if let Some(array) = remaining {
        let Some([key, unset, ..]) = ops.get(ip..) else {
            return;
        };
        let Operand::Cv(index) = key.op1 else { return };
        if fetch.result.is_unused()
            || key.code != Opcode::Assign
            || key.op2 != fetch.result
            || !key.result.is_unused()
            || unset.code != Opcode::UnsetDim
            || unset.op1 != reset.op1
            || unset.op2 != key.op1
            || array == index
            || array == value
            || value == index
        {
            return;
        }
        ip += 2;
        key.op1
    } else {
        fetch.result
    };
    let Some(&body) = labels.get(ip) else { return };
    let Some(fe_idx) = fe_tmps.iter().position(|&t| t == iter) else {
        return;
    };
    let fe_off = OFF_FE_ITERS + fe_idx as u32 * FE_ITER_STRIDE;
    let abi = ZvalAbi::get();
    let miss = a.label();
    // No hidden releases or references in the bypassed temporaries.
    for operand in [invoke.result, result, reset.result, fetch.result] {
        if let Operand::Tmp(slot) = operand {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, slot, miss);
        }
    }
    if let Operand::Cv(index) = key_dst {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, index, miss);
    }
    a.ldr(MJ_SCR0, SP, fe_off);
    a.cbnz(MJ_SCR0, miss);
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG1, u64::from(*delimiter));
    a.slot_addr(ARG2, MJ_SLOTS, *src);
    if let Some(array) = remaining {
        a.slot_addr(ARG3, MJ_SLOTS, array);
    } else {
        a.mov_imm64(ARG3, 0);
    }
    a.slot_addr(ARG4, MJ_SLOTS, value);
    a.slot_addr(ARG5, MJ_SLOTS, iter);
    a.call_abs(CALL_TMP, jit_explode_singleton as *const () as usize);
    a.cbz(RET0, miss);
    a.mov_imm64(MJ_SCR0, 1);
    a.str(MJ_SCR0, SP, fe_off + 8);
    if let Operand::Cv(index) | Operand::Tmp(index) = key_dst {
        a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
        a.mov_imm64(MJ_SCR1, 0);
        a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, index, MJ_SCR3);
    }
    a.b(body);
    a.bind(miss);
}
