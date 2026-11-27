//! VM runtime trampolines for Tier-1 / Tier-2 / Tier-3 JIT function calls and loop OSR.

use std::rc::Rc;
use std::sync::Arc;

use smallvec::SmallVec;

use crate::func::{Func, acc};
use crate::opcode::{OpArray, Operand};
use crate::vm::iter::FeIter;
use crate::vm::{Call, Frame, Vm, fflags};
use crate::zval::{ZStr, Zval};

use super::{
    CompiledFunc, CompiledLoop, DEOPT_BREAKER_MIN_DEOPTS, DEOPT_BREAKER_RATIO, FUNC_JIT_THRESHOLD,
    FuncSpecEntry, FuncSpecState, HybridJitState, JitCtx, JitIterBuf, JitRuntime,
    LOOP_OSR_THRESHOLD, LoopCacheEntry, LoopJitState, MAX_FUNC_SPECIALIZATIONS, MAX_JIT_SLOTS,
    STATUS_DEOPT, STATUS_FALLBACK_ENTRY, STATUS_OK, ScopedStrPool, ValTy,
    hybrid::{
        HYBRID_JIT_THRESHOLD, HYBRID_LOOP_FUNC_THRESHOLD, HYBRID_MAX_OPS, HYBRID_MIN_OPS,
        HybridEntryFn, is_hybrid_profitable,
    },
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

    /// Zero-`RefCell` fast entry into an already-attached `PROCESS_JIT` Tier-11 Hybrid function.
    #[inline(always)]
    pub(crate) fn enter_hybrid_fast(
        &mut self,
        fi: usize,
        oa: &Rc<OpArray>,
        fn_addr: usize,
    ) -> bool {
        if self.const_expr_loc.is_some()
            || self.main_finished
            || self.delayed_oom.is_some()
            || self.frames[fi].flags & (fflags::MAIN | fflags::ATTACHED) != 0
            || self
                .ini
                .get(b"disable_functions".as_slice())
                .is_some_and(|v| !v.is_empty())
        {
            return false;
        }
        // SAFETY: `fn_addr` came from `CompiledHybrid::entry_fn` pinned in `oa.jit` for this generation.
        let f: HybridEntryFn = unsafe { std::mem::transmute(fn_addr) };
        self.invoke_hybrid(fi, oa, f);
        true
    }

    #[inline(always)]
    fn invoke_hybrid(&mut self, fi: usize, oa: &Rc<OpArray>, f: HybridEntryFn) {
        self.jit_hybrid_execs += 1;
        let frame = &mut self.frames[fi];
        let entry_ip = frame.ip;
        let scope_id = frame.scope.as_ref().map_or(u32::MAX, |s| s.id);
        let entry_and_scope = ((scope_id as u64) << 32) | (entry_ip as u64);
        let this_ptr = frame
            .this
            .as_ref()
            .map_or(std::ptr::null(), |o| &**o as *const crate::object::ZObject);
        let slots_ptr = frame.slots.as_mut_ptr();
        let lits_ptr = oa.literals.as_ptr();
        let fast_props_ptr = oa.fast_prop_cache.as_ptr() as *const crate::opcode::FastPropSlot;
        let oa_ptr: *const OpArray = &**oa;
        let vm_ptr: *mut Vm = self;
        // SAFETY: `slots_ptr` points to fixed-size `Frame::slots` (`oa.num_slots`), `oa` is
        // pinned by our caller keeping `oa.literals`, `oa.fast_prop_cache`, and `f`'s code
        // owner live across the call, and `frame.this` is immutable for frame `fi`'s lifetime.
        unsafe {
            f(
                vm_ptr,
                fi,
                slots_ptr,
                lits_ptr,
                oa_ptr,
                fast_props_ptr,
                this_ptr,
                entry_and_scope,
            );
        }
    }

    /// Attempt Tier-11 Hybrid JIT execution for a non-generator frame in `Vm::run_ops`.
    /// Returns `true` if Hybrid JIT ran the frame until an exit/push/return/exception.
    pub(crate) fn try_jit_hybrid(
        &mut self,
        fi: usize,
        oa: &Rc<OpArray>,
        force_compile: bool,
    ) -> bool {
        if oa.is_generator || oa.ops.len() < HYBRID_MIN_OPS || oa.ops.len() > HYBRID_MAX_OPS {
            oa.hybrid_fast_fn.set(1);
            return false;
        }
        if self.const_expr_loc.is_some()
            || self.main_finished
            || self.delayed_oom.is_some()
            || self.frames[fi].flags & (fflags::MAIN | fflags::ATTACHED) != 0
            || self
                .ini
                .get(b"disable_functions".as_slice())
                .is_some_and(|v| !v.is_empty())
        {
            return false;
        }

        let mut entry_fn: Option<HybridEntryFn> = None;
        let mut should_compile = false;
        let mut oa_fp = 0u64;
        let mut shared_attach_hit = false;
        {
            let mut jit = oa.jit.borrow_mut();
            jit.ensure_vm(self.jit_vm_id);
            match &jit.hybrid {
                HybridJitState::Compiled(c) => {
                    entry_fn = Some(c.entry_fn);
                    if c.gen_id != 0 {
                        oa.hybrid_fast_gen.set(c.gen_id);
                        oa.hybrid_fast_fn.set(c.entry_fn as usize);
                    }
                }
                HybridJitState::Unsupported => {
                    oa.hybrid_fast_fn.set(1);
                    return false;
                }
                HybridJitState::Unprofiled => {
                    if jit.tier1_succeeded && !force_compile {
                        return false;
                    }
                    let has_loop = jit.op_array_has_backedge(oa);
                    jit.hybrid_hits = jit.hybrid_hits.saturating_add(1);
                    // Cross-worker fast attach: if another worker already compiled this
                    // OpArray into PROCESS_JIT, attach immediately on the first hit.
                    if !force_compile && jit.hybrid_hits == 1 && super::has_shared_hybrids() {
                        if !is_hybrid_profitable(oa, has_loop) {
                            jit.hybrid = HybridJitState::Unsupported;
                            oa.hybrid_fast_fn.set(1);
                            return false;
                        }
                        let fp = jit.fingerprint(oa);
                        if let Some(c) = super::lookup_shared_hybrid(fp) {
                            entry_fn = Some(c.entry_fn);
                            if c.gen_id != 0 {
                                oa.hybrid_fast_gen.set(c.gen_id);
                                oa.hybrid_fast_fn.set(c.entry_fn as usize);
                            }
                            jit.hybrid = HybridJitState::Compiled(c);
                            shared_attach_hit = true;
                        }
                    }
                    if entry_fn.is_none() {
                        let threshold = if has_loop {
                            HYBRID_LOOP_FUNC_THRESHOLD
                        } else {
                            HYBRID_JIT_THRESHOLD
                        };
                        if force_compile || jit.hybrid_hits >= threshold {
                            if !is_hybrid_profitable(oa, has_loop) {
                                jit.hybrid = HybridJitState::Unsupported;
                                oa.hybrid_fast_fn.set(1);
                                return false;
                            }
                            should_compile = true;
                            oa_fp = jit.fingerprint(oa);
                        } else {
                            return false;
                        }
                    }
                }
            }
        }
        if shared_attach_hit {
            if let Some(rt) = self.jit_runtime.as_deref_mut() {
                rt.stats.cache_hits += 1;
            } else {
                super::record_hybrid_cache_hit();
            }
        }

        if should_compile {
            let _pause = crate::mem::pause();
            let res = self
                .ensure_jit_runtime()
                .and_then(|rt| rt.compile_or_get_hybrid(oa, oa_fp));
            let mut jit = oa.jit.borrow_mut();
            match res {
                Some(c) => {
                    entry_fn = Some(c.entry_fn);
                    if c.gen_id != 0 {
                        oa.hybrid_fast_gen.set(c.gen_id);
                        oa.hybrid_fast_fn.set(c.entry_fn as usize);
                    }
                    jit.hybrid = HybridJitState::Compiled(c);
                }
                None => {
                    jit.hybrid = HybridJitState::Unsupported;
                    oa.hybrid_fast_fn.set(1);
                    return false;
                }
            }
        }

        let Some(f) = entry_fn else {
            return false;
        };
        self.invoke_hybrid(fi, oa, f);
        true
    }

    /// Attempt Loop-Region OSR on a taken backward jump (`backedge_ip -> header_ip`).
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
        let mut compiled: Option<Arc<CompiledLoop>> = None;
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
                    LoopJitState::Compiled(c) => {
                        entry.execs = entry.execs.saturating_add(1);
                        compiled = Some(c.clone());
                    }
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
                    execs: 0,
                    deopts: 0,
                    state: LoopJitState::Profiling,
                });
                return false;
            }
        }

        // 2. Analyze BEFORE touching Cranelift, with PHP heap accounting paused.
        if should_compile {
            let _pause = crate::mem::pause();
            let frame_scope = self.frames[fi].scope.as_ref().map(|c| c.id);
            let allow_persistent = self
                .ini
                .get(b"disable_functions".as_slice())
                .is_none_or(|v| v.is_empty());
            let plan = super::analyze::analyze_loop(
                oa,
                header_ip,
                backedge_ip,
                &self.frames[fi].slots,
                &self.frames[fi].iters,
                self.frames[fi].this.as_ref(),
                frame_scope,
                &self.functions,
                &self.builtin_fns,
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
                        entry.execs = 1;
                        entry.state = LoopJitState::Compiled(c.clone());
                        compiled = Some(c);
                    }
                    None => {
                        entry.state = LoopJitState::Unsupported;
                        drop(jit);
                        return self.try_jit_hybrid(fi, oa, true);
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
        let this_ptr = self.frames[fi]
            .this
            .as_ref()
            .map_or(std::ptr::null(), |o| &**o as *const crate::object::ZObject);
        let mut buf = std::mem::MaybeUninit::<[i64; MAX_JIT_SLOTS]>::uninit();
        let buf_ptr = buf.as_mut_ptr() as *mut i64;
        let mut str_pool = ScopedStrPool::new(cl.total_str_bufs);
        let str_pool_ptr = str_pool.as_mut_ptr();
        let mut ctx = JitCtx::new(
            crate::builtins::pcntl::interrupt_flag_ptr(),
            self.timer.expired_flag_ptr(),
            oa.literals.as_ptr(),
            this_ptr,
            str_pool_ptr,
            self.precision,
            0,
        );
        ctx.class_ids = cl.class_ids;
        ctx.inlined_literals = cl.inlined_literals;
        let mut moved_str_slots: SmallVec<[(usize, usize, usize); 4]> = SmallVec::new();
        {
            let frame = &mut self.frames[fi];
            // Check live foreach iterators first (before any COW separation).
            for (iid, fi_meta) in cl.fe_iters.iter().enumerate() {
                if fi_meta.arr_php_slot.is_none() {
                    let Some((_, FeIter::Arr { arr, pos })) = frame
                        .iters
                        .iter()
                        .find(|(s, _)| *s == fi_meta.iter_tmp_slot)
                    else {
                        return false;
                    };
                    if !arr.is_dense_packed() {
                        return false;
                    }
                    ctx.iters[iid] = JitIterBuf {
                        arr: Rc::as_ptr(arr),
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
                            unsafe { buf_ptr.add(idx).write(raw) };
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
                            unsafe {
                                buf_ptr
                                    .add(idx)
                                    .write((&**o as *const crate::object::ZObject) as usize as i64)
                            };
                        }
                        ValTy::Str => {
                            let Zval::Str(s) = val else {
                                return false;
                            };
                            unsafe { buf_ptr.add(idx).write(s.as_vec_ptr() as usize as i64) };
                        }
                        ValTy::FeIter(_) => {}
                    }
                } else if (cl.written_mask & (1u64 << idx)) != 0 && val.is_ref() {
                    return false;
                }
            }
            for (idx, &(php_slot, ty)) in cl.slots.iter().enumerate() {
                if (cl.live_in_mask & (1u64 << idx)) != 0
                    && matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr)
                {
                    let Zval::Arr(rc) = &mut slots[php_slot as usize] else {
                        return false;
                    };
                    let ptr = if (cl.arr_write_mask & (1u64 << idx)) != 0 {
                        Rc::make_mut(rc) as *mut crate::array::ZArray as usize
                    } else {
                        Rc::as_ptr(rc) as usize
                    };
                    unsafe { buf_ptr.add(idx).write(ptr as i64) };
                }
            }
            // Seed exclusive mutable `ScopedStrPool` buffers for live-in `str_buf_slots` (zero-copy move when unique!).
            for (buf_id, &php_slot) in cl.str_buf_slots.iter().enumerate() {
                if let Some(idx) = cl.slots.iter().position(|&(s, _)| s == php_slot)
                    && (cl.live_in_mask & (1u64 << idx)) != 0
                {
                    let vec = match &slots[php_slot as usize] {
                        Zval::Str(s) if !s.is_interned() && s.rc_count() == 1 => {
                            let Zval::Str(owned) =
                                std::mem::replace(&mut slots[php_slot as usize], Zval::Undef)
                            else {
                                unreachable!()
                            };
                            moved_str_slots.push((idx, php_slot as usize, buf_id));
                            owned.into_vec()
                        }
                        Zval::Str(s) => s.as_bytes().to_vec(),
                        _ => return false,
                    };
                    *str_pool.buf_mut(buf_id) = vec;
                    unsafe {
                        buf_ptr
                            .add(idx)
                            .write(str_pool.buf_ptr(buf_id) as usize as i64)
                    };
                }
            }
        }

        // 4. Execute native loop code.
        // SAFETY: `buf_ptr` has space for `MAX_JIT_SLOTS` i64s; all pinned `ZArray`/`ZObject`/
        // `FeIter::Arr` handles remain live and immovable in `self.frames[fi]` across the call.
        let target_ip = unsafe { (cl.entry_fn)(buf_ptr, &mut ctx) };

        if let Some(rt) = self.jit_runtime.as_deref_mut() {
            rt.stats.loop_osr_entries += 1;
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
            // Materialize any written `ValTy::Str` buffers BEFORE mutating `frame.slots`
            // so aliasing read-only string pointers stay valid throughout the copy.
            let mut str_writes: SmallVec<[(usize, ZStr); 4]> = SmallVec::new();
            let mut moved_back: SmallVec<[usize; 4]> = SmallVec::new();
            for (idx, &(php_slot, ty)) in cl.slots.iter().enumerate() {
                if (write_mask & (1u64 << idx)) != 0 && ty == ValTy::Str {
                    let ptr = unsafe { buf_ptr.add(idx).read() } as usize as *const Vec<u8>;
                    if !ptr.is_null() {
                        if let Some(buf_id) =
                            cl.str_buf_slots.iter().enumerate().find_map(|(bid, _)| {
                                (str_pool.buf_ptr(bid) as *const Vec<u8> == ptr).then_some(bid)
                            })
                        {
                            let owned = std::mem::take(str_pool.buf_mut(buf_id));
                            moved_back.push(buf_id);
                            str_writes.push((php_slot as usize, ZStr::new(owned)));
                        } else {
                            // SAFETY: `ptr` points to a live `ZStr` pinned in `frame.slots` or `oa.literals`.
                            let bytes = unsafe { &*ptr };
                            str_writes.push((php_slot as usize, ZStr::from_slice(bytes)));
                        }
                    }
                }
            }
            // Restore any live-in string slot moved into `str_pool` that wasn't part of `write_mask`.
            for &(_, php_slot, buf_id) in &moved_str_slots {
                if !moved_back.contains(&buf_id) {
                    let owned = std::mem::take(str_pool.buf_mut(buf_id));
                    str_writes.push((php_slot, ZStr::new(owned)));
                }
            }
            for (idx, &(php_slot, ty)) in cl.slots.iter().enumerate() {
                if (write_mask & (1u64 << idx)) != 0
                    && let ValTy::Scalar(s) = ty
                {
                    frame.slots[php_slot as usize] =
                        s.decode_zval(unsafe { buf_ptr.add(idx).read() });
                }
            }
            for (php_slot, s) in str_writes {
                frame.slots[php_slot] = Zval::Str(s);
            }
            for (iid, fi_meta) in cl.fe_iters.iter().enumerate() {
                let ib = ctx.iters[iid];
                if fi_meta.arr_php_slot.is_none() {
                    if let Some((_, FeIter::Arr { pos, .. })) = frame
                        .iters
                        .iter_mut()
                        .find(|(s, _)| *s == fi_meta.iter_tmp_slot)
                    {
                        *pos = ib.pos.max(0) as usize;
                    }
                } else if !ib.arr.is_null()
                    && let Some(arr_slot) = fi_meta.arr_php_slot
                    && let Some(Zval::Arr(rc)) = frame.slots.get(arr_slot as usize)
                {
                    let new_it = FeIter::Arr {
                        arr: rc.clone(),
                        pos: ib.pos.max(0) as usize,
                    };
                    if let Some((_, slot_it)) = frame
                        .iters
                        .iter_mut()
                        .find(|(s, _)| *s == fi_meta.iter_tmp_slot)
                    {
                        *slot_it = new_it;
                    } else {
                        frame.iters.push((fi_meta.iter_tmp_slot, new_it));
                    }
                }
            }
        }
        self.frames[fi].ip = target_ip;

        // 6. Deliver timeout or async signal immediately if it triggered deopt;
        //    otherwise feed the deopt-rate circuit breaker so hot pruned branches
        //    stop paying frame-sync overhead.
        if ctx.status == STATUS_DEOPT {
            if self.timer.armed() && self.timer.expired() {
                let _ = self.timer_tick();
            } else if crate::builtins::pcntl::interrupt_pending() {
                crate::builtins::pcntl::dispatch_interrupt(self);
            } else {
                let mut jit = oa.jit.borrow_mut();
                if let Some(entry) = jit
                    .loops
                    .iter_mut()
                    .find(|e| e.header_ip == header32 && e.backedge_ip == back32)
                {
                    entry.deopts = entry.deopts.saturating_add(1);
                    if entry.deopts >= DEOPT_BREAKER_MIN_DEOPTS
                        && entry.deopts.saturating_mul(DEOPT_BREAKER_RATIO) > entry.execs
                    {
                        entry.state = LoopJitState::Unsupported;
                        if let Some(flag) = &cl.deopt_blacklisted {
                            flag.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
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
        func: &Rc<Func>,
        oa: &Rc<OpArray>,
        call: &mut Call,
    ) -> Option<Option<Zval>> {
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
            || call.args.len() < func.required as usize
            || call.args.len() > func.params.len()
            || call.args.len() > 8
        {
            return None;
        }

        let this_cid = call.this.as_ref().map(|o| o.ce().id);
        let mut arg_tys = SmallVec::<[ValTy; 8]>::new();
        for a in &call.args {
            let vt = ValTy::from_zval(a)?;
            if matches!(vt, ValTy::FeIter(_)) {
                return None;
            }
            arg_tys.push(vt);
        }

        // 1. Lookup or profile in per-OpArray polymorphic specialization cache.
        let mut compiled: Option<Arc<CompiledFunc>> = None;
        let mut should_compile = false;
        let mut oa_fp = 0u64;
        {
            let mut jit = oa.jit.borrow_mut();
            jit.ensure_vm(self.jit_vm_id);
            if let Some(spec) = jit.func_specs.iter_mut().find(|s| {
                s.this_class_id == this_cid && s.param_tys.as_slice() == arg_tys.as_slice()
            }) {
                match &spec.state {
                    FuncSpecState::Compiled(c) => {
                        spec.execs = spec.execs.saturating_add(1);
                        compiled = Some(c.clone());
                    }
                    FuncSpecState::Unsupported => return None,
                }
            } else {
                if jit.func_specs.len() >= MAX_FUNC_SPECIALIZATIONS {
                    return None;
                }
                jit.call_count = jit.call_count.saturating_add(1);
                let threshold = if jit.op_array_has_backedge(oa) {
                    1
                } else {
                    FUNC_JIT_THRESHOLD
                };
                if jit.call_count >= threshold {
                    should_compile = true;
                    oa_fp = jit.fingerprint(oa);
                } else {
                    return None;
                }
            }
        }

        // 2. Analyze BEFORE touching Cranelift, with PHP heap accounting paused.
        if should_compile {
            let _pause = crate::mem::pause();
            let allow_self_call = call.this.is_none()
                && func.scope.is_none()
                && !func.name.is_empty()
                && self
                    .functions
                    .get(&func.name.to_ascii_lowercase())
                    .is_some_and(|f| Rc::ptr_eq(f, func));
            let allow_persistent = self
                .ini
                .get(b"disable_functions".as_slice())
                .is_none_or(|v| v.is_empty());
            let plan = super::analyze::analyze_function(
                oa,
                func,
                call.this.as_ref(),
                &arg_tys,
                &call.args,
                allow_self_call,
                &self.functions,
                &self.builtin_fns,
            );
            let res = plan.and_then(|p| {
                self.ensure_jit_runtime()
                    .and_then(|rt| rt.compile_or_get_function(oa, oa_fp, &p, allow_persistent))
            });

            let mut jit = oa.jit.borrow_mut();
            if jit.func_specs.len() < MAX_FUNC_SPECIALIZATIONS {
                match res {
                    Some(c) => {
                        jit.tier1_succeeded = true;
                        jit.func_specs.push(FuncSpecEntry {
                            this_class_id: this_cid,
                            param_tys: arg_tys.clone(),
                            execs: 1,
                            deopts: 0,
                            state: FuncSpecState::Compiled(c.clone()),
                        });
                        compiled = Some(c);
                    }
                    None => {
                        jit.func_specs.push(FuncSpecEntry {
                            this_class_id: this_cid,
                            param_tys: arg_tys.clone(),
                            execs: 0,
                            deopts: 0,
                            state: FuncSpecState::Unsupported,
                        });
                        return None;
                    }
                }
            } else {
                compiled = res;
            }
        }

        let cf = compiled?;
        if cf.this_class_id != call.this.as_ref().map(|o| o.ce().id) {
            return None;
        }
        if cf.param_tys.as_slice() != arg_tys.as_slice() {
            return None;
        }
        if cf.is_recursive {
            let still_self = func.scope.is_none()
                && self
                    .functions
                    .get(&func.name.to_ascii_lowercase())
                    .is_some_and(|f| Rc::ptr_eq(f, func));
            if !still_self {
                return None;
            }
        }

        // 3. Pre-verify all entry invariants before any COW separation.
        let mut buf = std::mem::MaybeUninit::<[i64; MAX_JIT_SLOTS]>::uninit();
        let buf_ptr = buf.as_mut_ptr() as *mut i64;
        for (i, (a, &ty)) in call.args.iter().zip(cf.param_tys.iter()).enumerate() {
            match ty {
                ValTy::Scalar(s) => {
                    let raw = s.encode_zval(a)?;
                    unsafe { buf_ptr.add(i).write(raw) };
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
                    unsafe { buf_ptr.add(i).write(s.as_vec_ptr() as usize as i64) };
                }
                ValTy::Obj(expected_cid) => {
                    let Zval::Obj(o) = a else {
                        return None;
                    };
                    if o.ce().id != expected_cid {
                        return None;
                    }
                    unsafe {
                        buf_ptr
                            .add(i)
                            .write((&**o as *const crate::object::ZObject) as usize as i64)
                    };
                }
                ValTy::FeIter(_) => return None,
            }
        }
        for (i, (a, &ty)) in call.args.iter_mut().zip(cf.param_tys.iter()).enumerate() {
            if matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr) {
                let Zval::Arr(rc) = a else {
                    return None;
                };
                let ptr = if (cf.arr_write_mask & (1u64 << i)) != 0 {
                    Rc::make_mut(rc) as *mut crate::array::ZArray as usize
                } else {
                    Rc::as_ptr(rc) as usize
                };
                unsafe { buf_ptr.add(i).write(ptr as i64) };
            }
        }

        // 4. Execute native function.
        let mut str_pool = ScopedStrPool::new(cf.total_str_bufs);
        for (buf_id, &php_slot) in cf.str_buf_slots.iter().enumerate() {
            if (php_slot as usize) < cf.param_tys.len()
                && let Zval::Str(s) = &call.args[php_slot as usize]
            {
                *str_pool.buf_mut(buf_id) = s.as_bytes().to_vec();
                unsafe {
                    buf_ptr
                        .add(php_slot as usize)
                        .write(str_pool.buf_ptr(buf_id) as usize as i64)
                };
            }
        }
        let str_pool_ptr = str_pool.as_mut_ptr();
        let this_ptr = call
            .this
            .as_ref()
            .map_or(std::ptr::null(), |o| &**o as *const crate::object::ZObject);
        let mut ctx = JitCtx::new(
            crate::builtins::pcntl::interrupt_flag_ptr(),
            self.timer.expired_flag_ptr(),
            oa.literals.as_ptr(),
            this_ptr,
            str_pool_ptr,
            self.precision,
            MAX_NATIVE_REC_DEPTH,
        );
        ctx.class_ids = cf.class_ids;
        ctx.inlined_literals = cf.inlined_literals;
        // SAFETY: `buf_ptr` holds `MAX_JIT_SLOTS` i64s; `call.args` and `call.this` keep any pinned
        // `Rc<ZArray>`, `ZStr`, and `ZObject` handles alive and immovable across the native call.
        let raw_ret = unsafe { (cf.entry_fn)(buf_ptr, &mut ctx) };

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
                    Some(ValTy::Str) => {
                        let ptr = raw_ret as usize as *const Vec<u8>;
                        if ptr.is_null() {
                            Zval::Str(ZStr::empty())
                        } else if let Some(buf_id) =
                            cf.str_buf_slots.iter().enumerate().find_map(|(bid, _)| {
                                (str_pool.buf_ptr(bid) as *const Vec<u8> == ptr).then_some(bid)
                            })
                        {
                            let owned = std::mem::take(str_pool.buf_mut(buf_id));
                            Zval::Str(ZStr::new(owned))
                        } else {
                            // SAFETY: `ptr` points to a live `ZStr` in `call.args` or `oa.literals`
                            // (materialized BEFORE `call.args.clear()`!).
                            let bytes = unsafe { &*ptr };
                            Zval::Str(ZStr::from_slice(bytes))
                        }
                    }
                    Some(_) | None => Zval::Null,
                };
                call.args.resize_undef(0);
                call.this = None;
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
                if nested {
                    Some(Some(val))
                } else {
                    if !unused {
                        self.set(fi, ret, val);
                    }
                    Some(None)
                }
            }
            STATUS_FALLBACK_ENTRY => None,
            STATUS_DEOPT => {
                // Feed the per-specialization deopt-rate circuit breaker for non-timer/signal deopts.
                if !(self.timer.armed() && self.timer.expired())
                    && !crate::builtins::pcntl::interrupt_pending()
                {
                    let mut jit = oa.jit.borrow_mut();
                    if let Some(spec) = jit.func_specs.iter_mut().find(|s| {
                        s.this_class_id == this_cid && s.param_tys.as_slice() == arg_tys.as_slice()
                    }) {
                        spec.deopts = spec.deopts.saturating_add(1);
                        if spec.deopts >= DEOPT_BREAKER_MIN_DEOPTS
                            && spec.deopts.saturating_mul(DEOPT_BREAKER_RATIO) > spec.execs
                        {
                            spec.state = FuncSpecState::Unsupported;
                            if let Some(flag) = &cf.deopt_blacklisted {
                                flag.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                    }
                }
                let mut slots = std::mem::take(&mut call.args);
                slots.resize_undef(oa.num_slots as usize);
                let valid_mask = cf.valid_mask_for_ip(ctx.resume_ip);
                let mut str_writes: SmallVec<[(usize, ZStr); 4]> = SmallVec::new();
                for (idx, &(php_slot, ty)) in cf.slots.iter().enumerate() {
                    if (valid_mask & (1u64 << idx)) != 0 && ty == ValTy::Str {
                        let ptr = unsafe { buf_ptr.add(idx).read() } as usize as *const Vec<u8>;
                        if !ptr.is_null() {
                            if let Some(buf_id) =
                                cf.str_buf_slots.iter().enumerate().find_map(|(bid, _)| {
                                    (str_pool.buf_ptr(bid) as *const Vec<u8> == ptr).then_some(bid)
                                })
                            {
                                let owned = std::mem::take(str_pool.buf_mut(buf_id));
                                str_writes.push((php_slot as usize, ZStr::new(owned)));
                            } else {
                                // SAFETY: `ptr` points to a live `ZStr` pinned in `slots` or `oa.literals`.
                                let bytes = unsafe { &*ptr };
                                str_writes.push((php_slot as usize, ZStr::from_slice(bytes)));
                            }
                        }
                    }
                }
                for (idx, &(php_slot, ty)) in cf.slots.iter().enumerate() {
                    if (valid_mask & (1u64 << idx)) != 0
                        && let ValTy::Scalar(s) = ty
                    {
                        slots[php_slot as usize] =
                            s.decode_zval(unsafe { buf_ptr.add(idx).read() });
                    }
                }
                for (php_slot, s) in str_writes {
                    slots[php_slot] = Zval::Str(s);
                }
                let mut f = Frame::with_slots(func.clone(), Some(oa.clone()), slots);
                // Reconstruct any active `foreach` iterators on the materialized frame.
                for (iid, fi_meta) in cf.fe_iters.iter().enumerate() {
                    let ib = ctx.iters[iid];
                    if !ib.arr.is_null()
                        && let Some(arr_slot) = fi_meta.arr_php_slot
                        && let Some(Zval::Arr(rc)) = f.slots.get(arr_slot as usize)
                    {
                        f.iters.push((
                            fi_meta.iter_tmp_slot,
                            FeIter::Arr {
                                arr: rc.clone(),
                                pos: ib.pos.max(0) as usize,
                            },
                        ));
                    }
                }
                f.ip = ctx.resume_ip;
                f.num_args = cf.param_tys.len() as u32;
                f.this = call.this.take();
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

#[cfg(test)]
mod tests {
    use crate::jit::JitStats;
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
    fn native_return_deopt_and_fallback_use_owned_frames() {
        let (interpreted, disabled) = run(false);
        assert_eq!(disabled.func_entries, 0);
        let (native, enabled) = run(true);
        assert_eq!(native, interpreted);
        assert!(enabled.func_entries > 0, "{enabled:?}");
        assert!(enabled.deopts > 0, "{enabled:?}");
        assert!(enabled.fallbacks > 0, "{enabled:?}");
    }
}
