//! Backedge hotness, specialization retries and OSR entry.
use super::*;

impl OpArrayJit {
    pub(super) fn can_probe_ir(slot: &LoopSlot, oa: &OpArray) -> bool {
        matches!(slot.state, LoopState::Cold)
            && slot.hits >= LOOP_HOT_THRESHOLD / 2
            && slot.backedge_ip - slot.header_ip < ir::MAX_LOOP_OPS as u32
            && slot.last_failed_closure == 0
            && slot.recompiles == 0
            && ir::probe_candidate(&oa.ops[slot.header_ip as usize..=slot.backedge_ip as usize])
    }

    /// Cheap backedge check called inside `'pure: loop`: returns `true` when
    /// `target` is ready to enter or compile via OSR.
    #[inline]
    pub(crate) fn should_osr_at_backedge(&self, target: usize, allow_method_osr: bool) -> bool {
        if !self.has_loops {
            return false;
        }
        let mut loops = self.loops.borrow_mut();
        for slot in loops.iter_mut() {
            if slot.header_ip as usize == target {
                return match slot.state {
                    LoopState::Ir(_) => true,
                    LoopState::Unsupported => {
                        allow_method_osr
                            && !self.method_unsupported.get()
                            && !self.method_inline_return.get()
                    }
                    LoopState::Cold => {
                        self.dirty.set(true);
                        slot.hits = slot.hits.saturating_add(1);
                        slot.hits >= LOOP_HOT_THRESHOLD
                            || self.probe_ir.get() == Some(slot.header_ip)
                    }
                };
            }
        }
        false
    }

    /// Both interpreter backedges and framed headers can reach the hot
    /// threshold. Share specialization, retry and publication accounting.
    pub(super) fn osr_entry(
        &self,
        vm: &Vm<'_>,
        fi: usize,
        oa: &crate::opcode::OpArrayRef,
        ip: usize,
    ) -> Option<(usize, ir::LoopEntryFn)> {
        let mut probe_only = false;
        let (slot_idx, backedge_ip, entry_fn, last_failed_closure) = {
            let mut loops = self.loops.borrow_mut();
            let idx = loops.iter().position(|s| s.header_ip as usize == ip)?;
            let slot = &mut loops[idx];
            match slot.state {
                LoopState::Unsupported => return None,
                LoopState::Ir(f) => (idx, slot.backedge_ip as usize, Some(f), 0),
                LoopState::Cold => {
                    self.dirty.set(true);
                    if self.probe_ir.get() == Some(slot.header_ip) {
                        self.probe_ir.set(None);
                        probe_only = slot.hits < LOOP_HOT_THRESHOLD;
                    } else {
                        slot.hits = slot.hits.saturating_add(1);
                        if slot.hits < LOOP_HOT_THRESHOLD {
                            return None;
                        }
                    }
                    (
                        idx,
                        slot.backedge_ip as usize,
                        None,
                        slot.last_failed_closure,
                    )
                }
            }
        };

        let entry = match entry_fn {
            Some(f) => f,
            None => {
                // Scan only on failure or retry. Skip recompilation while the
                // same unsupported dynamic closure is still active.
                let retry = (last_failed_closure != 0)
                    .then(|| active_dynamic_closure_func(vm, fi, oa, ip, backedge_ip));
                if retry == Some(last_failed_closure) {
                    self.loops.borrow_mut()[slot_idx].hits = 0;
                    return None;
                }
                let ir_entry = ir::compile_loop(vm, fi, oa, ip, backedge_ip);
                // An early miss leaves the normal hotness threshold intact.
                if probe_only && ir_entry.is_none() {
                    return None;
                }
                match ir_entry {
                    Some(f) => {
                        #[cfg(test)]
                        TEST_COMPILED_LOOPS.set(TEST_COMPILED_LOOPS.get() + 1);
                        self.dirty.set(true);
                        let mut loops = self.loops.borrow_mut();
                        loops[slot_idx].fails = 0;
                        loops[slot_idx].last_failed_closure = 0;
                        self.published(vm, oa);
                        // Framed and frameless entries remain eligible alongside OSR.
                        loops[slot_idx].state = LoopState::Ir(f);
                        f
                    }
                    None => {
                        self.dirty.set(true);
                        let mut loops = self.loops.borrow_mut();
                        let slot = &mut loops[slot_idx];
                        let cur_dyn_func = retry.unwrap_or_else(|| {
                            active_dynamic_closure_func(vm, fi, oa, ip, backedge_ip)
                        });
                        if cur_dyn_func != 0 && slot.recompiles < 32 {
                            // Retry a polymorphic call site when the closure changes.
                            slot.last_failed_closure = cur_dyn_func;
                            slot.hits = 0;
                        } else {
                            slot.state = LoopState::Unsupported;
                        }
                        return None;
                    }
                }
            }
        };

        Some((slot_idx, entry))
    }

    /// Attempt to enter (or compile & enter) a JIT loop at `ip`.
    /// Returns `Some(next_ip)` when the JIT ran and made progress (updating
    /// `*timeout_countdown` if a timer is armed), or `None` to fall through to
    /// the interpreter at `ip`.
    #[inline]
    pub(crate) fn try_osr(
        &self,
        vm: &mut Vm<'_>,
        fi: usize,
        oa: &crate::opcode::OpArrayRef,
        ip: usize,
        timeout_countdown: &mut u32,
    ) -> Option<usize> {
        if !self.has_loops || vm.timer.armed() || vm.sandbox.is_some() {
            return None;
        }
        let (slot_idx, entry) = self.osr_entry(vm, fi, oa, ip)?;

        #[cfg(feature = "ext-parallel")]
        let parallel = vm.parallel_interrupt.is_some();
        #[cfg(not(feature = "ext-parallel"))]
        let parallel = false;
        let armed = vm.timer.armed() || parallel;
        let budget = if armed {
            u64::from(*timeout_countdown)
        } else {
            UNARMED_JIT_BUDGET
        };

        let slots_ptr = vm.frames[fi].slots.as_mut_ptr();
        let literals_ptr = oa.literals.as_ptr();
        let oa_ptr = oa.as_ptr();
        let vm_ptr = vm as *mut Vm<'_>;

        let exit = unsafe { entry(vm_ptr, slots_ptr, literals_ptr, oa_ptr, fi, budget) };

        if armed {
            *timeout_countdown = exit.timeout_remaining.min(u64::from(u32::MAX)) as u32;
        } else if exit.timeout_remaining == 0 {
            *timeout_countdown = 0;
        }

        // If we deopted at the exact header IP without running out of budget,
        // fall through to the interpreter so it executes the failing op cleanly.
        if exit.next_ip == ip && exit.timeout_remaining > 0 {
            if exit.timeout_remaining == budget {
                let mut loops = self.loops.borrow_mut();
                let slot = &mut loops[slot_idx];
                slot.fails = slot.fails.saturating_add(1);
                if slot.fails >= 2 {
                    if slot.recompiles < 32 {
                        // Pre-header specialization miss (e.g., new closure or type):
                        // reset to Cold so it recompiles for the new specialization!
                        slot.recompiles += 1;
                        slot.fails = 0;
                        slot.hits = 0;
                        slot.state = LoopState::Cold;
                    } else {
                        slot.state = LoopState::Unsupported;
                    }
                }
            }
            return None;
        }
        Some(exit.next_ip)
    }
}

/// If `[header_ip..=backedge_ip]` contains an `InitDynamicCall` targeting a CV
/// closure, return that closure's `Func` pointer identity (or 0 otherwise).
#[inline]
fn active_dynamic_closure_func(
    vm: &Vm<'_>,
    fi: usize,
    oa: &OpArray,
    header_ip: usize,
    backedge_ip: usize,
) -> usize {
    for op in &oa.ops[header_ip..=backedge_ip] {
        if op.code == Opcode::InitDynamicCall
            && let crate::opcode::Operand::Cv(cv) = op.op2
            && let Some(Zval::Obj(obj)) = vm.frames[fi].slots.get(cv as usize)
            && let Ok(extra) = obj.extra.try_borrow()
            && let crate::object::Extra::Closure(cl) = &*extra
        {
            return (&*cl.func as *const crate::func::Func) as usize;
        }
    }
    0
}
