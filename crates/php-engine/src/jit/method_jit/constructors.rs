//! Plan declared property initializers and direct internal constructor calls.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, Assembler, CALL_TMP, Cond, EmitMode, FuncRef, MJ_SCR0, MJ_SCR1,
    MJ_SLOTS, MJ_THIS, MJ_VM, PinnedTables, RET0, ScalarOps, SlowSite, ZvalAbi,
    emit_guard_scalar_slot, load_fi_or_depth, make_dtor_exit, make_slow, path_base, stack_header,
};
use crate::jit::abi;
use crate::vm::{Call, Frame, fflags};

use super::{
    BLOCKED_OBJ_FLAGS, ClassEntry, ClassId, FuncBody, InitPropsPlan, OpArray, Opcode, Operand, Rc,
    TypeDecl, Vm, ZObj, ZObject, Zval, acc, cflags, is_frameless_eligible, mask,
};

/// A framed caller already exposes its slots. Keep allocation separate
/// from argument evaluation and never replay a committed NEW on an event.
pub(super) extern "C" fn jit_new_pending(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> abi::SlowOpResult {
    if !vm.begin_cached_constructor(fi, ip) {
        return abi::resume_slow_op(vm, fi, ip);
    }
    if vm.jit_has_pending_events() {
        return abi::finish_committed_op(vm, fi, ip);
    }
    abi::SlowOpResult {
        next_ip: ip + 1,
        status: 0,
    }
}

/// Prove that the entire constructor just copies each required argument
/// into the corresponding declared slot. No conversions, hooks, default-value
/// destruction or observable PHP calls may be skipped.
fn simple_param_kind(ty: Option<&TypeDecl>) -> Option<u8> {
    let Some(t) = ty else {
        return Some(0);
    };
    if !t.classes.is_empty() {
        return None;
    }
    match t.mask {
        mask::LONG => Some(1),
        mask::BOOL => Some(2),
        mask::DOUBLE => Some(3),
        mask::STRING => Some(4),
        _ => None,
    }
}

pub(super) fn initializer_plan(ce: &Rc<ClassEntry>) -> Option<InitPropsPlan> {
    initializer_plan_with(ce, simple_param_kind)
}

fn initializer_plan_with(
    ce: &Rc<ClassEntry>,
    param_kind: fn(Option<&TypeDecl>) -> Option<u8>,
) -> Option<InitPropsPlan> {
    let ctor = ce.magic.ctor.as_ref()?;
    let FuncBody::User(oa) = &ctor.body else {
        return None;
    };
    let n = ctor.params.len();
    if !(1..=8).contains(&n)
        || !ce.plain_instantiation
        || !ce.defaults_ready.get()
        || !ce.statics_ready.get()
        || ce.flags & (cflags::DEPRECATED | cflags::NONPLAIN_PROPS | cflags::READONLY) != 0
        || ce.magic.dtor.is_some()
        || ce.slots.len() < n
        || ce.slots.len() > 16
        || !ce.defaults.try_borrow().ok()?.iter().all(|v| {
            matches!(
                v,
                Zval::Undef
                    | Zval::Null
                    | Zval::Bool(_)
                    | Zval::Long(_)
                    | Zval::Double(_)
                    | Zval::Str(_)
            )
        })
        || ctor.scope != Some(ce.id)
        || ctor.visibility() != acc::PUBLIC
        || ctor.hook.is_some()
        || ctor.ret_type.is_some()
        || !is_frameless_eligible(ctor, oa)
        || oa.ops.len() != 3 * n + 1
    {
        return None;
    }
    let mut slots = [0u8; 8];
    let mut kinds = [0u8; 8];
    for (i, param) in ctor.params.iter().enumerate() {
        let recv = &oa.ops[i];
        let assign = &oa.ops[n + 2 * i];
        let data = &oa.ops[n + 2 * i + 1];
        let (Operand::Const(pos), Operand::Const(name)) = (recv.op1, assign.op2) else {
            return None;
        };
        let Zval::Str(name) = oa.literals.get(name as usize)? else {
            return None;
        };
        let prop = ce.props.get(name)?;
        let kind = param_kind(param.ty.as_ref())?;
        if param.default.is_some()
            || param.by_ref
            || recv.code != Opcode::Recv
            || recv.result != Operand::Cv(i as u32)
            || !matches!(oa.literals.get(pos as usize)?, Zval::Long(k) if *k == i as i64 + 1)
            || assign.code != Opcode::AssignObj
            || !assign.op1.is_unused()
            || !assign.result.is_unused()
            || assign.ext != 0
            || data.code != Opcode::OpData
            || data.op1 != recv.result
            || prop.slot as usize >= ce.slots.len()
            || (prop.ty.is_some() && prop.ty != param.ty)
            || (prop.ce != ce.id && prop.visibility() != acc::PUBLIC)
            || prop.is_static()
            || prop.is_readonly()
            || prop.flags & (acc::PRIVATE_SET | acc::PROTECTED_SET | acc::DEPRECATED) != 0
            || prop.has_hooks()
            || prop.is_virtual()
        {
            return None;
        }
        slots[i] = prop.slot as u8;
        kinds[i] = kind;
    }
    let ret = oa.ops.last()?;
    let ce_ptr = Rc::as_ptr(ce) as usize;
    match (ret.code, ret.op1) {
        (Opcode::Return, Operand::Unused) => Some(InitPropsPlan {
            ce_ptr,
            arity: n as u8,
            slots,
            kinds,
        }),
        (Opcode::Return, Operand::Const(k))
            if matches!(oa.literals.get(k as usize)?, Zval::Null) =>
        {
            Some(InitPropsPlan {
                ce_ptr,
                arity: n as u8,
                slots,
                kinds,
            })
        }
        _ => None,
    }
}

struct ExpressionInitializer {
    properties: InitPropsPlan,
    frame_slots: usize,
}

/// The first argument is produced after NEW. Only a straight-line tail
/// of local or literal arguments may follow it. Pass those two borrowed
/// values in registers, keeping the owning temporary in its original slot.
fn expression_plan(
    oa: &OpArray,
    ip: usize,
    send: usize,
    end: usize,
) -> Option<ExpressionInitializer> {
    let ce = oa.cached_class(ip)?;
    let Operand::Tmp(dst) = oa.ops[ip].result else {
        return None;
    };
    let Operand::Tmp(tmp) = oa.ops[send].op1 else {
        return None;
    };
    if dst == tmp
        || end - send > 3
        || oa.ops[ip].jmp as usize != end + 1
        || !oa.ops[end].result.is_unused()
        || oa.ops[send + 1..end]
            .iter()
            .any(|op| matches!(op.op1, Operand::Cv(i) if i == tmp))
    {
        return None;
    }
    let plan = initializer_plan_with(&ce, |ty| match ty {
        Some(t) if t.classes.is_empty() && t.mask == mask::ARRAY => Some(5),
        _ => simple_param_kind(ty),
    })?;
    (plan.arity as usize == end - send).then_some(ExpressionInitializer {
        properties: plan,
        frame_slots: ce.magic.ctor.as_ref()?.op_array()?.num_slots as usize,
    })
}

pub(super) fn begin_initializer(
    a: &mut Assembler,
    vm: &Vm<'_>,
    oa: &OpArray,
    ip: usize,
    send: usize,
    end: usize,
    sites: &mut Vec<SlowSite>,
) -> Option<abi::PendingOuter> {
    let plan = expression_plan(oa, ip, send, end)?;
    let Operand::Tmp(dst) = oa.ops[ip].result else {
        return None;
    };
    let func = oa.cached_class(ip)?.magic.ctor.clone()?;
    let miss = make_slow(a, sites, ip, ip + 1);
    emit_guard_scalar_slot(a, ZvalAbi::get(), MJ_SLOTS, dst, miss);
    super::calls::emit_new(a, plan.properties.ce_ptr, dst);
    a.cbz(RET0, miss);
    let exit = make_dtor_exit(a, sites, ip + 1);
    a.mov_imm64(MJ_SCR0, vm.safepoint.as_ptr() as u64);
    a.ldrb(MJ_SCR1, MJ_SCR0, 0);
    a.cbnz_w(MJ_SCR1, exit);
    // Every exit from here to the first SEND restores the second receiver
    // handle. No producer or allocation is replayed after it commits.
    Some(abi::PendingOuter {
        resume: ip + 1..=send,
        func,
        receiver: abi::PendingReceiver::Constructor(dst),
        literals: Box::default(),
    })
}

pub(super) fn emit_initializer_tail(
    a: &mut Assembler,
    oa: &OpArray,
    init: usize,
    sends: std::ops::Range<usize>,
    dst: u32,
    sites: &mut Vec<SlowSite>,
    tables: &mut PinnedTables,
) -> Option<usize> {
    let std::ops::Range { start: send, end } = sends;
    let plan = expression_plan(oa, init, send, end)?;
    let args = &oa.ops[send..end];
    let miss = make_slow(a, sites, send, end + 1);
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG1, tables.pin(plan) as u64);
    a.slot_addr(ARG2, MJ_SLOTS, dst);
    super::emit_operand_ptr(a, args[0].op1, ARG3);
    for (i, reg) in [(1, ARG4), (2, super::ARG5)] {
        if let Some(arg) = args.get(i) {
            super::emit_operand_ptr(a, arg.op1, reg);
        } else {
            a.mov(reg, ARG2);
        }
    }
    a.call_abs(CALL_TMP, finish_initializer as *const () as usize);
    a.cbz(RET0, miss);
    let exit = make_dtor_exit(a, sites, end + 1);
    a.cmp_imm(RET0, 2);
    a.b_cond(Cond::Eq, exit);
    Some(end + 1)
}

extern "C" fn finish_initializer(
    vm: &Vm<'_>,
    initializer: &ExpressionInitializer,
    receiver: &Zval,
    first: &mut Zval,
    second: &Zval,
    third: &Zval,
) -> usize {
    let Zval::Obj(obj) = receiver else { return 0 };
    let plan = &initializer.properties;
    let ce = obj.ce();
    if Rc::as_ptr(ce) as usize != plan.ce_ptr
        || obj.flags() & BLOCKED_OBJ_FLAGS != 0
        || vm.abandoning
        || vm.jit_has_pending_events()
        || abi::jit_can_inline_leaf(vm, initializer.frame_slots) == 0
    {
        return 0;
    }
    let n = plan.arity as usize;
    let values = [&*first, second, third];
    for (i, value) in values[..n].iter().enumerate() {
        let kind = match value {
            Zval::Null => 0,
            Zval::Long(_) => 1,
            Zval::Bool(_) => 2,
            Zval::Double(_) => 3,
            Zval::Str(_) => 4,
            Zval::Arr(a) if a.has_only_scalars() => 5,
            _ => return 0,
        };
        if (plan.kinds[i] != 0 && plan.kinds[i] != kind)
            || obj.slot_flag(plan.slots[i] as usize) != 0
        {
            return 0;
        }
    }
    // Every assignment is now infallible. Transfer the temporary and
    // acquire shared inputs only after checking the complete signature.
    let mut props = obj.props.borrow_mut();
    props[plan.slots[0] as usize] = std::mem::take(first);
    if n > 1 {
        props[plan.slots[1] as usize] = second.clone();
    }
    if n > 2 {
        props[plan.slots[2] as usize] = third.clone();
    }
    drop(props);
    obj.note_possible_root();
    #[cfg(test)]
    EXPRESSION_INITIALIZERS.set(EXPRESSION_INITIALIZERS.get() + 1);
    1 + usize::from(vm.jit_has_pending_events())
}

#[cfg(test)]
thread_local! {
    static EXPRESSION_INITIALIZERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A single array argument built from consecutive declared property reads.
/// No user code can observe the intermediate array or the constructor frame.
pub(super) struct PropertyListInitializer {
    source: ClassId,
    class: ClassId,
    slot: usize,
    frame_slots: usize,
    reads: Box<[usize]>,
}

pub(super) fn property_list_initializer(
    oa: &OpArray,
    scope: Option<ClassId>,
    ip: usize,
    targets: &[bool],
) -> Option<(PropertyListInitializer, u32, usize)> {
    let new = &oa.ops[ip];
    let (Operand::Const(_), Operand::Tmp(dst)) = (new.op1, new.result) else {
        return None;
    };
    let next = new.jmp as usize;
    let [pairs @ .., send, call] = oa.ops.get(ip + 1..next)? else {
        return None;
    };
    let (pairs, []) = pairs.as_chunks::<2>() else {
        return None;
    };
    if next >= oa.ops.len()
        || !(1..=8).contains(&pairs.len())
        || targets[ip + 1..next].contains(&true)
        || send.code != Opcode::SendVal
        || send.ext & crate::compile::expr::SEND_ARGS != 1
        || !send.op2.is_unused()
        || call.code != Opcode::DoFcall
        || !call.result.is_unused()
    {
        return None;
    }
    let Operand::Tmp(array) = send.op1 else {
        return None;
    };
    if array == dst {
        return None;
    }
    let ce = oa.cached_class(ip)?;
    let ctor = ce.magic.ctor.as_ref()?;
    if ctor.params.len() != 1 {
        return None;
    }
    let plan = initializer_plan_with(&ce, |ty| {
        ty.is_none_or(|t| t.classes.is_empty() && t.mask == mask::ARRAY)
            .then_some(0)
    })?;
    let source = scope?;
    let reads = crate::class::query_class_by_id(source, |owner| {
        if owner.flags & cflags::NONPLAIN_PROPS != 0 || owner.has_internal_property_handlers {
            return None;
        }
        let mut reads = Vec::with_capacity(pairs.len());
        for (i, [fetch, add]) in pairs.iter().enumerate() {
            let (Operand::Const(name), Operand::Tmp(tmp)) = (fetch.op2, fetch.result) else {
                return None;
            };
            let Zval::Str(name) = oa.literals.get(name as usize)? else {
                return None;
            };
            let info = owner.props.get(name)?;
            let expected = if i == 0 {
                Opcode::InitArray
            } else {
                Opcode::AddArrayElement
            };
            if fetch.code != Opcode::FetchObjR
                || !fetch.op1.is_unused()
                || tmp == array
                || tmp == dst
                || info.ce != source
                || info.is_static()
                || info.is_virtual()
                || info.has_hooks()
                || info.flags & acc::DEPRECATED != 0
                || add.code != expected
                || add.ext != 0
                || add.op1 != fetch.result
                || !add.op2.is_unused()
                || add.result != send.op1
            {
                return None;
            }
            reads.push(info.slot as usize);
        }
        Some(reads.into_boxed_slice())
    })??;
    Some((
        PropertyListInitializer {
            source,
            class: ce.id,
            slot: plan.slots[0] as usize,
            frame_slots: ctor.op_array()?.num_slots as usize,
            reads,
        },
        dst,
        next,
    ))
}

pub(super) extern "C" fn jit_new_property_list(
    vm: &Vm<'_>,
    this: &ZObject,
    plan: &PropertyListInitializer,
    out: &mut Zval,
) -> usize {
    if this.ce.id != plan.source
        || this.flags.get() & BLOCKED_OBJ_FLAGS != 0
        || crate::jit::abi::jit_can_inline_leaf(vm, plan.frame_slots) == 0
        || vm.abandoning
        || !crate::mem::has_reference_headroom()
    {
        return 0;
    }
    let Ok(props) = this.props.try_borrow() else {
        return 0;
    };
    for &slot in &plan.reads {
        if this.slot_flag(slot) != 0
            || !matches!(
                props.get(slot),
                Some(Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_))
            )
        {
            return 0;
        }
    }
    // Allocate in opcode order. A growing object store can consume the
    // initial headroom. Recheck before INIT_ARRAY, whose packed storage
    // and header need at most one small-allocation chunk and one slab.
    let _infallible = crate::mem::infallible();
    let object = ZObj::from_defaults_owned(crate::class::class_by_id(plan.class));
    if crate::mem::overflow_pending() || !crate::mem::has_reference_headroom() {
        return 0;
    }
    // Like INIT_ARRAY followed by up to seven appends, this allocates
    // exactly one minimum-sized packed buffer before the array header.
    let list =
        crate::array::ZArray::from_exact_values(plan.reads.iter().map(|&slot| props[slot].clone()));
    object.props.borrow_mut()[plan.slot] = Zval::arr(list);
    // The array contains no collectable values. Only the extra constructor
    // receiver would enqueue a possible root on return.
    object.note_possible_root();
    *out = Zval::Obj(object);
    1 + usize::from(vm.safepoint.get() != 0)
}

pub(super) fn builtin_ctor(ce: &ClassEntry) -> Option<&FuncRef> {
    let native = ce.builtin?;
    let ctor = ce.magic.ctor.as_ref()?;
    (ce.flags & (cflags::NOT_INSTANTIABLE | cflags::DEPRECATED) == 0
        && !native.no_new
        && native.ctor_error.is_none()
        && ctor.visibility() == acc::PUBLIC
        && ctor.flags & (acc::DEPRECATED | acc::ABSTRACT | acc::STATIC) == 0
        && matches!(ctor.body, FuncBody::Builtin(_)))
    .then_some(ctor)
}

enum Input {
    Method(u32),
    Local(u32),
    Literal(u32),
    Property {
        owner: ClassId,
        slot: usize,
        tmp: Option<u32>,
    },
}

pub(super) struct BuiltinConstructor {
    ip: usize,
    next: usize,
    dst: u32,
    class: ClassId,
    inputs: Box<[Input]>,
    meta: usize,
}

#[repr(usize)]
enum Status {
    Miss,
    Done,
    Arguments,
    Send,
    Events,
    Unwound,
}

impl BuiltinConstructor {
    pub(super) fn analyze(
        oa: &OpArray,
        ip: usize,
        scope: Option<ClassId>,
        targets: &[bool],
    ) -> Option<Self> {
        use crate::compile::expr::{SEND_ARGS, SEND_VAL_EX};
        let new = &oa.ops[ip];
        let (Operand::Const(_), Operand::Tmp(dst)) = (new.op1, new.result) else {
            return None;
        };
        let ce = oa.cached_class(ip)?;
        let ctor = builtin_ctor(&ce)?;
        let next = new.jmp as usize;
        let [sends @ .., call] = oa.ops.get(ip + 1..next)? else {
            return None;
        };
        if next >= oa.ops.len()
            || targets[ip + 1..next].contains(&true)
            || call.code != Opcode::DoFcall
            || !call.result.is_unused()
            || call.ext & crate::compile::stmt::RESULT_UNUSED == 0
        {
            return None;
        }
        let mut args = sends;
        let mut inputs = Vec::new();
        while !args.is_empty() {
            if inputs.len() == 2 || ctor.arg_by_ref(inputs.len()) {
                return None;
            }
            let (input, send, rest) = match args {
                [init, inner, send]
                    if inputs.is_empty()
                        && init.code == Opcode::InitMethodCall
                        && init.op1.is_unused()
                        && matches!(init.op2, Operand::Const(_))
                        && init.ext & !super::METHOD_NAME_LOWERCASE != 0
                        && inner.code == Opcode::DoFcall
                        && inner.ext & crate::compile::stmt::RESULT_UNUSED == 0
                        && let Operand::Tmp(tmp) = inner.result
                        && tmp != dst
                        && send.code == Opcode::SendVarEx
                        && send.op1 == inner.result
                        && send.op2.is_unused()
                        && send.ext == (crate::compile::expr::SEND_FROM_CALL | 1) =>
                {
                    inputs.push(Input::Method(tmp));
                    break;
                }
                [read, send, rest @ ..]
                    if read.code == Opcode::FetchObjR
                        && read.op1.is_unused()
                        && read.result == send.op1
                        && let Operand::Tmp(tmp) = read.result
                        && tmp != dst =>
                {
                    (Self::property(oa, scope?, read.op2, Some(tmp))?, send, rest)
                }
                [base, read, send, rest @ ..]
                    if base.code == Opcode::PathBegin
                        && base.ext == path_base::THIS
                        && base.op1.is_unused()
                        && read.code == Opcode::PathObj
                        && read.op1 == Operand::Path
                        && send.code == Opcode::SendVarEx
                        && send.op1 == Operand::Path =>
                {
                    (Self::property(oa, scope?, read.op2, None)?, send, rest)
                }
                [send, rest @ ..] => (
                    match send.op1 {
                        Operand::Cv(i) => Input::Local(i),
                        Operand::Const(i) => Input::Literal(i),
                        _ => return None,
                    },
                    send,
                    rest,
                ),
                [] => unreachable!(),
            };
            if !matches!(
                send.code,
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
            ) || !send.op2.is_unused()
                || send.ext & !(SEND_ARGS | SEND_VAL_EX) != 0
                || send.ext & SEND_ARGS != inputs.len() as u32 + 1
            {
                return None;
            }
            inputs.push(input);
            args = rest;
        }
        Some(Self {
            ip,
            next,
            dst,
            class: ce.id,
            inputs: inputs.into_boxed_slice(),
            meta: 0,
        })
    }

    fn property(oa: &OpArray, owner: ClassId, name: Operand, tmp: Option<u32>) -> Option<Input> {
        let Operand::Const(i) = name else { return None };
        let Zval::Str(name) = &oa.literals[i as usize] else {
            return None;
        };
        crate::class::query_class_by_id(owner, |ce| {
            let prop = ce.props.get(name)?;
            (!ce.has_internal_property_handlers
                && !prop.is_static()
                && !prop.has_hooks()
                && !prop.is_virtual()
                && prop.flags & acc::DEPRECATED == 0
                && (prop.ce == owner || prop.visibility() == acc::PUBLIC))
                .then_some(Input::Property {
                    owner,
                    slot: prop.slot as usize,
                    tmp,
                })
        })?
    }

    pub(super) fn emit(
        mut self,
        a: &mut Assembler,
        control: &ScalarOps<'_>,
        sites: &mut Vec<SlowSite>,
        tables: &mut PinnedTables,
        pending: Option<&mut Vec<abi::PendingOuter>>,
    ) -> Option<usize> {
        let Self { ip, next, dst, .. } = self;
        let nested = matches!(&*self.inputs, [Input::Method(_)]);
        if let EmitMode::Frameless { meta_ptr, .. } = control.mode {
            let pending = pending?;
            if pending.iter().any(|p| p.resume.contains(&ip)) {
                return None;
            }
            // An argument guard may fail *after* allocation. Restore the
            // pending receiver from NEW's result without allocating again.
            let ce = control.oa.cached_class(ip)?;
            pending.push(abi::PendingOuter {
                resume: ip + 1..=if nested { next - 2 } else { ip + 1 },
                func: builtin_ctor(&ce)?.clone(),
                receiver: abi::PendingReceiver::Constructor(dst),
                literals: Box::default(),
            });
            self.meta = meta_ptr;
        }
        let miss = make_slow(a, sites, ip, ip + 1);
        let args = make_dtor_exit(a, sites, ip + 1);
        let events = make_dtor_exit(a, sites, next);
        if control.mode.is_frameless() {
            // A callback must see every suspended caller. A deeper chain
            // still needs the ordinary outermost-first materializer.
            let hdr = stack_header(a, MJ_SCR0);
            a.ldr(
                MJ_SCR1,
                hdr,
                crate::kernel::stack::VM_STACK_FRAMELESS_TOP_OFFSET,
            );
            a.cbnz(MJ_SCR1, miss);
        }
        let abi = ZvalAbi::get();
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, miss);
        for input in &self.inputs {
            if let Input::Property { tmp: Some(tmp), .. } | Input::Method(tmp) = input {
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, *tmp, MJ_SCR1);
                a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
                a.b_cond(Cond::Ne, miss);
            }
        }
        a.mov(ARG0, MJ_VM);
        load_fi_or_depth(a, ARG1);
        a.mov_imm64(ARG2, tables.pin(self) as u64);
        a.mov(ARG3, MJ_SLOTS);
        a.mov(ARG4, MJ_THIS);
        a.call_abs(CALL_TMP, jit_new_builtin as *const () as usize);
        a.cmp_imm(RET0, Status::Done as u16);
        a.b_cond(Cond::Eq, control.labels[next]);
        a.cbz(RET0, miss);
        a.cmp_imm(RET0, Status::Arguments as u16);
        a.b_cond(Cond::Eq, args);
        if nested {
            let send = make_dtor_exit(a, sites, next - 2);
            a.cmp_imm(RET0, Status::Send as u16);
            a.b_cond(Cond::Eq, send);
        }
        a.cmp_imm(RET0, Status::Events as u16);
        a.b_cond(Cond::Eq, events);
        a.b(control.exit_frame_done);
        Some(next)
    }

    fn send(&self, vm: &mut Vm<'_>, fi: usize, call: &mut Call) -> Option<()> {
        let state: &mut crate::vm::VmState = vm;
        let caller = &state.frames[fi];
        // Validate the complete prefix before cloning a single value. No
        // borrow or extra array owner survives into parameter parsing.
        let props = if self
            .inputs
            .iter()
            .any(|i| matches!(i, Input::Property { .. }))
        {
            let this = caller.this.as_ref()?;
            if this.flags() & BLOCKED_OBJ_FLAGS != 0 {
                return None;
            }
            Some(this.props.try_borrow().ok()?)
        } else {
            None
        };
        let mut values = [&Zval::Undef; 2];
        for (dst, input) in values.iter_mut().zip(&self.inputs) {
            let v = match *input {
                Input::Method(_) => unreachable!(),
                Input::Local(i) => &caller.slots[i as usize],
                Input::Literal(i) => &caller.func.op_array()?.literals[i as usize],
                Input::Property { owner, slot, .. } => {
                    let this = caller.this.as_ref()?;
                    if this.ce().id != owner || this.slot_flag(slot) != 0 {
                        return None;
                    }
                    props.as_ref()?.get(slot)?
                }
            };
            if matches!(v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
                return None;
            }
            *dst = v;
        }
        for v in &values[..self.inputs.len()] {
            call.push_positional(&mut state.slot_pool, (*v).clone());
        }
        Some(())
    }

    // A method result transfers its owner to SEND. Resolve against the live
    // receiver and lexical scope only after allocation. A declined entry
    // has not run PHP and can resume at INIT_METHOD_CALL.
    fn method_argument(&self, vm: &mut Vm<'_>, fi: usize, tmp: u32) -> Status {
        use crate::jit::FramelessCallOutcome;
        let frame = &vm.frames[fi];
        let Some(this) = &frame.this else {
            return Status::Arguments;
        };
        let oa = frame.oa().unwrap();
        let site = oa.ops[self.ip + 1].ext & !super::METHOD_NAME_LOWERCASE;
        let ce = this.ce();
        let Some(index) = oa.method_cache.get_scoped(site, ce.id, frame.scope()) else {
            return Status::Arguments;
        };
        let Some((_, method)) = ce.methods.get_index(index) else {
            return Status::Arguments;
        };
        let Some(body) = method.op_array() else {
            return Status::Arguments;
        };
        if ce.has_internal_handlers
            || vm.depth >= 24
            || vm.const_expr_loc.is_some()
            || method.is_static()
            || method.hook.is_some()
            || method.trait_scope.is_some()
            || method.required != 0
            || method.returns_ref()
            || method.flags
                & (acc::ABSTRACT
                    | acc::DEPRECATED
                    | acc::NODISCARD
                    | acc::CTOR
                    | acc::CLOSURE
                    | acc::FAKE_CLOSURE)
                != 0
            || !vm.can_enter_direct_call()
            || !vm.can_omit_prefix_frame()
        {
            return Status::Arguments;
        }
        let scope = method.scope;
        let receiver = this.clone();
        let method = method.clone();
        let body = body.clone();
        let send = self.next - 2;
        vm.frames[fi].ip = send as u32;
        // The scoped caller breaks the native link chain. Bound recursive
        // argument evaluation like other synchronous JIT child entries.
        vm.depth += 1;
        let outcome = body.jit().try_call_frameless_sends(
            vm,
            fi,
            send,
            &method,
            &body,
            scope,
            Some(receiver),
            true,
            0,
            &[],
        );
        vm.depth -= 1;
        match outcome {
            FramelessCallOutcome::Skipped(receiver) => {
                if let Some(o) = receiver {
                    o.drop_borrow();
                }
                vm.frames[fi].ip = self.ip as u32 + 1;
                Status::Arguments
            }
            FramelessCallOutcome::Unwound => Status::Send,
            FramelessCallOutcome::Returned(value) => {
                if vm.jit_has_pending_events() {
                    vm.frames[fi].slots[tmp as usize] = value;
                    Status::Send
                } else {
                    let state: &mut crate::vm::VmState = vm;
                    state.frames[fi]
                        .calls
                        .last_mut()
                        .unwrap()
                        .push_positional(&mut state.slot_pool, value);
                    Status::Done
                }
            }
        }
    }

    fn invoke(&self, vm: &mut Vm<'_>, fi: usize) -> Status {
        let ce = crate::class::class_by_id(self.class);
        let ctor = ce.magic.ctor.as_ref().unwrap();
        vm.frames[fi].ip = self.ip as u32 + 1;
        let Some(object) = vm.instantiate(&ce) else {
            return Status::Events;
        };
        vm.frames[fi].slots[self.dst as usize] = Zval::Obj(object.clone());
        let mut call = Call::new(ctor.clone());
        call.is_ctor = true;
        call.called_scope = Some(ce.id);
        call.this = Some(object);
        let status = if vm.jit_has_pending_events() {
            Status::Arguments
        } else if let [Input::Method(tmp)] = &*self.inputs {
            vm.push_call(fi, call);
            let status = self.method_argument(vm, fi, *tmp);
            if vm.frames.len() != fi + 1 {
                return Status::Unwound;
            }
            call = vm.frames[fi].calls.pop().unwrap();
            status
        } else if self.send(vm, fi, &mut call).is_some() {
            Status::Done
        } else {
            Status::Arguments
        };
        if !matches!(status, Status::Done) {
            if self.meta == 0 {
                vm.push_call(fi, call);
            } else {
                // The pending call is reconstructed from the live result.
                call.this.take().unwrap().drop_borrow();
            }
            return status;
        }
        vm.frames[fi].ip = self.next as u32;
        // The scoped builtin arm installs CTOR, the called scope, strictness
        // and the actual argument count before ZPP or any reentrant code.
        #[cfg(test)]
        if self.meta == 0 {
            FRAMED_CTORS.set(FRAMED_CTORS.get() + 1);
        } else {
            FRAMELESS_CTORS.set(FRAMELESS_CTORS.get() + 1);
        }
        vm.do_call(fi, call, Operand::Unused, true, false);
        if vm.frames.len() == fi + 1 && vm.safepoint.get() & crate::safepoint::DTORS != 0 {
            vm.run_dtors_safe();
        }
        if vm.frames.len() != fi + 1 {
            Status::Unwound
        } else if vm.jit_has_pending_events() {
            Status::Events
        } else {
            Status::Done
        }
    }
}

/// The native entry owns the complete slot range until this helper returns.
/// A builtin can inspect its caller (including during object creation), so
/// expose the activation only for the duration of the call. Move the values
/// back before resuming native code or taking a committed side exit.
unsafe extern "C" fn jit_new_builtin(
    vm: &mut Vm<'_>,
    info: usize,
    plan: &BuiltinConstructor,
    slots: *mut Zval,
    this: *const ZObject,
) -> Status {
    if !vm.can_enter_direct_call()
        || !vm.can_omit_prefix_frame()
        || vm.exiting
        || vm.bailout
        || vm.abandoning
        || !crate::mem::has_reference_headroom()
    {
        return Status::Miss;
    }
    if plan.meta == 0 {
        return if vm.frames.len() == info + 1 {
            plan.invoke(vm, info)
        } else {
            Status::Unwound
        };
    }
    // SAFETY: the pinned plan and metadata belong to the same live entry.
    let meta = unsafe { &*(plan.meta as *const abi::FramelessMeta) };
    let nargs = (info >> 32) as u16 as u32;
    if meta.func.is_closure()
        || (info & !abi::BORROWED_THIS) >> 48 != 0
        || nargs as usize > meta.func.num_params()
        || vm.active_closure_obj != 0
    {
        return Status::Miss;
    }
    let fi = vm.frames.len();
    let owned = vm
        .jit_pending_receiver
        .as_ref()
        .is_some_and(|(p, _)| *p == slots as usize);
    let receiver = if this.is_null() {
        None
    } else if owned {
        vm.jit_pending_receiver.take().map(|(_, o)| o)
    } else {
        // SAFETY: the native caller keeps its receiver alive throughout.
        let Some(o) = crate::object::object_by_handle(unsafe { (*this).handle }) else {
            return Status::Miss;
        };
        if o.as_ptr() != this {
            o.drop_borrow();
            return Status::Miss;
        }
        Some(o)
    };
    let mut frame = Frame::with_slots_and_scope(
        meta.func.clone(),
        crate::value_buffer::ValueBuffer::undef(meta.num_slots as usize),
        meta.scope.as_ref().map(|ce| ce.id),
    );
    frame.set_called_scope(receiver.as_ref().map(|o| o.ce().id).or(frame.scope()));
    frame.this = receiver;
    frame.num_args = nargs;
    frame.flags = fflags::NESTED;
    if info & abi::BORROWED_THIS != 0 {
        frame.flags |= fflags::BORROWED_THIS;
    }
    if let Some(parent) = vm.frames.last_mut() {
        if info as u32 != 0 {
            parent.ip = info as u32;
        }
        frame.call_line = parent.line();
    }
    // SAFETY: the entry reserved exactly num_slots initialized values, with
    // no extra arguments on this path. No PHP borrow spans the invocation.
    let locals = unsafe { std::slice::from_raw_parts_mut(slots, meta.num_slots as usize) };
    frame.slots.swap_with_slice(locals);
    vm.frames.push(frame);
    let status = plan.invoke(vm, fi);
    if vm.frames.len() != fi + 1 {
        return Status::Unwound;
    }
    vm.frames[fi].slots.swap_with_slice(locals);
    if let Some(o) = vm.frames[fi].this.take() {
        if owned {
            vm.jit_pending_receiver = Some((slots as usize, o));
        } else {
            o.drop_borrow();
        }
    }
    vm.pop_or_recycle_frame_used(fi, 0);
    status
}

#[cfg(test)]
thread_local! {
    static FRAMED_CTORS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FRAMELESS_CTORS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(test)]
mod tests {
    use super::super::collect_jump_targets;
    use super::*;

    #[test]
    fn builtin_constructors_preserve_owners_and_caller_frames() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let framed = FRAMED_CTORS.get();
        let frameless = FRAMELESS_CTORS.get();
        let script = include_str!("../../../../../tests/cases/jit/r60_jit_arch_constructors.php");
        assert_eq!(vm.run_direct(script.strip_prefix("<?php").unwrap()), 0);
        assert_eq!(
            vm.take_output(),
            b"180:0:3:2024-01-02
array(2) packed refcount(2){
  [0]=>
  object(stdClass)#2 (0) refcount(4){
  }
  [1]=>
  int(2)
}
4722
__toString/__construct/dated
2020-07-05
__construct/fixed
__construct/fixed
181:read/viaMethod
8
Typed property Collection::$items must not be accessed before initialization
"
        );
        assert!(FRAMED_CTORS.get() - framed > 100);
        assert!(FRAMELESS_CTORS.get() - frameless > 700);
        let class = &vm.classes[b"collection".as_slice()];
        for name in ["viamethod", "emptylist", "fixed", "dated"] {
            let jit = class.methods[name.as_bytes()].op_array().unwrap().jit();
            assert_ne!(jit.frameless_entry.get(), 0, "{name}");
            let state = jit.frameless_state.borrow();
            let crate::jit::FramelessState::Compiled(f) = &*state else {
                panic!("{name}")
            };
            assert_eq!(f.meta.exit_score.get(), 0, "{name}");
        }
    }

    #[test]
    fn iterable_property_constructor_stays_frameless() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let start = FRAMELESS_CTORS.get();
        assert_eq!(
            vm.run_direct(
                r#"
            class Items implements IteratorAggregate {
                private array $items = [3, 5];
                function getIterator(): Traversable { return new \ArrayIterator($this->items); }
            }
            $items = new Items;
            for ($i = 0; $i < 180; ++$i) {
                $sum = 0;
                foreach ($items as $item) $sum += $item;
            }
            echo $sum;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"8");
        assert!(FRAMELESS_CTORS.get() - start > 150);
        let jit = vm.classes[b"items".as_slice()].methods[b"getiterator".as_slice()]
            .op_array()
            .unwrap()
            .jit();
        assert_ne!(jit.frameless_entry.get(), 0);
        assert_eq!(jit.frameless_pause.get(), 0);
        let state = jit.frameless_state.borrow();
        let crate::jit::FramelessState::Compiled(f) = &*state else {
            panic!("missing native entry")
        };
        assert_eq!(f.meta.exit_score.get(), 0);
    }

    #[test]
    fn packed_property_arguments_preserve_values_and_fallbacks() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Values {
                public function __construct(public array $items) {}
            }
            class Source {
                public string $label = "left";
                public mixed $item = 42;
                function values() { return new Values([$this->label, $this->item, $this->label]); }
            }
            class Child extends Source {
                public string $label { get { echo "get:"; return "right"; } }
            }
            $s = new Source;
            for ($i = 0; $i < 256; ++$i) $v = $s->values();
            echo implode(',', $v->items), ':';
            $alias = &$s->item;
            $alias = 7;
            $v = $s->values();
            $alias = 9;
            echo $v->items[1], ':', $s->values()->items[1], ':';
            $alias = new stdClass;
            echo (int)($s->values()->items[1] === $alias), ':';
            echo implode(',', (new Child)->values()->items), ':';
            unset($s->label);
            try { $s->values(); } catch (Error $e) { echo "uninitialized"; }
        "#
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            b"left,42,left:7:9:1:get:get:right,42,right:uninitialized"
        );
        let source = &vm.classes[b"source".as_slice()];
        let oa = source.methods[b"values".as_slice()].op_array().unwrap();
        let (plan, _, _) =
            property_list_initializer(oa, Some(source.id), 0, &collect_jump_targets(oa)).unwrap();
        assert_eq!(&*plan.reads, &[0, 1, 0]);
    }
}

#[test]
fn pending_constructors_keep_earlier_arguments_and_failed_receivers() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
            class Record {
                function __construct(public $first, public array $row, public $last) {}
            }
            class Checked {
                function __construct($n) {
                    if ($n < 0) throw new Exception('bad');
                }
                function __destruct() { echo 'd'; }
            }
            function assemble($n, $change) {
                return new Record($n, [$change($n), $n], $n);
            }
            $bump = static function (&$n) { return ++$n; };
            for ($i = 0; $i < 160; ++$i) $row = assemble($i, $bump);
            echo $row->first, '/', implode(',', $row->row), '/', $row->last, '/';
            $type = Record::class;
            $copy = new $type(1, $row->row, 3);
            echo $copy->first, $copy->last, '/';
            $n = -2; try { new Checked($bump($n)); } catch (Throwable $e) { echo $e->getMessage(); }
            "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"159/160,160/160/13/bad");
}

#[test]
fn expression_initializer_moves_array_and_checks_later_arguments_before_writing() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let before = EXPRESSION_INITIALIZERS.get();
    assert_eq!(
        vm.run_direct(
            r#"
            class Row {
                function __construct(public array $a, public int $b, public $c) {}
            }
            function buildRow($x, $y) {
                return new Row([$x, $x + 1], $y, '!');
            }
            for ($i = 0; $i < 160; ++$i) $r = buildRow($i, $i);
            echo implode(',', $r->a), '/', $r->b, $r->c;
            try { buildRow(1, []); } catch (TypeError $e) { echo '/bad'; }
            echo '/', buildRow(1, '3')->b;
            class Source {
                public $n = 0;
                function next() { return ++$this->n; }
            }
            function nextRow($s, $b) {
                return new Row([$s->next()], $b, '?');
            }
            $s = new Source;
            for ($i = 0; $i < 100; ++$i) $r = nextRow($s, 3);
            try { nextRow($s, []); } catch (TypeError $e) { echo '/', $s->n; }
            echo '/', nextRow($s, 1)->a[0];
            "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"159,160/159!/bad/3/101/102");
    assert!(EXPRESSION_INITIALIZERS.get() - before > 100);
}
