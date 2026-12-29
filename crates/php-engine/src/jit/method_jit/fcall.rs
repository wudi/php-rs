//! Call spans, guarded prefixes and their deferred sends.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, Assembler, BuiltinDispatch, CALL_TMP, ClassId, Cond,
    DeferredDispatch, FastBuiltin, HashMap, InMask, InlinedLeafCall, Label, MJ_SCR0, MJ_SCR1,
    MJ_SCR2, MJ_SCR3, MJ_SLOTS, MJ_THIS, MJ_THIS_PROPS, MJ_VM, OFF_ARGV, OFF_SCRATCH_ZVAL, Opcode,
    Operand, OutsideMask, PinnedTables, RET0, RET1, SP, ScalarOps, Setter, SlowSite, VirtualArg,
    VirtualBuiltinCall, VirtualUserCall, Vm, Zval, ZvalAbi, assertion_sends, assertion_target,
    assertions, callback, closure_send, deferred_argument, emit_clone_slot,
    emit_drop_slot_already_guarded, emit_fetch_this_to_slot, emit_framed_result,
    emit_guard_obj_slot_writable, emit_guard_scalar_slot, emit_inlined_leaf_call, emit_leaf_guard,
    emit_operand_ptr, emit_split_first, emit_split_loop, emit_store_bool_const, emit_store_undef,
    emit_virtual_builtin_call, emit_virtual_user_call, jit_array_tail, jit_new_property_list,
    load_fi_or_depth, make_dtor_exit, make_slow, path_base, positional_run,
    property_list_initializer, resolve_this_prop_write,
};
use crate::jit::abi;

pub(super) struct Calls<'a, 'vm> {
    pub(super) control: &'a ScalarOps<'a>,
    pub(super) vm: &'a Vm<'vm>,
    pub(super) scope_id: Option<ClassId>,
    pub(super) expected_this_ce: Option<ClassId>,
    pub(super) fe_iter_tmps: &'a [u32],
    pub(super) leaves: &'a HashMap<usize, InlinedLeafCall>,
    pub(super) users: &'a HashMap<usize, VirtualUserCall>,
    pub(super) builtins: HashMap<usize, VirtualBuiltinCall>,
    pub(super) pending_outer: Option<&'a mut Vec<abi::PendingOuter>>,
    pub(super) resume_parent: Label,
    pub(super) deferred_assert: Option<usize>,
    pub(super) deferred_test: Option<(usize, u32)>,
    pub(super) checked_leaf: Option<(usize, Label)>,
}

impl Calls<'_, '_> {
    /// A speculative prefix may emit guards and still leave the original
    /// opcode for ordinary lowering. Only a committed span advances the IP.
    pub(super) fn emit(
        &mut self,
        a: &mut Assembler,
        ip: usize,
        slow_sites: &mut Vec<SlowSite>,
        pinned_tables: &mut PinnedTables,
        pinned_consts: &mut Vec<Zval>,
    ) -> Option<usize> {
        let abi = ZvalAbi::get();
        let vm = self.vm;
        let virtual_user_calls = self.users;
        let lbl_resume_parent = self.resume_parent;
        let ScalarOps {
            oa,
            mode,
            labels: op_labels,
            targets: jump_targets,
            exit_interp: lbl_exit_interp,
            exit_frame_done: lbl_exit_frame_done,
            clone_slot: lbl_stub_clone,
            drop_slot: lbl_stub_drop,
            ..
        } = *self.control;
        let ops = &oa.ops;
        let literals = &oa.literals;

        self.emit_prefixes(a, ip, slow_sites, pinned_tables);

        if ops[ip].code == Opcode::New
            && let Some(plan) = super::constructors::BuiltinConstructor::analyze(
                oa,
                ip,
                self.scope_id,
                jump_targets,
            )
            && let Some(next) = plan.emit(
                a,
                self.control,
                slow_sites,
                pinned_tables,
                self.pending_outer.as_deref_mut(),
            )
        {
            return Some(next);
        }

        // Virtualized builtin spans take precedence over user calls.
        if let Some(vcall) = self.builtins.get(&ip) {
            if mode.is_frameless()
                && matches!(vcall.dispatch, BuiltinDispatch::Fast(FastBuiltin::Explode))
            {
                emit_split_loop(a, oa, vcall, self.fe_iter_tmps, op_labels);
            }
            emit_virtual_builtin_call(
                a,
                abi,
                vm,
                ops,
                literals,
                vcall,
                op_labels,
                mode,
                slow_sites,
                pinned_consts,
                pinned_tables,
                lbl_stub_clone,
                lbl_stub_drop,
                lbl_exit_interp,
                lbl_exit_frame_done,
                lbl_resume_parent,
            );
            return Some(vcall.do_ip + 1);
        }

        if let Some(plan) = callback::Replacement::analyze(vm, oa, ip, jump_targets)
            && let Some(&done) = op_labels.get(plan.next)
        {
            plan.emit(a, abi, done);
        }

        if self.defer_argument(ip) {
            return Some(ip + 1);
        }

        if let Some(next) = self.property_cursor(a, ip, slow_sites) {
            return Some(next);
        }

        if let Some(next) = self.assertion(a, ip, slow_sites, pinned_tables) {
            return Some(next);
        }

        // A guarded getter can fall back to a direct user call.
        if let Some(leaf) = self.leaves.get(&ip) {
            let call = &ops[leaf.do_ip];
            let dst = match call.result {
                Operand::Tmp(dst) if call.ext & crate::compile::stmt::RESULT_UNUSED == 0 => {
                    Some(dst)
                }
                _ => None,
            };
            // Keep the direct call available when the receiver changes
            // class or a guarded getter takes its initialization path.
            let next_ip = leaf.do_ip + 1;
            let fallback = virtual_user_calls.contains_key(&ip).then(|| a.label());
            let slow = fallback.unwrap_or_else(|| make_slow(a, slow_sites, ip, next_ip));
            // Only the matching FETCH edge may bypass the context call.
            // Leave any other edge unbound so assembly fails closed.
            let checked = self
                .checked_leaf
                .take()
                .and_then(|(at, label)| (at == ip).then_some(label));
            emit_leaf_guard(a, vm, leaf.max_slots, slow, checked);
            let result = leaf.guard_result(a, abi, oa, dst, slow);
            emit_inlined_leaf_call::<false>(
                a,
                abi,
                leaf,
                dst.is_some(),
                slow,
                lbl_stub_clone,
                pinned_tables,
            );
            result.publish(a, abi, op_labels, slow_sites, lbl_stub_drop);
            if let Some(miss) = fallback {
                a.b(op_labels[next_ip]);
                a.bind(miss);
            } else {
                return Some(next_ip);
            }
        }

        // Direct calls share the same resume labels as the framed bridges.
        if let Some(ucall) = virtual_user_calls.get(&ip) {
            if let Some(query) = &ucall.property_query {
                let miss = a.label();
                let result = query.emit(a, vm, ucall, literals, miss);
                result.publish(a, abi, op_labels, slow_sites, lbl_stub_drop);
                a.b(op_labels[ucall.do_ip + 1]);
                a.bind(miss);
            }
            emit_virtual_user_call(
                a,
                abi,
                vm,
                ops,
                literals,
                ucall,
                op_labels,
                mode,
                slow_sites,
                pinned_consts,
                pinned_tables,
                lbl_stub_clone,
                lbl_stub_drop,
                lbl_exit_interp,
                lbl_exit_frame_done,
                lbl_resume_parent,
                None,
            );
            return Some(ucall.do_ip + 1);
        }

        if !mode.is_frameless() {
            return self.framed(a, ip, pinned_tables);
        }

        None
    }

    fn emit_prefixes(
        &self,
        a: &mut Assembler,
        ip: usize,
        slow_sites: &mut Vec<SlowSite>,
        pinned_tables: &mut PinnedTables,
    ) {
        let abi = ZvalAbi::get();
        let vm = self.vm;
        let scope_id = self.scope_id;
        let ScalarOps {
            oa,
            mode,
            labels: op_labels,
            targets: jump_targets,
            clone_slot: lbl_stub_clone,
            drop_slot: lbl_stub_drop,
            ..
        } = *self.control;
        let ops = &oa.ops;

        // A temporary containing an aggregate could release the last
        // owner during the test. Resume with the outer target in place
        // so any destructor observes the committed child exactly once.
        if let Some((at, slot)) = self.deferred_test
            && ip == at
        {
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
            a.branch_tag(
                MJ_SCR0,
                abi.slot_scalar_tag_mask | 0xffff,
                MJ_SCR1,
                OutsideMask(slow),
            );
        }

        // Leave the ordinary lowering and every resume label intact on a miss.
        if matches!(
            ops[ip].code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
        ) && let Some(plan) = crate::vm::calls_fast::split::SplitFirst::resolve(vm, oa, ip)
            && let Some(&hit) = op_labels.get(plan.next)
        {
            let miss = a.label();
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, plan.array, miss);
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, plan.result, miss);
            emit_split_first(a, &plan, miss);
            if plan.array != plan.result {
                emit_store_undef(a, abi, MJ_SLOTS, plan.array);
            }
            a.b(hit);
            a.bind(miss);
        }

        if ops[ip].code == Opcode::New
            && let Some((plan, dst, next)) =
                property_list_initializer(oa, scope_id, ip, jump_targets)
        {
            // No argument can call PHP. Guard the whole expression before
            // NEW, retaining the original instructions for every side exit.
            let miss = a.label();
            a.cbz(MJ_THIS, miss);
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, miss);
            for op in &ops[ip + 1..next - 2] {
                if let Operand::Tmp(t) = op.result
                    && op.code != Opcode::AddArrayElement
                {
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, t, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                    a.b_cond(Cond::Ne, miss);
                }
            }
            a.mov(ARG0, MJ_VM);
            a.mov(ARG1, MJ_THIS);
            a.mov_imm64(ARG2, pinned_tables.pin(plan) as u64);
            a.slot_addr(ARG3, MJ_SLOTS, dst);
            a.call_abs(CALL_TMP, jit_new_property_list as *const () as usize);
            a.cbz(RET0, miss);
            let exit = make_dtor_exit(a, slow_sites, next);
            a.cmp_imm(RET0, 2);
            a.b_cond(Cond::Eq, exit);
            a.b(op_labels[next]);
            a.bind(miss);
        }

        // Keep the ordinary call and assignment lowerings as guard exits.
        // A setter only commits after checking both parameter and storage.
        if let Some(store) = Setter::analyze(oa, ip, scope_id, jump_targets, mode.is_frameless())
            && let Some(&done) = op_labels.get(store.next)
        {
            let miss = a.label();
            if let Some(dst) = store.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, miss);
            }
            if let Some(cv) = store.receiver {
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
                a.b_cond(Cond::Ne, miss);
                a.ldr_slot_payload(ARG1, MJ_SLOTS, cv, MJ_SCR3);
                a.add_imm(ARG1, ARG1, abi.zobj_rc_delta as u16);
            } else {
                a.cbz(MJ_THIS, miss);
                a.mov(ARG1, MJ_THIS);
            }
            a.mov(ARG0, MJ_VM);
            emit_operand_ptr(a, store.value, ARG2);
            a.mov_imm64(ARG3, pinned_tables.pin(store.plan) as u64);
            a.call_abs(
                CALL_TMP,
                crate::jit::setter::jit_store as *const () as usize,
            );
            a.cbz(RET0, miss);
            // The property now owns a copy, so releasing the argument cannot
            // run a destructor. The receiver remains live in its original CV.
            if let Operand::Tmp(tmp) = store.value {
                emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, tmp, lbl_stub_drop);
                emit_store_undef(a, abi, MJ_SLOTS, tmp);
            }
            if let Some(dst) = store.result {
                if !store.fluent {
                    a.slot_addr(MJ_SCR3, MJ_SLOTS, dst);
                    a.store_constant_pair(MJ_SCR3, 0, abi.raw_null);
                } else if let Some(cv) = store.receiver {
                    emit_clone_slot(a, abi, MJ_SLOTS, cv, lbl_stub_clone);
                    a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                } else {
                    emit_fetch_this_to_slot(a, abi, dst);
                }
            }
            a.b(done);
            a.bind(miss);
        }
    }

    fn defer_argument(&mut self, ip: usize) -> bool {
        let vm = self.vm;
        let oa = self.control.oa;
        let ops = &oa.ops;
        let virtual_user_calls = self.users;
        let jump_targets = self.control.targets;
        if let Some(pending) = self.pending_outer.as_deref_mut()
            && matches!(
                ops[ip].code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            )
            && !virtual_user_calls.contains_key(&ip)
            && let Some((site, dispatch)) =
                deferred_argument(vm, oa, ip, virtual_user_calls, jump_targets)
            && !pending.iter().any(|other| {
                other.resume.start() <= site.resume.end()
                    && site.resume.start() <= other.resume.end()
            })
        {
            let send = *site.resume.end();
            if let Some(inner) = virtual_user_calls.get(&(ip + 1))
                && inner.do_ip + 1 < send
                && let Operand::Tmp(slot) = ops[inner.do_ip].result
            {
                self.deferred_test = Some((inner.do_ip + 1, slot));
            }
            match dispatch {
                DeferredDispatch::Assertion => self.deferred_assert = Some(send),
                DeferredDispatch::Fast(builtin) => {
                    self.builtins.insert(
                        send,
                        VirtualBuiltinCall {
                            init_ip: send,
                            do_ip: send + 1,
                            dispatch: BuiltinDispatch::Fast(builtin),
                            args: vec![VirtualArg::Op(ops[send].op1)],
                            preg_matches_cv: None,
                            byte_table: None,
                            produced_tmps: vec![],
                            inter_ops: vec![],
                            nested_user_call: None,
                        },
                    );
                }
            }
            pending.push(site);
            return true;
        }

        false
    }

    fn property_cursor(
        &self,
        a: &mut Assembler,
        ip: usize,
        slow_sites: &mut Vec<SlowSite>,
    ) -> Option<usize> {
        let vm = self.vm;
        let abi = ZvalAbi::get();
        let scope_id = self.scope_id;
        let expected_this_ce = self.expected_this_ce;
        let ScalarOps {
            oa,
            targets: jump_targets,
            drop_slot: lbl_stub_drop,
            ..
        } = *self.control;
        let ops = &oa.ops;
        let literals = &oa.literals;
        // Array cursor calls on a writable property.
        if ip + 4 < ops.len()
            && matches!(
                ops[ip].code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            )
            && ops[ip + 1].code == Opcode::PathBegin
            && ops[ip + 1].ext == path_base::THIS
            && ops[ip + 1].op1.is_unused()
            && ops[ip + 2].code == Opcode::PathObj
            && ops[ip + 3].code == Opcode::SendVarEx
            && ops[ip + 3].op1 == Operand::Path
            && ops[ip + 3].op2.is_unused()
            && ops[ip + 4].code == Opcode::DoFcall
            && matches!(ops[ip + 4].result, Operand::Tmp(_) | Operand::Unused)
            && !jump_targets[ip + 1]
            && !jump_targets[ip + 2]
            && !jump_targets[ip + 3]
            && !jump_targets[ip + 4]
            && let Some(func) = oa.cached_function(ip).or_else(|| {
                if ops[ip].code == Opcode::InitFcallByName
                    && let Operand::Const(ci) = ops[ip].op2
                    && let Some(Zval::Str(name)) = literals.get(ci as usize)
                {
                    let b = name.as_bytes();
                    let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                    vm.functions
                        .get(trimmed.to_ascii_lowercase().as_slice())
                        .cloned()
                } else {
                    None
                }
            })
            && matches!(func.body, super::FuncBody::Builtin(_))
            && let Some(is_array_pop) = if func.name.as_bytes().eq_ignore_ascii_case(b"end") {
                Some(false)
            } else if func.name.as_bytes().eq_ignore_ascii_case(b"array_pop") {
                Some(true)
            } else {
                None
            }
            && vm.bundled_function_semantics(&func)
            && let Some((prop_slot, rhs_tag_mask, _)) = resolve_this_prop_write(
                vm,
                oa,
                abi,
                scope_id,
                expected_this_ce,
                ops[ip + 2].jmp,
                ops[ip + 2].op2,
                literals,
                false,
            )
            && (rhs_tag_mask & (1u32 << abi.tag_arr)) != 0
        {
            let do_op = &ops[ip + 4];
            let result_unused =
                do_op.result.is_unused() || do_op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
            let slow = make_slow(a, slow_sites, ip, ip + 5);
            let helper = if is_array_pop {
                jit_array_tail::<true> as *const () as usize
            } else {
                jit_array_tail::<false> as *const () as usize
            };
            a.cbz(MJ_THIS_PROPS, slow);
            emit_guard_obj_slot_writable(a, abi, MJ_THIS, prop_slot, slow);
            if !result_unused && let Operand::Tmp(dst) = do_op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                a.slot_addr(ARG0, MJ_THIS_PROPS, prop_slot as u32);
                a.slot_addr(ARG1, MJ_SLOTS, dst);
                a.call_abs(CALL_TMP, helper);
                a.cbz(RET0, slow);
                let exit = make_dtor_exit(a, slow_sites, ip + 5);
                a.cmp_imm(RET0, 2);
                a.b_cond(Cond::Eq, exit);
            } else {
                a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
                a.slot_addr(ARG0, MJ_THIS_PROPS, prop_slot as u32);
                a.add_imm(ARG1, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(CALL_TMP, helper);
                a.cbz(RET0, slow);
                a.str(RET0, SP, OFF_ARGV);
                a.load_scratch(ARG0, ARG1);
                let lbl_done = a.label();
                let exit = make_dtor_exit(a, slow_sites, ip + 5);
                a.uxtb(MJ_SCR0, ARG0);
                a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
                a.bl(lbl_stub_drop);
                // A discarded pop can release the last owner. Handle a
                // queued destructor before executing the next instruction.
                a.cbnz(RET0, exit);
                a.bind(lbl_done);
                a.ldr(MJ_SCR0, SP, OFF_ARGV);
                a.cmp_imm(MJ_SCR0, 2);
                a.b_cond(Cond::Eq, exit);
            }
            return Some(ip + 5);
        }

        None
    }

    fn assertion(
        &self,
        a: &mut Assembler,
        ip: usize,
        slow_sites: &mut Vec<SlowSite>,
        pinned_tables: &mut PinnedTables,
    ) -> Option<usize> {
        let vm = self.vm;
        let abi = ZvalAbi::get();
        let ScalarOps {
            oa,
            targets: jump_targets,
            ..
        } = *self.control;
        let ops = &oa.ops;
        // The compiler appends a description to single-argument assertions.
        let send = if self.deferred_assert == Some(ip) {
            ip
        } else {
            ip + 1
        };
        if send + 2 < ops.len()
            && assertion_sends(ops, send, jump_targets)
            && (send == ip
                || (matches!(
                    ops[ip].code,
                    Opcode::InitFcallByName | Opcode::InitNsFcallByName
                ) && assertion_target(vm, oa, ip).is_some()))
        {
            let do_op = &ops[send + 2];
            let result_unused =
                do_op.result.is_unused() || do_op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
            let slow = make_slow(a, slow_sites, ip, send + 3);
            let cond_slot = match ops[send].op1 {
                Operand::Cv(s) | Operand::Tmp(s) => s,
                _ => unreachable!(),
            };
            if !result_unused
                && let Operand::Tmp(dst) = do_op.result
                && ops[send].op1 != do_op.result
            {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cond_slot, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_bool as u16);
            a.b_cond(Cond::Ne, slow);
            a.slot_addr(MJ_SCR1, MJ_SLOTS, cond_slot);
            a.ldrb(MJ_SCR2, MJ_SCR1, abi.bool_byte_offset);
            a.cbz_w(MJ_SCR2, slow);
            if matches!(ops[send].op1, Operand::Tmp(_)) {
                emit_store_undef(a, abi, MJ_SLOTS, cond_slot);
            }
            if !result_unused && let Operand::Tmp(dst) = do_op.result {
                emit_store_bool_const(a, abi, MJ_SLOTS, dst, true);
            }
            return Some(send + 3);
        }

        if let Some(test) = assertions::Test::analyze(vm, oa, ip, jump_targets) {
            let next = ip + 5;
            let slow = make_slow(a, slow_sites, ip, next);
            test.emit(a, abi, oa, ip, slow, pinned_tables);
            return Some(next);
        }

        None
    }

    fn framed(
        &self,
        a: &mut Assembler,
        ip: usize,
        pinned_tables: &mut PinnedTables,
    ) -> Option<usize> {
        let vm = self.vm;
        let ScalarOps {
            oa,
            targets: jump_targets,
            labels: op_labels,
            dispatch: lbl_dispatch_ip,
            exit_interp: lbl_exit_interp,
            exit_frame_done: lbl_exit_frame_done,
            ..
        } = *self.control;
        let ops = &oa.ops;
        if let Some(site) = closure_send(vm, oa, ip, jump_targets) {
            let next = site
                .invoke
                .as_ref()
                .map_or(site.declaration + 2 + site.captures.len(), |(ip, _)| ip + 1);
            a.mov(ARG0, MJ_VM);
            load_fi_or_depth(a, ARG1);
            a.mov_imm64(ARG2, pinned_tables.pin(site) as u64);
            a.call_abs(CALL_TMP, abi::jit_send_closure as *const () as usize);
            emit_framed_result(
                a,
                next,
                op_labels,
                lbl_dispatch_ip,
                lbl_exit_interp,
                lbl_exit_frame_done,
            );
            return Some(next);
        }

        if let Some((start, next)) = positional_run(ops, ip, jump_targets) {
            a.mov(ARG0, MJ_VM);
            load_fi_or_depth(a, ARG1);
            a.mov_imm64(ARG2, ip as u64);
            a.mov_imm64(ARG3, next as u64);
            let call = &ops[next - 1];
            a.mov_imm64(
                ARG4,
                if call.code == Opcode::DoFcall {
                    std::ptr::from_ref(call) as u64
                } else {
                    0
                },
            );
            a.mov_imm64(super::ARG5, 0);
            let helper = if start == ip {
                abi::jit_positional_run::<false, false, false> as *const ()
            } else {
                abi::jit_positional_run::<true, false, false> as *const ()
            };
            a.call_abs(CALL_TMP, helper as usize);
            emit_framed_result(
                a,
                next,
                op_labels,
                lbl_dispatch_ip,
                lbl_exit_interp,
                lbl_exit_frame_done,
            );
            return Some(next);
        }

        None
    }
}
