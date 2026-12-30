//! Native user-call lowering, from receiver lookup through argument transfer,
//! framed fallback, parent recovery and result publication.

use super::call_result::{Assignment, guard_output, publish_output};
use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, BLOCKED_OBJ_FLAGS, CALL_TMP, Cond, EmitMode,
    InMask, Label, METHOD_EXIT_FRAME_DONE, METHOD_EXIT_RETURN, MJ_SAVED_SP, MJ_SCR0, MJ_SCR1,
    MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SLOTS, MJ_THIS, MJ_THIS_PROPS, MJ_TIMEOUT, MJ_VM, OFF_ARG_PTRS,
    OFF_ARGV, OFF_CALL_TARGET, OFF_CALLED_SCOPE, OFF_CALLEE_ENTRY, OFF_CALLEE_SLOTS,
    OFF_CALLEE_THIS, OFF_FE_ITERS, OFF_FL_LINK, OFF_FRAME_PLAN, OFF_PREV_CLOSURE, OFF_SAVED_SP,
    OFF_SCRATCH_ZVAL, Op, Operand, OutsideMask, PinnedTables, RET0, RET1, Reg, SP, SlowSite,
    UserCallArm, UserCallReceiver, VM_STACK_ACTIVE_CLOSURE_OFFSET, VirtualArg, VirtualInterOp,
    VirtualUserCall, Vm, Zval, ZvalAbi, array_predicate, emit_called_class,
    emit_drop_slot_already_guarded, emit_guard_plain_value, emit_guard_scalar_slot,
    emit_overwrite_slot_and_drop, emit_read_owned_value, emit_retain_plain, emit_store_undef,
    emit_subtype_check, emit_varg_ptr, emit_virtual_inter_ops, guarded_read,
    is_inline_literal_copyable, jit_new_object, jit_root_receiver, make_dtor_exit, make_slow,
    method_stubs, plain_tag_mask, stack_header,
};
use crate::jit::abi::{
    self, ClosurePic, jit_free_vm_stack_slots_slow, jit_prepare_closure_call_pic,
};
use crate::jit::arch::{MJ_SEND_ENTRY, MJ_SEND_SLOTS, MJ_SEND_THIS};
use crate::kernel::stack::{
    VM_STACK_FRAMELESS_DEPTH_OFFSET, VM_STACK_FRAMELESS_TOP_OFFSET, VM_STACK_HAS_HOLES_OFFSET,
    VM_STACK_SLOTS_OFFSET,
};

/// A late receiver need not materialize its caller just to populate the
/// method cache. The secondary resolver checks visibility and the supplied
/// by-value prefix before we even read the arguments. Do this after nested
/// promotion, which needs a known signature for its committed outer call.
pub(super) fn link_cold_methods(
    oa: &super::OpArray,
    scope: Option<super::ClassId>,
    targets: &[bool],
    cold_sites: &[u32],
    calls: &mut super::HashMap<usize, VirtualUserCall>,
) {
    for &ip in cold_sites {
        let ip = ip as usize;
        let op = &oa.ops[ip];
        let site = op.ext & !super::METHOD_NAME_LOWERCASE;
        if op.code != super::Opcode::InitMethodCall
            || site == 0
            || op.jmp < 2
            || calls.contains_key(&ip)
            || !oa.method_cache.entries_at(site).is_empty()
        {
            continue;
        }
        let receiver = match op.op1 {
            Operand::Cv(i) => UserCallReceiver::Cv(i),
            Operand::Tmp(i) => UserCallReceiver::Tmp(i),
            _ => continue,
        };
        let Some(end) = crate::opcode::adjacent_call_end(&oa.ops, ip) else {
            continue;
        };
        if targets[ip + 1..=end].contains(&true) || end != ip + op.jmp as usize {
            continue;
        }
        let Some(name) = super::dispatch::method_name(oa, op) else {
            continue;
        };
        let args = oa.ops[ip + 1..end]
            .iter()
            .map(|send| VirtualArg::Op(send.op1))
            .collect();
        calls.insert(
            ip,
            VirtualUserCall {
                init_ip: ip,
                do_ip: end,
                receiver,
                relative_scope: None,
                arms: Vec::new(),
                array_predicate: None,
                property_query: None,
                builtin_leaf: None,
                megamorphic_method: Some(super::MethodMiss::Lookup {
                    name,
                    scope,
                    cold_cache: Some((&oa.method_cache, site)),
                }),
                args,
                produced_tmps: Vec::new(),
                inter_ops: Vec::new(),
                nested_user_call: None,
            },
        );
    }
}

/// Reuse only the last producer's proof. Earlier temporaries may already
/// have been consumed, for example by an array argument or nested builtin.
fn plain_send_result(ops: &[VirtualInterOp]) -> Option<u32> {
    use VirtualInterOp::*;
    match ops.last()? {
        StringLength { dst, .. } | ArrayArgument { dst, .. } => Some(*dst),
        ScalarCast { dst_tmp, .. }
        | FetchThis { dst_tmp }
        | IntBinOp { dst_tmp, .. }
        | BoolNot { dst_tmp, .. }
        | CloneThisProp { dst_tmp, .. }
        | Concat { dst_tmp, .. }
        | InitProps { dst_tmp, .. }
        | InitArray { dst_tmp, .. }
        | CoalesceThisProp { dst_tmp, .. } => Some(*dst_tmp),
        Leaf(leaf, dst) if leaf.returns_plain() => Some(*dst),
        _ => None,
    }
}

/// This pass emits guards only. No calls or writes intervene between two
/// uses of a local, or between reads of the same receiver's properties.
fn emit_send_guards(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    args: &[VirtualArg],
    producers: &[VirtualInterOp],
    slow: Label,
) {
    let plain = plain_send_result(producers);
    let mut checked_this = false;
    for (i, &arg) in args.iter().enumerate() {
        match arg {
            VirtualArg::Op(Operand::Tmp(slot)) if Some(slot) == plain => {}
            VirtualArg::Op(Operand::Cv(_)) | VirtualArg::ThisProp(_)
                if args[..i].contains(&arg) => {}
            VirtualArg::Op(op) => emit_guard_plain_value(a, abi, literals, op, slow),
            VirtualArg::ThisProp(slot) => {
                if !checked_this {
                    a.cbz(MJ_THIS_PROPS, slow);
                    a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                    a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                    a.tst_w(MJ_SCR0, MJ_SCR1);
                    a.b_cond(Cond::Ne, slow);
                    checked_this = true;
                }
                a.ldrb_slot(MJ_SCR0, MJ_THIS_PROPS, slot as u32, MJ_SCR3);
                a.branch_tag(MJ_SCR0, plain_tag_mask(abi), MJ_SCR1, OutsideMask(slow));
            }
            VirtualArg::Arithmetic { .. }
            | VirtualArg::Defaulted { .. }
            | VirtualArg::LocalDim { .. }
            | VirtualArg::ThisDim { .. } => unreachable!(),
        }
    }
}

/// A monomorphic target with a successful inner call can enter the
/// normal native send path. No argument has changed ownership yet.
fn emit_nested_entry(
    a: &mut Assembler,
    abi: &ZvalAbi,
    call: &VirtualUserCall,
    miss: Label,
    ready: Label,
) {
    a.mov(ARG0, MJ_VM);
    if let Some(site) = call.cached_site() {
        super::pic::restore_plan(a, site);
    } else {
        let arm = call.arms[0];
        debug_assert_eq!(call.arms.len(), 1);
        debug_assert!(call.args.len() <= arm.callee_num_params as usize);
        a.mov_imm64(ARG1, arm.func_ptr as u64);
    }
    a.mov_imm64(ARG2, 0);
    a.call_abs(
        CALL_TMP,
        abi::jit_frame_info::<{ abi::NESTED_ENTRY }> as *const () as usize,
    );
    a.cbz(RET0, miss);
    a.str(RET0, SP, OFF_CALLEE_ENTRY);
    if let Some(site) = call.cached_site() {
        // The receiver was already restored for the committed fallback.
        super::pic::load_slots(a, site);
        a.b(ready);
        return;
    }
    match call.receiver {
        UserCallReceiver::This | UserCallReceiver::None => {}
        UserCallReceiver::NewObject { dst_tmp, .. } | UserCallReceiver::Cv(dst_tmp) => {
            // The inner call used our outgoing packet. Recover the receiver
            // from its owner after a native return.
            a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, dst_tmp, MJ_SCR3);
            a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
            a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
        }
        _ => unreachable!(),
    }
    a.mov_imm64(MJ_SCR2, call.arms[0].callee_num_slots as u64);
    a.b(ready);
}

pub(super) fn temporary_send_mask(args: &[VirtualArg]) -> u8 {
    let mut mask = 0;
    for (i, arg) in args.iter().enumerate() {
        if matches!(arg, VirtualArg::Op(Operand::Tmp(_))) {
            mask |= 1 << i;
        }
    }
    mask
}

pub(super) fn emit_new(a: &mut Assembler, ce: usize, dst: u32) {
    a.mov_imm64(ARG1, ce as u64);
    allocate_object(a, dst);
}

fn allocate_object(a: &mut Assembler, dst: u32) {
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG2, 0);
    a.slot_addr(ARG3, MJ_SLOTS, dst);
    a.call_abs(CALL_TMP, jit_new_object::<false> as *const () as usize);
}

impl VirtualUserCall {
    fn cached_site(&self) -> Option<*const super::pic::CachedCall> {
        match self.megamorphic_method {
            Some(super::MethodMiss::Cached(site)) => Some(site),
            _ => None,
        }
    }

    fn saves_receiver(&self) -> bool {
        self.cached_site().is_some()
            && self.nested_user_call.is_some()
            && matches!(self.receiver, UserCallReceiver::Cv(_))
    }

    fn allocation(&self) -> Option<u32> {
        match self.receiver {
            UserCallReceiver::NewObject { dst_tmp, .. }
            | UserCallReceiver::CachedNew { dst_tmp } => Some(dst_tmp),
            _ => None,
        }
    }

    fn allocate(&self, a: &mut Assembler, dst: u32) {
        if let UserCallReceiver::NewObject { ce_ptr, .. } = self.receiver {
            emit_new(a, ce_ptr, dst);
        } else {
            super::pic::load_class(a, self.cached_site().unwrap());
            allocate_object(a, dst);
        }
    }
}

fn framed_output(a: &mut Assembler, reg: Reg, destination: Option<u32>) {
    if let Some(slot) = destination {
        a.slot_addr(reg, MJ_SLOTS, slot);
    } else {
        a.add_imm(reg, SP, OFF_SCRATCH_ZVAL as u16);
    }
}

/// Fixed arms and linked receivers use the same outgoing packet. Frameless
/// activations with live iterators never take this edge.
fn emit_framed_call(
    a: &mut Assembler,
    ucall: &VirtualUserCall,
    line: u32,
    destination: Option<u32>,
    stub: usize,
) -> u8 {
    use abi::FramedCallTarget;
    const ARGV: u32 = std::mem::offset_of!(FramedCallTarget, argv) as u32;
    const {
        assert!(OFF_FRAME_PLAN + 8 <= OFF_CALLED_SCOPE);
    }
    let move_mask = temporary_send_mask(&ucall.args);
    for (idx, &arg) in ucall.args.iter().enumerate() {
        emit_varg_ptr(a, arg, MJ_SCR0);
        a.str(MJ_SCR0, SP, OFF_FE_ITERS + ARGV + (idx as u32) * 8);
    }
    let mut flags_bits: u64 = if ucall.nested_user_call.is_some() {
        abi::FRAMED_CALL_MUST_COMPLETE as u64
    } else {
        0
    };
    if ucall.saves_receiver() {
        // Transfer the pending owner into the child, just like a TMP.
        a.add_imm(MJ_SCR0, SP, OFF_FL_LINK as u16);
        flags_bits |= abi::FRAMED_CALL_MOVE_THIS as u64;
    } else if let UserCallReceiver::Tmp(slot) = ucall.receiver {
        a.slot_addr(MJ_SCR0, MJ_SLOTS, slot);
        flags_bits |= abi::FRAMED_CALL_MOVE_THIS as u64;
    } else {
        ucall.receiver.load(a, MJ_SCR0);
        if ucall.allocation().is_some() {
            flags_bits |= abi::FRAMED_CALL_IS_CTOR as u64;
        } else if matches!(ucall.receiver, UserCallReceiver::This) {
            flags_bits |= abi::FRAMED_CALL_IMPLICIT_THIS as u64;
        }
    }
    a.str(
        MJ_SCR0,
        SP,
        OFF_FE_ITERS + std::mem::offset_of!(FramedCallTarget, this_obj) as u32,
    );
    // The saved caller IP is do_ip + 1, so Frame::line() would
    // reload this exact line from the caller's op array.
    a.mov_imm64(MJ_SCR0, line as u64);
    a.str(
        MJ_SCR0,
        SP,
        OFF_FE_ITERS + std::mem::offset_of!(FramedCallTarget, call_line) as u32,
    );
    framed_output(a, MJ_SCR0, destination);
    a.str(
        MJ_SCR0,
        SP,
        OFF_FE_ITERS + std::mem::offset_of!(FramedCallTarget, out_ret) as u32,
    );
    let packed = flags_bits
        | ((move_mask as u64) << 40)
        | ((ucall.args.len() as u64) << 32)
        | ((ucall.do_ip + 1) as u64);
    a.mov_imm64(MJ_SCR0, packed);
    a.str(
        MJ_SCR0,
        SP,
        OFF_FE_ITERS + std::mem::offset_of!(FramedCallTarget, argc_and_resume) as u32,
    );
    a.call_abs(CALL_TMP, stub);
    move_mask
}

fn saved_position(a: &mut Assembler) -> Reg {
    MJ_SAVED_SP.unwrap_or_else(|| {
        a.ldr(MJ_SCR2, SP, OFF_SAVED_SP);
        MJ_SCR2
    })
}

/// The cold release path must recover exactly the address used by the sends.
fn child_slots(a: &mut Assembler, dst: Reg, header: Reg, position: Reg) {
    a.add_imm(dst, header, VM_STACK_SLOTS_OFFSET as u16);
    a.add_lsl(dst, dst, position, 4);
}

/// Transfer the guarded arguments into the reserved child slots. Return
/// whether ARG1 still holds their base after the last send.
fn emit_native_sends(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    args: &[VirtualArg],
    may_have_extra: bool,
    predicate_miss: bool,
    lbl_stub_clone: Label,
) -> bool {
    // Surplus arguments end at the allocation boundary. Compute their
    // base once, biased by the total argument count so both layouts use
    // the same constant index. The cleanup loop reuses this scratch word.
    const EXTRA_BASE: u32 = OFF_ARGV + 32;
    if may_have_extra {
        // A predicate miss preserves the stack pointers but clobbers SCR2.
        if predicate_miss {
            a.ldr(MJ_SCR2, SP, OFF_ARGV);
        }
        a.add_lsl(MJ_SCR3, MJ_SCR0, MJ_SCR2, 4);
        a.sub_imm(MJ_SCR3, MJ_SCR3, (args.len() * 16) as u16);
        a.str(MJ_SCR3, SP, EXTRA_BASE);
    }
    // Inline sends preserve the slot base. A general clone may clobber it.
    let slots = MJ_SEND_SLOTS;
    let mut slots_live = !may_have_extra;
    if slots_live && slots != MJ_SCR0 {
        a.mov(slots, MJ_SCR0);
    }
    for (idx, &arg) in args.iter().enumerate() {
        match arg {
            VirtualArg::Op(Operand::Cv(slot)) => {
                a.ldp_slot(RET0, RET1, MJ_SLOTS, slot, MJ_SCR3);
                emit_retain_plain(a, abi, plain_tag_mask(abi));
            }
            VirtualArg::ThisProp(slot) => {
                a.ldp_slot(RET0, RET1, MJ_THIS_PROPS, slot as u32, MJ_SCR3);
                emit_retain_plain(a, abi, plain_tag_mask(abi));
            }
            VirtualArg::Op(op) => {
                if let Operand::Const(i) = op
                    && !is_inline_literal_copyable(&literals[i as usize])
                {
                    slots_live = false;
                }
                emit_read_owned_value(a, abi, literals, op, RET0, RET1, lbl_stub_clone)
            }
            VirtualArg::Arithmetic { .. }
            | VirtualArg::Defaulted { .. }
            | VirtualArg::LocalDim { .. }
            | VirtualArg::ThisDim { .. } => unreachable!(),
        }
        if slots_live {
            a.stp_slot(RET0, RET1, slots, idx as u32, MJ_SCR4);
            continue;
        }
        a.ldr(MJ_SCR3, SP, OFF_CALLEE_SLOTS);
        if may_have_extra {
            // The clone stub may clobber every scratch register.
            let param = a.label();
            a.ldr(MJ_SCR4, SP, OFF_ARGV + 24);
            a.cmp_imm(MJ_SCR4, idx as u16);
            a.b_cond(Cond::Hi, param);
            a.ldr(MJ_SCR3, SP, EXTRA_BASE);
            a.bind(param);
        }
        a.stp_slot(RET0, RET1, MJ_SCR3, idx as u32, MJ_SCR4);
    }

    if slots_live && slots != ARG1 {
        // The return-slot initializer reuses the scratch registers.
        a.mov(ARG1, slots);
    }

    slots_live
}

/// Materialized calls have already moved the extra owners. Scalar tags
/// (including Undef) can skip release on both paths.
fn emit_release_surplus(a: &mut Assembler, abi: &ZvalAbi, mode: EmitMode, lbl_stub_drop: Label) {
    a.ldr(MJ_SCR0, SP, OFF_ARGV + 16); // cur = callee_num_slots
    a.ldr(MJ_SCR1, SP, OFF_ARGV); // end = alloc_slots
    a.cmp(MJ_SCR0, MJ_SCR1);
    let lbl_extra_done = a.label();
    a.b_cond(Cond::Hs, lbl_extra_done);
    a.str(MJ_SCR0, SP, OFF_ARGV + 32);
    let lbl_extra_loop = a.label();
    a.bind(lbl_extra_loop);
    a.ldr(MJ_SCR0, SP, OFF_ARGV + 32);
    a.ldr(MJ_SCR3, SP, OFF_CALLEE_SLOTS);
    a.add_lsl(MJ_SCR3, MJ_SCR3, MJ_SCR0, 4);
    a.ldr(ARG0, MJ_SCR3, 0);
    a.ldr(ARG1, MJ_SCR3, 8);
    // Restore slot to Undef before running any destructor.
    a.mov_imm64(MJ_SCR1, abi.tag_undef as u64);
    a.mov_imm64(MJ_SCR2, 0);
    a.stp(MJ_SCR1, MJ_SCR2, MJ_SCR3, 0);
    a.uxtb(MJ_SCR1, ARG0);
    let lbl_extra_next = a.label();
    a.branch_tag(
        MJ_SCR1,
        abi.scalar_tag_mask,
        MJ_SCR2,
        InMask(lbl_extra_next),
    );
    a.bl(lbl_stub_drop);
    a.cbz(RET0, lbl_extra_next);
    if !mode.is_frameless() {
        a.mov_imm64(MJ_SCR1, METHOD_EXIT_FRAME_DONE as u64);
        a.str(MJ_SCR1, SP, OFF_ARGV + 8);
    }
    a.bind(lbl_extra_next);
    a.ldr(MJ_SCR0, SP, OFF_ARGV + 32);
    a.add_imm(MJ_SCR0, MJ_SCR0, 1);
    a.str(MJ_SCR0, SP, OFF_ARGV + 32);
    a.ldr(MJ_SCR1, SP, OFF_ARGV);
    a.cmp(MJ_SCR0, MJ_SCR1);
    a.b_cond(Cond::Lo, lbl_extra_loop);
    a.bind(lbl_extra_done);
}

/// Emit a direct user call, including framed and interpreter fallbacks.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_virtual_user_call(
    a: &mut Assembler,
    abi: &ZvalAbi,
    vm: &Vm<'_>,
    ops: &[Op],
    literals: &[Zval],
    ucall: &VirtualUserCall,
    labels: &[Label],
    mode: EmitMode,
    slow_sites: &mut Vec<SlowSite>,
    pinned_consts: &mut Vec<Zval>,
    pinned_tables: &mut PinnedTables,
    lbl_stub_clone: Label,
    lbl_stub_drop: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
    lbl_resume_parent: Label,
    override_slow_init: Option<Label>,
) {
    let slow_init = override_slow_init
        .unwrap_or_else(|| make_slow(a, slow_sites, ucall.init_ip, ucall.do_ip + 1));
    if let Some((scope, called)) = ucall.relative_scope {
        // Check before producing any argument temporaries. A miss resumes
        // at INIT with the original caller and all operands intact.
        emit_called_class(a, abi, mode, Some(scope), slow_init);
        a.cmp_u32(MJ_SCR3, called, MJ_SCR1);
        a.b_cond(Cond::Ne, slow_init);
    }
    let do_op = &ops[ucall.do_ip];
    let result_unused =
        do_op.result.is_unused() || do_op.ext & crate::compile::stmt::RESULT_UNUSED != 0;

    let nested_native = mode.is_frameless() && ucall.nested_user_call.is_some();
    let lbl_abort = if ucall.produced_tmps.is_empty() || nested_native {
        slow_init
    } else {
        a.label()
    };

    // Guard destination slot is scalar/undef before running
    if let UserCallReceiver::NewObject { dst_tmp, .. }
    | UserCallReceiver::CachedNew { dst_tmp }
    | UserCallReceiver::InitProps { dst_tmp, .. } = ucall.receiver
    {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst_tmp, slow_init);
    }
    // A temporary receiver has its own post-call retirement edge.
    // Nested calls must publish into their enclosing argument packet.
    let assign = Assignment::after(ops, literals, ucall.do_ip).filter(|_| {
        override_slow_init.is_none()
            && !matches!(
                ucall.receiver,
                UserCallReceiver::Tmp(_) | UserCallReceiver::DynamicClosureTmp(_)
            )
    });
    if !result_unused
        && let Operand::Tmp(dst) = do_op.result
        && !ucall.args.contains(&VirtualArg::Op(do_op.result))
        && !ucall.produced_tmps.contains(&dst)
        && ucall.receiver != UserCallReceiver::Tmp(dst)
        && ucall.receiver != UserCallReceiver::DynamicClosureTmp(dst)
    {
        guard_output(a, abi, dst, assign, slow_init);
    }
    for &t in &ucall.produced_tmps {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, t, slow_init);
    }

    let hdr = stack_header(a, MJ_SCR0);
    a.cbz(hdr, slow_init);
    // Bound nested frameless native C-stack depth to prevent native stack overflow on recursion.
    if mode.is_frameless() {
        a.ldr_w(MJ_SCR1, hdr, VM_STACK_FRAMELESS_DEPTH_OFFSET);
        a.cmp_w_imm(MJ_SCR1, 64);
        a.b_cond(Cond::Hs, slow_init);
    }

    // A resolved wrapper takes one borrowed CV or literal. A hit needs no
    // send guards, entry spill or reservation packet. A miss continues with
    // the same register call and framed fallback as any other fixed target.
    let leaf_done = if let Some(leaf) = &ucall.builtin_leaf
        && let [arm] = ucall.arms.as_slice()
        && let [input] = ucall.args.as_slice()
        && let Operand::Tmp(dst) = do_op.result
    {
        debug_assert!(ucall.receiver == UserCallReceiver::None);
        Some(leaf.emit(a, vm, pinned_tables, *arm, *input, dst))
    } else {
        None
    };

    // Resolve receiver (`callee_this`) and select matching PIC arm `(entry_ptr, slots_and_params)`!
    let is_dynamic_closure = matches!(
        ucall.receiver,
        UserCallReceiver::DynamicClosureCv(_) | UserCallReceiver::DynamicClosureTmp(_)
    );
    // All cached arms can share the compact layout when every declaration
    // accepts the sends in its parameter slots. A secondary lookup checks
    // its own arity before any argument expression executes.
    let may_have_extra = !ucall.args.is_empty()
        && (is_dynamic_closure
            || ucall
                .arms
                .iter()
                .any(|arm| ucall.args.len() > arm.callee_num_params as usize));
    let pack_arm_slots = |arm: UserCallArm| -> u64 {
        if may_have_extra {
            ((arm.callee_num_params as u64) << 32) | (arm.callee_num_slots as u64)
        } else {
            arm.callee_num_slots as u64
        }
    };
    // The framed helper derives the called scope from the declaration.
    // If an inherited entry is paused, bail out before evaluating arguments.
    let allow_framed_direct = mode.has_frame_packet()
        && (!mode.is_frameless()
            || (ucall.nested_user_call.is_none()
                && override_slow_init.is_none()
                && ucall.inter_ops.is_empty()
                && !matches!(
                    ucall.receiver,
                    UserCallReceiver::NewObject { .. } | UserCallReceiver::Tmp(_)
                )))
        && matches!(
            ucall.receiver,
            UserCallReceiver::None
                | UserCallReceiver::Forwarded { .. }
                | UserCallReceiver::This
                | UserCallReceiver::Cv(_)
                | UserCallReceiver::Tmp(_)
                | UserCallReceiver::NewObject { .. }
                | UserCallReceiver::CachedNew { .. }
        )
        && (!ucall.arms.is_empty() || ucall.megamorphic_method.is_some());
    let lbl_framed_direct = if allow_framed_direct {
        Some(a.label())
    } else {
        None
    };
    let lbl_post_call = a.label();
    let lbl_arm_ready = a.label();

    // With a single fixed target both ABIs evaluate the same replayable
    // arguments. Check the receiver first, then prepare the sends once
    // before loading the live entry. Nested calls have their own commit
    // point and a secondary resolver can change the argument layout.
    let shared_sends = allow_framed_direct
        && ucall.nested_user_call.is_none()
        && ucall.megamorphic_method.is_none()
        && ucall.arms.len() == 1
        && !may_have_extra;

    // Keep the target and slot count live from lookup through reservation.
    // Only inline copies can carry the target across the subsequent sends.
    let register_call = !may_have_extra
        && !is_dynamic_closure
        && ucall.allocation().is_none()
        && ucall.nested_user_call.is_none()
        && (ucall.inter_ops.is_empty() || shared_sends)
        && ucall.array_predicate.is_none()
        && ucall.args.iter().all(|arg| match arg {
            VirtualArg::Op(Operand::Const(i)) => is_inline_literal_copyable(&literals[*i as usize]),
            VirtualArg::Op(Operand::Cv(_) | Operand::Tmp(_)) | VirtualArg::ThisProp(_) => true,
            _ => false,
        });
    let entry = if register_call {
        MJ_SEND_ENTRY
    } else {
        MJ_SCR1
    };

    let cached = ucall.cached_site();
    let live_receiver = register_call
        && cached.is_none()
        && ucall.inter_ops.is_empty()
        && matches!(
            ucall.receiver,
            UserCallReceiver::Cv(_) | UserCallReceiver::Tmp(_)
        );

    // A paused entry can still enter its framed specialization. For a
    // polymorphic site carry the selected plan across argument evaluation.
    // A resolver miss instead fills both words with the general target.
    let save_plan = |a: &mut Assembler, arm: &UserCallArm, tables: &mut PinnedTables| {
        let plan = tables.pin(super::framed::Plan::for_arm(arm, ucall.args.len()));
        a.mov_imm64(MJ_SCR1, plan as u64);
        a.str(MJ_SCR1, SP, OFF_FRAME_PLAN);
    };
    let emit_arm_entry = |a: &mut Assembler, arm: UserCallArm, tables: &mut PinnedTables| {
        a.mov_imm64(MJ_SCR1, arm.entry_slot_ptr as u64);
        a.ldr(entry, MJ_SCR1, 0);
        if let Some(framed) = lbl_framed_direct {
            debug_assert_ne!(arm.func_ptr, 0);
            let native = a.label();
            a.cbnz(entry, native);
            if live_receiver {
                a.str(MJ_SEND_THIS, SP, OFF_CALLEE_THIS);
            }
            save_plan(a, &arm, tables);
            a.b(framed);
            a.bind(native);
        } else {
            a.cbz(entry, slow_init);
        }
        if !register_call {
            a.str(entry, SP, OFF_CALLEE_ENTRY);
        }
        a.mov_imm64(MJ_SCR2, pack_arm_slots(arm));
    };

    let select_arm = |a: &mut Assembler, arm: UserCallArm, tables: &mut PinnedTables| {
        if !shared_sends {
            emit_arm_entry(a, arm, tables);
        }
    };
    let mut late_lookup = None;
    let emit_method_pic = |a: &mut Assembler, pinned_tables: &mut PinnedTables, pic_label| {
        a.bind(pic_label);
        if ucall.receiver == UserCallReceiver::This {
            // Only a secondary resolver needs the implicit receiver in memory.
            a.str(MJ_THIS, SP, OFF_CALLEE_THIS);
        } else if live_receiver {
            a.str(MJ_SEND_THIS, SP, OFF_CALLEE_THIS);
        }
        let stubs = method_stubs(vm, mode.is_frameless()).expect("published method stubs");
        super::pic::emit_call_pic(
            a,
            pinned_tables,
            ucall,
            lbl_framed_direct,
            slow_init,
            stubs.method_lookup,
        );
        if let Some(framed) = lbl_framed_direct {
            let native = a.label();
            a.cbnz(MJ_SCR1, native);
            a.cbnz(MJ_SCR2, framed);
            a.b(slow_init);
            a.bind(native);
        } else {
            a.cbz(MJ_SCR1, slow_init);
        }
        if live_receiver {
            a.ldr(MJ_SEND_THIS, SP, OFF_CALLEE_THIS);
        }
        if register_call {
            a.mov(entry, MJ_SCR1);
        } else {
            a.str(MJ_SCR1, SP, OFF_CALLEE_ENTRY);
        }
        if !may_have_extra {
            // Keep the cached arms' compact argument layout. A
            // different target with fewer parameters needs the VM's
            // extra-argument storage before any sends are consumed.
            if !ucall.args.is_empty() {
                a.lsr_imm(MJ_SCR1, MJ_SCR2, 32);
                a.cmp_imm(MJ_SCR1, ucall.args.len() as u16);
                a.b_cond(Cond::Lo, slow_init);
            }
            a.and_mask(MJ_SCR2, MJ_SCR2, 0xFFFF_FFFF, MJ_SCR1);
        }
    };

    // A miss before the child runs can replay INIT. Once it returns,
    // resume a frameless caller at SEND or use the framed committed packet.
    let mut committed_miss = None;
    let saved_receiver = ucall.saves_receiver();
    if let Some(site) = cached {
        let direct = lbl_framed_direct.filter(|_| ucall.nested_user_call.is_none());
        super::pic::emit_cached_call(a, site, ucall.receiver, slow_init, direct);
        if direct.is_some() {
            if register_call {
                a.mov(entry, MJ_SCR1);
            } else {
                a.str(MJ_SCR1, SP, OFF_CALLEE_ENTRY);
            }
        }
    }
    if let Some(ref inner) = ucall.nested_user_call {
        if mode.is_frameless() {
            debug_assert!(!may_have_extra && ucall.inter_ops.is_empty());
            a.mov_imm64(MJ_SCR1, ucall.arms[0].entry_slot_ptr as u64);
            a.ldr(MJ_SCR1, MJ_SCR1, 0);
            a.cbz(MJ_SCR1, slow_init);
        }
        if cached.is_none()
            && matches!(
                ucall.receiver,
                UserCallReceiver::This | UserCallReceiver::Cv(_)
            )
        {
            if let UserCallReceiver::Cv(slot) = ucall.receiver {
                debug_assert!(mode.is_frameless());
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
                a.b_cond(Cond::Ne, slow_init);
                a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
                a.ldr(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta + abi.zobj_ce_off);
            } else {
                a.cbz(MJ_THIS, slow_init);
                a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
            }
            a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
            let lbl_this_ok = a.label();
            for arm in &ucall.arms {
                a.cmp_u32(MJ_SCR0, arm.ce_id.unwrap(), MJ_SCR3);
                a.b_cond(Cond::Eq, lbl_this_ok);
            }
            a.b(slow_init);
            a.bind(lbl_this_ok);
        }
        emit_virtual_inter_ops(
            a,
            abi,
            vm,
            literals,
            &ucall.inter_ops,
            lbl_abort,
            pinned_consts,
            pinned_tables,
            lbl_stub_clone,
            lbl_stub_drop,
        );
        // Once NEW succeeds, even a receiver guard miss must preserve the
        // allocated object and the pending call instead of replaying NEW.
        let mut inner_miss = lbl_abort;
        if let Some(dst_tmp) = ucall.allocation() {
            ucall.allocate(a, dst_tmp);
            a.cbz(RET0, lbl_abort);
            if mode.is_frameless() {
                inner_miss = make_slow(a, slow_sites, ucall.init_ip + 1, ucall.do_ip + 1);
            }
        }
        // A framed CV can be replaced by the inner call. The unused
        // frameless link holds the original pending receiver until the
        // outer call retires, including both pre-commit exit edges.
        let mut inner_exit = lbl_exit_interp;
        if saved_receiver && let UserCallReceiver::Cv(slot) = ucall.receiver {
            a.ldp_slot(RET0, RET1, MJ_SLOTS, slot, MJ_SCR3);
            emit_retain_plain(a, abi, 1 << abi.tag_obj);
            a.stp(RET0, RET1, SP, OFF_FL_LINK as i32);
            inner_miss = a.label();
            inner_exit = a.label();
        }
        emit_virtual_user_call(
            a,
            abi,
            vm,
            ops,
            literals,
            inner,
            labels,
            mode,
            slow_sites,
            pinned_consts,
            pinned_tables,
            lbl_stub_clone,
            lbl_stub_drop,
            inner_exit,
            lbl_exit_frame_done,
            lbl_resume_parent,
            Some(inner_miss),
        );
        if cached.is_some() {
            let framed = lbl_framed_direct.unwrap();
            committed_miss = Some(framed);
            if saved_receiver {
                let restore = a.label();
                a.b(restore);
                a.bind(inner_exit);
                a.ldp(ARG0, ARG1, SP, OFF_FL_LINK as i32);
                a.bl(lbl_stub_drop);
                a.mov_imm64(RET0, (inner.do_ip + 1) as u64);
                a.b(lbl_exit_interp);
                a.bind(inner_miss);
                a.ldp(ARG0, ARG1, SP, OFF_FL_LINK as i32);
                a.bl(lbl_stub_drop);
                a.b(lbl_abort);
                a.bind(restore);
                a.ldr(MJ_SCR0, SP, OFF_FL_LINK + 8);
                a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
                a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
            }
            if let Some(dst_tmp) = ucall.allocation() {
                a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, dst_tmp, MJ_SCR3);
                a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
                a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
            }
            emit_nested_entry(a, abi, ucall, framed, lbl_arm_ready);
        } else if mode.is_frameless() {
            let resume = make_slow(a, slow_sites, inner.do_ip + 1, ucall.do_ip + 1);
            committed_miss = Some(resume);
            emit_nested_entry(a, abi, ucall, resume, lbl_arm_ready);
        } else if ucall.arms.len() == 1
            && !may_have_extra
            && (matches!(
                ucall.receiver,
                UserCallReceiver::This | UserCallReceiver::None
            ) || (ucall.inter_ops.is_empty() && ucall.allocation().is_some()))
        {
            let miss = a.label();
            committed_miss = Some(miss);
            a.mov_imm64(MJ_SCR1, ucall.arms[0].entry_slot_ptr as u64);
            a.ldr(MJ_SCR1, MJ_SCR1, 0);
            a.cbz(MJ_SCR1, miss);
            emit_nested_entry(a, abi, ucall, miss, lbl_arm_ready);
            a.bind(miss);
        }
    }
    if let Some(lbl_fd) = lbl_framed_direct
        && cached.is_none()
        && ucall.nested_user_call.is_some()
    {
        // The inner call reused the outgoing packet. Recover the NEW
        // owner and publish the selected outer plan only after it returns.
        match ucall.receiver {
            UserCallReceiver::None | UserCallReceiver::NewObject { .. } => {
                if let UserCallReceiver::NewObject { dst_tmp, .. } = ucall.receiver {
                    a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, dst_tmp, MJ_SCR3);
                    a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
                    a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
                }
                save_plan(a, &ucall.arms[0], pinned_tables);
                a.b(lbl_fd);
            }
            UserCallReceiver::This => {
                a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
                a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
                for (idx, arm) in ucall.arms.iter().enumerate() {
                    let lbl_next = if idx + 1 < ucall.arms.len() {
                        Some(a.label())
                    } else {
                        None
                    };
                    if let Some(next) = lbl_next {
                        a.cmp_u32(MJ_SCR0, arm.ce_id.unwrap(), MJ_SCR3);
                        a.b_cond(Cond::Ne, next);
                    }
                    save_plan(a, arm, pinned_tables);
                    a.b(lbl_fd);
                    if let Some(next) = lbl_next {
                        a.bind(next);
                    }
                }
            }
            _ => unreachable!("nested_user_call only supports None/This/NewObject"),
        }
    }

    match ucall.receiver {
        // Nested calls already branched to the native sends or committed fallback.
        _ if cached.is_some() || ucall.nested_user_call.is_some() => {}
        UserCallReceiver::CachedNew { .. } => unreachable!(),
        UserCallReceiver::None
        | UserCallReceiver::InheritedStatic(_)
        | UserCallReceiver::Forwarded { .. } => {
            let arm = ucall.arms[0];
            if let UserCallReceiver::Forwarded { scope, constructor } = ucall.receiver {
                a.cbz(MJ_THIS, slow_init);
                // The called class still comes from the live receiver.
                // Reuse the same ancestry cache as parameter type checks.
                let compatible = a.label();
                a.ldr(MJ_SCR2, MJ_THIS, abi.zobj_ce_off);
                a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
                a.cmp_u32(MJ_SCR2, scope, MJ_SCR3);
                a.b_cond(Cond::Eq, compatible);
                a.sub_imm(MJ_SCR1, MJ_THIS, abi.zobj_rc_delta as u16);
                emit_subtype_check(a, abi, MJ_SCR1, MJ_SCR2, scope, pinned_tables);
                a.cbz(RET0, slow_init);
                a.bind(compatible);
                // Root membership can change across calls and collections.
                a.ldr_w(MJ_SCR1, MJ_THIS, abi.zobj_gc_idx_off);
                if constructor {
                    let rooted = a.label();
                    a.cbnz_w(MJ_SCR1, rooted);
                    a.mov(ARG0, MJ_THIS);
                    a.call_abs(
                        CALL_TMP,
                        abi::jit_root_receiver::<true> as *const () as usize,
                    );
                    a.cbz(RET0, slow_init);
                    a.bind(rooted);
                } else {
                    a.cbz_w(MJ_SCR1, slow_init);
                }
            }
            select_arm(a, arm, pinned_tables);
        }
        UserCallReceiver::This | UserCallReceiver::Cv(_) | UserCallReceiver::Tmp(_) => {
            let receiver =
                if let UserCallReceiver::Cv(slot) | UserCallReceiver::Tmp(slot) = ucall.receiver {
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
                    a.b_cond(Cond::Ne, slow_init);
                    let obj = if live_receiver { MJ_SEND_THIS } else { MJ_SCR0 };
                    a.ldr_slot_payload(obj, MJ_SLOTS, slot, MJ_SCR3);
                    a.add_imm(obj, obj, abi.zobj_rc_delta as u16);
                    obj
                } else {
                    a.cbz(MJ_THIS, slow_init);
                    MJ_THIS
                };
            if !live_receiver && receiver != MJ_THIS {
                a.str(receiver, SP, OFF_CALLEE_THIS);
            }
            a.ldr(MJ_SCR0, receiver, abi.zobj_ce_off);
            a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
            let miss = ucall.megamorphic_method.as_ref().map(|_| a.label());
            if let [arm] = ucall.arms.as_slice() {
                // A single fixed target still falls straight into its sends.
                a.cmp_u32(MJ_SCR0, arm.ce_id.unwrap(), MJ_SCR3);
                a.b_cond(Cond::Ne, miss.unwrap_or(slow_init));
                select_arm(a, *arm, pinned_tables);
                late_lookup = miss;
            } else if let Some(miss) = miss {
                emit_method_pic(a, pinned_tables, miss);
            } else {
                a.b(slow_init);
            }
        }
        UserCallReceiver::DynamicClosureCv(cl_slot)
        | UserCallReceiver::DynamicClosureTmp(cl_slot) => {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cl_slot, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
            a.b_cond(Cond::Ne, slow_init);
            // Compute `obj_ptr = payload + zobj_rc_delta` in `MJ_SCR0`.
            a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, cl_slot, MJ_SCR3);
            a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
            // Inline 4-entry ClosurePic validated by `closure_drop_epoch`.
            let pic_ptr = pinned_tables.pin(ClosurePic::default()) as usize;
            let epoch_ptr = crate::object::closure_drop_epoch_ptr() as usize;
            let active_closure_ptr = std::ptr::from_ref(&vm.active_closure_obj) as usize;
            let lbl_pic_miss = a.label();
            let lbl_pic_hit = a.label();
            a.mov_imm64(MJ_SCR4, pic_ptr as u64);
            a.mov_imm64(MJ_SCR1, epoch_ptr as u64);
            a.ldr(MJ_SCR1, MJ_SCR1, 0);
            a.ldr(MJ_SCR2, MJ_SCR4, 0);
            a.cmp(MJ_SCR1, MJ_SCR2);
            a.b_cond(Cond::Ne, lbl_pic_miss);
            for k in 0..4u32 {
                let base = 16 + k * 32;
                let lbl_next = if k < 3 { a.label() } else { lbl_pic_miss };
                a.ldr(MJ_SCR1, MJ_SCR4, base);
                a.cmp(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_next);
                a.ldr(MJ_SCR1, MJ_SCR4, base + 8);
                a.ldr(MJ_SCR1, MJ_SCR1, 0);
                a.cbz(MJ_SCR1, lbl_pic_miss);
                a.str(MJ_SCR1, SP, OFF_CALLEE_ENTRY);
                a.ldr(MJ_SCR2, MJ_SCR4, base + 16);
                if !may_have_extra {
                    a.and_mask(MJ_SCR2, MJ_SCR2, 0xFFFF_FFFF, MJ_SCR1);
                }
                a.ldr(MJ_SCR1, MJ_SCR4, base + 24);
                a.str(MJ_SCR1, SP, OFF_CALLEE_THIS);
                a.mov_imm64(MJ_SCR3, active_closure_ptr as u64);
                a.ldr(MJ_SCR1, MJ_SCR3, 0);
                a.str(MJ_SCR1, SP, OFF_PREV_CLOSURE);
                a.str(MJ_SCR0, MJ_SCR3, 0);
                let hdr = stack_header(a, MJ_SCR1);
                a.str(MJ_SCR0, hdr, VM_STACK_ACTIVE_CLOSURE_OFFSET);
                if matches!(ucall.receiver, UserCallReceiver::DynamicClosureCv(_)) {
                    let lbl_rooted = a.label();
                    a.ldr_w(MJ_SCR1, MJ_SCR0, abi.zobj_gc_idx_off);
                    a.cbnz_w(MJ_SCR1, lbl_rooted);
                    a.str(MJ_SCR2, SP, OFF_ARGV);
                    a.mov(ARG0, MJ_SCR0);
                    a.call_abs(CALL_TMP, jit_root_receiver::<false> as *const () as usize);
                    a.ldr(MJ_SCR2, SP, OFF_ARGV);
                    a.bind(lbl_rooted);
                }
                a.b(lbl_pic_hit);
                if k < 3 {
                    a.bind(lbl_next);
                }
            }
            a.bind(lbl_pic_miss);
            a.mov(ARG1, MJ_SCR0);
            a.mov(ARG0, MJ_VM);
            a.mov_imm64(ARG2, ucall.args.len() as u64);
            a.add_imm(ARG3, SP, OFF_CALL_TARGET as u16);
            a.mov_imm64(ARG4, pic_ptr as u64);
            a.call_abs(CALL_TMP, jit_prepare_closure_call_pic as *const () as usize);
            a.cbz(RET0, slow_init);
            a.ldr(MJ_SCR1, SP, OFF_CALL_TARGET); // entry
            a.str(MJ_SCR1, SP, OFF_CALLEE_ENTRY);
            a.ldr(MJ_SCR2, SP, OFF_CALL_TARGET + 8); // slots_and_params
            if !may_have_extra {
                a.and_mask(MJ_SCR2, MJ_SCR2, 0xFFFF_FFFF, MJ_SCR1);
            }
            a.ldr(MJ_SCR0, SP, OFF_CALL_TARGET + 16); // this_obj
            a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
            a.ldr(MJ_SCR0, SP, OFF_CALL_TARGET + 24); // prev_closure_obj
            a.str(MJ_SCR0, SP, OFF_PREV_CLOSURE);
            a.bind(lbl_pic_hit);
        }
        UserCallReceiver::InitProps { plan, dst_tmp } => {
            emit_virtual_inter_ops(
                a,
                abi,
                vm,
                literals,
                &ucall.inter_ops,
                lbl_abort,
                pinned_consts,
                pinned_tables,
                lbl_stub_clone,
                lbl_stub_drop,
            );
            for (i, &arg) in ucall.args.iter().enumerate() {
                emit_varg_ptr(a, arg, MJ_SCR0);
                a.str(MJ_SCR0, SP, OFF_ARG_PTRS + 8 * i as u32);
            }
            let plan_ptr = pinned_tables.pin(plan) as usize;
            a.mov(ARG0, MJ_VM);
            a.mov_imm64(ARG1, plan_ptr as u64);
            a.add_imm(ARG2, SP, OFF_ARG_PTRS as u16);
            a.slot_addr(ARG3, MJ_SLOTS, dst_tmp);
            a.call_abs(CALL_TMP, jit_new_object::<true> as *const () as usize);
            if !ucall.produced_tmps.is_empty() {
                let cleanup = a.label();
                a.b(cleanup);
                a.bind(lbl_abort);
                a.mov_imm64(RET0, 0);
                a.bind(cleanup);
                for &t in &ucall.produced_tmps {
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                }
            }
            a.cbz(RET0, slow_init);
            // Once published, a pending collection must not replay NEW.
            let exit = make_dtor_exit(a, slow_sites, ucall.do_ip + 1);
            a.cmp_imm(RET0, 2);
            a.b_cond(Cond::Eq, exit);
            return;
        }
        UserCallReceiver::NewObject { .. } => {
            let arm = ucall.arms[0];
            select_arm(a, arm, pinned_tables);
        }
    }
    a.bind(lbl_arm_ready);
    let lbl_abort_post_closure = if is_dynamic_closure {
        a.label()
    } else {
        committed_miss.unwrap_or(lbl_abort)
    };

    let prepare_sends =
        |a: &mut Assembler, pinned_consts: &mut Vec<Zval>, pinned_tables: &mut PinnedTables| {
            // A nested call already evaluated the prefix. Keep those owners
            // and recheck every send after the inner call, including values
            // previously known to be plain. A miss must complete the call.
            let producers = if ucall.nested_user_call.is_some() {
                &[][..]
            } else {
                &ucall.inter_ops
            };
            emit_virtual_inter_ops(
                a,
                abi,
                vm,
                literals,
                producers,
                lbl_abort_post_closure,
                pinned_consts,
                pinned_tables,
                lbl_stub_clone,
                lbl_stub_drop,
            );
            emit_send_guards(
                a,
                abi,
                literals,
                &ucall.args,
                producers,
                lbl_abort_post_closure,
            );
        };
    if shared_sends {
        prepare_sends(a, pinned_consts, pinned_tables);
        emit_arm_entry(a, ucall.arms[0], pinned_tables);
    }

    // A framed caller with a fixed native target needs the reservation
    // only on a stack-hole exit. Recover it there from the saved stack
    // position and the selected layout. Materialization and polymorphic
    // calls still need the exact runtime packet.
    let fixed_reservation = if register_call
        && !mode.is_frameless()
        && ucall.megamorphic_method.is_none()
        && ucall.arms.len() == 1
    {
        Some(ucall.arms[0].callee_num_slots)
    } else {
        None
    };
    if may_have_extra {
        a.and_mask(MJ_SCR0, MJ_SCR2, 0xFFFF_FFFF, MJ_SCR3); // callee_num_slots
        a.lsr_imm(MJ_SCR1, MJ_SCR2, 32); // callee_num_params
        a.str(MJ_SCR0, SP, OFF_ARGV + 16);
        a.str(MJ_SCR1, SP, OFF_ARGV + 24);
        a.mov_imm64(MJ_SCR3, ucall.args.len() as u64);
        a.cmp(MJ_SCR3, MJ_SCR1);
        let lbl_no_extra = a.label();
        a.b_cond(Cond::Ls, lbl_no_extra);
        a.sub(MJ_SCR3, MJ_SCR3, MJ_SCR1); // extra = nargs - num_params
        a.add(MJ_SCR0, MJ_SCR0, MJ_SCR3); // alloc_slots = callee_num_slots + extra
        a.bind(lbl_no_extra);
        a.str(MJ_SCR0, SP, OFF_ARGV);
    } else if fixed_reservation.is_none() {
        a.str(MJ_SCR2, SP, OFF_ARGV);
    }

    if !shared_sends {
        prepare_sends(a, pinned_consts, pinned_tables);
    }

    // No nested argument evaluation remains once the reservation starts.
    let hdr = stack_header(a, MJ_SCR0);
    let old_sp = MJ_SAVED_SP.unwrap_or(MJ_SCR1);
    a.ldp_slot(old_sp, MJ_SCR4, hdr, 0, MJ_SCR3); // sp, cap
    if !register_call {
        a.ldr(MJ_SCR2, SP, OFF_ARGV);
    }
    a.add(MJ_SCR3, old_sp, MJ_SCR2); // new_sp = old_sp + callee_num_slots
    a.cmp(MJ_SCR3, MJ_SCR4);
    a.b_cond(Cond::Hi, lbl_abort_post_closure);
    // Check the entry, depth and contiguous stack capacity even on a
    // borrowed return. No callee slots have been committed at this point.
    let predicate_done = if let Some(predicate) = ucall.array_predicate
        && let Operand::Tmp(dst) = do_op.result
    {
        let done = a.label();
        let read = match predicate {
            array_predicate::ArrayPredicate::Contains { array, key } => {
                guarded_read::GuardedRead::analyze(
                    ops,
                    literals,
                    labels,
                    ucall.do_ip,
                    Operand::Cv(array),
                    Operand::Cv(key),
                )
            }
            _ => None,
        };
        predicate.emit(a, abi, dst, slow_init, done, read);
        Some(done)
    } else {
        None
    };
    if let Some(dst_tmp) = ucall.allocation()
        && ucall.nested_user_call.is_none()
    {
        // Allocate the new object BEFORE committing `hdr.sp` so OOM aborts cleanly!
        ucall.allocate(a, dst_tmp);
        a.cbz(RET0, lbl_abort_post_closure);
        a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, dst_tmp, MJ_SCR3);
        a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
        a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
        // Re-read the current stack position after allocating the receiver.
        let hdr = stack_header(a, MJ_SCR0);
        a.ldr(old_sp, hdr, 0);
        a.ldr(MJ_SCR2, SP, OFF_ARGV);
        a.add(MJ_SCR3, old_sp, MJ_SCR2);
    }
    a.str(MJ_SCR3, hdr, 0);
    if MJ_SAVED_SP.is_none() {
        a.str(old_sp, SP, OFF_SAVED_SP);
    }
    child_slots(a, MJ_SCR0, hdr, old_sp);
    if fixed_reservation.is_none() {
        a.str(MJ_SCR0, SP, OFF_CALLEE_SLOTS);
    }

    let slots_live = emit_native_sends(
        a,
        abi,
        literals,
        &ucall.args,
        may_have_extra,
        predicate_done.is_some(),
        lbl_stub_clone,
    );
    debug_assert!(!register_call || slots_live);

    // Decrement timeout poll budget once per call (guarantees bounded execution even in recursion!)
    a.subs_imm(MJ_TIMEOUT, MJ_TIMEOUT, 1);
    let lbl_timeout_ok = a.label();
    a.b_cond(Cond::Ne, lbl_timeout_ok);
    a.mov_imm64(MJ_TIMEOUT, 1);
    a.bind(lbl_timeout_ok);

    // Materialization consumes this slot when it builds the child frame.
    // Otherwise the native caller releases the receiver on return.
    let receiver_tmp = match ucall.receiver {
        UserCallReceiver::Tmp(slot) | UserCallReceiver::DynamicClosureTmp(slot) => Some(slot),
        _ => None,
    };
    if mode.is_frameless() {
        // Publish the parent only after all replay guards and sends.
        let hdr = stack_header(a, MJ_SCR0);
        a.ldr(MJ_SCR1, hdr, VM_STACK_FRAMELESS_TOP_OFFSET);
        a.str(MJ_SCR1, SP, OFF_FL_LINK);
        a.mov_imm64(MJ_SCR1, ucall.do_ip as u64);
        a.str(MJ_SCR1, SP, OFF_FL_LINK + 24);

        // Push link & increment frameless_depth
        a.add_imm(MJ_SCR1, SP, OFF_FL_LINK as u16);
        a.str(MJ_SCR1, hdr, VM_STACK_FRAMELESS_TOP_OFFSET);
        a.ldr_w(MJ_SCR1, hdr, VM_STACK_FRAMELESS_DEPTH_OFFSET);
        a.add_imm(MJ_SCR1, MJ_SCR1, 1);
        a.str_w(MJ_SCR1, hdr, VM_STACK_FRAMELESS_DEPTH_OFFSET);
    }

    // Pass the caller continuation so materialization can publish its call site.
    a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
    if register_call {
        a.finish_sends(live_receiver);
    }
    a.mov(ARG0, MJ_VM);
    if !slots_live {
        a.ldr(ARG1, SP, OFF_CALLEE_SLOTS);
    }
    if !live_receiver {
        ucall.receiver.load(a, ARG2);
    }
    a.mov(ARG3, MJ_TIMEOUT);
    let mut info = abi::pack_frameless_call(
        ucall.do_ip + 1,
        ucall.args.len(),
        ucall.receiver == UserCallReceiver::This,
        receiver_tmp,
    );
    if let UserCallReceiver::InheritedStatic(called) = ucall.receiver {
        info |= abi::INHERITED_STATIC | ((called as usize) << 48);
    } else if ucall.allocation().is_some() {
        info |= abi::NEW_RECEIVER << 48;
    }
    a.mov_imm64(ARG4, info as u64);
    a.add_imm(ARG5, SP, OFF_SCRATCH_ZVAL as u16);
    if !register_call {
        a.ldr(CALL_TMP, SP, OFF_CALLEE_ENTRY);
    }
    a.blr(CALL_TMP);

    // Unlink and pop use SCR1..3, leaving RET0 live until a release
    // can call out. Stack holes spill the status on their cold edge.
    let cleanup_tmps = ucall
        .produced_tmps
        .iter()
        .copied()
        .filter(|&t| !ucall.args.contains(&VirtualArg::Op(Operand::Tmp(t))));
    let live_status = !saved_receiver
        && !may_have_extra
        && (mode.is_frameless() || receiver_tmp.is_none())
        && cleanup_tmps.clone().next().is_none();
    a.mov(MJ_TIMEOUT, RET1);
    if !live_status {
        a.str(RET0, SP, OFF_ARGV + 8);
    }

    // A materialized parent no longer owns the link. Ordinary calls
    // can go straight to recovery. Closures and surplus sends must first
    // restore the active closure and finish releasing extra arguments.
    let deferred_resume =
        (mode.is_frameless() && (is_dynamic_closure || may_have_extra)).then(|| a.label());
    if mode.is_frameless() {
        a.ldr(MJ_SCR1, SP, OFF_FL_LINK + 40);
        a.cbnz(MJ_SCR1, deferred_resume.unwrap_or(lbl_resume_parent));
        let hdr = stack_header(a, MJ_SCR3);
        a.ldr(MJ_SCR1, SP, OFF_FL_LINK); // prev
        a.str(MJ_SCR1, hdr, VM_STACK_FRAMELESS_TOP_OFFSET);
        a.ldr_w(MJ_SCR1, hdr, VM_STACK_FRAMELESS_DEPTH_OFFSET);
        a.sub_imm(MJ_SCR1, MJ_SCR1, 1);
        a.str_w(MJ_SCR1, hdr, VM_STACK_FRAMELESS_DEPTH_OFFSET);
        if let Some(label) = deferred_resume {
            a.bind(label);
        }
    }

    // Restore `vm.active_closure_obj` and `hdr.active_closure` inline!
    if is_dynamic_closure {
        let active_closure_ptr = std::ptr::from_ref(&vm.active_closure_obj) as usize;
        a.ldr(MJ_SCR2, SP, OFF_PREV_CLOSURE);
        a.mov_imm64(MJ_SCR1, active_closure_ptr as u64);
        a.str(MJ_SCR2, MJ_SCR1, 0);
        let hdr = stack_header(a, MJ_SCR1);
        a.str(MJ_SCR2, hdr, VM_STACK_ACTIVE_CLOSURE_OFFSET);
    }

    if may_have_extra {
        emit_release_surplus(a, abi, mode, lbl_stub_drop);
    }

    if deferred_resume.is_some() {
        if !live_status {
            a.ldr(RET0, SP, OFF_ARGV + 8);
        }
        a.ldr(MJ_SCR1, SP, OFF_FL_LINK + 40);
        a.cbnz(MJ_SCR1, lbl_resume_parent);
    }
    // The child is still the top reservation unless there are holes.
    let hdr = stack_header(a, MJ_SCR3);
    a.ldrb(MJ_SCR1, hdr, VM_STACK_HAS_HOLES_OFFSET);
    let lbl_pop_slow = a.label();
    a.cbnz_w(MJ_SCR1, lbl_pop_slow);
    let saved = saved_position(a);
    a.str(saved, hdr, 0);
    a.bind(lbl_post_call);
    // A framed caller can reenter PHP while releasing the receiver. The
    // child may already have taken the saved owner or temporary.
    if !mode.is_frameless() && (saved_receiver || receiver_tmp.is_some()) {
        let done = a.label();
        if let Some(slot) = receiver_tmp {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
            a.b_cond(Cond::Ne, done);
            a.ldp_slot(ARG0, ARG1, MJ_SLOTS, slot, MJ_SCR3);
            emit_store_undef(a, abi, MJ_SLOTS, slot);
        } else {
            a.ldrb(MJ_SCR0, SP, OFF_FL_LINK);
            a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
            a.b_cond(Cond::Ne, done);
            a.ldp(ARG0, ARG1, SP, OFF_FL_LINK as i32);
        }
        a.bl(lbl_stub_drop);
        a.cbz(RET0, done);
        a.mov_imm64(MJ_SCR0, METHOD_EXIT_FRAME_DONE as u64);
        a.str(MJ_SCR0, SP, OFF_ARGV + 8);
        a.bind(done);
    }
    for t in cleanup_tmps {
        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, t);
    }

    const { assert!(METHOD_EXIT_RETURN == usize::MAX) };
    if !live_status {
        a.ldr(RET0, SP, OFF_ARGV + 8);
    }
    a.adds_imm(RET0, RET0, 1);
    let lbl_call_ok = a.label();
    let unwind = a.label();
    a.b_cond(Cond::Ne, unwind);
    a.bind(lbl_call_ok);
    #[cfg(test)]
    if let Some(site) = cached {
        super::pic::count_return(a, site);
    }
    let deferred_receiver = receiver_tmp.filter(|_| mode.is_frameless());
    if result_unused {
        a.load_scratch(ARG0, ARG1);
        let lbl_done = a.label();
        a.uxtb(MJ_SCR0, ARG0);
        a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
        a.bl(lbl_stub_drop);
        a.bind(lbl_done);
    } else if let Operand::Tmp(dst) = do_op.result
        && deferred_receiver != Some(dst)
    {
        publish_output(a, abi, dst, assign, labels, slow_sites, lbl_stub_drop);
    }

    if let Some(slot) = deferred_receiver {
        let exit = make_dtor_exit(a, slow_sites, ucall.do_ip + 1);
        if !result_unused && do_op.result == Operand::Tmp(slot) {
            a.load_scratch(RET0, RET1);
            emit_overwrite_slot_and_drop(a, abi, MJ_SLOTS, slot, lbl_stub_drop, exit);
        } else {
            a.ldp_slot(ARG0, ARG1, MJ_SLOTS, slot, MJ_SCR3);
            emit_store_undef(a, abi, MJ_SLOTS, slot);
            a.bl(lbl_stub_drop);
            a.cbnz(RET0, exit);
        }
    }

    // Keep the normal return contiguous. Only stack holes, unwinds,
    // and secondary targets need these out-of-line continuations.
    let lbl_after_abort = a.label();
    a.b(lbl_after_abort);
    a.bind(lbl_pop_slow);
    if live_status {
        a.str(RET0, SP, OFF_ARGV + 8);
    }
    if let Some(count) = fixed_reservation {
        let saved = saved_position(a);
        child_slots(a, ARG0, hdr, saved);
        a.mov_imm64(ARG1, count as u64);
    } else {
        a.ldr(ARG0, SP, OFF_CALLEE_SLOTS);
        a.ldr(ARG1, SP, OFF_ARGV);
    }
    a.call_abs(CALL_TMP, jit_free_vm_stack_slots_slow as *const () as usize);
    if live_status {
        a.ldr(RET0, SP, OFF_ARGV + 8);
    }

    a.b(lbl_post_call);
    a.bind(unwind);
    // Drop any owned return value written before a destructor exception unwound!
    a.load_scratch(ARG0, ARG1);
    let lbl_unwind_drop_done = a.label();
    a.uxtb(MJ_SCR0, ARG0);
    a.branch_tag(
        MJ_SCR0,
        abi.scalar_tag_mask,
        MJ_SCR1,
        InMask(lbl_unwind_drop_done),
    );
    a.bl(lbl_stub_drop);
    a.bind(lbl_unwind_drop_done);
    // Exception/exit/bailout escaped from frameless callee!
    if mode.is_frameless() {
        a.b(lbl_exit_frame_done);
    } else {
        // Exit Framed JIT at `do_ip + 1` so `Vm::execute` handles `try/catch` at exact IP!
        a.mov_imm64(RET0, (ucall.do_ip + 1) as u64);
        a.b(lbl_exit_interp);
    }

    if let Some(label) = late_lookup {
        emit_method_pic(a, pinned_tables, label);
        a.b(lbl_arm_ready);
    }
    if is_dynamic_closure
        || (!nested_native && !ucall.produced_tmps.is_empty())
        || lbl_framed_direct.is_some()
    {
        if let Some(lbl_fd) = lbl_framed_direct {
            a.bind(lbl_fd);
            if mode.is_frameless() {
                // An outer shadow chain requires full ordered materialization.
                let hdr = stack_header(a, MJ_SCR0);
                a.ldr(MJ_SCR1, hdr, VM_STACK_FRAMELESS_TOP_OFFSET);
                a.cbnz(MJ_SCR1, lbl_abort);
                a.str(MJ_SCR1, SP, OFF_FL_LINK);
                a.mov_imm64(MJ_SCR1, ucall.do_ip as u64);
                a.str(MJ_SCR1, SP, OFF_FL_LINK + 24);
            }
            if ucall.nested_user_call.is_none() {
                if !shared_sends {
                    prepare_sends(a, pinned_consts, pinned_tables);
                }
                if let Some(dst_tmp) = ucall.allocation() {
                    ucall.allocate(a, dst_tmp);
                    a.cbz(RET0, lbl_abort);
                    a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, dst_tmp, MJ_SCR3);
                    a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
                    a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
                }
            }
            // A direct bridge writes the result only on success. If the
            // bridge takes all temporary sends, no cleanup can observe
            // scratch or change status between return and publication.
            let direct_return = ucall.nested_user_call.is_none()
                && receiver_tmp.is_none()
                && ucall
                    .produced_tmps
                    .iter()
                    .all(|&t| ucall.args.contains(&VirtualArg::Op(Operand::Tmp(t))));
            if !direct_return || mode.is_frameless() {
                a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
            }
            // finish_direct_call only writes after the child has retired
            // successfully. A disjoint, scalar-guarded result can receive
            // that owner directly. Aliases and discarded values still use
            // scratch so that argument moves and cleanup stay ordered.
            let destination = match do_op.result {
                Operand::Tmp(dst)
                    if direct_return
                        && !mode.is_frameless()
                        && assign.is_none()
                        && !result_unused
                        && !ucall.args.contains(&VirtualArg::Op(do_op.result))
                        && ucall.allocation().is_none() =>
                {
                    Some(dst)
                }
                _ => None,
            };
            let stubs = method_stubs(vm, mode.is_frameless()).expect("published method stubs");
            let move_mask = emit_framed_call(a, ucall, do_op.line, destination, stubs.framed_call);
            if mode.is_frameless() {
                let restored = a.label();
                a.ldr(MJ_SCR1, SP, OFF_FL_LINK + 40);
                a.cbz(MJ_SCR1, restored);
                // The framed callee has already released its reservation.
                let zero = a.store_operand(MJ_SCR1, 0);
                a.str(zero, SP, OFF_ARGV);
                a.str(zero, SP, OFF_CALLEE_SLOTS);
                a.b(lbl_resume_parent);
                a.bind(restored);
            }
            if ucall.nested_user_call.is_none() {
                if let Some(dst_tmp) = ucall.allocation() {
                    let lbl_fd_new_ok = a.label();
                    a.cbnz(RET0, lbl_fd_new_ok);
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, dst_tmp, lbl_stub_drop);
                    emit_store_undef(a, abi, MJ_SLOTS, dst_tmp);
                    a.b(lbl_abort);
                    a.bind(lbl_fd_new_ok);
                } else {
                    a.cbz(RET0, lbl_abort);
                }
            }
            // The committed fallback can unwind before it takes the arguments.
            // A successful call has already emptied every temporary send.
            if ucall.nested_user_call.is_some() && move_mask != 0 {
                let taken = a.label();
                a.mov_imm64(MJ_SCR1, METHOD_EXIT_RETURN as u64);
                a.cmp(RET0, MJ_SCR1);
                a.b_cond(Cond::Eq, taken);
                for &arg in &ucall.args {
                    if let VirtualArg::Op(Operand::Tmp(t)) = arg {
                        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(a, abi, MJ_SLOTS, t);
                    }
                }
                a.mov_imm64(RET0, METHOD_EXIT_FRAME_DONE as u64);
                a.bind(taken);
            }
            if direct_return {
                #[cfg(test)]
                if destination.is_some()
                    && let Some(site) = cached
                {
                    // A direct destination bypasses lbl_call_ok.
                    let failed = a.label();
                    a.adds_imm(MJ_SCR3, RET0, 1);
                    a.b_cond(Cond::Ne, failed);
                    super::pic::count_return(a, site);
                    a.bind(failed);
                }
                // A miss has already branched to replay. On unwind the
                // bridge owns any discarded result, so skip scratch cleanup.
                a.adds_imm(RET0, RET0, 1);
                a.b_cond(
                    Cond::Eq,
                    if destination.is_some() {
                        lbl_after_abort
                    } else {
                        lbl_call_ok
                    },
                );
                a.b(lbl_unwind_drop_done);
            } else {
                if !live_status {
                    a.str(RET0, SP, OFF_ARGV + 8);
                }
                a.b(lbl_post_call);
            }
        }
        if is_dynamic_closure {
            a.bind(lbl_abort_post_closure);
            let active_closure_ptr = std::ptr::from_ref(&vm.active_closure_obj) as usize;
            a.ldr(MJ_SCR0, SP, OFF_PREV_CLOSURE);
            a.mov_imm64(MJ_SCR1, active_closure_ptr as u64);
            a.str(MJ_SCR0, MJ_SCR1, 0);
            let hdr = stack_header(a, MJ_SCR1);
            a.str(MJ_SCR0, hdr, VM_STACK_ACTIVE_CLOSURE_OFFSET);
        }
        if !ucall.produced_tmps.is_empty()
            || (ucall.nested_user_call.is_some() && ucall.allocation().is_some())
        {
            a.bind(lbl_abort);
            if ucall.nested_user_call.is_some()
                && let Some(dst_tmp) = ucall.allocation()
            {
                emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, dst_tmp, lbl_stub_drop);
                emit_store_undef(a, abi, MJ_SLOTS, dst_tmp);
            }
            for &t in &ucall.produced_tmps {
                emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                emit_store_undef(a, abi, MJ_SLOTS, t);
            }
        }
        a.b(slow_init);
    }
    a.bind(lbl_after_abort);
    if let Some(done) = leaf_done {
        a.bind(done);
    }
    if let Some(done) = predicate_done {
        a.bind(done);
    }
}

#[test]
fn send_guards_reuse_only_live_proofs() {
    let _request = crate::RequestGuard::begin();
    let _vm = Vm::new();
    let size = |args: &[VirtualArg], producers: &[VirtualInterOp]| {
        let mut a = Assembler::new();
        let miss = a.label();
        emit_send_guards(&mut a, ZvalAbi::get(), &[], args, producers, miss);
        a.bind(miss);
        a.ret();
        a.finish().unwrap().max_len()
    };
    let cv = VirtualArg::Op(Operand::Cv(0));
    let prop = VirtualArg::ThisProp(1);
    let tmp = VirtualArg::Op(Operand::Tmp(2));
    let length = VirtualInterOp::StringLength { src: 0, dst: 2 };
    assert_eq!(size(&[cv, cv], &[]), size(&[cv], &[]));
    assert_eq!(size(&[prop, prop], &[]), size(&[prop], &[]));
    assert!(size(&[prop, VirtualArg::ThisProp(2)], &[]) > size(&[prop], &[]));
    assert_eq!(
        size(&[cv, tmp], std::slice::from_ref(&length)),
        size(&[cv], &[])
    );
    let list = VirtualInterOp::ArrayArgument {
        values: vec![Operand::Tmp(2)],
        dst: 3,
    };
    assert_eq!(size(&[tmp], &[length, list]), size(&[tmp], &[]));
}

#[test]
fn late_positional_receivers_validate_each_signature() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let before = crate::jit::TEST_METHOD_RESOLUTIONS.get();
    assert_eq!(
        vm.run_direct(
            r#"
        class A { function run($a, $b) { return $a + $b; } }
        class B { function run($a, $b, $c = 2) { return $a - $b - $c; } }
        class C { function run($a) { return func_num_args() + $a; } }
        class D { function run(&$a, $b) { $a += $b; return $a; } }
        function maybe($obj, $n) {
            if (!$obj) return 0;
            $result = $obj->run($n, 3);
            return $result * 10 + $n;
        }
        for ($i=0; $i<120; ++$i) maybe(null, $i);
        $a = new A; $b = new B;
        for ($i=0; $i<120; ++$i) $r = maybe($i % 2 ? $a : $b, 6);
        echo $r, ',', maybe($b, 6), ',', maybe(new C, 6), ',', maybe(new D, 6);
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"96,16,86,99");
    assert!(crate::jit::TEST_METHOD_RESOLUTIONS.get() > before);
}
