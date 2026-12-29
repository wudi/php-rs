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
use super::{Op, OpArray};
use crate::jit::abi::{self, SlowOpResult, can_fuse_opcodes, finish_committed_op, resume_slow_op};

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

        if self.defer_argument(ip) || self.defer_expression(a, ip, slow_sites).is_some() {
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
        let tail = self.expression_tail(ip);
        if let Some((init, end, abi::PendingReceiver::Constructor(dst))) = tail {
            return super::constructors::emit_initializer_tail(
                a,
                oa,
                init,
                ip,
                end,
                dst,
                slow_sites,
                pinned_tables,
            );
        }
        let deferred = tail.and_then(|(_, end, _)| self.static_tail(ip, end, pinned_tables));
        if let Some(ucall) = virtual_user_calls.get(&ip).or(deferred.as_ref()) {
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

    /// A named static call or a newly allocated receiver can be recovered
    /// from immutable metadata and the NEW result. Never postpone a CV
    /// snapshot across a later expression.
    fn defer_expression(
        &mut self,
        a: &mut Assembler,
        ip: usize,
        slow_sites: &mut Vec<SlowSite>,
    ) -> Option<()> {
        let oa = self.control.oa;
        let ops = &oa.ops;
        let init = &ops[ip];
        if !matches!(init.code, Opcode::InitStaticMethodCall | Opcode::New)
            || !matches!(init.op1, Operand::Const(_))
            || init.jmp == 0
            || (init.code == Opcode::InitStaticMethodCall
                && init.ext & crate::opcode::PARENT_HOOK != 0)
            || self.users.contains_key(&ip)
        {
            return None;
        }
        let pending = self.pending_outer.as_deref_mut()?;
        let start = ip + 1;
        let mut send = start;
        while send < start + 32 {
            let op = ops.get(send)?;
            if matches!(op.code, Opcode::SendVal | Opcode::SendVarEx) {
                break;
            }
            if let Some(inner) = self.users.get(&send) {
                if inner.nested_user_call.is_some() {
                    return None;
                }
                send = inner.do_ip + 1;
            } else if let Some(inner) = self.builtins.get(&send) {
                if inner.nested_user_call.is_some() {
                    return None;
                }
                send = inner.do_ip + 1;
            } else if matches!(
                op.code,
                Opcode::InitArray
                    | Opcode::AddArrayElement
                    | Opcode::FetchClassConstant
                    | Opcode::FetchObjR
                    | Opcode::FetchDimR
                    | Opcode::Concat
                    | Opcode::Add
                    | Opcode::Sub
                    | Opcode::Mul
            ) {
                send += 1;
            } else {
                return None;
            }
        }
        if send == start
            || !matches!(ops.get(send)?.code, Opcode::SendVal | Opcode::SendVarEx)
            || !matches!(ops[send].op1, Operand::Tmp(_))
            || pending
                .iter()
                .any(|p| *p.resume.start() <= send && start <= *p.resume.end())
        {
            return None;
        }
        let end = expression_send_end(ops, send)?;
        if self.control.targets[start..=end].contains(&true) {
            return None;
        }
        if init.code == Opcode::New {
            let site =
                super::constructors::begin_initializer(a, self.vm, oa, ip, send, end, slow_sites)?;
            pending.push(site);
            return Some(());
        }
        let (id, index) = oa.static_method_cache.get_named(init.jmp)?;
        let func = crate::class::query_class_by_id(id, |ce| {
            ce.methods.get_index(index).map(|(_, f)| f.clone())
        })??;
        let body = func.op_array()?;
        let n = end - send;
        if !func.is_static()
            || func.scope != Some(id)
            || func.hook.is_some()
            || func.is_variadic()
            || n < func.required as usize
            || n > func.num_params()
            || func.num_params() > body.num_slots as usize
            || !func.accepts_positional_values(n)
            || !super::is_frameless_eligible(&func, body)
        {
            return None;
        }
        body.jit().compile_frameless_for_class(
            self.vm,
            &func,
            body,
            Some(crate::class::class_by_id(id)),
            None,
        );
        pending.push(abi::PendingOuter {
            resume: start..=send,
            func,
            receiver: abi::PendingReceiver::None,
            literals: Box::default(),
        });
        Some(())
    }

    fn expression_tail(&self, ip: usize) -> Option<(usize, usize, abi::PendingReceiver)> {
        let ops = &self.control.oa.ops;
        if !matches!(ops[ip].code, Opcode::SendVal | Opcode::SendVarEx) {
            return None;
        }
        let site = self.pending_outer.as_ref()?.last()?;
        let init = site.resume.start().checked_sub(1)?;
        if *site.resume.end() != ip
            || *site.resume.start() >= ip
            || self.users.contains_key(&init)
            || !site.literals.is_empty()
            || !matches!(
                (ops[init].code, site.receiver),
                (Opcode::InitStaticMethodCall, abi::PendingReceiver::None)
                    | (Opcode::New, abi::PendingReceiver::Constructor(_))
            )
        {
            return None;
        }
        Some((init, expression_send_end(ops, ip)?, site.receiver))
    }

    fn static_tail(
        &self,
        ip: usize,
        end: usize,
        tables: &mut PinnedTables,
    ) -> Option<VirtualUserCall> {
        let ops = &self.control.oa.ops;
        let func = &self.pending_outer.as_ref()?.last()?.func;
        let body = func.op_array()?;
        let packet = self.control.mode.has_frame_packet();
        Some(VirtualUserCall {
            init_ip: ip,
            do_ip: end,
            receiver: super::UserCallReceiver::None,
            relative_scope: None,
            arms: vec![super::UserCallArm {
                ce_id: None,
                entry_slot_ptr: body.jit().frameless_entry_ptr() as usize,
                callee_num_slots: body.num_slots,
                callee_num_params: func.num_params() as u32,
                func_ptr: if packet {
                    tables.pin(func.clone()) as usize
                } else {
                    0
                },
                oa_ptr: if packet {
                    tables.pin(body.clone()) as usize
                } else {
                    0
                },
            }],
            args: ops[ip..end]
                .iter()
                .map(|op| VirtualArg::Op(op.op1))
                .collect(),
            produced_tmps: Vec::new(),
            inter_ops: Vec::new(),
            array_predicate: None,
            property_query: None,
            builtin_leaf: None,
            megamorphic_method: None,
            nested_user_call: None,
        })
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
            a.call_abs(
                CALL_TMP,
                abi::jit_frame_op::<{ abi::CLOSURE_SEND }> as *const () as usize,
            );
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

        // NEW and relative static calls can have a non-adjacent argument
        // expression. Publish only INIT and let the usual native lowering
        // handle each producer, including nested calls and array literals.
        let init = &ops[ip];
        if init.class_call_span() == 0 {
            let handler = match init.code {
                Opcode::New if matches!(init.op1, Operand::Const(_)) => {
                    Some(super::constructors::jit_new_pending as *const ())
                }
                Opcode::InitStaticMethodCall
                    if init.jmp != 0
                        && init.op1.is_unused()
                        && init.ext & crate::opcode::PARENT_HOOK == 0 =>
                {
                    Some(abi::jit_frame_op::<{ abi::PENDING_INIT }> as *const ())
                }
                _ => None,
            };
            if let Some(handler) = handler {
                super::emit_framed_handler(
                    a,
                    handler as usize,
                    ip,
                    ip + 1,
                    op_labels,
                    lbl_dispatch_ip,
                    lbl_exit_interp,
                    lbl_exit_frame_done,
                );
                return Some(ip + 1);
            }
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

/// Only the first argument may consume a temporary. Every later argument
/// is read at its original SEND, after the producer has completed.
fn expression_send_end(ops: &[Op], start: usize) -> Option<usize> {
    use crate::compile::expr::{SEND_ARGS, SEND_FROM_CALL, SEND_VAL_EX};
    for (i, op) in ops
        .get(start..)?
        .iter()
        .take(crate::opcode::MAX_ADJACENT_ARGS as usize + 1)
        .enumerate()
    {
        if op.code == Opcode::DoFcall {
            return (i != 0 && matches!(op.result, Operand::Tmp(_) | Operand::Unused))
                .then_some(start + i);
        }
        if !matches!(
            op.code,
            Opcode::SendVal | Opcode::SendVarEx | Opcode::SendVar
        ) || !op.op2.is_unused()
            || op.ext & !(SEND_ARGS | SEND_FROM_CALL | SEND_VAL_EX) != 0
            || op.ext & SEND_ARGS != i as u32 + 1
            || (i != 0 && !matches!(op.op1, Operand::Cv(_) | Operand::Const(_)))
        {
            return None;
        }
    }
    None
}

/// Non-adjacent calls can start with an argument expression instead of
/// a SEND. Resolve the target before moving a temporary receiver.
#[inline(always)]
fn cached_pending_call(
    frame: &mut crate::vm::Frame,
    ip: usize,
) -> Option<impl FnOnce() -> crate::vm::Call + use<>> {
    use crate::opcode::{METHOD_NAME_LOWERCASE, Opcode};
    use crate::vm::Call;

    let oa = frame.func.op_array()?;
    let op = &oa.ops[ip];
    let (func, called_scope, this, implicit_this) = match op.code {
        Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
            (oa.cached_function(ip)?, None, None, false)
        }
        Opcode::InitStaticMethodCall => {
            let (id, _, func) = frame.cached_static_method(op)?;
            (func.to_func_ref(), Some(id), None, false)
        }
        Opcode::InitMethodCall => {
            let receiver = match op.op1 {
                Operand::Unused => frame.this.as_ref()?,
                Operand::Cv(i) | Operand::Tmp(i) => match &frame.slots[i as usize] {
                    Zval::Obj(o) => o,
                    _ => return None,
                },
                _ => return None,
            };
            let ce = receiver.ce();
            if ce.has_internal_handlers {
                return None;
            }
            let index = oa.method_cache.get_scoped(
                op.ext & !METHOD_NAME_LOWERCASE,
                ce.id,
                frame.scope(),
            )?;
            let func = ce.methods.get_index(index)?.1.clone();
            let called_scope = ce.id;
            // Transfer a temporary only after the last possible miss.
            let this = if let Operand::Tmp(i) = op.op1 {
                let Zval::Obj(o) = std::mem::take(&mut frame.slots[i as usize]) else {
                    unreachable!()
                };
                o
            } else {
                receiver.clone()
            };
            (func, Some(called_scope), Some(this), op.op1.is_unused())
        }
        _ => unreachable!(),
    };
    // Carry only the resolved target across buffer growth. Construct the
    // argument storage and remaining call fields in their final location.
    Some(
        #[inline(always)]
        move || Call {
            called_scope,
            this,
            implicit_this,
            ..Call::new(func)
        },
    )
}

#[inline(always)]
pub(in crate::jit) fn jit_begin_pending(vm: &mut Vm<'_>, fi: usize, ip: usize) -> SlowOpResult {
    if !vm.try_push_resolved_call(fi, ip, |frame| cached_pending_call(frame, ip)) {
        return resume_slow_op(vm, fi, ip);
    }
    if vm.jit_has_pending_events() {
        return finish_committed_op(vm, fi, ip);
    }
    SlowOpResult {
        next_ip: ip + 1,
        status: 0,
    }
}

enum PendingDispatch {
    General,
    User,
    Restored,
    Entered,
}

/// A miss before detaching the call can reuse both borrowed owners.
/// Inline the VM checks so the stack limit is tested in the dispatcher.
#[inline(always)]
fn pending_user_fallback(
    vm: &Vm<'_>,
    fi: usize,
    op: &Op,
    call: &crate::vm::Call,
    oa: &crate::opcode::OpArrayRef,
) -> PendingDispatch {
    if vm.can_enter_pending_user(fi, op, call, oa) {
        PendingDispatch::User
    } else {
        PendingDispatch::General
    }
}

/// A positional SEND can reserve the callee's complete local area. If its
/// framed entry is already published, transfer those owners straight into
/// the child frame. Never retain a borrow of the call buffer across entry.
#[inline]
fn enter_prepared_method(vm: &mut Vm<'_>, fi: usize, op: &Op) -> PendingDispatch {
    use crate::func::acc;
    let Some(call) = vm.frames[fi].calls.last() else {
        return PendingDispatch::General;
    };
    let Some(oa) = call.positional_user_body() else {
        return PendingDispatch::General;
    };
    let jit = oa.jit();
    let native = jit.frameless_entry.get() != 0;
    if (!native && jit.method_entry.get() == 0)
        || (!call.is_ctor && !matches!(jit.func_state.get(), crate::jit::FuncState::Unsupported))
        || call.closure.is_some()
        || call.dynamic
        || call.func.flags & acc::RETURN_REFERENCE != 0
        || oa.is_generator
        || !call.args.is_on_stack()
        || call.args.capacity() != oa.num_slots as usize
        || call.args.len() > call.func.num_params()
        || vm.frames.len() == vm.frames.capacity()
        || vm.depth >= 24
        // Both entry paths must still be executing the caller.
        || vm.frames.len() != fi + 1
        || !vm.jit_frame_context_available()
        || !pending_context_allowed(vm)
    {
        return pending_user_fallback(vm, fi, op, call, oa);
    }
    let unused = op.result.is_unused() || op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
    if call.is_ctor && op.result.is_unused() && vm.init_prepared_constructor(fi, call, oa) {
        // Retire the CVs before the receiver, exactly as on a VM return.
        let call = vm.frames[fi].calls.pop().unwrap();
        drop(call.args);
        drop(call.this);
        return PendingDispatch::Entered;
    }
    let can_omit = native
        && if call.is_ctor {
            op.result.is_unused()
                && call
                    .this
                    .as_ref()
                    .is_some_and(|o| o.ce().magic.dtor.is_none())
        } else {
            unused
                || matches!(op.result, Operand::Tmp(i) if vm.frames[fi].slots[i as usize].is_undef())
        };
    // Resolve before detaching the call. A scope miss or refresh must leave
    // the reservation in place. Frameless entry can change the publication.
    let entry = if can_omit {
        None
    } else {
        let Some(entry) = jit.fast_method_entry(call.func.scope) else {
            return pending_user_fallback(vm, fi, op, call, oa);
        };
        Some(entry)
    };
    enter_reserved_method(vm, fi, op, entry, unused)
}

/// Only a reserved user frame needs space for the detached Call and
/// frameless return packet. Builtins finish on the dispatcher's stack.
#[inline(never)]
fn enter_reserved_method(
    vm: &mut Vm<'_>,
    fi: usize,
    op: &Op,
    entry: Option<super::MethodEntryFn>,
    unused: bool,
) -> PendingDispatch {
    use crate::vm::fflags;
    let mut call = vm.frames[fi].calls.pop().unwrap();
    let oa = call.func.op_array().unwrap();
    let scope = call.func.scope;
    let entry = if let Some(entry) = entry {
        entry
    } else {
        // Borrow the code through the detached function owner. As in
        // try_call_pending, materialization must recover the called scope
        // from the receiver or declaration and see only defined values.
        let scope_matches = match (&call.this, call.called_scope) {
            (Some(obj), Some(ce)) => obj.ce().id == ce,
            (None, None) => scope.is_none(),
            (None, Some(ce)) => call.func.is_static() && scope == Some(ce),
            _ => false,
        };
        if scope_matches
            && !call
                .args
                .iter()
                .any(|v| matches!(v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)))
        {
            let nargs = call.args.len();
            let outcome = oa.jit().try_call_reserved(
                vm,
                &call.func,
                oa,
                scope,
                &mut call.this,
                call.implicit_this,
                call.is_ctor,
                &mut call.args,
                nargs,
            );
            #[cfg(test)]
            if !matches!(outcome, crate::jit::FramelessCallOutcome::Skipped(())) {
                crate::jit::TEST_PENDING_ENTRIES.set(crate::jit::TEST_PENDING_ENTRIES.get() + 1);
            }
            match outcome {
                crate::jit::FramelessCallOutcome::Skipped(()) => {}
                crate::jit::FramelessCallOutcome::Unwound => return PendingDispatch::Entered,
                crate::jit::FramelessCallOutcome::Returned(value) => {
                    #[cfg(test)]
                    if call.is_ctor {
                        crate::jit::TEST_RESERVED_CTORS
                            .set(crate::jit::TEST_RESERVED_CTORS.get() + 1);
                    }
                    drop(call);
                    if unused {
                        drop(value);
                        if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                            vm.run_dtors_safe();
                        }
                    } else {
                        vm.set(fi, op.result, value);
                    }
                    return PendingDispatch::Entered;
                }
            }
        }
        // A frameless call can reenter PHP. Recheck the published framed
        // entry only if it declines the call.
        let Some(entry) = oa.jit().fast_method_entry(call.func.scope) else {
            vm.frames[fi].calls.push(call);
            return PendingDispatch::Restored;
        };
        entry
    };
    let count = call.args.len() as u32;
    let start = call.func.prepared_entry(count, &call.args);
    call.args.resize_undef(oa.num_slots as usize);
    // The pending owner survives native entry, including early retirement.
    let func = &call.func;
    vm.frames.push_with(
        #[inline(always)]
        move || {
            let mut child = crate::vm::Frame::new_borrowed(func, call.args, scope);
            child.ip = start;
            child.num_args = count;
            child.this = call.this;
            child.set_called_scope(call.called_scope.or(child.scope()));
            child.ret_op = op.result;
            child.call_line = op.line;
            if call.implicit_this {
                child.flags |= fflags::BORROWED_THIS;
            }
            if call.is_ctor {
                child.flags |= fflags::CTOR;
            }
            if op.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                child.flags |= fflags::RESULT_UNUSED;
            }
            child
        },
    );
    #[cfg(test)]
    crate::jit::TEST_PREPARED_METHODS.set(crate::jit::TEST_PREPARED_METHODS.get() + 1);
    run_pending_entry(vm, fi + 1, oa, entry, start);
    // A side exit can leave a child on the interpreter stack after the
    // pending owner goes away, even for a synthesized call target.
    if let Some(child) = vm.frames.get_mut(fi + 1) {
        child.ensure_owned_func();
    }
    PendingDispatch::Entered
}

/// Check local events and asynchronous delivery together, whether the
/// reservation is still pending or the VM just installed the child.
#[inline]
fn pending_context_allowed(vm: &Vm<'_>) -> bool {
    #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
    if !vm.can_skip_dispatch_for_coverage() {
        return false;
    }
    vm.jit_materialization_depth < crate::jit::MAX_MATERIALIZATION_DEPTH
        && can_fuse_opcodes(vm)
        && vm.const_expr_loc.is_none()
}

/// Enter a child installed by the VM after general argument preparation.
#[inline]
fn run_pending_frame(vm: &mut Vm<'_>, fi: usize) {
    if !pending_context_allowed(vm) {
        return;
    }
    let frame = &vm.frames[fi];
    let Some(oa) = frame.oa() else { return };
    if oa.is_generator || frame.func.returns_ref() || frame.flags & crate::vm::fflags::CTOR != 0 {
        return;
    }
    let Some(entry) = oa.jit().fast_method_entry(frame.scope()) else {
        return;
    };
    // Keep the code alive across reentry and match the execution depth
    // seen by nested calls, including destructors run during frame teardown.
    let start = frame.ip;
    vm.with_jit_body(fi, |vm, oa| run_pending_entry(vm, fi, oa, entry, start));
}

fn run_pending_entry(
    vm: &mut Vm<'_>,
    fi: usize,
    oa: &crate::opcode::OpArrayRef,
    entry: super::MethodEntryFn,
    start: u32,
) {
    let mut countdown = crate::timer::POLL_INTERVAL;
    vm.depth += 1;
    match oa
        .jit()
        .run_compiled_method(vm, fi, entry, start as usize, &mut countdown)
    {
        Some(crate::jit::MethodRunOutcome::Returned(output)) => {
            #[cfg(test)]
            crate::jit::TEST_PENDING_FRAMES.set(crate::jit::TEST_PENDING_FRAMES.get() + 1);
            finish_pending_return(vm, fi, oa, output);
        }
        Some(crate::jit::MethodRunOutcome::ResumeAt(ip)) if vm.frames.len() > fi => {
            vm.frames[fi].ip = ip as u32;
        }
        _ => {}
    }
    vm.depth -= 1;
}

#[inline]
fn finish_pending_return(vm: &mut Vm<'_>, fi: usize, oa: &OpArray, output: super::FramedReturn) {
    let frame = &vm.frames[fi];
    let used = (oa.num_slots - output.untouched) as usize;
    if frame.flags & crate::vm::fflags::CTOR != 0 {
        // NEW already holds the result and owns failed-construction cleanup.
        drop(output.value);
        vm.retire_compiled_frame(fi, used);
    } else if let Operand::Tmp(dst) = frame.ret_op {
        // A pending DO_FCALL returns to the preceding frame. Retire
        // only the live prefix, then publish the result before dtors.
        debug_assert_eq!(frame.flags & crate::vm::fflags::NESTED, 0);
        vm.retire_compiled_frame(fi, used);
        vm.frames[fi - 1].slots[dst as usize] = output.value;
    } else {
        // An unused return may run a destructor with the callee visible.
        vm.leave_frame(fi, output.value);
        return;
    }
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
}

/// Execute a pending call without constructing a dispatch cursor.
/// Returns `0` (continue JIT at `ip + 1`), `1` (exit to interpreter at `frame.ip`),
/// or `2` (frame unwound / depth limit / child left on stack).
#[inline]
pub(in crate::jit) fn jit_do_fcall_framed(vm: &mut Vm<'_>, fi: usize, ip: usize, op: &Op) -> usize {
    dispatch_framed_call(vm, fi, ip, op, false)
}

/// A fused SEND can identify a builtin while validating the pending
/// argument list. No callback intervenes before DO_FCALL on a hit.
#[inline]
pub(super) fn dispatch_framed_call(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
    op: &Op,
    known_builtin: bool,
) -> usize {
    let depth = fi + 1;
    if vm.frames.len() != depth {
        return 2;
    }
    debug_assert_eq!(op.code, crate::opcode::Opcode::DoFcall);
    vm.frames[fi].ip = ip as u32 + 1;
    let entered_user = vm.dispatch_jit_call(fi, op, known_builtin);
    if vm.frames.len() == depth {
        return usize::from(vm.jit_has_pending_events());
    }
    finish_pending_child(vm, depth, entered_user)
}

impl crate::vm::Frame {
    /// Use the same borrowed-function flag as generated frame entry. If
    /// layout detection failed, keep an independent owner across dispatch.
    #[inline(always)]
    pub(crate) fn jit_borrows_declaration(&self) -> bool {
        self.closure.is_none()
            && ZvalAbi::get()
                .frame
                .as_ref()
                .is_some_and(|layout| self.flags & layout.borrowed != 0)
    }
}

impl Vm<'_> {
    /// Both a fused VM tail and a native SEND run with DO_FCALL published.
    /// Return whether the VM installed a user frame for the caller to run.
    #[inline]
    pub(crate) fn dispatch_jit_call(&mut self, fi: usize, op: &Op, known_builtin: bool) -> bool {
        // Classify the pending target once. Only a user body that declined
        // prepared entry needs the VM's positional-call fast path.
        let dispatch = if known_builtin {
            PendingDispatch::General
        } else {
            enter_prepared_method(self, fi, op)
        };
        match dispatch {
            PendingDispatch::Entered => false,
            PendingDispatch::User => {
                self.enter_pending_user(fi, op);
                true
            }
            PendingDispatch::Restored if self.try_fast_do_fcall_user(fi, op) => true,
            _ => {
                self.op_do_fcall(fi, op);
                false
            }
        }
    }
}

/// Keep child entry and interpreter resumption off the stack of calls
/// that finish synchronously, including callback-backed builtins.
#[inline(never)]
pub(super) fn finish_pending_child(vm: &mut Vm<'_>, depth: usize, entered_user: bool) -> usize {
    if vm.frames.len() < depth || vm.depth >= 24 {
        return 2;
    }
    if entered_user && vm.frames.len() == depth + 1 {
        run_pending_frame(vm, depth);
    }
    if vm.frames.len() > depth {
        vm.execute(depth);
    }
    if vm.frames.len() != depth {
        return 2;
    }
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
        if vm.frames.len() != depth {
            return 2;
        }
    }
    usize::from(vm.jit_has_pending_events())
}

#[test]
fn pending_user_fallback_checks_shape_and_live_events_before_consuming_arguments() {
    use crate::object::ZObj;
    use crate::vm::{Call, Frame};

    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    assert!(vm.repl_start());
    vm.repl_eval(b"function identity($x) { return $x; }");
    let mut caller = Frame::new(vm.find_function(b"strlen").unwrap(), None);
    caller.slots.push(Zval::Undef);
    let mut call = Call::new(vm.find_function(b"identity").unwrap());
    call.args.push(Zval::Long(42));
    call.has_named = true;
    caller.calls.push(call);
    let fi = vm.frames.len();
    vm.frames.push(caller);
    let op = Op::new(
        Opcode::DoFcall,
        Operand::Unused,
        Operand::Unused,
        Operand::Tmp(0),
        1,
    );
    assert!(matches!(
        enter_prepared_method(&mut vm, fi, &op),
        PendingDispatch::General
    ));
    vm.frames[fi].calls.last_mut().unwrap().has_named = false;
    vm.exception = Some(ZObj::from_defaults(&vm.find_class(b"Exception").unwrap()));
    assert!(matches!(
        enter_prepared_method(&mut vm, fi, &op),
        PendingDispatch::General
    ));
    vm.exception = None;
    assert!(matches!(
        enter_prepared_method(&mut vm, fi, &op),
        PendingDispatch::User
    ));
    assert_eq!(dispatch_framed_call(&mut vm, fi, 4, &op, false), 0);
    assert_eq!(vm.frames[fi].ip, 5);
    assert!(vm.frames[fi].calls.is_empty());
    assert!(matches!(vm.frames[fi].slots[0], Zval::Long(42)));
}

#[test]
fn static_expression_tail_resumes_after_producers_once() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
            class Target {
                public static function pair(array $values, $suffix) {
                    return $values["a"] . $values["b"] . $suffix;
                }
            }
            function pairWith($v, $s) {
                return Target::pair(["a" => $v, "b" => $v + 1], $s);
            }
            for ($i = 0; $i < 160; $i++) $result = pairWith($i, "!");
            echo $result, "/";
            $v = 4;
            $alias = &$v;
            echo pairWith($alias, "?"), "/";
            try { pairWith([], "!"); } catch (TypeError $e) { echo "caught"; }
            "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"159160!/45?/caught");
    let f = vm.find_function(b"pairwith").unwrap();
    let state = f.op_array().unwrap().jit().frameless_state.borrow();
    let crate::jit::FramelessState::Compiled(code) = &*state else {
        panic!("expected compiled static caller");
    };
    assert!(!code.meta.pending_outer.is_empty());
}

#[test]
fn relative_static_calls_preserve_forwarding_across_a_computed_argument() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
            class Base {
                protected static function label($v) { return static::class . $v[0]; }
                static function run($x) {
                    static $count = 0;
                    ++$count;
                    return static::label([$x + 1]) . '/' . self::label([$x + 2]);
                }
            }
            class Child extends Base {
                protected static function label($v) { return 'C' . $v[0]; }
            }
            for ($i = 0; $i < 120; ++$i) {
                $a = Base::run($i);
                $b = Child::run($i);
            }
            echo $a, '/', $b;
            "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"Base120/Base121/C120/Child121");
}
