//! Transfer a completed call's owned result straight into an adjacent
//! assignment. The ordinary ASSIGN remains a valid entry for VM re-entry.

use super::{
    Assembler, Cond, FUSE_NEXT_BRANCH, Label, MJ_SCR0, MJ_SCR3, MJ_SCR4, MJ_SLOTS, Op, Opcode,
    Operand, OutsideMask, RET0, RET1, SlowSite, Zval, ZvalAbi, emit_guard_scalar_slot,
    emit_overwrite_slot_and_drop, emit_quiet_release, make_dtor_exit, plain_tag_mask,
};

#[derive(Clone, Copy)]
pub(super) struct Assignment {
    ip: usize,
    tmp: u32,
    cv: u32,
    branch: Option<NullBranch>,
}

/// The assignment expression produces a second owner only to compare
/// it with null. Keep the first owner in the return registers until all
/// guards pass, including the current state of the destination CV.
#[derive(Clone, Copy)]
struct NullBranch {
    copy: u32,
    null: usize,
    defined: usize,
}

/// The defined edge of a strict null test can consume a proven string
/// without retaining it or writing the temporary.
pub(super) fn defined_target(ops: &[Op], literals: &[Zval], ip: usize) -> Option<usize> {
    Some(NullBranch::analyze(ops, literals, ip)?.defined)
}

impl NullBranch {
    fn analyze(ops: &[Op], literals: &[Zval], ip: usize) -> Option<Self> {
        let [producer, test, branch, _, ..] = ops.get(ip..)? else {
            return None;
        };
        let Operand::Tmp(copy) = producer.result else {
            return None;
        };
        let ((Operand::Const(i), value) | (value, Operand::Const(i))) = (test.op1, test.op2) else {
            return None;
        };
        let target = branch.jmp as usize;
        if value != producer.result
            || !matches!(literals.get(i as usize), Some(Zval::Null))
            || !matches!(test.code, Opcode::IsIdentical | Opcode::IsNotIdentical)
            || test.ext != FUSE_NEXT_BRANCH
            || !matches!(test.result, Operand::Tmp(_))
            || !matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz)
            || !branch.result.is_unused()
            || branch.op1 != test.result
            || !(ip + 3..ops.len()).contains(&target)
        {
            return None;
        }
        let jump_on_null = (test.code == Opcode::IsIdentical) == (branch.code == Opcode::JmpNz);
        let (null, defined) = if jump_on_null {
            (target, ip + 3)
        } else {
            (ip + 3, target)
        };
        Some(Self {
            copy,
            null,
            defined,
        })
    }

    fn emit(self, a: &mut Assembler, abi: &ZvalAbi, cv: u32, labels: &[Label], ordinary: Label) {
        // Skipping the comparison must not suppress a GC root notification
        // from releasing its object operand. Other plain tags either have no
        // owner or would immediately undo the assignment's extra retain.
        a.ldrb_slot(MJ_SCR3, MJ_SLOTS, self.copy, MJ_SCR4);
        a.cmp_w_imm(MJ_SCR3, abi.tag_undef.into());
        a.b_cond(Cond::Ne, ordinary);
        let quiet = a.label();
        a.uxtb(MJ_SCR3, RET0);
        a.cmp_w_imm(MJ_SCR3, abi.tag_obj.into());
        a.b_cond(Cond::Ne, quiet);
        a.ldr_w(MJ_SCR4, RET1, abi.zobj_rc_delta + abi.zobj_gc_idx_off);
        a.cbz_w(MJ_SCR4, ordinary);
        a.bind(quiet);
        emit_quiet_release::<true>(a, abi, MJ_SLOTS, cv, ordinary);
        a.stp_slot(RET0, RET1, MJ_SLOTS, cv, MJ_SCR3);
        a.uxtb(MJ_SCR3, RET0);
        a.cmp_w_imm(MJ_SCR3, abi.tag_null.into());
        a.b_cond(Cond::Eq, labels[self.null]);
        a.b(labels[self.defined]);
    }
}

impl Assignment {
    pub(super) fn after(ops: &[Op], literals: &[Zval], call: usize) -> Option<Self> {
        let [result, assign, _, ..] = ops.get(call..)? else {
            return None;
        };
        let (Operand::Tmp(tmp), Operand::Cv(cv)) = (result.result, assign.op1) else {
            return None;
        };
        if result.ext & crate::compile::stmt::RESULT_UNUSED != 0
            || assign.code != Opcode::Assign
            || assign.op2 != result.result
            || cv == tmp
        {
            return None;
        }
        let branch = if assign.result.is_unused() {
            None
        } else {
            Some(NullBranch::analyze(ops, literals, call + 1)?)
        };
        Some(Self {
            ip: call + 1,
            tmp,
            cv,
            branch,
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
        if let Some(branch) = self.branch {
            branch.emit(a, abi, self.cv, labels, ordinary);
        } else {
            a.ldrb_slot(MJ_SCR3, MJ_SLOTS, self.cv, MJ_SCR4);
            a.cmp_w_imm(MJ_SCR3, abi.tag_ref.into());
            a.b_cond(Cond::Eq, ordinary);
            let exit = make_dtor_exit(a, slow_sites, self.ip + 1);
            emit_overwrite_slot_and_drop(a, abi, MJ_SLOTS, self.cv, drop_slot, exit);
            a.b(labels[self.ip + 1]);
        }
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
    fn assigned_null_branch_moves_the_pair_or_resumes_without_replaying_the_call() {
        use Operand::{Const, Cv, Tmp, Unused};
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let mut ops = [
            Op::new(Opcode::DoFcall, Unused, Unused, Tmp(1), 1),
            Op::new(Opcode::Assign, Cv(0), Tmp(1), Tmp(2), 1),
            Op::new(Opcode::IsNotIdentical, Const(0), Tmp(2), Tmp(3), 1),
            Op::new(Opcode::JmpZ, Tmp(3), Unused, Unused, 1),
            Op::new(Opcode::Return, Cv(0), Unused, Unused, 1),
            Op::new(Opcode::Return, Const(0), Unused, Unused, 1),
        ];
        ops[2].ext = FUSE_NEXT_BRANCH;
        ops[3].jmp = 5;
        assert!(Assignment::after(&ops, &[Zval::Bool(false)], 0).is_none());
        let plan = Assignment::after(&ops, &[Zval::Null], 0).unwrap();
        let abi = ZvalAbi::get();
        let mut a = Assembler::new();
        let frame = align_frame_size(MJ_SAVE_BYTES);
        let labels = ops.each_ref().map(|_| a.label());
        a.emit_func_prologue(frame);
        a.mov(MJ_SLOTS, ARG0);
        a.ldp_slot(RET0, RET1, MJ_SLOTS, 3, MJ_SCR3);
        emit_store_undef(&mut a, abi, MJ_SLOTS, 3);
        plan.publish::<false>(&mut a, abi, &labels, &mut vec![], labels[0]);
        for ip in [1, 4, 5] {
            a.bind(labels[ip]);
            a.mov_imm64(RET0, ip as u64);
            a.emit_func_epilogue(frame);
        }
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: the wrapper takes four initialized slots and returns the
        // continuation index after transferring the owner from slot three.
        let run: extern "C" fn(&mut [Zval; 4]) -> usize = unsafe { std::mem::transmute(entry) };
        let mut slots = [Zval::Long(9), Zval::Undef, Zval::Undef, Zval::Null];
        assert_eq!(run(&mut slots), 5);
        assert!(slots[0].is_null());
        slots[3] = Zval::str("kept");
        assert_eq!(run(&mut slots), 4);
        assert!(matches!(&slots[0], Zval::Str(s) if s.as_bytes() == b"kept"));
        assert!(slots[1..].iter().all(Zval::is_undef));
        slots[0] = Zval::Ref(ZRef::new(Zval::Long(8)));
        slots[3] = Zval::Long(42);
        assert_eq!(run(&mut slots), 1);
        assert!(matches!(
            slots,
            [Zval::Ref(_), Zval::Long(42), Zval::Undef, Zval::Undef]
        ));
        slots = [Zval::Null, Zval::Undef, Zval::str("live"), Zval::Long(7)];
        assert_eq!(run(&mut slots), 1);
        assert!(matches!(
            slots,
            [Zval::Null, Zval::Long(7), Zval::Str(_), Zval::Undef]
        ));
    }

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
            branch: None,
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
