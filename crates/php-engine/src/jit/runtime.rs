//! VM runtime trampolines for Tier-1 JIT function calls and loop OSR.

use std::rc::Rc;

use smallvec::SmallVec;

use crate::func::{Func, acc};
use crate::opcode::{OpArray, Operand};
use crate::vm::{Call, Frame, Vm, fflags};
use crate::zval::Zval;

use super::{
    CompiledFunc, CompiledLoop, FUNC_JIT_THRESHOLD, FuncJitState, JitCtx, JitRuntime,
    LOOP_OSR_THRESHOLD, LoopCacheEntry, LoopJitState, MAX_JIT_SLOTS, STATUS_DEOPT,
    STATUS_FALLBACK_ENTRY, STATUS_OK, ScalarTy,
};

/// Cap native recursive JIT call depth so deep/infinite recursion bails out
/// cleanly to the interpreter long before exhausting the OS thread stack.
const MAX_NATIVE_REC_DEPTH: i32 = 512;

impl Vm {
    pub(crate) fn ensure_jit_runtime(&mut self) -> Option<&mut JitRuntime> {
        if self.jit_runtime.is_none() {
            let _pause = crate::mem::pause();
            let mut rt = JitRuntime::new(self.jit_vm_id)?;
            if self.jit_print_stats {
                rt.print_stats = true;
            }
            self.jit_runtime = Some(Box::new(rt));
        }
        self.jit_runtime.as_deref_mut()
    }

    /// Attempt Loop-Region OSR on a taken backward jump (`backedge_ip -> header_ip`).
    /// Returns `true` if native JIT code ran (updating `frames[fi].ip` and slots).
    pub(crate) fn try_jit_loop(
        &mut self,
        fi: usize,
        oa: &Rc<OpArray>,
        header_ip: usize,
        backedge_ip: usize,
    ) -> bool {
        let header32 = header_ip as u32;
        let back32 = backedge_ip as u32;

        // 1. Lookup or increment hit count in per-OpArray loop cache.
        let mut compiled: Option<Rc<CompiledLoop>> = None;
        let mut should_compile = false;
        {
            let mut jit = oa.jit.borrow_mut();
            jit.ensure_vm(self.jit_vm_id);
            if let Some(entry) = jit
                .loops
                .iter_mut()
                .find(|e| e.header_ip == header32 && e.backedge_ip == back32)
            {
                match &entry.state {
                    LoopJitState::Compiled(c) => compiled = Some(c.clone()),
                    LoopJitState::Unsupported => return false,
                    LoopJitState::Profiling => {
                        entry.hits += 1;
                        if entry.hits >= LOOP_OSR_THRESHOLD {
                            should_compile = true;
                        } else {
                            return false;
                        }
                    }
                }
            } else {
                let _pause = crate::mem::pause();
                jit.loops.push(LoopCacheEntry {
                    header_ip: header32,
                    backedge_ip: back32,
                    hits: 1,
                    state: LoopJitState::Profiling,
                });
                return false;
            }
        }

        // 2. Analyze BEFORE constructing Cranelift JITRuntime, with PHP heap accounting paused.
        if should_compile {
            let _pause = crate::mem::pause();
            let plan =
                super::analyze::analyze_loop(oa, header_ip, backedge_ip, &self.frames[fi].slots);
            let res = plan.and_then(|p| {
                self.ensure_jit_runtime()
                    .and_then(|rt| rt.compile_loop_plan(oa, &p))
                    .map(Rc::new)
            });

            let mut jit = oa.jit.borrow_mut();
            if let Some(entry) = jit
                .loops
                .iter_mut()
                .find(|e| e.header_ip == header32 && e.backedge_ip == back32)
            {
                match res {
                    Some(c) => {
                        entry.state = LoopJitState::Compiled(c.clone());
                        compiled = Some(c);
                    }
                    None => {
                        entry.state = LoopJitState::Unsupported;
                        return false;
                    }
                }
            }
        }

        let Some(cl) = compiled else {
            return false;
        };

        // 3. Entry guard: unbox all live-in scalar slots and verify written slots aren't refs.
        let mut buf = [0i64; MAX_JIT_SLOTS];
        {
            let slots = &self.frames[fi].slots;
            for (idx, &(php_slot, ty)) in cl.slots.iter().enumerate() {
                let Some(val) = slots.get(php_slot as usize) else {
                    return false;
                };
                if (cl.live_in_mask & (1u64 << idx)) != 0 {
                    let Some(raw) = ty.encode_zval(val) else {
                        return false;
                    };
                    buf[idx] = raw;
                } else if (cl.written_mask & (1u64 << idx)) != 0 && val.is_ref() {
                    return false;
                }
            }
        }

        // 4. Execute native loop code.
        let mut ctx = JitCtx::new(
            crate::builtins::pcntl::interrupt_flag_ptr(),
            self.timer.expired_flag_ptr(),
            0,
        );
        // SAFETY: `buf` has space for `MAX_JIT_SLOTS` i64s (>= `cl.slots.len()`), and
        // `ctx` is valid for the duration of the native call.
        let target_ip = unsafe { (cl.entry_fn)(buf.as_mut_ptr(), &mut ctx) };

        if let Some(rt) = self.jit_runtime.as_deref_mut() {
            rt.stats.loop_osr_entries += 1;
            if ctx.status == STATUS_DEOPT {
                rt.stats.deopts += 1;
            }
        }

        // 5. Write back modified / valid scalar slots and advance IP.
        let valid_mask = cl.valid_mask_for_ip(target_ip);
        let write_mask = if ctx.status == STATUS_OK {
            valid_mask & cl.written_mask
        } else {
            valid_mask
        };
        {
            let slots = &mut self.frames[fi].slots;
            for (idx, &(php_slot, ty)) in cl.slots.iter().enumerate() {
                if (write_mask & (1u64 << idx)) != 0 {
                    slots[php_slot as usize] = ty.decode_zval(buf[idx]);
                }
            }
        }
        self.frames[fi].ip = target_ip;

        // 6. If deopt was triggered by timeout or async signal, deliver it immediately.
        if ctx.status == STATUS_DEOPT {
            if self.timer.armed() && self.timer.expired() {
                let _ = self.timer_tick();
            } else if crate::builtins::pcntl::interrupt_pending() {
                crate::builtins::pcntl::dispatch_interrupt(self);
            }
        }

        true
    }

    /// Attempt whole-function Tier-1 JIT execution for a user function call.
    /// Returns `Some(ret_opt)` if handled (matching `do_call`'s return value),
    /// or `None` to fall back cleanly to the interpreter.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_jit_function(
        &mut self,
        fi: usize,
        ret: Operand,
        unused: bool,
        nested: bool,
        func: &Rc<Func>,
        oa: &Rc<OpArray>,
        call: &mut Call,
    ) -> Option<Option<Zval>> {
        // Quick structural eligibility gate (all cheap integer/option checks).
        if call.is_ctor
            || call.this.is_some()
            || call.closure.is_some()
            || call.named.is_some()
            || call.has_named
            || self.exc_handler_call
            || self.error_handler_call
            || self.delayed_oom.is_some()
            || func.flags
                & (acc::ABSTRACT
                    | acc::DEPRECATED
                    | acc::NODISCARD
                    | acc::CTOR
                    | acc::CLOSURE
                    | acc::RETURN_REFERENCE
                    | acc::VARIADIC
                    | acc::HAS_HOOKS)
                != 0
            || call.args.len() != func.params.len()
            || call.args.len() > 8
        {
            return None;
        }

        // Check incoming argument scalar types (no refs/objects/strings/arrays).
        let mut arg_tys = SmallVec::<[ScalarTy; 8]>::new();
        for a in &call.args {
            arg_tys.push(ScalarTy::from_zval(a)?);
        }

        // 1. Lookup or profile in per-OpArray cache.
        let mut compiled: Option<Rc<CompiledFunc>> = None;
        let mut should_compile = false;
        {
            let mut jit = oa.jit.borrow_mut();
            jit.ensure_vm(self.jit_vm_id);
            match &jit.func {
                FuncJitState::Compiled(c) => compiled = Some(c.clone()),
                FuncJitState::Unsupported => return None,
                FuncJitState::Unprofiled => {
                    jit.call_count += 1;
                    let threshold = if jit.op_array_has_backedge(oa) {
                        1
                    } else {
                        FUNC_JIT_THRESHOLD
                    };
                    if jit.call_count >= threshold {
                        should_compile = true;
                    } else {
                        return None;
                    }
                }
            }
        }

        // 2. Analyze BEFORE constructing Cranelift JITRuntime, with PHP heap accounting paused.
        if should_compile {
            let _pause = crate::mem::pause();
            let allow_self_call = func.scope.is_none()
                && !func.name.is_empty()
                && self
                    .functions
                    .get(&func.name.to_ascii_lowercase())
                    .is_some_and(|f| Rc::ptr_eq(f, func));
            let plan = super::analyze::analyze_function(oa, func, &arg_tys, allow_self_call);
            let res = plan.and_then(|p| {
                self.ensure_jit_runtime()
                    .and_then(|rt| rt.compile_function_plan(oa, &p))
                    .map(Rc::new)
            });

            let mut jit = oa.jit.borrow_mut();
            match res {
                Some(c) => {
                    jit.func = FuncJitState::Compiled(c.clone());
                    compiled = Some(c);
                }
                None => {
                    jit.func = FuncJitState::Unsupported;
                    return None;
                }
            }
        }

        let cf = compiled?;
        if cf.param_tys.as_slice() != arg_tys.as_slice() {
            return None;
        }
        if cf.is_recursive {
            // Re-verify the global function table still resolves self-name to `func`.
            let still_self = func.scope.is_none()
                && self
                    .functions
                    .get(&func.name.to_ascii_lowercase())
                    .is_some_and(|f| Rc::ptr_eq(f, func));
            if !still_self {
                return None;
            }
        }

        // 3. Unbox arguments into stack buffer.
        let mut buf = [0i64; MAX_JIT_SLOTS];
        for (i, (a, &ty)) in call.args.iter().zip(cf.param_tys.iter()).enumerate() {
            buf[i] = ty.encode_zval(a)?;
        }

        // 4. Execute native function.
        let mut ctx = JitCtx::new(
            crate::builtins::pcntl::interrupt_flag_ptr(),
            self.timer.expired_flag_ptr(),
            MAX_NATIVE_REC_DEPTH,
        );
        // SAFETY: `buf` holds `MAX_JIT_SLOTS` i64 slots and `ctx` is live across the call.
        let raw_ret = unsafe { (cf.entry_fn)(buf.as_mut_ptr(), &mut ctx) };

        if let Some(rt) = self.jit_runtime.as_deref_mut() {
            rt.stats.func_entries += 1;
            if ctx.status == STATUS_DEOPT {
                rt.stats.deopts += 1;
            } else if ctx.status == STATUS_FALLBACK_ENTRY {
                rt.stats.fallbacks += 1;
            }
        }

        match ctx.status {
            STATUS_OK => {
                // Consume scalar args (no destructors possible for scalars).
                call.args.clear();
                if self.timer.armed() && self.timer.expired() {
                    self.execution_timeout();
                    return Some(None);
                }
                if crate::builtins::pcntl::interrupt_pending() {
                    crate::builtins::pcntl::dispatch_interrupt(self);
                    if self.exception.is_some() || self.exiting || self.bailout {
                        return Some(None);
                    }
                }
                let val = match cf.ret_ty {
                    Some(ty) => ty.decode_zval(raw_ret),
                    None => Zval::Null,
                };
                if nested {
                    Some(Some(val))
                } else {
                    if !unused {
                        self.set(fi, ret, val);
                    }
                    Some(None)
                }
            }
            STATUS_FALLBACK_ENTRY => {
                // Pure function with zero side effects: let the interpreter execute from entry.
                None
            }
            STATUS_DEOPT => {
                // Non-recursive leaf function deopted mid-body: materialize the PHP frame at
                // `ctx.resume_ip` with exact spilled slots and let the VM resume seamlessly!
                call.args.clear();
                let mut slots = vec![Zval::Undef; oa.num_slots as usize];
                let valid_mask = cf.valid_mask_for_ip(ctx.resume_ip);
                for (idx, &(php_slot, ty)) in cf.slots.iter().enumerate() {
                    if (valid_mask & (1u64 << idx)) != 0 {
                        slots[php_slot as usize] = ty.decode_zval(buf[idx]);
                    }
                }
                let mut f = Frame::with_slots(func.clone(), Some(oa.clone()), slots);
                f.ip = ctx.resume_ip;
                f.num_args = cf.param_tys.len() as u32;
                f.ret_op = ret;
                f.call_line = self.frames.get(fi).map(|x| x.line()).unwrap_or(0);
                f.called_scope = call.called_scope.take().or_else(|| f.scope.clone());
                if unused {
                    f.flags |= fflags::RESULT_UNUSED;
                }
                if self.timer.armed() && self.timer.expired() {
                    self.frames.push(f);
                    let _ = self.timer_tick();
                    return Some(None);
                }
                if nested {
                    f.flags |= fflags::NESTED;
                    let base = self.frames.len();
                    self.frames.push(f);
                    self.execute(base);
                    if self.exception.is_some() {
                        let v = std::mem::take(&mut self.nested_ret);
                        drop(v);
                    }
                    if self.exception.is_some() || self.exiting || self.bailout {
                        return Some(None);
                    }
                    return Some(Some(std::mem::take(&mut self.nested_ret)));
                }
                self.frames.push(f);
                Some(None)
            }
            _ => None,
        }
    }
}
