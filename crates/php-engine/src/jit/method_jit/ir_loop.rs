//! Enter an SSA region from a frame-resident method. The region can poll at
//! several headers. Only the original entry accepts another budget slice.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, EmitMode, HashMap, MJ_SCR0,
    MJ_SCR3, MJ_TIMEOUT, MJ_VM, OFF_FL_LINK, OpArrayRef, Opcode, RET0, RET1, SP, ScalarOps, Vm,
    foreach, load_fi_or_depth,
};
use crate::jit::{abi::LoopExit, ir::LoopEntryFn};
use crate::vm::fflags;

// Framed code can use the last word of the materialization packet after
// the cursor. The low word counts boxed trips remaining, the high word
// identifies the header. A subsequent outer iteration can rebind the view.
pub(super) const MISSED_HEADER: u32 = OFF_FL_LINK - 8;

pub(super) fn entries(
    oa: &OpArrayRef,
    mode: EmitMode,
    targets: &[bool],
) -> HashMap<usize, Option<LoopEntryFn>> {
    let jit = oa.jit();
    if mode.is_frameless() || !jit.has_loops() {
        return HashMap::new();
    }
    jit.loops
        .borrow()
        .iter()
        .filter_map(|slot| {
            let ip = slot.header_ip as usize;
            if !targets[ip] || matches!(oa.ops[ip].code, Opcode::FeFetchR | Opcode::FeFetchRw) {
                return None;
            }
            match slot.state {
                crate::jit::LoopState::Ir(entry) => Some((ip, Some(entry))),
                crate::jit::LoopState::Cold
                    if crate::jit::ir::scan_candidate(&oa.ops[ip..=slot.backedge_ip as usize]) =>
                {
                    Some((ip, None))
                }
                _ => None,
            }
        })
        .collect()
}

impl ScalarOps<'_> {
    pub(super) fn emit_ir_loop(
        &self,
        a: &mut Assembler,
        ip: usize,
        entry: Option<LoopEntryFn>,
        cache_cursor: bool,
    ) {
        let boxed = a.label();
        let probe = a.label();
        a.ldr_w(MJ_SCR0, SP, MISSED_HEADER + 4);
        a.cmp_u32(MJ_SCR0, ip as u32 + 1, MJ_SCR3);
        a.b_cond(Cond::Ne, probe);
        a.ldr_w(MJ_SCR0, SP, MISSED_HEADER);
        a.cbz(MJ_SCR0, probe);
        a.sub_imm(MJ_SCR0, MJ_SCR0, 1);
        a.str_w(MJ_SCR0, SP, MISSED_HEADER);
        a.b(boxed);
        a.bind(probe);
        if cache_cursor {
            foreach::invalidate_cursor(a);
        }
        a.mov(ARG0, MJ_VM);
        load_fi_or_depth(a, ARG1);
        a.mov_imm64(ARG2, entry.map_or(0, |f| f as usize as u64));
        a.mov_imm64(ARG3, ip as u64);
        a.mov(ARG4, MJ_TIMEOUT);
        a.add_imm(ARG5, SP, MISSED_HEADER as u16);
        a.call_abs(CALL_TMP, run_ir_loop as *const () as usize);
        a.mov(MJ_TIMEOUT, RET1);
        a.cbz(MJ_TIMEOUT, self.exit_interp);
        a.cmp_u32(RET0, ip as u32, MJ_SCR3);
        a.b_cond(Cond::Ne, self.dispatch);
        // Re-dispatching a guard miss to this label would retry forever.
        a.bind(boxed);
    }
}

unsafe extern "C" fn run_ir_loop(
    vm: &mut Vm<'_>,
    fi: usize,
    entry: Option<LoopEntryFn>,
    header: usize,
    mut remaining: u64,
    missed: &mut u64,
) -> LoopExit {
    let fallback = LoopExit {
        next_ip: header,
        timeout_remaining: remaining,
    };
    #[cfg(feature = "ext-parallel")]
    if vm.parallel_interrupt.is_some() {
        return fallback;
    }
    if vm.sandbox.is_some()
        || vm.timer.armed()
        || vm.frames[fi].flags & (fflags::INCLUDE | fflags::EVAL | fflags::ATTACHED) != 0
    {
        return fallback;
    }
    let Some(oa) = vm.frames[fi].oa() else {
        return fallback;
    };
    // The method may have been compiled before this loop got hot, or
    // before a new specialization replaced its embedded request-local entry.
    let jit = oa.jit();
    let entry = if jit.loops.try_borrow_mut().is_err() {
        entry
    } else if let Some(active) = jit.ir_loop_entry(header) {
        Some(active)
    } else {
        jit.osr_entry(vm, fi, oa, header).map(|(_, f)| f)
    };
    let Some(entry) = entry else {
        // Count every cold trip. A rejected loop stays boxed for this
        // activation without calling the bridge on each backedge.
        if jit.loops.try_borrow().is_ok_and(|loops| {
            loops.iter().any(|slot| {
                slot.header_ip as usize == header
                    && matches!(slot.state, crate::jit::LoopState::Unsupported)
            })
        }) {
            *missed = ((header as u64 + 1) << 32) | u64::from(u32::MAX);
        }
        return fallback;
    };
    let literals = oa.literals.as_ptr();
    let oa = oa.as_ptr();
    let slots = vm.frames[fi].slots.as_mut_ptr();
    let interrupted = |vm: &Vm<'_>| {
        vm.jit_has_pending_events() || crate::builtins::pcntl::asynchronous_interrupts_enabled()
    };
    if interrupted(vm) {
        remaining = 0;
    }
    let mut ip = header;
    while remaining != 0 {
        let budget = remaining.min(u64::from(crate::timer::POLL_INTERVAL));
        // SAFETY: the framed method supplies its own request-local entry and
        // active frame. SSA cannot call PHP or relocate slots or properties.
        // Each exit materializes the snapshot before returning its resume IP.
        let exit = unsafe { entry(vm, slots, literals, oa, fi, budget) };
        ip = exit.next_ip;
        remaining -= budget - exit.timeout_remaining;
        #[cfg(test)]
        EXITS.with_borrow_mut(|log| {
            if let Some(log) = log {
                log.push(exit);
            }
        });
        // A nested poll materialized the inner header's parameters. Return
        // that IP to method dispatch even if the method still has budget.
        if interrupted(vm) {
            remaining = 0;
        }
        if ip != header || exit.timeout_remaining != 0 {
            if ip == header {
                *missed =
                    ((header as u64 + 1) << 32) | u64::from(crate::jit::LOOP_HOT_THRESHOLD - 1);
            }
            break;
        }
    }
    LoopExit {
        next_ip: ip,
        timeout_remaining: remaining,
    }
}

#[cfg(test)]
thread_local! {
    static EXITS: std::cell::RefCell<Option<Vec<LoopExit>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::abi::METHOD_EXIT_RETURN;
    use crate::jit::method_jit::{FramedReturn, compile_method};
    use crate::vm::Frame;
    use crate::zval::Zval;

    #[test]
    fn hot_method_runs_a_byte_scan_inside_a_framed_foreach() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        EXITS.set(Some(Vec::new()));
        assert_eq!(
            vm.run_direct(
                r#"
                function offsets($rows) {
                    static $calls = 0;
                    ++$calls;
                    $total = 0;
                    foreach ($rows as $s) {
                        $i = 0;
                        while ($i < strlen($s)) {
                            if ($s[$i] === '!') break;
                            ++$i;
                        }
                        $total += $i;
                    }
                    return $total;
                }
                $rows = [str_repeat('a', 60), 'bb!bb', 'ccc'];
                for ($i = 0; $i < 80; ++$i) $n = offsets($rows);
                echo $n;
                "#,
            ),
            0
        );
        assert_eq!(vm.take_output(), b"65");
        let exits = EXITS.take().unwrap();
        assert!(exits.len() > 100, "expected repeated native scans");
    }

    #[test]
    fn inner_poll_returns_its_own_snapshot_to_method_dispatch() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            function probe($i, $j, $n) {
                while ($i < 2) {
                    $j = 0;
                    while ($j < $n) ++$j;
                    ++$i;
                }
            }
        "#
            ),
            0
        );
        let func = vm.find_function(b"probe").unwrap();
        let oa = func.op_array().unwrap().clone();
        let mut ranges: Vec<_> = oa
            .jit()
            .loops
            .borrow()
            .iter()
            .map(|s| (s.header_ip as usize, s.backedge_ip as usize))
            .collect();
        ranges.sort();
        let (header, end) = ranges[0];
        let poll = u64::from(crate::timer::POLL_INTERVAL);
        let mut frame = Frame::new(func, Some(oa.clone()));
        frame.slots[..3].clone_from_slice(&[
            Zval::Long(0),
            Zval::Long(0),
            Zval::Long(2 * poll as i64),
        ]);
        let fi = vm.frames.len();
        vm.frames.push(frame);
        let entry = crate::jit::ir::compile_loop(&vm, fi, &oa, header, end).unwrap();
        // SAFETY: this entry was just compiled for the same live frame.
        oa.jit()
            .loops
            .borrow_mut()
            .iter_mut()
            .find(|slot| slot.header_ip as usize == header)
            .unwrap()
            .state = crate::jit::LoopState::Ir(entry);
        let exit = unsafe { run_ir_loop(&mut vm, fi, Some(entry), header, poll + 5, &mut 0) };
        assert_eq!((exit.next_ip, exit.timeout_remaining), (ranges[1].0, 5));
        assert!(
            matches!(vm.frames[fi].slots[..2], [Zval::Long(0), Zval::Long(j)] if j == poll as i64 - 1)
        );
    }

    #[test]
    fn framed_entry_dispatches_snapshots_and_falls_through_on_a_miss() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            function probe($i, $n, $sum) {
                while ($i < $n) { ++$i; $sum += $i * 3; }
                return $i;
            }
            probe(0, 40, 0);
        "#
            ),
            0
        );
        let func = vm.find_function(b"probe").unwrap();
        let oa = func.op_array().unwrap().clone();
        let (header, end) = {
            let loops = oa.jit().loops.borrow();
            (loops[0].header_ip as usize, loops[0].backedge_ip as usize)
        };
        assert!(oa.jit().ir_loop_entry(header).is_some());
        let method = compile_method(&vm, &func, &oa, None, None, true).unwrap();
        let fi = vm.frames.len();
        let mut run = |n, sum, budget| {
            let mut frame = Frame::new(func.clone(), Some(oa.clone()));
            frame.slots[..3].clone_from_slice(&[Zval::Long(0), n, Zval::Long(sum)]);
            let slots = frame.slots.as_mut_ptr();
            vm.frames.push(frame);
            let mut out = FramedReturn::default();
            EXITS.set(Some(Vec::new()));
            // SAFETY: this is the same frame layout and header used by the
            // warmed SSA entry. The method and frame stay live throughout.
            let exit = unsafe {
                (method.entry)(
                    &mut vm,
                    (header << 32) | fi,
                    slots,
                    std::ptr::null(),
                    budget,
                    &mut out,
                )
            };
            let frame = vm.frames.pop().unwrap();
            let exits = EXITS.take().unwrap();
            (exit, out.value, frame, exits)
        };

        let poll = u64::from(crate::timer::POLL_INTERVAL);
        let n = 2 * poll as i64 + 3;
        let (exit, result, frame, exits) = run(Zval::Long(n), 0, poll * 4);
        assert_eq!(exit.next_ip_or_status, METHOD_EXIT_RETURN);
        assert!(matches!(result, Zval::Long(v) if v == n));
        assert!(matches!(frame.slots[2], Zval::Long(v) if v == 3 * n * (n + 1) / 2));
        assert_eq!(exits.len(), 3);
        for e in &exits[..2] {
            assert_eq!((e.next_ip, e.timeout_remaining), (header, 0));
        }
        assert_eq!(exits[2].next_ip, end + 1);

        let (exit, result, _, exits) = run(Zval::Double(5.5), 0, poll);
        assert_eq!(exit.next_ip_or_status, METHOD_EXIT_RETURN);
        assert!(matches!(result, Zval::Long(6)));
        assert_eq!(exits.len(), 1);
        assert_eq!(
            (exits[0].next_ip, exits[0].timeout_remaining),
            (header, poll)
        );

        // The second addition overflows. Resume with the multiplication
        // result live at ASSIGN_OP, then finish in this native activation.
        let (exit, result, frame, exits) = run(Zval::Long(4), i64::MAX - 3, poll);
        assert_eq!(exit.next_ip_or_status, METHOD_EXIT_RETURN);
        assert!(matches!(result, Zval::Long(4)));
        assert!(matches!(frame.slots[2], Zval::Double(_)));
        assert_eq!(oa.ops[exits[0].next_ip].code, Opcode::AssignOp);

        let (exit, _, frame, _) = run(Zval::Long(9), 0, 3);
        assert_eq!(
            (exit.next_ip_or_status, exit.timeout_remaining),
            (header, 0)
        );
        assert!(matches!(
            frame.slots[..3],
            [Zval::Long(3), _, Zval::Long(18)]
        ));
    }
}
