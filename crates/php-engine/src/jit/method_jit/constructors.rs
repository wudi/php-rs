//! Recognize plain constructors and their declared property initializers.

use super::{
    BLOCKED_OBJ_FLAGS, ClassEntry, ClassId, FuncBody, InitPropsPlan, OpArray, Opcode, Operand, Rc,
    TypeDecl, Vm, ZObj, ZObject, Zval, acc, cflags, is_frameless_eligible, mask,
};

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

#[cfg(test)]
mod tests {
    use super::super::collect_jump_targets;
    use super::*;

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
