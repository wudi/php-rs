//! VM entry and resume logic for compiled functions and loop regions.

use std::rc::Rc;

use smallvec::SmallVec;

use crate::func::{FuncRef, acc};
use crate::opcode::{OpArrayRef, Operand};
use crate::value_buffer::ValueBuffer;
use crate::vm::iter::FeIter;
use crate::vm::{Call, Frame, Vm, fflags};
use crate::zval::{ZStr, Zval};

use super::{
    CompiledFunc, CompiledLoop, FUNC_JIT_THRESHOLD, FuncJitState, FunctionEntry, JitCtx,
    JitIterBuf, JitRuntime, LOOP_OSR_THRESHOLD, LoopCacheEntry, LoopJitState, MAX_JIT_SLOTS,
    STATUS_DEOPT, STATUS_FALLBACK_ENTRY, STATUS_OK, ValTy,
};

/// Limit the private frame storage used by compiled recursive calls.
const MAX_CHECKED_REC_DEPTH: i32 = 512;

struct JitCallSite<'a> {
    caller: usize,
    ret: Operand,
    unused: bool,
    nested: bool,
    func: &'a FuncRef,
    oa: &'a OpArrayRef,
}

fn restore_function_scalars(
    compiled: &CompiledFunc,
    valid_mask: u64,
    buf: &[i64; MAX_JIT_SLOTS],
    slots: &mut ValueBuffer,
) {
    for (idx, &(php_slot, ty)) in compiled.slots.iter().enumerate() {
        if (valid_mask & (1u64 << idx)) != 0
            && let ValTy::Scalar(s) = ty
        {
            slots[php_slot as usize] = s.decode_zval(buf[idx]);
        }
    }
}

impl Vm<'_> {
    fn jit_builtin_targets(
        &self,
    ) -> Rc<crate::array::FastHashMap<std::borrow::Cow<'static, [u8]>, crate::func::BuiltinFn>>
    {
        // Intrinsics implement bundled PHP behavior, never an arbitrary host
        // function registered under the same name. The usual builtin-only
        // registry shares its map without rebuilding it.
        if self
            .extension_registry()
            .definitions()
            .iter()
            .all(|module| module.is_builtin())
        {
            return self.builtin_fns.clone();
        }
        Rc::new(
            self.builtin_fns
                .iter()
                .filter(|(name, _)| !self.extension_registry().is_custom_function(name))
                .map(|(name, handler)| (name.clone(), *handler))
                .collect(),
        )
    }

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
    pub(crate) fn try_jit_loop(
        &mut self,
        fi: usize,
        oa: &OpArrayRef,
        header_ip: usize,
        backedge_ip: usize,
    ) -> bool {
        let header32 = header_ip as u32;
        let back32 = backedge_ip as u32;

        // 1. Lookup or increment hit count in per-OpArray loop cache.
        let mut compiled: Option<Rc<CompiledLoop>> = None;
        let mut should_compile = false;
        let mut oa_fp = 0u64;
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
                            oa_fp = jit.fingerprint(oa);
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

        // 2. Analyze using the current request types, with PHP heap accounting paused.
        if should_compile {
            let _pause = crate::mem::pause();
            let frame_scope = self.frames[fi].scope.as_ref().map(|c| c.id);
            let allow_persistent = self
                .ini
                .get(b"disable_functions".as_slice())
                .is_none_or(|v| v.is_empty());
            let builtin_targets = self.jit_builtin_targets();
            let plan = super::analyze::analyze_loop(
                oa,
                header_ip,
                backedge_ip,
                &self.frames[fi].slots,
                self.frames[fi].iters(),
                self.frames[fi].this.as_ref(),
                frame_scope,
                &self.functions,
                &builtin_targets,
            );
            let res = plan.and_then(|p| {
                self.ensure_jit_runtime()
                    .and_then(|rt| rt.compile_or_get_loop(oa, oa_fp, &p, allow_persistent))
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

        // 3. Entry guard: verify `$this`, scalars, packed arrays, objects, and live foreach iterators.
        if let Some(expected_cid) = cl.this_class_id
            && self.frames[fi].this.as_ref().map(|o| o.ce().id) != Some(expected_cid)
        {
            return false;
        }
        let mut objects = None;
        let this_word = if cl.this_class_id.is_some() {
            let receiver = self.frames[fi].this.as_ref().expect("guarded receiver");
            objects
                .get_or_insert_with(super::object_owner::Scope::enter)
                .pin_this(receiver)
        } else {
            0
        };
        let strings = if cl.uses_string_owners {
            let Some(scope) = super::string_owner::Scope::enter_with_inlines(
                &oa.literals,
                &cl.inlined_oas,
                cl.total_str_bufs,
                self.precision,
            ) else {
                return false;
            };
            Some(scope)
        } else {
            None
        };
        let mut buf = [0i64; MAX_JIT_SLOTS];
        let mut ctx = JitCtx::new(this_word, 0);
        ctx.class_ids = cl.class_ids;
        let arrays = cl
            .slots
            .iter()
            .any(|(_, ty)| matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr))
            .then(super::array_owner::Scope::enter)
            .or_else(|| (!cl.fe_iters.is_empty()).then(super::array_owner::Scope::enter));
        let mut moved_str_slots: SmallVec<[(usize, usize, usize); 4]> = SmallVec::new();
        {
            let frame = &mut self.frames[fi];
            // Check live foreach iterators first (before any COW separation).
            for (iid, fi_meta) in cl.fe_iters.iter().enumerate() {
                if fi_meta.arr_php_slot.is_none() {
                    let Some((_, FeIter::Arr { arr, pos })) = frame
                        .iters()
                        .iter()
                        .find(|(s, _)| *s == fi_meta.iter_tmp_slot)
                    else {
                        return false;
                    };
                    if !arr.is_dense_packed() {
                        return false;
                    }
                    ctx.iters[iid] = JitIterBuf {
                        arr: 0,
                        pos: *pos as i64,
                        len: arr.len() as i64,
                    };
                }
            }

            let slots = &mut frame.slots;
            for (idx, &(php_slot, ty)) in cl.slots.iter().enumerate() {
                if matches!(ty, ValTy::FeIter(_)) {
                    continue;
                }
                let Some(val) = slots.get(php_slot as usize) else {
                    return false;
                };
                if (cl.live_in_mask & (1u64 << idx)) != 0 {
                    match ty {
                        ValTy::Scalar(s) => {
                            let Some(raw) = s.encode_zval(val) else {
                                return false;
                            };
                            buf[idx] = raw;
                        }
                        ValTy::PackedArr(_) => {
                            let Zval::Arr(rc) = val else {
                                return false;
                            };
                            if !rc.is_packed() {
                                return false;
                            }
                            if (cl.dense_arr_mask & (1u64 << idx)) != 0 && !rc.is_dense_packed() {
                                return false;
                            }
                        }
                        ValTy::AssocArr => {
                            if !matches!(val, Zval::Arr(_)) {
                                return false;
                            }
                        }
                        ValTy::Obj(expected_cid) => {
                            let Zval::Obj(o) = val else {
                                return false;
                            };
                            if o.ce().id != expected_cid {
                                return false;
                            }
                            buf[idx] = objects
                                .get_or_insert_with(super::object_owner::Scope::enter)
                                .pin(idx, o);
                        }
                        ValTy::Str => {
                            let Zval::Str(s) = val else {
                                return false;
                            };
                            if cl.str_buf_slots.binary_search(&php_slot).is_ok() {
                                continue;
                            }
                            let Some(summary) =
                                super::string_owner::entry_word(s, cl.uses_string_owners)
                            else {
                                return false;
                            };
                            buf[idx] = summary;
                        }
                        ValTy::FeIter(_) => {}
                    }
                } else if (cl.written_mask & (1u64 << idx)) != 0 && val.is_ref() {
                    return false;
                }
            }
            // Finish all guards before moving any live PHP owner into the scope.
            for &php_slot in &cl.str_buf_slots {
                if let Some(idx) = cl.slots.iter().position(|&(slot, _)| slot == php_slot)
                    && cl.live_in_mask & (1u64 << idx) != 0
                    && !matches!(slots.get(php_slot as usize), Some(Zval::Str(_)))
                {
                    return false;
                }
            }
            for (id, &php_slot) in cl.str_buf_slots.iter().enumerate() {
                if let Some(idx) = cl.slots.iter().position(|&(slot, _)| slot == php_slot)
                    && cl.live_in_mask & (1u64 << idx) != 0
                {
                    let Zval::Str(value) =
                        std::mem::replace(&mut slots[php_slot as usize], Zval::Undef)
                    else {
                        unreachable!()
                    };
                    match super::string_owner::seed_buffer(id, value) {
                        Ok(word) => buf[idx] = word,
                        Err(value) => {
                            slots[php_slot as usize] = Zval::Str(value);
                            for &(_, slot, old_id) in &moved_str_slots {
                                slots[slot] = Zval::Str(
                                    super::string_owner::value((old_id + 1) as i64)
                                        .expect("admitted buffer"),
                                );
                            }
                            return false;
                        }
                    }
                    if moved_str_slots.len() == moved_str_slots.capacity() {
                        let _metadata = crate::mem::pause();
                        moved_str_slots.reserve(1);
                    }
                    moved_str_slots.push((idx, php_slot as usize, id));
                }
            }
        }

        // Every entry guard has finished. Move canonical inputs and live PHP
        // snapshots into fixed scope slots; no extra owner alters COW counts.
        {
            let frame = &mut self.frames[fi];
            for (iid, meta) in cl.fe_iters.iter().enumerate() {
                if meta.arr_php_slot.is_none() {
                    let iters = &mut frame.cold_mut().iters;
                    let position = iters
                        .iter()
                        .position(|(slot, _)| *slot == meta.iter_tmp_slot)
                        .expect("guarded iterator");
                    let (_, FeIter::Arr { arr, .. }) = iters.remove(position) else {
                        unreachable!()
                    };
                    ctx.iters[iid].arr = super::array_owner::seed(MAX_JIT_SLOTS + iid, arr);
                }
            }
            for (idx, &(php_slot, ty)) in cl.slots.iter().enumerate() {
                if cl.live_in_mask & (1u64 << idx) != 0
                    && matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr)
                {
                    let Zval::Arr(owner) =
                        std::mem::replace(&mut frame.slots[php_slot as usize], Zval::Undef)
                    else {
                        unreachable!()
                    };
                    buf[idx] = super::array_owner::seed(idx, owner);
                }
            }
        }

        // 4. Execute the compiled loop.
        let poll = self.timer.jit_poll_scope();
        let target_ip = match cl.entry.execute(&mut buf, &mut ctx) {
            Ok(target) => target,
            Err(resume) => {
                ctx.status = STATUS_DEOPT;
                resume
            }
        };
        ctx.resume_ip = target_ip;
        drop(poll);
        drop(objects);

        for (idx, &(php_slot, ty)) in cl.slots.iter().enumerate() {
            if cl.live_in_mask & (1u64 << idx) != 0
                && matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr)
            {
                self.frames[fi].slots[php_slot as usize] = Zval::Arr(
                    super::array_owner::take(super::array_owner::word(idx))
                        .expect("moved array input"),
                );
            }
        }

        if let Some(rt) = self.jit_runtime.as_deref_mut() {
            rt.stats.loop_osr_entries += 1;
            rt.stats.native_loop_entries += u64::from(cl.entry.is_native());
            if ctx.status == STATUS_DEOPT {
                rt.stats.deopts += 1;
            }
        }

        // 5. Write back modified / valid scalar slots and sync foreach iterator positions.
        let valid_mask = cl.valid_mask_for_ip(target_ip);
        let write_mask = if ctx.status == STATUS_OK {
            valid_mask & cl.written_mask
        } else {
            valid_mask
        };
        {
            let frame = &mut self.frames[fi];
            // Recover owned handles before replacing slots. No string payload
            // is copied and aliases retain their original header/flags.
            let mut str_writes: SmallVec<[(usize, ZStr); 4]> = SmallVec::new();
            for (idx, &(php_slot, ty)) in cl.slots.iter().enumerate() {
                if cl.uses_string_owners
                    && (write_mask & (1u64 << idx)) != 0
                    && ty == ValTy::Str
                    && let Some(value) = super::string_owner::value(buf[idx])
                {
                    if str_writes.len() == str_writes.capacity() {
                        let _metadata = crate::mem::pause();
                        str_writes.reserve(1);
                    }
                    str_writes.push((php_slot as usize, value));
                }
            }
            // A moved live-in owner must also return on exits before its first write.
            for &(idx, php_slot, id) in &moved_str_slots {
                if write_mask & (1u64 << idx) == 0 {
                    if str_writes.len() == str_writes.capacity() {
                        let _metadata = crate::mem::pause();
                        str_writes.reserve(1);
                    }
                    str_writes.push((
                        php_slot,
                        super::string_owner::value((id + 1) as i64).expect("admitted buffer"),
                    ));
                }
            }
            for (idx, &(php_slot, ty)) in cl.slots.iter().enumerate() {
                if (write_mask & (1u64 << idx)) != 0
                    && let ValTy::Scalar(s) = ty
                {
                    frame.slots[php_slot as usize] = s.decode_zval(buf[idx]);
                }
            }
            for (php_slot, s) in str_writes {
                frame.slots[php_slot] = Zval::Str(s);
            }
            for (iid, meta) in cl.fe_iters.iter().enumerate() {
                let ib = ctx.iters[iid];
                if let Some(arr) = super::array_owner::take(ib.arr) {
                    let value = FeIter::Arr {
                        arr,
                        pos: ib.pos.max(0) as usize,
                    };
                    let iters = &mut frame.cold_mut().iters;
                    if let Some((_, old)) = iters
                        .iter_mut()
                        .find(|(slot, _)| *slot == meta.iter_tmp_slot)
                    {
                        *old = value;
                    } else {
                        iters.push((meta.iter_tmp_slot, value));
                    }
                }
            }
        }
        drop(arrays);
        drop(strings);
        self.frames[fi].ip = target_ip;

        // 6. Deliver timeout or async signal immediately if it triggered deopt.
        // The resume ip is the opcode about to run, same as Zend's jump target.
        if ctx.status == STATUS_DEOPT {
            if self.timer.armed() && self.timer.expired() {
                let _ = self.timer_tick_at(true);
            } else if crate::builtins::pcntl::interrupt_pending() {
                crate::builtins::pcntl::dispatch_interrupt(self);
            }
        }

        true
    }

    /// Attempt whole-function Tier-1 / Tier-2 / Tier-3 JIT execution for a user function call.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_jit_function(
        &mut self,
        fi: usize,
        ret: Operand,
        unused: bool,
        nested: bool,
        func: &FuncRef,
        oa: &OpArrayRef,
        call: &mut Call,
    ) -> Option<Option<Zval>> {
        let cached = {
            let jit = oa.jit.borrow();
            if jit.vm_id == self.jit_vm_id {
                match &jit.func {
                    FuncJitState::Compiled(compiled) => Some(compiled.clone()),
                    FuncJitState::Unsupported => return None,
                    FuncJitState::Unprofiled => None,
                }
            } else {
                None
            }
        };
        if call.is_ctor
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

        let cf = match cached {
            Some(compiled) => compiled,
            None => self.profile_jit_function(func, oa, call)?,
        };
        if cf.this_class_id != call.this.as_ref().map(|o| o.ce().id)
            || cf.param_tys.len() != call.args.len()
        {
            return None;
        }
        let site = JitCallSite {
            caller: fi,
            ret,
            unused,
            nested,
            func,
            oa,
        };
        match &cf.entry {
            FunctionEntry::Checked(code) => self.call_checked_function(site, call, &cf, code),
            #[cfg(any(
                all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
                all(target_arch = "x86_64", target_os = "linux")
            ))]
            FunctionEntry::Native(code) => self.call_native_function(site, call, &cf, code),
            #[cfg(any(
                all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
                all(target_arch = "x86_64", target_os = "linux")
            ))]
            FunctionEntry::Tiered { checked, leaf } => {
                if let Some(code) = leaf.native() {
                    {
                        let _pause = crate::mem::pause();
                        let mut promoted = (*cf).clone();
                        promoted.entry = FunctionEntry::Native(code.clone());
                        oa.jit.borrow_mut().func = FuncJitState::Compiled(Rc::new(promoted));
                    }
                    self.call_native_function(site, call, &cf, code)
                } else {
                    self.call_checked_function(site, call, &cf, checked)
                }
            }
        }
    }

    #[cold]
    fn profile_jit_function(
        &mut self,
        func: &FuncRef,
        oa: &OpArrayRef,
        call: &Call,
    ) -> Option<Rc<CompiledFunc>> {
        let mut arg_tys = SmallVec::<[ValTy; 8]>::new();
        for arg in &call.args {
            let ty = ValTy::from_zval(arg)?;
            if matches!(ty, ValTy::FeIter(_)) {
                return None;
            }
            arg_tys.push(ty);
        }

        let oa_fp = {
            let mut jit = oa.jit.borrow_mut();
            jit.ensure_vm(self.jit_vm_id);
            jit.call_count += 1;
            let threshold = if jit.op_array_has_backedge(oa) {
                1
            } else {
                FUNC_JIT_THRESHOLD
            };
            if jit.call_count < threshold {
                return None;
            }
            jit.fingerprint(oa)
        };

        let _pause = crate::mem::pause();
        let allow_self_call = call.this.is_none()
            && func.scope.is_none()
            && !func.name.is_empty()
            && self
                .functions
                .get(&func.name.to_ascii_lowercase())
                .is_some_and(|f| FuncRef::ptr_eq(f, func));
        let allow_persistent = self
            .ini
            .get(b"disable_functions".as_slice())
            .is_none_or(|v| v.is_empty());
        let builtin_targets = self.jit_builtin_targets();
        let plan = super::analyze::analyze_function(
            oa,
            func,
            call.this.as_ref(),
            &arg_tys,
            &call.args,
            allow_self_call,
            &self.functions,
            &builtin_targets,
        );
        let res = plan.and_then(|p| {
            self.ensure_jit_runtime()
                .and_then(|rt| rt.compile_or_get_function(oa, oa_fp, &p, allow_persistent))
        });
        oa.jit.borrow_mut().func = match &res {
            Some(compiled) => FuncJitState::Compiled(compiled.clone()),
            None => FuncJitState::Unsupported,
        };
        res
    }

    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    fn call_native_function(
        &mut self,
        site: JitCallSite<'_>,
        call: &mut Call,
        cf: &CompiledFunc,
        code: &crate::jit_native::NativeCode,
    ) -> Option<Option<Zval>> {
        let ret_ty = cf.ret_ty?.as_scalar()?;
        let mut buf = [0; MAX_JIT_SLOTS];
        for ((word, arg), &ty) in buf.iter_mut().zip(&call.args).zip(&cf.param_tys) {
            *word = ty.as_scalar()?.encode_zval(arg)?;
        }

        // Native loops poll on back edges. The return and resume paths check
        // pending events at the same points as checked functions.
        let poll = cf.native_back_edges.then(|| self.timer.jit_poll_scope());
        let outcome = code.execute(&mut buf, super::poll_native);
        drop(poll);
        if let Some(rt) = self.jit_runtime.as_deref_mut() {
            rt.stats.func_entries += 1;
            rt.stats.native_func_entries += 1;
            rt.stats.deopts += u64::from(outcome.is_err());
        }
        let result = match outcome {
            Ok(_) => self.finish_jit_return(&site, call, ret_ty.decode_zval(buf[0])),
            Err(ip) => {
                let mut slots = std::mem::take(&mut call.args);
                slots.resize_undef(site.oa.num_slots as usize);
                restore_function_scalars(cf, cf.valid_mask_for_ip(ip), &buf, &mut slots);
                let frame = Frame::with_slots(site.func.clone(), Some(site.oa.clone()), slots);
                self.resume_jit_call(&site, call, frame, ip)
            }
        };
        Some(result)
    }

    fn call_checked_function(
        &mut self,
        site: JitCallSite<'_>,
        call: &mut Call,
        cf: &CompiledFunc,
        code: &super::safe_scalar::Function,
    ) -> Option<Option<Zval>> {
        if !call
            .args
            .iter()
            .zip(&cf.param_tys)
            .all(|(arg, &ty)| !matches!(ty, ValTy::FeIter(_)) && ValTy::from_zval(arg) == Some(ty))
        {
            return None;
        }
        let JitCallSite { func, oa, .. } = site;
        if cf.is_recursive {
            let still_self = func.scope.is_none()
                && self
                    .functions
                    .get(&func.name.to_ascii_lowercase())
                    .is_some_and(|f| FuncRef::ptr_eq(f, func));
            if !still_self {
                return None;
            }
        }

        let strings = if cf.uses_string_owners {
            Some(super::string_owner::Scope::enter_with_inlines(
                &oa.literals,
                &cf.inlined_oas,
                cf.total_str_bufs,
                self.precision,
            )?)
        } else {
            None
        };
        // 3. Pre-verify all entry invariants before any COW separation.
        let mut buf = [0i64; MAX_JIT_SLOTS];
        let mut objects = None;
        for (i, (a, &ty)) in call.args.iter().zip(cf.param_tys.iter()).enumerate() {
            match ty {
                ValTy::Scalar(s) => {
                    buf[i] = s.encode_zval(a)?;
                }
                ValTy::PackedArr(_) => {
                    let Zval::Arr(rc) = a else {
                        return None;
                    };
                    if !rc.is_packed() {
                        return None;
                    }
                    if (cf.dense_arr_mask & (1u64 << i)) != 0 && !rc.is_dense_packed() {
                        return None;
                    }
                }
                ValTy::AssocArr => {
                    if !matches!(a, Zval::Arr(_)) {
                        return None;
                    }
                }
                ValTy::Str => {
                    let Zval::Str(s) = a else {
                        return None;
                    };
                    if cf.str_buf_slots.binary_search(&(i as u32)).is_err() {
                        buf[i] = super::string_owner::entry_word(s, cf.uses_string_owners)?;
                    }
                }
                ValTy::Obj(expected_cid) => {
                    let Zval::Obj(o) = a else {
                        return None;
                    };
                    if o.ce().id != expected_cid {
                        return None;
                    }
                    buf[i] = objects
                        .get_or_insert_with(super::object_owner::Scope::enter)
                        .pin(i, o);
                }
                ValTy::FeIter(_) => return None,
            }
        }
        // 4. Prepare checked execution owners.
        let mut moved_params: SmallVec<[(usize, usize); 4]> = SmallVec::new();
        for (id, &php_slot) in cf.str_buf_slots.iter().enumerate() {
            let slot = php_slot as usize;
            if slot < cf.param_tys.len() && matches!(&call.args[slot], Zval::Str(_)) {
                let Zval::Str(value) = std::mem::replace(&mut call.args[slot], Zval::Undef) else {
                    unreachable!()
                };
                match super::string_owner::seed_buffer(id, value) {
                    Ok(word) => buf[slot] = word,
                    Err(value) => {
                        call.args[slot] = Zval::Str(value);
                        for &(old_slot, old_id) in &moved_params {
                            call.args[old_slot] = Zval::Str(
                                super::string_owner::value((old_id + 1) as i64)
                                    .expect("admitted buffer"),
                            );
                        }
                        return None;
                    }
                }
                if moved_params.len() == moved_params.capacity() {
                    let _metadata = crate::mem::pause();
                    moved_params.reserve(1);
                }
                moved_params.push((slot, id));
            }
        }
        let arrays = (cf
            .param_tys
            .iter()
            .any(|ty| matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr))
            || !cf.fe_iters.is_empty())
        .then(super::array_owner::Scope::enter);
        for (index, &ty) in cf.param_tys.iter().enumerate() {
            if matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr) {
                let Zval::Arr(owner) = std::mem::replace(&mut call.args[index], Zval::Undef) else {
                    unreachable!()
                };
                buf[index] = super::array_owner::seed(index, owner);
            }
        }
        let this_word = call.this.as_ref().map_or(0, |receiver| {
            objects
                .get_or_insert_with(super::object_owner::Scope::enter)
                .pin_this(receiver)
        });
        let mut ctx = JitCtx::new(this_word, MAX_CHECKED_REC_DEPTH);
        ctx.class_ids = cf.class_ids;
        let poll = self.timer.jit_poll_scope();
        let polled = std::cell::Cell::new(false);
        let raw_ret = match code.execute(&mut buf, &mut ctx, || {
            polled.set(true);
            super::helpers::phprs_jit_interrupt_requested() != 0
        }) {
            Ok(value) => value,
            Err(_) if cf.is_recursive => {
                ctx.status = STATUS_FALLBACK_ENTRY;
                0
            }
            Err(ip) => {
                ctx.status = STATUS_DEOPT;
                ctx.resume_ip = ip;
                0
            }
        };
        drop(poll);
        drop(objects);

        for (index, &ty) in cf.param_tys.iter().enumerate() {
            if matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr) {
                call.args[index] = Zval::Arr(
                    super::array_owner::take(super::array_owner::word(index))
                        .expect("moved array parameter"),
                );
            }
        }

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
                let val = match cf.ret_ty {
                    Some(ValTy::Scalar(ty)) => ty.decode_zval(raw_ret),
                    Some(ValTy::Str) => Zval::Str(
                        super::string_owner::value(raw_ret)
                            .expect("admitted checked string result"),
                    ),
                    Some(_) | None => Zval::Null,
                };
                drop(arrays);
                drop(strings);
                let result = self.finish_jit_return(&site, call, val);
                #[cfg(any(
                    all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
                    all(target_arch = "x86_64", target_os = "linux")
                ))]
                if let FunctionEntry::Tiered { leaf, .. } = &cf.entry
                    && self.exception.is_none()
                    && !self.exiting
                    && !self.bailout
                    && let Some(rt) = self.jit_runtime.as_deref_mut()
                {
                    let (compiled, batches) =
                        leaf.record_completion(code, cf.native_back_edges && polled.get());
                    rt.stats.native_funcs_compiled += compiled;
                    rt.stats.native_func_batches += batches;
                }
                Some(result)
            }
            STATUS_FALLBACK_ENTRY => {
                for &(slot, id) in &moved_params {
                    call.args[slot] = Zval::Str(
                        super::string_owner::value((id + 1) as i64).expect("admitted buffer"),
                    );
                }
                drop(arrays);
                drop(strings);
                None
            }
            STATUS_DEOPT => {
                for &(slot, id) in &moved_params {
                    call.args[slot] = Zval::Str(
                        super::string_owner::value((id + 1) as i64).expect("admitted buffer"),
                    );
                }
                let mut slots = std::mem::take(&mut call.args);
                slots.resize_undef(oa.num_slots as usize);
                let valid_mask = cf.valid_mask_for_ip(ctx.resume_ip);
                let mut str_writes: SmallVec<[(usize, ZStr); 4]> = SmallVec::new();
                for (idx, &(php_slot, ty)) in cf.slots.iter().enumerate() {
                    if cf.uses_string_owners
                        && (valid_mask & (1u64 << idx)) != 0
                        && ty == ValTy::Str
                        && let Some(value) = super::string_owner::value(buf[idx])
                    {
                        if str_writes.len() == str_writes.capacity() {
                            let _metadata = crate::mem::pause();
                            str_writes.reserve(1);
                        }
                        str_writes.push((php_slot as usize, value));
                    }
                }
                restore_function_scalars(cf, valid_mask, &buf, &mut slots);
                for (php_slot, s) in str_writes {
                    slots[php_slot] = Zval::Str(s);
                }
                drop(strings);
                let mut f = Frame::with_slots(func.clone(), Some(oa.clone()), slots);
                // Move each actual snapshot, rather than cloning the current
                // array CV which may have separated since FE_RESET_R.
                for (iid, meta) in cf.fe_iters.iter().enumerate() {
                    let ib = ctx.iters[iid];
                    if let Some(arr) = super::array_owner::take(ib.arr) {
                        f.cold_mut().iters.push((
                            meta.iter_tmp_slot,
                            FeIter::Arr {
                                arr,
                                pos: ib.pos.max(0) as usize,
                            },
                        ));
                    }
                }
                drop(arrays);
                Some(self.resume_jit_call(&site, call, f, ctx.resume_ip))
            }
            _ => None,
        }
    }

    fn finish_jit_return(
        &mut self,
        site: &JitCallSite<'_>,
        call: &mut Call,
        value: Zval,
    ) -> Option<Zval> {
        call.args.resize_undef(0);
        call.this = None;
        if self.timer.armed() && self.timer.expired() {
            self.execution_timeout();
            return None;
        }
        if crate::builtins::pcntl::interrupt_pending() {
            crate::builtins::pcntl::dispatch_interrupt(self);
            if self.exception.is_some() || self.exiting || self.bailout {
                return None;
            }
        }
        if site.nested {
            return Some(value);
        }
        if !site.unused {
            self.set(site.caller, site.ret, value);
        }
        None
    }

    fn resume_jit_call(
        &mut self,
        site: &JitCallSite<'_>,
        call: &mut Call,
        mut frame: Frame,
        ip: u32,
    ) -> Option<Zval> {
        frame.ip = ip;
        frame.num_args = site.func.params.len() as u32;
        frame.this = call.this.take();
        frame.ret_op = site.ret;
        frame.call_line = self.frames.get(site.caller).map(|x| x.line()).unwrap_or(0);
        frame.called_scope = call.called_scope.take().or_else(|| frame.scope.clone());
        if site.unused {
            frame.flags |= fflags::RESULT_UNUSED;
        }
        if self.timer.armed() && self.timer.expired() {
            self.frames.push(frame);
            let _ = self.timer_tick_at(true);
            return None;
        }
        if site.nested {
            frame.flags |= fflags::NESTED;
            let base = self.frames.len();
            self.frames.push(frame);
            self.execute(base);
            if self.exception.is_some() {
                let value = std::mem::take(&mut self.nested_ret);
                drop(value);
            }
            if self.exception.is_some() || self.exiting || self.bailout {
                return None;
            }
            return Some(std::mem::take(&mut self.nested_ret));
        }
        self.frames.push(frame);
        None
    }
}

#[cfg(test)]
mod tests {
    use crate::func::FuncBody;
    use crate::jit::{FuncJitState, JitStats, LoopJitState, ValTy};
    use crate::{RequestGuard, Vm};

    fn run(enabled: bool) -> (Vec<u8>, JitStats) {
        let _request = RequestGuard::begin();
        let mut vm = Vm::new();
        vm.jit_enabled = enabled;
        vm.jit_print_stats = false;
        vm.capture_output();
        assert_eq!(
            vm.run_stdin_source(include_bytes!(
                "../../../../tests/cases/jit/owned_deopt_frames.php"
            )),
            0
        );
        if enabled {
            for name in [
                b"owned_array_sum".as_slice(),
                b"owned_array_write".as_slice(),
                b"owned_foreach_sum".as_slice(),
            ] {
                let function = vm.functions.get(name).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected a user function");
                };
                let jit = ops.jit.borrow();
                let FuncJitState::Compiled(compiled) = &jit.func else {
                    panic!("array regression must enter whole-function JIT: {name:?}");
                };
                assert!(matches!(compiled.param_tys[0], ValTy::PackedArr(_)));
            }
            for name in [
                b"owned_foreach_snapshot".as_slice(),
                b"owned_array_alias".as_slice(),
            ] {
                let function = vm.functions.get(name).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected a user function");
                };
                assert!(matches!(ops.jit.borrow().func, FuncJitState::Unsupported));
            }
        }
        let stats = vm
            .jit_runtime
            .as_ref()
            .map_or_else(JitStats::default, |runtime| runtime.stats.clone());
        let output = vm.take_output();
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
        drop(vm);
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
        (output, stats)
    }

    #[test]
    fn integer_loop_uses_checked_code_for_exit_and_overflow() {
        let execute = |source: &[u8], enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.integer_batches_enabled = false;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm.functions.get(b"observed_loop".as_slice()).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let [entry] = state.loops.as_slice() else {
                    panic!("expected one OSR site");
                };
                let LoopJitState::Compiled(code) = &entry.state else {
                    panic!("integer loop did not compile");
                };
                let code = &code.entry;
                assert!(code.uses_accumulation());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.func_entries, 0);
                assert_eq!(stats.loop_osr_entries, 2);
                assert_eq!(stats.deopts, 1);
            }
            vm.take_output()
        };
        let sources: &[&[u8]] = &[
            include_bytes!("../../../../tests/cases/jit/owned_integer_osr.php"),
            include_bytes!("../../../../tests/cases/jit/checked_integer_cv_loop.php"),
        ];
        for source in sources {
            assert_eq!(execute(source, true), execute(source, false));
        }
    }

    #[test]
    fn integer_forward_blocks_keep_branch_locals_on_overflow() {
        let source =
            include_bytes!("../../../../tests/cases/jit/checked_integer_forward_blocks.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm.functions.get(b"forward_math".as_slice()).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(code) = &state.func else {
                    panic!("forward integer function did not compile");
                };
                let code = code.entry.checked();
                assert!(code.uses_blocks());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.loop_osr_entries, 0);
                assert_eq!(stats.deopts, 2);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn scalar_float_functions_preserve_ieee_values_and_deopt_on_zero_divisor() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_float_functions.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for name in [
                    b"checked_float_arithmetic".as_slice(),
                    b"checked_float_product",
                    b"checked_float_order",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(_) = &state.func else {
                        panic!("float function did not compile");
                    };
                }
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn integer_branch_loop_preserves_overflow_and_interrupt_state() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_integer_branch_loop.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm.functions.get(b"branch_loop".as_slice()).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(compiled) = &state.func else {
                    panic!("branching loop function did not compile");
                };
                let code = compiled.entry.checked();
                assert!(code.uses_branch_accumulator());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.loop_osr_entries, 0);
                assert_eq!(stats.deopts, 1);

                let mut slots = [0; super::MAX_JIT_SLOTS];
                slots[0] = 10_000;
                let mut polls = 0;
                let resume = code
                    .execute(&mut slots, &mut super::JitCtx::new(0, 0), || {
                        polls += 1;
                        true
                    })
                    .unwrap_err();
                assert_eq!(polls, 1);
                assert_ne!(compiled.valid_mask_for_ip(resume) & (1 << 1), 0);
                // The initial condition takes the first backedge, followed by
                // 4,095 iterations. The addition and subtraction have both run.
                assert_eq!(slots[1], 2047);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn mixed_scalar_functions_keep_int_float_conversion_and_guard_state() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_mixed_numeric.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let trajectory = vm.functions.get(b"mixed_trajectory".as_slice()).unwrap();
                let FuncBody::User(ops) = &trajectory.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(compiled) = &state.func else {
                    panic!("mixed numeric loop did not compile");
                };
                let code = compiled.entry.checked();
                assert!(code.uses_blocks());

                let divide = vm.functions.get(b"mixed_division".as_slice()).unwrap();
                let FuncBody::User(ops) = &divide.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(_) = &state.func else {
                    panic!("mixed numeric division did not compile");
                };

                assert_eq!(vm.jit_runtime.as_ref().unwrap().stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn string_intrinsic_leaves_use_owned_params_literals_and_exact_warning_deopt() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_read_only_strings.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for name in [
                    b"checked_has_bytes".as_slice(),
                    b"checked_prefix",
                    b"checked_suffix",
                    b"checked_length",
                    b"checked_first_byte",
                    b"checked_binary_compare",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &state.func else {
                        panic!("string leaf did not compile");
                    };
                    let code = compiled.entry.checked();
                    assert!(code.uses_string_intrinsic());
                    let needs_owners = name != b"checked_length" && name != b"checked_first_byte";
                    assert_eq!(compiled.uses_string_owners, needs_owners);
                }
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_numeric_intrinsics_restore_calls_for_php_errors() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_numeric_intrinsics.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for name in [
                    b"checked_root_sum".as_slice(),
                    b"checked_numeric_abs",
                    b"checked_numeric_intdiv",
                    b"checked_non_finite",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(_) = &state.func else {
                        panic!("numeric function did not compile: {:?}", name);
                    };
                }
                assert_eq!(vm.jit_runtime.as_ref().unwrap().stats.deopts, 3);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn read_only_array_functions_and_osr_restore_the_original_owners() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_read_only_arrays.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for name in [
                    b"checked_int_lookup".as_slice(),
                    b"checked_float_lookup",
                    b"checked_bool_lookup",
                    b"checked_assoc_count",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &state.func else {
                        panic!("read-only array function did not compile: {:?}", name);
                    };
                    assert_eq!(compiled.arr_write_mask, 0);
                }
                let sum = vm.functions.get(b"checked_packed_sum".as_slice()).unwrap();
                let FuncBody::User(ops) = &sum.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let [entry] = state.loops.as_slice() else {
                    panic!("expected one loop site");
                };
                let LoopJitState::Compiled(compiled) = &entry.state else {
                    panic!("packed-array OSR loop did not compile");
                };
                let code = &compiled.entry;
                assert!(code.uses_blocks());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.loop_osr_entries, 1);
                assert_eq!(stats.deopts, 4);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_packed_writes_preserve_cow_and_restore_references_on_deopt() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_packed_array_writes.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for name in [
                    b"checked_packed_store".as_slice(),
                    b"checked_packed_add",
                    b"checked_float_store",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &state.func else {
                        panic!("packed write did not compile: {:?}", name);
                    };
                    assert_ne!(compiled.arr_write_mask, 0);
                }
                let increment = vm
                    .functions
                    .get(b"checked_increment_packed".as_slice())
                    .unwrap();
                let FuncBody::User(ops) = &increment.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let [entry] = state.loops.as_slice() else {
                    panic!("expected one loop site");
                };
                let LoopJitState::Compiled(compiled) = &entry.state else {
                    panic!("packed write OSR did not compile");
                };
                let code = &compiled.entry;
                assert!(code.uses_blocks());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.loop_osr_entries, 1);
                assert_eq!(stats.deopts, 3);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_assoc_array_ops_restore_literal_context_and_php_aliases() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_assoc_array_ops.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for name in [
                    b"checked_assoc_nul_lookup".as_slice(),
                    b"checked_assoc_add",
                    b"checked_assoc_flag",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &state.func else {
                        panic!("associative operation did not compile: {:?}", name);
                    };
                    assert!(compiled.uses_string_owners);
                }
                let sum = vm.functions.get(b"checked_assoc_loop".as_slice()).unwrap();
                let FuncBody::User(ops) = &sum.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let [entry] = state.loops.as_slice() else {
                    panic!("expected one loop site");
                };
                let LoopJitState::Compiled(compiled) = &entry.state else {
                    panic!("associative array OSR did not compile");
                };
                let code = &compiled.entry;
                assert!(compiled.uses_string_owners && code.uses_blocks());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.loop_osr_entries, 1);
                assert_eq!(stats.deopts, 3);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn array_key_exists_uses_checked_functions_and_loop() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_array_key_exists.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for (name, uses_strings) in [
                    (b"checked_exists_int".as_slice(), false),
                    (b"checked_exists_string", true),
                    (b"checked_exists_literal", true),
                    (b"checked_exists_bool", false),
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &state.func else {
                        panic!("array key operation did not compile: {name:?}");
                    };
                    assert_eq!(compiled.uses_string_owners, uses_strings);
                }
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert!(stats.func_entries > 0);
                assert!(stats.loop_osr_entries > 0);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_declared_properties_use_request_class_bindings_and_restore_aliases() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_declared_properties.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let check = |function: &crate::func::FuncRef| {
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &state.func else {
                        panic!("declared property function did not compile");
                    };

                    assert!(compiled.uses_objects);
                };
                check(
                    vm.functions
                        .get(b"checked_counter_store".as_slice())
                        .unwrap(),
                );
                check(
                    vm.functions
                        .get(b"checked_counter_read".as_slice())
                        .unwrap(),
                );
                let class = vm
                    .classes
                    .get(b"checkedpropertycounter".as_slice())
                    .unwrap();
                check(class.find_method(b"add").unwrap());
                check(class.find_method(b"read").unwrap());
                check(class.find_method(b"postincrement").unwrap());
                check(class.find_method(b"predecrement").unwrap());

                let function = vm
                    .functions
                    .get(b"checked_counter_loop".as_slice())
                    .unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let [entry] = state.loops.as_slice() else {
                    panic!("expected one loop site");
                };
                let LoopJitState::Compiled(compiled) = &entry.state else {
                    panic!("declared property OSR did not compile");
                };
                let code = &compiled.entry;
                assert!(compiled.uses_objects && code.uses_blocks());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.loop_osr_entries, 1);
                assert_eq!(stats.deopts, 2);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_foreach_osr_restores_snapshot_position_on_scalar_guard_failure() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_foreach_osr.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm.functions.get(b"checked_foreach_sum".as_slice()).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let [entry] = state.loops.as_slice() else {
                    panic!("expected one foreach loop site");
                };
                let LoopJitState::Compiled(compiled) = &entry.state else {
                    panic!("foreach OSR did not compile");
                };
                let code = &compiled.entry;
                assert!(code.uses_blocks());
                let [snapshot] = compiled.fe_iters.as_slice() else {
                    panic!("expected one live foreach snapshot");
                };
                assert!(snapshot.arr_php_slot.is_none());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert!(stats.loop_osr_entries >= 3);
                assert_eq!(stats.deopts, 2);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_whole_foreach_owns_snapshots_and_resumes_guard_failures_at_the_same_index() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_whole_foreach.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for name in [
                    b"checked_foreach_total".as_slice(),
                    b"checked_foreach_snapshot",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &state.func else {
                        panic!("whole foreach function did not compile");
                    };
                    let code = compiled.entry.checked();
                    assert!(code.uses_blocks());
                    let [snapshot] = compiled.fe_iters.as_slice() else {
                        panic!("expected one foreach snapshot");
                    };
                    assert!(snapshot.arr_php_slot.is_some());
                }
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.func_entries, 4);
                assert_eq!(stats.loop_osr_entries, 0);
                assert_eq!(stats.deopts, 2);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_scalar_operators_handle_shift_bounds_and_php_comparisons() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_integer_operators.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for name in [
                    b"checked_shift_left".as_slice(),
                    b"checked_shift_right",
                    b"checked_remainder",
                    b"checked_mixed_identical",
                    b"checked_float_identical",
                    b"checked_mixed_order",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(_) = &state.func else {
                        panic!("scalar operator function did not compile: {:?}", name);
                    };
                }
                assert_eq!(vm.jit_runtime.as_ref().unwrap().stats.deopts, 3);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_scalar_inlines_reenter_php_only_for_the_original_guarded_call() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_scalar_inlines.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let wrapper = vm
                    .functions
                    .get(b"checked_inline_wrapper".as_slice())
                    .unwrap();
                let FuncBody::User(ops) = &wrapper.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(wrapper) = &state.func else {
                    panic!("scalar wrapper did not compile");
                };
                let wrapper = wrapper.entry.checked();
                assert!(wrapper.uses_inlines());

                let caller = vm.functions.get(b"checked_inline_osr".as_slice()).unwrap();
                let FuncBody::User(ops) = &caller.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let [entry] = state.loops.as_slice() else {
                    panic!("expected one OSR loop");
                };
                let LoopJitState::Compiled(compiled) = &entry.state else {
                    panic!("scalar helper OSR did not compile");
                };
                let code = &compiled.entry;
                assert!(code.uses_inlines());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert!(stats.func_entries >= 2);
                assert_eq!(stats.loop_osr_entries, 1);
                assert_eq!(stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_read_only_method_inline_binds_each_receiver_and_replays_overflow() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_read_only_methods.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm
                    .functions
                    .get(b"checked_inline_method_loop".as_slice())
                    .unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let [entry] = state.loops.as_slice() else {
                    panic!("expected one OSR loop");
                };
                let LoopJitState::Compiled(compiled) = &entry.state else {
                    panic!("method inlining did not compile");
                };
                let code = &compiled.entry;
                assert!(code.uses_inlines() && compiled.uses_objects);
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.loop_osr_entries, 3);
                assert!(stats.deopts >= 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_method_returns_are_inferred_and_guarded() {
        let _request = RequestGuard::begin();
        let mut vm = Vm::new();
        vm.jit_enabled = true;
        vm.capture_output();
        assert_eq!(
            vm.run_stdin_source(include_bytes!(
                "../../../../tests/cases/jit/inferred_method_returns.php"
            )),
            0
        );
        assert_eq!(
            vm.take_output(),
            b"int(960)\nint(1320)\nint(1800)\nint(1560)\n"
        );
        let caller = vm
            .functions
            .get(b"inferred_method_loop".as_slice())
            .unwrap();
        let FuncBody::User(caller) = &caller.body else {
            panic!("expected user opcodes");
        };
        let state = caller.jit.borrow();
        let [site] = state.loops.as_slice() else {
            panic!("expected one OSR site");
        };
        let LoopJitState::Compiled(code) = &site.state else {
            panic!("untyped method results did not compile");
        };
        assert!(code.entry.uses_inlines() && code.uses_objects);
        let stats = &vm.jit_runtime.as_ref().unwrap().stats;
        assert!(stats.loop_osr_entries > 0 && stats.deopts > 0, "{stats:?}");
    }

    #[test]
    fn checked_recursive_scalars_preserve_entry_fallback_and_poll_nested_frames() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_scalar_recursion.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for name in [
                    b"checked_recursive_fib".as_slice(),
                    b"checked_recursive_sum",
                    b"checked_recursive_double",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &state.func else {
                        panic!("recursive scalar function did not compile");
                    };
                    let code = compiled.entry.checked();
                    assert!(compiled.is_recursive);
                    if name == b"checked_recursive_fib" {
                        let mut slots = [0; super::MAX_JIT_SLOTS];
                        slots[0] = 5;
                        let mut ctx = super::JitCtx::new(0, 512);
                        ctx.poll_countdown = 3;
                        let mut polls = 0;
                        assert!(
                            code.execute(&mut slots, &mut ctx, || {
                                polls += 1;
                                true
                            })
                            .is_err()
                        );
                        assert_eq!(polls, 1);
                        assert_eq!(slots[0], 5);
                    }
                }
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert!(stats.fallbacks >= 2);
                assert_eq!(stats.deopts, 0);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_functions_inline_object_parameter_and_this_calls() {
        let source =
            include_bytes!("../../../../tests/cases/jit/checked_function_method_calls.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let class = vm.find_class_noload(b"CheckedMethodTarget").unwrap();
                for func in [
                    vm.functions.get(b"checkedcallmethod".as_slice()).unwrap(),
                    class.methods.get(b"forward".as_slice()).unwrap(),
                ] {
                    let FuncBody::User(ops) = &func.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &state.func else {
                        panic!("caller containing the instance call did not compile");
                    };
                    assert!(compiled.entry.checked().uses_inlines() && compiled.uses_objects);
                }
                assert!(vm.jit_runtime.as_ref().unwrap().stats.deopts >= 2);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_inlined_method_writes_once_after_all_guards_pass() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_method_updates.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for name in [
                    b"checked_inline_read_back".as_slice(),
                    b"checked_inline_adjust",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let [entry] = state.loops.as_slice() else {
                        panic!("expected one OSR loop");
                    };
                    let LoopJitState::Compiled(compiled) = &entry.state else {
                        panic!("mutating method did not compile");
                    };
                    let code = &compiled.entry;
                    assert!(code.uses_inlines() && compiled.uses_objects);
                }
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.loop_osr_entries, 3);
                assert!(stats.deopts >= 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_string_appends_restore_cow_and_resume_after_completed_appends() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_string_append.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                for name in [
                    b"checked_string_append".as_slice(),
                    b"checked_string_self_append",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected user opcodes");
                    };
                    let state = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &state.func else {
                        panic!("string append did not compile");
                    };

                    assert!(compiled.uses_string_owners && !compiled.str_buf_slots.is_empty());
                    assert_eq!(compiled.ret_ty, Some(ValTy::Str));
                }
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_rope_functions_and_osr_restore_live_string_builders() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_string_ropes.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let rope = vm.functions.get(b"checked_rope".as_slice()).unwrap();
                let FuncBody::User(ops) = &rope.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(compiled) = &state.func else {
                    panic!("rope function did not compile");
                };

                assert!(compiled.uses_string_owners);

                let function = vm.functions.get(b"checked_rope_osr".as_slice()).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let [entry] = state.loops.as_slice() else {
                    panic!("expected one rope loop site");
                };
                let LoopJitState::Compiled(compiled) = &entry.state else {
                    panic!("rope OSR did not compile");
                };
                let code = &compiled.entry;
                assert!(compiled.uses_string_owners && code.uses_blocks());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.loop_osr_entries, 1);
                assert_eq!(stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_concat_prepares_both_operands_before_updating_the_destination() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_string_concat.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm
                    .functions
                    .get(b"checked_concat_segments".as_slice())
                    .unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(compiled) = &state.func else {
                    panic!("string concat did not compile");
                };

                assert!(compiled.uses_string_owners && !compiled.str_buf_slots.is_empty());
                assert_eq!(vm.jit_runtime.as_ref().unwrap().stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_outer_osr_creates_and_frees_inner_foreach_snapshots() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_nested_foreach_osr.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm
                    .functions
                    .get(b"checked_nested_total".as_slice())
                    .unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                assert!(state.loops.iter().any(|entry| {
                    matches!(&entry.state, LoopJitState::Compiled(compiled)
                        if compiled.fe_iters.iter().any(|iter| iter.arr_php_slot.is_some()))
                }));
                assert!(vm.jit_runtime.as_ref().unwrap().stats.deopts > 0);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_string_queries_use_current_owned_bytes_and_replay_the_call() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_string_queries.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm
                    .functions
                    .get(b"checked_string_queries".as_slice())
                    .unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(compiled) = &state.func else {
                    panic!("string queries did not compile");
                };

                assert!(compiled.uses_string_owners && !compiled.str_buf_slots.is_empty());
                assert_eq!(vm.jit_runtime.as_ref().unwrap().stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn checked_inline_preparation_replays_before_sending_arguments() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_inline_arguments.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm
                    .functions
                    .get(b"checked_prepare_arguments".as_slice())
                    .unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(compiled) = &state.func else {
                    panic!("argument preparation did not compile");
                };

                assert!(compiled.entry.checked().uses_inlines());
                assert_eq!(vm.jit_runtime.as_ref().unwrap().stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn integer_whole_function_counter_preserves_entry_and_overflow() {
        let source =
            include_bytes!("../../../../tests/cases/jit/checked_integer_function_counter.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm.functions.get(b"whole_counter".as_slice()).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(code) = &state.func else {
                    panic!("counting function did not compile");
                };
                let code = code.entry.checked();
                assert!(code.uses_counted_loop());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.loop_osr_entries, 0);
                assert_eq!(stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn scalar_osr_blocks_restore_slots_on_break_and_arithmetic_deopt() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_scalar_osr_blocks.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm.functions.get(b"checked_branch_osr".as_slice()).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let [entry] = state.loops.as_slice() else {
                    panic!("expected one loop site");
                };
                let LoopJitState::Compiled(compiled) = &entry.state else {
                    panic!("branching OSR loop did not compile");
                };
                let code = &compiled.entry;
                assert!(code.uses_blocks());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert_eq!(stats.func_entries, 0);
                assert_eq!(stats.loop_osr_entries, 2);
                assert_eq!(stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn integer_counted_loop_prefers_the_local_counter() {
        let source = br#"<?php
            function counted(int $limit) {
                $start = hrtime(true);
                for ($index = 0; $index < $limit; $index++) {}
                printf("%d\n", $index);
            }
            counted(10000);"#;
        let _request = RequestGuard::begin();
        let mut vm = Vm::new();
        vm.jit_enabled = true;
        vm.integer_batches_enabled = false;
        vm.capture_output();
        assert_eq!(vm.run_stdin_source(source), 0);
        assert_eq!(vm.take_output(), b"10000\n");
        let function = vm.functions.get(b"counted".as_slice()).unwrap();
        let FuncBody::User(ops) = &function.body else {
            panic!("expected user opcodes");
        };
        let state = ops.jit.borrow();
        let [entry] = state.loops.as_slice() else {
            panic!("expected one OSR site");
        };
        let LoopJitState::Compiled(code) = &entry.state else {
            panic!("integer counter did not compile");
        };
        let code = &code.entry;
        assert!(code.uses_counter());
        assert_eq!(vm.jit_runtime.as_ref().unwrap().stats.loop_osr_entries, 1);
    }

    #[test]
    fn integer_bitwise_leaf_uses_safe_code() {
        let source = include_bytes!("../../../../tests/cases/jit/checked_integer_bitwise.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm.functions.get(b"owned_bitwise".as_slice()).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(_) = &state.func else {
                    panic!("bitwise leaf did not compile");
                };

                assert!(vm.jit_runtime.as_ref().unwrap().stats.func_entries > 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn integer_leaf_executes_forward_choice_and_deopts_after_it() {
        let source = include_bytes!("../../../../tests/cases/jit/owned_integer_branch.php");
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm.functions.get(b"split_path".as_slice()).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(_) = &state.func else {
                    panic!("branching leaf did not compile");
                };

                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert!(stats.func_entries > 2);
                assert_eq!(stats.deopts, 2);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn integer_leaf_uses_safe_code_and_restores_locals_after_overflow() {
        let source = br"<?php
            function arithmetic_leaf($a, $b, $c) {
                $sum = $a + $b;
                return $sum * $c;
            }
            for ($i = 0; $i < 24; ++$i) {
                $last = arithmetic_leaf($i, 10, 3);
            }
            var_dump($last);
            var_dump(arithmetic_leaf(PHP_INT_MAX - 1, 1, 2));
            var_dump(arithmetic_leaf(11, -9, 8));";
        let execute = |enabled| {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(source), 0);
            if enabled {
                let function = vm.functions.get(b"arithmetic_leaf".as_slice()).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("expected user opcodes");
                };
                let state = ops.jit.borrow();
                let FuncJitState::Compiled(_) = &state.func else {
                    panic!("arithmetic leaf did not compile");
                };

                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert!(stats.func_entries > 1);
                assert_eq!(stats.deopts, 1);
            }
            vm.take_output()
        };
        assert_eq!(execute(true), execute(false));
    }

    #[test]
    fn native_return_deopt_and_fallback_use_owned_frames() {
        let (interpreted, disabled) = run(false);
        assert_eq!(disabled.func_entries, 0);
        let (native, enabled) = run(true);
        assert_eq!(native, interpreted);
        assert!(enabled.func_entries > 0, "{enabled:?}");
        assert!(enabled.deopts > 0, "{enabled:?}");
        assert!(enabled.fallbacks > 0, "{enabled:?}");
    }

    #[test]
    fn native_array_words_restore_nested_and_retired_foreach_snapshots() {
        let mut expected = None;
        for enabled in [false, true] {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(
                vm.run_stdin_source(include_bytes!(
                    "../../../../tests/cases/jit/owned_array_words.php"
                )),
                0
            );
            let output = vm.take_output();
            if let Some(expected) = &expected {
                assert_eq!(&output, expected);
            } else {
                expected = Some(output);
            }
            if enabled {
                for (name, iterators) in [
                    (b"array_word_nested".as_slice(), 2),
                    (b"array_word_repeated".as_slice(), 1),
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("user function");
                    };
                    let jit = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &jit.func else {
                        panic!("native array function required: {name:?}");
                    };
                    assert_eq!(compiled.fe_iters.len(), iterators);
                }
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert!(
                    stats.func_entries >= 4 && stats.loop_osr_entries > 0 && stats.deopts > 0,
                    "{stats:?}"
                );
            }
            drop(vm);
            #[cfg(feature = "heap-accounting-shadow")]
            assert_eq!(
                crate::mem::accounting_comparison().0,
                crate::mem::accounting_comparison().1
            );
        }
    }

    #[test]
    fn native_string_byte_queries_and_writes_require_scoped_owners() {
        const SOURCE: &[u8] = br#"<?php
function owner_equal(string $a, string $b): bool { return $a === $b; }
function owner_predicate(string $a, string $b): bool {
    return str_starts_with($a, $b) && str_ends_with($a, $b) && str_contains($a, $b);
}
function owner_copy(string $a): int { $b = $a; return strlen($b); }
$sum = 0;
for ($i = 0; $i < 80; $i++) {
    $sum += owner_equal('abc', 'abd');
    $sum += owner_equal('abc', 'abc');
    $sum += owner_predicate('abc', 'abc');
    $sum += owner_copy('abc');
}
var_dump($sum);
"#;
        for enabled in [false, true] {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(vm.run_stdin_source(SOURCE), 0);
            assert_eq!(vm.take_output(), b"int(400)\n");
            if enabled {
                for name in [b"owner_equal".as_slice(), b"owner_predicate", b"owner_copy"] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("user function")
                    };
                    let jit = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &jit.func else {
                        panic!("native string path required: {name:?}");
                    };
                    assert!(compiled.uses_string_owners, "{name:?}");
                }
                assert!(vm.jit_runtime.as_ref().unwrap().stats.func_entries > 0);
            }
            drop(vm);
            #[cfg(feature = "heap-accounting-shadow")]
            {
                let (owned, observed) = crate::mem::accounting_comparison();
                assert_eq!(owned, observed);
            }
        }
    }

    #[test]
    fn inlined_helpers_use_current_mutable_words_and_request_literal_tables() {
        for enabled in [false, true] {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(
                vm.run_stdin_source(include_bytes!(
                    "../../../../tests/cases/jit/owned_inlined_literals.php"
                )),
                0
            );
            assert_eq!(
                vm.take_output(),
                b"2144\nA-L|B-R:T;A-L|B-R:T;A-L|B-R:T;\n64\nstring(8) \"abcdefgh\" interned\nstring(8) \"ijklmnop\" interned\nqrstuvwx!\n",
                "JIT: {enabled}"
            );
            if enabled {
                let function = vm.functions.get(b"inline_pair".as_slice()).unwrap();
                let FuncBody::User(ops) = &function.body else {
                    panic!("user function");
                };
                let jit = ops.jit.borrow();
                let FuncJitState::Compiled(compiled) = &jit.func else {
                    panic!("native caller required");
                };
                assert!(compiled.inlined_oas.len() >= 2);
                assert!(compiled.total_str_bufs > compiled.str_buf_slots.len());
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert!(
                    stats.func_entries > 0 && stats.loop_osr_entries > 0,
                    "{stats:?}"
                );
                assert_eq!(stats.deopts, 0, "{stats:?}");
            }
            drop(vm);
            #[cfg(feature = "heap-accounting-shadow")]
            assert_eq!(
                crate::mem::accounting_comparison().0,
                crate::mem::accounting_comparison().1
            );
        }
    }

    #[test]
    fn native_mutable_strings_restore_moved_parameters_and_return_owned_handles() {
        for enabled in [false, true] {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(
                vm.run_stdin_source(include_bytes!(
                    "../../../../tests/cases/jit/owned_mutable_strings.php"
                )),
                0
            );
            assert_eq!(vm.take_output(), b"00ff307c00ff3000ff303a363a31\nAaBbCcDdEe\n00ff30:00ff\nDivision by zero\n00ff30\n");
            if enabled {
                for name in [
                    b"mutable_checks".as_slice(),
                    b"mutable_deopt",
                    b"return_input",
                    b"return_literal",
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("user function");
                    };
                    let jit = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &jit.func else {
                        panic!("native string function required: {name:?}");
                    };
                    assert_eq!(compiled.ret_ty, Some(ValTy::Str));
                    assert!(compiled.uses_string_owners);
                    if name == b"mutable_deopt" {
                        assert!(compiled.str_buf_slots.len() >= 5);
                    }
                }
                let stats = &vm.jit_runtime.as_ref().unwrap().stats;
                assert!(stats.func_entries > 0 && stats.deopts > 0, "{stats:?}");
            }
            #[cfg(feature = "heap-accounting-shadow")]
            assert_eq!(
                crate::mem::accounting_comparison().0,
                crate::mem::accounting_comparison().1
            );
            drop(vm);
            #[cfg(feature = "heap-accounting-shadow")]
            assert_eq!(
                crate::mem::accounting_comparison().0,
                crate::mem::accounting_comparison().1
            );
        }
    }

    #[test]
    fn checked_string_summaries_cover_binary_osr_and_deopt_without_owner_views() {
        fn run_strings(enabled: bool) -> (Vec<u8>, JitStats) {
            let _request = RequestGuard::begin();
            let mut vm = Vm::new();
            vm.jit_enabled = enabled;
            vm.capture_output();
            assert_eq!(
                vm.run_stdin_source(include_bytes!(
                    "../../../../tests/cases/jit/owned_string_inspection.php"
                )),
                0
            );
            if enabled {
                for name in [
                    b"owned_string_byte".as_slice(),
                    b"owned_string_length".as_slice(),
                ] {
                    let function = vm.functions.get(name).unwrap();
                    let FuncBody::User(ops) = &function.body else {
                        panic!("expected a user function")
                    };
                    let jit = ops.jit.borrow();
                    let FuncJitState::Compiled(compiled) = &jit.func else {
                        panic!("string inspection must enter whole-function JIT: {name:?}");
                    };
                    assert_eq!(compiled.param_tys[0], ValTy::Str);
                    assert!(
                        !compiled.uses_string_owners,
                        "read-only summaries need no owners"
                    );
                }
            }
            let stats = vm
                .jit_runtime
                .as_ref()
                .map_or_else(JitStats::default, |runtime| runtime.stats.clone());
            let output = vm.take_output();
            #[cfg(feature = "heap-accounting-shadow")]
            assert_eq!(
                crate::mem::accounting_comparison().0,
                crate::mem::accounting_comparison().1
            );
            drop(vm);
            #[cfg(feature = "heap-accounting-shadow")]
            assert_eq!(
                crate::mem::accounting_comparison().0,
                crate::mem::accounting_comparison().1
            );
            (output, stats)
        }
        let (interpreted, disabled) = run_strings(false);
        let (native, enabled) = run_strings(true);
        assert_eq!(disabled.func_entries + disabled.loop_osr_entries, 0);
        assert_eq!(native, interpreted);
        assert!(enabled.func_entries > 0, "{enabled:?}");
        assert!(enabled.loop_osr_entries > 0, "{enabled:?}");
        assert!(enabled.deopts > 0, "{enabled:?}");
    }

    #[test]
    fn retained_checked_code_survives_process_cache_clear() {
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let fixture = {
            let _metadata = crate::mem::pause();
            let dir = std::env::temp_dir().join(format!(
                "php-rs-jit-clear-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(
                dir.join("warm.php"),
                br#"<?php
function reload_code_owner($x) { return fmod($x, 7.0); }
for ($i = 0; $i < 40; $i++) { reload_code_owner($i); }
"#,
            )
            .unwrap();
            std::fs::write(
                dir.join("reuse.php"),
                br#"<?php echo reload_code_owner(9), "\n";"#,
            )
            .unwrap();
            Fixture(dir)
        };
        let _request = RequestGuard::begin();
        let mut vm = Vm::new();
        vm.jit_enabled = true;
        vm.capture_output();
        assert_eq!(
            vm.run_main_in_request(fixture.0.join("warm.php").to_str().unwrap()),
            0
        );
        let function = vm
            .functions
            .get(b"reload_code_owner".as_slice())
            .unwrap()
            .clone();
        let FuncBody::User(ops) = &function.body else {
            panic!("expected user code")
        };
        let compiled = match &ops.jit.borrow().func {
            FuncJitState::Compiled(compiled) => compiled.clone(),
            _ => panic!("regression must retain a compiled entrypoint"),
        };
        let before = vm.jit_runtime.as_ref().unwrap().stats.func_entries;
        assert!(before > 0);
        crate::jit::clear_process_jit_cache();
        assert_eq!(
            vm.run_main_in_request(fixture.0.join("reuse.php").to_str().unwrap()),
            0
        );
        assert_eq!(vm.take_output(), b"2\n");
        assert!(vm.jit_runtime.as_ref().unwrap().stats.func_entries > before);
        let jit = ops.jit.borrow();
        let FuncJitState::Compiled(current) = &jit.func else {
            panic!("expected cached entrypoint")
        };
        assert!(std::rc::Rc::ptr_eq(&compiled, current));
        drop(jit);
        vm.shutdown();
    }
}
