//! Choose the shortest safe prefix for a native return. The shared cleanup
//! stubs still release that prefix in order and handle all destructor exits.

use super::{Assembler, EmitMode, Label, MethodStubs, Op, OpArray, Opcode, Operand};
use crate::kernel::vec::mask_low;
use smallvec::SmallVec;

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
fn scan_slots(
    ops: &[Op],
    frameless: bool,
    mut at_return: impl FnMut(usize, Operand, u128),
) -> u128 {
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
            if let Operand::Tmp(slot) | Operand::Cv(slot) = operand {
                slots |= 1u128 << slot;
            }
        }
        if op.code == Opcode::Return {
            at_return(ip, op.op1, slots);
        } else if fused && op.code == Opcode::VerifyReturnType {
            at_return(ip + 1, op.op1, slots);
        }
        ip += 1 + usize::from(fused);
    }
    slots
}

/// Before the first backedge target, no later instruction could have run.
/// Include both inputs (some instructions mutate them), and every argument
/// already installed by the caller. A native side exit never re-enters this
/// activation. Once RESET is reachable the common exit owns the iterators.
fn prefix_limit(ops: &[Op]) -> usize {
    ops.iter()
        .enumerate()
        .filter_map(|(ip, op)| {
            let target = super::jump_target(op)?;
            (op.code == Opcode::FeResetR || target < ip).then_some(ip.min(target))
        })
        .min()
        .unwrap_or(ops.len())
}

struct Cleanup {
    slots: u32,
    locals: u32,
    touched: u128,
}

impl Cleanup {
    fn prefix(&self, source: Operand, untouched: u32) -> u32 {
        // A TMP is always moved and cleared. A CV may still own a value
        // after a clone, including on the reference return bridge.
        let mut remaining = match source {
            Operand::Tmp(i) => self.touched & !(1u128 << i),
            _ => self.touched,
        };
        // RETURN.jmp excludes the suffix that can only run on later paths.
        // A nonempty suffix also keeps the shift below the mask width.
        if untouched != 0 {
            remaining &= (1u128 << (self.slots - untouched)) - 1;
        }
        self.locals.max(u128::BITS - remaining.leading_zeros())
    }
}

/// The reservation must be undefined through `used`, but only slots in
/// `owners` can require a release. The zero-owner entry goes straight to
/// the native score and return epilogue.
pub(super) struct FramelessCleanup {
    pub(super) used: u32,
    pub(super) owners: u128,
}

impl FramelessCleanup {
    fn new(used: u32, rc_mask: u128) -> Self {
        // Native entries currently fit in the bitmap. A wider frame must
        // use the ordinary full-length stub, including its untracked tail.
        let owners = if used > u128::BITS {
            u128::MAX
        } else {
            rc_mask & mask_low(used as usize)
        };
        Self { used, owners }
    }

    pub(super) fn owner_prefix(&self) -> u32 {
        if self.used > u128::BITS {
            self.used
        } else {
            u128::BITS - self.owners.leading_zeros()
        }
    }
}

pub(super) struct ReturnExits {
    full: Label,
    framed: bool,
    rc_slot_mask: u128,
    cleanup: Option<Cleanup>,
    prefixes: SmallVec<[(usize, u32); 4]>,
    shorter: Vec<(u32, Label)>,
}

impl ReturnExits {
    pub(super) fn new(a: &mut Assembler, mode: EmitMode, oa: &OpArray, params: u32) -> Self {
        // Framed returns pass a suffix count to the VM. Frameless returns
        // branch to a cleanup stub and share a full exit for active iterators.
        let eligible = match mode {
            EmitMode::Framed => oa.try_catch.is_empty() && !oa.is_generator,
            EmitMode::Frameless { num_fe_iters, .. } => num_fe_iters == 0,
        };
        let mut prefixes = SmallVec::new();
        let cleanup = (oa.num_slots <= u128::BITS && (eligible || mode.is_frameless()))
            .then(|| {
                let limit = if mode.is_frameless() {
                    prefix_limit(&oa.ops)
                } else {
                    0
                };
                let touched = scan_slots(&oa.ops, mode.is_frameless(), |ip, source, touched| {
                    if ip < limit {
                        let plan = Cleanup {
                            slots: oa.num_slots,
                            locals: params,
                            touched,
                        };
                        prefixes.push((ip, plan.prefix(source, 0)));
                    }
                });
                Cleanup {
                    slots: oa.num_slots,
                    locals: oa.vars.len() as u32,
                    touched,
                }
            })
            .filter(|_| eligible);
        Self {
            full: a.label(),
            framed: !mode.is_frameless(),
            // Arguments are installed before the first native instruction.
            rc_slot_mask: oa.rc_slot_mask | mask_low(params as usize),
            cleanup,
            prefixes,
            shorter: Vec::new(),
        }
    }

    pub(super) fn target(
        &mut self,
        a: &mut Assembler,
        source: Operand,
        ops: &[Op],
        ip: usize,
    ) -> (Label, Option<u32>) {
        let ret = &ops[ip];
        if self.framed {
            let tail = self
                .cleanup
                .as_ref()
                .map_or(ret.jmp, |plan| plan.slots - plan.prefix(source, ret.jmp));
            return (self.full, (tail != 0).then_some(tail));
        }
        let early = self
            .prefixes
            .binary_search_by_key(&ip, |&(ip, _)| ip)
            .ok()
            .map(|i| self.prefixes[i].1);
        let count = match (&self.cleanup, early) {
            (Some(plan), early) => {
                let count = early.unwrap_or_else(|| plan.prefix(source, ret.jmp));
                if count == plan.prefix(Operand::Unused, 0) {
                    return (self.full, None);
                }
                count
            }
            (None, Some(count)) => count,
            (None, None) => return (self.full, None),
        };
        if let Some(&(_, label)) = self.shorter.iter().find(|&&(n, _)| n == count) {
            return (label, None);
        }
        // Bound the per-method tail calls even in a large switch.
        if self.shorter.len() >= 8 {
            return (self.full, None);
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
            let emit = |a: &mut Assembler, used| {
                stubs.emit_return(
                    a,
                    meta_ptr as u64,
                    FramelessCleanup::new(used, self.rc_slot_mask),
                )
            };
            emit(a, common)?;
            for (count, label) in self.shorter {
                a.bind(label);
                emit(a, count)?;
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Operand::{Cv, Tmp, Unused};

    fn touched_slots(ops: &[Op], frameless: bool) -> u128 {
        scan_slots(ops, frameless, |_, _, _| {})
    }

    #[test]
    fn fused_returns_keep_reused_slots_and_cv_owners() {
        let mut ops = vec![
            Op::new(Opcode::VerifyReturnType, Tmp(2), Unused, Tmp(3), 1),
            Op::new(Opcode::Return, Tmp(3), Unused, Unused, 1),
        ];
        let plan = |ops: &[Op]| Cleanup {
            slots: 4,
            locals: 2,
            touched: touched_slots(ops, true),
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
            touched: touched_slots(&ops, true),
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
        assert_eq!(touched_slots(&ops, true), 3);
        assert_eq!(touched_slots(&ops, false), 3 | (1 << 5));
        ops[0].op1 = Tmp(5);
        assert_eq!(touched_slots(&ops, true), 3 | (1 << 5));
    }

    #[test]
    fn early_prefix_includes_arguments_but_excludes_later_locals_and_moved_results() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            function early($stop, $owner, $unused = null): int {
                if ($stop) return $stop + 1;
                $a=$b=$c=$d=$e=$f=$g=$h=$owner;
                foreach ($a as $v) { if ($v) return 1; }
                return 0;
            }
        "#
            ),
            0
        );
        let func = vm.find_function(b"early").unwrap();
        let oa = func.op_array().unwrap();
        assert!(oa.num_slots > 8);
        let mode = EmitMode::Frameless {
            meta_ptr: 0,
            num_slots: oa.num_slots,
            num_fe_iters: 1,
        };
        let exits = ReturnExits::new(&mut Assembler::new(), mode, oa, 3);
        let first = oa
            .ops
            .iter()
            .position(|op| op.code == Opcode::Return)
            .unwrap();
        assert_eq!(exits.prefixes.as_slice(), [(first, 3)]);
        let method = super::super::compile_frameless_method(&vm, &func, oa, None, None).unwrap();
        let mut slots = crate::kernel::vec::KernelVec::frame_slots_on_stack(oa.num_slots as usize);
        use crate::zval::Zval;
        for owner in [
            Zval::Null,
            Zval::Double(0.5),
            Zval::str("text"),
            Zval::new_arr(),
        ] {
            slots[0] = Zval::Long(2);
            slots[1] = owner;
            slots[2] = Zval::Bool(true);
            let mut out = Zval::Undef;
            // SAFETY: the method and VM stack reservation are live, with
            // three positional arguments and a disjoint return slot.
            let exit = unsafe {
                (method.entry)(
                    &mut vm,
                    slots.as_mut_ptr(),
                    std::ptr::null(),
                    1024,
                    crate::jit::abi::pack_frameless_call(0, 3, false, None),
                    &mut out,
                )
            };
            assert_eq!(exit.next_ip_or_status, super::super::METHOD_EXIT_RETURN);
            assert!(matches!(out, Zval::Long(3)));
            assert!(slots.iter().all(Zval::is_undef));
        }
        let framed = ReturnExits::new(&mut Assembler::new(), EmitMode::Framed, oa, 3);
        assert!(framed.prefixes.is_empty());
        assert_eq!(framed.cleanup.unwrap().locals as usize, oa.vars.len());
    }

    #[test]
    fn native_returns_skip_scalar_cleanup_and_release_sparse_owners() {
        use crate::zval::{ZStr, Zval};
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            function scalars() { $i=3; $j=4; return $i+$j; }
            function sparse($a) { $i=3; $s=$a; $j=4; return $i+$j; }
        "#
            ),
            0
        );
        for (name, nargs, owners) in [("scalars", 0, 0), ("sparse", 1, 0b101)] {
            let func = vm.find_function(name.as_bytes()).unwrap();
            let oa = func.op_array().unwrap();
            let plan = FramelessCleanup::new(oa.num_slots, oa.rc_slot_mask);
            assert_eq!(plan.owners, owners);
            assert_eq!(plan.owner_prefix(), if nargs == 0 { 0 } else { 3 });
            let method =
                super::super::compile_frameless_method(&vm, &func, oa, None, None).unwrap();
            let mut slots = crate::value_buffer::ValueBuffer::undef(oa.num_slots as usize);
            let text = ZStr::from_slice(b"shared");
            if nargs != 0 {
                slots[0] = Zval::Str(text.clone());
            }
            method.meta.exit_score.set(1);
            let mut out = Zval::Undef;
            // SAFETY: the reservation has the compiled size, an initialized
            // parameter prefix and an independent return destination.
            let exit = unsafe {
                (method.entry)(
                    &mut vm,
                    slots.as_mut_ptr(),
                    std::ptr::null(),
                    1024,
                    crate::jit::abi::pack_frameless_call(0, nargs, false, None),
                    &mut out,
                )
            };
            assert_eq!(exit.next_ip_or_status, super::super::METHOD_EXIT_RETURN);
            assert_eq!(method.meta.exit_score.get(), 0, "return stayed native");
            assert!(matches!(out, Zval::Long(7)));
            assert!(slots.iter().all(Zval::is_undef));
            assert_eq!(text.rc_count(), 1);
        }
    }

    #[test]
    fn owner_prefix_intersects_the_return_path_without_wrapping() {
        let mask = (1 << 127) | (1 << 65) | 1;
        for (used, end) in [(0, 0), (65, 1), (66, 66), (127, 66), (128, 128), (129, 129)] {
            let plan = FramelessCleanup::new(used, mask);
            assert_eq!(plan.owner_prefix(), end);
        }
    }

    #[test]
    fn a_backedge_can_carry_an_owner_to_an_earlier_return() {
        let mut ops = [
            Op::new(Opcode::Recv, Unused, Unused, Cv(0), 1),
            Op::new(Opcode::JmpZ, Cv(0), Unused, Unused, 2),
            Op::new(Opcode::Return, Cv(0), Unused, Unused, 2),
            Op::new(Opcode::Assign, Cv(7), Cv(0), Unused, 3),
            Op::new(Opcode::Jmp, Unused, Unused, Unused, 4),
        ];
        ops[1].jmp = 3;
        ops[4].jmp = 1;
        assert_eq!(prefix_limit(&ops), 1);
        assert_eq!(touched_slots(&ops, true), 1 | (1 << 7));
    }

    #[test]
    fn short_early_returns_release_owners_in_order_and_propagate_destructor_exceptions() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Ticket {
                function __construct(public $id) {}
                function __destruct() {
                    echo $this->id;
                    if ($this->id === 'b') throw new Exception('!');
                }
            }
            function retireEarly($n, $first, $second, $last = null): int {
                if ($n) return $n + 1;
                $a=$b=$c=$d=$e=$f=$g=$h=$first;
                return 0;
            }
            for ($i=0; $i<180; ++$i) $r=retireEarly(1, true, 1.5, null);
            echo $r;
            try { retireEarly(2, new Ticket('a'), [new Ticket('b')], new Ticket('c')); }
            catch (Exception $e) { echo $e->getMessage(); }
            echo retireEarly(3, 'text', [42]), retireEarly(0, 1, 2);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"2abc!40");
        let oa = vm.functions[b"retireearly".as_slice()].op_array().unwrap();
        assert!(oa.num_slots > 8);
        assert_ne!(oa.jit().frameless_entry.get(), 0);
    }

    #[test]
    fn wide_cleanup_respects_the_compiler_tail_and_slot_limit() {
        let cleanup = Cleanup {
            slots: 128,
            locals: 2,
            touched: (1 << 127) | (1 << 7),
        };
        assert_eq!(cleanup.prefix(Tmp(7), 0), 128);
        assert_eq!(cleanup.prefix(Tmp(127), 0), 8);
        assert_eq!(cleanup.prefix(Tmp(7), 120), 2);
        assert_eq!(cleanup.prefix(Cv(1), 120), 8);
    }
}
