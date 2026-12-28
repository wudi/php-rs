//! Transfer a completed call's owned result straight into an adjacent
//! assignment. The ordinary ASSIGN remains a valid entry for VM re-entry.

use super::{
    Assembler, Cond, Label, MJ_SCR0, MJ_SCR3, MJ_SCR4, MJ_SLOTS, Op, Opcode, Operand, OutsideMask,
    RET0, RET1, SlowSite, ZvalAbi, emit_guard_scalar_slot, emit_overwrite_slot_and_drop,
    make_dtor_exit, plain_tag_mask,
};

#[derive(Clone, Copy)]
pub(super) struct Assignment {
    ip: usize,
    tmp: u32,
    cv: u32,
}

impl Assignment {
    pub(super) fn after(ops: &[Op], call: usize) -> Option<Self> {
        let [result, assign, _, ..] = ops.get(call..)? else {
            return None;
        };
        let (Operand::Tmp(tmp), Operand::Cv(cv)) = (result.result, assign.op1) else {
            return None;
        };
        (result.ext & crate::compile::stmt::RESULT_UNUSED == 0
            && assign.code == Opcode::Assign
            && assign.result.is_unused()
            && assign.op2 == result.result
            && cv != tmp)
            .then_some(Self {
                ip: call + 1,
                tmp,
                cv,
            })
    }

    /// No call can be replayed here. Check the current destination after
    /// all argument cleanup and callbacks. On a miss publish the original
    /// temporary, leaving reference writes and complex values to ASSIGN.
    pub(super) fn publish<const PLAIN: bool>(
        self,
        a: &mut Assembler,
        abi: &ZvalAbi,
        labels: &[Label],
        slow_sites: &mut Vec<SlowSite>,
        drop_slot: Label,
    ) {
        let ordinary = a.label();
        if !PLAIN {
            a.uxtb(MJ_SCR3, RET0);
            a.branch_tag(MJ_SCR3, plain_tag_mask(abi), MJ_SCR4, OutsideMask(ordinary));
        }
        a.ldrb_slot(MJ_SCR3, MJ_SLOTS, self.cv, MJ_SCR4);
        a.cmp_w_imm(MJ_SCR3, abi.tag_ref.into());
        a.b_cond(Cond::Eq, ordinary);
        let exit = make_dtor_exit(a, slow_sites, self.ip + 1);
        emit_overwrite_slot_and_drop(a, abi, MJ_SLOTS, self.cv, drop_slot, exit);
        a.b(labels[self.ip + 1]);
        a.bind(ordinary);
        a.stp_slot(RET0, RET1, MJ_SLOTS, self.tmp, MJ_SCR3);
    }
}

/// An elided result slot must stay Undef. A slot reused by a temporary
/// argument is instead cleared when that argument is consumed.
pub(super) fn guard_output(
    a: &mut Assembler,
    abi: &ZvalAbi,
    tmp: u32,
    assign: Option<Assignment>,
    miss: Label,
) {
    if let Some(plan) = assign {
        debug_assert_eq!(tmp, plan.tmp);
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, tmp, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
        a.b_cond(Cond::Ne, miss);
    } else {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, tmp, miss);
    }
}

/// The call has retired every input. Load its scratch pair only once.
pub(super) fn publish_output(
    a: &mut Assembler,
    abi: &ZvalAbi,
    tmp: u32,
    assign: Option<Assignment>,
    labels: &[Label],
    slow_sites: &mut Vec<SlowSite>,
    drop_slot: Label,
) {
    a.load_scratch(RET0, RET1);
    if let Some(plan) = assign {
        plan.publish::<false>(a, abi, labels, slow_sites, drop_slot);
    } else {
        a.stp_slot(RET0, RET1, MJ_SLOTS, tmp, MJ_SCR3);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        ARG0, ARG1, MJ_SAVE_BYTES, MJ_VM, align_frame_size, emit_code, emit_store_undef,
        method_stubs,
    };
    use super::*;
    use crate::array::ArrayHandle;
    use crate::zval::{ZRef, Zval};

    #[test]
    fn result_pair_moves_once_or_resumes_at_assignment() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        let abi = ZvalAbi::get();
        let mut a = Assembler::new();
        let frame = align_frame_size(MJ_SAVE_BYTES);
        let release = a.call_label(method_stubs(&vm, false).unwrap().release);
        let mut slow = Vec::new();
        let labels = [a.label(), a.label()];
        a.emit_func_prologue(frame);
        a.mov(MJ_VM, ARG0);
        a.mov(MJ_SLOTS, ARG1);
        a.ldp_slot(RET0, RET1, MJ_SLOTS, 2, MJ_SCR3);
        emit_store_undef(&mut a, abi, MJ_SLOTS, 2);
        Assignment {
            ip: 0,
            tmp: 1,
            cv: 0,
        }
        .publish::<false>(&mut a, abi, &labels, &mut slow, release);
        assert_eq!(slow[0].ip, 1);
        for (status, label) in [labels[0], labels[1], slow[0].label]
            .into_iter()
            .enumerate()
        {
            a.bind(label);
            a.mov_imm64(RET0, status as u64);
            a.emit_func_epilogue(frame);
        }
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: the native wrapper moves slot 2 to one of the other two
        // slots. The VM, release stub and three slots live across the call.
        let run: extern "C" fn(&mut crate::Vm<'_>, &mut [Zval; 3]) -> usize =
            unsafe { std::mem::transmute(entry) };
        let old = Zval::new_arr();
        let Zval::Arr(handle) = &old else {
            unreachable!()
        };
        let mut slots = [old.clone(), Zval::Undef, Zval::Long(123)];
        assert_eq!(run(&mut vm, &mut slots), 1);
        assert_eq!(ArrayHandle::strong_count(handle), 1);
        assert!(matches!(slots, [Zval::Long(123), Zval::Undef, Zval::Undef]));

        slots = [Zval::Ref(ZRef::new(Zval::Null)), Zval::Undef, old.clone()];
        assert_eq!(run(&mut vm, &mut slots), 0);
        assert!(matches!(slots, [Zval::Ref(_), Zval::Arr(_), Zval::Undef]));
        assert_eq!(ArrayHandle::strong_count(handle), 2);

        slots = [Zval::Null, Zval::Undef, Zval::Ref(ZRef::new(Zval::Long(7)))];
        assert_eq!(run(&mut vm, &mut slots), 0);
        assert!(matches!(slots, [Zval::Null, Zval::Ref(_), Zval::Undef]));
    }
}
