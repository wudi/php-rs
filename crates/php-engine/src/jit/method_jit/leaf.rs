//! Resolve and lower guarded no-argument returns for both method tiers.

use super::call_result::{Assignment, guard_output};
use super::{
    ARG0, ARG1, Assembler, BLOCKED_OBJ_FLAGS, CALL_TMP, ClassId, Cond, FuncBody, FuncRef, HashMap,
    InMask, Label, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SCR5, MJ_SLOTS, MJ_THIS, MJ_VM,
    OFF_SCRATCH_ZVAL, Op, OpArray, OpArrayRef, Opcode, Operand, OutsideMask, PinnedTables, RET0,
    RET1, SP, SlowSite, UserCallReceiver, Vm, Zval, ZvalAbi, acc, dispatch::InstanceTargets,
    emit_guard_return_tag, emit_retain_plain, emit_store_undef, emit_subtype_check,
    jit_note_obj_possible_root, oflags, plain_tag_mask, request::leaf_context_stub,
    resolve_single_type_class_id, stack_header, type_decl_fast_tag_mask,
};
use crate::jit::abi;

/// A pure 0-arg leaf method/function body that can be inlined directly into
/// both Framed and Frameless JIT callers with zero frame or stack overhead.
#[derive(Clone)]
enum InlinedLeafBody {
    /// `return $this->prop;` (plain declared instance property, no hooks).
    ThisPropRead {
        prop_slot: usize,
        /// A null value takes the method's general path.
        non_null: bool,
        /// Plain value tags accepted without conversion, or None for mixed.
        required_tag_mask: Option<u32>,
        /// A resolved class or interface is an alternative to the plain tags.
        return_class: Option<ClassId>,
    },
    /// `return <const>;` (inline-copyable literal, no side effects).
    ConstReturn([u64; 2]),
}

#[derive(Clone)]
struct InlinedLeafArm {
    ce_id: Option<ClassId>,
    body: InlinedLeafBody,
}

#[derive(Clone)]
pub(super) struct InlinedLeafCall {
    pub(super) max_slots: u32,
    pub(super) do_ip: usize,
    pub(super) receiver: UserCallReceiver,
    arms: Vec<InlinedLeafArm>,
}

impl InlinedLeafCall {
    /// A temporary receiver must be retired exactly once. Never consume
    /// it during speculative argument evaluation, which may be replayed.
    /// A conditional getter also needs the original call on its cold edge.
    pub(super) fn needs_call_fallback(&self) -> bool {
        matches!(self.receiver, UserCallReceiver::Tmp(_))
            || self.arms.iter().any(|arm| {
                matches!(
                    arm.body,
                    InlinedLeafBody::ThisPropRead { non_null: true, .. }
                )
            })
    }
}

/// Follow only the non-null edge of a getter. Both ?? and ??= jump
/// over their entire fallback expression, including any writes or calls.
/// A missing, null or indirect value must execute the original method.
fn non_null_getter_verification(oa: &OpArray) -> Option<bool> {
    if let [first, test, ..] = &*oa.ops
        && first.code == Opcode::FetchObjIs
        && first.op1.is_unused()
        && matches!(first.op2, Operand::Const(_))
        && matches!(first.result, Operand::Tmp(_))
        && test.code == Opcode::Coalesce
        && test.op1 == first.result
        && matches!(test.result, Operand::Tmp(_))
        && test.jmp > 1
    {
        return getter_return_verification(oa.ops.get(test.jmp as usize..)?, test.result);
    }
    let [first, test, branch, second, tail @ ..] = &*oa.ops else {
        return None;
    };
    let name = |op: &Op| {
        let (Opcode::FetchObjR, Operand::Unused, Operand::Const(i), Operand::Tmp(_)) =
            (op.code, op.op1, op.op2, op.result)
        else {
            return None;
        };
        let Zval::Str(name) = oa.literals.get(i as usize)? else {
            return None;
        };
        Some(name)
    };
    let null = if test.op1 == first.result {
        test.op2
    } else if test.op2 == first.result {
        test.op1
    } else {
        return None;
    };
    if !matches!(null, Operand::Const(i) if matches!(oa.literals.get(i as usize), Some(Zval::Null)))
        || !matches!(test.result, Operand::Tmp(_))
        || branch.op1 != test.result
        || !matches!(
            (test.code, branch.code),
            (Opcode::IsNotIdentical, Opcode::JmpZ) | (Opcode::IsIdentical, Opcode::JmpNz)
        )
        || name(first)? != name(second)?
    {
        return None;
    }
    getter_return_verification(tail, second.result)
}

pub(super) fn getter_return_verification(tail: &[Op], result: Operand) -> Option<bool> {
    match tail {
        [ret, ..] if ret.code == Opcode::Return && ret.op1 == result => Some(false),
        [verify, ret, ..]
            if verify.code == Opcode::VerifyReturnType
                && verify.op1 == result
                && matches!(verify.result, Operand::Tmp(_))
                && ret.code == Opcode::Return
                && ret.op1 == verify.result =>
        {
            Some(true)
        }
        _ => None,
    }
}

pub(super) fn plain_property_slot(
    ce: &crate::class::ClassEntry,
    func: &FuncRef,
    oa: &OpArrayRef,
    read: &Op,
) -> Option<usize> {
    let cache_slot = read.ext;
    if cache_slot == 0 {
        return None;
    }
    // An eagerly compiled getter can read its own declared slot without
    // ever filling the VM cache. The receiver guard also covers subclasses
    // that share the declaration. A redeclaration or a shadowing property
    // needs the VM's scoped lookup, even when its offset happens to match.
    oa.property_cache
        .get(cache_slot, ce.id, func.scope)
        .or_else(|| {
            let Operand::Const(i) = read.op2 else {
                return None;
            };
            let Zval::Str(name) = oa.literals.get(i as usize)? else {
                return None;
            };
            let prop = ce.props.get(name)?;
            (func.scope == Some(prop.ce)
                && crate::class::PropInfoRef::ptr_eq(ce.slots.get(prop.slot as usize)?, prop)
                && !ce.has_internal_property_handlers
                && prop.flags & acc::DEPRECATED == 0
                && !prop.has_hooks()
                && !prop.is_static()
                && !prop.is_virtual())
            .then_some(prop.slot as usize)
        })
}

/// Classify a 0-arg user method/function into an inlineable pure leaf body.
fn classify_inlined_leaf(
    vm: &Vm<'_>,
    ce: Option<&crate::class::ClassEntry>,
    func: &FuncRef,
    oa: &OpArrayRef,
) -> Option<InlinedLeafBody> {
    if oa.is_generator
        || !oa.auto_globals.is_empty()
        || !oa.try_catch.is_empty()
        || func.hook.is_some()
        || func.is_closure()
        || func.num_params() != 0
        || func.flags
            & (acc::CTOR | acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD | acc::RETURN_REFERENCE)
            != 0
    {
        return None;
    }
    // The compiler can append a missing-return epilogue. Only the first
    // reachable return matters. Never bypass a coercion or implicit verifier.
    let literal = oa.constant_return().or_else(|| {
        let [verify, ret, ..] = &*oa.ops else {
            return None;
        };
        let Operand::Const(index) = verify.op1 else {
            return None;
        };
        let value = oa.literals.get(index as usize)?;
        (verify.code == Opcode::VerifyReturnType
            && matches!(verify.result, Operand::Tmp(_))
            && ret.code == Opcode::Return
            && ret.op1 == verify.result
            && crate::vm::calls::accepts_plain_value_cached(func.ret_type.as_ref()?, value, None))
        .then_some(value)
    });
    // Embed only non-owning values. Strings need a real clone on every return.
    let abi = ZvalAbi::get();
    if let Some(value) = literal {
        let words = match value {
            Zval::Null => abi.raw_null,
            Zval::Bool(true) => abi.raw_bool_true,
            Zval::Bool(false) => abi.raw_bool_false,
            Zval::Long(n) => [abi.raw_long_tag_word, *n as u64],
            Zval::Double(n) => [abi.raw_double_tag_word, n.to_bits()],
            _ => return None,
        };
        return Some(InlinedLeafBody::ConstReturn(words));
    }
    // Use the same successful return edge as the VM. A verifier produces
    // its own temporary and the compiler can append an unreachable epilogue.
    let ce = ce?;
    let (verify_ret, non_null) = match oa.leaf_plan() {
        crate::opcode::LeafPlan::GetThisProp { verify_ret, .. } => (verify_ret, false),
        _ => (non_null_getter_verification(oa)?, true),
    };
    let prop_slot = plain_property_slot(ce, func, oa, oa.ops.first()?)?;
    let mut return_class = None;
    let required_tag_mask = if verify_ret {
        let ty = func.ret_type.as_ref()?;
        if ty.is_mixed() {
            None
        } else {
            if !ty.classes.is_empty() {
                return_class = Some(resolve_single_type_class_id(vm, func.scope, ty)?);
            }
            let tags = type_decl_fast_tag_mask(abi, ty);
            if tags == 0 && return_class.is_none() {
                return None;
            }
            Some(tags)
        }
    } else {
        None
    };
    Some(InlinedLeafBody::ThisPropRead {
        prop_slot,
        non_null,
        required_tag_mask,
        return_class,
    })
}

/// Pre-analyze 0-arg pure leaf calls (`InitMethodCall` / `InitStaticMethodCall` / `Init[Ns]FcallByName` + `DoFcall`)
/// that can be inlined directly into BOTH Framed and Frameless JIT callers.
pub(super) fn analyze_inlined_leaf_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    jump_targets: &[bool],
    cold_sites: &mut Vec<u32>,
) -> HashMap<usize, InlinedLeafCall> {
    let ops = &oa.ops;
    let mut out = HashMap::new();
    let mut i = 0usize;
    while i + 1 < ops.len() {
        if ops[i + 1].code != Opcode::DoFcall || jump_targets[i + 1] {
            i += 1;
            continue;
        }
        let do_op = &ops[i + 1];
        if !matches!(do_op.result, Operand::Tmp(_) | Operand::Unused) {
            i += 1;
            continue;
        }
        let op = &ops[i];
        let mut max_slots = 0;
        let (receiver, arms): (UserCallReceiver, Vec<InlinedLeafArm>) = match op.code {
            Opcode::InitMethodCall if op.ext != 0 => {
                let recv = match op.op1 {
                    Operand::Unused => UserCallReceiver::This,
                    Operand::Cv(cv) => UserCallReceiver::Cv(cv),
                    Operand::Tmp(tmp) if op.op1 != do_op.result => UserCallReceiver::Tmp(tmp),
                    _ => {
                        i += 1;
                        continue;
                    }
                };
                let targets = InstanceTargets::resolve(oa, op, scope_id, expected_this_ce);
                let mut resolved = Vec::with_capacity(targets.arms.len());
                for (ce, method) in &targets.arms {
                    if !method.is_static()
                        && let FuncBody::User(body) = &method.body
                        && let Some(leaf) = classify_inlined_leaf(vm, Some(ce), method, body)
                    {
                        max_slots = max_slots.max(body.num_slots);
                        resolved.push(InlinedLeafArm {
                            ce_id: Some(ce.id),
                            body: leaf,
                        });
                    }
                }
                // Mixed sites need the ordinary call plan for non-leaf arms.
                if resolved.is_empty() || resolved.len() != targets.arms.len() {
                    if targets.cold {
                        cold_sites.push(i as u32);
                    }
                    i += 1;
                    continue;
                }
                (recv, resolved)
            }
            // Relative targets require the live frame's scope and called scope.
            Opcode::InitStaticMethodCall if op.jmp != 0 && !op.op1.is_unused() => {
                let entries = oa.static_method_cache.entries_at(op.jmp);
                if entries.is_empty() {
                    cold_sites.push(i as u32);
                    i += 1;
                    continue;
                }
                if entries.len() != 1 {
                    i += 1;
                    continue;
                }
                let (ce_id, method_idx) = entries[0];
                let Some(arm) = crate::class::query_class_by_id(ce_id, |ce| {
                    let (_, m) = ce.methods.get_index(method_idx)?;
                    if m.flags & acc::STATIC != 0
                        && m.scope == Some(ce.id)
                        && let FuncBody::User(callee_oa) = &m.body
                        && let Some(body @ InlinedLeafBody::ConstReturn(_)) =
                            classify_inlined_leaf(vm, None, m, callee_oa)
                    {
                        max_slots = callee_oa.num_slots;
                        Some(InlinedLeafArm { ce_id: None, body })
                    } else {
                        None
                    }
                })
                .flatten() else {
                    i += 1;
                    continue;
                };
                (UserCallReceiver::None, vec![arm])
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                let Some(func) = oa.cached_function(i) else {
                    cold_sites.push(i as u32);
                    i += 1;
                    continue;
                };
                let FuncBody::User(callee_oa) = &func.body else {
                    i += 1;
                    continue;
                };
                let Some(body @ InlinedLeafBody::ConstReturn(_)) =
                    classify_inlined_leaf(vm, None, &func, callee_oa)
                else {
                    i += 1;
                    continue;
                };
                max_slots = callee_oa.num_slots;
                (
                    UserCallReceiver::None,
                    vec![InlinedLeafArm { ce_id: None, body }],
                )
            }
            _ => {
                i += 1;
                continue;
            }
        };
        out.insert(
            i,
            InlinedLeafCall {
                max_slots,
                do_ip: i + 1,
                receiver,
                arms,
            },
        );
        i += 2;
    }
    out
}

/// Read the live contiguous tail, even inside a loop or after a callback.
pub(super) fn emit_leaf_capacity(a: &mut Assembler, slots: u32, miss: Label) {
    debug_assert!(slots <= 128);
    if slots != 0 {
        let hdr = stack_header(a, MJ_SCR0);
        a.cbz(hdr, miss);
        a.ldp_slot(MJ_SCR1, MJ_SCR2, hdr, 0, MJ_SCR3);
        a.add_imm(MJ_SCR1, MJ_SCR1, slots as u16);
        a.cmp(MJ_SCR1, MJ_SCR2);
        a.b_cond(Cond::Hi, miss);
    }
}

pub(super) fn emit_leaf_guard(
    a: &mut Assembler,
    vm: &Vm<'_>,
    slots: u32,
    miss: Label,
    checked: Option<Label>,
) {
    if slots > 128 {
        debug_assert!(checked.is_none());
        a.mov(ARG0, MJ_VM);
        a.mov_imm64(ARG1, slots as u64);
        a.call_abs(CALL_TMP, abi::jit_can_inline_leaf as *const () as usize);
        a.cbz(RET0, miss);
    } else {
        let ready = checked.unwrap_or_else(|| a.label());
        if let Some(entry) = leaf_context_stub(vm) {
            a.call_abs(CALL_TMP, entry);
        } else {
            a.mov(ARG0, MJ_VM);
            a.call_abs(CALL_TMP, abi::jit_leaf_context as *const () as usize);
        }
        a.cbz(RET0, miss);
        a.bind(ready);
        emit_leaf_capacity(a, slots, miss);
    }
}

/// Resolve the object into SCR1 and its exact class ID into SCR0.
pub(super) fn emit_receiver<const SPECULATIVE: bool>(
    a: &mut Assembler,
    abi: &ZvalAbi,
    receiver: UserCallReceiver,
    slow_init: Label,
) {
    match receiver {
        UserCallReceiver::None => {}
        UserCallReceiver::This => {
            a.cbz(MJ_THIS, slow_init);
            a.mov(MJ_SCR1, MJ_THIS);
        }
        UserCallReceiver::Cv(obj_cv) | UserCallReceiver::Tmp(obj_cv) => {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, obj_cv, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
            a.b_cond(Cond::Ne, slow_init);
            a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, obj_cv, MJ_SCR3);
            if matches!(receiver, UserCallReceiver::Tmp(_)) {
                debug_assert!(!SPECULATIVE);
                // A final release can run a destructor before the caller
                // receives the result. Keep that edge in the ordinary call.
                a.ldr(MJ_SCR2, MJ_SCR1, 0);
                a.cmp_imm(MJ_SCR2, 1);
                a.b_cond(Cond::Ls, slow_init);
            }
            a.add_imm(MJ_SCR1, MJ_SCR1, abi.zobj_rc_delta as u16);
            if SPECULATIVE {
                // An aborted argument must not publish a new GC root.
                a.ldr_w(MJ_SCR0, MJ_SCR1, abi.zobj_gc_idx_off);
                a.cbz_w(MJ_SCR0, slow_init);
            }
        }
        _ => unreachable!(),
    }

    if receiver != UserCallReceiver::None {
        a.ldr(MJ_SCR0, MJ_SCR1, abi.zobj_ce_off);
        a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
    }
}

/// Validate the live receiver before borrowing its property table in SCR1.
pub(super) fn emit_property_base(a: &mut Assembler, abi: &ZvalAbi, slow_init: Label) {
    a.ldr_w(MJ_SCR2, MJ_SCR1, abi.zobj_flags_off);
    a.mov_imm64(MJ_SCR3, BLOCKED_OBJ_FLAGS as u64);
    a.tst_w(MJ_SCR2, MJ_SCR3);
    a.b_cond(Cond::Ne, slow_init);
    a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_props_borrow_off);
    a.cbnz(MJ_SCR2, slow_init);
    a.ldrb(MJ_SCR2, MJ_SCR1, abi.zobj_props_tag_off);
    let lbl_heap = a.label();
    let lbl_got_props = a.label();
    a.cmp_w_imm(MJ_SCR2, 5);
    a.b_cond(Cond::Eq, lbl_heap);
    a.cbz_w(MJ_SCR2, slow_init);
    a.add_imm(MJ_SCR1, MJ_SCR1, abi.zobj_props_inline_off as u16);
    a.b(lbl_got_props);
    a.bind(lbl_heap);
    a.ldr(MJ_SCR1, MJ_SCR1, abi.zobj_props_ptr_off);
    a.bind(lbl_got_props);
}

/// The destination is already guarded by the caller. A miss in an argument
/// expression unwinds speculative temporaries and replays the outer INIT.
pub(super) fn emit_inlined_leaf_call<const SPECULATIVE: bool>(
    a: &mut Assembler,
    abi: &ZvalAbi,
    leaf: &InlinedLeafCall,
    used: bool,
    slow_init: Label,
    lbl_stub_clone: Label,
    pinned_tables: &mut PinnedTables,
) {
    emit_receiver::<SPECULATIVE>(a, abi, leaf.receiver, slow_init);
    let lbl_done = a.label();
    for (idx, arm) in leaf.arms.iter().enumerate() {
        let lbl_next = if idx + 1 < leaf.arms.len() {
            a.label()
        } else {
            slow_init
        };
        if let Some(ce_id) = arm.ce_id {
            a.cmp_u32(MJ_SCR0, ce_id, MJ_SCR3);
            a.b_cond(Cond::Ne, lbl_next);
        }
        match &arm.body {
            InlinedLeafBody::ConstReturn(raw) => {
                if used {
                    a.mov_imm64(RET0, raw[0]);
                    a.mov_imm64(RET1, raw[1]);
                }
            }
            InlinedLeafBody::ThisPropRead {
                prop_slot,
                non_null,
                required_tag_mask,
                return_class,
            } => {
                emit_property_base(a, abi, slow_init);
                a.ldp_slot(RET0, RET1, MJ_SCR1, *prop_slot as u32, MJ_SCR3);
                // Check defined, non-ref, and optional return type tag mask.
                a.uxtb(MJ_SCR3, RET0);
                if *non_null {
                    // The first read would release a temporary before the
                    // return. Leave arrays and unrooted objects to that path.
                    let accepted =
                        plain_tag_mask(abi) & !((1 << abi.tag_null) | (1 << abi.tag_arr));
                    a.branch_tag(MJ_SCR3, accepted, MJ_SCR4, OutsideMask(slow_init));
                }
                if let Some(class) = return_class {
                    let valid = a.label();
                    if let Some(tags) = required_tag_mask
                        && *tags != 0
                    {
                        a.branch_tag(MJ_SCR3, *tags, MJ_SCR4, InMask(valid));
                    }
                    a.cmp_w_imm(MJ_SCR3, abi.tag_obj as u16);
                    a.b_cond(Cond::Ne, slow_init);
                    a.ldr(MJ_SCR4, RET1, abi.zobj_rc_delta + abi.zobj_ce_off);
                    a.ldr_w(MJ_SCR4, MJ_SCR4, abi.ce_rc_id_off);
                    a.cmp_u32(MJ_SCR4, *class, MJ_SCR5);
                    a.b_cond(Cond::Eq, valid);
                    // A subtype or interface match needs the inheritance table.
                    a.stp(RET0, RET1, SP, OFF_SCRATCH_ZVAL as i32);
                    emit_subtype_check(a, abi, RET1, MJ_SCR4, *class, pinned_tables);
                    a.cbz(RET0, slow_init);
                    a.load_scratch(RET0, RET1);
                    a.uxtb(MJ_SCR3, RET0);
                    a.bind(valid);
                } else {
                    emit_guard_return_tag(a, abi, *required_tag_mask, slow_init);
                }
                if used {
                    if SPECULATIVE || *non_null {
                        // An abort drops the speculative copy. For an object
                        // that release must also be invisible to the collector.
                        let plain = a.label();
                        a.cmp_w_imm(MJ_SCR3, abi.tag_obj as u16);
                        a.b_cond(Cond::Ne, plain);
                        a.ldr_w(MJ_SCR4, RET1, abi.zobj_rc_delta + abi.zobj_gc_idx_off);
                        a.cbz_w(MJ_SCR4, slow_init);
                        a.bind(plain);
                    }
                    if let Some(tags) = required_tag_mask {
                        let object = u32::from(return_class.is_some()) << abi.tag_obj;
                        emit_retain_plain(a, abi, tags | object);
                    } else if *non_null {
                        emit_retain_plain(a, abi, plain_tag_mask(abi));
                    } else {
                        // A mixed return can still contain a resource.
                        let cloned = a.label();
                        a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR4, InMask(cloned));
                        a.bl(lbl_stub_clone);
                        a.bind(cloned);
                    }
                } else {
                    // Discarding an owned result can notify the collector.
                    a.branch_tag(
                        MJ_SCR3,
                        abi.scalar_tag_mask,
                        MJ_SCR4,
                        OutsideMask(slow_init),
                    );
                }
            }
        }
        if idx + 1 < leaf.arms.len() {
            a.b(lbl_done);
            a.bind(lbl_next);
        }
    }
    a.bind(lbl_done);
}

/// The normal ASSIGN remains an entry point for a slow call, a reference
/// destination or a receiver that still needs GC bookkeeping.
pub(super) struct LeafResult {
    tmp: Option<u32>,
    receiver: UserCallReceiver,
    next: usize,
    assign: Option<Assignment>,
}

impl InlinedLeafCall {
    fn assignment(&self, oa: &OpArray) -> Option<Assignment> {
        // A mixed getter may produce a resource. Only omit the result
        // guard if every successful arm already proved a plain value.
        Assignment::after(&oa.ops, &oa.literals, self.do_ip).filter(|_| self.returns_plain())
    }

    pub(super) fn returns_plain(&self) -> bool {
        self.arms.iter().all(|arm| {
            !matches!(
                arm.body,
                InlinedLeafBody::ThisPropRead {
                    non_null: false,
                    required_tag_mask: None,
                    ..
                }
            )
        })
    }

    pub(super) fn guard_result(
        &self,
        a: &mut Assembler,
        abi: &ZvalAbi,
        oa: &OpArray,
        tmp: Option<u32>,
        miss: Label,
    ) -> LeafResult {
        let assign = self.assignment(oa);
        if let Some(slot) = tmp {
            guard_output(a, abi, slot, assign, miss);
        }
        LeafResult {
            tmp,
            receiver: self.receiver,
            next: self.do_ip + 1,
            assign,
        }
    }
}

impl LeafResult {
    /// The helper has already initialized the result. Only the receiver
    /// retirement and possible GC root registration remain.
    pub(super) fn stored(call: &super::VirtualUserCall) -> Self {
        Self {
            tmp: None,
            receiver: call.receiver,
            next: call.do_ip + 1,
            assign: None,
        }
    }

    pub(super) fn publish(
        self,
        a: &mut Assembler,
        abi: &ZvalAbi,
        labels: &[Label],
        slow_sites: &mut Vec<SlowSite>,
        drop_slot: Label,
    ) {
        if let Some(tmp) = self.tmp
            && self.assign.is_none()
        {
            a.stp_slot(RET0, RET1, MJ_SLOTS, tmp, MJ_SCR3);
        }
        if let UserCallReceiver::Cv(cv) | UserCallReceiver::Tmp(cv) = self.receiver {
            // No PHP code runs between the receiver guard and this read.
            // Keep the return pair live even where ARG0 aliases RET0.
            let rooted = a.label();
            a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, cv, MJ_SCR3);
            if matches!(self.receiver, UserCallReceiver::Tmp(_)) {
                // The return pair now owns its copy, even for a self link.
                // Reload the count after that retain. SCR2 can alias RET1.
                a.ldr(MJ_SCR4, MJ_SCR1, 0);
                a.sub_imm(MJ_SCR4, MJ_SCR4, 1);
                a.str(MJ_SCR4, MJ_SCR1, 0);
                emit_store_undef(a, abi, MJ_SLOTS, cv);
            }
            a.ldr_w(MJ_SCR3, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_gc_idx_off);
            a.cbnz_w(MJ_SCR3, rooted);
            a.ldr_w(MJ_SCR3, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_flags_off);
            a.mov_imm64(MJ_SCR4, oflags::FREE_CALLED as u64);
            a.tst_w(MJ_SCR3, MJ_SCR4);
            a.b_cond(Cond::Ne, rooted);
            if let Some(tmp) = self.tmp
                && self.assign.is_some()
            {
                a.stp_slot(RET0, RET1, MJ_SLOTS, tmp, MJ_SCR3);
            }
            a.add_imm(ARG0, MJ_SCR1, abi.zobj_rc_delta as u16);
            a.call_abs(CALL_TMP, jit_note_obj_possible_root as *const () as usize);
            if self.assign.is_some() {
                a.b(labels[self.next]);
            }
            a.bind(rooted);
        }
        if let Some(plan) = self.assign {
            plan.publish::<true>(a, abi, labels, slow_sites, drop_slot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::collect_jump_targets;
    use super::*;

    #[test]
    fn cold_inherited_getters_require_the_same_declaration() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            class Owner {
                public int $number = 4;
                function number(): int { return $this->number; }
            }
            class Shared extends Owner { public int $other { get => 1; } }
            class Replaced extends Owner { public int $number = 7; }
            class Hooked extends Owner { public int $number { get => $this->number + 1; } }
        "#
            ),
            0
        );
        let method = &vm.classes[b"owner".as_slice()].methods[b"number".as_slice()];
        let body = method.op_array().unwrap();
        for (name, eligible) in [("shared", true), ("replaced", false), ("hooked", false)] {
            let ce = &vm.classes[name.as_bytes()];
            let plan = classify_inlined_leaf(&vm, Some(ce), method, body);
            assert_eq!(plan.is_some(), eligible, "{name}");
        }
    }

    #[test]
    fn chained_getters_retire_shared_receivers_after_retaining_the_result() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Link {
                public Link $next;
                function next(): Link { return $this->next; }
            }
            function follow($a) {
                $result = $a->next->next();
                return $result;
            }
            $a = new Link;
            $a->next = $a;
            for ($i = 0; $i < 200; ++$i) $b = follow($a);
            echo (int)($b === $a);
            $other = new Link;
            $a->next = $other;
            $other->next = $a;
            echo (int)(follow($a) === $a);
            $weak = WeakReference::create($other);
            unset($a->next, $other);
            echo (int)($weak->get() === null);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"111");
        let oa = vm.functions[b"follow".as_slice()].op_array().unwrap();
        let leaves = analyze_inlined_leaf_calls(
            &vm,
            oa,
            None,
            None,
            &collect_jump_targets(oa),
            &mut Vec::new(),
        );
        let leaf = leaves.values().next().unwrap();
        assert!(matches!(leaf.receiver, UserCallReceiver::Tmp(_)));
        assert!(leaf.needs_call_fallback());
        assert!(leaf.assignment(oa).is_some());
    }

    #[test]
    fn typed_getters_can_feed_assignments_after_keyed_fetches() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Row {
                function __construct(public string $value) {}
                function read(): string { return $this->value; }
                function mixedRead() { return $this->value; }
            }
            function collectRows($rows, &$alias, $bind) {
                static $visits = 0;
                ++$visits;
                if ($bind) $value =& $alias;
                foreach ($rows as $key => $row) {
                    $value = $row->read();
                    $other = $row->mixedRead();
                }
                return $key . $value . $other;
            }
            $rows = [new Row("a"), new Row("b")];
            for ($i = 0; $i < 180; ++$i) $v = collectRows($rows, $alias, false);
            echo $v, collectRows(new ArrayIterator($rows), $alias, true), $alias;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"1bb1bbb");
        let oa = vm.functions[b"collectrows".as_slice()].op_array().unwrap();
        let leaves = analyze_inlined_leaf_calls(
            &vm,
            oa,
            None,
            None,
            &collect_jump_targets(oa),
            &mut Vec::new(),
        );
        assert_eq!(leaves.len(), 2);
        for leaf in leaves.values() {
            assert_eq!(leaf.assignment(oa).is_some(), leaf.returns_plain());
        }
        assert_eq!(
            leaves.values().filter(|leaf| leaf.returns_plain()).count(),
            1
        );
    }

    #[test]
    fn inline_getter_checks_the_non_null_edge_and_return_type() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Item {}
            class Box {
                public mixed $cached = null;
                function get(): Item {
                    if ($this->cached !== null) return $this->cached;
                    echo "init:";
                    return $this->cached = new Item;
                }
                function other() {
                    if ($this->cached !== null) return $this->different;
                    return null;
                }
            }
            function readBox($box) { return $box->get(); }
            $box = new Box;
            for ($i = 0; $i < 200; ++$i) readBox($box);
            $box->cached = null;
            readBox($box);
            $box->cached = false;
            try { readBox($box); } catch (TypeError $e) { echo "type"; }
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"init:init:type");
        let oa = vm.functions[b"readbox".as_slice()].op_array().unwrap();
        let leaves = analyze_inlined_leaf_calls(
            &vm,
            oa,
            None,
            None,
            &collect_jump_targets(oa),
            &mut Vec::new(),
        );
        assert!(
            leaves
                .values()
                .any(|leaf| leaf.arms.iter().any(|arm| matches!(
                    arm.body,
                    InlinedLeafBody::ThisPropRead {
                        non_null: true,
                        return_class: Some(_),
                        ..
                    }
                )))
        );
        let ce = &vm.classes[b"box".as_slice()];
        let other = &ce.methods[b"other".as_slice()];
        assert!(classify_inlined_leaf(&vm, Some(ce), other, other.op_array().unwrap()).is_none());
    }

    #[test]
    fn typed_leaf_arguments_preserve_dispatch_and_verification() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            interface Item {}
            class A implements Item {}
            class B implements Item {}
            class Box {
                function __construct(public mixed $item) {}
                function get(): ?Item { return $this->item; }
                function ready(): bool { return true; }
                static function emptyItem(): ?self { return null; }
            }
            class Other {
                function __construct(public mixed $value) {}
                function get(): ?Item { return $this->value; }
                function ready(): bool { return false; }
            }
            class Late extends Box {
                function get(): ?Item { echo "late:"; return new B; }
            }
            function kind(?Item $item) {
                return $item === null ? 1 : ($item instanceof A ? 2 : 3);
            }
            function readBox($box) {
                return kind($box->get()) + (int)$box->ready() + (int)(Box::emptyItem() !== null);
            }
            function readItem($box) { return $box->get(); }
            $a = new Box(new A);
            $b = new Other(new B);
            $sum = 0;
            for ($i = 0; $i < 200; ++$i) {
                $box = $i % 2 ? $a : $b;
                $sum += readBox($box);
                if (readItem($box) !== $box->get()) echo "wrong";
            }
            echo $sum, ':';
            $a->item = null;
            echo readBox($a), ':', readBox(new Late(null)), ':';
            $alias = &$a->item;
            $alias = new B;
            echo readBox($a), ':';
            $alias = 1;
            try { readBox($a); } catch (TypeError $e) { echo "type"; }
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"600:2:late:4:4:type");
        let oa = vm.functions[b"readitem".as_slice()].op_array().unwrap();
        let leaves = analyze_inlined_leaf_calls(
            &vm,
            oa,
            None,
            None,
            &collect_jump_targets(oa),
            &mut Vec::new(),
        );
        assert!(
            leaves
                .values()
                .any(|leaf| leaf.arms.iter().all(|arm| matches!(
                    arm.body,
                    InlinedLeafBody::ThisPropRead {
                        return_class: Some(_),
                        ..
                    }
                )))
        );
        let oa = vm.functions[b"readbox".as_slice()].op_array().unwrap();
        let leaves = analyze_inlined_leaf_calls(
            &vm,
            oa,
            None,
            None,
            &collect_jump_targets(oa),
            &mut Vec::new(),
        );
        assert!(leaves.values().any(|leaf| {
            leaf.arms
                .iter()
                .any(|arm| matches!(arm.body, InlinedLeafBody::ConstReturn(_)))
        }));
    }
}
