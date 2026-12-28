//! Inline one-argument methods and backed property setters. A plan describes
//! one successful path. Misses retain both the receiver and the original SEND
//! or OP_DATA, including when the setter would coerce or throw.

use crate::class::{ClassEntry, ClassId, PropInfo};
use crate::func::{FuncRef, acc};
use crate::object::{ZObject, oflags};
use crate::opcode::{LeafPlan, METHOD_NAME_LOWERCASE, OpArray, Opcode, Operand, fetch_class};
use crate::types::{TypeDecl, mask};
use crate::vm::{
    Vm, calls::accepts_plain_object, execute::can_release_slot, typecheck::plain_type_mask_pub,
};
use crate::zval::Zval;

pub(super) struct Setter {
    pub(super) receiver: Option<u32>,
    pub(super) value: Operand,
    pub(super) result: Option<u32>,
    pub(super) fluent: bool,
    pub(super) next: usize,
    pub(super) plan: StorePlan,
}

pub(super) struct StorePlan {
    class: ClassId,
    slot: usize,
    frame_slots: usize,
    plain_mask: u32,
    accepted_class: std::cell::Cell<ClassId>,
    parameter: Option<TypeDecl>,
    property: Option<TypeDecl>,
    hook: bool,
    condition: Option<(usize, bool)>,
    release_receiver: bool,
}

impl Setter {
    pub(super) fn analyze(
        oa: &OpArray,
        ip: usize,
        scope: Option<ClassId>,
        targets: &[bool],
        frameless: bool,
    ) -> Option<Self> {
        let op = &oa.ops[ip];
        match op.code {
            Opcode::InitMethodCall if op.ext & !METHOD_NAME_LOWERCASE != 0 => {
                let [send, call, ..] = &oa.ops[ip + 1..] else {
                    return None;
                };
                if call.code != Opcode::DoFcall
                    || !matches!(
                        send.code,
                        Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                    )
                    || !send.op2.is_unused()
                    || send.ext & crate::compile::expr::SEND_ARGS != 1
                    || !matches!(
                        send.op1,
                        Operand::Cv(_) | Operand::Const(_) | Operand::Tmp(_)
                    )
                    || targets[ip + 1..=ip + 2].contains(&true)
                {
                    return None;
                }
                let receiver = match op.op1 {
                    Operand::Unused => None,
                    Operand::Cv(cv) => Some(cv),
                    _ => return None,
                };
                let result = match call.result {
                    Operand::Unused => None,
                    Operand::Tmp(_) if call.ext & crate::compile::stmt::RESULT_UNUSED != 0 => None,
                    Operand::Tmp(dst) => Some(dst),
                    _ => return None,
                };
                let site = op.ext & !METHOD_NAME_LOWERCASE;
                let (id, index) = oa.method_cache.get_named(site)?;
                if oa.method_cache.get_scoped(site, id, scope) != Some(index) {
                    return None;
                }
                crate::class::query_class_by_id(id, |ce| {
                    let (_, func) = ce.methods.get_index(index)?;
                    let body = func.op_array()?;
                    let LeafPlan::SetThisProp { return_this, .. } = body.leaf_plan() else {
                        return None;
                    };
                    let Operand::Const(ci) = body.ops[1].op2 else {
                        return None;
                    };
                    let Zval::Str(name) = &body.literals[ci as usize] else {
                        return None;
                    };
                    let info = ce.props.get(name)?;
                    if info.has_hooks()
                        || func.hook.is_some()
                        || func.ret_type.as_ref().is_some_and(|ty| {
                            if return_this {
                                ty.mask & (mask::STATIC | mask::OBJECT | mask::MIXED) == 0
                                    && !crate::vm::calls::accepts_plain_object(ty, ce, None)
                            } else {
                                !ty.is_void() && !ty.allows_null() && !ty.is_mixed()
                            }
                        })
                    {
                        return None;
                    }
                    let mut plan = StorePlan::new(ce, info, func)?;
                    plan.release_receiver = receiver.is_some() || (return_this && result.is_none());
                    Some(Self {
                        receiver,
                        value: send.op1,
                        result,
                        fluent: return_this,
                        next: ip + 3,
                        plan,
                    })
                })?
            }
            // Only a real caller lets us inspect the current hook stack.
            Opcode::AssignObj
                if !frameless
                    && op.op1.is_unused()
                    && op.ext == 0
                    && op.jmp != 0
                    && op.result.is_unused() =>
            {
                let data = oa.ops.get(ip + 1)?;
                if data.code != Opcode::OpData
                    || targets[ip + 1]
                    || !matches!(
                        data.op1,
                        Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_)
                    )
                {
                    return None;
                }
                let id = scope?;
                let (slot, accepted) = oa.property_cache.get_write(op.jmp, id, scope)?;
                if accepted.mask != 0 || accepted.classes.is_some() {
                    return None;
                }
                crate::class::query_class_by_id(id, |ce| {
                    let info = ce.slots.get(slot)?;
                    let setter = info.hooks[1].as_ref()?;
                    let mut plan = StorePlan::new(ce, info, setter)?;
                    plan.condition = backing_path(ce, info, setter)?;
                    Some(Self {
                        receiver: None,
                        value: data.op1,
                        result: None,
                        fluent: false,
                        next: ip + 2,
                        plan,
                    })
                })?
            }
            _ => None,
        }
    }
}

impl StorePlan {
    fn new(ce: &ClassEntry, info: &PropInfo, func: &FuncRef) -> Option<Self> {
        let body = func.op_array()?;
        let [param] = &*func.params else { return None };
        if ce.has_internal_handlers
            || info.ce != ce.id
            || func.scope != Some(ce.id)
            || info.is_static()
            || info.is_virtual()
            || info.is_readonly()
            || info.flags & acc::DEPRECATED != 0
            || func.flags
                & (acc::STATIC
                    | acc::CTOR
                    | acc::ABSTRACT
                    | acc::DEPRECATED
                    | acc::NODISCARD
                    | acc::RETURN_REFERENCE)
                != 0
            || func.is_closure()
            || param.by_ref
            || param.variadic
            || body.is_generator
            || !body.try_catch.is_empty()
            || !body.auto_globals.is_empty()
            || body.ops.first()?.result != Operand::Cv(0)
        {
            return None;
        }
        let hook = func.hook.is_some();
        // A value must pass both declarations without coercion. Resolve
        // builtin types once. Class and callable checks need the live object.
        let plain_mask = [param.ty.as_ref(), info.ty.as_ref()]
            .into_iter()
            .flatten()
            .filter(|ty| !ty.is_mixed())
            .fold(mask::ANY, |bits, ty| bits & ty.mask);
        Some(Self {
            class: ce.id,
            slot: info.slot as usize,
            frame_slots: body.num_slots as usize,
            plain_mask,
            accepted_class: std::cell::Cell::new(0),
            parameter: param.ty.clone(),
            property: (param.ty != info.ty).then(|| info.ty.clone()).flatten(),
            hook,
            condition: None,
            release_receiver: hook,
        })
    }

    #[inline]
    fn accepts(&self, value: &Zval) -> bool {
        let Zval::Obj(obj) = value else {
            return !value.is_undef() && self.plain_mask & plain_type_mask_pub(value) != 0;
        };
        let ce = obj.ce();
        self.plain_mask & mask::OBJECT != 0
            || (ce.id != 0 && self.accepted_class.get() == ce.id)
            || self.accepts_uncached(ce)
    }

    #[inline(never)]
    fn accepts_uncached(&self, ce: &ClassEntry) -> bool {
        // Cache only the intersection. A parameter hit alone says nothing
        // about a narrower property declaration.
        let accepted = [&self.parameter, &self.property]
            .into_iter()
            .flatten()
            .all(|ty| ty.is_mixed() || accepts_plain_object(ty, ce, None));
        if accepted {
            self.accepted_class.set(ce.id);
        }
        accepted
    }

    // Ordinary setter methods never need to inspect the hook stack or
    // borrow a static property. Keep both checks off their store path.
    #[inline(never)]
    fn hook_allowed(&self, vm: &Vm<'_>, receiver: &ZObject) -> bool {
        let frames = &vm.frames;
        let recent = &frames[frames.len().saturating_sub(8)..];
        if recent.iter().rev().any(|f| f.func.hook.is_some()) {
            return false;
        }
        self.condition.is_none_or(|(slot, expected)| {
            matches!(receiver.ce.statics[slot].try_borrow().as_deref(), Ok(Zval::Bool(b)) if *b == expected)
        })
    }
}

/// Follow a straight backing write, or a forward branch that skips the
/// entire side path. Read only a plain boolean from a lexical static cell.
fn backing_path(
    ce: &ClassEntry,
    info: &PropInfo,
    setter: &FuncRef,
) -> Option<Option<(usize, bool)>> {
    let body = setter.op_array()?;
    let ops = &body.ops;
    if !matches!(&setter.hook, Some((name, true)) if name == &info.name)
        || !setter.ret_type.as_ref().is_some_and(TypeDecl::is_void)
        || ops.first()?.code != Opcode::Recv
    {
        return None;
    }
    let (at, guard) = if ops.get(1)?.code == Opcode::FetchStaticPropR {
        let read = &ops[1];
        let Operand::Const(index) = read.op2 else {
            return None;
        };
        let Zval::Str(name) = &body.literals[index as usize] else {
            return None;
        };
        let prop = ce.props.get(name)?;
        if !read.op1.is_unused()
            || read.ext != fetch_class::SELF
            || !matches!(read.result, Operand::Tmp(_))
            || !ce.statics_ready.get()
            || !prop.is_static()
            || prop.ce != ce.id
            || prop.flags & acc::DEPRECATED != 0
        {
            return None;
        }
        let invert = ops.get(2)?.code == Opcode::BoolNot;
        if invert && (ops[2].op1 != read.result || !matches!(ops[2].result, Operand::Tmp(_))) {
            return None;
        }
        let pos = 2 + usize::from(invert);
        let branch = ops.get(pos)?;
        if !matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz)
            || branch.op1 != ops[pos - 1].result
            || branch.jmp as usize <= pos
        {
            return None;
        }
        (
            branch.jmp as usize,
            Some((prop.slot as usize, (branch.code == Opcode::JmpNz) ^ invert)),
        )
    } else {
        (1, None)
    };
    let [write, data, ret, ..] = ops.get(at..)? else {
        return None;
    };
    let Operand::Const(index) = write.op2 else {
        return None;
    };
    (write.code == Opcode::AssignObj
        && write.op1.is_unused()
        && write.ext == 0
        && write.result.is_unused()
        && matches!(&body.literals[index as usize], Zval::Str(name) if name == &info.name)
        && data.code == Opcode::OpData
        && data.op1 == Operand::Cv(0)
        && ret.code == Opcode::Return
        && (ret.op1.is_unused()
            || matches!(ret.op1, Operand::Const(i) if body.literals[i as usize].is_null())))
    .then_some(guard)
}

/// # Safety
/// The receiver must be backed by a live ZObj owner for the entire call,
/// including when recording its address in the collector's root buffer.
pub(super) unsafe extern "C" fn jit_store(
    vm: &Vm<'_>,
    receiver: &ZObject,
    value: &Zval,
    plan: &StorePlan,
) -> usize {
    if receiver.ce.id != plan.class
        || receiver.flags.get() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0
        || receiver.slot_flag(plan.slot) != 0
        || !plan.accepts(value)
        || super::abi::jit_can_inline_leaf(vm, plan.frame_slots) == 0
        || vm.const_expr_loc.is_some()
        || (plan.hook && !plan.hook_allowed(vm, receiver))
    {
        return 0;
    }
    let Ok(mut props) = receiver.props.try_borrow_mut() else {
        return 0;
    };
    let Some(old) = props.get_mut(plan.slot) else {
        return 0;
    };
    // Scalars and strings need no collector checks. For object-to-object
    // stores keep the tag in place and avoid a retain/release on self-copy.
    if crate::vm::execute::slot_is_safe_overwrite(old) {
        super::abi::overwrite_scalar_slot(old, crate::kernel::vec::clone_slot(value));
    } else if !can_release_slot(old) {
        return 0;
    } else if let (Zval::Obj(dst), Zval::Obj(src)) = (&mut *old, value) {
        if !crate::object::ZObj::ptr_eq(dst, src) {
            std::mem::replace(dst, src.clone()).drop_borrow();
        }
    } else {
        let displaced = std::mem::replace(old, crate::kernel::vec::clone_slot(value));
        super::abi::release_guarded_slot(displaced);
    }
    drop(props);
    // The omitted parameter and explicit receiver would each release a
    // non-final owner. Preserve their order in the collector's root buffer.
    if let Zval::Obj(obj) = value
        && obj.gc_idx.get() == 0
        && obj.flags() & oflags::FREE_CALLED == 0
    {
        obj.note_possible_root();
    }
    if plan.release_receiver
        && receiver.gc_idx.get() == 0
        && receiver.flags.get() & oflags::FREE_CALLED == 0
    {
        // SAFETY: the caller retains its CV or implicit receiver through the store.
        unsafe { super::abi::jit_note_obj_possible_root(receiver) };
    }
    #[cfg(test)]
    TEST_STORES.set(TEST_STORES.get() + 1);
    1
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_STORES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
