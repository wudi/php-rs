//! Choose the shortest safe prefix for a native return. The shared cleanup
//! stubs still release that prefix in order and handle all destructor exits.

use super::{Assembler, EmitMode, Label, MethodStubs, Op, OpArray, Opcode, Operand};

pub(super) fn fused_verify(ops: &[Op], ip: usize) -> bool {
    let verify = &ops[ip];
    verify.code == Opcode::VerifyReturnType
        && matches!(verify.result, Operand::Tmp(_))
        && ops
            .get(ip + 1)
            .is_some_and(|ret| ret.code == Opcode::Return && ret.op1 == verify.result)
}

/// Include all operands on all paths, even across backedges. A fused
/// verifier returns directly from its input. Its output needs storage only
/// if some other instruction uses that slot. An interpreted verification
/// either proceeds straight to RETURN or throws, so a framed method with
/// exception handlers must retain the ordinary cleanup on resumption.
fn temporary_slots(ops: &[Op], frameless: bool) -> u128 {
    let mut slots = 0;
    let mut ip = 0;
    while ip < ops.len() {
        let op = &ops[ip];
        // A fused comparison branches directly without storing a boolean.
        // Framed entries can resume inside the pair with a live TMP. Other
        // uses of the same slot, including the inputs, still count below.
        let fused = fused_verify(ops, ip)
            || (frameless
                && matches!(
                    op.code,
                    Opcode::IsIdentical
                        | Opcode::IsNotIdentical
                        | Opcode::IsSmaller
                        | Opcode::IsSmallerOrEqual
                        | Opcode::IsEqual
                        | Opcode::IsNotEqual
                )
                && super::comparison::fuses_comparison(ops, ip));
        // The implicit missing-return check has no input. It always
        // materializes to report the error before writing its result.
        let missing = op.code == Opcode::VerifyReturnType && op.op1.is_unused();
        let result = if fused || missing {
            Operand::Unused
        } else {
            op.result
        };
        for operand in [op.op1, op.op2, result] {
            if let Operand::Tmp(slot) = operand {
                slots |= 1u128 << slot;
            }
        }
        ip += 1 + usize::from(fused);
    }
    slots
}

struct Cleanup {
    slots: u32,
    locals: u32,
    temps: u128,
}

impl Cleanup {
    fn prefix(&self, source: Operand, untouched: u32) -> u32 {
        // A TMP is always moved and cleared. A CV may still own a value
        // after a clone, including on the reference return bridge.
        let mut remaining = match source {
            Operand::Tmp(i) => self.temps & !(1u128 << i),
            _ => self.temps,
        };
        // RETURN.jmp excludes the suffix that can only run on later paths.
        // A nonempty suffix also keeps the shift below the mask width.
        if untouched != 0 {
            remaining &= (1u128 << (self.slots - untouched)) - 1;
        }
        self.locals.max(u128::BITS - remaining.leading_zeros())
    }
}

pub(super) struct ReturnExits {
    full: Label,
    framed: bool,
    cleanup: Option<Cleanup>,
    shorter: Vec<(u32, Label)>,
}

impl ReturnExits {
    pub(super) fn new(a: &mut Assembler, mode: EmitMode, oa: &OpArray) -> Self {
        // Framed returns pass a suffix count to the VM. Frameless returns
        // branch to a cleanup stub and share a full exit for active iterators.
        let eligible = match mode {
            EmitMode::Framed => oa.try_catch.is_empty() && !oa.is_generator,
            EmitMode::Frameless { num_fe_iters, .. } => num_fe_iters == 0,
        };
        let cleanup = (eligible && oa.num_slots <= u128::BITS).then(|| Cleanup {
            slots: oa.num_slots,
            locals: oa.vars.len() as u32,
            temps: temporary_slots(&oa.ops, mode.is_frameless()),
        });
        Self {
            full: a.label(),
            framed: !mode.is_frameless(),
            cleanup,
            shorter: Vec::new(),
        }
    }

    pub(super) fn target(
        &mut self,
        a: &mut Assembler,
        source: Operand,
        ret: &Op,
    ) -> (Label, Option<u32>) {
        if self.framed {
            let tail = self
                .cleanup
                .as_ref()
                .map_or(ret.jmp, |plan| plan.slots - plan.prefix(source, ret.jmp));
            return (self.full, (tail != 0).then_some(tail));
        }
        let Some(cleanup) = &self.cleanup else {
            return (self.full, None);
        };
        let count = cleanup.prefix(source, ret.jmp);
        if count == cleanup.prefix(Operand::Unused, 0) {
            return (self.full, None);
        }
        if let Some(&(_, label)) = self.shorter.iter().find(|&&(n, _)| n == count) {
            return (label, None);
        }
        let label = a.label();
        self.shorter.push((count, label));
        (label, None)
    }

    pub(super) fn full(&self) -> Label {
        self.full
    }

    pub(super) fn emit(self, a: &mut Assembler, mode: EmitMode, stubs: &MethodStubs) -> Option<()> {
        a.bind(self.full);
        if let EmitMode::Frameless {
            meta_ptr,
            num_slots,
            num_fe_iters,
        } = mode
        {
            super::stubs::release_iterators(a, num_fe_iters);
            let common = self
                .cleanup
                .map_or(num_slots, |plan| plan.prefix(Operand::Unused, 0));
            stubs.emit_return(a, meta_ptr as u64, common)?;
            for (count, label) in self.shorter {
                a.bind(label);
                stubs.emit_return(a, meta_ptr as u64, count)?;
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Operand::{Cv, Tmp, Unused};

    #[test]
    fn fused_returns_keep_reused_slots_and_cv_owners() {
        let mut ops = vec![
            Op::new(Opcode::VerifyReturnType, Tmp(2), Unused, Tmp(3), 1),
            Op::new(Opcode::Return, Tmp(3), Unused, Unused, 1),
        ];
        let plan = |ops: &[Op]| Cleanup {
            slots: 4,
            locals: 2,
            temps: temporary_slots(ops, true),
        };
        assert_eq!(plan(&ops).prefix(Tmp(2), 0), 2);
        assert_eq!(plan(&ops).prefix(Cv(1), 0), 3);
        ops.push(Op::new(Opcode::Assign, Cv(1), Tmp(3), Unused, 2));
        assert_eq!(plan(&ops).prefix(Tmp(2), 0), 4);
        ops[1].op1 = Cv(1);
        assert_eq!(plan(&ops[..2]).prefix(Cv(1), 0), 4);
    }

    #[test]
    fn missing_return_check_only_writes_after_materialization() {
        let ops = [
            Op::new(Opcode::VerifyReturnType, Tmp(1), Unused, Tmp(2), 1),
            Op::new(Opcode::Return, Tmp(2), Unused, Unused, 1),
            Op::new(Opcode::VerifyReturnType, Unused, Unused, Tmp(3), 2),
            Op::new(Opcode::Return, Operand::Const(0), Unused, Unused, 2),
        ];
        let plan = Cleanup {
            slots: 4,
            locals: 1,
            temps: temporary_slots(&ops, true),
        };
        assert_eq!(plan.prefix(Unused, 0), 2);
        assert_eq!(plan.prefix(Tmp(1), 0), 1);
    }

    #[test]
    fn fused_boolean_does_not_extend_the_native_owner_prefix() {
        let mut ops = [
            Op::new(Opcode::IsIdentical, Cv(0), Operand::Const(0), Tmp(5), 1),
            Op::new(Opcode::JmpZ, Tmp(5), Unused, Unused, 1),
            Op::new(Opcode::Return, Cv(0), Unused, Unused, 2),
            Op::new(Opcode::Return, Cv(1), Unused, Unused, 3),
        ];
        ops[0].ext = super::super::FUSE_NEXT_BRANCH;
        ops[1].jmp = 3;
        assert_eq!(temporary_slots(&ops, true), 0);
        assert_eq!(temporary_slots(&ops, false), 1 << 5);
        ops[0].op1 = Tmp(5);
        assert_eq!(temporary_slots(&ops, true), 1 << 5);
    }

    #[test]
    fn wide_cleanup_respects_the_compiler_tail_and_slot_limit() {
        let cleanup = Cleanup {
            slots: 128,
            locals: 2,
            temps: (1 << 127) | (1 << 7),
        };
        assert_eq!(cleanup.prefix(Tmp(7), 0), 128);
        assert_eq!(cleanup.prefix(Tmp(127), 0), 8);
        assert_eq!(cleanup.prefix(Tmp(7), 120), 2);
        assert_eq!(cleanup.prefix(Cv(1), 120), 8);
    }
}
